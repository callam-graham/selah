//! Types shared by the server, the web interface and the apps.
//!
//! This crate compiles to WebAssembly and has no I/O.

pub mod playback;
pub mod player;

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Bumped when a change to these types breaks older clients.
pub const API_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LibraryKind {
    Movies,
    Shows,
    Music,
    HomeVideos,
    Podcasts,
    Audiobooks,
}

impl LibraryKind {
    pub const ALL: [LibraryKind; 6] =
        [Self::Movies, Self::Shows, Self::Music, Self::HomeVideos, Self::Podcasts, Self::Audiobooks];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Movies => "movies",
            Self::Shows => "shows",
            Self::Music => "music",
            Self::HomeVideos => "home_videos",
            Self::Podcasts => "podcasts",
            Self::Audiobooks => "audiobooks",
        }
    }

    /// The name a library gets when the configuration does not give one.
    pub fn default_name(self) -> &'static str {
        match self {
            Self::Movies => "Movies",
            Self::Shows => "TV Shows",
            Self::Music => "Music",
            Self::HomeVideos => "Home Videos",
            Self::Podcasts => "Podcasts",
            Self::Audiobooks => "Audiobooks",
        }
    }
}

impl fmt::Display for LibraryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for LibraryKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim().to_ascii_lowercase().replace('-', "_");
        Self::ALL.into_iter().find(|k| k.as_str() == s).ok_or_else(|| {
            let names: Vec<_> = Self::ALL.iter().map(|k| k.as_str()).collect();
            format!("unknown library kind {s:?}; expected one of {}", names.join(", "))
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Library {
    pub id: String,
    pub name: String,
    pub kind: LibraryKind,
    /// Top-level items (movies, shows, artists...), not files.
    pub item_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Movie,
    Show,
    Season,
    Episode,
    Artist,
    Album,
    Track,
    HomeVideo,
    Podcast,
    PodcastEpisode,
    /// Playable itself when it is one file; otherwise its parts are.
    Audiobook,
    /// One file of an audiobook split over several.
    AudiobookPart,
}

impl ItemKind {
    /// Whether the item is played by a video player.
    pub fn is_video(self) -> bool {
        matches!(self, Self::Movie | Self::Episode | Self::HomeVideo)
    }

    /// Whether the item is played by an audio player.
    pub fn is_audio(self) -> bool {
        matches!(self, Self::Track | Self::PodcastEpisode | Self::Audiobook | Self::AudiobookPart)
    }

    /// Whether half-finished items should be offered for resuming. Nobody wants
    /// to resume a three-minute song.
    pub fn is_resumable(self) -> bool {
        self.is_video() || matches!(self, Self::PodcastEpisode | Self::Audiobook | Self::AudiobookPart)
    }
}

/// Anything in a library: a film, a show, a season, an album, a track...
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub library_id: String,
    pub parent_id: Option<String>,
    pub kind: ItemKind,
    pub title: String,
    /// The artist of a track or album, the author of an audiobook, the show of an episode.
    pub byline: Option<String>,
    pub year: Option<i32>,
    /// ISO 8601 date (`YYYY-MM-DD`) of release, broadcast or recording.
    pub date: Option<String>,
    /// Season, episode, track or part number.
    pub index: Option<u32>,
    /// Disc number of a track, season number of an episode.
    pub group_index: Option<u32>,
    pub overview: Option<String>,
    pub genres: Vec<String>,
    /// Out of ten.
    pub rating: Option<f32>,
    /// Identifiers at metadata providers: `tmdb`, `imdb`, `tvmaze`, `musicbrainz`...
    pub external_ids: BTreeMap<String, String>,
    pub has_poster: bool,
    pub has_backdrop: bool,
    /// Present on items that can be played.
    pub media: Option<MediaInfo>,
    /// This user's progress, when there is any.
    pub progress: Option<Progress>,
}

impl Item {
    pub fn is_playable(&self) -> bool {
        self.media.is_some()
    }
}

/// What is in a media file, read without decoding it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MediaInfo {
    /// `mp4`, `matroska`, `webm`, `flac`, `ogg`...; the file extension if the container is not recognised.
    pub container: String,
    pub size: u64,
    pub duration_ms: Option<u64>,
    pub video: Option<VideoStream>,
    pub audio: Vec<AudioStream>,
    pub chapters: Vec<Chapter>,
    pub replay_gain: Option<ReplayGain>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VideoStream {
    /// `h264`, `hevc`, `av1`, `vp9`...
    pub codec: String,
    pub profile: Option<u32>,
    pub level: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioStream {
    /// `flac`, `alac`, `pcm`, `aac`, `mp3`, `opus`...
    pub codec: String,
    pub lossless: bool,
    pub sample_rate: Option<u32>,
    pub bits_per_sample: Option<u32>,
    pub channels: Option<u32>,
    pub language: Option<String>,
}

impl AudioStream {
    /// `FLAC 24-bit / 96 kHz`.
    pub fn describe(&self) -> String {
        let mut out = self.codec.to_uppercase();
        if let (true, Some(bits)) = (self.lossless, self.bits_per_sample) {
            out += &format!(" {bits}-bit");
        }
        if let Some(rate) = self.sample_rate {
            let sep = if self.lossless && self.bits_per_sample.is_some() { " / " } else { " " };
            out += &format!("{sep}{} kHz", f64::from(rate) / 1000.0);
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chapter {
    pub start_ms: u64,
    pub title: String,
}

/// ReplayGain 2.0 values from the file's tags. Gains are in decibels, peaks are linear.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReplayGain {
    pub track_gain: Option<f32>,
    pub track_peak: Option<f32>,
    pub album_gain: Option<f32>,
    pub album_peak: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub position_ms: u64,
    pub finished: bool,
    /// Milliseconds since the Unix epoch.
    pub updated_at: u64,
}

/// An item with what surrounds it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ItemDetail {
    pub item: Item,
    /// Outermost first, without the item itself.
    pub ancestors: Vec<Item>,
    /// In playing order.
    pub children: Vec<Item>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub items: Vec<Item>,
    pub total: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Home {
    pub continue_watching: Vec<Item>,
    pub libraries: Vec<Library>,
    /// One row for each library that has anything in it.
    pub latest: Vec<LatestRow>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LatestRow {
    pub library_id: String,
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    pub api_version: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub name: String,
    pub admin: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
    /// Shown in the list of sessions.
    pub device: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct LoginResponse {
    pub user: User,
    /// Sent as `Authorization: Bearer` by the apps. Browsers use the cookie instead.
    pub token: String,
    /// Accepted only for reading media and images, as `?t=`, because media
    /// elements cannot send headers.
    pub media_token: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct NewUser {
    pub name: String,
    pub password: String,
    pub admin: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PasswordChange {
    pub current: String,
    pub new: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProgressUpdate {
    pub position_ms: u64,
    pub finished: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ScanStatus {
    pub running: bool,
    /// What the scanner is doing, for people.
    pub activity: String,
    pub items_found: u64,
    pub last_finished: Option<u64>,
    /// Problems from the last scan, one line each.
    pub problems: Vec<String>,
    /// Disks in libraries that are not there, whose items are kept until they are forgotten.
    #[serde(default)]
    pub away: Vec<AwayDisk>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AwayDisk {
    pub library_id: String,
    pub library_name: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ForgetDisk {
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PodcastResult {
    pub title: String,
    pub author: Option<String>,
    pub feed_url: String,
    pub artwork_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Subscribe {
    pub library_id: String,
    pub feed_url: String,
}

/// The body of every error response.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_kinds_round_trip() {
        for kind in LibraryKind::ALL {
            assert_eq!(kind.as_str().parse(), Ok(kind));
            assert_eq!(serde_json::to_value(kind).unwrap(), kind.as_str());
        }
        assert_eq!("Home-Videos".parse(), Ok(LibraryKind::HomeVideos));
        assert!("films".parse::<LibraryKind>().is_err());
    }

    #[test]
    fn describes_audio() {
        let mut s = AudioStream {
            codec: "flac".into(),
            lossless: true,
            sample_rate: Some(44_100),
            bits_per_sample: Some(16),
            channels: Some(2),
            language: None,
        };
        assert_eq!(s.describe(), "FLAC 16-bit / 44.1 kHz");
        s.codec = "mp3".into();
        s.lossless = false;
        assert_eq!(s.describe(), "MP3 44.1 kHz");
    }
}
