//! Subscriptions to podcast feeds. Episodes stay where they are and are
//! streamed through the server, so clients talk to nobody else.

use selah_metadata::feed::Feed;
use selah_protocol::{AudioStream, ItemKind, MediaInfo};

use crate::AppState;
use crate::error::{Error, Result};
use crate::store::{Art, Enclosure, Local, Origin, Row, item_id, now_ms, refresh_derived};

pub async fn subscribe(app: &AppState, library: &str, url: &str) -> Result<Row> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(Error::bad_request("A feed's address starts with https:// or http://."));
    }
    let feed = app
        .providers
        .feed(url)
        .await
        .map_err(|e| Error::bad_gateway(format!("That feed could not be read: {e}")))?;
    store(app, library, url, feed).await
}

pub async fn unsubscribe(app: &AppState, id: &str) -> Result<()> {
    let row = app.store.item(id).await?.ok_or_else(Error::not_found)?;
    if row.feed_url.is_none() {
        return Err(Error::bad_request("That is not a subscription."));
    }
    let mut ids: Vec<String> = app.store.children(id).await?.into_iter().map(|r| r.id).collect();
    ids.push(row.id);
    app.store.delete_items(ids).await?;
    Ok(())
}

/// Read every feed again. Returns what went wrong.
pub async fn refresh(app: &AppState, library: &str) -> Vec<String> {
    let rows = match app.store.library_rows(library).await {
        Ok(rows) => rows,
        Err(error) => return vec![format!("{error:#}")],
    };
    let mut problems = Vec::new();
    for podcast in rows {
        let Some(url) = &podcast.feed_url else { continue };
        let result = match app.providers.feed(url).await {
            Ok(feed) => store(app, library, url, feed).await.map(|_| ()).map_err(|e| format!("{e:?}")),
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = result {
            problems.push(format!("{}: {error}", podcast.local.title));
        }
    }
    problems
}

async fn store(app: &AppState, library: &str, url: &str, feed: Feed) -> Result<Row> {
    let key = format!("feed:{url}");
    let id = item_id(library, &key);
    let old = app.store.item(&id).await?;
    let now = now_ms();
    let blank = |id: String, kind: ItemKind, local: Local| Row {
        id,
        library_id: library.to_owned(),
        parent_id: None,
        kind,
        origin: Origin::Feed,
        sort: String::new(),
        search: String::new(),
        added_at: now,
        local,
        remote: None,
        looked_up_at: None,
        file: None,
        enclosure: None,
        feed_url: None,
        poster: None,
        backdrop: None,
    };

    let local = Local {
        title: feed.title.clone(),
        byline: feed.author,
        overview: feed.description,
        ..Default::default()
    };
    let mut podcast = blank(id.clone(), ItemKind::Podcast, local);
    podcast.feed_url = Some(url.to_owned());
    if let Some(old) = old {
        podcast.added_at = old.added_at;
        podcast.poster = old.poster;
    }
    if let (None, Some(image)) = (&podcast.poster, &feed.image) {
        match crate::scanner::download_art(app, image, &format!("{id}-poster")).await {
            Ok(name) => podcast.poster = Some(Art::Downloaded(name)),
            Err(error) => tracing::info!("no cover for {}: {error:#}", feed.title),
        }
    }
    refresh_derived(&mut podcast);

    let mut rows = vec![podcast.clone()];
    for e in feed.episodes {
        let local = Local {
            title: e.title,
            byline: Some(feed.title.clone()),
            year: e.date.as_deref().and_then(|d| d.get(..4)?.parse().ok()),
            date: e.date,
            index: e.number,
            group_index: e.season,
            overview: e.description,
            ..Default::default()
        };
        let mut row = blank(item_id(library, &format!("{key}#{}", e.guid)), ItemKind::PodcastEpisode, local);
        row.parent_id = Some(id.clone());
        row.enclosure = Some(Enclosure {
            media: describe(e.mime.as_deref(), &e.audio_url, e.duration_ms, e.size),
            url: e.audio_url,
        });
        refresh_derived(&mut row);
        rows.push(row);
    }
    // Episodes that have left the feed are kept: many feeds list only the last few.
    let known: std::collections::HashMap<String, u64> =
        app.store.children(&id).await?.into_iter().map(|r| (r.id, r.added_at)).collect();
    for row in &mut rows {
        if let Some(added_at) = known.get(&row.id) {
            row.added_at = *added_at;
        }
    }
    app.store.put_items(&rows).await?;
    Ok(podcast)
}

/// What the feed claims about an episode's audio.
fn describe(mime: Option<&str>, url: &str, duration_ms: Option<u64>, size: Option<u64>) -> MediaInfo {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let extension = path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    let (container, codec) = match (mime.unwrap_or_default(), extension.as_str()) {
        ("audio/mp4" | "audio/x-m4a" | "audio/m4a", _) | ("", "m4a") => ("mp4", "aac"),
        ("audio/ogg" | "audio/opus", _) | ("", "opus") => ("ogg", "opus"),
        ("audio/aac", _) => ("aac", "aac"),
        _ => ("mp3", "mp3"),
    };
    MediaInfo {
        container: container.into(),
        size: size.unwrap_or(0),
        duration_ms,
        audio: vec![AudioStream {
            codec: codec.into(),
            lossless: false,
            sample_rate: None,
            bits_per_sample: None,
            channels: None,
            language: None,
        }],
        ..Default::default()
    }
}
