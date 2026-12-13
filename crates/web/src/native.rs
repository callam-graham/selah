//! The apps' audio engine, reached through Tauri. In a browser there is none,
//! and an `<audio>` element plays instead.

use js_sys::{Function, Promise, Reflect};
use selah_protocol::player::{AudioSettings, OutputDevice, PlayerState, QueueTrack};
use serde::Serialize;
use serde::de::DeserializeOwned;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::api::js_message;

fn core() -> Option<JsValue> {
    let window = web_sys::window()?;
    let tauri = Reflect::get(&window, &"__TAURI__".into()).ok().filter(JsValue::is_object)?;
    Reflect::get(&tauri, &"core".into()).ok().filter(JsValue::is_object)
}

pub fn available() -> bool {
    core().is_some()
}

async fn invoke<T: DeserializeOwned>(command: &str, arguments: &impl Serialize) -> Result<T, String> {
    let core = core().ok_or("not running in the app")?;
    let function: Function = Reflect::get(&core, &"invoke".into())
        .and_then(|f| f.dyn_into())
        .map_err(|e: JsValue| js_message(&e))?;
    // Maps as plain objects, which is what Tauri expects.
    let serializer = serde_wasm_bindgen::Serializer::json_compatible();
    let arguments = arguments.serialize(&serializer).map_err(|e| e.to_string())?;
    let promise: Promise = function
        .call2(&core, &command.into(), &arguments)
        .and_then(|p| p.dyn_into())
        .map_err(|e: JsValue| js_message(&e))?;
    let value = JsFuture::from(promise).await.map_err(|e| js_message(&e))?;
    serde_wasm_bindgen::from_value(value).map_err(|e| e.to_string())
}

#[derive(Serialize)]
struct None {}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Play {
    queue: Vec<QueueTrack>,
    index: usize,
    position_ms: u64,
}

pub async fn play(queue: Vec<QueueTrack>, index: usize, position_ms: u64) -> Result<(), String> {
    invoke("player_play", &Play { queue, index, position_ms }).await
}

pub async fn set_playing(playing: bool) -> Result<(), String> {
    #[derive(Serialize)]
    struct Arguments {
        playing: bool,
    }
    invoke("player_set_playing", &Arguments { playing }).await
}

pub async fn skip_to(index: usize) -> Result<(), String> {
    #[derive(Serialize)]
    struct Arguments {
        index: usize,
    }
    invoke("player_skip_to", &Arguments { index }).await
}

pub async fn seek(position_ms: u64) -> Result<(), String> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Arguments {
        position_ms: u64,
    }
    invoke("player_seek", &Arguments { position_ms }).await
}

pub async fn stop() -> Result<(), String> {
    invoke("player_stop", &None {}).await
}

pub async fn state() -> Result<PlayerState, String> {
    invoke("player_state", &None {}).await
}

pub async fn devices() -> Result<Vec<OutputDevice>, String> {
    invoke("audio_devices", &None {}).await
}

pub async fn settings() -> Result<AudioSettings, String> {
    invoke("audio_settings", &None {}).await
}

pub async fn set_settings(settings: AudioSettings) -> Result<(), String> {
    #[derive(Serialize)]
    struct Arguments {
        settings: AudioSettings,
    }
    invoke("set_audio_settings", &Arguments { settings }).await
}
