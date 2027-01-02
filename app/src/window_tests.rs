//! Tests with real pages in a real window, against a small Subsonic server.
//! They need a display, and would open windows on the developer's own, so they
//! run only with VUMI_WINDOW_TESTS set (CI sets it, under a headless
//! compositor); without a display they then fail. Set to a part ("2/3": the
//! second of three, to run them side by side) or to words of a name, it runs
//! only those.

use adw::prelude::*;
use adw::subclass::prelude::ObjectSubclassIsExt;
use gtk::glib::translate::IntoGlib;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::album_card::AlbumCard;
use crate::artist_card::ArtistCard;
use crate::artist_page::{ArtistPage, LocalArtist};
use crate::genre_card::GenreCard;
use crate::genre_page::GenrePage;
use crate::main_view::MainView;
use crate::playbin_tests::{ONE_AT_A_TIME, run_until, settings_in_memory};
use crate::playlist_page::PlaylistPage;
use crate::queue_page::QueuePage;
use crate::search_page::SearchPage;
use crate::song_row::SongRow;

const LONG: Duration = Duration::from_secs(10);

#[test]
fn pages_in_a_window() {
    let Ok(wanted) = std::env::var("VUMI_WINDOW_TESTS") else {
        return;
    };
    let _alone = ONE_AT_A_TIME.lock();
    let _settings = settings_in_memory();
    let context = glib::MainContext::default();
    let _owner = context.acquire().expect("the main context is taken");
    adw::init().expect("no display");
    crate::load_css();
    crate::player::get().use_fake_sink();
    let keyboard = Keyboard::new().expect("no virtual keyboard: these tests run under Mutter");
    KEYBOARD.set(Some(keyboard));

    let mut failures = Vec::new();
    for (index, (name, scenario)) in SCENARIOS.iter().enumerate() {
        if !is_wanted(&wanted, index, name) {
            continue;
        }
        eprintln!("window test: {name}");
        if let Err(failure) = scenario() {
            eprintln!("{name}: {failure}");
            failures.push(name);
        }
        crate::player::get().stop();
        crate::reconnect::set_offline(false);
    }
    KEYBOARD.set(None);
    assert!(failures.is_empty(), "failed: {failures:#?}");
}

fn is_wanted(wanted: &str, index: usize, name: &str) -> bool {
    let number = |text: &str| text.parse::<usize>().expect("not a part");
    match wanted.split_once('/') {
        Some((part, parts)) => index % number(parts) + 1 == number(part),
        None => wanted == "1" || name.contains(wanted),
    }
}

type Outcome = Result<(), String>;

type Scenario = (&'static str, fn() -> Outcome);

const SCENARIOS: &[Scenario] = &[
    (
        "the window's size is kept when the app quits",
        the_size_is_kept_when_the_app_quits,
    ),
    (
        "the arrow keys move the position slider, the wheel does not",
        the_arrow_keys_move_the_position_slider,
    ),
    (
        "the now-playing card has the colours of the cover",
        the_card_has_the_colours_of_the_cover,
    ),
    (
        "the large player opens from the cover and closes with Escape",
        the_large_player_opens_from_the_cover,
    ),
    (
        "the large player leads to the album, the artist and the queue",
        the_large_player_leads_on,
    ),
    (
        "the large player has room for its buttons in every window",
        the_large_player_keeps_its_buttons,
    ),
    (
        "the large player's cover is as sharp as its place",
        the_large_cover_is_sharp,
    ),
    (
        "the large player's cover is not blown up offline and comes with the connection",
        the_large_cover_comes_with_the_connection,
    ),
    (
        "a star in the large player reaches the Favorites",
        a_star_in_the_large_player_reaches_the_favorites,
    ),
    (
        "the star of the song that plays belongs to the account it plays from",
        a_star_belongs_to_the_account,
    ),
    (
        "an artist's page plays their albums",
        an_artists_page_plays_their_albums,
    ),
    (
        "Play on a cover plays the album and follows the player",
        play_on_a_cover_follows_the_player,
    ),
    (
        "Ctrl+Enter plays the album the keyboard is on, Enter opens it",
        the_keyboard_plays_a_cover,
    ),
    (
        "a genre's cover is of four albums only where four look different",
        four_covers_only_where_they_differ,
    ),
    (
        "a cover of many asks no more than it must",
        a_cover_of_many_asks_no_more_than_it_must,
    ),
    (
        "a genre's page has one cover for all its albums",
        a_genre_page_has_a_cover,
    ),
    (
        "genres off the screen give their covers back",
        genres_off_the_screen_give_covers_back,
    ),
    (
        "a closed queue leaves the content as it is in a narrower window",
        a_closed_queue_leaves_the_content_as_it_is,
    ),
    (
        "a long album gets its rows a few a frame",
        a_long_album_gets_its_rows_a_few_a_frame,
    ),
    (
        "a changed album leaves the other cards of Albums as they are",
        a_changed_album_leaves_the_other_cards,
    ),
    (
        "albums in another order come a few a frame, the first screen at once",
        sorted_albums_come_a_few_a_frame,
    ),
    (
        "a long queue comes a few rows a frame, with the current track marked",
        a_long_queue_comes_a_few_rows_a_frame,
    ),
    (
        "the queue can be changed while it is filling",
        the_queue_changes_while_it_fills,
    ),
    (
        "the end of a filling list is the end of the whole",
        the_end_of_a_filling_list_is_the_real_one,
    ),
    (
        "a grid goes on filling in parts with the keyboard in it",
        a_grid_fills_in_parts_with_the_keyboard_in_it,
    ),
    (
        "a queue closed while it is filling goes on later",
        a_queue_closed_while_filling_goes_on_later,
    ),
    (
        "the queue opens at the current track, and a few rows a frame",
        the_queue_opens_at_the_current_track,
    ),
    (
        "the queue opens again with the rows it has",
        the_queue_opens_again_with_the_rows_it_has,
    ),
    (
        "the queue opened at a far track can be changed while it is filling",
        a_queue_opened_far_down_changes_while_it_fills,
    ),
    (
        "the queue stays where it was scrolled when the track changes",
        the_queue_stays_where_it_was_scrolled,
    ),
    (
        "a song moved far in a playlist keeps the keyboard focus",
        a_song_moved_far_keeps_the_keyboard_focus,
    ),
    (
        "a long playlist comes a few rows a frame and can be changed meanwhile",
        a_long_playlist_changes_while_it_fills,
    ),
    (
        "a playlist closed while it is filling is gone",
        a_playlist_closed_while_filling_is_gone,
    ),
    (
        "album cards of a search are used again, never with the cover before",
        search_uses_its_album_cards_again,
    ),
    (
        "artist cards of a search are used again and open who they show",
        search_uses_its_artist_cards_again,
    ),
    (
        "an open playlist shows a song added elsewhere",
        an_open_playlist_shows_a_song_added_elsewhere,
    ),
    (
        "a playlist closed at once still sends every change",
        a_playlist_closed_at_once_sends_every_change,
    ),
    (
        "Undo works after the playlist is closed",
        undo_works_after_the_playlist_is_closed,
    ),
    (
        "pages that could not be loaded load once the server is back",
        pages_that_failed_load_once_the_server_is_back,
    ),
    (
        "Sync pressed twice while offline makes one attempt",
        sync_pressed_twice_offline_makes_one_attempt,
    ),
    (
        "an artist opens from the library once the connection is lost",
        an_artist_opens_from_the_library_once_the_connection_is_lost,
    ),
    (
        "a star keeps the keyboard focus",
        a_star_keeps_the_keyboard_focus,
    ),
    (
        "Show More works on a page that loaded again",
        show_more_works_on_a_page_that_loaded_again,
    ),
    (
        "a double click opens one album page",
        a_double_click_opens_one_album_page,
    ),
    (
        "Radio on an album page keeps the keyboard focus",
        radio_keeps_the_keyboard_focus,
    ),
    (
        "Play on the tuner keeps the keyboard focus",
        the_tuner_keeps_the_keyboard_focus,
    ),
    (
        "Clear in Preferences keeps the keyboard focus",
        clearing_the_covers_keeps_the_keyboard_focus,
    ),
    (
        "the login page takes the music of the account away until it logs in again",
        the_login_page_takes_the_music_away,
    ),
    (
        "a failed login gives the keyboard focus back",
        a_failed_login_gives_the_keyboard_focus_back,
    ),
    (
        "Remove from Playlist keeps the keyboard in the list",
        removing_a_song_keeps_the_keyboard_in_the_list,
    ),
    (
        "Continue Listening keeps the keyboard focus on its album",
        continue_listening_keeps_the_keyboard_focus,
    ),
    (
        "a star taken off in Favorites leaves the rows above in place",
        favorites_keep_their_place,
    ),
    (
        "a playlist can lose its last song and get it back",
        a_playlist_can_lose_its_last_song_and_get_it_back,
    ),
    (
        "Continue Listening is there without a connection",
        continue_listening_is_there_without_a_connection,
    ),
    (
        "Start shows an album's new title and cover",
        start_shows_an_albums_new_title_and_cover,
    ),
    (
        "Favorites have a cover of all albums, above the text in a narrow page",
        favorites_have_one_cover_above_the_text,
    ),
    (
        "the Favorites covers missed before are asked for again",
        favorites_ask_again_for_missed_covers,
    ),
    (
        "Clear works before any cover was saved",
        clear_works_before_any_cover_was_saved,
    ),
    (
        "the covers of genres missed before are asked for again",
        genres_ask_again_for_missed_covers,
    ),
    (
        "similar albums are asked for again after a lost connection",
        similar_albums_are_asked_for_again,
    ),
    (
        "the arrows of a shelf keep the keyboard focus at its end",
        the_shelf_arrows_keep_the_keyboard_focus,
    ),
    (
        "Sync Now in Preferences keeps the keyboard focus",
        sync_now_keeps_the_keyboard_focus,
    ),
    (
        "the keyboard stays on its playlist after a sync",
        the_keyboard_stays_on_its_playlist,
    ),
    (
        "a deleted playlist leaves the list, its page closed meanwhile",
        a_deleted_playlist_leaves_the_list,
    ),
    (
        "an artist with a new name has it in Artists",
        an_artist_with_a_new_name_has_it_in_artists,
    ),
    (
        "large counts of results have their thousands set apart",
        large_counts_are_grouped,
    ),
    (
        "an open playlist follows its name and comment",
        an_open_playlist_follows_its_name_and_comment,
    ),
    (
        "the arrows of the tuner keep the keyboard focus at the last year",
        the_tuner_arrows_keep_the_keyboard_focus,
    ),
    (
        "a star that cannot reach the server makes Vumi check the connection",
        a_star_that_fails_checks_the_connection,
    ),
    (
        "a playlist page has a header like an album's",
        a_playlist_page_has_one_header,
    ),
    (
        "a playlist page has its header before its songs, and over an error",
        a_playlist_page_has_its_header_before_its_songs,
    ),
    (
        "in a narrow window every page keeps 12 px at its sides",
        narrow_pages_have_one_margin,
    ),
    (
        "a length is written the same in Favorites and for playlists",
        a_length_is_written_one_way,
    ),
    (
        "the queue comes back with the connection",
        the_queue_comes_back_with_the_connection,
    ),
    (
        "a result of GNOME's search opens, and a song plays",
        a_result_of_gnomes_search_opens_and_a_song_plays,
    ),
    (
        "a search from GNOME finds albums before the library is shown",
        a_search_from_gnome_finds_albums_before_the_library_is_shown,
    ),
    (
        "a page opened just before the connection comes gets it too",
        a_page_opened_just_before_the_connection_gets_it,
    ),
    (
        "an album opened without a connection gets its cover with it",
        an_album_opened_offline_gets_its_cover,
    ),
    (
        "an album page shows the artist's other albums, offline too",
        an_album_page_shows_the_artists_other_albums,
    ),
    (
        "an album is downloaded, plays without a connection and is removed",
        an_album_is_downloaded_and_removed,
    ),
    (
        "downloads follow the server, and keep what it no longer has",
        downloads_follow_the_server,
    ),
    (
        "without a connection only what is downloaded can be started",
        only_downloads_start_without_a_connection,
    ),
    (
        "stars, radio and downloading wait for the connection",
        what_needs_the_server_waits_for_the_connection,
    ),
    (
        "what needs the server in the menus of songs waits for the connection",
        what_needs_the_server_in_the_menus_waits_for_the_connection,
    ),
    (
        "offline the queue items of a song's menu are off when they could only refuse",
        the_queue_items_of_a_menu_follow_the_connection,
    ),
    (
        "a downloaded playlist opens and plays after a start without the server",
        a_downloaded_playlist_plays_after_an_offline_start,
    ),
    (
        "a page stays in place while its download comes",
        a_page_stays_in_place_during_a_download,
    ),
    (
        "in a narrow window a note shows above the now-playing bar",
        a_note_shows_above_the_bar,
    ),
    (
        "stopping a download asks when it has the only copy of a song",
        stopping_a_download_asks_about_the_only_copy,
    ),
    (
        "a download is made and removed with the keyboard",
        a_download_is_made_and_removed_with_the_keyboard,
    ),
    (
        "the keyboard stays in Downloads after a removal",
        the_keyboard_stays_in_downloads_after_a_removal,
    ),
    (
        "a song is downloaded by itself, in all states of its menu",
        a_song_is_downloaded_by_itself,
    ),
    (
        "Tab gets into a list of songs with nothing above it",
        tab_gets_into_a_list_of_songs,
    ),
    (
        "single songs are removed with the keyboard",
        single_songs_are_removed_with_the_keyboard,
    ),
    (
        "Remove All takes the music of another account too",
        remove_all_takes_the_music_of_another_account_too,
    ),
    (
        "Genres is there while the library has genres",
        genres_is_there_while_the_library_has_genres,
    ),
    (
        "a genre counts and shuffles the songs that have it",
        a_genre_counts_and_shuffles_its_own_songs,
    ),
    (
        "random songs come from the library, or from what is downloaded",
        random_songs_come_from_what_can_play,
    ),
    (
        "Play This Year plays what is downloaded without a connection",
        a_year_plays_what_is_downloaded,
    ),
    (
        "a genre page keeps its place and scrolls as one page",
        a_genre_page_scrolls_as_one_page,
    ),
    (
        "an artist's page is laid out like an album's",
        an_artist_page_is_like_an_albums,
    ),
    (
        "an artist's name is in the bar once the large one is scrolled away",
        an_artists_name_is_said_once,
    ),
    (
        "an album's name is in the bar once the large one is scrolled away",
        an_albums_name_is_said_once,
    ),
    (
        "a playlist's name is not in the bar: the large one stays on screen",
        a_playlists_name_is_said_once,
    ),
    (
        "Favorites is in the bar without favorites, or once the large one is scrolled away",
        favorites_name_is_said_once,
    ),
    (
        "the genres have letters from 30 genres on",
        letters_come_with_thirty_genres,
    ),
    (
        "a letter takes the keyboard to its first card",
        a_letter_takes_the_keyboard_to_its_first_card,
    ),
    (
        "a sync that could not save the albums does not count",
        a_sync_without_its_albums_does_not_count,
    ),
    (
        "a sync that fails says so once, if it was asked for",
        a_failed_sync_says_so_once_if_asked_for,
    ),
    (
        "a page still waiting when the connection breaks loads once it is back",
        a_page_that_waited_loads_with_the_connection,
    ),
    (
        "an album opened offline keeps its place and the keyboard",
        an_album_opened_offline_keeps_its_place,
    ),
    (
        "an artist opened offline keeps the keyboard on its card",
        an_artist_opened_offline_keeps_the_keyboard,
    ),
    (
        "only a refused login asks for the password again",
        only_a_refused_login_asks_for_the_password,
    ),
    (
        "opening pages with a refused login asks for the password once",
        opening_pages_asks_for_the_password_once,
    ),
    (
        "the login page has the keyboard where something is missing",
        the_login_page_has_the_keyboard_where_something_is_missing,
    ),
    (
        "a song that failed for the password says so",
        a_song_that_failed_for_the_password_says_so,
    ),
    (
        "the new password waits out the refusals of the old one",
        the_new_password_waits_out_the_refusals_of_the_old_one,
    ),
    (
        "a server that takes no password gets an API key, after a yes",
        a_server_without_passwords_gets_an_api_key,
    ),
    (
        "over http a key goes out only after Connect Anyway",
        a_key_goes_out_only_after_connect_anyway,
    ),
    (
        "a key stays where the server sends to another one, and the page says where",
        a_key_stays_where_the_server_sends_to_another_one,
    ),
    (
        "an account with an API key is never told of a password",
        an_account_with_an_api_key_is_not_told_of_a_password,
    ),
    (
        "a refused login says whether it was the password or the API key",
        a_refused_login_says_which_one,
    ),
    (
        "a refused login stops the downloads at the first song",
        a_refused_login_stops_the_downloads,
    ),
    (
        "Start says there is no music only after a sync without any",
        start_says_there_is_no_music,
    ),
    (
        "a screen reader hears that a song is not available offline",
        a_song_not_available_offline_says_so,
    ),
    (
        "a change of downloads leaves the next account alone",
        crate::downloads::tests::a_change_leaves_the_next_account_alone,
    ),
];

fn check(holds: bool, what: impl Into<String>) -> Outcome {
    if holds { Ok(()) } else { Err(what.into()) }
}

/// A Subsonic server with one artist, two albums and one playlist.
#[derive(Clone)]
struct Music {
    url: String,
    state: Arc<Mutex<State>>,
}

struct State {
    /// The requests a proxy in front answers with 502.
    down: fn(&str) -> bool,
    /// How long every answer takes.
    delay: Duration,
    /// What it answers to everything instead, if anything: a status line and
    /// a body.
    instead: Option<(&'static str, &'static str)>,
    /// It takes this API key and no password.
    key: Option<&'static str>,
    /// The address of every request, in order.
    requests: Vec<String>,
    /// It has no music.
    empty: bool,
    /// The songs of playlist "p", by id, its name and its comment.
    playlist: Vec<String>,
    name: &'static str,
    comment: &'static str,
    /// The cover the playlist has of its own.
    playlist_cover: Option<&'static str>,
    /// The server no longer has these songs, or these covers.
    gone_songs: &'static [&'static str],
    gone_covers: &'static [&'static str],
    playlist_gone: bool,
    /// Another playlist comes before it.
    playlist_before: bool,
    /// When the last scan ended; None: the server does not tell.
    scanned: Option<u32>,
    /// How many covers were asked for.
    covers: u32,
    /// The albums have covers.
    with_covers: bool,
    /// The pixels of every cover's side as the server has it; 0: what it
    /// sends for them is no picture.
    cover_side: u32,
    /// How many times it was asked whether it is there.
    pings: u32,
    /// The server gives songs similar to any.
    similar: bool,
    /// The genres of the songs, by id; the first one is also the album's.
    genres: fn(&str) -> &'static [&'static str],
}

impl Music {
    fn start(playlist: &[&str]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("no local port");
        let music = Self {
            url: format!("http://{}", listener.local_addr().expect("no address")),
            state: Arc::new(Mutex::new(State {
                down: |_| false,
                delay: Duration::ZERO,
                instead: None,
                key: None,
                requests: Vec::new(),
                empty: false,
                playlist: playlist.iter().map(|id| id.to_string()).collect(),
                name: "Evening",
                comment: "",
                playlist_cover: None,
                gone_songs: &[],
                gone_covers: &[],
                playlist_gone: false,
                playlist_before: false,
                scanned: None,
                covers: 0,
                with_covers: false,
                cover_side: 0,
                pings: 0,
                similar: false,
                genres: |_| &[],
            })),
        };
        let state = music.state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = state.clone();
                std::thread::spawn(move || answer(stream, &state));
            }
        });
        music
    }

    fn client(&self) -> subsonic::Client {
        subsonic::Client::new(&self.url, "user", "password")
    }

    fn set(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.lock().expect("the server's state"));
    }

    fn playlist(&self) -> Vec<String> {
        self.state
            .lock()
            .expect("the server's state")
            .playlist
            .clone()
    }
}

