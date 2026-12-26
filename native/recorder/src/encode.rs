//! Streaming encoders. All of them hold at most a few codec frames, whatever
//! the length of the recording.

use std::cell::RefCell;
use std::io::{self, Write};
use std::num::{NonZeroU32, NonZeroU8};
use std::rc::Rc;

use flacenc::bitsink::ByteSink;
use flacenc::component::{BitRepr, Stream, StreamInfo};
use flacenc::error::{Verified, Verify};
use flacenc::source::{Context, Fill, FrameBuf};
use opus_pure::{Application, OggOpusWriter, OpusEncoder, OpusHead, MAX_PACKET_BYTES};
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Fft, FixedSync, Indexing, Resampler};
use rusty_mp3::{Mp3Encoder, Mp3EncoderConfig};
use vorbis_enc::{BitrateManagementStrategy, EncoderBuilder};

type Result<T> = std::result::Result<T, String>;

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub trait Encoder {
    /// Append `audio` (one equally long slice per channel) to the file `out`.
    fn push(&mut self, audio: &[Vec<f32>], out: &mut Vec<u8>) -> Result<()>;
    /// End of the recording.
    fn finish(&mut self, out: &mut Vec<u8>) -> Result<()>;
    /// Bytes to write over the start of the file, for formats that store the
    /// length there. Valid at any time, for the audio written so far.
    fn head(&self) -> Option<Vec<u8>> {
        None
    }
}

/// Encoder for a format id from the page such as "flac:24" or "mp3:320".
pub fn encoder(format: &str, rate: u32, channels: usize) -> Result<Box<dyn Encoder>> {
    let unknown = || format!("Unknown recording format {format}");
    if !(1..=2).contains(&channels) {
        return Err(format!("Cannot record {channels} channels"));
    }
    let (codec, setting) = format.split_once(':').ok_or_else(unknown)?;
    let n: u32 = setting.parse().map_err(|_| unknown())?;
    // MP3 and Opus exist at a few sample rates only.
    let fixed = |ok: bool, make: &dyn Fn(u32) -> Result<Box<dyn Encoder>>| -> Result<Box<dyn Encoder>> {
        if ok {
            return make(rate);
        }
        Ok(Box::new(Resampled::new(rate, 48_000, channels, make(48_000)?)?))
    };
    match (codec, n) {
        ("wav", 16 | 24 | 32) => Ok(Box::new(Wav::new(rate, channels, n as usize))),
        ("flac", 16 | 24) => Ok(Box::new(Flac::new(rate, channels, n as usize)?)),
        ("mp3", 32..=320) => fixed(matches!(rate, 32_000 | 44_100 | 48_000), &|r| {
            Ok(Box::new(Mp3::new(r, channels, n)))
        }),
        ("opus", 32..=510) => fixed(rate == 48_000, &|_| Ok(Box::new(Opus::new(channels, n)?))),
        ("ogg", 1..=10) => Ok(Box::new(Vorbis::new(rate, channels, n)?)),
        _ => Err(unknown()),
    }
}

/// Integer sample at `bits`, clipped to full scale.
fn quantize(x: f32, bits: usize) -> i32 {
    let full = (1i64 << (bits - 1)) as f64;
    // `as` maps NaN to 0.
    (f64::from(x) * full).round().clamp(-full, full - 1.0) as i32
}

fn interleave(audio: &[Vec<f32>], into: &mut Vec<f32>) {
    match audio {
        [mono] => into.extend_from_slice(mono),
        [left, right] => into.extend(left.iter().zip(right).flat_map(|(l, r)| [*l, *r])),
        _ => {}
    }
}

// --- WAV -------------------------------------------------------------------

struct Wav {
    rate: u32,
    channels: usize,
    bits: usize,
    data: u64,
}

const WAV_HEAD: u64 = 80;

impl Wav {
    fn new(rate: u32, channels: usize, bits: usize) -> Self {
        Self { rate, channels, bits, data: 0 }
    }
}

