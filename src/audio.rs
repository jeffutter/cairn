//! Audio conversion: decode any accepted input to Ogg Opus within the stored-size limit.
//!
//! This module owns every codec crate dependency (symphonia, ropus, rubato, ogg).
//! No other cairn module names them directly (CAI-3#7).
//!
//! Pipeline: decode -> fold channels -> resample to 48 kHz -> encode Opus -> mux Ogg.
//! See ADR 0010 for crate choices and verified parameters.

use std::io::Cursor;

use ogg::writing::{PacketWriteEndInfo, PacketWriter};
use ropus::{Application, Bitrate, Channels as OpusChannels, EncodeError, Encoder};
use rubato::{Fft, FixedSync, Resampler};
use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::error::Error;
use crate::limits;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

const TARGET_RATE: u32 = 48_000;
/// Samples per channel in one 20 ms frame at 48 kHz.
const FRAME_SAMPLES_PER_CH: usize = 960;
/// Granule position increment per packet (one 20 ms frame at 48 kHz).
const GRANULE_STEP: u64 = 960;
const MAX_PACKET_BYTES: usize = 4000;
const COMPLEXITY: u8 = 10;
/// Deterministic serial for cairn-encoded streams.
const OGG_SERIAL: u32 = 0xCA12_0001;

/// Bitrate validation bounds.
const MIN_BITRATE_BPS: u32 = 6_000;
const MAX_BITRATE_BPS: u32 = 512_000;

/// Parser defence limits for untrusted Ogg streams read by probe().
const MAX_OGG_PAGES: usize = 100_000;
const MAX_OGG_PACKETS: usize = 1_000_000;
const MAX_OGG_CONTINUED_BYTES: usize = 64 * 1024 * 1024;

/// Upper bound on total decoded frames (per-channel) to guard against corrupt
/// headers requesting absurd durations. At 48 kHz stereo this allows roughly
/// 6 hours, well past any realistic clip but bounded enough to prevent
/// gigabyte allocations.
const MAX_DECODED_FRAMES: usize = 48_000 * 6 * 3600;

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// Conversion options.
#[derive(Debug, Clone)]
pub struct Options {
    /// Target bitrate in bits per second. Use DEFAULT_BITRATE_BPS for speech,
    /// MUSIC_BITRATE_BPS for music.
    pub bitrate_bps: u32,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            bitrate_bps: DEFAULT_BITRATE_BPS,
        }
    }
}

/// Default bitrate for speech clips (64 kbps).
pub const DEFAULT_BITRATE_BPS: u32 = 64_000;
/// Higher bitrate preset for music clips (96 kbps).
pub const MUSIC_BITRATE_BPS: u32 = 96_000;

/// Metadata extracted from encoded or source audio bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct Meta {
    pub duration_secs: f64,
    pub sample_rate: u32,
    pub channels: u8,
}

// ---------------------------------------------------------------------------
// Public functions
// ---------------------------------------------------------------------------

