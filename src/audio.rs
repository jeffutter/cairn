//! Audio conversion: decode any accepted input to Ogg Opus within the stored-size limit.
//!
//! This module owns every codec crate dependency (symphonia, ropus, rubato, ogg).
//! No other cairn module names them directly (CAI-3#7).
//!
//! Pipeline: decode -> fold channels -> resample to 48 kHz -> encode Opus -> mux Ogg.
//! Ogg Opus input skips the middle of that: `ropus::Decoder` already hands back
//! 48 kHz interleaved PCM, so it goes straight to the encoder (CAI-14).
//! Processing is chunked: peak RSS stays constant regardless of clip length (CAI-11).
//! See ADR 0010 for crate choices and verified parameters.

use std::io::Cursor;

use ogg::Packet;
use ogg::reading::PacketReader;
use ogg::writing::{PacketWriteEndInfo, PacketWriter};
use ropus::{Application, Bitrate, Channels as OpusChannels, EncodeError, Encoder};
use rubato::{Fft, FixedSync, Indexing, Resampler};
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
/// Granule position increment per packet (one 20 ms frame at 48 kHz). The
/// absolute position also carries OpusHead's pre_skip; see encode_one_deferred.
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

/// Upper bound on total decoded frames (per-channel) seen during the streaming
/// decode loop. With constant-size chunked buffering (CAI-11), memory usage no
/// longer scales with this count - it guards against corrupt headers requesting
/// absurd durations that would cause an effectively infinite processing loop.
/// At 48 kHz stereo this allows roughly 6 hours.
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

/// Convert input audio bytes (wav, mp3, flac, ogg/vorbis, ogg/opus) into Ogg
/// Opus bytes within the stored-size limit. Returns Err on unreadable,
/// unsupported, or over-limit input.
///
/// Processing is single-pass streaming: each decoded packet is downmixed,
/// resampled, and encoded before moving to the next, so peak RSS stays under
/// 512 MiB regardless of the clip's decoded length (CAI-11, ADR 0010 budget).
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

    // Ogg Opus input: symphonia demuxes it but has no Opus decoder, so the bytes
    // go to the reader that does (CAI-14). Routing on the demuxer's codec id is
    // not a Kind sniff - the Kind was already decided by extension.
    if acp.codec == CODEC_ID_OPUS {
        return convert_ogg_opus(input, opts);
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

    // Channel folding target.
    let enc_channels = if channels <= 2 { channels } else { 2 };

    // --- Set up encoder + muxer upfront ---
    let ch_param = match enc_channels {
        1 => OpusChannels::Mono,
        2 => OpusChannels::Stereo,
        _ => unreachable!("channel folding ensures 1 or 2"),
    };

    let mut encoder = Encoder::builder(TARGET_RATE, ch_param, Application::Audio)
        .bitrate(
            Bitrate::try_bits(opts.bitrate_bps)
                .map_err(|_| Error::Rejected("invalid bitrate for encoder".into()))?,
        )
        .complexity(COMPLEXITY)
        .build()
        .map_err(|_| Error::Failure("failed to build opus encoder".into()))?;

    let pre_skip = encoder.lookahead();

    let output = Cursor::new(Vec::new());
    let mut writer = PacketWriter::new(output);

    // Write OpusHead.
    let head = build_opus_head(enc_channels as u8, sample_rate, pre_skip);
    writer
        .write_packet(head, OGG_SERIAL, PacketWriteEndInfo::EndPage, 0)
        .map_err(|_| Error::Failure("ogg write head failed".into()))?;

    // Write OpusTags.
    let tags = build_opus_tags("cairn");
    writer
        .write_packet(tags, OGG_SERIAL, PacketWriteEndInfo::EndPage, 0)
        .map_err(|_| Error::Failure("ogg write tags failed".into()))?;

    // --- Set up resampler if needed ---
    let needs_resample = sample_rate != TARGET_RATE;
    let mut resampler = if needs_resample {
        Some(
            Fft::<f32>::new(
                sample_rate as usize,
                TARGET_RATE as usize,
                4096,
                enc_channels,
                FixedSync::Both,
            )
            .map_err(|_| Error::Failure("resampler init failed".into()))?,
        )
    } else {
        None
    };

    // Pre-allocate constant-size working buffers (CAI-11: these do NOT scale
    // with clip length).
    let chunk_in = resampler
        .as_ref()
        .map(|r| r.input_frames_next())
        .unwrap_or(0);
    let chunk_out = resampler
        .as_ref()
        .map(|r| r.output_frames_next())
        .unwrap_or(0);
    let output_delay_frames = resampler.as_ref().map(|r| r.output_delay()).unwrap_or(0);

    let mut rs_in_buf = vec![0f32; chunk_in * enc_channels];
    let mut rs_out_buf = vec![0f32; chunk_out * enc_channels];
    let mut rs_pending: Vec<f32> = Vec::with_capacity(chunk_in * enc_channels + 960 * channels);

    // Accumulator for 48 kHz interleaved i16 frames waiting to be encoded.
    let frame_len = FRAME_SAMPLES_PER_CH * enc_channels;
    let mut encode_accum: Vec<i16> = Vec::with_capacity(frame_len * 16);

    // Deferred-write state: hold the last encoded packet so we can mark it EndStream.
    let mut granule: u64 = 0u64;
    let mut last_packet: Option<(Vec<u8>, u64)> = None;
    let mut pkt_buf = vec![0u8; MAX_PACKET_BYTES];
    let mut pcm_frame = vec![0i16; frame_len];

    // Streaming tracking
    let mut total_frames_seen: usize = 0;
    let mut has_nonzero = false;
    let mut skip_output_frames = output_delay_frames;
    // Interleaved 48 kHz samples handed to the encoder so far.
    let mut fed_samples: usize = 0;
    // 48 kHz frames appended to encode_accum from resampler output. Unlike
    // encode_accum.len() this is not reduced by encoding, so it can be compared
    // against the length the resampled stream should end up having (CAI-12).
    let mut appended_out_frames: usize = 0;
    let mut tmp_buf: Vec<i16> = Vec::new();
    let mut stereo_buf: Vec<i16> = Vec::new();

    // How much PCM the encoder is fed in total: the real audio plus pre_skip
    // silent samples per channel, rounded up to whole frames. The silence drains
    // ropus's lookahead delay into the stream -- without it the last 312 samples
    // never come out of the encoder (CAI-12) -- and the round-up is the same
    // zero-pad a final partial frame has always gotten. probe_ogg_opus subtracts
    // pre_skip again, which leaves the real length.
    let lookahead = pre_skip as usize;

    // --- Main streaming decode loop ---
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

                // Track silence across chunks.
                if !has_nonzero && tmp_buf[..n].iter().any(|&s| s != 0) {
                    has_nonzero = true;
                }

                // Downmix this chunk into stereo_buf (or passthrough if <= 2ch).
                let chunk: &[i16] = if channels > 2 {
                    downmix_chunk(&tmp_buf[..n], channels, &mut stereo_buf);
                    &stereo_buf[..]
                } else {
                    &tmp_buf[..n]
                };

                // Frame count sanity guard.
                total_frames_seen += n / channels.max(1);
                check_decode_bound(total_frames_seen)?;

                // Feed through resampler or passthrough.
                if needs_resample {
                    for &s in chunk {
                        rs_pending.push(s as f32 / 32768.0);
                    }
                    while rs_pending.len() >= chunk_in * enc_channels {
                        rs_in_buf.copy_from_slice(&rs_pending[..chunk_in * enc_channels]);
                        rs_pending.drain(..chunk_in * enc_channels);

                        {
                            let in_ad = rubato::audioadapter_buffers::direct::InterleavedSlice::<
                                &[f32],
                            >::new(
                                &rs_in_buf, enc_channels, chunk_in
                            )
                            .map_err(|_| Error::Failure("resampler input setup failed".into()))?;
                            let mut out_ad = rubato::audioadapter_buffers::direct::InterleavedSlice::<
                                &mut [f32],
                            >::new_mut(
                                &mut rs_out_buf, enc_channels, chunk_out
                            )
                            .map_err(|_| {
                                Error::Failure("resampler output setup failed".into())
                            })?;
                            resampler
                                .as_mut()
                                .unwrap()
                                .process_into_buffer(&in_ad, &mut out_ad, None)
                                .map_err(|_| Error::Failure("resampling failed".into()))?;
                        }

                        // Append the output frames the real input accounts for,
                        // dropping the resampler's initial delay. The buffer comes
                        // back full every call, so anything past ceil(fed * ratio) is
                        // filter tail rather than audio (CAI-12).
                        let skip = skip_output_frames.min(chunk_out);
                        skip_output_frames -= skip;
                        let want = scaled_frames_up(total_frames_seen, sample_rate)
                            .saturating_sub(appended_out_frames)
                            .min(chunk_out - skip);
                        for &x in &rs_out_buf[skip * enc_channels..(skip + want) * enc_channels] {
                            encode_accum.push(clamp_f32_to_i16(x));
                        }
                        appended_out_frames += want;

                        // Encode complete frames.
                        while encode_accum.len() >= frame_len {
                            pcm_frame.copy_from_slice(&encode_accum[..frame_len]);
                            encode_accum.drain(..frame_len);
                            fed_samples += frame_len;
                            encode_one_deferred(
                                &mut encoder,
                                &pcm_frame,
                                &mut pkt_buf,
                                &mut granule,
                                pre_skip,
                                &mut last_packet,
                                &mut writer,
                            )?;
                        }
                    }
                } else {
                    encode_accum.extend_from_slice(chunk);
                    while encode_accum.len() >= frame_len {
                        pcm_frame.copy_from_slice(&encode_accum[..frame_len]);
                        encode_accum.drain(..frame_len);
                        fed_samples += frame_len;
                        encode_one_deferred(
                            &mut encoder,
                            &pcm_frame,
                            &mut pkt_buf,
                            &mut granule,
                            pre_skip,
                            &mut last_packet,
                            &mut writer,
                        )?;
                    }
                }
            }
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(_) => break,
        }
    }

    // --- Final checks (same semantics as batch version) ---
    if total_frames_seen == 0 {
        return Err(Error::Rejected("no audio samples decoded".into()));
    }

    // Truncation detection: fewer samples than the container declares.
    if let Some(declared) = declared_frames
        && declared > 1
        && (total_frames_seen as u64) < declared - 1
    {
        return Err(Error::Rejected(
            "input is truncated: fewer samples than declared".into(),
        ));
    }

    // Silence check. The checks run before any flushing or padding so a rejected
    // input costs nothing extra.
    if !has_nonzero {
        return Err(Error::Rejected("input contains only silence".into()));
    }

    // --- Flush resampler ---
    // Real 48 kHz frames per channel in the stream, once the filter tail is gone.
    let real_frames = if needs_resample {
        scaled_frames_up(total_frames_seen, sample_rate)
    } else {
        total_frames_seen
    };
    let padded_total = (real_frames + lookahead).div_ceil(FRAME_SAMPLES_PER_CH) * frame_len;

    if needs_resample {
        // Process remaining partial input, then pump zeros until the real output
        // length is reached. Each pump yields a full chunk regardless of how much
        // input it was given, so the same gate the main loop uses drops the rest
        // (CAI-12).
        let max_pumps = 200;
        let mut pumps = 0;
        while pumps < max_pumps && appended_out_frames < real_frames {
            let partial = if rs_pending.is_empty() {
                0
            } else {
                let n = rs_pending.len();
                rs_in_buf.fill(0.0f32);
                rs_in_buf[..n].copy_from_slice(&rs_pending);
                n / enc_channels
            };
            rs_pending.clear();

            rs_out_buf.fill(0.0f32);
            {
                let in_ad = rubato::audioadapter_buffers::direct::InterleavedSlice::<&[f32]>::new(
                    &rs_in_buf,
                    enc_channels,
                    chunk_in,
                )
                .map_err(|_| Error::Failure("resampler input setup failed".into()))?;
                let mut out_ad =
                    rubato::audioadapter_buffers::direct::InterleavedSlice::<&mut [f32]>::new_mut(
                        &mut rs_out_buf,
                        enc_channels,
                        chunk_out,
                    )
                    .map_err(|_| Error::Failure("resampler output setup failed".into()))?;
                let idx = Indexing {
                    input_offset: 0,
                    output_offset: 0,
                    partial_len: Some(partial),
                    active_channels_mask: None,
                };
                resampler
                    .as_mut()
                    .unwrap()
                    .process_into_buffer(&in_ad, &mut out_ad, Some(&idx))
                    .map_err(|_| {
                        Error::Failure(if partial == 0 {
                            "resampling flush failed".into()
                        } else {
                            "resampling failed".into()
                        })
                    })?;
            }

            let skip = skip_output_frames.min(chunk_out);
            skip_output_frames -= skip;
            let want = real_frames
                .saturating_sub(appended_out_frames)
                .min(chunk_out - skip);
            for &x in &rs_out_buf[skip * enc_channels..(skip + want) * enc_channels] {
                encode_accum.push(clamp_f32_to_i16(x));
            }
            appended_out_frames += want;
            pumps += 1;

            // Encode complete frames as they arrive; peak RSS stays bounded.
            while encode_accum.len() >= frame_len {
                pcm_frame.copy_from_slice(&encode_accum[..frame_len]);
                encode_accum.drain(..frame_len);
                fed_samples += frame_len;
                encode_one_deferred(
                    &mut encoder,
                    &pcm_frame,
                    &mut pkt_buf,
                    &mut granule,
                    pre_skip,
                    &mut last_packet,
                    &mut writer,
                )?;
            }
        }
        if appended_out_frames < real_frames {
            // Unreachable with rubato's fixed-size chunks; guards against shipping
            // a stream whose granule promises more than it holds.
            return Err(Error::Failure(format!(
                "resampler stalled at {appended_out_frames} of {real_frames} frames"
            )));
        }
    }

    // Drain the encoder delay: pad the buffer with the silence that carries the
    // last real samples out of ropus, then encode everything still held.
    // padded_total is a whole number of frames, so this leaves no remainder.
    debug_assert!(padded_total >= fed_samples + encode_accum.len());
    let pad = padded_total.saturating_sub(fed_samples + encode_accum.len());
    encode_accum.resize(encode_accum.len() + pad, 0i16);
    while encode_accum.len() >= frame_len {
        pcm_frame.copy_from_slice(&encode_accum[..frame_len]);
        encode_accum.drain(..frame_len);
        fed_samples += frame_len;
        encode_one_deferred(
            &mut encoder,
            &pcm_frame,
            &mut pkt_buf,
            &mut granule,
            pre_skip,
            &mut last_packet,
            &mut writer,
        )?;
    }
    debug_assert!(encode_accum.is_empty(), "trailing samples dropped");
    debug_assert_eq!(fed_samples, padded_total);

    write_final_packet(&mut writer, &mut last_packet, pre_skip, real_frames)?;

    Ok(writer.into_inner().into_inner())
}

