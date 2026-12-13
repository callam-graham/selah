//! A file as samples.

use std::io::ErrorKind;
use std::sync::LazyLock;

use anyhow::{Context, Result, anyhow};
use selah_protocol::AudioStream;
use symphonia::core::audio::GenericAudioBufferRef;
use symphonia::core::codecs::audio::well_known::{CODEC_ID_ALAC, CODEC_ID_OPUS};
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, SeekedTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Duration, Time, TimeBase, Timestamp};

use crate::opus::OpusDecoder;

static CODECS: LazyLock<CodecRegistry> = LazyLock::new(|| {
    let mut registry = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut registry);
    registry.register_audio_decoder::<OpusDecoder>();
    registry
});

/// What the samples are, which is what a device has to match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub rate: u32,
    pub channels: usize,
}

pub struct Decoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    time_base: Option<TimeBase>,
    /// The time of the first real sample. It is not zero where the container
    /// counts the encoder's delay in, which is how symphonia reads Ogg Opus.
    origin: i64,
    /// Samples before this time are dropped: the encoder's delay, and what
    /// comes before the place a seek asked for.
    start_at: Option<i64>,
    /// Decoded while opening, to learn what the decoder really gives.
    first: Vec<f64>,
    pub shape: Shape,
    pub stream: AudioStream,
    /// How many bits an integer sample needs; none for floating point, which is
    /// what lossy codecs give.
    pub integer_bits: Option<u32>,
    pub duration_ms: Option<u64>,
}

impl Decoder {
    /// `extension` is only a hint: the format is told from the contents.
    pub fn open(source: Box<dyn MediaSource>, extension: Option<&str>) -> Result<Self> {
        let mut hint = Hint::new();
        if let Some(extension) = extension {
            hint.with_extension(extension);
        }
        let stream = MediaSourceStream::new(source, Default::default());
        let format = symphonia::default::get_probe()
            .probe(&hint, stream, FormatOptions::default(), MetadataOptions::default())
            .context("not an audio format this player knows")?;
        let track = format.default_track(TrackType::Audio).context("there is no audio in the file")?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .context("cannot tell what the audio is encoded with")?
            .clone();
        let decoder = CODECS
            .make_audio_decoder(&params, &AudioDecoderOptions::default().gapless(true))
            .map_err(|e| anyhow!("no decoder for this audio: {e}"))?;
        let time_base = track.time_base;
        let counted = track.start_ts == Timestamp::ZERO && params.codec == CODEC_ID_OPUS;
        let origin = if counted { track.delay.map_or(0, i64::from) } else { 0 };
        let duration_ms = track
            .duration
            .map(|duration| duration.saturating_sub(Duration::new(origin as u64)))
            .zip(time_base)
            .and_then(|(duration, base)| base.calc_duration(duration))
            .map(|time| time.as_millis().max(0) as u64);
        let name = decoder.codec_info().short_name;
        let mut decoder = Self {
            track: track.id,
            format,
            decoder,
            time_base,
            origin,
            start_at: Some(origin),
            first: Vec::new(),
            shape: Shape { rate: params.sample_rate.unwrap_or(0), channels: 0 },
            stream: AudioStream {
                codec: codec_name(name).into(),
                lossless: lossless(name),
                sample_rate: None,
                bits_per_sample: None,
                channels: None,
                language: None,
            },
            integer_bits: None,
            duration_ms,
        };
        let mut first = Vec::new();
        while first.is_empty() && decoder.next(&mut first)? {}
        if decoder.shape.channels == 0 || decoder.shape.rate == 0 {
            return Err(anyhow!("there is no audio in the file"));
        }
        decoder.first = first;
        // The container knows 20 bits in a 24-bit sample; the decoder may not.
        let declared = declared_bits(&params);
        decoder.integer_bits = decoder.integer_bits.map(|bits| declared.map_or(bits, |d| d.min(bits)));
        decoder.stream.sample_rate = Some(decoder.shape.rate);
        decoder.stream.channels = Some(decoder.shape.channels as u32);
        decoder.stream.bits_per_sample =
            decoder.stream.lossless.then_some(decoder.integer_bits.or(declared)).flatten();
        Ok(decoder)
    }

