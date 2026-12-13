//! What is in a media file: streams from its container, tags from its tags.

use std::fs::File;
use std::path::Path;

use lofty::config::ParseOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::{ItemKey, Tag};
use selah_protocol::{AudioStream, Chapter, MediaInfo, ReplayGain, VideoStream};
use serde::{Deserialize, Serialize};
use symphonia::core::codecs::audio::AudioCodecParameters;
use symphonia::core::codecs::{CodecParameters, audio, video};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, Track};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{ChapterGroup, ChapterGroupItem, MetadataOptions, StandardTag};

const VIDEO: &[&str] = &[
    "mkv", "mp4", "m4v", "webm", "mov", "avi", "ts", "m2ts", "mts", "mpg", "mpeg", "wmv", "flv", "ogv", "3gp",
];
const AUDIO: &[&str] = &[
    "flac", "alac", "wav", "aif", "aiff", "aifc", "caf", "mp3", "m4a", "m4b", "aac", "ogg", "oga", "opus",
    "mka", "ape", "wv", "dsf", "wma",
];

pub fn extension(path: &Path) -> String {
    path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase()
}

pub fn is_video(path: &Path) -> bool {
    VIDEO.contains(&extension(path).as_str())
}

pub fn is_audio(path: &Path) -> bool {
    AUDIO.contains(&extension(path).as_str())
}

/// The tags selah uses.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track: Option<u32>,
    pub disc: Option<u32>,
    pub date: Option<String>,
    pub genres: Vec<String>,
    pub description: Option<String>,
    pub musicbrainz_album: Option<String>,
    pub musicbrainz_release_group: Option<String>,
    pub musicbrainz_artist: Option<String>,
    pub has_picture: bool,
}

impl Tags {
    pub fn year(&self) -> Option<i32> {
        self.date.as_deref()?.get(..4)?.parse().ok()
    }
}

/// Describe the file. A container selah cannot read is still described, by its
/// extension: a client can fall back to transcoding it.
pub fn probe(path: &Path) -> std::io::Result<(MediaInfo, Tags)> {
    let file = File::open(path)?;
    let mut info =
        MediaInfo { container: extension(path), size: file.metadata()?.len(), ..Default::default() };
    if let Err(error) = read_container(path, file, &mut info) {
        tracing::debug!(path = %path.display(), %error, "container not recognised");
    }
    let mut tags = Tags::default();
    if info.video.is_none() && is_audio(path) {
        match read_tags(path, &mut info) {
            Ok(t) => tags = t,
            Err(error) => tracing::debug!(path = %path.display(), %error, "no tags"),
        }
    }
    Ok((info, tags))
}

fn read_container(path: &Path, file: File, info: &mut MediaInfo) -> symphonia::core::errors::Result<()> {
    let mut hint = Hint::new();
    hint.with_extension(&extension(path));
    let source = MediaSourceStream::new(Box::new(file), Default::default());
    let format = symphonia::default::get_probe().probe(
        &hint,
        source,
        FormatOptions::default(),
        MetadataOptions::default(),
    )?;

    info.container = match format.format_info().short_name {
        "isomp4" => "mp4".into(),
        "matroska" if extension(path) == "webm" => "webm".into(),
        name => name.into(),
    };
    let mut duration = 0;
    for track in format.tracks() {
        duration = duration.max(track_duration_ms(track).unwrap_or(0));
        match &track.codec_params {
            Some(CodecParameters::Video(p)) if info.video.is_none() => {
                info.video = Some(VideoStream {
                    codec: video_codec_name(p.codec).into(),
                    profile: p.profile.map(|p| p.get()),
                    level: p.level,
                    width: p.width.map(Into::into),
                    height: p.height.map(Into::into),
                });
            }
            Some(CodecParameters::Audio(p)) => {
                info.audio.push(describe_audio(p, track.language.clone().filter(|l| l != "und")))
            }
            _ => {}
        }
    }
    if duration == 0 {
        // Matroska gives the duration of the whole file only.
        duration = media_duration_ms(format.media_info()).unwrap_or(0);
    }
    info.duration_ms = (duration > 0).then_some(duration);
    if let Some(group) = format.chapters() {
        collect_chapters(group, &mut info.chapters);
    }
    if info.container == "mp4" && info.chapters.is_empty() {
        info.chapters = crate::chapters::mp4(path).unwrap_or_default();
    }
    Ok(())
}