fn answer(mut stream: TcpStream, state: &Mutex<State>) {
    let mut reader = BufReader::new(stream.try_clone().expect("the connection"));
    let mut line = String::new();
    let _ = reader.read_line(&mut line);
    let mut length = 0;
    let mut header = String::new();
    while reader.read_line(&mut header).is_ok_and(|n| n > 2) {
        if let Some(n) = header.to_ascii_lowercase().strip_prefix("content-length:") {
            length = n.trim().parse().unwrap_or(0);
        }
        header.clear();
    }
    let mut body = vec![0; length];
    let _ = reader.read_exact(&mut body);
    let target = line.split(' ').nth(1).unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let parameters: Vec<(&str, &str)> = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .collect();
    let all = |name: &str| -> Vec<String> {
        parameters
            .iter()
            .filter(|(key, _)| *key == name)
            .map(|(_, value)| value.to_string())
            .collect()
    };

    let endpoint = path.trim_start_matches("/rest/");
    let (down, delay, instead) = {
        let mut state = state.lock().expect("the server's state");
        state.pings += u32::from(endpoint == "ping");
        state.requests.push(target.to_owned());
        let refused = state.key.and_then(|key| {
            let given = all("apiKey");
            let code = if !all("t").is_empty() {
                41
            } else if endpoint == "getOpenSubsonicExtensions" || given == [key] {
                return None;
            } else {
                if given.is_empty() { 10 } else { 44 }
            };
            Some(("200 OK", refusal(code)))
        });
        (state.down, state.delay, refused.or(state.instead))
    };
    std::thread::sleep(delay);
    if let Some((status, body)) = instead {
        let kind = if body.starts_with('{') {
            "application/json"
        } else {
            "text/html"
        };
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        );
        return;
    }
    if down(endpoint) {
        let _ = stream.write_all(
            b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        return;
    }
    if endpoint == "download" || endpoint == "stream" {
        let wav = crate::playbin_tests::silent_wav(60);
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: audio/x-wav\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n",
            wav.len()
        );
        let _ = stream.write_all(&wav);
        return;
    }
    let mut state = state.lock().expect("the server's state");
    if endpoint == "getCoverArt" && state.cover_side > 0 {
        state.covers += 1;
        let size = all("size").first().and_then(|size| size.parse().ok());
        let side = size.unwrap_or(u32::MAX).min(state.cover_side);
        let id = all("id").concat();
        let gone = state.gone_covers.contains(&id.as_str());
        drop(state);
        if gone {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n");
            return;
        }
        let png = cover_png(&id, side as usize);
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n",
            png.len()
        );
        let _ = stream.write_all(&png);
        return;
    }
    let genres = state.genres;
    let songs_json = |ids: &[String]| songs_json(ids, genres);
    let with_covers = state.with_covers;
    let album = |id: &str| {
        let first = genres(if id == "al" { "s1" } else { "t1" }).first();
        let genre = first.map_or(String::new(), |name| format!(r#","genre":"{name}""#));
        let cover = with_covers.then(|| format!(r#","coverArt":"{id}""#));
        let cover = cover.unwrap_or_default();
        format!(
            r#""id":"{id}","name":"Album {id}","artist":"Artist","artistId":"ar","year":{},"created":"2026-01-01T00:00:00Z","songCount":2{genre}{cover}"#,
            if id == "al" { 2001 } else { 2003 }
        )
    };
    let about = "Many words about it. ".repeat(100);
    let (name, comment) = (state.name, state.comment);
    let cover = state.playlist_cover;
    let cover = cover.map_or(String::new(), |id| format!(r#","coverArt":"{id}""#));
    let playlist = |songs: &[String]| {
        format!(
            r#","playlist":{{"id":"p","name":"{name}","comment":"{comment}","owner":"user","songCount":{}{cover},"entry":[{}]}}"#,
            songs.len(),
            songs_json(songs)
        )
    };
    let content = match endpoint {
        // Not a picture: the cover stays missing.
        "getCoverArt" => {
            state.covers += 1;
            String::new()
        }
        "getPlaylist" if state.playlist_gone => {
            r#","error":{"code":70,"message":"not found"}"#.to_owned()
        }
        "getPlaylist" => playlist(&state.playlist),
        "updatePlaylist" => {
            for index in all("songIndexToRemove") {
                state.playlist.remove(index.parse().expect("an index"));
            }
            state.playlist.extend(all("songIdToAdd"));
            String::new()
        }
        "createPlaylist" => {
            state.playlist = all("songId");
            playlist(&state.playlist)
        }
        "getScanStatus" => state.scanned.map_or_else(String::new, |scanned| {
            format!(r#","scanStatus":{{"scanning":false,"lastScan":"{scanned}"}}"#)
        }),
        "deletePlaylist" => {
            state.playlist_gone = true;
            String::new()
        }
        "getPlaylists" if state.playlist_gone => r#","playlists":{}"#.to_owned(),
        "getPlaylists" => format!(
            r#","playlists":{{"playlist":[{}{{"id":"p","name":"Evening","owner":"user","songCount":{}}}]}}"#,
            if state.playlist_before {
                r#"{"id":"c","name":"Calm","owner":"user","songCount":1},"#
            } else {
                ""
            },
            state.playlist.len()
        ),
        "getAlbum" => {
            let (id, songs) = match all("id").first().map(String::as_str) {
                Some("al2") => ("al2", vec!["t1".into(), "t2".into()]),
                Some("long") => ("long", long_album()),
                _ => ("al", vec!["s1".into(), "s2".into()]),
            };
            format!(
                r#","album":{{{},"song":[{}]}}"#,
                album(id),
                songs_json(&songs)
            )
        }
        "getArtist" => format!(
            r#","artist":{{"id":"ar","name":"Artist","albumCount":2,"album":[{{{}}},{{{}}}]}}"#,
            album("al"),
            album("al2")
        ),
        "getAlbumList2" | "search3" if state.empty => String::new(),
        "getAlbumList2" => format!(
            r#","albumList2":{{"album":[{{{}}},{{{}}}]}}"#,
            album("al"),
            album("al2")
        ),
        "search3" => format!(
            r#","searchResult3":{{"song":[{}]}}"#,
            songs_json(
                &["s1", "s2", "t1", "t2"]
                    .into_iter()
                    .filter(|id| !state.gone_songs.contains(id))
                    .map(String::from)
                    .collect::<Vec<_>>()
            )
        ),
        "getSimilarSongs" if state.similar => {
            format!(
                r#","similarSongs":{{"song":[{}]}}"#,
                songs_json(&["t1".into()])
            )
        }
        "getOpenSubsonicExtensions" if state.key.is_some() => {
            r#","openSubsonicExtensions":[{"name":"apiKeyAuthentication","versions":[1]}]"#.into()
        }
        "tokenInfo" => r#","tokenInfo":{"username":"anna"}"#.into(),
        "getArtistInfo2" => format!(r#","artistInfo2":{{"biography":"{about}"}}"#),
        "getAlbumInfo2" => format!(r#","albumInfo":{{"notes":"{about}"}}"#),
        _ => String::new(),
    };
    let status = if content.starts_with(r#","error""#) {
        "failed"
    } else {
        "ok"
    };
    let body = format!(
        r#"{{"subsonic-response":{{"status":"{status}","version":"1.16.1","type":"test"{content}}}}}"#
    );
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
}

/// The cover `id`: one colour of its own; "a-1" and "a-2" are pictures alike.
fn cover_png(id: &str, side: usize) -> glib::Bytes {
    let [r, g, b, ..] = md5::compute(id.split('-').next().unwrap_or(id)).0;
    let pixels = [b, g, r, 255].repeat(side * side);
    let format = gdk::MemoryFormat::B8g8r8a8;
    let (side, stride) = (side as i32, side * 4);
    gdk::MemoryTexture::new(side, side, format, &glib::Bytes::from_owned(pixels), stride)
        .save_to_png_bytes()
}

fn refusal(code: u8) -> &'static str {
    match code {
        10 => r#"{"subsonic-response":{"status":"failed","version":"1.16.1","error":{"code":10}}}"#,
        41 => r#"{"subsonic-response":{"status":"failed","version":"1.16.1","error":{"code":41}}}"#,
        _ => r#"{"subsonic-response":{"status":"failed","version":"1.16.1","error":{"code":44}}}"#,
    }
}

fn songs_json(ids: &[String], genres: fn(&str) -> &'static [&'static str]) -> String {
    ids.iter()
        .map(|id| {
            let album = if id.starts_with('t') { "al2" } else { "al" };
            let names = genres(id).iter().map(|name| format!(r#"{{"name":"{name}"}}"#));
            let genres = names.collect::<Vec<_>>().join(",");
            format!(
                r#"{{"id":"{id}","title":"Song {id}","album":"Album {album}","albumId":"{album}","artist":"Artist","artistId":"ar","duration":60,"genres":[{genres}]}}"#
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// The songs of the album "long".
fn long_album() -> Vec<String> {
    (0..60).map(|n| format!("long{n}")).collect()
}

thread_local! {
    static KEYBOARD: RefCell<Option<Keyboard>> = const { RefCell::new(None) };
}

/// A keyboard from Mutter's remote desktop, while the connection lives: a
/// headless compositor has none, and without one no window is ever active.
struct Keyboard {
    bus: gio::DBusConnection,
    session: String,
}

impl Keyboard {
    const NAME: &str = "org.gnome.Mutter.RemoteDesktop";

    fn new() -> Result<Self, glib::Error> {
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
        let mut keyboard = Self {
            bus,
            session: "/org/gnome/Mutter/RemoteDesktop".into(),
        };
        let session = keyboard.call(Self::NAME, "CreateSession", None)?;
        keyboard.session = session.child_value(0).str().unwrap_or_default().into();
        keyboard.call(&format!("{}.Session", Self::NAME), "Start", None)?;
        // The device appears with its first key: Shift, which does nothing alone.
        keyboard.press(gdk::Key::Shift_L)?;
        Ok(keyboard)
    }

    fn call(
        &self,
        interface: &str,
        method: &str,
        parameters: Option<&glib::Variant>,
    ) -> Result<glib::Variant, glib::Error> {
        self.bus.call_sync(
            Some(Self::NAME),
            &self.session,
            interface,
            method,
            parameters,
            None,
            gio::DBusCallFlags::NONE,
            5000,
            gio::Cancellable::NONE,
        )
    }

    fn press(&self, key: gdk::Key) -> Result<(), glib::Error> {
        for pressed in [true, false] {
            let key = (key.into_glib(), pressed).to_variant();
            let interface = format!("{}.Session", Self::NAME);
            self.call(&interface, "NotifyKeyboardKeysym", Some(&key))?;
        }
        Ok(())
    }
}

/// Presses `key` on the keyboard, and gives the window time to act on it.
fn press(key: gdk::Key) {
    KEYBOARD.with_borrow(|keyboard| {
        let keyboard = keyboard.as_ref().expect("the keyboard");
        keyboard.press(key).expect("the key was not pressed");
    });
    run_until(Duration::from_millis(150), || false);
}

fn focus(window: &adw::Window) -> Option<gtk::Widget> {
    gtk::prelude::GtkWindowExt::focus(window)
}

/// Presses Tab until `widget` has the keyboard.
fn tab_to(window: &adw::Window, widget: &impl IsA<gtk::Widget>) -> Outcome {
    for _ in 0..60 {
        if widget.has_focus() {
            return Ok(());
        }
        press(gdk::Key::Tab);
    }
    Err(format!("Tab never came to it: {:?}", focus(window)))
}

/// A window with `content` and room for notes, active.
fn window(content: &impl IsA<gtk::Widget>) -> adw::Window {
    let notes = adw::ToastOverlay::new();
    notes.set_child(Some(content));
    let window = adw::Window::builder()
        .default_width(1100)
        .default_height(800)
        .content(&notes)
        .build();
    window.present();
    assert!(run_until(LONG, || window.is_active()), "no active window");
    window
}

/// The main view in a window, connected to `music`.
fn main_view(music: &Music) -> (adw::Window, MainView) {
    let main = MainView::new();
    let window = window(&main);
    connect(&main, music);
    (window, main)
}

fn connect(main: &MainView, music: &Music) {
    let client = music.client();
    let ping = client.clone();
    let response = crate::runtime()
        .block_on(async move { ping.ping().await })
        .expect("the server answers");
    main.show_connected(&response, client);
}

fn songs_of(page: &PlaylistPage) -> Vec<String> {
    let songs = page.imp().songs.borrow().clone();
    songs
        .map(|songs| songs.iter().map(|song| song.id.clone()).collect())
        .unwrap_or_default()
}

/// The playlist page, opened in the main view.
fn open_playlist(main: &MainView, music: &Music) -> Result<PlaylistPage, String> {
    let page = PlaylistPage::new("p", "Evening", Some(music.client()));
    main.imp().views.set_visible_child_name("playlists");
    let nav = main
        .imp()
        .views
        .visible_child()
        .and_downcast::<adw::NavigationView>()
        .ok_or("no Playlists section")?;
    nav.push(&page);
    Ok(page)
}

fn the_size_is_kept_when_the_app_quits() -> Outcome {
    let app = adw::Application::builder()
        .application_id("io.github.tomaszbojanowski.VumiTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(|app| {
        let window = adw::ApplicationWindow::builder().application(app).build();
        crate::keep_window_size(app, &window);
        window.set_default_size(777, 555);
        window.present();
        let app = app.clone();
        glib::timeout_add_local_once(Duration::from_millis(300), move || app.quit());
    });
    app.run_with_args::<&str>(&[]);
    let settings = crate::settings();
    let kept = (settings.int("window-width"), settings.int("window-height"));
    check(kept == (777, 555), format!("kept {kept:?}"))
}

fn the_arrow_keys_move_the_position_slider() -> Outcome {
    let card = crate::now_playing::NowPlaying::new();
    let slider = card.imp().controls.imp().progress.get();
    let position = slider.adjustment();
    position.set_upper(240.0);
    position.set_value(100.0);
    slider.emit_by_name::<()>("move-slider", &[&gtk::ScrollType::StepForward]);
    let forward = position.value();
    slider.emit_by_name::<()>("move-slider", &[&gtk::ScrollType::StepBackward]);
    let back = position.value();
    check(
        (forward, back) == (105.0, 100.0),
        format!("from 100 to {forward}, then {back}"),
    )?;
    // GTK takes the wheel's step from the page.
    check(position.page_increment() == 0.0, "the wheel would seek")
}

/// The colours are drawn where GTK puts the parts of the progress line.
fn the_card_has_the_colours_of_the_cover() -> Outcome {
    let card = crate::now_playing::NowPlaying::new();
    let window = window(&card);
    let imp = card.imp();
    imp.revealer
        .set_transition_type(gtk::RevealerTransitionType::None);
    imp.revealer.set_reveal_child(true);
    let controls = imp.controls.imp();
    controls.progress.adjustment().set_upper(240.0);
    controls.progress.adjustment().set_value(100.0);
    let cover = (231, 52, 41);
    imp.card.set_color(Some(cover));
    run_until(LONG, || imp.card.has_css_class("tint-drawn"));

    let image = gtk::WidgetPaintable::new(Some(&*imp.card));
    let snapshot = gtk::Snapshot::new();
    let (width, height) = (image.intrinsic_width(), image.intrinsic_height());
    image.snapshot(&snapshot, width.into(), height.into());
    let picture = snapshot
        .to_node()
        .zip(window.renderer())
        .map(|(node, renderer)| renderer.render_texture(&node, None))
        .ok_or("nothing is drawn")?;
    let stride = picture.width() as usize * 4;
    let mut pixels = vec![0; stride * picture.height() as usize];
    picture.download(&mut pixels, stride);
    let at = |x: f32, y: f32| {
        let i = y as usize * stride + x as usize * 4;
        (pixels[i + 2], pixels[i + 1], pixels[i])
    };
    let part = |widget: &gtk::Widget| widget.compute_bounds(&*imp.card).ok_or("not laid out");
    let trough = controls.progress.first_child().ok_or("no trough")?;
    let line = part(&trough)?;
    let play = part(controls.play_pause.upcast_ref())?;
    let drawn = [
        at(line.x() + 10.0, line.y() - 3.0),
        at(line.x() + 10.0, line.y() + line.height() / 2.0),
        at(play.x() + play.width() / 2.0, play.y() + 4.0),
    ];
    let dark = adw::StyleManager::default().is_dark();
    let player = crate::tint::player(cover, dark);
    let wanted =
        [player.card, player.played, player.button].map(|(r, g, b)| (r as u8, g as u8, b as u8));
    check(drawn == wanted, format!("{drawn:?}, not {wanted:?}"))
}

/// The main view in the navigation of a window, with both players, while the
/// album "al" plays.
fn playing_view(music: &Music) -> Result<(adw::Window, adw::NavigationView, MainView), String> {
    let nav = adw::NavigationView::new();
    let main = MainView::new();
    nav.push(&main);
    main.set_now_playing(&crate::now_playing::NowPlaying::new());
    let mini = crate::mini_player::MiniPlayer::new();
    let weak = main.downgrade();
    mini.connect_open(move || {
        if let Some(main) = weak.upgrade() {
            main.open_large_player();
        }
    });
    main.set_mini_player(&mini);
    let pick = main.downgrade();
    crate::covers::set_song_cover(move |song| {
        pick.upgrade().and_then(|main| main.song_cover(song))
    });
    let window = window(&nav);
    connect(&main, music);
    let songs = || crate::library::load_album_songs(&music.client().server_key(), "al");
    let synced = run_until(LONG, || {
        !main.is_syncing() && songs().is_ok_and(|songs| songs.len() == 2)
    });
    check(synced, "the library did not sync")?;
    let songs = songs().map_err(|e| e.to_string())?;
    let of = crate::player::QueueOf::Songs;
    crate::player::get().play(music.client(), songs.into(), 0, of);
    Ok((window, nav, main))
}

fn large_player(nav: &adw::NavigationView) -> Result<crate::large_player::LargePlayer, String> {
    let page = || {
        nav.visible_page()
            .and_downcast::<crate::large_player::LargePlayer>()
    };
    run_until(LONG, || page().is_some_and(|page| page.width() > 0));
    // The page has slid in.
    run_until(Duration::from_millis(400), || false);
    page().ok_or_else(|| "no large player".to_owned())
}

fn the_large_player_opens_from_the_cover() -> Outcome {
    let music = Music::start(&[]);
    let (window, nav, main) = playing_view(&music)?;
    let cover = button(&main, "Expand Player")?;
    let in_main = || nav.visible_page().as_ref() == Some(main.upcast_ref());
    run_until(LONG, || cover.is_mapped());
    tab_to(&window, &cover)?;
    press(gdk::Key::Return);
    let page = large_player(&nav)?;
    let play = page.imp().controls.imp().play_pause.get();
    let focused = focus(&window).is_some_and(|focus| focus == play);
    let shown = main.shows_player();
    let length = page.imp().controls.imp().total.label();
    press(gdk::Key::Escape);
    run_until(LONG, || in_main() && !page.is_mapped());
    let back = (
        in_main(),
        focus(&window).is_some_and(|focus| focus == cover),
    );
    // A double click, and again.
    main.open_large_player();
    main.open_large_player();
    let depth = nav.navigation_stack().n_items();
    large_player(&nav)?;
    // The music goes: so does the page.
    crate::player::get().reset();
    let gone = run_until(LONG, in_main);
    let empty = page.imp().cover.paintable().is_none();

    // A narrow window: from its bar.
    let songs = crate::library::load_album_songs(&music.client().server_key(), "al");
    let songs = songs.map_err(|e| e.to_string())?;
    let of = crate::player::QueueOf::Songs;
    crate::player::get().play(music.client(), songs.into(), 0, of);
    window.set_default_size(360, 700);
    run_until(LONG, || main.bar_height() > 0);
    let mini = main.imp().mini_slot.child();
    let mini = mini.and_downcast::<crate::mini_player::MiniPlayer>();
    let text = mini.ok_or("no bar")?.imp().text.get();
    run_until(LONG, || text.is_mapped());
    tab_to(&window, &text).map_err(|e| format!("the bar: {e}"))?;
    press(gdk::Key::Return);
    large_player(&nav).map_err(|e| format!("from the bar: {e}"))?;
    crate::player::get().reset();
    window.destroy();
    check(focused, "the keyboard is not on Pause")?;
    check(shown, "a change of Repeat would be said in a toast")?;
    check(length == "1:00", format!("the song is {length} long"))?;
    check(
        back == (true, true),
        format!("back, on the cover: {back:?}"),
    )?;
    check(depth == 2, format!("{depth} pages after a double click"))?;
    check(gone, "it stays without a song")?;
    check(empty, "its cover stays in memory")
}

fn the_large_player_leads_on() -> Outcome {
    let music = Music::start(&[]);
    let (window, nav, main) = playing_view(&music)?;
    let in_library = || main.imp().library_nav.visible_page();
    let open = || {
        main.open_large_player();
        large_player(&nav)
    };
    let album = |page: &adw::NavigationPage| {
        page.downcast_ref::<crate::album_page::AlbumPage>()
            .is_some_and(|page| page.album_id() == "al")
    };
    let page = open()?;
    for button in [&page.imp().cover_button, &page.imp().album_button] {
        main.imp().library_nav.pop();
        main.open_large_player();
        large_player(&nav)?;
        button.emit_clicked();
        let there = || main.is_mapped() && in_library().is_some_and(|page| album(&page));
        check(run_until(LONG, there), "not at the album")?;
    }
    open()?.imp().artist_button.emit_clicked();
    let artist = || main.is_mapped() && in_library().is_some_and(|page| page.is::<ArtistPage>());
    check(run_until(LONG, artist), "not at the artist")?;

    let queue = main.imp().queue_split.get();
    for (width, height) in [(1100, 800), (360, 700)] {
        // The window takes its size while the page covers the main view.
        let page = open()?;
        window.set_default_size(width, height);
        run_until(LONG, || window.width() == width);
        run_until(Duration::from_millis(300), || false);
        queue.set_show_sidebar(false);
        page.imp().controls.imp().queue_button.emit_clicked();
        run_until(LONG, || main.is_mapped() && queue.shows_sidebar());
        run_until(Duration::from_millis(500), || false);
        let shown = main.is_mapped() && queue.shows_sidebar();
        check(shown, format!("no queue at {width} px"))?;
        // Already there: it stays.
        open()?.imp().controls.imp().queue_button.emit_clicked();
        run_until(Duration::from_millis(600), || false);
        check(
            queue.shows_sidebar(),
            format!("the queue went at {width} px"),
        )?;
    }
    // A search takes the page away too.
    open()?;
    main.focus_search();
    let there = run_until(LONG, || {
        nav.visible_page().as_ref() == Some(main.upcast_ref())
    });
    crate::player::get().reset();
    window.destroy();
    check(there, "the search field is under the large player")
}

fn the_large_player_keeps_its_buttons() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| {
        state.with_covers = true;
        state.cover_side = 3000;
    });
    let (window, nav, main) = playing_view(&music)?;
    main.open_large_player();
    let page = large_player(&nav)?;
    let controls = page.imp().controls.imp();
    let buttons: [&gtk::Widget; 6] = [
        controls.queue_button.upcast_ref(),
        controls.repeat_button.upcast_ref(),
        controls.previous.upcast_ref(),
        controls.play_pause.upcast_ref(),
        controls.next.upcast_ref(),
        controls.volume_button.upcast_ref(),
    ];
    let places = || -> Vec<gtk::graphene::Rect> {
        let place = |widget: &&gtk::Widget| widget.compute_bounds(&page);
        buttons.iter().filter_map(place).collect()
    };
    let title = page.imp().title.get();
    let mut covers = Vec::new();
    for (width, height) in [
        (360, 294),
        (360, 740),
        (700, 360),
        (1280, 800),
        (1280, 1000),
    ] {
        window.set_default_size(width, height);
        run_until(LONG, || {
            (window.width(), window.height()) == (width, height)
        });
        run_until(Duration::from_millis(300), || false);
        title.set_label("Short");
        run_until(Duration::from_millis(100), || false);
        let before = places();
        for at in &before {
            let (right, bottom) = (at.x() + at.width(), at.y() + at.height());
            let fits = at.x() >= 0.0 && right <= width as f32 && bottom <= height as f32;
            check(fits, format!("{width}x{height}: a button at {at:?}"))?;
        }
        title.set_label(&"A title that is rather long ".repeat(8));
        run_until(Duration::from_millis(100), || false);
        let moved = places() != before;
        check(
            !moved,
            format!("{width}x{height}: a long title moves the buttons"),
        )?;
        covers.push(if page.imp().cover_button.is_mapped() {
            page.imp().cover_frame.width()
        } else {
            0
        });
    }
    crate::player::get().reset();
    window.destroy();
    // None in the smallest window, as wide as a phone, beside the text in a low
    // one, and growing.
    let grows = covers[0] == 0 && covers[1] == 312 && covers[3] > 400 && covers[4] > covers[3];
    check(grows && covers[2] >= 240, format!("the covers: {covers:?}"))
}

fn the_large_cover_is_sharp() -> Outcome {
    let mut sides = Vec::new();
    for pixels in [3000, 500] {
        let music = Music::start(&[]);
        music.set(|state| {
            state.with_covers = true;
            state.cover_side = pixels;
        });
        let (window, nav, main) = playing_view(&music)?;
        window.set_default_size(1280, 1000);
        main.open_large_player();
        let page = large_player(&nav)?;
        let pixels = || {
            let texture = page.imp().cover.paintable().and_downcast::<gdk::Texture>();
            texture.map_or(0, |texture| texture.width())
        };
        run_until(LONG, || pixels() > 320);
        run_until(Duration::from_millis(300), || false);
        sides.push((page.imp().cover_frame.width(), pixels()));
        crate::player::get().reset();
        window.destroy();
    }
    let (large, small) = (sides[0], sides[1]);
    check(
        large.0 > 640 && large.1 >= large.0,
        format!("a cover of {} px from {} pixels", large.0, large.1),
    )?;
    check(
        small == (500, 500),
        format!("a small picture is blown up: {small:?}"),
    )
}

fn a_star_in_the_large_player_reaches_the_favorites() -> Outcome {
    let music = Music::start(&[]);
    let (window, nav, main) = playing_view(&music)?;
    main.open_large_player();
    let page = large_player(&nav)?;
    let star = page.imp().star_slot.child();
    let star = star.and_downcast::<gtk::ToggleButton>().ok_or("no star")?;
    star.set_active(true);
    main.leave_large_player();
    main.imp().views.set_visible_child_name("favorites");
    let songs = || main.imp().favorites.songs().map_or(0, |songs| songs.len());
    let there = run_until(LONG, || songs() == 1);
    crate::player::get().reset();
    window.destroy();
    check(there, "the song is not in Favorites")
}

/// Two accounts of one server: its songs have the same ids for both.
fn a_star_belongs_to_the_account() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    // Those of the tests before.
    crate::favorites::forget();
    let card = crate::now_playing::NowPlaying::new();
    main.set_now_playing(&card);
    let player = crate::player::get();
    let songs = crate::library::load_album_songs(&music.client().server_key(), "al");
    let songs: Rc<[subsonic::Song]> = songs.map_err(|e| e.to_string())?.into();
    let star_for = |client: subsonic::Client| {
        player.play(client, songs.clone(), 0, crate::player::QueueOf::Songs);
        let star = card.imp().star_slot.child();
        star.and_downcast::<gtk::ToggleButton>().ok_or("no star")
    };
    let log_out = || {
        player.reset();
        main.log_out();
    };
    let sent = |user: &str| {
        let state = music.state.lock().expect("the server's state");
        let stars = state.requests.iter().filter(|r| r.contains("/star?"));
        stars.filter(|r| r.contains(&format!("u={user}&"))).count()
    };

    // The server answers the first account after it has logged out.
    music.set(|state| state.delay = Duration::from_millis(600));
    star_for(music.client())?.emit_clicked();
    run_until(LONG, || sent("user") == 1);
    log_out();
    run_until(Duration::from_secs(1), || false);
    music.set(|state| state.delay = Duration::ZERO);
    let star = star_for(subsonic::Client::new(&music.url, "anna", "password"))?;
    let starred = star.is_active();
    star.emit_clicked();
    run_until(LONG, || sent("anna") + sent("user") > 1);
    let stars = (sent("user"), sent("anna"));
    log_out();
    window.destroy();
    check(!starred, "the star of the account before")?;
    check(stars == (1, 1), format!("sent for (user, anna): {stars:?}"))
}

fn the_large_cover_comes_with_the_connection() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| {
        state.with_covers = true;
        state.cover_side = 3000;
    });
    let (window, nav, main) = playing_view(&music)?;
    window.set_default_size(1280, 1000);
    // The sidebar's card has had the small one.
    let covers = || music.state.lock().expect("the server's state").covers;
    run_until(LONG, || covers() > 0);
    run_until(Duration::from_millis(500), || false);
    music.set(|state| state.down = |endpoint| endpoint == "getCoverArt");
    main.open_large_player();
    let page = large_player(&nav)?;
    let cover = || {
        let texture = page.imp().cover.paintable().and_downcast::<gdk::Texture>();
        let pixels = texture.map_or(0, |texture| texture.width());
        (page.imp().cover_frame.width(), pixels)
    };
    run_until(LONG, || cover().1 > 0);
    run_until(Duration::from_millis(500), || false);
    let offline = cover();
    crate::reconnect::set_offline(true);
    music.set(|state| state.down = |_| false);
    crate::reconnect::set_offline(false);
    run_until(LONG, || cover().1 > 640);
    run_until(Duration::from_millis(300), || false);
    let online = cover();
    crate::player::get().reset();
    window.destroy();
    check(offline == (320, 320), format!("offline: {offline:?}"))?;
    check(
        online.0 > 640 && online.1 >= online.0,
        format!("with the server: {online:?}"),
    )
}

/// The card of the album `id` on screen.
fn card_of(root: &impl IsA<gtk::Widget>, id: &str) -> Result<AlbumCard, String> {
    let on_screen = |widget: &gtk::Widget| {
        let card = widget.downcast_ref::<AlbumCard>();
        widget.is_mapped() && card.is_some_and(|card| card.shows_album(id))
    };
    run_until(LONG, || !all(root, &on_screen).is_empty());
    let card = all(root, &on_screen).pop().and_downcast::<AlbumCard>();
    card.ok_or_else(|| format!("no card of {id}"))
}

/// The button on the cover of `card`, where it shows, by its tooltip.
fn on_cover(card: &AlbumCard) -> Option<(gtk::Button, String)> {
    let shown =
        |widget: &gtk::Widget| widget.has_css_class("cover-play") && widget.has_css_class("shown");
    let button = all(card, &shown).pop().and_downcast::<gtk::Button>()?;
    let text = button.tooltip_text().unwrap_or_default().into();
    Some((button, text))
}

fn play_on_a_cover_follows_the_player() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    crate::cover_play::watch(&window);
    let player = crate::player::get();
    let says = |card: &AlbumCard, text: &str| {
        run_until(LONG, || {
            on_cover(card).is_some_and(|(_, shown)| shown == text)
        });
        let shown = on_cover(card).map(|(_, shown)| shown);
        check(
            shown.as_deref() == Some(text),
            format!("{shown:?}, not {text}"),
        )
    };
    let pointed_at = |card: &AlbumCard| -> Result<gtk::Button, String> {
        // GTK tells of the pointer by this signal.
        let controllers = card.observe_controllers();
        let mut controllers = controllers.iter::<glib::Object>().flatten();
        let pointer = controllers.find_map(|c| c.downcast::<gtk::EventControllerMotion>().ok());
        pointer
            .ok_or("no pointer")?
            .emit_by_name::<()>("enter", &[&1.0, &1.0]);
        Ok(on_cover(card).ok_or("no Play under the pointer")?.0)
    };
    let in_album = |id: &str| {
        run_until(LONG, || {
            let song = player.current();
            player.is_playing() && song.is_some_and(|song| song.album_id.as_deref() == Some(id))
        })
    };

    for section in ["library", "start"] {
        main.imp().views.set_visible_child_name(section);
        let root = main.imp().views.visible_child().ok_or("no section")?;
        let (first, second) = (card_of(&root, "al")?, card_of(&root, "al2")?);
        // A click on Play must not be taken by what is around the card.
        let cell = first.parent().ok_or("a card alone")?;
        let controllers = cell.observe_controllers();
        let taken = controllers.iter::<glib::Object>().flatten().any(|c| {
            c.downcast::<gtk::GestureClick>()
                .is_ok_and(|click| click.propagation_phase() == gtk::PropagationPhase::Capture)
        });
        check(!taken, format!("{section}: the card takes the click first"))?;
        check(
            on_cover(&first).is_none(),
            format!("{section}: Play before the pointer"),
        )?;
        let play = pointed_at(&first)?;
        pointed_at(&second)?;
        says(&first, "Play")?;
        play.emit_clicked();
        check(
            in_album("al"),
            format!("{section}: the album does not play"),
        )?;
        says(&first, "Pause").map_err(|e| format!("{section}, playing: {e}"))?;
        says(&second, "Play")?;
        // Something else pauses it and goes on, and changes the music.
        player.toggle_pause();
        says(&first, "Play").map_err(|e| format!("{section}, paused: {e}"))?;
        player.toggle_pause();
        says(&first, "Pause").map_err(|e| format!("{section}, going on: {e}"))?;
        play.emit_clicked();
        says(&first, "Play").map_err(|e| format!("{section}, paused here: {e}"))?;
        pointed_at(&second)?.emit_clicked();
        check(
            in_album("al2"),
            format!("{section}: the other does not play"),
        )?;
        says(&first, "Play")?;
        says(&second, "Pause")?;
        let here = main.imp().library_nav.navigation_stack().n_items();
        check(here == 1, format!("{section}: an album page opened"))?;
        player.reset();
        says(&second, "Play").map_err(|e| format!("{section}, no music: {e}"))?;
    }
    window.destroy();
    Ok(())
}

fn an_artists_page_plays_their_albums() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    main.open_artist_from(&main, "ar", "Artist", Some(music.client()));
    let page = main.imp().library_nav.visible_page();
    let page = page.and_downcast::<ArtistPage>().ok_or("no artist")?;
    let imp = page.imp();
    let (play, shuffle) = (imp.play_button.get(), imp.shuffle_button.get());
    let on = || (play.is_sensitive(), shuffle.is_sensitive());
    check(on() == (false, false), "on before there are albums")?;
    check(
        run_until(LONG, || on() == (true, true)),
        "off with the albums there",
    )?;
    let player = crate::player::get();
    let queued = |button: &gtk::Button| -> Vec<String> {
        player.reset();
        button.emit_clicked();
        run_until(LONG, || !player.queue().is_empty());
        player.queue().iter().map(|song| song.id.clone()).collect()
    };
    let played = queued(&play);
    check(played == ["s1", "s2", "t1", "t2"], format!("{played:?}"))?;
    let mut orders = std::collections::HashSet::new();
    for _ in 0..20 {
        let order = queued(&shuffle);
        let mut songs = order.clone();
        songs.sort();
        check(songs == played, format!("at random: {order:?}"))?;
        orders.insert(order);
    }
    check(orders.len() > 1, "always in one order")?;

    crate::reconnect::set_offline(true);
    check(on() == (false, false), "on with nothing downloaded")?;
    crate::reconnect::set_offline(false);
    download(&open_album(&main, "al2")?)?;
    crate::reconnect::set_offline(true);
    check(on() == (true, true), "off with an album downloaded")?;
    let played = queued(&play);
    check(played == ["t1", "t2"], format!("offline: {played:?}"))?;
    player.reset();
    window.destroy();
    Ok(())
}

fn the_keyboard_plays_a_cover() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    crate::cover_play::watch(&window);
    let player = crate::player::get();
    for section in ["library", "start"] {
        main.imp().views.set_visible_child_name(section);
        let root = main.imp().views.visible_child().ok_or("no section")?;
        let card = card_of(&root, "al2")?;
        let cell = card.parent().ok_or("a card alone")?;
        tab_to(&window, &cell).or_else(|_| {
            // Within a grid the arrows move on.
            press(gdk::Key::Right);
            check(cell.has_focus(), format!("{section}: {:?}", focus(&window)))
        })?;
        check(
            on_cover(&card).is_some(),
            format!("{section}: no Play with the keyboard"),
        )?;
        crate::cover_play::play_focused(&window);
        let plays = run_until(LONG, || {
            player.is_playing() && player.current().is_some_and(|song| song.id == "t1")
        });
        check(plays, format!("{section}: it does not play"))?;
        press(gdk::Key::Return);
        let nav = cell
            .ancestor(adw::NavigationView::static_type())
            .and_downcast::<adw::NavigationView>()
            .ok_or("no navigation")?;
        let opened = run_until(LONG, || {
            let page = nav.visible_page();
            page.is_some_and(|page| page.is::<crate::album_page::AlbumPage>())
        });
        check(opened, format!("{section}: Enter does not open the album"))?;
        nav.pop();
        player.reset();
    }
    window.destroy();
    Ok(())
}

fn a_closed_queue_leaves_the_content_as_it_is() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    let split = main.imp().queue_split.get();
    let resize = |width: i32| {
        window.set_default_size(width, 800);
        let there = run_until(LONG, || window.width() == width);
        run_until(Duration::from_millis(500), || false);
        check(there, format!("no window of {width}"))
    };
    let is = |step: &str, collapsed: bool, shown: bool| {
        let now = (split.is_collapsed(), split.shows_sidebar());
        check(
            now == (collapsed, shown),
            format!("{step}: (collapsed, shown) {now:?}"),
        )
    };
    let queue = split.sidebar().ok_or("no queue")?;
    let has_room = |step: &str| {
        let (minimum, ..) = queue.measure(gtk::Orientation::Horizontal, -1);
        let width = queue.parent().map_or(0, |pane| pane.width());
        check(
            width >= minimum,
            format!("{step}: the queue needs {minimum} px and gets {width}"),
        )
    };
    resize(720)?;
    has_room("closed, the least room beside the content")?;
    resize(900)?;
    is("closed, narrower", false, false)?;
    main.toggle_queue();
    has_room("opened over the content")?;
    check(queue.is_mapped(), "the opened queue is not there")?;
    is("opened over the content", true, true)?;
    main.toggle_queue();
    resize(1100)?;
    is("closed, wide again", false, false)?;
    resize(900)?;
    split.set_show_sidebar(true);
    is("swiped in", true, true)?;
    check(queue.is_mapped(), "the queue swiped in is not there")?;
    resize(1100)?;
    is("open beside the content", false, true)?;
    resize(900)?;
    is("hidden, narrower", true, false)?;
    resize(600)?;
    is("closed, the sidebar over the content too", true, false)?;
    resize(900)?;
    is("closed, the sidebar beside again", false, false)?;
    resize(1100)?;
    is("back as it was open", false, true)?;
    window.destroy();
    Ok(())
}

fn a_long_album_gets_its_rows_a_few_a_frame() -> Outcome {
    let songs = (0..100)
        .map(|n| subsonic::Song {
            id: format!("long{n}"),
            title: format!("Song {n}"),
            ..Default::default()
        })
        .collect();
    let page = crate::album_page::AlbumPage::new(&album(), None, songs);
    let nav = adw::NavigationView::new();
    let window = window(&nav);
    let rows = Rc::new(RefCell::new(Vec::new()));
    let (seen, of) = (rows.clone(), page.downgrade());
    let clock = window.frame_clock().ok_or("no frame clock")?;
    let paint = clock.connect_paint(move |_| {
        if let Some(page) = of.upgrade() {
            seen.borrow_mut().push(page.imp().rows.borrow().len());
        }
    });
    nav.push(&page);
    let all = run_until(LONG, || rows.borrow().last() == Some(&100));
    clock.disconnect(paint);
    window.destroy();
    let rows = rows.take();
    let most = rows.windows(2).map(|pair| pair[1] - pair[0]).max();
    check(all && most == Some(5), format!("rows by frame: {rows:?}"))
}

/// The Albums section with `count` albums, once the grid has them all.
fn albums_grid(count: usize) -> Result<(adw::Window, MainView, Vec<Arc<subsonic::Album>>), String> {
    let albums: Vec<_> = (0..count)
        .map(|n| {
            Arc::new(subsonic::Album {
                id: format!("grid{n:03}"),
                name: format!("Album {n:03}"),
                artist: Some(format!("Artist {:03}", count - n)),
                ..Default::default()
            })
        })
        .collect();
    let main = MainView::new();
    let window = window(&main);
    main.show_albums(albums.clone());
    main.imp().views.set_visible_child_name("library");
    let grid = main.imp().grid.get();
    let filled = run_until(LONG, || {
        grid.model()
            .is_some_and(|model| model.n_items() as usize == count)
    });
    check(filled, "the grid did not fill")?;
    Ok((window, main, albums))
}

/// The album cards of the grid that show an album.
fn album_cards(main: &MainView) -> Vec<AlbumCard> {
    all(&main.imp().grid.get(), &|widget| widget.is::<AlbumCard>())
        .into_iter()
        .filter_map(|card| card.downcast().ok())
        .collect()
}

fn title(card: &AlbumCard) -> String {
    card.imp().title.label().into()
}

/// The card at the top left of what the grid shows.
fn first_in_view(main: &MainView) -> Option<String> {
    let grid = main.imp().grid.get();
    album_cards(main)
        .iter()
        .filter(|card| card.is_mapped())
        .filter_map(|card| Some((card.compute_bounds(&grid)?, title(card))))
        .filter(|(bounds, _)| bounds.y() + bounds.height() > 0.0)
        .min_by(|(a, _), (b, _)| {
            (a.y(), a.x())
                .partial_cmp(&(b.y(), b.x()))
                .expect("numbers")
        })
        .map(|(_, title)| title)
}

/// A few frames, for what the next ones lay out.
fn frames(widget: &impl IsA<gtk::Widget>, count: u32) {
    let left = Rc::new(Cell::new(count));
    let of = left.clone();
    widget.add_tick_callback(move |_, _| {
        of.set(of.get().saturating_sub(1));
        if of.get() == 0 {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
    run_until(LONG, || left.get() == 0);
}

fn a_changed_album_leaves_the_other_cards() -> Outcome {
    let (window, main, mut albums) = albums_grid(300)?;
    let grid = main.imp().grid.get();
    grid.scroll_to(150, gtk::ListScrollFlags::FOCUS, None);
    frames(&grid, 3);
    let before = album_cards(&main);
    let top = first_in_view(&main);
    let focused = focus(&window);

    // The server has one album less, and another one changed.
    albums.remove(299);
    let album = Arc::make_mut(&mut albums[151]);
    album.name = "Album 151, remastered".into();
    album.year = Some(2026);
    album.starred = Some("2026-12-29T00:00:00Z".into());
    album.cover_art = Some("new".into());
    main.show_albums(albums.clone());
    frames(&grid, 3);

    let after = album_cards(&main);
    let kept = after.iter().filter(|card| before.contains(card)).count();
    let changed = after
        .iter()
        .find(|card| title(card) == "Album 151, remastered")
        .map(|card| card.imp().cover_id.borrow().clone());
    let item = grid
        .model()
        .and_then(|model| model.item(151))
        .and_downcast::<glib::BoxedAnyObject>()
        .ok_or("no album 151")?;
    let item = item.borrow::<Arc<subsonic::Album>>().clone();
    let result = check(
        kept + 2 >= before.len() && kept < before.len(),
        format!("{kept} of {} cards stayed", before.len()),
    )
    .and(check(
        changed == Some(Some("new".into())) && item == albums[151],
        format!("the changed album shows {changed:?}"),
    ))
    .and(check(
        first_in_view(&main) == top,
        format!("{top:?} was at the top, now {:?}", first_in_view(&main)),
    ))
    .and(check(
        focused.is_some() && focus(&window) == focused,
        format!("the focus went from {focused:?} to {:?}", focus(&window)),
    ));
    window.destroy();
    result
}

fn sorted_albums_come_a_few_a_frame() -> Outcome {
    let (window, main, _) = albums_grid(300)?;
    let grid = main.imp().grid.get();
    grid.scroll_to(150, gtk::ListScrollFlags::NONE, None);
    frames(&grid, 3);

    // By frame: how many albums the grid has, and which one is at the top.
    let seen = Rc::new(RefCell::new(Vec::new()));
    let (of, view) = (seen.clone(), main.downgrade());
    let clock = window.frame_clock().ok_or("no frame clock")?;
    let paint = clock.connect_paint(move |_| {
        if let Some(view) = view.upgrade() {
            let count = view.imp().grid.model().map_or(0, |model| model.n_items());
            of.borrow_mut().push((count, first_in_view(&view)));
        }
    });
    let sort = |order: &str| {
        main.activate_action("library.sort", Some(&order.to_variant()))
            .map_err(|e| e.to_string())
    };
    // Changed again before the grid has them all.
    sort("artist")?;
    frames(&grid, 3);
    sort("name")?;
    sort("artist")?;
    let from = seen.borrow().len();
    let all = run_until(LONG, || {
        seen.borrow()[from..]
            .last()
            .is_some_and(|(count, _)| *count == 300)
    });
    clock.disconnect(paint);
    let top = grid.vadjustment().map(|adjustment| adjustment.value());
    window.destroy();

    let seen = seen.take();
    let most = seen[from..]
        .windows(2)
        .map(|pair| pair[1].0 - pair[0].0)
        .max();
    let first = Some("Album 299".to_owned());
    check(
        all && seen[from].0 < 100 && most.is_some_and(|most| most < 100),
        format!("albums by frame: {seen:?}"),
    )
    .and(check(
        seen.iter().all(|(_, shown)| *shown == first),
        format!("at the top by frame: {seen:?}"),
    ))
    .and(check(top == Some(0.0), format!("scrolled to {top:?}")))
}

/// The queue panel in a window, with a queue of `count` songs at `position`.
/// Plays a queue of `count` songs named after `playlist`, from `position`.
fn play_playlist(music: &Music, playlist: &str, count: usize, position: usize) {
    let songs: Vec<_> = (0..count)
        .map(|n| subsonic::Song {
            id: format!("{playlist}{n}"),
            title: format!("Song {n}"),
            duration: Some(60),
            ..Default::default()
        })
        .collect();
    crate::player::get().play(
        Some(music.client()),
        songs.into(),
        position,
        crate::player::QueueOf::Songs,
    );
}

fn long_queue(music: &Music, count: usize, position: usize) -> (adw::Window, QueuePage) {
    play_playlist(music, "q", count, position);
    let page = glib::Object::new::<QueuePage>();
    let window = window(&page);
    // Not in the list, which then would keep all its rows.
    gtk::prelude::GtkWindowExt::set_focus(&window, gtk::Widget::NONE);
    (window, page)
}

/// How many items a list has so far.
fn given(list: &gtk::ListView) -> usize {
    list.model().map_or(0, |model| model.n_items() as usize)
}

/// How many items `list` has at every frame from `change` on, until `count`.
fn given_by_frame(
    list: &gtk::ListView,
    count: usize,
    change: impl FnOnce(),
) -> Result<Vec<usize>, String> {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let of = seen.clone();
    let clock = list.frame_clock().ok_or("no frame clock")?;
    let list_weak = list.downgrade();
    let paint = clock.connect_paint(move |_| {
        if let Some(list) = list_weak.upgrade() {
            of.borrow_mut().push(given(&list));
        }
    });
    change();
    let all = run_until(LONG, || seen.borrow().last() == Some(&count));
    clock.disconnect(paint);
    let seen = seen.take();
    check(all, format!("rows by frame: {seen:?}"))?;
    Ok(seen)
}

/// A screen of rows in the first frame, then a few more in each, and all the
/// rest at once only past the 200 rows that GTK keeps.
fn in_parts(seen: &[usize]) -> Outcome {
    let steps = seen.windows(2).filter(|pair| pair[1] < 200);
    let most = steps.map(|pair| pair[1].saturating_sub(pair[0])).max();
    check(
        seen[0] < 90 && seen.len() > 10 && most.is_some_and(|most| (1..20).contains(&most)),
        format!("rows by frame: {seen:?}"),
    )
}

fn place_in_queue(page: &QueuePage, item: &gtk::ListItem) -> usize {
    crate::list_fill::place(&page.imp().list, item.position()) as usize
}

/// The row of the queue at `place`, while there is one.
fn queue_row(page: &QueuePage, place: usize) -> Option<SongRow> {
    let rows = page.imp().rows.borrow();
    rows.iter()
        .filter_map(|(row, item)| Some((row.upgrade()?, item.upgrade()?)))
        .find(|(row, item)| place_in_queue(page, item) == place && row.song().is_some())
        .map(|(row, _)| row)
}

/// Every row there is shows the track of its place, and only the current one is
/// marked.
fn rows_match_the_queue(page: &QueuePage) -> Outcome {
    let player = crate::player::get();
    let queue = player.queue();
    for (row, item) in page.imp().rows.borrow().iter() {
        let (Some(row), Some(item)) = (row.upgrade(), item.upgrade()) else {
            continue;
        };
        let (Some(song), place) = (row.song(), place_in_queue(page, &item)) else {
            continue;
        };
        check(
            queue.get(place).is_some_and(|track| track.id == song.id),
            format!("{} at place {place}", song.id),
        )?;
        check(
            row.has_css_class("playing") == (place == player.position()),
            format!("the mark at place {place} is wrong"),
        )?;
    }
    Ok(())
}

fn a_long_queue_comes_a_few_rows_a_frame() -> Outcome {
    let music = Music::start(&[]);
    let (window, page) = long_queue(&music, 600, 20);
    let list = page.imp().list.get();
    let result = (|| {
        // The first rows came while the window opened; another queue starts over.
        check(run_until(LONG, || given(&list) == 600), "it did not fill")?;
        rows_match_the_queue(&page)?;
        check(
            queue_row(&page, 20).is_some_and(|row| row.has_css_class("playing")),
            "the current track is not marked",
        )?;
        let seen = given_by_frame(&list, 600, || crate::player::get().shuffle_rest())?;
        // What is on screen stays, and a screen more.
        in_parts(&seen)?;
        rows_match_the_queue(&page)
    })();
    window.destroy();
    result
}

/// Drags the track at `from` and drops it on the one at `to`.
fn drop_on(page: &QueuePage, from: usize, to: usize) -> Outcome {
    let controller = |place: usize, kind: glib::Type| {
        let row = queue_row(page, place)?;
        let controllers = row.observe_controllers();
        controllers
            .iter::<glib::Object>()
            .flatten()
            .find(|controller| controller.type_() == kind)
    };
    let source = controller(from, gtk::DragSource::static_type()).ok_or("no row to drag")?;
    source.emit_by_name::<Option<gdk::ContentProvider>>("prepare", &[&0.0, &0.0]);
    // The list grows between the two.
    frames(page, 2);
    let target = controller(to, gtk::DropTarget::static_type()).ok_or("no row to drop on")?;
    let index = glib::BoxedValue((from as i32).to_value());
    let dropped = target.emit_by_name::<bool>("drop", &[&index, &0.0, &0.0]);
    check(dropped, "the drop was refused")
}

fn the_queue_changes_while_it_fills() -> Outcome {
    let music = Music::start(&[]);
    let (window, page) = long_queue(&music, 600, 0);
    let list = page.imp().list.get();
    let player = crate::player::get();
    let song = |id: &str| subsonic::Song {
        id: id.into(),
        ..Default::default()
    };
    type Change<'a> = (&'a str, isize, Box<dyn Fn() -> Outcome + 'a>);
    let id_at = |place: usize| player.queue()[place].id.clone();
    let changes: [Change; 7] = [
        (
            "removing",
            -1,
            Box::new(|| {
                let gone = id_at(3);
                player.remove(3);
                check(id_at(3) != gone, "the track is still there")
            }),
        ),
        (
            "dragging",
            0,
            Box::new(|| {
                let moved = id_at(2);
                drop_on(&page, 2, 9)?;
                check(id_at(9) == moved, "the track did not move")
            }),
        ),
        (
            "Play Next",
            1,
            Box::new(|| {
                player.play_next(music.client(), song("next"));
                check(id_at(player.position() + 1) == "next", "it is not next")
            }),
        ),
        (
            "Add to Queue",
            1,
            Box::new(|| {
                player.enqueue(music.client(), song("last"));
                check(id_at(player.queue().len() - 1) == "last", "it is not last")
            }),
        ),
        (
            "shuffling again",
            0,
            Box::new(|| {
                player.shuffle_rest();
                Ok(())
            }),
        ),
        (
            "another track",
            0,
            Box::new(|| {
                list.emit_by_name::<()>("activate", &[&7u32]);
                check(player.position() == 7, "it does not play the track clicked")
            }),
        ),
        (
            "a track with no row yet",
            0,
            Box::new(|| {
                player.play_index(150);
                Ok(())
            }),
        ),
    ];
    let result = changes.iter().try_for_each(|(name, more, change)| {
        let named = |failure: String| format!("{name}: {failure}");
        let count = player.queue().len();
        let whole = || given(&list) == player.queue().len();
        check(run_until(LONG, whole), named("it did not fill".into()))?;
        player.play_index(0);
        player.shuffle_rest();
        frames(&list, 2);
        check(given(&list) < count, named("the list is whole".into()))?;
        change().map_err(named)?;
        rows_match_the_queue(&page).map_err(named)?;
        check(
            player.queue().len() as isize == count as isize + more,
            named(format!("{} tracks", player.queue().len())),
        )?;
        check(given(&list) < count, named("the rest came at once".into()))?;
        check(run_until(LONG, whole), named("it did not go on".into()))?;
        frames(&list, 2);
        rows_match_the_queue(&page).map_err(named)?;
        let current = queue_row(&page, player.position());
        check(
            current.is_some_and(|row| row.has_css_class("playing")),
            named("the current track is not marked".into()),
        )
    });
    window.destroy();
    result
}

fn the_end_of_a_filling_list_is_the_real_one() -> Outcome {
    let music = Music::start(&[]);
    let (window, page) = long_queue(&music, 600, 0);
    let list = page.imp().list.get();
    let result = (|| {
        let place = list.vadjustment().ok_or("the list does not scroll")?;
        let end = || place.upper() - place.page_size();
        let last_shows = || {
            queue_row(&page, 599).is_some_and(|row| {
                row.compute_bounds(&list)
                    .is_some_and(|row| row.y() < list.height() as f32)
            })
        };
        let refill = || -> Outcome {
            check(run_until(LONG, || given(&list) == 600), "it did not fill")?;
            place.set_value(0.0);
            frames(&list, 2);
            crate::player::get().shuffle_rest();
            frames(&list, 2);
            check(given(&list) < 200, "the list is whole")
        };
        // The scrollbar pulled down: the end moves on as the rest comes.
        refill()?;
        place.set_value(end());
        frames(&list, 2);
        check(
            given(&list) == 600,
            "the rest did not come with the scrolling",
        )?;
        place.set_value(end());
        frames(&list, 2);
        check(last_shows(), "the last track is not at the end")?;
        // End, with the keyboard in the list.
        refill()?;
        window.set_focus_visible(true);
        list.child_focus(gtk::DirectionType::TabForward);
        check(
            given(&list) == 600,
            "the rest did not come with the keyboard",
        )?;
        frames(&list, 2);
        KEYBOARD.with_borrow(|keyboard| {
            let keyboard = keyboard.as_ref().expect("the keyboard");
            keyboard.press(gdk::Key::End).map_err(|e| e.to_string())
        })?;
        check(
            run_until(Duration::from_secs(2), last_shows),
            format!("End stopped at {} of {}", place.value(), end()),
        )?;
        // With the keyboard in the list, a change leaves it its rows.
        crate::player::get().shuffle_rest();
        check(given(&list) == 600, "the row with the keyboard is gone")
    })();
    window.destroy();
    result
}

/// Leaving a section can put the keyboard in the grid for a moment (a search
/// from the Start page): all the cards at once would be one long frame.
fn a_grid_fills_in_parts_with_the_keyboard_in_it() -> Outcome {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, cell| {
        if let Some(cell) = cell.downcast_ref::<gtk::ListItem>() {
            cell.set_child(Some(&gtk::Label::new(Some("card"))));
        }
    });
    let grid = gtk::GridView::new(None::<gtk::NoSelection>, Some(factory));
    let store = gtk::gio::ListStore::new::<glib::BoxedAnyObject>();
    crate::list_fill::attach(grid.upcast_ref(), &store, 24, 6);
    let scrolled = gtk::ScrolledWindow::builder().child(&grid).build();
    let window = window(&scrolled);
    let given = || grid.model().map_or(0, |model| model.n_items());
    let cards: Vec<_> = (0..600).map(glib::BoxedAnyObject::new).collect();
    store.extend_from_slice(&cards);
    frames(&grid, 2);
    let focused = grid.child_focus(gtk::DirectionType::TabForward);
    let after = given();
    let whole = run_until(LONG, || given() == 600);
    window.destroy();
    check(focused, "the grid takes no focus")?;
    check(after < 200, format!("{after} cards at once"))?;
    check(whole, "it did not go on")
}

fn a_queue_closed_while_filling_goes_on_later() -> Outcome {
    let music = Music::start(&[]);
    let (window, page) = long_queue(&music, 600, 0);
    let list = page.imp().list.get();
    let result = (|| {
        check(run_until(LONG, || given(&list) == 600), "it did not fill")?;
        crate::player::get().shuffle_rest();
        frames(&list, 2);
        page.set_visible(false);
        let closed = given(&list);
        run_until(Duration::from_millis(300), || false);
        check(
            closed < 200 && given(&list) == closed,
            format!("{closed} rows, then {} while closed", given(&list)),
        )?;
        // Another queue meanwhile.
        crate::player::get().shuffle_rest();
        page.set_visible(true);
        check(run_until(LONG, || given(&list) == 600), "it did not go on")?;
        frames(&list, 2);
        rows_match_the_queue(&page)
    })();
    window.destroy();
    result
}

/// Whether `row` is on screen as a whole. One scrolled off is not mapped, and
/// keeps the place it had.
fn shows(list: &gtk::ListView, row: &SongRow) -> bool {
    row.is_mapped()
        && row
            .compute_bounds(list)
            .is_some_and(|row| row.y() >= 0.0 && row.y() + row.height() <= list.height() as f32)
}

fn queue_shows(page: &QueuePage, place: usize) -> bool {
    queue_row(page, place).is_some_and(|row| shows(&page.imp().list, &row))
}

fn the_queue_opens_at_the_current_track() -> Outcome {
    let music = Music::start(&[]);
    let (window, page) = long_queue(&music, 1000, 500);
    let list = page.imp().list.get();
    let whole = || given(&list) == 1000;
    let result = [500, 990, 20, 999, 1, 500, 0]
        .into_iter()
        .try_for_each(|place| {
            let named = |failure: &str| format!("track {place}: {failure}");
            check(run_until(LONG, whole), named("it did not fill"))?;
            page.set_visible(false);
            // Another queue each time: the same one keeps the rows there are.
            play_playlist(&music, &format!("before {place}: "), 1000, place);
            let seen = given_by_frame(&list, 1000, || page.set_visible(true))?;
            // The first frame may come before the rows.
            let first = seen.iter().position(|rows| *rows > 0).unwrap_or(0);
            in_parts(&seen[first..]).map_err(|failure| named(&failure))?;
            frames(&list, 2);
            rows_match_the_queue(&page).map_err(|failure| named(&failure))?;
            check(queue_shows(&page, place), named("it is not on screen"))?;
            check(
                place == 0 || queue_shows(&page, place - 1),
                named("the track before it is not on screen"),
            )?;

            // On screen from the first frame, not only at the end.
            page.set_visible(false);
            page.set_visible(true);
            for frame in 1..=20 {
                frames(&list, 1);
                check(
                    frame == 1 || queue_shows(&page, place),
                    named(&format!("it is not on screen at frame {frame}")),
                )?;
                rows_match_the_queue(&page).map_err(|failure| named(&failure))?;
            }
            Ok(())
        });
    window.destroy();
    result
}

fn a_queue_opened_far_down_changes_while_it_fills() -> Outcome {
    let music = Music::start(&[]);
    let player = crate::player::get();
    let (window, page) = long_queue(&music, 600, 400);
    let list = page.imp().list.get();
    let whole = || given(&list) == player.queue().len();
    let song = |id: &str| subsonic::Song {
        id: id.into(),
        ..Default::default()
    };
    type Change<'a> = (&'a str, Box<dyn Fn() -> Outcome + 'a>);
    let changes: [Change; 8] = [
        (
            "dragging",
            Box::new(|| {
                let moved = player.queue()[403].id.clone();
                drop_on(&page, 403, 408)?;
                check(player.queue()[408].id == moved, "another track moved")
            }),
        ),
        (
            "removing above",
            Box::new(|| {
                player.remove(3);
                Ok(())
            }),
        ),
        (
            "a click",
            Box::new(|| {
                let place = 402;
                let id = player.queue()[place].id.clone();
                let row = queue_row(&page, place).ok_or("no row")?;
                let item = row.imp().item.borrow().as_ref().and_then(|i| i.upgrade());
                let position = item.ok_or("no item")?.position();
                list.emit_by_name::<()>("activate", &[&position]);
                check(player.position() == place, "it plays another track")?;
                check(player.queue()[place].id == id, "the queue changed")
            }),
        ),
        (
            "Add to Queue",
            Box::new(|| {
                player.enqueue(music.client(), song("last"));
                Ok(())
            }),
        ),
        (
            "Play Next",
            Box::new(|| {
                player.play_next(music.client(), song("next"));
                Ok(())
            }),
        ),
        (
            "shuffling",
            Box::new(|| {
                player.shuffle_rest();
                Ok(())
            }),
        ),
        (
            "the keyboard",
            Box::new(|| {
                window.set_focus_visible(true);
                list.child_focus(gtk::DirectionType::TabForward);
                check(whole(), "the rest did not come")
            }),
        ),
        (
            "clearing",
            Box::new(|| {
                player.clear_rest();
                Ok(())
            }),
        ),
    ];
    let result = changes.iter().try_for_each(|(name, change)| {
        let named = |failure: String| format!("{name}: {failure}");
        check(run_until(LONG, whole), named("it did not fill".into()))?;
        page.set_visible(false);
        // Another queue each time: the same one keeps the rows there are.
        play_playlist(&music, name, 600, 400);
        page.set_visible(true);
        gtk::prelude::GtkWindowExt::set_focus(&window, gtk::Widget::NONE);
        frames(&list, 3);
        check(!whole(), named("the list is whole".into()))?;
        change().map_err(named)?;
        frames(&list, 1);
        rows_match_the_queue(&page).map_err(named)?;
        check(run_until(LONG, whole), named("it did not go on".into()))?;
        frames(&list, 2);
        rows_match_the_queue(&page).map_err(named)?;
        check(
            queue_shows(&page, player.position()),
            named("the current track is not on screen".into()),
        )
    });
    window.destroy();
    result
}

fn the_queue_opens_again_with_the_rows_it_has() -> Outcome {
    let music = Music::start(&[]);
    let player = crate::player::get();
    let (window, page) = long_queue(&music, 1000, 500);
    let list = page.imp().list.get();
    let filled = run_until(LONG, || given(&list) == 1000);
    let result = check(filled, "it did not fill").and_then(|()| {
        let place = list.vadjustment().ok_or("the list does not scroll")?;
        // The same track, scrolled away from it, and other tracks near and far.
        for (track, by) in [
            (500, 0.0),
            (500, 300.0),
            (501, 0.0),
            (520, 0.0),
            (510, -300.0),
            (900, 0.0),
            (3, 0.0),
        ] {
            place.set_value(place.value() + by);
            frames(&list, 2);
            page.set_visible(false);
            player.play_index(track);
            page.set_visible(true);
            let named = |failure: &str| format!("track {track}, {by}: {failure}");
            check(given(&list) == 1000, named("its rows are made anew"))?;
            frames(&list, 2);
            rows_match_the_queue(&page).map_err(|failure| named(&failure))?;
            let before = queue_row(&page, track - 1).and_then(|row| row.compute_bounds(&list));
            let top = before.map(|row| row.y());
            check(
                top.is_some_and(|top| (0.0..20.0).contains(&top)),
                named(&format!("the track before it is at {top:?}")),
            )?;
        }
        Ok(())
    });
    window.destroy();
    result
}

fn the_queue_stays_where_it_was_scrolled() -> Outcome {
    let music = Music::start(&[]);
    let player = crate::player::get();
    let (window, page) = long_queue(&music, 1000, 500);
    let list = page.imp().list.get();
    let result = (|| {
        let place = list.vadjustment().ok_or("the list does not scroll")?;
        for (filling, by) in [(true, 700.0), (false, 700.0), (false, -9000.0)] {
            page.set_visible(false);
            player.play_index(500);
            page.set_visible(true);
            frames(&list, 3);
            let whole = || given(&list) == 1000;
            check(filling || run_until(LONG, whole), "it did not fill")?;
            place.set_value(place.value() + by);
            frames(&list, 2);
            let shown = |page: &QueuePage| -> Vec<usize> {
                (0..1000)
                    .filter(|place| queue_shows(page, *place))
                    .collect()
            };
            let before = shown(&page);
            check(!before.contains(&500), "it did not scroll")?;
            player.play_index(501);
            player.play_index(520);
            check(run_until(LONG, whole), "it did not go on")?;
            frames(&list, 3);
            let after = shown(&page);
            check(
                before == after,
                format!("filling {filling}: {before:?}, then {after:?}"),
            )?;
        }
        Ok(())
    })();
    window.destroy();
    result
}

fn a_song_moved_far_keeps_the_keyboard_focus() -> Outcome {
    let music = many_songs();
    let (window, page, list) = long_playlist(&music);
    let results = page.imp().results.get();
    let result = (|| {
        check(run_until(LONG, || given(&list) == 601), "it did not fill")?;
        let editing = results.imp().editing.borrow().clone();
        let editing = editing.ok_or("the playlist cannot be changed")?;
        window.set_focus_visible(true);
        let row_of = |id: &str| {
            let rows = results.imp().rows.borrow();
            rows.iter()
                .filter_map(|row| row.upgrade())
                .find(|row| row.song().is_some_and(|song| song.id == id))
        };
        // The keyboard in the row, on its button (the menu's Move Down), in
        // another row, and nowhere (dragged with the mouse alone).
        for (from, to, at) in [
            (3, 500, Some("row")),
            (500, 2, Some("button")),
            (2, 590, Some("another")),
            (590, 300, None),
        ] {
            let named = |failure: String| format!("{from} to {to}, {at:?}: {failure}");
            let id = songs_of(&page)[from].clone();
            let row = row_of(&id).ok_or_else(|| named("no row".into()))?;
            let near = songs_of(&page)[from + 1].clone();
            let had = match at {
                Some("row") => row.parent().is_some_and(|item| item.grab_focus()),
                Some("button") => button(&row, "More")?.grab_focus(),
                Some(_) => row_of(&near)
                    .and_then(|row| row.parent())
                    .is_some_and(|item| item.grab_focus()),
                None => {
                    gtk::prelude::GtkWindowExt::set_focus(&window, gtk::Widget::NONE);
                    focus(&window).is_none()
                }
            };
            check(had, named("the focus is elsewhere".into()))?;
            (editing.move_to)(from, to);
            frames(&list, 3);
            run_until(Duration::from_millis(200), || false);
            let focus = focus(&window);
            let row = row_of(&id).ok_or_else(|| named("no row after it".into()))?;
            check(
                focus.as_ref().is_some_and(|focus| {
                    row.is_ancestor(focus) || focus.is_ancestor(&row) || *focus == row
                }),
                named(format!("the focus is on {focus:?}")),
            )?;
            check(
                shows(&list, &row),
                named("the song is not on screen".into()),
            )?;
        }
        Ok(())
    })();
    window.destroy();
    result
}

/// The ids of the songs in the rows of a playlist, by their place, from 0.
fn playlist_rows(page: &PlaylistPage) -> Vec<(usize, String)> {
    page.imp()
        .results
        .imp()
        .rows
        .borrow()
        .iter()
        .filter_map(|row| row.upgrade())
        .filter_map(|row| {
            let item = row.imp().item.borrow().as_ref()?.upgrade()?;
            item.item()?;
            Some((item.position() as usize - 1, row.song()?.id))
        })
        .collect()
}

/// A page with a playlist of 600 songs, in a window, and its list.
fn long_playlist(music: &Music) -> (adw::Window, PlaylistPage, gtk::ListView) {
    let page = PlaylistPage::new("p", "Evening", Some(music.client()));
    let window = window(&page);
    let list = page.imp().results.imp().songs_list.get();
    (window, page, list)
}

fn many_songs() -> Music {
    let music = Music::start(&[]);
    let songs = (0..600).map(|n| format!("s{n}")).collect();
    music.set(|state| state.playlist = songs);
    music
}

fn a_long_playlist_changes_while_it_fills() -> Outcome {
    let music = many_songs();
    let (window, page, list) = long_playlist(&music);
    let result = (|| {
        // The heading, then the songs.
        let filling = || (1..200).contains(&given(&list));
        let seen = given_by_frame(&list, 601, || ())?;
        let first = seen.iter().position(|rows| *rows > 0).unwrap_or(0);
        in_parts(&seen[first..])?;

        let editing = page.imp().results.imp().editing.borrow().clone();
        let editing = editing.ok_or("the playlist cannot be changed")?;
        let refill = || -> Outcome {
            gtk::prelude::GtkWindowExt::set_focus(&window, gtk::Widget::NONE);
            if let Some(place) = list.vadjustment() {
                place.set_value(0.0);
            }
            let songs = page.imp().results.songs().ok_or("no songs")?;
            let client = Some(music.client());
            page.imp().results.show(&[], Vec::new(), client.clone());
            page.imp().results.show(&[], songs.to_vec(), client);
            check(run_until(LONG, filling), "the list is whole")
        };
        let agrees = |what: &str| -> Outcome {
            let songs = songs_of(&page);
            let wrong: Vec<_> = playlist_rows(&page)
                .into_iter()
                .filter(|(place, id)| songs.get(*place) != Some(id))
                .collect();
            check(wrong.is_empty(), format!("{what}: rows {wrong:?}"))
        };
        let whole = || given(&list) == songs_of(&page).len() + 1;

        refill()?;
        (editing.remove)(5);
        check(filling(), "Remove brought the rest at once")?;
        agrees("removed")?;
        undo_note(&page)?.emit_by_name::<()>("button-clicked", &[]);
        check(songs_of(&page)[5] == "s5", "Undo did not put it back")?;
        check(filling(), "Undo brought the rest at once")?;
        agrees("undone")?;
        check(run_until(LONG, whole), "it did not go on")?;
        agrees("undone, whole")?;

        // To a place that is still to come: the list goes there with it.
        refill()?;
        (editing.move_to)(3, 500);
        frames(&list, 3);
        agrees("moved")?;
        let there = playlist_rows(&page)
            .iter()
            .any(|(place, id)| *place == 500 && id == "s3");
        check(there, "the list did not go to the song moved")?;
        check(
            run_until(LONG, || {
                music.playlist().get(500).is_some_and(|id| id == "s3")
            }),
            "the server does not have the move",
        )
    })();
    window.destroy();
    result
}

fn a_playlist_closed_while_filling_is_gone() -> Outcome {
    let music = many_songs();
    let (window, page, list) = long_playlist(&music);
    let filling = run_until(LONG, || (1..200).contains(&given(&list)));
    drop(list);
    window.set_content(gtk::Widget::NONE);
    let closed = page.downgrade();
    drop(page);
    let gone = run_until(LONG, || closed.upgrade().is_none());
    window.destroy();
    check(filling, "the list came whole")?;
    check(gone, "the closed page stays alive")
}

/// Some picture, for what shows a cover or an artist.
fn picture() -> gdk::Texture {
    let pixels = glib::Bytes::from_static(&[255; 4]);
    gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::B8g8r8a8Premultiplied, &pixels, 4).upcast()
}

fn search_uses_its_album_cards_again() -> Outcome {
    let music = Music::start(&[]);
    let page = SearchPage::new();
    let window = window(&page);
    let found = |ids: &[&str], client: subsonic::Client| {
        let albums: Vec<_> = ids
            .iter()
            .map(|id| {
                Arc::new(subsonic::Album {
                    id: id.to_string(),
                    name: format!("Album {id}"),
                    cover_art: Some(format!("cover {id}")),
                    ..Default::default()
                })
            })
            .collect();
        page.show(&[], &albums, Vec::new(), Some(client));
    };
    let cards = || -> Vec<AlbumCard> {
        all(&page, &|widget| widget.is::<AlbumCard>())
            .into_iter()
            .filter_map(|card| card.downcast().ok())
            .collect()
    };
    let titles = || cards().iter().map(title).collect::<Vec<_>>();
    let covered = || -> Vec<bool> {
        let covers = cards().into_iter();
        covers
            .map(|card| card.imp().cover.paintable().is_some())
            .collect()
    };
    let result = (|| {
        found(&["a", "b", "c"], music.client());
        let before = cards();
        check(before.len() == 3, format!("the cards: {:?}", titles()))?;
        // The server has no covers: they are put there once it has said so.
        run_until(Duration::from_millis(300), || false);
        for card in &before {
            crate::covers::show(&card.imp().cover, Some(&picture()));
        }
        frames(&page, 2);
        let cell = before[1].parent().ok_or("no cell")?;
        check(cell.grab_focus(), "the cell takes no focus")?;

        found(&["a", "x"], music.client());
        check(
            cards() == before[..2] && titles() == ["Album a", "Album x"],
            format!("the cards after a letter: {:?}", titles()),
        )?;
        check(
            covered() == [true, false],
            format!("the covers after a letter: {:?}", covered()),
        )?;
        check(
            focus(&window) == Some(cell),
            format!("the focus is on {:?}", focus(&window)),
        )?;
        // The answer for the cover before comes only now.
        run_until(Duration::from_millis(300), || false);
        check(covered() == [true, false], "an old cover came late")?;

        found(&["a", "x", "y"], music.client());
        check(
            titles() == ["Album a", "Album x", "Album y"],
            format!("the cards after another letter: {:?}", titles()),
        )?;
        // Another account: its covers may go by the same ids.
        let other = subsonic::Client::new(&music.url, "other", "password");
        found(&["a"], other);
        check(covered() == [false], "a cover of the account before")
    })();
    window.destroy();
    result
}

fn search_uses_its_artist_cards_again() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    let albums: Vec<_> = ["Ann", "Bob", "Cid"]
        .iter()
        .map(|name| {
            Arc::new(subsonic::Album {
                id: format!("al {name}"),
                name: format!("Album of {name}"),
                artist: Some(name.to_string()),
                artist_id: Some(format!("ar {name}")),
                ..Default::default()
            })
        })
        .collect();
    main.imp().artists.replace(Default::default());
    main.show_albums(albums);
    let artists: Vec<glib::BoxedAnyObject> = main
        .imp()
        .artist_items
        .get()
        .ok_or("no artists")?
        .iter()
        .flatten()
        .collect();
    let page = SearchPage::new();
    main.imp().views.set_visible_child_name("library");
    main.imp().library_nav.push(&page);
    let found = |artists: &[glib::BoxedAnyObject]| {
        page.show(artists, &[], Vec::new(), Some(music.client()));
    };
    let cards = || -> Vec<ArtistCard> {
        all(&page.imp().artists_row.get(), &|widget| {
            widget.is::<ArtistCard>()
        })
        .into_iter()
        .filter_map(|card| card.downcast().ok())
        .collect()
    };
    let names = || -> Vec<String> {
        let cards = cards().into_iter();
        cards.map(|card| card.imp().name.label().into()).collect()
    };
    let result = (|| {
        check(artists.len() == 3, format!("{} artists", artists.len()))?;
        found(&artists);
        let before = cards();
        check(names() == ["Ann", "Bob", "Cid"], format!("{:?}", names()))?;
        for card in &before {
            card.imp().avatar.set_picture(Some(&picture()));
        }
        found(&[artists[0].clone(), artists[2].clone()]);
        check(
            cards() == before[..2] && names() == ["Ann", "Cid"],
            format!("the cards after a letter: {:?}", names()),
        )?;
        let pictured = |card: &ArtistCard| card.imp().avatar.imp().picture.borrow().is_some();
        check(
            pictured(&before[0]) && !pictured(&before[1]),
            "the picture of the artist before",
        )?;
        let button = before[1].parent().and_downcast::<gtk::Button>();
        button.ok_or("no button")?.emit_clicked();
        let opened = || {
            let page = main.imp().library_nav.visible_page();
            page.and_downcast::<ArtistPage>()
                .map(|page| page.artist_id())
        };
        check(
            run_until(LONG, || opened().as_deref() == Some("ar Cid")),
            format!("it opened {:?}", opened()),
        )
    })();
    window.destroy();
    result
}

fn an_open_playlist_shows_a_song_added_elsewhere() -> Outcome {
    let music = Music::start(&["s1", "s2"]);
    let (window, main) = main_view(&music);
    let page = open_playlist(&main, &music)?;
    let loaded = run_until(LONG, || songs_of(&page) == ["s1", "s2"]);
    check(loaded, "the page did not load")?;
    music.set(|state| state.playlist.push("s3".into()));
    main.playlist_changed("p", &music.client());
    let shown = run_until(LONG, || songs_of(&page) == ["s1", "s2", "s3"]);
    window.destroy();
    check(shown, format!("the page shows {:?}", songs_of(&page)))
}

fn a_playlist_closed_at_once_sends_every_change() -> Outcome {
    let music = Music::start(&["s1", "s2", "s3", "s4"]);
    let page = PlaylistPage::new("p", "Evening", Some(music.client()));
    let window = window(&page);
    let loaded = run_until(LONG, || {
        page.imp().results.songs().is_some_and(|s| s.len() == 4)
    });
    check(loaded, "the page did not load")?;
    music.set(|state| state.delay = Duration::from_millis(50));
    let editing = page.imp().results.imp().editing.borrow().clone();
    let editing = editing.ok_or("the playlist cannot be changed")?;
    for _ in 0..3 {
        (editing.remove)(0);
    }
    drop(editing);
    window.set_content(gtk::Widget::NONE);
    let closed = page.downgrade();
    drop(page);
    let sent = run_until(LONG, || music.playlist() == ["s4"]);
    check(sent, format!("the server has {:?}", music.playlist()))?;
    let gone = run_until(LONG, || closed.upgrade().is_none());
    window.destroy();
    check(gone, "the closed page stays alive")
}

fn pages_that_failed_load_once_the_server_is_back() -> Outcome {
    let music = Music::start(&["s1"]);
    let (window, main) = main_view(&music);
    let synced = run_until(LONG, || !main.is_syncing());
    check(synced, "the library did not sync")?;
    music.set(|state| state.down = |_| true);
    let playlist = open_playlist(&main, &music)?;
    let failed = run_until(LONG, || playlist.imp().error_status.is_visible());
    check(failed, "the playlist shows no error")?;
    main.open_artist_from(&main, "ar", "Artist", Some(music.client()));
    let artist = main
        .imp()
        .library_nav
        .visible_page()
        .and_downcast::<crate::artist_page::ArtistPage>()
        .ok_or("no artist page")?;
    let failed = run_until(LONG, || artist.imp().error_status.is_visible());
    check(failed, "the artist shows no error")?;

    music.set(|state| state.down = |_| false);
    connect(&main, &music);
    let imp = playlist.imp();
    let back = run_until(LONG, || {
        !imp.error_status.is_visible() && imp.results.is_visible() && imp.play_button.is_sensitive()
    });
    check(
        back && songs_of(&playlist) == ["s1"],
        "the playlist stays on its error",
    )?;
    let imp = artist.imp();
    let back = run_until(LONG, || {
        !imp.error_status.is_visible()
            && imp.albums.is_visible()
            && imp.albums.first_child().is_some()
    });
    window.destroy();
    check(back, "the artist stays on its error")
}

fn sync_pressed_twice_offline_makes_one_attempt() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    let attempts = Rc::new(Cell::new(0));
    let (view, made) = (main.downgrade(), attempts.clone());
    main.set_reconnect(move |_| {
        made.set(made.get() + 1);
        if let Some(view) = view.upgrade() {
            view.show_connecting();
        }
    });
    main.show_offline_message("gone");
    let session = main.session();
    main.sync_now();
    main.sync_now();
    let waits = !main.is_syncing() && main.session() == session;
    window.destroy();
    check(attempts.get() == 1, format!("{} attempts", attempts.get()))?;
    check(waits, "a sync has made the attempt's answer stale")
}

fn an_artist_opens_from_the_library_once_the_connection_is_lost() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    music.set(|state| state.down = |_| true);
    main.show_offline_message("gone");
    main.open_artist_from(&main, "ar", "Artist", main.client());
    let page = || {
        let page = main.imp().library_nav.visible_page();
        page.and_downcast::<ArtistPage>()
    };
    let shown = run_until(LONG, || {
        page().is_some_and(|page| page.imp().albums.first_child().is_some())
    });
    check(shown, "the artist's albums are not there")?;

    music.set(|state| state.down = |_| false);
    connect(&main, &music);
    let page = page().ok_or("no artist page")?;
    let back = run_until(LONG, || page.imp().about_text.text().starts_with("Many"));
    window.destroy();
    check(back, "nothing more comes once the server is back")
}

