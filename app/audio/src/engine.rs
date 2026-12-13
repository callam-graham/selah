//! The queue, on a thread of its own.
//!
//! It decodes ahead into the ring the device empties. A track that follows
//! another of the same rate and channels goes straight in behind it, which is
//! what makes playback gapless. One that differs waits for the ring to run out,
//! since the device has to be set again.

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use selah_protocol::AudioStream;
use selah_protocol::player::{AudioSettings, PlayerState, QueueTrack, SignalPath};
use symphonia::core::io::MediaSource;

use crate::decode::Decoder;
use crate::output::{self, Backend, Control, Fault, Output, Plan};
use crate::process::{ChannelMap, Quantiser, Resampler, replay_gain, scale};
use crate::source::{self, HttpSource};

/// How long the device's own buffer may still be sounding once the ring is empty.
const TAIL: Duration = Duration::from_millis(400);
/// A paused player lets go of the device after this, so others can have it.
const HOLD_WHILE_PAUSED: Duration = Duration::from_secs(10);
const TICK: Duration = Duration::from_millis(20);

/// Opens a track's file.
pub type Opener = Box<dyn FnMut(&QueueTrack) -> Result<Box<dyn MediaSource>> + Send>;

enum Command {
    Play { queue: Vec<QueueTrack>, index: usize, position_ms: u64 },
    SetPlaying(bool),
    SkipTo(usize),
    Seek(u64),
    Stop,
    Settings(AudioSettings),
}

/// A stretch of the output that came from one track.
#[derive(Clone)]
struct Segment {
    index: usize,
    /// The frame of the output it starts at, and the place in the track that is.
    start: u64,
    position_ms: u64,
    duration_ms: Option<u64>,
    source: AudioStream,
    processing: Vec<String>,
    /// Nothing between the file and the ring changed a sample.
    exact: bool,
}

/// What [`Engine::state`] is worked out from.
#[derive(Default)]
struct Shared {
    playing: bool,
    ended: bool,
    error: Option<String>,
    /// Where playback is when nothing is sounding.
    resting: Option<(usize, u64, Option<u64>)>,
    segments: VecDeque<Segment>,
    /// See [`PlayerState::finished`].
    finished: Vec<usize>,
    /// Commands that were sent and not obeyed yet.
    waiting: usize,
    output: Option<(Arc<Control>, Plan)>,
    settings: AudioSettings,
}

impl Shared {
    /// The segment being heard, and the position in its track.
    fn heard(&self) -> Option<(&Segment, u64)> {
        let (control, plan) = self.output.as_ref()?;
        let played = control.played();
        let segment = self.segments.iter().rev().find(|s| s.start <= played).or(self.segments.front())?;
        let since = played.saturating_sub(segment.start) * 1000 / u64::from(plan.rate);
        let position = segment.position_ms + since;
        Some((segment, segment.duration_ms.map_or(position, |duration| position.min(duration))))
    }

    /// Drop the segments before the one being heard. A segment follows another
    /// only where a track follows the one before it, so those have finished.
    fn settle(&mut self) {
        let Some((control, _)) = &self.output else { return };
        let played = control.played();
        while self.segments.get(1).is_some_and(|second| second.start <= played) {
            if let Some(done) = self.segments.pop_front() {
                self.finish(done.index);
            }
            if let Some(index) = self.segments.front().map(|s| s.index) {
                self.unfinish(index);
            }
        }
    }

    fn finish(&mut self, index: usize) {
        self.unfinish(index);
        self.finished.push(index);
    }

    fn unfinish(&mut self, index: usize) {
        self.finished.retain(|&i| i != index);
    }

    fn state(&mut self) -> PlayerState {
        self.settle();
        let mut state = PlayerState {
            playing: self.playing,
            ended: self.ended,
            finished: self.finished.clone(),
            busy: self.waiting > 0,
            error: self.error.clone(),
            ..PlayerState::default()
        };
        if let Some((segment, position_ms)) = self.heard() {
            state.index = Some(segment.index);
            state.position_ms = position_ms;
            state.duration_ms = segment.duration_ms;
            state.signal_path = self.output.as_ref().map(|(_, plan)| self.signal_path(segment, plan));
        } else if let Some((index, position_ms, duration_ms)) = self.resting {
            state.index = Some(index);
            state.position_ms = position_ms;
            state.duration_ms = duration_ms;
        }
        state
    }