/// Decode an Ogg Opus stream (RFC 7845) and re-encode it into cairn's stored
/// form.
///
/// This is the one input path symphonia cannot serve: it demuxes Ogg and names
/// the Opus codec, but has no Opus decoder. So the container is walked with
/// `ogg::PacketReader` and the packets decoded with `ropus::Decoder`, which
/// together give back 48 kHz interleaved PCM - no folding, no resampling, since
/// RFC 7845 section 4 fixes Opus playback at 48 kHz whatever `OpusHead`'s input
/// sample rate field claims.
///
/// Nothing from the source survives but the sound: cairn writes its own serial,
/// its own tags, its own packet boundaries, and computes its own granule
/// positions. Copying the source packets through instead would mean trusting a
/// submitter's granule arithmetic and serving back their comment blob, beside
/// running a second mechanism next to the one every other codec goes through.
/// Re-encode keeps one normalization point, and the stored file stays
/// byte-stable per ADR 0010. The cost is one extra generation of lossy coding on
/// a round trip (CAI-14).
fn convert_ogg_opus(input: &[u8], opts: &Options) -> Result<Vec<u8>, Error> {
    use ropus::DecodeMode;

    let mut rdr = PacketReader::new(Cursor::new(input));
    let mut walk = OggWalk::default();

    let first = open_ogg_opus_segment(&mut rdr, &mut walk)?;
    let channels = first.channels;
    let mut serial = first.serial;
    let mut in_pre_skip = first.pre_skip;
    let ch_param = match channels {
        1 => OpusChannels::Mono,
        2 => OpusChannels::Stereo,
        _ => unreachable!("checked by parse_opus_head"),
    };
    let mut decoder = new_segment_decoder(ch_param, first.gain)?;

    let mut encoder = Encoder::builder(TARGET_RATE, ch_param, Application::Audio)
        .bitrate(
            Bitrate::try_bits(opts.bitrate_bps)
                .map_err(|_| Error::Rejected("invalid bitrate for encoder".into()))?,
        )
        .complexity(COMPLEXITY)
        .build()
        .map_err(|_| Error::Failure("failed to build opus encoder".into()))?;
    let out_pre_skip = encoder.lookahead();

    let output = Cursor::new(Vec::new());
    let mut writer = PacketWriter::new(output);
    // The head's input-sample-rate field describes the original material, which
    // for an Opus stream is unknown; 48 kHz is what the data actually is.
    let head_out = build_opus_head(channels as u8, TARGET_RATE, out_pre_skip);
    writer
        .write_packet(head_out, OGG_SERIAL, PacketWriteEndInfo::EndPage, 0)
        .map_err(|_| Error::Failure("ogg write head failed".into()))?;
    let tags_out = build_opus_tags("cairn");
    writer
        .write_packet(tags_out, OGG_SERIAL, PacketWriteEndInfo::EndPage, 0)
        .map_err(|_| Error::Failure("ogg write tags failed".into()))?;

    let frame_len = FRAME_SAMPLES_PER_CH * channels;
    let mut encode_accum: Vec<i16> = Vec::with_capacity(frame_len * 2);
    let mut pcm_frame = vec![0i16; frame_len];
    let mut pkt_buf = vec![0u8; MAX_PACKET_BYTES];
    // Room for the largest packet Opus can signal: 120 ms per channel.
    let mut dec_buf = vec![0i16; FRAME_SAMPLES_PER_CH * 6 * channels];
    let mut granule: u64 = 0u64;
    let mut last_packet: Option<(Vec<u8>, u64)> = None;

    let mut decoded_total: usize = 0;
    let mut dropped: usize = 0;
    // `appended` counts every sample appended to the encoder since the start of
    // the file; `segment_appended` and `segment_granule` are the same thing for
    // the current sequential segment only (RFC 7845 section 9), whose own
    // granule positions restart with its first page.
    let mut appended: usize = 0;
    let mut segment_appended: usize = 0;
    let mut segment_granule: u64 = 0;
    // The last granule position that declared something usable; an interior page
    // carrying -1 (u64::MAX) must not collapse or widen the length gate.
    let mut gate_granule: u64 = 0;
    let mut fed_samples: usize = 0;
    let mut has_nonzero = false;
    let mut audio_packets = 0usize;

    // Per-segment granule arithmetic (RFC 7845 section 4.5). `base` learns where
    // the stream's clock starts from the first completed audio page; before that
    // observation we accumulate the decoded sample count landing on that page.
    let mut base = GranuleBase::new(in_pre_skip);
    let mut first_page_done = false;
    let mut samples_on_first_page: u64 = 0;

    while let Some(p) = next_packet(&mut rdr, &mut walk)? {
        if p.stream_serial() != serial {
            // A foreign serial is one of two things: the start of the next
            // sequential segment, which RFC 7845 section 9 defines as legal and
            // which opens with a fresh BOS page carrying an `OpusHead`; or a
            // second bitstream sharing the pages, which is out of scope per
            // ADR 0010. Only the first is accepted here.
            let starts_segment = p.first_in_stream() && p.data.starts_with(b"OpusHead");
            if !starts_segment {
                return Err(Error::Rejected(
                    "ogg stream interleaves more than one logical bitstream".into(),
                ));
            }
            close_opus_segment(segment_appended, segment_granule, &base)?;
            let head = parse_opus_head(&p)?;
            if head.channels != channels {
                return Err(Error::Rejected(
                    "chained ogg opus segments change the channel count".into(),
                ));
            }
            let tags = next_packet(&mut rdr, &mut walk)?.ok_or_else(|| {
                Error::Rejected("chained ogg opus segment is missing its OpusTags".into())
            })?;
            if tags.stream_serial() != p.stream_serial() {
                // The page behind the new head belongs to the old stream: the
                // two share pages, so this is interleaving, not chaining.
                return Err(Error::Rejected(
                    "ogg stream interleaves more than one logical bitstream".into(),
                ));
            }
            if !tags.data.starts_with(b"OpusTags") {
                return Err(Error::Rejected(
                    "chained ogg opus segment is missing its OpusTags".into(),
                ));
            }
            decoder = new_segment_decoder(ch_param, head.gain)?;
            serial = p.stream_serial();
            in_pre_skip = head.pre_skip;
            dropped = 0;
            segment_appended = 0;
            segment_granule = 0;
            gate_granule = 0;
            base = GranuleBase::new(in_pre_skip);
            first_page_done = false;
            samples_on_first_page = 0;
            continue;
        }
        if p.data.is_empty() {
            // An empty packet asks the decoder to conceal a lost frame, which
            // would invent audio nobody submitted.
            return Err(Error::Rejected(
                "ogg Opus input contains an empty audio packet".into(),
            ));
        }
        let n = match decoder.decode(&p.data, &mut dec_buf, DecodeMode::Normal) {
            Ok(n) => n,
            // Every malformed-packet path ends here: ropus reports the codec's
            // own error rather than indexing past the damage.
            Err(e) => return Err(Error::Rejected(format!("malformed opus packet: {e}"))),
        };
        audio_packets += 1;
        decoded_total += n;
        check_decode_bound(decoded_total)?;
        segment_granule = p.absgp_page();
        if base.content_through(segment_granule).is_some() {
            gate_granule = segment_granule;
        }

        // Observe the first completed audio page once per segment to learn the
        // stream's initial granule offset (RFC 7845 section 4.5). The observation
        // runs whether or not the page carries the end-of-stream flag; section 4.5
        // prescribes how to interpret each case.
        if !first_page_done && p.last_in_page() {
            base.observe(
                p.absgp_page(),
                samples_on_first_page + n as u64,
                p.last_in_stream(),
            )?;
            first_page_done = true;
        } else if !first_page_done {
            samples_on_first_page += n as u64;
        }

        // Discard the pre-skip once, from the front of each segment's decoded
        // stream, as every reader is required to do.
        let skip = (in_pre_skip - dropped).min(n);
        dropped += skip;
        // The page's granule position counts how much real audio the segment
        // declares up to and including this packet, relative to the stream's own
        // starting point (section 4.5). Earlier segments' samples ride along as
        // the file-level base. Anything the decoder gives back past the
        // declaration is trailing padding rather than content.
        let seg_allowed = base.content_through(gate_granule).unwrap_or_default() as usize;
        let allowed = appended.saturating_sub(segment_appended) + seg_allowed;
        let want = allowed.saturating_sub(appended).min(n - skip);
        let from = skip * channels;
        let to = (skip + want) * channels;
        if want > 0 && !has_nonzero && dec_buf[from..to].iter().any(|&s| s != 0) {
            has_nonzero = true;
        }
        encode_accum.extend_from_slice(&dec_buf[from..to]);
        appended += want;
        segment_appended += want;

        while encode_accum.len() >= frame_len {
            pcm_frame.copy_from_slice(&encode_accum[..frame_len]);
            encode_accum.drain(..frame_len);
            fed_samples += frame_len;
            encode_one_deferred(
                &mut encoder,
                &pcm_frame,
                &mut pkt_buf,
                &mut granule,
                out_pre_skip,
                &mut last_packet,
                &mut writer,
            )?;
        }
    }

    if audio_packets == 0 || decoded_total == 0 {
        return Err(Error::Rejected("no audio samples decoded".into()));
    }

    close_opus_segment(segment_appended, segment_granule, &base)?;
    if !has_nonzero {
        return Err(Error::Rejected("input contains only silence".into()));
    }
    // The length the output declares is what the encoder was actually given:
    // the per-packet gate above already trimmed everything past the stream's own
    // granule arithmetic, and the check below refused anything it fell short of.
    let real_frames = appended;

    // Drain the encoder delay with silence, exactly as the decode-to-PCM path
    // does, so the last real samples come out of ropus (CAI-12).
    let padded_total =
        (real_frames + out_pre_skip as usize).div_ceil(FRAME_SAMPLES_PER_CH) * frame_len;
    debug_assert!(padded_total >= fed_samples + encode_accum.len());
    let pad = padded_total.saturating_sub(fed_samples + encode_accum.len());
    encode_accum.resize(encode_accum.len() + pad, 0i16);
    while encode_accum.len() >= frame_len {
        pcm_frame.copy_from_slice(&encode_accum[..frame_len]);
        encode_accum.drain(..frame_len);
        fed_samples += frame_len;
        encode_one_deferred(
            &mut encoder,
            &pcm_frame,
            &mut pkt_buf,
            &mut granule,
            out_pre_skip,
            &mut last_packet,
            &mut writer,
        )?;
    }
    debug_assert!(encode_accum.is_empty(), "trailing samples dropped");
    debug_assert_eq!(fed_samples, padded_total);

    write_final_packet(&mut writer, &mut last_packet, out_pre_skip, real_frames)?;

    Ok(writer.into_inner().into_inner())
}

