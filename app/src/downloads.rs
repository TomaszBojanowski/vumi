//! Downloads: what the account in use has on this computer, and the music that
//! still comes, one song at a time. The files and the database are
//! download_store.rs; this is the main thread's side.

use gettextrs::gettext;
use gstreamer as gst;
use gstreamer::prelude::*;
use gtk::gio::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use crate::download_store::{self as store, Contents, Entry, Key, Kind, Wanted};
use crate::{library, quality, reconnect, runtime};

/// The Subsonic error of an id the server does not have.
const NOT_FOUND: i32 = 70;

/// How often a song that breaks off is asked for before the others go on
/// without it.
const TRIES: u32 = 3;

/// How long to wait after a song that broke off: the main view asks the server
/// meanwhile whether it is still there.
const RETRY_DELAY: Duration = Duration::from_secs(5);

/// How much shorter than in the library a song may be: the library has whole
/// seconds.
const SECONDS_OFF: u64 = 2;

/// Hears of every change here; false: no longer wanted.
type Watcher = Box<dyn Fn() -> bool>;

#[derive(Default)]
struct State {
    /// Whose downloads these are (its server_key), or empty.
    account: String,
    /// Known once connected.
    client: Option<subsonic::Client>,
    contents: Contents,
    /// The song that comes now.
    running: Option<(String, tokio::task::AbortHandle)>,
    /// How often a song has broken off since the connection came; at TRIES it
    /// waits for the next one.
    tries: HashMap<String, u32>,
    /// The songs the user wants on a metered connection too.
    on_metered: HashSet<String>,
    /// Nothing more fits on the disk: until something is removed, or the next
    /// connection.
    full: bool,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
    static WATCHERS: RefCell<Vec<Watcher>> = const { RefCell::new(Vec::new()) };
}

/// The changes wait for one another, in the order they were asked for.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// What a page says about its download.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Status {
    /// `here` of `all` songs have come; `running`: more come now. `complete`:
    /// they had all come before, these are new.
    Coming {
        here: usize,
        all: usize,
        running: bool,
        complete: bool,
    },
    /// `lower`: some of it in lower quality.
    Here { size: u64, lower: bool, gone: bool },
}

pub(crate) fn watch(watcher: impl Fn() -> bool + 'static) {
    WATCHERS.with(|w| w.borrow_mut().push(Box::new(watcher)));
}

fn changed() {
    // Taken out while they run, so one may add another.
    let watchers = WATCHERS.with(|w| std::mem::take(&mut *w.borrow_mut()));
    let kept: Vec<Watcher> = watchers.into_iter().filter(|w| w()).collect();
    WATCHERS.with(|w| {
        let mut w = w.borrow_mut();
        let added = std::mem::take(&mut *w);
        *w = kept;
        w.extend(added);
    });
}

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    STATE.with(|state| f(&mut state.borrow_mut()))
}

/// The account whose downloads are open, or empty.
pub(crate) fn account() -> String {
    with(|state| state.account.clone())
}

/// The file of a song that is on this computer.
pub(crate) fn file(song_id: &str) -> Option<PathBuf> {
    with(|state| state.contents.file(song_id))
}

/// Whether a song can play now: with the server, or from this computer.
pub(crate) fn can_play(song_id: &str) -> bool {
    !reconnect::is_offline() || file(song_id).is_some()
}

/// Whether any of `songs` can play now: without one, Play and Shuffle are off.
pub(crate) fn any_playable(songs: &[subsonic::Song]) -> bool {
    songs.iter().any(|song| can_play(&song.id))
}

/// The songs on this computer.
pub(crate) fn songs_here() -> Vec<subsonic::Song> {
    with(|state| {
        let songs = state.contents.songs.values();
        songs
            .filter(|saved| saved.size.is_some())
            .map(|saved| saved.song.clone())
            .collect()
    })
}

/// How a song that can play, or cannot, is drawn in a list.
pub(crate) fn opacity(can_play: bool) -> f64 {
    if can_play { 1.0 } else { 0.45 }
}

/// `songs` as they can play now, and where among them the one at `start` is.
/// None: that one cannot.
pub(crate) fn playable(
    songs: Rc<[subsonic::Song]>,
    start: usize,
) -> Option<(Rc<[subsonic::Song]>, usize)> {
    if songs.iter().all(|song| can_play(&song.id)) {
        return Some((songs, start));
    }
    if !can_play(&songs.get(start)?.id) {
        return None;
    }
    let can: Vec<bool> = songs.iter().map(|song| can_play(&song.id)).collect();
    let before = can[..start].iter().filter(|can| **can).count();
    let left = songs.iter().zip(&can).filter(|(_, can)| **can);
    Some((left.map(|(song, _)| song.clone()).collect(), before))
}

/// Every download of the account, in the order they were asked for.
pub(crate) fn entries() -> Vec<Entry> {
    with(|state| state.contents.entries.clone())
}

/// What the user can do with a song by itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Single {
    Download,
    Cancel,
    Remove,
}

/// None: the song is here, or comes, with an album, a playlist or the
/// Favorites, and goes with them.
pub(crate) fn single(song_id: &str) -> Option<Single> {
    with(|state| {
        let of = |entry: &&Entry| entry.song_ids.iter().any(|id| id == song_id);
        let mut entries = state.contents.entries.iter().filter(of);
        if entries.clone().any(|entry| entry.key.kind == Kind::Songs) {
            let here = state.contents.file(song_id).is_some();
            return Some(if here { Single::Remove } else { Single::Cancel });
        }
        entries.next().is_none().then_some(Single::Download)
    })
}

/// The songs downloaded one by one, the newest first.
pub(crate) fn single_songs() -> Vec<subsonic::Song> {
    with(|state| state.contents.single_songs())
}

