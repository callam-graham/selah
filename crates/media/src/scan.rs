//! Turns a directory into library items.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::UNIX_EPOCH;

use selah_protocol::{ItemKind, LibraryKind, MediaInfo};
use serde::{Deserialize, Serialize};

use crate::art;
use crate::names::{self, TitleYear};
use crate::probe::{self, Tags};

/// A file as it was when it was probed. When the size and modification time
/// have not changed, the next scan reuses it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileRecord {
    pub path: PathBuf,
    pub size: u64,
    pub modified_ms: u64,
    pub media: MediaInfo,
    pub tags: Tags,
}

#[derive(Clone, Debug)]
pub struct ScannedItem {
    /// Identifies the item in its library from one scan to the next, so that
    /// progress survives. Derived from the path, not from the tags.
    pub key: String,
    pub parent: Option<String>,
    pub kind: ItemKind,
    pub title: String,
    pub byline: Option<String>,
    pub year: Option<i32>,
    pub date: Option<String>,
    pub index: Option<u32>,
    pub group_index: Option<u32>,
    pub overview: Option<String>,
    pub genres: Vec<String>,
    pub external_ids: BTreeMap<String, String>,
    pub file: Option<FileRecord>,
    pub poster: Option<PathBuf>,
    pub backdrop: Option<PathBuf>,
    /// A file whose tags hold the cover.
    pub embedded_poster: Option<PathBuf>,
}

impl ScannedItem {
    fn new(kind: ItemKind, key: String, title: String) -> Self {
        Self {
            key,
            parent: None,
            kind,
            title,
            byline: None,
            year: None,
            date: None,
            index: None,
            group_index: None,
            overview: None,
            genres: Vec::new(),
            external_ids: BTreeMap::new(),
            file: None,
            poster: None,
            backdrop: None,
            embedded_poster: None,
        }
    }
}

/// What the previous scan of a library found.
#[derive(Debug, Default)]
pub struct Known {
    pub files: HashMap<PathBuf, FileRecord>,
    /// [`Scan::disks`] and [`Scan::away`].
    pub disks: Vec<PathBuf>,
}

#[derive(Debug, Default)]
pub struct Scan {
    /// Parents come before their children.
    pub items: Vec<ScannedItem>,
    /// Files that were skipped, and why.
    pub problems: Vec<String>,
    /// Directories in the library that are on another filesystem than the one around them.
    pub disks: Vec<PathBuf>,
    /// Those that were, and have nothing in them now. Their files are taken to be as they were.
    pub away: Vec<PathBuf>,
}

/// Scan the library at `root`.
///
/// A root that is missing or has nothing in it is an error rather than an
/// empty library: it is far more likely to be a disk that is not mounted.
/// Likewise, files in a folder that cannot be read are taken to be as they were.
pub fn scan(kind: LibraryKind, root: &Path, known: &Known) -> io::Result<Scan> {
    let mut scan = Scan::default();
    let wanted: fn(&Path) -> bool = match kind {
        LibraryKind::Movies | LibraryKind::Shows | LibraryKind::HomeVideos => probe::is_video,
        LibraryKind::Music | LibraryKind::Podcasts | LibraryKind::Audiobooks => probe::is_audio,
    };
    std::fs::read_dir(root)?;
    if is_bare(root) {
        return Err(io::Error::other("the directory is empty; is the disk mounted?"));
    }
    let skip_extras = matches!(kind, LibraryKind::Movies | LibraryKind::Shows);
    let Walk { files: mut paths, mut unread, disks } = walk(root, wanted, skip_extras, &mut scan.problems);
    scan.disks = disks;
    for disk in known.disks.iter().filter(|d| d.starts_with(root)) {
        if scan.disks.contains(disk) {
            continue;
        }
        let held = known.files.keys().any(|path| path.starts_with(disk));
        if held && is_bare(disk) {
            scan.problems.push(format!(
                "{}: there was a disk here, and now there is nothing. Is it mounted? Its items are kept",
                disk.strip_prefix(root).unwrap_or(disk).display()
            ));
            scan.away.push(disk.clone());
        } else if unread.iter().any(|place| disk.starts_with(place)) {
            scan.disks.push(disk.clone());
        }
    }
    unread.extend(scan.away.iter().cloned());
    let found: HashSet<&PathBuf> = paths.iter().collect();
    // Out of reach, so there is no use in looking at them.
    let hidden: HashSet<PathBuf> = known
        .files
        .keys()
        .filter(|path| !found.contains(path) && unread.iter().any(|place| path.starts_with(place)))
        .cloned()
        .collect();
    paths.extend(hidden.iter().cloned());
    let files: Vec<Entry> = probe_all(root, paths, &known.files, &hidden, &mut scan.problems);

    match kind {
        LibraryKind::Movies => movies(root, files, &mut scan),
        LibraryKind::Shows => shows(root, files, &mut scan),
        LibraryKind::Music => music(root, files, &mut scan),
        LibraryKind::HomeVideos => home_videos(files, &mut scan),
        LibraryKind::Podcasts => podcasts(root, files, &mut scan),
        LibraryKind::Audiobooks => audiobooks(root, files, &mut scan),
    }
    Ok(scan)
}

