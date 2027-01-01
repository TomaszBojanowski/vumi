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

/// Whether `size` bytes are less than the original file of `song`: a server set
/// up to make no smaller ones sends that. The bit rate and the length it gives
/// are rounded, so a little less is not less.
pub(crate) fn is_smaller(song: &subsonic::Song, size: u64) -> bool {
    let (Some(rate), Some(seconds)) = (song.bit_rate, song.duration) else {
        return true;
    };
    size * 8 < u64::from(rate) * 900 * u64::from(seconds.saturating_sub(1))
}

/// A file small enough already is left as it is.
fn can_be_lower(song: &subsonic::Song) -> bool {
    song.bit_rate.is_none_or(|rate| rate > LOWER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_original_is_not_smaller_than_itself() {
        let song = |bit_rate, duration| subsonic::Song {
            bit_rate: Some(bit_rate),
            duration: Some(duration),
            ..Default::default()
        };
        // FLAC as Ampache sends it, MP3 with a length and a rate rounded up.
        assert!(!is_smaller(&song(563, 90), 6_344_649));
        assert!(!is_smaller(&song(193, 4), 192_000 / 8 * 35 / 10));
        // Opus 128 made of them, the first a little over its rate.
        assert!(is_smaller(&song(563, 90), 1_456_921));
        assert!(is_smaller(&song(193, 240), 128_000 / 8 * 240));
        assert!(is_smaller(&subsonic::Song::default(), 1));
    }
}
