// PROTOTYPE spike, wipe me. CAI-1: pick cairn's Rust audio pipeline.
//
// Subcommands (see README.md and run.sh):
//   decode     <files...>                 symphonia decode: rate, channels, samples, duration
//   pcm2opus   <in.p16> <out.opus> <rate> <ch>   ropus encode + ogg mux from raw s16le PCM (determinism layer A)
//   wav2opus   <in.wav>  <out.opus> [--time]     full pipeline decode->resample->encode->mux (perf / determinism layer B)
//   opusinfo   <file.opus>                        demux with ogg::PacketReader: head present, packet count, last granule
//   rms        <ref.wav>  <cmp.file>              decode cmp (opus via ropus, else symphonia) vs ref PCM: RMS + peak-abs err
//   fuzz       <dir>                              feed every *.bad.* fixture to symphonia and the ogg reader
use std::env;
use std::fs::File;
use std::io::{BufWriter, Cursor, Read};
use std::process::exit;
use std::time::Instant;

use ogg::reading::PacketReader;
use ogg::writing::{PacketWriteEndInfo, PacketWriter};
use ropus::{Application, Bitrate, Channels, Decoder, EncodeError, Encoder, DecodeMode};
use rubato::{Fft, FixedSync, Resampler};
use symphonia::core::audio::sample::Sample;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::formats::FormatOptions;
use symphonia::core::formats::TrackType;
use symphonia::core::formats::probe::Hint;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

const FRAME_MS: u32 = 20;
const TARGET_RATE: usize = 48_000;
const BITRATE_BPS: u32 = 64_000;
const COMPLEXITY: u8 = 10;
const MAX_PACKET: usize = 4000;
const SERIAL: u32 = 0xC0DE_C0DE;

fn arg(i: usize) -> String {
    env::args().nth(i).unwrap_or_else(|| usage())
}

fn usage() -> ! {
    eprintln!("usage: see README.md");
    exit(2);
}

/// Peak RSS of this process in KiB, via getrusage. ru_maxrss is KiB on Linux,
/// bytes on macOS; we run on Linux so KiB. Printed alongside a label by callers.
fn peak_rss_kib() -> i64 {
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut usage) == 0 {
            usage.ru_maxrss
        } else {
            -1
        }
    }
}

fn main() {
    let cmd = env::args().nth(1).unwrap_or_default();
    match cmd.as_str() {
        "decode" => decode_all(),
        "pcm2opus" => pcm2opus(),
        "wav2opus" => wav2opus(),
        "opusinfo" => opusinfo(),
        "rms" => rms(),
        "fuzz" => fuzz(),
        _ => usage(),
    }
}

// ---------------------------------------------------------------- decode ----

fn decode_all() {
    println!("# symphonia feature list: wav flac ogg vorbis pcm mp3 (default-features=false)");
    for path in env::args().skip(2) {
        match decode_file(&path) {
            Ok((info, _)) => println!(
                "{path}\trate={}\tchannels={}\tsamples={}\tduration_s={:.3}",
                info.rate, info.channels, info.total_samples, info.duration_secs
            ),
            Err(e) => println!("{path}\terror\t{e}"),
        }
    }
}

struct DecodedInfo {
    rate: u32,
    channels: usize,
    total_samples: usize, // interleaved sample count
    duration_secs: f64,
}

