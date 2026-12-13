//! Open Library, for audiobooks.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::matching::{is_title, normalize};
use crate::{Metadata, Providers, Query, Result, found, non_empty};

#[derive(Deserialize)]
struct Search {
    #[serde(default)]
    docs: Vec<Doc>,
}

#[derive(Deserialize)]
struct Doc {
    /// `/works/OL45883W`
    key: String,
    title: String,
    #[serde(default)]
    author_name: Vec<String>,
    first_publish_year: Option<i32>,
    cover_i: Option<i64>,
    ratings_average: Option<f32>,
    #[serde(default)]
    edition_count: u32,
}

#[derive(Deserialize)]
struct Work {
    description: Option<Description>,
    #[serde(default)]
    subjects: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Description {
    Plain(String),
    Typed { value: String },
}

impl Providers {
    pub async fn audiobook(&self, query: Query<'_>) -> Result<Option<Metadata>> {
        let base = &self.at.open_library;
        let mut request = self.http.get(format!("{base}/search.json")).query(&[
            ("title", query.title),
            ("limit", "20"),
            ("fields", "key,title,author_name,first_publish_year,cover_i,ratings_average,edition_count"),
        ]);
        if let Some(author) = query.creator {
            request = request.query(&[("author", author)]);
        }
        let mut docs = self.json::<Search>(request).await?.docs;
        if let Some(author) = query.creator.map(normalize) {
            // Compare surnames: `J.R.R. Tolkien` and `John Ronald Reuel Tolkien` are the same person.
            let surname = author.split(' ').next_back().unwrap_or_default().to_owned();
            docs.retain(|d| d.author_name.iter().any(|a| normalize(a).split(' ').any(|w| w == surname)));
        }
        // A classic has many stray entries for single editions; the work itself has the most editions.
        // The year is no help: on an audiobook it is usually that of the recording.
        docs.retain(|d| is_title(&d.title, query.title));
        let Some(doc) = docs.into_iter().max_by_key(|d| d.edition_count) else { return Ok(None) };
        let work = found(self.json::<Work>(self.http.get(format!("{base}{}.json", doc.key))).await)?;
        let (description, subjects) = work.map_or((None, Vec::new()), |w| (w.description, w.subjects));
        Ok(Some(Metadata {
            title: None,
            overview: non_empty(description.map(|d| match d {
                Description::Plain(text) | Description::Typed { value: text } => text,
            })),
            date: doc.first_publish_year.map(|y| y.to_string()),
            genres: subjects.into_iter().filter(|s| s.len() < 30 && !s.contains(':')).take(5).collect(),
            rating: doc.ratings_average.map(|r| r * 2.0),
            external_ids: BTreeMap::from([(
                "openlibrary".to_owned(),
                doc.key.rsplit('/').next().unwrap_or_default().to_owned(),
            )]),
            poster_url: doc
                .cover_i
                .filter(|id| *id > 0)
                .map(|id| format!("{}/b/id/{id}-L.jpg", self.at.open_library_covers)),
            backdrop_url: None,
        }))
    }
}
