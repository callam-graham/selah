//! The database: SurrealDB, embedded, on SurrealKV.
//!
//! All SurrealQL is in this file. The rest of the server works with the types
//! below, so another database would be a change to this module alone.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use selah_media::{FileRecord, ScannedItem};
use selah_metadata::Metadata;
use selah_protocol::{Item, ItemKind, Library, LibraryKind, MediaInfo, Progress, User};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use surrealdb::Surreal;
use surrealdb::engine::local::{Db, SurrealKv};

use crate::config::{LibraryConfig, slug};

/// Raised when stored documents change shape. `migrate` brings older databases up to it.
const SCHEMA: u64 = 2;

const DEFINITIONS: &str = "
    DEFINE TABLE IF NOT EXISTS item SCHEMALESS;
    DEFINE INDEX IF NOT EXISTS item_library ON item FIELDS library_id, parent_id;
    DEFINE INDEX IF NOT EXISTS item_parent ON item FIELDS parent_id;
    DEFINE TABLE IF NOT EXISTS user SCHEMALESS;
    DEFINE INDEX IF NOT EXISTS user_name ON user FIELDS lower_name UNIQUE;
    DEFINE TABLE IF NOT EXISTS session SCHEMALESS;
    DEFINE INDEX IF NOT EXISTS session_media ON session FIELDS media_hash UNIQUE;
    DEFINE INDEX IF NOT EXISTS session_user ON session FIELDS user_id;
    DEFINE TABLE IF NOT EXISTS progress SCHEMALESS;
    DEFINE INDEX IF NOT EXISTS progress_user ON progress FIELDS user_id, updated_at;
    DEFINE TABLE IF NOT EXISTS library SCHEMALESS;
    DEFINE TABLE IF NOT EXISTS meta SCHEMALESS;
";

/// To schema 2. selah had podcasts before, in files and from feeds.
const WITHOUT_PODCASTS: &str = "
    BEGIN;
    LET $items = (SELECT VALUE record::id(id) FROM item WHERE kind IN ['podcast', 'podcast_episode']);
    DELETE progress WHERE item_id IN $items;
    DELETE item WHERE kind IN ['podcast', 'podcast_episode'];
    DELETE library WHERE kind = 'podcasts';
    UPDATE item UNSET origin, enclosure, feed_url;
    COMMIT;
";

/// Documents written in one transaction.
const BATCH: usize = 200;

pub struct Store {
    db: Surreal<Db>,
    /// The identifiers of the configured libraries. Items of others are kept, but not shown.
    libraries: Vec<String>,
}

/// A library as it was last configured.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct LibraryRow {
    id: String,
    name: String,
    kind: LibraryKind,
    root: PathBuf,
    /// Directories in it that are disks of their own, also while they are away.
    disks: Vec<PathBuf>,
}

/// An item as it is stored.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Row {
    pub id: String,
    pub library_id: String,
    pub parent_id: Option<String>,
    pub kind: ItemKind,
    /// Sorts siblings: numbers first, then the title.
    pub sort: String,
    /// Lower-case title and byline, for searching.
    pub search: String,
    pub added_at: u64,
    /// From the file's name and tags.
    pub local: Local,
    /// From a metadata site.
    pub remote: Option<Metadata>,
    /// When a metadata site was last asked, whatever it said.
    pub looked_up_at: Option<u64>,
    pub file: Option<FileRecord>,
    pub poster: Option<Art>,
    pub backdrop: Option<Art>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Local {
    pub title: String,
    pub byline: Option<String>,
    pub year: Option<i32>,
    pub date: Option<String>,
    pub index: Option<u32>,
    pub group_index: Option<u32>,
    pub overview: Option<String>,
    pub genres: Vec<String>,
    pub external_ids: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "from", content = "path")]