struct Entry {
    /// Folders below the library's root, outermost first.
    folders: Vec<String>,
    stem: String,
    /// The path below the root.
    relative: String,
    record: FileRecord,
}

impl Entry {
    fn dir(&self) -> &Path {
        self.record.path.parent().unwrap_or(Path::new(""))
    }
}

/// Whether there is nothing in a directory, or no directory. Hidden files do not
/// count: some people mark the place of a disk with one.
fn is_bare(dir: &Path) -> bool {
    match std::fs::read_dir(dir) {
        Ok(entries) => entries.flatten().all(|e| e.file_name().to_string_lossy().starts_with('.')),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

#[derive(Default)]
struct Walk {
    /// The wanted files.
    files: Vec<PathBuf>,
    /// The places that could not be read.
    unread: Vec<PathBuf>,
    /// See [`Scan::disks`]. Not those with nothing in them.
    disks: Vec<PathBuf>,
}

fn walk(root: &Path, wanted: fn(&Path) -> bool, skip_extras: bool, problems: &mut Vec<String>) -> Walk {
    let mut out = Walk::default();
    // The filesystems of the directories from the root down to where the walk is.
    let mut filesystems: Vec<u64> = Vec::new();
    let entries =
        walkdir::WalkDir::new(root).follow_links(true).sort_by_file_name().into_iter().filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            e.depth() == 0
                || !(name.starts_with('.')
                    || (skip_extras && e.file_type().is_dir() && names::is_extra(&name)))
        });
    for entry in entries {
        match entry {
            Ok(e) if e.file_type().is_file() && wanted(e.path()) => {
                let stem = e.path().file_stem().unwrap_or_default().to_string_lossy();
                if !(skip_extras && names::is_extra_file(&stem)) {
                    out.files.push(e.into_path());
                }
            }
            Ok(e) if e.file_type().is_dir() => {
                filesystems.truncate(e.depth());
                let around = filesystems.last().copied();
                let here = std::fs::metadata(e.path()).map(|m| m.dev());
                if let Err(error) = &here {
                    problems.push(format!("{}: {error}", e.path().display()));
                    out.unread.push(e.path().to_owned());
                }
                let here = here.ok().or(around).unwrap_or_default();
                if around.is_some_and(|around| around != here) && !is_bare(e.path()) {
                    out.disks.push(e.into_path());
                }
                filesystems.push(here);
            }
            Ok(_) => {}
            Err(error) => {
                // Without a path, it could have been anywhere.
                out.unread.push(error.path().unwrap_or(root).to_owned());
                problems.push(error.to_string());
            }
        }
    }
    out
}

/// Probe on several threads: the time goes on waiting for a disk or a network share.
fn probe_all(
    root: &Path,
    paths: Vec<PathBuf>,
    known: &HashMap<PathBuf, FileRecord>,
    hidden: &HashSet<PathBuf>,
    problems: &mut Vec<String>,
) -> Vec<Entry> {
    let next = AtomicUsize::new(0);
    let results = Mutex::new(Vec::with_capacity(paths.len()));
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    std::thread::scope(|s| {
        for _ in 0..threads.min(paths.len()) {
            s.spawn(|| {
                while let Some(path) = paths.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let kept = known.get(path).filter(|_| hidden.contains(path));
                    let result = kept.cloned().map_or_else(|| record(path, known), Ok);
                    results.lock().expect("no panics while held").push((path, result));
                }
            });
        }
    });
    let mut results = results.into_inner().expect("no panics while held");
    results.sort_by_key(|(path, _)| *path);

    let mut out = Vec::with_capacity(results.len());
    for (path, result) in results {
        let Ok(relative) = path.strip_prefix(root) else { continue };
        let record = result.or_else(|error| {
            problems.push(format!("{}: {error}", relative.display()));
            // It is there, or was a moment ago. The next scan tries again.
            known.get(path).cloned().ok_or(())
        });
        if let Ok(record) = record {
            let mut folders: Vec<String> =
                relative.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
            folders.pop();
            out.push(Entry {
                folders,
                stem: path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
                relative: relative.to_string_lossy().into_owned(),
                record,
            });
        }
    }
    out
}

