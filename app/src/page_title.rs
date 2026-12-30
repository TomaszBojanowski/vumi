//! A page that has its name in large letters at the top (an artist, a genre)
//! does not say it a second time in the bar: it comes there once the large one
//! is scrolled away.

use gtk::prelude::*;

/// `name` stands in `top`, the first thing on the page that `scroller` scrolls.
pub(crate) fn follow(
    bar: &adw::HeaderBar,
    scroller: &gtk::ScrolledWindow,
    top: &impl IsA<gtk::Widget>,
    name: &gtk::Label,
) {
    let (bar, top, name) = (bar.downgrade(), top.as_ref().downgrade(), name.downgrade());
    let show = move |place: &gtk::Adjustment| {
        let (Some(bar), Some(top), Some(name)) = (bar.upgrade(), top.upgrade(), name.upgrade())
        else {
            return;
        };
        let end = name
            .compute_bounds(&top)
            .map_or(0.0, |bounds| bounds.y() + bounds.height());
        let end = f64::from(end) + f64::from(top.margin_top());
        bar.set_show_title(place.value() > 0.0 && place.value() >= end);
    };
    let place = scroller.vadjustment();
    place.connect_value_changed(show.clone());
    place.connect_changed(show);
}
