//! Remembers the albums that played lately, newest first, each with the song
//! and the second it stopped at: the Start page resumes from there. Only
//! albums started as albums count (player::QueueOf::Album); radio, playlists
//! and other lists of songs leave the history as it is.
//! Saved when the song changes, on pause, when the player leaves a track by
//! hand (another album, Stop), when the app closes and when the session ends;
//! not every second, so the disk stays quiet.
//! The whole play queue, whatever it was started as, is kept in the library
//! database at the same moments, for the next start (Player::restore).

use gtk::gio;
use gtk::glib::variant::ToVariant;
use gtk::prelude::*;
use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use crate::library::{self, SavedQueue};
use crate::player;

/// The settings key; one (album, song, seconds) entry per album.
const KEY: &str = "played-albums";

/// How many albums are remembered: as many as "Continue Listening" shows.
pub(crate) const SIZE: usize = 10;

/// Where playback of one album stopped.
pub(crate) struct Played {
    pub(crate) album_id: String,
    pub(crate) song_id: String,
    pub(crate) seconds: u32,
}

/// The albums that played lately, newest first.
pub(crate) fn history() -> Vec<Played> {
    read(&crate::settings())
        .into_iter()
        .map(|(album_id, song_id, seconds)| Played {
            album_id,
            song_id,
            seconds,
        })
        .collect()
}

/// Starts saving whenever the player changes. Call once, at startup.
pub(crate) fn watch() {
    let settings = crate::settings();
    let player = player::get();
    {
        let settings = settings.clone();
        player.connect_changed(move || {
            save(&settings);
            if keep_queue() {
                crate::runtime().spawn_blocking(write_queues);
            }
        });
    }
    // Leaving a track by hand: where it was, read just before the player moves
    // on; the change that follows knows only the new track.
    player.connect_leaving(move |song, seconds| {
        if player::get().is_album_song(song) {
            remember(&settings, song, seconds);
        }
    });
}

/// Saves when the process is told to end (SIGTERM, as when the session ends),
/// then calls `quit`.
pub(crate) fn save_on_terminate(quit: impl Fn() + 'static) {
    use tokio::signal::unix::{SignalKind, signal};
    // Watched from here on: a SIGTERM before this would end the process
    // without saving.
    let terminate = {
        let _runtime = crate::runtime().enter();
        signal(SignalKind::terminate())
    };
    let Ok(mut terminate) = terminate else {
        eprintln!("Could not watch for SIGTERM");
        return;
    };
    let (told, heard) = tokio::sync::oneshot::channel();
    crate::runtime().spawn(async move {
        terminate.recv().await;
        let _ = told.send(());
    });
    // Back on the main thread, where the player lives.
    gtk::glib::spawn_future_local(async move {
        if heard.await.is_ok() {
            save_now();
            quit();
        }
    });
}

/// Saves right away and makes sure it reaches the disk (the app is closing).
pub(crate) fn save_now() {
    save(&crate::settings());
    gio::Settings::sync();
    keep_queue();
    write_queues();
}

/// The queues waiting to be written, by account: of each only the newest.
static QUEUES: Mutex<BTreeMap<String, SavedQueue<String>>> = Mutex::new(BTreeMap::new());

/// Has the player's queue wait for write_queues; false if there is none to keep.
fn keep_queue() -> bool {
    let Some((server, queue)) = player::get().queue_to_save() else {
        return false;
    };
    let mut queues = QUEUES.lock().unwrap_or_else(PoisonError::into_inner);
    queues.insert(server, queue);
    true
}

/// Writes the queues that wait, one call at a time, so that an older one never
/// lands over a newer. Blocks: on a worker thread, but for the end of the app.
fn write_queues() {
    static WRITING: Mutex<()> = Mutex::new(());
    let _alone = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let queues = std::mem::take(&mut *QUEUES.lock().unwrap_or_else(PoisonError::into_inner));
    for (server, queue) in queues {
        if let Err(e) = library::save_queue(&server, &queue) {
            eprintln!("Could not save the queue: {e}");
        }
    }
}

/// Logging out: the queue of the account `server` does not come back.
pub(crate) fn forget_queue(server: String) {
    let none = SavedQueue {
        songs: Vec::new(),
        position: 0,
        seconds: 0,
        album_id: None,
    };
    QUEUES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(server, none);
    crate::runtime().spawn_blocking(write_queues);
}

