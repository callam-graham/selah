//! The device: choosing the format that fits a file, and feeding it.
//!
//! Samples go to the device's own thread through a ring buffer that takes no
//! locks and no memory, so nothing the rest of the app does can make it wait.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, SampleFormat, StreamConfig, SupportedStreamConfigRange};
use rtrb::{Consumer, Producer, RingBuffer};
use selah_protocol::player::OutputDevice;

use crate::decode::Shape;

/// What the device is set to.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub device: String,
    /// Nothing between this program and the hardware.
    pub direct: bool,
    pub rate: u32,
    pub channels: usize,
    pub format: Format,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    I16,
    I24,
    I32,
    F32,
}

impl Format {
    /// Best first. 32-bit integers hold every sample there is; 32-bit floats
    /// hold up to 24 bits.
    const ALL: [Self; 4] = [Self::I32, Self::I24, Self::F32, Self::I16];

    pub fn name(self) -> &'static str {
        match self {
            Self::I16 => "i16",
            Self::I24 => "i24",
            Self::I32 => "i32",
            Self::F32 => "f32",
        }
    }

    /// The bits that reach the device, out of the 32 in the ring.
    pub fn bits(self) -> u32 {
        match self {
            Self::I16 => 16,
            Self::I24 | Self::F32 => 24,
            Self::I32 => 32,
        }
    }

    fn cpal(self) -> SampleFormat {
        match self {
            Self::I16 => SampleFormat::I16,
            Self::I24 => SampleFormat::I24,
            Self::I32 => SampleFormat::I32,
            Self::F32 => SampleFormat::F32,
        }
    }
}

/// What a device can do, without the parts of cpal a test cannot make.
#[derive(Clone, Copy, Debug)]
pub struct Ability {
    pub channels: usize,
    pub rates: (u32, u32),
    pub format: Format,
}

/// The setting that changes the samples least: the same rate before the same
/// channels before the depth.
pub fn choose(abilities: &[Ability], shape: Shape) -> Option<(u32, usize, Format)> {
    let can = |rate: u32| abilities.iter().any(|a| (a.rates.0..=a.rates.1).contains(&rate));
    let rate = if can(shape.rate) {
        shape.rate
    } else {
        // Up by a whole factor, then up to anything, then the highest there is.
        let whole = [2, 4, 8].map(|factor| shape.rate.saturating_mul(factor)).into_iter().find(|&r| can(r));
        let above = || abilities.iter().map(|a| a.rates.0).filter(|&r| r > shape.rate).min();
        let highest = || abilities.iter().map(|a| a.rates.1).max();
        whole.or_else(above).or_else(highest)?
    };
    let fits: Vec<_> = abilities.iter().filter(|a| (a.rates.0..=a.rates.1).contains(&rate)).collect();
    // More channels than the file has are left silent; fewer means mixing.
    let wanted = shape.channels.max(1);
    let channels = fits.iter().map(|a| a.channels).min_by_key(|&channels| match channels {
        c if c == wanted => (0, 0),
        // One channel of a stereo device would be one speaker.
        c if c > wanted => (1, c),
        c => (2, usize::MAX - c),
    })?;
    let format = Format::ALL
        .into_iter()
        .find(|&format| fits.iter().any(|a| a.channels == channels && a.format == format))?;
    Some((rate, channels, format))
}

/// What the engine and the device's thread tell each other.
pub struct Control {
    /// Samples go out. Cleared by the engine to pause.
    running: AtomicBool,
    /// Set by the device's thread when the ring ran dry, cleared by the engine
    /// when there is enough again.
    starved: AtomicBool,
    /// Frames given to the device.
    played: AtomicU64,
    volume: AtomicU32,
    /// Counts the times the engine asked for the ring to be emptied, and the
    /// last one that was.
    flush: AtomicU32,
    flushed: AtomicU32,
    /// 0 is none, 1 is [`Fault::Changed`], 2 is [`Fault::Broken`].
    fault: AtomicU32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Gone or changed; opening it again may work.
    Changed,
    Broken,
}

