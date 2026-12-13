//! Play files or addresses through the engine, to try it on a real device.
//!
//!     cargo run -p selah-audio --example play -- --list
//!     cargo run -p selah-audio --example play -- [--device ID] [--volume 0..1] FILE|URL...

use std::fs::File;
use std::time::Duration;

use anyhow::{Context, Result};
use selah_audio::source::{HttpSource, client};
use selah_audio::{Engine, devices, output};
use selah_protocol::player::{AudioSettings, QueueTrack};
use symphonia::core::io::MediaSource;

fn main() -> Result<()> {
    tracing_subscriber::fmt().with_env_filter("warn,selah_audio=debug").init();
    let mut settings = AudioSettings::default();
    let mut queue = Vec::new();
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--list" => {
                for device in devices()? {
                    let direct = if device.direct { "direct" } else { "" };
                    println!("{:6} {:40} {}", direct, device.id, device.name);
                }
            }
            "--device" => settings.device = arguments.next(),
            "--volume" => settings.volume = arguments.next().context("--volume wants a number")?.parse()?,
            _ => queue.push(QueueTrack {
                id: argument.clone(),
                title: argument.clone(),
                url: argument,
                artist: None,
                artwork_url: None,
                duration_ms: None,
                replay_gain: None,
            }),
        }
    }
    if queue.is_empty() {
        return Ok(());
    }

    let client = client()?;
    let open = move |track: &QueueTrack| -> Result<Box<dyn MediaSource>> {
        if track.url.starts_with("http") {
            return Ok(Box::new(HttpSource::open(&client, &track.url)?));
        }
        Ok(Box::new(File::open(&track.url)?))
    };
    let engine = Engine::with(settings, Box::new(open), || Box::new(output::System))?;
    engine.play(queue, 0, 0);
    let mut last = None;
    loop {
        std::thread::sleep(Duration::from_millis(100));
        let state = engine.state();
        if state.signal_path != last {
            if let Some(path) = &state.signal_path {
                let exact = if path.bit_perfect { "bit-perfect" } else { "not bit-perfect" };
                println!(
                    "{} -> {} at {} Hz, {} ({exact}) {:?}",
                    path.source.describe(),
                    path.device,
                    path.sample_rate,
                    path.sample_format,
                    path.processing
                );
            }
            last = state.signal_path.clone();
        }
        if let Some(error) = state.error {
            anyhow::bail!(error);
        }
        if state.ended {
            return Ok(());
        }
    }
}