fn record(path: &Path, known: &HashMap<PathBuf, FileRecord>) -> io::Result<FileRecord> {
    let meta = std::fs::metadata(path)?;
    let modified_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0));
    if let Some(old) = known.get(path)
        && old.size == meta.len()
        && old.modified_ms == modified_ms
    {
        return Ok(old.clone());
    }
    let (media, tags) = probe::probe(path)?;
    Ok(FileRecord { path: path.to_owned(), size: meta.len(), modified_ms, media, tags })
}

/// Keep the largest of several files for the same item, and say so.
fn add_or_replace(
    items: &mut Vec<ScannedItem>,
    seen: &mut HashMap<String, usize>,
    item: ScannedItem,
    problems: &mut Vec<String>,
) {
    match seen.get(&item.key) {
        None => {
            seen.insert(item.key.clone(), items.len());
            items.push(item);
        }
        Some(&at) => {
            let size = |i: &ScannedItem| i.file.as_ref().map_or(0, |f| f.size);
            let path =
                |i: &ScannedItem| i.file.as_ref().map_or(String::new(), |f| f.path.display().to_string());
            let (kept, dropped) = if size(&item) > size(&items[at]) {
                let old = std::mem::replace(&mut items[at], item);
                (path(&items[at]), path(&old))
            } else {
                (path(&items[at]), path(&item))
            };
            problems.push(format!("{dropped}: another version of {kept}, which is larger and was kept"));
        }
    }
}

fn movies(root: &Path, files: Vec<Entry>, scan: &mut Scan) {
    let mut seen = HashMap::new();
    for file in files {
        let from_file = names::title_year(&file.stem);
        let from_folder = file.folders.last().map(|f| names::title_year(f));
        // `Trilogy/First Film (1999).mkv` is named by its file;
        // `First Film (1999)/film.mkv` by its folder.
        let TitleYear { title, year, mut external_ids } = match &from_folder {
            Some(folder) if from_file.year.is_none() && folder.year.is_some() => folder.clone(),
            _ => from_file,
        };
        let own_folder = from_folder.is_some_and(|folder| {
            let same = folder.title.eq_ignore_ascii_case(&title);
            if same {
                external_ids.extend(folder.external_ids);
            }
            same
        });

        let dir = file.dir().to_owned();
        let key = format!("movie:{}/{}:{}", file.folders.join("/"), title.to_lowercase(), year.unwrap_or(0));
        let mut item = ScannedItem::new(ItemKind::Movie, key, title);
        item.year = year;
        item.external_ids = external_ids;
        item.poster = art::poster_for_file(&file.record.path);
        if own_folder && dir != root {
            item.poster = item.poster.or_else(|| art::poster(&dir));
            item.backdrop = art::backdrop(&dir);
        }
        item.file = Some(file.record);
        add_or_replace(&mut scan.items, &mut seen, item, &mut scan.problems);
    }
}

fn shows(root: &Path, files: Vec<Entry>, scan: &mut Scan) {
    let mut seen = HashMap::new();
    for file in files {
        let Some(episode) = names::episode(&file.stem) else {
            scan.problems.push(format!("{}: no episode number in the name", file.relative));
            continue;
        };
        let (show_key, show) = match file.folders.first() {
            Some(folder) => (format!("show:{folder}"), names::title_year(folder)),
            None => match names::show_of_episode(&file.stem) {
                Some(show) => (format!("show:{}", show.title.to_lowercase()), show),
                None => {
                    scan.problems.push(format!("{}: not in a show's folder", file.relative));
                    continue;
                }
            },
        };
        let show_title = show.title.clone();
        if !seen.contains_key(&show_key) {
            let mut item = ScannedItem::new(ItemKind::Show, show_key.clone(), show.title);
            item.year = show.year;
            item.external_ids = show.external_ids;
            if let Some(folder) = file.folders.first() {
                let dir = root.join(folder);
                item.poster = art::poster(&dir);
                item.backdrop = art::backdrop(&dir);
            }
            seen.insert(show_key.clone(), scan.items.len());
            scan.items.push(item);
        }

        // The file name wins over the folder, which may be a miscellany.
        let season_folder = file.folders.iter().skip(1).find_map(|f| names::season_folder(f));
        let season = episode.season.or(season_folder).unwrap_or(1);
        let season_key = format!("{show_key}/season:{season}");
        if !seen.contains_key(&season_key) {
            let title = if season == 0 { "Specials".to_owned() } else { format!("Season {season}") };
            let mut item = ScannedItem::new(ItemKind::Season, season_key.clone(), title);
            item.parent = Some(show_key.clone());
            item.byline = Some(show_title.clone());
            item.index = Some(season);
            if season_folder == Some(season) {
                item.poster = art::poster(file.dir());
            }
            seen.insert(season_key.clone(), scan.items.len());
            scan.items.push(item);
        }

        let key = format!("{season_key}/episode:{}", episode.episode);
        let title = episode.title.unwrap_or_else(|| format!("Episode {}", episode.episode));
        let mut item = ScannedItem::new(ItemKind::Episode, key, title);
        item.parent = Some(season_key);
        item.byline = Some(show_title);
        item.index = Some(episode.episode);
        item.group_index = Some(season);
        item.poster = art::poster_for_file(&file.record.path);
        item.file = Some(file.record);
        add_or_replace(&mut scan.items, &mut seen, item, &mut scan.problems);
    }
}

