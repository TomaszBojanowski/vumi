//! Play on an album's cover: under the pointer, with the keyboard on the card,
//! and on every card once the screen is touched. Its icon follows the player.
//! The button is made when it is first needed: a grid keeps hundreds of cards,
//! and most are never pointed at.

use adw::prelude::*;
use adw::subclass::prelude::ObjectSubclassIsExt;
use gettextrs::gettext;
use gtk::{gdk, glib};
use std::cell::{Cell, OnceCell, RefCell};

use crate::album_card::AlbumCard;
use crate::main_view::MainView;
use crate::start_page::album_in_player;
use crate::{library, player, runtime};

/// What a card keeps of its button.
#[derive(Default)]
pub struct CoverPlay {
    button: OnceCell<gtk::Button>,
    pointed_at: Cell<bool>,
    follows_cell: Cell<bool>,
}

thread_local! {
    /// The screen was touched, and the pointer has not moved since.
    static TOUCH: Cell<bool> = const { Cell::new(false) };
    static CARDS: RefCell<Vec<glib::WeakRef<AlbumCard>>> = const { RefCell::new(Vec::new()) };
}

/// Runs `f` for every card there is.
fn each_card(f: impl Fn(&AlbumCard)) {
    CARDS.with_borrow_mut(|cards| {
        cards.retain(|card| card.upgrade().inspect(&f).is_some());
    });
}

/// Follows the player, and what the user points with in `window`.
pub(crate) fn watch(window: &impl IsA<gtk::Widget>) {
    player::get().connect_changed(|| {
        each_card(|card| {
            if card.imp().play.button.get().is_some() {
                show(card);
            }
        });
    });
    let events = gtk::EventControllerLegacy::new();
    events.set_propagation_phase(gtk::PropagationPhase::Capture);
    events.connect_event(|_, event| {
        let touch = match event.event_type() {
            gdk::EventType::TouchBegin => true,
            gdk::EventType::MotionNotify => event
                .device()
                .is_some_and(|device| device.source() == gdk::InputSource::Touchscreen),
            _ => return glib::Propagation::Proceed,
        };
        if TOUCH.replace(touch) != touch {
            each_card(|card| {
                if card.is_mapped() {
                    show(card);
                }
            });
        }
        glib::Propagation::Proceed
    });
    window.add_controller(events);
}

/// Gives `card`, a new one, its button, for when it is needed.
pub(crate) fn add_to(card: &AlbumCard) {
    CARDS.with_borrow_mut(|cards| cards.push(card.downgrade()));
    let pointer = gtk::EventControllerMotion::new();
    let pointed_at = |card: &AlbumCard, is: bool| {
        card.imp().play.pointed_at.set(is);
        show(card);
    };
    pointer.connect_enter(glib::clone!(
        #[weak]
        card,
        move |_, _, _| pointed_at(&card, true)
    ));
    pointer.connect_leave(glib::clone!(
        #[weak]
        card,
        move |_| pointed_at(&card, false)
    ));
    card.add_controller(pointer);
    // The cell, or the button, around the card has the keyboard. Not before the
    // card is shown: until it has a parent too, a reference to it from here would
    // be its last (it is floating, and glib-rs sinks it).
    card.connect_map(|card| {
        let new = !card.imp().play.follows_cell.replace(true);
        if let Some(cell) = card.parent().filter(|_| new) {
            let card = card.downgrade();
            cell.connect_state_flags_changed(move |cell, before| {
                let now = cell.state_flags();
                if let Some(card) = card.upgrade()
                    && now & KEYBOARD != before & KEYBOARD
                {
                    show(&card);
                }
            });
        }
        show(card);
    });
}

const KEYBOARD: gtk::StateFlags = gtk::StateFlags::FOCUSED.union(gtk::StateFlags::FOCUS_VISIBLE);

