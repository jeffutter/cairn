#!/usr/bin/env bash
# PROTOTYPE spike, wipe me. Generate deterministic audio fixtures for CAI-1.
# Run from anywhere; writes into ./fixtures next to this script. Requires ffmpeg.
# Byte sizes stay comparable because these exact commands are recorded in README.md
# and the whole fixtures/ dir is rsynced to the macOS host before cross-platform runs.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
OUT="$HERE/fixtures"
mkdir -p "$OUT"
FFMPEG="${FFMPEG:-ffmpeg}"

# 2 s, 440 Hz sine, -6 dBFS, 48 kHz stereo PCM. Used by most runs.
$FFMPEG -y -f lavfi -i "sine=frequency=440:beep_factor=0:sample_rate=48000" \
    -af "volume=0.5" -t 2 -ac 2 -c:a pcm_s16le "$OUT/tone48.wav" >/dev/null 2>&1

# 2 s, 440 Hz sine, 44.1 kHz mono. Forces the rubato resample path.
$FFMPEG -y -f lavfi -i "sine=frequency=440:sample_rate=44100" \
    -af "volume=0.5" -t 2 -ac 1 -c:a pcm_s16le "$OUT/tone44.wav" >/dev/null 2>&1

# 10 min, 440 Hz + 880 Hz two-tone, 48 kHz stereo. The perf fixture.
$FFMPEG -y -f lavfi -i "sine=frequency=440:sample_rate=48000" \
    -f lavfi -i "sine=frequency=880:sample_rate=48000" \
    -filter_complex "[0][1]amix=inputs=2,volume=0.7,pan=stereo|c0=c0|c1=c0[a]" \
    -map "[a]" -t 600 -ac 2 -c:a pcm_s16le "$OUT/long10.wav" >/dev/null 2>&1

# The same 48 kHz stereo tone rewrapped in each container under test.
$FFMPEG -y -i "$OUT/tone48.wav" -c:a libmp3lame -q:a 2 "$OUT/tone48.mp3" >/dev/null 2>&1
$FFMPEG -y -i "$OUT/tone48.wav" -c:a flac            "$OUT/tone48.flac" >/dev/null 2>&1
$FFMPEG -y -i "$OUT/tone48.wav" -c:a libvorbis -q:a 5 "$OUT/tone48.ogg" >/dev/null 2>&1

# Raw interleaved little-endian s16 PCM, 48 kHz stereo, 2 s. Byte-deterministic
# input for the encoder-only cross-platform check (no decoder in the loop).
$FFMPEG -y -i "$OUT/tone48.wav" -f s16le -acodec pcm_s16le "$OUT/tone48.p16" >/dev/null 2>&1

echo "fixtures written to $OUT:"
ls -la "$OUT"
