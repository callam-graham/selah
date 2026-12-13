//! MusicBrainz, with covers from the Cover Art Archive.

use std::collections::BTreeMap;
use std::time::Duration;

use reqwest::StatusCode;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::time::Instant;

use crate::matching::{best, normalize, year_of};
use crate::{Error, Metadata, Providers, Query, Result, found, non_empty};

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Groups {
    #[serde(default)]
    release_groups: Vec<Group>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Group {
    id: String,
    title: String,
    first_release_date: Option<String>,
    #[serde(default)]
    artist_credit: Vec<Credit>,
    #[serde(default)]
    genres: Vec<Genre>,
    #[serde(default)]
    tags: Vec<Genre>,
    rating: Option<Rating>,
}

#[derive(Deserialize)]
struct Credit {
    name: String,
}

#[derive(Deserialize)]
struct Genre {
    name: String,
    #[serde(default)]
    count: i64,
}

#[derive(Deserialize)]
struct Rating {
    /// Out of five.
    value: Option<f32>,
}

impl Providers {
    /// MusicBrainz allows one request a second, and answers 503 both to clients that
    /// go faster and when it is busy.
    async fn musicbrainz<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<T> {
        for attempt in 1.. {
            {
                let mut next = self.musicbrainz_next.lock().await;
                tokio::time::sleep_until(*next).await;
                *next = Instant::now() + Duration::from_millis(1100);
            }
            let url = format!("{}/{path}", self.at.musicbrainz);
            match self.json(self.http.get(url).query(query).query(&[("fmt", "json")])).await {
                Err(Error::Status { status: StatusCode::SERVICE_UNAVAILABLE, .. }) if attempt < 4 => {
                    tokio::time::sleep(Duration::from_secs(2 * attempt)).await;
                }
                result => return result,
            }
        }
        unreachable!("the last attempt returns")
    }

    pub async fn album(&self, query: Query<'_>) -> Result<Option<Metadata>> {
        let tagged = query.external_ids.get("musicbrainz_release_group").filter(|id| is_mbid(id));
        let id = match tagged {
            Some(id) => id.clone(),
            None => {
                let mut search = format!("releasegroup:{}", quoted(query.title));
                if let Some(artist) = query.creator {
                    search += &format!(" AND artist:{}", quoted(artist));
                }
                let found: Groups =
                    self.musicbrainz("release-group", &[("query", &search), ("limit", "10")]).await?;
                let mut groups = found.release_groups;
                if let Some(artist) = query.creator.map(normalize) {
                    groups.retain(|g| {
                        g.artist_credit.iter().any(|c| normalize(&c.name) == artist)
                            || artist == "various artists"
                    });
                }
                // The year on a file is often that of a reissue, so it is not allowed to rule an album out.
                let hit = best(
                    groups,
                    query.title,
                    None,
                    |g| vec![g.title.clone()],
                    |g| year_of(g.first_release_date.as_deref()?),
                );
                match hit {
                    Some(group) => group.id,
                    None => return Ok(None),
                }
            }
        };
        let path = format!("release-group/{id}");
        let Some(group) = found(self.musicbrainz::<Group>(&path, &[("inc", "genres tags ratings")]).await)?
        else {
            return Ok(None);
        };
        let mut genres = if group.genres.is_empty() { group.tags } else { group.genres };
        genres.sort_by_key(|g| std::cmp::Reverse(g.count));
        Ok(Some(Metadata {
            title: None,
            overview: None,
            date: non_empty(group.first_release_date),
            genres: genres.into_iter().take(5).map(|g| g.name).collect(),
            rating: group.rating.and_then(|r| r.value).map(|r| r * 2.0),
            poster_url: Some(format!("{}/release-group/{id}/front-500", self.at.cover_art)),
            external_ids: BTreeMap::from([("musicbrainz_release_group".to_owned(), id)]),
            backdrop_url: None,
        }))
    }
}

fn is_mbid(id: &str) -> bool {
    id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// A phrase in Lucene's query syntax.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}