fn read(settings: &gio::Settings) -> Vec<(String, String, u32)> {
    settings.value(KEY).get().unwrap_or_default()
}

fn save(settings: &gio::Settings) {
    let player = player::get();
    // Only while a track is in progress (playing or paused). After an error or
    // the end of the queue there is no position any more, and saving 0 would
    // lose the real point to resume from. A track just started counts once it
    // plays: one that never comes (the server gone) leaves no trace.
    if !player.is_active() || player.is_starting() {
        return;
    }
    let Some(song) = player.current() else {
        return;
    };
    if !player.is_album_song(&song) {
        return;
    }
    remember(settings, &song, player.resume_position().unwrap_or(0.0));
}

/// Puts the album of `song` first, at `song` and `seconds`; its older entry
/// goes.
fn remember(settings: &gio::Settings, song: &subsonic::Song, seconds: f64) {
    // A song without an album cannot be resumed from the card.
    let Some(album_id) = song.album_id.as_deref().filter(|id| !id.is_empty()) else {
        return;
    };
    let old = read(settings);
    let mut played = old.clone();
    played.retain(|(album, _, _)| album != album_id);
    played.insert(0, (album_id.to_owned(), song.id.clone(), seconds as u32));
    played.truncate(SIZE);
    // Unchanged (saved twice in the same second, say): nothing is written.
    if played != old {
        let _ = settings.set_value(KEY, &played.to_variant());
    }
}

#[cfg(test)]
pub(crate) mod tests {
    //! Where an album stopped is remembered when the player leaves it by hand,
    //! and only albums started as albums go into the history. With a real
    //! playbin: playbin_tests.rs runs it.
    use super::*;
    use crate::playbin_tests::{Server, run_until, silent_wav};
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    fn song(id: &str, album: &str) -> subsonic::Song {
        subsonic::Song {
            id: id.into(),
            title: id.into(),
            album: Some(album.into()),
            album_id: Some(album.into()),
            duration: Some(30),
            ..Default::default()
        }
    }

    /// A queue started as the album `id`.
    fn album(id: &str) -> player::QueueOf {
        player::QueueOf::Album(id.into())
    }

    /// The whole history, to compare before and after.
    fn snapshot() -> Vec<(String, String, u32)> {
        history()
            .into_iter()
            .map(|played| (played.album_id, played.song_id, played.seconds))
            .collect()
    }

    /// The song and the second remembered for `album`.
    fn remembered(album: &str) -> Option<(String, u32)> {
        history()
            .into_iter()
            .find(|played| played.album_id == album)
            .map(|played| (played.song_id, played.seconds))
    }