/// Presses `button` from the keyboard; the focus once it can be pressed again.
fn focus_after_a_press(window: &adw::Window, button: &gtk::Button) -> Option<gtk::Widget> {
    button.grab_focus();
    window.set_focus_visible(true);
    let waited = Rc::new(Cell::new(false));
    let seen = waited.clone();
    button.connect_sensitive_notify(move |button| {
        if !button.is_sensitive() {
            seen.set(true);
        }
    });
    button.emit_clicked();
    run_until(LONG, || waited.get() && button.is_sensitive());
    run_until(Duration::from_millis(200), || false);
    gtk::prelude::GtkWindowExt::focus(window)
}

fn a_star_keeps_the_keyboard_focus() -> Outcome {
    let music = Music::start(&[]);
    let star = crate::favorites::star_button(
        false,
        Some(music.client()),
        crate::favorites::Favorite::Song("s1".into()),
    );
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    content.append(&gtk::Button::with_label("First"));
    content.append(&star);
    let window = window(&content);
    let focus = focus_after_a_press(&window, star.upcast_ref());
    window.destroy();
    check(
        focus.as_ref() == Some(star.upcast_ref()),
        format!("the focus is on {focus:?}"),
    )
}

/// Every widget under `root` that `matches`.
fn all(root: &impl IsA<gtk::Widget>, matches: &dyn Fn(&gtk::Widget) -> bool) -> Vec<gtk::Widget> {
    let mut found = Vec::new();
    let mut child = root.first_child();
    while let Some(widget) = child {
        found.extend(all(&widget, matches));
        child = widget.next_sibling();
        if matches(&widget) {
            found.push(widget);
        }
    }
    found
}