    /// Append the next samples, interleaved. False at the end of the file, and
    /// then the file has to be opened again to play any of it: symphonia's MP4
    /// reader cannot go back from there.
    pub fn next(&mut self, out: &mut Vec<f64>) -> Result<bool> {
        if !self.first.is_empty() {
            out.append(&mut self.first);
            return Ok(true);
        }
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => return Ok(false),
                Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => return Ok(false),
                Err(Error::ResetRequired) => return Ok(false),
                Err(error) => return Err(anyhow!("cannot read the file: {error}")),
            };
            if packet.track_id != self.track {
                continue;
            }
            let buffer = match self.decoder.decode(&packet) {
                Ok(buffer) => buffer,
                // One damaged packet is a click; stopping would be worse.
                Err(Error::DecodeError(error)) => {
                    tracing::warn!("skipping a damaged packet: {error}");
                    continue;
                }
                Err(error) => return Err(anyhow!("cannot decode the file: {error}")),
            };
            self.integer_bits = integer_bits(&buffer);
            let shape = Shape { rate: buffer.spec().rate(), channels: buffer.spec().channels().count() };
            let mut samples = Vec::new();
            buffer.copy_to_vec_interleaved::<f64>(&mut samples);
            if samples.is_empty() {
                continue;
            }
            if self.shape.channels != 0 && shape != self.shape {
                return Err(anyhow!("the sample rate or the channels change inside the file"));
            }
            self.shape = shape;

            let mut skip = 0;
            if let Some((start, base)) = self.start_at.zip(self.time_base) {
                let time = packet.pts.get().saturating_add_unsigned(packet.trim_start.get());
                let late = start.saturating_sub(time).max(0);
                let seconds = late as f64 * f64::from(base.numer.get()) / f64::from(base.denom.get());
                skip = (seconds * f64::from(shape.rate)).round() as usize * shape.channels;
                if skip >= samples.len() {
                    continue;
                }
                self.start_at = None;
            }
            out.extend_from_slice(&samples[skip..]);
            return Ok(true);
        }
    }

    /// Continue from a position, to the sample.
    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        self.first.clear();
        let reached = match self.seek_format(position_ms) {
            // symphonia looks for FLAC's frames by halving the file, and gives
            // up when that lands inside the last one.
            Err(Error::IoError(error)) if error.kind() == ErrorKind::UnexpectedEof => {
                self.seek_format(position_ms.saturating_sub(2000))
            }
            reached => reached,
        };
        reached.map_err(|error| anyhow!("cannot seek: {error}"))?;
        self.decoder.reset();
        let base = self.time_base.context("cannot seek in this file")?;
        let target =
            base.calc_timestamp(Time::from_millis_u64(position_ms)).context("cannot seek that far")?;
        self.start_at = Some(target.get() + self.origin);
        Ok(())
    }

    fn seek_format(&mut self, position_ms: u64) -> symphonia::core::errors::Result<SeekedTo> {
        let to = SeekTo::Time { time: Time::from_millis_u64(position_ms), track_id: Some(self.track) };
        self.format.seek(SeekMode::Accurate, to)
    }
}

fn integer_bits(buffer: &GenericAudioBufferRef) -> Option<u32> {
    use GenericAudioBufferRef::*;
    match buffer {
        U8(_) | S8(_) => Some(8),
        U16(_) | S16(_) => Some(16),
        U24(_) | S24(_) => Some(24),
        U32(_) | S32(_) => Some(32),
        F32(_) | F64(_) => None,
    }
}

fn declared_bits(params: &AudioCodecParameters) -> Option<u32> {
    // symphonia leaves ALAC's depth in the codec's own header.
    let cookie = params.extra_data.as_deref().filter(|_| params.codec == CODEC_ID_ALAC);
    let alac = cookie.and_then(|cookie| cookie.get(5)).map(|&bits| u32::from(bits));
    alac.or(params.bits_per_sample).filter(|&bits| bits > 0)
}

fn codec_name(short: &str) -> &str {
    if short.starts_with("pcm") { "pcm" } else { short }
}

fn lossless(short: &str) -> bool {
    matches!(short, "flac" | "alac") || (short.starts_with("pcm") && !short.ends_with("law"))
}
