//! The download button of an album, a playlist and the Favorites with the line
//! under it, and the questions asked before something is downloaded or removed.

use adw::prelude::*;
use gettextrs::gettext;
use gtk::glib;
use std::future::Future;

use crate::download_store::{Key, Wanted};
use crate::downloads::{self, Status};

/// From this size on the user is asked first.
const LARGE: u64 = 1_000_000_000;

/// The download button for `actions` (the caller puts it there), and its line
/// right after them. The button downloads what `wanted` gives, stops that, or
/// removes it.
pub(crate) fn for_actions<F: Future<Output = Option<Wanted>> + 'static>(
    actions: &impl IsA<gtk::Widget>,
    key: Key,
    wanted: impl Fn() -> F + 'static,
) -> gtk::Button {
    let button = gtk::Button::builder()
        .valign(gtk::Align::Center)
        .css_classes(["circular", "flat", "album-action"])
        .build();
    // It wraps, in a word too, and the bar is narrower than Play (style.css): a
    // wider line would give the whole page another width (Adw.Clamp goes by what
    // its child needs).
    let line = adw::WrapBox::builder()
        .child_spacing(8)
        .margin_top(6)
        .build();
    let done = gtk::Image::builder()
        .icon_name("object-select-symbolic")
        .css_classes(["success"])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let label = gtk::Label::builder()
        .css_classes(["dim-label", "numeric"])
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.0)
        .build();
    let bar = gtk::ProgressBar::builder()
        .valign(gtk::Align::Center)
        .css_classes(["download-progress"])
        .build();
    let text = gtk::Box::builder().spacing(8).build();
    text.append(&done);
    text.append(&label);
    line.append(&text);
    line.append(&bar);
    if let Some(around) = actions.parent().and_downcast::<gtk::Box>() {
        around.insert_child_after(&line, Some(actions));
    }
    actions
        .bind_property("halign", &line, "halign")
        .sync_create()
        .build();
    actions
        .bind_property("halign", &line, "align")
        .transform_to(|_, align: gtk::Align| {
            Some(if align == gtk::Align::Center {
                0.5f32
            } else {
                0.0
            })
        })
        .sync_create()
        .build();
    // Beside the cover it keeps its room while it says nothing, or the buttons would
    // move when a download begins. Under the cover (centred) they stay anyway.
    let make_room = glib::clone!(
        #[weak]
        line,
        #[weak]
        label,
        move |actions: &gtk::Widget| {
            let beside = actions.halign() != gtk::Align::Center;
            line.set_visible(beside || !label.label().is_empty());
        }
    );
    let actions = actions.upcast_ref::<gtk::Widget>();
    actions.connect_halign_notify(make_room.clone());

    {
        let key = key.clone();
        button.connect_clicked(move |button| match downloads::status(&key) {
            None => {
                let (wanted, button) = (wanted(), button.clone());
                glib::spawn_future_local(async move {
                    if let Some(wanted) = wanted.await {
                        download(&button, wanted).await;
                    }
                });
            }
            Some(status) => remove(button, &key, status),
        });
    }
    let weak = button.downgrade();
    let weak_actions = actions.downgrade();
    let show = move || {
        let Some(button) = weak.upgrade() else {
            return false;
        };
        let status = downloads::status(&key);
        show_action(&button, status);
        let usable = status.is_some() || !crate::reconnect::is_offline();
        if !usable {
            crate::a11y::pass_focus_on(&button);
        }
        button.set_sensitive(usable);
        done.set_visible(matches!(status, Some(Status::Here { gone: false, .. })));
        bar.set_visible(matches!(status, Some(Status::Coming { .. })));
        if let Some(Status::Coming { here, all, .. }) = status {
            bar.set_fraction(here as f64 / all as f64);
        }
        label.set_label(&status.map(status_text).unwrap_or_default());
        if let Some(actions) = weak_actions.upgrade() {
            make_room(&actions);
        }
        true
    };
    show();
    downloads::watch(show);
    button
}

/// What the button of a download does now.
pub(crate) fn show_action(button: &gtk::Button, status: Option<Status>) {
    let (icon, name) = match status {
        None => ("folder-download-symbolic", gettext("Download")),
        Some(Status::Coming {
            complete: false, ..
        }) => ("process-stop-symbolic", gettext("Cancel Download")),
        Some(_) => ("user-trash-symbolic", gettext("Remove Download")),
    };
    button.set_icon_name(icon);
    button.set_tooltip_text(Some(&name));
    button.update_property(&[gtk::accessible::Property::Label(&name)]);
}

fn status_text(status: Status) -> String {
    match status {
        Status::Coming { .. } => coming_text(status),
        Status::Here { gone: true, .. } => {
            format!(
                "{} · {}",
                gettext("No longer on the server"),
                size_text(status)
            )
        }
        // Translators: {size} is the size of the downloaded music, e.g. "34.6 MB".
        Status::Here { .. } => gettext("Downloaded · {size}").replace("{size}", &size_text(status)),
    }
}

