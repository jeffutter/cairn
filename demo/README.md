# Cairn demo

One silent video, composed with [videowright](video/videos/demo/PLAN.md) from recordings of the real binary: [`video/exports/cairn-demo.mp4`](video/exports/cairn-demo.mp4). On-screen headlines explain each part.

Everything runs against throwaway databases and git repositories, so your real artifacts are never touched.

## Rebuild

Two steps: record the captures, then render them. Run from the repository root.

```sh
nix develop .#demo -c demo/video/capture.sh        # all captures into demo/video/captures/
cd demo/video
videowright init                                    # once per checkout
mkdir -p exports                                    # the render fails with EPIPE without it
videowright render videos/demo/timeline.ts --output exports/cairn-demo.mp4
```

`videowright` (0.4.1 here) is not part of the demo shell, so install it yourself, with `ffmpeg`. `agent-browser` is in the shell, but needs its browser once: `agent-browser install`.

`capture.sh NAME...` records only those captures; the names are the files in `video/scripts/`, plus `herdr`. Captures are not committed. The rendered video is.

Two captures need more than the demo shell:

- **`claude`** runs the real Claude Code CLI as Haiku, and records the web review of what it submitted. It needs `claude` signed in, and the sample project trusted once: `demo/seed.sh claude && source demo/env.sh && claude`, accept the prompt, then `/exit`. The `claude` function in `env.sh` sandboxes it: file, Bash and Skill tools only, `cairn` commands and edits inside the sample project only, no user settings or MCP servers. Claude does not take the same path every time; a take that does not wait for comments and address both fails, so run it again.
- **`herdr`** needs macOS with Herdr installed. It opens a second Herdr window with its own data and closes it again. It sends no input: a hook in a copy of the mod calls the same functions the buttons call, and the video draws the pointer.

Captures use port 7890, so a `cairn serve` on the default port is left alone.

After recording again, watch the result. The headline times in `video/segments/claude` and the click points in `video/segments/herdr` are fixed numbers that a new recording can drift from. Click points in the browser scenes come from the capture itself.

## Layout

- `seed.sh`, `env.sh`, `sample/`: the sample project, and the variables that point cairn at a throwaway database.
- `video/scripts/*.py`: one capture each. `video/record.py` records the terminal session and renders its frames with `agg`; `video/web.py` takes the browser screenshots.
- `video/herdr/`: the Herdr screenshots.
- `video/segments/`, `video/components/`: the scenes. `video/videos/demo/timeline.ts` orders them.
- `video/styles/signature/`: colours and fonts, shared in look with the scree demo.

## Publishing

The top-level README plays a copy uploaded to GitHub, because GitHub does not play a video file from the repository inside a README. After a new render, drag `video/exports/cairn-demo.mp4` into a comment box or the web editor, and put the `https://github.com/user-attachments/assets/...` URL it gives under "Demo" in the top-level README.

`docs/images/review.png` in the top-level README is cropped from the `web-resolve/replied.png` capture:

```sh
ffmpeg -y -i demo/video/captures/web-resolve/replied.png -vf "crop=1840:1030:502:0" docs/images/review.png
```
