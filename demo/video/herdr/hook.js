  // Capture hook, added to the copy of the mod that herdr/capture.py runs. Never part of the mod.
  async debugStep(cx) {
    const raw = await readTextFile("@dir@/cmd.json");
    if (!raw) return;
    const cmd = JSON.parse(raw);
    if (cmd.n === this.debugSeq) return;
    this.debugSeq = cmd.n;
    const [op, a] = cmd.op;
    const d = this.detail, id = this.view;
    // Each branch is the body of the button the video shows being clicked.
    if (op === "section") this.openComposer(["section", a], (text, cx) => this.write(["add", `${id}@${d.rev}`, "--section", a, "--", text], id, cx), cx);
    else if (op === "type") { this.input.set_value(a); this.drafts.set(this.composer.key, a); }
    else if (op === "send") this.sendComposer(cx);
    else if (op === "resolve") { const th = String(this.threads[0].id); cx.spawn(async (cx) => { await this.write(["resolve", th], id, cx); }); }
    cx.notify();
    // A new name each time: Herdr refuses to overwrite a file something else has changed.
    await writeTextFile(`@dir@/done-${cmd.n}`, "");
  }
