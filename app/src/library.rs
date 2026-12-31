//! Local library database (SQLite). The grid, album pages and search are
//! filled from here, before the server is even contacted; syncing keeps it up
//! to date. All functions here block, so callers run them on a worker thread.
//!
//! Schema changes are migrations keyed by PRAGMA user_version, each in its own
//! transaction: an interrupted migration leaves the database as it was, and the
//! next start simply runs it again.

use gtk::glib;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// Inside Flatpak this is ~/.var/app/<app id>/data/vumi
pub(crate) fn data_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = tests::DIRECTORY.with(|dir| dir.borrow().clone()) {
        return dir;
    }
    glib::user_data_dir().join("vumi")
}

fn db_path() -> PathBuf {
    data_dir().join("library.db")
}

thread_local! {
    /// This thread's connection, opened at its first query and kept. Each
    /// worker thread has its own: a sync writing thousands of songs in one
    /// transaction does not hold up the reads of other threads (WAL).
    static CONNECTION: RefCell<Option<(PathBuf, Connection)>> = const { RefCell::new(None) };
}

/// The databases whose schema is up to date: checked and migrated once in
/// the life of the process, by the first connection (at startup, when the
/// local library is read).
static PREPARED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// A star changed in this session (set_starred), as written to the database.
struct StarChange {
    server: String,
    table: &'static str,
    id: String,
    value: Option<String>,
}

/// The stars changed in this session, in order: a sync puts back those that
/// changed after it began (keep_stars).
static STAR_CHANGES: Mutex<Vec<StarChange>> = Mutex::new(Vec::new());

/// Runs `f` with this thread's connection to the database.
pub(crate) fn with_connection<T>(
    f: impl FnOnce(&mut Connection) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    let path = db_path();
    CONNECTION.with(|cell| {
        let mut cell = cell.borrow_mut();
        let open = cell.as_ref().is_some_and(|(open, _)| *open == path);
        if !open {
            *cell = Some((path.clone(), connect(&path)?));
        }
        let (_, conn) = cell.as_mut().expect("the connection was just opened");
        f(conn)
    })
}

fn connect(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut conn = Connection::open(path)?;
    let mut prepared = PREPARED.lock().unwrap_or_else(PoisonError::into_inner);
    if !prepared.iter().any(|done| done == path) {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS albums (
                 server     TEXT NOT NULL,
                 position   INTEGER NOT NULL,
                 id         TEXT NOT NULL,
                 name       TEXT NOT NULL,
                 artist     TEXT,
                 year       INTEGER,
                 song_count INTEGER,
                 cover_art  TEXT,
                 PRIMARY KEY (server, id)
             );",
        )?;
        migrate(&mut conn)?;
        prepared.push(path.to_path_buf());
    }
    Ok(conn)
}

/// Brings an older database up to date, one version at a time.
fn migrate(conn: &mut Connection) -> rusqlite::Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version < 1 {
        // Version 1: when the album was added to the server ("Recently added").
        let tx = conn.transaction()?;
        tx.execute_batch(
            "ALTER TABLE albums ADD COLUMN created TEXT;
             PRAGMA user_version = 1;",
        )?;
        tx.commit()?;
    }
    if version < 2 {
        // Version 2: every song, so album pages open already filled.
        let tx = conn.transaction()?;
        tx.execute_batch(
            "CREATE TABLE songs (
                 server        TEXT NOT NULL,
                 position      INTEGER NOT NULL,
                 id            TEXT NOT NULL,
                 album_id      TEXT,
                 title         TEXT NOT NULL,
                 artist        TEXT,
                 album         TEXT,
                 track         INTEGER,
                 disc_number   INTEGER,
                 duration      INTEGER,
                 suffix        TEXT,
                 bit_rate      INTEGER,
                 bit_depth     INTEGER,
                 sampling_rate INTEGER,
                 cover_art     TEXT,
                 starred       TEXT,
                 PRIMARY KEY (server, id)
             );
             CREATE INDEX songs_by_album ON songs (server, album_id);
             PRAGMA user_version = 2;",
        )?;
        tx.commit()?;
    }
    if version < 3 {
        // Version 3: the album's star and artist id, so album pages can be
        // built from here without waiting for the server.
        let tx = conn.transaction()?;
        tx.execute_batch(
            "ALTER TABLE albums ADD COLUMN artist_id TEXT;
             ALTER TABLE albums ADD COLUMN starred TEXT;
             PRAGMA user_version = 3;",
        )?;
        tx.commit()?;
    }
    if version < 4 {
        // Version 4: full-text search (FTS5). The text is stored folded (see
        // fold), and filled in by the next sync.
        let tx = conn.transaction()?;
        tx.execute_batch(
            "CREATE VIRTUAL TABLE albums_fts USING fts5(
                 server UNINDEXED, id UNINDEXED, text,
                 tokenize = 'unicode61 remove_diacritics 2'
             );
             CREATE VIRTUAL TABLE songs_fts USING fts5(
                 server UNINDEXED, id UNINDEXED, text,
                 tokenize = 'unicode61 remove_diacritics 2'
             );
             PRAGMA user_version = 4;",
        )?;
        tx.commit()?;
    }
    if version < 5 {
        // Version 5: the artist id of every song, for "Go to Artist". Filled
        // in by the next sync, which writes all songs anew.
        let tx = conn.transaction()?;
        tx.execute_batch(
            "ALTER TABLE songs ADD COLUMN artist_id TEXT;
             PRAGMA user_version = 5;",
        )?;
        tx.commit()?;
    }
    if version < 6 {
        // Version 6: the composer of every song (classical albums). Filled in
        // by the next sync.
        let tx = conn.transaction()?;
        tx.execute_batch(
            "ALTER TABLE songs ADD COLUMN composer TEXT;
             PRAGMA user_version = 6;",
        )?;
        tx.commit()?;
    }
    if version < 7 {
        // Version 7: when each account was last synced (Preferences). A
        // table of its own: nothing that reads albums or songs sees it.
        let tx = conn.transaction()?;
        tx.execute_batch(
            "CREATE TABLE sync_state (
                 server    TEXT NOT NULL PRIMARY KEY,
                 synced_at INTEGER NOT NULL
             );
             PRAGMA user_version = 7;",
        )?;
        tx.commit()?;
    }
    if version < 8 {
        // Version 8: the end of the server's last scan, as it was at the last
        // full sync: unchanged, the library needs no full sync (last_scan).
        let tx = conn.transaction()?;
        tx.execute_batch(
            "ALTER TABLE sync_state ADD COLUMN last_scan TEXT;
             PRAGMA user_version = 8;",
        )?;
        tx.commit()?;
    }
    if version < 9 {
        // Version 9: the album's genre and record label (the album page's
        // info line, offline too). The stored scan is forgotten, so the next
        // sync is a full one and fills them in: while the server's scan is
        // unchanged, a light sync writes no albums.
        let tx = conn.transaction()?;
        tx.execute_batch(
            "ALTER TABLE albums ADD COLUMN genre TEXT;
             ALTER TABLE albums ADD COLUMN record_label TEXT;
             UPDATE sync_state SET last_scan = NULL;
             PRAGMA user_version = 9;",
        )?;
        tx.commit()?;
    }
    if version < 10 {
        // Version 10: every accent is folded in the search index, not only the
        // Polish ones (fold). The stored scan is forgotten, as in version 9:
        // the next sync writes the index anew.
        let tx = conn.transaction()?;
        tx.execute_batch(
            "UPDATE sync_state SET last_scan = NULL;
             PRAGMA user_version = 10;",
        )?;
        tx.commit()?;
    }
    if version < 11 {
        // Version 11: the play queue of each account, for the next start. A
        // table of its own, so an older Vumi can still use the database.
        let tx = conn.transaction()?;
        tx.execute_batch(
            "CREATE TABLE play_queue (
                 server   TEXT NOT NULL PRIMARY KEY,
                 song_ids TEXT NOT NULL,
                 position INTEGER NOT NULL,
                 seconds  INTEGER NOT NULL,
                 album_id TEXT
             );
             PRAGMA user_version = 11;",
        )?;
        tx.commit()?;
    }
    if version < 12 {
        // Version 12: what is downloaded (download_store.rs), with the songs as
        // they were then: a playlist is stored nowhere else, and a song may
        // leave the server. Tables of their own, as in version 11.
        let tx = conn.transaction()?;
        tx.execute_batch(
            "CREATE TABLE downloads (
                 server    TEXT NOT NULL,
                 kind      TEXT NOT NULL,
                 id        TEXT NOT NULL,
                 name      TEXT NOT NULL,
                 artist    TEXT,
                 cover_art TEXT,
                 song_ids  TEXT NOT NULL,
                 complete  INTEGER NOT NULL DEFAULT 0,
                 gone      INTEGER NOT NULL DEFAULT 0,
                 PRIMARY KEY (server, kind, id)
             );
             CREATE TABLE downloaded_songs (
                 server        TEXT NOT NULL,
                 id            TEXT NOT NULL,
                 folder        TEXT NOT NULL,
                 size          INTEGER,
                 lower         INTEGER NOT NULL,
                 album_id      TEXT,
                 title         TEXT NOT NULL,
                 artist        TEXT,
                 album         TEXT,
                 track         INTEGER,
                 disc_number   INTEGER,
                 duration      INTEGER,
                 suffix        TEXT,
                 bit_rate      INTEGER,
                 bit_depth     INTEGER,
                 sampling_rate INTEGER,
                 cover_art     TEXT,
                 starred       TEXT,
                 artist_id     TEXT,
                 composer      TEXT,
                 PRIMARY KEY (server, id)
             );
             PRAGMA user_version = 12;",
        )?;
        tx.commit()?;
    }
    if version < 13 {
        // Version 13: the genres of every song. The last scan is forgotten, as
        // in version 9: the next sync is a full one and brings them. An older
        // Vumi opens this database too: its full sync sets with_genres back to 0.
        let tx = conn.transaction()?;
        tx.execute_batch(
            "CREATE TABLE song_genres (
                 server  TEXT NOT NULL,
                 key     TEXT NOT NULL,
                 song_id TEXT NOT NULL,
                 name    TEXT NOT NULL,
                 PRIMARY KEY (server, key, song_id)
             ) WITHOUT ROWID;
             ALTER TABLE sync_state ADD COLUMN with_genres INTEGER NOT NULL DEFAULT 0;
             UPDATE sync_state SET last_scan = NULL;
             PRAGMA user_version = 13;",
        )?;
        tx.commit()?;
    }
    Ok(())
}