/// The first button under `root` with the tooltip `tooltip`.
fn button(root: &impl IsA<gtk::Widget>, tooltip: &str) -> Result<gtk::Button, String> {
    all(root, &|widget| {
        widget.is::<gtk::Button>() && widget.tooltip_text().as_deref() == Some(tooltip)
    })
    .into_iter()
    .next()
    .and_downcast()
    .ok_or_else(|| format!("no button {tooltip}"))
}

/// main_view() once its library is there.
fn synced_view(music: &Music) -> Result<(adw::Window, MainView), String> {
    let (window, main) = main_view(music);
    let synced = run_until(LONG, || {
        !main.is_syncing()
            && crate::library::load_album_songs(&music.client().server_key(), "al2")
                .is_ok_and(|songs| songs.len() == 2)
    });
    check(synced, "the library did not sync")?;
    Ok((window, main))
}

fn album() -> subsonic::Album {
    subsonic::Album {
        id: "al".into(),
        name: "Album al".into(),
        ..Default::default()
    }
}

fn show_more_works_on_a_page_that_loaded_again() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| state.down = |endpoint| endpoint == "getArtist");
    let page = crate::artist_page::ArtistPage::new(
        "ar",
        "Artist",
        Some(music.client()),
        Default::default(),
    );
    let window = window(&page);
    let imp = page.imp();
    let failed = run_until(LONG, || {
        imp.error_status.is_visible() && imp.about_text.text().starts_with("Many")
    });
    check(failed, "the artist shows no error")?;
    music.set(|state| state.down = |_| false);
    page.set_client(music.client());
    let back = run_until(LONG, || !imp.error_status.is_visible());
    check(back, "the artist did not load again")?;
    run_until(Duration::from_millis(500), || false);
    check(imp.about_more.is_visible(), "no Show More")?;
    imp.about_more.emit_clicked();
    let whole = imp.about_text.ellipsize() == gtk::pango::EllipsizeMode::None;
    window.destroy();
    check(whole, "a click on Show More shows no more")
}

fn a_double_click_opens_one_album_page() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    main.open_album_from(&main, album());
    main.open_album_from(&main, album());
    run_until(Duration::from_secs(1), || false);
    let pages = main.imp().library_nav.navigation_stack().n_items();
    window.destroy();
    check(pages == 2, format!("{} album pages", pages - 1))
}

/// Where the keyboard is after `button` was pressed with it.
fn focus_stays(window: &adw::Window, button: &gtk::Button) -> Outcome {
    let focus = focus_after_a_press(window, button);
    check(
        focus.as_ref() == Some(button.upcast_ref()),
        format!("the focus is on {focus:?}"),
    )
}

fn radio_keeps_the_keyboard_focus() -> Outcome {
    let music = Music::start(&[]);
    let page = crate::album_page::AlbumPage::new(&album(), Some(music.client()), Vec::new());
    let nav = adw::NavigationView::new();
    nav.push(&page);
    let window = window(&nav);
    let loaded = run_until(LONG, || page.imp().queue.borrow().is_some());
    check(loaded, "the album did not load")?;
    let focus = focus_stays(&window, &button(&page, "Play Similar Songs")?);
    window.destroy();
    focus
}

fn the_tuner_keeps_the_keyboard_focus() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    main.imp().views.set_visible_child_name("start");
    let tuner = main.imp().start_page.imp().tuner.get();
    let ready = run_until(LONG, || {
        tuner.is_mapped() && tuner.imp().play_button.is_sensitive()
    });
    check(ready, "the tuner is not ready")?;
    let focus = focus_stays(&window, &tuner.imp().play_button);
    window.destroy();
    focus
}

fn clearing_the_covers_keeps_the_keyboard_focus() -> Outcome {
    let main = MainView::new();
    let window = window(&main);
    let dialog = crate::preferences::Preferences::new(&main);
    dialog.present(Some(&main));
    let clear = dialog.imp().clear_covers.get();
    let ready = run_until(LONG, || clear.is_mapped());
    check(ready, "Preferences did not open")?;
    let focus = focus_stays(&window, clear.upcast_ref());
    dialog.force_close();
    window.destroy();
    focus
}

fn the_login_page_takes_the_music_away() -> Outcome {
    let music = Music::start(&[]);
    let nav = adw::NavigationView::new();
    let main = MainView::new();
    let login = crate::login_page::LoginPage::new(&nav, &crate::settings(), &main);
    nav.push(&main);
    let window = window(&nav);
    connect(&main, &music);
    let account = music.client().server_key();
    let songs = || crate::library::load_album_songs(&account, "al").unwrap_or_default();
    check(run_until(LONG, || songs().len() == 2), "no library")?;
    let player = crate::player::get();
    player.play(
        music.client(),
        songs().into(),
        1,
        crate::player::QueueOf::Songs,
    );
    let playing = run_until(LONG, || player.position_secs().is_some_and(|at| at > 0.2));
    check(playing, "nothing plays")?;

    // The saved password does not open the account any more; here no password
    // can be read at all.
    let (url, user) = (music.url.clone(), "user".to_string());
    crate::auto_connect(&nav, &login, &main, url, user, true);
    let asked = run_until(LONG, || {
        nav.visible_page().as_ref() == Some(login.upcast_ref())
    });
    check(asked, "no login page")?;
    let left = (player.current().is_none(), player.client().is_none());

    connect(&main, &music);
    let back = run_until(LONG, || {
        player.current().is_some_and(|song| song.id == "s2")
    });
    player.reset();
    window.destroy();
    check(
        left == (true, true),
        format!("the queue and the login gone: {left:?}"),
    )?;
    check(back, "the queue does not come back")
}

fn the_new_password_waits_out_the_refusals_of_the_old_one() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| state.instead = Some(REFUSED));
    let nav = adw::NavigationView::new();
    let main = MainView::new();
    let page = crate::login_page::LoginPage::new(&nav, &crate::settings(), &main);
    nav.push(&page);
    let window = window(&nav);
    let imp = page.imp();
    imp.password_row.set_text("old");
    page.ask_again(&subsonic::Error::WrongCredentials);
    check(imp.password_row.text().is_empty(), "the refused one stays")?;
    // Nearly over, for the test.
    let refused = std::time::Instant::now().checked_sub(Duration::from_secs(18));
    imp.refused.set(refused);
    imp.unencrypted.replace(Some(music.url.clone()));
    imp.url_row.set_text(&music.url);
    imp.user_row.set_text("user");
    imp.password_row.set_text("new");
    imp.connect_button.emit_clicked();
    run_until(Duration::from_secs(1), || false);
    let waits = !imp.connect_button.is_sensitive() && !imp.error_label.is_visible();
    music.set(|state| state.instead = None);
    let connected = run_until(LONG, || {
        nav.visible_page().as_ref() == Some(main.upcast_ref())
    });
    for key in ["server-url", "username"] {
        crate::settings().reset(key);
    }
    window.destroy();
    check(waits, "the new password is wrong at once")?;
    check(connected, "the new password does not connect")
}

fn a_server_without_passwords_gets_an_api_key() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| state.key = Some("the-key"));
    let sent = |what: &str| {
        let state = music.state.lock().expect("the server's state");
        let requests = state.requests.iter().filter(|r| r.contains(what));
        requests.cloned().collect::<Vec<_>>()
    };
    let nav = adw::NavigationView::new();
    let main = MainView::new();
    let page = crate::login_page::LoginPage::new(&nav, &crate::settings(), &main);
    nav.push(&page);
    let window = window(&nav);
    let imp = page.imp();
    let ready = || run_until(LONG, || imp.connect_button.is_sensitive());
    imp.url_row.set_text(&music.url);
    imp.user_row.set_text("user");
    imp.password_row.set_text("sesame");
    imp.connect_button.emit_clicked();
    answer_dialog(&window, "connect")?;
    check(ready() && imp.key_hint.is_visible(), "no API key asked for")?;
    check(
        imp.password_row.text().is_empty(),
        "the password stays as the key",
    )?;
    let focus = gtk::prelude::GtkWindowExt::focus(&window);
    let typing = focus.is_some_and(|focus| focus.is_ancestor(&*imp.password_row));
    check(typing, "the key cannot be typed at once")?;
    let logins = (sent("&t=").len(), sent("apiKey=").len(), sent("sesame"));
    check(
        logins == (1, 0, vec![]),
        format!("sent after the password: {logins:?}"),
    )?;

    // The address is still http: what a key means there is said, and No is no.
    imp.password_row.set_text("another-key");
    imp.connect_button.emit_clicked();
    let question = answer_dialog(&window, "cancel")?;
    check(question.contains("API key"), question)?;
    check(ready() && sent("apiKey=").is_empty(), "sent after a no")?;
    imp.connect_button.emit_clicked();
    answer_dialog(&window, "connect")?;
    let wrong = ready() && imp.error_label.label() == "Wrong API key.";
    check(wrong, format!("a wrong key: {}", imp.error_label.label()))?;
    check(imp.password_row.text().is_empty(), "the wrong key stays")?;
    imp.password_row.set_text("another-key");
    imp.connect_button.emit_clicked();
    let asked_again = !ready() || window.visible_dialog().is_some();
    check(!asked_again, "the same server asked about twice")?;

    // Another address: the field is for a password again, and empty.
    imp.password_row.set_text("the-key");
    imp.url_row.set_text("https://music.example.com");
    let back = !imp.key_hint.is_visible() && imp.user_row.is_visible();
    check(back, "still a key for another server")?;
    check(imp.password_row.text().is_empty(), "the key stays")?;

    page.ask_again(&subsonic::Error::NeedsApiKey);
    imp.url_row.set_text(&music.url);
    page.ask_again(&subsonic::Error::NeedsApiKey);
    imp.password_row.set_text("the-key");
    imp.connect_button.emit_clicked();
    answer_dialog(&window, "connect")?;
    let connected = run_until(LONG, || {
        nav.visible_page().as_ref() == Some(main.upcast_ref())
    });
    let user = crate::settings().string("username");
    for key in ["server-url", "username"] {
        crate::settings().reset(key);
    }
    window.destroy();
    check(connected, "the key does not connect")?;
    check(user == "anna", format!("the account of {user}"))?;
    let mixed = sent("apiKey=").into_iter().find(|r| r.contains("u="));
    check(mixed.is_none(), format!("a name beside a key: {mixed:?}"))?;
    check(sent("&t=").len() == 1, "a token was sent again")
}

/// With the keyboard alone: Enter as soon as the question is there, Escape,
/// and closing it all mean Don't Connect, and leave what was typed.
fn a_key_goes_out_only_after_connect_anyway() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| state.key = Some("the-key"));
    let nav = adw::NavigationView::new();
    let main = MainView::new();
    let page = crate::login_page::LoginPage::new(&nav, &crate::settings(), &main);
    nav.push(&page);
    let window = window(&nav);
    let imp = page.imp();
    imp.url_row.set_text(&music.url);
    page.ask_again(&subsonic::Error::NeedsApiKey);
    imp.password_row.set_text("the-key");
    let keys = || {
        let state = music.state.lock().expect("the server's state");
        state.requests.iter().any(|r| r.contains("apiKey="))
    };
    let question = || {
        imp.password_row.grab_focus();
        press(gdk::Key::Return);
        run_until(LONG, || window.visible_dialog().is_some());
        window.visible_dialog().ok_or("no question")
    };
    let focused = || {
        let button = focus(&window)?.downcast::<gtk::Button>().ok()?;
        button.label().map(String::from)
    };
    for way in ["Enter", "Escape", "closing"] {
        let question = question()?;
        let first = focused();
        match way {
            "Enter" => press(gdk::Key::Return),
            "Escape" => press(gdk::Key::Escape),
            _ => _ = question.close(),
        }
        let gone = run_until(LONG, || {
            window.visible_dialog().is_none() && imp.connect_button.is_sensitive()
        });
        check(gone, format!("{way}: the question stays"))?;
        check(!keys(), format!("{way} sends the key"))?;
        check(
            first.as_deref() == Some("Don’t Connect"),
            format!("{way}: the keyboard begins on {first:?}"),
        )?;
        let typed = (imp.url_row.text(), imp.password_row.text());
        check(
            typed == (music.url.as_str().into(), "the-key".into()) && imp.key_hint.is_visible(),
            format!("{way}: left on the page: {typed:?}"),
        )?;
    }

    question()?;
    for _ in 0..3 {
        if focused().as_deref() != Some("Connect Anyway") {
            press(gdk::Key::Tab);
        }
    }
    press(gdk::Key::Return);
    let connected = run_until(LONG, || {
        nav.visible_page().as_ref() == Some(main.upcast_ref())
    });
    for key in ["server-url", "username"] {
        crate::settings().reset(key);
    }
    window.destroy();
    check(connected && keys(), "Connect Anyway does not connect")
}

fn a_key_stays_where_the_server_sends_to_another_one() -> Outcome {
    use crate::playbin_tests::tls::Server;
    let (server, other) = (Server::http(), Server::http());
    other.take_no_tokens(true);
    server.redirect_to(&other.url("http"));
    let nav = adw::NavigationView::new();
    let page = crate::login_page::LoginPage::new(&nav, &crate::settings(), &MainView::new());
    nav.push(&page);
    let window = window(&nav);
    let imp = page.imp();
    imp.url_row.set_text(&server.url("http"));
    page.ask_again(&subsonic::Error::NeedsApiKey);
    imp.password_row.set_text("the-key");
    imp.connect_button.emit_clicked();
    answer_dialog(&window, "connect")?;
    run_until(LONG, || imp.connect_button.is_sensitive());
    let said = imp.address_error.label();
    let said = (
        imp.address_error.is_visible(),
        said.contains(&other.url("http")),
    );
    let kept = imp.password_row.text();
    // An address has no place to break at.
    let long = "https://music.the-long-name-of-a-server-at-home.example.com:4533/music".into();
    page.show_address_error(Some(&subsonic::Error::LedElsewhere(long)));
    let (width, ..) = page.measure(gtk::Orientation::Horizontal, -1);
    window.destroy();
    check(!other.got_a_login(), "the key went to the other server")?;
    check(
        said == (true, true),
        format!("said, with the address: {said:?}"),
    )?;
    check(kept == "the-key", "the key left the page")?;
    check(width <= 360, format!("a long address needs {width} px"))
}

/// Here the keyring cannot be read, nor anything removed from it.
fn an_account_with_an_api_key_is_not_told_of_a_password() -> Outcome {
    let music = Music::start(&[]);
    crate::login_page::remember_kind(&subsonic::Login::ApiKey("the-key".into()));
    let nav = adw::NavigationView::new();
    let main = MainView::new();
    let login = crate::login_page::LoginPage::new(&nav, &crate::settings(), &main);
    let imp = login.imp();
    let asked = (imp.key_hint.is_visible(), imp.password_row.title());
    nav.push(&main);
    let window = window(&nav);
    let said = |text: &str| {
        run_until(LONG, || imp.error_label.label() == text);
        check(imp.error_label.label() == text, imp.error_label.label())
    };

    let dialog = crate::preferences::Preferences::new(&main);
    dialog.present(Some(&main));
    dialog.imp().logout_side.emit_clicked();
    let question = answer_dialog(&window, "cancel")?;
    dialog.force_close();

    crate::auto_connect(&nav, &login, &main, music.url.clone(), "user".into(), true);
    let unread = said("Could not read the API key from the keyring");

    let app = adw::Application::builder().build();
    crate::add_logout(&app, &nav, &login, &main);
    // Not through the application: it is not running.
    let logout = app.lookup_action("logout").ok_or("no such action")?;
    logout.activate(None);
    let unremoved = said("Could not remove the API key from the keyring");
    let forgotten = !crate::login_page::is_by_key() && !imp.key_hint.is_visible();
    window.destroy();
    check(
        asked == (true, "API Key".into()),
        format!("asks for {asked:?}"),
    )?;
    unread?;
    check(
        question.contains("saved API key") && !question.contains("password"),
        question,
    )?;
    unremoved?;
    check(forgotten, "the next account begins with a key")
}

/// A server that stops taking passwords, and one that takes the saved key no more.
fn a_refused_login_says_which_one() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    let player = crate::player::get();
    let songs = crate::library::load_album_songs(&music.client().server_key(), "al");
    let songs: Rc<[subsonic::Song]> = songs.map_err(|e| e.to_string())?.into();
    music.set(|state| state.key = Some("new-key"));
    let attempts = Rc::new(Cell::new(0));
    let made = attempts.clone();
    main.set_reconnect(move |_| made.set(made.get() + 1));
    let fails = |client: subsonic::Client| {
        attempts.set(0);
        let queue = crate::player::QueueOf::Songs;
        player.play(client, songs.clone(), 1, queue);
        run_until(LONG, || player.failure().is_some() && !player.is_checking());
        main.server_lost();
        run_until(LONG, || !main.imp().checking.get());
        (player.failure().unwrap_or_default(), attempts.get())
    };
    let password = fails(music.client());
    let old_key = subsonic::Login::ApiKey("old-key".into());
    let key = fails(subsonic::Client::new(&music.url, "anna", old_key));
    player.reset();
    window.destroy();
    check(
        password == ("The saved password no longer works".into(), 1),
        format!("the password: {password:?}"),
    )?;
    check(
        key.0 == "The saved API key no longer works",
        format!("the key: {key:?}"),
    )?;
    let state = music.state.lock().expect("the server's state");
    let mut mixed = state.requests.iter().filter(|request| {
        request.contains("apiKey=") && request.contains("u=") || request.contains("password")
    });
    let mixed = mixed.next().cloned();
    check(mixed.is_none(), format!("sent: {mixed:?}"))
}

fn a_refused_login_stops_the_downloads() -> Outcome {
    let music = Music::start(&["s1", "s2", "t1", "t2"]);
    let (window, main) = synced_view(&music)?;
    let attempts = Rc::new(Cell::new(0));
    let made = attempts.clone();
    main.set_reconnect(move |_| made.set(made.get() + 1));
    let weak = main.downgrade();
    crate::reconnect::set_lost_handler(move || {
        if let Some(main) = weak.upgrade() {
            main.server_lost();
        }
    });
    let page = PlaylistPage::new("p", "Evening", Some(music.client()));
    window.set_content(Some(&page));
    let loaded = run_until(LONG, || songs_of(&page).len() == 4);
    check(loaded, "no playlist")?;
    music.set(|state| state.instead = Some(REFUSED));
    button(&page, "Download")?.emit_clicked();
    run_until(LONG, || attempts.get() > 0);
    run_until(Duration::from_millis(500), || false);
    let state = music.state.lock().expect("the server's state");
    let asked = state.requests.iter().filter(|r| r.contains("/stream"));
    let asked = asked.count();
    drop(state);
    crate::reconnect::set_lost_handler(|| {});
    crate::downloads::log_out();
    window.destroy();
    check(
        (asked, attempts.get()) == (1, 1),
        format!("songs asked for: {asked}, new logins: {}", attempts.get()),
    )
}

fn a_failed_login_gives_the_keyboard_focus_back() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| state.down = |_| true);
    let nav = adw::NavigationView::new();
    let main = MainView::new();
    let page = crate::login_page::LoginPage::new(&nav, &crate::settings(), &main);
    nav.push(&page);
    let window = window(&nav);
    let imp = page.imp();
    imp.url_row.set_text(&music.url);
    imp.user_row.set_text("user");
    imp.password_row.set_text("password");
    // Enter in the password field, as after typing it.
    imp.password_row.grab_focus();
    let field = gtk::prelude::GtkWindowExt::focus(&window).ok_or("no focus in the field")?;
    imp.password_row.emit_by_name::<()>("entry-activated", &[]);
    check(!imp.connect_button.is_sensitive(), "nothing was sent")?;
    let failed = run_until(LONG, || imp.connect_button.is_sensitive());
    check(failed, "the login did not end")?;
    run_until(Duration::from_millis(300), || false);
    let focus = gtk::prelude::GtkWindowExt::focus(&window);
    window.destroy();
    check(
        focus.as_ref() == Some(&field),
        format!("the focus is on {focus:?}"),
    )
}

fn removing_a_song_keeps_the_keyboard_in_the_list() -> Outcome {
    let music = Music::start(&["s1", "s2", "s3", "s4"]);
    let page = PlaylistPage::new("p", "Evening", Some(music.client()));
    let window = window(&page);
    let results = page.imp().results.get();
    let loaded = run_until(LONG, || results.songs().is_some_and(|s| s.len() == 4));
    check(loaded, "the page did not load")?;
    run_until(Duration::from_millis(200), || false);
    window.set_focus_visible(true);
    let row = results
        .imp()
        .rows
        .borrow()
        .iter()
        .filter_map(|row| row.upgrade())
        .find(|row| row.song().is_some_and(|song| song.id == "s2"))
        .ok_or("no row of s2")?;
    let more = button(&row, "More")?;
    more.grab_focus();
    more.emit_clicked();
    run_until(Duration::from_millis(300), || false);
    more.activate_action("playlist.remove", None)
        .map_err(|_| "no Remove from Playlist")?;
    all(&window, &|widget| {
        widget.is::<gtk::Popover>() && widget.is_mapped()
    })
    .iter()
    .filter_map(|widget| widget.downcast_ref::<gtk::Popover>())
    .for_each(|popover| popover.popdown());
    run_until(Duration::from_secs(1), || false);
    let focus = gtk::prelude::GtkWindowExt::focus(&window);
    let in_list = focus
        .as_ref()
        .is_some_and(|focus| focus.is_ancestor(&results.imp().songs_list.get()));
    window.destroy();
    check(in_list, format!("the focus is on {focus:?}"))
}

fn continue_listening_keeps_the_keyboard_focus() -> Outcome {
    let music = Music::start(&[]);
    let played = |first: [&str; 2], second: [&str; 2]| {
        let history: Vec<(String, String, u32)> = [first, second]
            .iter()
            .map(|[album, song]| (album.to_string(), song.to_string(), 5))
            .collect();
        let _ = crate::settings().set_value("played-albums", &history.to_variant());
    };
    played(["al", "s1"], ["al2", "t1"]);
    let (window, main) = synced_view(&music)?;
    main.imp().views.set_visible_child_name("start");
    let page = main.imp().start_page.get();
    page.update(
        &main.imp().current.borrow(),
        &music.client().server_key(),
        Some(music.client()),
    );
    let tiles = || -> Vec<String> {
        let tiles = page.imp().tiles.borrow();
        tiles.iter().map(|(id, _)| id.clone()).collect()
    };
    check(run_until(LONG, || tiles() == ["al", "al2"]), "no tiles")?;
    run_until(Duration::from_millis(300), || false);
    let play = page.imp().tiles.borrow()[1].1.imp().play_button.get();
    window.set_focus_visible(true);
    check(play.grab_focus(), "the tile takes no focus")?;
    // The second album is played: it comes first.
    played(["al2", "t1"], ["al", "s1"]);
    page.update(
        &main.imp().current.borrow(),
        &music.client().server_key(),
        Some(music.client()),
    );
    check(
        run_until(LONG, || tiles() == ["al2", "al"]),
        "the same tiles",
    )?;
    let focus = gtk::prelude::GtkWindowExt::focus(&window);
    let play = page.imp().tiles.borrow()[0].1.imp().play_button.get();
    window.destroy();
    check(
        focus.as_ref() == Some(play.upcast_ref()),
        format!("the focus is on {focus:?}"),
    )
}

fn favorites_keep_their_place() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    let server = music.client().server_key();
    let songs: Vec<subsonic::Song> = (0..100)
        .map(|n| subsonic::Song {
            id: format!("f{n}"),
            title: format!("Song {n}"),
            starred: Some(format!(
                "2026-01-01T00:{:02}:{:02}Z",
                (99 - n) / 60,
                (99 - n) % 60
            )),
            ..Default::default()
        })
        .collect();
    crate::library::save_songs(&server, &songs).map_err(|e| e.to_string())?;
    main.imp().views.set_visible_child_name("favorites");
    main.refresh_favorites();
    let results = main.imp().favorites.get();
    let count = || results.songs().map_or(0, |songs| songs.len());
    check(run_until(LONG, || count() == 100), "no favorites")?;
    let list = results.imp().songs_list.get();
    let place = list.vadjustment().ok_or("the list does not scroll")?;
    run_until(Duration::from_millis(300), || false);
    place.set_value(2000.0);
    run_until(Duration::from_millis(300), || false);
    let shown = || -> Vec<(i32, String)> {
        let mut shown: Vec<(i32, String)> = results
            .imp()
            .rows
            .borrow()
            .iter()
            .filter_map(|row| row.upgrade())
            .filter(|row| row.is_mapped())
            .filter_map(|row| {
                let top = row.compute_bounds(&results)?.y() as i32;
                (0..results.height())
                    .contains(&top)
                    .then(|| Some((top, row.song()?.id.clone())))?
            })
            .collect();
        shown.sort();
        shown
    };
    let before = shown();
    let (_, gone) = before.get(5).ok_or("too few rows on screen")?.clone();
    crate::library::set_starred(&server, false, &gone, false).map_err(|e| e.to_string())?;
    main.refresh_favorites();
    check(run_until(LONG, || count() == 99), "the star is still there")?;
    run_until(Duration::from_millis(500), || false);
    let after = shown();
    window.destroy();
    check(
        after[..5] == before[..5],
        format!("before {:?}, after {:?}", &before[..7], &after[..7]),
    )
}

/// The note of the page's last removal.
fn undo_note(page: &PlaylistPage) -> Result<adw::Toast, String> {
    let note = page.imp().undo_note.borrow().clone();
    note.and_then(|(_, note)| note.upgrade())
        .ok_or("no Undo".into())
}

