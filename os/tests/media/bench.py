"""The media bench: `setup` fills the throwaway server, `play` measures every title on the box."""

import argparse
import fcntl
import http.server
import json
import os
import pathlib
import shutil
import socket
import subprocess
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
HOLD = 14 * 60  # seconds the box is kept before it goes back to its owner
NETWORK_SHARE = 0.7  # a title needing more of the link than this is the network's fault, not the box's
RATE_PORT = int(PORT) + 1
RATE_BYTES = 32 << 20
ON_BOX = "/run/fliks/bench"  # in RAM: the box's own sign-in is never touched
DROPIN = "/run/systemd/system/fliks-app.service.d/zzzz-bench.conf"
RESTART = ("systemctl daemon-reload; systemctl reset-failed fliks-app; rm -f /run/fliks/healthy /run/fliks/mpv.sock; "
           "systemctl restart fliks-app; for i in $(seq 60); do [ -e /run/fliks/healthy ] && break; sleep 0.5; done; "
           "[ -e /run/fliks/healthy ]")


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
    # No background analysis: playback does not need it, and it would take the PC.
    api("POST", "/api/tasks/pause", {})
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


def titles(api):
    """Every video file the server holds, as (library, label, media id, file id, Mb/s)."""
    for library in api("GET", "/api/libraries"):
        page = api("GET", f"/api/media?libraryId={library['id']}&limit=500")
        for media in page["data"]:
            if media.get("type") not in (None, "movie"):
                continue
            for file in api("GET", f"/api/media/{media['id']}").get("files", []):
                seconds = (file.get("streamInfo") or {}).get("durationSeconds") or 0
                mbps = round(file.get("size", 0) * 8 / seconds / 1e6, 1) if seconds else 0
                yield library["name"], pathlib.PurePath(file["relativePath"]).name, media["id"], file["id"], mbps


def box(lock, *args, check=True):
    # The lock's descriptor goes along, so the box tool knows the hold is ours.
    run = subprocess.run([str(BOX), *args], capture_output=True, text=True, pass_fds=[lock.fileno()], timeout=900)
    if check and run.returncode:
        raise RuntimeError(f"box {args[0]}: {run.stderr.strip()[-500:]}")
    return run.stdout.strip()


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
        self.buffer, self.events, self.request = b"", [], 0

    def line(self, deadline):
        while b"\n" not in self.buffer:
            self.sock.settimeout(max(0.05, deadline - time.monotonic()))
            try:
                data = self.sock.recv(65536)
            except TimeoutError:
                return None
            if not data:
                raise RuntimeError("mpv went away")
            self.buffer += data
        line, self.buffer = self.buffer.split(b"\n", 1)
        message = json.loads(line)
        if "event" in message:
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
        self.sock.sendall(json.dumps({"command": ["get_property", name], "request_id": self.request}).encode() + b"\n")
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            message = self.line(deadline)
            if message and message.get("request_id") == self.request:
                return message.get("data")
        return None


# CPU of the whole box over the window, the app's memory, the SoC's temperature.
MEASURE = """set -- $(head -1 /proc/stat); a=$(($2+$3+$4+$7+$8)); b=$(($a+$5+$6)); sleep {seconds}
set -- $(head -1 /proc/stat); c=$(($2+$3+$4+$7+$8)); d=$(($c+$5+$6))
echo $((100*(c-a)/(d-b))) $(awk '/VmRSS/{{print int($2/1024)}}' /proc/$(systemctl show -P MainPID fliks-app)/status) $(($(cat /sys/class/thermal/thermal_zone0/temp)/1000))"""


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


def play_one(api, mpv, lock, target, media, file, seconds):
    command = lambda body: api("POST", f"/api/remote/{urllib.parse.quote(target, safe='')}/command", body)
    row = {}
    mpv.events.clear()
    sent = time.monotonic()
    command({"action": "load", "mediaId": media, "mediaFileId": file, "positionSeconds": 0})
    opened = mpv.wait("start-file", 30)
    shown = mpv.wait("playback-restart", 45)
    # `total` includes the up to 2 s the box takes to ask for its commands; `open` does not.
    row["total_s"], row["open_s"] = round(shown - sent, 2), round(shown - opened, 2)
    before = (mpv.get("time-pos"), time.monotonic())
    row["cpu_pct"], row["rss_mb"], row["temp_c"] = box(lock, "sh", MEASURE.format(seconds=seconds)).split()
    after = (mpv.get("time-pos"), time.monotonic())
    if before[0] is not None and after[0] is not None:
        row["speed"] = round((after[0] - before[0]) / (after[1] - before[1]), 2)
    for key, name in (("decoder", "hwdec-current"), ("dropped", "frame-drop-count"), ("dec_dropped", "decoder-frame-drop-count"),
                      ("late", "vo-delayed-frame-count"), ("mistimed", "mistimed-frame-count"), ("fps", "container-fps"),
                      ("width", "video-params/w"), ("audio_out", "audio-out-params/channel-count"), ("avsync_s", "avsync")):
        row[key] = mpv.get(name)
    for session in api("GET", "/api/system/streams") or []:
        if session.get("mediaFileId") == file:
            row["method"] = session.get("mode")
    duration = mpv.get("duration") or 0
    if duration > 12:
        mpv.events.clear()
        command({"action": "seek", "positionSeconds": duration / 2})
        asked = mpv.wait("seek", 15)
        row["seek_s"] = round(mpv.wait("playback-restart", 30) - asked, 2)
    command({"action": "stop"})
    return row


