//! The library index, in one SQLite file under the user's data dir.
//!
//! It holds which folders are sources and what files they hold, and what rosier
//! learned or was told about each file (favorites, stars, hidden files, where a
//! video or book was left, dates taken, shapes, turns, bookmarks and page
//! layouts). rosier never writes the media files themselves.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use rayon::slice::ParallelSliceMut as _;
use rusqlite::{Connection, OptionalExtension as _, params};

use crate::media::{self, Entry, Kind, Version};

mod scan;
pub use scan::{SyncStats, add_file, sync_source};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS source (
    id    INTEGER PRIMARY KEY,
    path  BLOB NOT NULL UNIQUE,
    added INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS item (
    id        INTEGER PRIMARY KEY,
    source_id INTEGER NOT NULL REFERENCES source(id) ON DELETE CASCADE,
    path      BLOB NOT NULL UNIQUE,
    kind      INTEGER NOT NULL,
    size      INTEGER NOT NULL,
    mtime     INTEGER NOT NULL,
    -- Not 0 when the last scan did not find the file: 1 when its source
    -- folder was there (deleted), 2 when it was not (a drive taken out).
    -- Kept so playlists can show it as missing instead of losing it.
    missing   INTEGER NOT NULL DEFAULT 0,
    -- The nanoseconds of mtime (see Entry::mtime_ns); added after 0.10.2, so
    -- 0 in rows indexed before it until the next scan reads them.
    mtime_ns  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS item_source ON item(source_id);
-- The highest number of an item deleted. New ones go on from there, as another
-- rosier may still have marks for the file that had it.
CREATE TABLE IF NOT EXISTS last_gone (
    one INTEGER PRIMARY KEY CHECK (one = 1),
    id  INTEGER NOT NULL
);
CREATE TRIGGER IF NOT EXISTS item_gone AFTER DELETE ON item BEGIN
    INSERT INTO last_gone (one, id) VALUES (1, OLD.id)
        ON CONFLICT(one) DO UPDATE SET id = MAX(id, excluded.id);
END;
-- Folders inside a source that the user chose to hide (files untouched).
CREATE TABLE IF NOT EXISTS excluded (
    path BLOB PRIMARY KEY
);
-- Files the user hid from the library one by one (files untouched).
CREATE TABLE IF NOT EXISTS hidden_item (
    item_id INTEGER PRIMARY KEY REFERENCES item(id) ON DELETE CASCADE
);
-- What rosier knows about each video: its length (read once in the
-- background, for the tiles) and where the user stopped watching it. For a
-- book, its page count and the first page shown where the user stopped.
CREATE TABLE IF NOT EXISTS watch (
    item_id  INTEGER PRIMARY KEY REFERENCES item(id) ON DELETE CASCADE,
    duration REAL,
    position REAL NOT NULL DEFAULT 0,
    -- When the position was saved (seconds since the epoch).
    at       INTEGER NOT NULL DEFAULT 0,
    -- 1 once a book was read to its end.
    finished INTEGER NOT NULL DEFAULT 0
);
-- Folders below a source where another drive was mounted when its files were
-- last seen. While it is out, its files are away, not deleted.
CREATE TABLE IF NOT EXISTS drive (
    source_id INTEGER NOT NULL REFERENCES source(id) ON DELETE CASCADE,
    path      BLOB NOT NULL,
    PRIMARY KEY (source_id, path)
);
-- Seconds watched in each stretch of a video (little-endian f32s).
CREATE TABLE IF NOT EXISTS heat (
    item_id INTEGER PRIMARY KEY REFERENCES item(id) ON DELETE CASCADE,
    bins    BLOB NOT NULL
);
-- The A-B loop the user set in a video, in seconds.
CREATE TABLE IF NOT EXISTS ab_loop (
    item_id INTEGER PRIMARY KEY REFERENCES item(id) ON DELETE CASCADE,
    a       REAL NOT NULL,
    b       REAL NOT NULL
);
-- Stars the user gave a file (1 to 5; no row is unrated).
CREATE TABLE IF NOT EXISTS rating (
    item_id INTEGER PRIMARY KEY REFERENCES item(id) ON DELETE CASCADE,
    stars   INTEGER NOT NULL CHECK (stars BETWEEN 1 AND 5)
);
-- When each picture was taken, read once from its Exif (seconds since 1970
-- on the camera's clock; 0: it has no date).
CREATE TABLE IF NOT EXISTS taken (
    item_id INTEGER PRIMARY KEY REFERENCES item(id) ON DELETE CASCADE,
    at      INTEGER NOT NULL
);
-- Width and height of each picture as shown (turned by its Exif), read
-- from its header for the justified grid (0, 0: the header did not say).
CREATE TABLE IF NOT EXISTS shape (
    item_id INTEGER PRIMARY KEY REFERENCES item(id) ON DELETE CASCADE,
    w       INTEGER NOT NULL,
    h       INTEGER NOT NULL
);
-- What the search compares of the prompt an AI image generator wrote into each
-- picture (empty: it has none). Filled only while prompts are searched.
CREATE TABLE IF NOT EXISTS prompt (
    item_id INTEGER PRIMARY KEY REFERENCES item(id) ON DELETE CASCADE,
    text    TEXT NOT NULL
);
-- Book view per folder or book (crate::book::Layout as bits). A folder
-- without a row is shown one item at a time.
CREATE TABLE IF NOT EXISTS book_layout (
    path BLOB PRIMARY KEY,
    bits INTEGER NOT NULL
);
-- Whether a book's pages show without their margins, where the user said so for
-- that book. The others follow the setting.
CREATE TABLE IF NOT EXISTS book_crop (
    path BLOB PRIMARY KEY,
    crop INTEGER NOT NULL
);
-- Pictures the user turned, in quarter turns clockwise (1 to 3).
CREATE TABLE IF NOT EXISTS turn (
    path    BLOB PRIMARY KEY,
    quarter INTEGER NOT NULL
);
-- Pages of a book the user bookmarked (from 0).
CREATE TABLE IF NOT EXISTS bookmark (
    path BLOB NOT NULL,
    page INTEGER NOT NULL,
    PRIMARY KEY (path, page)
);
-- Pages of a book the user set alone in a spread, shifting the pairs after
-- them, and those to skip (comma separated, from 0); kept for the file of that size and
-- modification time only.
CREATE TABLE IF NOT EXISTS book_shift (
    path  BLOB PRIMARY KEY,
    size     INTEGER NOT NULL,
    mtime    INTEGER NOT NULL,
    mtime_ns INTEGER NOT NULL,
    pages    TEXT NOT NULL
);
-- Colors the user gave folders on Windows and Linux, in the order they
-- were put on (on macOS they are the folders' Finder tags).
CREATE TABLE IF NOT EXISTS folder_color (
    path  BLOB NOT NULL,
    color INTEGER NOT NULL CHECK (color BETWEEN 1 AND 7),
    PRIMARY KEY (path, color)
);
-- Folders and books opened, and when last (milliseconds since 1970).
CREATE TABLE IF NOT EXISTS recent (
    path BLOB PRIMARY KEY,
    at   INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS playlist (
    id      INTEGER PRIMARY KEY,
    name    TEXT NOT NULL UNIQUE,
    created INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS playlist_item (
    playlist_id INTEGER NOT NULL REFERENCES playlist(id) ON DELETE CASCADE,
    item_id     INTEGER NOT NULL REFERENCES item(id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    PRIMARY KEY (playlist_id, item_id)
);
-- Deleting an item looks its rows here up by item alone. Without this, a
-- folder taken out read every favorite once per file in it.
CREATE INDEX IF NOT EXISTS playlist_item_item ON playlist_item(item_id);
-- Structured AI generation metadata extracted from images and videos.
CREATE TABLE IF NOT EXISTS ai_meta (
    item_id        INTEGER PRIMARY KEY REFERENCES item(id) ON DELETE CASCADE,
    tool           TEXT NOT NULL,
    prompt         TEXT NOT NULL DEFAULT '',
    negative       TEXT NOT NULL DEFAULT '',
    prompt_fold    TEXT NOT NULL DEFAULT '',
    negative_fold  TEXT NOT NULL DEFAULT '',
    steps          INTEGER,
    sampler        TEXT,
    cfg_scale      REAL,
    seed           INTEGER,
    model          TEXT,
    model_hash     TEXT,
    aesthetic      REAL,
    hypernet       TEXT,
    hypernet_str   REAL,
    clip_skip      INTEGER,
    ensd           INTEGER,
    batch_size     INTEGER,
    batch_pos      INTEGER,
    settings_line  TEXT,
    workflow_json  TEXT,
    no_metadata    INTEGER NOT NULL DEFAULT 0,
    has_error      INTEGER NOT NULL DEFAULT 0,
    parser_ver     INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS ai_meta_sampler ON ai_meta(sampler);
CREATE INDEX IF NOT EXISTS ai_meta_model ON ai_meta(model);
CREATE INDEX IF NOT EXISTS ai_meta_model_hash ON ai_meta(model_hash);
CREATE INDEX IF NOT EXISTS ai_meta_seed ON ai_meta(seed);
-- ComfyUI workflow nodes and their input properties.
CREATE TABLE IF NOT EXISTS comfy_node (
    id      INTEGER PRIMARY KEY,
    item_id INTEGER NOT NULL REFERENCES item(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    name    TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS comfy_node_item ON comfy_node(item_id);
CREATE INDEX IF NOT EXISTS comfy_node_name ON comfy_node(name COLLATE NOCASE);
CREATE TABLE IF NOT EXISTS comfy_node_prop (
    id      INTEGER PRIMARY KEY,
    node_id INTEGER NOT NULL REFERENCES comfy_node(id) ON DELETE CASCADE,
    name    TEXT NOT NULL,
    value   TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS comfy_node_prop_node ON comfy_node_prop(node_id);
CREATE INDEX IF NOT EXISTS comfy_node_prop_name ON comfy_node_prop(name COLLATE NOCASE);
-- NSFW state per item: 1 manual NSFW, 2 auto-detected NSFW, -1 manual SFW override.
CREATE TABLE IF NOT EXISTS nsfw (
    item_id INTEGER PRIMARY KEY REFERENCES item(id) ON DELETE CASCADE,
    state   INTEGER NOT NULL CHECK (state IN (-1, 1, 2))
);
-- User-defined custom tags and item-tag relations.
CREATE TABLE IF NOT EXISTS tag (
    id   INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE
);
CREATE TABLE IF NOT EXISTS item_tag (
    item_id INTEGER NOT NULL REFERENCES item(id) ON DELETE CASCADE,
    tag_id  INTEGER NOT NULL REFERENCES tag(id) ON DELETE CASCADE,
    PRIMARY KEY (item_id, tag_id)
);
CREATE INDEX IF NOT EXISTS item_tag_tag ON item_tag(tag_id);
-- Saved search and filter queries serialized as JSON.
CREATE TABLE IF NOT EXISTS saved_query (
    id         INTEGER PRIMARY KEY,
    name       TEXT NOT NULL UNIQUE COLLATE NOCASE,
    query_json TEXT NOT NULL,
    created    INTEGER NOT NULL,
    modified   INTEGER NOT NULL
);
-- Local AI model folders and cached file metadata / hashes (Phase 6a).
CREATE TABLE IF NOT EXISTS model_folder (
    id       INTEGER PRIMARY KEY,
    path     BLOB NOT NULL UNIQUE,
    category TEXT
);
CREATE TABLE IF NOT EXISTS local_model (
    id           INTEGER PRIMARY KEY,
    folder_id    INTEGER NOT NULL REFERENCES model_folder(id) ON DELETE CASCADE,
    path         BLOB NOT NULL UNIQUE,
    filename     TEXT NOT NULL,
    category     TEXT,
    file_size    INTEGER NOT NULL,
    mtime        INTEGER NOT NULL,
    sha256       TEXT,
    autov2       TEXT,
    legacy_hash  TEXT,
    preview_path BLOB,
    base_model   TEXT,
    tags_json    TEXT
);
CREATE INDEX IF NOT EXISTS local_model_autov2 ON local_model(autov2);
CREATE INDEX IF NOT EXISTS local_model_sha256 ON local_model(sha256);
-- Opt-in Civitai model-version metadata cache (Phase 6b).
CREATE TABLE IF NOT EXISTS civitai_cache (
    hash          TEXT PRIMARY KEY,
    model_id      INTEGER,
    version_id    INTEGER,
    model_name    TEXT,
    version_name  TEXT,
    model_type    TEXT,
    base_model    TEXT,
    trained_json  TEXT,
    preview_url   TEXT,
    preview_video INTEGER NOT NULL DEFAULT 0,
    preview_nsfw  INTEGER NOT NULL DEFAULT 0,
    source_host   TEXT NOT NULL,
    not_found     INTEGER NOT NULL DEFAULT 0,
    tried_red     INTEGER NOT NULL DEFAULT 0,
    queried_hash  TEXT,
    synced_at     INTEGER NOT NULL
);
";

/// Opens the database at `path`, creating it and its tables if needed.
/// Every open checks the tables, because the file may have been replaced
/// since the last one (by an older database, for one).
pub fn open(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
    // A new one is made in one go: each table on its own waits for the disk.
    let new: bool = conn.query_row("SELECT NOT EXISTS (SELECT 1 FROM sqlite_master)", [], |r| r.get(0))?;
    if new {
        conn.execute_batch("BEGIN IMMEDIATE")?;
    }
    conn.execute_batch(SCHEMA)?;
    migrate(&conn)?;
    if new {
        conn.execute_batch("COMMIT")?;
    }
    Ok(conn)
}

/// Brings a database made by an older rosier up to `SCHEMA`.
fn migrate(conn: &Connection) -> Result<()> {
    add_column(conn, "item", "mtime_ns")?;
    // Whether the source's files were last seen on a device of its own (a
    // mount point), so an empty folder left there reads as a drive out.
    add_column(conn, "source", "mounted")?;
    // Folders added in private mode, forgotten when rosier quits or, after
    // a crash, at the next start.
    add_column(conn, "source", "private")?;
    // Books read to their end.
    add_column(conn, "watch", "finished")?;
    // These say when they were taken, which rosier could not read up to
    // 0.18.0: those noted as without a date are looked at once more.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 1 {
        conn.execute_batch(
            "DELETE FROM taken WHERE at = 0 AND item_id IN (SELECT id FROM item
                WHERE lower(substr(CAST(path AS TEXT), -4)) IN ('.cr3', '.raf', '.orf', '.rw2'));
             PRAGMA user_version = 1;",
        )?;
    }
    // Prompts are read from the pixels too now. A PNG noted without one is
    // looked at again.
    if version < 2 {
        conn.execute_batch(
            "DELETE FROM prompt WHERE text = '' AND item_id IN (SELECT id FROM item
                WHERE lower(substr(CAST(path AS TEXT), -4)) = '.png');
             PRAGMA user_version = 2;",
        )?;
    }
    if version < 3 {
        conn.execute_batch("PRAGMA user_version = 3;")?;
    }
    if version < 4 {
        conn.execute_batch("PRAGMA user_version = 4;")?;
    }
    if version < 5 {
        conn.execute_batch("PRAGMA user_version = 5;")?;
    }
    Ok(())
}

/// Adds the integer `column`, 0 in every row, to a `table` made without it.
fn add_column(conn: &Connection, table: &str, column: &str) -> Result<()> {
    let has: bool =
        conn.query_row("SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)", [table, column], |r| {
            r.get(0)
        })?;
    if !has {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"))?;
    }
    Ok(())
}

/// Opens the database at `path` for reading only, for commands that only look
/// at it. It must not create a database or migrate its schema.
pub fn open_read_only(path: &Path) -> Result<Connection> {
    Ok(Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?)
}

pub struct SourceCounts {
    pub source: Source,
    pub present: i64,
    pub missing: i64,
}

pub fn source_counts(conn: &Connection) -> Result<Vec<SourceCounts>> {
    let mut st = conn.prepare(
        "SELECT s.id, s.path, COUNT(CASE WHEN i.missing = 0 THEN 1 END),
         COUNT(CASE WHEN i.missing != 0 THEN 1 END)
         FROM source s LEFT JOIN item i ON i.source_id = s.id GROUP BY s.id ORDER BY s.id",
    )?;
    Ok(st
        .query_map([], |r| {
            Ok(SourceCounts {
                source: Source { id: r.get(0)?, path: blob_path(r.get(1)?) },
                present: r.get(2)?,
                missing: r.get(3)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}

/// Counts rows, including missing items. A rating counts once, not per star.
pub fn counts(conn: &Connection) -> Result<Vec<(&'static str, i64)>> {
    let queries = [
        ("sources", "SELECT COUNT(*) FROM source"),
        ("items", "SELECT COUNT(*) FROM item"),
        ("present", "SELECT COUNT(*) FROM item WHERE missing = 0"),
        ("missing", "SELECT COUNT(*) FROM item WHERE missing != 0"),
        ("images", "SELECT COUNT(*) FROM item WHERE kind = 0"),
        ("videos", "SELECT COUNT(*) FROM item WHERE kind = 1"),
        ("books", "SELECT COUNT(*) FROM item WHERE kind = 2"),
        (
            "favorites",
            "SELECT COUNT(*) FROM playlist_item pi JOIN playlist p ON p.id = pi.playlist_id WHERE p.name = 'favorites'",
        ),
        ("ratings", "SELECT COUNT(*) FROM rating"),
        ("excluded", "SELECT COUNT(*) FROM excluded"),
    ];
    queries.into_iter().map(|(name, sql)| Ok((name, conn.query_row(sql, [], |r| r.get(0))?))).collect()
}

pub fn removal_counts(conn: &Connection, source: i64) -> Result<Vec<(&'static str, i64)>> {
    let queries = [
        ("items", "SELECT COUNT(*) FROM item WHERE source_id = ?1"),
        ("ratings", "SELECT COUNT(*) FROM rating JOIN item ON item.id = rating.item_id WHERE source_id = ?1"),
        (
            "favorites",
            "SELECT COUNT(*) FROM playlist_item pi JOIN playlist p ON p.id = pi.playlist_id JOIN item ON item.id = pi.item_id WHERE source_id = ?1 AND p.name = 'favorites'",
        ),
        ("watch_records", "SELECT COUNT(*) FROM watch JOIN item ON item.id = watch.item_id WHERE source_id = ?1"),
        ("heat_records", "SELECT COUNT(*) FROM heat JOIN item ON item.id = heat.item_id WHERE source_id = ?1"),
    ];
    queries.into_iter().map(|(name, sql)| Ok((name, conn.query_row(sql, [source], |r| r.get(0))?))).collect()
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Paths are stored as the platform's own encoding of the OS string, so any
/// file name round-trips (not only valid UTF-8).
pub(crate) fn path_blob(p: &Path) -> &[u8] {
    p.as_os_str().as_encoded_bytes()
}

/// The path `path_blob` wrote as `b`. An older rosier, built with another Rust,
/// may have written it, so nothing is taken for granted of the bytes.
#[cfg(not(windows))]
fn blob_path(b: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt as _;
    std::ffi::OsString::from_vec(b).into()
}

#[cfg(windows)]
fn blob_path(b: Vec<u8>) -> PathBuf {
    use std::os::windows::ffi::OsStringExt as _;
    match String::from_utf8(b) {
        Ok(path) => path.into(),
        Err(e) => std::ffi::OsString::from_wide(&wide(e.as_bytes())).into(),
    }
}

/// The UTF-16 of a Windows path in the encoding `path_blob` keeps. That is
/// UTF-8 in which half a surrogate pair, as a file name may have, takes three
/// bytes of its own.
#[cfg(any(windows, test))]
fn wide(mut b: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(b.len());
    let half = |w: &[u8]| w[0] == 0xED && w[1] & 0xE0 == 0xA0 && w[2] & 0xC0 == 0x80;
    while let Some(k) = b.windows(3).position(half) {
        out.extend(String::from_utf8_lossy(&b[..k]).encode_utf16());
        out.push(0xD000 | u16::from(b[k + 1] & 0x3F) << 6 | u16::from(b[k + 2] & 0x3F));
        b = &b[k + 3..];
    }
    out.extend(String::from_utf8_lossy(b).encode_utf16());
    out
}

/// Where the user is in a video or a book.
///
/// For a video, `duration` is its length and `position` where playback stopped,
/// in seconds. For a book they are its page count and the page reading stopped
/// at (counted from 0). `position` 0 means from the start (never watched or
/// read, or finished).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Watch {
    pub duration: Option<f64>,
    pub position: f64,
    pub at: i64,
    /// Watched or read to its end, also while it is seen again.
    pub finished: bool,
}

#[derive(Debug, Clone)]
pub struct Source {
    pub id: i64,
    pub path: PathBuf,
}

pub fn sources(conn: &Connection) -> Result<Vec<Source>> {
    let mut st = conn.prepare("SELECT id, path FROM source ORDER BY id")?;
    let rows = st.query_map([], |r| Ok(Source { id: r.get(0)?, path: blob_path(r.get(1)?) }))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Which of `sources` the file or folder `path` is in.
pub fn source_of(sources: &[Source], path: &Path) -> Option<usize> {
    sources.iter().position(|s| path.starts_with(&s.path))
}

/// Whether file `id` of the library is not `file` but another. A name changed in
/// case only is the same file's where the system ignores case.
pub fn is_another(conn: &Connection, id: i64, file: &Path) -> Result<bool> {
    let now = conn.query_row("SELECT path FROM item WHERE id = ?1", [id], |r| r.get::<_, Vec<u8>>(0)).optional()?;
    let same = |now: &[u8]| {
        let ignore_case = cfg!(any(windows, target_os = "macos"));
        now == path_blob(file) || (ignore_case && scan::fold(now) == scan::fold(path_blob(file)))
    };
    Ok(now.is_some_and(|now| !same(&now)))
}

/// Adds `path` as a source, unless a source already holds it, as its files are
/// then already in the library.
pub fn add_source(conn: &Connection, path: &Path) -> Result<()> {
    add_source_in(conn, path, false)
}

/// Adds `path` as a source, in private mode or not (see `add_source`).
///
/// A folder new to the library in private mode is marked, so a crash does not
/// leave it in for good (see `forget_private_sources`). One added outside
/// private mode is the library's from then on. The folder and its mark are
/// saved together or not at all.
pub fn add_source_in(conn: &Connection, path: &Path, private: bool) -> Result<()> {
    let path = crate::media::canonical_or_original(path);
    let tx = conn.unchecked_transaction()?;
    let existing = sources(&tx)?;
    if source_of(&existing, &path).is_some() {
        if !private {
            tx.execute("UPDATE source SET private = 0 WHERE path = ?1", [path_blob(&path)])?;
            tx.commit()?;
        }
        return Ok(());
    }
    // Not a private folder around one of the library's: it would take that
    // one's files over, and forgetting it would forget their stars.
    if private && existing.iter().any(|s| s.path.starts_with(&path) && !is_private(&tx, s.id)) {
        return Ok(());
    }
    tx.execute(
        "INSERT INTO source (path, added, private) VALUES (?1, ?2, ?3)",
        params![path_blob(&path), now(), i64::from(private)],
    )?;
    let parent = tx.last_insert_rowid();
    // Keep item ids: favorites, ratings and playback history refer to them.
    for child in existing.iter().filter(|s| s.path.starts_with(&path)) {
        tx.execute("UPDATE item SET source_id = ?1 WHERE source_id = ?2", params![parent, child.id])?;
        // A drive that is out now, with its files kept for when it is back, is
        // known by where it was mounted. The child itself may be such a place.
        tx.execute("UPDATE drive SET source_id = ?1 WHERE source_id = ?2", params![parent, child.id])?;
        tx.execute(
            "INSERT OR IGNORE INTO drive (source_id, path) SELECT ?1, path FROM source WHERE id = ?2 AND mounted != 0",
            params![parent, child.id],
        )?;
        tx.execute("DELETE FROM source WHERE id = ?1", [child.id])?;
    }
    tx.commit()?;
    Ok(())
}

fn is_private(conn: &Connection, source: i64) -> bool {
    conn.query_row("SELECT private FROM source WHERE id = ?1", [source], |r| r.get::<_, i64>(0)).is_ok_and(|p| p != 0)
}

/// The folders another rosier on this database added in private mode, which are
/// those marked so and not among `own`.
///
/// They are shown in that one alone. Shown here too, their thumbnails and names
/// were kept.
pub fn private_elsewhere(conn: &Connection, own: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut st = conn.prepare("SELECT path FROM source WHERE private != 0")?;
    let all = st.query_map([], |r| Ok(blob_path(r.get(0)?)))?.collect::<Result<Vec<_>, _>>()?;
    Ok(all.into_iter().filter(|p| !own.contains(p)).collect())
}

/// The hidden folders, but for those inside `elsewhere`, which another rosier
/// shows in private mode.
pub fn excluded_here(conn: &Connection, elsewhere: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut hidden = excluded(conn)?;
    hidden.retain(|x| !elsewhere.iter().any(|d| x.starts_with(d)));
    Ok(hidden)
}

/// Every file that the last scans found, sorted by path.
pub fn present_items(conn: &Connection) -> Result<Vec<Entry>> {
    let mut st = conn.prepare("SELECT id, path, kind, size, mtime, mtime_ns FROM item WHERE missing = 0")?;
    let mut v: Vec<Entry> = st.query_map([], entry_row)?.collect::<Result<_, _>>()?;
    // A large library has hundreds of thousands of paths: sorted on every
    // core, the sort takes a quarter of the time.
    v.par_sort_by(|a, b| media::natural_cmp(&a.path, &b.path));
    Ok(v)
}

fn entry_row(r: &rusqlite::Row) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: r.get(0)?,
        path: blob_path(r.get(1)?),
        kind: match r.get::<_, i64>(2)? {
            1 => Kind::Video,
            2 => Kind::Book,
            _ => Kind::Image,
        },
        size: r.get::<_, i64>(3)? as u64,
        mtime: r.get::<_, i64>(4)? as u64,
        mtime_ns: r.get::<_, i64>(5)? as u32,
    })
}

/// The files the user has marked in any way.
pub struct Marked {
    ids: HashSet<i64>,
    paths: HashSet<PathBuf>,
}

impl Marked {
    pub fn has(&self, e: &Entry) -> bool {
        self.ids.contains(&e.id) || self.paths.contains(&e.path)
    }
}

/// Those with stars, favorites, hidden files, manual NSFW/SFW marks, custom
/// tags, turns, bookmarks and margins cropped.
pub fn marked(conn: &Connection) -> Result<Marked> {
    let mut ids = hidden_items(conn)?;
    ids.extend(favorites(conn)?);
    ids.extend(ratings(conn)?.into_keys());
    let mut st = conn.prepare("SELECT item_id FROM nsfw WHERE state IN (-1, 1)")?;
    for row in st.query_map([], |r| r.get::<_, i64>(0))? {
        ids.insert(row?);
    }
    let mut st = conn.prepare("SELECT DISTINCT item_id FROM item_tag")?;
    for row in st.query_map([], |r| r.get::<_, i64>(0))? {
        ids.insert(row?);
    }
    let paths = turns(conn)?.into_keys().chain(bookmarks(conn)?.into_keys()).chain(crops(conn)?.into_keys()).collect();
    Ok(Marked { ids, paths })
}

/// Sums over the files in the index. They differ once a file was added,
/// changed or went, by this rosier or another one on the same library.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stamp([f64; 5]);

/// The stamp of the files `present_items` lists, without reading them all in.
pub fn stamp(conn: &Connection) -> Result<Stamp> {
    let sums =
        "SELECT COUNT(*) * 1.0, TOTAL(id), TOTAL(size), TOTAL(mtime), TOTAL(mtime_ns) FROM item WHERE missing = 0";
    Ok(conn.query_row(sums, [], |r| Ok(Stamp([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?])))?)
}

/// Every file that the last scans found outside the hidden folders.
pub fn visible_items(conn: &Connection) -> Result<Vec<Entry>> {
    let hidden = excluded(conn)?;
    let mut items = present_items(conn)?;
    items.retain(|e| !hidden.iter().any(|x| e.path.starts_with(x)));
    Ok(items)
}

/// The file at `path`, if it is in the index, present and not hidden. This is
/// one row of `visible_items`, read without reading the rest.
pub fn visible_item(conn: &Connection, path: &Path) -> Result<Option<Entry>> {
    if excluded(conn)?.iter().any(|x| path.starts_with(x)) {
        return Ok(None);
    }
    let mut st =
        conn.prepare("SELECT id, path, kind, size, mtime, mtime_ns FROM item WHERE missing = 0 AND path = ?1")?;
    Ok(st.query_map([path_blob(path)], entry_row)?.next().transpose()?)
}

const FAVORITES: &str = "favorites";

/// The built-in favorites playlist, created on first use.
fn favorites_id(conn: &Connection) -> Result<i64> {
    conn.execute("INSERT OR IGNORE INTO playlist (name, created) VALUES (?1, ?2)", params![FAVORITES, now()])?;
    Ok(conn.query_row("SELECT id FROM playlist WHERE name = ?1", [FAVORITES], |r| r.get(0))?)
}

/// Item ids in the favorites playlist, in the order they were added.
pub fn favorites(conn: &Connection) -> Result<Vec<i64>> {
    let id = favorites_id(conn)?;
    let mut st = conn.prepare("SELECT item_id FROM playlist_item WHERE playlist_id = ?1 ORDER BY position")?;
    let rows = st.query_map([id], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn set_favorite(conn: &Connection, item_id: i64, on: bool) -> Result<()> {
    let id = favorites_id(conn)?;
    if on {
        conn.execute(
            "INSERT OR IGNORE INTO playlist_item (playlist_id, item_id, position)
             VALUES (?1, ?2, (SELECT COALESCE(MAX(position), 0) + 1 FROM playlist_item WHERE playlist_id = ?1))",
            params![id, item_id],
        )?;
    } else {
        conn.execute("DELETE FROM playlist_item WHERE playlist_id = ?1 AND item_id = ?2", params![id, item_id])?;
    }
    Ok(())
}

/// Stars of every rated file, by item id.
pub fn ratings(conn: &Connection) -> Result<HashMap<i64, u8>> {
    let mut st = conn.prepare("SELECT item_id, stars FROM rating")?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Gives a file 1 to 5 stars. 0 takes its rating away.
pub fn set_rating(conn: &Connection, item_id: i64, stars: u8) -> Result<()> {
    if stars == 0 {
        conn.execute("DELETE FROM rating WHERE item_id = ?1", [item_id])?;
    } else {
        conn.execute(
            "INSERT INTO rating (item_id, stars) VALUES (?1, ?2)
             ON CONFLICT(item_id) DO UPDATE SET stars = excluded.stars",
            params![item_id, stars.min(5)],
        )?;
    }
    Ok(())
}

/// Book view of each folder or book that has one.
pub fn layouts(conn: &Connection) -> Result<HashMap<PathBuf, i64>> {
    let mut st = conn.prepare("SELECT path, bits FROM book_layout")?;
    let rows = st.query_map([], |r| Ok((blob_path(r.get(0)?), r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Remembers the book view of `path`. None forgets it.
pub fn set_layout(conn: &Connection, path: &Path, bits: Option<i64>) -> Result<()> {
    match bits {
        Some(b) => conn.execute(
            "INSERT INTO book_layout (path, bits) VALUES (?1, ?2) ON CONFLICT(path) DO UPDATE SET bits = excluded.bits",
            params![path_blob(path), b],
        )?,
        None => conn.execute("DELETE FROM book_layout WHERE path = ?1", [path_blob(path)])?,
    };
    Ok(())
}

/// The books whose margins the user had cropped (true) or kept, each for
/// itself.
pub fn crops(conn: &Connection) -> Result<HashMap<PathBuf, bool>> {
    let mut st = conn.prepare("SELECT path, crop FROM book_crop")?;
    let rows = st.query_map([], |r| Ok((blob_path(r.get(0)?), r.get::<_, i64>(1)? != 0)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn set_crop(conn: &Connection, path: &Path, crop: bool) -> Result<()> {
    conn.execute(
        "INSERT INTO book_crop (path, crop) VALUES (?1, ?2) ON CONFLICT(path) DO UPDATE SET crop = excluded.crop",
        params![path_blob(path), i64::from(crop)],
    )?;
    Ok(())
}

/// The folders and books opened last, and when.
pub fn recent(conn: &Connection) -> Result<Vec<(PathBuf, i64)>> {
    let mut st = conn.prepare("SELECT path, at FROM recent ORDER BY at DESC")?;
    let rows = st.query_map([], |r| Ok((blob_path(r.get(0)?), r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Remembers that `path` was opened at `at`. None forgets it. Only the last
/// `recent::KEPT` are kept.
pub fn set_recent(conn: &Connection, path: &Path, at: Option<i64>) -> Result<()> {
    let Some(at) = at else {
        conn.execute("DELETE FROM recent WHERE path = ?1", [path_blob(path)])?;
        return Ok(());
    };
    conn.execute(
        "INSERT INTO recent (path, at) VALUES (?1, ?2) ON CONFLICT(path) DO UPDATE SET at = max(at, excluded.at)",
        params![path_blob(path), at],
    )?;
    conn.execute(
        "DELETE FROM recent WHERE path NOT IN (SELECT path FROM recent ORDER BY at DESC LIMIT ?1)",
        [crate::recent::KEPT as i64],
    )?;
    Ok(())
}

/// The pictures the user turned, in quarter turns clockwise.
pub fn turns(conn: &Connection) -> Result<HashMap<PathBuf, u8>> {
    let mut st = conn.prepare("SELECT path, quarter FROM turn")?;
    let mut out = HashMap::new();
    for row in st.query_map([], |r| Ok((blob_path(r.get(0)?), r.get::<_, i64>(1)?)))? {
        let (path, q) = row?;
        out.insert(path, (q.rem_euclid(4)) as u8);
    }
    Ok(out)
}

/// Keeps the picture at `path` turned `quarter` quarters clockwise. 0 is as the
/// file has it.
pub fn set_turn(conn: &Connection, path: &Path, quarter: u8) -> Result<()> {
    if quarter.is_multiple_of(4) {
        conn.execute("DELETE FROM turn WHERE path = ?1", params![path_blob(path)])?;
    } else {
        conn.execute(
            "INSERT OR REPLACE INTO turn (path, quarter) VALUES (?1, ?2)",
            params![path_blob(path), i64::from(quarter % 4)],
        )?;
    }
    Ok(())
}

/// The bookmarked pages of each book.
pub fn bookmarks(conn: &Connection) -> Result<HashMap<PathBuf, std::collections::BTreeSet<usize>>> {
    let mut st = conn.prepare("SELECT path, page FROM bookmark")?;
    let mut out: HashMap<PathBuf, std::collections::BTreeSet<usize>> = HashMap::new();
    for row in st.query_map([], |r| Ok((blob_path(r.get(0)?), r.get::<_, i64>(1)?)))? {
        let (path, page) = row?;
        out.entry(path).or_default().insert(page as usize);
    }
    Ok(out)
}

/// Bookmarks page `page` of the book at `path`, or takes the bookmark away with
/// `on` false.
pub fn set_bookmark(conn: &Connection, path: &Path, page: usize, on: bool) -> Result<()> {
    if on {
        conn.execute(
            "INSERT OR IGNORE INTO bookmark (path, page) VALUES (?1, ?2)",
            params![path_blob(path), page as i64],
        )?;
    } else {
        conn.execute("DELETE FROM bookmark WHERE path = ?1 AND page = ?2", params![path_blob(path), page as i64])?;
    }
    Ok(())
}

/// Pages of a book the user set alone in a spread.
///
/// The pairs after each one move by a page, for a book whose pairs came out of
/// step, as after a missing or doubled page. They hold only for the file of
/// this size and modification time, because another file under that name has
/// other pages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BookShift {
    pub size: u64,
    pub mtime: u64,
    pub mtime_ns: u32,
    pub pages: std::collections::BTreeSet<usize>,
    /// Pages the book has alone that the user paired.
    pub paired: std::collections::BTreeSet<usize>,
    /// Pages left out when turning pages.
    pub skipped: std::collections::BTreeSet<usize>,
}

/// The pages each book has set alone, with the size and modification time
/// of the file they were set for.
pub fn shifts(conn: &Connection) -> Result<HashMap<PathBuf, BookShift>> {
    let mut st = conn.prepare("SELECT path, size, mtime, mtime_ns, pages FROM book_shift")?;
    let rows = st.query_map([], shift_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A row of `book_shift`, its path first.
fn shift_row(r: &rusqlite::Row) -> rusqlite::Result<(PathBuf, BookShift)> {
    let pages: String = r.get(4)?;
    let shift = BookShift {
        size: r.get::<_, i64>(1)? as u64,
        mtime: r.get::<_, i64>(2)? as u64,
        mtime_ns: r.get::<_, i64>(3)? as u32,
        pages: pages.split(',').filter_map(|p| p.parse().ok()).collect(),
        paired: pages.split(',').filter_map(|p| p.strip_prefix('p')?.parse().ok()).collect(),
        skipped: pages.split(',').filter_map(|p| p.strip_prefix('s')?.parse().ok()).collect(),
    };
    Ok((blob_path(r.get(0)?), shift))
}

/// Remembers the pages of the book at `path` set alone, paired or skipped. With
/// none it forgets them. A paired one has a "p" before it and a skipped one an
/// "s", which older versions pass over.
pub fn set_shift(conn: &Connection, path: &Path, shift: &BookShift) -> Result<()> {
    if shift.pages.is_empty() && shift.paired.is_empty() && shift.skipped.is_empty() {
        conn.execute("DELETE FROM book_shift WHERE path = ?1", [path_blob(path)])?;
        return Ok(());
    }
    let paired = shift.paired.iter().map(|p| format!("p{p}"));
    let skipped = shift.skipped.iter().map(|p| format!("s{p}"));
    let pages = shift.pages.iter().map(usize::to_string).chain(paired).chain(skipped).collect::<Vec<_>>().join(",");
    conn.execute(
        "INSERT INTO book_shift (path, size, mtime, mtime_ns, pages) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(path) DO UPDATE SET size = excluded.size, mtime = excluded.mtime,
         mtime_ns = excluded.mtime_ns, pages = excluded.pages",
        params![path_blob(path), shift.size as i64, shift.mtime as i64, i64::from(shift.mtime_ns), pages],
    )?;
    Ok(())
}

/// Saves what the user changed in the pages of the book at `path`, from `was` to
/// `now`. What another rosier changed in them since stays.
pub fn change_shift(conn: &Connection, path: &Path, was: &BookShift, now: &BookShift) -> Result<()> {
    let of = |s: &BookShift| (s.size, s.mtime, s.mtime_ns);
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    // Another file is under the name by now, and has pages of its own.
    let there = tx
        .query_row("SELECT size, mtime, mtime_ns FROM item WHERE path = ?1", [path_blob(path)], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64, r.get::<_, u32>(2)?))
        })
        .optional()?;
    if there.is_some_and(|there| there != of(now)) {
        return Ok(());
    }
    let empty = || BookShift { size: now.size, mtime: now.mtime, mtime_ns: now.mtime_ns, ..Default::default() };
    let kept = tx
        .query_row(
            "SELECT path, size, mtime, mtime_ns, pages FROM book_shift WHERE path = ?1",
            [path_blob(path)],
            shift_row,
        )
        .optional()?;
    let mut kept = kept.map_or_else(empty, |(_, shift)| shift);
    // Those of the file that was there before are no longer its own.
    if of(&kept) != of(now) {
        kept = now.clone();
    }
    let sets: [fn(&mut BookShift) -> &mut std::collections::BTreeSet<usize>; 3] =
        [|s| &mut s.pages, |s| &mut s.paired, |s| &mut s.skipped];
    let (mut was, mut now) = (was.clone(), now.clone());
    for set in sets {
        let (was, now) = (set(&mut was), set(&mut now));
        let kept = set(&mut kept);
        kept.retain(|p| now.contains(p) || !was.contains(p));
        kept.extend(now.difference(was));
    }
    set_shift(&tx, path, &kept)?;
    Ok(tx.commit()?)
}

/// When each picture was taken (0 for those without a date), by item id.
pub fn taken(conn: &Connection) -> Result<HashMap<i64, i64>> {
    let mut st = conn.prepare("SELECT item_id, at FROM taken")?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[cfg(test)]
pub fn set_taken(conn: &Connection, item_id: i64, at: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO taken (item_id, at) VALUES (?1, ?2) ON CONFLICT(item_id) DO UPDATE SET at = excluded.at",
        params![item_id, at],
    )?;
    Ok(())
}

/// Width and height of the pictures whose header was read (0, 0 where it
/// did not say), by item id.
pub fn shapes(conn: &Connection) -> Result<HashMap<i64, (u32, u32)>> {
    let mut st = conn.prepare("SELECT item_id, w, h FROM shape")?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// True in SQL while item `?1` is still the version read, given as its size
/// (`?2`), mtime (`?3`), nanoseconds (`?4`) and path (`?5`).
///
/// The path is compared because an id can go to another file.
/// `Entry::same_version` says the same of two entries.
const STILL_THAT_FILE: &str = "EXISTS (SELECT 1 FROM item WHERE id = ?1 AND size = ?2 AND mtime = ?3 \
     AND (mtime_ns = ?4 OR mtime_ns = 0 OR ?4 = 0) AND path = ?5)";

/// Writes `values` (`?6` on) with `insert`, up to its values, and `update`,
/// while the item is still the file `read`. A scan may have found it edited
/// since. Returns whether they were kept.
fn keep_if_unchanged(
    conn: &Connection,
    read: &Entry,
    insert: &str,
    update: &str,
    values: &[&dyn rusqlite::ToSql],
) -> Result<bool> {
    let (size, mtime, path) = (read.size as i64, read.mtime as i64, path_blob(&read.path));
    let file: [&dyn rusqlite::ToSql; 5] = [&read.id, &size, &mtime, &read.mtime_ns, &path];
    let all: Vec<&dyn rusqlite::ToSql> = file.into_iter().chain(values.iter().copied()).collect();
    let n = conn
        .prepare_cached(&format!("{insert} WHERE {STILL_THAT_FILE} ON CONFLICT(item_id) DO UPDATE SET {update}"))?
        .execute(&all[..])?;
    Ok(n > 0)
}

/// Keeps the width and height of the picture `read`, if it is unchanged (see
/// `keep_if_unchanged`).
pub fn set_shape_if_unchanged(conn: &Connection, read: &Entry, wh: (u32, u32)) -> Result<bool> {
    let insert = "INSERT INTO shape (item_id, w, h) SELECT ?1, ?6, ?7";
    keep_if_unchanged(conn, read, insert, "w = excluded.w, h = excluded.h", &[&wh.0, &wh.1])
}

/// Keeps the date the picture `read` was taken, if it is unchanged (see
/// `keep_if_unchanged`).
pub fn set_taken_if_unchanged(conn: &Connection, read: &Entry, at: i64) -> Result<bool> {
    let insert = "INSERT INTO taken (item_id, at) SELECT ?1, ?6";
    keep_if_unchanged(conn, read, insert, "at = excluded.at", &[&at])
}

/// What the search compares of each picture's prompt (empty for those without
/// one), by item id, with the version the file had at its last scan. A scan
/// that finds a file edited drops its prompt.
pub fn prompts(conn: &Connection) -> Result<HashMap<i64, (Version, Box<str>)>> {
    let mut st = conn.prepare("SELECT id, size, mtime, mtime_ns, text FROM prompt JOIN item ON id = item_id")?;
    let rows = st.query_map([], |r| {
        let version =
            Version { size: r.get::<_, i64>(1)? as u64, mtime: r.get::<_, i64>(2)? as u64, mtime_ns: r.get(3)? };
        Ok((r.get(0)?, (version, r.get::<_, String>(4)?.into_boxed_str())))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Keeps the prompt of the picture `read`, if it is unchanged (see
/// `keep_if_unchanged`).
pub fn set_prompt_if_unchanged(conn: &Connection, read: &Entry, text: &str) -> Result<bool> {
    let insert = "INSERT INTO prompt (item_id, text) SELECT ?1, ?6";
    keep_if_unchanged(conn, read, insert, "text = excluded.text", &[&text])
}

/// Drops every prompt kept, once prompts are no longer searched.
pub fn forget_prompts(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM prompt", [])?;
    Ok(())
}

/// Loads structured AI generation metadata (including ComfyUI nodes) for
/// `item_id`. Returns `Ok(Some(None))` when scanned with no metadata, and
/// `Ok(None)` when the item has not been parsed into `ai_meta` yet.
pub fn get_ai_meta(conn: &Connection, item_id: i64) -> Result<Option<Option<crate::ai_meta::Generation>>> {
    let row = conn
        .query_row(
            "SELECT tool, prompt, negative, steps, sampler, cfg_scale, seed, model, model_hash,
                    aesthetic, hypernet, hypernet_str, clip_skip, ensd, batch_size, batch_pos,
                    settings_line, workflow_json, no_metadata
             FROM ai_meta WHERE item_id = ?1",
            [item_id],
            |r| {
                let no_meta: i64 = r.get(18)?;
                if no_meta != 0 {
                    return Ok(None);
                }
                let neg: String = r.get(2)?;
                Ok(Some(crate::ai_meta::Generation {
                    tool: r.get(0)?,
                    prompt: r.get(1)?,
                    negative: (!neg.is_empty()).then_some(neg),
                    steps: r.get(3)?,
                    sampler: r.get(4)?,
                    cfg_scale: r.get(5)?,
                    seed: r.get(6)?,
                    model: r.get(7)?,
                    model_hash: r.get(8)?,
                    aesthetic: r.get(9)?,
                    hypernet: r.get(10)?,
                    hypernet_str: r.get(11)?,
                    clip_skip: r.get(12)?,
                    ensd: r.get(13)?,
                    batch_size: r.get(14)?,
                    batch_pos: r.get(15)?,
                    settings: r.get(16)?,
                    workflow_json: r.get(17)?,
                    nodes: Vec::new(),
                }))
            },
        )
        .optional()?;
    let Some(meta) = row else { return Ok(None) };
    let Some(mut g) = meta else { return Ok(Some(None)) };
    let mut node_st = conn.prepare("SELECT id, node_id, name FROM comfy_node WHERE item_id = ?1 ORDER BY id")?;
    let mut prop_st = conn.prepare("SELECT name, value FROM comfy_node_prop WHERE node_id = ?1 ORDER BY id")?;
    let node_rows: Vec<(i64, String, String)> =
        node_st.query_map([item_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
    for (db_id, node_id, name) in node_rows {
        let properties: Vec<(String, String)> =
            prop_st.query_map([db_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        g.nodes.push(crate::ai_meta::ComfyNode { node_id, name, properties });
    }
    Ok(Some(Some(g)))
}

/// Saves structured AI generation metadata and ComfyUI nodes for `read` if it
/// has not changed on disk since scanning.
pub fn set_ai_meta_if_unchanged(
    conn: &Connection,
    read: &Entry,
    meta: Option<&crate::ai_meta::Generation>,
    store_workflow: bool,
) -> Result<bool> {
    let mut stored = false;
    all_or_nothing(conn, || {
        let (size, mtime, path) = (read.size as i64, read.mtime as i64, path_blob(&read.path));
        let unchanged: bool = conn.query_row(
            &format!("SELECT {STILL_THAT_FILE}"),
            params![read.id, size, mtime, read.mtime_ns, path],
            |r| r.get(0),
        )?;
        if !unchanged {
            return Ok(());
        }
        match meta {
            None => {
                conn.execute(
                    "INSERT INTO ai_meta (item_id, tool, no_metadata) VALUES (?1, '', 1)
                     ON CONFLICT(item_id) DO UPDATE SET
                         tool = '', prompt = '', negative = '', prompt_fold = '', negative_fold = '',
                         steps = NULL, sampler = NULL, cfg_scale = NULL, seed = NULL, model = NULL,
                         model_hash = NULL, aesthetic = NULL, hypernet = NULL, hypernet_str = NULL,
                         clip_skip = NULL, ensd = NULL, batch_size = NULL, batch_pos = NULL,
                         settings_line = NULL, workflow_json = NULL, no_metadata = 1, has_error = 0",
                    [read.id],
                )?;
                conn.execute("DELETE FROM comfy_node WHERE item_id = ?1", [read.id])?;
            }
            Some(g) => {
                let neg = g.negative.as_deref().unwrap_or("");
                let prompt_fold = crate::query::fold(&g.prompt);
                let negative_fold = crate::query::fold(neg);
                let workflow = store_workflow.then_some(g.workflow_json.as_deref()).flatten();
                conn.execute(
                    "INSERT INTO ai_meta (
                        item_id, tool, prompt, negative, prompt_fold, negative_fold,
                        steps, sampler, cfg_scale, seed, model, model_hash,
                        aesthetic, hypernet, hypernet_str, clip_skip, ensd,
                        batch_size, batch_pos, settings_line, workflow_json, no_metadata, has_error
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, 0, 0)
                     ON CONFLICT(item_id) DO UPDATE SET
                        tool = excluded.tool, prompt = excluded.prompt, negative = excluded.negative,
                        prompt_fold = excluded.prompt_fold, negative_fold = excluded.negative_fold,
                        steps = excluded.steps, sampler = excluded.sampler, cfg_scale = excluded.cfg_scale,
                        seed = excluded.seed, model = excluded.model, model_hash = excluded.model_hash,
                        aesthetic = excluded.aesthetic, hypernet = excluded.hypernet,
                        hypernet_str = excluded.hypernet_str, clip_skip = excluded.clip_skip,
                        ensd = excluded.ensd, batch_size = excluded.batch_size, batch_pos = excluded.batch_pos,
                        settings_line = excluded.settings_line, workflow_json = excluded.workflow_json,
                        no_metadata = 0, has_error = 0",
                    params![
                        read.id,
                        g.tool,
                        g.prompt,
                        neg,
                        prompt_fold,
                        negative_fold,
                        g.steps,
                        g.sampler,
                        g.cfg_scale,
                        g.seed,
                        g.model,
                        g.model_hash,
                        g.aesthetic,
                        g.hypernet,
                        g.hypernet_str,
                        g.clip_skip,
                        g.ensd,
                        g.batch_size,
                        g.batch_pos,
                        g.settings,
                        workflow
                    ],
                )?;
                conn.execute("DELETE FROM comfy_node WHERE item_id = ?1", [read.id])?;
                let mut ins_node =
                    conn.prepare_cached("INSERT INTO comfy_node (item_id, node_id, name) VALUES (?1, ?2, ?3)")?;
                let mut ins_prop =
                    conn.prepare_cached("INSERT INTO comfy_node_prop (node_id, name, value) VALUES (?1, ?2, ?3)")?;
                for node in &g.nodes {
                    ins_node.execute(params![read.id, node.node_id, node.name])?;
                    let db_node_id = conn.last_insert_rowid();
                    for (k, v) in &node.properties {
                        ins_prop.execute(params![db_node_id, k, v])?;
                    }
                }
            }
        }
        stored = true;
        Ok(())
    })?;
    Ok(stored)
}

/// Drops all cached extracted AI metadata and ComfyUI nodes while preserving
/// user-defined data (favorites, ratings, nsfw, tags, hidden items).
pub fn clear_all_ai_meta(conn: &Connection) -> Result<()> {
    all_or_nothing(conn, || {
        conn.execute_batch("DELETE FROM comfy_node; DELETE FROM ai_meta; DELETE FROM prompt;")?;
        Ok(())
    })
}

/// Loads lightweight structured AI metadata for all indexed items into memory.
pub fn all_item_meta(conn: &Connection) -> Result<HashMap<i64, crate::query::ItemMeta>> {
    let mut st = conn.prepare(
        "SELECT item_id, tool, prompt_fold, negative_fold, steps, sampler, cfg_scale, seed,
                model, model_hash, aesthetic, hypernet, hypernet_str, no_metadata
         FROM ai_meta",
    )?;
    let mut out = HashMap::new();
    let rows = st.query_map([], |r| {
        let no_meta: i64 = r.get(13)?;
        Ok((
            r.get::<_, i64>(0)?,
            crate::query::ItemMeta {
                tool: r.get::<_, String>(1)?.into_boxed_str(),
                prompt_fold: r.get::<_, String>(2)?.into_boxed_str(),
                negative_fold: r.get::<_, String>(3)?.into_boxed_str(),
                steps: r.get(4)?,
                sampler: r.get::<_, Option<String>>(5)?.map(Into::into),
                cfg_scale: r.get(6)?,
                seed: r.get(7)?,
                model: r.get::<_, Option<String>>(8)?.map(Into::into),
                model_hash: r.get::<_, Option<String>>(9)?.map(Into::into),
                aesthetic: r.get(10)?,
                hypernet: r.get::<_, Option<String>>(11)?.map(Into::into),
                hypernet_str: r.get(12)?,
                no_metadata: no_meta != 0,
            },
        ))
    })?;
    for row in rows {
        let (id, meta) = row?;
        out.insert(id, meta);
    }
    Ok(out)
}

fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

fn wildcard_to_like(s: &str) -> String {
    escape_like(s).replace('*', "%").replace('?', "_")
}

/// Evaluates ComfyUI node filter rules via SQLite `INTERSECT` / `UNION` / `EXCEPT`
/// and returns matching `item_id`s.
pub fn query_comfy_nodes(conn: &Connection, rules: &[crate::query::NodeRule]) -> Result<HashSet<i64>> {
    use crate::query::{NodeCmp, NodeOp};
    let effective: Vec<&crate::query::NodeRule> = rules.iter().filter(|r| r.is_effective()).collect();
    if effective.is_empty() {
        return Ok(HashSet::new());
    }
    let mut parts: Vec<String> = Vec::with_capacity(effective.len());
    let mut binds: Vec<String> = Vec::new();
    for (idx, rule) in effective.iter().enumerate() {
        let node = rule.node.trim();
        let prop = rule.property.trim();
        let val = rule.value.trim();
        let need_prop = !prop.is_empty() || !val.is_empty();
        let mut wheres: Vec<&str> = Vec::new();
        if !node.is_empty() {
            if node.contains(['*', '?']) {
                wheres.push("n.name LIKE ? ESCAPE '\\'");
                binds.push(wildcard_to_like(node));
            } else {
                wheres.push("n.name = ? COLLATE NOCASE");
                binds.push(node.to_string());
            }
        }
        if !prop.is_empty() {
            if prop.contains(['*', '?']) {
                wheres.push("p.name LIKE ? ESCAPE '\\'");
                binds.push(wildcard_to_like(prop));
            } else {
                wheres.push("p.name = ? COLLATE NOCASE");
                binds.push(prop.to_string());
            }
        }
        if !val.is_empty() {
            match rule.cmp {
                NodeCmp::Contains => {
                    wheres.push("p.value LIKE ? ESCAPE '\\'");
                    binds.push(format!("%{}%", escape_like(val)));
                }
                NodeCmp::StartsWith => {
                    wheres.push("p.value LIKE ? ESCAPE '\\'");
                    binds.push(format!("{}%", escape_like(val)));
                }
                NodeCmp::EndsWith => {
                    wheres.push("p.value LIKE ? ESCAPE '\\'");
                    binds.push(format!("%{}", escape_like(val)));
                }
                NodeCmp::Equals => {
                    if val.contains(['*', '?']) {
                        wheres.push("p.value LIKE ? ESCAPE '\\'");
                        binds.push(wildcard_to_like(val));
                    } else {
                        wheres.push("p.value = ? COLLATE NOCASE");
                        binds.push(val.to_string());
                    }
                }
            }
        }
        let join = if need_prop { "INNER JOIN comfy_node_prop p ON p.node_id = n.id " } else { "" };
        let sub = format!("SELECT DISTINCT n.item_id FROM comfy_node n {join}WHERE {}", wheres.join(" AND "));
        if idx == 0 {
            if rule.op == NodeOp::Not {
                parts.push(format!("SELECT id AS item_id FROM item WHERE missing = 0 EXCEPT {sub}"));
            } else {
                parts.push(sub);
            }
        } else {
            parts.push(format!("{} {sub}", rule.op.sql()));
        }
    }
    let sql = parts.join(" ");
    let mut st = conn.prepare(&sql)?;
    let param_refs: Vec<&dyn rusqlite::ToSql> = binds.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
    let rows = st.query_map(param_refs.as_slice(), |r| r.get::<_, i64>(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Returns distinct ComfyUI node names matching `prefix` for autocomplete.
pub fn comfy_node_names(conn: &Connection, prefix: &str, limit: usize) -> Result<Vec<String>> {
    let pat = format!("%{}%", escape_like(prefix.trim()));
    let mut st = conn.prepare(
        "SELECT DISTINCT name FROM comfy_node WHERE name LIKE ?1 ESCAPE '\\' ORDER BY name COLLATE NOCASE LIMIT ?2",
    )?;
    let rows = st.query_map(params![pat, limit as i64], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Returns distinct ComfyUI property names (optionally scoped to `node_name`)
/// matching `prefix` for autocomplete.
pub fn comfy_prop_names(conn: &Connection, node_name: &str, prefix: &str, limit: usize) -> Result<Vec<String>> {
    let pat = format!("%{}%", escape_like(prefix.trim()));
    let node = node_name.trim();
    if node.is_empty() {
        let mut st = conn.prepare(
            "SELECT DISTINCT name FROM comfy_node_prop WHERE name LIKE ?1 ESCAPE '\\' ORDER BY name COLLATE NOCASE LIMIT ?2",
        )?;
        let rows = st.query_map(params![pat, limit as i64], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    } else {
        let mut st = conn.prepare(
            "SELECT DISTINCT p.name FROM comfy_node_prop p
             INNER JOIN comfy_node n ON n.id = p.node_id
             WHERE n.name = ?1 COLLATE NOCASE AND p.name LIKE ?2 ESCAPE '\\'
             ORDER BY p.name COLLATE NOCASE LIMIT ?3",
        )?;
        let rows = st.query_map(params![node, pat, limit as i64], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// Keeps the length of the video or the page count of the book `read`, if it is
/// unchanged (see `keep_if_unchanged`).
pub fn set_duration_if_unchanged(conn: &Connection, read: &Entry, duration: f64) -> Result<bool> {
    let insert = "INSERT INTO watch (item_id, duration) SELECT ?1, ?6";
    keep_if_unchanged(conn, read, insert, "duration = excluded.duration", &[&duration])
}

/// Length and stopping point of every video and book rosier has seen, by item
/// id.
pub fn watch(conn: &Connection) -> Result<HashMap<i64, Watch>> {
    let mut st = conn.prepare("SELECT item_id, duration, position, at, finished FROM watch")?;
    let rows = st.query_map([], |r| {
        Ok((r.get(0)?, Watch { duration: r.get(1)?, position: r.get(2)?, at: r.get(3)?, finished: r.get(4)? }))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[cfg(test)]
pub fn set_duration(conn: &Connection, item_id: i64, duration: f64) -> Result<()> {
    conn.execute(
        "INSERT INTO watch (item_id, duration) VALUES (?1, ?2)
         ON CONFLICT(item_id) DO UPDATE SET duration = excluded.duration",
        params![item_id, duration],
    )?;
    Ok(())
}

/// Saves where the user is in a video or a book (0 at its end), and whether it
/// was watched or read to its end. One finished in another rosier stays so (see
/// [`set_unfinished`]).
pub fn set_position(conn: &Connection, item_id: i64, w: &Watch) -> Result<()> {
    conn.execute(
        "INSERT INTO watch (item_id, duration, position, at, finished) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(item_id) DO UPDATE SET
             duration = COALESCE(excluded.duration, watch.duration),
             position = excluded.position, at = excluded.at,
             finished = MAX(excluded.finished, watch.finished)",
        params![item_id, w.duration, w.position, w.at, w.finished],
    )?;
    Ok(())
}

/// Takes the mark of a finished video or book off.
pub fn set_unfinished(conn: &Connection, item_id: i64) -> Result<()> {
    conn.execute("UPDATE watch SET finished = 0 WHERE item_id = ?1", [item_id])?;
    Ok(())
}

/// Watch profiles of the videos, by item id.
pub fn heat(conn: &Connection) -> Result<HashMap<i64, Vec<f32>>> {
    let mut st = conn.prepare("SELECT item_id, bins FROM heat")?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, bins_of(&r.get::<_, Vec<u8>>(1)?))))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn bins_of(blob: &[u8]) -> Vec<f32> {
    blob.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect()
}

/// Saves the watch profile of a video. What was watched of it in another rosier
/// since stays.
pub fn set_heat(conn: &Connection, item_id: i64, bins: &[f32]) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let kept =
        tx.query_row("SELECT bins FROM heat WHERE item_id = ?1", [item_id], |r| r.get::<_, Vec<u8>>(0)).optional()?;
    let kept = kept.map(|b| bins_of(&b)).filter(|k| k.len() == bins.len());
    let most = |(i, v): (usize, &f32)| kept.as_ref().map_or(*v, |k| v.max(k[i]));
    let b: Vec<u8> = bins.iter().enumerate().map(most).flat_map(f32::to_le_bytes).collect();
    tx.execute("INSERT OR REPLACE INTO heat (item_id, bins) VALUES (?1, ?2)", params![item_id, b])?;
    Ok(tx.commit()?)
}

/// A-B loops of the videos, by item id.
pub fn loops(conn: &Connection) -> Result<HashMap<i64, (f64, f64)>> {
    let mut st = conn.prepare("SELECT item_id, a, b FROM ab_loop")?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Keeps the A-B loop of a video, or forgets it (None).
pub fn set_loop(conn: &Connection, item_id: i64, ab: Option<(f64, f64)>) -> Result<()> {
    match ab {
        Some((a, b)) => {
            conn.execute("INSERT OR REPLACE INTO ab_loop (item_id, a, b) VALUES (?1, ?2, ?3)", params![item_id, a, b])?
        }
        None => conn.execute("DELETE FROM ab_loop WHERE item_id = ?1", [item_id])?,
    };
    Ok(())
}

/// Folders the user hid from the library.
pub fn excluded(conn: &Connection) -> Result<Vec<PathBuf>> {
    let mut st = conn.prepare("SELECT path FROM excluded ORDER BY path")?;
    let rows = st.query_map([], |r| Ok(blob_path(r.get(0)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Item ids of the files hidden one by one.
pub fn hidden_items(conn: &Connection) -> Result<HashSet<i64>> {
    let mut st = conn.prepare("SELECT item_id FROM hidden_item")?;
    let rows = st.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn set_hidden_item(conn: &Connection, item_id: i64, hidden: bool) -> Result<()> {
    if hidden {
        conn.execute("INSERT OR IGNORE INTO hidden_item (item_id) VALUES (?1)", [item_id])?;
    } else {
        conn.execute("DELETE FROM hidden_item WHERE item_id = ?1", [item_id])?;
    }
    Ok(())
}

/// NSFW classifications of every marked file, by item id.
pub fn nsfw(conn: &Connection) -> Result<HashMap<i64, crate::nsfw::NsfwState>> {
    let mut st = conn.prepare("SELECT item_id, state FROM nsfw")?;
    let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
    let mut out = HashMap::new();
    for row in rows {
        let (id, state) = row?;
        if let Some(state) = crate::nsfw::NsfwState::from_db(state) {
            out.insert(id, state);
        }
    }
    Ok(out)
}

/// Sets or clears an item's NSFW classification (manual or auto).
pub fn set_nsfw(conn: &Connection, item_id: i64, state: Option<crate::nsfw::NsfwState>) -> Result<()> {
    match state {
        Some(state) => {
            conn.execute(
                "INSERT OR REPLACE INTO nsfw (item_id, state) VALUES (?1, ?2)",
                params![item_id, state.to_db()],
            )?;
        }
        None => {
            conn.execute("DELETE FROM nsfw WHERE item_id = ?1", [item_id])?;
        }
    }
    Ok(())
}

/// Applies keyword auto-NSFW detection without overriding manual marks (`-1` or `1`).
/// Returns whether the stored row changed.
pub fn set_auto_nsfw(conn: &Connection, item_id: i64, matched: bool) -> Result<bool> {
    let changed = if matched {
        conn.execute("INSERT INTO nsfw (item_id, state) VALUES (?1, 2) ON CONFLICT(item_id) DO NOTHING", [item_id])?
    } else {
        conn.execute("DELETE FROM nsfw WHERE item_id = ?1 AND state = 2", [item_id])?
    };
    Ok(changed > 0)
}

/// Deletes all auto-detected NSFW marks while keeping manual NSFW/SFW marks.
#[cfg(test)]
pub fn clear_auto_nsfw(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM nsfw WHERE state = 2", [])?;
    Ok(())
}

/// Stored raw `ai_meta.prompt` and folded `prompt.text` per item.
pub type StoredPrompts = HashMap<i64, (Option<String>, Option<String>)>;

/// Returns stored raw `ai_meta.prompt` and folded `prompt.text` per item for NSFW re-evaluation.
pub fn stored_prompts_for_nsfw(conn: &Connection) -> Result<StoredPrompts> {
    let mut out: StoredPrompts = HashMap::new();
    let mut st = conn.prepare("SELECT item_id, prompt FROM ai_meta WHERE prompt != ''")?;
    for row in st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
        let (id, text) = row?;
        out.entry(id).or_default().0 = Some(text);
    }
    let mut st = conn.prepare("SELECT item_id, text FROM prompt WHERE text != ''")?;
    for row in st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
        let (id, text) = row?;
        out.entry(id).or_default().1 = Some(text);
    }
    Ok(out)
}

/// All user-defined tags sorted case-insensitively by name.
pub fn tags(conn: &Connection) -> Result<Vec<crate::tags::Tag>> {
    let mut st = conn.prepare("SELECT id, name FROM tag ORDER BY name COLLATE NOCASE, id")?;
    let rows = st.query_map([], |r| Ok(crate::tags::Tag { id: r.get(0)?, name: r.get(1)? }))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// All item-to-tag associations grouped by `item_id`.
pub fn item_tags(conn: &Connection) -> Result<HashMap<i64, Vec<i64>>> {
    let mut st = conn.prepare("SELECT item_id, tag_id FROM item_tag ORDER BY item_id, tag_id")?;
    let mut out: HashMap<i64, Vec<i64>> = HashMap::new();
    for row in st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))? {
        let (item_id, tag_id) = row?;
        out.entry(item_id).or_default().push(tag_id);
    }
    Ok(out)
}

/// Creates `name` if it does not already exist (case-insensitively) and returns the tag row.
pub fn ensure_tag(conn: &Connection, name: &str) -> Result<crate::tags::Tag> {
    conn.execute("INSERT OR IGNORE INTO tag (name) VALUES (?1)", [name])?;
    let tag = conn.query_row("SELECT id, name FROM tag WHERE name = ?1 COLLATE NOCASE", [name], |r| {
        Ok(crate::tags::Tag { id: r.get(0)?, name: r.get(1)? })
    })?;
    Ok(tag)
}

pub fn rename_tag(conn: &Connection, tag_id: i64, new_name: &str) -> Result<()> {
    conn.execute("UPDATE tag SET name = ?2 WHERE id = ?1", params![tag_id, new_name])?;
    Ok(())
}

pub fn delete_tag(conn: &Connection, tag_id: i64) -> Result<()> {
    conn.execute("DELETE FROM tag WHERE id = ?1", [tag_id])?;
    Ok(())
}

pub fn add_item_tag(conn: &Connection, item_id: i64, tag_id: i64) -> Result<()> {
    conn.execute("INSERT OR IGNORE INTO item_tag (item_id, tag_id) VALUES (?1, ?2)", params![item_id, tag_id])?;
    Ok(())
}

pub fn remove_item_tag(conn: &Connection, item_id: i64, tag_id: i64) -> Result<()> {
    conn.execute("DELETE FROM item_tag WHERE item_id = ?1 AND tag_id = ?2", params![item_id, tag_id])?;
    Ok(())
}

/// All saved queries ordered case-insensitively by name. Corrupt JSON rows are
/// logged and skipped so one bad row cannot block library loading.
pub fn saved_queries(conn: &Connection) -> Result<Vec<crate::saved_query::SavedQuery>> {
    let mut st = conn
        .prepare("SELECT id, name, query_json, created, modified FROM saved_query ORDER BY name COLLATE NOCASE, id")?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i64>(4)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, name, json, created, modified) = row?;
        match crate::saved_query::SavedQueryPayload::from_json(&json) {
            Ok(payload) => out.push(crate::saved_query::SavedQuery { id, name, payload, created, modified }),
            Err(e) => log::warn!("skipping invalid saved_query #{id} ({name}): {e:#}"),
        }
    }
    Ok(out)
}

/// Inserts or updates a saved query by case-insensitive name and returns the stored row.
pub fn upsert_saved_query(
    conn: &Connection,
    name: &str,
    query_json: &str,
    created: i64,
    modified: i64,
) -> Result<crate::saved_query::SavedQuery> {
    conn.execute(
        "INSERT INTO saved_query (name, query_json, created, modified) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(name) DO UPDATE SET query_json = excluded.query_json, modified = excluded.modified",
        params![name, query_json, created, modified],
    )?;
    let (id, stored_name, json, stored_created, stored_modified) = conn.query_row(
        "SELECT id, name, query_json, created, modified FROM saved_query WHERE name = ?1 COLLATE NOCASE",
        [name],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
            ))
        },
    )?;
    let payload = crate::saved_query::SavedQueryPayload::from_json(&json)?;
    Ok(crate::saved_query::SavedQuery {
        id,
        name: stored_name,
        payload,
        created: stored_created,
        modified: stored_modified,
    })
}

pub fn rename_saved_query(conn: &Connection, id: i64, new_name: &str, modified: i64) -> Result<()> {
    conn.execute("UPDATE saved_query SET name = ?2, modified = ?3 WHERE id = ?1", params![id, new_name, modified])?;
    Ok(())
}

pub fn delete_saved_query(conn: &Connection, id: i64) -> Result<()> {
    conn.execute("DELETE FROM saved_query WHERE id = ?1", [id])?;
    Ok(())
}

/// Returns `(item_id, text)` prompt entries for aggregation, excluding missing
/// and hidden items (and NSFW-flagged items when `hide_nsfw` is true).
pub fn prompt_corpus(
    conn: &Connection,
    source: crate::prompts::PromptSource,
    hide_nsfw: bool,
) -> Result<Vec<(i64, String)>> {
    let nsfw_clause = if hide_nsfw {
        " AND NOT EXISTS (SELECT 1 FROM nsfw n WHERE n.item_id = i.id AND n.state IN (1, 2))"
    } else {
        ""
    };
    let sql = match source {
        crate::prompts::PromptSource::Positive => format!(
            "SELECT a.item_id, a.prompt
             FROM ai_meta a
             JOIN item i ON i.id = a.item_id
             WHERE i.missing = 0 AND trim(a.prompt) != ''
               AND NOT EXISTS (SELECT 1 FROM hidden_item h WHERE h.item_id = i.id){nsfw_clause}"
        ),
        crate::prompts::PromptSource::Negative => format!(
            "SELECT a.item_id, a.negative
             FROM ai_meta a
             JOIN item i ON i.id = a.item_id
             WHERE i.missing = 0 AND trim(a.negative) != ''
               AND NOT EXISTS (SELECT 1 FROM hidden_item h WHERE h.item_id = i.id){nsfw_clause}"
        ),
        crate::prompts::PromptSource::ComfyNode => format!(
            "SELECT DISTINCT n.item_id, p.value
             FROM comfy_node n
             JOIN comfy_node_prop p ON p.node_id = n.id
             JOIN item i ON i.id = n.item_id
             WHERE i.missing = 0
               AND lower(p.name) IN ('text','prompt','positive','negative','text_g','text_l','text_positive','text_negative','clip_l','t5xxl')
               AND trim(p.value) != ''
               AND NOT EXISTS (SELECT 1 FROM hidden_item h WHERE h.item_id = i.id){nsfw_clause}"
        ),
    };
    let mut st = conn.prepare(&sql)?;
    let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// All configured local model folders ordered by id.
pub fn model_folders(conn: &Connection) -> Result<Vec<crate::models::ModelFolder>> {
    let mut st = conn.prepare("SELECT id, path, category FROM model_folder ORDER BY id")?;
    let rows = st.query_map([], |r| {
        Ok(crate::models::ModelFolder { id: r.get(0)?, path: blob_path(r.get(1)?), category: r.get(2)? })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Inserts or updates a local model folder and returns the stored row.
pub fn add_model_folder(conn: &Connection, path: &Path, category: Option<&str>) -> Result<crate::models::ModelFolder> {
    let canon = crate::media::canonical_or_original(path);
    let cat = category.map(str::trim).filter(|s| !s.is_empty());
    conn.execute(
        "INSERT INTO model_folder (path, category) VALUES (?1, ?2)
         ON CONFLICT(path) DO UPDATE SET category = COALESCE(excluded.category, model_folder.category)",
        params![path_blob(&canon), cat],
    )?;
    let row =
        conn.query_row("SELECT id, path, category FROM model_folder WHERE path = ?1", [path_blob(&canon)], |r| {
            Ok(crate::models::ModelFolder { id: r.get(0)?, path: blob_path(r.get(1)?), category: r.get(2)? })
        })?;
    Ok(row)
}

/// Removes a model folder; its `local_model` rows cascade-delete.
pub fn remove_model_folder(conn: &Connection, id: i64) -> Result<()> {
    conn.execute("DELETE FROM model_folder WHERE id = ?1", [id])?;
    Ok(())
}

/// All scanned local model records ordered case-insensitively by filename.
pub fn local_models(conn: &Connection) -> Result<Vec<crate::models::LocalModel>> {
    let mut st = conn.prepare(
        "SELECT id, folder_id, path, filename, category, file_size, mtime,
                sha256, autov2, legacy_hash, preview_path, base_model, tags_json
         FROM local_model
         ORDER BY filename COLLATE NOCASE, path",
    )?;
    let rows = st.query_map([], |r| {
        let preview: Option<Vec<u8>> = r.get(10)?;
        let tags_json: Option<String> = r.get(12)?;
        let tags: Vec<String> =
            tags_json.as_deref().and_then(|s| serde_json::from_str::<Vec<String>>(s).ok()).unwrap_or_default();
        Ok(crate::models::LocalModel {
            id: r.get(0)?,
            folder_id: r.get(1)?,
            path: blob_path(r.get(2)?),
            filename: r.get(3)?,
            category: r.get(4)?,
            file_size: r.get::<_, i64>(5)?.max(0) as u64,
            mtime: r.get(6)?,
            sha256: r.get(7)?,
            autov2: r.get(8)?,
            legacy_hash: r.get(9)?,
            preview_path: preview.map(blob_path),
            base_model: r.get(11)?,
            tags,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Replaces all stored `local_model` rows for `folder_id` atomically while
/// preserving existing row ids for unchanged paths.
pub fn replace_folder_models(conn: &Connection, folder_id: i64, models: &[crate::models::LocalModel]) -> Result<()> {
    all_or_nothing(conn, || {
        let keep_paths: HashSet<Vec<u8>> = models.iter().map(|m| path_blob(&m.path).to_vec()).collect();
        let existing: Vec<(i64, Vec<u8>)> = {
            let mut st = conn.prepare("SELECT id, path FROM local_model WHERE folder_id = ?1")?;
            st.query_map([folder_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
        };
        for (id, path) in existing {
            if !keep_paths.contains(&path) {
                conn.execute("DELETE FROM local_model WHERE id = ?1", [id])?;
            }
        }
        let mut up = conn.prepare(
            "INSERT INTO local_model
                (folder_id, path, filename, category, file_size, mtime,
                 sha256, autov2, legacy_hash, preview_path, base_model, tags_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(path) DO UPDATE SET
                folder_id = excluded.folder_id,
                filename = excluded.filename,
                category = excluded.category,
                file_size = excluded.file_size,
                mtime = excluded.mtime,
                sha256 = excluded.sha256,
                autov2 = excluded.autov2,
                legacy_hash = excluded.legacy_hash,
                preview_path = excluded.preview_path,
                base_model = excluded.base_model,
                tags_json = excluded.tags_json",
        )?;
        for m in models {
            let tags_json = if m.tags.is_empty() { None } else { serde_json::to_string(&m.tags).ok() };
            let preview_blob = m.preview_path.as_deref().map(path_blob);
            up.execute(params![
                folder_id,
                path_blob(&m.path),
                m.filename,
                m.category,
                m.file_size as i64,
                m.mtime,
                m.sha256,
                m.autov2,
                m.legacy_hash,
                preview_blob,
                m.base_model,
                tags_json,
            ])?;
        }
        Ok(())
    })
}

/// Persists a computed SHA256 + AutoV2 hash for a single local model.
pub fn update_local_model_sha256(conn: &Connection, model_id: i64, sha256: &str, autov2: &str) -> Result<()> {
    conn.execute("UPDATE local_model SET sha256 = ?2, autov2 = ?3 WHERE id = ?1", params![model_id, sha256, autov2])?;
    Ok(())
}

/// Loads all cached Civitai model-version entries keyed by normalized lowercase hash.
pub fn civitai_cache(conn: &Connection) -> Result<HashMap<String, crate::models::civitai::CivitaiInfo>> {
    let mut st = conn.prepare(
        "SELECT hash, model_id, version_id, model_name, version_name, model_type, base_model,
                trained_json, preview_url, preview_video, preview_nsfw, source_host,
                not_found, tried_red, queried_hash, synced_at
         FROM civitai_cache",
    )?;
    let rows = st.query_map([], |r| {
        let trained_json: Option<String> = r.get(7)?;
        let trained_words: Vec<String> =
            trained_json.as_deref().and_then(|s| serde_json::from_str::<Vec<String>>(s).ok()).unwrap_or_default();
        Ok((
            r.get::<_, String>(0)?,
            crate::models::civitai::CivitaiInfo {
                model_id: r.get(1)?,
                version_id: r.get(2)?,
                model_name: r.get(3)?,
                version_name: r.get(4)?,
                model_type: r.get(5)?,
                base_model: r.get(6)?,
                trained_words,
                preview_url: r.get(8)?,
                preview_video: r.get::<_, i64>(9)? != 0,
                preview_nsfw: r.get::<_, i64>(10)? != 0,
                source_host: r.get(11)?,
                not_found: r.get::<_, i64>(12)? != 0,
                tried_red: r.get::<_, i64>(13)? != 0,
                queried_hash: r.get(14)?,
                synced_at: r.get(15)?,
            },
        ))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Upserts a Civitai cache record under `hash` (and its 10-char AutoV2 prefix when longer).
pub fn upsert_civitai_cache(conn: &Connection, hash: &str, info: &crate::models::civitai::CivitaiInfo) -> Result<()> {
    let norm = hash.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return Ok(());
    }
    let trained_json =
        if info.trained_words.is_empty() { None } else { serde_json::to_string(&info.trained_words).ok() };
    let mut keys = vec![norm.as_str()];
    if norm.len() > 10 {
        keys.push(&norm[..10]);
    }
    let mut st = conn.prepare(
        "INSERT OR REPLACE INTO civitai_cache
            (hash, model_id, version_id, model_name, version_name, model_type, base_model,
             trained_json, preview_url, preview_video, preview_nsfw, source_host,
             not_found, tried_red, queried_hash, synced_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
    )?;
    for key in keys {
        st.execute(params![
            key,
            info.model_id,
            info.version_id,
            info.model_name,
            info.version_name,
            info.model_type,
            info.base_model,
            trained_json,
            info.preview_url,
            i64::from(info.preview_video),
            i64::from(info.preview_nsfw),
            info.source_host,
            i64::from(info.not_found),
            i64::from(info.tried_red),
            info.queried_hash,
            info.synced_at,
        ])?;
    }
    Ok(())
}

/// Aggregates model usage across `ai_meta` and ComfyUI loader node properties,
/// excluding missing/hidden items, excluded folders, and NSFW items when
/// `hide_nsfw` is true.
pub fn library_model_usage_filtered(
    conn: &Connection,
    hide_nsfw: bool,
    excluded: &[PathBuf],
) -> Result<Vec<crate::models::LibraryModelUsage>> {
    use std::cmp::Reverse;
    let nsfw_clause = if hide_nsfw {
        " AND NOT EXISTS (SELECT 1 FROM nsfw n WHERE n.item_id = i.id AND n.state IN (1, 2))"
    } else {
        ""
    };
    let is_excluded = |path: &Path| excluded.iter().any(|x| path.starts_with(x));

    // Group key: (source, lower_name, lower_hash) -> (display_name, display_hash, distinct item ids).
    type UsageGroup = (Option<String>, Option<String>, HashSet<i64>);
    let mut groups: HashMap<(String, String, String), UsageGroup> = HashMap::new();

    let ai_sql = format!(
        "SELECT i.id, i.path, a.model, a.model_hash, a.tool
         FROM ai_meta a
         JOIN item i ON i.id = a.item_id
         WHERE i.missing = 0
           AND (trim(coalesce(a.model, '')) != '' OR trim(coalesce(a.model_hash, '')) != '')
           AND NOT EXISTS (SELECT 1 FROM hidden_item h WHERE h.item_id = i.id){nsfw_clause}"
    );
    {
        let mut st = conn.prepare(&ai_sql)?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                blob_path(r.get(1)?),
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        for row in rows {
            let (id, path, model, hash, tool) = row?;
            if is_excluded(&path) {
                continue;
            }
            let name = model.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            let hash = hash.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
            if name.is_none() && hash.is_none() {
                continue;
            }
            let src = if tool.is_empty() { "A1111".to_string() } else { tool };
            let key = (
                src,
                name.as_deref().unwrap_or_default().to_ascii_lowercase(),
                hash.as_deref().unwrap_or_default().to_string(),
            );
            let entry = groups.entry(key).or_insert_with(|| (name, hash, HashSet::new()));
            entry.2.insert(id);
        }
    }

    let comfy_sql = format!(
        "SELECT DISTINCT i.id, i.path, p.value
         FROM comfy_node n
         JOIN comfy_node_prop p ON p.node_id = n.id
         JOIN item i ON i.id = n.item_id
         WHERE i.missing = 0
           AND lower(p.name) IN ('ckpt_name', 'unet_name', 'model_name', 'lora_name')
           AND trim(p.value) != ''
           AND NOT EXISTS (SELECT 1 FROM hidden_item h WHERE h.item_id = i.id){nsfw_clause}"
    );
    {
        let mut st = conn.prepare(&comfy_sql)?;
        let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, blob_path(r.get(1)?), r.get::<_, String>(2)?)))?;
        for row in rows {
            let (id, path, val) = row?;
            if is_excluded(&path) {
                continue;
            }
            let name = val.trim().to_string();
            if name.is_empty() {
                continue;
            }
            let key = ("ComfyUI".to_string(), name.to_ascii_lowercase(), String::new());
            let entry = groups.entry(key).or_insert_with(|| (Some(name), None, HashSet::new()));
            entry.2.insert(id);
        }
    }

    let mut out: Vec<crate::models::LibraryModelUsage> = groups
        .into_iter()
        .map(|((source, _, _), (name, hash, ids))| crate::models::LibraryModelUsage {
            name,
            hash,
            source,
            image_count: ids.len(),
        })
        .collect();
    out.sort_by(|a, b| {
        Reverse(a.image_count)
            .cmp(&Reverse(b.image_count))
            .then_with(|| {
                a.name
                    .as_deref()
                    .unwrap_or_default()
                    .to_lowercase()
                    .cmp(&b.name.as_deref().unwrap_or_default().to_lowercase())
            })
            .then_with(|| a.hash.cmp(&b.hash))
    });
    Ok(out)
}

pub fn set_excluded(conn: &Connection, path: &Path, hidden: bool) -> Result<()> {
    if hidden {
        conn.execute("INSERT OR IGNORE INTO excluded (path) VALUES (?1)", [path_blob(path)])?;
    } else {
        conn.execute("DELETE FROM excluded WHERE path = ?1", [path_blob(path)])?;
    }
    Ok(())
}

/// Forgets a source, its files (and their playlist entries) and the colors of
/// its folders. The folder on disk is untouched.
///
/// Returns the files that went with it, missing ones too. SQLite gives their ids
/// to the next files that come in.
pub fn remove_source(conn: &Connection, id: i64) -> Result<Vec<Entry>> {
    let path = conn.query_row("SELECT path FROM source WHERE id = ?1", [id], |r| r.get(0)).optional()?;
    let Some(path) = path else { return Ok(Vec::new()) };
    let files = conn
        .prepare("SELECT id, path, kind, size, mtime, mtime_ns FROM item WHERE source_id = ?1")?
        .query_map([id], entry_row)?
        .collect::<rusqlite::Result<_>>()?;
    let path = blob_path(path);
    all_or_nothing(conn, || {
        // Added in private mode, it leaves nothing: once it is out, no start
        // knows any more that there is something to forget.
        let private = is_private(conn, id);
        forget_source(conn, &path)?;
        if private { forget_kept_by_path(conn, &path) } else { Ok(()) }
    })?;
    Ok(files)
}

/// Marks the source at `path` as added in private mode (`on`), or as the
/// library's for good.
#[cfg(test)]
pub fn set_private(conn: &Connection, path: &Path, on: bool) -> Result<()> {
    let path = crate::media::canonical_or_original(path);
    conn.execute("UPDATE source SET private = ?2 WHERE path = ?1", params![path_blob(&path), i64::from(on)])?;
    Ok(())
}

/// Forgets the sources added in private mode that a crash or a kill left. The
/// first viewer on the database runs it as it starts.
pub fn forget_private_sources(conn: &Connection) -> Result<()> {
    let paths: Vec<Vec<u8>> = {
        let mut st = conn.prepare("SELECT path FROM source WHERE private != 0")?;
        st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
    };
    for p in paths {
        forget_private_source(conn, &blob_path(p))?;
    }
    Ok(())
}

/// Forgets the private source stored as `path`, and what is kept by path for it
/// and under it (turns, a book's bookmarks, view and pages set alone).
///
/// A folder removed by hand keeps those for when it is added again, but one
/// looked at in private mode leaves nothing. A folder that is the library's by
/// now (added in another rosier, or a folder around it or in it was) stays as
/// it is.
pub fn forget_private_source(conn: &Connection, path: &Path) -> Result<()> {
    // Together with the source: the next start finds what is left to forget
    // by the source's row alone.
    all_or_nothing(conn, || {
        let touches = |s: &Source| path.starts_with(&s.path) || s.path.starts_with(path);
        if sources(conn)?.iter().any(|s| touches(s) && !is_private(conn, s.id)) {
            return Ok(());
        }
        forget_source(conn, path)?;
        forget_kept_by_path(conn, path)
    })
}

/// The tables of what the user set for a file and is kept by its path (see
/// `by_path::ByPath`). A renamed file takes it along, and a folder added in
/// private mode leaves none of it.
const BY_PATH: [&str; 5] = ["turn", "bookmark", "book_layout", "book_shift", "book_crop"];

/// Those of `BY_PATH` that a new file under a deleted one's name starts
/// without. The way to read a book stays with the name. The pages set alone
/// carry the file's size and time, and count for that file only.
const OF_THE_FILE: [&str; 3] = ["turn", "bookmark", "book_crop"];

/// Deletes what is kept by path of the folder at `path` and of all in it.
fn forget_kept_by_path(conn: &Connection, path: &Path) -> Result<()> {
    for table in BY_PATH {
        delete_in(conn, table, path)?;
    }
    Ok(())
}

/// Deletes what `table` keeps for the folder at `path` and for all in it,
/// whose paths go on after its own and a separator.
fn delete_in(conn: &Connection, table: &'static str, path: &Path) -> Result<()> {
    conn.execute(
        &format!("DELETE FROM {table} WHERE path = ?1 OR substr(path, 1, length(?2)) = ?2"),
        params![path_blob(path), path_blob(&path.join(""))],
    )?;
    Ok(())
}

/// Runs `f` so that its changes are all saved, or none when it fails. This is a
/// savepoint, which also works inside a caller's transaction.
fn all_or_nothing(conn: &Connection, f: impl FnOnce() -> Result<()>) -> Result<()> {
    conn.execute_batch("SAVEPOINT all_or_nothing")?;
    let done = f();
    if done.is_err() {
        conn.execute_batch("ROLLBACK TO all_or_nothing")?;
    }
    conn.execute_batch("RELEASE all_or_nothing")?;
    done
}

/// Has the next file take the number of one that went, as with a rosier up to
/// 0.23 on the same library.
#[cfg(test)]
pub fn give_numbers_again(conn: &Connection) {
    conn.execute_batch("DELETE FROM last_gone").unwrap();
}

#[cfg(test)]
pub fn remove_source_at(conn: &Connection, path: &Path) -> Result<()> {
    forget_source(conn, &crate::media::canonical_or_original(path))
}

/// Forgets the source stored as `path`, if there is one.
fn forget_source(conn: &Connection, path: &Path) -> Result<()> {
    all_or_nothing(conn, || {
        if conn.execute("DELETE FROM source WHERE path = ?1", [path_blob(path)])? > 0 {
            delete_in(conn, "folder_color", path)?;
            delete_in(conn, "recent", path)?;
            // Its hidden folders too. The sidebar lists them, and adding the
            // folder again would find them still hidden.
            delete_in(conn, "excluded", path)?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TempDir;

    /// The bytes older versions wrote for a Windows path, half a surrogate
    /// pair in it or not, read back as the same UTF-16.
    #[test]
    fn a_windows_path_reads_back_as_it_was() {
        assert_eq!(wide("C:\\絵 📷.png".as_bytes()), "C:\\絵 📷.png".encode_utf16().collect::<Vec<_>>());
        // U+D800 alone, and U+DFFF alone after a letter.
        assert_eq!(wide(b"\xED\xA0\x80"), [0xD800]);
        assert_eq!(wide(b"a\xED\xBF\xBFb"), [0x61, 0xDFFF, 0x62]);
        // U+D7FF, the last letter before them, is no half.
        assert_eq!(wide("\u{D7FF}".as_bytes()), [0xD7FF]);
        assert_eq!(wide(b"cut\xED\xA0"), [0x63, 0x75, 0x74, 0xFFFD, 0xFFFD]);
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt as _;
            let name: PathBuf = std::ffi::OsString::from_wide(&[0x61, 0xD83D, 0x62]).into();
            assert_eq!(blob_path(path_blob(&name).to_vec()), name);
        }
    }

    #[test]
    fn the_database_lives_in_a_rosier_folder() {
        assert!(crate::dirs::rosier_data().join("rosier.db").ends_with("rosier-meta-indexer/rosier.db"));
    }

    #[test]
    fn regression_parent_source_preserves_items_and_metadata() {
        let (d, mut c) = tmpdb();
        let parent = d.0.join("pictures");
        let child = parent.join("trip");
        std::fs::create_dir_all(&child).unwrap();
        // Sources are stored canonical (/private/var on macOS, \\?\ on Windows).
        let (parent, child) = (parent.canonicalize().unwrap(), child.canonicalize().unwrap());
        std::fs::write(child.join("a.jpg"), b"a").unwrap();
        add_source(&c, &child).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        let id = present_items(&c).unwrap()[0].id;
        set_favorite(&c, id, true).unwrap();
        set_rating(&c, id, 4).unwrap();
        set_position(&c, id, &Watch { duration: Some(60.0), position: 12.0, at: 7, ..Default::default() }).unwrap();
        set_heat(&c, id, &[1.0, 2.0]).unwrap();
        std::fs::write(parent.join("b.jpg"), b"b").unwrap();
        add_source(&c, &parent).unwrap();
        let all = sources(&c).unwrap();
        let src = all.iter().find(|s| s.path == parent).unwrap();
        sync_source(&mut c, src).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(present_items(&c).unwrap().len(), 2);
        assert_eq!(present_items(&c).unwrap().iter().find(|e| e.path == child.join("a.jpg")).unwrap().id, id);
        assert_eq!(favorites(&c).unwrap(), vec![id]);
        assert_eq!(ratings(&c).unwrap()[&id], 4);
        assert_eq!(watch(&c).unwrap()[&id].position, 12.0);
        assert_eq!(heat(&c).unwrap()[&id], vec![1.0, 2.0]);
    }

    pub(super) fn tmpdb() -> (TempDir, Connection) {
        let d = TempDir::new("db");
        let c = open(&d.0.join("t.db")).unwrap();
        (d, c)
    }

    #[test]
    fn a_removed_folder_takes_its_hidden_folders_with_it() {
        let (d, mut c) = tmpdb();
        let folder = d.0.join("Photos");
        std::fs::create_dir_all(folder.join("Work")).unwrap();
        std::fs::write(folder.join("Work/a.jpg"), b"x").unwrap();
        add_source(&c, &folder).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        let other = d.0.join("Photos2/Work");
        set_excluded(&c, &src.path.join("Work"), true).unwrap();
        set_excluded(&c, &other, true).unwrap();
        remove_source(&c, src.id).unwrap();
        assert_eq!(excluded(&c).unwrap(), vec![other], "only the other folder's hidden folder stays");
    }

    /// A folder added in private mode is forgotten at the next start, with what
    /// is kept by path under it, when rosier ended without quitting (killed,
    /// crashed, power cut).
    #[test]
    fn a_private_folder_left_by_a_crash_is_forgotten_at_the_next_start() {
        let (d, c) = tmpdb();
        let (private, kept) = (d.0.join("secret"), d.0.join("photos"));
        for f in [&private, &kept] {
            std::fs::create_dir_all(f).unwrap();
            add_source(&c, f).unwrap();
        }
        set_private(&c, &private, true).unwrap();
        // The files are kept by the path the folder is scanned under.
        let inside = crate::media::canonical_or_original(&private);
        let book = inside.join("comic.cbz");
        set_turn(&c, &inside.join("a.jpg"), 1).unwrap();
        set_bookmark(&c, &book, 3, true).unwrap();
        set_layout(&c, &book, Some(1)).unwrap();
        // The next start.
        forget_private_sources(&c).unwrap();
        let left: Vec<PathBuf> = sources(&c).unwrap().into_iter().map(|s| s.path).collect();
        assert_eq!(left, vec![crate::media::canonical_or_original(&kept)]);
        assert!(turns(&c).unwrap().is_empty() && bookmarks(&c).unwrap().is_empty() && layouts(&c).unwrap().is_empty());
        // Added again outside private mode, a folder is the library's.
        add_source(&c, &private).unwrap();
        set_private(&c, &private, true).unwrap();
        set_private(&c, &private, false).unwrap();
        forget_private_sources(&c).unwrap();
        assert_eq!(sources(&c).unwrap().len(), 2);
    }

    /// Databases made by released versions, v0.1.0 and v0.15.0, with a folder,
    /// a file and what the user did to it.
    ///
    /// All of it is there once this version has opened them, and a start does
    /// not take the folder for one added in private mode.
    #[test]
    fn a_released_versions_database_keeps_everything() {
        for (version, schema) in [
            ("0.1.0", include_str!("../tests/fixtures/schema-v0.1.0.sql")),
            ("0.15.0", include_str!("../tests/fixtures/schema-v0.15.0.sql")),
        ] {
            let d = TempDir::new("db");
            let path = d.0.join("old.db");
            {
                let c = Connection::open(&path).unwrap();
                c.execute_batch(schema).unwrap();
                c.execute_batch(
                    "INSERT INTO source (id, path, added) VALUES (3, x'2f61', 1);
                     INSERT INTO item (id, source_id, path, kind, size, mtime) VALUES (7, 3, x'2f612f62', 1, 10, 20);
                     INSERT INTO playlist (id, name, created) VALUES (1, 'favorites', 1);
                     INSERT INTO playlist_item (playlist_id, item_id, position) VALUES (1, 7, 0);",
                )
                .unwrap();
                if version != "0.1.0" {
                    c.execute_batch(
                        "INSERT INTO rating (item_id, stars) VALUES (7, 4);
                         INSERT INTO watch (item_id, duration, position, at) VALUES (7, 60, 30, 5);",
                    )
                    .unwrap();
                }
            }
            for start in ["first", "second"] {
                let c = open(&path).unwrap_or_else(|e| panic!("{version}, {start} start: {e:#}"));
                forget_private_sources(&c).unwrap();
                let found = sources(&c).unwrap();
                assert_eq!(found.len(), 1, "{version}, {start} start");
                assert_eq!((found[0].id, found[0].path.as_path()), (3, Path::new("/a")));
                assert_eq!(present_items(&c).unwrap()[0].id, 7);
                assert_eq!(favorites(&c).unwrap(), vec![7]);
                if version != "0.1.0" {
                    assert_eq!(ratings(&c).unwrap()[&7], 4);
                    assert_eq!(watch(&c).unwrap()[&7].position, 30.0);
                }
                // The columns added since can be written.
                c.execute_batch(
                    "UPDATE source SET mounted = 1, private = 0; UPDATE item SET mtime_ns = 5;
                     UPDATE watch SET finished = 1",
                )
                .unwrap();
            }
        }
    }

    /// The disk fills or rosier is killed between adding a private folder and
    /// marking it. The folder is then not there, or it is marked.
    #[test]
    fn a_private_folder_is_never_added_without_its_mark() {
        let (d, c) = tmpdb();
        let private = d.0.join("secret");
        std::fs::create_dir_all(&private).unwrap();
        c.execute_batch(
            "CREATE TRIGGER full BEFORE UPDATE OF private ON source BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();
        let _ = add_source_in(&c, &private, true);
        c.execute_batch("DROP TRIGGER full").unwrap();
        forget_private_sources(&c).unwrap();
        assert!(sources(&c).unwrap().is_empty(), "left in the library for good");
        // One a crash left, added again with `rosier add`, is the library's.
        add_source_in(&c, &private, true).unwrap();
        add_source(&c, &private).unwrap();
        forget_private_sources(&c).unwrap();
        assert_eq!(sources(&c).unwrap().len(), 1);
        // The library's own folder, added again in private mode, stays its.
        add_source_in(&c, &private, false).unwrap();
        add_source_in(&c, &private, true).unwrap();
        forget_private_sources(&c).unwrap();
        assert_eq!(sources(&c).unwrap().len(), 1);
    }

    /// A private folder around one of the library's leaves the library's own
    /// files and their stars when it is forgotten.
    #[test]
    fn a_private_folder_around_the_librarys_takes_nothing_with_it() {
        let (d, mut c) = tmpdb();
        let trip = d.0.join("photos/trip");
        std::fs::create_dir_all(&trip).unwrap();
        std::fs::write(trip.join("a.jpg"), b"x").unwrap();
        add_source(&c, &trip).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        let id = present_items(&c).unwrap()[0].id;
        set_rating(&c, id, 5).unwrap();
        let book = src.path.join("a.cbz");
        set_bookmark(&c, &book, 3, true).unwrap();
        let around = d.0.join("photos");
        add_source_in(&c, &around, true).unwrap();
        forget_private_sources(&c).unwrap();
        // What the rosier that tried to add it does as it quits.
        forget_private_source(&c, &crate::media::canonical_or_original(&around)).unwrap();
        assert!(bookmarks(&c).unwrap().contains_key(&book));
        assert_eq!(sources(&c).unwrap().iter().map(|s| s.id).collect::<Vec<_>>(), vec![src.id]);
        assert_eq!(ratings(&c).unwrap().get(&id), Some(&5));
    }

    /// One rosier quits after another made its private folder the library's.
    #[test]
    fn a_private_folder_made_the_librarys_elsewhere_stays() {
        let (d, c) = tmpdb();
        let folder = d.0.join("secret");
        std::fs::create_dir_all(&folder).unwrap();
        let stored = crate::media::canonical_or_original(&folder);
        add_source_in(&c, &folder, true).unwrap();
        assert_eq!(private_elsewhere(&c, &[]).unwrap(), vec![stored.clone()]);
        assert!(private_elsewhere(&c, std::slice::from_ref(&stored)).unwrap().is_empty());
        add_source(&c, &folder).unwrap();
        assert!(private_elsewhere(&c, &[]).unwrap().is_empty());
        forget_private_source(&c, &stored).unwrap();
        assert_eq!(sources(&c).unwrap().len(), 1);
    }

    /// The view set for the folder itself goes too, and not that of a folder
    /// whose name only starts the same.
    #[test]
    fn a_private_folder_leaves_no_view_of_its_own() {
        let (d, c) = tmpdb();
        let folder = d.0.join("secret");
        std::fs::create_dir_all(&folder).unwrap();
        add_source_in(&c, &folder, true).unwrap();
        let stored = crate::media::canonical_or_original(&folder);
        let beside = stored.with_file_name("secrets");
        for p in [&stored, &stored.join("a.cbz"), &beside] {
            set_layout(&c, p, Some(1)).unwrap();
            set_crop(&c, p, true).unwrap();
        }
        forget_private_sources(&c).unwrap();
        assert_eq!(layouts(&c).unwrap().into_keys().collect::<Vec<_>>(), vec![beside.clone()]);
        assert_eq!(crops(&c).unwrap().into_keys().collect::<Vec<_>>(), vec![beside]);
    }

    /// Pages set alone, paired and skipped come back as they were, and with none left
    /// the row goes.
    #[test]
    fn pages_set_alone_and_paired_are_kept() {
        let (_d, c) = tmpdb();
        let book = Path::new("/books/a.cbz");
        let (pages, paired, skipped) = ([1, 12].into(), [3].into(), [0, 40].into());
        let mut shift = BookShift { size: 7, mtime: 8, mtime_ns: 9, pages, paired, skipped };
        set_shift(&c, book, &shift).unwrap();
        assert_eq!(shifts(&c).unwrap()[book], shift);
        shift.pages.clear();
        set_shift(&c, book, &shift).unwrap();
        assert_eq!(shifts(&c).unwrap()[book], shift);
        shift.paired.clear();
        set_shift(&c, book, &shift).unwrap();
        assert_eq!(shifts(&c).unwrap()[book], shift);
        shift.skipped.clear();
        set_shift(&c, book, &shift).unwrap();
        assert!(shifts(&c).unwrap().is_empty());
    }

    /// Taken out of the library by hand, a private folder leaves nothing either.
    /// One of the library's keeps the views for when it is added again.
    #[test]
    fn a_private_folder_taken_out_by_hand_leaves_nothing() {
        for private in [true, false] {
            let (d, c) = tmpdb();
            let folder = d.0.join("secret");
            std::fs::create_dir_all(&folder).unwrap();
            add_source_in(&c, &folder, private).unwrap();
            let src = sources(&c).unwrap().remove(0);
            set_crop(&c, &src.path.join("a.cbz"), true).unwrap();
            remove_source(&c, src.id).unwrap();
            assert_eq!(crops(&c).unwrap().is_empty(), private);
        }
    }

    /// Forgetting a private folder that fails halfway is tried again at the
    /// next start, which finds the folder by its row.
    #[test]
    fn a_private_folder_half_forgotten_is_forgotten_at_the_next_start() {
        let (d, c) = tmpdb();
        let private = d.0.join("secret");
        std::fs::create_dir_all(&private).unwrap();
        add_source_in(&c, &private, true).unwrap();
        let book = crate::media::canonical_or_original(&private).join("comic.cbz");
        set_bookmark(&c, &book, 3, true).unwrap();
        c.execute_batch("CREATE TRIGGER full BEFORE DELETE ON bookmark BEGIN SELECT RAISE(ABORT, 'disk full'); END;")
            .unwrap();
        assert!(forget_private_sources(&c).is_err());
        c.execute_batch("DROP TRIGGER full").unwrap();
        forget_private_sources(&c).unwrap();
        assert!(sources(&c).unwrap().is_empty() && bookmarks(&c).unwrap().is_empty());
    }

    /// An answer read from the file as it was is not kept for the file written
    /// over it in the same second at the same size.
    #[test]
    fn an_answer_for_the_file_of_a_moment_ago_is_not_kept() {
        let (d, mut c) = tmpdb();
        let folder = d.0.join("media");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.jpg"), b"x").unwrap();
        add_source(&c, &folder).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        c.execute_batch("UPDATE item SET mtime_ns = 500").unwrap();
        let now = present_items(&c).unwrap().remove(0);
        let before = Entry { mtime_ns: 400, ..now.clone() };
        assert!(!set_shape_if_unchanged(&c, &before, (1, 1)).unwrap());
        assert!(!set_taken_if_unchanged(&c, &before, 1).unwrap());
        assert!(!set_duration_if_unchanged(&c, &before, 1.0).unwrap());
        assert!(shapes(&c).unwrap().is_empty() && taken(&c).unwrap().is_empty() && watch(&c).unwrap().is_empty());
        // Another file under the id, of the same size and time.
        let other = Entry { path: folder.join("b.jpg"), ..now };
        assert!(!set_shape_if_unchanged(&c, &other, (1, 1)).unwrap());
        assert!(!set_taken_if_unchanged(&c, &other, 1).unwrap());
        assert!(!set_duration_if_unchanged(&c, &other, 1.0).unwrap());
        // The file as it is, and one whose nanoseconds are not known.
        for read in [now.clone(), Entry { mtime_ns: 0, ..now }] {
            assert!(set_shape_if_unchanged(&c, &read, (2, 2)).unwrap());
            assert!(set_taken_if_unchanged(&c, &read, 2).unwrap());
            assert!(set_duration_if_unchanged(&c, &read, 2.0).unwrap());
        }
    }

    #[test]
    fn an_items_favorites_are_found_without_reading_them_all() {
        let (_d, c) = tmpdb();
        let plan: String =
            c.query_row("EXPLAIN QUERY PLAN DELETE FROM playlist_item WHERE item_id = 1", [], |r| r.get(3)).unwrap();
        assert!(plan.contains("SEARCH"), "{plan}");
    }

    #[test]
    fn an_older_database_gets_the_nanoseconds_column() {
        let d = TempDir::new("db");
        let path = d.0.join("old.db");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(
                "CREATE TABLE item (id INTEGER PRIMARY KEY, source_id INTEGER NOT NULL, path BLOB NOT NULL UNIQUE,
                 kind INTEGER NOT NULL, size INTEGER NOT NULL, mtime INTEGER NOT NULL, missing INTEGER NOT NULL DEFAULT 0);
                 INSERT INTO item (source_id, path, kind, size, mtime) VALUES (1, x'2f61', 0, 1, 2);",
            )
            .unwrap();
        }
        let c = open(&path).unwrap();
        assert_eq!(c.query_row("SELECT mtime_ns FROM item", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        drop(c);
        open(&path).expect("opens again once migrated");
    }

    #[test]
    fn removing_a_source_tells_the_ids_that_went() {
        let dir = TempDir::new("removed-ids");
        for f in ["a/1.jpg", "a/2.jpg", "b/1.jpg"] {
            std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        let mut c = open(&dir.join("t.db")).unwrap();
        for d in ["a", "b"] {
            add_source(&c, &dir.join(d)).unwrap();
        }
        let all = sources(&c).unwrap();
        for s in &all {
            sync_source(&mut c, s).unwrap();
        }
        let a = all.into_iter().find(|s| s.path.ends_with("a")).unwrap();
        // One gone from disk still has its row, and its id.
        std::fs::remove_file(dir.join("a/2.jpg")).unwrap();
        sync_source(&mut c, &a).unwrap();
        assert_eq!(remove_source(&c, a.id).unwrap().len(), 2);
        assert!(remove_source(&c, a.id).unwrap().is_empty());
    }

    #[test]
    fn read_only_inspection_never_initializes_schema_or_favorites() {
        let (d, c) = tmpdb();
        let ro = open_read_only(&d.0.join("t.db")).unwrap();
        assert!(source_counts(&ro).unwrap().is_empty());
        assert!(counts(&ro).unwrap().iter().all(|(_, n)| *n == 0));
        assert_eq!(c.query_row("SELECT COUNT(*) FROM playlist", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        assert!(ro.execute("INSERT INTO source (path, added) VALUES (x'61', 0)", []).is_err());
        let empty = d.0.join("empty.db");
        Connection::open(&empty).unwrap();
        let ro = open_read_only(&empty).unwrap();
        assert!(counts(&ro).is_err());
        assert_eq!(ro.query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }

    #[test]
    fn excluded_folders_round_trip() {
        let (_d, c) = tmpdb();
        let p = std::path::Path::new("/media/x/sub");
        set_excluded(&c, p, true).unwrap();
        set_excluded(&c, p, true).unwrap();
        assert_eq!(excluded(&c).unwrap(), vec![p.to_path_buf()]);
        set_excluded(&c, p, false).unwrap();
        assert!(excluded(&c).unwrap().is_empty());
    }

    #[test]
    fn hidden_folders_drop_out_of_the_visible_items() {
        let (d, mut c) = tmpdb();
        let media = d.0.join("m");
        std::fs::create_dir_all(media.join("keep")).unwrap();
        std::fs::create_dir_all(media.join("hide/deep")).unwrap();
        for n in ["keep/1.jpg", "hide/2.jpg", "hide/deep/3.png", "top.mp4"] {
            std::fs::write(media.join(n), b"x").unwrap();
        }
        add_source(&c, &media).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        set_excluded(&c, &src.path.join("hide"), true).unwrap();
        let names: Vec<String> =
            visible_items(&c).unwrap().iter().map(|e| e.path.file_name().unwrap().to_string_lossy().into()).collect();
        assert_eq!(names, vec!["1.jpg", "top.mp4"]);
        // One file read alone agrees with the whole list.
        let keep = visible_item(&c, &src.path.join("keep/1.jpg")).unwrap().expect("a visible file");
        let listed = visible_items(&c).unwrap().into_iter().find(|e| e.path == keep.path).unwrap();
        assert_eq!((keep.id, keep.kind, keep.size, keep.mtime), (listed.id, listed.kind, listed.size, listed.mtime));
        assert!(visible_item(&c, &src.path.join("hide/2.jpg")).unwrap().is_none(), "hidden");
        assert!(visible_item(&c, &src.path.join("nope.jpg")).unwrap().is_none(), "not indexed");
    }

    #[test]
    fn favorites_keep_order_and_toggle() {
        let (d, mut c) = tmpdb();
        let media = d.0.join("m");
        std::fs::create_dir_all(&media).unwrap();
        for n in ["1.jpg", "2.jpg", "3.jpg"] {
            std::fs::write(media.join(n), b"x").unwrap();
        }
        add_source(&c, &media).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        let ids: Vec<i64> = present_items(&c).unwrap().iter().map(|e| e.id).collect();
        set_favorite(&c, ids[2], true).unwrap();
        set_favorite(&c, ids[0], true).unwrap();
        set_favorite(&c, ids[0], true).unwrap(); // idempotent
        assert_eq!(favorites(&c).unwrap(), vec![ids[2], ids[0]]);
        set_favorite(&c, ids[2], false).unwrap();
        assert_eq!(favorites(&c).unwrap(), vec![ids[0]]);
        // Removing the source drops its playlist entries too.
        remove_source(&c, src.id).unwrap();
        assert!(favorites(&c).unwrap().is_empty());
    }

    #[test]
    fn a_folder_inside_a_source_is_not_added_again() {
        let (d, c) = tmpdb();
        let inner = d.0.join("m/trip");
        std::fs::create_dir_all(&inner).unwrap();
        add_source(&c, &d.0.join("m")).unwrap();
        add_source(&c, &inner).unwrap();
        add_source(&c, &d.0.join("m")).unwrap();
        assert_eq!(sources(&c).unwrap().len(), 1);
    }

    #[test]
    fn ratings_are_set_changed_and_taken_away() {
        let (d, mut c) = tmpdb();
        let media = d.0.join("m");
        std::fs::create_dir_all(&media).unwrap();
        for n in ["1.jpg", "2.jpg"] {
            std::fs::write(media.join(n), b"x").unwrap();
        }
        add_source(&c, &media).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        let ids: Vec<i64> = present_items(&c).unwrap().iter().map(|e| e.id).collect();
        set_rating(&c, ids[0], 3).unwrap();
        set_rating(&c, ids[1], 5).unwrap();
        set_rating(&c, ids[0], 4).unwrap();
        assert_eq!(ratings(&c).unwrap(), HashMap::from([(ids[0], 4), (ids[1], 5)]));
        set_rating(&c, ids[1], 0).unwrap();
        assert_eq!(ratings(&c).unwrap(), HashMap::from([(ids[0], 4)]));
        // Forgetting the folder forgets its ratings.
        remove_source(&c, src.id).unwrap();
        assert!(ratings(&c).unwrap().is_empty());
    }

    #[test]
    fn watch_keeps_length_and_position_apart() {
        let (d, mut c) = tmpdb();
        let media = d.0.join("m");
        std::fs::create_dir_all(&media).unwrap();
        for n in ["a.mp4", "b.mp4"] {
            std::fs::write(media.join(n), b"x").unwrap();
        }
        add_source(&c, &media).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        let ids: Vec<i64> = present_items(&c).unwrap().iter().map(|e| e.id).collect();
        set_duration(&c, ids[0], 120.0).unwrap();
        // A position saved without a length keeps the one already known.
        set_position(&c, ids[0], &Watch { duration: None, position: 30.0, at: 7, finished: false }).unwrap();
        set_position(&c, ids[1], &Watch { duration: Some(60.0), position: 12.5, at: 9, finished: true }).unwrap();
        // And a length read later keeps the position.
        set_duration(&c, ids[1], 61.0).unwrap();
        let w = watch(&c).unwrap();
        assert_eq!(w[&ids[0]], Watch { duration: Some(120.0), position: 30.0, at: 7, finished: false });
        assert_eq!(w[&ids[1]], Watch { duration: Some(61.0), position: 12.5, at: 9, finished: true });
        set_heat(&c, ids[0], &[0.0, 1.5, 3.25]).unwrap();
        assert_eq!(heat(&c).unwrap()[&ids[0]], vec![0.0, 1.5, 3.25]);
        remove_source(&c, src.id).unwrap();
        assert!(watch(&c).unwrap().is_empty(), "removing the source forgets its videos");
        assert!(heat(&c).unwrap().is_empty());
    }

    /// RAW files whose date rosier could not read are looked at again, once.
    #[test]
    fn dates_that_could_not_be_read_are_read_again() {
        let (d, mut c) = tmpdb();
        let folder = d.0.join("media");
        std::fs::create_dir_all(&folder).unwrap();
        for file in ["a.CR3", "b.raf", "c.nef", "d.orf"] {
            std::fs::write(folder.join(file), b"x").unwrap();
        }
        add_source(&c, &folder).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        let undated = |c: &Connection| {
            for e in present_items(c).unwrap() {
                set_taken(c, e.id, if e.path.ends_with("d.orf") { 5 } else { 0 }).unwrap();
            }
        };
        let dated = |c: &Connection| {
            let taken = taken(c).unwrap();
            let items = present_items(c).unwrap().into_iter().filter(|e| taken.contains_key(&e.id));
            let mut names: Vec<_> = items.map(|e| e.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        };
        undated(&c);
        c.execute_batch("PRAGMA user_version = 0").unwrap();
        let c = open(&d.0.join("t.db")).unwrap();
        assert_eq!(dated(&c), ["c.nef", "d.orf"]);
        undated(&c);
        assert_eq!(dated(&open(&d.0.join("t.db")).unwrap()).len(), 4, "once");
    }

    /// Only the last opened are kept, and an older time does not take a
    /// place back.
    #[test]
    fn the_folders_opened_last_are_kept() {
        let (_d, c) = tmpdb();
        for i in 0..crate::recent::KEPT as i64 + 3 {
            set_recent(&c, Path::new(&format!("/{i}")), Some(i)).unwrap();
        }
        set_recent(&c, Path::new("/100"), Some(1000)).unwrap();
        set_recent(&c, Path::new("/100"), Some(5)).unwrap();
        set_recent(&c, Path::new("/202"), None).unwrap();
        let kept = recent(&c).unwrap();
        assert_eq!(kept.len(), crate::recent::KEPT - 1);
        assert_eq!(kept[..2], [("/100".into(), 1000), ("/201".into(), 201)]);
        assert_eq!(kept.last().unwrap().0, Path::new("/3"));
    }

    const PHASE0_TABLES: [&str; 7] =
        ["ai_meta", "comfy_node", "comfy_node_prop", "nsfw", "tag", "item_tag", "saved_query"];

    fn table_exists(conn: &Connection, name: &str) -> bool {
        conn.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)", [name], |r| {
            r.get(0)
        })
        .unwrap()
    }

    #[test]
    fn phase0_schema_tables_and_user_version_3_are_created() {
        let (_d, c) = tmpdb();
        let version: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert!(version >= 3);
        for table in PHASE0_TABLES {
            assert!(table_exists(&c, table), "missing table {table}");
        }
    }

    #[test]
    fn migrating_v2_database_adds_phase0_tables_without_losing_data() {
        let (d, mut c) = tmpdb();
        let folder = d.0.join("media");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.png"), b"x").unwrap();
        add_source(&c, &folder).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        let id = present_items(&c).unwrap()[0].id;
        set_rating(&c, id, 4).unwrap();
        c.execute_batch(
            "DROP TABLE comfy_node_prop;
             DROP TABLE comfy_node;
             DROP TABLE ai_meta;
             DROP TABLE item_tag;
             DROP TABLE tag;
             DROP TABLE nsfw;
             DROP TABLE saved_query;
             PRAGMA user_version = 2;",
        )
        .unwrap();
        drop(c);

        let c = open(&d.0.join("t.db")).unwrap();
        let version: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert!(version >= 3);
        for table in PHASE0_TABLES {
            assert!(table_exists(&c, table), "missing table {table} after migrate");
        }
        assert_eq!(present_items(&c).unwrap()[0].id, id);
        assert_eq!(ratings(&c).unwrap()[&id], 4);
    }

    #[test]
    fn phase0_tables_cascade_on_delete_and_preserve_user_marks_on_edit() {
        let (d, mut c) = tmpdb();
        let folder = d.0.join("media");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("a.png");
        std::fs::write(&file, b"v1").unwrap();
        add_source(&c, &folder).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        let id = present_items(&c).unwrap()[0].id;

        c.execute("INSERT INTO ai_meta (item_id, tool, prompt) VALUES (?1, 'A1111', 'cat')", [id]).unwrap();
        c.execute("INSERT INTO comfy_node (item_id, node_id, name) VALUES (?1, '3', 'KSampler')", [id]).unwrap();
        let node_id = c.last_insert_rowid();
        c.execute("INSERT INTO comfy_node_prop (node_id, name, value) VALUES (?1, 'steps', '20')", [node_id]).unwrap();
        c.execute("INSERT INTO nsfw (item_id, state) VALUES (?1, -1)", [id]).unwrap();
        c.execute("INSERT INTO tag (name) VALUES ('favorite-style')", []).unwrap();
        let tag_id = c.last_insert_rowid();
        c.execute("INSERT INTO item_tag (item_id, tag_id) VALUES (?1, ?2)", params![id, tag_id]).unwrap();

        let count = |c: &Connection, table: &str| -> i64 {
            c.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap()
        };

        // Editing the file clears extracted metadata and nodes, keeping user marks.
        std::fs::write(&file, b"version-2-longer").unwrap();
        sync_source(&mut c, &src).unwrap();
        assert_eq!(count(&c, "ai_meta"), 0);
        assert_eq!(count(&c, "comfy_node"), 0);
        assert_eq!(count(&c, "comfy_node_prop"), 0);
        assert_eq!(count(&c, "nsfw"), 1);
        assert_eq!(count(&c, "item_tag"), 1);

        // Removing the source cascades item-bound rows while keeping tag definitions.
        c.execute("INSERT INTO ai_meta (item_id, tool, prompt) VALUES (?1, 'A1111', 'dog')", [id]).unwrap();
        c.execute("INSERT INTO comfy_node (item_id, node_id, name) VALUES (?1, '1', 'SaveImage')", [id]).unwrap();
        let node_id = c.last_insert_rowid();
        c.execute(
            "INSERT INTO comfy_node_prop (node_id, name, value) VALUES (?1, 'filename_prefix', 'out')",
            [node_id],
        )
        .unwrap();
        remove_source(&c, src.id).unwrap();
        assert_eq!(count(&c, "ai_meta"), 0);
        assert_eq!(count(&c, "comfy_node"), 0);
        assert_eq!(count(&c, "comfy_node_prop"), 0);
        assert_eq!(count(&c, "nsfw"), 0);
        assert_eq!(count(&c, "item_tag"), 0);
        assert_eq!(count(&c, "tag"), 1);
    }

    #[test]
    fn ai_meta_and_comfy_nodes_round_trip_and_clear_preserves_user_marks() {
        let (d, mut c) = tmpdb();
        let folder = d.0.join("media");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("a.png");
        std::fs::write(&file, b"v1").unwrap();
        add_source(&c, &folder).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        let entry = present_items(&c).unwrap().remove(0);

        let g = crate::ai_meta::Generation {
            tool: "ComfyUI".into(),
            prompt: "a red fox".into(),
            negative: Some("blurry".into()),
            settings: Some("Steps: 20".into()),
            steps: Some(20),
            sampler: Some("euler".into()),
            cfg_scale: Some(7.0),
            seed: Some(42),
            model: Some("base.safetensors".into()),
            workflow_json: Some(r#"{"1":{"class_type":"KSampler"}}"#.into()),
            nodes: vec![crate::ai_meta::ComfyNode {
                node_id: "1".into(),
                name: "KSampler".into(),
                properties: vec![("steps".into(), "20".into()), ("sampler_name".into(), "euler".into())],
            }],
            ..Default::default()
        };

        assert_eq!(get_ai_meta(&c, entry.id).unwrap(), None);
        assert!(set_ai_meta_if_unchanged(&c, &entry, Some(&g), true).unwrap());
        assert_eq!(get_ai_meta(&c, entry.id).unwrap(), Some(Some(g.clone())));

        assert!(set_ai_meta_if_unchanged(&c, &entry, Some(&g), false).unwrap());
        let without_wf = get_ai_meta(&c, entry.id).unwrap().unwrap().unwrap();
        assert_eq!(without_wf.workflow_json, None);
        assert_eq!(without_wf.nodes.len(), 1);

        // User marks survive clear_all_ai_meta.
        set_favorite(&c, entry.id, true).unwrap();
        set_rating(&c, entry.id, 5).unwrap();
        c.execute("INSERT INTO nsfw (item_id, state) VALUES (?1, 1)", [entry.id]).unwrap();
        c.execute("INSERT INTO tag (name) VALUES ('keep')", []).unwrap();
        let tag_id = c.last_insert_rowid();
        c.execute("INSERT INTO item_tag (item_id, tag_id) VALUES (?1, ?2)", params![entry.id, tag_id]).unwrap();

        clear_all_ai_meta(&c).unwrap();
        assert_eq!(get_ai_meta(&c, entry.id).unwrap(), None);
        assert_eq!(favorites(&c).unwrap(), vec![entry.id]);
        assert_eq!(ratings(&c).unwrap()[&entry.id], 5);
        assert_eq!(c.query_row("SELECT COUNT(*) FROM nsfw", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        assert_eq!(c.query_row("SELECT COUNT(*) FROM item_tag", [], |r| r.get::<_, i64>(0)).unwrap(), 1);

        // Scanning a file without metadata records no_metadata = 1.
        assert!(set_ai_meta_if_unchanged(&c, &entry, None, true).unwrap());
        assert_eq!(get_ai_meta(&c, entry.id).unwrap(), Some(None));
    }

    #[test]
    fn nsfw_round_trip_and_auto_preserves_manual_override() {
        use crate::nsfw::NsfwState;
        let (d, mut c) = tmpdb();
        let folder = d.0.join("media");
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["a.png", "b.png", "c.png"] {
            std::fs::write(folder.join(name), b"x").unwrap();
        }
        add_source(&c, &folder).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        let items = present_items(&c).unwrap();
        let [a, b, e] = [items[0].id, items[1].id, items[2].id];

        assert!(set_auto_nsfw(&c, a, true).unwrap());
        assert!(!set_auto_nsfw(&c, a, true).unwrap(), "already auto-flagged");
        set_nsfw(&c, b, Some(NsfwState::ManualSfw)).unwrap();
        assert!(!set_auto_nsfw(&c, b, true).unwrap(), "manual SFW must not be overridden");
        set_nsfw(&c, e, Some(NsfwState::ManualNsfw)).unwrap();
        assert!(!set_auto_nsfw(&c, e, false).unwrap(), "manual NSFW must not be cleared");

        let map = nsfw(&c).unwrap();
        assert_eq!(map.get(&a), Some(&NsfwState::AutoNsfw));
        assert_eq!(map.get(&b), Some(&NsfwState::ManualSfw));
        assert_eq!(map.get(&e), Some(&NsfwState::ManualNsfw));

        let m = marked(&c).unwrap();
        assert!(!m.has(&items[0]), "auto NSFW alone is not a manual mark");
        assert!(m.has(&items[1]), "manual SFW is a user mark");
        assert!(m.has(&items[2]), "manual NSFW is a user mark");

        clear_auto_nsfw(&c).unwrap();
        let map = nsfw(&c).unwrap();
        assert!(!map.contains_key(&a));
        assert_eq!(map.get(&b), Some(&NsfwState::ManualSfw));
        assert_eq!(map.get(&e), Some(&NsfwState::ManualNsfw));

        assert!(set_auto_nsfw(&c, a, true).unwrap());
        assert!(set_auto_nsfw(&c, a, false).unwrap());
        assert!(!nsfw(&c).unwrap().contains_key(&a));

        set_nsfw(&c, e, None).unwrap();
        assert!(!nsfw(&c).unwrap().contains_key(&e));
    }

    #[test]
    fn stored_prompts_for_nsfw_reads_ai_meta_and_prompt_tables() {
        let (d, mut c) = tmpdb();
        let folder = d.0.join("media");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.png"), b"x").unwrap();
        std::fs::write(folder.join("b.png"), b"x").unwrap();
        add_source(&c, &folder).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        let items = present_items(&c).unwrap();
        let [a, b] = [&items[0], &items[1]];

        let g =
            crate::ai_meta::Generation { tool: "A1111".into(), prompt: "NSFW portrait".into(), ..Default::default() };
        set_ai_meta_if_unchanged(&c, a, Some(&g), false).unwrap();
        set_prompt_if_unchanged(&c, a, "nsfwportrait").unwrap();
        set_prompt_if_unchanged(&c, b, "nude").unwrap();

        let stored = stored_prompts_for_nsfw(&c).unwrap();
        assert_eq!(stored.get(&a.id), Some(&(Some("NSFW portrait".into()), Some("nsfwportrait".into()))));
        assert_eq!(stored.get(&b.id), Some(&(None, Some("nude".into()))));
    }

    #[test]
    fn tags_and_item_tags_crud_and_cascade() {
        let (d, mut c) = tmpdb();
        let folder = d.0.join("media");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.png"), b"x").unwrap();
        std::fs::write(folder.join("b.png"), b"x").unwrap();
        add_source(&c, &folder).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        let items = present_items(&c).unwrap();
        let [a, b] = [items[0].id, items[1].id];

        let t1 = ensure_tag(&c, "Fox").unwrap();
        let t1_dup = ensure_tag(&c, "fox").unwrap();
        assert_eq!(t1.id, t1_dup.id);
        let t2 = ensure_tag(&c, "Snow").unwrap();
        assert_eq!(tags(&c).unwrap().len(), 2);

        add_item_tag(&c, a, t1.id).unwrap();
        add_item_tag(&c, a, t1.id).unwrap();
        add_item_tag(&c, a, t2.id).unwrap();
        add_item_tag(&c, b, t2.id).unwrap();
        assert_eq!(item_tags(&c).unwrap()[&a], vec![t1.id, t2.id]);
        assert_eq!(item_tags(&c).unwrap()[&b], vec![t2.id]);
        assert!(marked(&c).unwrap().has(&items[0]));

        assert!(rename_tag(&c, t1.id, "snow").is_err(), "duplicate case-insensitive rename must fail");
        rename_tag(&c, t1.id, "Vixen").unwrap();
        assert_eq!(tags(&c).unwrap().iter().find(|t| t.id == t1.id).unwrap().name, "Vixen");

        remove_item_tag(&c, a, t2.id).unwrap();
        assert_eq!(item_tags(&c).unwrap()[&a], vec![t1.id]);

        delete_tag(&c, t2.id).unwrap();
        assert!(!item_tags(&c).unwrap().contains_key(&b));
        assert_eq!(item_tags(&c).unwrap()[&a], vec![t1.id]);
    }

    #[test]
    fn comfy_node_query_and_or_not_wildcards_and_autocomplete() {
        use crate::query::{NodeCmp, NodeOp, NodeRule};
        let (d, mut c) = tmpdb();
        let folder = d.0.join("media");
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["a.png", "b.png", "c.png"] {
            std::fs::write(folder.join(name), b"x").unwrap();
        }
        add_source(&c, &folder).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        let items = present_items(&c).unwrap();
        let [a, b, e] = [&items[0], &items[1], &items[2]];

        let ga = crate::ai_meta::Generation {
            tool: "ComfyUI".into(),
            prompt: "fox".into(),
            nodes: vec![crate::ai_meta::ComfyNode {
                node_id: "3".into(),
                name: "KSampler".into(),
                properties: vec![("steps".into(), "20".into()), ("sampler_name".into(), "euler".into())],
            }],
            ..Default::default()
        };
        let gb = crate::ai_meta::Generation {
            tool: "ComfyUI".into(),
            prompt: "wolf".into(),
            nodes: vec![
                crate::ai_meta::ComfyNode {
                    node_id: "3".into(),
                    name: "KSampler".into(),
                    properties: vec![("steps".into(), "35".into()), ("sampler_name".into(), "dpmpp_2m".into())],
                },
                crate::ai_meta::ComfyNode {
                    node_id: "7".into(),
                    name: "LoraLoader".into(),
                    properties: vec![("lora_name".into(), "style_v1.safetensors".into())],
                },
            ],
            ..Default::default()
        };
        set_ai_meta_if_unchanged(&c, a, Some(&ga), false).unwrap();
        set_ai_meta_if_unchanged(&c, b, Some(&gb), false).unwrap();
        set_ai_meta_if_unchanged(&c, e, None, false).unwrap();

        let all = all_item_meta(&c).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[&a.id].prompt_fold.as_ref(), "fox");
        assert!(!all[&a.id].no_metadata);
        assert!(all[&e.id].no_metadata);

        // Simple AND match.
        let r_ks = NodeRule {
            active: true,
            op: NodeOp::And,
            node: "KSamp*".into(),
            property: "steps".into(),
            cmp: NodeCmp::Equals,
            value: "35".into(),
        };
        assert_eq!(query_comfy_nodes(&c, std::slice::from_ref(&r_ks)).unwrap(), HashSet::from([b.id]));

        // Leading NOT rule subtracts from all present items.
        let r_not_lora = NodeRule {
            active: true,
            op: NodeOp::Not,
            node: "LoraLoader".into(),
            property: String::new(),
            cmp: NodeCmp::Contains,
            value: String::new(),
        };
        assert_eq!(query_comfy_nodes(&c, std::slice::from_ref(&r_not_lora)).unwrap(), HashSet::from([a.id, e.id]));

        // AND + NOT combination.
        let r_any_ks = NodeRule {
            active: true,
            op: NodeOp::And,
            node: "KSampler".into(),
            property: String::new(),
            cmp: NodeCmp::Contains,
            value: String::new(),
        };
        assert_eq!(query_comfy_nodes(&c, &[r_any_ks, r_not_lora]).unwrap(), HashSet::from([a.id]));

        // OR + StartsWith / EndsWith.
        let r_starts = NodeRule {
            active: true,
            op: NodeOp::And,
            node: "KSampler".into(),
            property: "sampler_name".into(),
            cmp: NodeCmp::StartsWith,
            value: "eul".into(),
        };
        let r_ends = NodeRule {
            active: true,
            op: NodeOp::Or,
            node: "LoraLoader".into(),
            property: "lora_name".into(),
            cmp: NodeCmp::EndsWith,
            value: ".safetensors".into(),
        };
        assert_eq!(query_comfy_nodes(&c, &[r_starts, r_ends]).unwrap(), HashSet::from([a.id, b.id]));

        // Autocomplete helpers.
        assert_eq!(comfy_node_names(&c, "samp", 10).unwrap(), vec!["KSampler"]);
        assert_eq!(comfy_prop_names(&c, "KSampler", "st", 10).unwrap(), vec!["steps"]);
        assert_eq!(comfy_prop_names(&c, "", "lora", 10).unwrap(), vec!["lora_name"]);
    }

    #[test]
    fn saved_query_crud_upsert_rename_delete() {
        use crate::saved_query::{SavedQueryPayload, SavedScope};
        let (_d, c) = tmpdb();
        let mut p1 = SavedQueryPayload {
            search_text: "red fox".into(),
            tags: vec!["fox".into()],
            scope: SavedScope::Favorites,
            ..Default::default()
        };
        let q1 = upsert_saved_query(&c, "Foxes", &p1.to_json(), 100, 100).unwrap();
        assert_eq!(q1.name, "Foxes");
        assert_eq!(q1.payload.search_text, "red fox");

        // Upsert with different case updates the existing row in place.
        p1.search_text = "blue fox".into();
        let q1_updated = upsert_saved_query(&c, "foxes", &p1.to_json(), 200, 250).unwrap();
        assert_eq!(q1_updated.id, q1.id);
        assert_eq!(q1_updated.created, 100);
        assert_eq!(q1_updated.modified, 250);
        assert_eq!(q1_updated.payload.search_text, "blue fox");

        // Corrupt JSON row is skipped gracefully.
        c.execute(
            "INSERT INTO saved_query (name, query_json, created, modified) VALUES ('Broken', 'not json', 1, 1)",
            [],
        )
        .unwrap();
        let all = saved_queries(&c).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, q1.id);

        rename_saved_query(&c, q1.id, "Arctic Foxes", 300).unwrap();
        let renamed = saved_queries(&c).unwrap();
        assert_eq!(renamed[0].name, "Arctic Foxes");
        assert_eq!(renamed[0].modified, 300);

        delete_saved_query(&c, q1.id).unwrap();
        assert!(saved_queries(&c).unwrap().is_empty());
    }

    #[test]
    fn prompt_corpus_respects_source_hidden_and_hide_nsfw() {
        use crate::nsfw::NsfwState;
        use crate::prompts::PromptSource;
        let (d, mut c) = tmpdb();
        let folder = d.0.join("media");
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["a.png", "b.png", "c.png"] {
            std::fs::write(folder.join(name), b"x").unwrap();
        }
        add_source(&c, &folder).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        let items = present_items(&c).unwrap();
        let [a, b, e] = [&items[0], &items[1], &items[2]];

        let ga = crate::ai_meta::Generation {
            tool: "ComfyUI".into(),
            prompt: "red fox".into(),
            negative: Some("blurry".into()),
            nodes: vec![crate::ai_meta::ComfyNode {
                node_id: "1".into(),
                name: "CLIPTextEncode".into(),
                properties: vec![("text".into(), "fox node".into()), ("seed".into(), "99".into())],
            }],
            ..Default::default()
        };
        let gb = crate::ai_meta::Generation {
            tool: "A1111".into(),
            prompt: "nsfw fox".into(),
            negative: Some("watermark".into()),
            ..Default::default()
        };
        let ge = crate::ai_meta::Generation { tool: "A1111".into(), prompt: "hidden fox".into(), ..Default::default() };
        set_ai_meta_if_unchanged(&c, a, Some(&ga), false).unwrap();
        set_ai_meta_if_unchanged(&c, b, Some(&gb), false).unwrap();
        set_ai_meta_if_unchanged(&c, e, Some(&ge), false).unwrap();
        set_nsfw(&c, b.id, Some(NsfwState::ManualNsfw)).unwrap();
        set_hidden_item(&c, e.id, true).unwrap();

        let pos_all = prompt_corpus(&c, PromptSource::Positive, false).unwrap();
        assert_eq!(pos_all.len(), 2);
        let pos_safe = prompt_corpus(&c, PromptSource::Positive, true).unwrap();
        assert_eq!(pos_safe, vec![(a.id, "red fox".to_string())]);

        let neg_safe = prompt_corpus(&c, PromptSource::Negative, true).unwrap();
        assert_eq!(neg_safe, vec![(a.id, "blurry".to_string())]);

        let comfy = prompt_corpus(&c, PromptSource::ComfyNode, true).unwrap();
        assert_eq!(comfy, vec![(a.id, "fox node".to_string())]);
    }

    #[test]
    fn phase6a_model_tables_and_user_version_4() {
        let (_d, c) = tmpdb();
        let version: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert!(version >= 4);
        assert!(table_exists(&c, "model_folder"));
        assert!(table_exists(&c, "local_model"));
    }

    #[test]
    fn phase6b_civitai_cache_table_and_round_trip() {
        let (_d, c) = tmpdb();
        let version: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, 5);
        assert!(table_exists(&c, "civitai_cache"));

        let sha = "abcdef0123456789".repeat(4);
        let info = crate::models::civitai::CivitaiInfo {
            model_id: Some(123),
            version_id: Some(456),
            model_name: Some("FoxMix".into()),
            version_name: Some("v2".into()),
            model_type: Some("Checkpoint".into()),
            base_model: Some("SDXL".into()),
            trained_words: vec!["fox".into(), "snow".into()],
            preview_url: Some("https://civitai.red/img.png".into()),
            preview_video: false,
            preview_nsfw: true,
            source_host: "civitai.red".into(),
            not_found: false,
            tried_red: true,
            queried_hash: Some(sha.clone()),
            synced_at: 999,
        };
        upsert_civitai_cache(&c, &sha, &info).unwrap();
        let map = civitai_cache(&c).unwrap();
        assert_eq!(map.get(&sha), Some(&info));
        assert_eq!(map.get(&sha[..10]), Some(&info));
    }

    #[test]
    fn model_folders_local_models_and_cascade_delete() {
        let (d, c) = tmpdb();
        let dir = d.0.join("models");
        std::fs::create_dir_all(&dir).unwrap();
        let folder = add_model_folder(&c, &dir, Some("checkpoints")).unwrap();
        assert_eq!(model_folders(&c).unwrap().len(), 1);

        let m = crate::models::LocalModel {
            id: 0,
            folder_id: folder.id,
            path: dir.join("base.safetensors"),
            filename: "base".into(),
            category: Some("checkpoints".into()),
            file_size: 1234,
            mtime: 5678,
            sha256: None,
            autov2: None,
            legacy_hash: Some("deadbeef".into()),
            preview_path: Some(dir.join("base.preview.png")),
            base_model: Some("SDXL".into()),
            tags: vec!["fox".into(), "snow".into()],
        };
        replace_folder_models(&c, folder.id, &[m]).unwrap();
        let stored = local_models(&c).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].tags, vec!["fox", "snow"]);

        let sha = "abcdef0123456789".repeat(4);
        update_local_model_sha256(&c, stored[0].id, &sha, "abcdef0123").unwrap();
        let updated = local_models(&c).unwrap();
        assert_eq!(updated[0].autov2.as_deref(), Some("abcdef0123"));

        // Removing the folder cascades local_model rows.
        remove_model_folder(&c, folder.id).unwrap();
        assert!(model_folders(&c).unwrap().is_empty());
        assert!(local_models(&c).unwrap().is_empty());
    }

    #[test]
    fn library_model_usage_aggregates_a1111_and_comfy_respecting_hide_nsfw_and_excluded() {
        use crate::nsfw::NsfwState;
        let (d, mut c) = tmpdb();
        let folder = d.0.join("media");
        let excl = folder.join("skip");
        std::fs::create_dir_all(&excl).unwrap();
        std::fs::write(folder.join("a.png"), b"x").unwrap();
        std::fs::write(folder.join("b.png"), b"x").unwrap();
        std::fs::write(excl.join("c.png"), b"x").unwrap();
        add_source(&c, &folder).unwrap();
        let src = sources(&c).unwrap().remove(0);
        sync_source(&mut c, &src).unwrap();
        let items = present_items(&c).unwrap();
        let find = |name: &str| items.iter().find(|e| e.path.ends_with(name)).unwrap();

        let ga = crate::ai_meta::Generation {
            tool: "ComfyUI".into(),
            model: Some("anime_v1".into()),
            model_hash: Some("1122334455".into()),
            nodes: vec![crate::ai_meta::ComfyNode {
                node_id: "1".into(),
                name: "LoraLoader".into(),
                properties: vec![("lora_name".into(), "detail.safetensors".into())],
            }],
            ..Default::default()
        };
        let gb = crate::ai_meta::Generation {
            tool: "A1111".into(),
            model: Some("nsfw_model".into()),
            model_hash: Some("9988776655".into()),
            ..Default::default()
        };
        let gc = crate::ai_meta::Generation {
            tool: "A1111".into(),
            model: Some("excluded_model".into()),
            ..Default::default()
        };
        set_ai_meta_if_unchanged(&c, find("a.png"), Some(&ga), false).unwrap();
        set_ai_meta_if_unchanged(&c, find("b.png"), Some(&gb), false).unwrap();
        set_ai_meta_if_unchanged(&c, find("c.png"), Some(&gc), false).unwrap();
        set_nsfw(&c, find("b.png").id, Some(NsfwState::ManualNsfw)).unwrap();

        let excl_canon = crate::media::canonical_or_original(&excl);
        let usage = library_model_usage_filtered(&c, true, &[excl_canon]).unwrap();
        assert_eq!(usage.len(), 2);
        assert!(usage.iter().any(|u| u.name.as_deref() == Some("anime_v1") && u.image_count == 1));
        assert!(usage.iter().any(|u| u.name.as_deref() == Some("detail.safetensors") && u.source == "ComfyUI"));
        assert!(!usage.iter().any(|u| u.name.as_deref() == Some("nsfw_model")));
        assert!(!usage.iter().any(|u| u.name.as_deref() == Some("excluded_model")));
    }

    /// A number SQLite gave to another file after the first one was taken out is told
    /// from the file it was.
    #[test]
    fn a_number_that_went_to_another_file_is_told() {
        let dir = TempDir::new("numbers");
        for sub in ["a", "b"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
            std::fs::write(dir.join(sub).join("1.jpg"), b"x").unwrap();
        }
        let mut conn = open(&dir.join("r.db")).unwrap();
        let add = |conn: &mut Connection, sub: &str| {
            add_source(conn, &dir.join(sub)).unwrap();
            let s = sources(conn).unwrap().pop().unwrap();
            sync_source(conn, &s).unwrap();
            present_items(conn).unwrap().remove(0)
        };
        let a = add(&mut conn, "a");
        assert!(!is_another(&conn, a.id, &a.path).unwrap());
        let source = sources(&conn).unwrap()[0].id;
        remove_source(&conn, source).unwrap();
        // As a rosier up to 0.23 does.
        give_numbers_again(&conn);
        let b = add(&mut conn, "b");
        assert_eq!(a.id, b.id);
        assert!(is_another(&conn, a.id, &a.path).unwrap());
    }

    /// A new file never gets the number of one that went. Another rosier that
    /// has the library open would give it the stars and favorites of that one.
    #[test]
    fn a_number_is_given_to_one_file_only() {
        let dir = TempDir::new("numbers-once");
        for sub in ["a", "b", "c"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
            std::fs::write(dir.join(sub).join("1.jpg"), b"x").unwrap();
        }
        let mut conn = open(&dir.join("r.db")).unwrap();
        for sub in ["a", "b"] {
            add_source(&conn, &dir.join(sub)).unwrap();
        }
        let all = sources(&conn).unwrap();
        all.iter().for_each(|s| drop(sync_source(&mut conn, s).unwrap()));
        let last = present_items(&conn).unwrap().iter().map(|e| e.id).max().unwrap();
        // Each way out and in: with its folder, over a deleted name, and one
        // file on its own.
        remove_source(&conn, all[1].id).unwrap();
        std::fs::write(dir.join("a/2.jpg"), b"x").unwrap();
        sync_source(&mut conn, &all[0]).unwrap();
        let second = present_items(&conn).unwrap().iter().map(|e| e.id).max().unwrap();
        assert!(second > last, "{second} after {last}");
        std::fs::remove_file(dir.join("a/2.jpg")).unwrap();
        sync_source(&mut conn, &all[0]).unwrap();
        std::fs::write(dir.join("a/2.jpg"), b"another").unwrap();
        assert!(add_file(&conn, &all[0].path.join("2.jpg")).unwrap());
        let third = present_items(&conn).unwrap().iter().map(|e| e.id).max().unwrap();
        assert!(third > second, "{third} after {second}");
    }

    /// The parts of a video watched in two rosiers add up to what either saw.
    #[test]
    fn the_parts_watched_elsewhere_stay() {
        let (_d, c) = tmpdb();
        c.execute_batch(
            "INSERT INTO source (id, path, added) VALUES (1, x'2f', 0);
             INSERT INTO item (id, source_id, path, kind, size, mtime) VALUES (1, 1, x'2f61', 1, 1, 1);",
        )
        .unwrap();
        set_heat(&c, 1, &[0.0, 2.0, 5.0]).unwrap();
        set_heat(&c, 1, &[1.0, 3.0, 0.0]).unwrap();
        assert_eq!(heat(&c).unwrap()[&1], [1.0, 3.0, 5.0]);
    }

    /// A change of pages saved late, for the book that was under the name before,
    /// leaves the pages of the one there now.
    #[test]
    fn a_late_change_of_pages_is_not_for_another_book() {
        let (_d, c) = tmpdb();
        c.execute_batch(
            "INSERT INTO source (id, path, added) VALUES (1, x'2f', 0);
             INSERT INTO item (id, source_id, path, kind, size, mtime) VALUES (1, 1, x'2f61', 2, 20, 2);",
        )
        .unwrap();
        let book = Path::new("/a");
        let of = |size, mtime, page| BookShift { size, mtime, skipped: [page].into(), ..Default::default() };
        let none = |s: &BookShift| BookShift { skipped: Default::default(), ..s.clone() };
        let now = of(20, 2, 4);
        change_shift(&c, book, &none(&now), &now).unwrap();
        let late = of(10, 1, 2);
        change_shift(&c, book, &none(&late), &late).unwrap();
        assert_eq!(shifts(&c).unwrap()[book], now);
    }
}
