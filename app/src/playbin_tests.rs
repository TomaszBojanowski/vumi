//! Tests with a real playbin: it plays a silent WAV from a local HTTP server
//! into a fakesink, with the settings kept in memory, so nothing outside the
//! test changes. One test runs every scenario in turn;
//! each scenario lives next to the code it tests.

use gtk::gio::prelude::*;
use gtk::glib;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[path = "../../subsonic/tests/tls/mod.rs"]
pub(crate) mod tls;

/// The settings, the environment and the default main context belong to the
/// whole process: the tests that need them wait for one another.
pub(crate) static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn scenarios_with_a_real_playbin() {
    let _alone = ONE_AT_A_TIME.lock();
    let _schemas = settings_in_memory();
    // SAFETY: as in settings_in_memory(), which has just run.
    let certificates = unsafe { tls::Certificates::trusted_by_this_program() };
    let context = glib::MainContext::default();
    let _owner = context.acquire().expect("the main context is taken");
    crate::settings()
        .set_boolean("report-listens", false)
        .expect("report-listens cannot be set");
    crate::player::get().use_fake_sink();
    let mut failures = Vec::new();
    crate::resume::tests::only_albums_played_as_albums_go_into_the_history_and_keep_their_place(
        &mut failures,
    );
    crate::resume::tests::a_queue_comes_back_stopped_where_it_was(&mut failures);
    crate::player::tests::a_failed_stream_says_why_and_play_goes_on_from_there(&mut failures);
    crate::player::tests::a_jump_after_a_failed_stream_is_where_play_goes_on(&mut failures);
    crate::player::tests::a_jump_at_the_very_end_stays_in_the_track(&mut failures);
    crate::player::tests::a_change_of_the_gain_comes_with_the_next_track(&mut failures);
    crate::player::tests::another_track_after_a_pause_is_all_the_server_hears(&mut failures);
    crate::player::tests::offline_leaves_the_queue_and_the_track_as_they_were(&mut failures);
    crate::player::tests::a_jump_offline_leaves_the_track_where_it_was(&mut failures);
    crate::player::tests::a_finished_listen_waits_for_the_server(&mut failures);
    crate::player::tests::a_finished_listen_waits_while_a_proxy_has_no_server(&mut failures);
    crate::player::tests::a_listen_goes_on_after_a_failed_stream(&mut failures);
    crate::player::tests::repeat_keeps_endless_radio_out(&mut failures);
    crate::player::tests::what_is_done_while_endless_radio_waits_counts(&mut failures);
    crate::player::tests::endless_radio_asks_when_the_last_track_begins(&mut failures);
    crate::player::tests::a_stream_never_goes_from_https_to_http(&certificates, &mut failures);
    crate::player::tests::a_stream_takes_no_api_key_to_another_server(&mut failures);
    crate::player::tests::a_changed_certificate_lets_only_what_has_come_play(
        &certificates,
        &mut failures,
    );
    crate::player::tests::lower_quality_can_be_sought_once_the_server_has_it(&mut failures);
    crate::player::tests::lower_quality_begins_where_the_jump_goes(&mut failures);
    crate::downloads::tests::downloads_play_without_the_server(&mut failures);
    crate::downloads::tests::the_queue_passes_over_what_is_not_here(&mut failures);
    crate::downloads::tests::only_whole_songs_are_kept(&mut failures);
    crate::certificate::tests::the_trusted_certificate_is_kept_until_it_is_not_needed(
        &certificates,
        &mut failures,
    );
    if !failures.is_empty() {
        keep_failures(&failures);
    }
    assert!(failures.is_empty(), "{}", failures.join("; "));
}

/// A failure is rare (once in about 16 runs before 0.2): its whole message and
/// the state of the machine go to ~/.cache/vumi-rc/player-test, one file a
/// failed run, so it can be read after the terminal is gone.
fn keep_failures(failures: &[String]) {
    let dir = glib::user_cache_dir().join("vumi-rc").join("player-test");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let now = glib::DateTime::now_local()
        .ok()
        .and_then(|t| t.format("%Y%m%d-%H%M%S").ok())
        .map(|t| t.to_string())
        .unwrap_or_default();
    let player = crate::player::get();
    let mut text = format!(
        "{now}, process {}\nload: {}\nplayer: playing {}, failure {:?}, position {:?}, queue {:?}\n\n",
        std::process::id(),
        std::fs::read_to_string("/proc/loadavg")
            .unwrap_or_default()
            .trim(),
        player.is_playing(),
        player.failure(),
        player.position_secs(),
        player
            .queue()
            .iter()
            .map(|s| s.id.clone())
            .collect::<Vec<_>>(),
    );
    for failure in failures {
        text.push_str(failure);
        text.push('\n');
    }
    if let Some(mut file) = new_file(&dir, &now) {
        let _ = file.write_all(text.as_bytes());
    }
}