/// Decode an entire media file to interleaved f32 using symphonia.
fn decode_file(path: &str) -> Result<(DecodedInfo, Vec<f32>), String> {
    let file = File::open(path).map_err(|e| format!("open: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = std::path::Path::new(path).extension().and_then(|s| s.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| format!("probe: {e}"))?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or("no default track")?
        .clone();
    let cp = track.codec_params.clone().ok_or("no codec params")?;
    let acp = cp.audio().ok_or("not an audio track")?;
    let rate = acp.sample_rate.ok_or("unknown sample rate")?;
    let channels = acp.channels.as_ref().map(|c| c.count()).unwrap_or(1);
    let dec_opts: AudioDecoderOptions = Default::default();
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(acp, &dec_opts)
        .map_err(|e| format!("make decoder: {e}"))?;
    let track_id = track.id;
    let mut out: Vec<f32> = Vec::new();
    let mut tmp: Vec<f32> = Vec::new();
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
                tmp.resize(buf.samples_interleaved(), f32::MID);
                buf.copy_to_slice_interleaved(&mut tmp);
                out.extend_from_slice(&tmp);
            }
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(_) => break,
        }
    }
    let frames = if channels > 0 { out.len() / channels } else { 0 };
    let duration_secs = if rate > 0 { frames as f64 / rate as f64 } else { 0.0 };
    Ok((DecodedInfo { rate, channels, total_samples: out.len(), duration_secs }, out))
}

// ------------------------------------------------------------- pipeline -----

/// Encode interleaved f32 (at `rate`) to Ogg Opus, writing to `dst_path`.
/// Resamples to 48 kHz when needed. Returns (payload_bytes, packet_count).
fn encode_pipeline_f32(samples: &[f32], rate: u32, channels: usize, dst_path: &str) -> Result<(usize, usize, u64), String> {
    // Resample to 48 kHz if required.
    let pcm48: Vec<f32> = if rate as usize == TARGET_RATE {
        samples.to_vec()
    } else {
        resample_f32(samples, rate as usize, TARGET_RATE, channels)?
    };
    let ch = match channels {
        1 => Channels::Mono,
        2 => Channels::Stereo,
        n => return Err(format!("unsupported channel count {n}")),
    };
    let frame_per_ch = (TARGET_RATE as u32 * FRAME_MS / 1000) as usize; // 960
    let frame_len = frame_per_ch * channels;

    let mut encoder = Encoder::builder(TARGET_RATE as u32, ch, Application::Audio)
        .bitrate(Bitrate::try_bits(BITRATE_BPS).map_err(|_| "bad bitrate")?)
        .complexity(COMPLEXITY)
        .build()
        .map_err(|e| format!("encoder build: {e}"))?;
    // lookahead() is in samples at the builder rate (48k here) == pre_skip in 48k samples.
    let pre_skip = encoder.lookahead();

    let file = File::create(dst_path).map_err(|e| format!("create: {e}"))?;
    let mut writer = PacketWriter::new(BufWriter::new(file));

    let head = build_opus_head(channels as u8, TARGET_RATE as u32, pre_skip);
    writer.write_packet(head, SERIAL, PacketWriteEndInfo::EndPage, 0)
        .map_err(|e| format!("write head: {e}"))?;
    let tags = build_opus_tags("cairn audio-spike");
    writer.write_packet(tags, SERIAL, PacketWriteEndInfo::EndPage, 0)
        .map_err(|e| format!("write tags: {e}"))?;

    let mut pkt_buf = vec![0u8; MAX_PACKET];
    let mut payload_bytes = 0usize;
    let mut packet_count = 0usize;
    let mut granule: u64 = 0;
    let mut idx = 0usize;
    let mut pcm_frame = vec![0i16; frame_len];
    while idx < pcm48.len() {
        let take = (pcm48.len() - idx).min(frame_len);
        for j in 0..take {
            pcm_frame[j] = f32_to_i16(pcm48[idx + j]);
        }
        if take < frame_len {
            pcm_frame[take..].fill(0);
        }
        idx += take;
        let n = match encoder.encode(&pcm_frame, &mut pkt_buf) {
            Ok(n) => n,
            Err(EncodeError::BadArg) => break,
            Err(e) => return Err(format!("encode: {e}")),
        };
        granule += frame_per_ch as u64; // 960 per 20 ms at 48 kHz
        payload_bytes += n;
        packet_count += 1;
        // Mark EndStream only on the final packet; pad partial handled above.
        let info = if idx >= pcm48.len() {
            PacketWriteEndInfo::EndStream
        } else {
            PacketWriteEndInfo::NormalPacket
        };
        writer.write_packet(pkt_buf[..n].to_vec(), SERIAL, info, granule)
            .map_err(|e| format!("write pkt: {e}"))?;
    }
    Ok((payload_bytes, packet_count, granule))
}