/// Shows the button of `card`, or hides it, as the album and the user are now.
/// Hidden it still takes clicks: on its way from the cover to the button the
/// pointer leaves the card for a moment, and a quick click would get through.
pub(crate) fn show(card: &AlbumCard) {
    let play = &card.imp().play;
    // Only of a card on screen: see add_to.
    let cell = card.is_mapped().then(|| card.parent()).flatten();
    let keyboard = cell.is_some_and(|cell| cell.state_flags().contains(KEYBOARD));
    let shown = play.pointed_at.get() || TOUCH.get() || keyboard;
    if !shown && play.button.get().is_none() {
        return;
    }
    let button = play.button.get_or_init(|| {
        let button = new_button(card);
        card.imp().layers.add_overlay(&button);
        button
    });
    let playing = album_in_player().is_some_and(|(id, playing)| playing && card.shows_album(&id));
    let (icon, text) = if playing {
        ("media-playback-pause-symbolic", gettext("Pause"))
    } else {
        ("media-playback-start-symbolic", gettext("Play"))
    };
    button.set_icon_name(icon);
    button.set_tooltip_text(Some(&text));
    if shown {
        button.add_css_class("shown");
    } else {
        button.remove_css_class("shown");
    }
}

/// Not for the keyboard: a cell with something to focus in it would not take the
/// focus itself. Ctrl+Enter does the same (play_focused).
fn new_button(card: &AlbumCard) -> gtk::Button {
    let button = gtk::Button::builder()
        .halign(gtk::Align::End)
        .valign(gtk::Align::End)
        .focusable(false)
        .css_classes(["osd", "circular", "cover-play"])
        .build();
    button.connect_clicked(glib::clone!(
        #[weak]
        card,
        move |_| play(&card)
    ));
    button
}

/// Ctrl+Enter: the album whose card has the keyboard.
pub(crate) fn play_focused(window: &impl IsA<gtk::Window>) {
    let focus = GtkWindowExt::focus(window);
    if let Some(card) = focus.and_then(|cell| cell.first_child()).and_downcast() {
        play(&card);
    }
}

/// Plays the album of `card` from its first song, or pauses it and goes on.
fn play(card: &AlbumCard) {
    let Some(album) = card.album_id() else {
        return;
    };
    if album_in_player().is_some_and(|(id, _)| id == album) {
        player::get().toggle_pause();
        return;
    }
    let of = player::QueueOf::Album(album.clone());
    play_albums(card, vec![album], false, of);
}

/// Plays the songs of the albums `ids` one album after another, or in a random
/// order (`shuffle`), as `of`. `asked`: the widget the user pressed, or its page.
pub(crate) fn play_albums(
    asked: &impl IsA<gtk::Widget>,
    ids: Vec<String>,
    shuffle: bool,
    of: player::QueueOf,
) {
    let Some(main) = MainView::of(asked) else {
        return;
    };
    let player = player::get();
    let (server, client) = (main.server_key(), main.client());
    let command = player.start_request();
    glib::spawn_future_local(async move {
        let read = runtime()
            .spawn_blocking(move || library::load_songs_by_album(&server, &ids))
            .await;
        let mut songs = Vec::new();
        for (id, mut of_album) in library::or_log(read).unwrap_or_default() {
            // The first sync has the albums before the songs.
            if let Some(client) = client.clone().filter(|_| of_album.is_empty()) {
                let asked = runtime()
                    .spawn(async move { client.album(&id).await })
                    .await;
                of_album = match asked {
                    Ok(Ok(album)) => album.song,
                    Ok(Err(e)) => {
                        eprintln!("Could not fetch the album: {e}");
                        crate::reconnect::answer_failed(&e);
                        crate::toast(&main, &crate::error_note(&e));
                        return;
                    }
                    Err(_) => return,
                };
            }
            songs.append(&mut of_album);
        }
        if player.is_current(command) {
            player::play_list(client, songs.into(), shuffle, of);
        }
    });
}