fn media_duration_ms(media: &symphonia::core::formats::MediaInfo) -> Option<u64> {
    let time = media.time_base?.calc_duration(media.duration?)?;
    u64::try_from(time.as_millis()).ok()
}

fn track_duration_ms(track: &Track) -> Option<u64> {
    let time = track.time_base?.calc_duration(track.duration?)?;
    u64::try_from(time.as_millis()).ok()
}

fn describe_audio(p: &AudioCodecParameters, language: Option<String>) -> AudioStream {
    let name = symphonia::default::get_codecs()
        .get_audio_decoder(p.codec)
        .map_or_else(|| audio_codec_name(p.codec), |d| d.codec.info.short_name);
    let (codec, lossless) = match name {
        n if n.starts_with("pcm") => ("pcm", true),
        n @ ("flac" | "alac" | "truehd" | "mlp" | "wavpack" | "ape") => (n, true),
        n => (n, false),
    };
    // symphonia leaves ALAC's depth in the codec's own header.
    let alac_header = p.extra_data.as_deref().filter(|_| codec == "alac");
    let alac_bits = alac_header.and_then(|header| header.get(5)).map(|&bits| u32::from(bits));
    AudioStream {
        codec: codec.into(),
        lossless,
        sample_rate: p.sample_rate,
        bits_per_sample: alac_bits.or(p.bits_per_sample).or(p.bits_per_coded_sample).filter(|_| lossless),
        channels: p.channels.as_ref().map(|c| c.count() as u32),
        language,
    }
}

/// Names for what symphonia can demultiplex without being able to decode.
fn audio_codec_name(id: audio::AudioCodecId) -> &'static str {
    use audio::well_known::*;
    match id {
        CODEC_ID_AAC => "aac",
        CODEC_ID_OPUS => "opus",
        CODEC_ID_AC3 => "ac3",
        CODEC_ID_EAC3 => "eac3",
        CODEC_ID_DCA => "dts",
        CODEC_ID_TRUEHD => "truehd",
        CODEC_ID_ALAC => "alac",
        CODEC_ID_VORBIS => "vorbis",
        CODEC_ID_MP1 => "mp1",
        CODEC_ID_MP2 => "mp2",
        CODEC_ID_MP3 => "mp3",
        CODEC_ID_FLAC => "flac",
        CODEC_ID_PCM_S16LE | CODEC_ID_PCM_S16BE | CODEC_ID_PCM_S24LE | CODEC_ID_PCM_S24BE
        | CODEC_ID_PCM_S32LE | CODEC_ID_PCM_S32BE | CODEC_ID_PCM_F32LE | CODEC_ID_PCM_F32BE
        | CODEC_ID_PCM_U8 => "pcm",
        _ => "unknown",
    }
}

fn video_codec_name(id: video::VideoCodecId) -> &'static str {
    use video::well_known::*;
    match id {
        CODEC_ID_H264 => "h264",
        CODEC_ID_HEVC => "hevc",
        CODEC_ID_AV1 => "av1",
        CODEC_ID_VP8 => "vp8",
        CODEC_ID_VP9 => "vp9",
        CODEC_ID_MPEG1 => "mpeg1",
        CODEC_ID_MPEG2 => "mpeg2",
        CODEC_ID_MPEG4 => "mpeg4",
        CODEC_ID_VC1 => "vc1",
        _ => "unknown",
    }
}