    fn signal_path(&self, segment: &Segment, plan: &Plan) -> SignalPath {
        let mut processing = segment.processing.clone();
        let volume = self.settings.volume;
        if volume != 1.0 {
            processing.push(format!("Volume at {:.0} %", volume * 100.0));
        }
        if !plan.direct {
            processing.push("The system may mix or convert it".into());
        }
        SignalPath {
            source: segment.source.clone(),
            device: plan.device.clone(),
            sample_rate: plan.rate,
            sample_format: plan.format.name().into(),
            bit_perfect: segment.exact && processing.is_empty(),
            processing,
        }
    }
}

/// The player. It stops when dropped.
pub struct Engine {
    commands: Sender<Command>,
    shared: Arc<Mutex<Shared>>,
}

impl Engine {
    /// A player for files on a selah server, on the system's audio devices.
    pub fn new(settings: AudioSettings) -> Result<Self> {
        let client = source::client()?;
        let open = move |track: &QueueTrack| -> Result<Box<dyn MediaSource>> {
            Ok(Box::new(HttpSource::open(&client, &track.url)?))
        };
        Self::with(settings, Box::new(open), || Box::new(output::System))
    }

    /// A player that opens files and devices some other way.
    pub fn with(
        settings: AudioSettings,
        open: Opener,
        backend: impl FnOnce() -> Box<dyn Backend> + Send + 'static,
    ) -> Result<Self> {
        let (commands, receiver) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Shared { settings: tidy(settings), ..Shared::default() }));
        let for_worker = shared.clone();
        std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || Worker::new(for_worker, open, backend()).run(&receiver))
            .context("cannot start the audio thread")?;
        Ok(Self { commands, shared })
    }

    pub fn play(&self, queue: Vec<QueueTrack>, index: usize, position_ms: u64) {
        self.send(Command::Play { queue, index, position_ms });
    }

    pub fn set_playing(&self, playing: bool) {
        self.send(Command::SetPlaying(playing));
    }

    pub fn skip_to(&self, index: usize) {
        self.send(Command::SkipTo(index));
    }

    pub fn seek(&self, position_ms: u64) {
        self.send(Command::Seek(position_ms));
    }

    pub fn stop(&self) {
        self.send(Command::Stop);
    }

    pub fn set_settings(&self, settings: AudioSettings) {
        self.send(Command::Settings(tidy(settings)));
    }

    pub fn settings(&self) -> AudioSettings {
        lock(&self.shared).settings.clone()
    }

    pub fn state(&self) -> PlayerState {
        lock(&self.shared).state()
    }

    fn send(&self, command: Command) {
        // Counted first, so that nobody sees the state from before without being told.
        lock(&self.shared).waiting += 1;
        if self.commands.send(command).is_err() {
            let mut shared = lock(&self.shared);
            shared.waiting = 0;
            shared.error = Some("the audio engine has stopped".into());
        }
    }
}

