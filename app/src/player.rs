//! Playback engine: one GStreamer playbin for the whole app, plus the play queue.
//! It lives on the GTK main thread; GStreamer does the heavy work on its own threads
//! and reports back through its bus, which the GTK main loop watches.
//! Widgets that show the playback state register with connect_changed().

use gettextrs::gettext;
use gst::prelude::*;
use gstreamer as gst;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::library::SavedQueue;

/// What the player is doing. Paused and Ended look alike (nothing sounds),
/// but act differently: Play resumes a paused track and restarts an ended queue.
#[derive(Clone, Debug, PartialEq)]
enum State {
    /// Nothing has been played yet.
    Idle,
    Playing,
    Paused,
    /// The queue of the last run is back (restore). Nothing of it is loaded:
    /// Play goes on from where it was.
    Restored,
    /// The queue played to its end.
    Ended,
    /// Playback failed; the text is shown to the user.
    Failed(String),
}

pub(crate) struct Player {
    playbin: gst::Element,
    queue: RefCell<Rc<[subsonic::Song]>>,
    /// The album the queue was started as (QueueOf::Album), if it was.
    queue_album: RefCell<Option<String>>,
    position: Cell<usize>,
    state: RefCell<State>,
    client: RefCell<Option<subsonic::Client>>,
    /// Called after every change of track or state.
    listeners: Listeners<dyn Fn()>,
    /// Shows playback errors to the user (a toast in the window).
    error_handler: RefCell<Option<ErrorHandler>>,
    /// The listen in progress, for scrobbling.
    listen: RefCell<Option<Listen>>,
    /// The once-a-second listen timer; it runs only while a track plays.
    listen_timer: RefCell<Option<gst::glib::SourceId>>,
    /// Whether the server takes live playback reports (OpenSubsonic
    /// playbackReport): None until asked, Some(false) while asking and when
    /// it does not.
    report_support: Cell<Option<bool>>,
    /// The ReplayGain mode the audio filter was built for.
    replay_gain_mode: Cell<Option<u32>>,
    /// Volume as on the slider (0 to 1); GStreamer gets its cube.
    volume: Cell<f64>,
    /// Told about every change of the volume, and only of it (the sidebar
    /// card, MPRIS): the listeners of track and state changes have nothing
    /// to do with the many steps of a slider drag.
    volume_listeners: Listeners<dyn Fn(f64)>,
    /// The volume waits to be written (VOLUME_SAVE_DELAY).
    volume_save: RefCell<Option<gst::glib::SourceId>>,
    /// Told about every jump of the position, with the new position in
    /// seconds (MPRIS sends Seeked, the sidebar card moves its slider).
    seek_listeners: Listeners<dyn Fn(f64)>,
    /// Called with the track in progress and the second it is at, just before
    /// the player leaves it by hand (another queue, Stop): the change that
    /// follows no longer knows where it was.
    leave_listeners: Listeners<LeaveListener>,
    /// Counts the user's commands (play, stop, changes to the queue). Requests
    /// to the server remember it; an answer for an older command is dropped.
    command: Cell<u64>,
    /// Endless Radio is asking the server; one request at a time.
    radio_asking: Cell<bool>,
    /// The queue Endless Radio last wanted songs for.
    radio_queue: RefCell<Option<Rc<[subsonic::Song]>>>,
    /// The queue has ended and waits for Endless Radio, until a track loads, a
    /// jump or Stop. True: the last track was removed, so the place in the
    /// queue is already that of the next one.
    radio_waits: Cell<Option<bool>>,
    /// Where to jump once the new track is ready (resuming playback), and,
    /// after a failed stream, where Play goes on from.
    pending_seek: Cell<Option<f64>>,
    /// A stream has failed and the server is being asked whether it is still
    /// there (stream_failed); what the user is told waits for the answer.
    checking: Cell<bool>,
    /// Stopped because the server could not be reached (server_gone): the
    /// track waits for the connection, Play goes on once it is back.
    waits_for_server: Cell<bool>,
    /// Play after a failed stream: the track's listen goes on (begin_listen).
    continue_listen: Cell<bool>,
    /// The queue as it was before the user started another track, kept until
    /// that track plays: if the server turns out to be gone, it comes back.
    undo: RefCell<Option<Undo>>,
    /// The user's last command was this step in the queue: if the server turns
    /// out to be gone, the nearest downloaded track is played instead.
    step: Cell<Option<Step>>,
    /// A jump by hand on its way: where the track was before it. If the
    /// stream fails before the jump lands (the server gone), the track stays
    /// there.
    jumped_from: Cell<Option<f64>>,
    /// Where a jump on its way goes: until it lands, GStreamer says 0 or
    /// nothing.
    jumping_to: Cell<Option<f64>>,
    /// The next track loads as the original file, whatever the quality set:
    /// the server failed to make a smaller one (open_original).
    original: Cell<bool>,
    /// Since when a jump waits for a stream that cannot be sought yet
    /// (open_at): nothing sounds, and GStreamer has nothing to pause.
    seek_wait: Cell<Option<Instant>>,
    /// The second of the track at which its stream begins, if the server can
    /// begin it anywhere (transcodeOffset, only in lower quality): a jump then
    /// opens another stream. GStreamer counts from the start of the stream.
    stream_start: Cell<Option<u32>>,
    /// When the last jump to another stream came (open_from).
    last_jump: Cell<Option<Instant>>,
    /// The user was told that the quality is lower on this network.
    told_metered: Cell<bool>,
    /// Gapless: the next track (its id and address), read by GStreamer's
    /// about-to-finish signal (on its own thread) to start it without a gap.
    next_uri: Arc<Mutex<Option<(String, String)>>>,
    /// Set by about-to-finish to the id of the track it queued: the StreamStart
    /// that follows then means "that track has begun".
    switched_to: Arc<Mutex<Option<String>>>,
    /// Keeps the bus watch alive for as long as the player exists.
    _bus_watch: gst::bus::BusWatchGuard,
}

thread_local! {
    static PLAYER: OnceCell<Rc<Player>> = const { OnceCell::new() };
}

/// The queue and the place in it before the user started another track
/// (Player::undo).
struct Undo {
    queue: Rc<[subsonic::Song]>,
    queue_album: Option<String>,
    position: usize,
    /// Where the track was: Play goes on from there.
    resume: Option<f64>,
    state: State,
    /// Its listen, which goes on with it.
    listen: Option<Listen>,
}

/// Shows a playback error to the user.
type ErrorHandler = Box<dyn Fn(&str)>;
/// Told the track and the second it was at when the player leaves it by hand.
type LeaveListener = dyn Fn(&subsonic::Song, f64);

/// The callbacks of one kind, each with an id that removes it again.
struct Listeners<F: ?Sized> {
    list: RefCell<Vec<(u64, Rc<F>)>>,
    next: Cell<u64>,
}

impl<F: ?Sized> Listeners<F> {
    fn new() -> Self {
        Listeners {
            list: RefCell::new(Vec::new()),
            next: Cell::new(0),
        }
    }

    fn add(&self, f: Rc<F>) -> u64 {
        let id = self.next.get();
        self.next.set(id + 1);
        self.list.borrow_mut().push((id, f));
        id
    }

    fn remove(&self, id: u64) {
        self.list
            .borrow_mut()
            .retain(|(listener, _)| *listener != id);
    }

    /// Calls `call` with each callback. It goes through a copy of the list:
    /// a callback may add or remove callbacks (a page that a change of the
    /// player closes removes its own).
    fn each(&self, call: impl Fn(&F)) {
        let list: Vec<Rc<F>> = self.list.borrow().iter().map(|(_, f)| f.clone()).collect();
        for f in list {
            call(&f);
        }
    }
}

/// How long the volume has to stay put before it is written to the settings:
/// each write replaces the whole settings file (in Flatpak a key file), on
/// the main thread, and a slider drag is many steps.
const VOLUME_SAVE_DELAY: Duration = Duration::from_millis(500);

/// Of jumps in quick succession only the first and the last open a stream: one
/// that comes sooner than this after another waits as long for the next
/// (Player::open_from). The server makes every stream to its end.
const NEXT_JUMP_DELAY: Duration = Duration::from_millis(300);
/// How often a stream that cannot be sought yet is opened again, and for how
/// long, before the original file takes its place (Player::open_at).
const REOPEN_DELAY: Duration = Duration::from_secs(1);
const REOPEN_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 4 } else { 30 });

/// The whole second to begin `song` at for `seconds`: the server takes no
/// fractions, and at the very end there would be nothing to play.
fn whole_second(song: &subsonic::Song, seconds: f64) -> u32 {
    let last = song.duration.map_or(u32::MAX, |d| d.saturating_sub(1));
    (seconds.max(0.0) as u32).min(last)
}

/// What a queue is started as. Only the songs of an album started as that
/// album go into the history of played albums (resume.rs); radio, playlists,
/// Favorites and other lists of songs leave it as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum QueueOf {
    /// The songs of the album with this id.
    Album(String),
    /// Any other list of songs.
    Songs,
}

/// The one player of the app, created on first use.
pub(crate) fn get() -> Rc<Player> {
    PLAYER.with(|cell| cell.get_or_init(Player::new).clone())
}

impl Player {
    fn new() -> Rc<Self> {
        gst::init().expect("GStreamer could not start");
        let playbin = gst::ElementFactory::make("playbin")
            .build()
            .expect("GStreamer playbin is missing");
        let bus = playbin.bus().expect("playbin has a bus");

        // A stream waits as long for the server as the other requests do
        // (subsonic::ANSWER_TIMEOUT), not GStreamer's own 15 seconds: a
        // server waking its disks is slow, not gone. A stream over https, or
        // with an API key, follows no redirect: one to http would send the
        // login unencrypted, one to another server would give it the key (the
        // client has already found where harmless ones lead).
        playbin.connect("source-setup", false, |values| {
            if let Ok(source) = values[1].get::<gst::Element>()
                && source.has_property("timeout")
            {
                source.set_property("timeout", subsonic::ANSWER_TIMEOUT.as_secs() as u32);
                let address = source
                    .property::<Option<String>>("location")
                    .unwrap_or_default();
                let stays = address.starts_with("https:") || address.contains("apiKey=");
                source.set_property("automatic-redirect", !stays);
                // Asked only about a certificate the computer does not trust.
                source.connect("accept-certificate", false, move |values| {
                    let certificate = values[1].get::<gtk::gio::TlsCertificate>().ok()?;
                    let shown: Option<gst::glib::ByteArray> = certificate.property("certificate");
                    let trusted = crate::certificate::trust().accepted_at(&address);
                    let same = trusted.is_some() && trusted.as_deref() == shown.as_deref();
                    Some(same.to_value())
                });
            }
            None
        });

        // Gapless: a few seconds before a track ends, GStreamer asks for the next
        // one (on its own thread). The address was prepared on the main thread
        // (prepare_next), so the track after starts without any silence.
        let next_uri: Arc<Mutex<Option<(String, String)>>> = Arc::new(Mutex::new(None));
        let switched_to: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        {
            let next_uri = next_uri.clone();
            let switched_to = switched_to.clone();
            playbin.connect("about-to-finish", false, move |values| {
                let playbin = values[0].get::<gst::Element>().ok()?;
                let next = next_uri.lock().ok().and_then(|mut next| next.take());
                if let Some((id, uri)) = next {
                    playbin.set_property("uri", uri.as_str());
                    if let Ok(mut switched) = switched_to.lock() {
                        *switched = Some(id);
                    }
                }
                None
            });
        }

        // Offline the queue passes over what is not downloaded.
        crate::reconnect::watch_offline(|_| {
            get().order_changed();
            true
        });

        Rc::new_cyclic(|weak: &Weak<Player>| {
            let weak = weak.clone();
            let bus_watch = bus
                .add_watch_local(move |_, message| {
                    if let Some(player) = weak.upgrade() {
                        player.on_message(message);
                    }
                    gst::glib::ControlFlow::Continue
                })
                .expect("could not watch the GStreamer bus");

            Player {
                playbin,
                queue: RefCell::new(Vec::new().into()),
                queue_album: RefCell::new(None),
                position: Cell::new(0),
                state: RefCell::new(State::Idle),
                client: RefCell::new(None),
                listeners: Listeners::new(),
                error_handler: RefCell::new(None),
                listen: RefCell::new(None),
                listen_timer: RefCell::new(None),
                report_support: Cell::new(None),
                replay_gain_mode: Cell::new(None),
                volume: Cell::new(saved_volume()),
                volume_listeners: Listeners::new(),
                volume_save: RefCell::new(None),
                seek_listeners: Listeners::new(),
                leave_listeners: Listeners::new(),
                command: Cell::new(0),
                radio_asking: Cell::new(false),
                radio_queue: RefCell::new(None),
                radio_waits: Cell::new(None),
                pending_seek: Cell::new(None),
                checking: Cell::new(false),
                waits_for_server: Cell::new(false),
                continue_listen: Cell::new(false),
                undo: RefCell::new(None),
                step: Cell::new(None),
                jumped_from: Cell::new(None),
                jumping_to: Cell::new(None),
                original: Cell::new(false),
                seek_wait: Cell::new(None),
                stream_start: Cell::new(None),
                last_jump: Cell::new(None),
                told_metered: Cell::new(false),
                next_uri,
                switched_to,
                _bus_watch: bus_watch,
            }
        })
    }

    /// Registers `f`, called after every change; the returned id removes it again.
    pub(crate) fn connect_changed(&self, f: impl Fn() + 'static) -> u64 {
        self.listeners.add(Rc::new(f))
    }

    pub(crate) fn disconnect(&self, id: u64) {
        self.listeners.remove(id);
    }

    /// Sets how playback errors reach the user; the app shows them as toasts.
    pub(crate) fn set_error_handler(&self, f: impl Fn(&str) + 'static) {
        self.error_handler.replace(Some(Box::new(f)));
    }

    /// Hands `message` to the error handler.
    pub(crate) fn tell(&self, message: &str) {
        if let Some(handler) = self.error_handler.borrow().as_ref() {
            handler(message);
        }
    }

    /// Calls `f` with the new position after every jump. Lighter than
    /// connect_changed: nothing else about the player has changed.
    pub(crate) fn connect_seeked(&self, f: impl Fn(f64) + 'static) {
        self.seek_listeners.add(Rc::new(f));
    }

    /// Registers `f`, called with the track in progress and where in it, just
    /// before the player leaves that track by hand (see `leave`).
    pub(crate) fn connect_leaving(&self, f: impl Fn(&subsonic::Song, f64) + 'static) {
        self.leave_listeners.add(Rc::new(f));
    }

    /// The track in progress is about to be left by hand: another queue
    /// replaces this one, or Stop. Tells the listeners where it is, while that
    /// can still be read; after an error or the end of the queue there is no
    /// place to tell.
    fn leave(&self) {
        if !self.is_active() {
            return;
        }
        let (Some(song), Some(seconds)) = (self.current(), self.resume_position()) else {
            return;
        };
        self.leave_listeners
            .each(|listener| listener(&song, seconds));
    }

    fn notify_seeked(&self, seconds: f64) {
        self.seek_listeners.each(|listener| listener(seconds));
    }

    fn notify(&self) {
        self.listeners.each(|listener| listener());
    }

    fn set_state(&self, state: State) {
        self.change_state(state, false);
    }

    /// The paused track plays again. The server hears it here and not in
    /// change_state: a new track goes from Paused to Playing too, and tells of
    /// itself (begin_listen).
    fn resumed(&self) {
        self.set_state(State::Playing);
        self.report("playing", None);
    }

    /// set_state; `waits_for_server` (server_gone) is known to the listeners
    /// along with the new state.
    fn change_state(&self, state: State, waits_for_server: bool) {
        self.waits_for_server.set(waits_for_server);
        let old = self.state.replace(state);
        let report = match (&old, &*self.state.borrow()) {
            (State::Playing, State::Paused) => Some("paused"),
            (State::Playing | State::Paused, State::Ended | State::Failed(_) | State::Idle) => {
                Some("stopped")
            }
            _ => None,
        };
        if let Some(report) = report {
            self.report(report, None);
        }
        self.run_listen_timer(self.is_playing());
        self.notify();
    }

    /// While the server cannot be reached only a downloaded song can play: for
    /// any other says so (the toast of the error handler, nothing stops) and
    /// wakes the attempts to connect. True then.
    fn needs_server(&self, song: Option<&subsonic::Song>) -> bool {
        let connected = self.client.borrow().is_some() && !crate::reconnect::is_offline();
        if connected || song.is_some_and(|song| crate::downloads::file(&song.id).is_some()) {
            return false;
        }
        self.tell(&gettext("Playback needs a connection"));
        crate::reconnect::wake();
        true
    }

    /// needs_server() for the track at `index` of the queue; none is there: no.
    fn needs_server_at(&self, index: usize) -> bool {
        let song = self.queue.borrow().get(index).cloned();
        song.is_some() && self.needs_server(song.as_ref())
    }

    /// Whether the track in progress plays from its file.
    fn plays_file(&self) -> bool {
        self.playbin
            .property::<Option<String>>("current-uri")
            .is_some_and(|address| address.starts_with("file:"))
    }

    /// Where `song` plays from: its file if it is downloaded, else the server,
    /// in the quality set or as the original file, from the second `from` (see
    /// stream_start). None: nowhere now.
    fn address(&self, song: &subsonic::Song, original: bool, from: u32) -> Option<String> {
        if let Some(file) = crate::downloads::file(&song.id) {
            return gst::glib::filename_to_uri(file, None).ok().map(Into::into);
        }
        let quality = crate::quality::of_stream(song).filter(|_| !original);
        let client = self.client.borrow();
        let url = client.as_ref()?.stream_url(&song.id, quality, from);
        url.ok().map(Into::into)
    }

    /// Hands `song` to the playbin, to play from `seconds`: the stream begins
    /// there if it can, else at the start. False: it plays from nowhere now.
    fn set_address(&self, song: &subsonic::Song, original: bool, seconds: f64) -> bool {
        let lower = !original
            && crate::quality::of_stream(song).is_some()
            && crate::downloads::file(&song.id).is_none();
        let start = (lower && self.streams_from_anywhere()).then(|| whole_second(song, seconds));
        let Some(address) = self.address(song, original, start.unwrap_or(0)) else {
            return false;
        };
        self.stream_start.set(start);
        self.playbin.set_property("uri", address.as_str());
        true
    }