    pub(crate) fn only_albums_played_as_albums_go_into_the_history_and_keep_their_place(
        failures: &mut Vec<String>,
    ) {
        let server = Server::start(silent_wav(30));
        let client = subsonic::Client::new(&server.url, "user", "password");
        let player = player::get();
        watch();
        let long = Duration::from_secs(15);
        let played_for = |seconds: f64| {
            run_until(long, || {
                player.is_playing() && player.position_secs().unwrap_or(0.0) >= seconds
            })
        };

        // "Resume" on the Last Played card, then at once another album: the
        // first one keeps the second it was resumed at.
        player.play_from(
            client.clone(),
            vec![song("a1", "A"), song("a2", "A")].into(),
            1,
            20.0,
            album("A"),
        );
        player.play(client.clone(), vec![song("b1", "B")].into(), 0, album("B"));
        if remembered("A") != Some(("a2".into(), 20)) {
            failures.push(format!(
                "resumed and left at once: A is {:?}",
                remembered("A")
            ));
        }

        // Another album by hand, without a pause, after two seconds and more.
        assert!(played_for(2.3), "B did not play");
        player.play(client.clone(), vec![song("c1", "C")].into(), 0, album("C"));
        if !remembered("B").is_some_and(|(id, seconds)| id == "b1" && seconds >= 2) {
            failures.push(format!("another album started: B is {:?}", remembered("B")));
        }

        // A click on another album's track with the server gone: it never
        // plays, so the history stays as it is.
        assert!(played_for(0.5), "C did not play");
        let before = snapshot();
        server.set_up(false);
        player.play(client.clone(), vec![song("g1", "G")].into(), 0, album("G"));
        let failed = run_until(long, || {
            player.failure().is_some() && player.current().is_some_and(|s| s.id == "c1")
        });
        if !failed || snapshot() != before {
            failures.push(format!(
                "a track that never played: back to c1 {failed}, history {:?}",
                snapshot()
            ));
        }
        server.set_up(true);
        player.play(client.clone(), vec![song("c1", "C")].into(), 0, album("C"));

        // Stop (MPRIS) after two seconds and more.
        assert!(played_for(2.3), "C did not play");
        player.stop();
        if !remembered("C").is_some_and(|(id, seconds)| id == "c1" && seconds >= 2) {
            failures.push(format!("stopped: C is {:?}", remembered("C")));
        }

        // SIGTERM (the session ends) after two seconds and more.
        player.play(client.clone(), vec![song("d1", "D")].into(), 0, album("D"));
        assert!(played_for(2.3), "D did not play");
        let quit = Rc::new(Cell::new(false));
        save_on_terminate({
            let quit = quit.clone();
            move || quit.set(true)
        });
        let sent = std::process::Command::new("kill")
            .args(["-TERM", &std::process::id().to_string()])
            .status()
            .expect("kill is missing");
        assert!(sent.success(), "SIGTERM was not sent");
        assert!(run_until(long, || quit.get()), "SIGTERM did not quit");
        if !remembered("D").is_some_and(|(id, seconds)| id == "d1" && seconds >= 2) {
            failures.push(format!("SIGTERM: D is {:?}", remembered("D")));
        }

        // A radio of three albums, skipped through by hand: the history of
        // played albums stays as it is.
        player.stop();
        let before = snapshot();
        player.play(
            client.clone(),
            vec![song("r1", "R1"), song("r2", "R2"), song("r3", "R3")].into(),
            0,
            player::QueueOf::Songs,
        );
        for id in ["r1", "r2", "r3"] {
            if id != "r1" {
                player.next();
            }
            assert!(
                run_until(long, || player.is_playing()
                    && player.current().is_some_and(|s| s.id == id)
                    && player.position_secs().unwrap_or(0.0) >= 0.5),
                "{id} did not play"
            );
        }
        player.stop();
        if snapshot() != before {
            failures.push(format!("a radio changed the history: {:?}", snapshot()));
        }

        // An album with a song of another album added to the queue: only the
        // album goes into the history.
        player.play(client.clone(), vec![song("e1", "E")].into(), 0, album("E"));
        assert!(played_for(0.5), "E did not play");
        player.enqueue(client.clone(), song("f1", "F"));
        player.next();
        assert!(
            run_until(long, || player.is_playing()
                && player.current().is_some_and(|s| s.id == "f1")
                && player.position_secs().unwrap_or(0.0) >= 0.5),
            "f1 did not play"
        );
        player.stop();
        if remembered("E").is_none() || remembered("F").is_some() {
            failures.push(format!(
                "an added song: E is {:?}, F is {:?}",
                remembered("E"),
                remembered("F")
            ));
        }

        // Twenty volume steps (a slider drag): the listeners of track and
        // state changes hear nothing of them, and the setting, which rewrites
        // the whole settings file, is written after the steps, not at each.
        let settings = crate::settings();
        let changes = Rc::new(Cell::new(0));
        let counted = changes.clone();
        let listener = player.connect_changed(move || counted.set(counted.get() + 1));
        let saved = settings.double("volume");
        for step in 1..=20 {
            player.set_volume(0.3 + 0.01 * f64::from(step));
        }
        if changes.get() != 0 {
            failures.push(format!(
                "volume steps told {} change listeners",
                changes.get()
            ));
        }
        if settings.double("volume") != saved {
            failures.push("the volume was written at every step".into());
        }
        if !run_until(Duration::from_secs(2), || {
            (settings.double("volume") - 0.5).abs() < 1e-9
        }) {
            failures.push("the volume was not written after the steps".into());
        }
        player.disconnect(listener);
    }

