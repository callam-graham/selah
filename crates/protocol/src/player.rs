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
    /// The places in the queue that were heard to their end, and not started again since.
    pub finished: Vec<usize>,
    /// Something was asked of the engine that it has not done yet, so the rest
    /// may be about the time before.
    pub busy: bool,
}

/// Decides when the place in what is being listened to is worth saving.
#[derive(Clone, Debug, Default)]
pub struct Listening {
    /// Where listening began, until it has gone on for long enough to count.
    began_at: Option<u64>,
    /// What [`PlayerState::finished`] said last.
    finished: Vec<usize>,
}

impl Listening {
    /// Less than this is looking for something, and should not lose the place in it.
    const ENOUGH_MS: u64 = 10_000;

    /// Another item, from this place on.
    pub fn begin(&mut self, position_ms: u64) {
        self.began_at = Some(position_ms);
    }

    /// Another queue, so places in the old one mean nothing any more.
    pub fn new_queue(&mut self) {
        self.finished.clear();
    }

    pub fn is_worth_saving(&mut self, position_ms: u64) -> bool {
        if self.began_at.is_some_and(|began| began.abs_diff(position_ms) >= Self::ENOUGH_MS) {
            self.began_at = None;
        }
        self.began_at.is_none()
    }

    /// Those that finished since the last time.
    pub fn newly_finished(&mut self, finished: &[usize]) -> Vec<usize> {
        let new = finished.iter().copied().filter(|i| !self.finished.contains(i)).collect();
        self.finished = finished.to_vec();
        new
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passing_by_does_not_lose_the_place() {
        let mut listening = Listening::default();
        listening.begin(0);
        assert!(!listening.is_worth_saving(0));
        assert!(!listening.is_worth_saving(9_000));
        assert!(listening.is_worth_saving(10_000));
        // Once it counts, so does going back.
        assert!(listening.is_worth_saving(2_000));
        listening.begin(60_000);
        assert!(!listening.is_worth_saving(60_500));
        assert!(listening.is_worth_saving(30_000));
    }

    #[test]
    fn each_end_is_noticed_once() {
        let mut listening = Listening::default();
        assert_eq!(listening.newly_finished(&[0]), [0]);
        assert_eq!(listening.newly_finished(&[0, 1, 2]), [1, 2]);
        assert!(listening.newly_finished(&[0, 1, 2]).is_empty());
        // Played again: it is not finished, and then it is.
        assert!(listening.newly_finished(&[1, 2]).is_empty());
        assert_eq!(listening.newly_finished(&[1, 2, 0]), [0]);
        listening.new_queue();
        assert_eq!(listening.newly_finished(&[0]), [0]);
    }
}
