//! Podcast feeds: RSS 2.0 with Apple's `itunes:` extensions.

use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;

use crate::{Error, Result};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Feed {
    pub title: String,
    pub author: Option<String>,
    pub description: Option<String>,
    pub image: Option<String>,
    /// As in the feed: normally newest first.
    pub episodes: Vec<Episode>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Episode {
    /// The feed's identifier, or the audio's address if it gives none.
    pub guid: String,
    pub title: String,
    pub description: Option<String>,
    /// `YYYY-MM-DD`
    pub date: Option<String>,
    pub duration_ms: Option<u64>,
    pub audio_url: String,
    pub mime: Option<String>,
    pub size: Option<u64>,
    pub number: Option<u32>,
    pub season: Option<u32>,
}

pub fn parse(xml: &[u8]) -> Result<Feed> {
    let bad = |e: &dyn std::fmt::Display| Error::Parse(format!("not a podcast feed: {e}"));
    let xml = String::from_utf8_lossy(xml);
    let mut reader = Reader::from_str(&xml);
    let mut feed = Feed::default();
    let mut path: Vec<String> = Vec::new();
    let mut text = String::new();
    let mut episode: Option<Episode> = None;
    let mut is_feed = false;
    loop {
        let event = reader.read_event().map_err(|e| bad(&e))?;
        match event {
            Event::Start(tag) => {
                let name = tag.name().as_ref().to_owned();
                is_feed |= name == "rss" || name == "channel";
                if name == "item" {
                    episode = Some(Episode::default());
                }
                attributes(&name, &tag, &mut feed, episode.as_mut());
                path.push(name);
                text.clear();
            }
            Event::Empty(tag) => {
                let name = tag.name().as_ref().to_owned();
                attributes(&name, &tag, &mut feed, episode.as_mut());
            }
            Event::Text(t) => text.push_str(&t),
            Event::CData(t) => text.push_str(&t),
            Event::GeneralRef(r) => match r.resolve_char_ref() {
                Ok(Some(c)) => text.push(c),
                _ => text.push_str(quick_xml::escape::resolve_predefined_entity(&r).unwrap_or(" ")),
            },
            Event::End(_) => {
                let Some(name) = path.pop() else { break };
                let value = std::mem::take(&mut text);
                let value = value.trim();
                let parent = path.last().map_or("", String::as_str);
                if name == "item" {
                    if let Some(mut e) = episode.take().filter(|e| !e.audio_url.is_empty()) {
                        if e.guid.is_empty() {
                            e.guid.clone_from(&e.audio_url);
                        }
                        feed.episodes.push(e);
                    }
                } else if value.is_empty() {
                } else if let (Some(e), "item") = (episode.as_mut(), parent) {
                    match name.as_str() {
                        "title" => value.clone_into(&mut e.title),
                        "guid" => value.clone_into(&mut e.guid),
                        "description" => e.description = plain_text(value),
                        "itunes:summary" if e.description.is_none() => e.description = plain_text(value),
                        "pubDate" => e.date = rfc2822_date(value),
                        "itunes:duration" => e.duration_ms = duration_ms(value),
                        "itunes:episode" => e.number = value.parse().ok(),
                        "itunes:season" => e.season = value.parse().ok(),
                        _ => {}
                    }
                } else if episode.is_none() && parent == "channel" {
                    match name.as_str() {
                        "title" => value.clone_into(&mut feed.title),
                        "description" => feed.description = plain_text(value),
                        "itunes:author" => feed.author = Some(value.to_owned()),
                        _ => {}
                    }
                } else if episode.is_none() && parent == "image" && name == "url" && feed.image.is_none() {
                    feed.image = Some(value.to_owned());
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !is_feed || feed.title.is_empty() {
        return Err(bad(&"no channel with a title"));
    }
    Ok(feed)
}

fn attributes(name: &str, tag: &BytesStart<'_>, feed: &mut Feed, episode: Option<&mut Episode>) {
    let get = |key: &str| {
        let value = tag.try_get_attribute(key).ok()??;
        Some(value.normalized_value(XmlVersion::Implicit1_0).ok()?.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    match (name, episode) {
        ("enclosure", Some(e)) => {
            let mime = get("type");
            if e.audio_url.is_empty() && mime.as_deref().is_none_or(|m| m.starts_with("audio/")) {
                e.audio_url = get("url").unwrap_or_default();
                e.size = get("length").and_then(|l| l.parse().ok()).filter(|s| *s > 0);
                e.mime = mime;
            }
        }
        // Larger than the RSS <image>, so it replaces it.
        ("itunes:image", None) => feed.image = get("href").or(feed.image.take()),
        _ => {}
    }
}

/// `3723`, `62:03` or `1:02:03`.
fn duration_ms(text: &str) -> Option<u64> {
    let mut seconds = 0u64;
    for part in text.split(':') {
        let part: u64 = part.trim().split('.').next()?.parse().ok()?;
        seconds = seconds.checked_mul(60)?.checked_add(part)?;
    }
    seconds.checked_mul(1000).filter(|d| *d > 0)
}

/// The date of `Thu, 01 Feb 2024 10:15:00 +0000`, in the zone it is written in.
fn rfc2822_date(text: &str) -> Option<String> {
    const MONTHS: [&str; 12] =
        ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let rest = text.split_once(',').map_or(text, |(_, rest)| rest);
    let mut words = rest.split_whitespace();
    let day: u32 = words.next()?.parse().ok().filter(|d| (1..=31).contains(d))?;
    let name = words.next()?.get(..3)?.to_ascii_lowercase();
    let month = MONTHS.iter().position(|m| *m == name)? + 1;
    let year: u32 = words.next()?.parse().ok().filter(|y| (1990..2200).contains(y))?;
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// HTML to text: tags dropped, paragraphs kept, common entities resolved.
pub fn plain_text(html: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let tag = &rest[at + 1..];
        // A lone `<` is text.
        if !tag.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!') {
            out.push('<');
            rest = tag;
            continue;
        }
        let Some(end) = tag.find('>') else {
            rest = "";
            break;
        };
        let name = tag[..end].trim_start_matches('/').to_ascii_lowercase();
        if ["p", "br", "div", "li", "ul", "h1", "h2", "h3"].iter().any(|b| {
            name.strip_prefix(b).is_some_and(|r| !r.starts_with(|c: char| c.is_ascii_alphanumeric()))
        }) {
            out.push('\n');
        }
        rest = &tag[end + 1..];
    }
    out.push_str(rest);
    for (entity, text) in [
        ("&nbsp;", " "),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&apos;", "'"),
        ("&rsquo;", "’"),
        ("&lsquo;", "‘"),
        ("&rdquo;", "”"),
        ("&ldquo;", "“"),
        ("&ndash;", "–"),
        ("&mdash;", "—"),
        ("&hellip;", "…"),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&amp;", "&"),
    ] {
        out = out.replace(entity, text);
    }
    let mut lines: Vec<String> = Vec::new();
    for line in out.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !line.is_empty() || lines.last().is_some_and(|l| !l.is_empty()) {
            lines.push(line);
        }
    }
    let text = lines.join("\n").trim().to_owned();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEED: &str = r#"<?xml version="1.0"?>
<rss version="2.0" xmlns:itunes="http://www.itunes.com/dtds/podcast-1.0.dtd"><channel>
  <title>History &amp; Ideas</title>
  <itunes:author>BBC</itunes:author>
  <description><![CDATA[<p>Talk.</p><p>More talk.</p>]]></description>
  <image><url>https://example.org/small.jpg</url><title>Not the title</title></image>
  <itunes:image href="https://example.org/large.jpg"/>
  <item>
    <title><![CDATA[Hypatia]]></title>
    <guid isPermaLink="false">abc</guid>
    <pubDate>Thu, 1 Feb 2024 10:15:00 +0000</pubDate>
    <itunes:duration>1:02:03</itunes:duration>
    <enclosure url="https://example.org/a.mp3?x=1&amp;y=2" length="123" type="audio/mpeg"/>
  </item>
  <item><title>No audio</title></item>
  <item><title>It&#8217;s on</title><enclosure url="https://example.org/b.mp3" type="audio/mpeg"/></item>
</channel></rss>"#;

    #[test]
    fn reads_a_feed() {
        let feed = parse(FEED.as_bytes()).unwrap();
        assert_eq!(feed.title, "History & Ideas");
        assert_eq!(feed.author.as_deref(), Some("BBC"));
        assert_eq!(feed.description.as_deref(), Some("Talk.\n\nMore talk."));
        assert_eq!(feed.image.as_deref(), Some("https://example.org/large.jpg"));
        assert_eq!(feed.episodes.len(), 2);
        assert_eq!(
            feed.episodes[0],
            Episode {
                guid: "abc".into(),
                title: "Hypatia".into(),
                date: Some("2024-02-01".into()),
                duration_ms: Some(3_723_000),
                audio_url: "https://example.org/a.mp3?x=1&y=2".into(),
                mime: Some("audio/mpeg".into()),
                size: Some(123),
                ..Default::default()
            }
        );
        assert_eq!(feed.episodes[1].title, "It’s on");
        assert_eq!(feed.episodes[1].guid, "https://example.org/b.mp3");
    }

    #[test]
    fn refuses_other_documents() {
        assert!(parse(b"<html><head><title>Hi</title></head></html>").is_err());
        assert!(parse(b"not xml").is_err());
    }

    #[test]
    fn text_from_html() {
        assert_eq!(plain_text("<p>a &lt; b<br/>c</p>").as_deref(), Some("a < b\nc"));
        assert_eq!(plain_text("1 < 2").as_deref(), Some("1 < 2"));
        assert_eq!(plain_text("<p></p>"), None);
        assert_eq!(duration_ms("3723"), Some(3_723_000));
        assert_eq!(duration_ms("later"), None);
    }
}