/// Notes that the library of `server` was synced in full just now, with the
/// end of the server's last scan as it was when the sync began
/// (scan_to_store).
pub(crate) fn mark_synced(server: &str, last_scan: Option<&str>) -> rusqlite::Result<()> {
    with_connection(|conn| {
        conn.execute(
            "INSERT OR REPLACE INTO sync_state (server, synced_at, last_scan, with_genres)
             VALUES (?1, CAST(strftime('%s', 'now') AS INTEGER), ?2, 1)",
            params![server, last_scan],
        )?;
        Ok(())
    })
}

/// The end of the server's last scan as stored with the last full sync of
/// `server` (scan_to_store), if any that brought the genres too.
pub(crate) fn last_scan(server: &str) -> rusqlite::Result<Option<String>> {
    with_connection(|conn| {
        conn.query_row(
            "SELECT last_scan FROM sync_state WHERE server = ?1 AND with_genres",
            params![server],
            |row| row.get(0),
        )
        .optional()
        .map(Option::flatten)
    })
}

/// Notes that the library of `server` was checked just now and found as it
/// was (a light sync): the time moves, the stored scan stays.
pub(crate) fn mark_checked(server: &str) -> rusqlite::Result<()> {
    with_connection(|conn| {
        conn.execute(
            "UPDATE sync_state SET synced_at = CAST(strftime('%s', 'now') AS INTEGER)
             WHERE server = ?1",
            params![server],
        )?;
        Ok(())
    })
}

/// The stars of `server` as the server has them now: every other star goes.
pub(crate) fn set_stars(server: &str, starred: &subsonic::Starred) -> rusqlite::Result<()> {
    with_connection(|conn| {
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE albums SET starred = NULL WHERE server = ?1 AND starred IS NOT NULL",
            params![server],
        )?;
        tx.execute(
            "UPDATE songs SET starred = NULL WHERE server = ?1 AND starred IS NOT NULL",
            params![server],
        )?;
        {
            let mut album =
                tx.prepare("UPDATE albums SET starred = ?1 WHERE server = ?2 AND id = ?3")?;
            for a in &starred.album {
                album.execute(params![a.starred.as_deref().unwrap_or("1"), server, a.id])?;
            }
            let mut song =
                tx.prepare("UPDATE songs SET starred = ?1 WHERE server = ?2 AND id = ?3")?;
            for s in &starred.song {
                song.execute(params![s.starred.as_deref().unwrap_or("1"), server, s.id])?;
            }
        }
        tx.commit()
    })
}

/// Whether the library is as at the last full sync: the server scans no more
/// and its last scan ended when it had ended then (`stored`). A server that
/// does not tell (no status, no last scan) is taken as changed.
pub(crate) fn library_unchanged(
    stored: Option<&str>,
    status: Option<&subsonic::ScanStatus>,
) -> bool {
    match (stored, status) {
        (Some(stored), Some(status)) => {
            !status.scanning && status.last_scan.as_deref() == Some(stored)
        }
        _ => false,
    }
}

/// What a full sync stores of the scan status read at its start: the end of
/// the last scan, but nothing while a scan runs (what the sync reads may be
/// half old, so the next start syncs everything again).
pub(crate) fn scan_to_store(status: Option<&subsonic::ScanStatus>) -> Option<String> {
    status
        .filter(|status| !status.scanning)
        .and_then(|status| status.last_scan.clone())
}

/// What the local library of one server holds.
pub(crate) struct Stats {
    pub albums: u32,
    pub songs: u32,
    /// When it was last synced (Unix time), if it ever was.
    pub synced_at: Option<i64>,
}

pub(crate) fn stats(server: &str) -> rusqlite::Result<Stats> {
    with_connection(|conn| {
        conn.query_row(
            "SELECT (SELECT COUNT(*) FROM albums WHERE server = ?1),
                    (SELECT COUNT(*) FROM songs WHERE server = ?1),
                    (SELECT synced_at FROM sync_state WHERE server = ?1)",
            params![server],
            |row| {
                Ok(Stats {
                    albums: row.get(0)?,
                    songs: row.get(1)?,
                    synced_at: row.get(2)?,
                })
            },
        )
    })
}

/// Text for searching and sorting: lower case, every accented letter as its
/// base letter ("Łódź" → "lodz", "Björk" → "bjork").
pub(crate) fn fold(text: &str) -> String {
    // Default is the canonical decomposition (NFD).
    let decomposed = glib::normalize(text.to_lowercase(), glib::NormalizeMode::Default);
    let mut folded = String::with_capacity(decomposed.len());
    for c in decomposed.chars() {
        match c {
            // The accents, which the decomposition has split off the letters.
            '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}' => {}
            // Letters of their own in Unicode, which no decomposition takes apart.
            'ł' => folded.push('l'),
            'ø' => folded.push('o'),
            'đ' | 'ð' => folded.push('d'),
            'ħ' => folded.push('h'),
            'ŧ' => folded.push('t'),
            'ı' => folded.push('i'),
            'ß' => folded.push_str("ss"),
            'æ' => folded.push_str("ae"),
            'œ' => folded.push_str("oe"),
            'þ' => folded.push_str("th"),
            c => folded.push(c),
        }
    }
    // What was split but is no accent (Korean, Japanese) goes back together.
    glib::normalize(folded, glib::NormalizeMode::DefaultCompose).into()
}

