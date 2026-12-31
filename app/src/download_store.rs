//! The downloaded music on disk: the files, and what the database says of
//! them. Everything here blocks, so callers run it on a worker thread.
//!
//! A song is on disk once, however many albums and playlists it belongs to. The
//! database always knows of a file first: a song gets its row, then a file
//! ending in PART, then its own name, and only then its size, which means "all
//! here". So the app can end at any moment: a row without a size is a song still
//! to come, whatever is on disk under its name.
//!
//! A file is deleted only by the name its row gives, in the folder of its
//! account, and only if it is a plain file. Nothing deletes a folder.

use rusqlite::{OptionalExtension, Transaction, params};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::library::{SONG, song_from_row, with_connection};

/// The end of the name of a file that is not whole yet.
const PART: &str = ".part";

/// Held while the files and the rows change together.
static DISK: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    DISK.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    Album,
    Playlist,
    Favorites,
    Songs,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Album => "album",
            Kind::Playlist => "playlist",
            Kind::Favorites => "favorites",
            Kind::Songs => "songs",
        }
    }

    fn named(name: &str) -> Option<Self> {
        [Kind::Album, Kind::Playlist, Kind::Favorites, Kind::Songs]
            .into_iter()
            .find(|kind| kind.name() == name)
    }
}

/// What is downloaded as one: an album or a playlist by its id, the Favorites
/// or the songs downloaded one by one (no id).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Key {
    pub(crate) kind: Kind,
    pub(crate) id: String,
}

impl Key {
    pub(crate) fn new(kind: Kind, id: &str) -> Self {
        Self {
            kind,
            id: id.to_owned(),
        }
    }
}

/// One download, with its songs in order.
#[derive(Clone)]
pub(crate) struct Wanted {
    pub(crate) key: Key,
    pub(crate) name: String,
    pub(crate) artist: Option<String>,
    pub(crate) cover_art: Option<String>,
    pub(crate) songs: Vec<subsonic::Song>,
}

#[derive(Clone)]
pub(crate) struct Entry {
    pub(crate) key: Key,
    pub(crate) name: String,
    pub(crate) artist: Option<String>,
    pub(crate) cover_art: Option<String>,
    pub(crate) song_ids: Vec<String>,
    /// Every song has been here: what is missing now came later.
    pub(crate) complete: bool,
    /// The server no longer has the album or the playlist.
    pub(crate) gone: bool,
}

pub(crate) struct Saved {
    pub(crate) song: subsonic::Song,
    /// The size of the file; None: not here yet.
    pub(crate) size: Option<u64>,
    pub(crate) lower: bool,
    /// The server no longer has the song.
    pub(crate) only_here: bool,
    folder: String,
}

/// What an account has downloaded, or is to.
#[derive(Default)]
pub(crate) struct Contents {
    /// In the order they were asked for.
    pub(crate) entries: Vec<Entry>,
    pub(crate) songs: HashMap<String, Saved>,
}

impl Contents {
    /// The file of a song that is here.
    pub(crate) fn file(&self, song_id: &str) -> Option<PathBuf> {
        let saved = self.songs.get(song_id).filter(|s| s.size.is_some())?;
        Some(root().join(&saved.folder).join(file_name(song_id)))
    }

    /// The songs downloaded one by one, the newest first.
    pub(crate) fn single_songs(&self) -> Vec<subsonic::Song> {
        let entries = self.entries.iter();
        entries
            .filter(|entry| entry.key.kind == Kind::Songs)
            .flat_map(|entry| &entry.song_ids)
            .filter_map(|id| Some(self.songs.get(id)?.song.clone()))
            .collect()
    }

    /// Whether the file of a song is there, as long as it was when it came.
    pub(crate) fn is_whole(&self, song_id: &str) -> bool {
        let saved = self.songs.get(song_id);
        saved.is_some_and(|saved| {
            saved
                .size
                .is_some_and(|size| is_whole(&saved.folder, song_id, size))
        })
    }
}

/// Inside Flatpak this is ~/.var/app/<app id>/data/vumi/downloads
fn root() -> PathBuf {
    crate::library::data_dir().join("downloads")
}

/// A song's file name: no id from a server can make it anything but a name.
fn file_name(song_id: &str) -> String {
    format!("{:x}", md5::compute(song_id))
}

/// Where the folder `name` of an account is to be.
fn folder_path(name: &str) -> io::Result<PathBuf> {
    if name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(root().join(name))
    } else {
        Err(io::Error::other("not a folder of downloads"))
    }
}

/// The folder `name` of an account, if it is one: not a link to another place.
fn folder(name: &str) -> io::Result<PathBuf> {
    let path = folder_path(name)?;
    if fs::symlink_metadata(&path)?.is_dir() {
        Ok(path)
    } else {
        Err(io::Error::other("the folder of downloads is not a folder"))
    }
}