fn undo_works_after_the_playlist_is_closed() -> Outcome {
    let music = Music::start(&["s1", "s2", "s3"]);
    let (window, main) = main_view(&music);
    let page = open_playlist(&main, &music)?;
    let loaded = run_until(LONG, || {
        page.imp().results.songs().is_some_and(|s| s.len() == 3)
    });
    check(loaded, "the page did not load")?;
    let editing = page.imp().results.imp().editing.borrow().clone();
    (editing.ok_or("the playlist cannot be changed")?.remove)(1);
    check(
        run_until(LONG, || music.playlist() == ["s1", "s3"]),
        "nothing was sent",
    )?;
    let note = undo_note(&page)?;
    let nav = page
        .ancestor(adw::NavigationView::static_type())
        .and_downcast::<adw::NavigationView>()
        .ok_or("the page is in no section")?;
    nav.pop();
    let closed = page.downgrade();
    drop(page);
    let left = run_until(LONG, || {
        closed.upgrade().is_none_or(|page| page.parent().is_none())
    });
    check(left, "the page did not close")?;
    // The slide of the page is over: nothing but the note keeps it.
    run_until(Duration::from_millis(500), || false);
    let count = || {
        let playlists = main.imp().playlists.borrow();
        playlists.first().and_then(|p| p.song_count)
    };
    check(run_until(LONG, || count() == Some(2)), "2 songs, not shown")?;
    // Opened again meanwhile: the new page gets the song back too.
    let again = open_playlist(&main, &music)?;
    let songs = || again.imp().results.songs().map_or(0, |s| s.len());
    check(run_until(LONG, || songs() == 2), "it did not open again")?;
    note.emit_by_name::<()>("button-clicked", &[]);
    check(
        run_until(LONG, || music.playlist() == ["s1", "s2", "s3"]),
        format!("after Undo the server has {:?}", music.playlist()),
    )?;
    check(
        run_until(LONG, || count() == Some(3)),
        "the Playlists section does not show the song back",
    )?;
    check(
        run_until(LONG, || songs() == 3),
        "the page opened again does not show the song back",
    )?;
    note.dismiss();
    drop(note);
    let gone = run_until(LONG, || closed.upgrade().is_none());
    window.destroy();
    check(gone, "the closed page stays alive")
}

fn a_playlist_can_lose_its_last_song_and_get_it_back() -> Outcome {
    let music = Music::start(&["s1"]);
    let (window, main) = main_view(&music);
    let page = open_playlist(&main, &music)?;
    let imp = page.imp();
    let loaded = run_until(LONG, || imp.results.songs().is_some_and(|s| s.len() == 1));
    check(loaded, "the page did not load")?;
    let plays = || imp.play_button.is_sensitive() || imp.shuffle_button.is_sensitive();
    let rows = || {
        imp.results
            .imp()
            .entries
            .get()
            .map_or(0, |rows| rows.n_items())
    };
    check(plays() && rows() == 2, "one song does not play")?;
    let editing = imp.results.imp().editing.borrow().clone();
    (editing.ok_or("the playlist cannot be changed")?.remove)(0);
    check(
        run_until(LONG, || music.playlist().is_empty()),
        "nothing was sent",
    )?;
    check(!plays(), "Play and Shuffle do nothing and say nothing")?;
    let empty = imp.empty_status.get();
    let header = run_until(LONG, || empty.is_mapped() && imp.name.is_mapped());
    check(header && rows() == 1, "no header over \"No Songs\"")?;
    let note = undo_note(&page)?;
    note.emit_by_name::<()>("button-clicked", &[]);
    check(
        run_until(LONG, || music.playlist() == ["s1"]),
        "Undo sent nothing",
    )?;
    let back = plays() && rows() == 2 && !empty.is_visible();
    window.destroy();
    check(back, "after Undo the song is not there to play")
}

fn continue_listening_is_there_without_a_connection() -> Outcome {
    let music = Music::start(&[]);
    synced_view(&music)?.0.destroy();
    let history = vec![("al".to_string(), "s1".to_string(), 5u32)];
    let _ = crate::settings().set_value("played-albums", &history.to_variant());
    // The next start, the server gone.
    let main = MainView::new();
    let window = window(&main);
    main.load_cached(music.client().server_key());
    main.imp().views.set_visible_child_name("start");
    let page = main.imp().start_page.get();
    let tiles = || page.imp().tiles.borrow().len();
    let shown = run_until(LONG, || tiles() == 1);
    // Logged out, nothing of the account stays.
    main.log_out();
    let gone = run_until(LONG, || tiles() == 0);
    window.destroy();
    check(shown, "no tile")?;
    check(gone, "the tile stays after Log Out")
}

fn start_shows_an_albums_new_title_and_cover() -> Outcome {
    let music = Music::start(&[]);
    let history = vec![("al".to_string(), "s1".to_string(), 5u32)];
    let _ = crate::settings().set_value("played-albums", &history.to_variant());
    let (window, main) = synced_view(&music)?;
    main.imp().views.set_visible_child_name("start");
    let page = main.imp().start_page.get();
    let account = music.client().server_key();
    // On the shelf of new albums, in the row of its year, in Continue Listening.
    let shown = || -> Vec<(String, Option<String>)> {
        let cards = all(&page, &|widget| widget.is::<AlbumCard>());
        let cards = cards.into_iter().filter_map(|card| card.downcast().ok());
        let mut shown: Vec<_> = cards
            .map(|card: AlbumCard| (title(&card), card.imp().cover_id.borrow().clone()))
            .collect();
        for (_, tile) in page.imp().tiles.borrow().iter() {
            let imp = tile.imp();
            shown.push((imp.title.label().into(), imp.cover_id.borrow().clone()));
        }
        shown
    };
    let update = |name: &str, cover: &str| {
        let album = subsonic::Album {
            name: name.into(),
            cover_art: Some(cover.into()),
            year: Some(2001),
            created: Some("2026-01-01".into()),
            ..album()
        };
        page.update(&[Arc::new(album)], &account, None);
        let wanted = vec![(name.to_owned(), Some(cover.to_owned())); 3];
        run_until(Duration::from_secs(2), || shown() == wanted)
    };
    let first = update("Draft", "old");
    let then = update("Finished", "new");
    let shown = shown();
    window.destroy();
    check(first, "the album is not there three times")?;
    check(then, format!("after a sync: {shown:?}"))
}

fn favorites_have_one_cover_above_the_text() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| state.cover_side = 320);
    let (window, main) = synced_view(&music)?;
    main.imp().views.set_visible_child_name("favorites");
    let account = music.client().server_key();
    crate::library::set_starred(&account, false, "t2", true).map_err(|e| e.to_string())?;
    main.refresh_favorites();
    let songs = || {
        main.imp()
            .favorites
            .songs()
            .is_some_and(|songs| songs.len() == 1)
    };
    check(run_until(LONG, songs), "no starred song")?;
    let imp = main.imp();
    let header = imp.favorites_header.get().ok_or("no Favorites")?.imp();
    let tint = || imp.favorites_layer.get()?.imp().color.get();
    let starred = |covers: &[&str]| -> Vec<_> {
        let album = |cover: &&str| {
            Arc::new(subsonic::Album {
                cover_art: Some(cover.to_string()),
                ..album()
            })
        };
        covers.iter().map(album).collect()
    };
    for (covers, wanted) in [
        (&["a", "b", "c", "d"][..], ["a", "b", "c", "d"]),
        (&["c", "d"], ["c"; 4]),
    ] {
        let of = imp.favorites_header.get().ok_or("no Favorites")?;
        of.set_content(&starred(covers), &[], Some(music.client()));
        let wanted = Some(wanted.map(colour));
        run_until(LONG, || corners(&header.cover) == wanted);
        check(
            corners(&header.cover) == wanted,
            format!("{covers:?}: {:?}", corners(&header.cover)),
        )?;
        check(tint().is_some(), "the page has no colour")?;
    }
    for (width, above) in [(1100, false), (360, true)] {
        window.set_default_size(width, 800);
        run_until(LONG, || window.width() == width);
        run_until(Duration::from_millis(300), || false);
        let bounds = |widget: &gtk::Widget| widget.compute_bounds(&window).ok_or("no bounds");
        let cover = bounds(header.cover_frame.upcast_ref())?;
        let text = bounds(header.text.upcast_ref())?;
        check(
            (cover.y() + cover.height() <= text.y()) == above && cover.width() == 240.0,
            format!("{width} px: the cover {cover:?}, the text {text:?}"),
        )?;
        let middle = |of: &gtk::graphene::Rect| of.x() + of.width() / 2.0;
        check(
            !above || (middle(&cover) - middle(&text)).abs() <= 1.0,
            format!("{width} px: not centred, {cover:?} and {text:?}"),
        )?;
    }
    window.destroy();
    Ok(())
}

fn favorites_ask_again_for_missed_covers() -> Outcome {
    let music = Music::start(&[]);
    crate::covers::set_server(music.client().server_key());
    let header = crate::favorites_header::FavoritesHeader::new();
    let starred = [Arc::new(subsonic::Album {
        cover_art: Some("missed".into()),
        ..album()
    })];
    let covers = || music.state.lock().expect("the server's state").covers;
    header.set_content(&starred, &[], None);
    run_until(Duration::from_millis(300), || false);
    check(covers() == 0, "asked without a connection")?;
    header.set_content(&starred, &[], Some(music.client()));
    check(run_until(LONG, || covers() == 1), "never asked for")
}

fn genres_ask_again_for_missed_covers() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| state.genres = two_genres);
    synced_view(&music)?.0.destroy();
    let account = music.client().server_key();
    let with_cover = |cover: &str| {
        Arc::new(subsonic::Album {
            cover_art: Some(cover.into()),
            ..album()
        })
    };
    crate::library::save_albums(&account, &[with_cover("genre")]).map_err(|e| e.to_string())?;
    let covers = || music.state.lock().expect("the server's state").covers;
    let before = covers();

    // The next start; the server answers later.
    let main = MainView::new();
    let window = window(&main);
    main.imp().views.set_visible_child_name("genres");
    main.load_cached(account);
    let shown = || !all(&main.imp().genres_grid.get(), &|w| w.is::<GenreCard>()).is_empty();
    check(run_until(LONG, shown), "no genres")?;
    run_until(Duration::from_millis(300), || false);
    check(covers() == before, "asked without a connection")?;
    connect(&main, &music);
    let asked = run_until(Duration::from_secs(3), || covers() > before);
    window.destroy();
    check(asked, "the section does not ask")?;

    let page = GenrePage::new("Rock", &[with_cover("page")], "", None);
    let nav = adw::NavigationView::new();
    nav.push(&page);
    let window = self::window(&nav);
    let shown = || !all(&page.imp().grid.get(), &|w| w.is::<AlbumCard>()).is_empty();
    check(run_until(LONG, shown), "no albums")?;
    run_until(Duration::from_millis(300), || false);
    let before = covers();
    page.set_client(music.client());
    let asked = run_until(Duration::from_secs(3), || covers() > before);
    window.destroy();
    check(asked, "the page of a genre does not ask")
}

fn similar_albums_are_asked_for_again() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| state.similar = true);
    let (window, main) = synced_view(&music)?;
    main.imp().views.set_visible_child_name("start");
    let page = main.imp().start_page.get();
    crate::similar::check(music.client(), vec!["s1".into()]);
    let ready = run_until(LONG, || crate::similar::available() && page.is_mapped());
    check(ready, "no similar songs")?;
    music.set(|state| state.down = |endpoint| endpoint == "getSimilarSongs");
    let account = music.client().server_key();
    let mut songs = crate::library::load_album_songs(&account, "al").map_err(|e| e.to_string())?;
    // Not the song played last: Start may have its similar albums already.
    songs[0].id = "new".into();
    let player = crate::player::get();
    player.play(
        music.client(),
        songs.into(),
        0,
        crate::player::QueueOf::Songs,
    );
    let found = || {
        page.imp()
            .similar
            .borrow()
            .as_ref()
            .map(|songs| songs.len())
    };
    check(run_until(LONG, || found() == Some(0)), "nothing failed")?;

    music.set(|state| state.down = |_| false);
    let albums = main.imp().current.borrow().clone();
    page.update(&albums, &account, Some(music.client()));
    let asked = run_until(Duration::from_secs(3), || found() == Some(1));
    player.reset();
    window.destroy();
    check(asked, "not asked again")
}

fn the_shelf_arrows_keep_the_keyboard_focus() -> Outcome {
    let albums: Vec<_> = (0..12)
        .map(|n| {
            Arc::new(subsonic::Album {
                id: format!("a{n}"),
                ..album()
            })
        })
        .collect();
    let row = gtk::Box::builder().spacing(12).build();
    let albums: Vec<_> = albums.iter().collect();
    crate::shelf::fill_shelf(&row, &RefCell::default(), &albums, None);
    let scroll = gtk::ScrolledWindow::builder()
        .vscrollbar_policy(gtk::PolicyType::Never)
        .child(&row)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let place = gtk::Box::default();
    let (back, on) = crate::shelf::add_arrows(&place, "Back", "On");
    content.append(&place);
    content.append(&scroll);
    crate::shelf::connect_arrows(&scroll, &back, &on);
    let window = window(&content);
    check(run_until(LONG, || on.is_sensitive()), "the shelf fits")?;
    for (arrow, other) in [(&on, &back), (&back, &on)] {
        arrow.grab_focus();
        let end = run_until(LONG, || {
            if arrow.is_sensitive() {
                arrow.emit_clicked();
            }
            run_until(Duration::from_millis(300), || false);
            !arrow.is_sensitive()
        });
        check(end, "the shelf has no end")?;
        let focus = focus(&window);
        check(
            focus.as_ref() == Some(other.upcast_ref()),
            format!("the focus went to {focus:?}"),
        )?;
    }
    window.destroy();
    Ok(())
}

fn sync_now_keeps_the_keyboard_focus() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    let dialog = crate::preferences::Preferences::new(&main);
    dialog.present(Some(&main));
    let sync = dialog.imp().sync_button.get();
    let ready = run_until(LONG, || sync.is_mapped() && sync.is_sensitive());
    check(ready, "Preferences did not open")?;
    let focus = focus_stays(&window, &sync);
    dialog.force_close();
    window.destroy();
    focus
}

fn the_keyboard_stays_on_its_playlist() -> Outcome {
    let music = Music::start(&["s1"]);
    let (window, main) = synced_view(&music)?;
    main.imp().views.set_visible_child_name("playlists");
    let grid = main.imp().playlists_grid.get();
    // "Evening", the last one.
    let card = || grid.last_child();
    check(run_until(LONG, || card().is_some()), "no playlist")?;
    // The first layout of a page moves the keyboard one frame later
    // (AdwBreakpointBin).
    frames(&main, 3);
    window.set_focus_visible(true);
    let play = || button(&card().ok_or("no card")?, "Play");
    for on_play in [false, true] {
        let before = card();
        if on_play {
            play()?.grab_focus();
        } else {
            before.as_ref().ok_or("no card")?.grab_focus();
        }
        // The server tells a change: more songs, another playlist before it.
        music.set(|state| {
            state.playlist.push("s2".into());
            state.playlist_before = on_play;
        });
        main.sync_playlists();
        check(run_until(LONG, || card() != before), "nothing new")?;
        frames(&main, 3);
        let wanted = if on_play {
            Some(play()?.upcast())
        } else {
            card()
        };
        let focus = focus(&window);
        check(
            focus.is_some() && focus == wanted,
            format!("the focus is on {focus:?}"),
        )?;
    }
    window.destroy();
    Ok(())
}

fn a_deleted_playlist_leaves_the_list() -> Outcome {
    let music = Music::start(&["s1"]);
    let (window, main) = synced_view(&music)?;
    let listed = || main.imp().playlists.borrow().len();
    check(run_until(LONG, || listed() == 1), "no playlist")?;
    let page = open_playlist(&main, &music)?;
    let loaded = run_until(LONG, || songs_of(&page) == ["s1"]);
    check(loaded, "the page did not load")?;
    // The user leaves the page before the server answers.
    music.set(|state| state.delay = Duration::from_millis(300));
    page.activate_action("playlist-page.delete", None)
        .map_err(|e| e.to_string())?;
    answer_dialog(&window, "delete")?;
    let nav = main.section_of(&page);
    drop(page);
    nav.pop();
    let gone = run_until(LONG, || listed() == 0);
    window.destroy();
    check(gone, "it is still in Playlists")
}

fn an_artist_with_a_new_name_has_it_in_artists() -> Outcome {
    let music = Music::start(&[]);
    synced_view(&music)?.0.destroy();
    let account = music.client().server_key();
    let main = MainView::new();
    let names = || -> Vec<String> {
        let store = main.imp().artist_items.get();
        let items = store.into_iter().flat_map(|store| store.iter().flatten());
        items
            .map(|item: glib::BoxedAnyObject| {
                let artist = item.borrow::<crate::main_view::ArtistItem>();
                artist.name.clone()
            })
            .collect()
    };
    main.load_cached(account.clone());
    check(run_until(LONG, || names() == ["Artist"]), "no artist")?;

    let mut albums = crate::library::load_albums(&account).map_err(|e| e.to_string())?;
    for album in &mut albums {
        album.artist = Some("New Name".into());
    }
    let albums: Vec<_> = albums.into_iter().map(Arc::new).collect();
    crate::library::save_albums(&account, &albums).map_err(|e| e.to_string())?;
    main.load_cached(account);
    let shown = run_until(Duration::from_secs(3), || names() == ["New Name"]);
    check(shown, format!("Artists has {:?}", names()))
}

fn large_counts_are_grouped() -> Outcome {
    let view: crate::results_view::ResultsView = glib::Object::new();
    let song = |n: u32| subsonic::Song {
        id: n.to_string(),
        ..Default::default()
    };
    let window = window(&view);
    view.show(&[], (0..1200).map(song).collect(), None);
    let count = view.imp().songs_count.label();
    window.destroy();
    check(count == "1,200", format!("it says {count}"))
}

fn clear_works_before_any_cover_was_saved() -> Outcome {
    let _ = std::fs::remove_dir_all(glib::user_cache_dir().join("vumi").join("covers"));
    crate::covers::clear_cache().map_err(|e| e.to_string())
}

fn an_open_playlist_follows_its_name_and_comment() -> Outcome {
    let music = Music::start(&["s1"]);
    music.set(|state| state.comment = "Old words");
    let (window, main) = main_view(&music);
    let page = open_playlist(&main, &music)?;
    let shown = || {
        let imp = page.imp();
        let comment = imp.comment.is_visible().then(|| imp.comment.label());
        (page.title(), imp.name.label(), comment)
    };
    let is = |name: &str, comment: Option<&str>| {
        run_until(LONG, || {
            shown() == (name.into(), name.into(), comment.map(Into::into))
        })
    };
    check(is("Evening", Some("Old words")), "the page did not load")?;
    music.set(|state| (state.name, state.comment) = ("Morning", "New words"));
    main.playlist_changed("p", &music.client());
    let followed = is("Morning", Some("New words"));
    check(followed, format!("the page shows {:?}", shown()))?;
    music.set(|state| state.comment = "");
    main.playlist_changed("p", &music.client());
    let gone = is("Morning", None);
    window.destroy();
    check(gone, format!("a comment taken away: {:?}", shown()))
}

fn the_tuner_arrows_keep_the_keyboard_focus() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    main.imp().views.set_visible_child_name("start");
    let tuner = main.imp().start_page.imp().tuner.get();
    let ready = run_until(LONG, || tuner.is_mapped() && tuner.year().is_some());
    check(ready, "the tuner is not ready")?;
    let (back, on) = (tuner.imp().prev_button.get(), tuner.imp().next_button.get());
    for (year, arrow, other) in [(2001, &on, &back), (2003, &back, &on)] {
        tuner.set_year(year);
        check(arrow.grab_focus(), format!("no arrow from {year}"))?;
        arrow.emit_clicked();
        run_until(Duration::from_millis(500), || false);
        let focus = gtk::prelude::GtkWindowExt::focus(&window);
        check(
            focus.as_ref() == Some(other.upcast_ref()),
            format!("from {year} the focus went to {focus:?}"),
        )?;
    }
    window.destroy();
    Ok(())
}

fn a_star_that_fails_checks_the_connection() -> Outcome {
    let told = Rc::new(Cell::new(false));
    let hears = told.clone();
    crate::reconnect::set_failure_handler(move || hears.set(true));
    let gone = subsonic::Client::new("http://127.0.0.1:9", "user", "password");
    let star = crate::favorites::star_button(
        false,
        Some(gone),
        crate::favorites::Favorite::Song("s9".into()),
    );
    star.emit_clicked();
    let back = run_until(LONG, || star.is_sensitive() && !star.is_active());
    crate::reconnect::set_failure_handler(|| {});
    check(back, "the star did not go back")?;
    check(told.get(), "nobody was told")
}

fn narrow_pages_have_one_margin() -> Outcome {
    let music = Music::start(&["s1"]);
    music.set(|state| state.genres = two_genres);
    let (window, main) = synced_view(&music)?;
    window.set_default_size(360, 800);
    check(run_until(LONG, || window.width() == 360), "not narrow")?;
    let account = music.client().server_key();
    for album in ["al", "al2"] {
        crate::library::set_starred(&account, true, album, true).map_err(|e| e.to_string())?;
    }
    main.refresh_favorites();

    // From the edge of the window to the covers and the lists on screen.
    let sides = || {
        let root = main.imp().views.visible_child()?;
        let content = all(&root, &|widget| {
            widget.is_mapped()
                && (widget.is::<crate::cover_image::Square>() || widget.has_css_class("song-row"))
        });
        let bounds = content
            .iter()
            .filter_map(|widget| widget.compute_bounds(&window));
        let (left, right) = bounds.fold((f32::MAX, 0.0), |(left, right), b| {
            (b.x().min(left), (b.x() + b.width()).max(right))
        });
        Some((left, window.width() as f32 - right))
    };
    let mut found = Vec::new();
    let mut look = |page: &'static str| {
        run_until(Duration::from_millis(1500), || {
            sides() == Some((12.0, 12.0))
        });
        found.push((page, sides()));
    };
    for section in ["library", "genres", "favorites"] {
        main.imp().views.set_visible_child_name(section);
        look(section);
    }
    main.imp().views.set_visible_child_name("library");
    let nav = main.imp().library_nav.get();
    main.open_artist_from(&main, "ar", "Artist", Some(music.client()));
    look("an artist");
    nav.pop();
    let albums = main.imp().current.borrow().clone();
    nav.push(&GenrePage::new("Rock", &albums, &account, None));
    look("a genre");
    nav.pop();
    open_playlist(&main, &music)?;
    look("a playlist");
    window.destroy();
    found.retain(|(_, sides)| *sides != Some((12.0, 12.0)));
    check(found.is_empty(), format!("{found:?}"))
}

fn a_length_is_written_one_way() -> Outcome {
    let music = Music::start(&["s1", "s2"]);
    let (window, main) = synced_view(&music)?;
    let page = open_playlist(&main, &music)?;
    let loaded = run_until(LONG, || songs_of(&page).len() == 2);
    check(loaded, "the playlist did not load")?;
    let songs = page.imp().songs.borrow().clone().unwrap_or_default();
    let favorites = main.imp().favorites_header.get().ok_or("no Favorites")?;
    favorites.set_content(&[], &songs, None);
    let lengths = [page.imp().details.label(), favorites.imp().summary.label()];
    window.destroy();
    check(
        lengths.iter().all(|text| text == "2 songs · 2 min"),
        format!("{lengths:?}"),
    )
}

fn a_playlist_page_has_one_header() -> Outcome {
    let music = Music::start(&["a", "b", "c", "d"]);
    music.set(|state| state.cover_side = 320);
    // As in the app: the cover of the album the song is on.
    crate::covers::set_song_cover(|song| Some(song.id.clone()));
    let name = "For a quiet evening at home, slowly";
    let page = PlaylistPage::new("p", name, Some(music.client()));
    let nav = adw::NavigationView::new();
    let window = window(&nav);
    nav.push(&page);
    let (imp, list) = (page.imp(), page.imp().results.get());
    // The server has no cover for the playlist.
    let wanted = Some(["a", "b", "c", "d"].map(colour));
    run_until(LONG, || corners(&imp.cover) == wanted);
    crate::covers::set_song_cover(|song| song.cover_art.clone());
    check(
        corners(&imp.cover) == wanted,
        format!("{:?}", corners(&imp.cover)),
    )?;
    let tint = imp.backdrop.get().and_then(|layer| layer.imp().color.get());
    check(tint.is_some(), "the page has no colour")?;
    for width in [800, 360] {
        window.set_default_size(width, 800);
        run_until(LONG, || window.width() == width);
        run_until(Duration::from_millis(300), || false);
        let bounds = |widget: &gtk::Widget| widget.compute_bounds(&page).ok_or("no bounds");
        let header = bounds(imp.header.upcast_ref())?;
        let (play, songs) = (
            bounds(imp.play_button.upcast_ref())?,
            bounds(list.imp().songs_title.upcast_ref())?,
        );
        let from = if width == 360 {
            play.y() + play.height()
        } else {
            header.y() + 240.0
        };
        let gap = songs.y() - from;
        check(gap == 24.0, format!("{width} px: {gap} px above the songs"))?;
        let name = imp.name.layout();
        check(
            header.x() >= 12.0 && !name.is_ellipsized(),
            format!(
                "{width} px: {} px from the edge, {:?}",
                header.x(),
                name.text()
            ),
        )?;
    }
    // The header goes away with the songs, and the bar takes the name.
    check(!imp.bar.shows_title(), "the name is there twice")?;
    window.set_default_size(360, 400);
    run_until(LONG, || window.height() == 400);
    run_until(Duration::from_millis(300), || false);
    let place = list.imp().scroller.vadjustment();
    place.set_value(place.upper());
    run_until(Duration::from_millis(300), || false);
    check(imp.bar.shows_title(), "the name is nowhere")?;

    // A cover of the playlist's own comes before the songs'.
    music.set(|state| state.playlist_cover = Some("own"));
    page.reload(music.client());
    let wanted = Some([colour("own"); 4]);
    run_until(LONG, || corners(&imp.cover) == wanted);
    check(
        corners(&imp.cover) == wanted,
        format!("its own cover: {:?}", corners(&imp.cover)),
    )?;
    window.destroy();
    Ok(())
}

fn a_playlist_page_has_its_header_before_its_songs() -> Outcome {
    let music = Music::start(&["s1"]);
    music.set(|state| state.delay = Duration::from_secs(1));
    let page = PlaylistPage::new("p", "Evening", Some(music.client()));
    let window = window(&page);
    let name = page.imp().name.get();
    let early = run_until(Duration::from_millis(700), || name.is_mapped());
    let usable = page.imp().play_button.is_sensitive();
    let empty = page.imp().empty_status.is_mapped();
    check(
        (early, usable, empty) == (true, false, false),
        format!("before the answer: {early}, Play {usable}, \"No Songs\" {empty}"),
    )?;
    let loaded = run_until(LONG, || songs_of(&page).len() == 1);
    check(loaded, "the songs did not come")?;
    music.set(|state| state.playlist_gone = true);
    let page = PlaylistPage::new("p", "Evening", Some(music.client()));
    window.set_content(Some(&page));
    let (name, error) = (page.imp().name.get(), page.imp().error_status.get());
    let said = run_until(LONG, || name.is_mapped() && error.is_mapped());
    window.destroy();
    check(said, "no header over the error")
}

fn the_queue_comes_back_with_the_connection() -> Outcome {
    let music = Music::start(&[]);
    synced_view(&music)?.0.destroy();
    let server = music.client().server_key();
    let queue = crate::library::SavedQueue {
        songs: ["t1", "s2", "s1"].map(String::from).to_vec(),
        position: 1,
        seconds: 30,
        album_id: None,
    };
    crate::library::save_queue(&server, &queue).map_err(|e| e.to_string())?;
    let player = crate::player::get();
    player.reset();
    // The next start: first the library from the disk, then the server.
    let main = MainView::new();
    let window = window(&main);
    main.load_cached(server);
    run_until(Duration::from_millis(500), || false);
    let early = player.current();
    connect(&main, &music);
    let back = run_until(LONG, || {
        player.current().is_some_and(|song| song.id == "s2")
    });
    let (count, plays) = (player.queue().len(), player.is_active());
    // The queue panel marks the song it is at.
    let split = main.imp().queue_split.get();
    split.set_show_sidebar(true);
    let panel = split
        .sidebar()
        .and_downcast::<crate::queue_page::QueuePage>();
    let placed = || panel.as_ref().and_then(|panel| panel.imp().placed.get());
    run_until(LONG, || placed().is_some());
    let marked = placed();
    player.reset();
    window.destroy();
    check(early.is_none(), "it is there without a connection")?;
    check(
        back && count == 3 && !plays,
        format!("{count} songs, playing: {plays}"),
    )?;
    check(
        marked == Some((Some(1), false)),
        format!("the panel is at {marked:?}"),
    )
}

fn a_result_of_gnomes_search_opens_and_a_song_plays() -> Outcome {
    let music = Music::start(&[]);
    synced_view(&music)?.0.destroy();
    let server = music.client().server_key();
    let queue = crate::library::SavedQueue {
        songs: vec!["t1".into()],
        position: 0,
        seconds: 0,
        album_id: None,
    };
    crate::library::save_queue(&server, &queue).map_err(|e| e.to_string())?;
    let player = crate::player::get();
    player.reset();
    // Started by the click: the library from the disk, the server not yet.
    let main = MainView::new();
    let window = window(&main);
    main.load_cached(server);
    main.open_result("song:s2");
    let album = || {
        let page = main.imp().library_nav.visible_page();
        page.and_downcast::<crate::album_page::AlbumPage>()
            .map(|page| page.album_id())
    };
    let opened = run_until(LONG, || album().is_some());
    let waits = player.current().is_none();
    connect(&main, &music);
    run_until(Duration::from_millis(500), || false);
    let plays = player.current().map(|song| song.id);
    let queued = player.queue().len();
    let shown = album();
    player.reset();
    window.destroy();
    check(opened, "no album page")?;
    check(waits, "something played without a connection")?;
    check(
        plays.as_deref() == Some("s2") && queued == 2,
        format!("plays {plays:?} of {queued}"),
    )?;
    check(shown.is_some(), "the album page went away")
}

fn a_search_from_gnome_finds_albums_before_the_library_is_shown() -> Outcome {
    let music = Music::start(&[]);
    synced_view(&music)?.0.destroy();
    let main = MainView::new();
    let window = window(&main);
    let server = music.client().server_key();
    main.imp().server.replace(server.clone());
    main.search_for("Album");
    let page = main.imp().search_page.get().ok_or("no search page")?;
    let results = page.imp().results.get();
    let songs = run_until(LONG, || {
        results.songs().is_some_and(|songs| !songs.is_empty())
    });
    // The search field asks again a moment after its text changed.
    run_until(Duration::from_millis(500), || false);
    main.load_cached(server);
    let albums = run_until(LONG, || results.imp().albums_section.is_visible());
    let open = page.is_mapped() && main.imp().search_entry.text() == "Album";
    window.destroy();
    check(songs && open, "the search did not open")?;
    check(albums, "no albums came with the library")
}

fn a_page_opened_just_before_the_connection_gets_it() -> Outcome {
    let music = Music::start(&[]);
    synced_view(&music)?.0.destroy();
    let main = MainView::new();
    let window = window(&main);
    main.load_cached(music.client().server_key());
    let shown = run_until(LONG, || !main.imp().current.borrow().is_empty());
    check(shown, "no library")?;
    // Both read the database first; the connection is there before the answer.
    main.open_album_from(&main, album());
    main.open_artist_from(&main, "ar", "Artist", None);
    connect(&main, &music);
    let connected = || {
        let pages = main.open_pages();
        let album = pages
            .iter()
            .find_map(|page| page.downcast_ref::<crate::album_page::AlbumPage>());
        let artist = pages
            .iter()
            .find_map(|page| page.downcast_ref::<crate::artist_page::ArtistPage>());
        (
            album.map(|page| page.imp().client.borrow().is_some()),
            artist.map(|page| page.imp().client.borrow().is_some()),
        )
    };
    run_until(LONG, || connected() == (Some(true), Some(true)));
    let connected = connected();
    window.destroy();
    check(
        connected == (Some(true), Some(true)),
        format!("connected, the album and the artist: {connected:?}"),
    )
}