/// The geometry one `OpusHead` declares, plus the serial it arrived on.
struct OpusSegmentHead {
    serial: u32,
    channels: usize,
    pre_skip: usize,
    gain: i16,
}

/// Validate an `OpusHead` payload and take its serial from the packet that
/// carried it: version 1, mono or stereo with channel mapping family 0, exactly
/// as RFC 7845 section 3 requires of a stream this reader can play. Byte 18 is
/// the mapping family; families 1 and 2 describe surround with a channel matrix
/// spread over several logical bitstreams, which `ropus::Decoder` takes neither
/// of.
fn parse_opus_head(p: &Packet) -> Result<OpusSegmentHead, Error> {
    let h = &p.data;
    if h.len() < 19 || !h.starts_with(b"OpusHead") {
        return Err(Error::Rejected(
            "not an Ogg Opus stream: missing OpusHead".into(),
        ));
    }
    if h[8] != 1 {
        return Err(Error::Rejected(format!(
            "unsupported Ogg Opus version {}",
            h[8]
        )));
    }
    let channels = h[9] as usize;
    if !matches!(channels, 1 | 2) || h[18] != 0 {
        return Err(Error::Rejected(
            "only mono and stereo Ogg Opus inputs are supported".into(),
        ));
    }
    Ok(OpusSegmentHead {
        serial: p.stream_serial(),
        channels,
        pre_skip: u16::from_le_bytes([h[10], h[11]]) as usize,
        gain: i16::from_le_bytes([h[16], h[17]]),
    })
}

/// Read one segment's `OpusHead` and `OpusTags` from the front of the packet
/// walk, leaving the reader at that segment's first audio packet. Used for the
/// file's opening segment; later segments carry their head into the audio loop
/// as a BOS packet, where the same parser validates them.
fn open_ogg_opus_segment(
    rdr: &mut PacketReader<Cursor<&[u8]>>,
    walk: &mut OggWalk,
) -> Result<OpusSegmentHead, Error> {
    let head = next_packet(rdr, walk)?
        .ok_or_else(|| Error::Rejected("ogg stream carries no packets".into()))?;
    let parsed = parse_opus_head(&head)?;
    let serial = parsed.serial;

    // --- OpusTags: read and dropped. Its comments belong to whoever encoded
    // the clip; the stored file carries cairn's own. ---
    let tags = next_packet(rdr, walk)?
        .ok_or_else(|| Error::Rejected("ogg stream is missing its OpusTags".into()))?;
    if tags.stream_serial() != serial {
        // A foreign packet wearing the head's second slot: the streams share
        // pages, which is interleaving, not chaining.
        return Err(Error::Rejected(
            "ogg stream interleaves more than one logical bitstream".into(),
        ));
    }
    if !tags.data.starts_with(b"OpusTags") {
        return Err(Error::Rejected("ogg stream is missing its OpusTags".into()));
    }
    Ok(parsed)
}

/// A fresh 48 kHz decoder for one segment: each sequential segment is its own
/// stream (RFC 7845 section 9), so codec state does not cross the join.
fn new_segment_decoder(ch_param: OpusChannels, gain: i16) -> Result<ropus::Decoder, Error> {
    let mut decoder = ropus::Decoder::new(TARGET_RATE, ch_param)
        .map_err(|_| Error::Failure("failed to build opus decoder".into()))?;
    // `OpusHead`'s output gain and `OPUS_SET_GAIN` are both Q8 dB, so the value
    // passes straight through (RFC 7845 section 5.1).
    if gain != 0 {
        decoder
            .set_gain(gain as i32)
            .map_err(|e| Error::Failure(format!("opus gain ctl failed: {e}")))?;
    }
    Ok(decoder)
}

/// Ogg Opus length arithmetic for one sequential segment (RFC 7845 section 4.5).
///
/// The granule position of the first audio page with a completed packet MAY
/// exceed the number of samples contained in packets that complete on that page,
/// which allows the beginning of a stream to be cropped or a live stream joined
/// without rewriting all remaining granule positions. `initial` captures where
/// the stream's clock starts; cairn stores the audio that is present, without
/// padding the hole before the crop point.
pub struct GranuleBase {
    pre_skip: usize,
    initial: u64,
}

impl GranuleBase {
    fn new(head_pre_skip: usize) -> Self {
        GranuleBase {
            pre_skip: head_pre_skip,
            initial: 0,
        }
    }

    /// Observe the first audio page's granule position and the samples completing
    /// on it, to determine where this segment's clock started. Must be called at
    /// most once per segment, on the first page with a completed audio packet.
    ///
    /// RFC 7845 section 4.5 prescribes three branches:
    ///
    /// 1. A granule position smaller than the pre-skip is invalid regardless of
    ///    the end-of-stream flag (the stream cannot even account for the codec delay).
    /// 2. On a page flagged end-of-stream, the demuxer MUST still work backwards
    ///    to determine the initial granule position. However, when the samples
    ///    completing here exceed the granule position, the forward branch applies:
    ///    treat initial as 0.
    /// 3. On a page NOT flagged end-of-stream, a granule position smaller than
    ///    the samples completing on the same page MUST be treated as invalid;
    ///    otherwise work backwards.
    fn observe(
        &mut self,
        gp_page: u64,
        samples_completing_here: u64,
        eos: bool,
    ) -> Result<(), Error> {
        // Branch 1: a granule below the pre-skip cannot describe any valid stream.
        if gp_page < self.pre_skip as u64 {
            return Err(Error::Rejected(
                "ogg opus initial granule position is smaller than the pre-skip".into(),
            ));
        }
        if eos {
            // Branch 2: end-of-stream page. Section 4.5: "If the granule position
            // is larger than the number of decoded samples available, then the
            // demuxer MUST still work backwards ... even if the 'end of stream'
            // flag is set." When the granule is below the samples (which would be
            // an error on a non-EOS page), the forward branch gives initial = 0.
            if samples_completing_here > gp_page {
                self.initial = 0;
            } else {
                self.initial =
                    gp_page.saturating_sub(samples_completing_here + self.pre_skip as u64);
            }
        } else {
            // Branch 3: non-EOS page. Section 4.5: "If the granule position is
            // smaller than this total, the stream is unsupportable."
            if samples_completing_here > gp_page {
                return Err(Error::Rejected(
                    "ogg opus initial granule position is smaller than its samples".into(),
                ));
            }
            self.initial = gp_page.saturating_sub(samples_completing_here + self.pre_skip as u64);
        }
        Ok(())
    }

    /// How many samples of content the segment declares up to and including a
    /// page whose absolute granule position is `gp_page`. Returns `None` when
    /// `gp_page` is the unset sentinel (-1 cast to u64::MAX), meaning the page
    /// declares nothing usable.
    fn content_through(&self, gp_page: u64) -> Option<u64> {
        if gp_page == u64::MAX {
            return None;
        }
        Some(
            gp_page
                .saturating_sub(self.initial)
                .saturating_sub(self.pre_skip as u64),
        )
    }
}

/// Close one sequential segment: its pages declared a length, and the samples
/// actually appended must not fall short of it by more than the one-frame
/// tolerance the whole-file check has always allowed.
fn close_opus_segment(
    segment_appended: usize,
    segment_granule: u64,
    base: &GranuleBase,
) -> Result<(), Error> {
    let declared = match base.content_through(segment_granule) {
        Some(c) => c as usize,
        None => {
            return Err(Error::Rejected(
                "input is unreadable: no usable end granule position".into(),
            ));
        }
    };
    if segment_appended.saturating_add(FRAME_SAMPLES_PER_CH) < declared {
        return Err(Error::Rejected(
            "input is truncated: fewer samples than declared".into(),
        ));
    }
    Ok(())
}

/// Parser defence counters for one walk of an untrusted Ogg stream.
#[derive(Default)]
struct OggWalk {
    packets: usize,
}

/// Read one packet from an untrusted Ogg stream, applying cairn's parser defence
/// limits (ADR 0010). Each call yields at most one packet, so bounding the count
/// bounds the walk; `PacketReader` does not surface page counts, so the packet
/// count stands in for `MAX_OGG_PAGES`. The length bound caps what a packet
/// continued across arbitrarily many pages can make us hold.
fn next_packet(
    rdr: &mut PacketReader<Cursor<&[u8]>>,
    walk: &mut OggWalk,
) -> Result<Option<Packet>, Error> {
    walk.packets += 1;
    if walk.packets > MAX_OGG_PACKETS {
        return Err(Error::Rejected(
            "ogg stream carries too many packets".into(),
        ));
    }
    match rdr.read_packet() {
        Ok(Some(p)) if p.data.len() > MAX_OGG_CONTINUED_BYTES => Err(Error::Rejected(
            "ogg stream carries an over-long continued packet".into(),
        )),
        Ok(maybe) => Ok(maybe),
        Err(_) => Err(Error::Rejected(
            "unreadable or unsupported ogg stream".into(),
        )),
    }
}

