//! The Movie Database, API version 3.

use std::collections::BTreeMap;

use reqwest::RequestBuilder;
use serde::Deserialize;

use crate::matching::{best, year_of};
use crate::{Metadata, Providers, Query, Result, ShowMetadata, found, non_empty};

#[derive(Deserialize)]
struct Results<T> {
    results: Vec<T>,
}

/// A search result or a film's or show's details: TMDB uses the same names for both.
#[derive(Deserialize)]
struct Entry {
    id: u64,
    #[serde(alias = "name")]
    title: Option<String>,
    #[serde(alias = "original_name")]
    original_title: Option<String>,
    #[serde(alias = "first_air_date")]
    release_date: Option<String>,
    overview: Option<String>,
    vote_average: Option<f32>,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    #[serde(default)]
    genres: Vec<Genre>,
    #[serde(default)]
    external_ids: ExternalIds,
    imdb_id: Option<String>,
    #[serde(default)]
    seasons: Vec<Season>,
}

#[derive(Deserialize)]
struct Genre {
    name: String,
}

#[derive(Default, Deserialize)]
struct ExternalIds {
    imdb_id: Option<String>,
    tvdb_id: Option<u64>,
}

#[derive(Deserialize)]
struct Season {
    season_number: u32,
    name: Option<String>,
    overview: Option<String>,
    air_date: Option<String>,
    poster_path: Option<String>,
    #[serde(default)]
    episodes: Vec<Episode>,
}

#[derive(Deserialize)]
struct Episode {
    episode_number: u32,
    name: Option<String>,
    overview: Option<String>,
    air_date: Option<String>,
    vote_average: Option<f32>,
    still_path: Option<String>,
}

#[derive(Deserialize)]
struct Found {
    #[serde(default)]
    movie_results: Vec<Entry>,
    #[serde(default)]
    tv_results: Vec<Entry>,
}

impl Providers {
    fn tmdb(&self, key: &str, path: &str) -> RequestBuilder {
        let request =
            self.http.get(format!("{}/{path}", self.at.tmdb)).query(&[("language", &self.language)]);
        // TMDB gives out both a short key and a long token (a JWT); either will do.
        if key.len() > 64 { request.bearer_auth(key) } else { request.query(&[("api_key", key)]) }
    }

    fn tmdb_image(&self, size: &str, path: &Option<String>) -> Option<String> {
        path.as_ref().map(|p| format!("{}/{size}{p}", self.at.tmdb_images))
    }

    async fn tmdb_id(&self, key: &str, kind: &str, query: Query<'_>) -> Result<Option<u64>> {
        if let Some(id) = query.external_ids.get("tmdb").and_then(|id| id.parse().ok()) {
            return Ok(Some(id));
        }
        for (name, source) in [("imdb", "imdb_id"), ("tvdb", "tvdb_id")] {
            // The identifier comes from a file name, so it is checked before it goes into a path.
            let Some(id) =
                query.external_ids.get(name).filter(|id| id.chars().all(|c| c.is_ascii_alphanumeric()))
            else {
                continue;
            };
            let found: Found = self
                .json(self.tmdb(key, &format!("find/{id}")).query(&[("external_source", source)]))
                .await?;
            let results = if kind == "movie" { found.movie_results } else { found.tv_results };
            if let Some(entry) = results.first() {
                return Ok(Some(entry.id));
            }
        }
        // The year is not sent, because TMDB matches it exactly; `best` allows for a year's difference.
        let found: Results<Entry> =
            self.json(self.tmdb(key, &format!("search/{kind}")).query(&[("query", query.title)])).await?;
        let mut hit = pick(found.results, query);
        if let (None, Some(year)) = (&hit, query.year) {
            // A common title can be beyond the first page.
            let name = if kind == "movie" { "year" } else { "first_air_date_year" };
            let request = self.tmdb(key, &format!("search/{kind}"));
            let found: Results<Entry> =
                self.json(request.query(&[("query", query.title), (name, &year.to_string())])).await?;
            hit = pick(found.results, query);
        }
        Ok(hit.map(|e| e.id))
    }

    pub(crate) async fn tmdb_movie(&self, key: &str, query: Query<'_>) -> Result<Option<Metadata>> {
        let Some(id) = self.tmdb_id(key, "movie", query).await? else { return Ok(None) };
        let entry = found(self.json::<Entry>(self.tmdb(key, &format!("movie/{id}"))).await)?;
        Ok(entry.map(|e| self.tmdb_entry(e)))
    }

    pub(crate) async fn tmdb_show(
        &self,
        key: &str,
        query: Query<'_>,
        seasons: &[u32],
    ) -> Result<Option<ShowMetadata>> {
        let Some(id) = self.tmdb_id(key, "tv", query).await? else { return Ok(None) };
        let request = self.tmdb(key, &format!("tv/{id}")).query(&[("append_to_response", "external_ids")]);
        let Some(mut entry) = found(self.json::<Entry>(request).await)? else { return Ok(None) };
        let known: Vec<u32> = std::mem::take(&mut entry.seasons).iter().map(|s| s.season_number).collect();
        let mut out = ShowMetadata { show: self.tmdb_entry(entry), ..Default::default() };
        for number in seasons.iter().filter(|s| known.contains(s)) {
            let request = self.tmdb(key, &format!("tv/{id}/season/{number}"));
            let Some(season) = found(self.json::<Season>(request).await)? else { continue };
            for e in &season.episodes {
                let episode = Metadata {
                    title: non_empty(e.name.clone()),
                    overview: non_empty(e.overview.clone()),
                    date: non_empty(e.air_date.clone()),
                    rating: e.vote_average.filter(|r| *r > 0.0),
                    poster_url: self.tmdb_image("w300", &e.still_path),
                    ..Default::default()
                };
                out.episodes.insert((season.season_number, e.episode_number), episode);
            }
            let metadata = Metadata {
                title: non_empty(season.name),
                overview: non_empty(season.overview),
                date: non_empty(season.air_date),
                poster_url: self.tmdb_image("w500", &season.poster_path),
                ..Default::default()
            };
            out.seasons.insert(season.season_number, metadata);
        }
        Ok(Some(out))
    }

    fn tmdb_entry(&self, e: Entry) -> Metadata {
        let mut external_ids = BTreeMap::from([("tmdb".to_owned(), e.id.to_string())]);
        if let Some(id) = non_empty(e.imdb_id.or(e.external_ids.imdb_id)) {
            external_ids.insert("imdb".into(), id);
        }
        if let Some(id) = e.external_ids.tvdb_id {
            external_ids.insert("tvdb".into(), id.to_string());
        }
        Metadata {
            title: non_empty(e.title),
            overview: non_empty(e.overview),
            date: non_empty(e.release_date),
            genres: e.genres.into_iter().map(|g| g.name).collect(),
            rating: e.vote_average.filter(|r| *r > 0.0),
            external_ids,
            poster_url: self.tmdb_image("w500", &e.poster_path),
            backdrop_url: self.tmdb_image("w1280", &e.backdrop_path),
        }
    }
}

fn pick(results: Vec<Entry>, query: Query<'_>) -> Option<Entry> {
    best(
        results,
        query.title,
        query.year,
        |e| e.title.iter().chain(&e.original_title).cloned().collect(),
        |e| year_of(e.release_date.as_deref()?),
    )
}