/// The songs of a download that are here, or are to come.
pub(crate) fn songs(entry: &Entry) -> Vec<subsonic::Song> {
    with(|state| {
        let songs = entry.song_ids.iter();
        songs
            .filter_map(|id| Some(state.contents.songs.get(id)?.song.clone()))
            .collect()
    })
}

/// The playlist `id` as it is on this computer, if it is downloaded.
pub(crate) fn playlist(id: &str) -> Option<subsonic::PlaylistWithSongs> {
    let entry = entries()
        .into_iter()
        .find(|entry| entry.key.kind == Kind::Playlist && entry.key.id == id)?;
    Some(subsonic::PlaylistWithSongs {
        entry: songs(&entry),
        id: entry.key.id,
        name: entry.name,
        comment: None,
        song_count: None,
        duration: None,
        cover_art: entry.cover_art,
        owner: None,
        readonly: Some(true),
    })
}

/// The downloaded playlists by name, for when the server has not told its own.
pub(crate) fn playlists() -> Vec<subsonic::Playlist> {
    let mut entries = entries();
    entries.retain(|entry| entry.key.kind == Kind::Playlist);
    entries.sort_by_cached_key(|entry| library::fold(&entry.name));
    let playlists = entries.into_iter().map(|entry| subsonic::Playlist {
        song_count: Some(entry.song_ids.len() as u32),
        duration: Some(songs(&entry).iter().filter_map(|song| song.duration).sum()),
        id: entry.key.id,
        name: entry.name,
        comment: None,
        created: None,
        cover_art: entry.cover_art,
        owner: None,
        readonly: Some(true),
    });
    playlists.collect()
}

/// The Favorites as a download: the starred songs, and those of the starred
/// albums. Blocks.
pub(crate) fn favorites(server: &str) -> rusqlite::Result<Wanted> {
    let found = library::load_starred(server)?;
    let mut songs = found.songs;
    let mut known: HashSet<String> = songs.iter().map(|song| song.id.clone()).collect();
    for (_, album) in library::load_songs_by_album(server, &found.album_ids)? {
        songs.extend(album.into_iter().filter(|s| known.insert(s.id.clone())));
    }
    Ok(Wanted {
        key: Key::new(Kind::Favorites, ""),
        name: gettext("Favorites"),
        artist: None,
        cover_art: songs.iter().find_map(|song| song.cover_art.clone()),
        songs,
    })
}

/// Whether a song downloaded by itself is gone for good once removed: the
/// server no longer has it, nor does another download.
pub(crate) fn is_only_copy(song_id: &str) -> bool {
    with(|state| {
        let saved = state.contents.songs.get(song_id);
        let entries = state.contents.entries.iter();
        let having = entries.filter(|entry| entry.song_ids.iter().any(|id| id == song_id));
        saved.is_some_and(|saved| saved.only_here) && having.count() == 1
    })
}

/// Whether the server no longer has some of the songs of `key`.
pub(crate) fn some_only_here(key: &Key) -> bool {
    with(|state| {
        let entries = state.contents.entries.iter();
        entries
            .filter(|entry| entry.key == *key)
            .flat_map(|entry| &entry.song_ids)
            .filter_map(|id| state.contents.songs.get(id))
            .any(|saved| saved.only_here)
    })
}

pub(crate) fn status(key: &Key) -> Option<Status> {
    with(|state| {
        let entry = state.contents.entries.iter().find(|e| e.key == *key)?;
        let saved = |id: &String| state.contents.songs.get(id).filter(|s| s.size.is_some());
        let here: Vec<_> = entry.song_ids.iter().filter_map(saved).collect();
        if here.len() < entry.song_ids.len() {
            let running = state.running.as_ref();
            return Some(Status::Coming {
                here: here.len(),
                all: entry.song_ids.len(),
                running: running.is_some_and(|(id, _)| entry.song_ids.contains(id)),
                // Each of the single songs was asked for by itself: those here
                // are not part of something unfinished.
                complete: entry.complete || entry.key.kind == Kind::Songs && !here.is_empty(),
            });
        }
        Some(Status::Here {
            size: size_of(state, [entry]),
            lower: here.iter().any(|saved| saved.lower),
            gone: entry.gone,
        })
    })
}

/// What every account has on this computer, those not in use too.
pub(crate) async fn of_all_accounts() -> Option<store::Total> {
    library::or_log(runtime().spawn_blocking(store::total).await)
}

/// The size of the account's downloads; a song in two of them counts once.
pub(crate) fn size() -> u64 {
    with(|state| size_of(state, &state.contents.entries))
}

fn size_of<'a>(state: &State, entries: impl IntoIterator<Item = &'a Entry>) -> u64 {
    let ids: HashSet<&String> = entries.into_iter().flat_map(|e| &e.song_ids).collect();
    ids.into_iter()
        .filter_map(|id| state.contents.songs.get(id)?.size)
        .sum()
}

/// About how much `songs` will take, without those already here.
pub(crate) fn estimate(songs: &[subsonic::Song]) -> u64 {
    let missing = songs.iter().filter(|song| file(&song.id).is_none());
    missing.map(estimate_one).sum()
}

fn estimate_one(song: &subsonic::Song) -> u64 {
    // Without a bit rate it is taken for a lossless file.
    let rate = if quality::lower_download(song) {
        quality::LOWER
    } else {
        song.bit_rate.unwrap_or(1000)
    };
    u64::from(song.duration.unwrap_or(0)) * u64::from(rate) * 1000 / 8
}

