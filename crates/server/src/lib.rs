//! The selah server: a library on disk, a database of what is in it, and an
//! HTTP interface to both. `docs/architecture.md` explains how the parts fit.

pub mod api;
pub mod auth;
pub mod config;
pub mod error;
pub mod media;
pub mod podcasts;
pub mod scanner;
pub mod store;
pub mod web;

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::http::{HeaderValue, Method, header};
use selah_metadata::Providers;
use tower_http::compression::CompressionLayer;
use tower_http::cors::CorsLayer;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::TraceLayer;

use crate::config::LibraryConfig;
use crate::scanner::Scanner;
use crate::store::Store;

/// Where the desktop and Android apps' own pages are served from. Requests
/// from them carry a token, never the cookie.
const APP_ORIGINS: [&str; 3] = ["tauri://localhost", "http://tauri.localhost", "https://tauri.localhost"];

pub struct App {
    pub name: String,
    pub libraries: Vec<LibraryConfig>,
    pub data: PathBuf,
    pub store: Store,
    pub providers: Providers,
    pub scanner: Scanner,
    pub transcoder: Option<media::Transcoder>,
    pub logins: auth::Logins,
}

pub type AppState = Arc<App>;

impl App {
    pub fn library(&self, id: &str) -> Option<&LibraryConfig> {
        self.libraries.iter().find(|l| l.id == id)
    }

    pub fn artwork_dir(&self) -> PathBuf {
        self.data.join("artwork")
    }
}

pub fn router(app: AppState, web: Option<PathBuf>) -> anyhow::Result<Router> {
    let cors = CorsLayer::new()
        .allow_origin(APP_ORIGINS.map(HeaderValue::from_static))
        .allow_methods([Method::GET, Method::POST, Method::DELETE])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE, header::RANGE]);

    let mut router = Router::new()
        .nest("/api", api::routes().layer(CompressionLayer::new()))
        .merge(media::routes())
        .layer(cors)
        .with_state(app);
    if let Some(dir) = web {
        router = router.fallback_service(web::routes(&dir)?);
    }
    Ok(router
        .layer(SetResponseHeaderLayer::if_not_present(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ))
        // The path only: the query of a media request holds a token.
        .layer(TraceLayer::new_for_http().make_span_with(|request: &axum::extract::Request| {
            tracing::debug_span!("request", method = %request.method(), path = request.uri().path())
        })))
}
