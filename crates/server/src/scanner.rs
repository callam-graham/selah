//! Keeps the database up to date with the disk, and fills in metadata.

use std::collections::{BTreeSet, HashMap};
use std::sync::RwLock;
use std::time::Duration;

use anyhow::Context;
use selah_metadata::{Metadata, Query};
use selah_protocol::{AwayDisk, ItemKind, LibraryKind, ScanStatus};
use tokio::sync::Notify;

use crate::config::LibraryConfig;
use crate::store::{Art, Row, now_ms, refresh_derived};
use crate::{App, AppState, podcasts};

/// Ask again about works no site knew, in case one does by now.
const RETRY_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// A site that fails this often in a row is down, or has had enough.
const MAX_FAILURES: u32 = 5;
const MAX_PROBLEMS: usize = 200;

#[derive(Default)]
pub struct Scanner {
    wanted: Notify,
    status: RwLock<ScanStatus>,
}

impl Scanner {
    /// Scan soon. Requests made during a scan lead to one more.
    pub fn request(&self) {
        self.wanted.notify_one();
    }

    pub fn status(&self) -> ScanStatus {
        self.status.read().expect("no panics while held").clone()
    }

    fn update(&self, change: impl FnOnce(&mut ScanStatus)) {
        change(&mut self.status.write().expect("no panics while held"));
    }

    fn activity(&self, text: String) {
        tracing::debug!("{text}");
        self.update(|s| s.activity = text);
    }

    fn problem(&self, text: String) {
        tracing::info!("{text}");
        self.update(|s| {
            if s.problems.len() < MAX_PROBLEMS {
                s.problems.push(text);
            }
        });
    }
}

