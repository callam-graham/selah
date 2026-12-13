fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "player_play",
            "player_set_playing",
            "player_skip_to",
            "player_seek",
            "player_stop",
            "player_state",
            "audio_devices",
            "audio_settings",
            "set_audio_settings",
        ]),
    ))
    .expect("cannot build the app");
}