    fn streams_from_anywhere(&self) -> bool {
        let client = self.client.borrow();
        client.as_ref().is_some_and(|c| c.streams_from_anywhere())
    }

    /// Stops, remembers the error and tells the user (a track that could not
    /// even be handed to GStreamer; a failed stream goes to stream_failed).
    fn fail(&self, message: String) {
        eprintln!("Playback error: {message}");
        let _ = self.playbin.set_state(gst::State::Null);
        self.set_state(State::Failed(message.clone()));
        self.tell(&message);
        // A stream may fail because the server went away: the main view asks it.
        crate::reconnect::request_failed();
    }

    /// A stream failed: the server went away, or the track cannot be played.
    /// Playback stops where it was, and Play goes on from there. Whether the
    /// server is still there decides what the user is told: unless Vumi
    /// already knows it is not, the server is asked (server_gone, or
    /// track_failed). `same_track`: the error is the current track's own, not
    /// that of a track handed to GStreamer ahead (gapless), which never began.
    /// `before_jump`: where the track was before a jump that failed.
    fn stream_failed(&self, same_track: bool, before_jump: Option<f64>) {
        let play = self.is_playing();
        let at = if same_track {
            before_jump.or_else(|| self.position_secs())
        } else {
            None
        };
        let _ = self.playbin.set_state(gst::State::Null);
        self.seek_wait.set(None);
        // A seek still waiting (resuming) is where the track was meant to be.
        let resume = self
            .pending_seek
            .get()
            .or(at)
            .filter(|seconds| *seconds >= 1.0);
        self.pending_seek.set(resume);
        let opened = self.playbin.property::<Option<String>>("uri");
        if let Some(song) = self.current()
            && crate::downloads::file(&song.id).is_some()
            && self.address(&song, false, 0) == opened
        {
            if crate::downloads::file_is_broken(&song.id) {
                // The server has the song.
                self.continue_listen.set(true);
                self.load_from(self.position.get(), play, resume);
            } else {
                self.track_failed(play);
            }
            return;
        }
        // A track that did not come by itself or by such a step is one the
        // user chose, or it broke off: it waits.
        let step = if same_track {
            self.step.get().filter(|_| self.is_starting())
        } else {
            (repeat_mode() != "track").then_some(Step::Next)
        };
        if crate::reconnect::is_offline() {
            if !self.pass_over(step, play) {
                self.server_gone();
            }
            return;
        }
        let Some(client) = self.client.borrow().clone() else {
            self.track_failed(play);
            return;
        };
        // The main view asks too, at the same time: a server that hangs
        // keeps both waiting for as long as one.
        crate::reconnect::request_failed();
        self.checking.set(true);
        self.set_state(State::Failed(gettext("Could not play the song")));
        let command = self.command.get();
        gst::glib::spawn_future_local(async move {
            // On a new connection, as the main view asks (check_connection).
            let answer = crate::runtime()
                .spawn(async move { client.ping_fresh().await })
                .await;
            let player = get();
            player.checking.set(false);
            // Something was started or stopped meanwhile: that counts now.
            if !player.is_current(command) || player.failure().is_none() {
                player.notify();
                return;
            }
            match answer {
                Ok(Err(e)) if e.is_connection() => {
                    if player.pass_over(step, play) {
                        crate::reconnect::server_lost();
                    } else {
                        player.server_gone();
                    }
                }
                Ok(Err(e)) if e.is_refused_login() => {
                    player.login_refused(&e);
                    // The main view leads to the login page.
                    crate::reconnect::server_lost();
                }
                _ => player.track_failed(play),
            }
        });
    }

    /// The server cannot be reached: the user is told that playing waits for
    /// the connection, and the main view shows the offline state. A track the
    /// user started that never played leaves the queue and the place in it as
    /// they were before.
    fn server_gone(&self) {
        let message = gettext("Playback needs a connection");
        let mut state = State::Failed(message.clone());
        if let Some(undo) = self.undo.take() {
            self.queue.replace(undo.queue);
            self.queue_album.replace(undo.queue_album);
            self.position.set(undo.position);
            self.pending_seek.set(undo.resume);
            self.listen.replace(undo.listen);
            self.prepare_next();
            // Nothing had played yet, or the queue had played to its end: so
            // it stays (Play starts it from the first track). So does a
            // queue from the last run.
            if matches!(undo.state, State::Idle | State::Ended | State::Restored) {
                state = undo.state;
            }
        }
        let waits = matches!(state, State::Failed(_));
        self.change_state(state, waits);
        self.tell(&message);
        crate::reconnect::server_lost();
    }

    /// The server is there, the track is not playable (a broken or missing
    /// file, a format GStreamer cannot read). `play`: it was to sound, not to
    /// wait paused.
    fn track_failed(&self, play: bool) {
        if self.is_lower("uri") {
            self.continue_listen.set(true);
            self.open_original(play, self.pending_seek.get());
            return;
        }
        self.stop_saying(gettext("Could not play the song"));
    }

    /// The server no longer takes the saved login: playback stops, saying so.
    pub(crate) fn login_refused(&self, error: &subsonic::Error) {
        self.checking.set(false);
        self.stop_saying(if matches!(error, subsonic::Error::WrongApiKey) {
            gettext("The saved API key no longer works")
        } else {
            gettext("The saved password no longer works")
        });
    }

    fn stop_saying(&self, message: String) {
        // The queue the user started stays, to go on with the next track.
        self.undo.take();
        self.set_state(State::Failed(message.clone()));
        self.tell(&message);
    }

    /// The user starts another track: the queue and the place in it are kept
    /// until that track plays, unless an earlier start still waits to.
    fn keep_undo(&self) {
        if self.undo.borrow().is_some() {
            return;
        }
        let undo = Undo {
            queue: self.queue.borrow().clone(),
            queue_album: self.queue_album.borrow().clone(),
            position: self.position.get(),
            resume: self.resume_position(),
            state: self.state.borrow().clone(),
            listen: self.listen.borrow().clone(),
        };
        self.undo.replace(Some(undo));
    }

    /// True from the user's start of a track until it plays: its stream may
    /// still fail, and the queue before it come back.
    pub(crate) fn is_starting(&self) -> bool {
        self.undo.borrow().is_some()
    }

    /// True when playback stopped because the server could not be reached:
    /// once it is back, Play goes on (nothing else is wrong).
    pub(crate) fn waits_for_server(&self) -> bool {
        self.waits_for_server.get()
    }

    /// True while a failed stream waits for the server's answer: the error
    /// the user will be told is not known yet.
    pub(crate) fn is_checking(&self) -> bool {
        self.checking.get()
    }

    /// A command that replaces or edits the queue, or picks a track by hand:
    /// an answer to an older request (a radio asked for before it) is dropped
    /// when it arrives. Automatic changes (gapless, the next track after one
    /// ends) and a pause do not count, so a radio asked for near the end of a
    /// track still plays.
    fn new_command(&self) {
        self.command.set(self.command.get() + 1);
        self.continue_listen.set(false);
        self.step.set(None);
    }

    /// Replaces the queue with `songs`, started as `of`, and starts playing
    /// the one at `start`. Offline (`client` may be None) only the downloaded
    /// ones go into the queue.
    pub(crate) fn play(
        &self,
        client: impl Into<Option<subsonic::Client>>,
        songs: Rc<[subsonic::Song]>,
        start: usize,
        of: QueueOf,
    ) {
        self.start_queue(client.into(), songs, start, 0.0, of);
    }

    /// play() from `seconds` of the first track; false if nothing started
    /// (offline).
    fn start_queue(
        &self,
        client: Option<subsonic::Client>,
        songs: Rc<[subsonic::Song]>,
        start: usize,
        seconds: f64,
        of: QueueOf,
    ) -> bool {
        if let Some(client) = client {
            self.client.replace(Some(client));
        }
        if self.needs_server(songs.get(start)) {
            return false;
        }
        let Some((songs, start)) = crate::downloads::playable(songs, start) else {
            return false;
        };
        self.keep_undo();
        self.leave();
        self.new_command();
        self.queue.replace(songs);
        self.queue_album.replace(match of {
            QueueOf::Album(id) => Some(id),
            QueueOf::Songs => None,
        });
        self.load_from(start, true, Some(seconds));
        true
    }

    /// True if the queue was started as the album of `song` (QueueOf::Album):
    /// only then does the song count for the history of played albums.
    pub(crate) fn is_album_song(&self, song: &subsonic::Song) -> bool {
        let album = self.queue_album.borrow();
        album.is_some() && song.album_id.as_deref() == album.as_deref()
    }

    /// Like play(), but starts the track at `seconds` (resuming where playback
    /// stopped).
    pub(crate) fn play_from(
        &self,
        client: impl Into<Option<subsonic::Client>>,
        songs: Rc<[subsonic::Song]>,
        start: usize,
        seconds: f64,
        of: QueueOf,
    ) {
        self.start_queue(client.into(), songs, start, seconds, of);
    }

    /// load(), to start at `seconds`. GStreamer ignores seeks until the track
    /// is ready, so the seek, if one is needed, waits for AsyncDone.
    fn load_from(&self, index: usize, play: bool, seconds: Option<f64>) {
        self.open(index, play, seconds.unwrap_or(0.0));
        if let Some(seconds) = seconds.filter(|seconds| *seconds > 0.0) {
            self.pending_seek.set(Some(seconds));
            // The load has told the listeners about the track at its start;
            // now they learn the second it is going to.
            self.notify();
        }
    }

    fn play_at(&self, index: usize) {
        self.load(index, true);
    }

    /// Makes the track at `index` the current one and plays it; with `play`
    /// false it is loaded but stays paused at its start.
    fn load(&self, index: usize, play: bool) {
        self.open(index, play, 0.0);
    }

    /// load(), the stream beginning at `seconds` where it can.
    fn open(&self, index: usize, play: bool, seconds: f64) {
        // A new track: a seek meant for the previous one must not land here.
        self.pending_seek.set(None);
        self.jumping_to.set(None);
        // Nor may a gapless switch of the previous one move this track on.
        self.forget_switch();
        self.radio_waits.set(None);
        self.seek_wait.set(None);
        let original = self.original.take();
        let song = self.queue.borrow().get(index).cloned();
        let Some(song) = song else {
            // Endless radio: at the end of the queue, songs similar to the last
            // one are added instead of stopping.
            if index > 0 && index == self.queue.borrow().len() && self.can_extend() {
                self.radio_waits.set(Some(index == self.position.get()));
                self.want_similar();
                return;
            }
            // Past the end of the queue: stop. The last track stays current,
            // so it can still be shown and remembered.
            let _ = self.playbin.set_state(gst::State::Null);
            self.set_state(State::Ended);
            return;
        };

        self.position.set(index);
        // Nothing can be fetched while offline: with no downloaded track left
        // this one waits for the server, and Play starts it once it is back.
        // Only steps that come by themselves get here (the end of a track, a
        // removed one); commands by hand stop earlier.
        let connected = self.client.borrow().is_some() && !crate::reconnect::is_offline();
        if !connected && crate::downloads::file(&song.id).is_none() {
            let _ = self.playbin.set_state(gst::State::Null);
            self.server_gone();
            return;
        }
        let _ = self.playbin.set_state(gst::State::Null);
        if !self.set_address(&song, original, seconds) {
            self.fail(gettext("Could not play the song"));
            return;
        }
        self.apply_replay_gain();
        self.apply_volume();
        let target = if play {
            gst::State::Playing
        } else {
            gst::State::Paused
        };
        match self.playbin.set_state(target) {
            Ok(_) => {
                self.set_state(if play { State::Playing } else { State::Paused });
                self.begin_listen();
                if !play {
                    // begin_listen told the server the track is starting.
                    self.report("paused", Some(0));
                }
                self.prepare_next();
                self.extend_ahead();
            }
            // Errors found later (server gone, broken file) arrive on the bus.
            Err(_) => self.fail(gettext("Could not start playback")),
        }
    }

    pub(crate) fn current(&self) -> Option<subsonic::Song> {
        self.queue.borrow().get(self.position.get()).cloned()
    }

    pub(crate) fn is_playing(&self) -> bool {
        *self.state.borrow() == State::Playing
    }

    pub(crate) fn is_paused(&self) -> bool {
        *self.state.borrow() == State::Paused
    }

    /// Playing or paused: the current track is in progress (not ended, not failed).
    pub(crate) fn is_active(&self) -> bool {
        self.is_playing() || self.is_paused()
    }

    /// Whether the queue is somewhere: its current track is in progress, or
    /// waits since the last run.
    pub(crate) fn has_place(&self) -> bool {
        self.is_active() || *self.state.borrow() == State::Restored
    }

    /// The error text when playback has failed, `None` otherwise.
    pub(crate) fn failure(&self) -> Option<String> {
        match &*self.state.borrow() {
            State::Failed(message) => Some(message.clone()),
            _ => None,
        }
    }

    pub(crate) fn client(&self) -> Option<subsonic::Client> {
        self.client.borrow().clone()
    }

    /// A click on a track (the queue, search results, an album page): the
    /// track in progress pauses or resumes and true comes back; any other
    /// track is the caller's to start.
    pub(crate) fn toggle_if_current(&self, clicked: Clicked) -> bool {
        let current = self.current();
        let id = current.as_ref().map(|song| song.id.as_str());
        let is_current = is_current(self.is_active(), self.position.get(), id, &clicked);
        if is_current {
            self.toggle_pause();
        }
        is_current
    }

    /// Play/Pause: pauses or resumes; after the end of the queue it starts again,
    /// after an error it tries the same track once more, from where it stopped,
    /// and a queue from the last run goes on from where it was.
    pub(crate) fn toggle_pause(&self) {
        let state = self.state.borrow().clone();
        match state {
            // The jump on its way starts the sound by the state it finds.
            State::Playing if self.seek_wait.get().is_some() => self.set_state(State::Paused),
            State::Paused if self.seek_wait.get().is_some() => self.resumed(),
            State::Playing => {
                let _ = self.playbin.set_state(gst::State::Paused);
                self.set_state(State::Paused);
            }
            State::Paused => match self.playbin.set_state(gst::State::Playing) {
                Ok(_) => self.resumed(),
                Err(_) => self.fail(gettext("Could not start playback")),
            },
            State::Ended if self.needs_server_at(self.in_queue(0)) => {}
            State::Failed(_) | State::Restored if self.needs_server_at(self.position.get()) => {}
            State::Ended => {
                self.new_command();
                self.keep_undo();
                self.play_at(self.in_queue(0));
            }
            State::Failed(_) | State::Restored => {
                self.new_command();
                self.keep_undo();
                self.continue_listen.set(true);
                let resume = self.pending_seek.get();
                self.load_from(self.position.get(), true, resume);
            }
            State::Idle => {}
        }
    }

    pub(crate) fn next(&self) {
        // By hand: on to the next track even when one track repeats; past the
        // end only when the whole queue does.
        let next = self.in_queue(self.position.get() + 1);
        if self.needs_server_at(next) {
            return;
        }
        self.new_command();
        if next < self.queue.borrow().len() {
            self.step.set(Some(Step::Next));
            self.keep_undo();
            self.play_at(next);
        }
    }

    /// Back to the start of the track, or to the previous track if we are at its start.
    pub(crate) fn previous(&self) {
        let position = self.position.get();
        // The place Play would go on from counts too, while it can.
        let goes_on = *self.state.borrow() != State::Ended
            && self
                .current()
                .is_some_and(|song| crate::downloads::can_play(&song.id));
        let at = if goes_on {
            self.resume_position()
        } else {
            self.position_secs()
        };
        let back = at.unwrap_or(0.0) > 3.0 || position == 0;
        if back {
            self.new_command();
            self.seek(0.0);
            return;
        }
        let previous = self.last_before(position, crate::downloads::can_play);
        let previous = previous.unwrap_or(position - 1);
        if !self.needs_server_at(previous) {
            self.new_command();
            self.step.set(Some(Step::Previous));
            self.keep_undo();
            self.play_at(previous);
        }
    }

    /// A jump by hand (the slider, MPRIS). Offline a stream would need the
    /// server: it comes again from the new place, and what has come of it
    /// goes. So the track plays on from where it is, the slider goes back
    /// there, and the user is told.
    pub(crate) fn seek(&self, seconds: f64) {
        // With the next track handed to GStreamer already, the address in use is
        // that one's; the track that plays is loaded again (below).
        let loads = !self.is_active() || self.pending_switch().is_some();
        let from_disk = !loads && self.plays_file();
        if !from_disk && self.needs_server(self.current().filter(|_| loads).as_ref()) {
            if let Some(at) = self.resume_position() {
                self.notify_seeked(at);
            }
            return;
        }
        if !self.is_active() {
            // Nothing is loaded. After an error, or since the last run, Play
            // starts there; an ended queue it starts from its first track.
            let waits = self.has_place() || self.failure().is_some();
            if waits {
                self.pending_seek.set(Some(seconds.max(0.0)));
            }
            self.notify_seeked(if waits { seconds.max(0.0) } else { 0.0 });
            return;
        }
        self.jumped_from.set(self.position_secs());
        // Back in the track: what comes after it waits for its end.
        self.radio_waits.set(None);
        if self.stream_start.get().is_some() {
            self.open_from(seconds);
        } else if self.pending_switch().is_some() {
            // GStreamer has the next track already, and would move that one.
            self.continue_listen.set(true);
            self.load_from(self.position.get(), self.is_playing(), Some(seconds));
            self.notify_seeked(seconds.max(0.0));
        } else if self.seek_wait.get().is_some() {
            self.pending_seek.set(Some(seconds.max(0.0)));
            self.notify_seeked(seconds.max(0.0));
        } else if self.can_seek_to(seconds) {
            self.jump(seconds);
        } else {
            self.open_at(seconds.max(0.0));
            self.notify_seeked(seconds.max(0.0));
        }
    }

    /// Whether the address in `property` of the playbin ("uri": the last one
    /// given to it, "current-uri": the one that plays) asks for lower quality.
    fn is_lower(&self, property: &str) -> bool {
        self.playbin
            .property::<Option<String>>(property)
            .is_some_and(|address| address.contains("maxBitRate="))
    }

    /// False for a place in a stream of lower quality that the server is still
    /// making: such a stream has no length, and no way to ask for a part of it.
    fn can_seek_to(&self, seconds: f64) -> bool {
        if seconds <= 0.0 && self.seek_wait.get().is_some() {
            return true;
        }
        let mut seeking = gst::query::Seeking::new(gst::Format::Time);
        !self.is_lower("current-uri") || self.playbin.query(&mut seeking) && seeking.result().0
    }

