"""The media bench: `setup` fills the throwaway server, `play` measures every title on the box."""

import argparse
import datetime
import fcntl
import http.server
import json
import os
import pathlib
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request

HERE = pathlib.Path(__file__).resolve().parent
BOX = HERE.parents[2] / "scripts" / "box"
BENCH = pathlib.Path(os.environ.get("BENCH_DIR", pathlib.Path.home() / ".cache/fliks-os/media/bench"))
PORT = os.environ.get("BENCH_PORT", "4870")
USER = "bench"
HOLD = 10 * 60  # seconds the box is kept before it goes back to its owner
PAUSE = 120  # left free between two holds, for whoever is queued on the lock
# Clips whose name is the point: their streams look like another clip's.
SHAPES = ("interlaced", "rotated", "truncated", "longer", "variable", "anamorphic", "portrait", "odd", "4by3", "moov",
          "beside", "several", "96khz", "mbps")
NETWORK_SHARE = 0.7  # a title needing more of the link than this is the network's fault, not the box's
RATE_PORT = int(PORT) + 1
RATE_BYTES = 32 << 20
OWNER_WAIT = 600  # between two looks while the owner plays something
SLOW = 3  # seconds, from the server opening the session to the first picture, or to a picture after a seek


class Api:
    def __init__(self):
        self.base = f"http://127.0.0.1:{PORT}"
        self.token = None

    def __call__(self, method, path, body=None):
        headers = {"Content-Type": "application/json", "X-Fliks-Client": "bench",
                   "X-Fliks-Kinds": "movie,series,album"}
        if self.token:
            headers["Authorization"] = f"Bearer {self.token}"
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(self.base + path, data, headers, method=method)
        try:
            with urllib.request.urlopen(request, timeout=600) as answer:
                raw = answer.read()
        except urllib.error.HTTPError as e:
            raise RuntimeError(f"{method} {path}: {e.code} {e.read()[:300].decode(errors='replace')}") from None
        return json.loads(raw) if raw else None

    def login(self):
        password = (BENCH / "admin-password").read_text().strip()
        tokens = self("POST", "/api/auth/login", {"username": USER, "password": password})
        self.token = tokens["accessToken"]
        return tokens


def setup(names):
    api = Api()
    for _ in range(120):
        try:
            required = api("GET", "/api/auth/setup")["required"]
            break
        except (RuntimeError, OSError):
            time.sleep(1)  # the server answers 503 while it starts
    else:
        raise SystemExit("the server did not start")
    if required:
        api("POST", "/api/auth/setup", {"username": USER, "password": (BENCH / "admin-password").read_text().strip()})
    api.login()
    api("POST", "/api/tasks/resume", {})  # a scan is a task: it would wait
    known = {library["name"] for library in api("GET", "/api/libraries")}
    for name in names:
        kind = "album" if name.startswith("music") else "movie"
        if name not in known:
            api("POST", "/api/libraries", {"name": name, "mediaTypes": [kind], "path": f"/libraries/{name}"})
        library = next(l["id"] for l in api("GET", "/api/libraries") if l["name"] == name)
        scan = api("POST", f"/api/imports/library/{library}/orphans/scan")
        failed = 0
        for group in scan["groups"]:
            # No provider: the title is the folder's name and nothing is asked of the Internet.
            body = {"libraryId": library, "type": kind, "title": group["folderName"] or group["guessTitle"],
                    "folderName": group["folderName"], "files": [{"filePath": f["filePath"]} for f in group["files"]]}
            if group.get("folderId"):
                body["folderId"] = group["folderId"]
            try:
                api("POST", "/api/imports/library/orphans/relink", body)
            except RuntimeError as e:
                failed += 1
                print(f"  not imported: {group['folderName']}: {e}")
        print(f"{name}: {scan['scannedFiles']} files, {len(scan['groups']) - failed} titles imported")
    # No background analysis: playback does not need it, and it would take the PC.
    api("POST", "/api/tasks/pause", {})


