//! Files on the server, read over HTTP.

use std::io::{self, Read, Seek, SeekFrom};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::StatusCode;
use reqwest::blocking::{Client, Response};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_RANGE, RANGE};
use symphonia::core::io::MediaSource;

/// Reading on past a small gap is quicker than asking again.
const READ_THROUGH: u64 = 256 * 1024;
const ATTEMPTS: u32 = 4;

/// A seekable HTTP resource. A connection that drops is taken up again where it
/// stopped.
pub struct HttpSource {
    client: Client,
    url: String,
    length: Option<u64>,
    ranges: bool,
    position: u64,
    /// The open response, and how far into the file it is.
    body: Option<(Response, u64)>,
}

pub fn client() -> Result<Client> {
    let builder = Client::builder()
        .connect_timeout(Duration::from_secs(10))
        // For each read, not for the whole file.
        .timeout(Duration::from_secs(15))
        .tcp_keepalive(Duration::from_secs(20));
    // Elsewhere the system's own certificates decide. Reaching Android's needs
    // a Java library in the app.
    #[cfg(target_os = "android")]
    let builder = builder.tls_certs_only(
        webpki_root_certs::TLS_SERVER_ROOT_CERTS
            .iter()
            .filter_map(|certificate| reqwest::Certificate::from_der(certificate).ok()),
    );
    builder.build().context("cannot set up HTTP")
}

impl HttpSource {
    pub fn open(client: &Client, url: &str) -> Result<Self> {
        if !url.starts_with("http://") && !url.starts_with("https://") {
            bail!("not an HTTP address");
        }
        // Errors leave the address out, since it carries a token.
        let response = client
            .get(url)
            .header(RANGE, "bytes=0-")
            .header(ACCEPT_ENCODING, "identity")
            .send()
            .map_err(reqwest::Error::without_url)
            .context("cannot reach the server")?;
        let status = response.status();
        if !status.is_success() {
            bail!("the server answered {status}");
        }
        let ranges = status == StatusCode::PARTIAL_CONTENT;
        let length = if ranges { total(&response) } else { response.content_length() };
        Ok(Self {
            client: client.clone(),
            url: url.into(),
            length,
            ranges,
            position: 0,
            body: Some((response, 0)),
        })
    }

    /// Have a response whose next byte is the one at `position`.
    fn connect(&mut self) -> io::Result<()> {
        if let Some((response, at)) = &mut self.body {
            if *at == self.position {
                return Ok(());
            }
            if self.position > *at && self.position - *at <= READ_THROUGH {
                let gap = self.position - *at;
                if io::copy(&mut response.by_ref().take(gap), &mut io::sink()).is_ok_and(|n| n == gap) {
                    *at = self.position;
                    return Ok(());
                }
            }
            self.body = None;
        }
        let response = self
            .client
            .get(&self.url)
            .header(RANGE, format!("bytes={}-", self.position))
            .header(ACCEPT_ENCODING, "identity")
            .send()
            .map_err(|e| io::Error::other(e.without_url()))?;
        let status = response.status();
        if status != StatusCode::PARTIAL_CONTENT && !(status.is_success() && self.position == 0) {
            return Err(io::Error::other(format!("the server answered {status}")));
        }
        self.body = Some((response, self.position));
        Ok(())
    }

    fn try_read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.connect()?;
        let Some((response, at)) = &mut self.body else { return Ok(0) };
        let count = response.read(buffer)?;
        if count == 0 && self.length.is_some_and(|length| self.position < length) {
            return Err(io::ErrorKind::ConnectionReset.into());
        }
        *at += count as u64;
        self.position += count as u64;
        Ok(count)
    }
}

/// The length of the whole file, from `bytes 0-99/1234`.
fn total(response: &Response) -> Option<u64> {
    response.headers().get(CONTENT_RANGE)?.to_str().ok()?.rsplit_once('/')?.1.parse().ok()
}

impl Read for HttpSource {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() || self.length.is_some_and(|length| self.position >= length) {
            return Ok(0);
        }
        let mut attempt = 1;
        loop {
            match self.try_read(buffer) {
                Ok(count) => return Ok(count),
                Err(error) => {
                    self.body = None;
                    if attempt == ATTEMPTS {
                        return Err(error);
                    }
                    tracing::warn!("reading again after: {error}");
                    std::thread::sleep(Duration::from_millis(200 * u64::from(attempt)));
                    attempt += 1;
                }
            }
        }
    }
}

impl Seek for HttpSource {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(position) => Some(position),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
            SeekFrom::End(offset) => self.length.and_then(|length| length.checked_add_signed(offset)),
        };
        // The request is made by the next read.
        self.position = target.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

impl MediaSource for HttpSource {
    fn is_seekable(&self) -> bool {
        self.ranges && self.length.is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.length
    }
}