/// The room left on the disk; None: it does not say.
pub(crate) async fn free_space() -> Option<u64> {
    let space = gio::File::for_path(crate::library::data_dir())
        .query_filesystem_info_future(gio::FILE_ATTRIBUTE_FILESYSTEM_FREE, glib::Priority::DEFAULT)
        .await;
    match space {
        Ok(info) => Some(info.attribute_uint64(gio::FILE_ATTRIBUTE_FILESYSTEM_FREE)),
        Err(e) => {
            eprintln!("Could not ask for the free space: {e}");
            None
        }
    }
}

/// The downloads of `account` open.
pub(crate) fn open(account: String) {
    thread_local! {
        static FOLLOWS: std::cell::OnceCell<()> = const { std::cell::OnceCell::new() };
    }
    FOLLOWS.with(|follows| {
        follows.get_or_init(|| {
            reconnect::watch_offline(|_| {
                go_on();
                true
            });
        });
    });
    if self::account() == account {
        return;
    }
    let fresh = State {
        account: account.clone(),
        ..Default::default()
    };
    if let Some((_, task)) = with(|state| std::mem::replace(state, fresh)).running {
        task.abort();
    }
    changed();
    glib::spawn_future_local(change(store::check));
}

/// The account `old` has a new address and is `new` from now on (open): its
/// downloads go with it.
pub(crate) fn move_account(old: String, new: String) {
    glib::spawn_future_local(async move {
        let _turn = TURN.lock().await;
        let moved = runtime().spawn_blocking(move || store::move_account(&old, &new));
        if let Ok(Err(e)) = moved.await {
            eprintln!("Could not move the downloads: {e}");
        }
    });
}

/// Waits until the downloads are read and every change before this one is done.
pub(crate) async fn settled() {
    let _turn = TURN.lock().await;
}

/// The server answers: what waits goes on.
pub(crate) fn connected(client: subsonic::Client) {
    // The first login: nothing was open before.
    open(client.server_key());
    with(|state| {
        state.client = Some(client);
        state.tries.clear();
        state.full = false;
    });
    go_on();
}

/// Adds a download, or gives it the songs it has now. `on_metered`: the user
/// wants it on a metered connection too.
pub(crate) fn add(wanted: Wanted, on_metered: bool) {
    if on_metered {
        let ids = wanted.songs.iter().map(|song| song.id.clone());
        with(|state| state.on_metered.extend(ids));
    }
    glib::spawn_future_local(change(move |account| {
        store::put(account, &wanted, quality::lower_download)
    }));
}

/// Adds a song by itself. `on_metered`: as in add().
pub(crate) fn add_song(song: subsonic::Song, on_metered: bool) {
    if on_metered {
        with(|state| state.on_metered.insert(song.id.clone()));
    }
    glib::spawn_future_local(change(move |account| {
        // As they are by now: another may have been added just before.
        let mut songs = store::load(account)?.single_songs();
        songs.retain(|known| known.id != song.id);
        songs.insert(0, song);
        let wanted = Wanted {
            key: Key::new(Kind::Songs, ""),
            name: String::new(),
            artist: None,
            cover_art: songs[0].cover_art.clone(),
            songs,
        };
        store::put(account, &wanted, quality::lower_download)
    }));
}

/// Removes a song downloaded by itself, or stops it.
pub(crate) fn remove_song(song_id: String) {
    with(|state| {
        state.full = false;
        state.on_metered.remove(&song_id);
    });
    glib::spawn_future_local(change(move |account| store::remove_song(account, &song_id)));
}

/// After a sync: every download gets the songs its album, its playlist or the
/// Favorites have now. What the server does not tell stays as it is.
pub(crate) fn update(client: subsonic::Client) {
    let entries = entries();
    let account = client.server_key();
    if entries.is_empty() || account != self::account() {
        return;
    }
    glib::spawn_future_local(async move {
        let mut news = Vec::new();
        for entry in entries.into_iter().filter(|e| e.key.kind != Kind::Songs) {
            match now_on_server(&client, &account, &entry).await {
                Ok(now) => news.push((entry.key, now)),
                Err(e) => eprintln!("Could not update a download: {e}"),
            }
        }
        if account != self::account() {
            return;
        }
        change(move |account| {
            // Removed meanwhile: it does not come back.
            let still = store::load(account)?.entries;
            news.retain(|(key, _)| still.iter().any(|entry| entry.key == *key));
            for (key, now) in &news {
                match now {
                    Some(wanted) => store::put(account, wanted, quality::lower_download)?,
                    None => store::set_gone(account, key)?,
                }
            }
            // A single song gone from the server before it came never will.
            let contents = store::load(account)?;
            for song in contents.single_songs() {
                let saved = &contents.songs[&song.id];
                if saved.only_here && saved.size.is_none() {
                    store::remove_song(account, &song.id)?;
                }
            }
            Ok(())
        })
        .await;
    });
}

/// `entry` as the server has it now; None: it no longer does.
async fn now_on_server(
    client: &subsonic::Client,
    server: &str,
    entry: &Entry,
) -> Result<Option<Wanted>, String> {
    if entry.key.kind == Kind::Playlist {
        let (client, id) = (client.clone(), entry.key.id.clone());
        let playlist = runtime().spawn(async move { client.playlist(&id).await });
        return match playlist.await.map_err(|e| e.to_string())? {
            Ok(playlist) => Ok(Some(Wanted {
                key: entry.key.clone(),
                name: playlist.name,
                artist: None,
                cover_art: playlist.cover_art,
                songs: playlist.entry,
            })),
            Err(subsonic::Error::Server {
                code: NOT_FOUND, ..
            }) => Ok(None),
            Err(e) => Err(e.to_string()),
        };
    }
    let (server, key) = (server.to_owned(), entry.key.clone());
    let stored = runtime().spawn_blocking(move || match key.kind {
        Kind::Favorites => favorites(&server).map(Some),
        _ => album(&server, key),
    });
    let stored = stored.await.map_err(|e| e.to_string())?;
    stored.map_err(|e| e.to_string())
}

