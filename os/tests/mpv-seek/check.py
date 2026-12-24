# A jump past the data of a cut file ends without reading it all; a whole file is never ended.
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
with open("whole.mkv", "rb") as whole, open("cut.mkv", "wb") as cut:
    cut.write(whole.read(size * 3 // 4))  # about 90 s of 120

served = 0


class Range(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        global served
        path = self.path.lstrip("/")
        total = os.path.getsize(path)
        asked = re.match(r"bytes=(\d+)-", self.headers.get("Range") or "")
        start = int(asked[1]) if asked else 0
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


def jump(name, to, ends, resume):
    """The place shown after a jump (None: the file ended) and the bytes it took."""
    global served
    handle = C.c_void_p(mpv.mpv_create())
    for key, value in {"vo": "null", "ao": "null", "config": "no", "demuxer-max-bytes": "4MiB",
                       "demuxer-lavf-o": RECONNECT, "stream-lavf-o": RECONNECT}.items():
        mpv.mpv_set_option_string(handle, key.encode(), value.encode())
    if resume:
        mpv.mpv_set_option_string(handle, b"start", str(to).encode())
    mpv.mpv_initialize(handle)

    def command(*args):
        mpv.mpv_command(handle, (C.c_char_p * (len(args) + 1))(*[a.encode() for a in args], None))

    served = 0
    command("loadfile", f"http://127.0.0.1:{server.server_port}/{name}")
    if not resume:
        wait(handle, (RESTART,))
        served = 0
        command("seek", str(to), "absolute+exact")
    shown = None
    if ends:
        # Its last picture may show on the way.
        while wait(handle, (RESTART, END)) != END:
            pass
    elif wait(handle, (RESTART, END)) == RESTART:
        value = mpv.mpv_get_property_string(handle, b"time-pos")
        shown = float(C.string_at(value))
        mpv.mpv_free(value)
    took = served
    mpv.mpv_terminate_destroy(handle)
    return shown, took


failed = False
# Bytes a jump past the data may take: the tail read and what is in flight.
FEW = 30 << 20
for name, to, resume, ends in [("cut.mkv", 110, False, True), ("cut.mkv", 110, True, True), ("cut.mkv", 60, False, False),
                               ("whole.mkv", 110, False, False), ("whole.mkv", 110, True, False)]:
    shown, took = jump(name, to, ends, resume)
    ok = took < FEW if ends else shown is not None and abs(shown - to) < 1
    failed |= not ok
    print(f"{'ok  ' if ok else 'FAIL'} {name} {'resume' if resume else 'jump'} to {to}: "
          f"{'ended' if shown is None else f'at {shown:.1f}'}, {took >> 20} MiB of {os.path.getsize(name) >> 20}")
sys.exit(failed)