def signature(name, info):
    """What makes a title worth playing when time is short."""
    video = (info.get("video") or [{}])[0]
    audio = (info.get("audio") or [{}])[0]
    width = video.get("width") or 0
    size = next((n for n, top in (("sd", 1024), ("720p", 1280), ("1080p", 1920), ("4k", 4096)) if width <= top), "8k")
    hdr = f"dv{video['dvProfile']}" if video.get("dvRpuPresent") else video.get("colorTransfer") or "sdr"
    subtitles = ",".join(sorted({s.get("codec", "") for s in info.get("subtitles") or []}))
    return (name.rsplit(".", 1)[-1], video.get("codec"), video.get("bitDepth"), hdr, size, round(float(video.get("frameRate") or 0)),
            audio.get("codec"), audio.get("channels"), subtitles)


def titles(api):
    """Every video file the server holds, as (library, label, media id, file id, Mb/s, signature)."""
    for library in api("GET", "/api/libraries"):
        page = api("GET", f"/api/media?libraryId={library['id']}&limit=500")
        for media in page["data"]:
            if media.get("type") not in (None, "movie"):
                continue
            for file in api("GET", f"/api/media/{media['id']}").get("files", []):
                info = file.get("streamInfo") or {}
                seconds = info.get("durationSeconds") or 0
                mbps = round(file.get("size", 0) * 8 / seconds / 1e6, 1) if seconds else 0
                name = pathlib.PurePath(file["relativePath"]).name
                yield library["name"], name, media["id"], file["id"], mbps, signature(name, info)


def likely_converted(signature):
    """What the server is expected to convert for the box, to play the direct titles first."""
    _, codec, _, hdr, size, *_ = signature
    return codec not in ("h264", "hevc") or hdr.startswith("dv") or hdr in ("smpte2084", "arib-std-b67") or size == "8k"


def plan(found):
    """One title of each combination first (the library, then what only the clips have), then the rest,
    episodes last. Returns the order and, for each title left for later, the one that stands for it."""
    first, later, stands = [], [], {}
    seen = {}
    for title in sorted(found, key=lambda t: (t[0] == "clips", "tvshows" in t[0])):
        shape = title[0] == "clips" and any(word in title[1] for word in SHAPES)
        if title[5] in seen and not shape:
            later.append(title)
            stands[title[0], title[1]] = seen[title[5]]
        else:
            seen.setdefault(title[5], f"{title[0]}/{title[1]}")
            first.append(title)
    # Combinations before repeats, and in each the titles read directly before the converted ones.
    order = sorted(first, key=lambda t: likely_converted(t[5]))
    return order + sorted(later, key=lambda t: (likely_converted(t[5]), "tvshows" in t[0])), stands


def wait_for_box(path):
    """Returns the lock, held: queued on it, and never against another tree's reservation."""
    owner = os.environ.get("BOX_OWNER", str(BOX.parents[1]))
    while True:
        lock = open(path, "a")
        fcntl.flock(lock, fcntl.LOCK_EX)
        try:
            until, who = path.with_suffix(".taken").read_text().splitlines()[:2]
        except (OSError, ValueError):
            return lock
        if who == owner or int(until) <= time.time():
            return lock
        lock.close()
        time.sleep(5)


def box(lock, *args, check=True):
    # The lock's descriptor goes along, so the box tool knows the hold is ours.
    env = os.environ
    if args[0] == "run" and (heavy := shutil.which("fliks-heavy")):
        # Already built before the hold: waiting for a build slot would keep the box for nothing.
        env = env | {"PATH": os.pathsep.join(p for p in env["PATH"].split(os.pathsep) if p != os.path.dirname(heavy))}
    run = subprocess.run([str(BOX), *args], capture_output=True, text=True, pass_fds=[lock.fileno()], timeout=900, env=env)
    if check and run.returncode:
        raise RuntimeError(f"box {args[0]}: {run.stderr.strip()[-500:]}")
    return run.stdout.strip()


class Lost(Exception):
    """mpv's socket is gone: the app crashed or was replaced, the hold is over."""