/// The album `key` as the library has it; None: it does not. Blocks.
fn album(server: &str, key: Key) -> rusqlite::Result<Option<Wanted>> {
    let albums = library::load_albums(server)?;
    let Some(album) = albums.into_iter().find(|album| album.id == key.id) else {
        return Ok(None);
    };
    Ok(Some(Wanted {
        songs: library::load_album_songs(server, &key.id)?,
        key,
        name: album.name,
        artist: album.artist,
        cover_art: album.cover_art,
    }))
}

pub(crate) fn remove(key: Key) {
    with(|state| {
        state.full = false;
        let entry = state.contents.entries.iter().find(|e| e.key == key);
        for id in entry.iter().flat_map(|entry| &entry.song_ids) {
            state.on_metered.remove(id);
        }
    });
    glib::spawn_future_local(change(move |account| store::remove(account, &key)));
}

/// Removes the downloads of every account.
pub(crate) fn remove_all() {
    with(|state| {
        state.full = false;
        state.on_metered.clear();
    });
    glib::spawn_future_local(change(|_| store::remove_all(None)));
}

/// No account is in use: its downloads wait on the disk for its next login.
pub(crate) fn close() {
    if let Some((_, task)) = with(std::mem::take).running {
        task.abort();
    }
    changed();
}

/// Logging out by hand: the downloads of the account go.
pub(crate) fn log_out() {
    let account = account();
    close();
    if account.is_empty() {
        return;
    }
    glib::spawn_future_local(async move {
        let _turn = TURN.lock().await;
        let removed = runtime().spawn_blocking(move || store::remove_all(Some(&account)));
        if let Ok(Err(e)) = removed.await {
            eprintln!("Could not remove the downloads: {e}");
        }
    });
}

/// Does `work` for the account in use, after the changes asked for before, and
/// reads what there is then.
fn change(work: impl FnOnce(&str) -> io::Result<()> + Send + 'static) -> impl Future<Output = ()> {
    let account = account();
    async move {
        let _turn = TURN.lock().await;
        // Another account since.
        if account.is_empty() || self::account() != account {
            return;
        }
        let server = account.clone();
        let read = runtime().spawn_blocking(move || {
            let done = work(&server);
            (done, store::load(&server))
        });
        let Ok((done, contents)) = read.await else {
            return;
        };
        if let Err(e) = done {
            eprintln!("Could not change the downloads: {e}");
            crate::player::get().tell(&gettext("Could not save the download"));
        }
        if self::account() != account {
            return;
        }
        match contents {
            Ok(contents) => with(|state| state.contents = contents),
            Err(e) => eprintln!("Could not read the downloads: {e}"),
        }
        go_on();
    }
}

/// A song would not play from its file. If the file is not as it came, it is
/// taken for missing, and comes again. Otherwise the fault is elsewhere (the
/// sound output, say), the file stays, and this is false.
pub(crate) fn file_is_broken(song_id: &str) -> bool {
    if with(|state| state.contents.is_whole(song_id)) {
        return false;
    }
    with(|state| {
        if let Some(saved) = state.contents.songs.get_mut(song_id) {
            saved.size = None;
        }
    });
    let id = song_id.to_owned();
    glib::spawn_future_local(change(move |account| store::forget_file(account, &id)));
    true
}

/// Whether a song may come over the network as it is now.
fn allowed(state: &State, song_id: &str) -> bool {
    !quality::is_metered() || state.on_metered.contains(song_id)
}

/// The next song to come.
fn next_song(state: &State) -> Option<(subsonic::Song, bool)> {
    let entries = state.contents.entries.iter();
    entries
        .flat_map(|entry| &entry.song_ids)
        .filter(|id| allowed(state, id))
        .filter_map(|id| state.contents.songs.get(id))
        .find(|saved| {
            let tries = state.tries.get(&saved.song.id);
            saved.size.is_none() && tries.is_none_or(|tries| *tries < TRIES)
        })
        .map(|saved| (saved.song.clone(), saved.lower))
}

/// After every change, here or of the network: a song no longer wanted stops,
/// and the next one starts.
pub(crate) fn go_on() {
    let start = with(|state| {
        // Only what the user has just asked for comes on a metered connection.
        let contents = &state.contents;
        state.on_metered.retain(|id| contents.file(id).is_none());
        if let Some((id, task)) = &state.running {
            let mut entries = state.contents.entries.iter();
            let wanted = entries.any(|entry| entry.song_ids.contains(id)) && allowed(state, id);
            if !wanted || reconnect::is_offline() {
                task.abort();
            }
            return None;
        }
        if state.full || reconnect::is_offline() {
            return None;
        }
        let (song, lower) = next_song(state)?;
        let client = state.client.clone()?;
        let account = state.account.clone();
        let id = song.id.clone();
        let task = runtime().spawn(async move { fetch(client, account, song, lower).await });
        state.running = Some((id.clone(), task.abort_handle()));
        Some((id, state.account.clone(), task))
    });
    changed();
    let Some((id, account, task)) = start else {
        return;
    };
    glib::spawn_future_local(async move {
        let result = task.await;
        if self::account() != account {
            return;
        }
        with(|state| state.running = None);
        match result {
            // Stopped by hand: go_on has said why.
            Err(_) => go_on(),
            Ok(Ok(())) => change(|_| Ok(())).await,
            Ok(Err(failure)) => failed(id, failure),
        }
    });
}