    pub(crate) fn a_queue_comes_back_stopped_where_it_was(failures: &mut Vec<String>) {
        let server = Server::start(silent_wav(30));
        let client = subsonic::Client::new(&server.url, "user", "password");
        let account = client.server_key();
        let player = player::get();
        let long = Duration::from_secs(15);
        let songs = [song("q1", "Q"), song("q2", "Q"), song("q3", "Q")];
        library::save_songs(&account, &songs).expect("the songs are not stored");
        let kept = || {
            let queue = library::load_queue(&account).ok()??;
            let ids: Vec<String> = queue.songs.into_iter().map(|song| song.id).collect();
            Some((ids.join(" "), queue.position, queue.seconds))
        };
        let current = || player.current().map(|song| song.id).unwrap_or_default();

        // A list of songs, left paused in its second song.
        player.play_from(
            client.clone(),
            songs.to_vec().into(),
            1,
            12.0,
            player::QueueOf::Songs,
        );
        assert!(
            run_until(long, || player.is_playing()
                && player.position_secs().is_some_and(|at| at >= 12.3)),
            "q2 did not play"
        );
        player.toggle_pause();
        if !run_until(long, || kept() == Some(("q1 q2 q3".into(), 1, 12))) {
            failures.push(format!("kept after a pause: {:?}", kept()));
        }

        // Paused before the player has heard that a jump has landed: the music
        // had gone on from there meanwhile.
        player.toggle_pause();
        run_until(long, || player.is_playing());
        player.seek(5.0);
        std::thread::sleep(Duration::from_millis(2500));
        player.toggle_pause();
        run_until(Duration::from_secs(1), || false);
        let at = player.position_secs().unwrap_or(0.0) as u32;
        if at < 7 || kept() != Some(("q1 q2 q3".into(), 1, at)) {
            failures.push(format!("kept {:?} after a jump, at {at} s", kept()));
        }
        player.seek(12.0);
        run_until(Duration::from_secs(1), || false);

        // The next start: the player is new, the queue comes back, and nothing
        // is asked of the server until Play.
        player.reset();
        let asked = server.requests().len();
        player.restore(account.clone(), Some(client.clone()));
        let back = run_until(long, || current() == "q2");
        run_until(Duration::from_millis(500), || false);
        if !back || player.is_active() || player.resume_position() != Some(12.0) {
            failures.push(format!(
                "restored: {:?}, active {}, at {:?}",
                current(),
                player.is_active(),
                player.resume_position()
            ));
        }
        // Previous goes to the start of the song, as while it plays.
        player.previous();
        if current() != "q2" || player.is_active() || player.resume_position() != Some(0.0) {
            failures.push(format!(
                "Previous after a start: {:?}, active {}, at {:?}",
                current(),
                player.is_active(),
                player.resume_position()
            ));
        }
        player.seek(12.0);
        player.toggle_pause();
        let goes_on = run_until(long, || {
            player.is_playing() && player.position_secs().is_some_and(|at| at >= 12.3)
        });
        if !goes_on || current() != "q2" {
            failures.push(format!(
                "Play: {:?} at {:?}",
                current(),
                player.position_secs()
            ));
        }

        // Its current song removed: the next one waits, still without the server.
        player.toggle_pause();
        run_until(long, || kept().is_some_and(|kept| kept.1 == 1));
        player.reset();
        let asked_before = server.requests().len();
        player.restore(account.clone(), Some(client.clone()));
        run_until(long, || current() == "q2");
        player.remove(1);
        player.enqueue(client.clone(), song("q1", "Q"));
        run_until(Duration::from_millis(500), || false);
        let ids: Vec<String> = player.queue().iter().map(|song| song.id.clone()).collect();
        if ids != ["q1", "q3", "q1"] || current() != "q3" || player.is_active() {
            failures.push(format!("changed after the start: {ids:?}, {:?}", current()));
        }
        if asked == 0 || server.requests().len() != asked_before {
            failures.push("a queue that waits asked the server".into());
        }

        // Something else played first: the old queue stays away.
        player.reset();
        player.restore(account.clone(), Some(client.clone()));
        player.play(client.clone(), vec![song("n1", "N")].into(), 0, album("N"));
        run_until(Duration::from_millis(500), || false);
        if current() != "n1" {
            failures.push(format!("over what plays came {:?}", current()));
        }

        // Logged out: nothing comes back.
        player.reset();
        forget_queue(account.clone());
        if !run_until(long, || kept().is_none()) {
            failures.push(format!("after logging out: {:?}", kept()));
        }
    }
}
