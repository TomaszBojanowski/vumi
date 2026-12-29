//! Grids and lists that get their items in parts. GTK makes a widget for every
//! item within about 32 rows of what a grid shows, and for 200 of a list, all in
//! one frame: with a few hundred artists or a long playlist that is one frame of
//! about 100 ms. Here a view gets its items once it is first on screen: the first
//! screen at once, then a few rows a frame. What it has is always the start of the
//! whole, so an item's place is the same all along.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

/// Rows of cards a GridView keeps around what it shows: 30, and one above and
/// one below (GTK_GRID_VIEW_MAX_VISIBLE_ROWS in gtkgridview.c), with room to
/// spare. Past that many items it makes no more cards, so the rest goes at once.
const KEPT_ROWS: u32 = 33;

/// The same for a ListView (GTK_LIST_VIEW_MAX_LIST_ITEMS in gtklistview.c).
const KEPT_LIST_ROWS: u32 = 200;

/// The rows a list gets at once, and then a frame: about a screen, and all that
/// a search finds (30 songs and the header), which changes at every key.
const LIST_FIRST: u32 = 32;
const LIST_STEP: u32 = 8;

/// How many of `total` items a view shows after `shown`: `first` to begin
/// with, then `step` more; all of them (`u32::MAX`, the fill is over) once
/// that reaches `limit` or `total`. Nothing while there is nothing.
fn next_size(shown: u32, total: u32, first: u32, step: u32, limit: u32) -> u32 {
    if total == 0 {
        return shown;
    }
    let next = if shown == 0 {
        first
    } else {
        shown.saturating_add(step)
    };
    if next >= total.min(limit) {
        u32::MAX
    } else {
        next
    }
}

struct Fill {
    store: gio::ListStore,
    /// What the view shows: the first items of `store`.
    slice: gtk::SliceListModel,
    first: u32,
    step: u32,
    tick: RefCell<Option<gtk::TickCallbackId>>,
}

impl Fill {
    fn done(&self) -> bool {
        self.slice.size() == u32::MAX
    }

    fn grow(&self, view: &gtk::Widget) {
        let limit = match view.downcast_ref::<gtk::GridView>() {
            Some(grid) => grid.max_columns().saturating_mul(KEPT_ROWS),
            None => shown_end(view) + KEPT_LIST_ROWS,
        };
        let size = if at_end(view) {
            u32::MAX
        } else {
            next_size(
                self.slice.size(),
                self.store.n_items(),
                self.first,
                self.step,
                limit,
            )
        };
        self.slice.set_size(size);
    }

