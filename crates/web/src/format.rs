//! Numbers and dates for people.

use selah_protocol::{Item, ItemKind};

/// `3:07` or `1:02:03`
pub fn clock(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// `1 h 52 min`
pub fn length(ms: u64) -> String {
    let minutes = (ms + 30_000) / 60_000;
    match (minutes / 60, minutes % 60) {
        (0, 0) => "under a minute".into(),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// The line under an item's title on a card.
pub fn subtitle(item: &Item) -> String {
    let year = item.year.map(|y| y.to_string());
    match item.kind {
        ItemKind::Episode => {
            let number = match (item.group_index, item.index) {
                (Some(s), Some(e)) => format!("S{s} E{e}"),
                _ => String::new(),
            };
            [item.byline.clone().unwrap_or_default(), number].join(" · ")
        }
        ItemKind::PodcastEpisode => item.byline.clone().or(item.date.clone()).unwrap_or_default(),
        ItemKind::HomeVideo => item.date.clone().unwrap_or_default(),
        _ => item.byline.clone().into_iter().chain(year).collect::<Vec<_>>().join(" · "),
    }
}

pub fn kind_name(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Movie => "Film",
        ItemKind::Show => "Show",
        ItemKind::Season => "Season",
        ItemKind::Episode => "Episode",
        ItemKind::Artist => "Artist",
        ItemKind::Album => "Album",
        ItemKind::Track => "Track",
        ItemKind::HomeVideo => "Home video",
        ItemKind::Podcast => "Podcast",
        ItemKind::PodcastEpisode => "Podcast episode",
        ItemKind::Audiobook => "Audiobook",
        ItemKind::AudiobookPart => "Audiobook part",
    }
}
