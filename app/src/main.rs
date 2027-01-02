mod a11y;
mod about;
mod album_card;
mod album_page;
mod artist_avatar;
mod artist_card;
mod artist_page;
mod background;
mod certificate;
mod continue_tile;
mod cover_image;
mod cover_play;
mod covers;
mod dates;
mod download_button;
mod download_store;
mod downloads;
mod downloads_page;
mod eq_bars;
mod favorites;
mod favorites_header;
mod format;
mod genre_card;
mod genre_page;
mod genres;
mod headed_grid;
mod large_player;
mod library;
mod list_fill;
mod login_page;
mod main_view;
mod mini_player;
mod mpris;
mod now_playing;
mod offline_banner;
mod page_title;
mod play_row;
#[cfg(test)]
mod playbin_tests;
mod player;
mod player_controls;
mod playlist_edit;
mod playlist_page;
mod preferences;
mod quality;
mod queue_page;
mod random_songs;
mod reconnect;
mod results_view;
mod resume;
mod search_page;
mod search_provider;
mod secrets;
mod shelf;
mod similar;
mod song_menu;
mod song_row;
mod start_page;
mod steady_bin;
mod tiled_cover;
mod tint;
mod tint_layer;
mod tuner;
mod welcome_page;
#[cfg(test)]
mod window_tests;
mod year_scale;

use adw::prelude::*;
use gettextrs::{LocaleCategory, gettext, pgettext};
use gtk::{gio, glib};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

use login_page::LoginPage;
use main_view::MainView;
use mini_player::MiniPlayer;
use now_playing::NowPlaying;
use welcome_page::WelcomePage;

// The ID of the settings, the D-Bus names and the Flatpak, and the name shown.
const APP_ID: &str = "io.github.tomaszbojanowski.Vumi";
const APP_NAME: &str = "Vumi";

const GETTEXT_PACKAGE: &str = "vumi";
// Set by Meson at build time; the fallback matches the Flatpak prefix.
const LOCALEDIR: &str = match option_env!("LOCALEDIR") {
    Some(dir) => dir,
    None => "/app/share/locale",
};
// Where Meson installs the resource bundle; the fallback matches the Flatpak.
const PKGDATADIR: &str = match option_env!("PKGDATADIR") {
    Some(dir) => dir,
    None => "/app/share/vumi",
};
// The translated metainfo in that bundle: the About dialog's "What's New".
const METAINFO: &str =
    "/io/github/tomaszbojanowski/Vumi/io.github.tomaszbojanowski.Vumi.metainfo.xml";

fn main() -> glib::ExitCode {
    START.get_or_init(Instant::now);
    // Translations: use the system language and our installed catalogs.
    // SAFETY: called first in main, before tokio or GTK start any threads.
    unsafe { gettextrs::setlocale(LocaleCategory::LcAll, "") };
    gettextrs::bindtextdomain(GETTEXT_PACKAGE, LOCALEDIR).expect("failed to bind text domain");
    gettextrs::bind_textdomain_codeset(GETTEXT_PACKAGE, "UTF-8")
        .expect("failed to set text domain encoding");
    gettextrs::textdomain(GETTEXT_PACKAGE).expect("failed to set text domain");
    load_resources();

    let app: adw::Application = search_provider::App::new().upcast();
    app.connect_startup(|app| {
        load_css();
        // Started for a search alone (search_provider): it waits so many
        // milliseconds for the next question.
        app.set_inactivity_timeout(10_000);
    });
    app.connect_activate(build_ui);
    let leaving = Rc::new(Cell::new(None));
    app.connect_shutdown({
        let leaving = leaving.clone();
        move |app| leaving.set(background::leave_list_at_the_end(app))
    });
    let code = app.run();
    if let Some(leaving) = leaving.take() {
        let _ = leaving.join();
    }
    code
}

/// Where playback is gets saved whenever the app ends.
fn save_at_the_end(app: &adw::Application) {
    // SIGTERM (the session ends, or the system stops the app): saved, then
    // the app quits cleanly.
    let app_weak = app.downgrade();
    resume::save_on_terminate(move || {
        if let Some(app) = app_weak.upgrade() {
            app.quit();
        }
    });
    app.connect_shutdown(|_| {
        resume::save_now();
        player::shutdown()
    });
    // Logging out or shutting down: GNOME asks the app first (GTK registers
    // with the session manager by itself, through the portal inside Flatpak),
    // before anything is stopped.
    app.connect_query_end(|_| {
        resume::save_now();
        player::get().save_volume_now();
    });
}

/// The app's settings: one object for the whole run (on each thread), so
/// busy paths (the player asks for Repeat at every track) make no new
/// object, and change signals stay connected.
fn settings() -> gio::Settings {
    thread_local! {
        static SETTINGS: gio::Settings = gio::Settings::new(APP_ID);
    }
    SETTINGS.with(Clone::clone)
}

/// One shared tokio runtime for all network work, off the GTK main thread.
fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| Runtime::new().expect("failed to start tokio runtime"))
}

