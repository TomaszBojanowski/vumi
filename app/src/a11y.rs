//! What a screen reader says for Vumi's own parts. A card or a row says what it
//! is in one name ("Adele, 5 albums"), the states that matter go with it, and
//! pictures that only decorate stay out of it (GNOME's accessibility guidelines).
//!
//! The screen's separators become commas: a voice pauses at a comma, while
//! " • " (between artists, from the server) or " · " (between details) is read
//! as a word or not at all.

use gettextrs::{gettext, pgettext};
use gtk::prelude::*;

use crate::format;

/// For a control under `widget` that turns insensitive while it waits for an
/// answer, which takes the keyboard focus from it. Call this before; what it
/// returns, called once the control can be used again, gives the focus back,
/// unless it went elsewhere meanwhile. A focus that only a click left is not
/// kept: giving it back could scroll the page.
pub(crate) fn keep_focus<W: IsA<gtk::Widget>>(widget: &W) -> impl FnOnce() + use<W> {
    let widget = widget.upcast_ref::<gtk::Widget>();
    let focused = widget
        .root()
        .and_then(|root| root.focus())
        .filter(|focus| focus == widget || focus.is_ancestor(widget))
        // In a text field the typing goes on.
        .filter(|focus| focus.has_visible_focus() || focus.is::<gtk::Text>())
        .map(|focus| focus.downgrade());
    move || {
        if let Some(focus) = focused.and_then(|focus| focus.upgrade())
            && focus.root().is_some_and(|root| root.focus().is_none())
        {
            focus.grab_focus();
        }
    }
}

/// For a control that is about to turn insensitive or go away for good: the
/// keyboard focus, if it is there, goes on as with Tab.
pub(crate) fn pass_focus_on(widget: &impl IsA<gtk::Widget>) {
    if widget.has_focus()
        && let Some(root) = widget.root()
    {
        root.child_focus(gtk::DirectionType::TabForward);
    }
}

/// Whether a song is the player's current one, and how.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Now {
    #[default]
    Not,
    Playing,
    Paused,
}

/// A song row's name: `shown` (all the row shows, joined) and the states that
/// hold, "Água de Beber, Astrud Gilberto, 2:18, playing, favorite".
pub(crate) fn song(shown: &str, now: Now, favorite: bool, can_play: bool) -> String {
    let now = match now {
        // Translators: said by a screen reader after a song's name, "Song,
        // Artist, 2:18, playing"; an adjective for the song.
        Now::Playing => Some(pgettext("song state", "playing")),
        // Translators: as "playing", for the current song while paused.
        Now::Paused => Some(pgettext("song state", "paused")),
        Now::Not => None,
    };
    // Translators: said by a screen reader after a song's name when it is a
    // favourite; an adjective for the song.
    let favorite = favorite.then(|| pgettext("song state", "favorite"));
    // Translators: said by a screen reader after a song's name when the song
    // is not downloaded and there is no connection; an adjective for the song.
    let offline = (!can_play).then(|| pgettext("song state", "not available offline"));
    let states = [now, favorite, offline];
    join(
        [Some(shown)]
            .into_iter()
            .chain(states.iter().map(Option::as_deref))
            .flatten(),
    )
}

/// The position slider's value as a reader says it, "1:23 of 2:18"
/// (seconds).
pub(crate) fn position(seconds: u64, duration: u64) -> String {
    // Translators: a screen reader's text for the position slider of the
    // player, e.g. "1:23 of 2:18".
    gettext("{position} of {duration}")
        .replace("{position}", &format::clock(seconds))
        .replace("{duration}", &format::clock(duration))
}

/// The volume slider's value (0 to 1) as a reader says it, "40%".
pub(crate) fn percent(value: f64) -> String {
    let n = (value.clamp(0.0, 1.0) * 100.0).round() as u32;
    // Translators: a screen reader's text for the volume slider, {n} a whole
    // number from 0 to 100, e.g. "40%".
    // xgettext:no-c-format
    gettext("{n}%").replace("{n}", &n.to_string())
}

/// `text` with the screen's separators as commas.
pub(crate) fn spoken(text: &str) -> String {
    text.replace(" • ", ", ").replace(" · ", ", ")
}

/// The parts of one name, joined by commas, the empty ones left out:
/// "19, Adele".
pub(crate) fn join<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    parts
        .into_iter()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(spoken)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_its_parts_with_commas() {
        assert_eq!(join(["19", "Adele"]), "19, Adele");
        assert_eq!(join(["Adele", "5 albums"]), "Adele, 5 albums");
    }

    #[test]
    fn empty_parts_are_left_out() {
        assert_eq!(join(["Night Songs", ""]), "Night Songs");
        assert_eq!(join(["", " ", "Calm Indie"]), "Calm Indie");
    }

    #[test]
    fn a_song_says_what_it_shows_then_its_states() {
        let shown = join(["Água de Beber", "Astrud Gilberto", "2:18"]);
        assert_eq!(
            song(&shown, Now::Not, false, true),
            "Água de Beber, Astrud Gilberto, 2:18"
        );
        assert_eq!(
            song(&shown, Now::Playing, true, true),
            "Água de Beber, Astrud Gilberto, 2:18, playing, favorite"
        );
        assert_eq!(
            song(&shown, Now::Paused, false, true),
            "Água de Beber, Astrud Gilberto, 2:18, paused"
        );
        assert_eq!(
            song("City Sleep", Now::Not, true, false),
            "City Sleep, favorite, not available offline"
        );
    }

    #[test]
    fn the_sliders_say_times_and_percents() {
        assert_eq!(position(83, 138), "1:23 of 2:18");
        assert_eq!(position(0, 3725), "0:00 of 62:05");
        assert_eq!(percent(0.4), "40%");
        assert_eq!(percent(1.0), "100%");
        assert_eq!(percent(-0.2), "0%");
        assert_eq!(percent(0.666), "67%");
    }

    #[test]
    fn the_screens_separators_are_read_as_commas() {
        assert_eq!(
            join([
                "Adiemus - Songs Of Sanctuary",
                "Adiemus • Karl Jenkins • London Philharmonic Orchestra"
            ]),
            "Adiemus - Songs Of Sanctuary, Adiemus, Karl Jenkins, London Philharmonic Orchestra"
        );
        assert_eq!(
            spoken("Stan Getz • Astrud Gilberto · António Carlos Jobim"),
            "Stan Getz, Astrud Gilberto, António Carlos Jobim"
        );
        // A dot inside a word or a name stays.
        assert_eq!(spoken("Vol. 1·2"), "Vol. 1·2");
    }
}
