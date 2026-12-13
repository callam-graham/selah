//! Everything that can change the samples. Each step exists only when it is
//! needed, and describes itself for the signal path.

use anyhow::{Result, anyhow};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler as _};
use selah_protocol::ReplayGain;
use selah_protocol::player::GainMode;

/// How loud a file should be played, as a factor. A gain is held back where it
/// would push the loudest sample past full scale.
pub fn replay_gain(mode: GainMode, tags: Option<&ReplayGain>) -> Option<(f64, String)> {
    let tags = tags?;
    let (track, album) = ((tags.track_gain, tags.track_peak), (tags.album_gain, tags.album_peak));
    let (gain, peak, name) = match mode {
        GainMode::Off => return None,
        GainMode::Track => (track.0?, track.1, "track"),
        GainMode::Album => match album {
            (Some(gain), peak) => (gain, peak, "album"),
            (None, _) => (track.0?, track.1, "track"),
        },
    };
    let wanted = 10f64.powf(f64::from(gain) / 20.0);
    // With no peak the file may already reach full scale, so it cannot go up.
    let most = peak.filter(|&peak| peak > 0.0).map_or(1.0, |peak| 1.0 / f64::from(peak));
    let factor = wanted.min(most);
    if !factor.is_finite() || factor == 1.0 {
        return None;
    }
    let held = if factor < wanted { ", held back to avoid clipping" } else { "" };
    Some((factor, format!("ReplayGain {:+.1} dB ({name}{held})", 20.0 * factor.log10())))
}

pub fn scale(samples: &mut [f64], factor: f64) {
    samples.iter_mut().for_each(|sample| *sample *= factor);
}

/// A file's channels laid onto the device's.
#[derive(Clone, Debug, PartialEq)]
pub struct ChannelMap {
    /// One row for each output channel, with a factor for each input channel.
    rows: Vec<Vec<f64>>,
    pub description: String,
}

impl ChannelMap {
    /// None when there is nothing to do.
    pub fn new(from: usize, to: usize) -> Option<Self> {
        if from == to {
            return None;
        }
        let mut rows = vec![vec![0.0; from]; to];
        let description = if from == 1 {
            rows.iter_mut().take(2).for_each(|row| row[0] = 1.0);
            "Mono to both speakers".to_owned()
        } else if to > from {
            (0..from).for_each(|channel| rows[channel][channel] = 1.0);
            format!("{from} of the device's {to} channels")
        } else {
            let half = std::f64::consts::FRAC_1_SQRT_2;
            let last = to.min(2) - 1;
            // Front left and right, centre, bass, then pairs; or two pairs. The
            // bass channel is left out. 6.1 has a back centre before its pair.
            for channel in 0..from {
                match channel {
                    0 => rows[0][0] = 1.0,
                    1 => rows[last][1] = 1.0,
                    _ if (channel == 2 && from != 4) || (channel == 4 && from == 7) => {
                        rows[0][channel] = half;
                        rows[last][channel] = half;
                    }
                    3 if from > 5 => {}
                    _ => {
                        let right = channel % 2 == if matches!(from, 5 | 7) { 0 } else { 1 };
                        rows[if right { last } else { 0 }][channel] = half;
                    }
                }
            }
            // Loud enough in every channel at once would clip.
            let most = rows.iter().map(|row| row.iter().sum::<f64>()).fold(1.0, f64::max);
            rows.iter_mut().flatten().for_each(|factor| *factor /= most);
            format!("{from} channels mixed to {}", last + 1)
        };
        Some(Self { rows, description })
    }

    pub fn apply(&self, samples: &[f64]) -> Vec<f64> {
        let from = self.rows[0].len();
        samples
            .chunks_exact(from)
            .flat_map(|frame| {
                self.rows.iter().map(move |row| row.iter().zip(frame).map(|(factor, s)| factor * s).sum())
            })
            .collect()
    }
}