def box_destination():
    # The same order as scripts/box.
    config = pathlib.Path.home() / ".config/fliks-os"
    saved = config / "box"
    dest = os.environ.get("FLIKS_BOX") or (saved.read_text().strip() if saved.exists() else "fliks-box")
    known = config / "box_known"
    return (["-o", f"UserKnownHostsFile={known}"] if known.exists() else []) + [dest]


class Mpv:
    """mpv's JSON socket on the box, forwarded here: events carry the time they arrived."""

    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX)
        deadline = time.monotonic() + 10
        while self.sock.connect_ex(path):
            if time.monotonic() > deadline:
                raise RuntimeError("no mpv socket")
            time.sleep(0.2)
        self.buffer, self.events, self.request, self.log = b"", [], 0, None

    def command(self, *words):
        self.sock.sendall(json.dumps({"command": list(words)}).encode() + b"\n")

    def line(self, deadline):
        while b"\n" not in self.buffer:
            self.sock.settimeout(max(0.05, deadline - time.monotonic()))
            try:
                data = self.sock.recv(65536)
            except TimeoutError:
                return None
            except OSError as e:
                raise Lost(str(e)) from None
            if not data:
                raise Lost("mpv went away")
            self.buffer += data
        line, self.buffer = self.buffer.split(b"\n", 1)
        message = json.loads(line)
        if message.get("event") == "log-message":
            if self.log:
                self.log.write(f"[{message.get('prefix')}] {message.get('level')}: {message.get('text')}")
        elif "event" in message:
            self.events.append((time.monotonic(), message))
        return message

    def wait(self, name, timeout):
        """The time of the next event `name`, or of an `end-file` that failed."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            while self.events:
                at, event = self.events.pop(0)
                if event["event"] == name:
                    return at
                if event["event"] == "end-file" and event.get("reason") == "error":
                    raise RuntimeError(event.get("file_error", "playback failed"))
            self.line(deadline)
        raise RuntimeError(f"no {name} in {timeout} s")

    def get(self, name):
        self.request += 1
        try:
            self.sock.sendall(json.dumps({"command": ["get_property", name], "request_id": self.request}).encode() + b"\n")
        except OSError as e:
            raise Lost(str(e)) from None
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            message = self.line(deadline)
            if message and message.get("request_id") == self.request:
                return message.get("data")
        return None


class Zeros(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Length", str(RATE_BYTES))
        self.end_headers()
        for _ in range(RATE_BYTES >> 16):
            self.wfile.write(bytes(1 << 16))

    def log_message(self, *_):
        pass


def rate_server():
    """Serves zeros on a free port; the tunnel shows it to the box."""
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Zeros)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def link_rate(lock):
    """Mb/s from this PC to the box through the tunnel, SSH's cost on the box included."""
    took = box(lock, "sh", f"a=$(cut -d' ' -f1 /proc/uptime); wget -q -O /dev/null http://127.0.0.1:{RATE_PORT}/ || exit 1; "
                           "b=$(cut -d' ' -f1 /proc/uptime); awk \"BEGIN{print $b-$a}\"")
    return round(RATE_BYTES * 8 / float(took) / 1e6, 1)


# Over the window: CPU of the whole box, the app's memory, the SoC's temperature, and the most
# framebuffers one plane showed across ten looks (1: the picture on screen never changed).
MEASURE = """set -- $(head -1 /proc/stat); a=$(($2+$3+$4+$7+$8)); b=$(($a+$5+$6)); s=/tmp/bench.fb; : >$s
for i in 0 1 2 3 4 5 6 7 8 9; do
awk '/^plane/{{p=FILENAME$1}} /fb=/ && $1!="fb=0"{{print p, $1}}' /sys/kernel/debug/dri/*/state >>$s; sleep {pause}; done
set -- $(head -1 /proc/stat); c=$(($2+$3+$4+$7+$8)); d=$(($c+$5+$6))
echo $((100*(c-a)/(d-b))) $(awk '/VmRSS/{{print int($2/1024)}}' /proc/$(systemctl show -P MainPID fliks-app)/status) $(($(cat /sys/class/thermal/thermal_zone0/temp)/1000)) $(sort -u $s | cut -d' ' -f1 | uniq -c | sort -rn | awk 'NR==1{{print $1}}'); rm $s"""