/// "chas pav" → `"chas"* "pav"*`: every word must match the start of a word.
/// Each word is quoted, so characters FTS5 treats as syntax are just text.
fn fts_query(query: &str) -> Option<String> {
    let words: Vec<String> = fold(query)
        .split_whitespace()
        .map(|word| format!("\"{}\"*", word.replace('"', "")))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// Albums of one server, in the order the server listed them.
pub(crate) fn load_albums(server: &str) -> rusqlite::Result<Vec<subsonic::Album>> {
    with_connection(|conn| {
        let mut stmt = conn.prepare_cached(
            "SELECT id, name, artist, year, song_count, cover_art, created, artist_id, starred,
                    genre, record_label
             FROM albums WHERE server = ?1 ORDER BY position",
        )?;
        let rows = stmt.query_map(params![server], |row| {
            Ok(subsonic::Album {
                id: row.get(0)?,
                name: row.get(1)?,
                artist: row.get(2)?,
                year: row.get(3)?,
                song_count: row.get(4)?,
                cover_art: row.get(5)?,
                created: row.get(6)?,
                artist_id: row.get(7)?,
                starred: row.get(8)?,
                genre: row.get(9)?,
                record_label: row.get(10)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
    })
}

/// Replaces the stored albums of one server, and their search index, in a
/// single transaction.
pub(crate) fn save_albums(server: &str, albums: &[Arc<subsonic::Album>]) -> rusqlite::Result<()> {
    with_connection(|conn| save_albums_with(conn, server, albums))
}

fn save_albums_with(
    conn: &mut Connection,
    server: &str,
    albums: &[Arc<subsonic::Album>],
) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM albums WHERE server = ?1", params![server])?;
    tx.execute("DELETE FROM albums_fts WHERE server = ?1", params![server])?;
    {
        let mut insert = tx.prepare(
            "INSERT INTO albums
                 (server, position, id, name, artist, year, song_count, cover_art, created,
                  artist_id, starred, genre, record_label)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )?;
        let mut index =
            tx.prepare("INSERT INTO albums_fts (server, id, text) VALUES (?1, ?2, ?3)")?;
        for (position, a) in albums.iter().enumerate() {
            insert.execute(params![
                server,
                position as i64,
                a.id,
                a.name,
                a.artist,
                a.year,
                a.song_count,
                a.cover_art,
                a.created,
                a.artist_id,
                a.starred,
                a.genre,
                a.record_label
            ])?;
            let text = fold(&format!("{} {}", a.name, a.artist.as_deref().unwrap_or("")));
            index.execute(params![server, a.id, text])?;
        }
    }
    tx.commit()
}

/// Replaces the stored songs of one server, and their search index, in a
/// single transaction.
pub(crate) fn save_songs(server: &str, songs: &[subsonic::Song]) -> rusqlite::Result<()> {
    with_connection(|conn| save_songs_with(conn, server, songs))
}

fn save_songs_with(
    conn: &mut Connection,
    server: &str,
    songs: &[subsonic::Song],
) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM songs WHERE server = ?1", params![server])?;
    tx.execute("DELETE FROM songs_fts WHERE server = ?1", params![server])?;
    {
        let mut insert = tx.prepare(
            "INSERT INTO songs
                 (server, position, id, album_id, title, artist, album, track,
                  disc_number, duration, suffix, bit_rate, bit_depth, sampling_rate,
                  cover_art, starred, artist_id, composer)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        )?;
        let mut index =
            tx.prepare("INSERT INTO songs_fts (server, id, text) VALUES (?1, ?2, ?3)")?;
        for (position, s) in songs.iter().enumerate() {
            insert.execute(params![
                server,
                position as i64,
                s.id,
                s.album_id,
                s.title,
                s.artist,
                s.album,
                s.track,
                s.disc_number,
                s.duration,
                s.suffix,
                s.bit_rate,
                s.bit_depth,
                s.sampling_rate,
                s.cover_art,
                s.starred,
                s.artist_id,
                s.composer
            ])?;
            let text = fold(&format!(
                "{} {} {} {}",
                s.title,
                s.artist.as_deref().unwrap_or(""),
                s.album.as_deref().unwrap_or(""),
                s.composer.as_deref().unwrap_or("")
            ));
            index.execute(params![server, s.id, text])?;
        }
    }
    tx.commit()
}

/// A song read from a row with these columns, in this order: id, title,
/// artist, track, disc_number, album, album_id, duration, suffix, bit_rate,
/// cover_art, bit_depth, sampling_rate, starred, artist_id, composer.
pub(crate) fn song_from_row(row: &rusqlite::Row) -> rusqlite::Result<subsonic::Song> {
    Ok(subsonic::Song {
        id: row.get(0)?,
        title: row.get(1)?,
        artist: row.get(2)?,
        track: row.get(3)?,
        disc_number: row.get(4)?,
        album: row.get(5)?,
        album_id: row.get(6)?,
        duration: row.get(7)?,
        suffix: row.get(8)?,
        bit_rate: row.get(9)?,
        cover_art: row.get(10)?,
        bit_depth: row.get(11)?,
        sampling_rate: row.get(12)?,
        starred: row.get(13)?,
        artist_id: row.get(14)?,
        composer: row.get(15)?,
    })
}

/// The songs of one album, disc by disc and track by track.
pub(crate) fn load_album_songs(
    server: &str,
    album_id: &str,
) -> rusqlite::Result<Vec<subsonic::Song>> {
    with_connection(|conn| {
        let mut stmt = conn.prepare_cached(ALBUM_SONGS)?;
        let rows = stmt.query_map(params![server, album_id], song_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
    })
}

/// The albums with songs by the artist `artist_id`, also those where the album
/// is someone else's (compilations): the server lists them on the artist's
/// page, and so does the page offline.
pub(crate) fn albums_with_songs_by(server: &str, artist_id: &str) -> rusqlite::Result<Vec<String>> {
    with_connection(|conn| {
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT album_id FROM songs
             WHERE server = ?1 AND artist_id = ?2 AND album_id IS NOT NULL",
        )?;
        let rows = stmt.query_map(params![server, artist_id], |row| row.get(0))?;
        rows.collect()
    })
}

/// The songs of each album of `album_ids`, in the album's order, read
/// together (the Start page asks for the albums of its tiles at once).
pub(crate) fn load_songs_by_album(
    server: &str,
    album_ids: &[String],
) -> rusqlite::Result<Vec<(String, Vec<subsonic::Song>)>> {
    with_connection(|conn| {
        let mut stmt = conn.prepare_cached(ALBUM_SONGS)?;
        album_ids
            .iter()
            .map(|album_id| {
                let songs = stmt
                    .query_map(params![server, album_id], song_from_row)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok((album_id.clone(), songs))
            })
            .collect()
    })
}

/// Up to `count` songs picked at random from the albums of `year`, each once
/// ("Play This Year").
pub(crate) fn random_songs_of_year(
    server: &str,
    year: i32,
    count: usize,
) -> rusqlite::Result<Vec<subsonic::Song>> {
    with_connection(|conn| {
        let mut stmt = conn.prepare_cached(
            "SELECT id, title, artist, track, disc_number, album, album_id, duration,
                    suffix, bit_rate, cover_art, bit_depth, sampling_rate, starred, artist_id,
                    composer
             FROM songs
             WHERE server = ?1
               AND album_id IN (SELECT id FROM albums WHERE server = ?1 AND year = ?2)
             ORDER BY random() LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![server, year, count as i64], song_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
    })
}

/// Up to `count` songs picked at random from the whole library, each once.
pub(crate) fn random_songs(server: &str, count: usize) -> rusqlite::Result<Vec<subsonic::Song>> {
    with_connection(|conn| {
        let mut stmt = conn.prepare_cached(
            "SELECT id, title, artist, track, disc_number, album, album_id, duration,
                    suffix, bit_rate, cover_art, bit_depth, sampling_rate, starred, artist_id,
                    composer
             FROM songs WHERE server = ?1 ORDER BY random() LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![server, count as i64], song_from_row)?;
        rows.collect()
    })
}

/// What tells a genre from the others: names that differ only in case are one.
pub(crate) fn genre_key(name: &str) -> String {
    name.to_lowercase()
}

/// Replaces the genres of the songs: pairs of a song's id and a genre's name.
pub(crate) fn save_genres(server: &str, genres: &[(String, String)]) -> rusqlite::Result<()> {
    with_connection(|conn| {
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM song_genres WHERE server = ?1", params![server])?;
        {
            // A song may have "Rock" and "rock": once is enough.
            let mut insert = tx.prepare(
                "INSERT OR IGNORE INTO song_genres (server, key, song_id, name)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (song_id, name) in genres {
                insert.execute(params![server, genre_key(name), song_id, name])?;
            }
        }
        tx.commit()
    })
}

/// A genre as most of its songs write it, and the albums with a song of it.
pub(crate) struct Genre {
    pub(crate) name: String,
    pub(crate) album_ids: Vec<String>,
}

pub(crate) fn genres(server: &str) -> rusqlite::Result<Vec<Genre>> {
    with_connection(|conn| {
        let mut stmt = conn.prepare_cached(
            "SELECT key, name FROM song_genres WHERE server = ?1
             GROUP BY key, name ORDER BY key, count(*) DESC, name",
        )?;
        let mut genres: Vec<(String, Genre)> = Vec::new();
        let mut rows = stmt.query(params![server])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            if genres.last().is_none_or(|(last, _)| *last != key) {
                let genre = Genre {
                    name: row.get(1)?,
                    album_ids: Vec::new(),
                };
                genres.push((key, genre));
            }
        }
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT g.key, s.album_id
             FROM song_genres g JOIN songs s ON s.server = g.server AND s.id = g.song_id
             WHERE g.server = ?1 AND s.album_id IS NOT NULL",
        )?;
        let mut rows = stmt.query(params![server])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            if let Ok(place) = genres.binary_search_by(|(other, _)| other.cmp(&key)) {
                genres[place].1.album_ids.push(row.get(1)?);
            }
        }
        Ok(genres.into_iter().map(|(_, genre)| genre).collect())
    })
}

/// The songs that have the genre `name` themselves.
pub(crate) fn genre_song_ids(server: &str, name: &str) -> rusqlite::Result<Vec<String>> {
    with_connection(|conn| {
        let mut stmt = conn.prepare_cached(
            "SELECT g.song_id
             FROM song_genres g JOIN songs s ON s.server = g.server AND s.id = g.song_id
             WHERE g.server = ?1 AND g.key = ?2",
        )?;
        let rows = stmt.query_map(params![server, genre_key(name)], |row| row.get(0))?;
        rows.collect()
    })
}

/// Songs to ask the server about (similar.rs): `first` if the library has
/// it, then others at random, `count` in all.
pub(crate) fn probe_songs(
    server: &str,
    first: Option<&str>,
    count: usize,
) -> rusqlite::Result<Vec<String>> {
    with_connection(|conn| {
        let mut ids = Vec::new();
        if let Some(first) = first {
            let mut stmt =
                conn.prepare_cached("SELECT 1 FROM songs WHERE server = ?1 AND id = ?2")?;
            if stmt.exists(params![server, first])? {
                ids.push(first.to_owned());
            }
        }
        let mut stmt = conn.prepare_cached(
            "SELECT id FROM songs WHERE server = ?1 AND id != ?2 ORDER BY random() LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![server, first.unwrap_or(""), count as i64], |row| {
            row.get::<_, String>(0)
        })?;
        for id in rows {
            ids.push(id?);
        }
        ids.truncate(count);
        Ok(ids)
    })
}