/// Sample rate conversion, for a device that cannot run at the file's rate. A
/// band-limited FFT method in 64-bit, so what it adds is far below hearing.
pub struct Resampler {
    inner: Fft<f64>,
    channels: usize,
    waiting: Vec<f64>,
    /// Frames the filter puts out before the first real one.
    lead: usize,
    /// Frames taken in and given out, which decide where the end is.
    taken: u64,
    given: u64,
    rates: (u32, u32),
}

impl Resampler {
    pub fn new(from: u32, to: u32, channels: usize) -> Result<Self> {
        let inner = Fft::new(from as usize, to as usize, 1024, channels, FixedSync::Input)
            .map_err(|e| anyhow!("cannot convert {from} Hz to {to} Hz: {e}"))?;
        let lead = inner.output_delay();
        Ok(Self { inner, channels, waiting: Vec::new(), lead, taken: 0, given: 0, rates: (from, to) })
    }

    pub fn describe(&self) -> String {
        format!("Converted from {} kHz to {} kHz", khz(self.rates.0), khz(self.rates.1))
    }

    pub fn reset(&mut self) {
        self.inner.reset();
        self.waiting.clear();
        self.lead = self.inner.output_delay();
        (self.taken, self.given) = (0, 0);
    }

    pub fn push(&mut self, samples: &[f64], out: &mut Vec<f64>) -> Result<()> {
        self.taken += (samples.len() / self.channels) as u64;
        self.waiting.extend_from_slice(samples);
        self.run(out, false)
    }

    /// The rest of what was pushed, still inside the filter.
    pub fn finish(&mut self, out: &mut Vec<f64>) -> Result<()> {
        let (from, to) = (u64::from(self.rates.0), u64::from(self.rates.1));
        let total = (self.taken * to).div_ceil(from);
        while self.given < total {
            let before = out.len();
            self.run(out, true)?;
            let extra = self.given.saturating_sub(total) as usize * self.channels;
            out.truncate((out.len() - extra).max(before));
        }
        self.reset();
        Ok(())
    }

    fn run(&mut self, out: &mut Vec<f64>, last: bool) -> Result<()> {
        loop {
            let need = self.inner.input_frames_next();
            let have = self.waiting.len() / self.channels;
            if have < need && !last {
                return Ok(());
            }
            if have < need {
                self.waiting.resize(need * self.channels, 0.0);
            }
            let room = self.inner.output_frames_max();
            let mut block = vec![0.0; room * self.channels];
            let input =
                InterleavedSlice::new(&self.waiting, self.channels, self.waiting.len() / self.channels)?;
            let mut output = InterleavedSlice::new_mut(&mut block, self.channels, room)?;
            let (read, written) = self
                .inner
                .process_into_buffer(&input, &mut output, None::<&Indexing>)
                .map_err(|e| anyhow!("cannot convert the sample rate: {e}"))?;
            self.waiting.drain(..read * self.channels);
            let skip = self.lead.min(written);
            self.lead -= skip;
            self.given += (written - skip) as u64;
            out.extend_from_slice(&block[skip * self.channels..written * self.channels]);
            if last && have < need {
                return Ok(());
            }
        }
    }
}

/// `44.1`, `96`.
pub fn khz(rate: u32) -> String {
    format!("{}", f64::from(rate) / 1000.0)
}

/// Samples as left-justified 32-bit integers with `bits` in use: rounded, and
/// with dither when the result is only 16 bits deep.
pub struct Quantiser {
    bits: u32,
    dither: bool,
    noise: u64,
}

impl Quantiser {
    pub fn new(bits: u32, exact: bool) -> Self {
        Self { bits, dither: bits <= 16 && !exact, noise: 0x9e37_79b9_7f4a_7c15 }
    }

    pub fn describe(&self) -> Option<String> {
        self.dither.then(|| format!("Reduced to {} bits with dither", self.bits))
    }

    pub fn run(&mut self, samples: &[f64], out: &mut Vec<i32>) {
        let steps = f64::from(1u32 << (self.bits - 1));
        let shift = 32 - self.bits;
        out.extend(samples.iter().map(|sample| {
            let noise = if self.dither { self.random() - self.random() } else { 0.0 };
            let value = (sample * steps + noise).round().clamp(-steps, steps - 1.0);
            (value as i32) << shift
        }));
    }