    /// Goes on at `seconds` of the track in progress with another stream, which
    /// begins there. The one before is closed at once, also when it is itself
    /// for a jump still on its way.
    fn open_from(&self, seconds: f64) {
        let Some(song) = self.current() else {
            return;
        };
        let seconds = f64::from(whole_second(&song, seconds));
        let now = Instant::now();
        self.seek_wait.set(Some(now));
        let last = self.last_jump.replace(Some(now));
        if last.is_some_and(|last| now - last < NEXT_JUMP_DELAY) {
            let _ = self.playbin.set_state(gst::State::Null);
            self.pending_seek.set(Some(seconds));
            self.open_again(now, NEXT_JUMP_DELAY);
        } else {
            self.open_at(seconds);
        }
        self.notify_seeked(seconds);
    }

    /// open_at() after `delay`, unless another track or another jump comes
    /// meanwhile.
    fn open_again(&self, since: Instant, delay: Duration) {
        gst::glib::timeout_add_local_once(delay, move || {
            let player = get();
            if player.seek_wait.get() == Some(since)
                && let Some(seconds) = player.pending_seek.get()
            {
                player.open_at(seconds);
            }
        });
    }

    /// Goes on at `seconds` of the track in progress, which cannot be sought:
    /// opens it again, silent, from there if the server can begin there, else
    /// until it can be sought. The server then has the whole of it. If that
    /// takes too long, the original file takes its place.
    fn open_at(&self, seconds: f64) {
        let since = self.seek_wait.get().unwrap_or_else(Instant::now);
        if since.elapsed() > REOPEN_LIMIT {
            self.continue_listen.set(true);
            self.open_original(self.is_playing(), Some(seconds));
            return;
        }
        let Some(song) = self.current() else {
            return;
        };
        let _ = self.playbin.set_state(gst::State::Null);
        if !self.set_address(&song, false, seconds) {
            return;
        }
        self.pending_seek.set(Some(seconds));
        self.seek_wait.set(Some(since));
        // Handed over for the end of the stream just closed.
        self.forget_switch();
        self.prepare_next();
        // An error found later arrives on the bus.
        let _ = self.playbin.set_state(gst::State::Paused);
    }

    /// Loads the current track again as the original file, to go on at
    /// `seconds`.
    fn open_original(&self, play: bool, seconds: Option<f64>) {
        self.original.set(true);
        self.load_from(self.position.get(), play, seconds);
    }

    /// Moves the track in progress to `seconds`.
    fn jump(&self, seconds: f64) {
        // A position no ClockTime can hold (a client may send anything over
        // MPRIS) is not a place in any track.
        let Ok(target) = gst::ClockTime::try_from_seconds_f64(seconds.max(0.0)) else {
            return;
        };
        let sought = self
            .playbin
            .seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, target);
        if sought.is_ok() {
            self.jumping_to.set(Some(seconds.max(0.0)));
            self.tell_jump(seconds.max(0.0));
        }
    }

    fn tell_jump(&self, seconds: f64) {
        self.report(self.play_state(), Some((seconds * 1000.0) as u64));
        self.notify_seeked(seconds);
    }

    /// Whether the stream that is ready begins where it was asked to. A server
    /// that gives the original file instead of a smaller one begins at the
    /// start: its length tells.
    fn begins_as_asked(&self) -> bool {
        let start = match self.stream_start.get() {
            None => return false,
            Some(0) => return true,
            Some(start) => f64::from(start),
        };
        // At its end already, which the whole song would not be. The length may
        // be the next track's now.
        if self.pending_switch().is_some() {
            return true;
        }
        let song = self.current().and_then(|song| song.duration);
        let stream = self.playbin.query_duration::<gst::ClockTime>();
        let (Some(song), Some(stream)) = (song, stream) else {
            return true;
        };
        // The song may be up to a second longer than its whole seconds.
        stream.seconds_f64() <= f64::from(song) - (start - 1.0) / 2.0
    }

    pub(crate) fn position_secs(&self) -> Option<f64> {
        let start = f64::from(self.stream_start.get().unwrap_or(0));
        self.playbin
            .query_position::<gst::ClockTime>()
            .map(|t| start + t.mseconds() as f64 / 1000.0)
    }

    /// Where the current track is, to resume it later: a seek that waits for
    /// the track to be ready counts as done, and so does a jump on its way.
    pub(crate) fn resume_position(&self) -> Option<f64> {
        self.pending_seek
            .get()
            .or(self.jumping_to.get().filter(|_| self.is_active()))
            .or_else(|| self.position_secs())
    }

    fn on_message(&self, message: &gst::Message) {
        match message.view() {
            // Late words of a track already given up (stopped, or waiting for
            // the server): what the user was told stays.
            gst::MessageView::Eos(..) | gst::MessageView::Error(..) if !self.is_active() => {}
            gst::MessageView::Eos(..) => self.play_at(self.following(self.position.get())),
            // A track has begun: if about-to-finish queued it, this is the gapless
            // step to the next track in the queue. The end of a stream opened
            // for a jump can come before its start is told: then this is that
            // start, not the step.
            gst::MessageView::StreamStart(..) if self.pending_seek.get().is_some() => {}
            gst::MessageView::StreamStart(..) => {
                let begun = self.switched_to.lock().ok().and_then(|mut s| s.take());
                if let Some(id) = begun {
                    self.advance_gapless(&id);
                    self.tell_metered();
                }
            }
            // The new track is ready: a pending seek (resuming) takes effect now.
            // A track the user started has begun: the queue before it is not
            // needed any more, and the listeners hear of it (the history of
            // played albums takes the album now, still with the second the
            // seek is going to).
            gst::MessageView::AsyncDone(..) => {
                self.tell_metered();
                // A jump by hand has landed too.
                self.jumped_from.set(None);
                let landed = self.jumping_to.take().is_some();
                // Paused: the place kept is the one asked for, or the one before
                // the jump, and the music may have gone on from there.
                let place_unknown = landed && !self.is_playing();
                if self.undo.take().is_some() || place_unknown {
                    self.notify();
                }
                let Some(seconds) = self.pending_seek.get() else {
                    return;
                };
                let there = self.begins_as_asked();
                if !there {
                    self.stream_start.set(None);
                }
                if there || self.can_seek_to(seconds) {
                    self.pending_seek.set(None);
                    if there {
                        self.tell_jump(self.position_secs().unwrap_or(seconds));
                    } else {
                        self.jump(seconds);
                    }
                    if self.seek_wait.take().is_some() && self.is_playing() {
                        let _ = self.playbin.set_state(gst::State::Playing);
                    }
                } else if let Some(since) = self.seek_wait.get() {
                    let _ = self.playbin.set_state(gst::State::Null);
                    self.open_again(since, REOPEN_DELAY);
                } else {
                    self.open_at(seconds);
                }
            }
            // Only the short error text, and only in the log: the debug details
            // may contain the stream URL, and with it the login. The user
            // is told in words of Vumi's own (stream_failed): GStreamer's
            // ("Internal data stream error") say nothing to them.
            gst::MessageView::Error(err) => {
                eprintln!("Playback error: {}", err.error());
                // A jump that failed is the current track's own error, even if
                // GStreamer, its stream ended, has taken the next track meanwhile.
                let before_jump = self.jumped_from.take();
                let handed_over = if before_jump.is_some() {
                    self.forget_switch();
                    false
                } else {
                    self.blame_pending_switch()
                };
                self.stream_failed(!handed_over, before_jump);
            }
            _ => {}
        }
    }
}

/// Plays `songs` from the first, or in a random order (`shuffle`), as `of`
/// (the Play and Shuffle buttons of albums, playlists and Favorites).
pub(crate) fn play_list(
    client: Option<subsonic::Client>,
    songs: Rc<[subsonic::Song]>,
    shuffle: bool,
    of: QueueOf,
) {
    // Offline from the first that is downloaded; with none the player says so.
    let first = songs
        .iter()
        .position(|song| crate::downloads::can_play(&song.id));
    let songs = match first.and_then(|first| crate::downloads::playable(songs.clone(), first)) {
        Some((songs, _)) => songs,
        None => songs,
    };
    if songs.is_empty() {
        return;
    }
    let songs = if shuffle {
        // A new order needs its own copy, made only when Shuffle is pressed.
        let mut shuffled = songs.to_vec();
        fastrand::shuffle(&mut shuffled);
        shuffled.into()
    } else {
        songs
    };
    get().play(client, songs, 0, of);
}

/// Stops playback cleanly when the app quits: GStreamer wants its elements in
/// the NULL state before they are destroyed.
pub(crate) fn shutdown() {
    PLAYER.with(|cell| {
        if let Some(player) = cell.get() {
            player.save_volume_now();
            let _ = player.playbin.set_state(gst::State::Null);
        }
    });
}

/// One play of one song, as the server hears about it.
#[derive(Clone)]
struct Listen {
    id: String,
    /// When it began, in milliseconds since the Unix epoch.
    started: u64,
    /// Seconds actually played: pauses and seeks do not count.
    played: u64,
    submitted: bool,
}

impl Player {
    /// Once the stream is there: says that it is of lower quality because the network
    /// is metered. A server set up to make no smaller files sends the original.
    fn tell_metered(&self) {
        let Some(song) = self.current() else {
            return;
        };
        let source = self.playbin.property::<Option<gst::Element>>("source");
        let size = source.and_then(|source| source.query_duration::<gst::format::Bytes>());
        if self.is_lower("current-uri")
            && crate::quality::lowered_by_metered(&song)
            && size.is_none_or(|size| crate::quality::is_smaller(&song, *size))
            && !self.told_metered.replace(true)
        {
            self.tell(&gettext("Lower quality to save data"));
        }
    }

    /// A new track has begun: the server shows it as playing now, and the
    /// listen timer counts from zero towards a finished listen.
    fn begin_listen(&self) {
        let Some(song) = self.current() else {
            return;
        };
        // Play after a failed stream: the same listen goes on. What was played
        // still counts, and a listen already submitted is not submitted again;
        // the server hears the track is playing once more.
        let goes_on = self.continue_listen.take()
            && self
                .listen
                .borrow()
                .as_ref()
                .is_some_and(|listen| listen.id == song.id);
        if goes_on {
            if self.report_support.get() == Some(true) {
                self.report("playing", None);
            } else {
                self.scrobble(song.id.clone(), false, None);
            }
            return;
        }
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let previous = self.listen.replace(Some(Listen {
            id: song.id.clone(),
            started,
            played: 0,
            submitted: false,
        }));
        // The same track again (Repeat Track, twice in the queue, Play after
        // an error): nothing else tells an MPRIS client that the position is
        // back at the start.
        if previous.is_some_and(|listen| listen.id == song.id) {
            self.notify_seeked(0.0);
        }
        if self.report_support.get() == Some(true) {
            self.report("starting", Some(0));
        } else {
            self.scrobble(song.id.clone(), false, None);
        }
        if self.report_support.get().is_none() {
            self.check_report_support();
        }
    }

    /// Starts or stops the listen timer: paused or stopped, there is no
    /// time played to count.
    fn run_listen_timer(&self, run: bool) {
        let mut timer = self.listen_timer.borrow_mut();
        if run && timer.is_none() {
            *timer = Some(gst::glib::timeout_add_seconds_local(1, || {
                get().tick_listen();
                gst::glib::ControlFlow::Continue
            }));
        } else if !run && let Some(timer) = timer.take() {
            timer.remove();
        }
    }

    /// Once a second: counts the time played and submits the listen after half
    /// the track or four minutes, whichever comes first (the Last.fm rule).
    fn tick_listen(&self) {
        if !self.is_playing() || self.seek_wait.get().is_some() {
            return;
        }
        // A stream of lower quality has no length while the server makes it, and
        // one from the middle is only the rest of the song.
        let half = self
            .playbin
            .query_duration::<gst::ClockTime>()
            .filter(|_| self.stream_start.get().unwrap_or(0) == 0)
            .map(|d| d.seconds())
            .or_else(|| self.current()?.duration.map(u64::from))
            .map_or(240, |seconds| seconds / 2);
        let (submit, heartbeat) = {
            let mut guard = self.listen.borrow_mut();
            let Some(listen) = guard.as_mut() else {
                return;
            };
            listen.played += 1;
            let submit = (!listen.submitted && listen.played >= half.min(240)).then(|| {
                listen.submitted = true;
                (listen.id.clone(), listen.started)
            });
            (submit, listen.played % 15 == 0)
        };
        if let Some((id, started)) = submit {
            self.scrobble(id, true, Some(started));
        }
        // Every 15 s: keeps the server's position bar in step.
        if heartbeat {
            self.report("playing", None);
        }
    }

    /// Live state for the server's "now playing", if it takes such reports.
    /// `position_ms` defaults to where playback is now.
    fn report(&self, state: &'static str, position_ms: Option<u64>) {
        if !report_listens() {
            return;
        }
        if self.report_support.get() != Some(true) {
            return;
        }
        let Some(id) = self.listen.borrow().as_ref().map(|l| l.id.clone()) else {
            return;
        };
        let Some(client) = self.client.borrow().clone() else {
            return;
        };
        if crate::reconnect::is_offline() {
            return;
        }
        let position_ms =
            position_ms.unwrap_or_else(|| (self.position_secs().unwrap_or(0.0) * 1000.0) as u64);
        crate::runtime().spawn(async move {
            if let Err(e) = client.report_playback(&id, state, position_ms).await {
                eprintln!("Could not report playback of {id}: {e}");
            }
        });
    }

    /// Playing or paused, as the reports call it.
    fn play_state(&self) -> &'static str {
        if self.is_playing() {
            "playing"
        } else {
            "paused"
        }
    }

    /// Asks the server once whether it takes live reports; until it answers,
    /// the old now-playing scrobble stands in.
    fn check_report_support(&self) {
        let Some(client) = self.client.borrow().clone() else {
            return;
        };
        self.report_support.set(Some(false));
        gst::glib::spawn_future_local(async move {
            let result = crate::runtime()
                .spawn(async move { client.extensions().await })
                .await;
            if let Ok(Err(e)) = &result {
                eprintln!("Could not ask for the server's extensions: {e}");
            }
            let supported =
                matches!(&result, Ok(Ok(names)) if names.iter().any(|n| n == "playbackReport"));
            let player = get();
            // Logged out meanwhile: the answer is about another server.
            if supported && player.report_support.get() == Some(false) {
                player.report_support.set(Some(true));
                player.report(player.play_state(), None);
            }
        });
    }

    /// Sends a scrobble in the background; a failure only goes to the log. A
    /// finished listen (`submission`) the server cannot take now is
    /// kept and sent once the connection is back (send_unsent_listens).
    fn scrobble(&self, id: String, submission: bool, time: Option<u64>) {
        if !report_listens() {
            return;
        }
        let client = self.client.borrow().clone();
        let Some(client) = client.filter(|_| !crate::reconnect::is_offline()) else {
            if let Some(account) = self.account().filter(|_| submission) {
                keep_unsent(&account, &id, time.unwrap_or(0));
            }
            return;
        };
        if !submission {
            crate::runtime().spawn(async move {
                if let Err(e) = client.scrobble(&id, false, time).await {
                    eprintln!("Could not scrobble {id}: {e}");
                }
            });
            return;
        }
        gst::glib::spawn_future_local(async move {
            let account = client.server_key();
            let song = id.clone();
            let result = crate::runtime()
                .spawn(async move { client.scrobble(&song, true, time).await })
                .await;
            match result {
                Ok(Ok(())) | Err(_) => {}
                Ok(Err(e)) if e.is_connection() => {
                    eprintln!("Could not scrobble {id}, kept for later: {e}");
                    keep_unsent(&account, &id, time.unwrap_or(0));
                }
                Ok(Err(e)) => eprintln!("Could not scrobble {id}: {e}"),
            }
        });
    }

    /// ReplayGain from Preferences. playbin takes a new audio filter only while
    /// stopped, so this runs as a track starts. Off means no element at all,
    /// so no gain is added.
    fn apply_replay_gain(&self) {
        let mode = replay_gain();
        if self.replay_gain_mode.get() == Some(mode) {
            return;
        }
        let filter = match mode {
            0 => None,
            _ => replay_gain_filter(mode == 2)
                .map_err(|e| eprintln!("ReplayGain: {e}"))
                .ok(),
        };
        self.playbin.set_property("audio-filter", filter.as_ref());
        self.replay_gain_mode.set(Some(mode));
    }

    pub(crate) fn volume(&self) -> f64 {
        self.volume.get()
    }

    /// From the slider, the scroll wheel or MPRIS; remembered for next time,
    /// once it stays put.
    pub(crate) fn set_volume(&self, volume: f64) {
        let volume = volume.clamp(0.0, 1.0);
        if (self.volume.get() - volume).abs() < 1e-4 {
            return;
        }
        self.volume.set(volume);
        self.apply_volume();
        self.notify_volume(volume);
        if let Some(source) = self.volume_save.take() {
            source.remove();
        }
        let source = gst::glib::timeout_add_local_once(VOLUME_SAVE_DELAY, || {
            let player = get();
            // This source is ending: forget it rather than remove it.
            player.volume_save.take();
            write_volume(player.volume.get());
        });
        self.volume_save.replace(Some(source));
    }

    /// Writes the volume now if it still waits (the app is closing).
    pub(crate) fn save_volume_now(&self) {
        if let Some(source) = self.volume_save.take() {
            source.remove();
            write_volume(self.volume.get());
        }
    }

    /// Registers `f`, told every new volume.
    pub(crate) fn connect_volume_changed(&self, f: impl Fn(f64) + 'static) {
        self.volume_listeners.add(Rc::new(f));
    }

    fn notify_volume(&self, volume: f64) {
        self.volume_listeners.each(|listener| listener(volume));
    }

    /// The slider is perceptual, GStreamer's volume linear: the cube makes half
    /// the slider sound like half as loud. 1 stays exactly 1, so at full volume
    /// the signal is unchanged.
    fn apply_volume(&self) {
        self.playbin
            .set_property("volume", self.volume.get().powi(3));
    }
}

/// The settings key of the finished listens not sent yet: (account, song,
/// when the listen began in milliseconds since the Unix epoch).
const UNSENT: &str = "unsent-listens";