def session_of(api, file):
    return next((s for s in api("GET", "/api/system/streams") or [] if s.get("mediaFileId") == file), {})


def served(session):
    """How the server sends the file, and why it converts."""
    reasons = {str(r.get("flag", r) if isinstance(r, dict) else r)
               for k in ("videoReasons", "audioReasons", "containerReasons") for r in (session or {}).get(k) or []}
    return {"method": (session or {}).get("mode", ""), "reasons": ",".join(sorted(reasons))}


def first_picture(mpv, timeout):
    """When the picture showed: mpv's event, or a place that moves when the event never came."""
    deadline, last = time.monotonic() + timeout, None
    while time.monotonic() < deadline:
        try:
            return mpv.wait("playback-restart", 1)
        except RuntimeError as e:
            if not str(e).startswith("no playback-restart"):
                raise
        now = mpv.get("time-pos")
        if last is not None and now is not None and now > last:
            return time.monotonic()
        last = now
    raise RuntimeError(f"no picture in {timeout} s")


def play_one(api, mpv, lock, target, title, seconds, check=False):
    media, file = title[2], title[3]
    command = lambda body: api("POST", f"/api/remote/{urllib.parse.quote(target, safe='')}/command", body)
    row = {}
    mpv.events.clear()
    sent = time.monotonic()
    command({"action": "load", "mediaId": media, "mediaFileId": file, "positionSeconds": 0})
    mpv.wait("start-file", 30)
    try:
        shown = first_picture(mpv, 45)
    except RuntimeError as e:
        # A file that never starts still says what the server answered.
        screen = box(lock, "sh", "grep -ohm1 'mode: \"[^\"]*\": [0-9]*' /sys/kernel/debug/dri/*/state || true")
        row |= served(session_of(api, file)) | {"error": f"{e}; screen {screen}"}
        command({"action": "stop"})
        return row
    wall = time.time() - (time.monotonic() - shown)
    # `total` includes the up to 2 s the box takes to ask for its commands; `start` does not.
    row["total_s"] = round(shown - sent, 2)
    session = session_of(api, file)
    if session.get("startedAt"):
        opened = datetime.datetime.fromisoformat(session["startedAt"].replace("Z", "+00:00")).timestamp()
        row["start_s"] = round(wall - opened, 2)
    duration = mpv.get("duration") or 0
    if 0 < duration < 8:
        row["short_s"] = round(duration)  # over before the counters are read: it only says that it starts
    # The file must not end before the jumps: the pause check plays about 8 s of it too.
    window = min(seconds, max(3, int(duration) - (12 if check else 4))) if duration else seconds
    read = lambda: (mpv.get("time-pos"), mpv.get("estimated-frame-number"), mpv.get("audio-pts"), time.monotonic())
    before = read()
    measured = box(lock, "sh", MEASURE.format(pause=window / 10)).split()
    after = read()
    row["cpu_pct"], row["rss_mb"], row["temp_c"] = measured[:3]
    row["flips"] = int(measured[3]) if len(measured) > 3 else 0
    took = after[3] - before[3]
    row["window_s"] = round(took)
    if before[0] is not None and after[0] is not None:
        row["speed"] = round((after[0] - before[0]) / took, 2)
    fps = mpv.get("container-fps")
    row["fps"] = round(fps, 3) if fps else ""
    if before[1] is not None and after[1] is not None and fps:
        row["frames_pct"] = round(100 * (after[1] - before[1]) / (fps * took))
    moved = before[2] is not None and after[2] is not None and after[2] > before[2]
    ao = mpv.get("current-ao")
    row["sound"] = "yes" if moved and ao not in (None, "null") else "no"
    if row["sound"] == "no":
        # A rerun may have sound again: keep what this run saw.
        state = box(lock, "sh", "cat /proc/asound/card*/pcm0p/sub0/status; "
                                "journalctl -u fliks-app --since -60s -o cat --no-pager | grep '^mpv ' | tail -3; true")
        row["error"] = f"audio-pts {before[2]} to {after[2]}, ao {ao}, {' / '.join(state.split())}"[:600]
    for key, name in (("decoder", "hwdec-current"), ("dropped", "frame-drop-count"), ("dec_dropped", "decoder-frame-drop-count"),
                      ("late", "vo-delayed-frame-count"), ("width", "video-params/w"), ("audio_out", "audio-out-params/channel-count"),
                      ("avsync_s", "avsync")):
        row[key] = mpv.get(name)
    if check:
        command({"action": "pause"})
        time.sleep(5)
        still = box(lock, "sh", MEASURE.format(pause=1)).split()
        row["flips_paused"] = int(still[3]) if len(still) > 3 else 0
        command({"action": "play"})
        time.sleep(3)
    session = session_of(api, file) or session
    row |= served(session)
    duration = mpv.get("duration") or duration
    row["cut_at_s"] = cut_at(api, title[0], media, file)
    streams = next((f.get("streamInfo") or {} for f in api("GET", f"/api/media/{media}").get("files", []) if f["id"] == file), {})
    if not streams.get("audio"):
        row["sound"] = "none"  # nothing to hear in the file
    if duration > 12 and not row["cut_at_s"]:  # a jump past the data says nothing about the player
        for key, at in (("seek_mid_s", duration / 2), ("seek_end_s", duration - 8)):
            mpv.events.clear()
            try:
                command({"action": "seek", "positionSeconds": at})
                asked = mpv.wait("seek", 15)
                row[key] = round(first_picture(mpv, 30) - asked, 2)
            except RuntimeError as e:
                row[key], row["error"] = "fail", f"{key}: {e}"
    if not row["cut_at_s"]:
        switches(api, mpv, command, media, file, streams, row)
    command({"action": "stop"})
    return row


