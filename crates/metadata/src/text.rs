//! Text from the sites that answer in HTML.

/// HTML to text: tags dropped, paragraphs kept, common entities resolved.
pub(crate) fn plain_text(html: &str) -> Option<String> {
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

    #[test]
    fn text_from_html() {
        assert_eq!(plain_text("<p>a &lt; b<br/>c</p>").as_deref(), Some("a < b\nc"));
        assert_eq!(plain_text("1 < 2").as_deref(), Some("1 < 2"));
        assert_eq!(plain_text("<p></p>"), None);
        assert_eq!(plain_text("<p>It&rsquo;s</p><p>on</p>").as_deref(), Some("It’s\n\non"));
    }
}
