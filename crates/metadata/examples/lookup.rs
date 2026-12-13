//! Try a lookup against the real sites:
//! `cargo run -p selah-metadata --example lookup -- (movie|show|album|audiobook|podcast) TITLE [YEAR|CREATOR]`
//! TMDB_KEY is used if it is set.

use std::collections::BTreeMap;

use selah_metadata::{Config, Providers, Query};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [kind, title, rest @ ..] = &args[..] else {
        return Err("usage: lookup KIND TITLE [YEAR|CREATOR]".into());
    };
    let providers = Providers::new(Config {
        tmdb_key: std::env::var("TMDB_KEY").ok(),
        language: "en-US".into(),
        user_agent: "media-metadata-lookup/0.1".into(),
    })?;
    let ids = BTreeMap::new();
    let extra = rest.first().map(String::as_str);
    let query = Query {
        title,
        year: extra.and_then(|y| y.parse().ok()),
        creator: extra.filter(|e| e.parse::<i32>().is_err()),
        external_ids: &ids,
    };
    match kind.as_str() {
        "movie" => println!("{:#?}", providers.movie(query).await?),
        "show" => {
            let show = providers.show(query, &[1]).await?;
            println!("{:#?}", show.as_ref().map(|s| &s.show));
            for ((season, episode), m) in show.iter().flat_map(|s| &s.episodes).take(5) {
                println!("S{season:02}E{episode:02} {}", m.title.as_deref().unwrap_or_default());
            }
        }
        "album" => println!("{:#?}", providers.album(query).await?),
        "audiobook" => println!("{:#?}", providers.audiobook(query).await?),
        "podcast" => {
            for hit in providers.search_podcasts(title).await?.iter().take(5) {
                println!("{} <{}>", hit.title, hit.feed_url);
            }
        }
        other => return Err(format!("unknown kind {other}").into()),
    }
    Ok(())
}
