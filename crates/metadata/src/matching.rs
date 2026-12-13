//! Decides whether a search result is the work that was asked for.

/// Letters and digits only, lower case, `&` as `and`, without a leading article.
pub fn normalize(title: &str) -> String {
    let lower = title.to_lowercase().replace('&', " and ");
    let words: Vec<String> = lower
        .split(|c: char| c.is_whitespace() || matches!(c, '-' | '–' | '—' | ':' | '/' | '_'))
        .map(|w| w.chars().filter(|c| c.is_alphanumeric()).map(fold).collect::<String>())
        .filter(|w| !w.is_empty())
        .collect();
    let words = match words.split_first() {
        Some((first, rest)) if !rest.is_empty() && matches!(first.as_str(), "the" | "a" | "an") => rest,
        _ => &words[..],
    };
    words.join(" ")
}

fn fold(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ě' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ī' => 'i',
        'ñ' | 'ń' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' => 'o',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' => 'u',
        'ý' | 'ÿ' => 'y',
        'š' | 'ś' => 's',
        'ž' => 'z',
        c => c,
    }
}

/// Whether two titles are the same, allowing one to have a subtitle the other lacks.
pub fn is_title(candidate: &str, wanted: &str) -> bool {
    title_score(&normalize(candidate), &normalize(wanted)).is_some()
}

fn title_score(candidate: &str, wanted: &str) -> Option<u32> {
    if candidate == wanted {
        Some(4)
    } else if candidate.starts_with(&format!("{wanted} ")) || wanted.starts_with(&format!("{candidate} ")) {
        Some(1)
    } else {
        None
    }
}

/// The best candidate, or none if no title agrees. `years` and `titles`
/// describe a candidate; results are assumed to be in order of relevance.
pub fn best<T>(
    candidates: Vec<T>,
    title: &str,
    year: Option<i32>,
    titles: impl Fn(&T) -> Vec<String>,
    candidate_year: impl Fn(&T) -> Option<i32>,
) -> Option<T> {
    let wanted = normalize(title);
    let score = |c: &T| -> Option<u32> {
        let titles = titles(c);
        let title_score = titles.iter().filter_map(|t| title_score(&normalize(t), &wanted)).max()?;
        let year_score = match (year, candidate_year(c)) {
            (Some(a), Some(b)) if a == b => 4,
            // Festival and general release often straddle a new year.
            (Some(a), Some(b)) if (a - b).abs() == 1 => 2,
            (Some(_), Some(_)) => return None,
            _ => 1,
        };
        Some(title_score + year_score)
    };
    let mut best: Option<(u32, T)> = None;
    for candidate in candidates {
        if let Some(s) = score(&candidate)
            && best.as_ref().is_none_or(|(b, _)| s > *b)
        {
            best = Some((s, candidate));
        }
    }
    best.map(|(_, c)| c)
}

pub fn year_of(date: &str) -> Option<i32> {
    date.get(..4)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes() {
        assert_eq!(normalize("The Lord of the Rings: The Two Towers"), "lord of the rings the two towers");
        assert_eq!(normalize("Amélie"), "amelie");
        assert_eq!(normalize("Pride & Prejudice"), normalize("Pride and Prejudice"));
        assert_eq!(normalize("Ocean's Eleven"), "oceans eleven");
        assert_eq!(normalize("The The"), "the");
    }

    #[test]
    fn picks_by_title_and_year() {
        let films =
            || vec![("Dune", 1984), ("Dune: Part Two", 2024), ("Dune", 2021), ("Jodorowsky's Dune", 2013)];
        let pick = |title, year| best(films(), title, year, |c| vec![c.0.to_owned()], |c| Some(c.1));
        assert_eq!(pick("Dune", Some(2021)), Some(("Dune", 2021)));
        assert_eq!(pick("Dune", None), Some(("Dune", 1984)));
        assert_eq!(pick("Dune", Some(2025)), Some(("Dune: Part Two", 2024)));
        assert_eq!(pick("Dune", Some(1999)), None);
        assert_eq!(pick("Arrakis", None), None);
    }
}