fn build_ui(app: &adw::Application) {
    // Launched again while running: bring the existing window forward instead
    // of building a second one (with a second login and sync).
    if let Some(window) = app.active_window() {
        window.present();
        return;
    }
    // From now on the app ends with its window.
    app.set_inactivity_timeout(0);
    save_at_the_end(app);

    let settings = crate::settings();

    let nav = adw::NavigationView::new();
    let main = MainView::new();
    let login_page = LoginPage::new(&nav, &settings, &main);

    set_reconnect(&nav, &login_page, &main);
    watch_connection(&main);

    // With saved credentials the main view shows up at once and the
    // connection happens in the background. Otherwise: welcome or login.
    let saved_url = settings.string("server-url").to_string();
    let saved_user = settings.string("username").to_string();
    if !saved_url.is_empty() && !saved_user.is_empty() {
        nav.push(&main);
        main.load_cached(subsonic::server_key(&saved_url, &saved_user));
        main.retry_now(false);
    } else if settings.boolean("welcome-shown") {
        nav.push(&login_page);
    } else {
        nav.push(&WelcomePage::new(&nav, login_page.upcast_ref(), &settings));
    }

    // Short in-app messages (e.g. a failed action) appear over the whole window.
    let toasts = adw::ToastOverlay::new();
    // Wherever a song plays, it shows its album's cover.
    {
        let main_weak = main.downgrade();
        covers::set_song_cover(move |song| match main_weak.upgrade() {
            Some(main) => main.song_cover(song),
            None => song.cover_art.clone(),
        });
    }
    // The now-playing card lives at the bottom of the sidebar.
    main.set_now_playing(&NowPlaying::new());

    // Narrow windows: a compact bar that opens the large player.
    let mini = MiniPlayer::new();
    let main_weak = main.downgrade();
    mini.connect_open(move || {
        if let Some(main) = main_weak.upgrade() {
            main.open_large_player();
        }
    });
    main.set_mini_player(&mini);
    keep_toasts_above_bar(&toasts, &main);

    // Remember what plays, for "Continue Listening" on the next start.
    resume::watch();

    // Media controls in GNOME Shell, on the lock screen and on media keys.
    mpris::start(app);

    follow_settings();
    show_playback_errors(&toasts);
    toasts.set_child(Some(&nav));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title(APP_NAME)
        .width_request(WINDOW_MIN_WIDTH)
        .height_request(294)
        .content(&toasts)
        .build();

    // Back to the window while offline: an attempt to connect.
    {
        let main_weak = main.downgrade();
        window.connect_is_active_notify(move |window| {
            if let (true, Some(main)) = (window.is_active(), main_weak.upgrade()) {
                main.retry_soon();
            }
        });
    }

    keep_window_size(app, &window);

    add_window_actions(app, &window, &main);
    cover_play::watch(&window);
    add_playback_actions(app, &main, &toasts);
    add_logout(app, &nav, &login_page, &main);
    keep_playing_when_closed(app, &window);

    window.present();
}

/// Connecting with the saved login: at start, on Retry in the offline
/// banner, and by itself while the server cannot be reached. A weak
/// reference, so the view does not keep itself alive through it.
fn set_reconnect(nav: &adw::NavigationView, login_page: &LoginPage, main: &MainView) {
    let settings = crate::settings();
    let nav = nav.clone();
    let login_page = login_page.clone();
    let main_weak = main.downgrade();
    main.set_reconnect(move |quiet| {
        if let Some(main) = main_weak.upgrade() {
            auto_connect(
                &nav,
                &login_page,
                &main,
                settings.string("server-url").to_string(),
                settings.string("username").to_string(),
                quiet,
            );
        }
    });
}

/// What makes the view ask the server, or try to connect again.
fn watch_connection(main: &MainView) {
    // A failed request (an album page, a stream) makes the view ask the server.
    {
        let main_weak = main.downgrade();
        reconnect::set_failure_handler(move || {
            if let Some(main) = main_weak.upgrade() {
                main.check_connection();
            }
        });
        // The player found the server gone: asked again at once.
        let main_weak = main.downgrade();
        reconnect::set_lost_handler(move || {
            if let Some(main) = main_weak.upgrade() {
                main.server_lost();
            }
        });
    }
    // Playing while offline makes the view try to connect (at most every 10 s).
    {
        let main_weak = main.downgrade();
        reconnect::set_wake_handler(move || {
            if let Some(main) = main_weak.upgrade() {
                main.retry_soon();
            }
        });
    }
    // The network coming back starts an attempt at once; the network going
    // away makes the view ask the server.
    {
        let main_weak = main.downgrade();
        gtk::gio::NetworkMonitor::default().connect_network_changed(move |_, available| {
            if let Some(main) = main_weak.upgrade() {
                main.network_changed(available);
            }
        });
        let monitor = gtk::gio::NetworkMonitor::default();
        quality::set_metered(monitor.is_network_metered());
        monitor.connect_network_metered_notify(|monitor| {
            quality::set_metered(monitor.is_network_metered());
            player::get().prepare_next();
            downloads::go_on();
        });
    }
}

/// The settings that act at once, wherever they are changed.
fn follow_settings() {
    // What is downloaded plays from the disk, also the track handed to
    // GStreamer ahead.
    downloads::watch(|| {
        crate::player::get().prepare_next();
        true
    });
    // Style (Preferences): follow the system, or always light or dark.
    let settings = crate::settings();
    let apply = |settings: &gtk::gio::Settings| {
        let scheme = match settings.uint("color-scheme") {
            1 => adw::ColorScheme::ForceLight,
            2 => adw::ColorScheme::ForceDark,
            _ => adw::ColorScheme::Default,
        };
        adw::StyleManager::default().set_color_scheme(scheme);
    };
    apply(&settings);
    settings.connect_changed(Some("color-scheme"), move |settings, _| apply(settings));
    for key in [
        "lower-quality-streaming",
        "lower-quality-metered",
        "replay-gain",
    ] {
        settings.connect_changed(Some(key), |_, _| crate::player::get().prepare_next());
    }
    // Repeat: the track handed to GStreamer ahead follows at once.
    settings.connect_changed(Some("repeat"), |_, _| crate::player::get().order_changed());
}

/// Playback errors appear in the window, not only in the terminal. The same
/// message again while it is still there (a slider dragged offline, in
/// several jumps) does not queue up behind it. With the window hidden
/// (playing in the background, media keys) a toast would never be seen: a
/// notification says it instead.
fn show_playback_errors(toasts: &adw::ToastOverlay) {
    let toasts_weak = toasts.downgrade();
    let last: std::cell::RefCell<Option<(String, glib::WeakRef<adw::Toast>)>> =
        std::cell::RefCell::default();
    player::get().set_error_handler(move |message| {
        let Some(toasts) = toasts_weak.upgrade() else {
            return;
        };
        let window = toasts.root().and_downcast::<gtk::Window>();
        if let Some(window) = window.filter(|window| !window.is_visible()) {
            let player = player::get();
            // Playback has ended for good: keep_playing_when_closed has said it.
            if player.failure().is_some() && !player.waits_for_server() {
                return;
            }
            if let Some(app) = window.application() {
                let notification = gtk::gio::Notification::new(message);
                app.send_notification(Some("playback-error"), &notification);
            }
            return;
        }
        let shown = last
            .borrow()
            .as_ref()
            .is_some_and(|(text, toast)| text == message && toast.upgrade().is_some());
        if shown {
            return;
        }
        let toast = text_toast(&toasts, message, None);
        last.replace(Some((message.to_owned(), toast.downgrade())));
        toasts.add_toast(toast);
    });
}