/// At most this many listens wait (the oldest go first).
const UNSENT_LIMIT: usize = 500;

fn unsent() -> Vec<(String, String, i64)> {
    use gtk::gio::prelude::*;
    crate::settings().value(UNSENT).get().unwrap_or_default()
}

fn write_unsent(listens: &[(String, String, i64)]) {
    use gtk::gio::prelude::*;
    use gtk::glib::variant::ToVariant;
    let _ = crate::settings().set_value(UNSENT, &listens.to_variant());
}

/// Keeps a finished listen the server could not take.
fn keep_unsent(account: &str, id: &str, time: u64) {
    let mut listens = unsent();
    listens.push((account.to_owned(), id.to_owned(), time as i64));
    let over = listens.len().saturating_sub(UNSENT_LIMIT);
    listens.drain(..over);
    write_unsent(&listens);
}

/// The connection is back (or there at the start): the listens kept for the
/// account of `client` go to the server, oldest first, each with the time it
/// began. One the server has, or refuses, leaves the list; while it cannot take
/// them the rest wait.
pub(crate) fn send_unsent_listens(client: subsonic::Client) {
    thread_local! {
        static SENDING: Cell<bool> = const { Cell::new(false) };
    }
    if !report_listens() || SENDING.with(|sending| sending.replace(true)) {
        return;
    }
    let account = client.server_key();
    gst::glib::spawn_future_local(async move {
        while let Some((_, id, time)) = unsent().into_iter().find(|(a, _, _)| *a == account) {
            let request = client.clone();
            let song = id.clone();
            let result = crate::runtime()
                .spawn(async move { request.scrobble(&song, true, Some(time as u64)).await })
                .await;
            match result {
                Err(_) => break,
                Ok(Err(e)) if e.is_connection() || e.is_refused_login() => break,
                Ok(Err(e)) => eprintln!("The server refused the listen of {id}: {e}"),
                Ok(Ok(())) => {}
            }
            let mut listens = unsent();
            if let Some(i) = listens
                .iter()
                .position(|(a, i, t)| *a == account && *i == id && *t == time)
            {
                listens.remove(i);
                write_unsent(&listens);
            }
        }
        SENDING.with(|sending| sending.set(false));
    });
}

fn write_volume(volume: f64) {
    use gtk::gio::prelude::*;
    let _ = crate::settings().set_double("volume", volume);
}

/// The track a click lands on: a place in the queue (a song can be there
/// twice), or a song elsewhere.
pub(crate) enum Clicked<'a> {
    Place(usize),
    Song(&'a str),
}

/// What a click on the song at `index` of `songs` names: its place when the
/// list is the queue itself (`queue`), so a second copy of a song is told
/// apart from the first; in any other list the song.
pub(crate) fn clicked<'a>(
    queue: &Rc<[subsonic::Song]>,
    songs: &'a Rc<[subsonic::Song]>,
    index: usize,
) -> Option<Clicked<'a>> {
    let song = songs.get(index)?;
    Some(if Rc::ptr_eq(queue, songs) {
        Clicked::Place(index)
    } else {
        Clicked::Song(&song.id)
    })
}

/// Whether the clicked track is the one in progress (playing or paused) at
/// `position`, with the id `current`. After the end or an error none is.
fn is_current(active: bool, position: usize, current: Option<&str>, clicked: &Clicked) -> bool {
    active
        && match clicked {
            Clicked::Place(index) => *index == position,
            Clicked::Song(id) => current == Some(*id),
        }
}

/// A step in the queue.
#[derive(Clone, Copy)]
enum Step {
    Next,
    Previous,
}

/// The first track from `index` on that `can_play`, in a queue of `len`
/// tracks; with `repeats`, past the end the search goes on from the first. If
/// none can, the track at `index` itself; `len` means the end.
fn playable_from(
    index: usize,
    len: usize,
    repeats: bool,
    can_play: impl Fn(usize) -> bool,
) -> usize {
    let again = if repeats { index.min(len) } else { 0 };
    let first = if repeats && index >= len { 0 } else { index };
    (index..len)
        .chain(0..again)
        .find(|index| can_play(*index))
        .unwrap_or(first)
}

/// Where the track playing at `position` ends up when the track at `from` is
/// dragged to `to`: it keeps playing, wherever that is.
fn moved_position(position: usize, from: usize, to: usize) -> usize {
    if position == from {
        to
    } else if from < position && to >= position {
        position - 1
    } else if from > position && to <= position {
        position + 1
    } else {
        position
    }
}

/// Where Play Next puts a song: right after the playing track at `position`,
/// or, once the next track (`pending`, its id) is with GStreamer and plays no
/// matter what, right after that one, wherever the queue has it by now.
fn play_next_index(songs: &[subsonic::Song], position: usize, pending: Option<&str>) -> usize {
    match pending {
        Some(id) => songs
            .iter()
            .skip(position + 1)
            .position(|song| song.id == id)
            .map(|offset| position + offset + 2)
            .unwrap_or(position + 1),
        None => position + 1,
    }
    .min(songs.len())
}

/// Where Shuffle Queue starts: after the playing track, and after the next
/// one too if it is already with GStreamer (`pending`).
fn shuffle_start(songs: &[subsonic::Song], position: usize, pending: Option<&str>) -> usize {
    let from = (position + 1).min(songs.len());
    match pending {
        Some(id) if songs.get(from).is_some_and(|song| song.id == id) => from + 1,
        _ => from,
    }
}

/// The volume left last time.
fn saved_volume() -> f64 {
    use gtk::gio::prelude::*;
    crate::settings().double("volume")
}

/// Volume Normalization by the gain of each track, or of its `album`.
fn replay_gain_filter(album: bool) -> Result<gst::Bin, gst::glib::Error> {
    let bin = gst::parse::bin_from_description(
        "audioconvert ! rgvolume name=rg ! rglimiter ! audioconvert",
        true,
    )?;
    if let Some(rg) = bin.by_name("rg") {
        rg.set_property("album-mode", album);
        forget_gain_between_tracks(&rg);
    }
    Ok(bin)
}

/// `rg` forgets the tags of a track only at the end of a stream, and between
/// two tracks without a gap there is none: one without tags would play with the
/// gain of the track before. So every track brings that end along, which goes no
/// further than `rg`.
fn forget_gain_between_tracks(rg: &gst::Element) {
    let (sink, src) = (rg.static_pad("sink"), rg.static_pad("src"));
    let (Some(sink), Some(src)) = (sink, src) else {
        return;
    };
    let Some(before) = sink.peer() else {
        return;
    };
    let ending = Arc::new(AtomicBool::new(false));
    let own = ending.clone();
    before.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
        let begins = info
            .event()
            .is_some_and(|event| event.type_() == gst::EventType::StreamStart);
        if begins {
            own.store(true, Ordering::SeqCst);
            sink.send_event(gst::event::Eos::new());
            own.store(false, Ordering::SeqCst);
        }
        gst::PadProbeReturn::Ok
    });
    src.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
        let end = info
            .event()
            .is_some_and(|event| event.type_() == gst::EventType::Eos);
        if end && ending.load(Ordering::SeqCst) {
            gst::PadProbeReturn::Drop
        } else {
            gst::PadProbeReturn::Ok
        }
    });
}

/// "Volume Normalization" in Preferences: 0 off, 1 per track, 2 per album.
fn replay_gain() -> u32 {
    use gtk::gio::prelude::*;
    crate::settings().uint("replay-gain")
}

/// "Share Listening Activity" in Preferences.
fn report_listens() -> bool {
    use gtk::gio::prelude::*;
    crate::settings().boolean("report-listens")
}

impl Player {
    /// What plays on its own after the track at `index`: the next, the first
    /// again when the queue repeats, the same when the track repeats. The
    /// length of the queue means the end.
    fn following(&self, index: usize) -> usize {
        if repeat_mode() == "track" {
            index
        } else {
            self.in_queue(index + 1)
        }
    }

    /// The track at `index`, or, past the end of a queue that repeats, the
    /// first. Offline the nearest downloaded one from there on, if there is any.
    fn in_queue(&self, index: usize) -> usize {
        self.first_from(index, crate::downloads::can_play)
    }

    /// playable_from() in this queue; `can_play` takes the id of a song.
    fn first_from(&self, index: usize, can_play: impl Fn(&str) -> bool) -> usize {
        let queue = self.queue.borrow();
        playable_from(index, queue.len(), repeat_mode() == "queue", |index| {
            can_play(&queue[index].id)
        })
    }

    /// The nearest track before `index` that `can_play`.
    fn last_before(&self, index: usize, can_play: impl Fn(&str) -> bool) -> Option<usize> {
        let queue = self.queue.borrow();
        (0..index).rev().find(|index| can_play(&queue[*index].id))
    }

    /// Repeat or the connection changed: the track handed to GStreamer ahead
    /// follows it.
    pub(crate) fn order_changed(&self) {
        self.prepare_next();
        self.notify();
    }
}

/// Repeat: none, queue or track.
pub(crate) fn repeat_mode() -> String {
    use gtk::gio::prelude::*;
    crate::settings().string("repeat").to_string()
}

/// The mode the repeat button goes to from `mode`.
pub(crate) fn next_repeat(mode: &str) -> &'static str {
    match mode {
        "none" => "queue",
        "queue" => "track",
        _ => "none",
    }
}

/// What `mode` is called: the button's tooltip and its name.
pub(crate) fn repeat_text(mode: &str) -> String {
    match mode {
        "queue" => gettext("Repeat: Queue"),
        "track" => gettext("Repeat: Song"),
        _ => gettext("Repeat: Off"),
    }
}

/// "Endless Radio" under the queue and in Preferences.
fn endless_radio() -> bool {
    use gtk::gio::prelude::*;
    crate::settings().boolean("endless-radio")
}

impl Player {
    /// Whether Endless Radio adds songs at the end of the queue.
    fn can_extend(&self) -> bool {
        self.client.borrow().is_some()
            && repeat_mode() == "none"
            && endless_radio()
            && crate::similar::available()
    }

    /// Endless radio: the last track has begun, and the songs after it are
    /// asked for now, so that they follow without a gap.
    fn extend_ahead(&self) {
        if self.following(self.position.get()) == self.queue.borrow().len() && self.can_extend() {
            self.want_similar();
        }
    }

    /// Endless radio wants songs for the queue as it is now. While the server
    /// is still asked for another one, its answer comes first.
    fn want_similar(&self) {
        self.radio_queue.replace(Some(self.queue()));
        if !self.radio_asking.get() {
            self.ask_similar();
        }
    }

    /// Asks the server for songs that sound like the last one (as the server
    /// finds them: AudioMuse-AI, Last.fm and the like).
    fn ask_similar(&self) {
        let queue = self.queue();
        let (Some(last), Some(client)) = (queue.last().cloned(), self.client()) else {
            return;
        };
        self.radio_asking.set(true);
        gst::glib::spawn_future_local(async move {
            let result = crate::runtime()
                .spawn(async move { client.similar_songs(&last.id, 50).await })
                .await;
            let player = get();
            player.radio_asking.set(false);
            player.extend_with_similar(&queue, result.unwrap_or_else(|_| Ok(Vec::new())));
        });
    }

    /// Adds the songs of `answer` not in the queue yet, however few, and plays
    /// on if the queue has already ended. Stops if there are none, and says so:
    /// a silent stop would look like a fault. An answer for another queue than
    /// `asked`, or after something else was started, is dropped; after a pause
    /// the next track waits too.
    fn extend_with_similar(
        &self,
        asked: &Rc<[subsonic::Song]>,
        answer: Result<Vec<subsonic::Song>, subsonic::Error>,
    ) {
        let play = !self.next_waits();
        let waits = self.radio_waits.get();
        // A track was added, Repeat turned on or Endless Radio off meanwhile:
        // that decides what plays, if anything.
        let queue = self.queue();
        let position = self.position.get();
        let next = if waits == Some(true) {
            self.in_queue(position)
        } else {
            self.following(position)
        };
        if next < queue.len() || !self.can_extend() {
            if waits.is_some() {
                self.load(next, play);
            }
            return;
        }
        if waits.is_none() && !self.is_active() {
            return;
        }
        if !Rc::ptr_eq(&queue, asked) {
            let wanted = self.radio_queue.borrow().clone();
            if waits.is_some() || wanted.is_some_and(|wanted| Rc::ptr_eq(&wanted, &queue)) {
                self.ask_similar();
            }
            return;
        }

        let known: std::collections::HashSet<&str> = queue.iter().map(|s| s.id.as_str()).collect();
        let answered = answer.is_ok();
        let new: Vec<subsonic::Song> = match answer {
            Ok(songs) => songs
                .into_iter()
                .filter(|s| !known.contains(s.id.as_str()))
                .collect(),
            Err(e) => {
                // Not a playback error: the queue ends as when nothing is
                // found, but the window says why.
                eprintln!("Could not extend the radio: {e}");
                if waits.is_some() {
                    self.tell(&crate::error_note(&e));
                }
                Vec::new()
            }
        };
        if new.is_empty() {
            // Before the end of the queue nothing is lost: there it asks again.
            if waits.is_some() {
                let _ = self.playbin.set_state(gst::State::Null);
                self.set_state(State::Ended);
                if answered {
                    self.tell(&gettext("No more similar songs"));
                }
            }
            return;
        }

        let start = queue.len();
        let mut songs = queue.to_vec();
        songs.extend(new);
        self.queue.replace(songs.into());
        if waits.is_some() {
            self.load(start, play);
        } else {
            self.prepare_next();
            self.notify();
        }
    }

    /// After a pause or Stop a track that comes next waits for Play.
    fn next_waits(&self) -> bool {
        matches!(
            *self.state.borrow(),
            State::Paused | State::Restored | State::Ended
        )
    }

    /// Whether a song added to the queue joins it: one is in progress, or
    /// waits after an error or since the last run. Otherwise the song plays.
    pub(crate) fn has_queue(&self) -> bool {
        !matches!(*self.state.borrow(), State::Idle | State::Ended)
    }

    /// True if a track that can play comes after the current one (MPRIS:
    /// CanGoNext).
    pub(crate) fn has_next(&self) -> bool {
        let next = self.in_queue(self.position.get() + 1);
        let queue = self.queue.borrow();
        queue
            .get(next)
            .is_some_and(|song| crate::downloads::can_play(&song.id))
    }

    /// Stop (MPRIS): like reaching the end of the queue; Play starts it again.
    pub(crate) fn stop(&self) {
        if *self.state.borrow() != State::Idle {
            self.leave();
            self.new_command();
            self.radio_waits.set(None);
            self.seek_wait.set(None);
            self.undo.take();
            let _ = self.playbin.set_state(gst::State::Null);
            self.set_state(State::Ended);
        }
    }

    /// Gapless: the address of the track after the current one, ready for
    /// about-to-finish. None at the end of the queue (then the queue simply ends,
    /// or Endless Radio adds more). Again when addresses change: another quality,
    /// a metered network, a song downloaded or removed. None too when Volume
    /// Normalization has changed: it comes with a track that is opened anew
    /// (apply_replay_gain), so the next one is.
    pub(crate) fn prepare_next(&self) {
        let next = self.following(self.position.get());
        let uri = self
            .queue
            .borrow()
            .get(next)
            .filter(|_| self.replay_gain_mode.get() == Some(replay_gain()))
            .and_then(|song| Some((song.id.clone(), self.address(song, false, 0)?)));
        if let Ok(mut next_uri) = self.next_uri.lock() {
            *next_uri = uri;
        }
    }

    /// Gapless: the track GStreamer switched to has begun; the queue follows it.
    /// It is found by its id, not assumed to be "the next one": the queue may
    /// have changed since it was prepared (Play Next, drag and drop, removal).
    fn advance_gapless(&self, id: &str) {
        self.pending_seek.set(None);
        let queue = self.queue.borrow().clone();
        let from = self.position.get();
        // Only the song that follows the current one counts: the next (so A, A, B
        // moves on to the second A), the first when the queue repeats, the same
        // one when the track repeats. Queue edits keep the handed-over track
        // there, except moving or removing it after about-to-finish, or changing
        // Repeat: then the queue wins and that song starts now, with a short gap.
        let expected = self.following(from);
        match queue.get(expected) {
            Some(song) if song.id == id => {
                self.position.set(expected);
                let anywhere = self.is_lower("current-uri") && self.streams_from_anywhere();
                self.stream_start.set(anywhere.then_some(0));
                self.set_state(State::Playing);
                self.begin_listen();
                self.prepare_next();
                self.extend_ahead();
            }
            _ => self.play_at(expected),
        }
    }

    /// Gapless: the id of the track about-to-finish has already handed to
    /// GStreamer, which will play whatever the queue says now.
    pub(crate) fn pending_switch(&self) -> Option<String> {
        self.switched_to.lock().ok().and_then(|s| s.clone())
    }

    /// Gapless: an error while a track handed to GStreamer has not begun yet
    /// is taken for that track's. It becomes the current one, so that Play
    /// tries it again rather than the track before it. True if there was one.
    fn blame_pending_switch(&self) -> bool {
        let Some(id) = self.switched_to.lock().ok().and_then(|mut s| s.take()) else {
            return false;
        };
        // Handed over before the connection went, it may be one the queue
        // passes over now.
        let queue = self.queue();
        let next = (self.position.get() + 1) % queue.len().max(1);
        let handed_over = [self.following(self.position.get()), next]
            .into_iter()
            .find(|index| queue.get(*index).is_some_and(|song| song.id == id));
        if let Some(index) = handed_over {
            self.position.set(index);
        }
        true
    }

    /// The server went away before the current track, which `step` led to,
    /// began: the nearest downloaded one that way takes its place. False if
    /// there is none, or no step.
    fn pass_over(&self, step: Option<Step>, play: bool) -> bool {
        let is_here = |id: &str| crate::downloads::file(id).is_some();
        let at = self.position.get();
        let index = match step {
            Some(Step::Next) => Some(self.first_from(at, is_here)),
            Some(Step::Previous) => self.last_before(at, is_here),
            None => None,
        };
        let queue = self.queue();
        let index = index.filter(|index| queue.get(*index).is_some_and(|song| is_here(&song.id)));
        if let Some(index) = index {
            self.load(index, play);
        }
        index.is_some()
    }

    /// A switch queued for the previous track must not move the queue on.
    fn forget_switch(&self) {
        if let Ok(mut switched) = self.switched_to.lock() {
            *switched = None;
        }
    }