impl Encoder for Wav {
    fn push(&mut self, audio: &[Vec<f32>], out: &mut Vec<u8>) -> Result<()> {
        if self.data == 0 {
            out.extend(self.head().unwrap_or_default());
        }
        let (start, bytes) = (out.len(), self.bits / 8);
        let frames = audio.first().map_or(0, Vec::len);
        out.reserve(frames * self.channels * bytes);
        for i in 0..frames {
            for channel in audio {
                if self.bits == 32 {
                    out.extend_from_slice(&channel[i].to_le_bytes());
                } else {
                    out.extend_from_slice(&quantize(channel[i], self.bits).to_le_bytes()[..bytes]);
                }
            }
        }
        self.data += (out.len() - start) as u64;
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<u8>) -> Result<()> {
        if self.data == 0 {
            out.extend(self.head().unwrap_or_default());
        }
        // Chunks have an even length.
        if self.data % 2 == 1 {
            out.push(0);
        }
        Ok(())
    }

    /// RIFF, or RF64 (EBU Tech 3306) once the sizes no longer fit in 32 bits;
    /// a JUNK chunk keeps the room for its 64-bit sizes.
    fn head(&self) -> Option<Vec<u8>> {
        let riff = WAV_HEAD - 8 + self.data + self.data % 2;
        let large = riff > u64::from(u32::MAX);
        let block = self.channels * self.bits / 8;
        let size = |n: u64| if large { u32::MAX } else { n as u32 }.to_le_bytes();
        let mut h = Vec::with_capacity(WAV_HEAD as usize);
        h.extend_from_slice(if large { b"RF64" } else { b"RIFF" });
        h.extend_from_slice(&size(riff));
        h.extend_from_slice(b"WAVE");
        h.extend_from_slice(if large { b"ds64" } else { b"JUNK" });
        h.extend_from_slice(&28u32.to_le_bytes());
        for n in [riff, self.data, self.data / block as u64] {
            h.extend_from_slice(&if large { n } else { 0 }.to_le_bytes());
        }
        h.extend_from_slice(&[0; 4]);
        h.extend_from_slice(b"fmt ");
        h.extend_from_slice(&16u32.to_le_bytes());
        h.extend_from_slice(&if self.bits == 32 { 3u16 } else { 1 }.to_le_bytes());
        h.extend_from_slice(&(self.channels as u16).to_le_bytes());
        h.extend_from_slice(&self.rate.to_le_bytes());
        h.extend_from_slice(&(self.rate * block as u32).to_le_bytes());
        h.extend_from_slice(&(block as u16).to_le_bytes());
        h.extend_from_slice(&(self.bits as u16).to_le_bytes());
        h.extend_from_slice(b"data");
        h.extend_from_slice(&size(self.data));
        Some(h)
    }
}

// --- FLAC ------------------------------------------------------------------

const FLAC_BLOCK: usize = 4096;

struct Flac {
    config: Verified<flacenc::config::Encoder>,
    info: StreamInfo,
    context: Context,
    frame: FrameBuf,
    pending: Vec<i32>,
    channels: usize,
    bits: usize,
    started: bool,
}

impl Flac {
    fn new(rate: u32, channels: usize, bits: usize) -> Result<Self> {
        let mut config = flacenc::config::Encoder::default();
        config.block_size = FLAC_BLOCK;
        Ok(Self {
            config: config.into_verified().map_err(|(_, e)| text(e))?,
            info: StreamInfo::new(rate as usize, channels, bits).map_err(text)?,
            context: Context::new(bits, channels),
            frame: FrameBuf::with_size(channels, FLAC_BLOCK).map_err(text)?,
            pending: Vec::with_capacity(2 * FLAC_BLOCK * channels),
            channels,
            bits,
            started: false,
        })
    }

    fn start(&mut self, out: &mut Vec<u8>) {
        if !self.started {
            self.started = true;
            out.extend(self.head().unwrap_or_default());
        }
    }

    /// Encode the first `n` pending samples as one frame.
    fn encode(&mut self, n: usize, out: &mut Vec<u8>) -> Result<()> {
        let samples = &self.pending[..n];
        let number = self.context.current_frame_number().map_or(0, |i| i + 1);
        self.frame.resize(n / self.channels);
        self.frame.fill_interleaved(samples).map_err(text)?;
        self.context.fill_interleaved(samples).map_err(text)?;
        let frame = flacenc::encode_fixed_size_frame(&self.config, &self.frame, number, &self.info).map_err(text)?;
        self.info.update_frame_info(&frame);
        let mut sink = ByteSink::with_capacity(frame.count_bits());
        frame.write(&mut sink).map_err(|e| format!("{e:?}"))?;
        out.extend_from_slice(sink.as_slice());
        self.pending.drain(..n);
        Ok(())
    }
}

