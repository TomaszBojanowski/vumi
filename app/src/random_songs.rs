//! Songs at random (the button on Start, a genre's Shuffle, "Play This Year"):
//! picked in the background, then played as a list of songs in place of the
//! queue.

use gtk::glib;
use gtk::prelude::*;

/// How many songs such a list has.
pub(crate) const COUNT: usize = 50;

/// Plays what `pick` finds, or shows the note `failed`. `button` waits for the
/// answer; `ready` then says whether it can be used again.
pub(crate) fn play(
    button: &gtk::Button,
    client: Option<subsonic::Client>,
    pick: impl FnOnce() -> rusqlite::Result<Vec<subsonic::Song>> + Send + 'static,
    failed: String,
    ready: impl Fn() -> bool + 'static,
) {
    let command = crate::player::get().start_request();
    let give_focus_back = crate::a11y::keep_focus(button);
    button.set_sensitive(false);
    let button = button.downgrade();
    glib::spawn_future_local(async move {
        let read = crate::runtime().spawn_blocking(pick).await;
        let songs = crate::library::or_log(read).unwrap_or_default();
        let Some(button) = button.upgrade() else {
            return;
        };
        button.set_sensitive(ready());
        give_focus_back();
        // Something else was started meanwhile: this answer is stale.
        let player = crate::player::get();
        if !player.is_current(command) {
            return;
        }
        if songs.is_empty() {
            crate::toast(&button, &failed);
            return;
        }
        player.play(client, songs.into(), 0, crate::player::QueueOf::Songs);
    });
}

/// COUNT of `ids` at random, each once, those that can play now.
pub(crate) fn pick(ids: &[String]) -> Vec<String> {
    let mut can: Vec<&String> = ids
        .iter()
        .filter(|id| crate::downloads::can_play(id))
        .collect();
    fastrand::shuffle(&mut can);
    can.into_iter().take(COUNT).cloned().collect()
}
