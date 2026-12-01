#!/usr/bin/env bash
# media.sh DIR: write the binary sample files of the `kinds` stage into DIR.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
mkdir -p "$1"
out="$(cd "$1" && pwd)"
cp "$here/prototype.html" "$out/"
# The image is a screenshot of the page shown after paying.
browser() { agent-browser --session cairn-demo-media "$@" >/dev/null; }
browser open "file://$here/confirmation.html"
browser set viewport 860 500 1
browser reload
browser screenshot "$out/confirmation.png"
browser close
ffmpeg -loglevel error -y -f lavfi -i "sine=frequency=330:duration=124" -ac 1 "$out/walkthrough.wav"
