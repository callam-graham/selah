//! Media files, transcoded streams and artwork.

use std::path::{Path as FsPath, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use anyhow::Context;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::TryStreamExt;
use selah_protocol::MediaInfo;
use selah_protocol::playback::container_mime;
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Semaphore;
use tokio_util::io::ReaderStream;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::AppState;
use crate::auth::MediaAuth;
use crate::error::{Error, Result};
use crate::store::{Art, Row};

/// Transcoding is the one thing here that can occupy the whole machine.
const MAX_TRANSCODES: usize = 3;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/media/{id}/file", get(file))
        .route("/media/{id}/stream", get(stream))
        .route("/images/{id}/{which}", get(image))
}

/// The original file, byte for byte, with support for ranges.
async fn file(
    State(app): State<AppState>,
    _: MediaAuth,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response> {
    let row = app.store.item(&id).await?.ok_or_else(Error::not_found)?;
    if let Some(enclosure) = &row.enclosure {
        return relay(&app, &enclosure.url, &enclosure.media, request.headers()).await;
    }
    let file = row.file.ok_or_else(Error::not_found)?;
    let mime = HeaderValue::from_static(container_mime(&file.media));
    let mut response = serve(&file.path, request).await?;
    if response.status().is_success() {
        response.headers_mut().insert(header::CONTENT_TYPE, mime);
    }
    Ok(response)
}

async fn serve(path: &FsPath, request: Request) -> Result<Response> {
    let response = ServeFile::new(path).oneshot(request).await.map_err(anyhow::Error::from)?;
    Ok(response.map(Body::new).into_response())
}

/// A podcast episode from its publisher, through this server.
async fn relay(app: &AppState, url: &str, media: &MediaInfo, headers: &HeaderMap) -> Result<Response> {
    let mut request = app.providers.http().get(url).header(header::ACCEPT_ENCODING, "identity");
    for name in [header::RANGE, header::IF_RANGE] {
        if let Some(value) = headers.get(&name) {
            request = request.header(name, value);
        }
    }
    let upstream = request.send().await.map_err(|e| {
        tracing::info!("{}", e.without_url());
        Error::bad_gateway("The podcast's publisher did not answer.")
    })?;
    let status = upstream.status();
    if !(status.is_success() || status == StatusCode::RANGE_NOT_SATISFIABLE) {
        return Err(Error::bad_gateway(format!("The podcast's publisher answered {status}.")));
    }
    let mut response = Response::builder().status(status);
    for name in [header::CONTENT_LENGTH, header::CONTENT_RANGE, header::ACCEPT_RANGES, header::ETAG] {
        if let Some(value) = upstream.headers().get(&name) {
            response = response.header(name, value);
        }
    }
    // Ours, not the publisher's: this is served from selah's own origin.
    let response = response.header(header::CONTENT_TYPE, container_mime(media));
    Ok(response.body(Body::from_stream(upstream.bytes_stream()))?)
}

pub struct Transcoder {
    ffmpeg: PathBuf,
    slots: Arc<Semaphore>,
}

impl Transcoder {
    pub fn new(ffmpeg: PathBuf) -> Self {
        Self { ffmpeg, slots: Arc::new(Semaphore::new(MAX_TRANSCODES)) }
    }
}

#[derive(Deserialize)]
struct StreamQuery {
    /// Where to start. The stream's own clock starts at zero.
    #[serde(default)]
    start_ms: u64,
    /// The client can play the video as it is, and only needs another container or other audio.
    #[serde(default)]
    copy_video: bool,
}

/// A version of the file that any browser can play, made as it is sent.
async fn stream(
    State(app): State<AppState>,
    _: MediaAuth,
    Path(id): Path<String>,
    Query(query): Query<StreamQuery>,
) -> Result<Response> {
    let row = app.store.item(&id).await?.ok_or_else(Error::not_found)?;
    let file = row.file.ok_or_else(Error::not_found)?;
    let unavailable = |why: &str| Error::Client(StatusCode::NOT_IMPLEMENTED, why.into());
    let transcoder = app.transcoder.as_ref().ok_or_else(|| {
        unavailable("This client cannot play the file as it is, and the server has no ffmpeg to convert it.")
    })?;
    let slot = transcoder.slots.clone().try_acquire_owned().map_err(|_| {
        Error::Client(StatusCode::SERVICE_UNAVAILABLE, "The server is busy converting other files.".into())
    })?;

    let (arguments, mime) = ffmpeg_arguments(&file.path, &file.media, query.start_ms, query.copy_video);
    let mut child = Command::new(&transcoder.ffmpeg)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // The client has gone when the response is dropped.
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("starting {}", transcoder.ffmpeg.display()))?;
    let stdout = child.stdout.take().context("ffmpeg has no output")?;
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::info!("ffmpeg: {line}");
            }
        });
    }
    let body = ReaderStream::with_capacity(stdout, 64 << 10).inspect_ok(move |_| {
        // Owned by the stream, so that both end with it.
        let _ = (&child, &slot);
    });
    Ok(([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "no-store")], Body::from_stream(body))
        .into_response())
}