fn f32_to_i16(x: f32) -> i16 {
    let v = (x.clamp(-1.0, 1.0) * 32767.0).round();
    v as i16
}

fn resample_f32(input: &[f32], rate_in: usize, rate_out: usize, channels: usize) -> Result<Vec<f32>, String> {
    if channels == 0 || input.is_empty() {
        return Ok(Vec::new());
    }
    let frames = input.len() / channels;
    let adapter = rubato::audioadapter_buffers::direct::InterleavedSlice::<&[f32]>::new(input, channels, frames)
        .map_err(|e| format!("input adapter: {e:?}"))?;
    let mut resampler = Fft::<f32>::new(rate_in, rate_out, 4096, channels, FixedSync::Both)
        .map_err(|e| format!("fft ctor: {e}"))?;
    let out = resampler
        .process_all(&adapter, frames, None)
        .map_err(|e| format!("process_all: {e}"))?;
    Ok(out.take_data())
}

fn pcm2opus() {
    // raw interleaved little-endian s16 PCM
    let in_path = arg(2);
    let out_path = arg(3);
    let rate: u32 = arg(4).parse().unwrap();
    let ch: usize = arg(5).parse().unwrap();
    let mut raw = Vec::new();
    File::open(&in_path).unwrap().read_to_end(&mut raw).unwrap();
    let n16 = raw.len() / 2;
    let mut samples = vec![0i16; n16];
    for i in 0..n16 {
        samples[i] = i16::from_le_bytes([raw[2 * i], raw[2 * i + 1]]);
    }
    // Convert to f32 for the shared pipeline.
    let f: Vec<f32> = samples.iter().map(|&s| s as f32 / 32768.0).collect();
    let t0 = Instant::now();
    let (bytes, pkts, _) = encode_pipeline_f32(&f, rate, ch, &out_path).unwrap();
    println!("pcm2opus\t{}\trate={rate}\tch={ch}\tpackets={pkts}\tpayload_bytes={bytes}\tencode_wall_ms={:.1}", out_path, t0.elapsed().as_secs_f64() * 1000.0);
}

fn wav2opus() {
    let in_path = arg(2);
    let out_path = arg(3);
    let timed = env::args().any(|a| a == "--time");
    let t0 = Instant::now();
    let (info, pcm) = decode_file(&in_path).expect("decode input");
    let decode_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let t1 = Instant::now();
    let (bytes, pkts, _) = encode_pipeline_f32(&pcm, info.rate, info.channels, &out_path).expect("encode");
    let enc_ms = t1.elapsed().as_secs_f64() * 1000.0;
    if timed {
        println!(
            "wav2opus\t{}\tin_rate={}\tin_ch={}\tin_dur_s={:.1}\tpackets={pkts}\tpayload_bytes={bytes}\tdecode_ms={:.0}\tencode_ms={:.0}\ttotal_wall_s={:.2}\tpeak_rss_kib={}",
            out_path, info.rate, info.channels, info.duration_secs,
            decode_ms, enc_ms, t0.elapsed().as_secs_f64(), peak_rss_kib()
        );
    } else {
        println!("wav2opus\t{}\tpackets={pkts}\tpayload_bytes={bytes}", out_path);
    }
}

fn build_opus_head(channels: u8, input_sample_rate: u32, pre_skip: u32) -> Vec<u8> {
    let mut h = Vec::with_capacity(19);
    h.extend_from_slice(b"OpusHead");
    h.push(1);
    h.push(channels);
    h.extend_from_slice(&(pre_skip as u16).to_le_bytes());
    h.extend_from_slice(&input_sample_rate.to_le_bytes());
    h.extend_from_slice(&0i16.to_le_bytes());
    h.push(0);
    h
}

