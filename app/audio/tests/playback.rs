//! What comes out of the engine, compared with what went into the files.

use std::collections::HashMap;
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use selah_audio::Engine;
use selah_audio::decode::{Decoder, Shape};
use selah_audio::output::{Ability, Backend, Feed, Format, Plan, choose};
use selah_audio::source::{HttpSource, client};
use selah_protocol::ReplayGain;
use selah_protocol::player::{AudioSettings, GainMode, PlayerState, QueueTrack};

macro_rules! file {
    ($name:literal) => {
        include_bytes!(concat!("files/", $name)).as_slice()
    };
}

/// Noise that uses every bit, interleaved, left-justified. See files/make.sh.
fn noise(samples: usize, bits: u32) -> Vec<i32> {
    (1..=samples as u32)
        .map(|n| ((n.wrapping_mul(2_654_435_761) >> (32 - bits)) << (32 - bits)) as i32)
        .collect()
}

fn wav(samples: &[i32], bits: u32, rate: u32, channels: u16) -> Vec<u8> {
    let bytes = bits / 8;
    let mut data = Vec::new();
    for sample in samples {
        data.extend_from_slice(&(sample >> (32 - bits)).to_le_bytes()[..bytes as usize]);
    }
    let mut out = b"RIFF".to_vec();
    out.extend((36 + data.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(channels.to_le_bytes());
    out.extend(rate.to_le_bytes());
    out.extend((rate * u32::from(channels) * bytes).to_le_bytes());
    out.extend((channels * bytes as u16).to_le_bytes());
    out.extend((bits as u16).to_le_bytes());
    out.extend(b"data");
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

fn open(data: &[u8]) -> Decoder {
    Decoder::open(Box::new(Cursor::new(data.to_vec())), None).unwrap()
}

fn rest(decoder: &mut Decoder) -> Vec<f64> {
    let mut out = Vec::new();
    while decoder.next(&mut out).unwrap() {}
    out
}

fn integers(samples: &[f64]) -> Vec<i32> {
    samples.iter().map(|s| (s * 2_147_483_648.0) as i32).collect()
}

#[test]
fn lossless_files_decode_to_the_bits_that_were_encoded() {
    for (name, data, bits, rate) in [
        ("flac 16", file!("noise-16-44.flac").to_vec(), 16, 44_100),
        ("flac 24", file!("noise-24-96.flac").to_vec(), 24, 96_000),
        ("alac 24", file!("noise-24-96.m4a").to_vec(), 24, 96_000),
        ("wav 32", wav(&noise(40_000, 32), 32, 192_000, 2), 32, 192_000),
    ] {
        let mut decoder = open(&data);
        assert_eq!(decoder.shape, Shape { rate, channels: 2 }, "{name}");
        assert_eq!(decoder.integer_bits, Some(bits), "{name}");
        assert!(decoder.stream.lossless, "{name}");
        assert!(integers(&rest(&mut decoder)) == noise(40_000, bits), "{name}: the samples differ");
        // And from the middle and near the end, to the sample.
        for milliseconds in [25, 100, 205, 0] {
            if milliseconds * rate / 1000 >= 20_000 {
                continue;
            }
            let mut decoder = open(&data);
            decoder.seek(milliseconds.into()).expect(name);
            let seeked = integers(&rest(&mut decoder));
            let all = noise(40_000, bits);
            let skipped = (milliseconds * rate / 1000 * 2) as usize;
            // 44.1 kHz has no whole number of frames in 25 ms.
            assert!((0..=1).any(|f| seeked == all[skipped + 2 * f..]), "{name}: missed {milliseconds} ms");
        }
    }
}

/// Where a tone of half amplitude stops, in milliseconds.
fn tone_end(samples: &[f64], shape: Shape) -> f64 {
    let last = samples.iter().rposition(|s| s.abs() > 0.1).unwrap();
    (last / shape.channels) as f64 * 1000.0 / f64::from(shape.rate)
}

#[test]
fn lossy_files_keep_time_and_seek() {
    for (name, data) in [
        ("opus", file!("tone.opus")),
        ("mp3", file!("tone.mp3")),
        ("vorbis", file!("tone.ogg")),
        ("aac", file!("tone.m4a")),
    ] {
        let mut decoder = open(data);
        assert_eq!(decoder.stream.codec, name);
        assert_eq!((decoder.integer_bits, decoder.stream.lossless), (None, false), "{name}");
        let all = rest(&mut decoder);
        let tone = &all[9600..48_000];
        let level = (tone.iter().map(|s| s * s).sum::<f64>() / tone.len() as f64).sqrt();
        assert!((level - 0.3535).abs() < 0.02, "{name}: a tone at 0.354 came out at {level}");
        // AAC in MP4 keeps the encoder's delay, which symphonia does not trim.
        let slack = if name == "aac" { 50.0 } else { 3.0 };
        let end = tone_end(&all, decoder.shape);
        assert!((end - 1000.0).abs() < slack, "{name}: the tone ends at {end} ms");
        let length = all.len() as f64 / 96.0;
        assert!((length - 2000.0).abs() < slack, "{name}: {length} ms long");

        let mut decoder = open(data);
        decoder.seek(700).unwrap();
        let end = tone_end(&rest(&mut decoder), decoder.shape);
        assert!((end - 300.0).abs() < slack, "{name}: the tone ends {end} ms after a seek to 700");
    }
}

/// Each opening of the device, and what it was given.
type Heard = Arc<Mutex<Vec<(Plan, Vec<i32>)>>>;

/// A device that writes down what it is given, as fast as it can take it.
struct Recorder {
    abilities: Vec<Ability>,
    direct: bool,
    heard: Heard,
}

struct Running(Arc<AtomicBool>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Backend for Recorder {
    fn plan(&mut self, _: Option<&str>, shape: Shape) -> Result<Plan> {
        let (rate, channels, format) = choose(&self.abilities, shape).context("unsupported")?;
        Ok(Plan { device: "Recorder".into(), direct: self.direct, rate, channels, format })
    }

    fn start(&mut self, _: Option<&str>, plan: &Plan, mut feed: Feed) -> Result<Box<dyn std::any::Any>> {
        let running = Arc::new(AtomicBool::new(true));
        let (keep, heard, channels) = (running.clone(), self.heard.clone(), plan.channels);
        heard.lock().unwrap().push((plan.clone(), Vec::new()));
        std::thread::spawn(move || {
            let mut block = vec![0; 441 * channels];
            while keep.load(Ordering::Acquire) {
                feed.fill(&mut block);
                heard.lock().unwrap().last_mut().unwrap().1.extend_from_slice(&block);
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        Ok(Box::new(Running(running)))
    }
}

struct Rig {
    engine: Engine,
    heard: Heard,
}

fn all_rates() -> Vec<Ability> {
    vec![Ability { channels: 2, rates: (8_000, 384_000), format: Format::I32 }]
}

impl Rig {
    fn new(
        files: Vec<(&str, Vec<u8>)>,
        abilities: Vec<Ability>,
        settings: AudioSettings,
    ) -> (Self, Vec<QueueTrack>) {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let queue = files.iter().map(|(name, _)| track(name)).collect();
        let files: HashMap<String, Vec<u8>> =
            files.into_iter().map(|(n, data)| (n.to_owned(), data)).collect();
        let recorder = Recorder { abilities, direct: true, heard: heard.clone() };
        let engine = Engine::with(
            settings,
            Box::new(move |track| {
                Ok(Box::new(Cursor::new(files.get(&track.url).context("no such file")?.clone())))
            }),
            move || Box::new(recorder),
        )
        .unwrap();
        (Self { engine, heard }, queue)
    }

    fn until(&self, what: &str, done: impl Fn(&PlayerState) -> bool) -> PlayerState {
        let started = Instant::now();
        loop {
            let state = self.engine.state();
            if done(&state) {
                return state;
            }
            assert!(started.elapsed() < Duration::from_secs(15), "waited for {what}: {state:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// What each opening of the device was given, without the silence around it.
    fn heard(&self) -> Vec<(Plan, Vec<i32>)> {
        let mut heard = self.heard.lock().unwrap().clone();
        for (_, samples) in &mut heard {
            let start = samples.iter().position(|&s| s != 0).unwrap_or(samples.len()) / 2 * 2;
            let end = samples.iter().rposition(|&s| s != 0).map_or(start, |end| end + 1);
            *samples = samples[start..end].to_vec();
        }
        heard
    }
}

fn track(name: &str) -> QueueTrack {
    QueueTrack {
        id: name.into(),
        url: name.into(),
        title: name.into(),
        artist: None,
        artwork_url: None,
        duration_ms: None,
        replay_gain: None,
    }
}

#[test]
fn an_album_plays_without_a_gap_and_bit_for_bit() {
    let whole = noise(300_000, 24);
    let parts = [&whole[..100_002], &whole[100_002..200_000], &whole[200_000..]];
    let files = ["a", "b", "c"].into_iter().zip(parts.map(|p| wav(p, 24, 96_000, 2))).collect();
    let (rig, queue) = Rig::new(files, all_rates(), AudioSettings::default());
    rig.engine.play(queue, 0, 0);
    let state = rig.until("the second track", |s| s.index == Some(1));
    let path = state.signal_path.unwrap();
    assert!(path.bit_perfect, "{path:?}");
    assert_eq!((path.sample_rate, path.sample_format.as_str()), (96_000, "i32"));
    assert_eq!(state.finished, [0]);
    let state = rig.until("the end", |s| s.ended);
    assert!(!state.playing && state.error.is_none());
    assert_eq!(state.finished, [0, 1, 2]);
    let heard = rig.heard();
    assert_eq!(heard.len(), 1, "the device was opened once");
    assert!(heard[0].1 == whole, "{} samples in, {} out, or not the same", whole.len(), heard[0].1.len());
}

#[test]
fn a_new_rate_sets_the_device_again() {
    let files = vec![("a", file!("noise-16-44.flac").to_vec()), ("b", file!("noise-24-96.flac").to_vec())];
    let (rig, queue) = Rig::new(files, all_rates(), AudioSettings::default());
    rig.engine.play(queue, 0, 0);
    let state = rig.until("the end", |s| s.ended);
    assert_eq!(state.finished, [0, 1]);
    let heard = rig.heard();
    assert_eq!(heard.iter().map(|(plan, _)| plan.rate).collect::<Vec<_>>(), [44_100, 96_000]);
    assert!(heard[0].1 == noise(40_000, 16));
    assert!(heard[1].1 == noise(40_000, 24));
}

#[test]
fn seeking_pausing_and_skipping() {
    let long = noise(2 * 48_000 * 60, 16);
    let files = vec![("a", wav(&long, 16, 48_000, 2)), ("b", file!("noise-16-44.flac").to_vec())];
    let (rig, mut queue) = Rig::new(files, all_rates(), AudioSettings::default());
    queue.push(track("missing"));
    rig.engine.play(queue, 0, 30_000);
    rig.until("playing", |s| s.position_ms > 30_100);
    rig.engine.set_playing(false);
    let paused = rig.until("the pause", |s| !s.playing);
    std::thread::sleep(Duration::from_millis(100));
    let later = rig.engine.state();
    assert!(later.position_ms - paused.position_ms < 50, "{paused:?} {later:?}");

    // A seek while paused stays paused, and takes effect at once.
    rig.engine.seek(50_000);
    rig.until("the seek", |s| s.position_ms == 50_000 && s.signal_path.is_some() && !s.playing);
    let before = rig.heard.lock().unwrap().last().unwrap().1.len();
    rig.engine.set_playing(true);
    rig.until("playing on", |s| s.position_ms > 50_200);
    let heard = rig.heard.lock().unwrap().last().unwrap().1[before..].to_vec();
    let start = heard.iter().position(|&s| s != 0).unwrap() / 2 * 2;
    assert!(heard[start..start + 8000] == long[2 * 48_000 * 50..][..8000], "the seek is not to the sample");

    rig.engine.skip_to(1);
    rig.until("the skip", |s| s.index == Some(1));
    let failed = rig.until("the missing file", |s| s.error.is_some());
    assert_eq!((failed.index, failed.playing), (Some(2), false));
    assert!(failed.error.unwrap().contains("cannot play missing"));
    rig.engine.stop();
    rig.until("stopped", |s| *s == PlayerState::default());
}

#[test]
fn a_skipped_track_has_not_finished() {
    let long = || wav(&noise(2 * 48_000 * 60, 16), 16, 48_000, 2);
    let files = vec![("a", long()), ("b", long()), ("c", long()), ("d", file!("noise-16-44.flac").to_vec())];
    let (rig, queue) = Rig::new(files, all_rates(), AudioSettings::default());
    rig.engine.play(queue, 0, 0);
    // What is known from before a command is never passed off as what came of it.
    let settled = |what, index| {
        let state = rig.until(what, |s| !s.busy);
        assert_eq!(state.index, Some(index), "{what}");
        state
    };
    settled("the start", 0);
    rig.engine.skip_to(1);
    rig.engine.skip_to(2);
    assert!(settled("two skips", 2).finished.is_empty());
    rig.engine.skip_to(3);
    // It ran out by itself, and is the last: that one has finished.
    assert_eq!(rig.until("the end", |s| s.ended).finished, [3]);
    rig.engine.skip_to(3);
    assert!(settled("starting it again", 3).finished.is_empty());

    // The track that cannot be opened has not finished, but the one before it has.
    rig.engine.play(vec![track("d"), track("missing")], 0, 0);
    assert_eq!(rig.until("the missing file", |s| s.error.is_some()).finished, [0]);
}

#[test]
fn every_change_to_the_samples_is_named() {
    let quiet =
        ReplayGain { track_gain: Some(-6.0), track_peak: Some(1.0), album_gain: None, album_peak: None };
    let cd = || vec![("a", wav(&noise(2 * 44_100 * 30, 16), 16, 44_100, 2))];
    let hires = || vec![("a", wav(&noise(2 * 96_000 * 30, 24), 24, 96_000, 2))];
    let only = |rate, format| vec![Ability { channels: 2, rates: (rate, rate), format }];
    let plain = AudioSettings::default;
    let cases = [
        (cd(), only(44_100, Format::I16), plain(), None),
        (hires(), only(96_000, Format::I24), plain(), None),
        (hires(), only(96_000, Format::I16), plain(), Some("Reduced to 16 bits with dither")),
        (cd(), only(48_000, Format::I32), plain(), Some("Converted from 44.1 kHz to 48 kHz")),
        (cd(), all_rates(), AudioSettings { volume: 0.5, ..plain() }, Some("Volume at 50 %")),
        (
            cd(),
            all_rates(),
            AudioSettings { gain_mode: GainMode::Track, ..plain() },
            Some("ReplayGain -6.0 dB (track)"),
        ),
        (vec![("a", file!("tone.mp3").to_vec())], all_rates(), plain(), None),
    ];
    for (files, abilities, settings, expected) in cases {
        let lossy = files[0].1.starts_with(b"ID3");
        let (rig, mut queue) = Rig::new(files, abilities, settings);
        queue[0].replay_gain = Some(quiet);
        rig.engine.play(queue, 0, 0);
        let path = rig.until("playing", |s| s.position_ms > 0).signal_path.unwrap();
        assert_eq!(path.processing, expected.into_iter().collect::<Vec<_>>());
        assert_eq!(path.bit_perfect, expected.is_none() && !lossy, "{path:?}");
    }
}

#[test]
fn settings_change_while_playing() {
    let files = vec![("a", wav(&noise(2 * 44_100 * 60, 16), 16, 44_100, 2))];
    let (rig, mut queue) = Rig::new(files, all_rates(), AudioSettings::default());
    queue[0].replay_gain =
        Some(ReplayGain { track_gain: Some(-3.0), track_peak: None, album_gain: None, album_peak: None });
    rig.engine.play(queue, 0, 20_000);
    rig.until("playing", |s| s.position_ms > 20_100);
    rig.engine.set_settings(AudioSettings { gain_mode: GainMode::Album, ..AudioSettings::default() });
    let state = rig.until("the gain", |s| s.signal_path.as_ref().is_some_and(|p| !p.processing.is_empty()));
    assert!((20_100..40_000).contains(&state.position_ms), "{state:?}");
    rig.engine.set_settings(AudioSettings { device: Some("other".into()), ..AudioSettings::default() });
    rig.until("the other device", |s| s.signal_path.as_ref().is_some_and(|p| p.bit_perfect));
    assert!(rig.engine.state().playing);
    assert_eq!(rig.heard().len(), 2);
}

/// Serves one file with ranges, and hangs up every 10 000 bytes.
fn rude_server(data: Vec<u8>) -> (String, Arc<AtomicU32>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/file", listener.local_addr().unwrap());
    let requests = Arc::new(AtomicU32::new(0));
    let count = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            count.fetch_add(1, Ordering::Relaxed);
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                if stream.read(&mut byte).unwrap() == 0 {
                    break;
                }
                request.push(byte[0]);
            }
            let request = String::from_utf8(request).unwrap().to_lowercase();
            let from = request.split_once("range: bytes=").unwrap().1.split_once('-').unwrap().0;
            let from: usize = from.parse().unwrap();
            let head = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {from}-{}/{}\r\n\r\n",
                data.len() - from,
                data.len() - 1,
                data.len(),
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&data[from..data.len().min(from + 10_000)]);
        }
    });
    (address, requests)
}

#[test]
fn a_dropped_connection_is_taken_up_again() {
    let data: Vec<u8> = (0..45_000u32).map(|n| (n * 7 / 3) as u8).collect();
    let (address, requests) = rude_server(data.clone());
    let mut source = HttpSource::open(&client().unwrap(), &address).unwrap();
    let mut got = Vec::new();
    source.read_to_end(&mut got).unwrap();
    assert!(got == data);
    assert!(requests.load(Ordering::Relaxed) >= 5);
    source.seek(SeekFrom::End(-10)).unwrap();
    got.clear();
    source.read_to_end(&mut got).unwrap();
    assert_eq!(got, data[data.len() - 10..]);
    assert!(HttpSource::open(&client().unwrap(), "file:///etc/passwd").is_err());
}