fn tidy(mut settings: AudioSettings) -> AudioSettings {
    settings.volume = if settings.volume.is_finite() { settings.volume.clamp(0.0, 1.0) } else { 1.0 };
    settings
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

/// A track being decoded, and what is done to it on the way.
struct Track {
    index: usize,
    decoder: Decoder,
    gain: Option<(f64, String)>,
}

/// The steps that depend on the device as well as the file. They outlive a
/// track, so that one runs into the next without a seam.
struct Chain {
    channels: Option<ChannelMap>,
    resampler: Option<Resampler>,
}

struct Worker {
    shared: Arc<Mutex<Shared>>,
    open: Opener,
    backend: Box<dyn Backend>,
    queue: Vec<QueueTrack>,
    playing: bool,
    /// The track being decoded; none once the last one is.
    track: Option<Track>,
    quantiser: Quantiser,
    output: Option<(Output, Chain)>,
    /// Samples for the ring, and how many of them are in it.
    block: Vec<i32>,
    sent: usize,
    /// Frames sent to the output since it was opened, counted as it counts.
    written: u64,
    /// What happens once the ring has run out.
    next: Next,
    silent_since: Option<Instant>,
    paused_since: Option<Instant>,
}

enum Next {
    /// There is more to decode.
    Decode,
    /// The next track needs the device set differently.
    Reopen(Box<Track>),
    End,
    /// The next track could not be opened, or this one could not be read on.
    Fail(usize, u64, String),
}

impl Worker {
    fn new(shared: Arc<Mutex<Shared>>, open: Opener, backend: Box<dyn Backend>) -> Self {
        Self {
            shared,
            open,
            backend,
            queue: Vec::new(),
            playing: false,
            track: None,
            quantiser: Quantiser::new(32, true),
            output: None,
            block: Vec::new(),
            sent: 0,
            written: 0,
            next: Next::End,
            silent_since: None,
            paused_since: None,
        }
    }

    fn run(mut self, commands: &Receiver<Command>) {
        loop {
            let busy = self.step();
            let command = if busy {
                match commands.try_recv() {
                    Ok(command) => command,
                    Err(TryRecvError::Empty) => continue,
                    Err(TryRecvError::Disconnected) => return,
                }
            } else {
                // With no device open nothing can happen but a command.
                let wait = if self.output.is_some() { TICK } else { Duration::from_secs(3600) };
                match commands.recv_timeout(wait) {
                    Ok(command) => command,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            };
            self.obey(command);
            let mut shared = lock(&self.shared);
            shared.waiting = shared.waiting.saturating_sub(1);
        }
    }

    fn obey(&mut self, command: Command) {
        match command {
            Command::Play { queue, index, position_ms } => {
                self.track = None;
                self.queue = queue;
                self.playing = true;
                {
                    let mut shared = lock(&self.shared);
                    shared.segments.clear();
                    shared.finished.clear();
                }
                self.start(index, position_ms);
            }
            Command::SetPlaying(playing) => self.set_playing(playing),
            Command::SkipTo(index) => {
                self.playing = true;
                self.start(index, 0);
            }
            Command::Seek(position_ms) => {
                if let Some((index, _)) = self.position() {
                    self.start(index, position_ms);
                }
            }
            Command::Stop => {
                self.close();
                self.track = None;
                self.queue.clear();
                self.playing = false;
                let mut shared = lock(&self.shared);
                *shared = Shared {
                    settings: shared.settings.clone(),
                    waiting: shared.waiting,
                    ..Shared::default()
                };
            }
            Command::Settings(settings) => self.settings(settings),
        }
    }

    fn set_playing(&mut self, playing: bool) {
        let was = std::mem::replace(&mut self.playing, playing);
        lock(&self.shared).playing = playing;
        if let Some((output, _)) = &self.output {
            output.control.set_running(playing);
            self.paused_since = (!playing).then(Instant::now);
        } else if playing && !was {
            // The device was let go, or the queue had ended.
            let ended = lock(&self.shared).ended;
            if let Some((index, position)) = self.position() {
                self.start(if ended { 0 } else { index }, if ended { 0 } else { position });
            } else {
                self.playing = false;
                lock(&self.shared).playing = false;
            }
        }
    }

    fn settings(&mut self, settings: AudioSettings) {
        let old = std::mem::replace(&mut lock(&self.shared).settings, settings.clone());
        if let Some((output, _)) = &self.output {
            output.control.set_volume(settings.volume);
        }
        let device = old.device != settings.device;
        if !device && old.gain_mode == settings.gain_mode {
            return;
        }
        // What is in the ring was made for the old settings.
        self.track = None;
        if self.output.is_some() {
            let position = self.position();
            if device {
                self.close();
            }
            if let Some((index, position_ms)) = position {
                self.start(index, position_ms);
            }
        }
    }

    /// Where playback is: the index and the milliseconds into it.
    fn position(&self) -> Option<(usize, u64)> {
        let shared = lock(&self.shared);
        let heard = shared.heard().map(|(segment, position)| (segment.index, position));
        heard.or(shared.resting.map(|(index, position, _)| (index, position)))
    }

    /// Let go of the device, remembering where playback was.
    fn close(&mut self) {
        let mut shared = lock(&self.shared);
        shared.settle();
        let resting = shared.heard().map(|(s, position)| (s.index, position, s.duration_ms));
        shared.resting = resting.or(shared.resting);
        shared.output = None;
        shared.segments.clear();
        drop(shared);
        self.output = None;
        self.block.clear();
        self.sent = 0;
        self.silent_since = None;
        self.paused_since = None;
    }

    fn fail(&mut self, index: usize, position_ms: u64, error: String) {
        tracing::warn!("{error}");
        self.close();
        self.track = None;
        self.next = Next::End;
        self.playing = false;
        let mut shared = lock(&self.shared);
        shared.resting = Some((index, position_ms, self.queue.get(index).and_then(|t| t.duration_ms)));
        shared.error = Some(error);
        shared.playing = false;
    }

    /// Play from a place in the queue, now.
    fn start(&mut self, index: usize, position_ms: u64) {
        {
            let mut shared = lock(&self.shared);
            shared.playing = self.playing;
            shared.ended = false;
            shared.error = None;
            // So the interface moves at once, before anything is fetched.
            shared.settle();
            shared.segments.clear();
            shared.unfinish(index);
            let duration = self.queue.get(index).and_then(|track| track.duration_ms);
            shared.resting = Some((index, position_ms, duration));
        }
        // Quiet now, rather than when the new place has been found.
        if let Some((output, _)) = &self.output {
            output.control.flush();
        }
        if let Err(error) = self.try_start(index, position_ms) {
            self.fail(index, position_ms, format!("{error:#}"));
        }
    }

    fn try_start(&mut self, index: usize, position_ms: u64) -> Result<()> {
        let (mut track, fresh) = match self.track.take() {
            Some(track) if track.index == index => (track, false),
            _ => (self.open_track(index)?, true),
        };
        if position_ms > 0 || !fresh {
            track.decoder.seek(position_ms)?;
        }

        let waited = Instant::now();
        while let Some((output, chain)) = &mut self.output {
            if output.shape != track.decoder.shape
                || output.control.fault().is_some()
                || waited.elapsed() > Duration::from_millis(500)
            {
                self.close();
            } else if output.control.flushed() {
                self.written = output.control.played();
                if let Some(resampler) = &mut chain.resampler {
                    resampler.reset();
                }
                break;
            } else {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        self.block.clear();
        self.sent = 0;
        self.begin(track, position_ms)
    }

    fn open_track(&mut self, index: usize) -> Result<Track> {
        let track = self.queue.get(index).context("there is no such track in the queue")?;
        let source = (self.open)(track).with_context(|| format!("cannot play {}", track.title))?;
        let decoder = Decoder::open(source, None).with_context(|| format!("cannot play {}", track.title))?;
        let gain = replay_gain(lock(&self.shared).settings.gain_mode, track.replay_gain.as_ref());
        Ok(Track { index, decoder, gain })
    }

    /// Decode a track from here on, opening the device if it is not.
    fn begin(&mut self, track: Track, position_ms: u64) -> Result<()> {
        let shape = track.decoder.shape;
        if self.output.is_none() {
            let settings = lock(&self.shared).settings.clone();
            let output =
                output::open(self.backend.as_mut(), settings.device.as_deref(), shape, settings.volume)?;
            let plan = &output.plan;
            let resampler = (plan.rate != shape.rate)
                .then(|| Resampler::new(shape.rate, plan.rate, plan.channels))
                .transpose()?;
            let chain = Chain { channels: ChannelMap::new(shape.channels, plan.channels), resampler };
            output.control.set_running(self.playing);
            self.paused_since = (!self.playing).then(Instant::now);
            self.written = 0;
            self.output = Some((output, chain));
        }
        let Some((output, chain)) = &self.output else { return Ok(()) };

        let untouched = track.gain.is_none() && chain.channels.is_none() && chain.resampler.is_none();
        let bits = output.plan.format.bits();
        let exact = untouched && track.decoder.integer_bits.is_some_and(|needed| needed <= bits);
        self.quantiser = Quantiser::new(bits, exact);
        let mut processing: Vec<String> = Vec::new();
        processing.extend(track.gain.as_ref().map(|(_, text)| text.clone()));
        processing.extend(chain.channels.as_ref().map(|map| map.description.clone()));
        processing.extend(chain.resampler.as_ref().map(Resampler::describe));
        processing.extend(self.quantiser.describe());

        let segment = Segment {
            index: track.index,
            start: self.written + (self.block.len() / output.plan.channels) as u64,
            position_ms,
            duration_ms: track.decoder.duration_ms.or(self.queue[track.index].duration_ms),
            source: track.decoder.stream.clone(),
            processing,
            exact,
        };
        let mut shared = lock(&self.shared);
        if shared.segments.is_empty() {
            shared.unfinish(segment.index);
        }
        shared.segments.push_back(segment);
        shared.output = Some((output.control.clone(), output.plan.clone()));
        shared.settle();
        drop(shared);
        self.track = Some(track);
        self.next = Next::Decode;
        self.silent_since = None;
        Ok(())
    }

    /// Do a little work. False when there is none to do for now.
    fn step(&mut self) -> bool {
        let Some((output, _)) = &mut self.output else { return false };
        if let Some(fault) = output.control.fault() {
            self.recover(fault);
            return true;
        }
        if self.paused_since.is_some_and(|since| since.elapsed() > HOLD_WHILE_PAUSED) {
            self.close();
            return false;
        }

        if self.sent < self.block.len() {
            let (done, _) = output.ring.push_partial_slice(&self.block[self.sent..]);
            let done = done.len();
            self.sent += done;
            self.written += (done / output.plan.channels) as u64;
            if self.sent == self.block.len() {
                self.block.clear();
                self.sent = 0;
            }
            self.feed(false);
            return done > 0;
        }
        if matches!(self.next, Next::Decode) {
            if let Err(error) = self.decode() {
                let index = self.track.take().map_or(0, |track| track.index);
                let at = self.position().filter(|&(i, _)| i == index).map_or(0, |(_, ms)| ms);
                self.next = Next::Fail(index, at, format!("{error:#}"));
            }
            return true;
        }
        self.feed(true);
        self.drain()
    }

    /// Let the device start, or start again, once there is enough to go on with.
    fn feed(&self, all: bool) {
        let Some((output, _)) = &self.output else { return };
        if !output.control.starved() {
            return;
        }
        let waiting = output.ring.buffer().capacity() - output.ring.slots();
        let half_a_second = output.plan.rate as usize * output.plan.channels / 2;
        if waiting >= half_a_second || (all && waiting > 0) {
            output.control.fed();
        }
    }

    /// Decode the next block, and go on to the next track at the end of one.
    fn decode(&mut self) -> Result<()> {
        let (Some(track), Some((_, chain))) = (&mut self.track, &mut self.output) else {
            self.next = Next::End;
            return Ok(());
        };
        let mut samples = Vec::new();
        if track.decoder.next(&mut samples)? {
            if let Some((factor, _)) = &track.gain {
                scale(&mut samples, *factor);
            }
            if let Some(map) = &chain.channels {
                samples = map.apply(&samples);
            }
            if let Some(resampler) = &mut chain.resampler {
                let mut converted = Vec::new();
                resampler.push(&samples, &mut converted)?;
                samples = converted;
            }
            self.quantiser.run(&samples, &mut self.block);
            return Ok(());
        }

        let shape = track.decoder.shape;
        let index = track.index + 1;
        self.track = None;
        if index >= self.queue.len() {
            self.next = Next::End;
        } else {
            match self.open_track(index) {
                Ok(next) if next.decoder.shape == shape => return self.begin(next, 0),
                Ok(next) => self.next = Next::Reopen(Box::new(next)),
                Err(error) => self.next = Next::Fail(index, 0, format!("{error:#}")),
            }
        }
        // Nothing follows directly, so what the filter holds is due.
        if let Some((_, Chain { resampler: Some(resampler), .. })) = &mut self.output {
            let mut rest = Vec::new();
            resampler.finish(&mut rest)?;
            self.quantiser.run(&rest, &mut self.block);
        }
        Ok(())
    }

    /// Wait for the ring to run out, then do what comes next.
    fn drain(&mut self) -> bool {
        let Some((output, _)) = &self.output else { return false };
        if output.control.played() < self.written || !self.playing {
            return false;
        }
        let since = *self.silent_since.get_or_insert_with(Instant::now);
        if since.elapsed() < TAIL {
            return false;
        }
        {
            // A track that could not be read on has not finished; the one before
            // a track that could not be opened has.
            let mut shared = lock(&self.shared);
            shared.settle();
            let last = shared.segments.front().map(|s| s.index);
            let finished = match &self.next {
                Next::Decode => None,
                Next::Fail(failed, ..) => last.filter(|index| index != failed),
                Next::Reopen(_) | Next::End => last,
            };
            if let Some(index) = finished {
                shared.finish(index);
            }
        }
        match std::mem::replace(&mut self.next, Next::End) {
            Next::Decode => self.next = Next::Decode,
            Next::Reopen(track) => {
                self.close();
                let index = track.index;
                if let Err(error) = self.begin(*track, 0) {
                    self.fail(index, 0, format!("{error:#}"));
                }
            }
            Next::End => {
                self.close();
                self.playing = false;
                let mut shared = lock(&self.shared);
                shared.playing = false;
                shared.ended = true;
            }
            Next::Fail(index, position_ms, error) => self.fail(index, position_ms, error),
        }
        true
    }

    /// The device went away or changed under us.
    fn recover(&mut self, fault: Fault) {
        let position = self.position();
        self.close();
        self.track = None;
        let Some((index, position_ms)) = position else { return };
        match fault {
            Fault::Changed => self.start(index, position_ms),
            // Headphones pulled out should not move the sound to the speakers.
            Fault::Broken => self.fail(index, position_ms, "the audio output stopped".into()),
        }
    }
}
