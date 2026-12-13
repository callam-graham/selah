//! Arguments and environment variables. selah has no configuration file.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, bail, ensure};
use clap::Parser;
use selah_protocol::LibraryKind;

#[derive(Debug, Parser)]
#[command(name = "selah-server", version, about = "A private media server for a homelab")]
pub struct Args {
    /// Address to serve HTTP on: HOST:PORT, or unix:/path/to/socket
    #[arg(long, env = "SELAH_LISTEN", default_value = "127.0.0.1:8420")]
    pub listen: Listen,

    /// Directory for the database and downloaded artwork; the only place selah writes to
    #[arg(long, env = "SELAH_DATA", value_name = "DIR")]
    pub data: PathBuf,

    /// A library, as KIND=DIR or KIND:NAME=DIR. Repeat for more. Kinds: movies, shows,
    /// music, home_videos, podcasts, audiobooks. In the environment, separate them with ';'
    #[arg(
        long = "library",
        env = "SELAH_LIBRARIES",
        value_name = "LIBRARY",
        value_delimiter = ';',
        required = true
    )]
    pub libraries: Vec<LibraryConfig>,

    /// Directory of the built web interface
    #[arg(long, env = "SELAH_WEB", value_name = "DIR")]
    pub web: Option<PathBuf>,

    /// File with the administrator's password. Needed on the first start only;
    /// afterwards the password in the database counts
    #[arg(long, env = "SELAH_ADMIN_PASSWORD_FILE", value_name = "FILE")]
    pub admin_password_file: Option<PathBuf>,

    /// The administrator's name
    #[arg(long, env = "SELAH_ADMIN_NAME", default_value = "admin")]
    pub admin_name: String,

    /// File with a TMDB API key or access token. Without one, films get no metadata
    /// and shows get theirs from TVmaze
    #[arg(long, env = "SELAH_TMDB_KEY_FILE", value_name = "FILE")]
    pub tmdb_key_file: Option<PathBuf>,

    /// ffmpeg, for files a browser cannot play. Without it every file is served as it is
    #[arg(long, env = "SELAH_FFMPEG", value_name = "PROGRAM")]
    pub ffmpeg: Option<PathBuf>,

    /// Do not contact metadata sites
    #[arg(long, env = "SELAH_OFFLINE")]
    pub offline: bool,

    /// Language of the metadata
    #[arg(long, env = "SELAH_LANGUAGE", default_value = "en-US")]
    pub language: String,

    /// What to call this server
    #[arg(long, env = "SELAH_NAME", default_value = "selah")]
    pub name: String,

    /// Hours between scans; 0 to scan only at start and on request
    #[arg(long, env = "SELAH_SCAN_HOURS", default_value_t = 6)]
    pub scan_hours: u64,

    /// Sent to metadata sites. MusicBrainz asks for a way to reach whoever runs a busy client
    #[arg(long, env = "SELAH_USER_AGENT", default_value = concat!("selah/", env!("CARGO_PKG_VERSION")))]
    pub user_agent: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Listen {
    Tcp(SocketAddr),
    Unix(PathBuf),
}

impl FromStr for Listen {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s.strip_prefix("unix:") {
            Some(path) if path.starts_with('/') => Ok(Self::Unix(path.into())),
            Some(_) => Err("a socket's path must be absolute".into()),
            None => {
                s.parse().map(Self::Tcp).map_err(|_| "expected an IP address and port, or unix:/path".into())
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LibraryConfig {
    /// From the name at first. `Store::adopt_libraries` then puts in the one the
    /// library has had all along, so it can change its name or its disk and keep its items.
    pub id: String,
    pub name: String,
    pub kind: LibraryKind,
    pub root: PathBuf,
}

/// A name as it can stand in an address.
pub fn slug(name: &str) -> String {
    name.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

impl FromStr for LibraryConfig {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let (what, root) = s.split_once('=').ok_or("expected KIND=DIR or KIND:NAME=DIR")?;
        let (kind, name) = match what.split_once(':') {
            Some((kind, name)) => (kind, Some(name.trim())),
            None => (what, None),
        };
        let kind: LibraryKind = kind.parse()?;
        let name = name.filter(|n| !n.is_empty()).unwrap_or(kind.default_name()).to_owned();
        let id = slug(&name);
        if root.is_empty() || id.is_empty() {
            return Err("expected KIND=DIR or KIND:NAME=DIR".into());
        }
        Ok(Self { id, name, kind, root: root.into() })
    }
}

impl Args {
    /// Find mistakes before anything is opened, and report all that is wrong with a path.
    pub fn check(&mut self) -> anyhow::Result<()> {
        for (n, library) in self.libraries.iter_mut().enumerate() {
            // Absolute, so that a path never looks like an option to ffmpeg.
            library.root = std::path::absolute(&library.root)?;
            if !library.root.is_dir() {
                // Not fatal: the disk may be mounted later, and the other libraries still work.
                tracing::warn!("library {}: {} is not a directory", library.name, library.root.display());
            }
            if n > 0 {
                tracing::debug!(id = library.id, "library");
            }
        }
        for (n, library) in self.libraries.iter().enumerate() {
            if self.libraries[..n].iter().any(|l| l.id == library.id) {
                bail!(
                    "two libraries are called {:?}; name one with --library {}:NAME=DIR",
                    library.name,
                    library.kind
                );
            }
        }
        if let Some(web) = &self.web {
            ensure!(web.join("index.html").is_file(), "--web: {} has no index.html", web.display());
        }
        Ok(())
    }
}

/// A secret from a file, without the line break at its end.
pub fn read_secret(path: &Path) -> anyhow::Result<String> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let secret = text.trim_end_matches(['\r', '\n']).to_owned();
    ensure!(!secret.is_empty(), "{} is empty", path.display());
    Ok(secret)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn libraries() {
        let l: LibraryConfig = "movies=/srv/Movies".parse().unwrap();
        assert_eq!((l.id.as_str(), l.name.as_str(), l.kind), ("movies", "Movies", LibraryKind::Movies));
        let l: LibraryConfig = "movies:Kids' Films=/srv/a=b".parse().unwrap();
        assert_eq!((l.id.as_str(), l.root.to_str().unwrap()), ("kids-films", "/srv/a=b"));
        assert!("movies".parse::<LibraryConfig>().is_err());
        assert!("films=/x".parse::<LibraryConfig>().is_err());
    }

    #[test]
    fn addresses() {
        assert_eq!("unix:/run/selah/http.sock".parse(), Ok(Listen::Unix("/run/selah/http.sock".into())));
        assert!("unix:http.sock".parse::<Listen>().is_err());
        assert!("[::]:8420".parse::<Listen>().is_ok());
        assert!("localhost".parse::<Listen>().is_err());
    }
}