def switches(api, mpv, command, media, file, streams, row):
    """One change of audio track and one of subtitle, where the file has a choice."""
    subtitles = [s for s in api("GET", f"/api/media/{media}/subtitles") or [] if s.get("mediaFileId") in (None, file)]
    wanted = []
    if len(streams.get("audio") or []) > 1:
        other = 0 if mpv.get("current-tracks/audio/id") == 2 else 1  # the app may have picked the second already
        wanted.append(("audio_switch", {"action": "audio", "trackId": f"audio-{other}"}, "current-tracks/audio/id"))
    if subtitles:
        first = subtitles[0]
        key = f"emb-{first['streamIndex']}" if first.get("streamIndex") is not None else f"ext-{first['id']}"
        wanted.append(("sub_switch", {"action": "subtitle", "subtitleId": key}, "current-tracks/sub/id"))
    for column, body, prop in wanted:
        command({"action": "seek", "positionSeconds": 2})
        time.sleep(3)
        if column == "sub_switch" and mpv.get(prop) is not None:  # already shown: off first, so that it changes
            command({"action": "subtitle", "subtitleId": None})
            time.sleep(3)
        before, path = mpv.get(prop), mpv.get("path")
        command(body)
        time.sleep(5)
        position = mpv.get("time-pos")
        time.sleep(1)
        moving = position is not None and (mpv.get("time-pos") or 0) > position
        # A switch shows as another track, or as a new stream when the server has to convert.
        changed = mpv.get(prop) not in (None, before) or mpv.get("path") != path
        row[column] = "stalled" if not moving else "ok" if changed else "no change"


def cut_at(api, library, media, file):
    """Seconds of data in a file whose header promises more, else None."""
    path = next(f["relativePath"] for f in api("GET", f"/api/media/{media}")["files"] if f["id"] == file)
    out = subprocess.run(["docker", "exec", "fliks-bench-fliks-1", "ffprobe", "-v", "error", "-select_streams", "v:0",
                          "-read_intervals", "999999", "-show_entries", "packet=pts_time:format=duration",
                          "-of", "compact=p=0:nk=1", f"/libraries/{library}/{path}"], capture_output=True, text=True, timeout=120)
    numbers = [float(n) for n in (l.split("|")[0] for l in out.stdout.split()) if n.replace(".", "", 1).isdigit()]
    return round(numbers[-2]) if len(numbers) > 1 and numbers[-2] < numbers[-1] - 60 else None


