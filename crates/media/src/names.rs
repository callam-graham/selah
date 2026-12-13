//! Titles, years, identifiers and episode numbers from file and folder names.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

macro_rules! regex {
    ($pattern:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).expect("valid pattern"));
        &*RE
    }};
}

/// `Blade Runner (1982) [tmdbid-78]`
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TitleYear {
    pub title: String,
    pub year: Option<i32>,
    pub external_ids: BTreeMap<String, String>,
}

pub fn title_year(name: &str) -> TitleYear {
    let mut external_ids = BTreeMap::new();
    for c in
        regex!(r"(?i)[\[{](tmdb|tvdb|imdb|tvmaze|musicbrainz)(?:id)?[-=]([\w-]+)[\]}]").captures_iter(name)
    {
        external_ids.insert(c[1].to_ascii_lowercase(), c[2].to_owned());
    }
    // Everything else in brackets is a release group or a quality.
    let name = regex!(r"\[[^\]]*\]|\{[^}]*\}").replace_all(name, " ");

    let (title, year) = if let Some(c) = regex!(r"^(.+?)\s*\((\d{4})\)").captures(&name) {
        (c[1].to_owned(), c[2].parse().ok())
    } else if let Some(c) = regex!(r"^(.+?)[. _]((?:19|20)\d{2})(?:[. _]|$)").captures(&name) {
        // Scene names: `Blade.Runner.1982.1080p.BluRay`.
        (c[1].to_owned(), c[2].parse().ok())
    } else {
        (name.into_owned(), None)
    };
    TitleYear { title: clean(&title), year, external_ids }
}

/// Dots and underscores to spaces, unless the name already has spaces.
fn clean(title: &str) -> String {
    let spaced = if title.trim().contains(' ') { title.to_owned() } else { title.replace(['.', '_'], " ") };
    let collapsed = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_matches([' ', '-']).to_owned();
    if trimmed.is_empty() { title.trim().to_owned() } else { trimmed }
}

/// For sorting: lower case, without a leading article.
pub fn sort_title(title: &str) -> String {
    let lower = title.to_lowercase();
    for article in ["the ", "a ", "an "] {
        if let Some(rest) = lower.strip_prefix(article)
            && !rest.is_empty()
        {
            return rest.to_owned();
        }
    }
    lower
}

/// The show's name in an episode's file name: `The Wire` in `The Wire S01E02`.
pub fn show_of_episode(stem: &str) -> Option<TitleYear> {
    let at = regex!(r"(?i)(?:^|[. _-])(?:s\d{1,4}[. _-]*e\d{1,4}|\d{1,2}x\d{1,3}\b)").find(stem)?.start();
    (at > 0).then(|| title_year(&stem[..at]))
}

#[derive(Clone, Debug, PartialEq)]
pub struct EpisodeName {
    pub season: Option<u32>,
    pub episode: u32,
    pub title: Option<String>,
}

/// `Show S01E02 - Title`, `Show 1x02 Title`, or inside a season folder
/// `Episode 2` and `02 - Title`.
pub fn episode(stem: &str) -> Option<EpisodeName> {
    let after = |end: usize| {
        let rest = regex!(r"\[[^\]]*\]").replace_all(&stem[end..], " ");
        let rest = rest.trim_start_matches([' ', '-', '.', '_']);
        // What follows in a scene name is the release, not a title.
        let cut = regex!(
            r"(?i)\b(480p|576p|720p|1080[pi]|2160p|web-?dl|webrip|blu-?ray|bdrip|hdtv|x26[45]|h\.?26[45])\b"
        )
        .find(rest)
        .map_or(rest.len(), |m| m.start());
        let title = clean(&rest[..cut]);
        (!title.is_empty()).then_some(title)
    };
    let number = |s: &str| s.parse::<u32>().ok();

    if let Some(c) =
        regex!(r"(?i)(?:^|[^a-z0-9])s(\d{1,4})[. _-]*e(\d{1,4})(?:[. _-]*e?\d{1,4}\b)*").captures(stem)
    {
        let end = regex!(r"(?i)s\d{1,4}[. _-]*e\d{1,4}(?:-?e\d{1,4}|-\d{1,4}\b)*").find(stem)?.end();
        return Some(EpisodeName { season: number(&c[1]), episode: number(&c[2])?, title: after(end) });
    }
    if let Some(c) = regex!(r"(?:^|[^0-9a-zA-Z])(\d{1,2})x(\d{1,3})\b").captures(stem) {
        return Some(EpisodeName {
            season: number(&c[1]),
            episode: number(&c[2])?,
            title: after(c.get(0)?.end()),
        });
    }
    if let Some(c) = regex!(r"(?i)^(?:episode|ep\.?|e)?\s*(\d{1,3})(?:\b|_)").captures(stem) {
        return Some(EpisodeName { season: None, episode: number(&c[1])?, title: after(c.get(0)?.end()) });
    }
    None
}