    /// The play queue (shared, not copied) and where in it playback is.
    pub(crate) fn queue(&self) -> Rc<[subsonic::Song]> {
        self.queue.borrow().clone()
    }

    pub(crate) fn position(&self) -> usize {
        self.position.get()
    }

    /// Jumps to another track of the current queue (the queue panel).
    pub(crate) fn play_index(&self, index: usize) {
        if self.needs_server_at(index) {
            return;
        }
        self.new_command();
        if index < self.queue.borrow().len() {
            self.keep_undo();
            self.play_at(index);
        }
    }

    /// Removes the track at `index` from the queue (the queue panel). Removing
    /// the current track moves on to the next one, or ends the queue; the next
    /// one plays only if the removed one did, after a pause or Stop it waits.
    pub(crate) fn remove(&self, index: usize) {
        let queue = self.queue.borrow().clone();
        if index >= queue.len() {
            return;
        }
        self.new_command();
        let mut songs = queue.to_vec();
        songs.remove(index);
        let position = self.position.get();
        self.queue.replace(songs.into());
        let next = self.in_queue(position);
        if index == position
            && *self.state.borrow() == State::Restored
            && next < self.queue.borrow().len()
        {
            // Nothing is loaded: the next track waits for Play.
            self.position.set(next);
            self.pending_seek.set(None);
            self.notify();
        } else if index == position {
            // The next track now sits at this index; past the end, the queue
            // starts again when it repeats, or ends.
            self.load(next, !self.next_waits());
        } else {
            if index < position {
                self.position.set(position - 1);
            }
            self.prepare_next();
            self.notify();
        }
    }

    /// Moves the track at `from` to `to` (drag and drop in the queue panel).
    /// The playing track keeps playing, wherever it ends up.
    pub(crate) fn move_track(&self, from: usize, to: usize) {
        let queue = self.queue.borrow().clone();
        if from >= queue.len() || to >= queue.len() || from == to {
            return;
        }
        self.new_command();
        let mut songs = queue.to_vec();
        let song = songs.remove(from);
        songs.insert(to, song);
        self.queue.replace(songs.into());
        self.position
            .set(moved_position(self.position.get(), from, to));
        self.prepare_next();
        self.notify();
    }

    /// Puts `song` right after the playing track (Play Next). With nothing in
    /// progress, it simply plays; after an error the queue is still there, so
    /// the song joins it and nothing starts. False if nothing happened
    /// (offline: the user is told).
    pub(crate) fn play_next(
        &self,
        client: impl Into<Option<subsonic::Client>>,
        song: subsonic::Song,
    ) -> bool {
        if self.needs_server(Some(&song)) {
            return false;
        }
        self.new_command();
        if !self.has_queue() {
            return self.start_queue(client.into(), vec![song].into(), 0, 0.0, QueueOf::Songs);
        }
        let mut songs = self.queue.borrow().to_vec();
        let index = play_next_index(
            &songs,
            self.position.get(),
            self.pending_switch().as_deref(),
        );
        songs.insert(index, song);
        self.queue.replace(songs.into());
        self.prepare_next();
        self.notify();
        true
    }

    /// Puts what comes after the current track into a random order (Shuffle
    /// Queue). The track itself plays on; one already handed to GStreamer for
    /// a gapless start stays next, as it will play whatever the queue says.
    pub(crate) fn shuffle_rest(&self) {
        let mut songs = self.queue.borrow().to_vec();
        let from = shuffle_start(
            &songs,
            self.position.get(),
            self.pending_switch().as_deref(),
        );
        if songs.len().saturating_sub(from) < 2 {
            return;
        }
        self.new_command();
        fastrand::shuffle(&mut songs[from..]);
        self.queue.replace(songs.into());
        self.prepare_next();
        self.notify();
    }

    /// Empties the queue but for the current track, which plays on (Clear
    /// Queue).
    pub(crate) fn clear_rest(&self) {
        let Some(current) = self.current() else {
            return;
        };
        if self.queue.borrow().len() < 2 {
            return;
        }
        self.new_command();
        self.queue.replace(vec![current].into());
        self.position.set(0);
        self.prepare_next();
        self.notify();
    }

    /// Adds `song` at the end of the queue (Add to Queue). With nothing in
    /// progress, it simply plays; after an error the queue is still there, so
    /// the song joins it and nothing starts. False if nothing happened (it
    /// would have played, offline: the user is told).
    pub(crate) fn enqueue(
        &self,
        client: impl Into<Option<subsonic::Client>>,
        song: subsonic::Song,
    ) -> bool {
        self.new_command();
        if !self.has_queue() {
            return self.start_queue(client.into(), vec![song].into(), 0, 0.0, QueueOf::Songs);
        }
        let mut songs = self.queue.borrow().to_vec();
        songs.push(song);
        self.queue.replace(songs.into());
        self.prepare_next();
        self.notify();
        true
    }

    /// The queue as it is to be kept for the next start (resume.rs), and whose
    /// it is. None: what is kept stays (nothing was played, or a track is
    /// just starting, and the queue before it may still come back).
    pub(crate) fn queue_to_save(&self) -> Option<(String, SavedQueue<String>)> {
        if *self.state.borrow() == State::Idle || self.is_starting() {
            return None;
        }
        let server = self.account()?;
        // Play starts an ended queue from its first track.
        let (position, seconds) = if *self.state.borrow() == State::Ended {
            (0, 0.0)
        } else {
            (self.position.get(), self.resume_position().unwrap_or(0.0))
        };
        let queue = SavedQueue {
            songs: self.queue.borrow().iter().map(|s| s.id.clone()).collect(),
            position,
            seconds: seconds as u32,
            album_id: self.queue_album.borrow().clone(),
        };
        Some((server, queue))
    }

    /// Whose music plays; None before the first login.
    fn account(&self) -> Option<String> {
        let client = self.client.borrow();
        let account = client.as_ref().map(|client| client.server_key());
        account.or_else(|| Some(crate::downloads::account()).filter(|a| !a.is_empty()))
    }

    /// The server answers: the player, started without it, has it now.
    pub(crate) fn connected(&self, client: subsonic::Client) {
        // Known before a stream begins: whether it can begin anywhere.
        let asked = client.clone();
        crate::runtime().spawn(async move {
            if let Err(e) = asked.extensions().await {
                eprintln!("Could not ask for the server's extensions: {e}");
            }
        });
        self.client.borrow_mut().get_or_insert(client);
        self.prepare_next();
    }

    /// The queue kept for the account `server` comes back, stopped where it
    /// was, unless something has played, or is asked for meanwhile. The
    /// server hears nothing of it until Play. Offline (no `client`) only if its
    /// track is downloaded.
    pub(crate) fn restore(&self, server: String, client: Option<subsonic::Client>) {
        if *self.state.borrow() != State::Idle {
            return;
        }
        let command = self.command.get();
        gst::glib::spawn_future_local(async move {
            crate::downloads::settled().await;
            let read = crate::runtime()
                .spawn_blocking(move || crate::library::load_queue(&server))
                .await;
            let Some(saved) = crate::library::or_log(read).flatten() else {
                return;
            };
            let player = get();
            if *player.state.borrow() != State::Idle || !player.is_current(command) {
                return;
            }
            match client {
                Some(client) => {
                    player.client.replace(Some(client));
                }
                None if crate::downloads::file(&saved.songs[saved.position].id).is_none() => {
                    return;
                }
                None => {}
            }
            player.queue.replace(saved.songs.into());
            player.queue_album.replace(saved.album_id);
            player.position.set(saved.position);
            player.pending_seek.set(Some(f64::from(saved.seconds)));
            player.set_state(State::Restored);
        });
    }

    /// Forgets everything (logging out): the queue, the client with its
    /// credentials, the prepared next track. Play from MPRIS can then not
    /// start the old account's music again.
    pub(crate) fn reset(&self) {
        self.new_command();
        self.radio_waits.set(None);
        self.seek_wait.set(None);
        let _ = self.playbin.set_state(gst::State::Null);
        self.pending_seek.set(None);
        self.undo.take();
        self.forget_switch();
        if let Ok(mut next_uri) = self.next_uri.lock() {
            *next_uri = None;
        }
        self.queue.replace(Vec::new().into());
        self.radio_queue.take();
        self.queue_album.replace(None);
        self.position.set(0);
        self.client.replace(None);
        self.report_support.set(None);
        self.set_state(State::Idle);
    }

    /// A new command (see `command`) for a request whose answer will play: its
    /// number, to check against `is_current` when the answer arrives. Of two
    /// radios asked for in a row the later one wins, whichever answers first.
    pub(crate) fn start_request(&self) -> u64 {
        self.command.set(self.command.get() + 1);
        self.command.get()
    }

    /// True if nothing has happened since command `id`.
    pub(crate) fn is_current(&self, id: u64) -> bool {
        self.command.get() == id
    }
}