def verdict(row, link):
    if row.get("short_s"):
        return "not judged"
    if row.get("cut_at_s"):
        return "file cut"
    faults = []
    stuck = row.get("flips", 2) < 2 or row.get("speed", 1) < 0.8 or row.get("frames_pct", 100) < 80
    mute = row.get("sound") == "no"
    switch = any(row.get(k) in ("stalled", "no change") for k in ("audio_switch", "sub_switch"))
    if row.get("error") or stuck or mute or switch:
        faults.append("fails")
    frames = float(row.get("fps") or 24) * row.get("window_s", 20)
    if (row.get("dropped") or 0) + (row.get("dec_dropped") or 0) > frames / 100:
        faults.append("drops frames")
    if any(isinstance(row.get(k), float) and row[k] > SLOW for k in ("start_s", "seek_mid_s", "seek_end_s")):
        faults.append("slow")
    if faults and row["mbps"] > NETWORK_SHARE * link:
        return "network"
    return faults[0] if faults else "works"


ORDER = ["fails", "drops frames", "slow", "network", "file cut", "not judged", "works"]
COLUMNS = ["verdict", "library", "file", "build", "mbps", "method", "reasons", "decoder", "width", "fps", "start_s", "total_s",
           "seek_mid_s", "seek_end_s", "speed", "frames_pct", "flips", "flips_paused", "dropped", "dec_dropped", "late", "sound", "avsync_s", "cut_at_s",
           "audio_out", "audio_switch", "sub_switch", "cpu_pct", "rss_mb", "temp_c", "error"]


def report(path, rows, link, engine):
    """The table, failures first; rewritten after every title so it is there if the run stops."""
    found = sorted(rows.values(), key=lambda r: (ORDER.index(r["verdict"]), r["library"], r["file"]))
    counts = ", ".join(f"{sum(r['verdict'] == v for r in found)} {v}" for v in ORDER)
    lines = ["# Media bench on the box", "", f"Engine {engine}, link {link} Mb/s. {len(found)} titles: {counts}.", "",
             "| " + " | ".join(COLUMNS) + " |", "|" + "---|" * len(COLUMNS)]
    lines += ["| " + " | ".join(str(r.get(k, "")).replace("|", "/") for k in COLUMNS) + " |" for r in found]
    notes = path.with_suffix(".notes.md")  # what was checked by hand, kept above the table
    if notes.exists():
        lines[1:1] = ["", notes.read_text().rstrip()]
    path.write_text("\n".join(lines) + "\n")
    path.with_suffix(".json").write_text(json.dumps(found))


def sign_in(api, folder):
    """A test config holding the box's own session, so the owner's is never touched."""
    tokens = api.login()
    config = pathlib.Path(folder) / "fliks-tv"
    config.mkdir()
    session = {"server": f"http://127.0.0.1:{PORT}", "tokens": {k: tokens[k] for k in ("accessToken", "refreshToken")}}
    for name, content in (("session.json", session), ("settings.json", {"language": "en", "name": "Bench"})):
        (config / name).write_text(json.dumps(content))