/// `Season 01`, `S01`, `Series 1`, `Specials`.
pub fn season_folder(name: &str) -> Option<u32> {
    if name.eq_ignore_ascii_case("specials") {
        return Some(0);
    }
    regex!(r"(?i)^(?:season|series|staffel|s)[ ._-]*(\d{1,4})\b")
        .captures(name)?
        .get(1)?
        .as_str()
        .parse()
        .ok()
}

/// `CD 1`, `Disc 2`.
pub fn disc_folder(name: &str) -> Option<u32> {
    regex!(r"(?i)^(?:cd|disc|disk)[ ._-]*(\d{1,2})\b").captures(name)?.get(1)?.as_str().parse().ok()
}

/// `01 - Title`, `1-03 Title`, `03. Title`: the number and the rest.
pub fn numbered(stem: &str) -> (Option<u32>, String) {
    match regex!(r"^(?:\d{1,2}-)?(\d{1,3})(?:\s*[-._]\s*|\s+)(\S.*)$").captures(stem) {
        Some(c) => (c[1].parse().ok(), clean(&c[2])),
        None => (None, clean(stem)),
    }
}

/// A leading date, `2024-05-01 - Title` or `20240501_120000`: the date as ISO 8601 and the rest.
pub fn dated(stem: &str) -> (Option<String>, String) {
    let Some(c) =
        regex!(r"^(?:VID[_-]|PXL_|IMG[_-])?(\d{4})[-_.]?(\d{2})[-_.]?(\d{2})(?:\D|$)").captures(stem)
    else {
        return (None, clean(stem));
    };
    let (year, month, day): (u32, u32, u32) = match (c[1].parse(), c[2].parse(), c[3].parse()) {
        (Ok(y), Ok(m), Ok(d)) => (y, m, d),
        _ => return (None, clean(stem)),
    };
    if !(1880..2200).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return (None, clean(stem));
    }
    let end = c.get(3).map_or(0, |m| m.end());
    let rest = clean(stem[end..].trim_start_matches([' ', '-', '_', '.']));
    let title = if rest.chars().any(char::is_alphabetic) { rest } else { clean(stem) };
    (Some(format!("{year:04}-{month:02}-{day:02}")), title)
}

/// Folders and suffixes Jellyfin uses for trailers and other extras. They are
/// not library items in their own right.
pub fn is_extra(name: &str) -> bool {
    regex!(
        r"(?i)^(?:extras?|trailers?|featurettes?|behind the scenes|deleted scenes|interviews|scenes|shorts|samples?|other|backdrops|theme-music)$"
    )
    .is_match(name)
}