pub enum Art {
    /// Beside the media.
    File(PathBuf),
    /// In a media file's tags.
    Embedded(PathBuf),
    /// Downloaded: a file name in the artwork directory.
    Downloaded(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UserRow {
    pub id: String,
    pub name: String,
    pub lower_name: String,
    pub admin: bool,
    pub password_hash: String,
}

impl UserRow {
    pub fn public(&self) -> User {
        User { id: self.id.clone(), name: self.name.clone(), admin: self.admin }
    }
}

/// A signed-in device. Tokens are stored as hashes, so a copy of the database signs nobody in.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    /// The hash of the session's token.
    pub id: String,
    pub media_hash: String,
    pub user_id: String,
    pub device: String,
    pub created_at: u64,
    pub seen_at: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct ProgressRow {
    id: String,
    user_id: String,
    item_id: String,
    #[serde(flatten)]
    progress: Progress,
}

/// What a scan changed.
#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub fn hash(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The same for a given library and place in it on every scan.
pub fn item_id(library_id: &str, key: &str) -> String {
    hash(&[library_id, key])[..32].to_owned()
}

impl Store {
    pub async fn open(dir: &Path) -> anyhow::Result<Self> {
        let path = dir.to_str().context("the data directory's path is not UTF-8")?;
        let db = Surreal::new::<SurrealKv>(path)
            .await
            .with_context(|| format!("opening the database in {path}"))?;
        db.use_ns("selah").use_db("selah").await?;
        db.query(DEFINITIONS).await?.check()?;
        let store = Self { db, libraries: Vec::new() };
        store.migrate().await?;
        Ok(store)
    }

    async fn migrate(&self) -> anyhow::Result<()> {
        let found = self.one::<Value>("SELECT version FROM meta:schema", vec![]).await?;
        let version = found.and_then(|v| v["version"].as_u64());
        if let Some(version) = version {
            ensure!(
                version <= SCHEMA,
                "the database is from a newer selah (schema {version}; this one knows {SCHEMA})"
            );
        }
        // Each is idempotent, and so are they all together.
        if version.is_some_and(|v| v < 2) {
            self.run(WITHOUT_PODCASTS, vec![]).await.context("removing podcasts from the database")?;
        }
        self.run("UPSERT meta:schema SET version = $version", vec![("version", json!(SCHEMA))]).await
    }

    async fn rows<T: DeserializeOwned>(
        &self,
        sql: &str,
        binds: Vec<(&str, Value)>,
    ) -> anyhow::Result<Vec<T>> {
        let mut query = self.db.query(sql);
        for (name, value) in binds {
            query = query.bind((name.to_owned(), value));
        }
        let rows: Vec<Value> = query.await?.check()?.take(0)?;
        rows.into_iter().map(|r| serde_json::from_value(r).context("a stored document is damaged")).collect()
    }

    async fn one<T: DeserializeOwned>(
        &self,
        sql: &str,
        binds: Vec<(&str, Value)>,
    ) -> anyhow::Result<Option<T>> {
        Ok(self.rows(sql, binds).await?.into_iter().next())
    }

    async fn run(&self, sql: &str, binds: Vec<(&str, Value)>) -> anyhow::Result<()> {
        let mut query = self.db.query(sql);
        for (name, value) in binds {
            query = query.bind((name.to_owned(), value));
        }
        query.await?.check()?;
        Ok(())
    }

    // Items

    pub async fn item(&self, id: &str) -> anyhow::Result<Option<Row>> {
        self.one(
            "SELECT *, record::id(id) AS id FROM type::record('item', $id) WHERE library_id IN $libraries",
            vec![("id", json!(id)), ("libraries", json!(self.libraries))],
        )
        .await
    }

    pub async fn items(&self, ids: &[String]) -> anyhow::Result<Vec<Row>> {
        let rows: Vec<Row> = self
            .rows(
                "SELECT *, record::id(id) AS id FROM $ids.map(|$id| type::record('item', $id))
                 WHERE library_id IN $libraries",
                vec![("ids", json!(ids)), ("libraries", json!(self.libraries))],
            )
            .await?;
        let mut by_id: HashMap<String, Row> = rows.into_iter().map(|r| (r.id.clone(), r)).collect();
        Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
    }

    /// The top of a library, a page at a time, with the number of items there are.
    pub async fn top_level(&self, library: &str, offset: u64, limit: u64) -> anyhow::Result<(Vec<Row>, u64)> {
        let rows = self
            .rows(
                "SELECT *, record::id(id) AS id FROM item WHERE library_id = $library AND parent_id = NULL
                 ORDER BY sort LIMIT $limit START $offset",
                vec![("library", json!(library)), ("limit", json!(limit)), ("offset", json!(offset))],
            )
            .await?;
        Ok((rows, self.top_level_count(library).await?))
    }

    pub async fn top_level_count(&self, library: &str) -> anyhow::Result<u64> {
        let count: Option<Value> = self
            .one(
                "SELECT count() AS n FROM item WHERE library_id = $library AND parent_id = NULL GROUP ALL",
                vec![("library", json!(library))],
            )
            .await?;
        Ok(count.and_then(|c| c["n"].as_u64()).unwrap_or(0))
    }

    pub async fn children(&self, parent: &str) -> anyhow::Result<Vec<Row>> {
        self.rows(
            "SELECT *, record::id(id) AS id FROM item WHERE parent_id = $parent ORDER BY sort",
            vec![("parent", json!(parent))],
        )
        .await
    }

    /// The items above this one, outermost first.
    pub async fn ancestors(&self, row: &Row) -> anyhow::Result<Vec<Row>> {
        let mut out = Vec::new();
        let mut next = row.parent_id.clone();
        // No kind of library is deeper than show, season, episode.
        while let (Some(id), true) = (next, out.len() < 4) {
            let Some(parent) = self.item(&id).await? else { break };
            next = parent.parent_id.clone();
            out.push(parent);
        }
        out.reverse();
        Ok(out)
    }

    pub async fn latest(&self, library: &str, kinds: &[ItemKind], limit: u64) -> anyhow::Result<Vec<Row>> {
        self.rows(
            "SELECT *, record::id(id) AS id FROM item WHERE library_id = $library AND kind IN $kinds
             ORDER BY added_at DESC, sort LIMIT $limit",
            vec![("library", json!(library)), ("kinds", json!(kinds)), ("limit", json!(limit))],
        )
        .await
    }

    /// Items with every word somewhere in the title or byline.
    pub async fn search(&self, text: &str, limit: u64) -> anyhow::Result<Vec<Row>> {
        let words: Vec<String> = text.to_lowercase().split_whitespace().map(str::to_owned).collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        self.rows(
            "SELECT *, record::id(id) AS id FROM item WHERE kind != 'season'
             AND library_id IN $libraries AND $words.all(|$word| string::contains(search, $word))
             ORDER BY sort LIMIT $limit",
            vec![("words", json!(words)), ("limit", json!(limit)), ("libraries", json!(self.libraries))],
        )
        .await
    }

    pub async fn library_rows(&self, library: &str) -> anyhow::Result<Vec<Row>> {
        self.rows(
            "SELECT *, record::id(id) AS id FROM item WHERE library_id = $library",
            vec![("library", json!(library))],
        )
        .await
    }

    /// Make the stored library match what was found on disk, keeping metadata and dates.
    pub async fn sync(&self, library: &str, scanned: Vec<ScannedItem>) -> anyhow::Result<Changes> {
        let mut old: HashMap<String, Row> =
            self.library_rows(library).await?.into_iter().map(|r| (r.id.clone(), r)).collect();
        let now = now_ms();
        let mut changes = Changes::default();
        let mut writes = Vec::new();
        for item in scanned {
            let mut row = row_from_scan(library, item, now);
            match old.remove(&row.id) {
                None => {
                    changes.added += 1;
                    writes.push(row);
                }
                Some(before) => {
                    row.added_at = before.added_at;
                    // A corrected name is a reason to look again.
                    let renamed = before.local.title != row.local.title
                        || before.local.year != row.local.year
                        || before.local.external_ids != row.local.external_ids;
                    if !renamed {
                        row.remote.clone_from(&before.remote);
                        row.looked_up_at = before.looked_up_at;
                    }
                    let keep = |new: &mut Option<Art>, old: &Option<Art>| {
                        if !renamed
                            && !matches!(new, Some(Art::File(_)))
                            && matches!(old, Some(Art::Downloaded(_)))
                        {
                            new.clone_from(old);
                        }
                    };
                    keep(&mut row.poster, &before.poster);
                    keep(&mut row.backdrop, &before.backdrop);
                    refresh_derived(&mut row);
                    if json!(row) != json!(before) {
                        changes.updated += 1;
                        writes.push(row);
                    }
                }
            }
        }
        changes.removed = old.len();
        self.put_items(&writes).await?;
        self.delete_items(old.into_keys().collect()).await?;
        Ok(changes)
    }

    pub async fn put_items(&self, rows: &[Row]) -> anyhow::Result<()> {
        for batch in rows.chunks(BATCH) {
            self.run(
                "BEGIN;
                 FOR $row IN $rows { UPSERT type::record('item', $row.id) CONTENT object::remove($row, 'id') };
                 COMMIT;",
                vec![("rows", json!(batch))],
            )
            .await?;
        }
        Ok(())
    }

    pub async fn delete_items(&self, ids: Vec<String>) -> anyhow::Result<()> {
        for batch in ids.chunks(BATCH) {
            self.run(
                "BEGIN; FOR $id IN $ids { DELETE type::record('item', $id) }; COMMIT;",
                vec![("ids", json!(batch))],
            )
            .await?;
        }
        Ok(())
    }

    // Libraries

    /// Give the configured libraries the identifiers they had before, and show only them.
    ///
    /// Nothing is deleted for a library that is not configured any more. It may be a
    /// slip, and looking everything up again takes long.
    pub async fn adopt_libraries(&mut self, libraries: &mut [LibraryConfig]) -> anyhow::Result<()> {
        let known: Vec<LibraryRow> =
            self.rows("SELECT *, record::id(id) AS id FROM library ORDER BY id", vec![]).await?;
        for row in identify(&known, libraries) {
            self.put("library", &row.id, &row).await?;
        }
        self.libraries = libraries.iter().map(|l| l.id.clone()).collect();
        Ok(())
    }

    /// The libraries that are not configured any more.
    pub async fn left_out_libraries(&self) -> anyhow::Result<Vec<Library>> {
        let rows: Vec<LibraryRow> = self
            .rows(
                "SELECT *, record::id(id) AS id FROM library WHERE record::id(id) NOT IN $libraries
                 ORDER BY name",
                vec![("libraries", json!(self.libraries))],
            )
            .await?;
        let mut out = Vec::new();
        for LibraryRow { id, name, kind, .. } in rows {
            let item_count = self.top_level_count(&id).await?;
            out.push(Library { id, name, kind, item_count });
        }
        Ok(out)
    }

    /// Delete a library that is not configured any more, with its items and the
    /// progress in them. Returns the names of its downloaded artwork, or none if
    /// there is no such library.
    pub async fn forget_library(&self, id: &str) -> anyhow::Result<Option<Vec<String>>> {
        if !self.left_out_libraries().await?.iter().any(|l| l.id == id) {
            return Ok(None);
        }
        let rows = self.library_rows(id).await?;
        self.run(
            "BEGIN;
             LET $items = (SELECT VALUE record::id(id) FROM item WHERE library_id = $id);
             DELETE progress WHERE item_id IN $items;
             DELETE item WHERE library_id = $id;
             DELETE type::record('library', $id);
             COMMIT;",
            vec![("id", json!(id))],
        )
        .await?;
        let art = rows.into_iter().flat_map(|r| [r.poster, r.backdrop]).flatten();
        Ok(Some(art.filter_map(|a| if let Art::Downloaded(name) = a { Some(name) } else { None }).collect()))
    }

    /// The directories in a library that are, or were, disks of their own.
    pub async fn disks(&self, library: &str) -> anyhow::Result<Vec<PathBuf>> {
        let row: Option<LibraryRow> = self
            .one(
                "SELECT *, record::id(id) AS id FROM type::record('library', $id)",
                vec![("id", json!(library))],
            )
            .await?;
        Ok(row.map(|r| r.disks).unwrap_or_default())
    }

    /// Remember the disks a scan found. One that is away may have been forgotten
    /// while the scan ran, and stays forgotten.
    pub async fn set_disks(
        &self,
        library: &str,
        present: &[PathBuf],
        away: &[PathBuf],
    ) -> anyhow::Result<()> {
        self.run(
            "UPDATE type::record('library', $id)
             SET disks = array::union($present, array::intersect(disks, $away))",
            vec![("id", json!(library)), ("present", json!(present)), ("away", json!(away))],
        )
        .await
    }

    /// Take a disk for gone: the next scan removes its items if it is still not there.
    pub async fn forget_disk(&self, library: &str, path: &str) -> anyhow::Result<()> {
        self.run(
            "UPDATE type::record('library', $id) SET disks = array::complement(disks, [$path])",
            vec![("id", json!(library)), ("path", json!(path))],
        )
        .await
    }

    // Users and sessions

    pub async fn users(&self) -> anyhow::Result<Vec<UserRow>> {
        self.rows("SELECT *, record::id(id) AS id FROM user ORDER BY lower_name", vec![]).await
    }

    pub async fn user(&self, id: &str) -> anyhow::Result<Option<UserRow>> {
        self.one("SELECT *, record::id(id) AS id FROM type::record('user', $id)", vec![("id", json!(id))])
            .await
    }

    pub async fn user_by_name(&self, name: &str) -> anyhow::Result<Option<UserRow>> {
        self.one(
            "SELECT *, record::id(id) AS id FROM user WHERE lower_name = $name",
            vec![("name", json!(name.to_lowercase()))],
        )
        .await
    }

    pub async fn put_user(&self, user: &UserRow) -> anyhow::Result<()> {
        self.put("user", &user.id, user).await
    }

    pub async fn delete_user(&self, id: &str) -> anyhow::Result<()> {
        self.run(
            "BEGIN;
             DELETE type::record('user', $id);
             DELETE session WHERE user_id = $id;
             DELETE progress WHERE user_id = $id;
             COMMIT;",
            vec![("id", json!(id))],
        )
        .await
    }

    pub async fn put_session(&self, session: &Session) -> anyhow::Result<()> {
        self.put("session", &session.id, session).await
    }

    pub async fn session(&self, token_hash: &str) -> anyhow::Result<Option<Session>> {
        self.one(
            "SELECT *, record::id(id) AS id FROM type::record('session', $id)",
            vec![("id", json!(token_hash))],
        )
        .await
    }

    pub async fn session_by_media(&self, media_hash: &str) -> anyhow::Result<Option<Session>> {
        self.one(
            "SELECT *, record::id(id) AS id FROM session WHERE media_hash = $hash",
            vec![("hash", json!(media_hash))],
        )
        .await
    }

    pub async fn delete_session(&self, id: &str) -> anyhow::Result<()> {
        self.run("DELETE type::record('session', $id)", vec![("id", json!(id))]).await
    }

    /// Sign a user out everywhere except, perhaps, here.
    pub async fn delete_sessions(&self, user: &str, except: Option<&str>) -> anyhow::Result<()> {
        self.run(
            "DELETE session WHERE user_id = $user AND record::id(id) != $except",
            vec![("user", json!(user)), ("except", json!(except))],
        )
        .await
    }

    pub async fn delete_sessions_before(&self, seen_at: u64) -> anyhow::Result<()> {
        self.run("DELETE session WHERE seen_at < $at", vec![("at", json!(seen_at))]).await
    }

    async fn put(&self, table: &str, id: &str, document: &impl Serialize) -> anyhow::Result<()> {
        self.run(
            "UPSERT type::record($table, $id) CONTENT object::remove($document, 'id')",
            vec![("table", json!(table)), ("id", json!(id)), ("document", json!(document))],
        )
        .await
    }

    // Progress

    pub async fn set_progress(&self, user: &str, item: &str, progress: Progress) -> anyhow::Result<()> {
        let id = format!("{user}_{item}");
        let row = ProgressRow { id: id.clone(), user_id: user.into(), item_id: item.into(), progress };
        self.put("progress", &id, &row).await
    }

    pub async fn progress(&self, user: &str, items: &[&str]) -> anyhow::Result<HashMap<String, Progress>> {
        let ids: Vec<String> = items.iter().map(|i| format!("{user}_{i}")).collect();
        let rows: Vec<ProgressRow> = self
            .rows(
                "SELECT *, record::id(id) AS id FROM $ids.map(|$id| type::record('progress', $id))",
                vec![("ids", json!(ids))],
            )
            .await?;
        Ok(rows.into_iter().map(|r| (r.item_id, r.progress)).collect())
    }

    /// Unfinished items, most recent first.
    pub async fn in_progress(&self, user: &str, limit: u64) -> anyhow::Result<Vec<String>> {
        let rows: Vec<ProgressRow> = self
            .rows(
                "SELECT *, record::id(id) AS id FROM progress WHERE user_id = $user AND finished = false
                 AND position_ms > 0 ORDER BY updated_at DESC LIMIT $limit",
                vec![("user", json!(user)), ("limit", json!(limit))],
            )
            .await?;
        Ok(rows.into_iter().map(|r| r.item_id).collect())
    }
}

/// Set the libraries' identifiers. Returns what to remember of them.
fn identify(known: &[LibraryRow], libraries: &mut [LibraryConfig]) -> Vec<LibraryRow> {
    let mut claimed: HashSet<String> = HashSet::new();
    let mut ids: Vec<Option<String>> = vec![None; libraries.len()];
    // The same name, perhaps on another disk; then another name for the same directory.
    let same_name = |row: &LibraryRow, l: &LibraryConfig| slug(&row.name) == l.id;
    let same_place = |row: &LibraryRow, l: &LibraryConfig| row.kind == l.kind && row.root == l.root;
    for same in [&same_name as &dyn Fn(&LibraryRow, &LibraryConfig) -> bool, &same_place] {
        for (id, library) in ids.iter_mut().zip(&*libraries).filter(|(id, _)| id.is_none()) {
            *id = known.iter().find(|r| same(r, library) && !claimed.contains(&r.id)).map(|r| r.id.clone());
            claimed.extend(id.clone());
        }
    }
    let mut rows = Vec::new();
    for (id, library) in ids.into_iter().zip(libraries) {
        let slug = library.id.clone();
        let before = id.as_ref().and_then(|id| known.iter().find(|r| r.id == *id && r.root == library.root));
        let disks = before.map(|r| r.disks.clone()).unwrap_or_default();
        library.id = id.unwrap_or_else(|| {
            // A renamed library may still have the identifier this name would give.
            let numbered = (2..).map(|n| format!("{slug}-{n}"));
            let free = |id: &String| !claimed.contains(id) && known.iter().all(|r| r.id != *id);
            std::iter::once(slug.clone()).chain(numbered).find(free).expect("there are enough numbers")
        });
        claimed.insert(library.id.clone());
        rows.push(LibraryRow {
            id: library.id.clone(),
            name: library.name.clone(),
            kind: library.kind,
            root: library.root.clone(),
            disks,
        });
    }
    rows
}

fn row_from_scan(library: &str, item: ScannedItem, now: u64) -> Row {
    let mut row = Row {
        id: item_id(library, &item.key),
        library_id: library.to_owned(),
        parent_id: item.parent.map(|p| item_id(library, &p)),
        kind: item.kind,
        sort: String::new(),
        search: String::new(),
        added_at: now,
        local: Local {
            title: item.title,
            byline: item.byline,
            year: item.year,
            date: item.date,
            index: item.index,
            group_index: item.group_index,
            overview: item.overview,
            genres: item.genres,
            external_ids: item.external_ids,
        },
        remote: None,
        looked_up_at: None,
        file: item.file,
        poster: item.poster.map(Art::File).or(item.embedded_poster.map(Art::Embedded)),
        backdrop: item.backdrop.map(Art::File),
    };
    refresh_derived(&mut row);
    row
}

/// Recompute what is derived from the rest. Call it after changing a row's metadata.
pub fn refresh_derived(row: &mut Row) {
    let title = row.title().to_owned();
    let name = selah_media::names::sort_title(&title);
    let l = &row.local;
    row.sort = match row.kind {
        ItemKind::Season | ItemKind::Episode | ItemKind::Track | ItemKind::AudiobookPart => {
            format!("{:05}.{:05} {name}", l.group_index.unwrap_or(1), l.index.unwrap_or(99_999))
        }
        // An artist's records in the order they came out.
        ItemKind::Album => format!("{:05} {name}", l.year.unwrap_or(99_999)),
        // Newest first: each digit of the date is subtracted from nine.
        ItemKind::HomeVideo => {
            let date = l.date.as_deref().unwrap_or("0000-00-00");
            let inverted: String =
                date.chars().map(|c| c.to_digit(10).map_or(c, |d| char::from(b'9' - d as u8))).collect();
            format!("{inverted} {name}")
        }
        _ => name,
    };
    row.search = [Some(title.as_str()), Some(&l.title), l.byline.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
}

impl Row {
    pub fn title(&self) -> &str {
        self.remote.as_ref().and_then(|r| r.title.as_deref()).unwrap_or(&self.local.title)
    }

    pub fn media(&self) -> Option<&MediaInfo> {
        self.file.as_ref().map(|f| &f.media)
    }

    /// What a client sees: the file's own description, filled in from metadata sites.
    pub fn into_item(self, progress: Option<Progress>) -> Item {
        let media = self.media().cloned();
        let title = self.title().to_owned();
        let remote = self.remote.unwrap_or_default();
        let local = self.local;
        let date = local.date.or(remote.date);
        let mut external_ids = remote.external_ids;
        external_ids.extend(local.external_ids);
        Item {
            id: self.id,
            library_id: self.library_id,
            parent_id: self.parent_id,
            kind: self.kind,
            title,
            byline: local.byline,
            year: local.year.or_else(|| date.as_deref()?.get(..4)?.parse().ok()),
            date,
            index: local.index,
            group_index: local.group_index,
            overview: remote.overview.or(local.overview),
            genres: if local.genres.is_empty() { remote.genres } else { local.genres },
            rating: remote.rating,
            external_ids,
            has_poster: self.poster.is_some(),
            has_backdrop: self.backdrop.is_some(),
            media,
            progress,
        }
    }
}

impl Store {
    /// Rows as items, with this user's progress.
    pub async fn present(&self, user: &str, rows: Vec<Row>) -> anyhow::Result<Vec<Item>> {
        let ids: HashSet<&str> = rows.iter().filter(|r| r.media().is_some()).map(|r| r.id.as_str()).collect();
        let ids: Vec<&str> = ids.into_iter().collect();
        let mut progress = if ids.is_empty() { HashMap::new() } else { self.progress(user, &ids).await? };
        Ok(rows
            .into_iter()
            .map(|r| {
                let p = progress.remove(&r.id);
                r.into_item(p)
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configure(known: &mut Vec<LibraryRow>, specs: &[&str]) -> Vec<String> {
        let mut libraries: Vec<LibraryConfig> = specs.iter().map(|s| s.parse().unwrap()).collect();
        for row in identify(known, &mut libraries) {
            known.retain(|r| r.id != row.id);
            known.push(row);
        }
        libraries.into_iter().map(|l| l.id).collect()
    }

    #[test]
    fn libraries_keep_their_identifiers() {
        let known = &mut Vec::new();
        assert_eq!(configure(known, &["movies=/a", "music=/p"]), ["movies", "music"]);
        // Another name, another disk, and left out for a while.
        assert_eq!(configure(known, &["movies:Films=/a"]), ["movies"]);
        assert_eq!(configure(known, &["movies:Films=/b", "music=/p"]), ["movies", "music"]);
        // A new library with a name that was given up does not get the old one's items.
        assert_eq!(configure(known, &["movies=/c", "movies:Films=/b"]), ["movies-2", "movies"]);
        assert_eq!(configure(known, &["movies:Films=/b", "movies=/c"]), ["movies", "movies-2"]);
        // The same directory as something else is another library.
        assert_eq!(configure(known, &["home_videos:Clips=/b", "movies:Films=/b"]), ["clips", "movies"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn podcasts_leave_an_older_database() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        // As schema 1 had them.
        store
            .run(
                "UPDATE meta:schema SET version = 1;
                 FOR $kind IN ['podcast', 'podcast_episode', 'movie'] {
                     CREATE type::record('item', $kind) CONTENT {
                         library_id: IF $kind = 'movie' { 'movies' } ELSE { 'podcasts' }, parent_id: NULL,
                         kind: $kind, origin: 'disk', sort: $kind, search: $kind, added_at: 1,
                         local: { title: $kind, genres: [], external_ids: {} },
                         enclosure: NULL, feed_url: NULL };
                     CREATE type::record('progress', $kind) CONTENT {
                         user_id: 'u', item_id: $kind, position_ms: 20000, finished: false, updated_at: 1 };
                 };
                 CREATE library:podcasts CONTENT { name: 'P', kind: 'podcasts', root: '/p', disks: [] };
                 CREATE library:movies CONTENT { name: 'Movies', kind: 'movies', root: '/m', disks: [] };",
                vec![],
            )
            .await
            .unwrap();

        for _ in 0..2 {
            store.migrate().await.unwrap();
            let items: Vec<Value> =
                store.rows("SELECT *, record::id(id) AS id FROM item", vec![]).await.unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(items[0]["id"], "movie");
            assert!(["origin", "enclosure", "feed_url"].iter().all(|f| items[0].get(f).is_none()));
            assert_eq!(store.library_rows("movies").await.unwrap().len(), 1);
            assert_eq!(store.in_progress("u", 10).await.unwrap(), ["movie"]);
            let left = store.left_out_libraries().await.unwrap();
            assert_eq!(left.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["movies"]);
        }
        let version: Option<Value> = store.one("SELECT version FROM meta:schema", vec![]).await.unwrap();
        assert_eq!(version.unwrap()["version"], SCHEMA);
    }
}