def hold_box(api, lock, queue, args, out, link, rows):
    """One hold: the bench app and sign-in go on, titles play until the time is up, the owner's app comes back."""
    started = time.monotonic()
    running = "readlink /proc/$(systemctl show -P MainPID fliks-app)/exe"
    before = box(lock, "sh", running)
    box(lock, "take", "media bench", str(HOLD // 60))
    forward, zeros = None, rate_server()
    try:
        with tempfile.TemporaryDirectory() as config:
            sign_in(api, config)
            box(lock, "run", "--release", "--server", f"127.0.0.1:{PORT}", "--config", config)
        with tempfile.TemporaryDirectory() as tmp:
            path = f"{tmp}/mpv.sock"
            # mpv's socket comes here, and the box reaches the zeros of the rate measure.
            forward = subprocess.Popen(["ssh", "-N", "-o", "BatchMode=yes", "-o", "ControlPath=none", "-o", "ExitOnForwardFailure=yes",
                                        "-L", f"{path}:/run/fliks/mpv.sock", "-R", f"127.0.0.1:{RATE_PORT}:127.0.0.1:{zeros.server_port}",
                                        *box_destination()])
            time.sleep(1.5)
            if forward.poll() is not None:
                raise SystemExit("no tunnel to the box")
            if not link:
                link.append(link_rate(lock))
                print(f"link: {link[0]} Mb/s")
                out.write(f"# link {link[0]} Mb/s\n")
            mpv = Mpv(path)
            target = None
            for _ in range(20):
                target = next((t for t in api("GET", "/api/remote/targets") if t.get("deviceName") == "Bench"), None)
                if target:
                    break
                time.sleep(1)
            if not target:
                raise RuntimeError("the box never showed up as a target")
            pid = box(lock, "sh", "systemctl show -P MainPID fliks-app")
            while queue and time.monotonic() - started < HOLD - 180 and (not args.max or len(rows) < args.max):
                title = queue.pop(0)
                row = {"library": title[0], "file": title[1], "mbps": title[4], "build": args.build}
                lost = False
                if args.mpv_log:
                    pathlib.Path(args.mpv_log).mkdir(parents=True, exist_ok=True)
                    mpv.log = open(pathlib.Path(args.mpv_log, f"{title[0]} {title[1]}.log"), "w")
                    mpv.command("request_log_messages", "v")
                try:
                    row |= play_one(api, mpv, lock, target["targetId"], title, args.seconds, len(rows) < args.check)
                except Lost as e:
                    lost, row["error"] = True, f"app gone: {e}"
                except (RuntimeError, subprocess.TimeoutExpired) as e:
                    row["error"] = str(e).replace("\t", " ").replace("\n", " ")
                if not lost and box(lock, "sh", "systemctl show -P MainPID fliks-app") != pid:
                    lost, row["error"] = True, f"app restarted. {row.get('error', '')}"
                if lost:
                    log = box(lock, "sh", "journalctl -u fliks-app --since -60s --no-pager -o cat | "
                                          "grep -iE 'panic|error|abort|signal|fail|memory' | tail -3; true")
                    row["error"] += " | " + log.replace("\n", " / ")[:400]
                row["verdict"] = verdict(row, link[0])
                if args.shots and (len(rows) < args.check or row["verdict"] != "works") and not lost:
                    pathlib.Path(args.shots).mkdir(parents=True, exist_ok=True)
                    picture = pathlib.Path(args.shots, f"{title[0]} {title[1]}.png")
                    try:
                        box(lock, "shot", "--video", str(picture))
                        if not picture.stat().st_size:
                            raise RuntimeError("empty")
                    except RuntimeError as e:
                        picture.unlink(missing_ok=True)
                        print(f"NO PICTURE of {title[1]}: {str(e).splitlines()[-1]}")
                if "error" in row and not lost:
                    try:
                        api("POST", f"/api/remote/{urllib.parse.quote(target['targetId'], safe='')}/command", {"action": "stop"})
                    except RuntimeError:
                        pass
                lies = len(rows) < args.check and not (row.get("flips", 0) >= 2 and row.get("flips_paused", 9) <= 1)
                rows[title[0], title[1]] = row
                line = "\t".join(str(row.get(c, "")) for c in COLUMNS)
                print(line, flush=True)
                out.write(line + "\n")
                out.flush()
                report(pathlib.Path(args.report), rows, link[0], api("GET", "/api/system/engine")["version"])
                if lies:
                    raise SystemExit(f"the picture check is wrong on {title[1]}: flips {row.get('flips')}, paused {row.get('flips_paused')}")
                if lost:
                    break
                time.sleep(2)
    finally:
        zeros.shutdown()
        zeros.server_close()
        if forward:
            forward.terminate()
        box(lock, "release", check=False)
        try:
            box(lock, "restore")
            now = box(lock, "sh", running)
            if now != before:
                raise RuntimeError(f"the box runs {now}, it ran {before}")
        except RuntimeError as e:
            raise SystemExit(f"BOX NOT RESTORED: {e}") from None


def owner_busy(lock):
    """Sound open or a video plane up: a film or music is playing on the box."""
    return box(lock, "sh", "grep -L '^closed' /proc/asound/card*/pcm*p/sub*/status; "
                           "grep -hE 'format=(NV|YU|P0|Y)' /sys/kernel/debug/dri/*/state; true")


def play(args):
    api = Api()
    api.login()
    queue, stands = plan(titles(api))
    queue = [t for t in queue if not args.only or any(o in f"{t[0]}/{t[1]}" for o in args.only)]
    queue.sort(key=lambda t: not any(f in f"{t[0]}/{t[1]}" for f in args.first or []))
    # A run that stopped goes on where it was: the titles already in the report are left out.
    saved = pathlib.Path(args.report).with_suffix(".json")
    rows = {(r["library"], r["file"]): r for r in json.loads(saved.read_text())} if saved.exists() else {}
    queue = [t for t in queue if (t[0], t[1]) not in rows]
    print(f"{len(queue)} titles to play, {sum((t[0], t[1]) not in stands for t in queue)} of a new combination, {len(rows)} done")
    # Built before the box is taken: `box run` then only has to copy it.
    heavy = shutil.which("fliks-heavy")
    subprocess.run([*([heavy] if heavy else []), str(BOX.parent / "build-app.sh"), "-p", "fliks-tv", "--features", "dev"],
                   env=os.environ | {"PROFILE": "measure"}, check=True)
    link = []
    # A stop or a hang-up goes through the `finally` that gives the box back.
    for sig in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lambda *_: sys.exit("stopped"))
    deadline = time.monotonic() + args.minutes * 60 if args.minutes else float("inf")
    with open(BENCH / "results.tsv", "a") as out:
        out.write("\t".join(COLUMNS) + "\n")
        while queue and (not args.max or len(rows) < args.max) and time.monotonic() < deadline:
            left = len(queue)
            with wait_for_box(pathlib.Path.home() / ".cache/fliks-box.lock") as lock:
                if busy := owner_busy(lock):
                    print(f"{time.strftime('%H:%M')} the box is in use, waiting: {busy.splitlines()[0]}", flush=True)
                    lock.close()
                    time.sleep(OWNER_WAIT)
                    continue
                hold_box(api, lock, queue, args, out, link, rows)
            if len(queue) == left:
                raise SystemExit("no title could be played in a whole hold")
            left_out = pathlib.Path(args.report).with_suffix(".left.tsv")
            left_out.write_text("".join(f"{t[0]}/{t[1]}\t{stands.get((t[0], t[1]), '')}\n" for t in queue))
            print(f"box free, {len(queue)} titles left", flush=True)
            if queue and (not args.max or len(rows) < args.max):
                time.sleep(PAUSE)
    print(args.report)


def main():
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("setup").add_argument("names", nargs="+")
    one = commands.add_parser("play")
    one.add_argument("--seconds", type=int, default=20, help="played before the counters are read")
    one.add_argument("--report", default=str(BENCH / "media-results.md"), help="the table, rewritten after each title")
    one.add_argument("--minutes", type=int, help="take no new hold after this long")
    one.add_argument("--mpv-log", help="a folder for mpv's own log of each title")
    one.add_argument("--max", type=int, help="stop once the report holds this many titles")
    one.add_argument("--check", type=int, default=0, help="on the first N titles, check that a paused picture reads as still")
    one.add_argument("--first", action="append", help="titles to play first; repeatable")
    one.add_argument("--build", default=subprocess.run(["git", "-C", str(BOX.parent), "rev-parse", "--short", "HEAD"],
                                                        capture_output=True, text=True).stdout.strip(), help="the app built, for the table")
    one.add_argument("--shots", help="a folder for a picture of each title that does not work")
    one.add_argument("--only", action="append", help="titles whose library/file holds this text; repeatable")
    commands.add_parser("list")
    args = parser.parse_args()
    if args.command == "setup":
        setup(args.names)
    elif args.command == "play":
        play(args)
    else:
        api = Api()
        api.login()
        for title in titles(api):
            print(*title, sep="\t")


if __name__ == "__main__":
    main()
