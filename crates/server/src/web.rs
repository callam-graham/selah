//! The web interface: static files, and `index.html` for the addresses its router handles.

use std::path::Path;

use anyhow::Context;
use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderValue, header};
use axum::middleware::{Next, map_response};
use axum::response::Response;
use sha2::{Digest, Sha256};
use tower_http::compression::CompressionLayer;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::set_header::SetResponseHeaderLayer;

pub fn routes(dir: &Path) -> anyhow::Result<Router> {
    let index = dir.join("index.html");
    let html = std::fs::read_to_string(&index).with_context(|| format!("reading {}", index.display()))?;
    let policy = HeaderValue::from_str(&content_security_policy(&html))?;
    let files = ServeDir::new(dir).fallback(ServeFile::new(index));
    Ok(Router::new()
        .fallback_service(files)
        .layer(map_response(no_stale_pages))
        .layer(axum::middleware::from_fn(cache_hashed_files))
        .layer(SetResponseHeaderLayer::overriding(header::CONTENT_SECURITY_POLICY, policy))
        .layer(CompressionLayer::new()))
}

/// `index.html` names the other files, so it has to be fresh.
async fn no_stale_pages(mut response: Response) -> Response {
    let is_page =
        response.headers().get(header::CONTENT_TYPE).is_some_and(|t| t.as_bytes().starts_with(b"text/html"));
    if is_page {
        response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
    response
}

/// Trunk puts a hash of the contents in the names of scripts and styles.
async fn cache_hashed_files(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let hashed = path.ends_with(".wasm") || path.ends_with(".js") || path.ends_with(".css");
    let mut response = next.run(request).await;
    if hashed && response.status().is_success() && !response.headers().contains_key(header::CACHE_CONTROL) {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
    }
    response
}

/// Scripts from this server only, plus the inline ones `index.html` itself
/// contains (Trunk's loader), named by hash.
fn content_security_policy(html: &str) -> String {
    let mut scripts = String::from("'self' 'wasm-unsafe-eval'");
    let mut rest = html;
    while let Some(at) = rest.find("<script") {
        rest = &rest[at..];
        let (Some(open), Some(close)) = (rest.find('>'), rest.find("</script>")) else { break };
        let body = rest.get(open + 1..close).unwrap_or_default();
        if !body.is_empty() {
            scripts += &format!(" 'sha256-{}'", base64(&Sha256::digest(body.as_bytes())));
        }
        rest = &rest[close + 1..];
    }
    format!(
        "default-src 'self'; script-src {scripts}; style-src 'self' 'unsafe-inline'; \
         img-src 'self' data: https:; object-src 'none'; base-uri 'self'; frame-ancestors 'none'"
    )
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..4 {
            let c = if i <= chunk.len() { ALPHABET[(n >> (18 - 6 * i)) as usize & 63] } else { b'=' };
            out.push(char::from(c));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_base64() {
        assert_eq!(
            ["", "f", "fo", "foo", "foob"].map(|s| base64(s.as_bytes())),
            ["", "Zg==", "Zm8=", "Zm9v", "Zm9vYg=="]
        );
    }

    #[test]
    fn policy_names_inline_scripts() {
        let policy =
            content_security_policy("<script src=\"a.js\"></script><script type=module>go()</script>");
        assert_eq!(policy.matches("'sha256-").count(), 1);
        assert!(policy.contains(&base64(&Sha256::digest(b"go()"))));
    }
}
