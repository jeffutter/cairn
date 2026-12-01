"""record.py SCRIPT OUT: run a capture script in a pseudo-terminal and write the frames it shows.

A capture script sets COLS and ROWS (and optionally SEED, DEMO="repo" and FONT_SIZE) and defines
run(t). The session is saved as an asciicast, rendered by `agg`, and split into one PNG per change
plus manifest.json saying when each appears.
"""
import codecs
import fcntl
import json
import os
import pty
import re
import runpy
import select
import signal
import struct
import subprocess
import sys
import termios
import threading
import time
from pathlib import Path

# Matches styles/signature/tokens.css.
THEME = {"fg": "#e7edf6", "bg": "#101e30", "palette": ":".join([
    "#26384f", "#f7768e", "#9ece6a", "#e3b341", "#7aa2f7", "#bb9af7", "#2ac3de", "#c7d3e6",
    "#607290", "#ff9e64", "#73daca", "#f1c75a", "#7aa2f7", "#bb9af7", "#2ac3de", "#ffffff"])}
KEYS = {"enter": "\r", "escape": "\x1b", "tab": "\t", "ctrl-c": "\x03", "page-down": "\x1b[6~"}
ANSI = re.compile(r"\x1b(\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(\x07|\x1b\\)|.)")


class Terminal:
    def __init__(self, cols, rows, env):
        self.cols, self.rows = cols, rows
        self.events, self.seen, self.marks = [], "", {}
        self.hidden_since = time.monotonic()
        self.skipped, self.start = 0.0, time.monotonic()
        self.lock = threading.Lock()
        pid, self.fd = pty.fork()
        if pid == 0:
            os.execvpe("bash", ["bash", "--noprofile", "--norc", "-i"], env)
        self.pid = pid
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    # The recording's clock stands still while hidden: that output still happens, at one instant.
    def _now(self):
        at = self.hidden_since if self.hidden_since is not None else time.monotonic()
        return at - self.start - self.skipped

    def _read(self):
        decode = codecs.getincrementaldecoder("utf-8")("replace").decode
        while True:
            if not select.select([self.fd], [], [], 0.05)[0]:
                continue
            try:
                data = os.read(self.fd, 65536)
            except OSError:
                return
            if not data:
                return
            text = decode(data)
            if "\x1b[6n" in text:
                os.write(self.fd, b"\x1b[1;1R")
            # agg draws a stray mark for a no-break space, which Claude Code prints after its prompt.
            text = text.replace("\u00a0", " ")
            with self.lock:
                self.events.append([round(self._now(), 4), "o", text])
                self.seen += text

    def show(self):
        with self.lock:
            self.skipped += time.monotonic() - self.hidden_since
            self.hidden_since = None

    def hide(self):
        with self.lock:
            self.hidden_since = time.monotonic()

    def mark(self, name):
        """Names this moment, so a scene can change its headline on it."""
        self.marks[name] = round(self._now(), 4)

    def sleep(self, seconds):
        time.sleep(seconds)

    def key(self, name):
        os.write(self.fd, KEYS.get(name, name).encode())

    def type(self, text, delay=0.03):
        for char in text:
            os.write(self.fd, char.encode())
            time.sleep(delay)

    def run(self, command):
        """Types a command at once and presses Enter, for hidden setup."""
        self.type(command, 0.001)
        self.key("enter")
        time.sleep(0.4)

    def wait(self, text, timeout=120):
        """Waits for `text` in new output, ignoring escape codes and spacing."""
        want = "".join(text.split())
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            with self.lock:
                if want in "".join(ANSI.sub("", self.seen).split()):
                    return
            time.sleep(0.1)
        raise TimeoutError(f"never saw {text!r}")

    def close(self):
        with self.lock:
            end = round(self._now(), 4)
        os.kill(self.pid, signal.SIGKILL)
        self.reader.join(timeout=2)
        # Drop what was printed after the last visible moment, and pin the length.
        return [e for e in self.events if e[0] < end] + [[end, "o", ""]], end


def main():
    script, out = Path(sys.argv[1]), Path(sys.argv[2])
    spec = runpy.run_path(str(script))
    env = {k: v for k, v in os.environ.items()
           if not re.match(r"CLAUDE|HC_|CAIRN_|AI_AGENT|HERDR", k)}
    env.update(TERM="xterm-256color", COLORTERM="truecolor")
    terminal = Terminal(spec["COLS"], spec["ROWS"], env)
    time.sleep(0.5)
    try:
        spec["run"](terminal)
    finally:
        events, length = terminal.close()
    out.mkdir(parents=True)
    cast = out / "session.cast"
    header = {"version": 2, "width": terminal.cols, "height": terminal.rows, "theme": THEME}
    cast.write_text("\n".join(json.dumps(x) for x in [header, *events]) + "\n")
    gif = out / "session.gif"
    subprocess.run(
        ["agg", "--font-dir", os.environ["MAPLE_FONT_DIR"], "--font-family", "Maple Mono NF",
         # Twice the size it is shown at, so text stays sharp.
         "--font-size", str(2 * spec.get("FONT_SIZE", 23)), "--line-height", "1.3",
         "--idle-time-limit", "3600", "--fps-cap", "30", "--last-frame-duration", "0.1",
         "--quiet", str(cast), str(gif)], check=True)
    times = subprocess.run(
        ["ffprobe", "-v", "error", "-show_entries", "frame=pts_time", "-of", "csv=p=0", str(gif)],
        check=True, capture_output=True, text=True).stdout.split()
    subprocess.run(["ffmpeg", "-loglevel", "error", "-i", str(gif), "-fps_mode", "passthrough",
                    "-start_number", "0", str(out / "%04d.png")], check=True)
    frames = [{"t": float(t.strip(",")), "file": f"{i:04d}.png"} for i, t in enumerate(times)]
    (out / "manifest.json").write_text(json.dumps({"frames": frames, "marks": terminal.marks}))
    gif.unlink()
    print(f"  {len(frames)} frames, {length:.1f}s")


main()