#[cfg(test)]
impl Player {
    /// Tests: the sound goes nowhere, at the pace of a real sink.
    pub(crate) fn use_fake_sink(&self) {
        let sink = gst::ElementFactory::make("fakesink")
            .property("sync", true)
            .build()
            .expect("GStreamer fakesink is missing");
        self.playbin.set_property("audio-sink", &sink);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn the_repeat_button_goes_round_the_three_modes() {
        assert_eq!(next_repeat("none"), "queue");
        assert_eq!(next_repeat("queue"), "track");
        assert_eq!(next_repeat("track"), "none");
    }

    #[test]
    fn a_click_on_the_track_in_progress_pauses_or_resumes_it() {
        // In the queue the place counts: the second copy of a song starts.
        assert!(is_current(true, 2, Some("a"), &Clicked::Place(2)));
        assert!(!is_current(true, 2, Some("a"), &Clicked::Place(4)));
        // Elsewhere the song counts.
        assert!(is_current(true, 2, Some("a"), &Clicked::Song("a")));
        assert!(!is_current(true, 2, Some("a"), &Clicked::Song("b")));
        // After the end of the queue or an error a click starts it again.
        assert!(!is_current(false, 2, Some("a"), &Clicked::Place(2)));
        assert!(!is_current(false, 2, Some("a"), &Clicked::Song("a")));
        assert!(!is_current(true, 0, None, &Clicked::Song("a")));
    }

    #[test]
    fn a_click_in_the_queue_itself_names_the_place() {
        // A list that is the queue: a song in it twice is told apart, so a
        // click on the second copy starts it instead of pausing the first.
        let queue: Rc<[subsonic::Song]> = songs(&["a", "b", "a"]).into();
        let second_copy = clicked(&queue, &queue, 2).unwrap();
        assert!(matches!(second_copy, Clicked::Place(2)));
        assert!(!is_current(true, 0, Some("a"), &second_copy));
        // Any other list, even with the same songs: the song counts.
        let list: Rc<[subsonic::Song]> = songs(&["a", "b", "a"]).into();
        assert!(matches!(
            clicked(&queue, &list, 2),
            Some(Clicked::Song("a"))
        ));
        assert!(clicked(&queue, &list, 3).is_none());
    }

    #[test]
    fn a_listener_may_add_and_remove_listeners() {
        // A change of the player can close a page, which then removes its
        // listener while the listeners are being called.
        let listeners = Rc::new(Listeners::<dyn Fn()>::new());
        let calls = Rc::new(Cell::new(0));
        let first = {
            let listeners = Rc::downgrade(&listeners);
            let calls = calls.clone();
            Rc::new(move || {
                calls.set(calls.get() + 1);
                let Some(listeners) = listeners.upgrade() else {
                    return;
                };
                listeners.remove(0);
                let calls = calls.clone();
                listeners.add(Rc::new(move || calls.set(calls.get() + 10)));
            })
        };
        assert_eq!(listeners.add(first), 0);
        listeners.each(|listener| listener());
        assert_eq!(calls.get(), 1);
        listeners.each(|listener| listener());
        assert_eq!(calls.get(), 11);
    }

    /// With a real playbin (playbin_tests.rs runs it): a stream that fails
    /// is never shown in GStreamer's words. The server gone: playing waits
    /// for the connection, and once it is back Play goes on where the track
    /// stopped. The server there, the track not sound: it cannot be played.
    pub(crate) fn a_failed_stream_says_why_and_play_goes_on_from_there(failures: &mut Vec<String>) {
        use crate::playbin_tests::{Server, run_until, silent_wav};
        let server = Server::start(silent_wav(60));
        let client = subsonic::Client::new(&server.url, "user", "password");
        let player = get();
        let told: Rc<RefCell<Vec<String>>> = Rc::default();
        {
            let told = told.clone();
            player.set_error_handler(move |message| told.borrow_mut().push(message.to_string()));
        }
        let offline = gettext("Playback needs a connection");
        let cannot = gettext("Could not play the song");
        let long = Duration::from_secs(15);

        // The server goes three seconds into a track.
        server.set_paced(true);
        player.play(
            client.clone(),
            songs(&["a1", "a2"]).into(),
            0,
            QueueOf::Songs,
        );
        if !run_until(long, || {
            player.is_playing() && player.position_secs().unwrap_or(0.0) >= 3.0
        }) {
            failures.push("a failed stream: a1 did not play".into());
            return;
        }
        server.set_up(false);
        let said = run_until(Duration::from_secs(40), || !told.borrow().is_empty());
        let resume = player.resume_position().unwrap_or(0.0);
        if !said
            || *told.borrow() != [offline.clone()]
            || player.failure().as_deref() != Some(offline.as_str())
            || player.current().map(|song| song.id).as_deref() != Some("a1")
            || resume < 2.5
        {
            failures.push(format!(
                "the server gone: told {:?}, failure {:?}, current {:?}, resumes at {resume:.1} s",
                told.borrow(),
                player.failure(),
                player.current().map(|song| song.id),
            ));
        }

        // Back: Play goes on from there, not from the start.
        server.set_up(true);
        player.toggle_pause();
        let playing = run_until(long, || {
            player.is_playing() && player.position_secs().unwrap_or(0.0) > 0.0
        });
        let at = player.position_secs().unwrap_or(0.0);
        if !playing
            || player.current().map(|song| song.id).as_deref() != Some("a1")
            || at < resume - 1.0
        {
            failures.push(format!(
                "Play after the server came back: playing {playing}, at {at:.1} s of {:?}, resume was {resume:.1} s",
                player.current().map(|song| song.id)
            ));
        }

        // A proxy without its server is as good as no server.
        server.set_paced(false);
        server.set_bad_gateway(true);
        told.borrow_mut().clear();
        player.play(
            client.clone(),
            songs(&["c1", "c2"]).into(),
            0,
            QueueOf::Songs,
        );
        let said = run_until(long, || !told.borrow().is_empty());
        if !said || *told.borrow() != [offline.clone()] {
            failures.push(format!(
                "a stream answered with 502: told {:?}",
                told.borrow()
            ));
        }
        server.set_bad_gateway(false);

        // The server is there, the track is text: it cannot be played, and
        // the queue stays as started, to go on with the next track.
        server.set_not_audio(true);
        told.borrow_mut().clear();
        player.play(
            client.clone(),
            songs(&["b1", "b2"]).into(),
            0,
            QueueOf::Songs,
        );
        let said = run_until(long, || !told.borrow().is_empty());
        if !said
            || *told.borrow() != [cannot.clone()]
            || player.failure().as_deref() != Some(cannot.as_str())
            || player.current().map(|song| song.id).as_deref() != Some("b1")
        {
            failures.push(format!(
                "a track that is not sound: told {:?}, failure {:?}, current {:?}",
                told.borrow(),
                player.failure(),
                player.current().map(|song| song.id),
            ));
        }
        server.set_not_audio(false);
        player.stop();
    }

    /// With a real playbin (playbin_tests.rs runs it): offline, a click on a
    /// track, Resume, Next, Previous or a click in the queue only says that
    /// playing needs the connection, and the queue and the track in progress
    /// stay as they were. So too when Vumi does not know yet that the server
    /// is gone: the clicked track fails, the server is asked, and the queue
    /// and the place in it come back; once the server is there, Play goes on
    /// from that place. When the server goes while a track plays, the next one
    /// (handed to GStreamer ahead, for no gap) waits.
    pub(crate) fn offline_leaves_the_queue_and_the_track_as_they_were(failures: &mut Vec<String>) {
        use crate::playbin_tests::{Server, run_until, silent_wav};
        let server = Server::start(silent_wav(60));
        let client = subsonic::Client::new(&server.url, "user", "password");
        let player = get();
        let told: Rc<RefCell<Vec<String>>> = Rc::default();
        {
            let told = told.clone();
            player.set_error_handler(move |message| told.borrow_mut().push(message.to_string()));
        }
        let offline = gettext("Playback needs a connection");
        let long = Duration::from_secs(15);
        let a: Rc<[subsonic::Song]> = songs(&["a1", "a2", "a3"]).into();
        let b: Rc<[subsonic::Song]> = songs(&["b1", "b2"]).into();
        player.play(client.clone(), a.clone(), 1, QueueOf::Album("A".into()));
        if !run_until(long, || {
            player.is_playing() && player.position_secs().unwrap_or(0.0) >= 4.0
        }) {
            failures.push("offline: a2 did not play".into());
            return;
        }
        let as_it_was = || Rc::ptr_eq(&player.queue(), &a) && player.position() == 1;

        // Offline, known.
        crate::reconnect::set_offline(true);
        type Command = Box<dyn Fn()>;
        let commands: Vec<(&str, Command)> = vec![
            ("a click on a track", {
                let (client, b) = (client.clone(), b.clone());
                Box::new(move || {
                    get().play(client.clone(), b.clone(), 0, QueueOf::Album("B".into()))
                })
            }),
            ("Resume", {
                let (client, b) = (client.clone(), b.clone());
                Box::new(move || {
                    get().play_from(
                        client.clone(),
                        b.clone(),
                        1,
                        20.0,
                        QueueOf::Album("B".into()),
                    )
                })
            }),
            ("Next", Box::new(|| get().next())),
            ("Previous", Box::new(|| get().previous())),
            ("a click in the queue", Box::new(|| get().play_index(2))),
        ];
        for (label, command) in commands {
            told.borrow_mut().clear();
            command();
            // The note and a queue left as it was, however slow the machine;
            // then a moment in which a second note would show.
            run_until(Duration::from_secs(5), || {
                !told.borrow().is_empty() && as_it_was() && player.is_playing()
            });
            run_until(Duration::from_millis(300), || told.borrow().len() > 1);
            let at = player.resume_position().unwrap_or(0.0);
            if !as_it_was()
                || !player.is_playing()
                || *told.borrow() != [offline.clone()]
                || !(3.0..15.0).contains(&at)
            {
                failures.push(format!(
                    "offline, {label}: queue as it was {}, playing {}, at {at:.1} s, told {:?}",
                    as_it_was(),
                    player.is_playing(),
                    told.borrow()
                ));
            }
        }
        crate::reconnect::set_offline(false);

        // The server goes before Vumi knows: a click on another album's track.
        let at = player.position_secs().unwrap_or(0.0);
        server.set_up(false);
        told.borrow_mut().clear();
        player.play(client.clone(), b.clone(), 0, QueueOf::Album("B".into()));
        let said = run_until(long, || !told.borrow().is_empty());
        let resume = player.resume_position().unwrap_or(0.0);
        if !said
            || !as_it_was()
            || *told.borrow() != [offline.clone()]
            || player.failure().as_deref() != Some(offline.as_str())
            || (resume - at).abs() > 1.5
        {
            failures.push(format!(
                "a click with the server gone: queue as it was {}, current {:?}, told {:?}, failure {:?}, resumes at {resume:.1} s (was at {at:.1} s)",
                as_it_was(),
                player.current().map(|song| song.id),
                told.borrow(),
                player.failure()
            ));
        }

        // Back: Play goes on with a2 where it was.
        server.set_up(true);
        player.toggle_pause();
        let playing = run_until(long, || {
            player.is_playing() && player.position_secs().unwrap_or(0.0) > 0.0
        });
        let now = player.position_secs().unwrap_or(0.0);
        if !playing || !as_it_was() || now < resume - 1.0 {
            failures.push(format!(
                "Play after the server came back: playing {playing}, queue as it was {}, at {now:.1} s, resume was {resume:.1} s",
                as_it_was()
            ));
        }

        // The server goes while a short track plays: the next one waits.
        let short = Server::start(silent_wav(2));
        let short_client = subsonic::Client::new(&short.url, "user", "password");
        player.play(short_client, songs(&["c1", "c2"]).into(), 0, QueueOf::Songs);
        if run_until(long, || {
            player.is_playing() && player.position_secs().unwrap_or(0.0) >= 0.3
        }) {
            short.set_up(false);
            crate::reconnect::set_offline(true);
            told.borrow_mut().clear();
            let waits = run_until(long, || player.failure().is_some());
            if !waits
                || player.current().map(|song| song.id).as_deref() != Some("c2")
                || player.failure().as_deref() != Some(offline.as_str())
                || *told.borrow() != [offline.clone()]
            {
                failures.push(format!(
                    "a track ended offline: current {:?}, failure {:?}, told {:?}",
                    player.current().map(|song| song.id),
                    player.failure(),
                    told.borrow()
                ));
            }
            // The server went while GStreamer was fetching c2: its error comes
            // when the end of c1 has already told that playing waits.
            let error = gst::message::Error::new(gst::StreamError::Failed, "no data");
            player.on_message(&error);
            player.on_message(&gst::message::Eos::new());
            if *told.borrow() != [offline.clone()]
                || player.failure().as_deref() != Some(offline.as_str())
            {
                failures.push(format!(
                    "a late error of a track given up: failure {:?}, told {:?}",
                    player.failure(),
                    told.borrow()
                ));
            }
            crate::reconnect::set_offline(false);
        } else {
            failures.push("offline: c1 did not play".into());
        }
        player.stop();
    }

    /// With a real playbin (playbin_tests.rs runs it): a jump in a track
    /// needs the server, the stream comes again from the new place. The
    /// server gone before Vumi knows: the jump fails, and the track stays
    /// where it was before it, never back at the start nor on the next track;
    /// once the server is there, Play goes on from that place. Offline, known:
    /// the track plays on from what was downloaded, and the user is told.
    pub(crate) fn a_jump_offline_leaves_the_track_where_it_was(failures: &mut Vec<String>) {
        use crate::playbin_tests::{Server, run_until, silent_wav};
        let server = Server::start(silent_wav(60));
        server.set_paced(true);
        let client = subsonic::Client::new(&server.url, "user", "password");
        let player = get();
        let told: Rc<RefCell<Vec<String>>> = Rc::default();
        {
            let told = told.clone();
            player.set_error_handler(move |message| told.borrow_mut().push(message.to_string()));
        }
        let offline = gettext("Playback needs a connection");
        let long = Duration::from_secs(15);
        let current = || player.current().map(|song| song.id);
        player.play(
            client.clone(),
            songs(&["j1", "j2"]).into(),
            0,
            QueueOf::Songs,
        );
        if !run_until(long, || {
            player.is_playing() && player.position_secs().unwrap_or(0.0) >= 4.0
        }) {
            failures.push("a jump: j1 did not play".into());
            return;
        }

        // The server goes, Vumi does not know yet: a jump forward.
        let before = player.position_secs().unwrap_or(0.0);
        server.set_up(false);
        player.seek(before + 20.0);
        let said = run_until(long, || !told.borrow().is_empty());
        let resume = player.resume_position().unwrap_or(0.0);
        if !said
            || current().as_deref() != Some("j1")
            || player.failure().as_deref() != Some(offline.as_str())
            || (resume - before).abs() > 1.5
            || *told.borrow() != [offline.clone()]
        {
            failures.push(format!(
                "a jump with the server gone: current {:?}, failure {:?}, resumes at {resume:.1} s (was at {before:.1} s), told {:?}",
                current(),
                player.failure(),
                told.borrow()
            ));
        }

        // Back: Play goes on from there.
        server.set_up(true);
        player.toggle_pause();
        let playing = run_until(long, || {
            player.is_playing() && player.position_secs().unwrap_or(0.0) > 0.0
        });
        let at = player.position_secs().unwrap_or(0.0);
        if !playing || current().as_deref() != Some("j1") || at < resume - 1.0 {
            failures.push(format!(
                "Play after a failed jump: playing {playing}, {:?} at {at:.1} s, resume was {resume:.1} s",
                current()
            ));
        }

        // Offline, known: a jump only says so, and the track plays on. (The
        // server stays: without it this test server closes the stream at once,
        // where a network that went keeps it open and the track plays on from
        // what was downloaded.)
        run_until(long, || {
            player.position_secs().unwrap_or(0.0) >= resume + 2.0
        });
        crate::reconnect::set_offline(true);
        told.borrow_mut().clear();
        let before = player.position_secs().unwrap_or(0.0);
        let asked = std::time::Instant::now();
        player.seek(before + 20.0);
        // The note, however slow the machine; then a moment in which a second
        // note would show.
        run_until(Duration::from_secs(5), || !told.borrow().is_empty());
        run_until(Duration::from_millis(300), || told.borrow().len() > 1);
        let at = player.position_secs().unwrap_or(0.0);
        // Played on from where it was: no further than the time that passed
        // (the jump of 20 s did not happen).
        let passed = asked.elapsed().as_secs_f64();
        if !player.is_playing()
            || current().as_deref() != Some("j1")
            || !(before - 0.5..before + passed + 1.0).contains(&at)
            || *told.borrow() != [offline.clone()]
        {
            failures.push(format!(
                "a jump offline: playing {}, {:?} at {at:.1} s (was at {before:.1} s), told {:?}",
                player.is_playing(),
                current(),
                told.borrow()
            ));
        }
        crate::reconnect::set_offline(false);
        player.stop();
    }

    impl Player {
        /// The error of a sound output that went away.
        pub(crate) fn sound_output_fails(&self) {
            let error = gst::message::Error::builder(gst::ResourceError::Write, "gone")
                .src(&self.playbin)
                .build();
            let _ = self.playbin.post_message(error);
        }
    }

    /// With a real playbin (playbin_tests.rs runs it): after an error the
    /// slider can still be moved, and Play goes on from there. After the end of
    /// the queue Play begins it again, so the slider goes back.
    pub(crate) fn a_jump_after_a_failed_stream_is_where_play_goes_on(failures: &mut Vec<String>) {
        use crate::playbin_tests::{Server, run_until, silent_wav};
        let server = Server::start(silent_wav(60));
        let client = subsonic::Client::new(&server.url, "user", "password");
        let player = get();
        let long = Duration::from_secs(15);
        player.play(client, songs(&["f1"]).into(), 0, QueueOf::Songs);
        run_until(long, || player.position_secs().unwrap_or(0.0) >= 1.0);
        server.set_up(false);
        player.seek(10.0);
        run_until(long, || player.failure().is_some() && !player.is_checking());
        server.set_up(true);
        player.seek(20.0);
        let waits = player.resume_position();
        player.toggle_pause();
        let playing = run_until(long, || {
            player.is_playing() && player.position_secs().unwrap_or(0.0) > 0.0
        });
        run_until(Duration::from_millis(500), || false);
        let at = player.position_secs().unwrap_or(0.0);
        if waits != Some(20.0) || !playing || !(19.5..22.0).contains(&at) {
            failures.push(format!(
                "a jump after an error: waits at {waits:?}, playing {playing}, at {at:.1} s"
            ));
        }

        player.stop();
        let slider = Rc::new(Cell::new(30.0));
        let moved = slider.clone();
        player.connect_seeked(move |seconds| moved.set(seconds));
        player.seek(30.0);
        if slider.get() != 0.0 {
            failures.push(format!("a jump after the end: at {}", slider.get()));
        }
    }

    /// With a real playbin (playbin_tests.rs runs it): about a second before the
    /// end of a track GStreamer has the next one, and would move that. A jump
    /// then still moves the track that plays.
    pub(crate) fn a_jump_at_the_very_end_stays_in_the_track(failures: &mut Vec<String>) {
        use crate::playbin_tests::{Server, run_until, silent_wav};
        let server = Server::start(silent_wav(60));
        let client = subsonic::Client::new(&server.url, "user", "password");
        let player = get();
        let long = Duration::from_secs(15);
        player.play(client, songs(&["e1", "e2"]).into(), 0, QueueOf::Songs);
        run_until(long, || player.position_secs().unwrap_or(0.0) >= 0.2);
        player.seek(57.0);
        let handed_over = run_until(long, || player.pending_switch().is_some());
        player.seek(10.0);
        run_until(Duration::from_millis(1500), || false);
        let at = player.position_secs().unwrap_or(0.0);
        let current = player.current().map(|song| song.id);
        if !handed_over || current.as_deref() != Some("e1") || !(10.0..13.0).contains(&at) {
            failures.push(format!(
                "a jump at the very end: handed over {handed_over}, {current:?} at {at:.1} s"
            ));
        }
        player.stop();
    }

    /// With a real playbin (playbin_tests.rs runs it): Volume Normalization
    /// turned on while a track plays holds from the next one on.
    pub(crate) fn a_change_of_the_gain_comes_with_the_next_track(failures: &mut Vec<String>) {
        use crate::playbin_tests::{Server, run_until, silent_wav};
        use gtk::gio::prelude::*;
        let server = Server::start(silent_wav(3));
        let client = subsonic::Client::new(&server.url, "user", "password");
        let player = get();
        let long = Duration::from_secs(15);
        let filter = || {
            player
                .playbin
                .property::<Option<gst::Element>>("audio-filter")
        };
        player.play(client, songs(&["n1", "n2"]).into(), 0, QueueOf::Songs);
        run_until(long, || player.position_secs().unwrap_or(0.0) >= 0.2);
        let before = filter().is_some();
        let _ = crate::settings().set_uint("replay-gain", 1);
        // As main.rs does when the setting changes.
        player.prepare_next();
        let next = run_until(long, || {
            player.position() == 1 && player.position_secs().unwrap_or(0.0) >= 0.2
        });
        let after = filter().is_some();
        let _ = crate::settings().set_uint("replay-gain", 0);
        player.stop();
        if before || !next || !after {
            failures.push(format!(
                "the gain turned on: before {before}, the next track {next}, with it {after}"
            ));
        }
    }

    /// With a real playbin (playbin_tests.rs runs it): another track started
    /// from a pause: the server is not told that the paused one plays again.
    pub(crate) fn another_track_after_a_pause_is_all_the_server_hears(failures: &mut Vec<String>) {
        use crate::playbin_tests::{Server, run_until, silent_wav};
        use gtk::gio::prelude::*;
        let settings = crate::settings();
        let _ = settings.set_boolean("report-listens", true);
        let server = Server::start(silent_wav(60));
        let client = subsonic::Client::new(&server.url, "user", "password");
        let player = get();
        player.report_support.set(Some(true));
        let long = Duration::from_secs(15);
        let reports = || -> Vec<(String, String)> {
            let of = |request: &str, key: &str| {
                let rest = request.split_once(&format!("{key}="))?.1;
                Some(rest.split(['&', ' ']).next()?.to_owned())
            };
            let requests = server.requests().into_iter();
            requests
                .filter(|request| request.contains("/reportPlayback"))
                .filter_map(|request| Some((of(&request, "mediaId")?, of(&request, "state")?)))
                .collect()
        };
        let told = |id: &str, state: &str| reports().contains(&(id.into(), state.into()));
        player.play(client.clone(), songs(&["h1"]).into(), 0, QueueOf::Songs);
        run_until(long, || player.position_secs().unwrap_or(0.0) >= 0.2);
        player.toggle_pause();
        let paused = run_until(long, || told("h1", "paused"));
        player.play(client, songs(&["h2"]).into(), 0, QueueOf::Songs);
        let started = run_until(long, || told("h2", "starting"));
        run_until(Duration::from_millis(300), || false);
        let again = told("h1", "playing");
        // Resumed itself, it is told.
        player.toggle_pause();
        run_until(long, || told("h2", "paused"));
        player.toggle_pause();
        let resumed = run_until(long, || told("h2", "playing"));
        if !paused || !started || again || !resumed {
            failures.push(format!("another track after a pause: {:?}", reports()));
        }
        player.stop();
        let _ = settings.set_boolean("report-listens", false);
        player.report_support.set(None);
    }

    /// With a real playbin (playbin_tests.rs runs it): in lower quality the
    /// server makes the file while it sends it, without a length and without
    /// a way to ask for a part. A jump then waits, silent, until the server
    /// has the whole file, and all the way the track is where the jump goes.
    /// If the server never has it, or cannot make one at all, the original file
    /// plays. On a metered network the user is told once.
    pub(crate) fn lower_quality_can_be_sought_once_the_server_has_it(failures: &mut Vec<String>) {
        use crate::playbin_tests::{Lower, Server, run_until, silent_wav};
        use gtk::gio::prelude::*;
        let server = Server::start(silent_wav(60));
        let client = subsonic::Client::new(&server.url, "user", "password");
        let player = get();
        let settings = crate::settings();
        let told: Rc<RefCell<Vec<String>>> = Rc::default();
        {
            let told = told.clone();
            player.set_error_handler(move |message| told.borrow_mut().push(message.to_string()));
        }
        let long = Duration::from_secs(15);
        let asked = |id: &str| -> Vec<bool> {
            let of_song = format!("id={id}&");
            let requests = server.requests().into_iter();
            requests
                .filter(|r| r.contains("/stream") && r.contains(&of_song))
                .map(|r| r.contains("maxBitRate=128"))
                .collect()
        };
        let plays_from = |seconds: f64| {
            run_until(long, || {
                let at = player.position_secs().unwrap_or(0.0);
                player.is_playing() && player.pending_seek.get().is_none() && at >= seconds
            })
        };
        let start = |ids: &[&str], at: f64| {
            let songs = songs(ids).into();
            player.play_from(client.clone(), songs, 0, at, QueueOf::Songs);
        };

        // Off: the original. On, but the file is small already: the original.
        start(&["q1"], 0.0);
        let plain = plays_from(0.2) && asked("q1") == [false];
        let _ = settings.set_boolean("lower-quality-streaming", true);
        let small = subsonic::Song {
            bit_rate: Some(96),
            ..songs(&["q2"]).remove(0)
        };
        player.play(client.clone(), vec![small].into(), 0, QueueOf::Songs);
        if !plain || !plays_from(0.2) || asked("q2") != [false] {
            failures.push(format!(
                "original files: asked {:?} {:?}",
                asked("q1"),
                asked("q2")
            ));
        }

        // A jump before the server has the whole: it waits there, and lands.
        server.set_lower(Lower::BeingMade);
        start(&["q3"], 0.0);
        if !plays_from(0.5) {
            failures.push("lower quality: q3 did not play".into());
        }
        player.seek(30.0);
        run_until(Duration::from_millis(1500), || false);
        let waits = player.resume_position() == Some(30.0) && player.is_playing();
        server.set_paced(true);
        server.set_lower(Lower::Ready);
        let landed = Cell::new(0.0);
        let on_the_way = run_until(long, || {
            landed.set(player.resume_position().unwrap_or(0.0));
            landed.get() < 29.0 || player.position_secs().is_some_and(|at| at >= 30.2)
        });
        server.set_paced(false);
        let all_lower = asked("q3").iter().all(|lower| *lower);
        if !waits || !on_the_way || landed.get() < 29.0 || !all_lower {
            failures.push(format!(
                "a jump in lower quality: waits {waits}, then at {}, asked {:?}",
                landed.get(),
                asked("q3")
            ));
        }

        // The same for a track that starts in the middle; paused meanwhile,
        // it stays paused.
        server.set_lower(Lower::BeingMade);
        start(&["q4"], 20.0);
        run_until(Duration::from_millis(500), || false);
        player.toggle_pause();
        server.set_lower(Lower::Ready);
        let landed = run_until(long, || player.pending_seek.get().is_none());
        run_until(Duration::from_millis(500), || false);
        let at = player.position_secs().unwrap_or(0.0);
        if !landed || !player.is_paused() || !(19.5..20.2).contains(&at) {
            failures.push(format!(
                "resumed in lower quality, then paused: landed {landed}, at {at:.1} s"
            ));
        }

        // The server never has the whole, or makes nothing: the original.
        server.set_lower(Lower::BeingMade);
        start(&["q5"], 25.0);
        let landed = plays_from(25.0);
        let last = asked("q5").last().copied();
        server.set_lower(Lower::Broken);
        start(&["q6"], 10.0);
        let played = plays_from(10.0);
        if !landed || last != Some(false) || !played || asked("q6").last() != Some(&false) {
            failures.push(format!(
                "no lower quality: never whole {landed}, asked {:?}; broken {played}, asked {:?}",
                asked("q5"),
                asked("q6")
            ));
        }
        if !told.borrow().is_empty() {
            failures.push(format!("lower quality told {:?}", told.borrow()));
        }

        // The same for a track that waits paused: it goes on waiting.
        server.set_lower(Lower::Ready);
        start(&["q10", "q11"], 0.0);
        let played = plays_from(0.2);
        player.toggle_pause();
        server.set_lower(Lower::Broken);
        player.remove(0);
        let original = run_until(long, || asked("q11").last() == Some(&false));
        run_until(Duration::from_millis(500), || false);
        if !played || !original || !player.is_paused() {
            failures.push(format!(
                "no lower quality while paused: played {played}, original {original}, paused {}",
                player.is_paused()
            ));
        }

        // Metered, and the server sends the original all the same: nothing is said.
        server.set_lower(Lower::Ready);
        let _ = settings.set_boolean("lower-quality-streaming", false);
        crate::quality::set_metered(true);
        let original = subsonic::Song {
            bit_rate: Some(129),
            duration: Some(60),
            ..songs(&["q12"]).remove(0)
        };
        player.play(client.clone(), vec![original].into(), 0, QueueOf::Songs);
        let played = plays_from(0.2);
        crate::quality::set_metered(false);
        if !played || asked("q12") != [true] || !told.borrow().is_empty() {
            failures.push(format!(
                "metered, an original: played {played}, asked {:?}, told {:?}",
                asked("q12"),
                told.borrow()
            ));
        }

        // Metered: lower from the next track on, and said once.
        start(&["q7", "q8", "q9"], 0.0);
        let before = plays_from(0.2);
        crate::quality::set_metered(true);
        player.prepare_next();
        player.jump(59.0);
        let gapless = run_until(long, || player.position() == 1) && plays_from(0.2);
        player.next();
        let next = plays_from(0.2);
        crate::quality::set_metered(false);
        let asked = [asked("q7"), asked("q8"), asked("q9")];
        let as_wanted =
            asked[0].iter().all(|lower| !lower) && asked[1..].iter().flatten().all(|lower| *lower);
        let note = [gettext("Lower quality to save data")];
        if !before || !gapless || !next || !as_wanted || *told.borrow() != note {
            failures.push(format!(
                "metered: played {before} {gapless} {next}, asked {asked:?}, told {:?}",
                told.borrow()
            ));
        }
        player.stop();
    }

    /// With a real playbin (playbin_tests.rs runs it): a server that can begin
    /// a stream anywhere is asked for one at every jump in lower quality, and
    /// the track is where the jump went, all the way to its end.
    pub(crate) fn lower_quality_begins_where_the_jump_goes(failures: &mut Vec<String>) {
        use crate::playbin_tests::{Lower, Server, run_until, silent_wav};
        use gtk::gio::prelude::*;
        let server = Server::start(silent_wav(60));
        server.set_from_anywhere();
        server.set_lower(Lower::BeingMade);
        let client = subsonic::Client::new(&server.url, "user", "password");
        let player = get();
        let settings = crate::settings();
        let _ = settings.set_boolean("lower-quality-streaming", true);
        let long = Duration::from_secs(15);
        player.connected(client.clone());
        if !run_until(long, || client.streams_from_anywhere()) {
            failures.push("from anywhere: the server was not asked".into());
        }
        let songs_of = |ids: &[&str], seconds: u32| -> Rc<[subsonic::Song]> {
            let mut songs = songs(ids);
            for song in &mut songs {
                song.duration = Some(seconds);
            }
            songs.into()
        };
        let start = |ids: &[&str], at: f64| {
            let songs = songs_of(ids, 60);
            player.play_from(client.clone(), songs, 0, at, QueueOf::Songs);
        };
        // The seconds the streams of a song were asked for from; None: the
        // original file.
        let asked = |id: &str| -> Vec<Option<u32>> {
            let of_song = format!("id={id}&");
            let requests = server.requests().into_iter();
            requests
                .filter(|r| r.contains("/stream") && r.contains(&of_song))
                .map(|r| {
                    r.contains("maxBitRate=128")
                        .then(|| crate::playbin_tests::time_offset(&r))
                })
                .collect()
        };
        let at = || player.position_secs().unwrap_or(0.0);
        let plays_in = |from: f64, to: f64| {
            run_until(long, || {
                player.is_playing()
                    && player.pending_seek.get().is_none()
                    && (from..to).contains(&at())
            })
        };

        // A jump: at once from there, and never seen anywhere else.
        start(&["o1"], 0.0);
        let played = plays_in(0.3, 5.0);
        player.seek(30.7);
        let lowest = Cell::new(f64::MAX);
        let landed = run_until(long, || {
            lowest.set(
                lowest
                    .get()
                    .min(player.resume_position().unwrap_or(f64::MAX)),
            );
            player.pending_seek.get().is_none() && at() >= 30.5
        });
        if !played || !landed || lowest.get() < 30.0 || at() > 32.0 {
            failures.push(format!(
                "a jump from anywhere: played {played}, landed {landed}, lowest {}, at {}",
                lowest.get(),
                at()
            ));
        }
        player.seek(10.0);
        if !plays_in(10.2, 12.0) || asked("o1") != [Some(0), Some(30), Some(10)] {
            failures.push(format!("a jump back: at {}, asked {:?}", at(), asked("o1")));
        }

        // Many in a row: the last place counts, and one connection stays.
        server.set_paced(true);
        start(&["o2"], 0.0);
        let played = plays_in(0.2, 5.0);
        for second in [10.0, 15.0, 20.0, 25.0, 30.0] {
            player.seek(second);
            run_until(Duration::from_millis(50), || false);
        }
        let landed = plays_in(30.2, 32.0);
        let one = run_until(Duration::from_secs(2), || server.being_sent() == 1);
        if !played || !landed || !one || asked("o2") != [Some(0), Some(10), Some(30)] {
            failures.push(format!(
                "jumps in a row: played {played}, landed {landed}, asked {:?}, sent {}",
                asked("o2"),
                server.being_sent()
            ));
        }
        server.set_paced(false);

        // Paused, it stays paused there, and goes on from there.
        player.toggle_pause();
        player.seek(40.0);
        let landed = run_until(long, || player.pending_seek.get().is_none());
        run_until(Duration::from_millis(500), || false);
        let (paused, there) = (player.is_paused(), at());
        player.toggle_pause();
        if !landed || !paused || !(39.9..40.2).contains(&there) || !plays_in(40.2, 42.0) {
            failures.push(format!(
                "a jump while paused: landed {landed}, paused {paused}, {there}, then {}",
                at()
            ));
        }

        // From the middle, then on to the next track: it begins at its start,
        // and a jump in it goes the same way. The very end is a second before.
        start(&["o3", "o4", "o5"], 20.0);
        let middle = plays_in(20.2, 22.0);
        player.seek(57.0);
        let next = run_until(long, || player.position() == 1) && plays_in(0.3, 3.0);
        player.seek(35.0);
        let jumped = plays_in(35.2, 37.0);
        player.seek(60.0);
        let last = run_until(long, || player.position() == 2) && plays_in(0.3, 3.0);
        let all = [asked("o3"), asked("o4"), asked("o5")];
        let wanted = [
            vec![Some(20), Some(57)],
            vec![Some(0), Some(35), Some(59)],
            vec![Some(0)],
        ];
        if !middle || !next || !jumped || !last || all != wanted {
            failures.push(format!(
                "from the middle to the next: {middle} {next} {jumped} {last}, asked {all:?}"
            ));
        }

        // A jump to the end, GStreamer already in the next track: the length it
        // tells is that one's, and no sign of a server that ignored the jump.
        start(&["o12", "o13"], 0.0);
        let played = plays_in(0.2, 5.0);
        player.seek(60.0);
        let landed = run_until(long, || player.pending_seek.get().is_none());
        std::thread::sleep(Duration::from_millis(1500));
        let switched = player.pending_switch().as_deref() == Some("o13");
        if !played || !landed || !switched || !player.begins_as_asked() {
            failures.push(format!(
                "a jump to the end: played {played}, landed {landed}, switched {switched}, {:?}",
                player.playbin.query_duration::<gst::ClockTime>()
            ));
        }

        // A server that gives the whole file all the same: sought in it.
        server.set_lower(Lower::Ready);
        start(&["o6"], 25.0);
        let begun = plays_in(25.2, 27.0);
        player.seek(45.0);
        if !begun || !plays_in(45.2, 47.0) {
            failures.push(format!("the whole file instead: {begun}, at {}", at()));
        }

        // One that cannot make it now: the original, from there.
        server.set_lower(Lower::BeingMade);
        start(&["o7"], 0.0);
        let begun = plays_in(0.2, 5.0);
        server.set_lower(Lower::Broken);
        player.seek(30.0);
        let landed = plays_in(30.2, 32.0);
        let original = asked("o7").last() == Some(&None);
        if !begun || !landed || !original || asked("o7")[..2] != [Some(0), Some(30)] {
            failures.push(format!(
                "a failed jump: {begun} {landed}, at {}, asked {:?}",
                at(),
                asked("o7")
            ));
        }

        // Half of the track is a listen, not half of the stream's rest.
        let server = Server::start(silent_wav(8));
        server.set_from_anywhere();
        server.set_lower(Lower::BeingMade);
        let client = subsonic::Client::new(&server.url, "user", "password");
        let _ = settings.set_boolean("report-listens", true);
        player.play(client.clone(), songs_of(&["o8"], 8), 0, QueueOf::Songs);
        run_until(long, || client.streams_from_anywhere());
        player.play_from(client, songs_of(&["o9"], 8), 0, 4.0, QueueOf::Songs);
        let played = plays_in(6.9, 8.0);
        let early = submissions(&server, "o9");
        if !played || early != 0 {
            failures.push(format!("a listen from the middle: {played}, sent {early}"));
        }
        // Of an original file its own length counts, not the library's.
        let _ = settings.set_boolean("lower-quality-streaming", false);
        let client = subsonic::Client::new(&server.url, "user", "password");
        player.play(client, songs_of(&["o10"], 60), 0, QueueOf::Songs);
        if !run_until(long, || submissions(&server, "o10") == 1) {
            failures.push("a listen of an original file did not come".into());
        }
        player.stop();
        let _ = settings.set_boolean("report-listens", false);
        let _ = settings.set_boolean("lower-quality-streaming", false);
    }

    /// The submissions of the song `id` the server got.
    fn submissions(server: &crate::playbin_tests::Server, id: &str) -> usize {
        server
            .requests()
            .iter()
            .filter(|r| {
                r.contains("/scrobble")
                    && r.contains(&format!("id={id}&"))
                    && r.contains("submission=true")
            })
            .count()
    }

    /// With a real playbin (playbin_tests.rs runs it): a listen comes due (half
    /// the track) while the server cannot be reached. It is kept, with the
    /// time it began, and the server gets it once, when the connection is back.
    pub(crate) fn a_finished_listen_waits_for_the_server(failures: &mut Vec<String>) {
        use crate::playbin_tests::{Server, run_until, silent_wav};
        use gtk::gio::prelude::*;
        crate::settings()
            .set_boolean("report-listens", true)
            .expect("report-listens cannot be set");
        write_unsent(&[]);
        let server = Server::start(silent_wav(24));
        let client = subsonic::Client::new(&server.url, "user", "password");
        let player = get();
        player.play(client.clone(), songs(&["l1"]).into(), 0, QueueOf::Songs);
        let long = Duration::from_secs(20);
        // The whole track came at once: it plays on without the server.
        run_until(long, || player.position_secs().unwrap_or(0.0) >= 8.0);
        server.set_up(false);
        run_until(long, || player.position_secs().unwrap_or(0.0) >= 14.0);
        let kept = unsent();
        // The time is that of the start of the track, 14 s ago.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let now = now.map_or(0, |now| now.as_millis() as i64);
        let ago = kept.first().map_or(0, |(_, _, time)| (now - time) / 1000);
        let sent_offline = submissions(&server, "l1");
        server.set_up(true);
        send_unsent_listens(client.clone());
        let sent = run_until(Duration::from_secs(5), || {
            submissions(&server, "l1") == 1 && unsent().is_empty()
        });
        let time = kept.first().map_or(0, |(_, _, time)| *time);
        let time = server
            .requests()
            .iter()
            .any(|r| r.contains("id=l1&") && r.contains(&format!("&time={time}")));
        if kept.len() != 1 || !(13..18).contains(&ago) || sent_offline != 0 || !sent || !time {
            failures.push(format!(
                "a listen due offline: kept {kept:?} of {ago} s ago, sent offline {sent_offline}, sent once back {sent} ({} times, with its time {time}), left {:?}",
                submissions(&server, "l1"),
                unsent()
            ));
        }
        player.stop();
        crate::settings()
            .set_boolean("report-listens", false)
            .expect("report-listens cannot be set");
    }

    /// With a real playbin (playbin_tests.rs runs it): a listen that comes due
    /// while a proxy answers 502 for the server waits too, and so do the
    /// listens kept before.
    pub(crate) fn a_finished_listen_waits_while_a_proxy_has_no_server(failures: &mut Vec<String>) {
        use crate::playbin_tests::{Server, run_until, silent_wav};
        use gtk::gio::prelude::*;
        crate::settings()
            .set_boolean("report-listens", true)
            .expect("report-listens cannot be set");
        let server = Server::start(silent_wav(24));
        let client = subsonic::Client::new(&server.url, "user", "password");
        write_unsent(&[(client.server_key(), "l0".into(), 1000)]);
        let player = get();
        player.play(client.clone(), songs(&["l1"]).into(), 0, QueueOf::Songs);
        let long = Duration::from_secs(20);
        run_until(long, || player.position_secs().unwrap_or(0.0) >= 8.0);
        server.set_bad_gateway(true);
        send_unsent_listens(client.clone());
        run_until(long, || player.position_secs().unwrap_or(0.0) >= 14.0);
        let kept: Vec<String> = unsent().into_iter().map(|(_, id, _)| id).collect();
        server.set_bad_gateway(false);
        send_unsent_listens(client);
        let sent = run_until(Duration::from_secs(5), || unsent().is_empty());
        if kept != ["l0", "l1"] || !sent {
            failures.push(format!(
                "listens due while a proxy had no server: kept {kept:?}, sent once back {sent}"
            ));
        }
        player.stop();
        crate::settings()
            .set_boolean("report-listens", false)
            .expect("report-listens cannot be set");
    }

    /// With a real playbin (playbin_tests.rs runs it): while anything repeats,
    /// Endless Radio adds nothing, also when the playing last track is removed
    /// from the queue, or Repeat is turned on while the server is asked.
    pub(crate) fn repeat_keeps_endless_radio_out(failures: &mut Vec<String>) {
        use crate::playbin_tests::{Server, run_until, silent_wav};
        use gtk::gio::prelude::*;
        let repeat = |mode: &str| {
            crate::settings()
                .set_string("repeat", mode)
                .expect("repeat cannot be set");
        };
        crate::settings()
            .set_boolean("endless-radio", true)
            .expect("endless-radio cannot be set");
        let server = Server::start(silent_wav(24));
        let client = subsonic::Client::new(&server.url, "user", "password");
        let asked = || {
            server
                .requests()
                .iter()
                .filter(|r| r.contains("getSimilarSongs"))
                .count()
        };
        let player = get();
        let start = || {
            player.play(
                client.clone(),
                songs(&["r1", "r2"]).into(),
                1,
                QueueOf::Songs,
            );
            run_until(Duration::from_secs(15), || {
                player.position_secs().unwrap_or(0.0) > 0.0
            })
        };
        let current = || player.current().map(|song| song.id);
        for (mode, plays) in [("queue", true), ("track", false)] {
            repeat(mode);
            let started = start();
            player.remove(1);
            run_until(Duration::from_millis(500), || asked() > 0);
            if !started
                || asked() > 0
                || player.is_playing() != plays
                || (plays && current().as_deref() != Some("r1"))
            {
                failures.push(format!(
                    "the last track removed, repeat {mode}: started {started}, radio asked {} times, playing {}, {:?}",
                    asked(),
                    player.is_playing(),
                    current()
                ));
            }
        }
        // With Repeat off the radio does ask; the answer comes with Repeat on.
        repeat("none");
        server.hold_similar(true);
        let started = start();
        player.remove(1);
        repeat("queue");
        server.hold_similar(false);
        let goes_on = run_until(Duration::from_secs(5), || {
            player.is_playing() && current().as_deref() == Some("r1")
        });
        if !started || asked() != 1 || !goes_on {
            failures.push(format!(
                "repeat turned on while the radio waits: started {started}, asked {} times, playing {}, {:?}",
                asked(),
                player.is_playing(),
                current()
            ));
        }
        repeat("none");
        crate::settings()
            .set_boolean("endless-radio", false)
            .expect("endless-radio cannot be set");
        player.stop();
    }

    /// With a real playbin (playbin_tests.rs runs it): a stream over https sent
    /// on to http stops there, and the login in its address goes nowhere.
    pub(crate) fn a_stream_never_goes_from_https_to_http(
        certificates: &crate::playbin_tests::tls::Certificates,
        failures: &mut Vec<String>,
    ) {
        use crate::playbin_tests::{run_until, silent_wav, tls};
        let secure = tls::Server::https(&certificates.self_signed("secure"));
        let plain = tls::Server::http();
        plain.set_sound(silent_wav(4));
        secure.redirect_to(&plain.url("http"));
        let player = get();
        // The certificate is not what this is about.
        let any = player.playbin.connect("source-setup", false, |values| {
            let source = values[1].get::<gst::Element>().expect("a source");
            source.set_property("ssl-strict", false);
            None
        });
        let client = subsonic::Client::new(&secure.url("https"), "user", "password");
        player.play(client, songs(&["s"]).into(), 0, QueueOf::Songs);
        let stopped = run_until(Duration::from_secs(10), || {
            !player.is_active() && !player.is_checking()
        });
        if !stopped || !secure.got_a_login() || plain.connections() > 0 {
            failures.push(format!(
                "https sent on to http: stopped {stopped}, https asked {}, http got {:?}",
                secure.requests().len(),
                plain.requests()
            ));
        }
        player.playbin.disconnect(any);
        player.stop();
    }

    /// With a real playbin (playbin_tests.rs runs it): a stream sent on to
    /// another server stops there, and the API key in its address goes nowhere;
    /// one sent on within the server plays.
    pub(crate) fn a_stream_takes_no_api_key_to_another_server(failures: &mut Vec<String>) {
        use crate::playbin_tests::{run_until, silent_wav, tls};
        let (server, other) = (tls::Server::http(), tls::Server::http());
        for server in [&server, &other] {
            server.take_no_tokens(true);
            server.set_sound(silent_wav(4));
        }
        let key = subsonic::Login::ApiKey("the-key".into());
        let client = subsonic::Client::new(&server.url("http"), "user", key);
        let player = get();
        let play = |to: &str| {
            server.redirect_to(to);
            let _ = crate::runtime().block_on(client.ping());
            player.play(client.clone(), songs(&["s"]).into(), 0, QueueOf::Songs);
            let plays = || player.position_secs().is_some_and(|at| at > 0.2);
            run_until(Duration::from_secs(10), || {
                plays() || !player.is_active() && !player.is_checking()
            });
            plays()
        };
        let (elsewhere, within) = (play(&other.url("http")), play("/music"));
        if elsewhere || other.connections() > 0 || !within {
            failures.push(format!(
                "a stream with an API key: plays elsewhere {elsewhere}, sent there {:?}, plays within the server {within}",
                other.requests()
            ));
        }
        player.stop();
    }

    /// With a real playbin (playbin_tests.rs runs it): a server whose
    /// certificate the user has trusted plays; when it changes, the track goes
    /// on to the end of what has come, and nothing more is asked for.
    pub(crate) fn a_changed_certificate_lets_only_what_has_come_play(
        certificates: &crate::playbin_tests::tls::Certificates,
        failures: &mut Vec<String>,
    ) {
        use crate::playbin_tests::{run_until, silent_wav, tls};
        let first = certificates.self_signed("first");
        let server = tls::Server::https(&first);
        server.set_sound(silent_wav(4));
        let address = server.url("https");
        let trust = crate::certificate::trust();
        let client = || subsonic::Client::with_trust(&address, "user", "password", trust);
        let player = get();
        let waits = |what: &dyn Fn() -> bool| run_until(Duration::from_secs(10), what);

        player.play(client(), songs(&["s", "n"]).into(), 0, QueueOf::Songs);
        let refused = waits(&|| !player.is_active() && !player.is_checking());
        if !refused || !server.requests().is_empty() {
            failures.push(format!(
                "not trusted yet: stopped {refused}, the server got {:?}",
                server.requests()
            ));
        }

        trust.accept(&address, first.der);
        let started = std::time::Instant::now();
        player.play(client(), songs(&["s"]).into(), 0, QueueOf::Songs);
        let plays = waits(&|| player.is_playing() && player.position_secs() > Some(0.5));
        server.set_certificate(&certificates.self_signed("second"));
        let before = server.requests().len();
        let ends = waits(&|| *player.state.borrow() == State::Ended);
        let took = started.elapsed();
        player.play(client(), songs(&["n"]).into(), 0, QueueOf::Songs);
        let stops = waits(&|| !player.is_active() && !player.is_checking());
        let after = server.requests().len();
        if !plays || !ends || took < Duration::from_secs(3) || !stops || after != before {
            failures.push(format!(
                "a changed certificate: played {plays}, to the end {ends} after {took:?}, \
                 the next one stopped {stops}, requests {before} then {after}"
            ));
        }
        trust.forget();
        player.stop();
    }

    /// With a real playbin (playbin_tests.rs runs it): while Endless Radio
    /// waits for the server, a pause, Stop or another track counts and the
    /// answer does not play over it; a change to the queue leaves the radio
    /// going.
    pub(crate) fn what_is_done_while_endless_radio_waits_counts(failures: &mut Vec<String>) {
        use crate::playbin_tests::{Server, run_until, silent_wav};
        use gtk::gio::prelude::*;
        let server = Server::start(silent_wav(24));
        server.set_similar(&["n1", "n2"]);
        let client = subsonic::Client::new(&server.url, "user", "password");
        let asked = || {
            server
                .requests()
                .iter()
                .filter(|r| r.contains("getSimilarSongs"))
                .count()
        };
        let player = get();
        type Case<'a> = (&'a str, bool, &'a dyn Fn(), State, &'a str);
        // What is done, whether the wait began with the last track removed
        // (else with its end), and what is there after the answer.
        let cases: [Case; 12] = [
            ("nothing", false, &|| {}, State::Playing, "n1"),
            (
                "a pause",
                false,
                &|| player.toggle_pause(),
                State::Paused,
                "n1",
            ),
            (
                "a pause and Play",
                false,
                &|| {
                    player.toggle_pause();
                    run_until(Duration::from_millis(100), || false);
                    player.toggle_pause();
                },
                State::Playing,
                "n1",
            ),
            (
                "a pause, the last track removed",
                true,
                &|| player.toggle_pause(),
                State::Paused,
                "n1",
            ),
            ("Stop", false, &|| player.stop(), State::Ended, "r2"),
            (
                "Stop, the last track removed",
                true,
                &|| player.stop(),
                State::Ended,
                "",
            ),
            ("Next", false, &|| player.next(), State::Playing, "n1"),
            (
                "a jump back",
                false,
                &|| player.seek(2.0),
                State::Playing,
                "r2",
            ),
            (
                "another track",
                false,
                &|| player.play_index(0),
                State::Playing,
                "r1",
            ),
            (
                "Clear Queue",
                false,
                &|| player.clear_rest(),
                State::Playing,
                "n1",
            ),
            (
                "Add to Queue",
                false,
                &|| {
                    player.enqueue(client.clone(), songs(&["added"])[0].clone());
                },
                State::Playing,
                "added",
            ),
            (
                "Endless Radio turned off",
                false,
                &|| {
                    crate::settings()
                        .set_boolean("endless-radio", false)
                        .expect("endless-radio cannot be set");
                },
                State::Ended,
                "r2",
            ),
        ];
        for (done, removed, act, state, plays) in cases {
            crate::settings()
                .set_boolean("endless-radio", true)
                .expect("endless-radio cannot be set");
            server.hold_similar(true);
            let before = asked();
            player.play(
                client.clone(),
                songs(&["r1", "r2"]).into(),
                1,
                QueueOf::Songs,
            );
            let started = run_until(Duration::from_secs(15), || {
                player.position_secs().unwrap_or(0.0) > 0.0
            });
            if removed {
                player.remove(1);
            } else {
                player.seek(23.8);
            }
            let waits = run_until(Duration::from_secs(10), || {
                asked() > before && player.radio_waits.get().is_some()
            });
            act();
            server.hold_similar(false);
            // Long enough for an answer that must not play to show itself.
            run_until(Duration::from_millis(600), || false);
            let current = player.current().map(|song| song.id).unwrap_or_default();
            let now = player.state.borrow().clone();
            let sounds = player.playbin.current_state() == gst::State::Playing
                && player.position_secs().is_some_and(|at| at < 20.0);
            if !started
                || !waits
                || now != state
                || current != plays
                || sounds != (state == State::Playing)
            {
                failures.push(format!(
                    "{done} while the radio waits: started {started}, asked {waits}, {now:?} ({current}), sound {sounds}"
                ));
            }
        }
        crate::settings()
            .set_boolean("endless-radio", false)
            .expect("endless-radio cannot be set");
        player.stop();
    }

