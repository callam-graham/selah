//! Lookups against a local server that answers as the sites do. No network.

use std::collections::{BTreeMap, HashMap};

use axum::extract::{Path, Query as Params};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use selah_metadata::{Config, Endpoints, Providers, Query};
use serde_json::{Value, json};

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{address}")
}

fn providers(base: &str, tmdb_key: Option<&str>) -> Providers {
    let at = Endpoints {
        tmdb: base.into(),
        tmdb_images: format!("{base}/img"),
        tvmaze: base.into(),
        musicbrainz: base.into(),
        cover_art: base.into(),
        open_library: base.into(),
        open_library_covers: base.into(),
        itunes: base.into(),
    };
    let config =
        Config { tmdb_key: tmdb_key.map(Into::into), language: "en-US".into(), user_agent: "test".into() };
    Providers::with_endpoints(config, at).unwrap()
}

fn query<'a>(title: &'a str, year: Option<i32>, ids: &'a BTreeMap<String, String>) -> Query<'a> {
    Query { title, year, creator: None, external_ids: ids }
}

#[tokio::test]
async fn tmdb_movie_by_title_and_year() {
    let router = Router::new()
        .route(
            "/search/movie",
            get(|Params(p): Params<HashMap<String, String>>| async move {
                assert_eq!((p["query"].as_str(), p["api_key"].as_str()), ("Dune", "key"));
                Json(json!({"results": [
                    {"id": 1, "title": "Dune", "release_date": "1984-12-14"},
                    {"id": 2, "title": "Dune", "release_date": "2021-09-15"},
                ]}))
            }),
        )
        .route(
            "/movie/{id}",
            get(|Path(id): Path<u64>| async move {
                Json(json!({
                    "id": id, "title": "Dune", "release_date": "2021-09-15", "overview": "Sand.",
                    "vote_average": 7.8, "genres": [{"id": 1, "name": "Science Fiction"}],
                    "poster_path": "/p.jpg", "backdrop_path": null, "imdb_id": "tt1160419",
                }))
            }),
        );
    let base = serve(router).await;
    let ids = BTreeMap::new();
    let film = providers(&base, Some("key")).movie(query("Dune", Some(2021), &ids)).await.unwrap().unwrap();
    assert_eq!(film.external_ids["tmdb"], "2");
    assert_eq!(film.external_ids["imdb"], "tt1160419");
    assert_eq!(film.genres, ["Science Fiction"]);
    assert_eq!(film.poster_url, Some(format!("{base}/img/w500/p.jpg")));

    // Without a key there is nowhere to look.
    assert_eq!(providers(&base, None).movie(query("Dune", None, &ids)).await.unwrap(), None);
}

#[tokio::test]
async fn tmdb_show_fetches_only_the_seasons_asked_for() {
    let router = Router::new()
        .route(
            "/tv/{id}",
            get(|| async {
                Json(json!({
                    "id": 1438, "name": "The Wire", "first_air_date": "2002-06-02",
                    "external_ids": {"imdb_id": "tt0306414", "tvdb_id": 79126},
                    "seasons": [{"season_number": 0}, {"season_number": 1}, {"season_number": 2}],
                }))
            }),
        )
        .route(
            "/tv/{id}/season/{n}",
            get(|Path((_, n)): Path<(u64, u32)>| async move {
                assert_eq!(n, 1, "season 3 does not exist, and the others were not asked for");
                Json(json!({"season_number": 1, "name": "Season 1", "episodes": [
                    {"episode_number": 1, "name": "The Target", "air_date": "2002-06-02", "still_path": "/s.jpg"},
                ]}))
            }),
        );
    let base = serve(router).await;
    let ids = BTreeMap::from([("tmdb".to_owned(), "1438".to_owned())]);
    let show = providers(&base, Some("key")).show(query("x", None, &ids), &[1, 3]).await.unwrap().unwrap();
    assert_eq!(show.show.external_ids["tvdb"], "79126");
    assert_eq!(show.episodes[&(1, 1)].title.as_deref(), Some("The Target"));
}