fn build_opus_tags(vendor: &str) -> Vec<u8> {
    let v = vendor.as_bytes();
    let mut t = Vec::with_capacity(16 + v.len());
    t.extend_from_slice(b"OpusTags");
    t.extend_from_slice(&(v.len() as u32).to_le_bytes());
    t.extend_from_slice(v);
    t.extend_from_slice(&0u32.to_le_bytes());
    t
}

// ------------------------------------------------------------ opusinfo ------

/// Demux an Ogg Opus file with our own reader. Prints head presence, packet
/// count, and the last granule position observed.
fn opusinfo() {
    let path = arg(2);
    let data = std::fs::read(&path).expect("read");
    let cur = Cursor::new(data);
    let mut rdr = PacketReader::new(cur);
    let mut head = false;
    let mut tags = false;
    let mut audio_packets = 0usize;
    let mut last_granule = 0u64;
    let mut pre_skip = 0u16;
    loop {
        match rdr.read_packet() {
            Ok(Some(p)) => {
                if p.data.starts_with(b"OpusHead") && p.data.len() >= 12 {
                    head = true;
                    pre_skip = u16::from_le_bytes([p.data[10], p.data[11]]);
                } else if p.data.starts_with(b"OpusTags") {
                    tags = true;
                } else if head && tags {
                    audio_packets += 1;
                    last_granule = p.absgp_page();
                }
            }
            Ok(None) => break,
            Err(e) => {
                println!("opusinfo\terror\t{e:?}");
                return;
            }
        }
    }
    let dur_s = if last_granule > pre_skip as u64 {
        (last_granule - pre_skip as u64) as f64 / 48000.0
    } else {
        0.0
    };
    println!(
        "opusinfo\t{path}\thead={head}\ttags={tags}\taudio_packets={audio_packets}\tpre_skip={pre_skip}\tlast_granule={last_granule}\tgranule_dur_s={dur_s:.3}"
    );
}

// ------------------------------------------------------------------- rms ----

/// Compare a candidate encoded file's decoded audio against a reference WAV's PCM.
/// Reports container byte size, and RMS + peak-abs error over the overlapping
/// prefix (aligned at sample 0; a fixed pre-skip offset inflates the figure for
/// a transient but not for a steady tone, which is what these fixtures are).
fn rms() {
    let ref_path = arg(2);
    let cmp_path = arg(3);
    let (_, ref_pcm) = decode_file(&ref_path).expect("decode ref");
    let (_, cmp_pcm) = decode_any(&cmp_path).expect("decode cmp");
    let ref_bytes = std::fs::metadata(&ref_path).unwrap().len();
    let cmp_bytes = std::fs::metadata(&cmp_path).unwrap().len();
    let n = ref_pcm.len().min(cmp_pcm.len());
    let mut sum_sq = 0f64;
    let mut peak = 0f64;
    for i in 0..n {
        let d = ref_pcm[i] as f64 - cmp_pcm[i] as f64;
        sum_sq += d * d;
        if d.abs() > peak {
            peak = d.abs();
        }
    }
    let rms = if n > 0 { (sum_sq / n as f64).sqrt() } else { 0.0 };
    println!(
        "rms\t{cmp_path}\tcontainer_bytes={cmp_bytes}\t(ref_wav_bytes={ref_bytes})\trms_err={rms:.5}\tpeak_abs_err={peak:.5}\toverlap_samples={n}"
    );
}

/// Decode any supported file: an Ogg Opus goes through ogg+ropus; everything
/// else through symphonia. Returns (rate, interleaved f32).
fn decode_any(path: &str) -> Result<(u32, Vec<f32>), String> {
    if path.ends_with(".opus") {
        decode_opus_file(path)
    } else {
        let (info, pcm) = decode_file(path)?;
        Ok((info.rate, pcm))
    }
}