    /// The first part now, then one a frame until all are there.
    fn start(self: &Rc<Self>, view: &gtk::Widget) {
        if self.done() || self.store.n_items() == 0 || self.tick.borrow().is_some() {
            return;
        }
        self.grow(view);
        if self.done() {
            return;
        }
        let fill = Rc::downgrade(self);
        let id = view.add_tick_callback(move |view, _| {
            let Some(fill) = fill.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !fill.done() {
                fill.grow(view);
            }
            if fill.done() {
                // Ends here: GTK drops the callback.
                fill.tick.take();
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
        self.tick.replace(Some(id));
    }

    /// Waits while the view is hidden: no frames for nothing.
    fn stop(&self) {
        if let Some(id) = self.tick.take() {
            id.remove();
        }
    }
}

fn adjustment(view: &gtk::Widget) -> Option<gtk::Adjustment> {
    view.property("vadjustment")
}

/// About how many items end above the lower edge of what `view` shows (a tall
/// header makes it more, never less).
fn shown_end(view: &gtk::Widget) -> u32 {
    let count = slice(view).map_or(0, |slice| slice.n_items());
    adjustment(view)
        .filter(|place| place.upper() > 0.0)
        .map_or(0, |place| {
            ((place.value() + place.page_size()) / place.upper() * f64::from(count)).ceil() as u32
        })
}

/// Scrolled down to the last of what there is so far.
fn at_end(view: &gtk::Widget) -> bool {
    adjustment(view).is_some_and(|place| {
        place.value() > 0.0 && place.value() + place.page_size() >= place.upper() - 1.0
    })
}

/// Gives `view`, a grid or a list, the items of `store` once it is first on
/// screen: `first` of them at once (about a screen), then `step` more a frame
/// while it stays on screen. An emptied store (logging out, another order)
/// starts over. All come at once when the view is scrolled to the end of what
/// it has.
pub(crate) fn attach(view: &gtk::Widget, store: &gio::ListStore, first: u32, step: u32) {
    let fill = Rc::new(Fill {
        store: store.clone(),
        slice: gtk::SliceListModel::new(Some(store.clone()), 0, 0),
        first,
        step,
        tick: RefCell::default(),
    });

    let f = fill.clone();
    view.connect_map(move |view| {
        if slice(view).is_none() {
            view.set_property("model", gtk::NoSelection::new(Some(f.slice.clone())));
        }
        f.start(view);
    });
    let f = fill.clone();
    view.connect_unmap(move |_| f.stop());

    let f = Rc::downgrade(&fill);
    let v = view.downgrade();
    store.connect_items_changed(move |store, _, _, _| {
        let (Some(fill), Some(view)) = (f.upgrade(), v.upgrade()) else {
            return;
        };
        if store.n_items() == 0 {
            fill.stop();
            fill.slice.set_size(0);
        } else if view.is_mapped() {
            fill.start(&view);
        }
    });
}

/// attach() for a list of songs. The keyboard can go anywhere from inside it
/// (End, Page Down), so with the keyboard all the songs come at once.
pub(crate) fn attach_list(list: &gtk::ListView, store: &gio::ListStore) {
    attach(list.upcast_ref(), store, LIST_FIRST, LIST_STEP);
    let focus = gtk::EventControllerFocus::new();
    focus.connect_enter(|focus| {
        if let Some(list) = focus.widget() {
            finish(&list);
        }
    });
    list.add_controller(focus);
}

/// Changes `store` as its own splice does. Where that would make many new rows
/// (a shuffled queue, another playlist), `list` keeps what it shows and gets the
/// rest in parts again. Not with the keyboard in it (see attach_list).
pub(crate) fn splice(
    list: &gtk::ListView,
    store: &gio::ListStore,
    position: u32,
    removed: u32,
    added: &[glib::BoxedAnyObject],
) {
    let count = added.len() as u32;
    let focused = list.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN);
    if let Some(slice) = slice(list.upcast_ref()).filter(|_| count > LIST_FIRST && !focused) {
        let stays = position.max(shown_end(list.upcast_ref()) + LIST_FIRST);
        if stays < slice.size().min(store.n_items() - removed + count) {
            slice.set_size(stays);
        }
    }
    store.splice(position, removed, added);
}

fn slice(view: &gtk::Widget) -> Option<gtk::SliceListModel> {
    view.property::<Option<gtk::SelectionModel>>("model")
        .and_downcast::<gtk::NoSelection>()
        .and_then(|selection| selection.model())
        .and_downcast()
}

/// Shows all of a view's items at once (a jump to a letter needs them).
/// True if some were still to come: they are laid out in the next frame.
pub(crate) fn finish(view: &gtk::Widget) -> bool {
    match slice(view) {
        Some(slice) if slice.size() != u32::MAX => {
            slice.set_size(u32::MAX);
            true
        }
        _ => false,
    }
}

/// Before a jump to the item at `position`: all at once if it is still to come.
pub(crate) fn reach(view: &gtk::Widget, position: u32) {
    if slice(view).is_some_and(|slice| position >= slice.n_items()) {
        finish(view);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_part_then_a_step_a_frame_until_all_are_there() {
        // 266 artists, 36 first, 7 a frame, cards for 396 at most.
        assert_eq!(next_size(0, 266, 36, 7, 396), 36);
        assert_eq!(next_size(36, 266, 36, 7, 396), 43);
        assert_eq!(next_size(252, 266, 36, 7, 396), 259);
        assert_eq!(next_size(259, 266, 36, 7, 396), u32::MAX);
    }

    #[test]
    fn past_the_cards_the_grid_keeps_the_rest_comes_at_once() {
        // 651 albums: once 396 are there no more cards are made.
        assert_eq!(next_size(366, 651, 60, 30, 396), u32::MAX);
        assert_eq!(next_size(336, 651, 60, 30, 396), 366);
    }

    #[test]
    fn a_short_list_comes_whole_and_an_empty_one_waits() {
        assert_eq!(next_size(0, 20, 36, 7, 396), u32::MAX);
        assert_eq!(next_size(0, 36, 36, 7, 396), u32::MAX);
        assert_eq!(next_size(0, 0, 36, 7, 396), 0);
    }
}