fn home_videos(files: Vec<Entry>, scan: &mut Scan) {
    for file in files {
        let (date, title) = names::dated(&file.stem);
        let mut item = ScannedItem::new(ItemKind::HomeVideo, format!("home_video:{}", file.relative), title);
        item.year = date.as_deref().and_then(|d| d[..4].parse().ok());
        item.date = date;
        item.byline = file.folders.last().cloned();
        item.poster = art::poster_for_file(&file.record.path);
        item.file = Some(file.record);
        scan.items.push(item);
    }
}

/// The folder an album or book is in, looking past `CD 1`.
fn work_folder(file: &Entry) -> (Vec<String>, Option<u32>) {
    let mut folders = file.folders.clone();
    let disc = folders.last().and_then(|f| names::disc_folder(f));
    if disc.is_some() {
        folders.pop();
    }
    (folders, disc)
}

/// The value the files agree on.
fn common<T: PartialEq + Clone>(files: &[Entry], get: impl Fn(&Entry) -> Option<T>) -> Option<T> {
    let mut values = files.iter().filter_map(get);
    let first = values.next()?;
    values.all(|v| v == first).then_some(first)
}

fn music(root: &Path, files: Vec<Entry>, scan: &mut Scan) {
    // An album is a folder; a folder of loose files is split by album tag.
    let mut albums: BTreeMap<(Vec<String>, String), Vec<Entry>> = BTreeMap::new();
    for file in files {
        let (folders, _) = work_folder(&file);
        let title = file.record.tags.album.clone().or_else(|| folders.last().cloned()).unwrap_or_default();
        albums.entry((folders, title)).or_default().push(file);
    }

    let mut artists: HashMap<String, usize> = HashMap::new();
    for ((folders, tagged_title), files) in albums {
        let from_folder = folders.last().map(|f| names::title_year(f)).unwrap_or_default();
        let has_album_tag = files.iter().any(|f| f.record.tags.album.is_some());
        let title = match (has_album_tag, tagged_title.is_empty()) {
            (_, true) => "Unknown Album".to_owned(),
            (true, false) => tagged_title.clone(),
            (false, false) => from_folder.title.clone(),
        };
        let folder_artist = (folders.len() >= 2).then(|| folders[folders.len() - 2].clone());
        let artist = files
            .iter()
            .find_map(|f| f.record.tags.album_artist.clone())
            .or_else(|| common(&files, |f| f.record.tags.artist.clone()))
            .or(folder_artist)
            .unwrap_or_else(|| {
                let any = files.iter().any(|f| f.record.tags.artist.is_some());
                if any { "Various Artists" } else { "Unknown Artist" }.to_owned()
            });

        let artist_key = format!("artist:{}", artist.to_lowercase());
        if !artists.contains_key(&artist_key) {
            let mut item = ScannedItem::new(ItemKind::Artist, artist_key.clone(), artist.clone());
            if let Some(mbid) = files.iter().find_map(|f| f.record.tags.musicbrainz_artist.clone()) {
                item.external_ids.insert("musicbrainz".into(), mbid);
            }
            artists.insert(artist_key.clone(), scan.items.len());
            scan.items.push(item);
        }
        let artist_item = &mut scan.items[artists[&artist_key]];
        if artist_item.poster.is_none()
            && folders.len() >= 2
            && folders[folders.len() - 2].eq_ignore_ascii_case(&artist)
        {
            let dir = folders[..folders.len() - 1].iter().fold(root.to_owned(), |d, f| d.join(f));
            artist_item.poster = art::poster(&dir).or_else(|| {
                let jpg = dir.join("artist.jpg");
                jpg.is_file().then_some(jpg)
            });
            artist_item.backdrop = art::backdrop(&dir);
        }

        let album_key = format!("album:{}:{}", folders.join("/"), tagged_title.to_lowercase());
        let mut album = ScannedItem::new(ItemKind::Album, album_key.clone(), title);
        album.parent = Some(artist_key);
        album.byline = Some(artist.clone());
        album.year = files.iter().filter_map(|f| f.record.tags.year()).min().or(from_folder.year);
        for genre in files.iter().flat_map(|f| &f.record.tags.genres) {
            if !album.genres.contains(genre) {
                album.genres.push(genre.clone());
            }
        }
        for (name, id) in [
            (
                "musicbrainz_release_group",
                files.iter().find_map(|f| f.record.tags.musicbrainz_release_group.clone()),
            ),
            ("musicbrainz", files.iter().find_map(|f| f.record.tags.musicbrainz_album.clone())),
        ] {
            if let Some(id) = id {
                album.external_ids.insert(name.into(), id);
            }
        }
        if !folders.is_empty() {
            let dir = folders.iter().fold(root.to_owned(), |d, f| d.join(f));
            album.poster = art::poster(&dir);
        }
        album.embedded_poster =
            files.iter().find(|f| f.record.tags.has_picture).map(|f| f.record.path.clone());
        scan.items.push(album);

        let mut tracks: Vec<ScannedItem> = files
            .into_iter()
            .map(|file| {
                let disc_from_folder = work_folder(&file).1;
                let (number, name) = names::numbered(&file.stem);
                let tags = &file.record.tags;
                let title = tags.title.clone().unwrap_or(name);
                let mut item = ScannedItem::new(ItemKind::Track, format!("track:{}", file.relative), title);
                item.parent = Some(album_key.clone());
                item.byline = Some(tags.artist.clone().unwrap_or_else(|| artist.clone()));
                item.index = tags.track.or(number);
                item.group_index = tags.disc.or(disc_from_folder);
                item.genres = tags.genres.clone();
                item.year = tags.year();
                item.file = Some(file.record);
                item
            })
            .collect();
        tracks.sort_by(|a, b| {
            (a.group_index.unwrap_or(1), a.index.unwrap_or(u32::MAX), &a.key).cmp(&(
                b.group_index.unwrap_or(1),
                b.index.unwrap_or(u32::MAX),
                &b.key,
            ))
        });
        scan.items.extend(tracks);
    }
}

