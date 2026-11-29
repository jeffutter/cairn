# Audio pipeline spike (CAI-1) — PROTOTYPE, wipe me

Throwaway experiments that decided cairn's Rust audio pipeline. Nothing here is
shipped; the result lives in [`docs/adr/0010-audio-codec.md`](../../../docs/adr/0010-audio-codec.md).
It mirrors `.wayfinder/assets/mermaid-engine-spike/`: its own crate, not a
workspace member, so it does not touch cairn's `Cargo.toml`, clippy, nextest or
`nix flake check`.

## Layout

| File | Purpose |
| --- | --- |
| `Cargo.toml` | Standalone crate (edition 2024): symphonia, ropus, ogg, rubato, libc |
| `src/main.rs` | One binary, subcommands: `decode`, `pcm2opus`, `wav2opus`, `opusinfo`, `rms`, `fuzz` |
| `fixtures.sh` | Generate deterministic inputs with ffmpeg into gitignored `fixtures/` |
| `run.sh` | Regenerate fixtures, run every experiment, print results to `out/results.txt` |
| `flake.nix` | Optional nix build of the spike itself ("PROTOTYPE spike, wipe me") |

## Fixtures (exact commands, byte sizes comparable across machines)

All via ffmpeg 9.0.2 (`lavfi` sine sources), written by `fixtures.sh`:

- `tone48.wav` — 440 Hz sine, -6 dBFS, 2 s, 48 kHz stereo, pcm_s16le (384 078 B)
- `tone44.wav` — same tone, 2 s, 44.1 kHz mono (forces the rubato resample path)
- `long10.wav` — 440+880 Hz two-tone, 600 s, 48 kHz stereo (perf fixture, 115 200 078 B)
- `tone48.mp3/.flac/.ogg` — `tone48.wav` rewrapped (mp3 = libmp3lame q2, vorbis = libvorbis q5)
- `tone48.p16` — raw interleaved little-endian s16 PCM, 48 kHz stereo (determinism layer A)

## Run everything on one box

```sh
bash run.sh          # writes out/results.txt with every number quoted in the ADR
```

## Cross-platform determinism (criterion 5, layer B)

The encoder-only check (layer A) runs inside `run.sh` on this box. Layer B needs
both hosts against byte-identical inputs:

```sh
# On Linux x86_64:
sha256sum out/det_wav.opus            # full pipeline over fixtures/tone48.wav

# rsync the crate + the small fixtures to the macOS aarch64 host (`work`) and build:
rsync -a --exclude target . work:~/cairn-audio-spike/
ssh work 'cd ~/cairn-audio-spike && cargo build --release \
    && ./target/release/audio-spike wav2opus fixtures/tone48.wav out/det_wav.opus'
ssh work 'shasum -a256 ~/cairn-audio-spike/out/det_wav.opus'
```

Both sha256 must match. They did: `1000245…be2` on Linux x86_64 (rustc 1.100)
and macOS arm64 (rustc 1.99.1), for both `pcm2opus` (ropus alone) and
`wav2opus` (symphonia decode + rubato + ropus + ogg). The chosen symphonia
feature list omits `opt-simd`, so decode is scalar and platform-independent.

Safari on the macOS host was 27.2 (macOS 26), well past the 18.4 threshold for
Ogg container support, confirming the Ogg+Opus browser claim without relying on
caniuse.

## Pricing the alternative (criterion 10)

```sh
cargo new /tmp/opus-probe && cd /tmp/opus-probe
echo 'opus = "0.4"' >> Cargo.toml        # binds libopus via opusic-sys ^0.7
cargo build                               # FAILS here: cmake not installed
nix shell nixpkgs#cmake --command cargo build   # succeeds: builds vendored C libopus
```

`opus` 0.4 → `opusic-sys` 0.7.x default `bundled` feature compiles libopus C
with **cmake**, which is absent from PATH and from cairn's `nativeBuildInputs`.
That adds a system toolchain requirement to `cargo install cairn` plus unsafe FFI,
which the pure-Rust ropus path avoids.