impl Control {
    fn new(volume: f32) -> Self {
        Self {
            running: AtomicBool::new(false),
            starved: AtomicBool::new(true),
            played: AtomicU64::new(0),
            volume: AtomicU32::new(volume.to_bits()),
            flush: AtomicU32::new(0),
            flushed: AtomicU32::new(0),
            fault: AtomicU32::new(0),
        }
    }

    pub fn set_running(&self, running: bool) {
        self.running.store(running, Ordering::Release);
    }

    pub fn starved(&self) -> bool {
        self.starved.load(Ordering::Acquire)
    }

    pub fn fed(&self) {
        self.starved.store(false, Ordering::Release);
    }

    pub fn played(&self) -> u64 {
        self.played.load(Ordering::Acquire)
    }

    pub fn set_volume(&self, volume: f32) {
        self.volume.store(volume.to_bits(), Ordering::Relaxed);
    }

    /// Ask for the ring to be emptied. Nothing may be written until it was.
    pub fn flush(&self) {
        self.starved.store(true, Ordering::Release);
        self.flush.fetch_add(1, Ordering::AcqRel);
    }

    pub fn flushed(&self) -> bool {
        self.flushed.load(Ordering::Acquire) == self.flush.load(Ordering::Acquire)
    }

    pub fn fault(&self) -> Option<Fault> {
        match self.fault.load(Ordering::Acquire) {
            0 => None,
            1 => Some(Fault::Changed),
            _ => Some(Fault::Broken),
        }
    }
}

/// The device thread's side of the ring.
pub struct Feed {
    samples: Consumer<i32>,
    control: Arc<Control>,
    channels: usize,
}

impl Feed {
    /// Fill what the device asks for, with silence where there is nothing.
    /// Runs on the device's thread: it must not wait, allocate or lock.
    pub fn fill(&mut self, out: &mut [i32]) {
        let control = &self.control;
        let flush = control.flush.load(Ordering::Acquire);
        if flush != control.flushed.load(Ordering::Relaxed) {
            let waiting = self.samples.slots();
            if let Ok(chunk) = self.samples.read_chunk(waiting) {
                chunk.commit_all();
            }
            control.flushed.store(flush, Ordering::Release);
        }
        if !control.running.load(Ordering::Acquire) || control.starved.load(Ordering::Acquire) {
            out.fill(0);
            return;
        }
        // Whole frames, so that a gap never swaps the channels.
        let ready = self.samples.slots().min(out.len()) / self.channels * self.channels;
        let (sound, silence) = out.split_at_mut(ready);
        let (done, _) = self.samples.pop_partial_slice(sound);
        let done = done.len();
        control.played.fetch_add((done / self.channels) as u64, Ordering::AcqRel);
        if !silence.is_empty() {
            silence.fill(0);
            control.starved.store(true, Ordering::Release);
        }
        let volume = f32::from_bits(control.volume.load(Ordering::Relaxed));
        if volume != 1.0 {
            let volume = f64::from(volume);
            sound.iter_mut().for_each(|s| *s = (f64::from(*s) * volume).round() as i32);
        }
    }
}

/// An open device.
pub struct Output {
    pub plan: Plan,
    pub shape: Shape,
    pub ring: Producer<i32>,
    pub control: Arc<Control>,
    /// Playing stops when it is dropped.
    _stream: Box<dyn std::any::Any>,
}

/// Seconds of sound in the ring, which is how long the network may stall.
const RING_SECONDS: usize = 6;

/// Where sound goes: a device, or a test.
pub trait Backend {
    fn plan(&mut self, device: Option<&str>, shape: Shape) -> Result<Plan>;
    fn start(&mut self, device: Option<&str>, plan: &Plan, feed: Feed) -> Result<Box<dyn std::any::Any>>;
}

pub fn open(backend: &mut dyn Backend, device: Option<&str>, shape: Shape, volume: f32) -> Result<Output> {
    let plan = backend.plan(device, shape)?;
    let (ring, samples) = RingBuffer::new(plan.rate as usize * plan.channels * RING_SECONDS);
    let control = Arc::new(Control::new(volume));
    let feed = Feed { samples, control: control.clone(), channels: plan.channels };
    let stream = backend.start(device, &plan, feed)?;
    tracing::info!(?plan, "opened the output");
    Ok(Output { plan, shape, ring, control, _stream: stream })
}

/// The system's audio devices.
#[derive(Default)]
pub struct System;

