//! Album covers: fetched from the server at a size that suits the screen
//! (see SIZE), cached on disk, decoded off the main thread. Only a few
//! downloads run at once.

use gtk::prelude::*;
use gtk::{gdk, glib};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::Semaphore;

use crate::runtime;

/// Pixel size requested from the server (the longer side). The largest covers
/// are about 256 px in the app's own units (the player card is 252, a card in
/// the album grid up to about 250), so 320 px has a pixel for every device
/// pixel up to a screen scale of 1.25; a screen with a larger scale gets
/// 640 px. Each size has its own files in the cache.
static SIZE: AtomicU32 = AtomicU32::new(320);

/// The size to ask for now.
fn size() -> u32 {
    SIZE.load(Ordering::Relaxed)
}

/// The largest scale among the screens. Main thread only.
pub(crate) fn screen_scale() -> f64 {
    let monitors = gdk::Display::default().map(|display| display.monitors());
    monitors
        .iter()
        .flat_map(|monitors| monitors.iter::<gdk::Monitor>().flatten())
        .map(|monitor| monitor.scale())
        .fold(1.0, f64::max)
}

/// Picks the size by the largest scale among the screens. Main thread only.
pub(crate) fn update_size() {
    SIZE.store(
        if 256.0 * screen_scale() > 320.0 {
            640
        } else {
            320
        },
        Ordering::Relaxed,
    );
}

/// At most this many covers are downloaded at the same time.
static DOWNLOADS: Semaphore = Semaphore::const_new(6);

/// Inside Flatpak this is ~/.var/app/<app id>/cache/vumi/covers.
fn cache_dir() -> PathBuf {
    glib::user_cache_dir().join("vumi").join("covers")
}

/// Which server and account the covers belong to ("user@url"). Known even
/// offline, because the main view sets it from the saved login.
static SERVER: Mutex<String> = Mutex::new(String::new());

pub(crate) fn set_server(key: String) {
    if let Ok(mut server) = SERVER.lock() {
        *server = key;
    }
}

/// Picks the cover for a song (MainView::song_cover).
type SongCover = Box<dyn Fn(&subsonic::Song) -> Option<String>>;

thread_local! {
    static SONG_COVER: std::cell::RefCell<Option<SongCover>> = const { std::cell::RefCell::new(None) };
}

/// How a song's cover is picked: the main view sets it (its album's cover).
pub(crate) fn set_song_cover(pick: impl Fn(&subsonic::Song) -> Option<String> + 'static) {
    SONG_COVER.with(|cover| cover.replace(Some(Box::new(pick))));
}

/// The cover to show for `song` wherever it plays (the sidebar card, the mini
/// player, GNOME Shell): its album's, as the album page and the grid show it,
/// and as the cache keeps it, offline too. The song's own until the main
/// view says otherwise.
pub(crate) fn song_cover(song: &subsonic::Song) -> Option<String> {
    SONG_COVER.with(|cover| match cover.borrow().as_ref() {
        Some(pick) => pick(song),
        None => song.cover_art.clone(),
    })
}

/// A stable, collision-free file name: MD5 of server, cover id and size.
/// (Rust's own hasher may change between compiler versions; MD5 never does.)
fn cache_path(server: &str, id: &str, size: u32) -> PathBuf {
    let digest = md5::compute(format!("{server}\n{id}\n{size}"));
    cache_dir().join(format!("{digest:x}.img"))
}

/// Disk cache first; the server only when connected (`client` is Some).
/// Returns None if there is no usable image.
pub(crate) async fn load(client: Option<subsonic::Client>, id: String) -> Option<gdk::Texture> {
    let key = memory_key(&id, size());
    let texture = load_once(client, id).await.ok().flatten()?;
    memory_put(key, texture.clone());
    Some(texture)
}

/// load(), for a cover that is not needed again: memory does not keep it. An error
/// says why the server gave none.
pub(crate) async fn load_once(
    client: Option<subsonic::Client>,
    id: String,
) -> subsonic::Result<Option<gdk::Texture>> {
    match memory_get(&memory_key(&id, size())) {
        Some(kept) => Ok(Some(kept)),
        None => load_at(client, id, size()).await,
    }
}

/// What a picture of this account goes by in memory.
pub(crate) fn memory_key(id: &str, size: u32) -> String {
    let server = SERVER.lock().map(|s| s.clone()).unwrap_or_default();
    format!("{server}\n{id}\n{size}")
}