/// The search field, the main menu and the sync, with their shortcuts.
fn add_window_actions(app: &adw::Application, window: &adw::ApplicationWindow, main: &MainView) {
    // Ctrl+F: to the search field.
    let search = gtk::gio::SimpleAction::new("search", None);
    let main_weak = main.downgrade();
    search.connect_activate(move |_, _| {
        if let Some(main) = main_weak.upgrade() {
            main.focus_search();
        }
    });
    window.add_action(&search);
    app.set_accels_for_action("win.search", &["<Control>f"]);

    // Ctrl+Enter on an album's card: what Play on its cover does.
    let play_album = gtk::gio::SimpleAction::new("play-album", None);
    let window_weak = window.downgrade();
    play_album.connect_activate(move |_, _| {
        if let Some(window) = window_weak.upgrade() {
            cover_play::play_focused(&window);
        }
    });
    window.add_action(&play_album);
    app.set_accels_for_action("win.play-album", &["<Control>Return", "<Control>KP_Enter"]);

    // From GNOME Shell's search: a result, or the search itself.
    let open_result = gtk::gio::SimpleAction::new("open-result", Some(glib::VariantTy::STRING));
    let main_weak = main.downgrade();
    open_result.connect_activate(move |_, result| {
        if let (Some(main), Some(result)) = (main_weak.upgrade(), result.and_then(|r| r.str())) {
            main.open_result(result);
        }
    });
    app.add_action(&open_result);
    let search_for = gtk::gio::SimpleAction::new("search-for", Some(glib::VariantTy::STRING));
    let main_weak = main.downgrade();
    search_for.connect_activate(move |_, text| {
        if let (Some(main), Some(text)) = (main_weak.upgrade(), text.and_then(|t| t.str())) {
            main.search_for(text);
        }
    });
    app.add_action(&search_for);

    // Preferences (Ctrl+,): a dialog over the window.
    let preferences = gtk::gio::SimpleAction::new("preferences", None);
    let window_weak = window.downgrade();
    let main_weak = main.downgrade();
    preferences.connect_activate(move |_, _| {
        if let (Some(window), Some(main)) = (window_weak.upgrade(), main_weak.upgrade()) {
            adw::prelude::AdwDialogExt::present(
                &crate::preferences::Preferences::new(&main),
                Some(&window),
            );
        }
    });
    app.add_action(&preferences);
    app.set_accels_for_action("app.preferences", &["<Control>comma"]);

    // Sync the library now (Preferences).
    let sync = gtk::gio::SimpleAction::new("sync", None);
    let main_for_sync = main.downgrade();
    sync.connect_activate(move |_, _| {
        if let Some(main) = main_for_sync.upgrade() {
            main.sync_now();
        }
    });
    app.add_action(&sync);
    app.set_accels_for_action("app.sync", &["<Control>r"]);

    // Quit for real: closing the window may only hide it while music plays.
    let quit = gtk::gio::SimpleAction::new("quit", None);
    let app_for_quit = app.downgrade();
    quit.connect_activate(move |_, _| {
        if let Some(app) = app_for_quit.upgrade() {
            app.quit();
        }
    });
    app.add_action(&quit);
    app.set_accels_for_action("app.quit", &["<Control>q"]);

    // About Vumi (main menu).
    let about = gtk::gio::SimpleAction::new("about", None);
    let window_for_about = window.downgrade();
    about.connect_activate(move |_, _| {
        if let Some(window) = window_for_about.upgrade() {
            show_about(&window);
        }
    });
    app.add_action(&about);

    // Keyboard Shortcuts (main menu, Ctrl+?).
    let shortcuts = gtk::gio::SimpleAction::new("shortcuts", None);
    let window_for_shortcuts = window.downgrade();
    shortcuts.connect_activate(move |_, _| {
        if let Some(window) = window_for_shortcuts.upgrade() {
            show_shortcuts(&window);
        }
    });
    app.add_action(&shortcuts);
    app.set_accels_for_action("app.shortcuts", &["<Control>question"]);
}

/// Playback from the keyboard, and Repeat.
fn add_playback_actions(app: &adw::Application, main: &MainView, toasts: &adw::ToastOverlay) {
    // The repeat button in the player, and its shortcut. A mode changed from
    // the keyboard while the button is out of sight is said in a toast.
    let change_repeat = gtk::gio::SimpleAction::new("change-repeat", None);
    let main_weak = main.downgrade();
    let toasts_weak = toasts.downgrade();
    let said = glib::WeakRef::<adw::Toast>::new();
    change_repeat.connect_activate(move |_, _| {
        let mode = player::next_repeat(&player::repeat_mode());
        let _ = crate::settings().set_string("repeat", mode);
        let (Some(main), Some(toasts)) = (main_weak.upgrade(), toasts_weak.upgrade()) else {
            return;
        };
        let text = player::repeat_text(mode);
        // Toasts wait for one another: the last mode must not wait for the
        // ones passed on the way to it.
        if let Some(toast) = said.upgrade() {
            toast.dismiss();
        }
        if main.shows_player() {
            let said = toasts.upcast_ref::<gtk::Widget>();
            said.announce(&text, gtk::AccessibleAnnouncementPriority::Medium);
        } else {
            let toast = text_toast(&toasts, &text, None);
            said.set(Some(&toast));
            toasts.add_toast(toast);
        }
    });
    app.add_action(&change_repeat);
    app.set_accels_for_action("app.change-repeat", &["<Control><Shift>r"]);

    // Playback from the keyboard, as in GNOME Music. Not plain Space: the
    // search entry needs it.
    let playback: [(&str, &str, fn()); 3] = [
        ("play-pause", "<Control>space", || {
            crate::player::get().toggle_pause();
        }),
        ("previous", "<Control>b", || {
            crate::player::get().previous();
        }),
        ("next", "<Control>n", || {
            crate::player::get().next();
        }),
    ];
    for (name, accel, run) in playback {
        let action = gtk::gio::SimpleAction::new(name, None);
        action.connect_activate(move |_, _| run());
        app.add_action(&action);
        app.set_accels_for_action(&format!("app.{name}"), &[accel]);
    }
}