/// Only with a separator nobody uses in a title, so `The Interview` is a film.
pub fn is_extra_file(stem: &str) -> bool {
    regex!(
        r"(?i)(?:^(?:sample|trailer)$|[-._ ](?:trailer|sample)$|-(?:featurette|behindthescenes|deleted|interview|scene|short|other)$)"
    )
    .is_match(stem)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ty(title: &str, year: Option<i32>) -> TitleYear {
        TitleYear { title: title.into(), year, ..Default::default() }
    }

    #[test]
    fn films() {
        assert_eq!(title_year("Blade Runner (1982)"), ty("Blade Runner", Some(1982)));
        assert_eq!(title_year("Blade Runner (1982) - 2160p"), ty("Blade Runner", Some(1982)));
        assert_eq!(title_year("2001 A Space Odyssey (1968)"), ty("2001 A Space Odyssey", Some(1968)));
        assert_eq!(title_year("1917 (2019)"), ty("1917", Some(2019)));
        assert_eq!(title_year("Blade.Runner.1982.1080p.BluRay.x264"), ty("Blade Runner", Some(1982)));
        assert_eq!(title_year("Mr. Nobody"), ty("Mr. Nobody", None));
        assert_eq!(title_year("2012"), ty("2012", None));
        let ids = title_year("Dune (2021) [tmdbid-438631] [1080p]");
        assert_eq!((ids.title.as_str(), ids.year), ("Dune", Some(2021)));
        assert_eq!(ids.external_ids["tmdb"], "438631");
        assert_eq!(title_year("Dune {imdb-tt1160419}").external_ids["imdb"], "tt1160419");
    }

    #[test]
    fn episodes() {
        let ep =
            |s, e, t: Option<&str>| Some(EpisodeName { season: s, episode: e, title: t.map(Into::into) });
        assert_eq!(episode("The Wire S01E02 - The Detail"), ep(Some(1), 2, Some("The Detail")));
        assert_eq!(episode("The.Wire.s01e02.The.Detail.720p.BluRay"), ep(Some(1), 2, Some("The Detail")));
        assert_eq!(episode("The Wire S01E02"), ep(Some(1), 2, None));
        assert_eq!(episode("Lost S01E01-E02 Pilot"), ep(Some(1), 1, Some("Pilot")));
        assert_eq!(episode("The Wire 3x11 Middle Ground"), ep(Some(3), 11, Some("Middle Ground")));
        assert_eq!(episode("Episode 4"), ep(None, 4, None));
        assert_eq!(episode("04 - Hamsterdam"), ep(None, 4, Some("Hamsterdam")));
        assert_eq!(episode("Interview with the cast"), None);
        assert_eq!(show_of_episode("The.Wire.S01E02.The.Detail").unwrap().title, "The Wire");
        assert_eq!(show_of_episode("S01E02"), None);
    }

    #[test]
    fn folders() {
        assert_eq!(season_folder("Season 01"), Some(1));
        assert_eq!(season_folder("Season 2 (2009)"), Some(2));
        assert_eq!(season_folder("S03"), Some(3));
        assert_eq!(season_folder("Specials"), Some(0));
        assert_eq!(season_folder("Seasoning"), None);
        assert_eq!(disc_folder("CD2"), Some(2));
        assert_eq!(disc_folder("Disc 1"), Some(1));
        assert_eq!(disc_folder("Discovery"), None);
    }

    #[test]
    fn numbers_and_dates() {
        assert_eq!(numbered("01 - So What"), (Some(1), "So What".into()));
        assert_eq!(numbered("2-03 Blue in Green"), (Some(3), "Blue in Green".into()));
        assert_eq!(numbered("So What"), (None, "So What".into()));
        assert_eq!(dated("2024-05-01 - Beach"), (Some("2024-05-01".into()), "Beach".into()));
        assert_eq!(dated("VID_20240501_120000").0, Some("2024-05-01".into()));
        assert_eq!(dated("Beach day"), (None, "Beach day".into()));
        assert_eq!(dated("99999999 x").0, None);
    }

    #[test]
    fn sorting_ignores_articles() {
        assert_eq!(sort_title("The Wire"), "wire");
        assert_eq!(sort_title("A.I."), "a.i.");
        assert_eq!(sort_title("The"), "the");
    }

    #[test]
    fn extras() {
        assert!(is_extra("Behind The Scenes"));
        assert!(!is_extra("Other People (2016)"));
        assert!(is_extra_file("Dune (2021)-trailer"));
        assert!(!is_extra_file("The Interview"));
        assert!(!is_extra_file("Trailer Park Boys S01E01"));
    }
}