fn collect_chapters(group: &ChapterGroup, out: &mut Vec<Chapter>) {
    for item in &group.items {
        match item {
            ChapterGroupItem::Group(g) => collect_chapters(g, out),
            ChapterGroupItem::Chapter(c) => {
                let title = c.tags.iter().find_map(|t| match &t.std {
                    Some(StandardTag::ChapterTitle(t) | StandardTag::TrackTitle(t)) => Some(t.to_string()),
                    _ => None,
                });
                out.push(Chapter {
                    start_ms: u64::try_from(c.start_time.as_millis()).unwrap_or(0),
                    title: title.unwrap_or_else(|| format!("Chapter {}", out.len() + 1)),
                });
            }
        }
    }
}

fn read_tags(path: &Path, info: &mut MediaInfo) -> Result<Tags, Box<dyn std::error::Error>> {
    let file = lofty::probe::Probe::open(path)?.options(ParseOptions::new()).guess_file_type()?.read()?;

    // Containers symphonia does not read, such as WavPack, DSF and Monkey's Audio.
    let properties = file.properties();
    if info.duration_ms.is_none() {
        info.duration_ms = u64::try_from(properties.duration().as_millis()).ok().filter(|d| *d > 0);
    }
    if info.audio.is_empty() {
        let codec = extension(path);
        info.audio.push(AudioStream {
            lossless: matches!(codec.as_str(), "ape" | "wv" | "dsf"),
            codec,
            sample_rate: properties.sample_rate(),
            bits_per_sample: properties.bit_depth().map(Into::into),
            channels: properties.channels().map(Into::into),
            language: None,
        });
    }

    let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) else { return Ok(Tags::default()) };
    info.replay_gain = replay_gain(tag);

    let text = |key| tag.get_string(key).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    // "3/12" is common.
    let number = |key| text(key)?.split('/').next()?.trim().parse().ok();
    Ok(Tags {
        title: text(ItemKey::TrackTitle),
        artist: text(ItemKey::TrackArtist),
        album: text(ItemKey::AlbumTitle),
        album_artist: text(ItemKey::AlbumArtist),
        track: number(ItemKey::TrackNumber),
        disc: number(ItemKey::DiscNumber),
        // The year the music is from, rather than that of the reissue.
        date: [ItemKey::OriginalReleaseDate, ItemKey::RecordingDate, ItemKey::ReleaseDate, ItemKey::Year]
            .into_iter()
            .find_map(text),
        genres: tag
            .get_strings(ItemKey::Genre)
            .flat_map(|g| g.split([';', '\0']))
            .map(|g| g.trim().to_owned())
            .filter(|g| !g.is_empty())
            .collect(),
        description: text(ItemKey::Description).or_else(|| text(ItemKey::Comment)),
        musicbrainz_album: text(ItemKey::MusicBrainzReleaseId),
        musicbrainz_release_group: text(ItemKey::MusicBrainzReleaseGroupId),
        musicbrainz_artist: text(ItemKey::MusicBrainzReleaseArtistId)
            .or_else(|| text(ItemKey::MusicBrainzArtistId)),
        has_picture: file.tags().iter().any(|t| t.picture_count() > 0),
    })
}

fn replay_gain(tag: &Tag) -> Option<ReplayGain> {
    let number = |key| -> Option<f32> {
        let text = tag.get_string(key)?.trim();
        text.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == ' ')
            .parse()
            .ok()
            .filter(|n: &f32| n.is_finite())
    };
    let gain = ReplayGain {
        track_gain: number(ItemKey::ReplayGainTrackGain),
        track_peak: number(ItemKey::ReplayGainTrackPeak),
        album_gain: number(ItemKey::ReplayGainAlbumGain),
        album_peak: number(ItemKey::ReplayGainAlbumPeak),
    };
    (gain != ReplayGain::default()).then_some(gain)
}