/// Log out (Preferences): stop, forget the password, back to the login page.
/// The server address and the user stay filled in; the local library stays
/// too (it is kept per server and user).
fn add_logout(
    app: &adw::Application,
    nav: &adw::NavigationView,
    login_page: &LoginPage,
    main: &MainView,
) {
    let logout = gtk::gio::SimpleAction::new("logout", None);
    let nav = nav.clone();
    let settings = crate::settings();
    let login_page = login_page.clone();
    let main = main.downgrade();
    logout.connect_activate(move |_, _| {
        crate::player::get().reset();
        downloads::log_out();
        if let Some(main) = main.upgrade() {
            main.log_out();
        }
        let url = settings.string("server-url").to_string();
        let user = settings.string("username").to_string();
        resume::forget_queue(subsonic::server_key(&url, &user));
        certificate::forget();
        let by_key = login_page::is_by_key();
        let login = login_page.clone();
        gtk::glib::spawn_future_local(async move {
            let result = crate::runtime()
                .spawn(async move { crate::secrets::delete_login(&url, &user).await })
                .await;
            let error = match result {
                Ok(Ok(())) => return,
                Ok(Err(e)) => e.to_string(),
                Err(e) => e.to_string(),
            };
            // The address and the user stay, so the login left in the
            // keyring would log in again at the next start: the login
            // page says so, as for a keyring it cannot read.
            eprintln!("Could not remove the saved login: {error}");
            login.show_error(&if by_key {
                gettext("Could not remove the API key from the keyring")
            } else {
                gettext("Could not remove the password from the keyring")
            });
        });
        login_page.forget();
        nav.replace(&[login_page.clone().upcast()]);
    });
    app.add_action(&logout);
}

/// The window closed while music plays, and the end of that music.
fn keep_playing_when_closed(app: &adw::Application, window: &adw::ApplicationWindow) {
    // Closing the window while music is loaded (Preferences: "Play After the
    // Window Is Closed") only hides it: the music goes on, controlled from
    // GNOME Shell (MPRIS). Opening the app again, or Raise from Shell, shows it.
    {
        let settings = crate::settings();
        window.connect_close_request(move |window| {
            if settings.boolean("background-playback") && crate::player::get().is_active() {
                window.set_visible(false);
                crate::background::request();
                return gtk::glib::Propagation::Stop;
            }
            gtk::glib::Propagation::Proceed
        });
    }
    // Hidden, and the music has stopped (end of the queue, Stop from Shell,
    // an error): nothing is left to do, so the app quits. Pausing does not
    // count. An error is shown as a notification first: the window's toast
    // would never be seen. Stopped because the server went away is not the
    // end: the app stays, and Play (media keys, GNOME Shell) goes on once the
    // connection is back.
    {
        let window_weak = window.downgrade();
        let app_weak = app.downgrade();
        crate::player::get().connect_changed(move || {
            let (Some(window), Some(app)) = (window_weak.upgrade(), app_weak.upgrade()) else {
                return;
            };
            // A failed stream waits for the server's answer: the message
            // (and so the notification) comes with it.
            let player = crate::player::get();
            if !window.is_visible()
                && !player.is_active()
                && !player.is_checking()
                && !player.waits_for_server()
            {
                if let Some(message) = player.failure() {
                    let notification = gtk::gio::Notification::new(&gettext("Playback Stopped"));
                    notification.set_body(Some(&message));
                    app.send_notification(Some("playback-error"), &notification);
                }
                app.quit();
            }
        });
    }
}

/// Restores the window's size and state from the last session, and saves them
/// when it closes and when the app quits with it open (Ctrl+Q, GNOME Shell,
/// the end of the session).
fn keep_window_size(app: &adw::Application, window: &adw::ApplicationWindow) {
    let settings = crate::settings();
    window.set_default_size(settings.int("window-width"), settings.int("window-height"));
    if settings.boolean("window-maximized") {
        window.maximize();
    }

    let save_size = move |window: &adw::ApplicationWindow| {
        let (width, height) = window.default_size();
        let _ = settings.set_int("window-width", width);
        let _ = settings.set_int("window-height", height);
        let _ = settings.set_boolean("window-maximized", window.is_maximized());
    };
    let save_at_quit = save_size.clone();
    let window_at_quit = window.downgrade();
    app.connect_shutdown(move |_| {
        // Closed or hidden, it has saved its size already.
        if let Some(window) = window_at_quit.upgrade().filter(|w| w.is_visible()) {
            save_at_quit(&window);
            gio::Settings::sync();
        }
    });
    window.connect_close_request(move |window| {
        save_size(window);
        glib::Propagation::Proceed
    });
}

