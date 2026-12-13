//! Talks to the server.
//!
//! Served by the server itself, the interface is on the server's origin and
//! the browser's cookie signs it in. In the apps it comes from the app, so it
//! keeps the server's address and its tokens, and sends those.

use gloo_net::http::{Request, RequestBuilder, Response};
use selah_protocol::playback::PlaybackMode;
use selah_protocol::{
    ApiError, AwayDisk, ForgetDisk, Home, Item, ItemDetail, Library, LoginRequest, LoginResponse, NewUser,
    Page, PasswordChange, PodcastResult, ProgressUpdate, ScanStatus, ServerInfo, Subscribe, User,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use wasm_bindgen::JsValue;

use crate::native;

const STORED: &str = "selah-server";

#[derive(Clone, Default, Serialize, Deserialize)]
struct Connection {
    /// `https://selah.example.org`, without a slash at the end.
    base: String,
    token: String,
    media_token: String,
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

/// The apps' stored connection. A browser has none.
fn connection() -> Option<Connection> {
    if !native::available() {
        return None;
    }
    serde_json::from_str(&storage()?.get_item(STORED).ok()??).ok()
}

fn store_connection(connection: Option<&Connection>) {
    let Some(storage) = storage() else { return };
    let _ = match connection.and_then(|c| serde_json::to_string(c).ok()) {
        Some(text) => storage.set_item(STORED, &text),
        None => storage.remove_item(STORED),
    };
}

/// The address of the server last used, for the sign-in page of the apps.
pub fn last_server() -> Option<String> {
    storage()?.get_item("selah-last-server").ok()?
}

fn base() -> String {
    connection().map(|c| c.base).unwrap_or_default()
}

fn authorized(request: RequestBuilder) -> RequestBuilder {
    match connection() {
        Some(c) => request.header("Authorization", &format!("Bearer {}", c.token)),
        None => request,
    }
}

async fn check(response: Result<Response, gloo_net::Error>) -> Result<Response, String> {
    let response = response.map_err(|_| "The server did not answer.".to_owned())?;
    if response.ok() {
        return Ok(response);
    }
    let status = response.status();
    Err(match response.json::<ApiError>().await {
        Ok(e) => e.error,
        Err(_) => format!("The server answered {status}."),
    })
}

async fn get<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    let response = check(authorized(Request::get(&format!("{}{path}", base()))).send().await).await?;
    response.json().await.map_err(|e| format!("The server's answer was not understood: {e}"))
}

async fn send(request: RequestBuilder, body: Option<&impl Serialize>) -> Result<Response, String> {
    let request = authorized(request);
    check(match body {
        Some(body) => request.json(body).map_err(|e| e.to_string())?.send().await,
        None => request.send().await,
    })
    .await
}

async fn post(path: &str, body: &impl Serialize) -> Result<Response, String> {
    send(Request::post(&format!("{}{path}", base())), Some(body)).await
}

async fn delete(path: &str) -> Result<(), String> {
    send(Request::delete(&format!("{}{path}", base())), None::<&()>).await.map(|_| ())
}

fn encode(text: &str) -> String {
    js_sys::encode_uri_component(text).into()
}

pub async fn login(server: &str, username: String, password: String) -> Result<User, String> {
    let base = if native::available() {
        let server = server.trim().trim_end_matches('/');
        if server.contains("://") { server.to_owned() } else { format!("https://{server}") }
    } else {
        String::new()
    };
    let device = if native::available() { "selah app" } else { "Web browser" }.to_owned();
    let request = Request::post(&format!("{base}/api/login"))
        .json(&LoginRequest { username, password, device })
        .map_err(|e| e.to_string())?;
    let response: LoginResponse = check(request.send().await)
        .await?
        .json()
        .await
        .map_err(|_| "That is not a selah server.".to_owned())?;
    if native::available() {
        if let Some(storage) = storage() {
            let _ = storage.set_item("selah-last-server", &base);
        }
        store_connection(Some(&Connection {
            base,
            token: response.token,
            media_token: response.media_token,
        }));
    }
    Ok(response.user)
}

pub async fn logout() {
    // Signed out here even if the server cannot be told.
    let _ = post("/api/logout", &()).await;
    store_connection(None);
}

pub async fn me() -> Result<User, String> {
    get("/api/me").await
}

pub async fn server() -> Result<ServerInfo, String> {
    get("/api/server").await
}

pub async fn home() -> Result<Home, String> {
    get("/api/home").await
}

pub async fn libraries() -> Result<Vec<Library>, String> {
    get("/api/libraries").await
}

pub async fn library_items(id: &str, offset: usize) -> Result<Page, String> {
    get(&format!("/api/libraries/{}/items?offset={offset}&limit=120", encode(id))).await
}

pub async fn item(id: &str) -> Result<ItemDetail, String> {
    get(&format!("/api/items/{}", encode(id))).await
}

pub async fn search(text: &str) -> Result<Vec<Item>, String> {
    get(&format!("/api/search?q={}", encode(text))).await
}

pub async fn set_progress(id: &str, position_ms: u64, finished: bool) -> Result<(), String> {
    let update = ProgressUpdate { position_ms, finished };
    post(&format!("/api/items/{}/progress", encode(id)), &update).await.map(|_| ())
}

pub async fn scan_status() -> Result<ScanStatus, String> {
    get("/api/scan").await
}

pub async fn start_scan() -> Result<(), String> {
    post("/api/scan", &()).await.map(|_| ())
}

/// The libraries that are no longer in the server's configuration.
pub async fn left_out_libraries() -> Result<Vec<Library>, String> {
    get("/api/left-out-libraries").await
}

pub async fn forget_library(id: &str) -> Result<(), String> {
    delete(&format!("/api/left-out-libraries/{}", encode(id))).await
}

pub async fn forget_disk(disk: AwayDisk) -> Result<(), String> {
    let path = format!("/api/libraries/{}/forget-disk", encode(&disk.library_id));
    post(&path, &ForgetDisk { path: disk.path }).await.map(|_| ())
}

pub async fn users() -> Result<Vec<User>, String> {
    get("/api/users").await
}

pub async fn create_user(new: &NewUser) -> Result<(), String> {
    post("/api/users", new).await.map(|_| ())
}

pub async fn delete_user(id: &str) -> Result<(), String> {
    delete(&format!("/api/users/{}", encode(id))).await
}

pub async fn change_password(change: &PasswordChange) -> Result<(), String> {
    post("/api/me/password", change).await.map(|_| ())
}

pub async fn search_podcasts(text: &str) -> Result<Vec<PodcastResult>, String> {
    get(&format!("/api/podcasts/search?q={}", encode(text))).await
}

pub async fn subscribe(library_id: String, feed_url: String) -> Result<Item, String> {
    let response = post("/api/podcasts", &Subscribe { library_id, feed_url }).await?;
    response.json().await.map_err(|e| e.to_string())
}

fn media_address(path: &str) -> String {
    match connection() {
        Some(c) => {
            let sep = if path.contains('?') { '&' } else { '?' };
            format!("{}{path}{sep}t={}", c.base, c.media_token)
        }
        None => path.to_owned(),
    }
}

pub fn poster(id: &str) -> String {
    media_address(&format!("/images/{id}/poster"))
}

pub fn backdrop(id: &str) -> String {
    media_address(&format!("/images/{id}/backdrop"))
}

/// Where to play an item from. A converted stream cannot seek, so it starts at `start_ms`.
pub fn stream(id: &str, mode: PlaybackMode, start_ms: u64) -> String {
    media_address(&match mode {
        PlaybackMode::Direct => format!("/media/{id}/file"),
        PlaybackMode::Remux => format!("/media/{id}/stream?start_ms={start_ms}&copy_video=true"),
        PlaybackMode::Transcode => format!("/media/{id}/stream?start_ms={start_ms}"),
    })
}

/// Whether this browser can play a MIME type.
pub fn can_play(mime: &str) -> bool {
    use wasm_bindgen::JsCast;
    let element = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.create_element("video").ok())
        .and_then(|e| e.dyn_into::<web_sys::HtmlMediaElement>().ok());
    element.is_some_and(|e| !e.can_play_type(mime).is_empty())
}

/// The message of a JavaScript exception.
pub fn js_message(error: &JsValue) -> String {
    error
        .as_string()
        .or_else(|| js_sys::Reflect::get(error, &"message".into()).ok()?.as_string())
        .unwrap_or_else(|| "Something went wrong.".into())
}