impl Encoder for Flac {
    fn push(&mut self, audio: &[Vec<f32>], out: &mut Vec<u8>) -> Result<()> {
        self.start(out);
        for i in 0..audio.first().map_or(0, Vec::len) {
            self.pending.extend(audio.iter().map(|c| quantize(c[i], self.bits)));
        }
        while self.pending.len() >= FLAC_BLOCK * self.channels {
            self.encode(FLAC_BLOCK * self.channels, out)?;
        }
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<u8>) -> Result<()> {
        self.start(out);
        if !self.pending.is_empty() {
            self.encode(self.pending.len(), out)?;
        }
        Ok(())
    }

    fn head(&self) -> Option<Vec<u8>> {
        let mut info = self.info.clone();
        // The last block may be shorter and does not count.
        info.set_block_sizes(FLAC_BLOCK, FLAC_BLOCK).ok()?;
        if self.context.total_samples() > 0 {
            info.set_md5_digest(&self.context.md5_digest());
        } else {
            info.set_frame_sizes(0, 0).ok()?;
        }
        let mut sink = ByteSink::new();
        Stream::with_stream_info(info).write(&mut sink).ok()?;
        Some(sink.as_slice().to_vec())
    }
}

// --- MP3 -------------------------------------------------------------------

struct Mp3 {
    encoder: Mp3Encoder,
    rate: u32,
    channels: usize,
    samples: Vec<f32>,
}

impl Mp3 {
    fn new(rate: u32, channels: usize, kbps: u32) -> Self {
        let encoder = Mp3Encoder::new(Mp3EncoderConfig { bitrate_kbps: kbps, vbr_quality: None });
        Self { encoder, rate, channels, samples: Vec::new() }
    }

    fn drain(&mut self, out: &mut Vec<u8>) {
        while let Ok(packet) = self.encoder.next_packet() {
            out.extend_from_slice(&packet);
        }
    }
}

impl Encoder for Mp3 {
    fn push(&mut self, audio: &[Vec<f32>], out: &mut Vec<u8>) -> Result<()> {
        self.samples.clear();
        interleave(audio, &mut self.samples);
        self.encoder
            .push_pcm_f32(&self.samples, self.channels as u16, self.rate)
            .map_err(text)?;
        self.drain(out);
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<u8>) -> Result<()> {
        self.encoder.finish();
        self.drain(out);
        Ok(())
    }

    /// The Info tag (length, encoder delay), known at the end only.
    fn head(&self) -> Option<Vec<u8>> {
        self.encoder.lame_tag_frame().map(<[u8]>::to_vec)
    }
}

// --- Opus ------------------------------------------------------------------

const OPUS_FRAME: usize = 960;

struct Opus {
    encoder: OpusEncoder,
    writer: Option<OggOpusWriter<Vec<u8>>>,
    pending: Vec<f32>,
    packet: Vec<u8>,
    channels: usize,
    frames: u64,
    pre_skip: u64,
}

impl Opus {
    fn new(channels: usize, kbps: u32) -> Result<Self> {
        let mut encoder = OpusEncoder::new(48_000, channels, Application::Audio).map_err(text)?;
        encoder.bitrate_bps = kbps as i32 * 1000;
        let head = OpusHead::for_encoder(&encoder, 48_000);
        Ok(Self {
            pre_skip: u64::from(head.pre_skip),
            writer: Some(OggOpusWriter::new(Vec::new(), head).map_err(text)?),
            encoder,
            pending: Vec::with_capacity(2 * OPUS_FRAME * channels),
            packet: vec![0; MAX_PACKET_BYTES],
            channels,
            frames: 0,
        })
    }

    /// Encode the first pending packet; `trim` marks the last one, whose
    /// duration ends the file at the exact sample.
    fn encode(&mut self, trim: Option<u32>) -> Result<()> {
        let n = OPUS_FRAME * self.channels;
        let len = self
            .encoder
            .encode(&self.pending[..n], OPUS_FRAME, &mut self.packet)
            .map_err(text)?;
        self.pending.drain(..n);
        let writer = self.writer.as_mut().ok_or("Recording already finished")?;
        match trim {
            Some(duration) => writer.write_packet_with_duration(&self.packet[..len], duration),
            None => writer.write_packet(&self.packet[..len]),
        }
        .map_err(text)
    }