/// Connects with the saved server, user and keyring password without
/// blocking the UI: the main view is already on screen while this runs. A
/// `quiet` attempt (made by itself while offline) shows nothing on its way.
fn auto_connect(
    nav: &adw::NavigationView,
    login_page: &LoginPage,
    main: &MainView,
    url: String,
    user: String,
    quiet: bool,
) {
    if !quiet {
        main.show_connecting();
    }
    let session = main.session();
    let nav = nav.clone();
    let login_page = login_page.clone();
    let main = main.clone();

    glib::spawn_future_local(async move {
        let (saved_url, saved_user) = (url.clone(), user.clone());
        let result = runtime()
            .spawn(async move {
                let login = match secrets::load_login(&url, &user).await {
                    Ok(Some(login)) => login,
                    Ok(None) => return Saved::Missing,
                    Err(e) => {
                        eprintln!("Could not read the keyring: {e}");
                        return Saved::Unreadable;
                    }
                };
                let server = match subsonic::saved_server(&url, certificate::trust()).await {
                    Ok(server) => server,
                    Err(e) => return Saved::NoServer(e),
                };
                let client = server.client(&user, login.clone());
                let ping = server.log_in(&client).await;
                Saved::Ping {
                    client,
                    ping: Box::new(ping),
                    address: server.address,
                    login,
                }
            })
            .await;

        main.attempt_done();
        // Logged out, or logged in again, while the ping was on its way: this
        // answer is about an account that is no longer the one in use.
        if main.session() != session {
            return;
        }
        if let Ok(Saved::Ping { login, .. }) = &result {
            login_page::remember_kind(login);
        }
        let mut refused = None;
        let to_login = match result {
            Ok(Saved::Ping {
                client,
                ping,
                address,
                login,
            }) => match *ping {
                Ok(response) => {
                    // From http to https, with a certificate the user trusted:
                    // the account moves to the new address.
                    if address != saved_url.trim_end_matches('/') {
                        downloads::move_account(
                            subsonic::server_key(&saved_url, &saved_user),
                            client.server_key(),
                        );
                        let old = Some(saved_url);
                        login_page::save_account(&main, address, saved_user, login, old);
                        main.load_cached(client.server_key());
                    }
                    main.show_connected(&response, client);
                    false
                }
                // The saved password or API key no longer fits (changed on
                // the server while Vumi was offline, say): the login page
                // says why it is there, and asks for it again.
                Err(e) if e.is_refused_login() => {
                    login_page.ask_again(&e);
                    refused = Some(e);
                    true
                }
                Err(e) => {
                    main.show_offline(&e);
                    false
                }
            },
            Ok(Saved::NoServer(e)) => {
                main.show_offline(&e);
                false
            }
            Ok(Saved::Missing) => true,
            Ok(Saved::Unreadable) => {
                login_page.show_error(&if login_page::is_by_key() {
                    gettext("Could not read the API key from the keyring")
                } else {
                    gettext("Could not read the password from the keyring")
                });
                true
            }
            Err(_) => {
                main.show_offline_message(&gettext("Something went wrong. Please try again."));
                false
            }
        };
        if to_login {
            // Whoever logs in next may be someone else: this account's music
            // stops and its library leaves the screen, as at Log Out. The
            // queue comes back with the account.
            resume::save_now();
            let player = player::get();
            if let Some(e) = refused
                && (player.is_active() || player.is_checking() || player.waits_for_server())
            {
                player.login_refused(&e);
            }
            player.reset();
            main.log_out();
            nav.replace(&[login_page.upcast()]);
        }
    });
}

/// What the saved server, user and keyring password came to.
enum Saved {
    /// No password in the keyring: the login page.
    Missing,
    /// The keyring could not be read: the login page, saying so.
    Unreadable,
    /// No server to send the password to.
    NoServer(subsonic::Error),
    /// The server's answer to the saved login.
    Ping {
        client: subsonic::Client,
        ping: Box<Result<subsonic::Response, subsonic::Error>>,
        /// The server's address: the saved one, or the https one it has now.
        address: String,
        login: subsonic::Login,
    },
}

/// Human-readable message for each kind of connection error.
fn error_message(e: &subsonic::Error) -> String {
    use subsonic::Error::*;
    match e {
        WrongCredentials => gettext("Wrong username or password."),
        WrongApiKey => gettext("Wrong API key."),
        // What to do about NeedsApiKey the login page says.
        LoginNotSupported | NeedsApiKey => gettext(
            "The server supports no secure way to log in to this account. Update the server, or use an account created on the server itself.",
        ),
        Unreachable(_) => {
            gettext("Cannot reach the server. Check the address and your connection.")
        }
        NotSecure(_) => gettext(
            "Could not make a secure connection to the server. Check the address and the certificate on the server.",
        ),
        // Translators: {address} is the address the server redirects to.
        LedElsewhere(address) => gettext(
            "The server redirects to {address}. Your API key was not sent there. If this is your server, log in with that address.",
        )
        .replace("{address}", address),
        // The banner on every page, while the server's certificate is not
        // trusted; its button shows the certificate.
        Certificate(_) => gettext("Offline — the server’s certificate needs to be checked"),
        InvalidAddress(_) => gettext("This address is not valid. Check it for typos."),
        // A proxy answers for a server that is starting, say.
        Unavailable(_) => gettext("The server is temporarily unavailable. Try again in a moment."),
        BadResponse(_) => gettext(
            "There is a server at this address, but it is not Navidrome or another Subsonic-compatible server. Check the address.",
        ),
        // A server may send only its error code.
        Server { code, message } if message.trim().is_empty() => {
            // Translators: {code} is the number of the error sent by the server.
            gettext("Server error (code {code})").replace("{code}", &code.to_string())
        }
        // Translators: {message} is the error text sent by the server.
        Server { message, .. } => gettext("Server error: {message}").replace("{message}", message),
    }
}

/// error_message's short form for a toast, one line at the narrowest window;
/// the pages, the login page and Preferences keep the full sentences.
pub(crate) fn error_note(e: &subsonic::Error) -> String {
    use subsonic::Error::*;
    match e {
        WrongCredentials => gettext("Wrong username or password"),
        WrongApiKey | NeedsApiKey | LoginNotSupported => gettext("The server refused the login"),
        Unreachable(_) | NotSecure(_) | LedElsewhere(_) | Certificate(_) => {
            gettext("Cannot reach the server")
        }
        InvalidAddress(_) => gettext("Invalid server address"),
        Unavailable(_) => gettext("Server temporarily unavailable"),
        BadResponse(_) => gettext("Not a Subsonic-compatible server"),
        Server { .. } => error_message(e),
    }
}

/// Playing needs the server: a toast says so, and Vumi tries to connect
/// (unless it did lately). For the places that have no client yet.
pub(crate) fn cannot_play(near: &impl IsA<gtk::Widget>) {
    toast(near, &gettext("Playback needs a connection"));
    reconnect::wake();
}

/// What shows the notes of the window `near` is in.
pub(crate) fn toasts_of(near: &impl IsA<gtk::Widget>) -> Option<adw::ToastOverlay> {
    near.ancestor(adw::ToastOverlay::static_type())
        .and_downcast()
}

/// A short note at the bottom of the window `near` is in.
pub(crate) fn toast(near: &impl IsA<gtk::Widget>, text: &str) {
    if let Some(toasts) = toasts_of(near) {
        toasts.add_toast(text_toast(&toasts, text, None));
    }
}

/// How much nearer a note comes to the now-playing bar than to the window's
/// edge, where Adwaita leaves 24 px.
const TOAST_NEARER_BAR: i32 = 12;

