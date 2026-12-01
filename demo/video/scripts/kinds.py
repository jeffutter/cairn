"""One Artifact of each Kind in the web UI. Writes captures/web-kinds."""
import json
import subprocess
import sys
from pathlib import Path

VIDEO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(VIDEO))
from serve import serve  # noqa: E402
from web import Browser  # noqa: E402

# No terminal is shown: the session only gives record.py something to record.
COLS, ROWS = 40, 6
SEED = "kinds"

DB = Path("/private/tmp/cairn-demo/.work/cairn.db")


def run(t):
    listed = subprocess.run(["cairn", "--db", str(DB), "--json", "list", "--all-projects"],
                            check=True, capture_output=True, text=True).stdout
    ids = {a["kind"]: a["id"] for a in json.loads(listed)["artifacts"]}
    with serve(DB) as url:
        web = Browser("kinds")
        web.open(url)
        web.click("list", f"document.querySelector('a[href=\"/a/{ids['diagram']}\"]')")
        for kind in ("diagram", "image", "html", "markdown"):
            web.open(f"{url}/a/{ids[kind]}")
            if kind == "markdown":
                web.show("document.querySelector('audio')", 330)
            web.shot(kind)
        web.close()
    t.show()
    t.sleep(0.2)