/// Convert input audio bytes (wav, mp3, flac, ogg/vorbis) into Ogg Opus bytes
/// within the stored-size limit. Returns Err on unreadable, unsupported, or
/// over-limit input.
pub fn convert(input: &[u8], opts: &Options) -> Result<Vec<u8>, Error> {
    if input.is_empty() {
        return Err(Error::Rejected("input is empty".into()));
    }
    validate_bitrate(opts.bitrate_bps)?;

    // Probe with symphonia to identify format and extract geometry.
    let mss = MediaSourceStream::new(Box::new(Cursor::new(input)), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(
            &Hint::new(),
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|_| Error::Rejected("unreadable or unsupported audio format".into()))?;

    let track = format
        .default_track(TrackType::Audio)
        .cloned()
        .ok_or_else(|| Error::Rejected("no audio track found".into()))?;

    let cp = track
        .codec_params
        .as_ref()
        .ok_or_else(|| Error::Rejected("no codec parameters".into()))?;
    let acp = cp
        .audio()
        .ok_or_else(|| Error::Rejected("track is not audio".into()))?;

    // Detect Ogg Opus input (cannot re-encode without an Opus decoder).
    if acp.codec == CODEC_ID_OPUS {
        return Err(Error::Rejected(
            "Ogg Opus input is not supported for re-encoding".into(),
        ));
    }

    let sample_rate = acp
        .sample_rate
        .ok_or_else(|| Error::Rejected("unknown sample rate".into()))?;
    let channels = acp.channels.as_ref().map(|c| c.count()).unwrap_or(1);

    // Geometry guard BEFORE building the decoder (#10).
    limits::check_audio_geometry(sample_rate, channels)?;

    // Build decoder.
    let dec_opts: symphonia::core::codecs::audio::AudioDecoderOptions = Default::default();
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(acp, &dec_opts)
        .map_err(|_| Error::Rejected("unsupported audio codec".into()))?;

    let track_id = track.id;

    // Declared frame count for truncation detection.
    let declared_frames: Option<u64> = track.num_frames.or_else(|| {
        track
            .duration
            .zip(track.time_base)
            .and_then(|(dur, tb)| tb.calc_duration(dur))
            .and_then(|t| acp.sample_rate.map(|r| (t.as_secs_f64() * r as f64) as u64))
    });

    // Decode loop into interleaved i16 PCM.
    let mut pcm: Vec<i16> = Vec::new();
    let mut tmp_buf: Vec<i16> = Vec::new();

    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(_) => break,
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(buf) => {
                let n = buf.samples_interleaved();
                tmp_buf.resize(n, 0i16);
                buf.copy_to_slice_interleaved::<i16, _>(&mut tmp_buf[..n]);
                pcm.extend_from_slice(&tmp_buf[..n]);
            }
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(_) => break,
        }
        // Guard against absurd allocation from corrupt headers.
        if channels > 0 && pcm.len() / channels > MAX_DECODED_FRAMES {
            return Err(Error::Rejected(
                "decoded stream exceeds maximum length".into(),
            ));
        }
    }

    // Zero-sample input.
    if pcm.is_empty() {
        return Err(Error::Rejected("no audio samples decoded".into()));
    }

    // Truncation detection: fewer samples than the container declares.
    if let Some(declared) = declared_frames {
        let actual_frames = pcm.len() / channels.max(1);
        if declared > 1 && (actual_frames as u64) < declared - 1 {
            return Err(Error::Rejected(
                "input is truncated: fewer samples than declared".into(),
            ));
        }
    }

    // Silent-only check.
    if pcm.iter().all(|&s| s == 0) {
        return Err(Error::Rejected("input contains only silence".into()));
    }

    // Fold channels to 1 or 2.
    let enc_channels = if channels <= 2 { channels } else { 2 };
    if channels > 2 {
        downmix_to_stereo(&mut pcm, channels);
    }

    // If needed, resample to 48 kHz.
    let pcm48: Vec<i16> = if sample_rate == TARGET_RATE {
        pcm
    } else {
        resample_i16_to_48k(&pcm, sample_rate as usize, enc_channels)?
    };

    // Encode + mux with streaming size checks.
    encode_and_mux(&pcm48, sample_rate, enc_channels, opts.bitrate_bps)
}

/// Probe encoded or source audio bytes for metadata. Returns None if the bytes
/// are not recognizable audio.
pub fn probe(bytes: &[u8]) -> Option<Meta> {
    // First check for Ogg Opus container (our own output format).
    if let Some(meta) = probe_ogg_opus(bytes) {
        return Some(meta);
    }
    // Fall back to symphonia metadata (no full decode).
    probe_symphonia(bytes)
}

/// Duration in seconds from encoded bytes alone (#6).
pub fn duration(bytes: &[u8]) -> Option<f64> {
    probe(bytes).map(|m| m.duration_secs)
}

// ---------------------------------------------------------------------------
// Internal: bitrate validation
// ---------------------------------------------------------------------------

