//! A page that has its name in large letters at the top (an album, an artist, a
//! genre, a playlist, Favorites) does not say it a second time in the bar: it comes there
//! once the large one is scrolled away, or is not shown at all.

use gtk::glib;
use gtk::prelude::*;

/// `name` stands in `top`, the first thing on the page that `scroller` scrolls.
pub(crate) fn follow(
    bar: &adw::HeaderBar,
    scroller: &gtk::ScrolledWindow,
    top: &impl IsA<gtk::Widget>,
    name: &gtk::Label,
) {
    let place = scroller.vadjustment();
    let show = glib::clone!(
        #[weak]
        bar,
        #[weak(rename_to = top)]
        top.as_ref(),
        #[weak]
        name,
        #[weak]
        place,
        move || {
            let end = name
                .compute_bounds(&top)
                .map_or(0.0, |bounds| bounds.y() + bounds.height());
            let end = f64::from(end) + f64::from(top.margin_top());
            let gone = place.value() > 0.0 && place.value() >= end;
            bar.set_show_title(gone || !name.is_mapped());
        }
    );
    let changed = show.clone();
    place.connect_value_changed(move |_| changed());
    let changed = show.clone();
    place.connect_changed(move |_| changed());
    let changed = show.clone();
    name.connect_map(move |_| changed());
    name.connect_unmap(move |_| show());
}
