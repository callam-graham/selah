//! TVmaze, for shows when there is no TMDB key.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::matching::{best, year_of};
use crate::{Metadata, Providers, Query, Result, ShowMetadata, found, non_empty};

#[derive(Deserialize)]
struct Hit {
    show: Show,
}

#[derive(Deserialize)]
struct Show {
    id: u64,
    name: String,
    premiered: Option<String>,
    summary: Option<String>,
    #[serde(default)]
    genres: Vec<String>,
    rating: Option<Rating>,
    image: Option<Image>,
    #[serde(default)]
    externals: Externals,
    #[serde(rename = "_embedded")]
    embedded: Option<Embedded>,
}

#[derive(Deserialize)]
struct Rating {
    average: Option<f32>,
}

#[derive(Deserialize)]
struct Image {
    medium: Option<String>,
    original: Option<String>,
}

#[derive(Default, Deserialize)]
struct Externals {
    imdb: Option<String>,
    thetvdb: Option<u64>,
}

#[derive(Deserialize)]
struct Embedded {
    #[serde(default)]
    episodes: Vec<Episode>,
    #[serde(default)]
    seasons: Vec<Season>,
}

#[derive(Deserialize)]
struct Season {
    number: u32,
    #[serde(rename = "premiereDate")]
    premiere_date: Option<String>,
    summary: Option<String>,
    image: Option<Image>,
}

#[derive(Deserialize)]
struct Episode {
    season: u32,
    number: Option<u32>,
    name: Option<String>,
    airdate: Option<String>,
    summary: Option<String>,
    rating: Option<Rating>,
    image: Option<Image>,
}

impl Providers {
    pub(crate) async fn tvmaze_show(&self, query: Query<'_>) -> Result<Option<ShowMetadata>> {
        let base = &self.at.tvmaze;
        let id = match query.external_ids.get("tvmaze").and_then(|id| id.parse().ok()) {
            Some(id) => id,
            None => {
                let request = self.http.get(format!("{base}/search/shows")).query(&[("q", query.title)]);
                let hits: Vec<Hit> = self.json(request).await?;
                let hit = best(
                    hits,
                    query.title,
                    query.year,
                    |h| vec![h.show.name.clone()],
                    |h| year_of(h.show.premiered.as_deref()?),
                );
                match hit {
                    Some(hit) => hit.show.id,
                    None => return Ok(None),
                }
            }
        };
        let request = self
            .http
            .get(format!("{base}/shows/{id}"))
            .query(&[("embed[]", "episodes"), ("embed[]", "seasons")]);
        let Some(show) = found(self.json::<Show>(request).await)? else { return Ok(None) };

        let mut external_ids = BTreeMap::from([("tvmaze".to_owned(), show.id.to_string())]);
        if let Some(id) = non_empty(show.externals.imdb) {
            external_ids.insert("imdb".into(), id);
        }
        if let Some(id) = show.externals.thetvdb {
            external_ids.insert("tvdb".into(), id.to_string());
        }
        let mut out = ShowMetadata {
            show: Metadata {
                title: Some(show.name),
                overview: show.summary.as_deref().and_then(crate::text::plain_text),
                date: non_empty(show.premiered),
                genres: show.genres,
                rating: show.rating.and_then(|r| r.average),
                external_ids,
                poster_url: poster(show.image),
                backdrop_url: None,
            },
            ..Default::default()
        };
        let Some(embedded) = show.embedded else { return Ok(Some(out)) };
        for s in embedded.seasons {
            let season = Metadata {
                overview: s.summary.as_deref().and_then(crate::text::plain_text),
                date: non_empty(s.premiere_date),
                poster_url: poster(s.image),
                ..Default::default()
            };
            out.seasons.insert(s.number, season);
        }
        for e in embedded.episodes {
            // Specials have no number here, so they cannot be matched to files.
            let Some(number) = e.number else { continue };
            let episode = Metadata {
                title: non_empty(e.name),
                overview: e.summary.as_deref().and_then(crate::text::plain_text),
                date: non_empty(e.airdate),
                rating: e.rating.and_then(|r| r.average),
                poster_url: e.image.and_then(|i| i.medium.or(i.original)),
                ..Default::default()
            };
            out.episodes.insert((e.season, number), episode);
        }
        Ok(Some(out))
    }
}

fn poster(image: Option<Image>) -> Option<String> {
    image.and_then(|i| i.original.or(i.medium))
}