/// A file of its own in `dir`, whatever is there: runs in separate sandboxes
/// may have the same second and the same process number.
fn new_file(dir: &std::path::Path, name: &str) -> Option<std::fs::File> {
    (1..1000).find_map(|n| std::fs::File::create_new(dir.join(format!("{name}-{n}.txt"))).ok())
}

#[test]
fn failures_of_the_same_second_stay_in_files_of_their_own() {
    let dir = std::env::temp_dir().join(format!("vumi-failures-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("no directory");
    for text in ["first", "second"] {
        let mut file = new_file(&dir, "20260101-120000").expect("no file");
        file.write_all(text.as_bytes()).expect("not written");
    }
    let read = |n: u32| std::fs::read_to_string(dir.join(format!("20260101-120000-{n}.txt")));
    let kept = (read(1).ok(), read(2).ok());
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(kept, (Some("first".into()), Some("second".into())));
}

/// `seconds` of silence: 8 kHz, mono, 16 bit (16 000 bytes a second).
pub(crate) fn silent_wav(seconds: u32) -> Vec<u8> {
    let rate = 8000u32;
    let data = rate * 2 * seconds;
    let mut wav = Vec::with_capacity(44 + data as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data.to_le_bytes());
    wav.resize(44 + data as usize, 0);
    wav
}

/// A local server that answers every request with one WAV: the stream URL
/// and the server's other calls alike (those answers are no Subsonic
/// response, but they show that the server is there). It can go away (its
/// port refuses connections, and streams on their way are cut off) and come
/// back on the same port, send streams at twice their pace instead of at
/// once, as over a real network, answer with text instead of sound or as a
/// proxy whose server is gone, and give similar songs once it is told to.
pub(crate) struct Server {
    pub(crate) url: String,
    up: Arc<AtomicBool>,
    listening: Arc<AtomicBool>,
    paced: Arc<AtomicBool>,
    not_audio: Arc<AtomicBool>,
    bad_gateway: Arc<AtomicBool>,
    lower: Arc<std::sync::Mutex<Lower>>,
    from_anywhere: Arc<AtomicBool>,
    /// How many of the smaller files are on their way.
    being_sent: Arc<AtomicUsize>,
    /// The songs similar to any, by id; asked for them, it waits while they
    /// are held.
    similar: Arc<std::sync::Mutex<Vec<String>>>,
    similar_held: Arc<AtomicBool>,
    /// The first line of every request (with its query: the test's own login).
    requests: Arc<std::sync::Mutex<Vec<String>>>,
}

/// The state of the smaller files a Server is asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Lower {
    /// Made while they are sent: no length, and always from the start.
    BeingMade,
    /// BeingMade, and the server stops halfway.
    Cut,
    Ready,
    /// The server cannot make them, and says so.
    Broken,
}

impl Server {
    pub(crate) fn start(wav: Vec<u8>) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").expect("no local port");
        let port = listener.local_addr().expect("no local address").port();
        let server = Server {
            url: format!("http://127.0.0.1:{port}"),
            up: Arc::new(AtomicBool::new(true)),
            listening: Arc::new(AtomicBool::new(true)),
            paced: Arc::new(AtomicBool::new(false)),
            not_audio: Arc::new(AtomicBool::new(false)),
            bad_gateway: Arc::new(AtomicBool::new(false)),
            lower: Arc::new(std::sync::Mutex::new(Lower::Ready)),
            from_anywhere: Arc::new(AtomicBool::new(false)),
            being_sent: Arc::default(),
            similar: Arc::default(),
            similar_held: Arc::new(AtomicBool::new(false)),
            requests: Arc::default(),
        };
        let up = server.up.clone();
        let listening = server.listening.clone();
        let paced = server.paced.clone();
        let not_audio = server.not_audio.clone();
        let bad_gateway = server.bad_gateway.clone();
        let lower = server.lower.clone();
        let from_anywhere = server.from_anywhere.clone();
        let being_sent = server.being_sent.clone();
        let similar = server.similar.clone();
        let similar_held = server.similar_held.clone();
        let requests = server.requests.clone();
        let wav: Arc<[u8]> = wav.into();
        std::thread::spawn(move || {
            let mut listener = Some(listener);
            loop {
                let want = up.load(Ordering::SeqCst);
                if want && listener.is_none() {
                    listener = TcpListener::bind(("127.0.0.1", port)).ok();
                } else if !want {
                    listener = None;
                }
                listening.store(listener.is_some(), Ordering::SeqCst);
                let accepted = listener.as_ref().and_then(|listener| {
                    let _ = listener.set_nonblocking(true);
                    listener.accept().ok()
                });
                let Some((mut stream, _)) = accepted else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let (wav, up, requests) = (wav.clone(), up.clone(), requests.clone());
                let paced = paced.load(Ordering::SeqCst);
                let not_audio = not_audio.load(Ordering::SeqCst);
                let bad_gateway = bad_gateway.load(Ordering::SeqCst);
                let lower = *lower.lock().expect("lower");
                let from_anywhere = from_anywhere.load(Ordering::SeqCst);
                let being_sent = being_sent.clone();
                let (similar, similar_held) = (similar.clone(), similar_held.clone());
                std::thread::spawn(move || {
                    let request = read_request(&mut stream, &requests);
                    if bad_gateway {
                        let _ = stream.write_all(
                            b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        return;
                    }
                    if request.contains("/getSimilarSongs") {
                        while similar_held.load(Ordering::SeqCst) {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        let ids = similar.lock().map(|ids| ids.clone()).unwrap_or_default();
                        if !ids.is_empty() {
                            return give_similar(stream, &ids);
                        }
                    }
                    if from_anywhere && request.contains("/getOpenSubsonicExtensions") {
                        return give(
                            stream,
                            r#""openSubsonicExtensions":[{"name":"transcodeOffset","versions":[1]}]"#,
                        );
                    }
                    if request.contains("maxBitRate=") {
                        match lower {
                            Lower::BeingMade if from_anywhere => {
                                let whole = wav.len() as u32 / 16_000;
                                let rest = silent_wav(whole - time_offset(&request));
                                being_sent.fetch_add(1, Ordering::SeqCst);
                                give_made(stream, &rest, paced);
                                being_sent.fetch_sub(1, Ordering::SeqCst);
                                return;
                            }
                            Lower::BeingMade | Lower::Cut => {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 200 OK\r\nContent-Type: audio/x-wav\r\n\
                                      Accept-Ranges: none\r\nConnection: close\r\n\r\n",
                                );
                                let cut = if lower == Lower::Cut { 2 } else { 1 };
                                let _ = stream.write_all(&wav[..wav.len() / cut]);
                                return;
                            }
                            Lower::Broken => {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                                      Content-Length: 2\r\nConnection: close\r\n\r\n{}",
                                );
                                return;
                            }
                            Lower::Ready => {}
                        }
                    }
                    answer(stream, &request, &wav, &up, paced, not_audio);
                });
            }
        });
        server
    }

    /// The server goes away or comes back; returns once its port follows.
    pub(crate) fn set_up(&self, up: bool) {
        self.up.store(up, Ordering::SeqCst);
        let start = Instant::now();
        while self.listening.load(Ordering::SeqCst) != up
            && start.elapsed() < Duration::from_secs(2)
        {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Streams from now on come at twice their pace.
    pub(crate) fn set_paced(&self, paced: bool) {
        self.paced.store(paced, Ordering::SeqCst);
    }

    /// Answers from now on are text, not sound.
    pub(crate) fn set_not_audio(&self, not_audio: bool) {
        self.not_audio.store(not_audio, Ordering::SeqCst);
    }

    /// Answers from now on are those of a proxy whose server is gone.
    pub(crate) fn set_bad_gateway(&self, bad_gateway: bool) {
        self.bad_gateway.store(bad_gateway, Ordering::SeqCst);
    }

    /// The smaller files asked for from now on are in this state.
    pub(crate) fn set_lower(&self, lower: Lower) {
        *self.lower.lock().expect("lower") = lower;
    }

    /// The server has the transcodeOffset extension: smaller files that are
    /// BeingMade begin at the second asked for. One that is Ready stands for
    /// the original given instead: it begins at the start all the same.
    pub(crate) fn set_from_anywhere(&self) {
        self.from_anywhere.store(true, Ordering::SeqCst);
    }

    pub(crate) fn being_sent(&self) -> usize {
        self.being_sent.load(Ordering::SeqCst)
    }

    /// Songs with these ids are similar to any from now on.
    pub(crate) fn set_similar(&self, ids: &[&str]) {
        *self.similar.lock().expect("similar songs") =
            ids.iter().map(|id| id.to_string()).collect();
    }

    /// Requests for similar songs wait for their answer, or get it now.
    pub(crate) fn hold_similar(&self, held: bool) {
        self.similar_held.store(held, Ordering::SeqCst);
    }

    /// The first lines of the requests that came so far.
    pub(crate) fn requests(&self) -> Vec<String> {
        self.requests.lock().map(|r| r.clone()).unwrap_or_default()
    }
}

/// The request, its first line noted in `requests`.
fn read_request(stream: &mut TcpStream, requests: &std::sync::Mutex<Vec<String>>) -> String {
    let mut request = [0u8; 4096];
    let read = stream.read(&mut request).unwrap_or(0);
    let request = String::from_utf8_lossy(&request[..read]).into_owned();
    if let (Some(first), Ok(mut requests)) = (request.lines().next(), requests.lock()) {
        requests.push(first.to_owned());
    }
    request
}

/// The Subsonic answer to getSimilarSongs: the songs `ids`.
fn give_similar(stream: TcpStream, ids: &[String]) {
    let songs: Vec<String> = ids
        .iter()
        .map(|id| format!(r#"{{"id":"{id}","title":"{id}"}}"#))
        .collect();
    give(
        stream,
        &format!(r#""similarSongs":{{"song":[{}]}}"#, songs.join(",")),
    );
}

/// A Subsonic answer with `content`.
fn give(mut stream: TcpStream, content: &str) {
    let body = format!(r#"{{"subsonic-response":{{"status":"ok","version":"1.16.1",{content}}}}}"#);
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
}

/// The second a stream is asked for from.
pub(crate) fn time_offset(request: &str) -> u32 {
    let from = request.split_once("timeOffset=").map(|(_, rest)| rest);
    from.and_then(|rest| rest.split(['&', ' ']).next()?.parse().ok())
        .unwrap_or(0)
}

/// `wav` as a server sends what it makes meanwhile: no length and no parts;
/// `paced`, at eight times its pace.
fn give_made(mut stream: TcpStream, wav: &[u8], paced: bool) {
    let head = b"HTTP/1.1 200 OK\r\nContent-Type: audio/x-wav\r\n\
                 Accept-Ranges: none\r\nConnection: close\r\n\r\n";
    if stream.write_all(head).is_err() {
        return;
    }
    for chunk in wav.chunks(16_000) {
        if stream.write_all(chunk).is_err() {
            return;
        }
        if paced {
            std::thread::sleep(Duration::from_millis(125));
        }
    }
}

fn answer(
    mut stream: TcpStream,
    request: &str,
    wav: &[u8],
    up: &AtomicBool,
    paced: bool,
    not_audio: bool,
) {
    let (kind, whole): (&str, &[u8]) = if not_audio {
        ("text/plain", b"This is not a sound.")
    } else {
        ("audio/x-wav", wav)
    };
    // A seek asks for the rest from a byte on ("Range: bytes=N-").
    let from = request
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("range: bytes=")
                .map(str::to_owned)
        })
        .and_then(|range| range.trim_end_matches('-').parse::<usize>().ok())
        .filter(|from| *from < whole.len());
    let body = &whole[from.unwrap_or(0)..];
    let status = match from {
        Some(from) => format!(
            "206 Partial Content\r\nContent-Range: bytes {from}-{}/{}",
            whole.len() - 1,
            whole.len()
        ),
        None => "200 OK\r\nAccept-Ranges: bytes".to_owned(),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    if !paced {
        let _ = stream.write_all(body);
        return;
    }
    // A quarter of a second of sound every eighth of a second, until the
    // server goes: then the rest never comes.
    for chunk in body.chunks(4000) {
        if !up.load(Ordering::SeqCst) || stream.write_all(chunk).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_millis(125));
    }
}

/// The directory of the compiled schema, removed when the test ends.
pub(crate) struct Schemas(std::path::PathBuf);

impl Drop for Schemas {
    fn drop(&mut self) {
        // GSettings keeps the file it read open; on Linux it stays
        // readable after the removal.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The app's schema, compiled into a directory of the test, and settings
/// that live in memory. Must run before anything reads a setting.
pub(crate) fn settings_in_memory() -> Schemas {
    let dir = std::env::temp_dir().join(format!("vumi-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("no temporary directory");
    let status = std::process::Command::new("glib-compile-schemas")
        .arg("--targetdir")
        .arg(&dir)
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../data"))
        .status()
        .expect("glib-compile-schemas is missing");
    assert!(status.success(), "the schema does not compile");
    // The library database too: the pages save stars in it.
    // SAFETY: the first thing a test does, before GStreamer, tokio or
    // GSettings start any thread that reads the environment; the tests that
    // touch settings or the environment run one at a time (ONE_AT_A_TIME).
    unsafe {
        std::env::set_var("XDG_DATA_HOME", &dir);
        std::env::set_var("GSETTINGS_SCHEMA_DIR", &dir);
        std::env::set_var("GSETTINGS_BACKEND", "memory");
    }
    Schemas(dir)
}

/// Runs the main loop until `done` holds, at most `limit`.
pub(crate) fn run_until(limit: Duration, done: impl Fn() -> bool) -> bool {
    let context = glib::MainContext::default();
    let start = Instant::now();
    while start.elapsed() < limit {
        while context.iteration(false) {}
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    done()
}