fn ffmpeg_arguments(
    path: &FsPath,
    media: &MediaInfo,
    start_ms: u64,
    copy_video: bool,
) -> (Vec<std::ffi::OsString>, &'static str) {
    let mut input = std::ffi::OsString::from("file:");
    input.push(path);
    let start = format!("{}.{:03}", start_ms / 1000, start_ms % 1000);
    let mut arguments: Vec<std::ffi::OsString> =
        ["-nostdin", "-hide_banner", "-loglevel", "error", "-ss", &start, "-i"].map(Into::into).into();
    arguments.push(input);

    let lossless = media.audio.first().is_some_and(|a| a.lossless);
    let (rest, mime): (Vec<&str>, _) = match &media.video {
        Some(video) => {
            let mut a = vec!["-map", "0:v:0", "-map", "0:a:0?", "-sn", "-dn"];
            if copy_video {
                a.extend(["-c:v", "copy"]);
                if video.codec == "hevc" {
                    // The only tag Safari accepts.
                    a.extend(["-tag:v", "hvc1"]);
                }
            } else {
                a.extend(["-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-pix_fmt", "yuv420p"]);
            }
            a.extend(["-c:a", "aac", "-b:a", "256k", "-ac", "2"]);
            a.extend(["-movflags", "frag_keyframe+empty_moov+default_base_moof", "-f", "mp4"]);
            (a, "video/mp4")
        }
        // Nothing is lost converting one lossless format to another.
        None if lossless => (vec!["-map", "0:a:0", "-c:a", "flac", "-f", "flac"], "audio/flac"),
        None => (vec!["-map", "0:a:0", "-c:a", "aac", "-b:a", "256k", "-f", "adts"], "audio/aac"),
    };
    arguments.extend(rest.into_iter().map(Into::into));
    arguments.push("pipe:1".into());
    (arguments, mime)
}

/// An item's poster or backdrop, or that of the nearest item above it that has one.
async fn image(
    State(app): State<AppState>,
    _: MediaAuth,
    Path((id, which)): Path<(String, String)>,
    request: Request,
) -> Result<Response> {
    let pick: fn(&Row) -> Option<&Art> = match which.as_str() {
        "poster" => |r| r.poster.as_ref(),
        "backdrop" => |r| r.backdrop.as_ref(),
        _ => return Err(Error::not_found()),
    };
    let row = app.store.item(&id).await?.ok_or_else(Error::not_found)?;
    let art = match pick(&row) {
        Some(art) => art.clone(),
        None => {
            let above = app.store.ancestors(&row).await?;
            above.iter().rev().find_map(pick).cloned().ok_or_else(Error::not_found)?
        }
    };
    let mut response = match art {
        Art::File(path) => serve(&path, request).await?,
        Art::Downloaded(name) => serve(&app.artwork_dir().join(name), request).await?,
        Art::Embedded(path) => {
            let found = tokio::task::spawn_blocking(move || selah_media::art::embedded(&path)).await?;
            let (bytes, mime) = found.ok_or_else(Error::not_found)?;
            // The type comes from the file's tags, which can say anything.
            let mime =
                if mime.starts_with("image/") && !mime.contains("svg") { mime } else { "image/jpeg".into() };
            ([(header::CONTENT_TYPE, mime)], bytes).into_response()
        }
    };
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=86400"));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(media: &MediaInfo, copy: bool) -> (String, &'static str) {
        let (a, mime) = ffmpeg_arguments(FsPath::new("/m/-x.mkv"), media, 61_500, copy);
        (a.join(" ".as_ref()).into_string().unwrap(), mime)
    }

    #[test]
    fn ffmpeg_command_lines() {
        let video = selah_protocol::VideoStream {
            codec: "hevc".into(),
            profile: None,
            level: None,
            width: None,
            height: None,
        };
        let mut media = MediaInfo { video: Some(video), ..Default::default() };
        let (line, mime) = arguments(&media, true);
        assert!(line.contains("-ss 61.500 -i file:/m/-x.mkv"), "{line}");
        assert!(line.contains("-c:v copy -tag:v hvc1"), "{line}");
        assert_eq!(mime, "video/mp4");
        assert!(arguments(&media, false).0.contains("libx264"));
        media.video = None;
        assert_eq!(arguments(&media, false).1, "audio/aac");
    }
}