/// How far a download is; without "…" when it waits (no connection, a metered
/// one, no space).
pub(crate) fn coming_text(status: Status) -> String {
    let Status::Coming {
        here, all, running, ..
    } = status
    else {
        return String::new();
    };
    let text = if running {
        // Translators: {n} of {all} songs of an album or a playlist are here.
        gettext("Downloading… {n} of {all}")
    } else {
        // Translators: shown while the download waits (no connection, say): {n} of {all} songs are here.
        gettext("Downloaded {n} of {all}")
    };
    text.replace("{n}", &here.to_string())
        .replace("{all}", &all.to_string())
}

/// The size of a download, and whether it is in lower quality.
pub(crate) fn size_text(status: Status) -> String {
    match status {
        Status::Here {
            size, lower: true, ..
        } => {
            format!("{} · {}", glib::format_size(size), gettext("lower quality"))
        }
        Status::Here { size, .. } => glib::format_size(size).to_string(),
        Status::Coming { .. } => String::new(),
    }
}

async fn download(near: &gtk::Button, wanted: Wanted) {
    if let Some(metered) = may_come(near, &wanted.name, &wanted.songs).await {
        downloads::add(wanted, metered);
    }
}

/// Downloads a song by itself (its ⋮ menu).
pub(crate) fn download_song(near: &impl IsA<gtk::Widget>, song: subsonic::Song) {
    let near = near.clone();
    glib::spawn_future_local(async move {
        if let Some(metered) = may_come(&near, &song.title, std::slice::from_ref(&song)).await {
            downloads::add_song(song, metered);
            crate::toast(&near, &gettext("Added to downloads"));
        }
    });
}

/// Whether `songs`, called `name`, are to be downloaded: there is room for
/// them, and the user, asked when they are large or the connection is metered,
/// agrees. Some(true): on a metered connection too.
async fn may_come(
    near: &impl IsA<gtk::Widget>,
    name: &str,
    songs: &[subsonic::Song],
) -> Option<bool> {
    let size = downloads::estimate(songs);
    let free = downloads::free_space().await;
    if free.is_some_and(|free| free < size) {
        crate::toast(near, &gettext("Not enough space on this computer"));
        return None;
    }
    let metered = crate::quality::is_metered();
    let agreed = !(size > LARGE || metered) || ask(near, name, size, free, metered).await;
    agreed.then_some(metered)
}

async fn ask(
    near: &impl IsA<gtk::Widget>,
    name: &str,
    size: u64,
    free: Option<u64>,
    metered: bool,
) -> bool {
    let mut parts = vec![
        // Translators: {size} is about how much the download takes, e.g. "1.4 GB".
        gettext("It takes about {size}.").replace("{size}", &glib::format_size(size)),
    ];
    if let Some(free) = free {
        parts.push(
            // Translators: {free} is the free space on the disk, e.g. "371 GB".
            gettext("This computer has {free} free.").replace("{free}", &glib::format_size(free)),
        );
    }
    if metered {
        parts.push(gettext("You are on a metered connection."));
    }
    let alert = adw::AlertDialog::new(
        // Translators: {name} is an album, a playlist, a song or "Favorites".
        Some(&gettext("Download “{name}”?").replace("{name}", name)),
        Some(&parts.join(" ")),
    );
    alert.add_responses(&[
        ("cancel", &gettext("Cancel")),
        ("download", &gettext("Download")),
    ]);
    alert.set_response_appearance("download", adw::ResponseAppearance::Suggested);
    alert.set_default_response(Some("download"));
    alert.set_close_response("cancel");
    alert.choose_future(Some(near)).await == "download"
}

/// Stops the download `key`, or removes it once the user has agreed. One that
/// would take the only copy of a song with it is not just stopped.
pub(crate) fn remove(near: &gtk::Button, key: &Key, status: Status) {
    if let Status::Coming {
        complete: false, ..
    } = status
        && !downloads::some_only_here(key)
    {
        downloads::remove(key.clone());
        return;
    }
    let key = key.clone();
    ask_to_remove(near, downloads::some_only_here(&key), move || {
        downloads::remove(key.clone())
    });
}

/// Removes a song downloaded by itself, or stops it. Asks only when that would
/// take the only copy.
pub(crate) fn remove_song(near: &impl IsA<gtk::Widget>, song_id: String) {
    if downloads::is_only_copy(&song_id) {
        ask_to_remove(near, true, move || downloads::remove_song(song_id.clone()));
    } else {
        downloads::remove_song(song_id);
    }
}

/// `only_here`: the server no longer has some of the music.
fn ask_to_remove(near: &impl IsA<gtk::Widget>, only_here: bool, remove: impl Fn() + 'static) {
    let alert = adw::AlertDialog::new(
        Some(&gettext("Remove Download?")),
        Some(&removal_text(only_here)),
    );
    alert.add_responses(&[
        ("cancel", &gettext("Cancel")),
        ("remove", &gettext("Remove")),
    ]);
    alert.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    alert.set_default_response(Some("cancel"));
    alert.set_close_response("cancel");
    alert.connect_response(Some("remove"), move |_, _| remove());
    alert.present(Some(near));
}

/// What a removal does to the music. `only_here`: the server no longer has some of it.
pub(crate) fn removal_text(only_here: bool) -> String {
    if only_here {
        gettext(
            "This removes the music from this computer. Songs that are no longer on the server cannot be downloaded again.",
        )
    } else {
        gettext("This removes the music from this computer. It stays on the server.")
    }
}