fn failed(id: String, failure: Failure) {
    match failure {
        Failure::Connection(e) => {
            eprintln!("A download broke off: {e}");
            with(|state| *state.tries.entry(id).or_default() += 1);
            reconnect::answer_failed(&e);
            glib::timeout_add_local_once(RETRY_DELAY, go_on);
            changed();
        }
        Failure::Song(e) => {
            eprintln!("Could not download {id}: {e}");
            with(|state| state.tries.insert(id, TRIES));
            go_on();
        }
        Failure::Disk(e) => {
            eprintln!("Could not save a download: {e}");
            with(|state| state.full = true);
            crate::player::get().tell(&if e.kind() == io::ErrorKind::StorageFull {
                gettext("Not enough space on this computer")
            } else {
                gettext("Could not save the download")
            });
            changed();
        }
    }
}

enum Failure {
    /// The server went away, or broke off, or no longer takes the login: the
    /// other songs would fail too.
    Connection(subsonic::Error),
    /// The server is there, the song is not, or not whole.
    Song(String),
    Disk(io::Error),
}

/// Brings one song to the disk. If the server cannot make a smaller one, the
/// original file comes.
async fn fetch(
    client: subsonic::Client,
    account: String,
    song: subsonic::Song,
    lower: bool,
) -> Result<(), Failure> {
    match fetch_in(&client, &account, &song, lower).await {
        Err(Failure::Song(e)) if lower => {
            eprintln!("No lower quality of {}: {e}", song.id);
            fetch_in(&client, &account, &song, false).await
        }
        result => result,
    }
}

async fn fetch_in(
    client: &subsonic::Client,
    account: &str,
    song: &subsonic::Song,
    lower: bool,
) -> Result<(), Failure> {
    let (server, id) = (account.to_owned(), song.id.clone());
    let part = blocking(move || store::begin(&server, &id)).await?;
    let Some(part) = part else {
        return Ok(());
    };
    receive(client, song, lower, &part).await?;
    let (server, song) = (account.to_owned(), song.clone());
    blocking(move || {
        let lower = lower && quality::is_smaller(&song, part.file.metadata()?.len());
        store::finish(&server, &song.id, &part, lower)
    })
    .await
}