fn find(id: Option<&str>) -> Result<cpal::Device> {
    let host = cpal::default_host();
    let Some(id) = id else {
        return host.default_output_device().context("there is no audio output");
    };
    let mut devices = host.output_devices().context("cannot list the audio outputs")?;
    devices
        .find(|device| device.id().is_ok_and(|found| lasting_id(&found.to_string()) == id))
        .context("the chosen audio output is not connected")
}

/// ALSA numbers its cards in the order they turn up, so a USB device's number
/// is another one after a restart. Its name stays.
fn lasting_id(id: &str) -> String {
    let named = || {
        let (before, rest) = id.split_once("CARD=")?;
        let (card, after) = rest.split_once(',')?;
        let number: u32 = card.parse().ok()?;
        let name = std::fs::read_to_string(format!("/proc/asound/card{number}/id")).ok()?;
        Some(format!("{before}CARD={},{after}", name.trim()))
    };
    named().unwrap_or_else(|| id.to_owned())
}

/// ALSA's `hw:` devices are the hardware itself.
fn is_direct(id: &str) -> bool {
    id.strip_prefix("alsa:").is_some_and(|pcm| pcm.starts_with("hw:"))
}

fn name_of(device: &cpal::Device) -> String {
    device.description().map_or_else(|_| "Audio output".into(), |d| d.name().to_owned())
}

/// The outputs to choose from.
pub fn devices() -> Result<Vec<OutputDevice>> {
    let mut found = Vec::new();
    for device in cpal::default_host().output_devices().context("cannot list the audio outputs")? {
        let Ok(id) = device.id() else { continue };
        let id = lasting_id(&id.to_string());
        let direct = is_direct(&id);
        let mut name = name_of(&device);
        // ALSA lists every card a dozen times over. What matters is the sound
        // server, the hardware, and the hardware with conversions.
        if let Some(pcm) = id.strip_prefix("alsa:") {
            if pcm.starts_with("plughw:") {
                name += " (converting)";
            } else if !direct && !matches!(pcm, "default" | "pipewire" | "pulse") {
                continue;
            }
        }
        if !found.iter().any(|d: &OutputDevice| d.id == id) {
            found.push(OutputDevice { id, name, direct });
        }
    }
    Ok(found)
}

fn abilities(device: &cpal::Device) -> Result<Vec<Ability>> {
    let configs = device.supported_output_configs().map_err(|e| explain(&e))?;
    let ability = |config: SupportedStreamConfigRange| {
        let format = Format::ALL.into_iter().find(|f| f.cpal() == config.sample_format())?;
        let rates = (config.min_sample_rate(), config.max_sample_rate());
        Some(Ability { channels: config.channels().into(), rates, format })
    };
    Ok(configs.filter_map(ability).collect())
}

fn explain(error: &cpal::Error) -> anyhow::Error {
    match error.kind() {
        ErrorKind::DeviceBusy => anyhow!("another program is using the audio output"),
        ErrorKind::DeviceNotAvailable => anyhow!("the audio output is not connected"),
        _ => anyhow!("the audio output failed: {error}"),
    }
}

impl Backend for System {
    fn plan(&mut self, id: Option<&str>, shape: Shape) -> Result<Plan> {
        let device = find(id)?;
        let Some((rate, channels, format)) = choose(&abilities(&device)?, shape) else {
            bail!("the audio output takes no format this player has");
        };
        Ok(Plan { device: name_of(&device), direct: id.is_some_and(is_direct), rate, channels, format })
    }

