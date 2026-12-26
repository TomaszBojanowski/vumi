//! Lower quality ("Lower Quality" in Preferences): which songs the server is
//! asked to make smaller, and whether the connection is metered.

use gtk::gio::prelude::*;
use std::cell::Cell;

/// The bit rate of lower quality, in kbps: about 1 MB per minute.
pub(crate) const LOWER: u32 = 128;

thread_local! {
    static METERED: Cell<bool> = const { Cell::new(false) };
}

/// Whether the network is metered now (set by the app).
pub(crate) fn set_metered(metered: bool) {
    METERED.with(|m| m.set(metered));
}

pub(crate) fn is_metered() -> bool {
    METERED.with(Cell::get)
}

/// The bit rate to stream `song` in; None: the original file.
pub(crate) fn of_stream(song: &subsonic::Song) -> Option<u32> {
    let settings = crate::settings();
    let lower = settings.boolean("lower-quality-streaming")
        || (is_metered() && settings.boolean("lower-quality-metered"));
    (lower && can_be_lower(song)).then_some(LOWER)
}

/// Whether `song` streams in lower quality only because the network is metered.
pub(crate) fn lowered_by_metered(song: &subsonic::Song) -> bool {
    of_stream(song).is_some() && !crate::settings().boolean("lower-quality-streaming")
}

/// Whether `song` is downloaded in lower quality.
pub(crate) fn lower_download(song: &subsonic::Song) -> bool {
    crate::settings().boolean("lower-quality-downloads") && can_be_lower(song)
}

/// A file small enough already is left as it is.
fn can_be_lower(song: &subsonic::Song) -> bool {
    song.bit_rate.is_none_or(|rate| rate > LOWER)
}