/// The play queue as it is kept for the next start; `S` is a song's id where it
/// is saved, the song where it is read.
#[derive(Debug, PartialEq)]
pub(crate) struct SavedQueue<S> {
    pub(crate) songs: Vec<S>,
    /// Which of the songs is the current one, and where in it playback is.
    pub(crate) position: usize,
    pub(crate) seconds: u32,
    /// The album the queue was started as (player::QueueOf), if it was.
    pub(crate) album_id: Option<String>,
}

/// Keeps `queue` as the one of `server`; one without songs only removes the
/// queue kept before.
pub(crate) fn save_queue(server: &str, queue: &SavedQueue<String>) -> rusqlite::Result<()> {
    with_connection(|conn| {
        if queue.songs.is_empty() {
            conn.execute("DELETE FROM play_queue WHERE server = ?1", params![server])?;
            return Ok(());
        }
        conn.execute(
            "INSERT OR REPLACE INTO play_queue (server, song_ids, position, seconds, album_id)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                server,
                queue.songs.join("\n"),
                queue.position as i64,
                queue.seconds,
                queue.album_id
            ],
        )?;
        Ok(())
    })
}

/// The queue kept for `server`, without the songs that are neither in the
/// library any more nor downloaded;
/// with the current one gone, the next one takes its place, from its start.
pub(crate) fn load_queue(server: &str) -> rusqlite::Result<Option<SavedQueue<subsonic::Song>>> {
    with_connection(|conn| {
        let saved = conn
            .query_row(
                "SELECT song_ids, position, seconds, album_id FROM play_queue WHERE server = ?1",
                params![server],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)? as usize,
                        row.get(2)?,
                        row.get(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((ids, current, mut seconds, album_id)) = saved else {
            return Ok(None);
        };
        let mut stmt = conn.prepare_cached(SONG)?;
        let mut downloaded = conn.prepare_cached(DOWNLOADED_SONG)?;
        let mut songs = Vec::new();
        let mut position = 0;
        for (index, id) in ids.split('\n').enumerate() {
            if index == current {
                position = songs.len();
            }
            let mut song = stmt
                .query_row(params![server, id], song_from_row)
                .optional()?;
            if song.is_none() {
                song = downloaded
                    .query_row(params![server, id], song_from_row)
                    .optional()?;
            }
            match song {
                Some(song) => songs.push(song),
                None if index == current => seconds = 0,
                None => {}
            }
        }
        let Some(last) = songs.len().checked_sub(1) else {
            return Ok(None);
        };
        Ok(Some(SavedQueue {
            songs,
            position: position.min(last),
            seconds,
            album_id,
        }))
    })
}

/// The songs with these ids, in this order, without those the library lacks.
pub(crate) fn load_songs(server: &str, ids: &[String]) -> rusqlite::Result<Vec<subsonic::Song>> {
    with_connection(|conn| {
        let mut stmt = conn.prepare_cached(SONG)?;
        let songs = ids.iter().map(|id| {
            stmt.query_row(params![server, id], song_from_row)
                .optional()
        });
        songs.filter_map(Result::transpose).collect()
    })
}

/// One song, if the library has it.
pub(crate) const SONG: &str =
    "SELECT id, title, artist, track, disc_number, album, album_id, duration,
                    suffix, bit_rate, cover_art, bit_depth, sampling_rate, starred, artist_id,
                    composer
             FROM songs WHERE server = ?1 AND id = ?2";

/// The same song as downloaded: it may have left the server since.
const DOWNLOADED_SONG: &str = "SELECT id, title, artist, track, disc_number, album, album_id,
        duration, suffix, bit_rate, cover_art, bit_depth, sampling_rate, starred, artist_id,
        composer
 FROM downloaded_songs WHERE server = ?1 AND id = ?2 AND size IS NOT NULL";

pub(crate) fn load_song(server: &str, id: &str) -> rusqlite::Result<Option<subsonic::Song>> {
    with_connection(|conn| {
        conn.prepare_cached(SONG)?
            .query_row(params![server, id], song_from_row)
            .optional()
    })
}

/// The songs of one album, in the album's order.
const ALBUM_SONGS: &str = "SELECT id, title, artist, track, disc_number, album, album_id, duration,
        suffix, bit_rate, cover_art, bit_depth, sampling_rate, starred, artist_id,
        composer
 FROM songs WHERE server = ?1 AND album_id = ?2
 ORDER BY COALESCE(disc_number, 1), COALESCE(track, 0), position";

/// What a read of the database off the main thread gave; why it failed goes to
/// the log.
pub(crate) fn or_log<T>(read: Result<rusqlite::Result<T>, tokio::task::JoinError>) -> Option<T> {
    match read {
        Ok(Ok(found)) => Some(found),
        Ok(Err(e)) => {
            eprintln!("Could not read the library database: {e}");
            None
        }
        Err(_) => None,
    }
}

/// What a search or the favourites found: album ids (the albums themselves
/// are in memory) and songs, in the order search() and load_starred() give.
#[derive(Default)]
pub(crate) struct SearchResults {
    pub(crate) album_ids: Vec<String>,
    pub(crate) songs: Vec<subsonic::Song>,
}

/// Searches albums and songs of one server; every word of `query` must match
/// the start of a word, ignoring case and accents ("zolw" finds "Żółw").
/// First the songs that start with the searched text, then the best matches.
pub(crate) fn search(server: &str, query: &str, limit: usize) -> rusqlite::Result<SearchResults> {
    let Some(fts) = fts_query(query) else {
        return Ok(SearchResults::default());
    };
    with_connection(|conn| search_with(conn, server, &fts, &fold(query.trim()), limit))
}

fn search_with(
    conn: &Connection,
    server: &str,
    fts: &str,
    start: &str,
    limit: usize,
) -> rusqlite::Result<SearchResults> {
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM albums_fts
         WHERE albums_fts MATCH ?2 AND server = ?1
         ORDER BY instr(text, ?4) = 1 DESC, rank LIMIT ?3",
    )?;
    let album_ids = stmt
        .query_map(params![server, fts, limit as i64, start], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;

    let mut stmt = conn.prepare_cached(
        "SELECT s.id, s.title, s.artist, s.track, s.disc_number, s.album, s.album_id,
                s.duration, s.suffix, s.bit_rate, s.cover_art, s.bit_depth,
                s.sampling_rate, s.starred, s.artist_id, s.composer
         FROM songs_fts f JOIN songs s ON s.server = f.server AND s.id = f.id
         WHERE songs_fts MATCH ?2 AND f.server = ?1
         ORDER BY instr(f.text, ?4) = 1 DESC, f.rank LIMIT ?3",
    )?;
    let songs = stmt
        .query_map(params![server, fts, limit as i64, start], song_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    Ok(SearchResults { album_ids, songs })
}

/// Starred albums and songs of one server, most recently starred first.
pub(crate) fn load_starred(server: &str) -> rusqlite::Result<SearchResults> {
    with_connection(|conn| load_starred_with(conn, server))
}

fn load_starred_with(conn: &Connection, server: &str) -> rusqlite::Result<SearchResults> {
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM albums WHERE server = ?1 AND starred IS NOT NULL
         ORDER BY starred DESC",
    )?;
    let album_ids = stmt
        .query_map(params![server], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;

    let mut stmt = conn.prepare_cached(
        "SELECT id, title, artist, track, disc_number, album, album_id, duration,
                suffix, bit_rate, cover_art, bit_depth, sampling_rate, starred, artist_id,
                composer
         FROM songs WHERE server = ?1 AND starred IS NOT NULL
         ORDER BY starred DESC",
    )?;
    let songs = stmt
        .query_map(params![server], song_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    Ok(SearchResults { album_ids, songs })
}

/// Records a star, or its removal, locally right away, once the server has
/// confirmed it; the next sync brings the server's own record.
pub(crate) fn set_starred(
    server: &str,
    album: bool,
    id: &str,
    starred: bool,
) -> rusqlite::Result<()> {
    let table = if album { "albums" } else { "songs" };
    // The server keeps the date of the star; here any non-null value marks it.
    let value: Option<String> = starred.then(|| {
        glib::DateTime::now_utc()
            .ok()
            .and_then(|now| now.format_iso8601().ok())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "1".to_string())
    });
    // Noted before it is written: keep_stars reads the notes with the database
    // locked, so it either has this one or this write comes after its own.
    STAR_CHANGES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(StarChange {
            server: server.to_owned(),
            table,
            id: id.to_owned(),
            value: value.clone(),
        });
    with_connection(|conn| write_star(conn, table, server, id, value.as_deref()))
}

fn write_star(
    conn: &Connection,
    table: &str,
    server: &str,
    id: &str,
    value: Option<&str>,
) -> rusqlite::Result<()> {
    conn.execute(
        &format!("UPDATE {table} SET starred = ?1 WHERE server = ?2 AND id = ?3"),
        params![value, server, id],
    )?;
    Ok(())
}

/// How many stars changed in this session; a sync takes it when it begins
/// (keep_stars).
pub(crate) fn star_changes() -> usize {
    STAR_CHANGES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .len()
}

/// After a sync that began at `since` (star_changes) has stored what it read:
/// the stars changed meanwhile come back, as the server may have been read
/// before them.
pub(crate) fn keep_stars(server: &str, since: usize) -> rusqlite::Result<()> {
    with_connection(|conn| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changes = STAR_CHANGES.lock().unwrap_or_else(PoisonError::into_inner);
        for change in changes[since..].iter().filter(|c| c.server == server) {
            write_star(
                &tx,
                change.table,
                server,
                &change.id,
                change.value.as_deref(),
            )?;
        }
        tx.commit()
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    thread_local! {
        /// Where the test running on this thread keeps its data (data_dir).
        pub(super) static DIRECTORY: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    /// A database file of this test alone, in a directory removed afterwards.
    pub(crate) struct Temporary(pub(crate) PathBuf);

    impl Temporary {
        pub(crate) fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("vumi-library-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("no temporary directory");
            DIRECTORY.with(|own| own.replace(Some(dir.clone())));
            Self(dir)
        }
    }

    impl Drop for Temporary {
        fn drop(&mut self) {
            DIRECTORY.with(|own| own.replace(None));
            CONNECTION.with(|cell| cell.replace(None));
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const SERVER: &str = "user@http://server";

    pub(crate) fn album(id: &str, name: &str, artist: &str, year: i32) -> Arc<subsonic::Album> {
        Arc::new(subsonic::Album {
            id: id.into(),
            name: name.into(),
            artist: Some(artist.into()),
            year: Some(year),
            song_count: None,
            created: None,
            artist_id: None,
            starred: None,
            cover_art: None,
            genre: None,
            record_label: None,
        })
    }

    pub(crate) fn song(
        id: &str,
        title: &str,
        album_id: &str,
        disc: u32,
        track: u32,
    ) -> subsonic::Song {
        subsonic::Song {
            id: id.into(),
            title: title.into(),
            artist: Some("Artist".into()),
            track: Some(track),
            disc_number: Some(disc),
            album: Some(album_id.to_uppercase()),
            album_id: Some(album_id.into()),
            duration: Some(100),
            ..Default::default()
        }
    }

    fn ids(songs: &[subsonic::Song]) -> Vec<&str> {
        songs.iter().map(|song| song.id.as_str()).collect()
    }

    #[test]
    fn a_version_0_database_is_brought_up_to_date_and_keeps_its_albums() {
        let temporary = Temporary::new("migrations");
        // The first schema: albums only, no user_version.
        let old = Connection::open(temporary.0.join("library.db")).unwrap();
        old.execute_batch(
            "CREATE TABLE albums (
                 server TEXT NOT NULL, position INTEGER NOT NULL, id TEXT NOT NULL,
                 name TEXT NOT NULL, artist TEXT, year INTEGER, song_count INTEGER,
                 cover_art TEXT, PRIMARY KEY (server, id)
             );
             INSERT INTO albums VALUES ('user@http://server', 0, 'a', 'Żółw', 'Artist', 1999, 3, 'c');",
        )
        .unwrap();
        drop(old);

        let albums = load_albums(SERVER).unwrap();
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].name, "Żółw");
        assert_eq!(albums[0].year, Some(1999));
        assert_eq!(albums[0].created, None);
        with_connection(|conn| {
            let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
            assert_eq!(version, 13);
            let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
            assert_eq!(mode, "wal");
            Ok(())
        })
        .unwrap();
        // Every later table is there and works.
        save_songs(SERVER, &[song("s", "Song", "a", 1, 1)]).unwrap();
        mark_synced(SERVER, Some("2026-10-31T21:26:55Z")).unwrap();
        let stats = stats(SERVER).unwrap();
        assert_eq!((stats.albums, stats.songs), (1, 1));
        assert!(stats.synced_at.is_some());
    }

    #[test]
    fn version_9_adds_the_genre_and_the_label_and_the_next_sync_is_a_full_one() {
        let temporary = Temporary::new("genre");
        // A version 8 database, synced in full before.
        let old = Connection::open(temporary.0.join("library.db")).unwrap();
        old.execute_batch(
            "CREATE TABLE albums (
                 server TEXT NOT NULL, position INTEGER NOT NULL, id TEXT NOT NULL,
                 name TEXT NOT NULL, artist TEXT, year INTEGER, song_count INTEGER,
                 cover_art TEXT, created TEXT, artist_id TEXT, starred TEXT,
                 PRIMARY KEY (server, id)
             );
             CREATE TABLE sync_state (
                 server TEXT NOT NULL PRIMARY KEY, synced_at INTEGER NOT NULL, last_scan TEXT
             );
             INSERT INTO albums (server, position, id, name)
                 VALUES ('user@http://server', 0, 'a', 'A');
             INSERT INTO sync_state VALUES ('user@http://server', 1, '2026-10-31T21:26:55Z');
             PRAGMA user_version = 8;",
        )
        .unwrap();
        drop(old);

        // The stored scan is gone: the server's scan no longer matches it, so
        // the next sync writes every album, with its genre and label.
        assert_eq!(last_scan(SERVER).unwrap(), None);
        let status = subsonic::ScanStatus {
            scanning: false,
            last_scan: Some("2026-10-31T21:26:55Z".into()),
        };
        let stored = last_scan(SERVER).unwrap();
        assert!(!library_unchanged(stored.as_deref(), Some(&status)));
        let albums = load_albums(SERVER).unwrap();
        assert_eq!(albums[0].genre, None);
        assert_eq!(albums[0].record_label, None);
    }

    fn queue(songs: &[&str], position: usize, seconds: u32) -> SavedQueue<String> {
        SavedQueue {
            songs: songs.iter().map(|id| id.to_string()).collect(),
            position,
            seconds,
            album_id: None,
        }
    }

    /// A song with every field the library keeps, no two of them alike.
    pub(crate) fn whole_song(id: &str, album_id: &str) -> subsonic::Song {
        subsonic::Song {
            id: id.into(),
            title: "Title".into(),
            artist: Some("Artist".into()),
            track: Some(1),
            disc_number: Some(2),
            album: Some("Album".into()),
            album_id: Some(album_id.into()),
            artist_id: Some("artist-id".into()),
            duration: Some(3),
            suffix: Some("flac".into()),
            bit_rate: Some(4),
            cover_art: Some("cover".into()),
            bit_depth: Some(5),
            sampling_rate: Some(6),
            starred: Some("2026-10-31T21:26:55Z".into()),
            composer: Some("Composer".into()),
        }
    }

    #[test]
    fn every_field_comes_back_as_it_was_saved() {
        let _temporary = Temporary::new("fields");
        let album = subsonic::Album {
            song_count: Some(7),
            created: Some("2026-10-30T10:00:00Z".into()),
            artist_id: Some("artist-id".into()),
            starred: Some("2026-10-31T21:26:55Z".into()),
            cover_art: Some("cover".into()),
            genre: Some("Genre".into()),
            record_label: Some("Label".into()),
            ..(*album("al", "Album", "Artist", 2001)).clone()
        };
        save_albums(SERVER, &[Arc::new(album.clone())]).unwrap();
        assert!(load_albums(SERVER).unwrap() == [album]);

        let song = whole_song("s", "al");
        save_songs(SERVER, std::slice::from_ref(&song)).unwrap();
        for (found, by) in [
            (load_album_songs(SERVER, "al").unwrap(), "album"),
            (load_songs(SERVER, &["s".into()]).unwrap(), "id"),
            (search(SERVER, "title", 10).unwrap().songs, "search"),
            (load_starred(SERVER).unwrap().songs, "star"),
        ] {
            assert!(found == [song.clone()], "by its {by}");
        }
    }

    #[test]
    fn a_kept_queue_comes_back_without_the_songs_that_are_gone() {
        let _temporary = Temporary::new("queue");
        let songs = ["a", "b", "c"].map(|id| song(id, id, "x", 1, 1));
        save_songs(SERVER, &songs).unwrap();
        let load = || {
            let found = load_queue(SERVER).unwrap()?;
            let songs = found.songs.iter().map(|song| song.id.clone()).collect();
            Some((songs, found.position, found.seconds))
        };
        let is = |songs: &[&str], position, seconds| {
            let songs: Vec<String> = songs.iter().map(|id| id.to_string()).collect();
            Some((songs, position, seconds))
        };
        assert_eq!(load(), None);
        // The order is the queue's, and a song may be there twice.
        save_queue(SERVER, &queue(&["c", "a", "c"], 2, 40)).unwrap();
        assert_eq!(load(), is(&["c", "a", "c"], 2, 40));
        let of_album = SavedQueue {
            album_id: Some("x".into()),
            ..queue(&["a"], 0, 0)
        };
        save_queue(SERVER, &of_album).unwrap();
        let found = load_queue(SERVER).unwrap().unwrap();
        assert_eq!(found.album_id.as_deref(), Some("x"));
        save_queue(SERVER, &queue(&["gone", "a", "b"], 2, 40)).unwrap();
        assert_eq!(load(), is(&["a", "b"], 1, 40));
        // The current song is gone: the next one, or the last, from its start.
        save_queue(SERVER, &queue(&["a", "gone", "b"], 1, 40)).unwrap();
        assert_eq!(load(), is(&["a", "b"], 1, 0));
        save_queue(SERVER, &queue(&["a", "b", "gone"], 2, 40)).unwrap();
        assert_eq!(load(), is(&["a", "b"], 1, 0));
        save_queue(SERVER, &queue(&["gone"], 0, 40)).unwrap();
        assert_eq!(load(), None);
        // Every account has its own; one without songs goes.
        save_queue(SERVER, &queue(&["a"], 0, 1)).unwrap();
        save_queue("other@http://server", &queue(&[], 0, 0)).unwrap();
        assert_eq!(load(), is(&["a"], 0, 1));
        save_queue(SERVER, &queue(&[], 0, 0)).unwrap();
        assert_eq!(load(), None);
    }

    #[test]
    fn the_genre_and_the_label_are_stored_with_the_album() {
        let _temporary = Temporary::new("label");
        let mut stored = (*album("a", "A", "X", 1965)).clone();
        stored.genre = Some("Rock".into());
        stored.record_label = Some("UMC (Universal Music Catalogue)".into());
        save_albums(SERVER, &[Arc::new(stored)]).unwrap();
        let albums = load_albums(SERVER).unwrap();
        assert_eq!(albums[0].genre.as_deref(), Some("Rock"));
        assert_eq!(
            albums[0].record_label.as_deref(),
            Some("UMC (Universal Music Catalogue)")
        );
    }

    #[test]
    fn albums_and_songs_come_back_in_their_order() {
        let _temporary = Temporary::new("order");
        save_albums(
            SERVER,
            &[album("b", "B", "X", 2000), album("a", "A", "X", 2000)],
        )
        .unwrap();
        let names: Vec<_> = load_albums(SERVER)
            .unwrap()
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(names, ["B", "A"]);
        save_songs(
            SERVER,
            &[
                song("2-1", "Two one", "a", 2, 1),
                song("1-2", "One two", "a", 1, 2),
                song("1-1", "One one", "a", 1, 1),
                song("b-1", "Other", "b", 1, 1),
            ],
        )
        .unwrap();
        assert_eq!(
            ids(&load_album_songs(SERVER, "a").unwrap()),
            ["1-1", "1-2", "2-1"]
        );
        // Saving again replaces, it does not add.
        save_songs(SERVER, &[song("1-1", "One one", "a", 1, 1)]).unwrap();
        assert_eq!(ids(&load_album_songs(SERVER, "a").unwrap()), ["1-1"]);
        assert!(
            load_album_songs("other@http://server", "a")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn songs_by_album_come_album_after_album() {
        let _temporary = Temporary::new("grouped");
        save_songs(
            SERVER,
            &[
                song("a2", "A two", "a", 1, 2),
                song("b1", "B one", "b", 1, 1),
                song("a1", "A one", "a", 1, 1),
            ],
        )
        .unwrap();
        let wanted = ["b".to_string(), "none".to_string(), "a".to_string()];
        let found = load_songs_by_album(SERVER, &wanted).unwrap();
        let found: Vec<(&str, Vec<&str>)> = found
            .iter()
            .map(|(album, songs)| (album.as_str(), ids(songs)))
            .collect();
        assert_eq!(
            found,
            [("b", vec!["b1"]), ("none", vec![]), ("a", vec!["a1", "a2"])]
        );
    }

    #[test]
    fn songs_to_probe_start_with_the_one_asked_for_when_the_library_has_it() {
        let _temporary = Temporary::new("probe");
        save_songs(
            SERVER,
            &[
                song("s1", "One", "a", 1, 1),
                song("s2", "Two", "a", 1, 2),
                song("s3", "Three", "a", 1, 3),
            ],
        )
        .unwrap();
        let found = probe_songs(SERVER, Some("s2"), 3).unwrap();
        assert_eq!(found[0], "s2");
        assert_eq!(found.len(), 3);
        let mut sorted = found.clone();
        sorted.sort();
        assert_eq!(sorted, ["s1", "s2", "s3"]);
        // A song the library does not have is left out.
        let found = probe_songs(SERVER, Some("gone"), 2).unwrap();
        assert!(found.iter().all(|id| id != "gone"));
        assert_eq!(found.len(), 2);
        assert_eq!(probe_songs("another server", None, 3).unwrap().len(), 0);
    }

    #[test]
    fn an_artists_albums_include_those_with_only_a_song_of_theirs() {
        let _temporary = Temporary::new("artist-songs");
        let by = |id: &str, album: &str, artist: Option<&str>| subsonic::Song {
            artist_id: artist.map(Into::into),
            ..song(id, id, album, 1, 1)
        };
        save_songs(
            SERVER,
            &[
                by("a1", "own", Some("x")),
                by("a2", "own", Some("x")),
                by("c1", "compilation", Some("y")),
                by("c2", "compilation", Some("x")),
                by("o1", "other", Some("y")),
                by("n1", "unknown", None),
            ],
        )
        .unwrap();
        let mut found = albums_with_songs_by(SERVER, "x").unwrap();
        found.sort();
        assert_eq!(found, ["compilation", "own"]);
        assert!(albums_with_songs_by(SERVER, "nobody").unwrap().is_empty());
        assert!(
            albums_with_songs_by("other@server", "x")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn random_songs_of_a_year_are_different_and_of_that_year_only() {
        let _temporary = Temporary::new("year");
        save_albums(
            SERVER,
            &[album("a", "A", "X", 1965), album("b", "B", "X", 1966)],
        )
        .unwrap();
        let mut songs: Vec<_> = (0..30)
            .map(|n| song(&format!("a{n}"), "S", "a", 1, n))
            .collect();
        songs.extend((0..30).map(|n| song(&format!("b{n}"), "S", "b", 1, n)));
        save_songs(SERVER, &songs).unwrap();

        let picked = random_songs_of_year(SERVER, 1965, 20).unwrap();
        assert_eq!(picked.len(), 20);
        assert!(
            picked
                .iter()
                .all(|song| song.album_id.as_deref() == Some("a"))
        );
        let unique: std::collections::HashSet<_> = picked.iter().map(|s| &s.id).collect();
        assert_eq!(unique.len(), 20);
        // Fewer songs than asked for: all of them.
        assert_eq!(random_songs_of_year(SERVER, 1966, 50).unwrap().len(), 30);
        assert!(random_songs_of_year(SERVER, 1967, 50).unwrap().is_empty());
    }

    #[test]
    fn random_songs_are_different_and_of_this_account_only() {
        let _temporary = Temporary::new("random");
        let songs = |prefix: &str| -> Vec<_> {
            (0..80)
                .map(|n| song(&format!("{prefix}{n}"), "S", "a", 1, n))
                .collect()
        };
        save_songs(SERVER, &songs("a")).unwrap();
        save_songs("other@http://server", &songs("b")).unwrap();
        let picked = random_songs(SERVER, 50).unwrap();
        let unique: std::collections::HashSet<_> = picked.iter().map(|s| &s.id).collect();
        assert_eq!(unique.len(), 50);
        assert!(picked.iter().all(|song| song.id.starts_with('a')));
        // Not the same ones, nor the same order, each time.
        assert_ne!(ids(&picked), ids(&random_songs(SERVER, 50).unwrap()));
        assert_eq!(random_songs(SERVER, 100).unwrap().len(), 80);
        assert!(random_songs("nobody", 50).unwrap().is_empty());
    }

    fn genres_of(server: &str) -> Vec<(String, Vec<String>)> {
        let genres = genres(server).unwrap().into_iter();
        genres
            .map(|mut genre| {
                genre.album_ids.sort();
                (genre.name, genre.album_ids)
            })
            .collect()
    }

    fn pairs(genres: &[(&str, &str)]) -> Vec<(String, String)> {
        let genres = genres.iter();
        genres
            .map(|(id, name)| (id.to_string(), name.to_string()))
            .collect()
    }

    #[test]
    fn a_genre_has_the_songs_that_have_it_themselves_and_their_albums() {
        let _temporary = Temporary::new("genres");
        save_songs(
            SERVER,
            &[
                song("a1", "One", "a", 1, 1),
                song("a2", "Two", "a", 1, 2),
                song("b1", "Three", "b", 1, 1),
                song("c1", "Four", "c", 1, 1),
            ],
        )
        .unwrap();
        // "a" is of two genres; "rock" is "Rock", as most songs write it; the
        // accents stay. The song "gone" is not in the library.
        let stored = pairs(&[
            ("a1", "Rock"),
            ("a1", "rock"),
            ("a2", "Jazz"),
            ("b1", "Rock"),
            ("c1", "ROCK"),
            ("c1", "Éthio-jazz"),
            ("gone", "Jazz"),
        ]);
        save_genres(SERVER, &stored).unwrap();
        save_genres("other@http://server", &pairs(&[("a1", "Pop")])).unwrap();
        let is = |name: &str, albums: &[&str]| {
            let albums = albums.iter().map(|id| id.to_string()).collect();
            (name.to_string(), albums)
        };
        assert_eq!(
            genres_of(SERVER),
            [
                is("Jazz", &["a"]),
                is("Rock", &["a", "b", "c"]),
                is("Éthio-jazz", &["c"])
            ]
        );
        assert_eq!(genre_song_ids(SERVER, "Jazz").unwrap(), ["a2"]);
        let mut rock = genre_song_ids(SERVER, "rocK").unwrap();
        rock.sort();
        assert_eq!(rock, ["a1", "b1", "c1"]);
        assert_eq!(
            ids(&load_songs(SERVER, &["c1", "gone", "a1"].map(String::from)).unwrap()),
            ["c1", "a1"]
        );
        // Saving again replaces.
        save_genres(SERVER, &pairs(&[("b1", "Soul")])).unwrap();
        assert_eq!(genres_of(SERVER), [is("Soul", &["b"])]);
    }

    #[test]
    fn version_13_asks_for_one_full_sync_that_brings_the_genres() {
        let _temporary = Temporary::new("genres-sync");
        save_songs(SERVER, &[song("a1", "One", "a", 1, 1)]).unwrap();
        mark_synced(SERVER, Some("2026-10-31T21:26:55Z")).unwrap();
        with_connection(|conn| {
            conn.execute_batch(
                "DROP TABLE song_genres;
                 ALTER TABLE sync_state DROP COLUMN with_genres;
                 PRAGMA user_version = 12;",
            )?;
            migrate(conn)
        })
        .unwrap();
        // The library is all there; until that sync has ended, every start asks again.
        assert_eq!(ids(&load_album_songs(SERVER, "a").unwrap()), ["a1"]);
        assert!(genres_of(SERVER).is_empty());
        assert_eq!(last_scan(SERVER).unwrap(), None);
        save_genres(SERVER, &pairs(&[("a1", "Rock")])).unwrap();
        assert_eq!(last_scan(SERVER).unwrap(), None);
        mark_synced(SERVER, Some("2026-10-31T21:26:55Z")).unwrap();
        with_connection(migrate).unwrap();
        assert!(last_scan(SERVER).unwrap().is_some());
        assert_eq!(genres_of(SERVER).len(), 1);
    }

    #[test]
    fn search_ignores_every_accent() {
        let _temporary = Temporary::new("accents");
        save_albums(
            SERVER,
            &[
                album("bjork", "Debut", "Björk", 1993),
                album("lodz", "Łódź", "Ørsted", 2000),
                album("lemonade", "Lemonade", "Beyoncé", 2016),
            ],
        )
        .unwrap();
        save_songs(SERVER, &[song("s", "Señorita Ærø Straße", "bjork", 1, 1)]).unwrap();
        for (query, found) in [
            ("bjork", "bjork"),
            ("björk", "bjork"),
            ("lodz", "lodz"),
            ("orsted", "lodz"),
            ("beyonce", "lemonade"),
            ("BEYONCÉ", "lemonade"),
        ] {
            let albums = search(SERVER, query, 10).unwrap().album_ids;
            assert_eq!(albums, [found], "{query}");
        }
        for query in ["senorita", "aero", "strasse", "straße"] {
            let songs = search(SERVER, query, 10).unwrap().songs;
            assert_eq!(ids(&songs), ["s"], "{query}");
        }
    }

    #[test]
    fn what_starts_with_the_searched_text_comes_first() {
        let _temporary = Temporary::new("starts");
        save_albums(
            SERVER,
            &[
                album("artist", "X", "Élan", 2000),
                album("inside", "My Elan", "Y", 2000),
                album(
                    "start",
                    "Élan Vital and Many Other Words of a Long Title",
                    "Z",
                    2000,
                ),
            ],
        )
        .unwrap();
        let mut songs = vec![song("inside", "Your Elan", "a", 1, 1)];
        songs.push(song(
            "start",
            "Élan Vital and Many Other Words of a Long Title",
            "a",
            1,
            2,
        ));
        save_songs(SERVER, &songs).unwrap();
        for query in ["elan", "élan", " Elan "] {
            let found = search(SERVER, query, 10).unwrap();
            assert_eq!(found.album_ids[0], "start", "{query}");
            assert_eq!(found.album_ids.len(), 3, "{query}");
            assert_eq!(ids(&found.songs), ["start", "inside"], "{query}");
        }
        // The first ones are also the ones kept when there are too many.
        assert_eq!(search(SERVER, "elan", 1).unwrap().album_ids, ["start"]);
    }

    #[test]
    fn search_folds_polish_letters_and_matches_the_start_of_words() {
        let _temporary = Temporary::new("search");
        save_albums(
            SERVER,
            &[
                album("z", "Żółw", "Łukasz", 2000),
                album("o", "Other", "Nobody", 2000),
            ],
        )
        .unwrap();
        save_songs(SERVER, &[song("s", "Chasing Pavements", "o", 1, 1)]).unwrap();
        assert_eq!(search(SERVER, "zolw", 10).unwrap().album_ids, ["z"]);
        assert_eq!(search(SERVER, "luka", 10).unwrap().album_ids, ["z"]);
        assert_eq!(ids(&search(SERVER, "chas pav", 10).unwrap().songs), ["s"]);
        assert!(
            search(SERVER, "pavements chasing x", 10)
                .unwrap()
                .songs
                .is_empty()
        );
        assert!(search(SERVER, "  ", 10).unwrap().album_ids.is_empty());
        // Quotes are text, not query syntax.
        assert!(search(SERVER, "\"", 10).unwrap().album_ids.is_empty());
    }

    #[test]
    fn stars_are_set_locally_and_read_newest_first() {
        let _temporary = Temporary::new("stars");
        save_albums(
            SERVER,
            &[album("a", "A", "X", 2000), album("b", "B", "X", 2000)],
        )
        .unwrap();
        let mut older = song("s1", "Older", "a", 1, 1);
        older.starred = Some("2020-01-01T00:00:00Z".into());
        let mut newer = song("s2", "Newer", "a", 1, 2);
        newer.starred = Some("2024-01-01T00:00:00Z".into());
        save_songs(SERVER, &[older, newer, song("s3", "Not", "a", 1, 3)]).unwrap();
        assert_eq!(ids(&load_starred(SERVER).unwrap().songs), ["s2", "s1"]);

        set_starred(SERVER, true, "b", true).unwrap();
        set_starred(SERVER, false, "s2", false).unwrap();
        let starred = load_starred(SERVER).unwrap();
        assert_eq!(starred.album_ids, ["b"]);
        assert_eq!(ids(&starred.songs), ["s1"]);
    }

    #[test]
    fn a_full_sync_by_an_older_vumi_leaves_the_genres_to_read() {
        let _temporary = Temporary::new("older-sync");
        mark_synced(SERVER, Some("now")).unwrap();
        assert_eq!(last_scan(SERVER).unwrap().as_deref(), Some("now"));
        // As 0.7.1 does after its full sync, without the genres.
        with_connection(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO sync_state (server, synced_at, last_scan)
                 VALUES (?1, 1, 'later')",
                params![SERVER],
            )
        })
        .unwrap();
        assert_eq!(last_scan(SERVER).unwrap(), None);
        mark_synced(SERVER, Some("later")).unwrap();
        assert_eq!(last_scan(SERVER).unwrap().as_deref(), Some("later"));
    }

    #[test]
    fn a_full_sync_keeps_the_last_scan_and_a_check_moves_only_the_time() {
        let _temporary = Temporary::new("scan");
        assert_eq!(last_scan(SERVER).unwrap(), None);
        mark_synced(SERVER, Some("2026-10-31T21:26:55Z")).unwrap();
        assert_eq!(
            last_scan(SERVER).unwrap().as_deref(),
            Some("2026-10-31T21:26:55Z")
        );
        // Back an hour, so the check shows it moved the time.
        with_connection(|conn| {
            conn.execute("UPDATE sync_state SET synced_at = synced_at - 3600", [])?;
            Ok(())
        })
        .unwrap();
        let before = stats(SERVER).unwrap().synced_at.unwrap();
        mark_checked(SERVER).unwrap();
        assert!(stats(SERVER).unwrap().synced_at.unwrap() >= before + 3600);
        assert_eq!(
            last_scan(SERVER).unwrap().as_deref(),
            Some("2026-10-31T21:26:55Z")
        );
        // A full sync during a scan stores none.
        mark_synced(SERVER, None).unwrap();
        assert_eq!(last_scan(SERVER).unwrap(), None);
    }

    #[test]
    fn stars_from_the_server_replace_the_local_ones() {
        let _temporary = Temporary::new("set-stars");
        let mut starred_album = (*album("a", "A", "X", 2000)).clone();
        starred_album.starred = Some("2020-01-01T00:00:00Z".into());
        save_albums(
            SERVER,
            &[Arc::new(starred_album), album("b", "B", "X", 2000)],
        )
        .unwrap();
        let mut old = song("s1", "Old", "a", 1, 1);
        old.starred = Some("2020-01-01T00:00:00Z".into());
        save_songs(
            SERVER,
            &[
                old,
                song("s2", "New", "a", 1, 2),
                song("s3", "Not", "a", 1, 3),
            ],
        )
        .unwrap();

        // Another account in the same database, with the same ids starred.
        const OTHER: &str = "other@http://server";
        let mut other_album = (*album("a", "A", "X", 2000)).clone();
        other_album.starred = Some("2021-01-01T00:00:00Z".into());
        save_albums(OTHER, &[Arc::new(other_album)]).unwrap();
        let mut other_song = song("s1", "Old", "a", 1, 1);
        other_song.starred = Some("2021-01-01T00:00:00Z".into());
        save_songs(OTHER, &[other_song]).unwrap();

        let mut b = (*album("b", "B", "X", 2000)).clone();
        b.starred = Some("2026-02-01T00:00:00Z".into());
        let mut s2 = song("s2", "New", "a", 1, 2);
        s2.starred = Some("2026-03-01T00:00:00Z".into());
        let starred = subsonic::Starred {
            album: vec![b],
            song: vec![s2],
        };
        set_stars(SERVER, &starred).unwrap();

        let found = load_starred(SERVER).unwrap();
        assert_eq!(found.album_ids, ["b"]);
        assert_eq!(ids(&found.songs), ["s2"]);
        assert_eq!(
            found.songs[0].starred.as_deref(),
            Some("2026-03-01T00:00:00Z")
        );
        // Another account's stars stay.
        let other = load_starred(OTHER).unwrap();
        assert_eq!(other.album_ids, ["a"]);
        assert_eq!(ids(&other.songs), ["s1"]);
    }

    #[test]
    fn stars_changed_while_a_sync_runs_outlast_what_it_read_before_them() {
        let _temporary = Temporary::new("stars-in-sync");
        // The stars changed in this session are shared by all tests: an
        // account of its own.
        const ACCOUNT: &str = "stars-in-sync@http://server";
        let starred = || Some("2020-01-01T00:00:00Z".to_string());
        let mut b = (*album("b", "B", "X", 2000)).clone();
        b.starred = starred();
        let albums = [album("a", "A", "X", 2000), Arc::new(b.clone())];
        let mut s2 = song("s2", "Unstarred in the sync", "a", 1, 2);
        s2.starred = starred();
        let mut s4 = song("s4", "Unstarred elsewhere", "a", 1, 4);
        s4.starred = starred();
        let s1 = song("s1", "Starred in the sync", "a", 1, 1);
        let mut songs = [s1, s2.clone(), song("s3", "Not", "a", 1, 3), s4];
        save_albums(ACCOUNT, &albums).unwrap();
        save_songs(ACCOUNT, &songs).unwrap();
        // Starred before the sync, unstarred by another client since.
        set_starred(ACCOUNT, false, "s3", true).unwrap();

        // The sync has read the server; then the stars change here.
        let since = star_changes();
        songs[3].starred = None;
        set_starred(ACCOUNT, true, "a", true).unwrap();
        set_starred(ACCOUNT, true, "b", false).unwrap();
        set_starred(ACCOUNT, false, "s1", true).unwrap();
        set_starred(ACCOUNT, false, "s2", false).unwrap();
        let check = |sync: &str| {
            let found = load_starred(ACCOUNT).unwrap();
            assert_eq!(found.album_ids, ["a"], "albums after {sync}");
            assert_eq!(ids(&found.songs), ["s1"], "songs after {sync}");
        };

        save_albums(ACCOUNT, &albums).unwrap();
        save_songs(ACCOUNT, &songs).unwrap();
        keep_stars(ACCOUNT, since).unwrap();
        check("a full sync");

        let read = subsonic::Starred {
            album: vec![b],
            song: vec![s2],
        };
        set_stars(ACCOUNT, &read).unwrap();
        keep_stars(ACCOUNT, since).unwrap();
        check("a light sync");
    }

    #[test]
    fn the_library_counts_as_unchanged_only_after_the_same_finished_scan() {
        let status = |scanning: bool, last: Option<&str>| subsonic::ScanStatus {
            scanning,
            last_scan: last.map(Into::into),
        };
        let done = status(false, Some("2026-10-31T21:26:55Z"));
        assert!(library_unchanged(Some("2026-10-31T21:26:55Z"), Some(&done)));
        // A newer scan, a scan running, nothing stored, nothing told.
        assert!(!library_unchanged(
            Some("2026-10-30T10:00:00Z"),
            Some(&done)
        ));
        assert!(!library_unchanged(
            Some("2026-10-31T21:26:55Z"),
            Some(&status(true, Some("2026-10-31T21:26:55Z")))
        ));
        assert!(!library_unchanged(None, Some(&done)));
        assert!(!library_unchanged(Some("x"), Some(&status(false, None))));
        assert!(!library_unchanged(Some("x"), None));
        // What a full sync stores.
        assert_eq!(
            scan_to_store(Some(&done)).as_deref(),
            Some("2026-10-31T21:26:55Z")
        );
        assert_eq!(scan_to_store(Some(&status(true, Some("x")))), None);
        assert_eq!(scan_to_store(None), None);
    }

    #[test]
    fn folding_and_queries() {
        assert_eq!(fold("Łódź ĄĆĘŃÓŚŹŻ"), "lodz acenoszz");
        assert_eq!(fold("Björk Beyoncé Đorđe Åsa"), "bjork beyonce dorde asa");
        // Not accents: the letters stay whole.
        assert_eq!(fold("ガラス 한국"), "ガラス 한국");
        assert_eq!(
            fts_query("chas  pav").as_deref(),
            Some("\"chas\"* \"pav\"*")
        );
        assert_eq!(fts_query("a\"b").as_deref(), Some("\"ab\"*"));
        assert_eq!(fts_query("   "), None);
    }
}
