"""Capture the Herdr scene into captures/herdr/: screenshots of the real app. Run through
../capture.sh. The click points drawn over them are in segments/herdr.

A second Herdr window is started with its own home, core and cairn database, so the person's own
window is never touched. Nothing sends input events: a hook added to a copy of the cairn mod calls
the same functions the buttons call, and the video draws the pointer.
"""
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
D = Path("/private/tmp/cairn-demo/herdr")  # short: unix socket paths have a length limit
HOME = D / "home"
OUT = HERE.parent / "captures/herdr"
SIZE = (1640, 810)

env = {k: v for k, v in os.environ.items()
       if not k.startswith(("CLAUDE", "HC_", "CAIRN_", "AI_AGENT", "HERDR"))}
env.update(HERDR_APP_HOME=str(HOME), HC_SESSION="cairn-demo", XDG_STATE_HOME=str(D / "state"),
           XDG_CONFIG_HOME=str(D / "config"), CAIRN_DB=str(D / "cairn.db"),
           PATH=f"{D}/bin:{env['PATH']}")


def sh(*args, cwd=None, **extra):
    return subprocess.run(args, cwd=cwd, env={**env, **extra}, check=True, capture_output=True, text=True).stdout


def app(command, args=None):
    out = sh("herdr-app", "do", command, *([json.dumps(args)] if args else []))
    if '"error"' in out:
        raise RuntimeError(f"{command}: {out}")
    return json.loads(out)


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


def seed():
    """The sample project, its diagram already submitted so the panel starts with a baseline."""
    write(D / "bin/cairn", f'#!/bin/sh\nCAIRN_DB={D}/cairn.db exec {shutil.which("cairn")} "$@"\n')
    (D / "bin/cairn").chmod(0o755)
    repo = D / "work/shopfront"
    shutil.copytree(REPO / "demo/sample", repo / "docs", ignore=shutil.ignore_patterns("*.sh", "*.html"))
    sh("git", "init", "-q", "-b", "main", cwd=repo)
    sh("git", "add", "docs", cwd=repo)
    sh("git", "-c", "user.name=demo", "-c", "user.email=demo@example.com", "commit", "-q",
       "-m", "Initial commit", cwd=repo)
    flow = json.loads(sh("cairn", "--json", "submit", "docs/checkout-flow.mmd", cwd=repo, CAIRN_AUTHOR="claude"))["id"]
    plan = repo / "docs/plan.md"
    # Shortened so the Thread under "Comments" fits the panel without scrolling.
    text = plan.read_text().replace("cairn:FLOW", f"cairn:{flow}")
    text = text.replace("Move checkout to a single page and take card payments through one provider.\n\n", "")
    # At the root, so the commands typed in the narrowed terminal stay on one line.
    (repo / "plan.md").write_text(text[:text.index("\n## Risks")])


def configure():
    mod = HOME / "mods/cairn"
    shutil.copytree(REPO / "herdr/cairn/mods/cairn", mod)
    main = (mod / "main.js").read_text()

    def swap(text, old, new):
        assert text.count(old) == 1, old
        return text.replace(old, new)

    timer = "    cx.timer.every(POLL_MS, (cx) => this.refresh(cx));\n"
    main = swap(main, timer, timer + "    this.debugSeq = null; cx.timer.every(100, (cx) => cx.spawn((cx) => this.debugStep(cx)));\n")
    marker = "  // Runs cairn in the active space's folder"
    main = swap(main, marker, (HERE / "hook.js").read_text().replace("@dir@", str(D)) + marker)
    main = swap(main, '"@cairn@"', f'"{D}/bin/cairn"')
    main = swap(main, 'import { spaces,', 'import { readTextFile, spaces,')
    (mod / "main.js").write_text(main)
    # Colours of the video's style.
    write(HOME / "themes/signature.json", json.dumps({
        "background": "#101e30", "foreground": "#e7edf6", "selection": "#294063", "cursor": "#e3b341",
        "ansi": ["#26384f", "#f7768e", "#9ece6a", "#e3b341", "#7aa2f7", "#bb9af7", "#2ac3de", "#c7d3e6",
                 "#607290", "#ff9e64", "#73daca", "#f1c75a", "#7aa2f7", "#bb9af7", "#2ac3de", "#ffffff"],
        "colors": {"accent": "#e3b341", "working": "#e3b341"}}))
    write(HOME / "settings.json", json.dumps({"zoom": 1.2, "theme": "signature", "font": "Maple Mono NF",
                                              "ui_font": "Inter", "sounds": {"enabled": False}}))
    write(HOME / "shared.json", json.dumps({"frame.welcomed": "skipped"}))
    # Without this a fresh home announces "Updated to ..." over the window.
    version = sh("herdr-app", "--version").split()[-1]
    write(HOME / "update-notes.json", json.dumps({"last_run": version, "presented": [version]}))
    write(HOME / "window.json", json.dumps({"state": "windowed", "bounds": [60, 60, *SIZE]}))