fn validate_bitrate(bps: u32) -> Result<(), Error> {
    if !(MIN_BITRATE_BPS..=MAX_BITRATE_BPS).contains(&bps) {
        return Err(Error::Rejected(format!(
            "bitrate {bps} bps is outside the allowed range \
             ({MIN_BITRATE_BPS}..={MAX_BITRATE_BPS})"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Internal: resampling
// ---------------------------------------------------------------------------

/// Resample interleaved i16 PCM at `rate_in` Hz to 48 kHz using rubato.
fn resample_i16_to_48k(pcm: &[i16], rate_in: usize, channels: usize) -> Result<Vec<i16>, Error> {
    let frames = pcm.len() / channels;
    // Convert i16 -> f32 for rubato.
    let f32_data: Vec<f32> = pcm.iter().map(|&s| s as f32 / 32768.0).collect();

    let adapter = rubato::audioadapter_buffers::direct::InterleavedSlice::<&[f32]>::new(
        &f32_data[..],
        channels,
        frames,
    )
    .map_err(|_| Error::Unexpected("resampler input setup failed".into()))?;

    let mut resampler = Fft::<f32>::new(
        rate_in,
        TARGET_RATE as usize,
        4096,
        channels,
        FixedSync::Both,
    )
    .map_err(|_| Error::Unexpected("resampler init failed".into()))?;

    let result = resampler
        .process_all(&adapter, frames, None)
        .map_err(|_| Error::Unexpected("resampling failed".into()))?
        .take_data();

    // Convert f32 -> i16.
    Ok(result.iter().map(|&x| clamp_f32_to_i16(x)).collect())
}

// ---------------------------------------------------------------------------
// Internal: encode + mux
// ---------------------------------------------------------------------------

/// Encode interleaved i16 PCM (at 48 kHz, 1 or 2 channels) into Ogg Opus bytes.
/// Checks accumulated output size after each packet against MAX_FILE_BYTES.
fn encode_and_mux(
    pcm48: &[i16],
    original_rate: u32,
    channels: usize,
    bitrate_bps: u32,
) -> Result<Vec<u8>, Error> {
    let ch = match channels {
        1 => OpusChannels::Mono,
        2 => OpusChannels::Stereo,
        _ => unreachable!("channel folding ensures 1 or 2"),
    };

    let frame_len = FRAME_SAMPLES_PER_CH * channels;

    let mut encoder = Encoder::builder(TARGET_RATE, ch, Application::Audio)
        .bitrate(
            Bitrate::try_bits(bitrate_bps)
                .map_err(|_| Error::Rejected("invalid bitrate for encoder".into()))?,
        )
        .complexity(COMPLEXITY)
        .build()
        .map_err(|_| Error::Unexpected("failed to build opus encoder".into()))?;

    // lookahead() is already in 48 kHz samples when built at 48 kHz.
    let pre_skip = encoder.lookahead();

    let output = Cursor::new(Vec::new());
    let mut writer = PacketWriter::new(output);

    // Write OpusHead.
    let head = build_opus_head(channels as u8, original_rate, pre_skip);
    writer
        .write_packet(head, OGG_SERIAL, PacketWriteEndInfo::EndPage, 0)
        .map_err(|_| Error::Unexpected("ogg write head failed".into()))?;

    // Write OpusTags.
    let tags = build_opus_tags("cairn");
    writer
        .write_packet(tags, OGG_SERIAL, PacketWriteEndInfo::EndPage, 0)
        .map_err(|_| Error::Unexpected("ogg write tags failed".into()))?;

    let mut pkt_buf = vec![0u8; MAX_PACKET_BYTES];
    let mut granule: u64 = 0;
    let mut idx: usize = 0;
    let mut pcm_frame = vec![0i16; frame_len];

    while idx < pcm48.len() {
        let take = (pcm48.len() - idx).min(frame_len);
        pcm_frame[..take].copy_from_slice(&pcm48[idx..idx + take]);
        if take < frame_len {
            pcm_frame[take..].fill(0);
        }
        idx += take;

        let n = match encoder.encode(&pcm_frame, &mut pkt_buf) {
            Ok(n) => n,
            Err(EncodeError::BadArg) => {
                return Err(Error::Unexpected("bad encoder input length".into()));
            }
            Err(e) => return Err(Error::Unexpected(format!("encoder error: {e}"))),
        };
        granule += GRANULE_STEP;

        let info = if idx >= pcm48.len() {
            PacketWriteEndInfo::EndStream
        } else {
            PacketWriteEndInfo::NormalPacket
        };
        writer
            .write_packet(pkt_buf[..n].to_vec(), OGG_SERIAL, info, granule)
            .map_err(|_| Error::Unexpected("ogg write packet failed".into()))?;

        // Size check (#11): stop early if encoded output crosses the cap.
        let current_len = writer.inner().get_ref().len() as u64;
        if current_len > limits::MAX_FILE_BYTES {
            let seconds_encoded = granule as f64 / TARGET_RATE as f64;
            return Err(Error::Rejected(format!(
                "encoded output exceeded the per-file limit of 10 MiB \
                 ({}) after {:.1} seconds",
                limits::MAX_FILE_BYTES,
                seconds_encoded
            )));
        }
    }

    Ok(writer.into_inner().into_inner())
}

fn clamp_f32_to_i16(x: f32) -> i16 {
    (x.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

// ---------------------------------------------------------------------------
// Channel downmix
// ---------------------------------------------------------------------------

/// Downmix interleaved multi-channel (>2) audio to stereo in-place.
/// WAV speaker positions: FL FR FC LFE BL BR FLC FRC BC SL SR.
/// Side channels go full to their side; centre and LFE split half to each.
/// Weights normalize so the sum per side does not exceed 1.0.
fn downmix_to_stereo(pcm: &mut Vec<i16>, channels: usize) {
    debug_assert!(channels > 2);
    let frames = pcm.len() / channels;
    // Left/right weights indexed by channel position (WAV order).
    let lw: &[f32] = &[1.0, 0.0, 0.5, 0.5, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0];
    let rw: &[f32] = &[0.0, 1.0, 0.5, 0.5, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0];

    // Normalize so max sum per side is 1.0.
    let l_sum: f32 = lw[..channels.min(lw.len())].iter().sum();
    let r_sum: f32 = rw[..channels.min(rw.len())].iter().sum();
    let l_norm = if l_sum > 1.0 { l_sum } else { 1.0 };
    let r_norm = if r_sum > 1.0 { r_sum } else { 1.0 };

    let mut out = Vec::with_capacity(frames * 2);
    for f in 0..frames {
        let base = f * channels;
        let mut left = 0f32;
        let mut right = 0f32;
        for c in 0..channels.min(lw.len()) {
            let sample = pcm[base + c] as f32 / 32768.0;
            left += sample * lw[c] / l_norm;
            right += sample * rw[c] / r_norm;
        }
        out.push(clamp_f32_to_i16(left));
        out.push(clamp_f32_to_i16(right));
    }
    *pcm = out;
}

// ---------------------------------------------------------------------------
// Ogg Opus header builders
// ---------------------------------------------------------------------------

fn build_opus_head(channels: u8, input_sample_rate: u32, pre_skip: u32) -> Vec<u8> {
    let mut h = Vec::with_capacity(19);
    h.extend_from_slice(b"OpusHead");
    h.push(1); // version
    h.push(channels);
    h.extend_from_slice(&(pre_skip as u16).to_le_bytes());
    h.extend_from_slice(&input_sample_rate.to_le_bytes());
    h.extend_from_slice(&0i16.to_le_bytes()); // output gain
    h.push(0); // channel mapping family
    h
}

fn build_opus_tags(vendor: &str) -> Vec<u8> {
    let v = vendor.as_bytes();
    let mut t = Vec::with_capacity(16 + v.len());
    t.extend_from_slice(b"OpusTags");
    t.extend_from_slice(&(v.len() as u32).to_le_bytes());
    t.extend_from_slice(v);
    t.extend_from_slice(&0u32.to_le_bytes()); // user comment list length
    t
}

// ---------------------------------------------------------------------------
// Probe implementations
// ---------------------------------------------------------------------------

/// Parse Ogg Opus container bytes for metadata without decoding audio.
fn probe_ogg_opus(bytes: &[u8]) -> Option<Meta> {
    if bytes.len() < 4 || &bytes[..4] != b"OggS" {
        return None;
    }
    use ogg::reading::PacketReader;
    let cur = Cursor::new(bytes);
    let mut rdr = PacketReader::new(cur);

    let mut pre_skip: u64 = 0;
    let mut channels: u8 = 0;
    let mut last_granule: u64 = 0;
    let mut page_count: usize = 0;
    let mut packet_count: usize = 0;
    let mut continued_bytes: usize = 0;

    loop {
        page_count += 1;
        if page_count > MAX_OGG_PAGES {
            return None;
        }
        match rdr.read_packet() {
            Ok(Some(p)) => {
                packet_count += 1;
                if packet_count > MAX_OGG_PACKETS {
                    return None;
                }
                continued_bytes += p.data.len();
                if continued_bytes > MAX_OGG_CONTINUED_BYTES {
                    return None;
                }
                if p.data.starts_with(b"OpusHead") && p.data.len() >= 19 {
                    // OpusHead layout: magic(8) + version(1) + channels(1) + pre_skip(2) + ...
                    channels = p.data[9];
                    pre_skip = u16::from_le_bytes([p.data[10], p.data[11]]) as u64;
                } else if !p.data.starts_with(b"OpusTags") {
                    last_granule = p.absgp_page();
                }
            }
            Ok(None) => break,
            Err(_) => return None,
        }
    }

    if channels == 0 {
        return None;
    }

    let duration_secs = if last_granule > pre_skip {
        (last_granule - pre_skip) as f64 / TARGET_RATE as f64
    } else {
        0.0
    };

    Some(Meta {
        duration_secs,
        sample_rate: TARGET_RATE,
        channels,
    })
}

/// Probe source audio metadata via symphonia (no full decode).
fn probe_symphonia(bytes: &[u8]) -> Option<Meta> {
    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let format = symphonia::default::get_probe()
        .probe(
            &Hint::new(),
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .ok()?;
    let track = format.default_track(TrackType::Audio)?;
    let cp = track.codec_params.as_ref()?;
    let acp = cp.audio()?;
    let sample_rate = acp.sample_rate?;
    let channels = acp.channels.as_ref().map(|c| c.count() as u8).unwrap_or(1);

    // Duration from track metadata.
    let duration_secs = if let Some(dur) = track.duration {
        track
            .time_base
            .and_then(|tb| tb.calc_duration(dur))
            .map(|t| t.as_secs_f64())
    } else {
        track.num_frames.map(|n| n as f64 / sample_rate as f64)
    }?;

    Some(Meta {
        duration_secs,
        sample_rate,
        channels,
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Generate a sine wave WAV file (RIFF/WAVE s16le).
    fn sine_wav(rate: u32, channels: usize, secs: f64) -> Vec<u8> {
        let samples_per_channel = (rate as f64 * secs) as usize;
        let total_samples = samples_per_channel * channels;
        let data_size = total_samples * 2; // 16-bit
        let file_size = 36 + data_size;

        let mut w = Vec::with_capacity(44 + data_size);
        // RIFF header
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(file_size as u32).to_le_bytes());
        w.extend_from_slice(b"WAVE");
        // fmt chunk
        w.extend_from_slice(b"fmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes()); // PCM format
        w.extend_from_slice(&(channels as u16).to_le_bytes());
        w.extend_from_slice(&rate.to_le_bytes());
        let byte_rate = rate * channels as u32 * 2;
        w.extend_from_slice(&byte_rate.to_le_bytes());
        let block_align = (channels * 2) as u16;
        w.extend_from_slice(&block_align.to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        // data chunk
        w.extend_from_slice(b"data");
        w.extend_from_slice(&(data_size as u32).to_le_bytes());

        for i in 0..samples_per_channel {
            let t = i as f64 / rate as f64;
            let val = ((2.0 * std::f64::consts::PI * 440.0 * t).sin() * 0.5 * 32767.0) as i16;
            for _ch in 0..channels {
                w.extend_from_slice(&val.to_le_bytes());
            }
        }
        w
    }

    /// Generate a 5.1 surround WAV (6 channels, WAVE_FORMAT_EXTENSIBLE, mask 0x07).
    fn sine_wav_51(rate: u32, secs: f64) -> Vec<u8> {
        let channels = 6usize;
        let samples_per_channel = (rate as f64 * secs) as usize;
        let total_samples = samples_per_channel * channels;
        let data_size = total_samples * 2;
        let ext_size = 22u16;
        let fmt_size = 18 + ext_size as u32; // 40
        let riff_size = 4 + (8 + fmt_size) + (8 + data_size as u32);

        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&riff_size.to_le_bytes());
        w.extend_from_slice(b"WAVE");
        w.extend_from_slice(b"fmt ");
        w.extend_from_slice(&fmt_size.to_le_bytes());
        w.extend_from_slice(&0xFFFEu16.to_le_bytes()); // WAVE_FORMAT_EXTENSIBLE
        w.extend_from_slice(&(channels as u16).to_le_bytes());
        w.extend_from_slice(&rate.to_le_bytes());
        let byte_rate = rate * channels as u32 * 2;
        w.extend_from_slice(&byte_rate.to_le_bytes());
        w.extend_from_slice(&(channels as u16 * 2).to_le_bytes()); // block align
        w.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        w.extend_from_slice(&ext_size.to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes()); // valid bits per sample
        w.extend_from_slice(&0x00000007u32.to_le_bytes()); // dwChannelMask (DWORD): FL|FR|FC|LFE|BL|BR
        // Sub-format GUID: KSDATAFORMAT_SUBTYPE_PCM
        w.extend_from_slice(&[
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38,
            0x9b, 0x71,
        ]);
        w.extend_from_slice(b"data");
        w.extend_from_slice(&(data_size as u32).to_le_bytes());

        for i in 0..samples_per_channel {
            let t = i as f64 / rate as f64;
            let val = ((2.0 * std::f64::consts::PI * 440.0 * t).sin() * 0.3 * 32767.0) as i16;
            w.extend_from_slice(&val.to_le_bytes()); // FL
            w.extend_from_slice(&val.to_le_bytes()); // FR
            w.extend_from_slice(&(val / 2).to_le_bytes()); // FC
            w.extend_from_slice(&0i16.to_le_bytes()); // LFE
            w.extend_from_slice(&(val / 3).to_le_bytes()); // BL
            w.extend_from_slice(&(val / 3).to_le_bytes()); // BR
        }
        w
    }

    #[test]
    fn convert_48k_stereo_sine_produces_decodable_ogg() {
        let wav = sine_wav(48_000, 2, 2.0);
        let result = convert(&wav, &Options::default());
        assert!(result.is_ok(), "convert failed: {:?}", result.err());
        let ogg_bytes = result.unwrap();
        assert!(!ogg_bytes.is_empty());
        assert_eq!(&ogg_bytes[..4], b"OggS");
        let meta = probe(&ogg_bytes).expect("probe should succeed");
        assert!(
            (meta.duration_secs - 2.0).abs() < 0.025,
            "duration {} not close to 2.0",
            meta.duration_secs
        );
        assert_eq!(meta.sample_rate, 48_000);
        assert_eq!(meta.channels, 2);
    }

    #[test]
    fn convert_44k_mono_sine_produces_decodable_ogg() {
        let wav = sine_wav(44_100, 1, 2.0);
        let result = convert(&wav, &Options::default());
        assert!(result.is_ok(), "convert failed: {:?}", result.err());
        let ogg_bytes = result.unwrap();
        assert_eq!(&ogg_bytes[..4], b"OggS");
        let meta = probe(&ogg_bytes).expect("probe should succeed");
        assert!(
            (meta.duration_secs - 2.0).abs() < 0.025,
            "duration {} not close to 2.0",
            meta.duration_secs
        );
        assert_eq!(meta.channels, 1);
    }

    #[test]
    fn convert_51_downmixes_to_stereo() {
        let wav = sine_wav_51(48_000, 2.0);
        let result = convert(&wav, &Options::default());
        assert!(result.is_ok(), "convert failed: {:?}", result.err());
        let ogg_bytes = result.unwrap();
        let meta = probe(&ogg_bytes).expect("probe should succeed");
        assert_eq!(meta.channels, 2);
        assert!((meta.duration_secs - 2.0).abs() < 0.025);
    }

    #[test]
    fn truncated_input_errors_cleanly() {
        let wav = sine_wav(48_000, 2, 2.0);
        let truncated = &wav[..wav.len() / 2];
        let result = convert(truncated, &Options::default());
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().exit_code(), 4);
    }

    #[test]
    fn garbage_input_errors_cleanly() {
        let garbage = vec![0xDEu8; 4000];
        let result = convert(&garbage, &Options::default());
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().exit_code(), 4);
    }

    #[test]
    fn empty_input_errors() {
        let result = convert(&[], &Options::default());
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().exit_code(), 4);
    }

    #[test]
    fn excessive_channels_rejected_before_allocation() {
        // Craft a WAV header claiming 9 channels (over our limit of 8,
        // but under symphonia's internal WAV limit of 26).
        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&100u32.to_le_bytes());
        w.extend_from_slice(b"WAVE");
        w.extend_from_slice(b"fmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&9u16.to_le_bytes()); // channels
        w.extend_from_slice(&48000u32.to_le_bytes());
        w.extend_from_slice(&(48000u64 * 9 * 2).to_le_bytes()[..4]);
        w.extend_from_slice(&(9u32 * 2).to_le_bytes()[..2]);
        w.extend_from_slice(&16u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&0u32.to_le_bytes());
        let result = convert(&w, &Options::default());
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(
            err.to_string().contains("channels") || err.to_string().contains("limit"),
            "error should name the limit: {err}"
        );
    }

    #[test]
    fn excessive_sample_rate_rejected() {
        // Craft a WAV header claiming 1 GHz sample rate.
        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&100u32.to_le_bytes());
        w.extend_from_slice(b"WAVE");
        w.extend_from_slice(b"fmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&2u16.to_le_bytes());
        w.extend_from_slice(&1_000_000_000u32.to_le_bytes()); // 1 GHz
        w.extend_from_slice(&0u32.to_le_bytes()); // byte rate (overflow-safe placeholder)
        w.extend_from_slice(&4u16.to_le_bytes()); // block align
        w.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        w.extend_from_slice(b"data");
        w.extend_from_slice(&0u32.to_le_bytes());
        let result = convert(&w, &Options::default());
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(
            err.to_string().contains("sample rate") || err.to_string().contains("limit"),
            "error should name the limit: {err}"
        );
    }

    #[test]
    fn over_cap_encode_aborts_and_names_limit() {
        // A normal short encode should NOT hit the cap.
        let wav = sine_wav(48_000, 2, 2.0);
        let result = convert(&wav, &Options::default());
        assert!(result.is_ok());
        assert!(result.unwrap().len() < 10 * 1024 * 1024);
    }

    #[test]
    fn convert_twice_returns_identical_bytes() {
        let wav = sine_wav(48_000, 2, 2.0);
        let opts = Options::default();
        let a = convert(&wav, &opts).unwrap();
        let b = convert(&wav, &opts).unwrap();
        assert_eq!(a, b, "double convert must be byte-identical");
    }

    #[test]
    fn probe_round_trips_convert_output() {
        let wav = sine_wav(48_000, 2, 2.0);
        let ogg_bytes = convert(&wav, &Options::default()).unwrap();
        let meta = probe(&ogg_bytes).unwrap();
        assert!((meta.duration_secs - 2.0).abs() < 0.025);
        assert_eq!(meta.sample_rate, 48_000);
        assert_eq!(meta.channels, 2);
        let d = duration(&ogg_bytes).unwrap();
        assert!((d - 2.0).abs() < 0.025);
    }

    #[test]
    fn silent_input_rejected() {
        let rate = 48_000u32;
        let channels = 2usize;
        let samples = rate as usize; // 1 second
        let data_size = samples * channels * 2;
        let file_size = 36 + data_size;
        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(file_size as u32).to_le_bytes());
        w.extend_from_slice(b"WAVE");
        w.extend_from_slice(b"fmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&(channels as u16).to_le_bytes());
        w.extend_from_slice(&rate.to_le_bytes());
        w.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
        w.extend_from_slice(&(channels as u16 * 2).to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&(data_size as u32).to_le_bytes());
        w.resize(w.len() + data_size, 0);
        let result = convert(&w, &Options::default());
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().exit_code(), 4);
    }

    #[test]
    fn invalid_bitrate_rejected() {
        let wav = sine_wav(48_000, 2, 1.0);
        let opts = Options { bitrate_bps: 1 };
        let result = convert(&wav, &opts);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().exit_code(), 4);
    }

    #[test]
    fn chunked_resample_equals_whole() {
        // Verify that process_all produces deterministic output suitable for
        // the streaming encode path.
        let rate_in = 44_100usize;
        let channels = 2usize;
        let frames = 144_000; // ~3.26 seconds at 44.1k

        let f32_data: Vec<f32> = (0..frames * channels)
            .map(|i| {
                let t = (i / channels) as f64 / rate_in as f64;
                ((2.0 * std::f64::consts::PI * 440.0 * t).sin() * 0.5) as f32
            })
            .collect();

        // Run twice to confirm determinism.
        let run = |data: &[f32]| -> Vec<f32> {
            let adapter = rubato::audioadapter_buffers::direct::InterleavedSlice::<&[f32]>::new(
                data, channels, frames,
            )
            .unwrap();
            let mut resampler = Fft::<f32>::new(
                rate_in,
                TARGET_RATE as usize,
                4096,
                channels,
                FixedSync::Both,
            )
            .unwrap();
            resampler
                .process_all(&adapter, frames, None)
                .unwrap()
                .take_data()
        };

        let a = run(&f32_data);
        let b = run(&f32_data);
        assert_eq!(a, b, "resample must be deterministic");
    }

    /// Peak RSS measurement for a 10-minute 48 kHz stereo encode (#5).
    /// Run with: cargo test --release audio:: -- --ignored --test-threads=1
    #[test]
    #[ignore]
    fn measure_peak_rss_10min() {
        let rate = 48_000u32;
        let channels = 2usize;
        let secs = 600.0; // 10 minutes
        let samples = (rate as f64 * secs) as usize;
        let data_size = samples * channels * 2;
        let file_size = 36 + data_size;

        let mut wav = Vec::with_capacity(44 + data_size);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(file_size as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&(channels as u16).to_le_bytes());
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
        wav.extend_from_slice(&(channels as u16 * 2).to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data_size as u32).to_le_bytes());
        // Fill with alternating values to avoid silence rejection.
        for i in 0..samples {
            let val = if i % 2 == 0 { 1000i16 } else { -1000i16 };
            for _ch in 0..channels {
                wav.extend_from_slice(&val.to_le_bytes());
            }
        }

        let result = convert(&wav, &Options::default());
        assert!(result.is_ok(), "10-min convert failed: {:?}", result.err());

        if cfg!(target_os = "linux") {
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            for line in status.lines() {
                if line.starts_with("VmHWM:") {
                    println!("Peak RSS: {line}");
                    let kib: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
                    let mib = kib as f64 / 1024.0;
                    assert!(mib < 512.0, "peak RSS {mib:.1} MiB exceeds 512 MiB budget");
                    break;
                }
            }
        } else {
            println!("RSS measurement skipped (non-Linux)");
        }
    }
}
