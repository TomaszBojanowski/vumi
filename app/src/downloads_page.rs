//! The Downloads section: a row for every album and playlist downloaded and for
//! the Favorites, with its size and a button that removes it. A click opens it,
//! offline too.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::glib;
use std::cell::RefCell;

use crate::download_button::{self, coming_text, size_text};
use crate::download_store::{Entry, Key, Kind};
use crate::downloads::{self, Status};
use crate::format::tracks_text;
use crate::main_view::MainView;

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(file = "src/downloads_page.blp")]
    pub struct DownloadsPage {
        #[template_child]
        pub stack: gtk::TemplateChild<gtk::Stack>,
        #[template_child]
        pub summary: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub list: gtk::TemplateChild<gtk::ListBox>,
        pub(crate) rows: RefCell<Vec<(Key, Row)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DownloadsPage {
        // Must match "template $VumiDownloadsPage" in the Blueprint file.
        const NAME: &'static str = "VumiDownloadsPage";
        type Type = super::DownloadsPage;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for DownloadsPage {
        fn constructed(&self) {
            self.parent_constructed();
            let page = self.obj().downgrade();
            downloads::watch(move || {
                let Some(page) = page.upgrade() else {
                    return false;
                };
                // Out of sight it waits for connect_map.
                if page.is_mapped() {
                    page.show_downloads();
                }
                true
            });
            self.obj().connect_map(|page| page.show_downloads());
        }
    }
    impl WidgetImpl for DownloadsPage {}
    impl BinImpl for DownloadsPage {}
}

glib::wrapper! {
    pub struct DownloadsPage(ObjectSubclass<imp::DownloadsPage>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// The row of one download.
#[derive(Clone)]
pub(crate) struct Row {
    row: adw::ActionRow,
    cover: gtk::Image,
    button: gtk::Button,
}

impl DownloadsPage {
    /// What still comes first, then the newest.
    fn show_downloads(&self) {
        let imp = self.imp();
        let mut entries: Vec<(Entry, Status)> = downloads::entries()
            .into_iter()
            .rev()
            .filter_map(|entry| {
                let status = downloads::status(&entry.key)?;
                Some((entry, status))
            })
            .collect();
        entries.sort_by_key(|(_, status)| matches!(status, Status::Here { .. }));
        imp.stack
            .set_visible_child_name(if entries.is_empty() { "empty" } else { "list" });
        self.show_summary();

        let old = imp.rows.take();
        let rows: Vec<(Key, Row)> = entries
            .iter()
            .map(|(entry, _)| {
                let known = old.iter().find(|(key, _)| *key == entry.key);
                let row = known.map_or_else(|| new_row(&entry.key), |(_, row)| row.clone());
                (entry.key.clone(), row)
            })
            .collect();
        let same = old
            .iter()
            .map(|(key, _)| key)
            .eq(rows.iter().map(|(key, _)| key));
        if !same {
            // The rows that stay keep the keyboard focus. From the button of one
            // that goes, it moves to the row that takes its place.
            let left = old.iter().position(|(key, row)| {
                row.button.has_focus() && !rows.iter().any(|(kept, _)| kept == key)
            });
            let give_focus_back = crate::a11y::keep_focus(&*imp.list);
            imp.list.remove_all();
            for (_, row) in &rows {
                imp.list.append(&row.row);
            }
            give_focus_back();
            let next = left.and_then(|left| rows.get(left).or(rows.last()));
            if let Some((_, row)) = next {
                row.button.grab_focus();
            }
        }
        for ((entry, status), (_, row)) in entries.iter().zip(&rows) {
            self.fill(row, entry, *status);
        }
        imp.rows.replace(rows);
    }

    fn show_summary(&self) {
        let page = self.downgrade();
        glib::spawn_future_local(async move {
            let free = downloads::free_space().await;
            let Some(page) = page.upgrade() else {
                return;
            };
            let size = glib::format_size(downloads::size());
            page.imp().summary.set_label(&match free {
                // Translators: {size} is the size of all downloads, {free} the free space on the disk.
                Some(free) => gettext("{size} on this computer · {free} free")
                    .replace("{size}", &size)
                    .replace("{free}", &glib::format_size(free)),
                None => size.to_string(),
            });
        });
    }

    fn fill(&self, row: &Row, entry: &Entry, status: Status) {
        // Plain text: names like "Simon & Garfunkel" are not markup.
        row.row.set_title(&name_of(entry));
        row.row.set_subtitle(&subtitle(entry, status));
        download_button::show_action(&row.button, Some(status));
        // A screen reader hears the button alone: the name with it.
        row.button
            .update_property(&[gtk::accessible::Property::Description(&name_of(entry))]);
        let client = MainView::of(self).and_then(|main| main.client());
        if row.cover.paintable().is_none()
            && let Some(id) = entry.cover_art.clone()
        {
            crate::covers::load_for(&row.cover, client, id, |cover, texture| {
                if texture.is_some() {
                    cover.set_paintable(texture.as_ref());
                }
            });
        }
    }
}

pub(crate) fn name_of(entry: &Entry) -> String {
    match entry.key.kind {
        Kind::Favorites => gettext("Favorites"),
        _ => entry.name.clone(),
    }
}

fn subtitle(entry: &Entry, status: Status) -> String {
    if let Status::Coming { .. } = status {
        return coming_text(status);
    }
    let mut parts = Vec::new();
    match entry.key.kind {
        Kind::Album => {
            parts.push(gettext("Album"));
            parts.extend(entry.artist.clone());
        }
        Kind::Playlist => parts.push(gettext("Playlist")),
        Kind::Favorites => parts.push(tracks_text(entry.song_ids.len() as u32)),
    }
    parts.push(size_text(status));
    if let Status::Here { gone: true, .. } = status {
        parts.push(gettext("No longer on the server"));
    }
    parts.join(" · ")
}

fn new_row(key: &Key) -> Row {
    let cover = gtk::Image::builder()
        .pixel_size(48)
        .icon_name("audio-x-generic-symbolic")
        .margin_top(6)
        .margin_bottom(6)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let button = gtk::Button::builder()
        .valign(gtk::Align::Center)
        .css_classes(["flat", "circular"])
        .build();
    let row = adw::ActionRow::builder()
        .use_markup(false)
        .activatable(true)
        .build();
    row.add_prefix(&cover);
    row.add_suffix(&button);
    {
        let key = key.clone();
        button.connect_clicked(move |button| {
            if let Some(status) = downloads::status(&key) {
                download_button::remove(button, &key, status);
            }
        });
    }
    let key = key.clone();
    row.connect_activated(move |row| {
        let entry = downloads::entries().into_iter().find(|e| e.key == key);
        if let (Some(entry), Some(main)) = (entry, MainView::of(row)) {
            main.open_download(row, &entry);
        }
    });
    Row { row, cover, button }
}