def wire():
    """The layout and tab-bar button of herdr/README.md, in clones of the shipped ones."""
    app("layout.clone", {"name": "main", "as": "demo"})
    app("mod.clone", {"name": "tabs", "as": "demo-tabs"})
    path = HOME / "layouts/demo.json"
    layout = json.loads(path.read_text())

    def find(node, ident):
        if node.get("id") == ident:
            return node
        for child in node.get("children", []):
            if found := find(child, ident):
                return found

    find(layout, "tabs")["content"]["mod"] = "demo-tabs"
    find(layout, "panel-body")["children"].append({"id": "cairn", "type": "block", "content": {"mod": "cairn"}})
    find(layout, "panel")["size"] = {"px": 580}
    path.write_text(json.dumps(layout, indent=2))

    tabs_path = HOME / "mods/demo-tabs/main.js"
    tabs = tabs_path.read_text()
    for old, new in [
        ('?? ["files", "changes"];', '?? ["files", "changes"];\n    if (!enabled.includes("cairn")) enabled.push("cairn");'),
        ("      .when(w?.buttons,", """      .when(enabled.includes("cairn"), el => el.child(panelButton("cairn", "Cairn", "mods/cairn/cairn.svg")))
      .when(w?.buttons,"""),
    ]:
        assert tabs.count(old) == 1, old
        tabs = tabs.replace(old, new)
    tabs_path.write_text(tabs)
    app("layout.switch", {"name": "demo"})


def wait_for(done, what, seconds=30):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if done():
            return
        time.sleep(0.2)
    raise TimeoutError(what)


def mod(*op):
    """Calls the panel's hook and waits for it."""
    n = time.time_ns() // 1_000_000
    write(D / "cmd.json", json.dumps({"n": n, "op": op}))
    wait_for((D / f"done-{n}").exists, f"{op}")
    time.sleep(2)


def shot(name):
    time.sleep(1)
    sh("herdr-app", "shot", str(OUT / f"{name}.png"))


def main():
    subprocess.run(["hc", "server", "stop"], env=env, capture_output=True)
    shutil.rmtree(D, ignore_errors=True)
    shutil.rmtree(OUT, ignore_errors=True)
    OUT.mkdir(parents=True)
    seed()
    configure()
    repo = D / "work/shopfront"
    window = subprocess.Popen(["herdr-app"], env=env, cwd=repo,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        wait_for(lambda: subprocess.run(["herdr-app", "status"], env=env, capture_output=True).returncode == 0,
                 "the window")
        time.sleep(3)
        wire()
        space = app("space.new", {"name": "shopfront", "folder": str(repo),
                                  "argv": ["bash", "--noprofile", "--norc"]})
        time.sleep(1)

        def send(command):
            sh("hc", "send", space["terminal"], command)

        send("PS1=$'\\n\\001\\e[33;1m\\002❯\\001\\e[0m\\002 '; export CAIRN_AUTHOR=claude; clear")
        time.sleep(3)
        shot("terminal")
        app("layout.select", {"stack": "panel-body", "child": "cairn"})
        app("layout.show", {"id": "panel"})
        # The panel's first look at the space is its silent baseline.
        time.sleep(7)
        shot("panel")
        send("cairn submit plan.md")
        time.sleep(8)
        # A picture loads on the first frame that asks for it and shows on the next.
        sh("herdr-app", "shot", str(D / "first-frame.png"))
        shot("opened")
        mod("section", "Checkout rewrite > Rollout")
        shot("composer")
        mod("type", "5% is too many for payments. Start at 1%.")
        shot("typed")
        mod("send")
        time.sleep(3)
        shot("posted")
        plan = json.loads(sh("cairn", "--json", "list", "--kind", "markdown", cwd=repo))["artifacts"][0]["id"]
        path = repo / "plan.md"
        path.write_text(path.read_text().replace("5% of carts", "1% of carts"))
        # The agent revises from its own session; the terminal on screen is left as it was.
        sh("cairn", "edit", plan, "plan.md", "--base", "1", "--addresses", "1", cwd=repo, CAIRN_AUTHOR="claude")
        time.sleep(8)
        shot("revised")
        mod("resolve")
        time.sleep(3)
        shot("resolved")
        errors = json.loads(sh("herdr-app", "status"))["errors"]
        if errors:
            raise RuntimeError(f"Herdr reported: {errors}")
    finally:
        window.terminate()
        window.wait(timeout=10)
        subprocess.run(["hc", "server", "stop"], env=env, capture_output=True)
        shutil.rmtree(D, ignore_errors=True)
    print(f"  {len(list(OUT.glob('*.png')))} screenshots")


sys.exit(main())