    fn start(&mut self, id: Option<&str>, plan: &Plan, mut feed: Feed) -> Result<Box<dyn std::any::Any>> {
        let device = find(id)?;
        let config = StreamConfig {
            channels: plan.channels as u16,
            sample_rate: plan.rate,
            buffer_size: cpal::BufferSize::Default,
        };
        let control = feed.control.clone();
        let failed = move |error: cpal::Error| {
            let fault = match error.kind() {
                ErrorKind::Xrun | ErrorKind::RealtimeDenied => {
                    return tracing::debug!("audio output: {error}");
                }
                ErrorKind::DeviceChanged | ErrorKind::StreamInvalidated => 1,
                _ => 2,
            };
            tracing::warn!("audio output: {error}");
            control.fault.store(fault, Ordering::Release);
        };
        // Made here, so that the device's thread never asks for memory.
        let mut block = vec![0i32; 4096 / plan.channels * plan.channels];
        macro_rules! stream {
            ($sample:ty, $convert:expr) => {
                device.build_output_stream(
                    config,
                    move |out: &mut [$sample], _: &cpal::OutputCallbackInfo| {
                        for out in out.chunks_mut(block.len()) {
                            let block = &mut block[..out.len()];
                            feed.fill(block);
                            out.iter_mut().zip(block).for_each(|(to, from)| *to = $convert(*from));
                        }
                    },
                    failed,
                    None,
                )
            };
        }
        let stream = match plan.format {
            Format::I32 => stream!(i32, |s: i32| s),
            Format::I24 => stream!(cpal::I24, |s: i32| cpal::I24::new(s >> 8).unwrap_or_default()),
            Format::I16 => stream!(i16, |s: i32| (s >> 16) as i16),
            // Exact: 24 bits fit a float, and the factor is a power of two.
            Format::F32 => stream!(f32, |s: i32| s as f32 / 2_147_483_648.0),
        }
        .map_err(|e| explain(&e))?;
        stream.play().map_err(|e| explain(&e))?;
        Ok(Box::new(stream))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEREO: Shape = Shape { rate: 44_100, channels: 2 };

    fn ability(channels: usize, low: u32, high: u32, format: Format) -> Ability {
        Ability { channels, rates: (low, high), format }
    }

    #[test]
    fn prefers_the_rate_of_the_file() {
        let dac = [44_100, 48_000, 96_000].map(|r| ability(2, r, r, Format::I32));
        assert_eq!(choose(&dac, STEREO), Some((44_100, 2, Format::I32)));
        let fast = Shape { rate: 192_000, channels: 2 };
        assert_eq!(choose(&dac, fast), Some((96_000, 2, Format::I32)));
        let fixed = [48_000, 88_200].map(|r| ability(2, r, r, Format::I16));
        assert_eq!(choose(&fixed, STEREO), Some((88_200, 2, Format::I16)));
        assert_eq!(choose(&fixed[..1], STEREO), Some((48_000, 2, Format::I16)));
        assert_eq!(choose(&[], STEREO), None);
    }

    #[test]
    fn prefers_the_channels_then_the_depth() {
        let many = [
            ability(1, 8_000, 192_000, Format::I32),
            ability(2, 8_000, 192_000, Format::I16),
            ability(2, 8_000, 192_000, Format::I24),
            ability(8, 8_000, 192_000, Format::I32),
        ];
        assert_eq!(choose(&many, STEREO), Some((44_100, 2, Format::I24)));
        let surround = Shape { rate: 48_000, channels: 6 };
        assert_eq!(choose(&many, surround), Some((48_000, 8, Format::I32)));
        assert_eq!(choose(&many[..3], surround), Some((48_000, 2, Format::I24)));
    }

    #[test]
    fn feed_pauses_flushes_and_keeps_frames_whole() {
        let (mut ring, samples) = RingBuffer::new(64);
        let control = Arc::new(Control::new(1.0));
        let mut feed = Feed { samples, control: control.clone(), channels: 2 };
        let mut out = [9; 4];
        let _ = ring.push_partial_slice(&[1, 2, 3, 4, 5, 6, 7]);
        feed.fill(&mut out);
        assert_eq!(out, [0; 4], "paused");
        control.set_running(true);
        control.fed();
        feed.fill(&mut out);
        assert_eq!(out, [1, 2, 3, 4]);
        feed.fill(&mut out);
        assert_eq!(out, [5, 6, 0, 0], "half a frame waits");
        assert!(control.starved());
        assert_eq!(control.played(), 3);
        control.flush();
        assert!(!control.flushed());
        feed.fill(&mut out);
        assert!(control.flushed());
        assert_eq!(control.played(), 3, "what was thrown away was not played");
        let _ = ring.push_partial_slice(&[100, -100]);
        control.set_volume(0.5);
        control.fed();
        feed.fill(&mut out[..2]);
        assert_eq!(out[..2], [50, -50]);
    }
}
