//! Metadata from public sites.
//!
//! | | Source | Key |
//! |---|---|---|
//! | Films | [TMDB](https://www.themoviedb.org) | needed |
//! | TV | TMDB, or [TVmaze](https://www.tvmaze.com) without a key | |
//! | Music | [MusicBrainz](https://musicbrainz.org) and the Cover Art Archive | none |
//! | Audiobooks | [Open Library](https://openlibrary.org) | none |
//! | Podcasts | the feed itself; search with Apple's directory | none |
//!
//! Every function returns `Ok(None)` when the site has no good match: a
//! library with a gap in it is better than one with the wrong film in it.

pub mod feed;
mod matching;
mod music;
mod openlibrary;
mod podcasts;
mod tmdb;
mod tvmaze;

use std::collections::BTreeMap;
use std::time::Duration;

use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio::time::Instant;

/// The hosts selah contacts, for a firewall or a ruix service definition.
pub const HOSTS: &[&str] = &[
    "api.themoviedb.org",
    "image.tmdb.org",
    "api.tvmaze.com",
    "static.tvmaze.com",
    "musicbrainz.org",
    "coverartarchive.org",
    "archive.org and its subdomains (cover art)",
    "openlibrary.org",
    "covers.openlibrary.org",
    "itunes.apple.com",
    "the hosts of subscribed podcasts",
];

/// No artwork or feed should be near this.
const MAX_BODY: usize = 32 << 20;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Http(#[from] reqwest::Error),
    #[error("{host} answered {status}")]
    Status { host: String, status: StatusCode },
    #[error("the response is too large")]
    TooLarge,
    #[error("unexpected response: {0}")]
    Parse(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// What a site knows about a work. Anything missing is left to the file's own tags and name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Metadata {
    pub title: Option<String>,
    pub overview: Option<String>,
    pub date: Option<String>,
    pub genres: Vec<String>,
    /// Out of ten.
    pub rating: Option<f32>,
    pub external_ids: BTreeMap<String, String>,
    pub poster_url: Option<String>,
    pub backdrop_url: Option<String>,
}

/// A show with all its episodes, keyed by season and episode number.
#[derive(Clone, Debug, Default)]
pub struct ShowMetadata {
    pub show: Metadata,
    pub seasons: BTreeMap<u32, Metadata>,
    pub episodes: BTreeMap<(u32, u32), Metadata>,
}

/// What is known about a work before looking it up.
#[derive(Clone, Copy, Debug)]
pub struct Query<'a> {
    pub title: &'a str,
    pub year: Option<i32>,
    /// The artist or author.
    pub creator: Option<&'a str>,
    pub external_ids: &'a BTreeMap<String, String>,
}

pub struct Config {
    pub tmdb_key: Option<String>,
    /// ISO 639-1 with an optional region, such as `en-CA`.
    pub language: String,
    pub user_agent: String,
}

/// Where the sites are. Tests point these at a local server.
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub tmdb: String,
    pub tmdb_images: String,
    pub tvmaze: String,
    pub musicbrainz: String,
    pub cover_art: String,
    pub open_library: String,
    pub open_library_covers: String,
    pub itunes: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            tmdb: "https://api.themoviedb.org/3".into(),
            tmdb_images: "https://image.tmdb.org/t/p".into(),
            tvmaze: "https://api.tvmaze.com".into(),
            musicbrainz: "https://musicbrainz.org/ws/2".into(),
            cover_art: "https://coverartarchive.org".into(),
            open_library: "https://openlibrary.org".into(),
            open_library_covers: "https://covers.openlibrary.org".into(),
            itunes: "https://itunes.apple.com".into(),
        }
    }
}

pub struct Providers {
    http: Client,
    tmdb_key: Option<String>,
    language: String,
    at: Endpoints,
    /// MusicBrainz allows one request a second, and the others are owed some courtesy too.
    musicbrainz_next: Mutex<Instant>,
}

impl Providers {
    pub fn new(config: Config) -> Result<Self> {
        Self::with_endpoints(config, Endpoints::default())
    }

    pub fn with_endpoints(config: Config, at: Endpoints) -> Result<Self> {
        let http = Client::builder()
            .user_agent(config.user_agent)
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            http,
            tmdb_key: config.tmdb_key.filter(|k| !k.is_empty()),
            language: config.language,
            at,
            musicbrainz_next: Mutex::new(Instant::now()),
        })
    }

    /// The client, for streaming podcast episodes.
    pub fn http(&self) -> &Client {
        &self.http
    }

    pub async fn movie(&self, query: Query<'_>) -> Result<Option<Metadata>> {
        match &self.tmdb_key {
            Some(key) => self.tmdb_movie(key, query).await,
            None => Ok(None),
        }
    }

    pub async fn show(&self, query: Query<'_>, seasons: &[u32]) -> Result<Option<ShowMetadata>> {
        match &self.tmdb_key {
            Some(key) => self.tmdb_show(key, query, seasons).await,
            None => self.tvmaze_show(query).await,
        }
    }

    /// Download an image: its bytes and MIME type.
    pub async fn image(&self, url: &str) -> Result<(Vec<u8>, String)> {
        let response = check(self.http.get(url).send().await?)?;
        let mime = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        // Not SVG, which can carry scripts and would be served from selah's origin.
        if !matches!(mime.as_str(), "image/jpeg" | "image/png" | "image/webp" | "image/gif" | "image/avif") {
            return Err(Error::Parse(format!("{mime:?} is not an image selah shows")));
        }
        Ok((read_limited(response).await?, mime))
    }

    async fn json<T: serde::de::DeserializeOwned>(&self, request: reqwest::RequestBuilder) -> Result<T> {
        let body = read_limited(check(request.send().await?)?).await?;
        serde_json::from_slice(&body).map_err(|e| Error::Parse(e.to_string()))
    }
}

fn check(response: reqwest::Response) -> Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        Ok(response)
    } else {
        Err(Error::Status { host: response.url().host_str().unwrap_or_default().to_owned(), status })
    }
}

async fn read_limited(mut response: reqwest::Response) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > MAX_BODY {
            return Err(Error::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// `Ok(None)` for "not found".
fn found<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(Error::Status { status: StatusCode::NOT_FOUND, .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

fn non_empty(text: Option<String>) -> Option<String> {
    text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty())
}