/// Scan now, then when asked and every `interval`.
pub async fn run(app: AppState, interval: Option<Duration>, offline: bool) {
    loop {
        scan_all(&app, offline).await;
        let timer = async {
            match interval {
                Some(interval) => tokio::time::sleep(interval).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = app.scanner.wanted.notified() => {}
            () = timer => {}
        }
    }
}

pub async fn scan_all(app: &AppState, offline: bool) {
    app.scanner.update(|s| {
        s.running = true;
        s.items_found = 0;
        s.problems.clear();
    });
    // Everything on disk first, so that there is something to play; metadata is slow.
    for library in &app.libraries {
        app.scanner.activity(format!("Reading {}", library.name));
        if let Err(error) = scan_library(app, library).await {
            app.scanner.problem(format!("{}: {error:#}", library.name));
        }
    }
    if !offline {
        for library in &app.libraries {
            if library.kind == LibraryKind::Podcasts {
                app.scanner.activity(format!("Checking the feeds in {}", library.name));
                for problem in podcasts::refresh(app, &library.id).await {
                    app.scanner.problem(problem);
                }
            }
            app.scanner.activity(format!("Looking up {}", library.name));
            if let Err(error) = enrich(app, library).await {
                app.scanner.problem(format!("{}: {error:#}", library.name));
            }
        }
    }
    app.scanner.update(|s| {
        s.running = false;
        s.activity.clear();
        s.last_finished = Some(now_ms());
    });
}

async fn scan_library(app: &App, library: &LibraryConfig) -> anyhow::Result<()> {
    let files: HashMap<_, _> = app
        .store
        .library_rows(&library.id)
        .await?
        .into_iter()
        .filter_map(|r| r.file)
        .map(|f| (f.path.clone(), f))
        .collect();
    let known = selah_media::Known { files, disks: app.store.disks(&library.id).await? };
    let (kind, root) = (library.kind, library.root.clone());
    let scan = tokio::task::spawn_blocking(move || selah_media::scan(kind, &root, &known))
        .await?
        .with_context(|| format!("reading {}", library.root.display()))?;
    for problem in scan.problems {
        app.scanner.problem(format!("{}: {problem}", library.name));
    }
    app.scanner.update(|s| {
        s.items_found += scan.items.len() as u64;
        s.away.retain(|disk| disk.library_id != library.id);
        s.away.extend(scan.away.iter().map(|path| AwayDisk {
            library_id: library.id.clone(),
            library_name: library.name.clone(),
            path: path.to_string_lossy().into_owned(),
        }));
    });
    app.store.set_disks(&library.id, &scan.disks, &scan.away).await?;
    let changes = app.store.sync(&library.id, scan.items).await?;
    tracing::info!(
        library = library.id,
        added = changes.added,
        updated = changes.updated,
        removed = changes.removed,
        "scanned"
    );
    Ok(())
}

fn due(row: &Row) -> bool {
    match (&row.remote, row.looked_up_at) {
        (None, Some(at)) => now_ms().saturating_sub(at) > RETRY_MS,
        (remote, at) => remote.is_none() && at.is_none(),
    }
}

async fn enrich(app: &App, library: &LibraryConfig) -> anyhow::Result<()> {
    let rows = app.store.library_rows(&library.id).await?;
    let wanted = match library.kind {
        LibraryKind::Movies => ItemKind::Movie,
        LibraryKind::Shows => ItemKind::Show,
        LibraryKind::Music => ItemKind::Album,
        LibraryKind::Audiobooks => ItemKind::Audiobook,
        // Nobody else knows about home videos, and feeds describe themselves.
        LibraryKind::HomeVideos | LibraryKind::Podcasts => return Ok(()),
    };
    let mut children: HashMap<&str, Vec<&Row>> = HashMap::new();
    for row in &rows {
        if let Some(parent) = &row.parent_id {
            children.entry(parent).or_default().push(row);
        }
    }
    let mut failures = 0;
    for row in rows.iter().filter(|r| r.kind == wanted) {
        let below: Vec<&Row> = children
            .get(row.id.as_str())
            .into_iter()
            .flatten()
            .flat_map(|season| {
                std::iter::once(season).chain(children.get(season.id.as_str()).into_iter().flatten())
            })
            .copied()
            .collect();
        // A show is looked up again when it has an episode nobody has asked about.
        let new_below = row.kind == ItemKind::Show && below.iter().any(|r| due(r));
        if !(due(row) || new_below) {
            // Artwork that could not be downloaded last time.
            for row in std::iter::once(row).chain(below).filter(|r| lacks_art(r)) {
                let mut row = row.clone();
                fetch_art(app, &mut row).await;
                app.store.put_items(&[row]).await?;
            }
            continue;
        }
        app.scanner.activity(format!("Looking up {}", row.local.title));
        let result = if row.kind == ItemKind::Show {
            enrich_show(app, row, &below).await
        } else {
            enrich_one(app, row).await
        };
        match result {
            Ok(()) => failures = 0,
            Err(error) => {
                failures += 1;
                app.scanner.problem(format!("{}: {error:#}", row.local.title));
                if failures == MAX_FAILURES {
                    anyhow::bail!("giving up on metadata until the next scan");
                }
            }
        }
    }
    Ok(())
}

async fn enrich_one(app: &App, row: &Row) -> anyhow::Result<()> {
    let query = Query {
        title: &row.local.title,
        year: row.local.year,
        creator: row.local.byline.as_deref(),
        external_ids: &row.local.external_ids,
    };
    let found = match row.kind {
        ItemKind::Movie => app.providers.movie(query).await?,
        ItemKind::Album => app.providers.album(query).await?,
        ItemKind::Audiobook => app.providers.audiobook(query).await?,
        _ => None,
    };
    let row = apply(app, row.clone(), found).await;
    app.store.put_items(&[row]).await
}

async fn enrich_show(app: &App, row: &Row, below: &[&Row]) -> anyhow::Result<()> {
    let mut external_ids = row.remote.as_ref().map(|r| r.external_ids.clone()).unwrap_or_default();
    external_ids.extend(row.local.external_ids.clone());
    let query =
        Query { title: &row.local.title, year: row.local.year, creator: None, external_ids: &external_ids };
    let seasons: BTreeSet<u32> =
        below.iter().filter(|r| r.kind == ItemKind::Season).filter_map(|r| r.local.index).collect();
    let seasons: Vec<u32> = seasons.into_iter().collect();
    let mut found = app.providers.show(query, &seasons).await?;

    let mut out = vec![apply(app, row.clone(), found.as_mut().map(|f| std::mem::take(&mut f.show))).await];
    for child in below.iter().filter(|r| due(r)) {
        let metadata =
            found.as_mut().and_then(|f| match (child.kind, child.local.group_index, child.local.index) {
                (ItemKind::Season, _, Some(n)) => f.seasons.remove(&n),
                (ItemKind::Episode, Some(season), Some(n)) => f.episodes.remove(&(season, n)),
                _ => None,
            });
        out.push(apply(app, (*child).clone(), metadata).await);
    }
    app.store.put_items(&out).await
}

/// Put what was found into a row, and download its artwork unless the library has its own.
async fn apply(app: &App, mut row: Row, found: Option<Metadata>) -> Row {
    row.looked_up_at = Some(now_ms());
    if found.is_some() {
        row.remote = found;
        fetch_art(app, &mut row).await;
    }
    refresh_derived(&mut row);
    row
}

fn lacks_art(row: &Row) -> bool {
    let Some(remote) = &row.remote else { return false };
    (row.poster.is_none() && remote.poster_url.is_some())
        || (row.backdrop.is_none() && remote.backdrop_url.is_some())
}

async fn fetch_art(app: &App, row: &mut Row) {
    let Some(remote) = &mut row.remote else { return };
    for (kind, url, art) in [
        ("poster", &mut remote.poster_url, &mut row.poster),
        ("backdrop", &mut remote.backdrop_url, &mut row.backdrop),
    ] {
        let (Some(address), None) = (url.as_deref(), &art) else { continue };
        match download_art(app, address, &format!("{}-{kind}", row.id)).await {
            Ok(name) => *art = Some(Art::Downloaded(name)),
            Err(error) => {
                tracing::info!("no {kind} for {}: {error:#}", row.local.title);
                // The site has none, rather than being out of reach, so do not ask again.
                if matches!(
                    error.downcast_ref(),
                    Some(selah_metadata::Error::Status { status, .. }) if status.is_client_error()
                ) {
                    *url = None;
                }
            }
        }
    }
}

/// Save an image in the artwork directory. Returns its file name.
pub async fn download_art(app: &App, url: &str, name: &str) -> anyhow::Result<String> {
    let (bytes, mime) = app.providers.image(url).await?;
    let extension = match mime.as_str() {
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/avif" => "avif",
        _ => "jpg",
    };
    let file = format!("{name}.{extension}");
    let dir = app.artwork_dir();
    tokio::fs::create_dir_all(&dir).await?;
    // Renamed into place, so that a half-written image is never served.
    let partial = dir.join(format!("{file}.partial"));
    tokio::fs::write(&partial, bytes).await?;
    tokio::fs::rename(&partial, dir.join(&file)).await?;
    Ok(file)
}
