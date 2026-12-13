//! How a client should play a file.
//!
//! Only the client knows what it can decode, so it decides, using the
//! server's description of the file and its own `canPlayType`.

use crate::MediaInfo;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackMode {
    /// The original file, byte for byte.
    Direct,
    /// The original video in a container the client can play. Audio is converted to AAC.
    Remux,
    /// Video converted to H.264 and audio to AAC.
    Transcode,
}

/// Choose the least destructive way to play `media`. `can_play` answers for a
/// full MIME type with codecs, as `HTMLMediaElement.canPlayType` does.
pub fn choose(media: &MediaInfo, can_play: impl Fn(&str) -> bool) -> PlaybackMode {
    if can_play(&mime_type(media)) {
        return PlaybackMode::Direct;
    }
    match &media.video {
        Some(video) => match video_codec_string(video) {
            Some(codec) if can_play(&format!("video/mp4; codecs=\"{codec}, mp4a.40.2\"")) => {
                PlaybackMode::Remux
            }
            _ => PlaybackMode::Transcode,
        },
        None => PlaybackMode::Transcode,
    }
}

/// The MIME type without codecs, for `Content-Type`.
pub fn container_mime(media: &MediaInfo) -> &'static str {
    let video = media.video.is_some();
    match (media.container.as_str(), video) {
        ("mp4" | "m4v" | "mov", true) => "video/mp4",
        ("mp4" | "m4a" | "m4b" | "mov", false) => "audio/mp4",
        ("webm", true) => "video/webm",
        ("webm", false) => "audio/webm",
        ("matroska" | "mkv", true) => "video/x-matroska",
        ("matroska" | "mka", false) => "audio/x-matroska",
        ("ogg" | "ogv", true) => "video/ogg",
        ("ogg" | "oga" | "opus", false) => "audio/ogg",
        ("flac", _) => "audio/flac",
        ("wave" | "wav", _) => "audio/wav",
        ("aiff", _) => "audio/aiff",
        ("caf", _) => "audio/x-caf",
        ("mp1" | "mp2" | "mp3", _) => "audio/mpeg",
        ("aac" | "adts", _) => "audio/aac",
        ("avi", _) => "video/x-msvideo",
        ("ts" | "m2ts" | "mts", _) => "video/mp2t",
        _ => "application/octet-stream",
    }
}

/// The MIME type with codecs where they are known.
pub fn mime_type(media: &MediaInfo) -> String {
    let base = container_mime(media);
    // Browsers do not take a codecs parameter for these.
    if matches!(base, "audio/flac" | "audio/mpeg" | "audio/wav" | "audio/aac" | "audio/aiff") {
        return base.to_owned();
    }
    let video = media.video.as_ref().map(|v| video_codec_string(v).unwrap_or_else(|| v.codec.clone()));
    let audio = media.audio.first().map(|a| match a.codec.as_str() {
        "aac" => "mp4a.40.2".to_owned(),
        "mp3" if base.ends_with("mp4") => "mp4a.40.34".to_owned(),
        "ac3" => "ac-3".to_owned(),
        "eac3" => "ec-3".to_owned(),
        other => other.to_owned(),
    });
    let codecs: Vec<_> = video.into_iter().chain(audio).collect();
    if codecs.is_empty() { base.to_owned() } else { format!("{base}; codecs=\"{}\"", codecs.join(", ")) }
}

/// An RFC 6381 codec string. Where the file does not say, a common profile is assumed.
fn video_codec_string(video: &crate::VideoStream) -> Option<String> {
    Some(match video.codec.as_str() {
        "h264" => {
            let profile = video.profile.unwrap_or(100) & 0xff;
            let level = video.level.unwrap_or(40) & 0xff;
            format!("avc1.{profile:02x}00{level:02x}")
        }
        "hevc" => {
            let profile = video.profile.unwrap_or(1);
            let level = video.level.unwrap_or(120);
            let compat = if profile == 2 { 4 } else { 6 };
            format!("hvc1.{profile}.{compat}.L{level}.B0")
        }
        "av1" => "av01.0.08M.08".to_owned(),
        "vp9" => "vp09.00.40.08".to_owned(),
        "vp8" => "vp8".to_owned(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AudioStream, VideoStream};

    fn media(container: &str, video: Option<&str>, audio: &str) -> MediaInfo {
        MediaInfo {
            container: container.into(),
            video: video.map(|codec| VideoStream {
                codec: codec.into(),
                profile: None,
                level: None,
                width: None,
                height: None,
            }),
            audio: vec![AudioStream {
                codec: audio.into(),
                lossless: false,
                sample_rate: None,
                bits_per_sample: None,
                channels: None,
                language: None,
            }],
            ..Default::default()
        }
    }

    /// Roughly what Firefox answers.
    fn browser(mime: &str) -> bool {
        (mime.starts_with("video/mp4") && mime.contains("avc1") && mime.contains("mp4a"))
            || mime == "audio/flac"
            || mime == "audio/mpeg"
    }

    #[test]
    fn prefers_the_original() {
        assert_eq!(choose(&media("mp4", Some("h264"), "aac"), browser), PlaybackMode::Direct);
        assert_eq!(choose(&media("flac", None, "flac"), browser), PlaybackMode::Direct);
    }

    #[test]
    fn keeps_the_video_when_only_the_container_or_audio_is_a_problem() {
        assert_eq!(choose(&media("matroska", Some("h264"), "dts"), browser), PlaybackMode::Remux);
        assert_eq!(choose(&media("mp4", Some("h264"), "eac3"), browser), PlaybackMode::Remux);
    }

    #[test]
    fn transcodes_as_a_last_resort() {
        assert_eq!(choose(&media("matroska", Some("hevc"), "aac"), browser), PlaybackMode::Transcode);
        assert_eq!(choose(&media("avi", Some("mpeg4"), "mp3"), browser), PlaybackMode::Transcode);
        assert_eq!(choose(&media("aiff", None, "pcm"), browser), PlaybackMode::Transcode);
    }

    #[test]
    fn codec_strings() {
        let mut m = media("mp4", Some("h264"), "aac");
        assert_eq!(mime_type(&m), "video/mp4; codecs=\"avc1.640028, mp4a.40.2\"");
        m.video.as_mut().unwrap().profile = Some(77);
        assert_eq!(mime_type(&m), "video/mp4; codecs=\"avc1.4d0028, mp4a.40.2\"");
    }
}