/// The notes of a narrow window show above its now-playing bar, not over it.
pub(crate) fn keep_toasts_above_bar(toasts: &adw::ToastOverlay, main: &MainView) {
    let place = {
        let (toasts, main) = (toasts.downgrade(), main.downgrade());
        move || {
            let (Some(toasts), Some(main)) = (toasts.upgrade(), main.upgrade()) else {
                return;
            };
            let room = (main.bar_height() - TOAST_NEARER_BAR).max(0);
            let mut child = toasts.first_child();
            while let Some(widget) = child {
                child = widget.next_sibling();
                if toasts.child().as_ref() != Some(&widget) {
                    widget.set_margin_bottom(room);
                }
            }
        }
    };
    main.connect_bar_changed(place.clone());
    // Every note is a new child.
    let children = toasts.observe_children();
    children.connect_items_changed(move |_, _, _, _| place());
    // The list tells of changes only while someone holds it.
    toasts.connect_destroy(move |_| {
        let _ = &children;
    });
}

/// The narrowest window, the smallest GNOME designs for (phones): every page
/// and dialog fits it.
const WINDOW_MIN_WIDTH: i32 = 360;

/// A toast's own margins, padding and close button (measured on Adwaita's
/// toast at 366 and at 360 px, 2026-11-06 and 07).
const TOAST_AROUND_TITLE: i32 = 94;

/// Between the parts of a toast: its title, button and close button.
const TOAST_SPACING: i32 = 6;

/// What a toast's title has in the narrowest window.
const TOAST_TITLE_WIDTH: i32 = WINDOW_MIN_WIDTH - TOAST_AROUND_TITLE;

/// A note with a button (Undo, say) at the bottom of the window `near` is
/// in; `clicked` runs when the button is used. Returns the toast, so the
/// note can be taken away when what it offers no longer can be done.
pub(crate) fn toast_with_button(
    near: &impl IsA<gtk::Widget>,
    text: &str,
    button: &str,
    clicked: impl Fn() + 'static,
) -> Option<adw::Toast> {
    let toasts = toasts_of(near)?;
    let toast = text_toast(&toasts, text, Some(button));
    toast.connect_button_clicked(move |_| clicked());
    toasts.add_toast(toast.clone());
    Some(toast)
}

/// A toast with a name in it ("Added to “{name}”", `template` translated): the
/// name is cut with "…" inside its quotes until the whole text fits in one line
/// at the narrowest window, so the closing quote always shows. A screen reader
/// hears the whole name: announced, as a toast reads out only a plain title.
pub(crate) fn toast_with_name(near: &impl IsA<gtk::Widget>, template: &str, name: &str) {
    let Some(toasts) = toasts_of(near) else {
        return;
    };
    let full = template.replace("{name}", name);
    let shown = fit_name(
        template,
        name,
        &cluster_starts(&toasts, name),
        |text| toast_title_width(&toasts, text),
        TOAST_TITLE_WIDTH,
    );
    if shown == full {
        toasts.add_toast(text_toast(&toasts, &full, None));
        return;
    }
    toasts.add_toast(toast_with_label(&toasts, &shown, 0, &full));
}

/// The width of `text` as a toast's title (Adwaita's "heading": bold).
fn toast_title_width(widget: &impl IsA<gtk::Widget>, text: &str) -> i32 {
    let layout = widget.create_pango_layout(Some(text));
    let attrs = gtk::pango::AttrList::new();
    attrs.insert(gtk::pango::AttrInt::new_weight(gtk::pango::Weight::Bold));
    layout.set_attributes(Some(&attrs));
    layout.pixel_size().0
}

/// Where `name` may be cut without splitting a character as the eye sees it
/// (an emoji with its joiners, a letter with its accents): the starts of its
/// glyph clusters, as byte offsets, the first left out.
fn cluster_starts(widget: &impl IsA<gtk::Widget>, name: &str) -> Vec<usize> {
    let layout = widget.create_pango_layout(Some(name));
    let mut iter = layout.iter();
    let mut starts = Vec::new();
    loop {
        let index = iter.index() as usize;
        if index > 0 && index < name.len() && name.is_char_boundary(index) {
            starts.push(index);
        }
        if !iter.next_cluster() {
            break;
        }
    }
    starts.sort_unstable();
    starts.dedup();
    starts
}

/// `template` with `name`, or when that is wider than `max` (by `width`),
/// with the longest start of `name` that fits, cut at one of `cuts` (byte
/// offsets, ascending) and ended with "…" inside the template's quotes.
fn fit_name(
    template: &str,
    name: &str,
    cuts: &[usize],
    width: impl Fn(&str) -> i32,
    max: i32,
) -> String {
    let full = template.replace("{name}", name);
    if width(&full) <= max {
        return full;
    }
    let cut = |end: usize| template.replace("{name}", &format!("{}…", name[..end].trim_end()));
    // Longer starts are wider: the longest that fits, by halves.
    let (mut fitting, mut too_wide) = (0, cuts.len() + 1);
    while too_wide - fitting > 1 {
        let middle = (fitting + too_wide) / 2;
        if width(&cut(cuts[middle - 1])) <= max {
            fitting = middle;
        } else {
            too_wide = middle;
        }
    }
    if fitting == 0 {
        template.replace("{name}", "…")
    } else {
        cut(cuts[fitting - 1])
    }
}

/// How far a title of several lines stays from the toast's round edge, more
/// than one of a single line.
const TOAST_LINES_MARGIN: i32 = 6;

/// A toast for the overlay (or dialog) `near`, with `button` if given. A toast
/// keeps its title to one line: a text too long for it, as with large text, is
/// broken into lines here.
pub(crate) fn text_toast(
    near: &impl IsA<gtk::Widget>,
    text: &str,
    button: Option<&str>,
) -> adw::Toast {
    let mut room = TOAST_TITLE_WIDTH.max(near.width() - TOAST_AROUND_TITLE);
    if let Some(button) = button {
        let button = gtk::Button::with_label(button);
        room -= button.measure(gtk::Orientation::Horizontal, -1).1 + TOAST_SPACING;
    }
    let toast = if toast_title_width(near, text) <= room {
        // Not as Pango markup, which it is unless told otherwise: a "&" or "<"
        // in a name from the server (a playlist, an error) would keep the
        // whole message from showing.
        adw::Toast::builder().use_markup(false).title(text).build()
    } else {
        let lines = in_lines(
            text,
            |line| toast_title_width(near, line),
            room - TOAST_LINES_MARGIN,
        );
        toast_with_label(near, &lines, TOAST_LINES_MARGIN, text)
    };
    toast.set_button_label(button);
    toast
}