fn an_album_page_shows_the_artists_other_albums() -> Outcome {
    let music = Music::start(&[]);
    let (connected, _) = synced_view(&music)?;
    connected.destroy();
    for offline in [true, false] {
        let main = MainView::new();
        let window = window(&main);
        main.load_cached(music.client().server_key());
        if !offline {
            connect(&main, &music);
        }
        let library = run_until(LONG, || !main.imp().current.borrow().is_empty());
        check(library, "no library")?;
        main.open_album_from(&main, album());
        let page = || {
            let page = main.imp().library_nav.visible_page();
            page.and_downcast::<crate::album_page::AlbumPage>()
        };
        let others = || {
            let page = page()?;
            let row = page.imp().more_by_row.get()?;
            row.widget().is_mapped().then(|| row.album_ids())
        };
        let shown = run_until(LONG, || others().is_some());
        check(shown, format!("no shelf, offline: {offline}"))?;
        check(
            others() == Some(vec!["al2".into()]),
            format!("the shelf has {:?}", others()),
        )?;
        let shelf = page().ok_or("no page")?.imp().more_by.get();
        let card = all(&shelf, &|widget| widget.is::<gtk::Button>());
        let card = card.into_iter().next().and_downcast::<gtk::Button>();
        card.ok_or("no card")?.emit_clicked();
        let opened = run_until(LONG, || page().is_some_and(|page| page.album_id() == "al2"));
        window.destroy();
        check(opened, "a click on the shelf opened nothing")?;
    }
    Ok(())
}

fn an_album_opened_offline_gets_its_cover() -> Outcome {
    let music = Music::start(&[]);
    crate::covers::set_server(music.client().server_key());
    let album = subsonic::Album {
        cover_art: Some("missed".into()),
        ..album()
    };
    let page = crate::album_page::AlbumPage::new(&album, None, Vec::new());
    let covers = || music.state.lock().expect("the server's state").covers;
    run_until(Duration::from_millis(300), || false);
    check(covers() == 0, "asked without a connection")?;
    page.set_client(music.client());
    check(run_until(LONG, || covers() == 1), "never asked for")
}

/// The open dialog over `window`, once it asks; its answer is `response`.
fn answer_dialog(window: &adw::Window, response: &str) -> Result<String, String> {
    let dialog = || {
        let dialog = window.visible_dialog()?;
        dialog.downcast::<adw::AlertDialog>().ok()
    };
    check(run_until(LONG, || dialog().is_some()), "no question")?;
    let dialog = dialog().ok_or("no question")?;
    let text = dialog.body().to_string();
    let answer = glib::Quark::from_str(response);
    dialog.emit_by_name_with_details::<()>("response", answer, &[&response]);
    dialog.force_close();
    Ok(text)
}

fn an_album_is_downloaded_and_removed() -> Outcome {
    let music = Music::start(&[]);
    synced_view(&music)?.0.destroy();
    let main = MainView::new();
    let window = window(&main);
    main.load_cached(music.client().server_key());
    connect(&main, &music);
    let section = main.imp().downloads_page.get();
    let early = section.is_visible();
    main.imp().views.set_visible_child_name("library");
    main.open_album_from(&main, album());
    let page = || {
        let page = main.imp().library_nav.visible_page();
        page.and_downcast::<crate::album_page::AlbumPage>()
    };
    let loaded = run_until(LONG, || {
        page().is_some_and(|page| page.imp().queue.borrow().is_some())
    });
    check(loaded && !early, "no album page, or a section too early")?;
    let page = page().ok_or("no album page")?;
    button(&page, "Download")?.emit_clicked();
    let done = run_until(LONG, || button(&page, "Remove Download").is_ok());
    let says = |text: &str| {
        !all(&page, &|widget| {
            let label = widget.downcast_ref::<gtk::Label>();
            label.is_some_and(|label| label.is_mapped() && label.label().starts_with(text))
        })
        .is_empty()
    };
    let key = crate::downloads::entries().first().map(|e| e.key.clone());
    let status = key.and_then(|key| crate::downloads::status(&key));
    check(
        done && says("Downloaded · 1"),
        format!("it did not come: {done}, {status:?}"),
    )?;
    check(section.is_visible(), "no Downloads section")?;

    crate::reconnect::set_offline(true);
    let opacities = |page: &gtk::Widget| -> Vec<bool> {
        let rows = all(page, &|widget| widget.has_css_class("track"));
        rows.iter().map(|row| row.opacity() < 0.9).collect()
    };
    check(
        opacities(page.upcast_ref()) == [false, false],
        "downloaded songs are dimmed",
    )?;
    main.open_album_from(
        &main,
        subsonic::Album {
            id: "al2".into(),
            ..album()
        },
    );
    let other = || {
        let page = main.imp().library_nav.visible_page()?;
        Some(opacities(page.upcast_ref()))
    };
    let dimmed = run_until(LONG, || other() == Some(vec![true, true]));
    check(dimmed, format!("without a file, dimmed: {:?}", other()))?;
    crate::reconnect::set_offline(false);
    check(other() == Some(vec![false, false]), "dimmed for good")?;

    main.imp().views.set_visible_child_name("downloads");
    let list = section.child();
    let shown = run_until(LONG, || button(&list, "Remove Download").is_ok());
    check(shown, "no row in Downloads")?;
    button(&list, "Remove Download")?.emit_clicked();
    let text = answer_dialog(&window, "remove")?;
    let removed = run_until(LONG, || crate::downloads::entries().is_empty());
    check(removed && text.contains("stays on the server"), text)?;
    check(section.is_visible(), "the section went away under the user")?;
    main.imp().views.set_visible_child_name("start");
    check(!section.is_visible(), "an empty section stays")?;
    check(button(&page, "Download").is_ok(), "the page did not notice")?;
    window.destroy();
    Ok(())
}

fn downloads_follow_the_server() -> Outcome {
    use crate::download_store::{Key, Kind};
    use crate::downloads;
    let music = Music::start(&["s1", "t1"]);
    music.set(|state| state.scanned = Some(1));
    let (window, main) = synced_view(&music)?;
    let key = Key::new(Kind::Playlist, "p");
    let here = || -> Vec<&str> {
        let all = ["s1", "s2", "t1", "t2"];
        all.into_iter()
            .filter(|id| downloads::file(id).is_some_and(|file| file.exists()))
            .collect()
    };
    let complete = |key: &Key| {
        let status = downloads::status(key);
        matches!(status, Some(downloads::Status::Here { .. }))
    };
    let page = open_playlist(&main, &music)?;
    run_until(LONG, || !songs_of(&page).is_empty());
    button(&page, "Download")?.emit_clicked();
    check(run_until(LONG, || complete(&key)), "no playlist")?;

    // The Favorites: a starred album, one of its songs already here.
    let account = music.client().server_key();
    crate::library::set_starred(&account, true, "al2", true).map_err(|e| e.to_string())?;
    main.refresh_favorites();
    main.imp().views.set_visible_child_name("favorites");
    let header = main.imp().views.child_by_name("favorites");
    let header = header.ok_or("no Favorites")?;
    let shown = run_until(LONG, || {
        button(&header, "Download").is_ok_and(|button| button.get_visible())
    });
    check(shown, "no download button in Favorites")?;
    button(&header, "Download")?.emit_clicked();
    let came = run_until(LONG, || here() == ["s1", "t1", "t2"]);
    check(came, format!("Favorites: {:?}", here()))?;

    // The server has no star: t2 goes, t1 is still in the playlist.
    main.sync_now();
    let went = run_until(LONG, || here() == ["s1", "t1"]);
    check(went, format!("without the star: {:?}", here()))?;

    music.set(|state| state.playlist = vec!["s1".into(), "s2".into()]);
    main.sync_playlists();
    let follows = run_until(LONG, || here() == ["s1", "s2"]);
    check(follows, format!("a changed playlist: {:?}", here()))?;

    // On a metered connection a song that left goes, a new one waits.
    crate::quality::set_metered(true);
    music.set(|state| state.playlist = vec!["s1".into(), "t2".into()]);
    main.sync_playlists();
    let went = run_until(LONG, || here() == ["s1"]);
    run_until(Duration::from_millis(500), || false);
    let waits = here() == ["s1"];
    crate::quality::set_metered(false);
    downloads::go_on();
    let came = run_until(LONG, || here() == ["s1", "t2"]);
    check(went && waits && came, format!("metered: {:?}", here()))?;

    // Gone from the server altogether, a song stays, also before the library
    // knows of it; so does the playlist.
    music.set(|state| {
        state.gone_songs = &["s1"];
        state.playlist = vec!["t2".into()];
        state.scanned = Some(2);
    });
    main.sync_playlists();
    run_until(Duration::from_millis(500), || false);
    let stays = here() == ["s1", "t2"];
    check(stays, format!("gone, not synced yet: {:?}", here()))?;
    main.sync_now();
    run_until(LONG, || !main.is_syncing());
    let stays = run_until(LONG, || downloads::some_only_here(&key)) && here() == ["s1", "t2"];
    check(stays, format!("a song gone from the server: {:?}", here()))?;
    music.set(|state| state.playlist_gone = true);
    main.sync_playlists();
    let gone = run_until(LONG, || {
        let status = downloads::status(&key);
        matches!(status, Some(downloads::Status::Here { gone: true, .. }))
    });
    check(gone && here() == ["s1", "t2"], "a playlist gone")?;
    let marked = || {
        !all(&page, &|widget| {
            let image = widget.downcast_ref::<gtk::Image>();
            image.is_some_and(|image| image.has_css_class("success") && image.get_visible())
        })
        .is_empty()
    };
    check(
        !marked(),
        "a playlist gone from the server has a green mark",
    )?;

    // Opened offline, it shows what is here.
    crate::reconnect::set_offline(true);
    let page = PlaylistPage::new("p", "Evening", None);
    check(songs_of(&page) == ["t2", "s1"], "not shown offline")?;
    crate::reconnect::set_offline(false);
    let page = PlaylistPage::new("p", "Evening", None);
    let shown = songs_of(&page) == ["t2", "s1"];
    check(shown, "not shown before the first connection")?;

    // The login page came by itself (a keyring that cannot be read): the
    // music waits. Log Out takes it.
    main.log_out();
    run_until(Duration::from_millis(300), || false);
    downloads::open(account);
    let kept = run_until(LONG, || here() == ["s1", "t2"]);
    check(kept, "the login page took the downloads")?;
    downloads::log_out();
    let emptied = run_until(LONG, || here().is_empty());
    window.destroy();
    check(emptied, "logging out left files")
}

/// The album page on screen in the Library section, with its songs.
fn open_album(main: &MainView, id: &str) -> Result<crate::album_page::AlbumPage, String> {
    main.imp().views.set_visible_child_name("library");
    let album = subsonic::Album {
        id: id.into(),
        ..album()
    };
    main.open_album_from(main, album);
    let page = || {
        let page = main.imp().library_nav.visible_page();
        let page = page.and_downcast::<crate::album_page::AlbumPage>()?;
        let loaded = page.album_id() == id && page.imp().play_buttons.get().is_some();
        loaded.then_some(page)
    };
    run_until(LONG, || page().is_some());
    page().ok_or_else(|| format!("no page of {id}"))
}

/// Downloads the album, the playlist or the Favorites under `root`.
fn download(root: &impl IsA<gtk::Widget>) -> Outcome {
    let there = |name| button(root, name).is_ok_and(|button| button.get_visible());
    run_until(LONG, || there("Download"));
    button(root, "Download")?.emit_clicked();
    check(
        run_until(LONG, || there("Remove Download")),
        "the download did not come",
    )
}

fn only_downloads_start_without_a_connection() -> Outcome {
    let music = Music::start(&["t1", "s2"]);
    let (window, main) = synced_view(&music)?;
    let player = crate::player::get();
    let account = music.client().server_key();
    for id in ["t2", "s1"] {
        crate::library::set_starred(&account, false, id, true).map_err(|e| e.to_string())?;
    }
    main.refresh_favorites();
    let favorites = main.imp().favorites_header.get().ok_or("no Favorites")?;
    // The playlist comes while another section is on screen.
    music.set(|state| state.delay = Duration::from_millis(400));
    let playlist = open_playlist(&main, &music)?;
    let other = open_album(&main, "al2")?;
    let album = open_album(&main, "al")?;
    let radio = button(&album, "Play Similar Songs")?;
    let ready = || favorites.imp().play_button.is_sensitive() && songs_of(&playlist).len() == 2;
    check(run_until(LONG, ready), "nothing to play online")?;
    music.set(|state| state.delay = Duration::ZERO);

    // Play and Shuffle of the album, the other album, the playlist and the
    // Favorites.
    let on = || -> Vec<(bool, bool)> {
        let of = |page: &crate::album_page::AlbumPage| {
            let buttons = page.imp().play_buttons.get();
            buttons.map_or((false, false), |(play, shuffle)| {
                (play.is_sensitive(), shuffle.is_sensitive())
            })
        };
        let (list, stars) = (playlist.imp(), favorites.imp());
        vec![
            of(&album),
            of(&other),
            (
                list.play_button.is_sensitive(),
                list.shuffle_button.is_sensitive(),
            ),
            (
                stars.play_button.is_sensitive(),
                stars.shuffle_button.is_sensitive(),
            ),
        ]
    };
    let (yes, no) = ((true, true), (false, false));
    crate::reconnect::set_offline(true);
    check(
        on() == [no; 4],
        format!("nothing is downloaded: {:?}", on()),
    )?;
    check(!radio.is_sensitive(), "Radio is on without a connection")?;
    crate::reconnect::set_offline(false);
    check(
        on() == [yes; 4] && radio.is_sensitive(),
        format!("back: {:?}", on()),
    )?;

    download(&album)?;
    crate::reconnect::set_offline(true);
    check(
        on() == [yes, no, yes, yes],
        format!("one album is downloaded: {:?}", on()),
    )?;
    let queued = || -> Vec<String> { player.queue().iter().map(|s| s.id.clone()).collect() };
    for shuffle in [false, true] {
        let list = playlist.imp();
        let button = if shuffle {
            &list.shuffle_button
        } else {
            &list.play_button
        };
        button.emit_clicked();
        check(queued() == ["s2"], format!("the playlist: {:?}", queued()))?;
        let stars = favorites.imp();
        let button = if shuffle {
            &stars.shuffle_button
        } else {
            &stars.play_button
        };
        button.emit_clicked();
        check(queued() == ["s1"], format!("Favorites: {:?}", queued()))?;
    }

    // An album that plays from what has come of it can still be paused.
    crate::reconnect::set_offline(false);
    other
        .imp()
        .play_buttons
        .get()
        .ok_or("no Play")?
        .0
        .emit_clicked();
    let plays = run_until(LONG, || player.is_playing());
    crate::reconnect::set_offline(true);
    check(
        plays && on()[1] == (true, false),
        format!("Pause of what plays: {plays}, {:?}", on()),
    )?;
    crate::reconnect::set_offline(false);
    check(on() == [yes; 4], format!("back again: {:?}", on()))?;
    player.reset();
    window.destroy();
    Ok(())
}

/// The stars on screen (the album's, its songs', the player's), the radio
/// buttons and Download of the album `page` can be used, or none of them.
fn server_buttons_are(main: &MainView, page: &crate::album_page::AlbumPage, on: bool) -> Outcome {
    let mut buttons = all(main, &|widget| widget.has_css_class("star-button"));
    // The album, its two songs and the player.
    check(buttons.len() == 4, format!("{} stars", buttons.len()))?;
    buttons.push(button(page, "Play Similar Songs")?.upcast());
    buttons.push(button(page, "Download")?.upcast());
    buttons.push(main.imp().start_page.imp().similar_radio.get().upcast());
    let are: Vec<bool> = buttons.iter().map(|b| b.get_sensitive()).collect();
    check(
        are.iter().all(|is| *is == on),
        format!("should be {on} (4 stars, radio, Download, radio on Start): {are:?}"),
    )
}

fn what_needs_the_server_waits_for_the_connection() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    let player = crate::player::get();
    let other = open_album(&main, "al2")?;
    download(&other)?;
    main.imp().library_nav.pop();
    let stars = |main: &MainView| all(main, &|w| w.has_css_class("star-button")).len();
    main.set_now_playing(&crate::now_playing::NowPlaying::new());

    // The connection goes while the album is open and another one plays.
    other
        .imp()
        .play_buttons
        .get()
        .ok_or("no Play")?
        .0
        .emit_clicked();
    let page = open_album(&main, "al")?;
    run_until(LONG, || player.is_playing() && stars(&main) == 4);
    server_buttons_are(&main, &page, true)?;
    crate::reconnect::set_offline(true);
    server_buttons_are(&main, &page, false).map_err(|e| format!("lost: {e}"))?;
    crate::reconnect::set_offline(false);
    server_buttons_are(&main, &page, true).map_err(|e| format!("back: {e}"))?;
    let account = music.client().server_key();
    run_until(LONG, || player.queue_to_save().is_some());
    let (_, queue) = player.queue_to_save().ok_or("no queue")?;
    crate::library::save_queue(&account, &queue).map_err(|e| e.to_string())?;
    player.reset();
    window.destroy();

    // The next start, the server gone.
    let main = MainView::new();
    let window = self::window(&main);
    let card = crate::now_playing::NowPlaying::new();
    main.set_now_playing(&card);
    main.load_cached(account.clone());
    main.show_offline_message("gone");
    let page = open_album(&main, "al")?;
    run_until(LONG, || player.current().is_some() && stars(&main) == 4);
    server_buttons_are(&main, &page, false).map_err(|e| format!("started offline: {e}"))?;
    connect(&main, &music);
    let on = || server_buttons_are(&main, &page, true);
    run_until(LONG, || on().is_ok());
    on().map_err(|e| format!("connected: {e}"))?;

    // The player's star reaches the server, though it was made without it.
    let current = player.current().ok_or("nothing in the player")?.id;
    let star = card.imp().star_slot.child();
    let star = star.and_downcast::<gtk::ToggleButton>();
    let star = star.ok_or("no star in the player")?;
    star.emit_clicked();
    let kept = run_until(LONG, || {
        let song = crate::library::load_song(&account, &current);
        song.is_ok_and(|song| song.is_some_and(|song| song.starred.is_some()))
    });
    player.reset();
    window.destroy();
    check(kept, "the player's star did nothing")
}

fn what_needs_the_server_in_the_menus_waits_for_the_connection() -> Outcome {
    let music = Music::start(&["s1", "s2"]);
    music.set(|state| state.similar = true);
    let (window, main) = synced_view(&music)?;
    crate::similar::check(music.client(), vec!["s1".into()]);
    check(
        run_until(LONG, crate::similar::available),
        "no similar songs",
    )?;
    let songs = crate::library::load_album_songs(&music.client().server_key(), "al");
    let songs = songs.map_err(|e| e.to_string())?;
    let player = crate::player::get();
    player.play(
        music.client(),
        songs.into(),
        0,
        crate::player::QueueOf::Songs,
    );
    let split = main.imp().queue_split.get();
    split.set_show_sidebar(true);
    let queue = split.sidebar().ok_or("no queue")?;
    let playlist = open_playlist(&main, &music)?;
    let menus = |root: &gtk::Widget| all(root, &|w| w.tooltip_text().as_deref() == Some("More"));
    let of_song = |root: &gtk::Widget| {
        let in_row = |w: &gtk::Widget| {
            w.ancestor(crate::song_row::SongRow::static_type())
                .is_some()
        };
        menus(root)
            .into_iter()
            .find(in_row)
            .and_downcast::<gtk::Button>()
    };
    let of_any = [
        "Add to Favorites",
        "Add to Playlist…",
        "Download",
        "Play Similar",
    ];
    let of_playlist = ["Move Down", "Remove from Playlist"];
    let lists = [
        ("the queue", queue, of_any.to_vec()),
        (
            "a playlist",
            playlist.upcast(),
            [&of_any[..], &of_playlist].concat(),
        ),
    ];
    for (name, list, needing) in lists {
        run_until(LONG, || of_song(&list).is_some());
        let more = of_song(&list).ok_or_else(|| format!("{name}: no menu"))?;
        more.emit_clicked();
        let open = || all(&list, &|w| w.is::<gtk::PopoverMenu>() && w.is_visible());
        run_until(LONG, || !open().is_empty());
        let on = |on: bool| -> Outcome {
            for text in &needing {
                let items: Vec<bool> = open()
                    .iter()
                    .flat_map(|popover| all(popover, &|w| w.is::<gtk::Label>()))
                    .filter_map(|label| label.downcast::<gtk::Label>().ok())
                    .filter(|label| label.text() == *text)
                    .map(|label| label.is_sensitive())
                    .collect();
                check(
                    items == [on],
                    format!("{name}, {text}: {items:?}, not {on}"),
                )?;
            }
            Ok(())
        };
        on(true)?;
        crate::reconnect::set_offline(true);
        let offline = on(false);
        crate::reconnect::set_offline(false);
        offline?;
        on(true)?;
        for popover in open() {
            popover.set_visible(false);
        }
    }
    player.reset();
    window.destroy();
    Ok(())
}

fn the_queue_items_of_a_menu_follow_the_connection() -> Outcome {
    let music = Music::start(&["s1"]);
    let (window, main) = synced_view(&music)?;
    let page = open_album(&main, "al")?;
    let player = crate::player::get();
    player.reset();
    let act = |song: &str, action: &str| -> Outcome {
        let menu = song_menu(&page, song)?;
        let done = menu.activate_action(action, None);
        menu.popdown();
        run_until(LONG, || !menu.is_mapped());
        done.map_err(|e| e.to_string())
    };
    act("Song s1", "song.download")?;
    let came = || crate::downloads::file("s1").is_some_and(|file| file.exists());
    check(run_until(LONG, came), "s1 did not come")?;

    // Play Next and Add to Queue in the menu of `song`: as it opens offline,
    // and once the connection is back under it.
    let offline_then_back = |song: &str| -> Result<[bool; 4], String> {
        crate::reconnect::set_offline(true);
        let menu = song_menu(&page, song);
        let on = |menu: &gtk::PopoverMenu, text: &str| {
            all(menu, &|w| w.is::<gtk::Label>() && w.is_mapped())
                .into_iter()
                .filter_map(|label| label.downcast::<gtk::Label>().ok())
                .any(|label| label.text() == text && label.is_sensitive())
        };
        let both = |menu: &gtk::PopoverMenu| [on(menu, "Play Next"), on(menu, "Add to Queue")];
        let offline = menu.as_ref().map(both);
        crate::reconnect::set_offline(false);
        let ([next, last], menu) = (offline.map_err(Clone::clone)?, menu?);
        let [next_back, last_back] = both(&menu);
        menu.popdown();
        run_until(LONG, || !menu.is_mapped());
        Ok([next, last, next_back, last_back])
    };
    // With nothing in the queue both would play the song at once.
    let empty = offline_then_back("Song s2")?;
    check(
        empty == [false, false, true, true],
        format!("s2, no queue: {empty:?}"),
    )?;
    let here = offline_then_back("Song s1")?;
    check(here == [true; 4], format!("s1, no queue: {here:?}"))?;

    // A queue takes any song at its end: it is passed over until it can play.
    act("Song s1", "song.play-next")?;
    let queued = offline_then_back("Song s2")?;
    check(
        queued == [false, true, true, true],
        format!("s2, a queue: {queued:?}"),
    )?;
    crate::reconnect::set_offline(true);
    let added = act("Song s2", "song.add-to-queue").and_then(|()| act("Song s1", "song.play-next"));
    crate::reconnect::set_offline(false);
    added?;
    let ids: Vec<String> = player.queue().iter().map(|song| song.id.clone()).collect();
    check(ids == ["s1", "s1", "s2"], format!("the queue: {ids:?}"))?;
    player.reset();
    window.destroy();
    Ok(())
}

fn a_downloaded_playlist_plays_after_an_offline_start() -> Outcome {
    let music = Music::start(&["s1", "t1"]);
    let (window, main) = synced_view(&music)?;
    let page = open_playlist(&main, &music)?;
    run_until(LONG, || !songs_of(&page).is_empty());
    download(&page)?;
    window.destroy();
    let player = crate::player::get();
    player.reset();

    // The next start, the server gone.
    let main = MainView::new();
    let window = self::window(&main);
    main.load_cached(music.client().server_key());
    main.show_offline_message("gone");
    main.imp().views.set_visible_child_name("playlists");
    let section = main.imp().playlists_page.get();
    let listed = run_until(LONG, || section.badge_number() == 1);
    check(listed, "the Playlists section is empty")?;
    let grid = main.imp().playlists_grid.get();
    let play = button(&grid, "Play")?;
    check(play.is_sensitive(), "its Play is off")?;
    play.emit_clicked();
    check(
        run_until(LONG, || player.is_playing()) && player.queue().len() == 2,
        "its Play does nothing",
    )?;
    player.reset();
    // Retry is on its way to the server.
    main.show_connecting();
    play.emit_clicked();
    let plays = run_until(LONG, || player.is_playing());
    check(plays, "its Play does nothing while Vumi connects")?;
    player.reset();
    main.show_offline_message("gone");

    let card = all(&grid, &|widget| widget.has_css_class("playlist-card"));
    let card = card.into_iter().next().and_downcast::<gtk::Button>();
    card.ok_or("no card")?.emit_clicked();
    let nav = main.imp().views.child_by_name("playlists");
    let nav = nav.and_downcast::<adw::NavigationView>().ok_or("no list")?;
    let page = nav.visible_page().and_downcast::<PlaylistPage>();
    let page = page.ok_or("the card opens nothing")?;
    let shown = run_until(LONG, || songs_of(&page) == ["s1", "t1"]);
    check(shown, format!("on its page: {:?}", songs_of(&page)))?;
    page.imp().play_button.emit_clicked();
    let plays = run_until(LONG, || player.is_playing());
    player.reset();
    // In Downloads its row fits one line at 360 px: no number of songs.
    main.imp().views.set_visible_child_name("downloads");
    let row = || {
        let section = main.imp().downloads_page.child();
        let rows = all(&section, &|widget| widget.is::<adw::ActionRow>());
        let row = rows.into_iter().next().and_downcast::<adw::ActionRow>();
        row.and_then(|row| row.subtitle()).map(String::from)
    };
    run_until(LONG, || row().is_some());
    let text = row().unwrap_or_default();
    window.destroy();
    check(plays, "Play on its page does nothing")?;
    check(
        text.starts_with("Playlist · ") && text.matches('·').count() == 1,
        format!("its row: {text}"),
    )
}

fn a_page_stays_in_place_during_a_download() -> Outcome {
    let music = Music::start(&["s1", "t1"]);
    let (window, main) = synced_view(&music)?;
    let account = music.client().server_key();
    crate::library::set_starred(&account, false, "s2", true).map_err(|e| e.to_string())?;
    main.refresh_favorites();
    let stays = |name: &str, page: &gtk::Widget, parts: &[gtk::Widget]| -> Outcome {
        let there = |name| button(page, name).is_ok_and(|button| button.is_mapped());
        check(run_until(LONG, || there("Download")), "no Download")?;
        // The page has slid in.
        run_until(Duration::from_millis(700), || false);
        let places = || -> Vec<_> {
            let bounds = parts.iter().map(|part| part.compute_bounds(&window));
            bounds
                .map(|b| b.map(|b| (b.x(), b.y(), b.width())))
                .collect()
        };
        let before = places();
        music.set(|state| state.delay = Duration::from_millis(400));
        button(page, "Download")?.emit_clicked();
        let coming = run_until(LONG, || there("Cancel Download"));
        run_until(Duration::from_millis(200), || false);
        let (during, still) = (places(), there("Cancel Download"));
        let bars = all(page, &|widget| {
            widget.is_mapped() && widget.is::<gtk::ProgressBar>()
        });
        let drawn = bars.iter().filter_map(|bar| bar.first_child());
        let drawn: Vec<_> = drawn.map(|t| (t.width(), t.height())).collect();
        music.set(|state| state.delay = Duration::ZERO);
        let done = run_until(LONG, || there("Remove Download"));
        run_until(Duration::from_millis(200), || false);
        let after = places();
        check(coming && still && done, format!("{name}: no download"))?;
        check(
            drawn
                .iter()
                .any(|(width, height)| *width >= 100 && *height > 0),
            format!("{name}: no progress bar: {drawn:?}"),
        )?;
        check(
            before == during && before == after,
            format!("{name}: {before:?}, {during:?}, {after:?}"),
        )
    };
    let album = open_album(&main, "al2")?;
    let parts = [
        album.imp().tracks.get().upcast(),
        button(&album, "Shuffle")?.upcast(),
    ];
    stays("the album", album.upcast_ref(), &parts)?;
    main.imp().views.set_visible_child_name("favorites");
    let header = main.imp().favorites_header.get().ok_or("no Favorites")?;
    let parts = [
        header.clone().upcast(),
        header.imp().play_button.get().upcast(),
    ];
    stays("Favorites", header.upcast_ref(), &parts)?;
    window.set_content(None::<&gtk::Widget>);
    let page = PlaylistPage::new("p", "Evening", Some(music.client()));
    window.set_content(Some(&page));
    let loaded = run_until(LONG, || !songs_of(&page).is_empty());
    check(loaded, "no playlist")?;
    let parts = [
        page.imp().header.get().upcast(),
        page.imp().play_button.get().upcast(),
        page.imp().results.get().upcast(),
    ];
    stays("the playlist", page.upcast_ref(), &parts)?;
    window.destroy();
    Ok(())
}

fn a_note_shows_above_the_bar() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    let notes = crate::toasts_of(&main).ok_or("no notes")?;
    let mini = crate::mini_player::MiniPlayer::new();
    main.set_mini_player(&mini);
    crate::keep_toasts_above_bar(&notes, &main);
    let songs = crate::library::load_album_songs(&music.client().server_key(), "al");
    let songs = songs.map_err(|e| e.to_string())?;
    let player = crate::player::get();
    let client = music.client();
    player.play(client, songs.into(), 0, crate::player::QueueOf::Songs);
    let settings = gtk::Settings::default().ok_or("no settings")?;
    let dpi = settings.gtk_xft_dpi();
    let normal = if dpi > 0 { dpi } else { 96 * 1024 };

    // How far a note is from the bar (None: from the bottom of the window).
    let gap = |bar: Option<&gtk::Widget>| -> Result<f32, String> {
        notes.dismiss_all();
        let note = || {
            let mut child = notes.first_child();
            while let Some(widget) = child {
                if notes.child().as_ref() != Some(&widget) {
                    return Some(widget);
                }
                child = widget.next_sibling();
            }
            None
        };
        run_until(LONG, || note().is_none());
        crate::toast(&main, "Lower quality to save data");
        run_until(Duration::from_millis(900), || false);
        let note = note().ok_or("no note")?.compute_bounds(&notes);
        let note = note.ok_or("a note without a place")?;
        let edge = match bar {
            Some(bar) => bar.compute_bounds(&notes).ok_or("no bar")?.y(),
            None => notes.height() as f32,
        };
        Ok(edge - (note.y() + note.height()))
    };
    let mut gaps = Vec::new();
    let wide = gap(None)?;
    window.set_default_size(360, 700);
    let narrow = run_until(LONG, || window.width() == 360 && main.bar_height() > 0);
    for percent in [100, 150, 200] {
        settings.set_gtk_xft_dpi(normal * percent / 100);
        gaps.push(gap(Some(mini.upcast_ref()))?);
    }
    settings.set_property("gtk-xft-dpi", dpi);
    main.imp().queue_split.set_show_sidebar(true);
    let over_queue = gap(None)?;
    main.imp().queue_split.set_show_sidebar(false);
    let above = gap(Some(mini.upcast_ref()))?;
    player.reset();
    let without = gap(None)?;
    window.destroy();
    check(narrow, "no bar in the narrow window")?;
    gaps.push(above);
    check(
        gaps.iter().all(|gap| (6.0..=18.0).contains(gap)),
        format!("from the bar: {gaps:?}"),
    )?;
    check(
        wide == without && wide == over_queue && wide > 0.0,
        format!("from the bottom: wide {wide}, no bar {without}, queue {over_queue}"),
    )
}