async fn receive(
    client: &subsonic::Client,
    song: &subsonic::Song,
    lower: bool,
    part: &store::Part,
) -> Result<(), Failure> {
    let refused = |e: subsonic::Error| match e {
        e if e.is_connection() || e.is_refused_login() => Failure::Connection(e),
        e => Failure::Song(e.to_string()),
    };
    let rate = lower.then_some(quality::LOWER);
    let mut download = client.download(&song.id, rate).await.map_err(refused)?;
    while let Some(piece) = download.next().await.map_err(refused)? {
        (&part.file)
            .write_all(piece.as_ref())
            .map_err(Failure::Disk)?;
    }
    // Without a length nobody has noticed if the server stopped halfway.
    if download.length().is_none() {
        let (path, wanted) = (part.path.clone(), song.duration.unwrap_or(0));
        let seconds = blocking(move || Ok(seconds_of(&path))).await?;
        if seconds.is_none_or(|seconds| seconds + SECONDS_OFF < u64::from(wanted)) {
            return Err(Failure::Song(format!("{seconds:?} s of {wanted} s")));
        }
    }
    Ok(())
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T, Failure> {
    match runtime().spawn_blocking(work).await {
        Ok(result) => result.map_err(Failure::Disk),
        Err(e) => Err(Failure::Disk(io::Error::other(e))),
    }
}

/// How long the sound in a file is; None: GStreamer cannot play it.
fn seconds_of(path: &Path) -> Option<u64> {
    let sink = || gst::ElementFactory::make("fakesink").build().ok();
    let playbin = gst::ElementFactory::make("playbin")
        .property("uri", glib::filename_to_uri(path, None).ok()?.as_str())
        .property("audio-sink", sink()?)
        .property("video-sink", sink()?)
        .build()
        .ok()?;
    let ready = playbin.set_state(gst::State::Paused).is_ok()
        && playbin.state(gst::ClockTime::from_seconds(10)).0.is_ok();
    // An MP3 made while it was sent does not say how long it is: it is played to
    // its end, without a sound and as fast as it goes.
    let to_the_end = || {
        let _ = playbin.set_state(gst::State::Playing);
        let ends = [gst::MessageType::Eos, gst::MessageType::Error];
        let wait = gst::ClockTime::from_seconds(60);
        playbin.bus()?.timed_pop_filtered(wait, &ends)?;
        playbin.query_position::<gst::ClockTime>()
    };
    let seconds = ready
        .then(|| playbin.query_duration().or_else(to_the_end))
        .flatten()
        .map(|length| length.seconds());
    let _ = playbin.set_state(gst::State::Null);
    seconds
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::playbin_tests::{Lower, Server, run_until, silent_wav};
    use crate::player::{self, Player, QueueOf};

    const LONG: Duration = Duration::from_secs(20);

    fn song(id: &str) -> subsonic::Song {
        subsonic::Song {
            id: id.into(),
            title: id.into(),
            duration: Some(24),
            bit_rate: Some(900),
            ..Default::default()
        }
    }

    fn album(id: &str, songs: &[&str]) -> Wanted {
        Wanted {
            key: key(id),
            name: id.into(),
            artist: None,
            cover_art: None,
            songs: songs.iter().map(|id| song(id)).collect(),
        }
    }

    fn key(id: &str) -> Key {
        Key::new(Kind::Album, id)
    }

    #[test]
    fn an_mp3_that_does_not_say_how_long_it_is_is_measured() {
        gst::init().unwrap();
        // Frames of silence, 128 kbps at 44.1 kHz: 1152 samples each.
        let mut frame = vec![0; 417];
        frame[..3].copy_from_slice(&[0xff, 0xfb, 0x90]);
        let path = std::env::temp_dir().join(format!("vumi-{}.mp3", std::process::id()));
        for seconds in [24, 12] {
            std::fs::write(&path, frame.repeat(seconds * 44_100 / 1152 + 1)).unwrap();
            let measured = seconds_of(&path).expect("no length");
            assert!(measured.abs_diff(seconds as u64) <= 1, "{measured} s");
        }
        std::fs::remove_file(&path).unwrap();
    }

    /// A server with songs of 24 s and an account of its own.
    fn account() -> (Server, subsonic::Client) {
        let server = Server::start(silent_wav(24));
        let client = subsonic::Client::new(&server.url, "user", "password");
        let songs = ["d1", "d2", "d3"].map(song);
        crate::library::save_songs(&client.server_key(), &songs).expect("the songs are not stored");
        connected(client.clone());
        (server, client)
    }

    fn is_here(id: &str) -> bool {
        matches!(status(&key(id)), Some(Status::Here { .. }))
    }

    /// The names of the files next to the one of `song_id`.
    fn files_next_to(song_id: &str) -> Vec<String> {
        let folder = file(song_id).and_then(|file| Some(file.parent()?.to_owned()));
        let files = folder.and_then(|folder| std::fs::read_dir(folder).ok());
        files.map_or_else(Vec::new, |files| {
            let files = files.flatten();
            files
                .map(|file| file.file_name().to_string_lossy().into_owned())
                .collect()
        })
    }

    /// In a window (window_tests.rs runs it): the account changes while a
    /// change is made, and while another waits. The first is finished for its
    /// own account, the second is dropped, and the next account sees neither.
    pub(crate) fn a_change_leaves_the_next_account_alone() -> Result<(), String> {
        let (before, next) = ("ann@http://before", "ann@http://next");
        for (account, id) in [(before, "a"), (before, "b"), (next, "c")] {
            store::put(account, &album(id, &["x1"]), |_| false).map_err(|e| e.to_string())?;
        }
        let keys = || entries().into_iter().map(|e| e.key.id).collect::<Vec<_>>();
        open(before.into());
        if !run_until(LONG, || keys() == ["a", "b"]) {
            return Err(format!("the first account: {:?}", keys()));
        }

        let (begun, begins) = std::sync::mpsc::channel();
        let (go, goes) = std::sync::mpsc::channel::<()>();
        glib::spawn_future_local(change(move |account| {
            let _ = begun.send(());
            let _ = goes.recv();
            store::remove(account, &key("a"))
        }));
        run_until(LONG, || begins.try_recv().is_ok());
        remove(key("b"));
        open(next.into());
        let seen = Rc::new(std::cell::RefCell::new(HashSet::new()));
        let sees = Rc::downgrade(&seen);
        watch(move || {
            let seen = sees.upgrade();
            seen.is_some_and(|seen| {
                seen.borrow_mut()
                    .extend(entries().into_iter().map(|e| e.key.id));
                true
            })
        });
        let _ = go.send(());
        run_until(LONG, || !keys().is_empty());
        run_until(Duration::from_millis(300), || false);
        let shown: Vec<_> = seen.take().into_iter().collect();
        let left = store::load(before).map_err(|e| e.to_string())?.entries;
        let left: Vec<_> = left.into_iter().map(|e| e.key.id).collect();
        for account in [before, next] {
            store::remove_all(Some(account)).map_err(|e| e.to_string())?;
        }
        close();
        if shown == ["c"] && left == ["b"] {
            Ok(())
        } else {
            Err(format!(
                "the next account shows {shown:?}, the first has {left:?}"
            ))
        }
    }

    /// With a real playbin (playbin_tests.rs runs it): downloaded songs play
    /// from the disk without the server, the listens wait for it, and a file
    /// that will not play is asked of the server again.
    pub(crate) fn downloads_play_without_the_server(failures: &mut Vec<String>) {
        let _ = crate::settings().set_boolean("report-listens", true);
        let (server, client) = account();
        let player = player::get();
        player.reset();
        add(album("a", &["d1", "d2"]), false);
        if !run_until(LONG, || is_here("a")) {
            failures.push(format!("not downloaded: {:?}", status(&key("a"))));
            return;
        }

        server.set_up(false);
        reconnect::set_offline(true);
        let songs: Rc<[subsonic::Song]> = ["d1", "d2", "d3"].map(song).into();
        player.play(None, songs, 0, QueueOf::Songs);
        let at = |seconds: f64| {
            run_until(LONG, || {
                player.is_playing() && player.position_secs().is_some_and(|at| at >= seconds)
            })
        };
        let plays = at(0.3);
        let queued = player.queue().len();
        player.seek(22.0);
        let sought = at(22.2);
        // For a moment after the change GStreamer still tells the place in the
        // song before.
        let next = run_until(LONG, || {
            player.position() == 1 && player.position_secs().is_some_and(|at| at < 5.0)
        }) && at(13.0);
        let kept = player::tests::kept_listens();
        if !(plays && queued == 2 && sought && next && kept == ["d2"]) {
            failures.push(format!(
                "offline: plays {plays}, {queued} queued, sought {sought}, next {next}, kept {kept:?}"
            ));
        }

        // The sound output fails: that is no fault of the file.
        player.sound_output_fails();
        let failed = run_until(LONG, || player.failure().is_some());
        player.toggle_pause();
        if !failed || file("d2").is_none() || !at(13.0) {
            failures.push(format!("no sound output: failed {failed}"));
        }

        // The next start, without the server: the queue is back and plays.
        player.toggle_pause();
        let account = client.server_key();
        run_until(LONG, || {
            crate::library::load_queue(&account)
                .is_ok_and(|queue| queue.is_some_and(|queue| queue.position == 1))
        });
        player.reset();
        player.restore(account, None);
        let back = run_until(LONG, || {
            player.current().is_some_and(|song| song.id == "d2")
        });
        player.toggle_pause();
        if !back || !at(13.2) {
            failures.push(format!("the queue after an offline start: back {back}"));
        }

        server.set_up(true);
        reconnect::set_offline(false);
        player.connected(client.clone());
        connected(client.clone());
        player::send_unsent_listens(client.clone());
        if !run_until(LONG, || player::tests::kept_listens().is_empty()) {
            failures.push("the listens never reached the server".into());
        }

        // A broken file: the song plays from the server, and comes again.
        let path = file("d1").expect("d1 is here");
        std::fs::write(&path, "This is not a sound.").expect("cannot write");
        let asked = server.requests().len();
        player.play(client, vec![song("d1")].into(), 0, QueueOf::Songs);
        let plays = at(0.3);
        let again = run_until(LONG, || {
            std::fs::metadata(&path).is_ok_and(|file| file.len() > 1000)
        });
        if !plays || !again || server.requests().len() < asked + 2 {
            failures.push(format!("a broken file: plays {plays}, came again {again}"));
        }
        player.reset();
        let _ = crate::settings().set_boolean("report-listens", false);
        log_out();
        run_until(LONG, || !path.exists());
        if path.exists() {
            failures.push("logging out left the files".into());
        }
    }

    /// With a real playbin (playbin_tests.rs runs it): offline the queue passes
    /// over the songs that are not downloaded, both ways and round, stops when
    /// none is left, and goes on in order once the server is back.
    pub(crate) fn the_queue_passes_over_what_is_not_here(failures: &mut Vec<String>) {
        let (server, client) = account();
        let player = player::get();
        let told: Rc<RefCell<Vec<String>>> = Rc::default();
        {
            let told = told.clone();
            player.set_error_handler(move |message| told.borrow_mut().push(message.into()));
        }
        add(album("a", &["d1", "d2"]), false);
        if !run_until(LONG, || is_here("a")) {
            failures.push("passing over: not downloaded".into());
            return;
        }
        let repeat = |mode: &str| crate::settings().set_string("repeat", mode);
        let plays = |index: usize| {
            run_until(LONG, || {
                player.position() == index
                    && player.is_playing()
                    && player.position_secs().is_some_and(|at| at >= 0.2)
            })
        };
        let mut check = |what: &str, right: bool| {
            if !right {
                failures.push(format!(
                    "passing over, {what}: at {}, playing {}, failure {:?}, told {:?}",
                    player.position(),
                    player.is_playing(),
                    player.failure(),
                    told.borrow()
                ));
            }
            told.borrow_mut().clear();
        };
        // The connection goes when GStreamer has the next song already: a jump
        // is about the one that plays.
        for (songs, lands) in [(["n1", "d1"], 22.0), (["d1", "n1"], 5.0)] {
            player.play(client.clone(), songs.map(song).into(), 0, QueueOf::Songs);
            plays(0);
            player.seek(22.0);
            let handed_over = run_until(LONG, || player.pending_switch().is_some());
            server.set_up(false);
            reconnect::set_offline(true);
            player.seek(5.0);
            run_until(Duration::from_millis(500), || false);
            let at = player.position_secs().unwrap_or(0.0);
            let right = handed_over && plays(0) && (lands..lands + 2.0).contains(&at);
            let said = usize::from(songs[0] == "n1");
            check("a jump at the end", right && told.borrow().len() == said);
            server.set_up(true);
            reconnect::set_offline(false);
        }

        let songs: Rc<[subsonic::Song]> = ["n1", "d1", "n2", "n3", "d2", "n4"].map(song).into();
        player.play(client.clone(), songs, 1, QueueOf::Songs);
        check("the start", plays(1));

        server.set_up(false);
        reconnect::set_offline(true);
        player.seek(22.5);
        check("the end of a song", plays(4) && told.borrow().is_empty());
        player.previous();
        check("Previous", plays(1) && told.borrow().is_empty());
        check("Next for GNOME Shell", player.has_next());
        player.next();
        check("Next", plays(4) && told.borrow().is_empty());
        check("no next for GNOME Shell", !player.has_next());
        player.next();
        check("Next with none left", plays(4) && told.borrow().len() == 1);
        let _ = repeat("queue");
        player.next();
        check("Next round the queue", plays(1) && told.borrow().is_empty());
        let _ = repeat("none");
        player.next();
        let last = plays(4);
        player.seek(22.5);
        let waits = run_until(LONG, || player.failure().is_some());
        let stopped = last && waits && player.position() == 5 && told.borrow().len() == 1;
        check("the end with none left", stopped);

        server.set_up(true);
        reconnect::set_offline(false);
        player.toggle_pause();
        check("Play once the server is back", plays(5));

        // The connection comes back while a song plays.
        player.play_index(1);
        plays(1);
        reconnect::set_offline(true);
        reconnect::set_offline(false);
        player.seek(22.5);
        check("in order again", plays(2));

        // The server goes before Vumi knows, with the next song asked for.
        player.play_index(1);
        plays(1);
        server.set_up(false);
        player.seek(22.5);
        check(
            "the next one never came",
            plays(4) && told.borrow().is_empty(),
        );
        for (step, what) in [
            (
                Player::previous as fn(&Player),
                "Previous before Vumi knows",
            ),
            (Player::next, "Next before Vumi knows"),
        ] {
            let there = player.position();
            step(&player);
            check(what, plays(5 - there) && told.borrow().is_empty());
        }

        // Previous with a song that has a place to go on from, and does not.
        server.set_up(true);
        let songs = player.queue();
        player.play_from(client.clone(), songs, 2, 12.0, QueueOf::Songs);
        player.stop();
        player.previous();
        check("Previous after Stop", plays(1));
        player.reset();
        let saved = crate::library::SavedQueue {
            songs: ["d1", "d3"].map(String::from).to_vec(),
            position: 1,
            seconds: 12,
            album_id: None,
        };
        let kept = crate::library::save_queue(&client.server_key(), &saved);
        player.restore(client.server_key(), Some(client));
        let restored = run_until(LONG, || player.resume_position() == Some(12.0));
        server.set_up(false);
        reconnect::set_offline(true);
        player.previous();
        let goes = kept.is_ok() && restored && plays(0);
        check("Previous of a song that cannot play", goes);

        player.reset();
        server.set_up(true);
        reconnect::set_offline(false);
        log_out();
        run_until(LONG, || entries().is_empty());
    }

    /// With a real playbin (playbin_tests.rs runs it): nothing but whole songs
    /// is kept when the server goes away, cuts its answer short, cannot make
    /// lower quality, or the connection becomes metered.
    pub(crate) fn only_whole_songs_are_kept(failures: &mut Vec<String>) {
        let (server, client) = account();
        server.set_paced(true);
        add(album("b", &["d1", "d2"]), false);
        let halfway = || {
            matches!(status(&key("b")), Some(Status::Coming { here: 1, .. }))
                && files_next_to("d1").len() == 2
        };
        let began = run_until(LONG, halfway);
        server.set_up(false);
        // A worker thread deletes the part, and only then does this one hear that
        // the download has ended.
        let ended = || with(|state| state.running.is_none());
        let gone = run_until(LONG, || files_next_to("d1").len() == 1 && ended());
        reconnect::set_offline(true);
        let waits = matches!(
            status(&key("b")),
            Some(Status::Coming {
                here: 1,
                running: false,
                ..
            })
        );
        server.set_paced(false);
        server.set_up(true);
        reconnect::set_offline(false);
        connected(client.clone());
        let whole = run_until(LONG, || is_here("b"));
        if !(began && gone && waits && whole) {
            failures.push(format!(
                "the server went away: began {began}, no part left {gone}, waits {waits}, then whole {whole}"
            ));
        }

        let _ = crate::settings().set_boolean("lower-quality-downloads", true);
        for (state, lower) in [
            (Lower::BeingMade, true),
            (Lower::Ready, true),
            (Lower::Cut, false),
            (Lower::Broken, false),
        ] {
            server.set_lower(state);
            add(album("c", &["d3"]), false);
            run_until(LONG, || is_here("c"));
            match status(&key("c")) {
                Some(Status::Here { lower: got, .. }) if got == lower => {}
                other => failures.push(format!("lower quality {state:?}: {other:?}")),
            }
            remove(key("c"));
            run_until(LONG, || status(&key("c")).is_none());
        }
        // The server sends the original, whatever it is asked for.
        server.set_lower(Lower::Ready);
        let account = client.server_key();
        let songs = ["d1", "d2", "d3"].map(song);
        let as_big = songs.clone().map(|song| subsonic::Song {
            bit_rate: Some(129),
            ..song
        });
        crate::library::save_songs(&account, &as_big).expect("the songs are not stored");
        add(album("c", &["d3"]), false);
        run_until(LONG, || is_here("c"));
        match status(&key("c")) {
            Some(Status::Here { lower: false, .. }) => {}
            other => failures.push(format!("the original as lower quality: {other:?}")),
        }
        crate::library::save_songs(&account, &songs).expect("the songs are not stored");
        remove(key("c"));
        run_until(LONG, || status(&key("c")).is_none());
        let _ = crate::settings().set_boolean("lower-quality-downloads", false);

        server.set_paced(true);
        add(album("c", &["d3"]), false);
        let began = run_until(LONG, || files_next_to("d1").len() == 3);
        quality::set_metered(true);
        go_on();
        let stopped = run_until(LONG, || files_next_to("d1").len() == 2);
        server.set_paced(false);
        run_until(Duration::from_millis(500), || false);
        let waits = matches!(status(&key("c")), Some(Status::Coming { here: 0, .. }));
        quality::set_metered(false);
        go_on();
        let comes = run_until(LONG, || is_here("c"));
        remove(key("c"));
        run_until(LONG, || status(&key("c")).is_none());
        quality::set_metered(true);
        add(album("c", &["d3"]), true);
        let agreed = run_until(LONG, || is_here("c"));
        quality::set_metered(false);
        if !(began && stopped && waits && comes && agreed) {
            failures.push(format!(
                "metered: began {began}, no part left {stopped}, waits {waits}, comes after it {comes}, comes when agreed to {agreed}"
            ));
        }
        // Agreed to, but cancelled: the next time it is not agreed to.
        remove(key("c"));
        run_until(LONG, || status(&key("c")).is_none());
        quality::set_metered(true);
        server.set_paced(true);
        add(album("c", &["d3"]), true);
        run_until(LONG, || files_next_to("d1").len() == 3);
        remove(key("c"));
        run_until(LONG, || files_next_to("d1").len() == 2);
        server.set_paced(false);
        add(album("c", &["d3"]), false);
        if run_until(Duration::from_millis(800), || is_here("c")) {
            failures.push("metered: comes after it was cancelled".into());
        }
        quality::set_metered(false);
        remove_all();
        if !run_until(LONG, || entries().is_empty() && size() == 0) {
            failures.push("Remove All left something".into());
        }
        log_out();
    }
}
