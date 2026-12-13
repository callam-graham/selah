//! Finding and reading podcasts.

use selah_protocol::PodcastResult;
use serde::Deserialize;

use crate::feed::{self, Feed};
use crate::{Providers, Result, check, read_limited};

#[derive(Deserialize)]
struct Search {
    results: Vec<Hit>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hit {
    collection_name: Option<String>,
    artist_name: Option<String>,
    feed_url: Option<String>,
    artwork_url600: Option<String>,
}

impl Providers {
    pub async fn search_podcasts(&self, term: &str) -> Result<Vec<PodcastResult>> {
        let request = self.http.get(format!("{}/search", self.at.itunes)).query(&[
            ("media", "podcast"),
            ("limit", "25"),
            ("term", term),
        ]);
        let found: Search = self.json(request).await?;
        Ok(found
            .results
            .into_iter()
            .filter_map(|h| {
                Some(PodcastResult {
                    title: h.collection_name?,
                    author: h.artist_name,
                    feed_url: h.feed_url?,
                    artwork_url: h.artwork_url600,
                })
            })
            .collect())
    }

    pub async fn feed(&self, url: &str) -> Result<Feed> {
        let body = read_limited(check(self.http.get(url).send().await?)?).await?;
        feed::parse(&body)
    }
}