    /// 0 to 1: xorshift, which is plenty for noise.
    fn random(&mut self) -> f64 {
        self.noise ^= self.noise << 13;
        self.noise ^= self.noise >> 7;
        self.noise ^= self.noise << 17;
        (self.noise >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(track_gain: f32, track_peak: Option<f32>) -> ReplayGain {
        ReplayGain { track_gain: Some(track_gain), track_peak, album_gain: None, album_peak: None }
    }

    #[test]
    fn gain_never_clips() {
        assert_eq!(replay_gain(GainMode::Off, Some(&tags(-6.0, None))), None);
        assert_eq!(replay_gain(GainMode::Track, None), None);
        let (factor, _) = replay_gain(GainMode::Album, Some(&tags(-6.0, Some(1.0)))).unwrap();
        assert!((factor - 0.501).abs() < 0.001);
        let (factor, text) = replay_gain(GainMode::Track, Some(&tags(6.0, Some(0.8)))).unwrap();
        assert!((factor - 1.25).abs() < 1e-6);
        assert!(text.contains("held back"));
        assert_eq!(replay_gain(GainMode::Track, Some(&tags(6.0, None))), None);
    }

    #[test]
    fn integers_survive_exactly() {
        for bits in [16u32, 24, 32] {
            let unit = 1i64 << (bits - 1);
            let values: Vec<i64> = vec![-unit, -unit + 1, -1, 0, 1, 12345, unit - 2, unit - 1];
            let samples: Vec<f64> = values.iter().map(|&v| v as f64 / unit as f64).collect();
            let mut out = Vec::new();
            Quantiser::new(bits, true).run(&samples, &mut out);
            let back: Vec<i64> = out.iter().map(|&v| i64::from(v >> (32 - bits))).collect();
            assert_eq!(back, values, "{bits} bits");
        }
    }

    #[test]
    fn loud_samples_are_limited_rather_than_wrapped() {
        let mut out = Vec::new();
        Quantiser::new(32, false).run(&[1.5, -1.5], &mut out);
        assert_eq!(out, [i32::MAX, i32::MIN]);
    }

    #[test]
    fn channels() {
        assert_eq!(ChannelMap::new(2, 2), None);
        assert_eq!(ChannelMap::new(1, 2).unwrap().apply(&[0.5, 0.25]), [0.5, 0.5, 0.25, 0.25]);
        assert_eq!(ChannelMap::new(2, 4).unwrap().apply(&[0.5, 0.25]), [0.5, 0.25, 0.0, 0.0]);
        for from in 3..=8 {
            let out = ChannelMap::new(from, 2).unwrap().apply(&vec![1.0; from]);
            assert!(out.iter().all(|s| (s - 1.0).abs() < 1e-9), "{from} channels: {out:?}");
        }
    }

    #[test]
    fn resampling_keeps_the_tone_and_the_length() {
        for (from, to) in [(44_100u32, 48_000u32), (96_000, 48_000), (48_000, 44_100)] {
            let tone = |rate: u32, n: usize| {
                (n as f64 * 997.0 * std::f64::consts::TAU / f64::from(rate)).sin() * 0.5
            };
            let input: Vec<f64> = (0..from as usize).flat_map(|n| [tone(from, n), -tone(from, n)]).collect();
            let mut resampler = Resampler::new(from, to, 2).unwrap();
            let mut out = Vec::new();
            for part in input.chunks(2 * 777) {
                resampler.push(part, &mut out).unwrap();
            }
            resampler.finish(&mut out).unwrap();
            assert_eq!(out.len(), 2 * to as usize);
            // Away from the ends, where the filter has signal on both sides.
            let worst = (2000..to as usize - 2000)
                .map(|n| (out[2 * n] - tone(to, n)).abs().max((out[2 * n + 1] + tone(to, n)).abs()))
                .fold(0.0, f64::max);
            assert!(worst < 1e-5, "{from} to {to}: off by {worst}");
        }
    }
}
