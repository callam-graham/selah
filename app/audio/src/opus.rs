//! Opus for symphonia, which reads the containers it comes in but has no decoder.

use opus_decoder::OpusMultistreamDecoder;
use symphonia::core::audio::{
    AsGenericAudioBufferRef, AudioBuffer, AudioMut, AudioSpec, Channels, GenericAudioBufferRef,
};
use symphonia::core::codecs::CodecInfo;
use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::codecs::audio::{
    AudioCodecParameters, AudioDecoder, AudioDecoderOptions, FinalizeResult,
};
use symphonia::core::codecs::registry::{RegisterableAudioDecoder, SupportedAudioCodec};
use symphonia::core::errors::{Result, decode_error, unsupported_error};
use symphonia::core::packet::PacketRef;

/// Opus always decodes to 48 kHz.
const RATE: u32 = 48_000;
/// 120 ms, the longest an Opus packet can be.
const MAX_FRAMES: usize = 5760;

pub struct OpusDecoder {
    params: AudioCodecParameters,
    decoder: OpusMultistreamDecoder,
    channels: usize,
    /// The output gain the file's header asks for, which players must apply.
    gain: f32,
    gapless: bool,
    interleaved: Vec<f32>,
    buffer: AudioBuffer<f32>,
}

/// What the `OpusHead` header says: the streams, how they map to channels, and
/// the gain.
struct Head {
    channels: usize,
    gain_db: f32,
    streams: usize,
    coupled: usize,
    mapping: Vec<u8>,
}

impl Head {
    fn read(data: &[u8], channels: usize) -> Option<Self> {
        let stereo = |channels: usize, gain_db| Head {
            channels,
            gain_db,
            streams: 1,
            coupled: channels - 1,
            mapping: (0..channels as u8).collect(),
        };
        let Some(head) = data.strip_prefix(b"OpusHead").filter(|h| h.len() >= 11) else {
            return matches!(channels, 1 | 2).then(|| stereo(channels, 0.0));
        };
        let channels = usize::from(head[1]);
        let gain_db = f32::from(i16::from_le_bytes([head[8], head[9]])) / 256.0;
        if head[10] == 0 {
            return matches!(channels, 1 | 2).then(|| stereo(channels, gain_db));
        }
        let mapping = head.get(13..13 + channels)?.to_vec();
        Some(Head { channels, gain_db, streams: head[11].into(), coupled: head[12].into(), mapping })
    }
}

impl AudioDecoder for OpusDecoder {
    fn reset(&mut self) {
        self.decoder.reset();
    }

    fn codec_info(&self) -> &CodecInfo {
        &Self::supported_codecs()[0].info
    }

    fn codec_params(&self) -> &AudioCodecParameters {
        &self.params
    }

    fn decode_ref(&mut self, packet: &PacketRef<'_>) -> Result<GenericAudioBufferRef<'_>> {
        self.buffer.clear();
        let Ok(frames) = self.decoder.decode_float(packet.data, &mut self.interleaved, false) else {
            return decode_error("opus: cannot decode the packet");
        };
        self.buffer.render_uninit(Some(frames));
        for (channel, plane) in self.buffer.iter_planes_mut().enumerate() {
            let samples = self.interleaved[channel..].iter().step_by(self.channels);
            plane.iter_mut().zip(samples).for_each(|(to, from)| *to = from * self.gain);
        }
        if self.gapless {
            self.buffer.trim(packet.trim_start.get() as usize, packet.trim_end.get() as usize);
        }
        Ok(self.buffer.as_generic_audio_buffer_ref())
    }

    fn finalize(&mut self) -> FinalizeResult {
        FinalizeResult::default()
    }

    fn last_decoded(&self) -> GenericAudioBufferRef<'_> {
        self.buffer.as_generic_audio_buffer_ref()
    }
}

impl RegisterableAudioDecoder for OpusDecoder {
    fn try_registry_new(
        params: &AudioCodecParameters,
        options: &AudioDecoderOptions,
    ) -> Result<Box<dyn AudioDecoder>> {
        let count = params.channels.as_ref().map_or(2, Channels::count);
        let Some(head) = Head::read(params.extra_data.as_deref().unwrap_or_default(), count) else {
            return unsupported_error("opus: this channel layout");
        };
        let Ok(decoder) =
            OpusMultistreamDecoder::new(RATE, head.channels, head.streams, head.coupled, &head.mapping)
        else {
            return unsupported_error("opus: this channel layout");
        };
        let channels = params.channels.clone().unwrap_or(Channels::Discrete(head.channels as u16));
        let mut params = params.clone();
        params.with_sample_rate(RATE);
        Ok(Box::new(Self {
            params,
            decoder,
            channels: head.channels,
            gain: 10f32.powf(head.gain_db / 20.0),
            gapless: options.gapless,
            interleaved: vec![0.0; MAX_FRAMES * head.channels],
            buffer: AudioBuffer::new(AudioSpec::new(RATE, channels), MAX_FRAMES),
        }))
    }

    fn supported_codecs() -> &'static [SupportedAudioCodec] {
        const {
            &[SupportedAudioCodec {
                id: CODEC_ID_OPUS,
                info: CodecInfo { short_name: "opus", long_name: "Opus", profiles: &[] },
            }]
        }
    }
}
