//! selah as an app: the web interface in a window, with the native audio engine
//! behind it. The same code runs on the desktop and on Android.

#[cfg(target_os = "android")]
mod android;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use selah_audio::Engine;
use selah_protocol::player::{AudioSettings, OutputDevice, PlayerState, QueueTrack};
use tauri::{Manager, State};

struct Player {
    engine: Engine,
    settings_file: PathBuf,
}

#[tauri::command]
fn player_play(player: State<Player>, queue: Vec<QueueTrack>, index: usize, position_ms: u64) {
    #[cfg(target_os = "android")]
    android::queued(&queue);
    player.engine.play(queue, index, position_ms);
}

#[tauri::command]
fn player_set_playing(player: State<Player>, playing: bool) {
    player.engine.set_playing(playing);
}

#[tauri::command]
fn player_skip_to(player: State<Player>, index: usize) {
    player.engine.skip_to(index);
}

#[tauri::command]
fn player_seek(player: State<Player>, position_ms: u64) {
    player.engine.seek(position_ms);
}

#[tauri::command]
fn player_stop(player: State<Player>) {
    player.engine.stop();
}

#[tauri::command]
fn player_state(player: State<Player>) -> PlayerState {
    player.engine.state()
}

/// Asking every sound card takes a while, so not on the interface's thread.
#[tauri::command(async)]
fn audio_devices() -> Result<Vec<OutputDevice>, String> {
    selah_audio::devices().map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn audio_settings(player: State<Player>) -> AudioSettings {
    player.engine.settings()
}

#[tauri::command]
fn set_audio_settings(player: State<Player>, settings: AudioSettings) -> Result<(), String> {
    save(&player.settings_file, &settings).map_err(|e| format!("{e:#}"))?;
    player.engine.set_settings(settings);
    Ok(())
}

fn load(file: &Path) -> AudioSettings {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(_) => return AudioSettings::default(),
    };
    serde_json::from_str(&text).unwrap_or_else(|error| {
        tracing::warn!("{} is not readable, using the defaults: {error}", file.display());
        AudioSettings::default()
    })
}

/// Written beside the old file and moved over it, so a crash leaves one or the
/// other.
fn save(file: &Path, settings: &AudioSettings) -> Result<()> {
    let folder = file.parent().context("no folder for the settings")?;
    fs::create_dir_all(folder).with_context(|| format!("cannot make {}", folder.display()))?;
    let new = file.with_extension("json.new");
    fs::write(&new, serde_json::to_vec_pretty(settings)?)
        .and_then(|()| fs::rename(&new, file))
        .with_context(|| format!("cannot write {}", file.display()))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let builder = tauri::Builder::default();
    #[cfg(target_os = "android")]
    let builder = builder.plugin(android::plugin());
    builder
        .setup(|app| {
            let settings_file = app.path().app_config_dir()?.join("audio.json");
            let engine = Engine::new(load(&settings_file))?;
            app.manage(Player { engine, settings_file });
            #[cfg(target_os = "android")]
            android::follow(app.handle().clone())?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            player_play,
            player_set_playing,
            player_skip_to,
            player_seek,
            player_stop,
            player_state,
            audio_devices,
            audio_settings,
            set_audio_settings,
        ])
        .run(tauri::generate_context!())
        .expect("cannot start the app");
}

#[cfg(test)]
mod tests {
    use selah_protocol::player::GainMode;

    use super::*;

    #[test]
    fn settings_last() {
        let folder = std::env::temp_dir().join(format!("selah-app-test-{}", std::process::id()));
        let file = folder.join("deeper/audio.json");
        assert_eq!(load(&file), AudioSettings::default());
        let settings =
            AudioSettings { device: Some("alsa:hw:1".into()), gain_mode: GainMode::Album, volume: 0.5 };
        save(&file, &settings).unwrap();
        assert_eq!(load(&file), settings);
        fs::write(&file, "{ nonsense").unwrap();
        assert_eq!(load(&file), AudioSettings::default());
        fs::remove_dir_all(folder).unwrap();
    }
}