fn is_whole(folder_name: &str, song_id: &str, size: u64) -> bool {
    folder(folder_name)
        .and_then(|dir| fs::symlink_metadata(dir.join(file_name(song_id))))
        .is_ok_and(|file| file.is_file() && file.len() == size)
}

/// Deletes `path` if it is a plain file; anything else is not ours.
fn delete(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(found) if found.is_file() => fs::remove_file(path),
        Ok(_) => {
            eprintln!("Left alone, not a file: {}", path.display());
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Deletes the file of a song, whole or not.
fn delete_song(folder_name: &str, song_id: &str) -> io::Result<()> {
    let dir = match folder(folder_name) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let name = file_name(song_id);
    delete(&dir.join(format!("{name}{PART}")))?;
    delete(&dir.join(name))
}

fn in_database<T>(f: impl FnOnce(&Transaction) -> rusqlite::Result<T>) -> io::Result<T> {
    with_connection(|conn| {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let result = f(&tx)?;
        tx.commit()?;
        Ok(result)
    })
    .map_err(io::Error::other)
}

fn ids(text: &str) -> Vec<String> {
    text.split('\n')
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(crate) fn load(server: &str) -> io::Result<Contents> {
    in_database(|tx| {
        let mut stmt = tx.prepare(
            "SELECT kind, id, name, artist, cover_art, song_ids, complete, gone
             FROM downloads WHERE server = ?1 ORDER BY rowid",
        )?;
        let entries = stmt
            .query_map(params![server], |row| {
                let Some(kind) = Kind::named(&row.get::<_, String>(0)?) else {
                    return Ok(None);
                };
                Ok(Some(Entry {
                    key: Key {
                        kind,
                        id: row.get(1)?,
                    },
                    name: row.get(2)?,
                    artist: row.get(3)?,
                    cover_art: row.get(4)?,
                    song_ids: ids(&row.get::<_, String>(5)?),
                    complete: row.get(6)?,
                    gone: row.get(7)?,
                }))
            })?
            .filter_map(Result::transpose)
            .collect::<rusqlite::Result<_>>()?;
        let mut stmt = tx.prepare(
            "SELECT id, title, artist, track, disc_number, album, album_id, duration, suffix,
                    bit_rate, cover_art, bit_depth, sampling_rate, starred, artist_id, composer,
                    size, lower, folder, NOT EXISTS
                        (SELECT 1 FROM songs s WHERE s.server = d.server AND s.id = d.id)
             FROM downloaded_songs d WHERE server = ?1",
        )?;
        let mut songs = stmt
            .query_map(params![server], |row| {
                let song = song_from_row(row)?;
                Ok((
                    song.id.clone(),
                    Saved {
                        song,
                        size: row.get::<_, Option<i64>>(16)?.map(|size| size as u64),
                        lower: row.get(17)?,
                        folder: row.get(18)?,
                        only_here: row.get(19)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<HashMap<_, _>>>()?;
        // As the library has them now; those gone from it stay as they were.
        let mut stmt = tx.prepare(SONG)?;
        for (id, saved) in &mut songs {
            let now = stmt.query_row(params![server, id], song_from_row);
            if let Some(now) = now.optional()? {
                saved.song = now;
            }
        }
        Ok(Contents { entries, songs })
    })
}

pub(crate) struct Total {
    pub(crate) size: u64,
    /// A server no longer has some of it.
    pub(crate) only_here: bool,
}

/// What all accounts have here; a file two of them share counts once.
pub(crate) fn total() -> rusqlite::Result<Total> {
    with_connection(|conn| {
        conn.query_row(
            "SELECT IFNULL(SUM(size), 0), IFNULL(MAX(only_here), 0) FROM
                 (SELECT MAX(size) AS size, MAX(NOT EXISTS
                      (SELECT 1 FROM songs s WHERE s.server = d.server AND s.id = d.id)) AS only_here
                  FROM downloaded_songs d WHERE size IS NOT NULL GROUP BY folder, id)",
            [],
            |row| {
                Ok(Total {
                    size: row.get::<_, i64>(0)? as u64,
                    only_here: row.get(1)?,
                })
            },
        )
    })
}

/// At the start: finishes what the last run left undone, and a song whose file
/// is not there, or not as long as it was, is to come again.
pub(crate) fn check(server: &str) -> io::Result<()> {
    let _alone = alone();
    delete_unused()?;
    let rows: Vec<(String, String, u64)> = in_database(|tx| {
        let mut stmt = tx.prepare(
            "SELECT id, folder, size FROM downloaded_songs
             WHERE server = ?1 AND size IS NOT NULL",
        )?;
        stmt.query_map(params![server], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? as u64))
        })?
        .collect()
    })?;
    for (id, folder_name, size) in rows {
        if !is_whole(&folder_name, &id, size) {
            forget_file(server, &id)?;
        }
    }
    Ok(())
}

/// The file of a song turned out missing or broken: it is to come again.
pub(crate) fn forget_file(server: &str, song_id: &str) -> io::Result<()> {
    in_database(|tx| {
        tx.execute(
            "UPDATE downloaded_songs SET size = NULL WHERE server = ?1 AND id = ?2",
            params![server, song_id],
        )
    })?;
    Ok(())
}

/// Adds `wanted`, or gives a download the songs it has on the server now. Of the
/// songs it no longer has there, those the server still has go; those gone from
/// the server altogether stay with it, at the end. `lower`: whether a song not
/// here yet is to come in lower quality.
pub(crate) fn put(
    server: &str,
    wanted: &Wanted,
    lower: impl Fn(&subsonic::Song) -> bool,
) -> io::Result<()> {
    let _alone = alone();
    in_database(|tx| {
        let old = song_ids_of(tx, server, &wanted.key)?;
        let mut song_ids: Vec<String> = wanted.songs.iter().map(|s| s.id.clone()).collect();
        let now: HashSet<String> = song_ids.iter().cloned().collect();
        for id in old {
            let only_here = "SELECT 1 FROM downloaded_songs d
                 WHERE d.server = ?1 AND d.id = ?2 AND d.size IS NOT NULL AND NOT EXISTS
                     (SELECT 1 FROM songs s WHERE s.server = d.server AND s.id = d.id)";
            if !now.contains(&id) && tx.prepare_cached(only_here)?.exists(params![server, id])? {
                song_ids.push(id);
            }
        }
        tx.execute(
            "INSERT INTO downloads (server, kind, id, name, artist, cover_art, song_ids)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT DO UPDATE SET name = excluded.name, artist = excluded.artist,
                 cover_art = excluded.cover_art, song_ids = excluded.song_ids, gone = 0",
            params![
                server,
                wanted.key.kind.name(),
                wanted.key.id,
                wanted.name,
                wanted.artist,
                wanted.cover_art,
                song_ids.join("\n")
            ],
        )?;
        // One folder an account, also after its address has changed (move_account).
        let folder: Option<String> = tx
            .query_row(
                "SELECT folder FROM downloaded_songs WHERE server = ?1 LIMIT 1",
                params![server],
                |row| row.get(0),
            )
            .optional()?;
        let folder = folder.unwrap_or_else(|| format!("{:x}", md5::compute(server)));
        let mut insert = tx.prepare(
            "INSERT OR IGNORE INTO downloaded_songs
                 (server, id, folder, lower, album_id, title, artist, album, track, disc_number,
                  duration, suffix, bit_rate, bit_depth, sampling_rate, cover_art, starred,
                  artist_id, composer)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                     ?18, ?19)",
        )?;
        for s in &wanted.songs {
            insert.execute(params![
                server,
                s.id,
                folder,
                lower(s),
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
        }
        note_complete(tx, server)
    })?;
    delete_unused()
}

/// The songs of the download `key`; none: there is no such download.
fn song_ids_of(tx: &Transaction, server: &str, key: &Key) -> rusqlite::Result<Vec<String>> {
    let found: Option<String> = tx
        .query_row(
            "SELECT song_ids FROM downloads WHERE server = ?1 AND kind = ?2 AND id = ?3",
            params![server, key.kind.name(), key.id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(ids(&found.unwrap_or_default()))
}

fn set_song_ids(
    tx: &Transaction,
    server: &str,
    key: &Key,
    song_ids: &[String],
) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE downloads SET song_ids = ?4 WHERE server = ?1 AND kind = ?2 AND id = ?3",
        params![server, key.kind.name(), key.id, song_ids.join("\n")],
    )?;
    Ok(())
}

/// Marks the downloads that have every song now.
fn note_complete(tx: &Transaction, server: &str) -> rusqlite::Result<()> {
    let mut open =
        tx.prepare("SELECT rowid, song_ids FROM downloads WHERE server = ?1 AND complete = 0")?;
    let open: Vec<(i64, String)> = open
        .query_map(params![server], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut here = tx.prepare(
        "SELECT 1 FROM downloaded_songs WHERE server = ?1 AND id = ?2 AND size IS NOT NULL",
    )?;
    'open: for (row, song_ids) in open {
        for id in ids(&song_ids) {
            if !here.exists(params![server, id])? {
                continue 'open;
            }
        }
        tx.execute("UPDATE downloads SET complete = 1 WHERE rowid = ?1", [row])?;
    }
    Ok(())
}

pub(crate) fn remove(server: &str, key: &Key) -> io::Result<()> {
    let _alone = alone();
    in_database(|tx| {
        tx.execute(
            "DELETE FROM downloads WHERE server = ?1 AND kind = ?2 AND id = ?3",
            params![server, key.kind.name(), key.id],
        )
    })?;
    delete_unused()
}

/// Takes a song out of those downloaded one by one.
pub(crate) fn remove_song(server: &str, song_id: &str) -> io::Result<()> {
    let _alone = alone();
    let key = Key::new(Kind::Songs, "");
    in_database(|tx| {
        let mut song_ids = song_ids_of(tx, server, &key)?;
        song_ids.retain(|id| id != song_id);
        set_song_ids(tx, server, &key, &song_ids)?;
        tx.execute(
            "DELETE FROM downloads WHERE server = ?1 AND kind = ?2 AND song_ids = ''",
            params![server, key.kind.name()],
        )?;
        note_complete(tx, server)
    })?;
    delete_unused()
}

/// Removes the downloads of `server` (None: of every account).
pub(crate) fn remove_all(server: Option<&str>) -> io::Result<()> {
    let _alone = alone();
    in_database(|tx| {
        tx.execute(
            "DELETE FROM downloads WHERE ?1 IS NULL OR server = ?1",
            params![server],
        )
    })?;
    delete_unused()
}

/// The server no longer has the album or the playlist.
pub(crate) fn set_gone(server: &str, key: &Key) -> io::Result<()> {
    in_database(|tx| {
        tx.execute(
            "UPDATE downloads SET gone = 1 WHERE server = ?1 AND kind = ?2 AND id = ?3",
            params![server, key.kind.name(), key.id],
        )
    })?;
    Ok(())
}

/// The account `old` has a new address: its downloads go with it, their files
/// stay where they are. What the account has under the new one already stays
/// as it is there; the songs downloaded one by one come together.
pub(crate) fn move_account(old: &str, new: &str) -> io::Result<()> {
    let _alone = alone();
    in_database(|tx| {
        let songs = Key::new(Kind::Songs, "");
        let mut song_ids = song_ids_of(tx, new, &songs)?;
        for id in song_ids_of(tx, old, &songs)? {
            if !song_ids.contains(&id) {
                song_ids.push(id);
            }
        }
        for table in ["downloads", "downloaded_songs"] {
            tx.execute(
                &format!("UPDATE OR IGNORE {table} SET server = ?2 WHERE server = ?1"),
                params![old, new],
            )?;
        }
        set_song_ids(tx, new, &songs, &song_ids)?;
        tx.execute("DELETE FROM downloads WHERE server = ?1", params![old])
    })?;
    delete_unused()
}

/// Deletes the songs no download has any more, of every account: the file
/// first, then its row. Two accounts may share a file (move_account): it goes
/// with the last of them. One whose file cannot be deleted keeps its row, for the
/// next time.
fn delete_unused() -> io::Result<()> {
    type Song = (String, String, String);
    let (kept, unused): (Vec<Song>, Vec<Song>) = in_database(|tx| {
        let mut stmt = tx.prepare("SELECT server, song_ids FROM downloads")?;
        let mut used: HashSet<(String, String)> = HashSet::new();
        for row in stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))? {
            let (server, song_ids): (String, String) = row?;
            used.extend(ids(&song_ids).into_iter().map(|id| (server.clone(), id)));
        }
        let mut stmt = tx.prepare("SELECT server, id, folder FROM downloaded_songs")?;
        let songs = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        let songs: Vec<Song> = songs.collect::<rusqlite::Result<_>>()?;
        Ok(songs
            .into_iter()
            .partition(|(server, id, _)| used.contains(&(server.clone(), id.clone()))))
    })?;
    let kept: HashSet<_> = kept.into_iter().map(|(_, id, dir)| (id, dir)).collect();
    let mut deleted = Vec::new();
    for (server, id, folder_name) in unused {
        let file = (id, folder_name);
        let gone = if kept.contains(&file) {
            Ok(())
        } else {
            delete_song(&file.1, &file.0)
        };
        let (id, _) = file;
        match gone {
            Ok(()) => deleted.push((server, id)),
            Err(e) => eprintln!("Could not delete a downloaded song: {e}"),
        }
    }
    if deleted.is_empty() {
        return Ok(());
    }
    in_database(|tx| {
        let mut stmt = tx.prepare("DELETE FROM downloaded_songs WHERE server = ?1 AND id = ?2")?;
        for (server, id) in &deleted {
            stmt.execute(params![server, id])?;
        }
        Ok(())
    })
}

/// A song on its way to the disk (begin).
pub(crate) struct Part {
    pub(crate) file: File,
    pub(crate) path: PathBuf,
}

/// The empty file a song comes into. None: it is not wanted any more, or here
/// already.
pub(crate) fn begin(server: &str, song_id: &str) -> io::Result<Option<Part>> {
    let _alone = alone();
    let Some(folder_name) = awaited(server, song_id)? else {
        return Ok(None);
    };
    fs::create_dir_all(folder_path(&folder_name)?)?;
    let path = folder(&folder_name)?.join(format!("{}{PART}", file_name(song_id)));
    delete(&path)?;
    let file = File::create_new(&path)?;
    Ok(Some(Part { file, path }))
}

impl Part {
    /// Whether `path` is still this file: a download stopped a moment ago may
    /// have begun again.
    fn is_there(&self) -> bool {
        let there = fs::symlink_metadata(&self.path);
        let Ok((there, own)) = there.and_then(|there| Ok((there, self.file.metadata()?))) else {
            return false;
        };
        (there.dev(), there.ino()) == (own.dev(), own.ino())
    }
}

/// Stopped, broken off or finished: no part is left.
impl Drop for Part {
    fn drop(&mut self) {
        let _alone = alone();
        if self.is_there()
            && let Err(e) = delete(&self.path)
        {
            eprintln!("Could not delete a part of a song: {e}");
        }
    }
}

/// The folder of a song that is still to come.
fn awaited(server: &str, song_id: &str) -> io::Result<Option<String>> {
    in_database(|tx| {
        tx.query_row(
            "SELECT folder FROM downloaded_songs WHERE server = ?1 AND id = ?2 AND size IS NULL",
            params![server, song_id],
            |row| row.get(0),
        )
        .optional()
    })
}

/// All of the song is in `part`: it gets its name and its size.
pub(crate) fn finish(server: &str, song_id: &str, part: &Part, lower: bool) -> io::Result<()> {
    // On the disk before the name says it is whole.
    part.file.sync_all()?;
    let size = part.file.metadata()?.len();
    let _alone = alone();
    let Some(folder_name) = awaited(server, song_id)?.filter(|_| part.is_there()) else {
        return Ok(());
    };
    let dir = folder(&folder_name)?;
    fs::rename(&part.path, dir.join(file_name(song_id)))?;
    File::open(&dir)?.sync_all()?;
    in_database(|tx| {
        tx.execute(
            "UPDATE downloaded_songs SET size = ?3, lower = ?4 WHERE server = ?1 AND id = ?2",
            params![server, song_id, size as i64, lower],
        )?;
        note_complete(tx, server)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::save_songs;
    use crate::library::tests::{Temporary, song};
    use std::io::Write;
    use std::os::unix::fs::symlink;

    const SERVER: &str = "anna@http://server";

    fn wanted(kind: Kind, id: &str, songs: &[&str]) -> Wanted {
        Wanted {
            key: Key::new(kind, id),
            name: id.into(),
            artist: None,
            cover_art: None,
            songs: songs.iter().map(|id| song(id, id, "x", 1, 1)).collect(),
        }
    }

    fn add(kind: Kind, id: &str, songs: &[&str]) {
        put(SERVER, &wanted(kind, id, songs), |_| false).unwrap();
    }

    /// The song comes, whole.
    fn fetch(id: &str) {
        let mut part = begin(SERVER, id).unwrap().expect("not awaited");
        part.file.write_all(id.as_bytes()).unwrap();
        finish(SERVER, id, &part, false).unwrap();
    }

    fn here(id: &str) -> bool {
        load(SERVER).unwrap().file(id).is_some_and(|f| f.exists())
    }

    /// Every file under the downloads, and every one the database knows of.
    fn assert_files_match_the_database() {
        let mut found = Vec::new();
        for dir in fs::read_dir(root()).into_iter().flatten() {
            for file in fs::read_dir(dir.unwrap().path()).unwrap() {
                found.push(file.unwrap().path());
            }
        }
        let contents = load(SERVER).unwrap();
        let mut known: Vec<PathBuf> = contents
            .songs
            .keys()
            .filter_map(|id| contents.file(id))
            .collect();
        found.sort();
        known.sort();
        assert_eq!(found, known);
    }

    #[test]
    fn a_song_in_two_downloads_is_one_file_and_goes_with_the_last() {
        let _temporary = Temporary::new("shared-song");
        add(Kind::Album, "a", &["1", "2"]);
        add(Kind::Playlist, "p", &["2", "3"]);
        for id in ["1", "2", "3"] {
            fetch(id);
        }
        assert!(begin(SERVER, "2").unwrap().is_none(), "2 came twice");
        remove(SERVER, &Key::new(Kind::Album, "a")).unwrap();
        assert!(!here("1") && here("2") && here("3"));
        assert_files_match_the_database();
        remove(SERVER, &Key::new(Kind::Playlist, "p")).unwrap();
        assert_files_match_the_database();
        assert!(load(SERVER).unwrap().songs.is_empty());
    }

    #[test]
    fn a_downloaded_song_is_as_the_library_has_it_now() {
        let _temporary = Temporary::new("song-now");
        add(Kind::Album, "a", &["1"]);
        fetch("1");
        let shown = || {
            let song = load(SERVER).unwrap().songs["1"].song.clone();
            (song.title, song.starred.is_some())
        };
        let now = subsonic::Song {
            starred: Some("2026-01-01".into()),
            ..song("1", "New title", "x", 1, 1)
        };
        save_songs(SERVER, &[now]).unwrap();
        assert_eq!(shown(), ("New title".into(), true));
        // Gone from the server: as it was downloaded.
        save_songs(SERVER, &[]).unwrap();
        assert_eq!(shown(), ("1".into(), false));
        assert!(here("1"));
    }

    #[test]
    fn a_single_song_leaves_what_an_album_still_needs() {
        let _temporary = Temporary::new("single");
        add(Kind::Songs, "", &["3", "1"]);
        add(Kind::Album, "a", &["1", "2"]);
        for id in ["1", "2", "3"] {
            fetch(id);
        }
        remove_song(SERVER, "1").unwrap();
        assert!(here("1"), "the album has it too");
        remove(SERVER, &Key::new(Kind::Album, "a")).unwrap();
        assert!(!here("1") && !here("2") && here("3"));
        // The other way round: the album goes first.
        add(Kind::Album, "b", &["3", "4"]);
        remove(SERVER, &Key::new(Kind::Album, "b")).unwrap();
        assert!(here("3"), "it was downloaded by itself too");
        assert_files_match_the_database();
        remove_song(SERVER, "3").unwrap();
        assert!(load(SERVER).unwrap().entries.is_empty(), "nothing is left");
        assert_files_match_the_database();
    }

    #[test]
    fn single_songs_of_both_addresses_come_together() {
        let _temporary = Temporary::new("single-moved");
        let old = "anna@http://old";
        put(old, &wanted(Kind::Songs, "", &["1", "2"]), |_| false).unwrap();
        for id in ["1", "2"] {
            let mut part = begin(old, id).unwrap().unwrap();
            part.file.write_all(b"whole").unwrap();
            finish(old, id, &part, false).unwrap();
        }
        add(Kind::Songs, "", &["3"]);
        fetch("3");
        move_account(old, SERVER).unwrap();
        assert_eq!(load(SERVER).unwrap().entries[0].song_ids, ["3", "1", "2"]);
        assert!(here("1") && here("2") && here("3"));
        assert_files_match_the_database();
    }

    /// The app may be killed between any two steps; the next start (check) and
    /// the next try go on from what is there.
    #[test]
    fn killed_at_any_step_no_part_counts_as_a_song_and_no_file_is_unknown() {
        for step in 0..4 {
            for removed in [false, true] {
                let _temporary = Temporary::new(&format!("killed-{step}-{removed}"));
                add(Kind::Album, "a", &["1"]);
                if step >= 1 {
                    let mut part = begin(SERVER, "1").unwrap().unwrap();
                    if step >= 2 {
                        part.file.write_all(b"hal").unwrap();
                    }
                    if step >= 3 {
                        // Named, but the size never reached the database.
                        fs::rename(&part.path, part.path.with_extension("")).unwrap();
                    }
                    std::mem::forget(part);
                }
                check(SERVER).unwrap();
                assert!(!here("1"), "step {step}: a part is a song");
                if removed {
                    remove(SERVER, &Key::new(Kind::Album, "a")).unwrap();
                } else {
                    fetch("1");
                    assert!(here("1"), "step {step}: not fetched again");
                }
                assert_files_match_the_database();
            }
        }
    }

    /// Stopped by hand and begun again before the first try has ended.
    #[test]
    fn a_stopped_song_leaves_no_part_and_spares_the_next_try() {
        let _temporary = Temporary::new("stopped");
        add(Kind::Album, "a", &["1"]);
        let old = begin(SERVER, "1").unwrap().unwrap();
        let mut new = begin(SERVER, "1").unwrap().unwrap();
        finish(SERVER, "1", &old, false).unwrap();
        drop(old);
        assert!(!here("1"), "the empty part of the next try is a song");
        new.file.write_all(b"whole").unwrap();
        finish(SERVER, "1", &new, false).unwrap();
        drop(new);
        assert_files_match_the_database();
        assert!(here("1"));
        forget_file(SERVER, "1").unwrap();
        fs::remove_file(root().join(folder_of("1")).join(file_name("1"))).unwrap();
        drop(begin(SERVER, "1").unwrap());
        assert_files_match_the_database();
    }

    fn folder_of(id: &str) -> String {
        load(SERVER).unwrap().songs[id].folder.clone()
    }

    /// Killed after the download left the database, before its files went.
    #[test]
    fn a_removal_cut_short_is_finished_at_the_next_start() {
        let _temporary = Temporary::new("removal");
        add(Kind::Album, "a", &["1"]);
        fetch("1");
        in_database(|tx| tx.execute("DELETE FROM downloads", [])).unwrap();
        check(SERVER).unwrap();
        assert_files_match_the_database();
        assert!(load(SERVER).unwrap().songs.is_empty());
    }

    #[test]
    fn a_file_cut_or_missing_comes_again() {
        let _temporary = Temporary::new("cut");
        add(Kind::Album, "a", &["1", "2", "3"]);
        for id in ["1", "2", "3"] {
            fetch(id);
        }
        let contents = load(SERVER).unwrap();
        fs::write(contents.file("1").unwrap(), b"").unwrap();
        fs::remove_file(contents.file("2").unwrap()).unwrap();
        check(SERVER).unwrap();
        assert!(!here("1") && !here("2") && here("3"));
        fetch("1");
        fetch("2");
        assert_files_match_the_database();
    }

    /// Ids are the server's: they never become a path.
    #[test]
    fn strange_ids_stay_in_the_folder() {
        let temporary = Temporary::new("strange-ids");
        let outside = temporary.0.join("outside");
        fs::write(&outside, b"mine").unwrap();
        let long = "x".repeat(5000);
        let strange = [
            "../../outside",
            "/etc/passwd",
            ".",
            "..",
            "a/b",
            "ż ó\0",
            &long,
        ];
        add(Kind::Album, "../..", &strange);
        for id in strange {
            fetch(id);
            assert!(here(id), "{id:?} is not here");
        }
        assert_files_match_the_database();
        remove(SERVER, &Key::new(Kind::Album, "../..")).unwrap();
        assert_files_match_the_database();
        assert_eq!(fs::read(&outside).unwrap(), b"mine");
        assert!(temporary.0.join("library.db").exists());
    }

    /// A folder name in the database that Vumi did not write leads nowhere.
    #[test]
    fn a_changed_folder_in_the_database_leads_nowhere() {
        let temporary = Temporary::new("folder");
        let outside = temporary.0.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join(file_name("1")), b"mine").unwrap();
        add(Kind::Album, "a", &["1"]);
        for name in ["../outside", outside.to_str().unwrap(), "", "."] {
            in_database(|tx| tx.execute("UPDATE downloaded_songs SET folder = ?1", [name]))
                .unwrap();
            assert!(begin(SERVER, "1").is_err(), "{name:?}: a file was made");
            remove(SERVER, &Key::new(Kind::Album, "a")).unwrap();
            assert_eq!(fs::read(outside.join(file_name("1"))).unwrap(), b"mine");
            add(Kind::Album, "a", &["1"]);
        }
    }

    #[test]
    fn links_are_neither_followed_nor_deleted() {
        let temporary = Temporary::new("links");
        let outside = temporary.0.join("outside");
        fs::write(&outside, b"mine").unwrap();
        add(Kind::Album, "a", &["1", "2"]);
        fetch("1");
        let dir = load(SERVER).unwrap().file("1").unwrap();
        let dir = dir.parent().unwrap().to_owned();
        // In place of a song that is here, and of one on its way.
        let song = dir.join(file_name("1"));
        let part = dir.join(format!("{}{PART}", file_name("2")));
        fs::remove_file(&song).unwrap();
        symlink(&outside, &song).unwrap();
        symlink(&outside, &part).unwrap();
        check(SERVER).unwrap();
        assert!(!here("1"), "a link is a song");
        assert!(begin(SERVER, "2").is_err(), "written through a link");
        remove(SERVER, &Key::new(Kind::Album, "a")).unwrap();
        assert_eq!(fs::read(&outside).unwrap(), b"mine");
        assert!(song.is_symlink() && part.is_symlink());
    }

    #[test]
    fn a_folder_that_is_a_link_is_left_alone() {
        let temporary = Temporary::new("linked-folder");
        add(Kind::Album, "a", &["1"]);
        fetch("1");
        let song = load(SERVER).unwrap().file("1").unwrap();
        let dir = song.parent().unwrap();
        let elsewhere = temporary.0.join("elsewhere");
        fs::rename(dir, &elsewhere).unwrap();
        symlink(&elsewhere, dir).unwrap();
        remove(SERVER, &Key::new(Kind::Album, "a")).unwrap();
        assert!(elsewhere.join(file_name("1")).exists());
    }

    /// Someone else's files among the downloads are not Vumi's to delete.
    #[test]
    fn removing_everything_deletes_only_known_files_of_this_account() {
        let _temporary = Temporary::new("remove-all");
        let other = "bob@http://server";
        put(other, &wanted(Kind::Album, "a", &["1"]), |_| false).unwrap();
        let mut part = begin(other, "1").unwrap().unwrap();
        part.file.write_all(b"1").unwrap();
        finish(other, "1", &part, false).unwrap();
        add(Kind::Album, "a", &["1", "2"]);
        fetch("1");
        fetch("2");
        let song = load(SERVER).unwrap().file("1").unwrap();
        let stranger = song.with_file_name("notes.txt");
        fs::write(&stranger, b"mine").unwrap();
        assert_eq!(total().unwrap().size, 3);
        remove_all(Some(SERVER)).unwrap();
        assert!(!song.exists() && stranger.exists());
        let others = load(other).unwrap().file("1").unwrap();
        assert!(others.exists());
        assert_eq!(total().unwrap().size, 1);

        // Remove All takes what waits for another account too.
        let stranger_there = others.with_file_name("notes.txt");
        fs::write(&stranger_there, b"mine").unwrap();
        remove_all(None).unwrap();
        assert!(!others.exists() && stranger.exists() && stranger_there.exists());
        assert_eq!(total().unwrap().size, 0);
    }

    #[test]
    fn only_a_song_the_server_still_has_leaves_a_changed_download() {
        let _temporary = Temporary::new("changed");
        let on_server = ["1", "2", "4"].map(|id| song(id, id, "x", 1, 1));
        crate::library::save_songs(SERVER, &on_server).unwrap();
        add(Kind::Playlist, "p", &["1", "2", "3"]);
        add(Kind::Album, "a", &["2"]);
        for id in ["1", "2", "3"] {
            fetch(id);
        }
        // 1 and 2 were taken off the playlist, 3 is gone from the server.
        add(Kind::Playlist, "p", &["4"]);
        assert!(!here("1"), "taken off, and in nothing else");
        assert!(here("2"), "still in the album");
        assert!(here("3"), "nowhere else to get it from");
        let contents = load(SERVER).unwrap();
        assert_eq!(contents.entries[0].song_ids, ["4", "3"]);
        assert!(contents.entries[0].complete, "it was complete before");
        assert_files_match_the_database();
    }

    #[test]
    fn a_download_is_complete_once_every_song_has_come() {
        let _temporary = Temporary::new("complete");
        add(Kind::Album, "a", &["1", "2"]);
        let complete = || load(SERVER).unwrap().entries[0].complete;
        fetch("1");
        assert!(!complete());
        fetch("2");
        assert!(complete());
    }

    /// Cancelled while the last piece was on its way.
    #[test]
    fn a_song_not_wanted_any_more_leaves_no_file() {
        let _temporary = Temporary::new("cancelled");
        add(Kind::Album, "a", &["1"]);
        let part = begin(SERVER, "1").unwrap().unwrap();
        remove(SERVER, &Key::new(Kind::Album, "a")).unwrap();
        finish(SERVER, "1", &part, false).unwrap();
        assert_files_match_the_database();
        assert!(begin(SERVER, "1").unwrap().is_none());
    }

    #[test]
    fn an_account_with_a_new_address_keeps_its_files() {
        let _temporary = Temporary::new("moved");
        let old = "anna@http://old";
        put(old, &wanted(Kind::Album, "a", &["1", "2"]), |_| false).unwrap();
        let part = begin(old, "1").unwrap().unwrap();
        finish(old, "1", &part, false).unwrap();
        move_account(old, SERVER).unwrap();
        check(SERVER).unwrap();
        assert!(here("1"));
        fetch("2");
        assert_files_match_the_database();
        assert!(load(old).unwrap().entries.is_empty());

        // The old address used again, then moved again: one copy is left, and
        // it is not taken from under the download that has it.
        put(old, &wanted(Kind::Album, "a", &["1", "3"]), |_| false).unwrap();
        let part = begin(old, "1").unwrap().unwrap();
        finish(old, "1", &part, false).unwrap();
        move_account(old, SERVER).unwrap();
        let left = load(old).unwrap();
        assert!(left.entries.is_empty() && left.songs.is_empty());
        assert!(here("1") && here("2"));
        assert_files_match_the_database();
    }
}
