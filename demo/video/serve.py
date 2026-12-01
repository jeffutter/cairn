"""Runs `cairn serve` on the demo database for the length of a capture."""
import contextlib
import subprocess
import time

# Not cairn's default port, so a server you already run is left alone.
PORT = 7890


@contextlib.contextmanager
def serve(db):
    server = subprocess.Popen(["cairn", "--db", str(db), "serve", "--port", str(PORT)],
                              stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    try:
        for _ in range(100):
            if server.poll() is not None:
                raise RuntimeError(f"cairn serve exited: {server.stderr.read()}")
            if subprocess.run(["cairn", "--db", str(db), "status"], capture_output=True).returncode == 0:
                break
            time.sleep(0.1)
        yield f"http://127.0.0.1:{PORT}"
    finally:
        server.terminate()
        server.wait(timeout=10)