/// A toast with `shown` as its title in a label of its own; a screen reader
/// hears `text`: announced, as a toast reads out only a plain title.
fn toast_with_label(
    near: &impl IsA<gtk::Widget>,
    shown: &str,
    margin: i32,
    text: &str,
) -> adw::Toast {
    // The title as Adwaita makes it: a "heading" label, cut at its end.
    let title = gtk::Label::builder()
        .label(shown)
        .css_classes(["heading"])
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .margin_start(margin)
        .xalign(0.0)
        .build();
    // From the window: Orca ignored it from the toast overlay (2026-11-06).
    if let Some(window) = near.root() {
        window
            .upcast_ref::<gtk::Widget>()
            .announce(text, gtk::AccessibleAnnouncementPriority::Medium);
    }
    adw::Toast::builder().custom_title(&title).build()
}

/// `text` in lines no wider than `max` (by `width`), three at most: what is
/// left stays on the last. A word of one letter goes with the next one, as
/// Polish has it.
fn in_lines(text: &str, width: impl Fn(&str) -> i32, max: i32) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut words = text.split_whitespace();
    while let Some(word) = words.next() {
        let mut word = word.to_owned();
        while word.chars().rev().take_while(|c| *c != ' ').count() == 1
            && let Some(next) = words.next()
        {
            word = format!("{word} {next}");
        }
        let last = lines.len() == 3;
        match lines.last_mut() {
            Some(line) if last || width(&format!("{line} {word}")) <= max => {
                *line = format!("{line} {word}");
            }
            _ => lines.push(word),
        }
    }
    lines.join("\n")
}

/// When the process started, to measure how fast the library shows up.
static START: OnceLock<Instant> = OnceLock::new();

fn since_start() -> Duration {
    START.get().map(Instant::elapsed).unwrap_or_default()
}

/// The app's own styles (style.css is built into the binary).
fn load_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("style.css"));
    // GTK leaves this to the app: without it @media (prefers-contrast) in
    // style.css never applies.
    adw::StyleManager::default()
        .bind_property("high-contrast", &provider, "prefers-contrast")
        .transform_to(|_, high: bool| {
            Some(if high {
                gtk::InterfaceContrast::More
            } else {
                gtk::InterfaceContrast::NoPreference
            })
        })
        .sync_create()
        .build();
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

/// Registers the resource bundle Meson installs. A plain cargo build has
/// none; About then shows no release notes.
fn load_resources() {
    let path = std::path::Path::new(PKGDATADIR).join("vumi.gresource");
    if !path.exists() {
        return;
    }
    match gio::Resource::load(&path) {
        Ok(resource) => gio::resources_register(&resource),
        Err(error) => eprintln!("Could not load {}: {error}", path.display()),
    }
}

/// The About dialog: what the app is, who made it, what it builds on, and the
/// versions a bug report needs.
fn show_about(parent: &impl gtk::prelude::IsA<gtk::Widget>) {
    let dialog = about_dialog();
    dialog.set_application_name("Vumi");
    dialog.set_application_icon(APP_ID);
    dialog.set_developer_name("Tomasz Bojanowski");
    dialog.set_developers(&["Tomasz Bojanowski"]);
    dialog.set_version(env!("CARGO_PKG_VERSION"));
    dialog.set_website("https://vumi.bojanowski.me");
    dialog.set_issue_url("https://github.com/TomaszBojanowski/vumi/issues");
    dialog.set_copyright("© 2026 Tomasz Bojanowski");
    dialog.set_license_type(gtk::License::Gpl30);
    dialog.set_comments(&gettext(
        "A music player for Navidrome and other Subsonic servers",
    ));
    dialog.set_translator_credits(&gettext("translator-credits"));
    dialog.set_debug_info(&debug_info());
    dialog.set_debug_info_filename("vumi-debug.txt");
    // A way to support the author; it sits with the dialog's other links.
    dialog.add_link(
        &gettext("Support the Project"),
        "https://buymeacoffee.com/sojer2005",
    );
    dialog.add_acknowledgement_section(
        Some(&gettext("Built With")),
        &[
            "Navidrome https://www.navidrome.org",
            "AudioMuse-AI https://github.com/NeptuneHub/AudioMuse-AI",
        ],
    );
    dialog.present(Some(parent));
}

/// The About dialog with "What's New": libadwaita reads the notes of the
/// newest release from the metainfo, in the user's language. A build before
/// the version bump shows the coming release's notes.
fn about_dialog() -> adw::AboutDialog {
    let newest = gio::resources_lookup_data(METAINFO, gio::ResourceLookupFlags::NONE)
        .ok()
        .and_then(|data| {
            std::str::from_utf8(&data)
                .ok()
                .and_then(newest_release)
                .map(str::to_owned)
        });
    match newest {
        Some(version) => adw::AboutDialog::from_appdata(METAINFO, Some(&version)),
        None => adw::AboutDialog::new(),
    }
}

/// The version of the first release in a metainfo file, the newest one:
/// AppStream lists releases newest first.
fn newest_release(metainfo: &str) -> Option<&str> {
    let release = &metainfo[metainfo.find("<release ")?..];
    let tag = &release[..release.find('>')?];
    let start = tag.find("version=\"")? + "version=\"".len();
    let end = start + tag[start..].find('"')?;
    Some(&tag[start..end])
}

/// Versions of the app and the libraries under it, for bug reports.
fn debug_info() -> String {
    format!(
        "Vumi {}\nGTK {}.{}.{}\nlibadwaita {}.{}.{}\n{}\n",
        env!("CARGO_PKG_VERSION"),
        gtk::major_version(),
        gtk::minor_version(),
        gtk::micro_version(),
        adw::major_version(),
        adw::minor_version(),
        adw::micro_version(),
        gstreamer::version_string(),
    )
}