/// Whether a question is open over `window`.
fn asks(window: &adw::Window) -> bool {
    run_until(Duration::from_secs(2), || {
        let dialog = window.visible_dialog();
        dialog.is_some_and(|dialog| dialog.is::<adw::AlertDialog>())
    })
}

fn stopping_a_download_asks_about_the_only_copy() -> Outcome {
    use crate::download_store::{Key, Kind};
    use crate::downloads;
    let music = Music::start(&["s1", "t1"]);
    music.set(|state| state.scanned = Some(1));
    let (window, main) = synced_view(&music)?;
    download(&open_album(&main, "al")?)?;

    // Of the playlist one song is here, the other does not come.
    music.set(|state| state.down = |endpoint| endpoint == "stream");
    let page = open_playlist(&main, &music)?;
    run_until(LONG, || !songs_of(&page).is_empty());
    button(&page, "Download")?.emit_clicked();
    let key = Key::new(Kind::Playlist, "p");
    let coming = || {
        let status = downloads::status(&key);
        matches!(
            status,
            Some(downloads::Status::Coming {
                here: 1,
                all: 2,
                complete: false,
                ..
            })
        )
    };
    let began = run_until(LONG, coming);
    check(began, format!("{:?}", downloads::status(&key)))?;

    music.set(|state| {
        state.gone_songs = &["s1"];
        state.playlist = vec!["t1".into()];
        state.scanned = Some(2);
    });
    main.sync_now();
    let only_here = run_until(LONG, || downloads::some_only_here(&key)) && coming();
    check(only_here, format!("{:?}", downloads::status(&key)))?;
    button(&page, "Cancel Download")?.emit_clicked();
    let text = answer_dialog(&window, "cancel")?;
    run_until(Duration::from_millis(300), || false);
    let kept = coming();
    button(&page, "Cancel Download")?.emit_clicked();
    answer_dialog(&window, "remove")?;
    let removed = run_until(LONG, || downloads::status(&key).is_none());
    window.destroy();
    check(text.contains("no longer on the server"), text)?;
    check(
        kept && removed,
        format!("Cancel kept it: {kept}, Remove took it: {removed}"),
    )
}

fn a_download_is_made_and_removed_with_the_keyboard() -> Outcome {
    let music = Music::start(&["s1"]);
    let (window, main) = synced_view(&music)?;
    let account = music.client().server_key();
    crate::library::set_starred(&account, false, "t1", true).map_err(|e| e.to_string())?;
    main.refresh_favorites();
    let favorites = main
        .imp()
        .views
        .child_by_name("favorites")
        .ok_or("no Favorites")?;
    let album: gtk::Widget = open_album(&main, "al")?.upcast();
    for (section, page) in [
        ("library", album),
        ("playlists", open_playlist(&main, &music)?.upcast()),
        ("favorites", favorites),
    ] {
        main.imp().views.set_visible_child_name(section);
        let ready = run_until(LONG, || {
            button(&page, "Download")
                .is_ok_and(|button| button.is_mapped() && button.is_sensitive())
        });
        check(ready, format!("{section}: no Download"))?;
        let stays = |what: &str| {
            check(
                button(&page, what).is_ok_and(|button| button.has_focus()),
                format!("{section}, {what}: the focus is on {:?}", focus(&window)),
            )
        };
        let has = |what: &str| run_until(LONG, || button(&page, what).is_ok());
        tab_to(&window, &button(&page, "Download")?)?;
        press(gdk::Key::Return);
        check(
            has("Remove Download"),
            format!("{section}: Enter did not download"),
        )?;
        stays("Remove Download")?;
        press(gdk::Key::space);
        check(asks(&window), format!("{section}: Space asked nothing"))?;
        press(gdk::Key::Escape);
        let closed = run_until(LONG, || window.visible_dialog().is_none());
        check(closed, format!("{section}: Esc left the question"))?;
        stays("Remove Download")?;
        press(gdk::Key::space);
        check(asks(&window), format!("{section}: no second question"))?;
        press(gdk::Key::Tab);
        press(gdk::Key::Return);
        check(has("Download"), format!("{section}: Enter did not remove"))?;
        run_until(LONG, || window.visible_dialog().is_none());
        stays("Download")?;

        // Without a connection it cannot come back: the button is off.
        press(gdk::Key::Return);
        check(
            has("Remove Download"),
            format!("{section}: no second download"),
        )?;
        crate::reconnect::set_offline(true);
        press(gdk::Key::space);
        check(asks(&window), format!("{section}: no question offline"))?;
        press(gdk::Key::Tab);
        press(gdk::Key::Return);
        let off = run_until(LONG, || {
            button(&page, "Download").is_ok_and(|button| !button.is_sensitive())
        });
        run_until(Duration::from_millis(500), || false);
        crate::reconnect::set_offline(false);
        check(
            off && focus(&window).is_some(),
            format!("{section}: off {off}, the focus is lost"),
        )?;
    }
    window.destroy();
    Ok(())
}

fn the_keyboard_stays_in_downloads_after_a_removal() -> Outcome {
    let music = Music::start(&["s1"]);
    let (window, main) = synced_view(&music)?;
    download(&open_album(&main, "al")?)?;
    download(&open_album(&main, "al2")?)?;
    let page = open_playlist(&main, &music)?;
    run_until(LONG, || !songs_of(&page).is_empty());
    download(&page)?;
    main.imp().views.set_visible_child_name("downloads");
    let section = main.imp().downloads_page.get().child();
    run_until(LONG, || {
        button(&section, "Remove Download").is_ok_and(|button| button.is_mapped())
    });
    tab_to(&window, &button(&section, "Remove Download")?)?;
    for left in [2, 1, 0] {
        press(gdk::Key::space);
        check(asks(&window), format!("{left} left: no question"))?;
        press(gdk::Key::Tab);
        press(gdk::Key::Return);
        let removed = run_until(LONG, || crate::downloads::entries().len() == left);
        run_until(Duration::from_millis(500), || false);
        let focus = focus(&window);
        let there = focus.as_ref().is_some_and(|focus| {
            focus.is_mapped()
                && (left == 0 || (focus.is::<gtk::Button>() && focus.is_ancestor(&section)))
        });
        check(
            removed && there,
            format!("{left} left: removed {removed}, the focus is on {focus:?}"),
        )?;
    }
    window.destroy();
    Ok(())
}

/// The menu of the song `title` under `root`, open.
fn song_menu(root: &impl IsA<gtk::Widget>, title: &str) -> Result<gtk::PopoverMenu, String> {
    let is_more = |w: &gtk::Widget| w.tooltip_text().as_deref() == Some("More");
    let of_title = |more: &gtk::Widget| {
        let row = more.parent();
        row.is_some_and(|row| {
            let is_title = |w: &gtk::Widget| {
                w.downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.text() == title)
            };
            !all(&row, &is_title).is_empty()
        })
    };
    let find = || all(root, &is_more).into_iter().find(of_title);
    let open = || {
        let popovers = all(root, &|w| w.is::<gtk::PopoverMenu>() && w.is_mapped());
        popovers.into_iter().next().and_downcast()
    };
    // The answer of the server may put new rows in place of the one clicked.
    for _ in 0..5 {
        run_until(LONG, || find().is_some());
        // The compositor opens a menu for the last key pressed, and not for one
        // pressed in the window of an earlier test.
        press(gdk::Key::Shift_L);
        let more = find().and_downcast::<gtk::Button>();
        more.ok_or_else(|| format!("no menu of {title}"))?
            .emit_clicked();
        if run_until(Duration::from_secs(2), || open().is_some()) {
            break;
        }
    }
    open().ok_or_else(|| format!("the menu of {title} did not open"))
}

/// The items of an open menu, those that are off in brackets; closes it.
fn items(menu: &gtk::PopoverMenu) -> Vec<String> {
    let labels = all(menu, &|w| w.is::<gtk::Label>() && w.is_mapped());
    let items = labels.iter().filter_map(|label| {
        let text = label.downcast_ref::<gtk::Label>()?.text();
        Some(if label.is_sensitive() {
            text.to_string()
        } else {
            format!("({text})")
        })
    });
    let items = items.filter(|text| !text.is_empty()).collect();
    menu.popdown();
    run_until(LONG, || !menu.is_mapped());
    items
}

fn a_song_is_downloaded_by_itself() -> Outcome {
    use crate::download_store::{Key, Kind};
    use crate::downloads;
    let music = Music::start(&["s1"]);
    music.set(|state| state.scanned = Some(1));
    let (window, main) = synced_view(&music)?;
    let page = open_album(&main, "al")?;
    let has = |song: &str, item: Option<&str>| -> Outcome {
        let there = items(&song_menu(&page, song)?);
        let all = [
            "Play Next",
            "Add to Queue",
            "Add to Playlist…",
            "Add to Favorites",
        ];
        let expected: Vec<&str> = all.into_iter().chain(item).collect();
        // What follows is the next section.
        let next = ["Play Similar", "Go to Artist"].contains(&there[expected.len()].as_str());
        check(
            there[..expected.len()] == expected && next,
            format!("{song}: {there:?}, not {item:?}"),
        )
    };
    let act = |song: &str, action: &str| -> Outcome {
        let menu = song_menu(&page, song)?;
        let done = menu.activate_action(action, None);
        menu.popdown();
        run_until(LONG, || !menu.is_mapped());
        done.map_err(|e| e.to_string())
    };
    let singles = || -> Vec<String> {
        let songs = downloads::single_songs();
        songs.into_iter().map(|song| song.id).collect()
    };
    let here = |id: &str| downloads::file(id).is_some_and(|file| file.exists());
    let (one, two) = ("Song s1", "Song s2");

    has(one, Some("Download"))?;
    // One right after the other, and one of them twice.
    act(one, "song.download")?;
    act(two, "song.download")?;
    act(one, "song.download")?;
    let came = run_until(LONG, || here("s1") && here("s2") && singles().len() == 2);
    check(came, format!("single songs: {:?}", singles()))?;
    check(downloads::entries().len() == 1, "more than one row")?;
    has(one, Some("Remove Download"))?;

    act(two, "song.remove-download")?;
    let gone = run_until(LONG, || singles() == ["s1"]);
    check(gone && window.visible_dialog().is_none(), "removing s2")?;
    music.set(|state| state.down = |endpoint| endpoint == "stream");
    act(two, "song.download")?;
    run_until(LONG, || singles().len() == 2);
    has(two, Some("Cancel Download"))?;
    let row = downloads::status(&Key::new(Kind::Songs, ""));
    check(
        matches!(row, Some(downloads::Status::Coming { complete: true, .. })),
        format!("s1 would go without a question: {row:?}"),
    )?;
    act(two, "song.remove-download")?;
    check(run_until(LONG, || singles() == ["s1"]), "cancelling s2")?;
    music.set(|state| state.down = |_| false);

    crate::reconnect::set_offline(true);
    let offline = has(two, Some("(Download)"));
    let removable = has(one, Some("Remove Download"));
    crate::reconnect::set_offline(false);
    // Offline the star is off too.
    let off = |outcome: Outcome, item: &str| {
        outcome.is_err_and(|why| why.contains("(Add to Favorites)") && why.contains(item))
    };
    check(
        off(offline, "\"(Download)\"") && off(removable, "\"Remove Download\""),
        "the menu offline",
    )?;

    // The song comes with the album too: it stays when it goes by itself.
    download(&page)?;
    has(two, None)?;
    act(one, "song.remove-download")?;
    check(run_until(LONG, || singles().is_empty()), "removing s1")?;
    has(one, None)?;
    check(here("s1"), "the album lost its song")?;
    button(&page, "Remove Download")?.emit_clicked();
    answer_dialog(&window, "remove")?;
    check(run_until(LONG, || !here("s1")), "the album stayed")?;

    // Gone from the server: s1 stays and is asked about, s2, which had not
    // come yet, is not waited for.
    act(one, "song.download")?;
    run_until(LONG, || here("s1"));
    music.set(|state| state.down = |endpoint| endpoint == "stream");
    act(two, "song.download")?;
    run_until(LONG, || singles().len() == 2);
    music.set(|state| {
        state.gone_songs = &["s1", "s2"];
        state.scanned = Some(2);
    });
    main.sync_now();
    let left = run_until(LONG, || singles() == ["s1"]);
    check(left, format!("after the sync: {:?}", singles()))?;
    let kinds: Vec<Kind> = downloads::entries().iter().map(|e| e.key.kind).collect();
    check(kinds == [Kind::Songs], format!("{kinds:?}"))?;
    run_until(LONG, || downloads::is_only_copy("s1"));
    act(one, "song.remove-download")?;
    let text = answer_dialog(&window, "remove")?;
    check(text.contains("no longer on the server"), text)?;
    check(run_until(LONG, || !here("s1")), "s1 stayed")?;
    window.destroy();
    Ok(())
}

fn tab_gets_into_a_list_of_songs() -> Outcome {
    let list: crate::results_view::ResultsView = glib::Object::new();
    let window = window(&list);
    let song = |n: usize| subsonic::Song {
        id: n.to_string(),
        title: format!("Song {n}"),
        ..Default::default()
    };
    let songs: Vec<_> = (0..3).map(song).collect();
    // Albums above, as in the search results; then a search finds songs only.
    list.show(&[Arc::new(album())], songs.clone(), None);
    run_until(Duration::from_millis(300), || false);
    list.show(&[], songs, None);
    run_until(Duration::from_millis(300), || false);
    let more = button(&list, "More")?;
    let reached = tab_to(&window, &more);
    window.destroy();
    reached
}

fn single_songs_are_removed_with_the_keyboard() -> Outcome {
    let music = Music::start(&["s1"]);
    let (window, main) = synced_view(&music)?;
    let songs = crate::library::load_album_songs(&music.client().server_key(), "al");
    let mut songs = songs.map_err(|e| e.to_string())?;
    let more = crate::library::load_album_songs(&music.client().server_key(), "al2");
    songs.extend(more.map_err(|e| e.to_string())?);
    songs.truncate(3);
    for song in &songs {
        crate::downloads::add_song(song.clone(), false);
    }
    run_until(LONG, || {
        songs
            .iter()
            .all(|song| crate::downloads::file(&song.id).is_some())
    });
    main.imp().views.set_visible_child_name("downloads");
    let section = main.imp().downloads_page.get().child();
    run_until(LONG, || {
        button(&section, "Remove Download").is_ok_and(|button| button.is_mapped())
    });
    let row = all(&section, &|w| w.is::<adw::ActionRow>());
    let row = row
        .first()
        .and_then(|row| row.downcast_ref::<adw::ActionRow>())
        .ok_or("no row")?;
    check(
        row.title() == "Songs"
            && row
                .subtitle()
                .is_some_and(|text| text.starts_with("3 songs · ")),
        format!("{} {:?}", row.title(), row.subtitle()),
    )?;
    tab_to(&window, row)?;
    press(gdk::Key::Return);
    let list = || {
        let lists = all(&window, &|w| {
            w.is::<crate::results_view::ResultsView>() && w.is_mapped()
        });
        lists.into_iter().next()
    };
    run_until(LONG, || list().is_some());
    let list = list().ok_or("Enter did not open the songs")?;
    run_until(Duration::from_millis(500), || false);
    for left in [2, 1, 0] {
        let on_more =
            || focus(&window).is_some_and(|w| w.tooltip_text().as_deref() == Some("More"));
        for _ in 0..20 {
            if on_more() {
                break;
            }
            press(gdk::Key::Tab);
        }
        check(
            on_more(),
            format!("{left} left: no menu under Tab: {:?}", focus(&window)),
        )?;
        press(gdk::Key::space);
        let chosen = || {
            let widget = focus(&window)?;
            let labels = all(&widget, &|w| w.is::<gtk::Label>());
            Some(labels.first()?.downcast_ref::<gtk::Label>()?.text())
        };
        for _ in 0..10 {
            if chosen().as_deref() == Some("Remove Download") {
                break;
            }
            press(gdk::Key::Down);
        }
        check(
            chosen().as_deref() == Some("Remove Download"),
            format!("{left} left: {:?}", chosen()),
        )?;
        press(gdk::Key::Return);
        let removed = run_until(LONG, || crate::downloads::single_songs().len() == left);
        run_until(Duration::from_millis(500), || false);
        let focus = focus(&window);
        let there = focus
            .as_ref()
            .is_some_and(|focus| focus.is_mapped() && focus.is_ancestor(&list) == (left > 0));
        check(
            removed && there,
            format!("{left} left: removed {removed}, the focus is on {focus:?}"),
        )?;
    }
    window.destroy();
    Ok(())
}

fn remove_all_takes_the_music_of_another_account_too() -> Outcome {
    use crate::downloads;
    let before = Music::start(&["s1"]);
    let (window, main) = synced_view(&before)?;
    download(&open_album(&main, "al")?)?;
    let file = downloads::file("s1").ok_or("no file")?;
    main.log_out();
    window.destroy();

    // The next account has nothing: the row still tells of the other's.
    let music = Music::start(&["s1"]);
    let (window, main) = synced_view(&music)?;
    check(
        downloads::entries().is_empty() && file.exists(),
        "the music did not wait",
    )?;
    let dialog = crate::preferences::Preferences::new(&main);
    dialog.present(Some(&main));
    let row = dialog.imp().downloads_row.get();
    let remove = dialog.imp().remove_downloads.get();
    let told = run_until(LONG, || remove.is_sensitive() && remove.is_mapped());
    let size = row.subtitle().unwrap_or_default();
    check(
        told && size != glib::format_size(0),
        format!("Downloads: {size}"),
    )?;

    tab_to(&window, &remove)?;
    press(gdk::Key::space);
    check(asks(&window), "Remove All did not ask")?;
    press(gdk::Key::Escape);
    let back = run_until(LONG, || remove.has_focus());
    check(back && file.exists(), "Esc did not lead back to Remove All")?;
    press(gdk::Key::Return);
    check(asks(&window), "Remove All did not ask again")?;
    press(gdk::Key::Tab);
    press(gdk::Key::Return);
    let removed = run_until(LONG, || !file.exists() && !remove.is_sensitive());
    run_until(Duration::from_millis(500), || false);
    let size = row.subtitle().unwrap_or_default();
    let focus = focus(&window);
    let next = dialog.imp().covers_row.get();
    let kept = focus.as_ref() == Some(next.upcast_ref());
    dialog.force_close();
    window.destroy();
    check(
        removed && size == glib::format_size(0),
        format!("removed {removed}, {size} left"),
    )?;
    check(kept, format!("the focus is on {focus:?}"))
}

/// "al" has a song of Rock and one of Jazz, "al2" one of "rock".
fn two_genres(song: &str) -> &'static [&'static str] {
    match song {
        "s1" => &["Rock"],
        "s2" => &["Jazz", "Rock"],
        "t1" => &["rock"],
        _ => &[],
    }
}

fn genre_names(main: &MainView) -> Vec<(String, usize)> {
    let genres = main.imp().genres.borrow();
    let genres = genres.iter();
    genres
        .map(|genre| (genre.name.clone(), genre.albums.len()))
        .collect()
}

fn open_genre(main: &MainView, name: &str) -> Result<GenrePage, String> {
    let nav = main
        .imp()
        .genres_grid
        .ancestor(adw::NavigationView::static_type());
    let nav = nav
        .and_downcast::<adw::NavigationView>()
        .ok_or("no section")?;
    main.imp().views.set_visible_child_name("genres");
    main.open_genre_from(&main.imp().genres_grid.get(), name);
    nav.visible_page()
        .and_downcast()
        .ok_or_else(|| format!("no page of {name}"))
}

fn genres_is_there_while_the_library_has_genres() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    let section = main.imp().genres_page.get();
    run_until(Duration::from_millis(300), || false);
    check(!section.is_visible(), "no genres, but the section is there")?;
    music.set(|state| state.genres = two_genres);
    main.sync_now();
    let there = run_until(LONG, || section.is_visible());
    check(there, "the genres came, but not the section")?;
    let wanted = [("Jazz".to_string(), 1), ("Rock".to_string(), 2)];
    check(
        genre_names(&main) == wanted,
        format!("{:?}", genre_names(&main)),
    )?;
    check(section.badge_number() == 2, "another number beside it")?;

    // The album's genre leads to its page, in the section the album is in.
    let album = open_album(&main, "al2")?;
    let details = album.imp().details.get();
    check(
        details.label().contains("title=\"rock\">rock</a>"),
        format!("no link: {}", details.label()),
    )?;
    details.emit_by_name::<bool>("activate-link", &[&""]);
    let page = main
        .imp()
        .library_nav
        .visible_page()
        .and_downcast::<GenrePage>();
    let genre = page.map(|page| page.genre());
    check(
        genre.as_deref() == Some("Rock"),
        format!("it leads to {genre:?}"),
    )?;

    let views = main.imp().views.get();
    views.set_visible_child_name("genres");
    music.set(|state| state.genres = |_| &[]);
    main.sync_now();
    let gone = run_until(LONG, || !section.is_visible());
    check(gone, "the genres are gone, but not the section")?;
    let shown = views.visible_child_name();
    check(
        shown.as_ref().is_some_and(|name| name != "genres"),
        format!("{shown:?} is on screen"),
    )?;
    window.destroy();
    Ok(())
}

fn a_genre_counts_and_shuffles_its_own_songs() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| state.genres = two_genres);
    let (window, main) = synced_view(&music)?;
    run_until(LONG, || genre_names(&main).len() == 2);
    let page = open_genre(&main, "Rock")?;
    let shuffle = page.imp().shuffle_button.get();
    check(
        run_until(LONG, || shuffle.is_sensitive()),
        "nothing to shuffle",
    )?;
    let details = page.imp().details.label();
    check(
        details == "2 albums · 3 songs",
        format!("it says {details}"),
    )?;
    let player = crate::player::get();
    let queued = || {
        let mut ids: Vec<String> = player.queue().iter().map(|s| s.id.clone()).collect();
        ids.sort();
        ids
    };
    shuffle.emit_clicked();
    run_until(LONG, || queued().len() == 3);
    check(
        queued() == ["s1", "s2", "t1"],
        format!("it plays {:?}", queued()),
    )?;

    crate::reconnect::set_offline(true);
    check(!shuffle.is_sensitive(), "on with nothing downloaded")?;
    crate::reconnect::set_offline(false);
    check(shuffle.is_sensitive(), "off when the server is back")?;
    download(&open_album(&main, "al2")?)?;
    crate::reconnect::set_offline(true);
    check(shuffle.is_sensitive(), "off with a song downloaded")?;
    main.imp().views.set_visible_child_name("genres");
    shuffle.emit_clicked();
    run_until(LONG, || queued().len() == 1);
    check(
        queued() == ["t1"],
        format!("offline it plays {:?}", queued()),
    )?;
    let jazz = open_genre(&main, "Jazz")?;
    run_until(Duration::from_millis(300), || false);
    let off = !jazz.imp().shuffle_button.is_sensitive();
    check(off, "on with no song of the genre downloaded")?;
    crate::reconnect::set_offline(false);
    player.reset();
    window.destroy();
    Ok(())
}

fn random_songs_come_from_what_can_play() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = main_view(&music);
    let button = button(&main, "Play Random Songs")?;
    check(!button.is_sensitive(), "on before there is a song")?;
    check(run_until(LONG, || button.is_sensitive()), "never on")?;
    let player = crate::player::get();
    let queued = || {
        let mut ids: Vec<String> = player.queue().iter().map(|s| s.id.clone()).collect();
        ids.sort();
        ids
    };
    main.imp().views.set_visible_child_name("start");
    button.emit_clicked();
    run_until(LONG, || queued().len() == 4);
    check(
        queued() == ["s1", "s2", "t1", "t2"],
        format!("it plays {:?}", queued()),
    )?;

    crate::reconnect::set_offline(true);
    check(!button.is_sensitive(), "on with nothing downloaded")?;
    crate::reconnect::set_offline(false);
    download(&open_album(&main, "al2")?)?;
    crate::reconnect::set_offline(true);
    check(button.is_sensitive(), "off with an album downloaded")?;
    main.imp().views.set_visible_child_name("start");
    button.emit_clicked();
    run_until(LONG, || queued().len() == 2);
    check(
        queued() == ["t1", "t2"],
        format!("offline it plays {:?}", queued()),
    )?;
    crate::reconnect::set_offline(false);
    player.reset();
    window.destroy();
    Ok(())
}

fn a_year_plays_what_is_downloaded() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    download(&open_album(&main, "al2")?)?;
    main.imp().views.set_visible_child_name("start");
    let tuner = main.imp().start_page.imp().tuner.get();
    let play = tuner.imp().play_button.get();
    run_until(LONG, || tuner.year().is_some());
    crate::reconnect::set_offline(true);
    tuner.set_year(2001);
    check(!play.is_sensitive(), "on with nothing downloaded")?;
    tuner.set_year(2003);
    check(play.is_sensitive(), "off with an album downloaded")?;
    crate::reconnect::set_offline(false);
    tuner.set_year(2001);
    check(play.is_sensitive(), "off with the server")?;
    window.destroy();

    // The next start, the server gone.
    let main = MainView::new();
    let window = self::window(&main);
    main.load_cached(music.client().server_key());
    main.show_offline_message("gone");
    main.imp().views.set_visible_child_name("start");
    let tuner = main.imp().start_page.imp().tuner.get();
    run_until(LONG, || tuner.year().is_some());
    tuner.set_year(2003);
    let play = tuner.imp().play_button.get();
    let on = run_until(LONG, || play.is_sensitive());
    check(on, "off after a start without the server")?;
    play.emit_clicked();
    let player = crate::player::get();
    let plays = run_until(LONG, || player.is_playing());
    let mut queued: Vec<String> = player.queue().iter().map(|s| s.id.clone()).collect();
    queued.sort();
    player.reset();
    window.destroy();
    check(
        plays && queued == ["t1", "t2"],
        format!("playing {plays}: {queued:?}"),
    )
}

fn a_genre_page_scrolls_as_one_page() -> Outcome {
    let (window, main, albums) = albums_grid(120)?;
    let page = GenrePage::new("Rock", &albums, "", None);
    let nav = main.imp().library_nav.get();
    nav.push(&page);
    let imp = page.imp();
    let (place, bar) = (imp.scroller.vadjustment(), imp.bar.get());
    let settle = || {
        run_until(Duration::from_millis(400), || false);
    };
    let all_there = run_until(LONG, || {
        imp.grid.model().is_some_and(|m| m.n_items() == 120)
    });
    check(all_there, "the grid did not fill")?;
    settle();
    let cards = || all(&imp.grid.get(), &|widget| widget.is::<AlbumCard>());
    let top = |widget: &gtk::Widget| {
        widget
            .compute_bounds(&imp.scroller.get())
            .map(|bounds| bounds.y())
    };
    let name_label = imp.name.get();
    let name: gtk::Widget = name_label.clone().upcast();
    check(!bar.shows_title(), "the name is there twice")?;
    let (name_at, card_at) = (top(&name), cards().first().and_then(top));

    // The header and the albums move together, and the bar takes the name.
    place.set_value(60.0);
    settle();
    let moved = |from: Option<f32>, to: Option<f32>| from.zip(to).map(|(from, to)| from - to);
    let by = (
        moved(name_at, top(&name)),
        moved(card_at, cards().first().and_then(top)),
    );
    check(
        by == (Some(60.0), Some(60.0)),
        format!("they moved by {by:?}"),
    )?;
    place.set_value(150.0);
    settle();
    check(bar.shows_title(), "the name is nowhere")?;

    // To the very end: the last album is on screen, whole.
    place.set_value(place.upper());
    settle();
    let last = all(&imp.grid.get(), &|widget| {
        widget
            .downcast_ref::<AlbumCard>()
            .is_some_and(|card| title(card) == "Album 119")
    });
    let end = last
        .first()
        .and_then(|card| card.compute_bounds(&imp.scroller.get()));
    let end = end.map(|bounds| bounds.y() + bounds.height());
    let height = imp.scroller.height() as f32;
    check(
        end.is_some_and(|end| end <= height && end > height - 60.0),
        format!("the last album ends at {end:?} of {height}"),
    )?;

    // Back from an album: where it was.
    let far = place.value() - 700.0;
    place.set_value(far);
    settle();
    nav.push(&crate::album_page::AlbumPage::new(
        &album(),
        None,
        Vec::new(),
    ));
    settle();
    nav.pop();
    settle();
    check(
        place.value() == far,
        format!("{far} became {}", place.value()),
    )?;

    // The keyboard: Home brings the first row and the header back, and what
    // has the focus is on screen after every key. Under a tall header the grid
    // takes its rows below the window for visible: it does not move itself.
    name_label.set_label(&"Rock ".repeat(20));
    imp.grid.child_focus(gtk::DirectionType::TabForward);
    press(gdk::Key::End);
    settle();
    press(gdk::Key::Home);
    settle();
    check(
        place.value() == 0.0,
        format!("Home goes to {}", place.value()),
    )?;
    for step in 0..6 {
        press(gdk::Key::Down);
        settle();
        let bounds = focus(&window).and_then(|f| f.compute_bounds(&imp.scroller.get()));
        let seen = bounds.is_some_and(|b| b.y() >= -1.0 && b.y() + b.height() <= height + 1.0);
        check(
            seen,
            format!("after {} keys: {bounds:?} of {height}", step + 1),
        )?;
    }
    window.destroy();
    Ok(())
}

fn an_artist_page_is_like_an_albums() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| (state.with_covers, state.cover_side) = (true, 320));
    let nav = adw::NavigationView::new();
    let window = window(&nav);
    let page = ArtistPage::new("ar", "Artist", Some(music.client()), LocalArtist::default());
    nav.push(&page);
    let imp = page.imp();
    // The server has no photo: the first album gives the page its colour.
    let tint = || imp.backdrop.get()?.imp().color.get();
    check(
        run_until(LONG, || tint().is_some()),
        "the page has no colour",
    )?;
    for (width, above) in [(1000, false), (360, true)] {
        window.set_default_size(width, 800);
        run_until(LONG, || window.width() == width);
        run_until(Duration::from_millis(300), || false);
        let bounds = |widget: &gtk::Widget| widget.compute_bounds(&page).ok_or("no bounds");
        let (photo, name) = (
            bounds(imp.avatar.upcast_ref())?,
            bounds(imp.name.upcast_ref())?,
        );
        check(
            (photo.y() + photo.height() <= name.y()) == above,
            format!("{width} px: the photo {photo:?}, the name {name:?}"),
        )?;
        let cards = all(&imp.albums.get(), &|widget| widget.is::<AlbumCard>());
        let card = cards
            .first()
            .and_then(|card| card.downcast_ref::<AlbumCard>());
        let cover = bounds(card.ok_or("no album")?.imp().cover.upcast_ref())?;
        let heading = imp.albums_section.first_child().ok_or("no heading")?;
        let heading = bounds(&heading)?;
        check(
            (cover.x() - heading.x()).abs() <= 1.0,
            format!(
                "{width} px: Albums at {}, its covers at {}",
                heading.x(),
                cover.x()
            ),
        )?;
    }
    window.destroy();
    Ok(())
}

fn an_artists_name_is_said_once() -> Outcome {
    let music = Music::start(&[]);
    let nav = adw::NavigationView::new();
    let window = window(&nav);
    window.set_default_size(400, 400);
    let page = ArtistPage::new("ar", "Artist", Some(music.client()), LocalArtist::default());
    nav.push(&page);
    let imp = page.imp();
    let place = imp.scroller.vadjustment();
    let loaded = run_until(LONG, || !imp.album_list.borrow().is_empty());
    check(loaded, "the artist did not load")?;
    run_until(Duration::from_millis(300), || false);
    check(!imp.bar.shows_title(), "the name is there twice")?;
    place.set_value(place.upper());
    run_until(Duration::from_millis(300), || false);
    check(imp.bar.shows_title(), "the name is nowhere")?;
    place.set_value(0.0);
    check(!imp.bar.shows_title(), "the name stays in the bar")?;
    window.destroy();
    Ok(())
}

/// The bar over what `page` shows.
fn bar_of(page: &impl IsA<gtk::Widget>) -> Result<adw::HeaderBar, String> {
    let bars = all(page, &|widget| widget.is::<adw::HeaderBar>());
    let bar = bars.into_iter().next().and_downcast();
    bar.ok_or("no bar".into())
}