fn podcasts(root: &Path, files: Vec<Entry>, scan: &mut Scan) {
    let mut shows: BTreeMap<String, Vec<Entry>> = BTreeMap::new();
    for file in files {
        match file.folders.first() {
            Some(folder) => shows.entry(folder.clone()).or_default().push(file),
            None => scan.problems.push(format!("{}: not in a podcast's folder", file.relative)),
        }
    }
    for (folder, files) in shows {
        let key = format!("podcast:{folder}");
        let mut podcast = ScannedItem::new(ItemKind::Podcast, key.clone(), names::title_year(&folder).title);
        podcast.byline = common(&files, |f| f.record.tags.artist.clone());
        podcast.poster = art::poster(&root.join(&folder));
        podcast.embedded_poster =
            files.iter().find(|f| f.record.tags.has_picture).map(|f| f.record.path.clone());
        let title = podcast.title.clone();
        scan.items.push(podcast);
        for file in files {
            let (date, name) = names::dated(&file.stem);
            let tags = &file.record.tags;
            let name = tags.title.clone().unwrap_or(name);
            let mut item = ScannedItem::new(
                ItemKind::PodcastEpisode,
                format!("podcast_episode:{}", file.relative),
                name,
            );
            item.parent = Some(key.clone());
            item.byline = Some(title.clone());
            item.date = date.or_else(|| tags.date.clone());
            item.year = item.date.as_deref().and_then(|d| d.get(..4)?.parse().ok());
            item.index = tags.track;
            item.overview = tags.description.clone();
            item.file = Some(file.record);
            scan.items.push(item);
        }
    }
}

