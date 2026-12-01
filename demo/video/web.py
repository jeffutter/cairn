"""A headless browser on the cairn web UI: screenshots for the video, and where each click lands.

A capture writes captures/web-<name>/<shot>.png and clicks.json, which maps a shot to the point the
viewer sees clicked before the next shot appears. Points come from the page, so they cannot drift.
"""
import json
import shutil
import subprocess
import time
from pathlib import Path

# The size the video shows the page at (see segments/web*). Screenshots are taken at twice the
# density, so UI text stays sharp.
WIDTH, HEIGHT, ZOOM = 1640, 758, 1.4


class Browser:
    def __init__(self, name):
        self.out = Path(__file__).resolve().parent / "captures" / f"web-{name}"
        shutil.rmtree(self.out, ignore_errors=True)
        self.out.mkdir(parents=True)
        self.clicks = {}
        self.session = f"cairn-demo-{name}"
        self.run("open", "about:blank")
        self.run("set", "viewport", str(round(WIDTH / ZOOM)), str(round(HEIGHT / ZOOM)), "2")
        self.run("set", "media", "dark")

    def run(self, *args):
        done = subprocess.run(["agent-browser", "--session", self.session, *args],
                              capture_output=True, text=True, timeout=60)
        if done.returncode:
            raise RuntimeError(f"agent-browser {args}: {done.stdout}{done.stderr}")
        return done.stdout

    def js(self, source):
        return json.loads(self.run("eval", source))

    def open(self, url):
        self.run("open", url)
        time.sleep(1.5)

    def shot(self, name):
        time.sleep(0.6)
        self.run("screenshot", str(self.out / f"{name}.png"))

    def show(self, element, top=90):
        """Scrolls so the element (a JS expression) sits `top` page pixels below the top."""
        self.js(f"(() => {{ const e = {element}; scrollBy(0, e.getBoundingClientRect().top - {top}); return 1 }})()")

    def click(self, shot, element):
        """Screenshots `shot`, notes where the element is in it, then clicks the element."""
        self.shot(shot)
        x, y = self.js(f"(() => {{ const r = ({element}).getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2] }})()")
        self.clicks[shot] = [round(x * ZOOM), round(y * ZOOM)]
        self.js(f"(() => {{ ({element}).click(); return 1 }})()")
        time.sleep(1.2)

    def fill(self, element, text):
        self.js(f"(() => {{ const e = {element}; e.focus(); e.value = {json.dumps(text)}; return 1 }})()")

    def close(self):
        (self.out / "clicks.json").write_text(json.dumps(self.clicks))
        self.run("close")