#[tokio::test]
async fn tvmaze_is_used_without_a_key() {
    let router = Router::new()
        .route("/search/shows", get(|| async { Json(json!([{"show": {"id": 179, "name": "The Wire"}}])) }))
        .route(
            "/shows/{id}",
            get(|| async {
                Json(json!({
                    "id": 179, "name": "The Wire", "summary": "<p>Baltimore.</p>", "premiered": "2002-06-02",
                    "externals": {"imdb": "tt0306414", "thetvdb": null}, "rating": {"average": 9.3},
                    "_embedded": {
                        "seasons": [{"number": 1, "premiereDate": "2002-06-02", "image": null}],
                        "episodes": [{"season": 1, "number": 1, "name": "The Target"},
                                     {"season": 1, "number": null, "name": "Special"}],
                    },
                }))
            }),
        );
    let base = serve(router).await;
    let ids = BTreeMap::new();
    let show = providers(&base, None).show(query("the wire", Some(2002), &ids), &[1]).await.unwrap().unwrap();
    assert_eq!(show.show.overview.as_deref(), Some("Baltimore."));
    assert_eq!(show.episodes.len(), 1);
}

#[tokio::test]
async fn albums_must_be_by_the_artist() {
    let router = Router::new()
        .route(
            "/release-group",
            get(|| async {
                Json(json!({"release-groups": [
                    {"id": "a", "title": "Blue", "artist-credit": [{"name": "Somebody Else"}]},
                    {"id": "b", "title": "Blue", "artist-credit": [{"name": "Joni Mitchell"}]},
                ]}))
            }),
        )
        .route(
            "/release-group/{id}",
            get(|Path(id): Path<String>| async move {
                Json(json!({"id": id, "title": "Blue", "first-release-date": "1971-06-22",
                    "genres": [{"name": "pop", "count": 1}, {"name": "folk", "count": 9}]}))
            }),
        );
    let base = serve(router).await;
    let ids = BTreeMap::new();
    let q = Query { title: "Blue", year: None, creator: Some("Joni Mitchell"), external_ids: &ids };
    let album = providers(&base, None).album(q).await.unwrap().unwrap();
    assert_eq!(album.external_ids["musicbrainz_release_group"], "b");
    assert_eq!(album.genres, ["folk", "pop"]);
    let q = Query { creator: Some("Nobody"), ..q };
    assert_eq!(providers(&base, None).album(q).await.unwrap(), None);
}

#[tokio::test]
async fn audiobooks_from_open_library() {
    let router = Router::new()
        .route(
            "/search.json",
            get(|| async {
                Json(json!({"docs": [{"key": "/works/OL1W", "title": "The Hobbit", "cover_i": 5,
                    "author_name": ["J.R.R. Tolkien"], "first_publish_year": 1937}]}))
            }),
        )
        .route(
            "/works/{key}",
            get(|| async { Json(json!({"description": {"type": "t", "value": "A hole."}})) }),
        );
    let base = serve(router).await;
    let ids = BTreeMap::new();
    let q = Query { title: "The Hobbit", year: None, creator: Some("J. R. R. Tolkien"), external_ids: &ids };
    let book = providers(&base, None).audiobook(q).await.unwrap().unwrap();
    assert_eq!(book.overview.as_deref(), Some("A hole."));
    assert_eq!(book.external_ids["openlibrary"], "OL1W");
}

#[tokio::test]
async fn errors_are_not_mistaken_for_no_match() {
    let router = Router::new().fallback(|| async { (StatusCode::TOO_MANY_REQUESTS, Json(Value::Null)) });
    let base = serve(router).await;
    let ids = BTreeMap::new();
    assert!(providers(&base, None).show(query("x", None, &ids), &[]).await.is_err());
}

#[tokio::test]
async fn images_must_be_images() {
    let router = Router::new()
        .route("/ok", get(|| async { ([("content-type", "image/png")], "png") }))
        .route("/svg", get(|| async { ([("content-type", "image/svg+xml")], "<svg/>") }));
    let base = serve(router).await;
    let p = providers(&base, None);
    assert_eq!(p.image(&format!("{base}/ok")).await.unwrap().1, "image/png");
    assert!(p.image(&format!("{base}/svg")).await.is_err());
}
