#!/usr/bin/env bash
# PROTOTYPE spike, wipe me. CAI-1 end-to-end: regenerate fixtures, run every
# experiment, and write out/results.txt containing each byte size, RSS figure and
# wall-clock number quoted in docs/adr/0010-audio-codec.md.
#
# Usage: bash .wayfinder/assets/audio-spike/run.sh
# Requires: cargo, ffmpeg/ffprobe on PATH. Determinism layer B (macOS) is a
# separate manual step documented in README.md (rsync to `work`, compare sha256).
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$HERE"
BIN=./target/release/audio-spike
OUT=out
mkdir -p "$OUT" "$OUT/bad"

echo "== build =="
cargo build --release

echo "== fixtures =="
bash fixtures.sh

# ---------------------------------------------------------------- criterion 1
echo "== c1 decode (symphonia feature list: wav flac ogg vorbis pcm mp3) =="
$BIN decode fixtures/tone48.wav fixtures/tone48.mp3 fixtures/tone48.flac \
             fixtures/tone48.ogg fixtures/tone44.wav

# ---------------------------------------------------------------- criterion 2
echo "== c2 encode candidates vs ffmpeg libvorbis reference (same PCM) =="
ffmpeg -y -i fixtures/tone48.wav -c:a libopus   -b:a 64k -application audio "$OUT/ref_libopus.opus" >/dev/null 2>&1
ffmpeg -y -i fixtures/tone48.wav -c:a libvorbis -q:a 5   "$OUT/ref_vorbis.ogg"  >/dev/null 2>&1
$BIN wav2opus fixtures/tone48.wav "$OUT/tone48_roopus.opus" >/dev/null
for f in "$OUT/tone48_roopus.opus" "$OUT/ref_libopus.opus" "$OUT/ref_vorbis.ogg"; do
  printf 'container_bytes=%s\t%s\n' "$(stat -c %s "$f")" "$f"
done
$BIN rms fixtures/tone48.wav "$OUT/tone48_roopus.opus"
$BIN rms fixtures/tone48.wav "$OUT/ref_libopus.opus"
$BIN rms fixtures/tone48.wav "$OUT/ref_vorbis.ogg"

# ---------------------------------------------------------------- criterion 3
echo "== c3 perf: 10-min 48k stereo full pipeline (budget 512 MiB / 60 s) =="
$BIN wav2opus fixtures/long10.wav "$OUT/long10.opus" --time

# ---------------------------------------------------------------- criterion 4
echo "== c4 fuzz: malformed fixtures -> errors, not panics/hangs =="
rm -f "$OUT/bad"/*.bin
python3 - "$OUT" <<'PY'
import os,struct,sys
out=sys.argv[1]; d=os.path.join(out,'bad'); os.makedirs(d,exist_ok=True)
def rd(p): return open(p,'rb').read()
opus=rd(os.path.join(out,'tone48_roopus.opus')); wav=rd('fixtures/tone48.wav')
ogg=rd('fixtures/tone48.ogg'); flac=rd('fixtures/tone48.flac'); mp3=rd('fixtures/tone48.mp3')
def w(n,b): open(os.path.join(d,n),'wb').write(b)
for name,buf in [('opus',opus),('wav',wav),('ogg',ogg),('flac',flac),('mp3',mp3)]:
    w(f'trunc_{name}.bad.bin', buf[:len(buf)//3]); w(f'tiny_{name}.bad.bin', buf[:8])
for off in (0,6,22,37):
    b=bytearray(opus); b[off]^=0xFF; w(f'flip{off}.bad.bin',bytes(b))
b=bytearray(wav); b[40]^=0xFF; w('flip40_wav.bad.bin',bytes(b))
w('garbage.bad.bin', os.urandom(4096)); w('zeros.bad.bin', bytes(8192))
def page(serial,seq,gp,body,flags):
    segs=[]; n=len(body)
    while n>=255: segs.append(255); n-=255
    segs.append(n)
    return b'OggS'+bytes([0,flags])+struct.pack('<q',gp)+struct.pack('<III',serial,seq,len(segs))+bytes(segs)+body
ser=0xC0DE_C0DE; big=bytes(range(256))*255; pages=[page(ser,0,0,big[:65024],0x02)]
for i in range(1,40): pages.append(page(ser,i,-1,big,0x01))
pages.append(page(ser,40,48000,b'\x00'*10,0x04)); w('continued.bad.bin', b''.join(pages))
print("bad fixtures:", len(os.listdir(d)))
PY
$BIN fuzz "$OUT/bad"

# ---------------------------------------------------------------- criterion 5
echo "== c5 determinism layer A (ropus only, identical raw PCM) =="
$BIN pcm2opus fixtures/tone48.p16 "$OUT/det_pcm.opus" 48000 2 >/dev/null
sha256sum "$OUT/det_pcm.opus"
echo "   (layer B: same WAV through full pipeline, Linux vs macOS \`work\`,"
echo "    compared by sha256 in README.md step 8)"

# ---------------------------------------------------------------- criterion 8
echo "== c8 ropus example encode.rs against crates.io versions =="
REG="$(ls -d ${CARGO_HOME:-$HOME/.cargo}/registry/src/index.crates.io-*/ropus-0.12.18 | head -1)"
rm -rf /tmp/ropus-src && cp -r "$REG" /tmp/ropus-src
( cd /tmp/ropus-src && cargo run --release --example encode -- "$HERE/fixtures/tone48.wav" /tmp/ropus_example.opus ) 2>&1 | grep -E "wrote|input" || true
ffprobe -hide_banner -show_entries stream=codec_name,sample_rate,channels,duration -of default=noprint_wrappers=1 /tmp/ropus_example.opus 2>&1 | grep '='
$BIN opusinfo /tmp/ropus_example.opus

# --------------------------------------------------------------- criteria 9/10
echo "== c9 provenance: ropus test suite on the registry copy =="
( cd /tmp/ropus-src && cargo test --release 2>&1 | grep -E "test result" ) || true
echo "  ogg forbid unsafe_code:"; \
  grep -rn "forbid(unsafe_code)" "$(ls -d ${CARGO_HOME:-$HOME/.cargo}/registry/src/index.crates.io-*/ogg-0.9.2)/src/lib.rs"
echo "  ropus DNN weights: encoder works with empty blob (build.rs warns); weights are decoder-PLC-only."
echo "== c10 alternative priced: opus 0.4 needs cmake (absent here) =="
if command -v cmake >/dev/null 2>&1; then echo "  cmake present"; else echo "  cmake ABSENT -> opus/opusic-sys bundled build fails; needs system cmake"; fi

echo "== done: see $OUT and the lines above =="
