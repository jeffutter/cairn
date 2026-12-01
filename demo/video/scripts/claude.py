"""The whole review loop with the real Claude Code CLI: it submits a plan and waits, a reviewer
comments in the web UI (screenshots), Claude revises and replies, and the reviewer resolves.

Writes captures/claude (the terminal), captures/web-review and captures/web-resolve (the browser).
"""
import json
import subprocess
import sys
import time
from pathlib import Path

VIDEO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(VIDEO))
from serve import serve  # noqa: E402
from web import Browser  # noqa: E402

COLS, ROWS = 108, 23
DEMO = "repo"
SEED = "claude"
FONT_SIZE = 22

DB = VIDEO.parent / ".work/cairn.db"
WAITING = "comment list .*--wait"
HEADING = "[...document.querySelectorAll('.bc')].find(b => b.querySelector('h2')?.textContent.trim() === '{}')"


def cairn(*args):
    return json.loads(subprocess.run(["cairn", "--db", str(DB), "--json", *args], check=True,
                                     capture_output=True, text=True).stdout)


def until(done, what, seconds=150):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if value := done():
            return value
        time.sleep(0.3)
    raise RuntimeError(f"Claude never {what}: record again")


def signal(name):
    return subprocess.run(["pkill", f"-{name}", "-f", WAITING]).returncode == 0


def plan(rev=None):
    for a in cairn("list", "--all-projects")["artifacts"]:
        if a["kind"] == "markdown" and (rev is None or a["latest_revision"] >= rev):
            return a["id"]
    return None


def review(url, artifact):
    """The reviewer comments on a line and on a section."""
    web = Browser("review")
    web.open(f"{url}/a/{artifact}")
    web.shot("page")
    web.show(HEADING.format("Rollout"))
    line = ("(() => { const li = " + HEADING.format("Rollout") + ".closest('.blk'); "
            "const next = li.nextElementSibling; return [...next.querySelectorAll('button.ln')][0] })()")
    web.click("rollout", line)
    web.fill("document.querySelector('form.compose textarea')", "5% is too many for payments. Start at 1%.")
    web.click("line-typed", "document.querySelector('form.compose button[type=submit]')")
    web.show(HEADING.format("Payments"))
    web.click("line-posted", HEADING.format("Payments") + ".querySelector('button.addsec')")
    web.fill("document.querySelector('form.compose textarea')", "Don't retry a hard decline. Only network errors.")
    web.click("section-typed", "document.querySelector('form.compose button[type=submit]')")
    web.shot("section-posted")
    web.close()


def resolve(url, artifact):
    """The reviewer reads the new Revision and resolves a Thread."""
    web = Browser("resolve")
    web.open(f"{url}/a/{artifact}")
    # The Section Thread keeps its place under the heading in the new Revision.
    thread = "document.querySelector('.thr .thread')"
    button = f"[...{thread}.querySelectorAll('button')].find(b => b.textContent === 'Resolve')"
    web.show(thread, 200)
    web.click("replied", button)
    # Hold the same place on the page, whatever the swap did to the scroll position.
    web.show(HEADING.format("Payments"), 120)
    web.shot("resolved")
    web.close()


def run(t):
    with serve(DB) as url:
        t.run("D=$PWD; source ../env.sh; source $D/prompt.sh; clear")
        t.run("claude")
        t.wait("don't ask on", 60)
        t.sleep(1)
        t.show()
        t.sleep(0.7)
        t.type("Get my review of docs/plan.md with the diagram in docs/checkout-flow.mmd embedded in it. "
               "Wait for my comments, then address them.", 0.026)
        t.sleep(0.4)
        t.key("enter")
        t.sleep(4)
        # The thinking is cut: show again once Claude is waiting on the reviewer.
        t.hide()
        artifact = until(plan, "submitted the plan")
        until(lambda: subprocess.run(["pgrep", "-f", WAITING], capture_output=True).returncode == 0, "waited for comments")
        time.sleep(1.5)
        t.show()
        t.sleep(3.5)
        t.mark("waiting")
        t.hide()
        # Frozen while the browser comments, so one wait returns both Threads.
        if not signal("STOP"):
            raise RuntimeError("Claude stopped waiting before the review: record again")
        try:
            review(url, artifact)
        finally:
            signal("CONT")
        t.show()
        t.sleep(2.5)
        t.hide()
        until(lambda: plan(2), "revised the plan")
        time.sleep(1)
        t.show()
        t.sleep(6)
        t.hide()
        threads = cairn("comment", "list", artifact, "--all")["threads"]
        if len(threads) != 2 or not all(th["replies"] for th in threads):
            raise RuntimeError("Claude did not address both comments: record again")
        resolve(url, artifact)