/// load() at a size of its own, from the disk or the server.
async fn load_at(
    client: Option<subsonic::Client>,
    id: String,
    size: u32,
) -> subsonic::Result<Option<gdk::Texture>> {
    let server = SERVER.lock().map(|s| s.clone()).unwrap_or_default();
    let result = runtime()
        .spawn(async move {
            let path = cache_path(&server, &id, size);

            let file = path.clone();
            let kept = at_work(move || std::fs::read(file).ok().map(decode)).await;
            if let Some(texture) = kept.flatten() {
                if texture.is_some() {
                    return Ok(texture);
                }
                // A broken file (a disk error, or a save cut off by an older
                // version): remove it and fetch the cover again below.
                eprintln!("Cover {id}: cached file is broken, fetching it again");
                let _ = tokio::fs::remove_file(&path).await;
            }

            // Not cached and not connected (yet): nothing to show for now.
            let Some(client) = client else {
                return Ok(None);
            };

            let _permit = DOWNLOADS.acquire().await;
            let bytes = client.cover_art(&id, size).await.inspect_err(|e| {
                eprintln!("Could not fetch cover {id}: {e}");
            })?;

            // Cache only what decodes, so an error reply is never stored as an image.
            let picture = bytes.clone();
            let Some(texture) = at_work(move || decode(picture)).await.flatten() else {
                let start = String::from_utf8_lossy(&bytes[..bytes.len().min(120)]).to_string();
                eprintln!(
                    "Cover {id}: {} bytes that are not an image: {start}",
                    bytes.len()
                );
                return Ok(None);
            };
            if let Some(dir) = path.parent() {
                let _ = tokio::fs::create_dir_all(dir).await;
            }
            // Written to a temporary file of its own and renamed: a rename is
            // atomic, so a save cut off halfway never leaves a broken file under
            // the real name, and two downloads of the same cover never write
            // into one temporary file.
            let temporary = path.with_extension(format!("part-{}", fastrand::u64(..)));
            let saved = match tokio::fs::write(&temporary, &bytes).await {
                Ok(()) => tokio::fs::rename(&temporary, &path).await,
                Err(e) => Err(e),
            };
            if let Err(e) = saved {
                eprintln!("Could not save cover {id}: {e}");
                let _ = tokio::fs::remove_file(&temporary).await;
            }
            Ok::<_, subsonic::Error>(Some(texture))
        })
        .await;
    // Only this one: a cover missing for another reason is no reason to ask.
    if let Ok(Err(e)) = &result
        && e.is_refused_login()
    {
        crate::reconnect::answer_failed(e);
    }
    result.unwrap_or(Ok(None))
}

/// Covers come back often (the Start page, the album grid, the player card,
/// MPRIS); decoded textures are kept in memory up to this many bytes of pixels,
/// and the least recently used go first.
const MEMORY_LIMIT: usize = 128 * 1024 * 1024;

#[derive(Default)]
struct Memory {
    textures: std::collections::HashMap<String, gdk::Texture>,
    order: std::collections::VecDeque<String>,
    bytes: usize,
}

// Shared by all threads: clearing the cache runs on a worker thread.
static MEMORY: LazyLock<Mutex<Memory>> = LazyLock::new(Default::default);

fn texture_bytes(texture: &gdk::Texture) -> usize {
    texture.width().max(0) as usize * texture.height().max(0) as usize * 4
}

pub(crate) fn memory_get(key: &str) -> Option<gdk::Texture> {
    let mut memory = MEMORY.lock().ok()?;
    let texture = memory.textures.get(key)?.clone();
    if let Some(index) = memory.order.iter().position(|k| k == key)
        && let Some(k) = memory.order.remove(index)
    {
        memory.order.push_back(k);
    }
    Some(texture)
}

pub(crate) fn memory_put(key: String, texture: gdk::Texture) {
    let Ok(mut memory) = MEMORY.lock() else {
        return;
    };
    if memory.textures.contains_key(&key) {
        return;
    }
    memory.bytes += texture_bytes(&texture);
    memory.order.push_back(key.clone());
    memory.textures.insert(key, texture);
    while memory.bytes > MEMORY_LIMIT {
        let Some(oldest) = memory.order.pop_front() else {
            break;
        };
        if let Some(old) = memory.textures.remove(&oldest) {
            memory.bytes -= texture_bytes(&old);
        }
    }
}