fn an_albums_name_is_said_once() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    window.set_default_size(400, 400);
    let page = open_album(&main, "al")?;
    run_until(Duration::from_millis(500), || false);
    let bar = bar_of(&page)?;
    let title: gtk::Widget = page.imp().title.get().upcast();
    let scroller = title.ancestor(gtk::ScrolledWindow::static_type());
    let scroller = scroller
        .and_downcast::<gtk::ScrolledWindow>()
        .ok_or("no scroller")?;
    let place = scroller.vadjustment();
    check(!bar.shows_title(), "the name is there twice")?;
    let bounds = title.compute_bounds(&scroller).ok_or("no title")?;
    place.set_value(f64::from(bounds.y() + bounds.height() - 4.0));
    check(!bar.shows_title(), "the large name is still on screen")?;
    place.set_value(f64::from(bounds.y() + bounds.height() + 4.0));
    check(bar.shows_title(), "the name is nowhere")?;
    place.set_value(0.0);
    check(!bar.shows_title(), "the name stays in the bar")?;
    window.destroy();
    Ok(())
}

fn a_playlists_name_is_said_once() -> Outcome {
    let music = Music::start(&["s1"]);
    let (window, main) = main_view(&music);
    let page = open_playlist(&main, &music)?;
    run_until(Duration::from_millis(300), || false);
    let shown = page.imp().name.is_mapped() && !bar_of(&page)?.shows_title();
    window.destroy();
    check(shown, "the name is there twice")
}

fn favorites_name_is_said_once() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    main.imp().views.set_visible_child_name("favorites");
    main.refresh_favorites();
    run_until(Duration::from_millis(500), || false);
    let results = main.imp().favorites.get();
    let bar = bar_of(&main.imp().favorites_toolbar.get())?;
    check(bar.shows_title(), "without favorites the name is nowhere")?;

    let songs: Vec<subsonic::Song> = (0..100)
        .map(|n| subsonic::Song {
            id: format!("f{n}"),
            title: format!("Song {n}"),
            starred: Some("2026-01-01T00:00:00Z".into()),
            ..Default::default()
        })
        .collect();
    crate::library::save_songs(&music.client().server_key(), &songs).map_err(|e| e.to_string())?;
    main.refresh_favorites();
    let there = run_until(LONG, || results.songs().is_some_and(|s| s.len() == 100));
    check(there, "no favorites")?;
    run_until(Duration::from_millis(300), || false);
    check(!bar.shows_title(), "the name is there twice")?;
    let place = results.imp().songs_list.vadjustment();
    let place = place.ok_or("the list does not scroll")?;
    for far in [400.0, 4000.0] {
        place.set_value(far);
        run_until(Duration::from_millis(300), || false);
        check(bar.shows_title(), format!("the name is nowhere at {far}"))?;
    }
    place.set_value(0.0);
    run_until(Duration::from_millis(300), || false);
    check(!bar.shows_title(), "the name stays in the bar")?;
    window.destroy();
    Ok(())
}

fn letters_come_with_thirty_genres() -> Outcome {
    let (window, main, albums) = albums_grid(1)?;
    let letters = main.imp().genres_letters.get();
    for (count, wanted) in [(29, false), (30, true), (29, false)] {
        let genres = (0..count).map(|n| crate::genres::GenreItem {
            name: format!("Genre {n:02}"),
            albums: albums.clone(),
        });
        main.show_genres(genres.collect());
        check(
            letters.is_visible() == wanted,
            format!("letters with {count} genres: {}", !wanted),
        )?;
    }
    window.destroy();
    Ok(())
}

/// Genres in the Genres section, each with albums of these covers.
fn show_genres_of(main: &MainView, genres: &[Vec<String>]) {
    let genres = genres.iter().enumerate().map(|(n, covers)| {
        let album = |cover: &String| {
            Arc::new(subsonic::Album {
                cover_art: Some(cover.clone()),
                ..album()
            })
        };
        crate::genres::GenreItem {
            name: format!("Genre {n:03}"),
            albums: covers.iter().map(album).collect(),
        }
    });
    main.show_genres(genres.collect());
    main.imp().views.set_visible_child_name("genres");
}

/// The colours in the four corners of the cover `picture` shows.
fn corners(picture: &gtk::Picture) -> Option<[[u8; 3]; 4]> {
    let texture = picture.paintable().and_downcast::<gdk::Texture>()?;
    let (width, height) = (texture.width() as usize, texture.height() as usize);
    let mut pixels = vec![0; width * height * 4];
    texture.download(&mut pixels, width * 4);
    let at = |x: usize, y: usize| {
        let pixel = &pixels[(y * width + x) * 4..];
        [pixel[2], pixel[1], pixel[0]]
    };
    let (right, bottom) = (width - 1, height - 1);
    Some([at(0, 0), at(right, 0), at(0, bottom), at(right, bottom)])
}

fn colour(cover: &str) -> [u8; 3] {
    let [r, g, b, ..] = md5::compute(cover).0;
    [r, g, b]
}

fn four_covers_only_where_they_differ() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| state.cover_side = 64);
    let (window, main) = synced_view(&music)?;
    let genres = [
        &["a", "b", "c", "d"][..],
        &["a", "b", "c", "a-1", "b-1", "c-1"],
        &["a-1", "a-2", "b", "a", "c", "b-1", "d"],
        &["d", "c"],
        &["b"],
    ];
    let ids = genres.map(|ids| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>());
    show_genres_of(&main, &ids);
    let grid = main.imp().genres_grid.get();
    let covers = || -> Vec<Option<[[u8; 3]; 4]>> {
        let cards = crate::genres::cards::<GenreCard>(&grid);
        cards.map(|card| corners(&card.imp().cover)).collect()
    };
    run_until(LONG, || {
        covers().len() == 5 && covers().iter().all(Option::is_some)
    });
    let wanted = [
        ["a", "b", "c", "d"],
        ["a"; 4],
        ["a", "b", "c", "d"],
        ["d"; 4],
        ["b"; 4],
    ];
    let wanted = wanted.map(|corners| Some(corners.map(colour)));
    check(
        covers() == wanted,
        format!("{:?}, not {wanted:?}", covers()),
    )?;
    window.destroy();
    Ok(())
}

fn a_cover_of_many_asks_no_more_than_it_must() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| {
        state.cover_side = 64;
        state.gone_covers = &["gone"];
    });
    crate::covers::set_server(music.client().server_key());
    let covers = || music.state.lock().expect("the server's state").covers;
    let owner = gtk::Picture::new();
    let load = |ids: &[&str], wanted: &Rc<Cell<bool>>| {
        let ids = ids.iter().map(|id| id.to_string()).collect();
        let (client, wanted) = (Some(music.client()), wanted.clone());
        let wants = move |_: &gtk::Picture| wanted.get();
        crate::tiled_cover::load_for(&owner, client, ids, 64, wants, |owner, texture| {
            crate::covers::show(owner, texture.as_ref());
        });
    };
    let wanted = Rc::new(Cell::new(true));
    for _ in 0..2 {
        crate::covers::show(&owner, None);
        load(&["a", "gone", "b"], &wanted);
        let made = run_until(LONG, || owner.paintable().is_some());
        check(made, "no cover without the one the server has not got")?;
    }
    check(covers() == 3, format!("3 covers, asked {} times", covers()))?;

    // The card leaves the screen while the first of four comes.
    music.set(|state| state.delay = Duration::from_millis(300));
    load(&["c", "d", "e", "f"], &wanted);
    run_until(Duration::from_millis(100), || false);
    wanted.set(false);
    run_until(Duration::from_millis(1500), || false);
    check(
        covers() == 4,
        format!("off the screen it asked {} times", covers() - 3),
    )
}

fn a_genre_page_has_a_cover() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| state.cover_side = 320);
    let album = |cover: &&str| {
        Arc::new(subsonic::Album {
            cover_art: Some(cover.to_string()),
            ..album()
        })
    };
    let albums: Vec<_> = ["a", "b", "c", "d"].iter().map(album).collect();
    let page = GenrePage::new("Rock", &albums, "", None);
    let nav = adw::NavigationView::new();
    nav.push(&page);
    let window = window(&nav);
    let imp = page.imp();
    let tint = || imp.backdrop.get().and_then(|layer| layer.imp().color.get());
    // The server answers later.
    page.set_client(music.client());
    for covers in [["a", "b", "c", "d"], ["b"; 4]] {
        let wanted = covers.map(colour);
        run_until(LONG, || corners(&imp.cover) == Some(wanted));
        check(
            corners(&imp.cover) == Some(wanted),
            format!("{:?}", corners(&imp.cover)),
        )?;
        check(tint().is_some(), "the page has no colour")?;
        page.update(&albums[1..2]);
    }
    page.update(&[]);
    let none = || imp.cover.paintable().is_none() && tint().is_none();
    check(run_until(LONG, none), "a cover of no album")?;
    window.destroy();
    Ok(())
}

fn genres_off_the_screen_give_covers_back() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| state.cover_side = 64);
    let (window, main) = synced_view(&music)?;
    let genres: Vec<Vec<String>> = (0..300).map(|n| vec![format!("c{n}")]).collect();
    show_genres_of(&main, &genres);
    let grid = main.imp().genres_grid.get();
    // Of the cards on screen, and of the others: how many, and how many with a cover.
    let covers = || {
        let mut counts = [(0, 0); 2];
        for card in crate::genres::cards::<GenreCard>(&grid) {
            let Some(place) = card.compute_bounds(&grid) else {
                continue;
            };
            let on_screen = place.y() < grid.height() as f32 && place.y() + place.height() > 0.0;
            let count = &mut counts[usize::from(!on_screen)];
            count.0 += 1;
            count.1 += usize::from(card.imp().cover.paintable().is_some());
        }
        counts
    };
    let right = || {
        let [(shown, with), (others, kept)] = covers();
        shown > 6 && with == shown && others > 90 && kept <= shown + 12
    };
    let now = |when: &str| {
        run_until(LONG, right);
        check(
            right(),
            format!("{when}: on screen and off it {:?}", covers()),
        )
    };
    now("at first")?;
    let place = grid.vadjustment().ok_or("the grid does not scroll")?;
    for share in [0.3, 0.9, 0.5] {
        place.set_value(place.upper() * share);
        now(&format!("at {share}"))?;
    }
    main.imp().views.set_visible_child_name("library");
    let none = || covers().iter().all(|(_, with)| *with == 0);
    check(run_until(LONG, none), format!("hidden: {:?}", covers()))?;
    main.imp().views.set_visible_child_name("genres");
    now("back again")?;
    window.destroy();
    Ok(())
}

/// What the grid's card with the keyboard says first, and its place.
fn card_in_use(window: &adw::Window, grid: &gtk::GridView) -> Option<(String, f32)> {
    let cell = focus(window).filter(|cell| cell.parent().as_ref() == Some(grid.upcast_ref()))?;
    let labels = all(&cell, &|widget| {
        widget.is_mapped()
            && widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.label().contains(' '))
    });
    let label = labels.first()?.downcast_ref::<gtk::Label>()?.label();
    Some((label.into(), cell.compute_bounds(grid)?.y()))
}

fn a_letter_takes_the_keyboard_to_its_first_card() -> Outcome {
    let main = MainView::new();
    let window = window(&main);
    // 26 letters, eight cards each: M is far below the first screen.
    let names = || ('A'..='Z').flat_map(|letter| (0..8).map(move |n| format!("{letter} {n}")));
    let album = |name: String| {
        Arc::new(subsonic::Album {
            id: name.clone(),
            artist_id: Some(format!("ar-{name}")),
            artist: Some(name.clone()),
            name,
            ..Default::default()
        })
    };
    let albums: Vec<_> = names().map(album).collect();
    main.show_albums(albums.clone());
    let genres = names()
        .zip(&albums)
        .map(|(name, album)| crate::genres::GenreItem {
            name,
            albums: vec![album.clone()],
        });
    main.show_genres(genres.collect());

    let imp = main.imp();
    let sections = [
        ("artists", imp.artists_grid.get(), imp.artists_letters.get()),
        ("genres", imp.genres_grid.get(), imp.genres_letters.get()),
    ];
    for (section, grid, letters) in sections {
        imp.views.set_visible_child_name(section);
        run_until(Duration::from_millis(500), || false);
        let button = |letter: &str| {
            let found = all(&letters, &|widget| {
                widget
                    .downcast_ref::<gtk::Button>()
                    .is_some_and(|button| button.label().as_deref() == Some(letter))
            });
            found
                .into_iter()
                .next()
                .ok_or(format!("{section}: no {letter}"))
        };
        for (letter, key) in [("M", gdk::Key::Return), ("C", gdk::Key::space)] {
            let button = button(letter)?;
            button.grab_focus();
            window.set_focus_visible(true);
            press(key);
            let first = format!("{letter} 0");
            run_until(Duration::from_secs(2), || {
                card_in_use(&window, &grid).is_some_and(|(name, _)| name == first)
            });
            run_until(Duration::from_millis(200), || false);
            let card = card_in_use(&window, &grid);
            check(
                card.as_ref()
                    .is_some_and(|(name, y)| *name == first && (0.0..40.0).contains(y)),
                format!("{section}: after {letter} the keyboard is at {card:?}"),
            )?;
            press(gdk::Key::Right);
            let next = card_in_use(&window, &grid).map(|(name, _)| name);
            check(
                next == Some(format!("{letter} 1")),
                format!("{section}: Right goes to {next:?}"),
            )?;
            press(gdk::Key::Tab);
            let next = card_in_use(&window, &grid).map(|(name, _)| name);
            check(
                next == Some(format!("{letter} 2")),
                format!("{section}: Tab goes to {next:?}"),
            )?;
        }
        // The mouse leaves the keyboard where it is.
        let button = button("T")?;
        button.grab_focus();
        button.emit_by_name::<()>("clicked", &[]);
        run_until(Duration::from_millis(500), || false);
        check(
            button.has_focus(),
            format!("{section}: a click took the keyboard"),
        )?;
    }
    window.destroy();
    Ok(())
}

fn a_sync_without_its_albums_does_not_count() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| state.scanned = Some(1));
    let database = |sql: &str| {
        crate::library::with_connection(|conn| conn.execute_batch(sql)).map_err(|e| e.to_string())
    };
    database(
        "CREATE TRIGGER fails BEFORE INSERT ON albums BEGIN SELECT RAISE(ABORT, 'no room'); END",
    )?;
    let (window, main) = main_view(&music);
    let ended = run_until(LONG, || !main.is_syncing());
    let shown = main.imp().current.borrow().len();
    database("DROP TRIGGER fails")?;
    let last_scan = crate::library::last_scan(&music.client().server_key());
    window.destroy();
    check(ended && shown == 2, format!("{shown} albums on screen"))?;
    check(
        last_scan == Ok(None),
        format!("synced, says the database: {last_scan:?}"),
    )?;

    // The next start, without another scan on the server.
    let main = MainView::new();
    let window = self::window(&main);
    main.load_cached(music.client().server_key());
    connect(&main, &music);
    run_until(LONG, || !main.is_syncing());
    let albums = crate::library::load_albums(&music.client().server_key());
    window.destroy();
    let albums = albums.map_err(|e| e.to_string())?.len();
    check(albums == 2, format!("then {albums} albums in the library"))
}

/// The notes on screen in `root` that say `text`.
fn notes(root: &impl IsA<gtk::Widget>, text: &str) -> usize {
    let notes = all(root, &|widget| {
        let label = widget.downcast_ref::<gtk::Label>();
        label.is_some_and(|label| label.is_mapped() && label.label() == text)
    });
    notes.len()
}

fn a_failed_sync_says_so_once_if_asked_for() -> Outcome {
    let failed = "Could not update the library";
    let music = Music::start(&[]);
    music.set(|state| state.down = |endpoint| endpoint == "search3");
    let main = MainView::new();
    let overlay = adw::ToastOverlay::new();
    overlay.set_child(Some(&main));
    // Preferences are looked for in a window of the program's kind.
    let window = adw::ApplicationWindow::builder()
        .default_width(1100)
        .default_height(800)
        .content(&overlay)
        .build();
    window.present();
    connect(&main, &music);
    let synced = || run_until(LONG, || !main.is_syncing());
    let said = || run_until(Duration::from_secs(1), || notes(&window, failed) > 0);
    let by_itself = synced() && !said();
    check(by_itself, "a sync that nobody asked for has a note")?;

    main.sync_now();
    check(synced() && said(), "Ctrl+R says nothing")?;
    main.sync_now();
    synced();
    // The first note makes room for the second: none is left once that goes.
    run_until(Duration::from_secs(1), || false);
    check(notes(&window, failed) == 1, "the note went away")?;
    let note = || all(&overlay, &|widget| widget.css_name() == "toast");
    let close = |note: &gtk::Widget| {
        let buttons = all(note, &|widget| widget.is::<gtk::Button>());
        let button = buttons.into_iter().last().and_downcast::<gtk::Button>();
        button.map(|button| button.emit_clicked())
    };
    note().first().and_then(close).ok_or("no note to close")?;
    let gone = run_until(Duration::from_secs(1), || note().is_empty());
    run_until(Duration::from_millis(500), || false);
    check(gone && note().is_empty(), "the same note comes again")?;

    let preferences = crate::preferences::Preferences::new(&main);
    preferences.present(Some(&window));
    run_until(LONG, || preferences.is_mapped());
    main.sync_now();
    synced();
    let there = run_until(LONG, || notes(&preferences, failed) == 1);
    let covered = !note().is_empty();
    preferences.force_close();
    window.destroy();
    check(there, "Preferences say nothing")?;
    check(!covered, "a note under Preferences")
}

/// Pages that ask the server just before it goes: their answers, an error, come
/// once it is back.
fn a_page_that_waited_loads_with_the_connection() -> Outcome {
    let music = Music::start(&["s1"]);
    let (window, main) = synced_view(&music)?;
    music.set(|state| {
        state.down = |_| true;
        state.delay = Duration::from_millis(1500);
    });
    let page = crate::album_page::AlbumPage::new(&album(), Some(music.client()), Vec::new());
    main.imp().library_nav.push(&page);
    main.open_artist_from(&main, "ar", "Artist", Some(music.client()));
    let artist = main.imp().library_nav.visible_page();
    let artist = artist.and_downcast::<ArtistPage>().ok_or("no artist")?;
    let playlist = open_playlist(&main, &music)?;
    run_until(Duration::from_millis(300), || false);
    main.show_offline_message("gone");
    music.set(|state| {
        state.down = |_| false;
        state.delay = Duration::ZERO;
    });
    connect(&main, &music);
    run_until(Duration::from_millis(2500), || false);
    let shown = [
        ("the album", page.imp().rows.borrow().len() == 2, {
            let part = page.imp().tracks_stack.visible_child_name();
            part.as_deref() == Some("error")
        }),
        (
            "the artist",
            artist.imp().albums.first_child().is_some(),
            artist.imp().error_status.is_visible(),
        ),
        (
            "the playlist",
            songs_of(&playlist) == ["s1"],
            playlist.imp().error_status.is_visible(),
        ),
    ];
    window.destroy();
    for (page, content, error) in shown {
        check(
            content && !error,
            format!("{page}: its content {content}, an error {error}"),
        )?;
    }
    Ok(())
}

/// The songs of the album "long".
fn long_songs(music: &Music) -> Vec<subsonic::Song> {
    let client = music.client();
    let album = crate::runtime().block_on(async move { client.album("long").await });
    album.expect("the album").song
}

fn an_album_opened_offline_keeps_its_place() -> Outcome {
    let music = Music::start(&[]);
    let album = subsonic::Album {
        id: "long".into(),
        name: "Album long".into(),
        artist: Some("Artist".into()),
        artist_id: Some("ar".into()),
        ..Default::default()
    };
    let page = crate::album_page::AlbumPage::new(&album, None, long_songs(&music));
    let nav = adw::NavigationView::new();
    let window = window(&nav);
    nav.push(&page);
    let rows = || page.imp().rows.borrow().len();
    check(run_until(LONG, || rows() == 60), "not all rows")?;
    run_until(Duration::from_millis(500), || false);
    let row = |index: usize| {
        let rows = all(&page, &|widget| widget.has_css_class("track"));
        rows.get(index).cloned().ok_or("no row")
    };
    row(40)?.grab_focus();
    press(gdk::Key::Down);
    let place = page.imp().scroller.vadjustment();
    let at = |index: usize| row(index).map(|row| row.has_focus());
    // Scrolled on with the mouse, the row with the keyboard still in view.
    place.set_value(place.value() - 60.0);
    run_until(Duration::from_millis(200), || false);
    let before = place.value();
    check(at(41)? && before > 500.0, format!("the start: {before}"))?;

    page.set_client(music.client());
    run_until(Duration::from_millis(1000), || false);
    let (after, keyboard) = (place.value(), at(41)?);
    let (rows, connected) = (rows(), page.imp().client.borrow().is_some());
    window.destroy();
    check(rows == 60 && connected, format!("{rows} rows"))?;
    check(keyboard, "the keyboard is lost")?;
    check(
        after == before,
        format!("scrolled from {before} to {after}"),
    )
}

fn an_artist_opened_offline_keeps_the_keyboard() -> Outcome {
    let music = Music::start(&[]);
    let local = LocalArtist {
        albums: vec![album(), album()],
        picture: None,
    };
    let page = ArtistPage::new("ar", "Artist", None, local);
    let nav = adw::NavigationView::new();
    let window = window(&nav);
    nav.push(&page);
    let card = || page.imp().albums.last_child();
    run_until(LONG, || card().is_some_and(|card| card.is_mapped()));
    let before = card().ok_or("no card")?;
    tab_to(&window, &before)?;
    // Gone again before it has answered.
    music.set(|state| state.down = |_| true);
    page.set_client(music.client());
    run_until(Duration::from_millis(500), || false);
    music.set(|state| state.down = |_| false);
    page.set_client(music.client());
    let shown = || page.imp().album_list.borrow().first().cloned();
    let loaded = run_until(LONG, || shown().is_some_and(|album| album.year.is_some()));
    run_until(Duration::from_millis(200), || false);
    let keyboard = card().is_some_and(|card| card.has_focus());
    window.destroy();
    check(loaded, "the server's albums did not come")?;
    check(keyboard, "the keyboard is lost")
}

/// What the server answers once the password was changed.
const REFUSED: (&str, &str) = (
    "200 OK",
    r#"{"subsonic-response":{"status":"failed","version":"1.16.1","error":{"code":40,"message":"Wrong username or password"}}}"#,
);

/// Answers that say nothing about the password, most of them from a proxy.
const NOT_REFUSED: [(&str, &str); 5] = [
    ("401 Unauthorized", "<html>Log in</html>"),
    ("403 Forbidden", REFUSED.1),
    ("500 Internal Server Error", REFUSED.1),
    ("200 OK", "<html>Log in</html>"),
    (
        "200 OK",
        r#"{"subsonic-response":{"status":"failed","version":"1.16.1","error":{"code":0,"message":"busy"}}}"#,
    ),
];

fn only_a_refused_login_asks_for_the_password() -> Outcome {
    let music = Music::start(&[]);
    let (window, main) = synced_view(&music)?;
    let attempts = Rc::new(Cell::new(0));
    let made = attempts.clone();
    main.set_reconnect(move |_| made.set(made.get() + 1));
    let ask = |answer: (&'static str, &'static str)| {
        music.set(|state| state.instead = Some(answer));
        main.server_lost();
        run_until(LONG, || !main.imp().checking.get());
        attempts.get()
    };
    for answer in NOT_REFUSED {
        let attempts = ask(answer);
        check(attempts == 0, format!("{} asks for the password", answer.0))?;
    }
    let attempts = ask(REFUSED);
    window.destroy();
    check(
        attempts == 1,
        format!("a refused login: {attempts} attempts"),
    )
}

fn opening_pages_asks_for_the_password_once() -> Outcome {
    let music = Music::start(&["s1"]);
    music.set(|state| state.with_covers = true);
    let settings = crate::settings();
    let _ = settings.set_string("server-url", &music.url);
    let _ = settings.set_string("username", "user");
    let nav = adw::NavigationView::new();
    let main = MainView::new();
    let login = crate::login_page::LoginPage::new(&nav, &settings, &main);
    crate::set_reconnect(&nav, &login, &main);
    crate::watch_connection(&main);
    nav.push(&main);
    let window = window(&nav);
    let connect_again = || {
        music.set(|state| state.instead = None);
        nav.replace(&[main.clone().upcast()]);
        connect(&main, &music);
        run_until(LONG, || !main.is_syncing());
        run_until(Duration::from_millis(300), || false);
    };
    let at_login = || nav.visible_page().as_ref() == Some(login.upcast_ref());
    let times = Rc::new(Cell::new(0));
    let replaced = times.clone();
    nav.connect_replaced(move |_| replaced.set(replaced.get() + 1));

    let open_album = || {
        main.open_album_from(&main, album());
        Ok(())
    };
    let open_artist = || {
        main.open_artist_from(&main, "ar", "Artist", Some(music.client()));
        Ok(())
    };
    let playlist = || open_playlist(&main, &music).map(|_| ());
    // The library is searched here: only the covers are the server's.
    let search = || {
        main.search_for("Album");
        Ok(())
    };
    let all_at_once = || {
        open_album()?;
        open_artist()?;
        search()?;
        playlist()
    };
    let ways: [(&str, &dyn Fn() -> Outcome); 5] = [
        ("an album", &open_album),
        ("an artist", &open_artist),
        ("a playlist", &playlist),
        ("a search", &search),
        ("all of them", &all_at_once),
    ];
    let mut outcome = Ok(());
    for (what, open) in ways {
        connect_again();
        times.set(0);
        music.set(|state| {
            state.instead = Some(REFUSED);
            state.pings = 0;
        });
        open()?;
        let asked = run_until(Duration::from_secs(3), at_login);
        run_until(Duration::from_millis(500), || false);
        let pings = music.state.lock().expect("the server's state").pings;
        let times = times.get();
        if (asked, times, pings) != (true, 1, 1) {
            outcome = Err(format!(
                "{what}: login page {asked}, {times} times, {pings} pings"
            ));
            break;
        }
    }
    for answer in NOT_REFUSED {
        connect_again();
        music.set(|state| state.instead = Some(answer));
        all_at_once()?;
        if run_until(Duration::from_millis(700), at_login) {
            outcome = Err(format!("{} leads to the login page", answer.0));
        }
    }
    for key in ["server-url", "username"] {
        settings.reset(key);
    }
    window.destroy();
    outcome
}

fn the_login_page_has_the_keyboard_where_something_is_missing() -> Outcome {
    let nav = adw::NavigationView::new();
    let main = MainView::new();
    let page = crate::login_page::LoginPage::new(&nav, &crate::settings(), &main);
    let imp = page.imp();
    nav.push(&page);
    let window = window(&nav);
    let focus_in = |row: &gtk::Widget| {
        run_until(Duration::from_millis(500), || false);
        let focus = gtk::prelude::GtkWindowExt::focus(&window);
        focus.is_some_and(|focus| focus.is_ancestor(row))
    };
    let first = focus_in(imp.url_row.upcast_ref());
    imp.url_row.set_text("music.example.com");
    imp.user_row.set_text("user");
    let shown_again = || {
        nav.replace(&[main.clone().upcast()]);
        run_until(Duration::from_millis(300), || false);
        nav.replace(&[page.clone().upcast()]);
    };
    shown_again();
    let password = focus_in(imp.password_row.upcast_ref());
    imp.user_row.set_text("");
    shown_again();
    let no_user = focus_in(imp.url_row.upcast_ref());
    window.destroy();
    check(first, "the first login does not start with the address")?;
    check(password, "the password does not have the keyboard")?;
    check(no_user, "without a user the address does not have it")
}

fn a_song_that_failed_for_the_password_says_so() -> Outcome {
    let music = Music::start(&[]);
    let (window, _main) = synced_view(&music)?;
    let player = crate::player::get();
    let songs = crate::library::load_album_songs(&music.client().server_key(), "al");
    let songs: Rc<[subsonic::Song]> = songs.map_err(|e| e.to_string())?.into();
    let fails = |answer: (&'static str, &'static str)| {
        music.set(|state| state.instead = Some(answer));
        let queue = crate::player::QueueOf::Songs;
        player.play(music.client(), songs.clone(), 1, queue);
        run_until(LONG, || player.failure().is_some() && !player.is_checking());
        player.failure().unwrap_or_default()
    };
    let refused = fails(REFUSED);
    let current = player.current().map(|song| song.id);
    let other = fails(("403 Forbidden", ""));
    player.reset();
    window.destroy();
    check(
        refused == "The saved password no longer works",
        format!("refused: {refused}"),
    )?;
    check(current.as_deref() == Some("s2"), "the queue is gone")?;
    check(other == "Could not play the song", format!("403: {other}"))
}

fn start_says_there_is_no_music() -> Outcome {
    let music = Music::start(&[]);
    music.set(|state| {
        state.empty = true;
        state.down = |endpoint| endpoint == "search3";
    });
    let main = MainView::new();
    let window = window(&main);
    // What the button there starts.
    let actions = gio::SimpleActionGroup::new();
    let sync = gio::SimpleAction::new("sync", None);
    let view = main.downgrade();
    sync.connect_activate(move |_, _| {
        if let Some(view) = view.upgrade() {
            view.sync_now();
        }
    });
    actions.add_action(&sync);
    window.insert_action_group("app", Some(&actions));
    let start = main.imp().start_page.get();
    let shown = || start.imp().state.visible_child_name().unwrap_or_default();
    let is = |step: &str, empty: bool| {
        let shown = shown();
        check(
            (shown == "empty") == empty,
            format!("{step}: Start shows {shown}"),
        )
    };
    main.show_connecting();
    is("connecting", false)?;
    connect(&main, &music);
    is("the first sync", false)?;
    run_until(LONG, || !main.is_syncing());
    is("a sync that failed", false)?;
    music.set(|state| state.down = |_| false);
    main.sync_now();
    is("another sync", false)?;
    run_until(LONG, || !main.is_syncing());
    is("a server without music", true)?;
    let sync = all(&start, &|widget| {
        let button = widget.downcast_ref::<gtk::Button>();
        button.is_some_and(|button| button.is_mapped() && button.label().is_some())
    });
    let sync = sync.first().ok_or("no button")?;
    tab_to(&window, sync)?;
    music.set(|state| state.delay = Duration::from_millis(100));
    press(gdk::Key::Return);
    is("a sync from its button", false)?;
    run_until(LONG, || !main.is_syncing());
    run_until(Duration::from_millis(500), || false);
    check(sync.has_focus(), "the button lost the keyboard")?;
    music.set(|state| state.delay = Duration::ZERO);
    main.show_offline_message("gone");
    is("offline", false)?;
    main.show_connecting();
    is("connecting again", false)?;
    connect(&main, &music);
    run_until(LONG, || !main.is_syncing());
    is("connected again", true)?;
    music.set(|state| state.empty = false);
    main.sync_now();
    run_until(LONG, || !main.is_syncing());
    is("with music", false)?;
    window.destroy();
    Ok(())
}

fn a_song_not_available_offline_says_so() -> Outcome {
    let list = glib::Object::new::<crate::results_view::ResultsView>();
    let window = window(&list);
    list.show(&[], long_songs(&Music::start(&[]))[..1].to_vec(), None);
    let row = || {
        let rows = all(&list, &|widget| widget.is::<SongRow>());
        rows.into_iter().next().and_downcast::<SongRow>()
    };
    run_until(LONG, || row().is_some_and(|row| row.is_mapped()));
    let row = row().ok_or("no row")?;
    let said = || {
        let item = row.imp().item.borrow().as_ref()?.upgrade()?;
        Some(item.accessible_label().to_string())
    };
    let connected = said();
    crate::reconnect::set_offline(true);
    let offline = said();
    crate::reconnect::set_offline(false);
    let again = said();
    window.destroy();
    check(
        connected.as_deref() == Some("Song long0, Artist, Album al, 1:00") && again == connected,
        format!("connected: {connected:?}, then {again:?}"),
    )?;
    check(
        offline.as_deref() == Some("Song long0, Artist, Album al, 1:00, not available offline"),
        format!("offline: {offline:?}"),
    )
}