/// The Keyboard Shortcuts dialog. Each item reads its keys from the action
/// itself, so the list always matches what is really set.
fn show_shortcuts(parent: &impl gtk::prelude::IsA<gtk::Widget>) {
    let dialog = adw::ShortcutsDialog::new();
    let sections = [
        (
            gettext("Playback"),
            vec![
                (gettext("Play or Pause"), "app.play-pause"),
                (gettext("Previous Song"), "app.previous"),
                (gettext("Next Song"), "app.next"),
                (gettext("Play Album"), "win.play-album"),
                (gettext("Change Repeat Mode"), "app.change-repeat"),
            ],
        ),
        (
            gettext("Library"),
            vec![
                (gettext("Search Library"), "win.search"),
                (pgettext("shortcut", "Sync Library"), "app.sync"),
            ],
        ),
        (
            gettext("General"),
            vec![
                (gettext("Preferences"), "app.preferences"),
                (gettext("Keyboard Shortcuts"), "app.shortcuts"),
                (pgettext("shortcut", "Quit"), "app.quit"),
            ],
        ),
    ];
    for (title, items) in sections {
        let section = adw::ShortcutsSection::new(Some(&title));
        for (label, action) in items {
            section.add(adw::ShortcutsItem::from_action(&label, action));
        }
        dialog.add(section);
    }
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_message_is_broken_between_words() {
        let chars = |text: &str| text.chars().count() as i32;
        let lines = |text, max| in_lines(text, chars, max);
        assert_eq!(
            lines("Could not save the playlist", 20),
            "Could not save the\nplaylist"
        );
        // Neither "z" nor "w" nor "i" ends a line.
        assert_eq!(lines("Usunięto z listy", 10), "Usunięto\nz listy");
        assert_eq!(
            lines("Nie zapisano hasła w bazie", 21),
            "Nie zapisano hasła\nw bazie"
        );
        assert_eq!(lines("tu i w domu", 6), "tu\ni w domu");
        // Three lines at most; a word wider than a line stays whole.
        assert_eq!(
            lines("one two three four five", 5),
            "one\ntwo\nthree four five"
        );
        assert_eq!(lines("Donaudampfschiff ahoy", 8), "Donaudampfschiff\nahoy");
    }

    /// Cuts at every character, widths in characters: fit_name's rules
    /// without a screen (the app cuts at glyph clusters, measured in pixels).
    fn by_chars(name: &str) -> Vec<usize> {
        name.char_indices()
            .map(|(i, _)| i)
            .filter(|i| *i > 0)
            .collect()
    }

    fn chars(text: &str) -> i32 {
        text.chars().count() as i32
    }

    #[test]
    fn a_name_that_fits_stays_whole() {
        let template = "Added to “{name}”";
        assert_eq!(
            fit_name(template, "Calm", &by_chars("Calm"), chars, 30),
            "Added to “Calm”"
        );
    }

    #[test]
    fn a_long_name_is_cut_inside_its_quotes_as_long_as_it_fits() {
        let template = "Dodano do „{name}”";
        for name in [
            "Muzyka na bardzo długie zimowe wieczory przy kominku",
            "Ballady 🎸🎶 na długie zimowe wieczory 🔥",
            "Музыка для долгих зимних вечеров у камина",
        ] {
            let shown = fit_name(template, name, &by_chars(name), chars, 30);
            assert!(shown.ends_with("…”"), "{shown}");
            assert!(chars(&shown) <= 30, "{shown}");
            // The longest that fits: one character more would not.
            let kept = shown
                .trim_start_matches("Dodano do „")
                .trim_end_matches("…”");
            let next = name[kept.len()..].chars().next().unwrap();
            let longer = format!("Dodano do „{kept}{next}…”");
            assert!(name.starts_with(kept), "{shown}");
            assert!(chars(longer.trim_end()) > 30 || next == ' ', "{shown}");
        }
    }

    #[test]
    fn a_name_of_which_nothing_fits_leaves_the_ellipsis() {
        let template = "Saved as “{name}”";
        assert_eq!(
            fit_name(template, "Long name", &by_chars("Long name"), chars, 12),
            "Saved as “…”"
        );
    }

    #[test]
    fn toasts_have_the_short_error_texts_and_pages_the_full_ones() {
        let unreachable = subsonic::Error::Unreachable(String::new());
        assert_eq!(error_note(&unreachable), "Cannot reach the server");
        assert!(error_message(&unreachable).contains("Check the address"));
        assert_eq!(
            error_note(&subsonic::Error::WrongCredentials),
            "Wrong username or password"
        );
        assert_eq!(
            error_note(&subsonic::Error::InvalidAddress(String::new())),
            "Invalid server address"
        );
        assert_eq!(
            error_note(&subsonic::Error::BadResponse(String::new())),
            "Not a Subsonic-compatible server"
        );
        let unavailable = subsonic::Error::Unavailable(String::new());
        assert_eq!(error_note(&unavailable), "Server temporarily unavailable");
        assert!(error_message(&unavailable).contains("temporarily unavailable"));
        let server = subsonic::Error::Server {
            code: 70,
            message: "Song not found".into(),
        };
        assert_eq!(error_note(&server), error_message(&server));
    }

    /// A server that sends only a code still has its error named.
    #[test]
    fn a_server_error_without_a_message_gives_its_code() {
        for message in ["", "  "] {
            let e = subsonic::Error::Server {
                code: 70,
                message: message.into(),
            };
            assert!(error_message(&e).contains("70"), "{}", error_message(&e));
        }
    }

    #[test]
    fn a_server_error_with_a_message_shows_the_message() {
        let e = subsonic::Error::Server {
            code: 70,
            message: "Album not found".into(),
        };
        assert!(error_message(&e).contains("Album not found"));
    }

    #[test]
    fn newest_release_is_the_first_in_the_metainfo() {
        let metainfo = r#"<releases>
    <release date="2026-11-07" version="0.2.0">
      <description><p>New</p></description>
    </release>
    <release version="0.1.3" date="2026-11-04"/>
  </releases>"#;
        assert_eq!(newest_release(metainfo), Some("0.2.0"));
        assert_eq!(newest_release("<releases></releases>"), None);
        // A release tag without a version does not take the next one's.
        assert_eq!(
            newest_release(r#"<release date="x"/><release version="1"/>"#),
            None
        );
        // The app's own metainfo names its newest release.
        let ours = include_str!("../../data/io.github.tomaszbojanowski.Vumi.metainfo.xml.in");
        assert!(newest_release(ours).is_some());
    }
}