/// Takes a few milliseconds for a JPEG: for at_work().
fn decode(bytes: Vec<u8>) -> Option<gdk::Texture> {
    gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok()
}

/// Work on a picture, on a worker thread of its own pool, a few at a time: every
/// thread that has done some holds on to memory, and with one for each cover of a
/// full grid that came to 20 MB.
pub(crate) async fn at_work<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    static WORKERS: LazyLock<Runtime> = LazyLock::new(|| {
        let workers = Builder::new_current_thread()
            .max_blocking_threads(8)
            .build();
        workers.expect("failed to start the picture workers")
    });
    WORKERS.spawn_blocking(work).await.ok()
}

/// Loads a cover in the background and hands it to `apply` on the main thread,
/// but only if `owner` still exists by then: the page or card may have been
/// closed while the cover was downloading. Checks that depend on the widget
/// (was it reused for another album?) belong in `apply`.
pub(crate) fn load_for<W>(
    owner: &W,
    client: Option<subsonic::Client>,
    id: String,
    apply: impl FnOnce(&W, Option<gdk::Texture>) + 'static,
) where
    W: IsA<glib::Object>,
{
    update_size();
    hand_over(owner, load(client, id), apply);
}

/// Gives `owner` the cover `loading` ends with, if it is still there by then.
pub(crate) fn hand_over<W>(
    owner: &W,
    loading: impl Future<Output = Option<gdk::Texture>> + 'static,
    apply: impl FnOnce(&W, Option<gdk::Texture>) + 'static,
) where
    W: IsA<glib::Object>,
{
    let owner = owner.downgrade();
    glib::spawn_future_local(async move {
        let texture = loading.await;
        if let Some(owner) = owner.upgrade() {
            apply(&owner, texture);
        }
    });
}

/// The sizes the large player asks for: near enough to one another that a cover is
/// never brought down to much less than it is, which would make it soft.
const LARGE: [u32; 4] = [640, 960, 1440, 2160];

/// The size to ask for where a cover takes `pixels` of the screen.
pub(crate) fn large_size(pixels: u32) -> u32 {
    let enough = LARGE.into_iter().find(|size| *size >= pixels);
    enough.unwrap_or(LARGE[LARGE.len() - 1])
}

/// load_for() at a size of large_size(). Not kept in memory: one takes the room
/// of dozens of others.
pub(crate) fn load_large_for<W>(
    owner: &W,
    client: Option<subsonic::Client>,
    id: String,
    size: u32,
    apply: impl FnOnce(&W, Option<gdk::Texture>) + 'static,
) where
    W: IsA<glib::Object>,
{
    let loading = async move { load_at(client, id, size).await.ok().flatten() };
    hand_over(owner, loading, apply);
}

/// Shows `texture` in `picture`, a cover in its frame. The picture draws the
/// texture itself, at the screen's own resolution. The frame takes the shape
/// of the cover (cover_image.rs), so one that is not square is whole too.
pub(crate) fn show(picture: &gtk::Picture, texture: Option<&gdk::Texture>) {
    picture.set_paintable(texture);
    crate::cover_image::take_shape(picture, texture);
}

/// Where the cover `id` is cached on disk, if it is. MPRIS hands this path to
/// GNOME Shell, which shows the cover in its media controls.
pub(crate) fn cached_path(id: &str) -> Option<PathBuf> {
    let server = SERVER.lock().ok()?.clone();
    let path = cache_path(&server, id, size());
    path.exists().then_some(path)
}

/// Size of the cover cache on disk, in bytes (Preferences). Blocks: call it
/// on a worker thread.
pub(crate) fn cache_size() -> u64 {
    std::fs::read_dir(cache_dir())
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.metadata().ok())
                .filter(|meta| meta.is_file())
                .map(|meta| meta.len())
                .sum()
        })
        .unwrap_or(0)
}

/// Removes every cached cover (Preferences); covers are fetched again when
/// needed. Blocks: call it on a worker thread.
pub(crate) fn clear_cache() -> std::io::Result<()> {
    if let Ok(mut memory) = MEMORY.lock() {
        *memory = Memory::default();
    }
    let entries = match std::fs::read_dir(cache_dir()) {
        // No cover was ever saved.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    for entry in entries.flatten() {
        if entry.path().is_file() {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}