    fn drain(&mut self, out: &mut Vec<u8>) {
        if let Some(sink) = self.writer.as_mut().and_then(|w| w.get_mut()) {
            out.append(sink);
        }
    }
}

impl Encoder for Opus {
    fn push(&mut self, audio: &[Vec<f32>], out: &mut Vec<u8>) -> Result<()> {
        interleave(audio, &mut self.pending);
        self.frames += audio.first().map_or(0, Vec::len) as u64;
        while self.pending.len() >= OPUS_FRAME * self.channels {
            self.encode(None)?;
        }
        self.drain(out);
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<u8>) -> Result<()> {
        // Silence flushes the encoder's delay.
        let end = self.pre_skip + self.frames;
        loop {
            let at = self.writer.as_ref().map_or(end, |w| w.granule() as u64);
            if at >= end {
                break;
            }
            self.pending.resize(OPUS_FRAME * self.channels, 0.0);
            let left = end - at;
            self.encode((left <= OPUS_FRAME as u64).then_some(left as u32))?;
        }
        if let Some(writer) = self.writer.take() {
            out.append(&mut writer.finish().map_err(text)?);
        }
        Ok(())
    }
}

// --- Vorbis ----------------------------------------------------------------

/// The encoder owns its sink, so both sides share the buffer.
#[derive(Clone, Default)]
struct Shared(Rc<RefCell<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Vorbis {
    encoder: Option<vorbis_enc::Encoder<Shared>>,
    sink: Shared,
}

impl Vorbis {
    fn new(rate: u32, channels: usize, quality: u32) -> Result<Self> {
        let sink = Shared::default();
        let rate = NonZeroU32::new(rate).ok_or("No sample rate")?;
        let channels = NonZeroU8::new(channels as u8).ok_or("No channels")?;
        let encoder = EncoderBuilder::new(rate, channels, sink.clone())
            .bitrate_management_strategy(BitrateManagementStrategy::QualityVbr {
                target_quality: quality as f32 / 10.0,
            })
            .stream_serial(1)
            .build()
            .map_err(text)?;
        Ok(Self { encoder: Some(encoder), sink })
    }
}

impl Encoder for Vorbis {
    fn push(&mut self, audio: &[Vec<f32>], out: &mut Vec<u8>) -> Result<()> {
        let encoder = self.encoder.as_mut().ok_or("Recording already finished")?;
        encoder.encode_audio_block(audio).map_err(text)?;
        out.append(&mut self.sink.0.borrow_mut());
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<u8>) -> Result<()> {
        if let Some(encoder) = self.encoder.take() {
            encoder.finish().map_err(text)?;
        }
        out.append(&mut self.sink.0.borrow_mut());
        Ok(())
    }
}

// --- Sample rate conversion --------------------------------------------------

const RESAMPLE_CHUNK: usize = 2048;

/// Converts the sample rate in front of another encoder.
struct Resampled {
    inner: Box<dyn Encoder>,
    fft: Fft<f32>,
    pending: Vec<Vec<f32>>,
    block: Vec<Vec<f32>>,
    converted: Vec<Vec<f32>>,
    /// Output frames still to drop: the converter's own delay.
    skip: usize,
    frames_in: u64,
    frames_out: u64,
}

impl Resampled {
    fn new(from: u32, to: u32, channels: usize, inner: Box<dyn Encoder>) -> Result<Self> {
        let fft = Fft::<f32>::new_custom(
            from as usize,
            to as usize,
            RESAMPLE_CHUNK,
            2,
            channels,
            rubato::WindowFunction::BlackmanHarris2,
            FixedSync::Input,
        )
        .map_err(text)?;
        Ok(Self {
            skip: fft.output_delay(),
            block: vec![vec![0.0; fft.output_frames_max()]; channels],
            pending: vec![Vec::new(); channels],
            converted: vec![Vec::new(); channels],
            inner,
            fft,
            frames_in: 0,
            frames_out: 0,
        })
    }

    /// Convert one block, stopping at `limit` output frames in total.
    fn convert(&mut self, limit: u64, out: &mut Vec<u8>) -> Result<()> {
        let channels = self.pending.len();
        let frames = self.fft.input_frames_next();
        let capacity = self.block[0].len();
        let input = SequentialSliceOfVecs::new(&self.pending[..], channels, frames).map_err(text)?;
        let mut output = SequentialSliceOfVecs::new_mut(&mut self.block[..], channels, capacity).map_err(text)?;
        let (used, made) = self
            .fft
            .process_into_buffer(&input, &mut output, None::<&Indexing>)
            .map_err(text)?;
        let from = self.skip.min(made);
        self.skip -= from;
        let to = made.min(from + (limit - self.frames_out).min(made as u64) as usize);
        for c in 0..channels {
            self.pending[c].drain(..used);
            self.converted[c].clear();
            self.converted[c].extend_from_slice(&self.block[c][from..to]);
        }
        self.frames_out += (to - from) as u64;
        self.inner.push(&self.converted, out)
    }
}

impl Encoder for Resampled {
    fn push(&mut self, audio: &[Vec<f32>], out: &mut Vec<u8>) -> Result<()> {
        for (pending, channel) in self.pending.iter_mut().zip(audio) {
            pending.extend_from_slice(channel);
        }
        self.frames_in += audio.first().map_or(0, Vec::len) as u64;
        while self.pending[0].len() >= self.fft.input_frames_next() {
            self.convert(u64::MAX, out)?;
        }
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<u8>) -> Result<()> {
        let end = (self.frames_in as f64 * self.fft.resample_ratio()).round() as u64;
        while self.frames_out < end {
            let frames = self.fft.input_frames_next();
            self.pending.iter_mut().for_each(|p| p.resize(frames, 0.0));
            self.convert(end, out)?;
        }
        self.inner.finish(out)
    }

    fn head(&self) -> Option<Vec<u8>> {
        self.inner.head()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two tones and noise at 24-bit precision, so lossless files can be
    /// compared exactly.
    fn signal(rate: u32, channels: usize, frames: usize) -> Vec<Vec<f32>> {
        let mut seed = 1u32;
        (0..channels)
            .map(|c| {
                (0..frames)
                    .map(|i| {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let t = i as f64 / f64::from(rate);
                        let tone = (t * 440.0 * (c + 1) as f64 * std::f64::consts::TAU).sin();
                        let x = 0.5 * tone + 0.01 * (f64::from(seed) / f64::from(u32::MAX) - 0.5);
                        ((x * 8_388_608.0).round() / 8_388_608.0) as f32
                    })
                    .collect()
            })
            .collect()
    }

    fn record(format: &str, rate: u32, audio: &[Vec<f32>], block: usize) -> Vec<u8> {
        let mut enc = encoder(format, rate, audio.len()).unwrap();
        let (mut file, frames) = (Vec::new(), audio[0].len());
        for at in (0..frames).step_by(block) {
            let part: Vec<Vec<f32>> = audio.iter().map(|c| c[at..frames.min(at + block)].to_vec()).collect();
            enc.push(&part, &mut file).unwrap();
        }
        enc.finish(&mut file).unwrap();
        if let Some(head) = enc.head() {
            file[..head.len()].copy_from_slice(&head);
        }
        file
    }

    /// Decode with FFmpeg to interleaved f64 at the file's own rate.
    fn decode(name: &str, file: &[u8]) -> Option<Vec<f64>> {
        let path = std::env::temp_dir().join(format!("mybrir-recorder-{}-{name}", std::process::id()));
        std::fs::write(&path, file).unwrap();
        let run = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-xerror", "-i"])
            .arg(&path)
            .args(["-f", "f64le", "-"])
            .output();
        std::fs::remove_file(&path).unwrap();
        let Ok(run) = run else {
            eprintln!("ffmpeg not installed: {name} not decoded");
            return None;
        };
        assert!(run.status.success() && run.stderr.is_empty(), "{name}: {}", String::from_utf8_lossy(&run.stderr));
        Some(run.stdout.chunks_exact(8).map(|b| f64::from_le_bytes(b.try_into().unwrap())).collect())
    }

    #[test]
    fn lossless_files_match_the_input() {
        for (format, bits) in [("wav:16", 16), ("wav:24", 24), ("wav:32", 32), ("flac:16", 16), ("flac:24", 24)] {
            // Lengths around the FLAC block size, down to one sample.
            for (rate, channels, frames) in [(48_000, 2, 50_000), (96_000, 2, 8192), (44_100, 1, 4097), (48_000, 2, 1), (48_000, 1, 33)] {
                let audio = signal(rate, channels, frames);
                let name = format!("{}-{rate}-{channels}-{frames}", format.replace(':', "-"));
                let Some(back) = decode(&name, &record(format, rate, &audio, 480)) else { return };
                assert_eq!(back.len(), frames * channels, "{name}");
                for (i, x) in back.iter().enumerate() {
                    let want = audio[i % channels][i / channels];
                    let want = if bits == 32 {
                        f64::from(want)
                    } else {
                        f64::from(quantize(want, bits)) / (1i64 << (bits - 1)) as f64
                    };
                    assert_eq!(*x, want, "{name} sample {i}");
                }
            }
        }
    }

    #[test]
    fn lossy_files_keep_length_and_alignment() {
        for (format, rate, out) in [
            ("mp3:320", 48_000, 48_000),
            ("mp3:128", 44_100, 44_100),
            ("mp3:320", 96_000, 48_000),
            ("opus:256", 48_000, 48_000),
            ("opus:128", 44_100, 48_000),
            ("opus:128", 96_000, 48_000),
            ("ogg:8", 48_000, 48_000),
            ("ogg:5", 96_000, 96_000),
        ] {
            for channels in [1, 2] {
                let frames = rate as usize * 2 + 137;
                let audio = signal(rate, channels, frames);
                let name = format!("{}-{rate}-{channels}", format.replace(':', "-"));
                let Some(back) = decode(&name, &record(format, rate, &audio, 480)) else { return };
                let expected = (frames as f64 * f64::from(out) / f64::from(rate)).round() as usize;
                assert!((back.len() / channels).abs_diff(expected) <= 1, "{name}: {} vs {expected}", back.len() / channels);
                // Against the tones at the output rate: a wrong delay fails this.
                let want = signal(out, channels, expected);
                let (mut err, mut power) = (0.0, 0.0);
                for i in 2000..expected - 2000 {
                    for (c, channel) in want.iter().enumerate() {
                        let w = f64::from(channel[i]);
                        err += (back[i * channels + c] - w).powi(2);
                        power += w * w;
                    }
                }
                let snr = 10.0 * (power / err).log10();
                assert!(snr > 25.0, "{name}: SNR {snr:.1} dB");
            }
        }
    }

    #[test]
    fn nothing_recorded_is_still_a_file() {
        for format in ["wav:24", "flac:24"] {
            let mut enc = encoder(format, 48_000, 2).unwrap();
            let mut file = Vec::new();
            enc.finish(&mut file).unwrap();
            assert_eq!(enc.head().unwrap().len(), file.len(), "{format}");
        }
    }

    #[test]
    fn wav_switches_to_rf64() {
        let mut wav = Wav::new(96_000, 2, 32);
        assert_eq!(wav.head().unwrap().len() as u64, WAV_HEAD);
        wav.data = 5_000_000_000;
        let head = wav.head().unwrap();
        assert_eq!((&head[..4], &head[12..16], head.len() as u64), (&b"RF64"[..], &b"ds64"[..], WAV_HEAD));
        assert_eq!(head[28..36], 5_000_000_000u64.to_le_bytes());
        assert_eq!(head[76..80], u32::MAX.to_le_bytes());
    }

    #[test]
    fn unusual_input() {
        for format in ["wav:16", "flac:24", "mp3:192", "opus:128", "ogg:6"] {
            let audio = vec![vec![f32::NAN, 4.0, -4.0, f32::INFINITY, f32::NEG_INFINITY].repeat(2000); 2];
            assert!(!record(format, 48_000, &audio, 441).is_empty(), "{format}");
        }
        assert!(encoder("aac:256", 48_000, 2).is_err());
        assert!(encoder("flac:24", 48_000, 6).is_err());
    }

    /// `cargo test --release -p recorder -- --ignored --nocapture speed`
    #[test]
    #[ignore]
    fn speed() {
        let audio = signal(48_000, 2, 48_000 * 60);
        for format in ["wav:24", "flac:24", "mp3:320", "opus:256", "ogg:8"] {
            let start = std::time::Instant::now();
            let bytes = record(format, 48_000, &audio, 480).len();
            println!("{format:9} {:5.0}x real time, {bytes} bytes", 60.0 / start.elapsed().as_secs_f64());
        }
    }
}