fn decode_opus_file(path: &str) -> Result<(u32, Vec<f32>), String> {
    let data = std::fs::read(path).map_err(|e| format!("read: {e}"))?;
    let cur = Cursor::new(data);
    let mut rdr = PacketReader::new(cur);
    let mut decoder: Option<Decoder> = None;
    let mut out: Vec<f32> = Vec::new();
    let mut buf = vec![0f32; TARGET_RATE * 120 / 1000 * 2];
    loop {
        match rdr.read_packet() {
            Ok(Some(p)) => {
                if p.data.starts_with(b"OpusHead") {
                    let ch = if p.data[1] == 2 { Channels::Stereo } else { Channels::Mono };
                    decoder = Some(Decoder::new(TARGET_RATE as u32, ch).map_err(|e| format!("{e:?}"))?);
                } else if p.data.starts_with(b"OpusTags") {
                    // ignore
                } else if let Some(d) = decoder.as_mut() {
                    match d.decode_float(&p.data, &mut buf, DecodeMode::Normal) {
                        Ok(n) => out.extend_from_slice(&buf[..n]),
                        Err(e) => return Err(format!("decode: {e:?}")),
                    }
                }
            }
            Ok(None) => break,
            Err(e) => return Err(format!("ogg: {e:?}")),
        }
    }
    Ok((TARGET_RATE as u32, out))
}

// ------------------------------------------------------------------ fuzz ----

/// Feed every fixture under dir whose name contains ".bad." to symphonia and to
/// the ogg reader. A panic aborts the process (run.sh wraps each case in a
/// timeout); reaching the end without a panic means either clean Err or clean
/// early-EOF, both acceptable. We classify by return value, never unwrap.
fn fuzz() {
    let dir = arg(2);
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .expect("read dir")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|s| s.to_str()).is_some_and(|s| s.contains(".bad.") && s.ends_with(".bin")))
        .collect();
    entries.sort();
    for path in entries {
        let ps = path.to_string_lossy().to_string();
        // symphonia path
        let sym = match decode_file_catch(&ps) {
            Ok(true) => "decoded",
            Ok(false) => "error",
            Err(_) => "panic-or-empty",
        };
        // ogg reader path
        let ogg = match ogg_read_catch(&ps) {
            Ok(n) => format!("packets={n}"),
            Err(kind) => kind,
        };
        println!("fuzz\t{ps}\tsymphonia={sym}\togg={ogg}");
    }
    println!("fuzz_peak_rss_kib\t{}", peak_rss_kib());
}

/// Try to probe+decode a file; returns Ok(true) if some audio decoded,
/// Ok(false) if it errored cleanly, Err(()) if there were no bytes to read.
fn decode_file_catch(path: &str) -> Result<bool, ()> {
    let data = std::fs::read(path).map_err(|_| ())?;
    if data.is_empty() {
        return Err(());
    }
    let mss = MediaSourceStream::new(Box::new(Cursor::new(data)), Default::default());
    match symphonia::default::get_probe()
        .probe(&Hint::new(), mss, FormatOptions::default(), MetadataOptions::default())
    {
        Ok(mut format) => {
            let mut got = false;
            if let Some(track) = format.default_track(TrackType::Audio) {
                let tid = track.id;
                if let Some(cp) = track.codec_params.clone() {
                    let opts: AudioDecoderOptions = Default::default();
                    if let Some(acp) = cp.audio() {
                        if let Ok(mut dec) = symphonia::default::get_codecs().make_audio_decoder(acp, &opts) {
                            while let Ok(Some(packet)) = format.next_packet() {
                                if packet.track_id != tid {
                                    continue;
                                }
                                if dec.decode(&packet).is_ok() {
                                    got = true;
                                }
                            }
                        }
                    }
                }
            }
            Ok(got)
        }
        Err(_) => Ok(false),
    }
}

/// Read every Ogg packet; returns count on success or a short error kind.
fn ogg_read_catch(path: &str) -> Result<usize, String> {
    let data = std::fs::read(path).map_err(|e| format!("io:{e}"))?;
    let mut rdr = PacketReader::new(Cursor::new(data));
    let mut n = 0;
    loop {
        match rdr.read_packet() {
            Ok(Some(_)) => n += 1,
            Ok(None) => return Ok(n),
            Err(e) => return Err(format!("{e:?}")),
        }
    }
}
