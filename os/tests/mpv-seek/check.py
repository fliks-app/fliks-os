# A jump past the data of a cut file ends without reading it all; no other jump is ended or reads its tail.
import ctypes as C, http.server, os, re, subprocess, sys, tempfile, threading, time

mpv = C.CDLL(sys.argv[1])
mpv.mpv_create.restype = C.c_void_p
mpv.mpv_wait_event.restype = C.c_void_p
mpv.mpv_wait_event.argtypes = [C.c_void_p, C.c_double]
mpv.mpv_get_property_string.restype = C.c_void_p
mpv.mpv_get_property_string.argtypes = [C.c_void_p, C.c_char_p]
mpv.mpv_free.argtypes = [C.c_void_p]
END, RESTART = 7, 21
# The app's (crates/tv/src/video/mod.rs).
RECONNECT = ("reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_on_http_error=%7%4xx,5xx,"
             "reconnect_delay_max=30")

os.chdir(tempfile.mkdtemp())
subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=25", "-t", "120",
                "-c:v", "libx264", "-preset", "ultrafast", "-g", "50", "-b:v", "8M", "-minrate", "8M", "-maxrate", "8M",
                "-bufsize", "8M", "-x264-params", "nal-hrd=cbr", "made.mkv"], check=True)
# The size in the header stays known, the index goes: what a cut leaves of a film.
subprocess.run(["mkvmerge", "-q", "--no-cues", "-o", "whole.mkv", "made.mkv"], check=True)
size = os.path.getsize("whole.mkv")
with open("whole.mkv", "rb") as whole:
    data = whole.read()
with open("cut.mkv", "wb") as cut:
    cut.write(data[:size * 3 // 4])  # about 90 s of 120
# Written to a pipe: no index, and a size left unknown in the header.
with open("piped.mkv", "wb") as piped:
    subprocess.run(["ffmpeg", "-v", "error", "-i", "made.mkv", "-c", "copy", "-f", "matroska", "-"], stdout=piped, check=True)

TAIL = 16 << 20
served = 0
asked_at = []


class Range(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        global served
        path = self.path.lstrip("/")
        total = os.path.getsize(path)
        asked = re.match(r"bytes=(\d+)-", self.headers.get("Range") or "")
        start = int(asked[1]) if asked else 0
        asked_at.append(start)
        if start >= total:
            self.send_response(416)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        self.send_response(206 if asked else 200)
        self.send_header("Content-Length", str(total - start))
        if asked:
            self.send_header("Content-Range", f"bytes {start}-{total - 1}/{total}")
        self.end_headers()
        with open(path, "rb") as f:
            f.seek(start)
            try:
                while chunk := f.read(65536):
                    self.wfile.write(chunk)
                    served += len(chunk)
            except OSError:
                self.close_connection = True

    def log_message(self, *args):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Range)
threading.Thread(target=server.serve_forever, daemon=True).start()


def wait(handle, wanted):
    """The first of these events, within 20 s."""
    until = time.monotonic() + 20
    while time.monotonic() < until:
        event = C.cast(mpv.mpv_wait_event(handle, 1.0), C.POINTER(C.c_int))[0]
        if event in wanted:
            return event
    sys.exit("no answer from mpv")


class Player:
    def __init__(self, name, start=None, **extra):
        self.name = name
        self.handle = C.c_void_p(mpv.mpv_create())
        options = {"vo": "null", "ao": "null", "config": "no", "demuxer-max-bytes": "4MiB",
                   "demuxer-max-back-bytes": "0", "demuxer-lavf-o": RECONNECT, "stream-lavf-o": RECONNECT}
        if start is not None:
            options["start"] = str(start)
        for key, value in (options | extra).items():
            mpv.mpv_set_option_string(self.handle, key.encode(), value.encode())
        mpv.mpv_initialize(self.handle)
        self.command("loadfile", f"http://127.0.0.1:{server.server_port}/{name}")

    def command(self, *args):
        mpv.mpv_command(self.handle, (C.c_char_p * (len(args) + 1))(*[a.encode() for a in args], None))

    def wait(self, ends):
        """The place shown, or None once the file has ended."""
        if ends:
            # Its last picture may show on the way.
            while wait(self.handle, (RESTART, END)) != END:
                pass
            return None
        if wait(self.handle, (RESTART, END)) == END:
            return None
        value = mpv.mpv_get_property_string(self.handle, b"time-pos")
        if not value:
            return None
        shown = float(C.string_at(value))
        mpv.mpv_free(value)
        # A picture and then the end at once is an end too.
        time.sleep(0.5)
        return None if mpv.mpv_get_property_string(self.handle, b"path") is None else shown

    def jump(self, to, ends=False, how="exact"):
        self.mark()
        self.command("seek", str(to), f"absolute+{how}")
        return self.wait(ends)

    def mark(self):
        global served
        served = 0
        asked_at.clear()

    def close(self):
        mpv.mpv_terminate_destroy(self.handle)


failed = False
# Bytes a jump past the data may take: the tail read and what is in flight.
FEW = 30 << 20


def check(label, player, to, shown, ends=False, tail=None):
    """`tail`: whether the jump read the file's last bytes apart, when that matters."""
    global failed
    size = os.path.getsize(player.name)
    read_tail = any(abs(at - (size - TAIL)) < 1 << 20 for at in asked_at)
    ok = served < FEW if ends else shown is not None and abs(shown - to) < 1
    ok &= tail is None or read_tail == tail
    failed |= not ok
    print(f"{'ok  ' if ok else 'FAIL'} {label} to {to}: {'ended' if shown is None else f'at {shown:.1f}'}, "
          f"{served >> 20} MiB of {size >> 20}{', tail read' if read_tail else ''}")


def one(name, to, ends=False, resume=False, tail=None):
    player = Player(name, to if resume else None)
    if resume:
        player.mark()
        shown = player.wait(ends)
    else:
        player.wait(False)
        shown = player.jump(to, ends)
    check(f"{name} {'resume' if resume else 'jump'}", player, to, shown, ends, tail)
    player.close()


one("cut.mkv", 110, ends=True)
one("cut.mkv", 110, ends=True, resume=True)
one("whole.mkv", 110)
one("whole.mkv", 110, resume=True)
one("piped.mkv", 110, tail=False)
one("piped.mkv", 110, resume=True, tail=False)

# A cut file, inside its data: back over what was read costs no tail read, walking forward does.
player = Player("cut.mkv", cache="no")
player.wait(False)
time.sleep(5)
check("cut.mkv jump back", player, 1, player.jump(1), tail=False)
check("cut.mkv jump", player, 40, player.jump(40), tail=True)
player.close()

# Past the data, the place shown is its end; back from there, a keyframe never read yet is found.
player = Player("cut.mkv", **{"keep-open": "yes"})
player.wait(False)
check("cut.mkv jump past, kept open", player, 90, player.jump(110))
check("cut.mkv and back", player, 40, player.jump(40, how="keyframes"))
player.close()

# A file still being written: what arrived since a jump is there for the next one.
with open("grow.mkv", "wb") as grow:
    grow.write(data[:size // 2])  # about 60 s
player = Player("grow.mkv")
player.wait(False)
check("grow.mkv jump", player, 30, player.jump(30))
with open("grow.mkv", "ab") as grow:
    grow.write(data[size // 2:size * 9 // 10])
check("grow.mkv grown, jump back", player, 5, player.jump(5))  # the new size is read with it
check("grow.mkv grown, jump", player, 80, player.jump(80))
player.close()
sys.exit(failed)
