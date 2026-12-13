//! What the web interface and the apps' native audio engine say to each other.

use serde::{Deserialize, Serialize};

use crate::{AudioStream, ReplayGain};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QueueTrack {
    pub id: String,
    /// Where the original file is, with a media token.
    pub url: String,
    pub title: String,
    pub artist: Option<String>,
    pub artwork_url: Option<String>,
    pub duration_ms: Option<u64>,
    pub replay_gain: Option<ReplayGain>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlayerState {
    /// Position in the queue; none when nothing is loaded.
    pub index: Option<usize>,
    pub playing: bool,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub signal_path: Option<SignalPath>,
    pub error: Option<String>,
    /// Set when the whole queue has played.
    pub ended: bool,
}

/// What happens to the samples between the file and the device. It says when
/// something changes them, rather than leaving it to be guessed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SignalPath {
    pub source: AudioStream,
    pub device: String,
    pub sample_rate: u32,
    /// `i16`, `i24`, `i32` or `f32`
    pub sample_format: String,
    /// Everything that alters the samples, in order.
    pub processing: Vec<String>,
    /// The device is given exactly the samples in the file.
    pub bit_perfect: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OutputDevice {
    pub id: String,
    pub name: String,
    /// Talks to the hardware, without a sound server between that may mix or resample.
    pub direct: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GainMode {
    /// The samples are left alone.
    #[default]
    Off,
    Track,
    Album,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    /// The system's default when none is chosen.
    pub device: Option<String>,
    pub gain_mode: GainMode,
    /// 0 to 1. At 1 the samples are left alone.
    pub volume: f32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self { device: None, gain_mode: GainMode::Off, volume: 1.0 }
    }
}