COLUMNS = ["library", "file", "mbps", "verdict", "method", "total_s", "open_s", "seek_s", "speed", "decoder", "width", "fps", "dropped",
           "dec_dropped", "late", "mistimed", "avsync_s", "audio_out", "cpu_pct", "rss_mb", "temp_c", "error"]


def sign_in(api, lock):
    """The box's own session on the bench server, in RAM beside the owner's."""
    tokens = api.login()
    session = {"server": f"http://127.0.0.1:{PORT}", "tokens": {k: tokens[k] for k in ("accessToken", "refreshToken")}}
    for name, content in (("session.json", session), ("settings.json", {"language": "en", "name": "Bench"})):
        # Through stdin: a token never shows in a process list.
        subprocess.run([str(BOX), "sh", f"mkdir -p {ON_BOX}/config/fliks-tv {ON_BOX}/cache && cat > {ON_BOX}/config/fliks-tv/{name} "
                        f"&& chown -R fliks: {ON_BOX}"], input=json.dumps(content), text=True, check=True,
                       pass_fds=[lock.fileno()], capture_output=True)


def hold_box(api, lock, queue, seconds, out, link):
    """One hold: the bench app and sign-in go on, titles play until the time is up, the owner's app comes back."""
    started = time.monotonic()
    box(lock, "run", "--release")
    forward, zeros = None, rate_server()
    try:
        sign_in(api, lock)
        with tempfile.TemporaryDirectory() as tmp:
            path = f"{tmp}/mpv.sock"
            # The box reaches the server only through this tunnel; mpv's socket comes back the other way.
            forward = subprocess.Popen(["ssh", "-N", "-o", "BatchMode=yes", "-o", "ControlPath=none", "-o", "ExitOnForwardFailure=yes",
                                        "-L", f"{path}:/run/fliks/mpv.sock", "-R", f"127.0.0.1:{PORT}:127.0.0.1:{PORT}",
                                        "-R", f"127.0.0.1:{RATE_PORT}:127.0.0.1:{zeros.server_port}", *box_destination()])
            time.sleep(1.5)
            if forward.poll() is not None:
                raise SystemExit("no tunnel to the box")
            if not link:
                link.append(link_rate(lock))
                print(f"link: {link[0]} Mb/s")
                out.write(f"# link {link[0]} Mb/s\n")
            box(lock, "sh", f"mkdir -p {DROPIN.rsplit('/', 1)[0]} && printf '%s\\n' '[Service]' "
                            f"'Environment=XDG_CONFIG_HOME={ON_BOX}/config XDG_CACHE_HOME={ON_BOX}/cache' > {DROPIN}; {RESTART}")
            mpv = Mpv(path)
            target = None
            for _ in range(20):
                target = next((t for t in api("GET", "/api/remote/targets") if t.get("deviceName") == "Bench"), None)
                if target:
                    break
                time.sleep(1)
            if not target:
                raise RuntimeError("the box never showed up as a target")
            while queue and time.monotonic() - started < HOLD - 120:
                library, label, media, file, mbps = queue.pop(0)
                row = {"library": library, "file": label, "mbps": mbps}
                try:
                    row |= play_one(api, mpv, lock, target["targetId"], media, file, seconds)
                except (RuntimeError, subprocess.TimeoutExpired) as e:
                    row["error"] = str(e).replace("\t", " ").replace("\n", " ")
                    try:
                        api("POST", f"/api/remote/{urllib.parse.quote(target['targetId'], safe='')}/command", {"action": "stop"})
                    except RuntimeError:
                        pass
                if mbps > NETWORK_SHARE * link[0]:
                    row["verdict"] = "network"
                line = "\t".join(str(row.get(c, "")) for c in COLUMNS)
                print(line, flush=True)
                out.write(line + "\n")
                out.flush()
                time.sleep(3)
    finally:
        zeros.shutdown()
        zeros.server_close()
        if forward:
            forward.terminate()
        box(lock, "sh", f"rm -rf {DROPIN} {ON_BOX}", check=False)
        box(lock, "restore", check=False)


def play(args):
    api = Api()
    api.login()
    queue = [t for t in titles(api) if not args.only or args.only in f"{t[0]}/{t[1]}"]
    print(f"{len(queue)} titles")
    lock_file = pathlib.Path.home() / ".cache/fliks-box.lock"
    # Built before the box is taken: `box run` then only has to copy it.
    heavy = shutil.which("fliks-heavy")
    subprocess.run([*([heavy] if heavy else []), str(BOX.parent / "build-pi.sh"), "-p", "fliks-tv", "--features", "dev"],
                   env=os.environ | {"PROFILE": "measure"}, check=True)
    link = []
    with open(BENCH / "results.tsv", "a") as out:
        out.write("\t".join(COLUMNS) + "\n")
        while queue:
            left = len(queue)
            with open(lock_file, "a") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                hold_box(api, lock, queue, args.seconds, out, link)
            if len(queue) == left:
                raise SystemExit("no title could be played in a whole hold")
            time.sleep(30)  # lets whoever waits for the box in
    print(BENCH / "results.tsv")


def main():
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("setup").add_argument("names", nargs="+")
    one = commands.add_parser("play")
    one.add_argument("--seconds", type=int, default=10, help="played before the counters are read")
    one.add_argument("--only", help="titles whose library/file holds this text")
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