    /// With a real playbin (playbin_tests.rs runs it): Endless Radio asks once,
    /// when the last track begins, and the songs it gets follow without a gap.
    /// What is done meanwhile drops the answer.
    pub(crate) fn endless_radio_asks_when_the_last_track_begins(failures: &mut Vec<String>) {
        use crate::playbin_tests::{Server, run_until, silent_wav};
        use gtk::gio::prelude::*;
        let radio = |on: bool| {
            crate::settings()
                .set_boolean("endless-radio", on)
                .expect("endless-radio cannot be set");
        };
        let server = Server::start(silent_wav(24));
        let client = subsonic::Client::new(&server.url, "user", "password");
        let asked = || {
            let requests = server.requests();
            let similar = requests.iter().filter(|r| r.contains("getSimilarSongs"));
            similar.count()
        };
        let player = get();
        let long = Duration::from_secs(15);
        let ids = || -> Vec<String> { player.queue().iter().map(|s| s.id.clone()).collect() };
        let current = || player.current().map(|song| song.id).unwrap_or_default();
        let plays = || run_until(long, || player.position_secs().unwrap_or(0.0) > 0.0);
        let start = |queue: &[&str], at: usize| {
            player.play(client.clone(), songs(queue).into(), at, QueueOf::Songs);
            plays()
        };
        let next = || player.next_uri.lock().ok().and_then(|next| next.clone());

        radio(true);
        server.set_similar(&["r1", "n1", "n2"]);
        let started = start(&["r1", "r2"], 0);
        run_until(Duration::from_millis(300), || false);
        let early = asked();
        player.play_index(1);
        let added = run_until(long, || ids() == ["r1", "r2", "n1", "n2"]);
        let ready = next().map(|(id, _)| id);
        let (before, playing) = (asked(), current());
        player.seek(23.5);
        let goes_on = run_until(long, || current() == "n1" && player.is_playing());
        let once = asked();
        player.play_index(3);
        let again = run_until(long, || asked() == 2);
        if !started
            || early != 0
            || !added
            || ready.as_deref() != Some("n1")
            || (before, playing.as_str()) != (1, "r2")
            || !goes_on
            || once != 1
            || !again
        {
            failures.push(format!(
                "the last track begins: started {started}, asked {early} times before it, added {added}, \
                 next {ready:?}, asked {before} times in {playing}, goes on {goes_on}, asked {once}, \
                 again at the new last track {again}"
            ));
        }
        player.stop();

        type Case<'a> = (&'a str, &'a dyn Fn(), &'a [&'a str], usize);
        // What is done while the server is asked, the queue after the answer,
        // and how many requests there were.
        let cases: [Case; 6] = [
            (
                "Add to Queue",
                &|| {
                    player.enqueue(client.clone(), songs(&["added"])[0].clone());
                },
                &["r1", "r2", "added"],
                1,
            ),
            ("Remove", &|| player.remove(0), &["r2"], 1),
            ("Stop", &|| player.stop(), &["r1", "r2"], 1),
            ("another track", &|| player.play_index(0), &["r1", "r2"], 1),
            (
                "Endless Radio turned off",
                &|| radio(false),
                &["r1", "r2"],
                1,
            ),
            (
                "another queue",
                &|| {
                    start(&["x"], 0);
                },
                &["x", "r1", "n1", "n2"],
                2,
            ),
        ];
        for (done, act, queue, requests) in cases {
            radio(true);
            server.hold_similar(true);
            let before = asked();
            let started = start(&["r1", "r2"], 1);
            let asks = run_until(long, || asked() > before);
            act();
            run_until(Duration::from_millis(200), || false);
            let at_once = asked() - before;
            server.hold_similar(false);
            run_until(Duration::from_millis(600), || false);
            let in_all = asked() - before;
            if !started || !asks || at_once != 1 || in_all != requests || ids() != queue {
                failures.push(format!(
                    "{done} while the radio asks ahead: started {started}, asked {asks}, \
                     {at_once} at once, {in_all} in all, queue {:?}",
                    ids()
                ));
            }
            player.stop();
        }

        // No songs, or an error: nothing is said until the queue ends, and
        // there the server is asked once more.
        radio(true);
        server.set_similar(&[]);
        let before = asked();
        let started = start(&["r1", "r2"], 1);
        let asks = run_until(long, || asked() == before + 1 && !player.radio_asking.get());
        let playing = player.is_playing() && ids() == ["r1", "r2"];
        player.seek(23.5);
        let ends = run_until(long, || *player.state.borrow() == State::Ended);
        let in_all = asked() - before;
        if !started || !asks || !playing || !ends || in_all != 2 {
            failures.push(format!(
                "the radio finds nothing: started {started}, asked {asks}, plays on {playing}, \
                 ends {ends}, asked {in_all} times"
            ));
        }
        radio(false);
        player.stop();
    }

    /// With a real playbin (playbin_tests.rs runs it): Play after a failed
    /// stream goes on with the same listen, so what was played counts (and a
    /// listen already submitted is not submitted twice).
    pub(crate) fn a_listen_goes_on_after_a_failed_stream(failures: &mut Vec<String>) {
        use crate::playbin_tests::{Server, run_until, silent_wav};
        use gtk::gio::prelude::*;
        crate::settings()
            .set_boolean("report-listens", true)
            .expect("report-listens cannot be set");
        let server = Server::start(silent_wav(24));
        let client = subsonic::Client::new(&server.url, "user", "password");
        let player = get();
        let long = Duration::from_secs(20);
        player.play(client.clone(), songs(&["l2"]).into(), 0, QueueOf::Songs);
        run_until(long, || player.position_secs().unwrap_or(0.0) >= 6.0);
        // The server goes: a jump fails, the track waits at 6 s.
        server.set_up(false);
        let at = player.position_secs().unwrap_or(0.0);
        player.seek(at + 5.0);
        run_until(long, || player.failure().is_some() && !player.is_checking());
        server.set_up(true);
        player.toggle_pause();
        // Half of 24 s is 12 s played: 6 before, 6 after, so at about 12 s;
        // counted from nothing again it would come at about 18 s.
        let sent = run_until(long, || submissions(&server, "l2") == 1);
        let when = player.position_secs().unwrap_or(0.0);
        if !sent || when > 15.5 {
            failures.push(format!(
                "a listen after a failed stream: submitted {sent}, at {when:.1} s of the track (was at {at:.1} s when it failed)"
            ));
        }
        player.stop();
        crate::settings()
            .set_boolean("report-listens", false)
            .expect("report-listens cannot be set");
    }

    /// The songs whose listens wait for the server.
    pub(crate) fn kept_listens() -> Vec<String> {
        unsent().into_iter().map(|(_, id, _)| id).collect()
    }

    fn songs(ids: &[&str]) -> Vec<subsonic::Song> {
        ids.iter()
            .map(|id| subsonic::Song {
                id: (*id).into(),
                title: (*id).into(),
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn a_track_without_gain_tags_does_not_play_with_the_gain_before() {
        gst::init().expect("GStreamer");
        let filter = replay_gain_filter(false).expect("no filter");
        let gain = filter.by_name("rg").expect("no rgvolume");
        let sink = gst::ElementFactory::make("fakesink").build().expect("sink");
        let pipeline = gst::Pipeline::new();
        pipeline.add_many([filter.upcast_ref(), &sink]).unwrap();
        filter.link(&sink).unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let pad = filter.static_pad("sink").expect("no pad");
        let caps = gst::Caps::builder("audio/x-raw")
            .field("format", "S16LE")
            .field("layout", "interleaved")
            .field("rate", 8000i32)
            .field("channels", 1i32)
            .build();
        // A track that follows without a gap: no end of the one before comes.
        let begin = |name: &str, gain: Option<f64>| {
            pad.send_event(gst::event::StreamStart::new(name));
            pad.send_event(gst::event::Caps::new(&caps));
            let segment = gst::FormattedSegment::<gst::ClockTime>::new();
            pad.send_event(gst::event::Segment::new(&segment));
            if let Some(gain) = gain {
                let mut tags = gst::TagList::new();
                tags.make_mut()
                    .add::<gst::tags::TrackGain>(&gain, gst::TagMergeMode::Replace);
                pad.send_event(gst::event::Tag::new(tags));
            }
        };
        let applied = || gain.property::<f64>("target-gain");
        begin("loud", Some(-12.0));
        let loud = applied();
        begin("untagged", None);
        let untagged = applied();
        begin("quiet", Some(-3.0));
        let quiet = applied();
        pipeline.set_state(gst::State::Null).unwrap();
        assert_eq!((loud, untagged, quiet), (-12.0, 0.0, -3.0));
    }

    #[test]
    fn past_the_end_only_a_queue_that_repeats_goes_on() {
        let all = |_| true;
        assert_eq!(playable_from(2, 3, false, all), 2);
        assert_eq!(playable_from(3, 3, false, all), 3, "the end");
        assert_eq!(playable_from(3, 3, true, all), 0);
        assert_eq!(playable_from(1, 0, false, all), 1, "an empty queue ends");
    }

    #[test]
    fn what_cannot_play_is_passed_over() {
        // Of five tracks only the second and the fourth can play.
        let some = |index| index == 1 || index == 3;
        assert_eq!(playable_from(2, 5, false, some), 3);
        assert_eq!(playable_from(4, 5, false, some), 4, "none is left");
        assert_eq!(playable_from(4, 5, true, some), 1, "round to the start");
        let one = |index| index == 3;
        assert_eq!(playable_from(4, 5, true, one), 3, "the same again");
        assert_eq!(playable_from(4, 5, true, |_| false), 4);
    }

    #[test]
    fn the_playing_track_keeps_playing_when_tracks_are_dragged() {
        // Playing the third track (2) of five.
        assert_eq!(moved_position(2, 2, 4), 4, "the playing one moves");
        assert_eq!(moved_position(2, 0, 3), 1, "one before it goes after it");
        assert_eq!(moved_position(2, 4, 0), 3, "one after it goes before it");
        assert_eq!(moved_position(2, 3, 4), 2, "both after it");
        assert_eq!(moved_position(2, 0, 1), 2, "both before it");
        assert_eq!(
            moved_position(2, 0, 2),
            1,
            "one put in its place pushes it back"
        );
    }

    #[test]
    fn play_next_goes_after_the_track_already_with_gstreamer() {
        let queue = songs(&["a", "b", "c", "d"]);
        assert_eq!(play_next_index(&queue, 1, None), 2);
        // "c" is handed over: after it.
        assert_eq!(play_next_index(&queue, 1, Some("c")), 3);
        // Moved further meanwhile: still after it.
        assert_eq!(play_next_index(&queue, 1, Some("d")), 4);
        // Not in the queue any more: right after the playing one.
        assert_eq!(play_next_index(&queue, 1, Some("x")), 2);
        assert_eq!(play_next_index(&queue, 3, None), 4, "at the end");
        assert_eq!(play_next_index(&[], 0, None), 0);
    }

    #[test]
    fn shuffling_leaves_the_playing_and_the_handed_over_track() {
        let queue = songs(&["a", "b", "c", "d"]);
        assert_eq!(shuffle_start(&queue, 0, None), 1);
        assert_eq!(shuffle_start(&queue, 0, Some("b")), 2);
        assert_eq!(
            shuffle_start(&queue, 0, Some("d")),
            1,
            "only the next one counts"
        );
        assert_eq!(shuffle_start(&queue, 3, None), 4);
    }
}
