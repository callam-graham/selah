//! Android's side of the player: the service that keeps it going with the
//! screen off, and the controls on the lock screen and on headphones. The
//! Kotlin half is in `gen/android`, in `PlaybackPlugin.kt` and `PlaybackService.kt`.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use selah_protocol::player::QueueTrack;
use serde::{Deserialize, Serialize};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::{AppHandle, Manager, Wry};

use crate::Player;

const PACKAGE: &str = "io.github.callamgraham.selah";

struct Kotlin(PluginHandle<Wry>);

/// What the engine was last given, for the titles.
static QUEUE: Mutex<Vec<QueueTrack>> = Mutex::new(Vec::new());

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct NowPlaying {
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    artist: Option<String>,
    playing: bool,
    position_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Action {
    action: String,
    position_ms: u64,
}

pub fn plugin() -> TauriPlugin<Wry> {
    Builder::new("playback")
        .setup(|app, api| {
            app.manage(Kotlin(api.register_android_plugin(PACKAGE, "PlaybackPlugin")?));
            Ok(())
        })
        .build()
}

pub fn queued(queue: &[QueueTrack]) {
    *QUEUE.lock().unwrap_or_else(PoisonError::into_inner) = queue.to_vec();
}

/// Keep Android told of what plays, from a thread of its own.
pub fn follow(app: AppHandle) -> Result<()> {
    std::thread::Builder::new()
        .name("playback".into())
        .spawn(move || {
            if let Err(error) = run(&app) {
                tracing::error!("no media controls: {error:#}");
            }
        })
        .context("cannot start a thread")?;
    Ok(())
}

fn run(app: &AppHandle) -> Result<()> {
    let kotlin = &app.state::<Kotlin>().0;
    let for_actions = app.clone();
    let channel = Channel::<serde_json::Value>::new(move |body| {
        if let InvokeResponseBody::Json(text) = body {
            match serde_json::from_str(&text) {
                Ok(action) => obey(&for_actions, &action),
                Err(error) => tracing::warn!("not an action: {error}"),
            }
        }
        Ok(())
    });
    kotlin.run_mobile_plugin::<()>("listen", serde_json::json!({ "channel": channel }))?;

    let mut shown: Option<(NowPlaying, Instant)> = None;
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let now = now_playing(app);
        match (&now, &shown) {
            (None, None) => {}
            (None, Some(_)) => {
                kotlin.run_mobile_plugin::<()>("hide", ())?;
                shown = None;
            }
            (Some(now), _) => {
                if shown.as_ref().is_none_or(|(old, at)| differs(now, old, at.elapsed())) {
                    kotlin.run_mobile_plugin::<()>("show", now)?;
                    shown = Some((now.clone(), Instant::now()));
                }
            }
        }
    }
}

/// Android counts the seconds itself, so only a jump is news.
fn differs(now: &NowPlaying, old: &NowPlaying, since: Duration) -> bool {
    let moved = if old.playing { since.as_millis() as u64 } else { 0 };
    now.position_ms.abs_diff(old.position_ms + moved) > 1500
        || NowPlaying { position_ms: old.position_ms, ..now.clone() } != *old
}

fn now_playing(app: &AppHandle) -> Option<NowPlaying> {
    let state = app.state::<Player>().engine.state();
    if state.ended {
        return None;
    }
    let queue = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
    let track = queue.get(state.index?)?;
    Some(NowPlaying {
        title: track.title.clone(),
        artist: track.artist.clone(),
        playing: state.playing,
        position_ms: state.position_ms,
        duration_ms: state.duration_ms,
    })
}

fn obey(app: &AppHandle, action: &Action) {
    let engine = &app.state::<Player>().engine;
    let state = engine.state();
    let index = state.index.unwrap_or(0);
    match action.action.as_str() {
        "play" => engine.set_playing(true),
        "pause" => engine.set_playing(false),
        "seek" => engine.seek(action.position_ms),
        "stop" => engine.stop(),
        "next" => {
            if index + 1 < QUEUE.lock().unwrap_or_else(PoisonError::into_inner).len() {
                engine.skip_to(index + 1);
            }
        }
        // As on every player: back to the start first, then to the one before.
        "previous" if state.position_ms > 3000 || index == 0 => engine.seek(0),
        "previous" => engine.skip_to(index - 1),
        other => tracing::warn!("no such action: {other}"),
    }
}