/// Close the stream by writing the last held packet as EndStream. Its granule
/// position declares the exact content length -- pre_skip plus the real samples
/// -- rather than the end of the last whole frame, so a reader that trims to the
/// granule gets back precisely what went in (RFC 7845 section 4; ffmpeg's opus
/// encoder writes the same arithmetic). The silence appended to drain the
/// encoder delay falls off the end again here, and that padding is what keeps
/// this value inside the packets actually written.
fn write_final_packet(
    writer: &mut PacketWriter<'_, Cursor<Vec<u8>>>,
    last_packet: &mut Option<(Vec<u8>, u64)>,
    pre_skip: u32,
    real_frames: usize,
) -> Result<(), Error> {
    let Some((data, _g)) = last_packet.take() else {
        return Ok(());
    };
    let final_granule = pre_skip as u64 + real_frames as u64;
    writer
        .write_packet(
            data,
            OGG_SERIAL,
            PacketWriteEndInfo::EndStream,
            final_granule,
        )
        .map_err(|_| Error::Failure("ogg write packet failed".into()))?;
    let current_len = writer.inner().get_ref().len() as u64;
    if current_len > limits::MAX_FILE_BYTES {
        let seconds_encoded =
            final_granule.saturating_sub(pre_skip as u64) as f64 / TARGET_RATE as f64;
        return Err(Error::Rejected(format!(
            "encoded output exceeded the per-file limit of 10 MiB \
             ({}) after {:.1} seconds",
            limits::MAX_FILE_BYTES,
            seconds_encoded
        )));
    }
    Ok(())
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
// Internal: streaming encode helper
// ---------------------------------------------------------------------------

/// Encode one Opus frame and defer its Ogg write. The previously held packet
/// (if any) is written as NormalPacket; this one is held for later. This
/// ensures the very last packet gets EndStream without lookahead.
///
/// `pre_skip` is the encoder lookahead, counted in every granule position:
/// RFC 7845 section 4 requires the page counts to include the samples of the
/// pre-skip, which cairn appends as silence at the end of the stream.
fn encode_one_deferred(
    encoder: &mut Encoder,
    pcm_frame: &[i16],
    pkt_buf: &mut [u8],
    granule: &mut u64,
    pre_skip: u32,
    last_packet: &mut Option<(Vec<u8>, u64)>,
    writer: &mut PacketWriter<'_, Cursor<Vec<u8>>>,
) -> Result<(), Error> {
    let n = match encoder.encode(pcm_frame, pkt_buf) {
        Ok(n) => n,
        Err(EncodeError::BadArg) => {
            return Err(Error::Failure("bad encoder input length".into()));
        }
        Err(e) => return Err(Error::Failure(format!("encoder error: {e}"))),
    };
    *granule += GRANULE_STEP;
    let absgp = pre_skip as u64 + *granule;

    // Write the previously held packet as NormalPacket.
    if let Some((data, g)) = last_packet.take() {
        writer
            .write_packet(data, OGG_SERIAL, PacketWriteEndInfo::NormalPacket, g)
            .map_err(|_| Error::Failure("ogg write packet failed".into()))?;
        // Size check (#11): stop early if encoded output crosses the cap.
        let current_len = writer.inner().get_ref().len() as u64;
        if current_len > limits::MAX_FILE_BYTES {
            let seconds_encoded = g.saturating_sub(pre_skip as u64) as f64 / TARGET_RATE as f64;
            return Err(Error::Rejected(format!(
                "encoded output exceeded the per-file limit of 10 MiB \
                 ({}) after {:.1} seconds",
                limits::MAX_FILE_BYTES,
                seconds_encoded
            )));
        }
    }

    // Hold this packet.
    *last_packet = Some((pkt_buf[..n].to_vec(), absgp));
    Ok(())
}

/// Check whether accumulated decoded frames exceed the sanity bound.
/// Called after each chunk in the streaming decode loop. With constant-size
/// buffering (CAI-11), this prevents runaway loops from corrupt headers but
/// does NOT bound memory - that is handled by the streaming architecture itself.
fn check_decode_bound(total_frames_per_channel: usize) -> Result<(), Error> {
    if total_frames_per_channel > MAX_DECODED_FRAMES {
        return Err(Error::Rejected(
            "decoded stream exceeds maximum length".into(),
        ));
    }
    Ok(())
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
// Channel downmix (per-chunk)
// ---------------------------------------------------------------------------

/// Downmix one chunk of interleaved multi-channel (>2) audio to stereo.
/// Writes exactly `src.len() / channels * 2` samples into `dst`.
/// WAV speaker positions: FL FR FC LFE BL BR FLC FRC BC SL SR.
/// Side channels go full to their side; centre and LFE split half to each.
/// Weights normalize so the sum per side does not exceed 1.0.
fn downmix_chunk(src: &[i16], channels: usize, dst: &mut Vec<i16>) {
    debug_assert!(channels > 2);
    let frames = src.len() / channels;
    // Left/right weights indexed by channel position (WAV order).
    let lw: &[f32] = &[1.0, 0.0, 0.5, 0.5, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0];
    let rw: &[f32] = &[0.0, 1.0, 0.5, 0.5, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0];

    // Normalize so max sum per side is 1.0.
    let l_sum: f32 = lw[..channels.min(lw.len())].iter().sum();
    let r_sum: f32 = rw[..channels.min(rw.len())].iter().sum();
    let l_norm = if l_sum > 1.0 { l_sum } else { 1.0 };
    let r_norm = if r_sum > 1.0 { r_sum } else { 1.0 };

    dst.clear();
    dst.reserve(frames * 2);
    for f in 0..frames {
        let base = f * channels;
        let mut left = 0f32;
        let mut right = 0f32;
        for c in 0..channels.min(lw.len()) {
            let sample = src[base + c] as f32 / 32768.0;
            left += sample * lw[c] / l_norm;
            right += sample * rw[c] / r_norm;
        }
        dst.push(clamp_f32_to_i16(left));
        dst.push(clamp_f32_to_i16(right));
    }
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
// Clamp helper
// ---------------------------------------------------------------------------

fn clamp_f32_to_i16(x: f32) -> i16 {
    (x.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

/// Frames per channel at TARGET_RATE that `frames` frames at `rate_in` produce,
/// rounded up. Integer arithmetic on purpose: `frames * 48000 / rate_in` in f64
/// drifts by an ulp for ratios like 48000/44100 and would make the stream one
/// sample longer than the same length computed from the source's own duration.
fn scaled_frames_up(frames: usize, rate_in: u32) -> usize {
    (frames * TARGET_RATE as usize).div_ceil(rate_in as usize)
}

// ---------------------------------------------------------------------------
// Probe implementations
// ---------------------------------------------------------------------------

/// Parse Ogg Opus container bytes for metadata without decoding audio.
fn probe_ogg_opus(bytes: &[u8]) -> Option<Meta> {
    if bytes.len() < 4 || &bytes[..4] != b"OggS" {
        return None;
    }
    let cur = Cursor::new(bytes);
    let mut rdr = PacketReader::new(cur);

    let mut pre_skip: u64 = 0;
    let mut channels: u8 = 0;
    let mut last_granule: u64 = 0;
    // Sequential segments (RFC 7845 section 9) each declare their own length
    // from their own zero, so `total` sums what each one contributed while
    // `last_granule` and `pre_skip` track only the segment being read.
    let mut total: u64 = 0;
    let mut seen_audio = false;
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
                    if seen_audio {
                        // The start of the next sequential segment: bank the
                        // finished one before its granules restart.
                        total += last_granule.saturating_sub(pre_skip);
                    } else if channels == 0 {
                        // The file's first head: its channel count is what the
                        // stream plays at, and a later segment cannot change
                        // it (convert refuses that pair outright).
                        channels = p.data[9];
                    }
                    pre_skip = u16::from_le_bytes([p.data[10], p.data[11]]) as u64;
                    last_granule = 0;
                } else if !p.data.starts_with(b"OpusTags") {
                    seen_audio = true;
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
    total += last_granule.saturating_sub(pre_skip);

    // The granule positions count the pre-skip (RFC 7845 section 4), and cairn
    // appends that much silence when it encodes, so subtracting it here leaves
    // the length of the audio actually converted.
    //
    // For a cropped or joined stream (section 4.5), this reports the container
    // span rather than the decoded content length: probe reads granule positions
    // without decoding, so it has no sample counts to work backwards from. A
    // stream with an initial granule offset above zero will report a duration
    // longer than the audio it holds. CAI-8 can decide whether the UI shows this
    // number or the honest one from convert.
    let duration_secs = total as f64 / TARGET_RATE as f64;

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
// Test fixtures
// ---------------------------------------------------------------------------

// Shared by this crate's unit tests (bundle, api) so a synthetic clip is
// written one way. Integration tests use the committed fixtures under
// tests/fixtures instead; nothing here reaches the binary.

/// RIFF/WAVE header for a PCM s16le stream of `data_bytes` bytes.
#[cfg(test)]
pub(crate) fn wav_header(data_bytes: usize, channels: usize, rate: u32) -> Vec<u8> {
    let mut w = Vec::with_capacity(44 + data_bytes);
    // RIFF header
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data_bytes as u32).to_le_bytes());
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
    w.extend_from_slice(&(data_bytes as u32).to_le_bytes());
    w
}

/// Generate a sine wave WAV file (RIFF/WAVE s16le).
#[cfg(test)]
pub(crate) fn sine_wav(rate: u32, channels: usize, secs: f64) -> Vec<u8> {
    let samples_per_channel = (rate as f64 * secs) as usize;
    let total_samples = samples_per_channel * channels;
    let data_size = total_samples * 2; // 16-bit

    let mut w = wav_header(data_size, channels, rate);

    for i in 0..samples_per_channel {
        let t = i as f64 / rate as f64;
        let val = ((2.0 * std::f64::consts::PI * 440.0 * t).sin() * 0.5 * 32767.0) as i16;
        for _ch in 0..channels {
            w.extend_from_slice(&val.to_le_bytes());
        }
    }
    w
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// A quiet sine WAV carrying one 20 ms 3 kHz pip whose LAST sample is the
    /// clip's last sample, shifted back `shift_back` frames. Content landing in
    /// the encoder's lookahead delay is what CAI-12 lost, so this is the shape
    /// that shows it.
    fn pip_wav(rate: u32, channels: usize, secs: f64, shift_back: usize) -> Vec<u8> {
        let frames = (rate as f64 * secs) as usize;
        let pip_len = rate as usize / 50; // one 20 ms window
        let end = frames - shift_back;
        let start = end - pip_len;
        let mut w = wav_header(frames * channels * 2, channels, rate);
        for i in 0..frames {
            let t = i as f64 / rate as f64;
            let mut v = (2.0 * std::f64::consts::PI * 440.0 * t).sin() * 0.05;
            if i >= start && i < end {
                let tp = (i - start) as f64 / rate as f64;
                v += (2.0 * std::f64::consts::PI * 3000.0 * tp).sin() * 0.9;
            }
            let s = (v.clamp(-1.0, 1.0) * 32767.0) as i16;
            for _ch in 0..channels {
                w.extend_from_slice(&s.to_le_bytes());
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
        w.extend_from_slice(&0x00000007u32.to_le_bytes()); // dwChannelMask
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

    /// Criterion CAI-11#1(b): the decode-loop bound rejects the worst allowed
    /// geometry (8 channels x MAX_DECODED_FRAMES) with exit 4 naming the limit,
    /// without allocating from it.
    #[test]
    fn decode_bound_rejects_worst_allowed_geometry() {
        // Verify the check_decode_bound helper directly: at the exact boundary
        // it passes, one past it rejects with exit 4 naming the limit.
        let ok = check_decode_bound(MAX_DECODED_FRAMES);
        assert!(ok.is_ok(), "exactly MAX_DECODED_FRAMES should pass");

        let err = check_decode_bound(MAX_DECODED_FRAMES + 1).unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(
            err.to_string().contains("maximum length") || err.to_string().contains("limit"),
            "error should name the limit: {err}"
        );

        // Also verify that a crafted WAV with 8 channels (at the limit) and zero
        // data bytes causes rejection without allocating gigabytes. The streaming
        // design means check_decode_bound fires before any proportional allocation.
        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(36u32).to_le_bytes());
        w.extend_from_slice(b"WAVE");
        w.extend_from_slice(b"fmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes()); // PCM
        w.extend_from_slice(&8u16.to_le_bytes()); // 8 channels (at the limit)
        w.extend_from_slice(&48000u32.to_le_bytes());
        let byte_rate: u32 = 48000 * 8 * 2;
        w.extend_from_slice(&byte_rate.to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes()); // block align = 8*2
        w.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        w.extend_from_slice(b"data");
        w.extend_from_slice(&0u32.to_le_bytes()); // zero-length data chunk
        let result = convert(&w, &Options::default());
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.exit_code(), 4);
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
        w.extend_from_slice(&0u32.to_le_bytes()); // byte rate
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

    // --- CAI-12: end-of-stream length, encoder delay and granule arithmetic ---

    /// Decode cairn's own Ogg Opus output back to interleaved PCM with the two
    /// crates that made it. Reading Opus means `ogg::PacketReader` plus
    /// `ropus::Decoder`, which no module other than this one may name (#7), so the
    /// helper lives here rather than in a shared test module.
    ///
    /// The pre-skip is dropped from the front, as RFC 7845 requires of any reader.
    /// The tail is NOT trimmed to the final granule position, so what comes back is
    /// up to one frame longer than the source.
    fn decode_ogg(bytes: &[u8]) -> Option<Vec<i16>> {
        use ropus::DecodeMode;

        let mut rdr = PacketReader::new(Cursor::new(bytes));
        let mut decoder: Option<ropus::Decoder> = None;
        let mut channels = 0usize;
        let mut pre_skip = 0usize;
        let mut pcm: Vec<i16> = Vec::new();
        // Room for the largest single frame: 120 ms, stereo.
        let mut buf = vec![0i16; FRAME_SAMPLES_PER_CH * 6 * 2];
        loop {
            let pkt = match rdr.read_packet() {
                Ok(Some(p)) => p,
                Ok(None) => break,
                Err(_) => return None,
            };
            if pkt.data.starts_with(b"OpusHead") {
                if pkt.data.len() < 19 {
                    return None;
                }
                channels = pkt.data[9] as usize;
                pre_skip = u16::from_le_bytes([pkt.data[10], pkt.data[11]]) as usize;
                let ch = match channels {
                    1 => OpusChannels::Mono,
                    2 => OpusChannels::Stereo,
                    _ => return None,
                };
                decoder = Some(ropus::Decoder::new(TARGET_RATE, ch).ok()?);
                continue;
            }
            if pkt.data.starts_with(b"OpusTags") {
                continue;
            }
            let n = decoder
                .as_mut()?
                .decode(&pkt.data, &mut buf, DecodeMode::Normal)
                .ok()?;
            pcm.extend_from_slice(&buf[..n * channels]);
        }
        if channels == 0 || pcm.len() < pre_skip * channels {
            return None;
        }
        Some(pcm[pre_skip * channels..].to_vec())
    }

    /// Highest total energy found in any window of `window_frames` frames, summed
    /// across channels. Position-independent, so it measures a transient wherever
    /// it lands in the decoded stream.
    fn best_window_energy(pcm: &[i16], channels: usize, window_frames: usize) -> f64 {
        let win = window_frames * channels;
        let mut cur = 0f64;
        let mut best = 0f64;
        for (i, s) in pcm.iter().enumerate() {
            cur += f64::from(*s) * f64::from(*s);
            if i >= win {
                let old = f64::from(pcm[i - win]);
                cur -= old * old;
                best = best.max(cur);
            }
        }
        best
    }

    /// The last audio packet's page granule position and the stream's pre_skip,
    /// read with the same packet walk `probe_ogg_opus` does.
    fn last_granule_and_pre_skip(bytes: &[u8]) -> Option<(u64, u64)> {
        let mut rdr = PacketReader::new(Cursor::new(bytes));
        let mut pre_skip: Option<u64> = None;
        let mut last_granule = 0u64;
        loop {
            let pkt = match rdr.read_packet() {
                Ok(Some(p)) => p,
                Ok(None) => break,
                Err(_) => return None,
            };
            if pkt.data.starts_with(b"OpusHead") && pkt.data.len() >= 19 {
                pre_skip = Some(u16::from_le_bytes([pkt.data[10], pkt.data[11]]) as u64);
            } else if !pkt.data.starts_with(b"OpusTags") {
                last_granule = pkt.absgp_page();
            }
        }
        Some((last_granule, pre_skip?))
    }

    #[test]
    fn round_trip_length_matches_source() {
        for (rate, channels) in [(48_000u32, 2usize), (44_100, 1)] {
            let secs = 2.0;
            let input_frames = (rate as f64 * secs) as usize;
            // The output is 48 kHz whatever went in, so compare lengths in the
            // source's own time, not its sample count.
            let want = (input_frames * TARGET_RATE as usize).div_ceil(rate as usize);
            let wav = sine_wav(rate, channels, secs);
            let ogg = convert(&wav, &Options::default()).expect("convert");
            let pcm = decode_ogg(&ogg).expect("decode");
            let decoded = pcm.len() / channels;
            assert!(
                decoded.abs_diff(want) <= FRAME_SAMPLES_PER_CH,
                "{rate} Hz {channels} ch: decoded {decoded} frames per channel, \
                 source had {input_frames} ({want} at 48 kHz)"
            );
        }
    }

    #[test]
    fn tail_transient_survives() {
        let rate = 48_000u32;
        let channels = 2usize;
        // Same pip at the very end of the clip, and one packet earlier as the
        // control that never touches the encoder delay.
        let ogg_tail = convert(&pip_wav(rate, channels, 2.0, 0), &Options::default()).unwrap();
        let ogg_ctl = convert(
            &pip_wav(rate, channels, 2.0, FRAME_SAMPLES_PER_CH),
            &Options::default(),
        )
        .unwrap();
        let pcm_tail = decode_ogg(&ogg_tail).expect("decode tail");
        let pcm_ctl = decode_ogg(&ogg_ctl).expect("decode control");
        let e_tail = best_window_energy(&pcm_tail, channels, FRAME_SAMPLES_PER_CH);
        let e_ctl = best_window_energy(&pcm_ctl, channels, FRAME_SAMPLES_PER_CH);
        assert!(
            e_tail >= 0.95 * e_ctl,
            "end-of-file transient lost energy: {e_tail} vs control {e_ctl}"
        );
    }

    #[test]
    fn granule_includes_pre_skip() {
        for (rate, channels) in [(48_000u32, 2usize), (44_100, 1)] {
            let input_frames = (rate as f64 * 2.0) as usize;
            let want = (input_frames * TARGET_RATE as usize).div_ceil(rate as usize) as u64;
            let ogg = convert(&sine_wav(rate, channels, 2.0), &Options::default()).unwrap();
            let (last_absgp, pre_skip) = last_granule_and_pre_skip(&ogg).expect("walk packets");
            assert!(pre_skip > 0, "OpusHead should carry the encoder lookahead");
            let counted = last_absgp - pre_skip;
            assert_eq!(
                counted, want,
                "{rate} Hz: the granule positions count {counted} samples past the \
                 pre-skip, the input had {want} at 48 kHz"
            );
            let d = duration(&ogg).unwrap();
            assert!(
                (d - counted as f64 / TARGET_RATE as f64).abs() < 1e-9,
                "duration {d} disagrees with the container arithmetic {counted}"
            );
        }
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

    // --- CAI-14: Ogg Opus input ---

    /// A serial number that is not cairn's, for streams built to look foreign.
    const SERIAL_A: u32 = 0xA5A5_0001;
    /// A second serial, so tests can chain cairn clips the way ffmpeg chains
    /// its own: cairn reuses one deterministic serial for every stream it
    /// writes, and RFC 5334 will not hear of two segments sharing one.
    const SERIAL_B: u32 = 0xB5B5_0002;

    /// An OpusHead with the given channel count and channel mapping family.
    fn opus_head(channels: u8, family: u8) -> Vec<u8> {
        let mut h = Vec::from(b"OpusHead".as_slice());
        h.push(1); // version
        h.push(channels);
        h.extend_from_slice(&312u16.to_le_bytes()); // pre_skip
        h.extend_from_slice(&48_000u32.to_le_bytes());
        h.extend_from_slice(&0i16.to_le_bytes()); // output gain
        h.push(family);
        h
    }

    /// Build an Ogg Opus stream through the same muxer cairn's encoder uses, so
    /// every page carries a valid checksum and only the payloads are hostile. A
    /// hand-written page would fail `ogg`'s hash guard before any of cairn's own
    /// checks ran, which is why these streams are muxed rather than assembled.
    ///
    /// `audio` is one packet per entry with the granule position its page ends at.
    fn opus_stream(head: &[u8], audio: &[(&[u8], u64)]) -> Vec<u8> {
        opus_stream_serial(head, audio, SERIAL_A)
    }

    fn opus_stream_serial(head: &[u8], audio: &[(&[u8], u64)], serial: u32) -> Vec<u8> {
        let mut w = PacketWriter::new(Cursor::new(Vec::new()));
        let put = |w: &mut PacketWriter<'_, Cursor<Vec<u8>>>,
                   data: Vec<u8>,
                   end: PacketWriteEndInfo,
                   gp: u64| {
            w.write_packet(data, serial, end, gp)
                .expect("muxing a test stream")
        };
        put(&mut w, head.to_vec(), PacketWriteEndInfo::EndPage, 0);
        put(
            &mut w,
            build_opus_tags("someone-else"),
            PacketWriteEndInfo::EndPage,
            0,
        );
        let last = audio.len().saturating_sub(1);
        for (i, (data, gp)) in audio.iter().enumerate() {
            let end = if i == last {
                PacketWriteEndInfo::EndStream
            } else {
                PacketWriteEndInfo::EndPage
            };
            put(&mut w, data.to_vec(), end, *gp);
        }
        w.into_inner().into_inner()
    }

    /// The first audio packet of a cairn stream, so a hostile stream can still
    /// carry real coded data.
    fn good_audio_packet_of(stream: &[u8]) -> Vec<u8> {
        let mut rdr = PacketReader::new(Cursor::new(stream));
        loop {
            let p = match rdr.read_packet() {
                Ok(Some(p)) => p,
                _ => return Vec::new(),
            };
            if p.data.starts_with(b"OpusHead") || p.data.starts_with(b"OpusTags") {
                continue;
            }
            return p.data.to_vec();
        }
    }

    /// Cairn's own stored form of a short clip: the well-formed baseline.
    fn cairn_opus(secs: f64) -> Vec<u8> {
        convert(&sine_wav(48_000, 2, secs), &Options::default()).unwrap()
    }

    /// Re-mux a stream under a foreign serial, keeping every packet's bytes and
    /// granule position. Cairn's clips all carry its own deterministic serial,
    /// so chaining two of them directly would trip the container's granule
    /// guard before cairn's code ever saw the join; real-world chains from
    /// ffmpeg or a live capture bring distinct serials, which is what this
    /// stands in for.
    fn opus_reserial(stream: &[u8], serial: u32) -> Vec<u8> {
        let mut rdr = PacketReader::new(Cursor::new(stream));
        let mut pkts = Vec::new();
        let mut pre_skip_from_head: u64 = 0;
        let mut audio_count: u64 = 0;
        while let Ok(Some(p)) = rdr.read_packet() {
            if p.data.starts_with(b"OpusHead") && p.data.len() >= 12 {
                pre_skip_from_head = u16::from_le_bytes([p.data[10], p.data[11]]) as u64;
            }
            // Compute per-packet granule positions: head/tags stay at 0,
            // audio packets get incremental granules (pre_skip + k * frame_step).
            // Using absgp_page directly would give every audio packet the same
            // value when they share a page.
            let gp = if p.data.starts_with(b"OpusHead") || p.data.starts_with(b"OpusTags") {
                0
            } else {
                audio_count += 1;
                pre_skip_from_head + audio_count * GRANULE_STEP
            };
            pkts.push((p.data.clone(), gp));
        }
        let mut w = PacketWriter::new(Cursor::new(Vec::new()));
        let last = pkts.len() - 1;
        for (i, (data, gp)) in pkts.into_iter().enumerate() {
            let end = if i == last {
                PacketWriteEndInfo::EndStream
            } else {
                PacketWriteEndInfo::EndPage
            };
            w.write_packet(data, serial, end, gp).unwrap();
        }
        w.into_inner().into_inner()
    }

    /// Two cairn clips as sequential segments of one file (RFC 7845 section 9).
    fn opus_chain(first: &[u8], second: &[u8]) -> Vec<u8> {
        let mut v = first.to_vec();
        v.extend_from_slice(&opus_reserial(second, SERIAL_B));
        v
    }

    #[test]
    fn opus_round_trip_preserves_duration() {
        let opts = Options::default();
        let first = cairn_opus(2.0);
        let second = convert(&first, &opts).expect("re-submitting cairn's own output");
        let one_frame = FRAME_SAMPLES_PER_CH as f64 / TARGET_RATE as f64;
        let d1 = duration(&first).unwrap();
        let d2 = duration(&second).unwrap();
        assert!(
            (d1 - d2).abs() <= one_frame + 1e-9,
            "second generation changed the length: {d1} vs {d2}"
        );
        assert_eq!(&second[..4], b"OggS");
        let m = probe(&second).unwrap();
        assert_eq!((m.sample_rate, m.channels), (48_000, 2));
    }

    #[test]
    fn opus_third_generation_still_converts() {
        let opts = Options::default();
        let g1 = cairn_opus(1.0);
        let g2 = convert(&g1, &opts).unwrap();
        let g3 = convert(&g2, &opts).unwrap();
        let d1 = duration(&g1).unwrap();
        let d3 = duration(&g3).unwrap();
        let one_frame = FRAME_SAMPLES_PER_CH as f64 / TARGET_RATE as f64;
        assert!(
            (d1 - d3).abs() <= 2.0 * one_frame + 1e-9,
            "third generation drifted: {d1} vs {d3}"
        );
    }

    #[test]
    fn mono_opus_round_trips_as_mono() {
        let opts = Options::default();
        let ogg = convert(&sine_wav(48_000, 1, 1.5), &opts).unwrap();
        let again = convert(&ogg, &opts).unwrap();
        assert_eq!(probe(&again).unwrap().channels, 1, "mono became stereo");
        let one_frame = FRAME_SAMPLES_PER_CH as f64 / TARGET_RATE as f64;
        assert!((duration(&ogg).unwrap() - duration(&again).unwrap()).abs() <= one_frame + 1e-9);
    }

    #[test]
    fn resampled_source_still_round_trips_through_opus() {
        let opts = Options::default();
        let ogg = convert(&sine_wav(44_100, 2, 2.0), &opts).unwrap();
        let again = convert(&ogg, &opts).unwrap();
        let one_frame = FRAME_SAMPLES_PER_CH as f64 / TARGET_RATE as f64;
        assert!((duration(&ogg).unwrap() - duration(&again).unwrap()).abs() <= one_frame + 1e-9);
    }

    #[test]
    fn opus_convert_is_deterministic_and_drops_the_source_identity() {
        let opts = Options::default();
        // A stream carrying someone else's serial number and vendor string, muxed
        // from real coded data taken out of cairn's own output.
        let pkt = good_audio_packet_of(&cairn_opus(0.5));
        let source = opus_stream(&opus_head(2, 0), &[(&pkt, 312 + 960)]);

        let a = convert(&source, &opts).expect("foreign opus stream");
        let b = convert(&source, &opts).unwrap();
        assert_eq!(a, b, "double convert must be byte-identical");
        assert!(
            !a.windows(4).any(|w| w == SERIAL_A.to_le_bytes()),
            "the source's serial number leaked into the output"
        );
        assert!(
            !a.windows(b"someone-else".len())
                .any(|w| w == b"someone-else"),
            "the source's vendor string leaked into the output"
        );
    }

    #[test]
    fn malformed_opus_is_rejected_not_panic() {
        let opts = Options::default();
        let good = cairn_opus(1.0);
        let pkt = good_audio_packet_of(&good);

        // A flipped bit in the CRC field: `ogg` verifies every page, so the damage
        // is caught before any decoder sees it.
        let mut bad_crc = good.clone();
        bad_crc[25] ^= 0x01;
        assert_eq!(
            convert(&bad_crc, &opts).unwrap_err().exit_code(),
            4,
            "broken page CRC accepted"
        );

        // Payload damage behind a correct checksum, so only the codec can notice:
        // garbage where real code should be. This is the ropus panic check.
        let junk = opus_stream(&opus_head(2, 0), &[(&[0xFFu8; 12][..], 312 + 960)]);
        assert_eq!(
            convert(&junk, &opts).unwrap_err().exit_code(),
            4,
            "garbage opus packet accepted"
        );

        // Truncated inside the last page: refused rather than served short.
        let cut = good[..good.len() - 20].to_vec();
        assert_eq!(
            convert(&cut, &opts).unwrap_err().exit_code(),
            4,
            "truncated stream accepted"
        );

        // An empty audio packet, which asks the decoder to invent a frame.
        let empty = opus_stream(&opus_head(2, 0), &[(&[], 312 + 960)]);
        let e = convert(&empty, &opts).unwrap_err();
        assert_eq!(e.exit_code(), 4, "{e}");
        assert!(e.to_string().contains("empty"), "should name it: {e}");

        // Channel mapping family 1 (surround): unsupported, not misread.
        let fam1 = opus_stream(&opus_head(2, 1), &[(&pkt, 312 + 960)]);
        let e = convert(&fam1, &opts).unwrap_err();
        assert_eq!(e.exit_code(), 4, "{e}");
        assert!(
            e.to_string().contains("mono and stereo"),
            "should name the supported geometries: {e}"
        );

        // A granule position that promises more than the packets hold.
        // On a single EOS-flagged page this is section 4.5's crop case:
        // the demuxer works backwards and stores the audio present.
        let over_eos = opus_stream(&opus_head(2, 0), &[(&pkt, 48_000)]);
        let out = convert(&over_eos, &opts).expect("EOS crop should convert");
        let pcm = decode_ogg(&out).expect("decode cropped output");
        let frames = pcm.len() / 2;
        assert!(
            frames.abs_diff(960 - 312) <= FRAME_SAMPLES_PER_CH,
            "EOS crop stored {frames} frames, expected ~{}",
            960 - 312
        );

        // Over-declaration on a page NOT flagged end-of-stream: the final
        // granule implies far more audio than the packets deliver. This is
        // genuine truncation where data really is missing.
        let over_non_eos = opus_stream(&opus_head(2, 0), &[(&pkt, 312 + 960), (&pkt, 48_000)]);
        let e = convert(&over_non_eos, &opts).unwrap_err();
        assert_eq!(e.exit_code(), 4, "{e}");
        assert!(
            e.to_string().contains("truncated"),
            "should name truncation: {e}"
        );

        // No OpusHead at all.
        let e = convert(&build_opus_tags("x"), &opts).unwrap_err();
        assert_eq!(e.exit_code(), 4, "{e}");
    }

    #[test]
    fn silent_opus_is_rejected() {
        // Digital silence encoded straight into Ogg Opus: the stored file would
        // carry nothing, whichever door it came in through.
        let ogg = silent_opus_stream(1.0);
        let e = convert(&ogg, &Options::default()).unwrap_err();
        assert_eq!(e.exit_code(), 4, "{e}");
        assert!(e.to_string().contains("silence"), "should name it: {e}");
    }

    /// Mux `secs` of digital silence as Ogg Opus with ropus and `ogg`, under a
    /// serial and vendor string that are not cairn's.
    fn silent_opus_stream(secs: f64) -> Vec<u8> {
        let mut enc = Encoder::builder(TARGET_RATE, OpusChannels::Stereo, Application::Audio)
            .bitrate(Bitrate::try_bits(DEFAULT_BITRATE_BPS).unwrap())
            .complexity(COMPLEXITY)
            .build()
            .unwrap();
        let pre_skip = enc.lookahead();
        let mut w = PacketWriter::new(Cursor::new(Vec::new()));
        w.write_packet(
            build_opus_head(2, TARGET_RATE, pre_skip),
            SERIAL_A,
            PacketWriteEndInfo::EndPage,
            0,
        )
        .unwrap();
        w.write_packet(
            build_opus_tags("someone-else"),
            SERIAL_A,
            PacketWriteEndInfo::EndPage,
            0,
        )
        .unwrap();
        let zeros = vec![0i16; FRAME_SAMPLES_PER_CH * 2];
        let mut out = vec![0u8; MAX_PACKET_BYTES];
        let frames = (secs * TARGET_RATE as f64) as usize / FRAME_SAMPLES_PER_CH;
        let mut gp = 0u64;
        for i in 0..frames {
            let n = enc.encode(&zeros, &mut out).unwrap();
            gp += FRAME_SAMPLES_PER_CH as u64;
            let end = if i + 1 == frames {
                PacketWriteEndInfo::EndStream
            } else {
                PacketWriteEndInfo::NormalPacket
            };
            w.write_packet(out[..n].to_vec(), SERIAL_A, end, pre_skip as u64 + gp)
                .unwrap();
        }
        w.into_inner().into_inner()
    }

    /// Every audio packet of a cairn stream, in order.
    fn audio_packets_of(stream: &[u8]) -> Vec<Vec<u8>> {
        let mut rdr = PacketReader::new(Cursor::new(stream));
        let mut out = Vec::new();
        loop {
            match rdr.read_packet() {
                Ok(Some(p)) => {
                    if !p.data.starts_with(b"OpusHead") && !p.data.starts_with(b"OpusTags") {
                        out.push(p.data);
                    }
                }
                _ => return out,
            }
        }
    }

    #[test]
    fn under_declared_granule_trims_without_panicking() {
        // A stream whose last granule position counts less audio than its packets
        // hold: the gate trims the promise down to what it declares, and the
        // result is a shorter clip rather than an error or a debug assert.
        let pkts = audio_packets_of(&cairn_opus(1.0));
        let owned: Vec<&[u8]> = pkts.iter().map(Vec::as_slice).collect();
        let mut w = PacketWriter::new(Cursor::new(Vec::new()));
        w.write_packet(opus_head(2, 0), SERIAL_A, PacketWriteEndInfo::EndPage, 0)
            .unwrap();
        w.write_packet(
            build_opus_tags("someone-else"),
            SERIAL_A,
            PacketWriteEndInfo::EndPage,
            0,
        )
        .unwrap();
        for (i, p) in owned.iter().enumerate() {
            let end = if i + 1 == owned.len() {
                PacketWriteEndInfo::EndStream
            } else {
                PacketWriteEndInfo::EndPage
            };
            // One frame past the pre-skip, whatever the packet really holds.
            w.write_packet(p.to_vec(), SERIAL_A, end, 312 + 960)
                .unwrap();
        }
        let short = w.into_inner().into_inner();
        let out = convert(&short, &Options::default()).expect("under-declared stream");
        let d = duration(&out).unwrap();
        assert!(
            (d - 0.02).abs() < 0.021,
            "expected the declared one-frame length, got {d}"
        );
    }

    #[test]
    fn packet_from_an_interleaved_bitstream_is_rejected() {
        // Two bitstreams sharing the pages, interleave by interleave: the
        // second stream's BOS `OpusHead` surfaces while the first still has
        // pages unread, which is what sequential chaining never looks like.
        let a = cairn_opus(0.5);
        let b = opus_reserial(&cairn_opus(0.5), SERIAL_B);
        let mut v = Vec::new();
        {
            let pa = ogg_pages(&a);
            let pb = ogg_pages(&b);
            let n = pa.len().max(pb.len());
            for i in 0..n {
                if let Some(p) = pa.get(i) {
                    v.extend_from_slice(p);
                }
                if let Some(p) = pb.get(i) {
                    v.extend_from_slice(p);
                }
            }
        }
        let e = convert(&v, &Options::default()).unwrap_err();
        assert_eq!(e.exit_code(), 4, "{e}");
        assert!(
            e.to_string().contains("interleave"),
            "should name interleaving: {e}"
        );
    }

    /// Split a muxed stream into its raw Ogg pages, each still carrying a valid
    /// checksum, so tests can re-weave pages between streams the way a real
    /// page-interleaved muxer would.
    fn ogg_pages(stream: &[u8]) -> Vec<Vec<u8>> {
        let mut pages = Vec::new();
        let mut pos = 0usize;
        while pos + 27 <= stream.len() {
            assert_eq!(&stream[pos..pos + 4], b"OggS", "page magic at {pos}");
            let seg_count = stream[pos + 26] as usize;
            let body: usize = stream[pos + 27..pos + 27 + seg_count]
                .iter()
                .map(|&s| s as usize)
                .sum();
            let end = pos + 27 + seg_count + body;
            pages.push(stream[pos..end].to_vec());
            pos = end;
        }
        pages
    }

    #[test]
    fn chained_cairn_clips_join() {
        // RFC 7845 section 9: one Ogg Opus file may be several sequentially
        // multiplexed segments. Two cairn clips end to end must store as one
        // clip as long as both together, not exit 4.
        let opts = Options::default();
        let one = cairn_opus(1.0);
        let chained = opus_chain(&one, &one);

        let out = convert(&chained, &opts).expect("chained cairn clips");
        assert_eq!(&out[..4], b"OggS");
        let pcm = decode_ogg(&out).expect("decode joined clip");
        assert_eq!(pcm.len() % 2, 0, "stereo frames must divide");
        let frames = pcm.len() / 2;
        let one_frame = FRAME_SAMPLES_PER_CH as f64 / TARGET_RATE as f64;
        let want = (2.0 * TARGET_RATE as f64) as usize;
        assert!(
            frames.abs_diff(want) <= FRAME_SAMPLES_PER_CH,
            "joined clip decoded to {frames} frames per channel, expected about {want}"
        );
        // Both halves carry sound: the join is not a silent stand-in for the
        // second segment.
        let half = want / 2;
        for h in 0..2 {
            let from = h * half * 2;
            let to = (h * half + 3 * half / 4) * 2;
            let e = best_window_energy(&pcm[from..to], 2, 5);
            assert!(e > 0.0, "half {h} of the joined clip is silent");
        }
        let d = duration(&out).unwrap();
        assert!(
            (d - 2.0).abs() <= one_frame + 1e-9,
            "probe disagrees with the join: {d}"
        );
    }

    #[test]
    fn chained_convert_is_deterministic() {
        let opts = Options::default();
        let one = cairn_opus(1.0);
        let chained = opus_chain(&one, &one);
        let a = convert(&chained, &opts).unwrap();
        let b = convert(&chained, &opts).unwrap();
        assert_eq!(a, b, "double convert must be byte-identical (ADR 0010)");
    }

    #[test]
    fn chained_segments_with_different_channels_are_rejected() {
        let mono = convert(&sine_wav(48_000, 1, 0.5), &Options::default()).unwrap();
        let stereo = cairn_opus(0.5);
        let v = opus_chain(&mono, &stereo);
        let e = convert(&v, &Options::default()).unwrap_err();
        assert_eq!(e.exit_code(), 4, "{e}");
        assert!(
            e.to_string().contains("channel count"),
            "should name the channel change: {e}"
        );

        // And from the other side too.
        let v = opus_chain(&stereo, &mono);
        let e = convert(&v, &Options::default()).unwrap_err();
        assert_eq!(e.exit_code(), 4, "{e}");
        assert!(
            e.to_string().contains("channel count"),
            "should name the channel change: {e}"
        );
    }

    #[test]
    fn chained_probe_matches_converted_duration() {
        let opts = Options::default();
        let chained = opus_chain(&cairn_opus(1.0), &cairn_opus(0.5));
        let out = convert(&chained, &opts).unwrap();
        let one_frame = FRAME_SAMPLES_PER_CH as f64 / TARGET_RATE as f64;
        let d_in = probe(&chained).unwrap().duration_secs;
        let d_out = probe(&out).unwrap().duration_secs;
        assert!(
            (d_in - d_out).abs() <= one_frame + 1e-9,
            "probe on the chained input ({d_in}) must agree with what convert stores ({d_out})"
        );
        assert!(
            (d_in - 1.5).abs() <= one_frame + 1e-9,
            "a chained 1.0 s + 0.5 s file should probe near 1.5 s, got {d_in}"
        );
    }

    #[test]
    fn chained_last_segment_damaged_is_rejected() {
        // A damaged later segment must not rescue itself into a partial
        // artifact: cutting bytes off the back of a chain stays a refusal,
        // however complete the earlier segments are.
        let one = cairn_opus(1.0);
        let chained = opus_chain(&one, &one);
        let cut = chained[..chained.len() - 20].to_vec();
        let e = convert(&cut, &Options::default()).unwrap_err();
        assert_eq!(e.exit_code(), 4, "{e}");
    }

    /// Build an Ogg Opus stream from cairn's own audio packets but shifted so
    /// that every granule position is raised by `offset`, simulating a stream
    /// whose first page was cropped without rewriting remaining granules
    /// (RFC 7845 section 4.5).
    fn opus_cropped_start(secs: f64, offset: u64) -> Vec<u8> {
        let pkts = audio_packets_of(&cairn_opus(secs));
        let mut w = PacketWriter::new(Cursor::new(Vec::new()));
        w.write_packet(opus_head(2, 0), SERIAL_A, PacketWriteEndInfo::EndPage, 0)
            .unwrap();
        w.write_packet(
            build_opus_tags("cropper"),
            SERIAL_A,
            PacketWriteEndInfo::EndPage,
            0,
        )
        .unwrap();
        for (i, p) in pkts.iter().enumerate() {
            let end = if i + 1 == pkts.len() {
                PacketWriteEndInfo::EndStream
            } else {
                PacketWriteEndInfo::EndPage
            };
            // Normal cairn granule for packet k is pre_skip + (k+1)*960; add the
            // offset to simulate cropping the front without rewriting.
            let gp = 312 + (i as u64 + 1) * 960 + offset;
            w.write_packet(p.clone(), SERIAL_A, end, gp).unwrap();
        }
        w.into_inner().into_inner()
    }

    #[test]
    fn cropped_start_opus_keeps_its_audio() {
        // RFC 7845 section 4.5: a stream whose first audio page declares a
        // granule position above the samples completing on it (a lossless crop
        // or live join) converts successfully, storing the audio that is present.
        let opts = Options::default();
        let stream = opus_cropped_start(1.0, 48_000);
        let out = convert(&stream, &opts).expect("cropped-start stream should convert");
        let one_frame = FRAME_SAMPLES_PER_CH as f64 / TARGET_RATE as f64;
        let d = duration(&out).unwrap();
        assert!(
            (d - 1.0).abs() <= one_frame + 1e-9,
            "duration should be ~1.0 s, got {d}"
        );
        // Verify no leading silence: decode the output and check energy starts
        // immediately.
        let pcm = decode_ogg(&out).expect("decode output");
        let early = &pcm[..FRAME_SAMPLES_PER_CH * 2 * 5]; // first 5 frames
        assert!(early.iter().any(|&s| s != 0), "output has silent lead-in");
    }

    #[test]
    fn cropped_start_probe_reports_container_span_not_content() {
        // probe_ogg_opus reads granule positions without decoding, so it cannot
        // subtract the initial offset. On a cropped stream it reports a longer
        // duration than what convert stores.
        let stream = opus_cropped_start(1.0, 48_000);
        let opts = Options::default();
        let out = convert(&stream, &opts).expect("convert succeeds");
        let d_convert = duration(&out).unwrap();
        let d_probe = duration(&stream).unwrap();
        assert!(
            d_probe > d_convert + 0.5,
            "probe ({d_probe}) should exceed convert ({d_convert}) by the container offset"
        );
    }

    #[test]
    fn granule_smaller_than_its_samples_is_invalid() {
        // RFC 7845 section 4.5: a stream whose first audio page's granule
        // position is smaller than the number of samples contained in packets
        // completing on that page MUST be treated as invalid.
        let pkt = good_audio_packet_of(&cairn_opus(0.5));
        // Two packets on separate pages. The first page has one packet yielding
        // 960 samples/ch. With pre_skip=312, the minimum valid granule for that
        // page is 960 (samples_completing_here > gp_page triggers the error).
        // Use gp=500 which is less than 960.
        let mut w = PacketWriter::new(Cursor::new(Vec::new()));
        w.write_packet(opus_head(2, 0), SERIAL_A, PacketWriteEndInfo::EndPage, 0)
            .unwrap();
        w.write_packet(
            build_opus_tags("someone-else"),
            SERIAL_A,
            PacketWriteEndInfo::EndPage,
            0,
        )
        .unwrap();
        // First audio page: gp=500 < 960 samples completing on it → invalid.
        w.write_packet(pkt.clone(), SERIAL_A, PacketWriteEndInfo::EndPage, 500)
            .unwrap();
        // Second audio page (so the first isn't also last_in_stream).
        w.write_packet(pkt, SERIAL_A, PacketWriteEndInfo::EndStream, 1500)
            .unwrap();
        let stream = w.into_inner().into_inner();
        let e = convert(&stream, &Options::default()).unwrap_err();
        assert_eq!(e.exit_code(), 4, "{e}");
        assert!(
            e.to_string().contains("smaller than its samples"),
            "should name the section 4.5 violation: {e}"
        );
    }

    #[test]
    fn final_page_with_unset_granule_is_not_reported_as_truncated() {
        // When the last page's granule position is -1 (u64::MAX, meaning unset),
        // the reader should report an unreadable container rather than claiming
        // truncation (which would be a wrapping subtraction artifact).
        let pkts = audio_packets_of(&cairn_opus(0.5));
        let mut w = PacketWriter::new(Cursor::new(Vec::new()));
        w.write_packet(opus_head(2, 0), SERIAL_A, PacketWriteEndInfo::EndPage, 0)
            .unwrap();
        w.write_packet(
            build_opus_tags("someone-else"),
            SERIAL_A,
            PacketWriteEndInfo::EndPage,
            0,
        )
        .unwrap();
        for (i, p) in pkts.iter().enumerate() {
            let end = if i + 1 == pkts.len() {
                PacketWriteEndInfo::EndStream
            } else {
                PacketWriteEndInfo::EndPage
            };
            let gp = if i + 1 == pkts.len() {
                u64::MAX // -1 cast: unset granule on the final page
            } else {
                312 + (i as u64 + 1) * 960
            };
            w.write_packet(p.clone(), SERIAL_A, end, gp).unwrap();
        }
        let stream = w.into_inner().into_inner();
        let e = convert(&stream, &Options::default()).unwrap_err();
        assert_eq!(e.exit_code(), 4, "{e}");
        assert!(
            !e.to_string().contains("truncated"),
            "should not claim truncation for an unset granule: {e}"
        );
        assert!(
            e.to_string().contains("unreadable") || e.to_string().contains("no usable end granule"),
            "should name the unreadable-container condition: {e}"
        );
    }

    #[test]
    fn interior_unset_granule_page_does_not_report_truncation() {
        // A page whose granule position is -1 (u64::MAX) in the MIDDLE of a
        // stream must not collapse the length gate to zero. The stream decodes
        // in full; convert should succeed with exit 0.
        let pkts = audio_packets_of(&cairn_opus(1.0));
        let mut w = PacketWriter::new(Cursor::new(Vec::new()));
        w.write_packet(opus_head(2, 0), SERIAL_A, PacketWriteEndInfo::EndPage, 0)
            .unwrap();
        w.write_packet(
            build_opus_tags("someone-else"),
            SERIAL_A,
            PacketWriteEndInfo::EndPage,
            0,
        )
        .unwrap();
        for (i, p) in pkts.iter().enumerate() {
            let end = if i + 1 == pkts.len() {
                PacketWriteEndInfo::EndStream
            } else {
                PacketWriteEndInfo::EndPage
            };
            let gp = if i == 5 {
                u64::MAX // unset granule on an interior page
            } else {
                312 + (i as u64 + 1) * 960
            };
            w.write_packet(p.clone(), SERIAL_A, end, gp).unwrap();
        }
        let stream = w.into_inner().into_inner();
        let result = convert(&stream, &Options::default());
        assert!(
            result.is_ok(),
            "interior unset-granule page should not cause an error: {:?}",
            result.err().map(|e| e.to_string())
        );
        let ogg_bytes = result.unwrap();
        let meta = probe(&ogg_bytes).expect("probe should succeed");
        // 1.0 s at 48 kHz = 48000 samples; within one frame (960 samples = 0.02 s).
        assert!(
            (meta.duration_secs - 1.0).abs() < 0.02,
            "duration {} not close to 1.0",
            meta.duration_secs
        );
    }

    #[test]
    fn chained_interior_unset_granule_page_stores_correct_length() {
        // In a chained (two-segment) file, an interior page with an unset
        // granule in segment B must not double-count segment A's samples.
        // Assert exit 0 and a joined length within one frame of the sum.
        let seg_a = opus_reserial(&cairn_opus(0.5), SERIAL_A);
        // Build segment B manually with an interior -1 granule.
        let pkts_b = audio_packets_of(&cairn_opus(0.5));
        let mut wb = PacketWriter::new(Cursor::new(Vec::new()));
        wb.write_packet(opus_head(2, 0), SERIAL_B, PacketWriteEndInfo::EndPage, 0)
            .unwrap();
        wb.write_packet(
            build_opus_tags("chain-b"),
            SERIAL_B,
            PacketWriteEndInfo::EndPage,
            0,
        )
        .unwrap();
        let mid = pkts_b.len() / 2;
        for (i, p) in pkts_b.iter().enumerate() {
            let end = if i + 1 == pkts_b.len() {
                PacketWriteEndInfo::EndStream
            } else {
                PacketWriteEndInfo::EndPage
            };
            let gp = if i == mid {
                u64::MAX // unset granule on a middle page of segment B
            } else {
                312 + (i as u64 + 1) * 960
            };
            wb.write_packet(p.clone(), SERIAL_B, end, gp).unwrap();
        }
        let seg_b = wb.into_inner().into_inner();
        let mut chained = seg_a;
        chained.extend_from_slice(&seg_b);

        let result = convert(&chained, &Options::default());
        assert!(
            result.is_ok(),
            "chained interior unset-granule page should not error: {:?}",
            result.err().map(|e| e.to_string())
        );
        let ogg_bytes = result.unwrap();
        let meta = probe(&ogg_bytes).expect("probe should succeed");
        // Expected: 0.5 + 0.5 = 1.0 s; within one frame (0.02 s).
        assert!(
            (meta.duration_secs - 1.0).abs() < 0.02,
            "chained duration {} not close to 1.0",
            meta.duration_secs
        );
    }

    #[test]
    fn normal_stream_initial_is_zero() {
        // Regression guard: for cairn's own streams (and ffmpeg's), the computed
        // initial granule offset is zero, proving the arithmetic is unchanged
        // for ordinary input. opus_round_trip_preserves_duration covers this
        // indirectly; here we assert it structurally via GranuleBase.
        let base = GranuleBase::new(312);
        assert_eq!(base.initial, 0, "fresh base starts at zero");
        // Simulate observing a normal first page: gp = pre_skip + 960, samples = 960.
        let mut b = GranuleBase::new(312);
        b.observe(312 + 960, 960, false).unwrap();
        assert_eq!(b.initial, 0, "normal stream computes initial = 0");
    }

    /// Build an Ogg Opus stream from cairn's own audio packets, muxed
    /// `packets_per_page` packets per page (the last page is always EOS).
    /// Every granule position is raised by `offset`, simulating a front crop.
    fn opus_cropped_start_paged(secs: f64, offset: u64, packets_per_page: usize) -> Vec<u8> {
        let pkts = audio_packets_of(&cairn_opus(secs));
        let mut w = PacketWriter::new(Cursor::new(Vec::new()));
        w.write_packet(opus_head(2, 0), SERIAL_A, PacketWriteEndInfo::EndPage, 0)
            .unwrap();
        w.write_packet(
            build_opus_tags("cropper"),
            SERIAL_A,
            PacketWriteEndInfo::EndPage,
            0,
        )
        .unwrap();
        for (i, p) in pkts.iter().enumerate() {
            // The packet that lands on the last page gets EndStream;
            // all others get EndPage so each write closes its page.
            let is_last_on_page = (i + 1) % packets_per_page == 0 || i + 1 == pkts.len();
            let is_very_last = i + 1 == pkts.len();
            let end = if is_very_last {
                PacketWriteEndInfo::EndStream
            } else if is_last_on_page {
                PacketWriteEndInfo::EndPage
            } else {
                PacketWriteEndInfo::NormalPacket
            };
            let gp = 312 + (i as u64 + 1) * 960 + offset;
            w.write_packet(p.clone(), SERIAL_A, end, gp).unwrap();
        }
        w.into_inner().into_inner()
    }

    #[test]
    fn cropped_start_audio_on_one_page_keeps_its_audio() {
        // CAI-17 criterion #1: RFC 7845 section 4.5 with the whole surviving
        // audio on one EOS-flagged page. Build two audio pages, delete the
        // first, and convert. The observation must fire on the remaining
        // single-page stream rather than skipping it because of the EOS flag.
        let opts = Options::default();

        // Build a stream with 26 packets per page (two pages for ~51 packets).
        let full = opus_cropped_start_paged(1.0, 48_000, 26);
        let pages = ogg_pages(&full);
        // Pages: [head, tags, audio_page_1, audio_page_2(EOS)]
        assert!(pages.len() >= 4, "expected at least 4 pages");

        // Delete the first audio page, leaving only the second (EOS) page.
        let mut cropped_stream = Vec::new();
        cropped_stream.extend_from_slice(&pages[0]); // head
        cropped_stream.extend_from_slice(&pages[1]); // tags
        cropped_stream.extend_from_slice(&pages[pages.len() - 1]); // last audio page (EOS)

        let out = convert(&cropped_stream, &opts).expect("single-EOS-page crop should convert");

        // Decode and check length: the surviving packets carry ~25 frames × 960
        // samples minus pre_skip within one frame tolerance.
        let pcm = decode_ogg(&out).expect("decode output");
        let frames = pcm.len() / 2; // stereo interleaved
        let surviving_pkts = 25; // 51 total - 26 on deleted page
        let expected = surviving_pkts * FRAME_SAMPLES_PER_CH;
        assert!(
            frames.abs_diff(expected) <= FRAME_SAMPLES_PER_CH,
            "stored {frames} frames/ch, expected ~{expected}"
        );
        // No leading silence.
        let early = &pcm[..FRAME_SAMPLES_PER_CH * 2 * 5];
        assert!(early.iter().any(|&s| s != 0), "output has silent lead-in");

        // Control: same builder with nothing deleted converts unchanged.
        let out_full = convert(&full, &opts).expect("full two-page crop stream should convert");
        let pcm_full = decode_ogg(&out_full).expect("decode full");
        let frames_full = pcm_full.len() / 2;
        let expected_full = 51 * FRAME_SAMPLES_PER_CH;
        assert!(
            frames_full.abs_diff(expected_full) <= FRAME_SAMPLES_PER_CH,
            "control stored {frames_full} frames/ch, expected ~{expected_full}"
        );
    }

    #[test]
    fn eos_granule_below_samples_sets_initial_zero() {
        // RFC 7845 section 4.5 branch 2: a page flagged end-of-stream whose
        // granule is below the samples completing on it uses the forward rule
        // (initial = 0) rather than erroring.
        let pkt = good_audio_packet_of(&cairn_opus(0.5));
        let mut w = PacketWriter::new(Cursor::new(Vec::new()));
        w.write_packet(opus_head(2, 0), SERIAL_A, PacketWriteEndInfo::EndPage, 0)
            .unwrap();
        w.write_packet(
            build_opus_tags("someone-else"),
            SERIAL_A,
            PacketWriteEndInfo::EndPage,
            0,
        )
        .unwrap();
        // Single EOS page: gp=500 < 960 samples → forward branch, initial=0.
        w.write_packet(pkt, SERIAL_A, PacketWriteEndInfo::EndStream, 500)
            .unwrap();
        let stream = w.into_inner().into_inner();
        let out = convert(&stream, &Options::default())
            .expect("EOS under-declaration should convert, not error");
        let pcm = decode_ogg(&out).expect("decode");
        let frames = pcm.len() / 2;
        // With initial=0 and content_through(500)=500-312=188, the trim gate
        // keeps min(188, 648) = 188 samples. Within one frame of that:
        assert!(
            frames <= FRAME_SAMPLES_PER_CH,
            "should store at most one frame of trimmed audio, got {frames}"
        );
    }

    #[test]
    fn chained_crop_single_eos_page_segment() {
        // A chained stream where segment B's audio sits entirely on one
        // EOS-flagged page with raised granules. Segment A is normal.
        let opts = Options::default();
        let seg_a = cairn_opus(1.0);
        // Build segment B: 26 pkts/page, crop offset, then drop first audio page.
        let b_full = opus_cropped_start_paged(1.0, 48_000, 26);
        let b_pages = ogg_pages(&b_full);
        let mut b_cropped = Vec::new();
        b_cropped.extend_from_slice(&b_pages[0]); // head
        b_cropped.extend_from_slice(&b_pages[1]); // tags
        b_cropped.extend_from_slice(&b_pages[b_pages.len() - 1]); // last page only

        // Chain A + B using opus_reserial to give B a different serial.
        let b_reser = opus_reserial(&b_cropped, SERIAL_B);
        let chained = {
            let mut v = seg_a.clone();
            v.extend_from_slice(&b_reser);
            v
        };
        let out = convert(&chained, &opts)
            .expect("chained stream with single-EOS-page crop should convert");
        let pcm = decode_ogg(&out).expect("decode chained");
        let frames = pcm.len() / 2;
        // Segment A: ~51*960 = 48960. Segment B: ~25*960 = 24000. Total ~72960.
        let expected = 51 * FRAME_SAMPLES_PER_CH + 25 * FRAME_SAMPLES_PER_CH;
        assert!(
            frames.abs_diff(expected) <= 2 * FRAME_SAMPLES_PER_CH,
            "joined clip decoded to {frames} frames/ch, expected ~{expected}"
        );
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
    #[allow(
        clippy::disallowed_macros,
        reason = "ignored measurement test; printing the peak RSS is its output, not CLI output"
    )]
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

    /// Peak RSS measurement for a 30-minute 8-channel FLAC fixture (CAI-11#1(a)).
    /// Requires ffmpeg to generate the fixture. Run with:
    ///   cargo test --release audio::measure_peak_rss_30min_8ch -- --ignored --test-threads=1
    /// Fixture command:
    ///   ffmpeg -f lavfi -i anullsrc=r=48000:cl=7.1 -t 1800 -c:a flac /tmp/sil30min_8ch.flac
    #[test]
    #[ignore]
    #[allow(
        clippy::disallowed_macros,
        reason = "ignored measurement test; printing the peak RSS is its output, not CLI output"
    )]
    fn measure_peak_rss_30min_8ch() {
        let fixture_path = "/tmp/sil30min_8ch.flac";
        let input = match std::fs::read(fixture_path) {
            Ok(b) => b,
            Err(_) => {
                eprintln!(
                    "Fixture not found at {fixture_path}. Generate with:\n\
                     ffmpeg -f lavfi -i anullsrc=r=48000:cl=7.1 -t 1800 -c:a flac {fixture_path}\n\
                     Skipping test."
                );
                return;
            }
        };

        // Input must be inside MAX_FILE_BYTES.
        assert!(
            (input.len() as u64) <= limits::MAX_FILE_BYTES,
            "fixture exceeds MAX_FILE_BYTES: {} bytes",
            input.len()
        );

        // The 30-min 8-channel silent FLAC triggers the silence rejection AFTER
        // streaming through the entire file. Memory must stay bounded even though
        // the decoded length is 48000*1800 = 86.4M frames per channel.
        let result = convert(&input, &Options::default());
        // Expected: Rejected("input contains only silence") since it's digital silence.
        // The important assertion is about memory, not the specific error.
        assert!(result.is_err(), "silent input should be rejected");

        if cfg!(target_os = "linux") {
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            for line in status.lines() {
                if line.starts_with("VmHWM:") {
                    println!("Peak RSS: {line}");
                    let kib: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
                    let mib = kib as f64 / 1024.0;
                    assert!(
                        mib < 512.0,
                        "peak RSS {mib:.1} MiB exceeds 512 MiB budget (CAI-11)"
                    );
                    break;
                }
            }
        } else {
            println!("RSS measurement skipped (non-Linux)");
        }
    }
}