fn audiobooks(root: &Path, files: Vec<Entry>, scan: &mut Scan) {
    let mut by_folder: BTreeMap<Vec<String>, Vec<Entry>> = BTreeMap::new();
    for file in files {
        by_folder.entry(work_folder(&file).0).or_default().push(file);
    }
    for (folders, files) in by_folder {
        // `Author/Book.m4b` and `Author/Other Book.m4b` against `Book/01.mp3`, `Book/02.mp3`.
        let whole_books = match folders.len() {
            0 => true,
            1 => files.iter().all(|f| probe::extension(&f.record.path) == "m4b"),
            _ => false,
        };
        if whole_books {
            let author = folders.first().cloned();
            for file in files {
                let name = names::title_year(&file.stem);
                let key = format!("audiobook:{}", file.relative);
                book(scan, key, name, author.clone(), None, vec![file]);
            }
        } else {
            let author = (folders.len() >= 2).then(|| folders[0].clone());
            let dir = folders.iter().fold(root.to_owned(), |d, f| d.join(f));
            let name = names::title_year(folders.last().expect("not the root"));
            book(scan, format!("audiobook:{}", folders.join("/")), name, author, Some(&dir), files);
        }
    }
}

fn book(
    scan: &mut Scan,
    key: String,
    name: TitleYear,
    author: Option<String>,
    dir: Option<&Path>,
    mut files: Vec<Entry>,
) {
    let mut item = ScannedItem::new(ItemKind::Audiobook, key.clone(), name.title);
    item.byline = author
        .or_else(|| files.iter().find_map(|f| f.record.tags.album_artist.clone()))
        .or_else(|| common(&files, |f| f.record.tags.artist.clone()));
    item.year = name.year.or_else(|| files.iter().find_map(|f| f.record.tags.year()));
    item.external_ids = name.external_ids;
    item.overview = files.iter().find_map(|f| f.record.tags.description.clone());
    item.poster = dir.and_then(art::poster).or_else(|| art::poster_for_file(&files[0].record.path));
    item.embedded_poster = files.iter().find(|f| f.record.tags.has_picture).map(|f| f.record.path.clone());
    if files.len() == 1 {
        item.file = Some(files.remove(0).record);
        scan.items.push(item);
        return;
    }
    let title = item.title.clone();
    scan.items.push(item);

    let order = |f: &Entry| (f.record.tags.disc.or(work_folder(f).1).unwrap_or(1), f.record.tags.track);
    files.sort_by(|a, b| order(a).cmp(&order(b)).then_with(|| a.relative.cmp(&b.relative)));
    for (n, file) in files.into_iter().enumerate() {
        let name = names::numbered(&file.stem).1;
        let name = file.record.tags.title.clone().unwrap_or(name);
        let mut part =
            ScannedItem::new(ItemKind::AudiobookPart, format!("{key}/part:{}", file.relative), name);
        part.parent = Some(key.clone());
        part.byline = Some(title.clone());
        part.index = u32::try_from(n + 1).ok();
        part.file = Some(file.record);
        scan.items.push(part);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A library of files with these names. The contents do not matter to the layout.
    fn library(kind: LibraryKind, files: &[&str]) -> (Scan, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        for (n, file) in files.iter().enumerate() {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, vec![b'x'; n + 1]).unwrap();
        }
        (scan(kind, dir.path(), &Known::default()).unwrap(), dir)
    }

    fn outline(scan: &Scan) -> Vec<String> {
        scan.items
            .iter()
            .map(|i| {
                let parent =
                    i.parent.as_ref().map(|p| &scan.items.iter().find(|x| x.key == *p).unwrap().title);
                let numbers = match (i.group_index, i.index) {
                    (Some(g), Some(n)) => format!(" #{g}.{n}"),
                    (None, Some(n)) => format!(" #{n}"),
                    _ => String::new(),
                };
                let year = i.year.map_or(String::new(), |y| format!(" ({y})"));
                format!("{}{}{year}{numbers}", parent.map_or(String::new(), |p| format!("{p} > ")), i.title)
            })
            .collect()
    }

    #[test]
    fn movies_by_file_or_folder() {
        let (scan, _dir) = library(
            LibraryKind::Movies,
            &[
                "Alien (1979)/Alien (1979).mkv",
                "Alien (1979)/trailers/Alien teaser.mp4",
                "Alien (1979)/Alien (1979)-trailer.mp4",
                "Alien (1979)/poster.jpg",
                "Heat (1995)/movie.mkv",
                "Trilogy/One (2000).mkv",
                "Trilogy/Two (2001).mkv",
                "Solaris (1972).mp4",
                "notes.txt",
            ],
        );
        assert_eq!(
            outline(&scan),
            ["Alien (1979)", "Heat (1995)", "Solaris (1972)", "One (2000)", "Two (2001)"]
        );
        assert!(scan.items[0].poster.as_ref().unwrap().ends_with("poster.jpg"));
        assert!(scan.problems.is_empty(), "{:?}", scan.problems);
    }

    #[test]
    fn keeps_the_largest_version_and_reports_the_other() {
        let (scan, _dir) = library(
            LibraryKind::Movies,
            &["Alien (1979)/Alien (1979) - 1080p.mkv", "Alien (1979)/Alien (1979) - 2160p.mkv"],
        );
        assert_eq!(scan.items.len(), 1);
        assert!(scan.items[0].file.as_ref().unwrap().path.to_string_lossy().contains("2160p"));
        assert_eq!(scan.problems.len(), 1);
    }

    #[test]
    fn shows_have_seasons_and_episodes() {
        let (scan, _dir) = library(
            LibraryKind::Shows,
            &[
                "The Wire (2002)/Season 01/The Wire S01E01 - The Target.mkv",
                "The Wire (2002)/Season 01/The Wire S01E02.mkv",
                "The Wire (2002)/Season 02/01 - Ebb Tide.mkv",
                "The Wire (2002)/Specials/S00E01 Reunion.mkv",
                "The Wire (2002)/Season 01/cast interview.mkv",
            ],
        );
        assert_eq!(
            outline(&scan),
            [
                "The Wire (2002)",
                "The Wire > Season 1 #1",
                "Season 1 > The Target #1.1",
                "Season 1 > Episode 2 #1.2",
                "The Wire > Season 2 #2",
                "Season 2 > Ebb Tide #2.1",
                "The Wire > Specials #0",
                "Specials > Reunion #0.1",
            ]
        );
        assert_eq!(scan.problems.len(), 1);
    }

    #[test]
    fn music_without_tags_uses_folders() {
        let (scan, _dir) = library(
            LibraryKind::Music,
            &[
                "Miles Davis/Kind of Blue (1959)/01 - So What.flac",
                "Miles Davis/Kind of Blue (1959)/02 - Freddie Freeloader.flac",
                "Miles Davis/Bitches Brew (1970)/CD1/01 Pharaoh's Dance.flac",
                "Miles Davis/Bitches Brew (1970)/CD2/01 Spanish Key.flac",
                "Miles Davis/folder.jpg",
            ],
        );
        assert_eq!(
            outline(&scan),
            [
                "Miles Davis",
                "Miles Davis > Bitches Brew (1970)",
                "Bitches Brew > Pharaoh's Dance #1.1",
                "Bitches Brew > Spanish Key #2.1",
                "Miles Davis > Kind of Blue (1959)",
                "Kind of Blue > So What #1",
                "Kind of Blue > Freddie Freeloader #2",
            ]
        );
        assert!(scan.items[0].poster.is_some());
        assert_eq!(scan.items[2].byline.as_deref(), Some("Miles Davis"));
    }

    #[test]
    fn audiobooks_as_one_file_or_many() {
        let (scan, _dir) = library(
            LibraryKind::Audiobooks,
            &[
                "Ursula K. Le Guin/The Dispossessed (1974)/01 - Anarres.mp3",
                "Ursula K. Le Guin/The Dispossessed (1974)/02 - Urras.mp3",
                "Iain M. Banks/Excession (1996).m4b",
                "Loose Book.m4b",
            ],
        );
        assert_eq!(
            outline(&scan),
            [
                "Loose Book",
                "Excession (1996)",
                "The Dispossessed (1974)",
                "The Dispossessed > Anarres #1",
                "The Dispossessed > Urras #2",
            ]
        );
        assert_eq!(scan.items[1].byline.as_deref(), Some("Iain M. Banks"));
        assert!(scan.items[1].file.is_some() && scan.items[2].file.is_none());
    }

    #[test]
    fn podcasts_and_home_videos() {
        let (scan, _dir) =
            library(LibraryKind::Podcasts, &["In Our Time/2024-02-01 - Hypatia.mp3", "stray.mp3"]);
        assert_eq!(outline(&scan), ["In Our Time", "In Our Time > Hypatia (2024)"]);
        assert_eq!(scan.problems.len(), 1);

        let (scan, _dir) = library(LibraryKind::HomeVideos, &["2019/2019-07-04 Beach.mp4", "Birthday.mov"]);
        assert_eq!(outline(&scan), ["Beach (2019)", "Birthday"]);
    }

    #[test]
    fn an_empty_or_missing_root_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(scan(LibraryKind::Movies, dir.path(), &Known::default()).is_err());
        assert!(scan(LibraryKind::Movies, &dir.path().join("gone"), &Known::default()).is_err());
    }

    fn known(scan: &Scan) -> Known {
        let files = scan.items.iter().filter_map(|i| i.file.clone()).map(|f| (f.path.clone(), f)).collect();
        Known { files, disks: scan.disks.iter().chain(&scan.away).cloned().collect() }
    }

    #[test]
    fn a_disk_that_is_away_keeps_its_files() {
        let (first, dir) = library(
            LibraryKind::Movies,
            &["Big Disk/Alien (1979).mkv", "Small/Heat (1995).mkv", "Up (2009).mkv"],
        );
        let (disk, film) = (dir.path().join("Big Disk"), dir.path().join("Big Disk/Alien (1979).mkv"));
        let mut before = known(&first);
        std::fs::remove_file(&film).unwrap();
        std::fs::remove_file(dir.path().join("Small/Heat (1995).mkv")).unwrap();

        // An ordinary folder that was emptied was emptied.
        let scanned = |known: &Known| scan(LibraryKind::Movies, dir.path(), known).unwrap();
        assert_eq!(outline(&scanned(&before)), ["Up (2009)"]);

        before.disks = vec![disk.clone()];
        std::fs::write(disk.join(".not-mounted"), "").unwrap();
        let away = scanned(&before);
        assert_eq!(outline(&away), ["Alien (1979)", "Up (2009)"]);
        assert_eq!((away.away.as_slice(), away.problems.len()), ([disk.clone()].as_slice(), 1));
        // It stays so from one scan to the next, and without its directory.
        std::fs::remove_dir_all(&disk).unwrap();
        assert_eq!(outline(&scanned(&known(&away))), ["Alien (1979)", "Up (2009)"]);

        // Back, with another film on it: the one that is missing was deleted.
        std::fs::create_dir(&disk).unwrap();
        std::fs::write(disk.join("Solaris (1972).mkv"), "x").unwrap();
        let back = scanned(&known(&away));
        assert_eq!(outline(&back), ["Solaris (1972)", "Up (2009)"]);
        assert!(back.away.is_empty());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn notices_other_filesystems() {
        let (_, dir) = library(LibraryKind::Movies, &["Folder/Alien (1979).mkv"]);
        let disk = dir.path().join("Disk");
        // Always a filesystem of its own, and always with something in it.
        std::os::unix::fs::symlink("/proc/tty", &disk).unwrap();
        let scan = scan(LibraryKind::Movies, dir.path(), &Known::default()).unwrap();
        assert_eq!(scan.disks, [disk]);
    }

    /// A link to itself cannot be read by anyone, not even by root, who may read all else.
    fn make_unreadable(path: &Path) {
        if path.is_dir() {
            std::fs::remove_dir_all(path).unwrap();
        } else {
            std::fs::remove_file(path).unwrap();
        }
        std::os::unix::fs::symlink(path, path).unwrap();
    }

    #[test]
    fn what_cannot_be_read_is_not_gone() {
        let (first, dir) = library(
            LibraryKind::Movies,
            &["Alien (1979)/Alien (1979).mkv", "Heat (1995).mkv", "Solaris (1972).mkv"],
        );
        let known = known(&first);
        make_unreadable(&dir.path().join("Alien (1979)"));
        make_unreadable(&dir.path().join("Heat (1995).mkv"));
        std::fs::remove_file(dir.path().join("Solaris (1972).mkv")).unwrap();

        let second = scan(LibraryKind::Movies, dir.path(), &known).unwrap();
        assert_eq!(outline(&second), ["Alien (1979)", "Heat (1995)"]);
        assert_eq!(second.items[0].key, first.items[0].key);
        assert!(second.problems.len() >= 2, "{:?}", second.problems);
        // What was never read is not made up.
        assert!(scan(LibraryKind::Movies, dir.path(), &Known::default()).unwrap().items.is_empty());
    }

    #[test]
    fn unchanged_files_are_not_probed_again() {
        let (first, dir) = library(LibraryKind::Movies, &["Alien (1979).mkv"]);
        let mut record = first.items[0].file.clone().unwrap();
        record.media.duration_ms = Some(1234);
        let known = Known { files: HashMap::from([(record.path.clone(), record)]), disks: Vec::new() };
        let second = scan(LibraryKind::Movies, dir.path(), &known).unwrap();
        assert_eq!(second.items[0].file.as_ref().unwrap().media.duration_ms, Some(1234));
    }
}
