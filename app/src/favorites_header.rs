//! The top of the Favorites page: a cover made of those of the starred albums,
//! the name of the page, a line that says how much it holds, and buttons that
//! play the starred songs, in order or shuffled. The cover also gives the page
//! its colour (main_view.rs puts it behind the header).

use adw::subclass::prelude::*;
use gtk::glib;
use gtk::prelude::*;
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use crate::download_store::{Key, Kind};
use crate::{covers, download_button, downloads, library, player, runtime, tiled_cover, tint};

/// Told the colour of the cover, or None without one.
type ColorHandler = Box<dyn Fn(Option<(u8, u8, u8)>)>;

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(file = "src/favorites_header.blp")]
    pub struct FavoritesHeader {
        #[template_child]
        pub buttons: gtk::TemplateChild<adw::WrapBox>,
        pub download_button: OnceCell<gtk::Button>,
        #[template_child]
        pub cover_frame: gtk::TemplateChild<crate::cover_image::Square>,
        #[template_child]
        pub cover: gtk::TemplateChild<gtk::Picture>,
        #[template_child]
        pub text: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub kind: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub name: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub summary: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub play_button: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub shuffle_button: gtk::TemplateChild<gtk::Button>,
        /// What the cover is made of.
        pub covers: RefCell<Vec<String>>,
        /// The starred songs, in the order of the list, and the client to
        /// play them with.
        pub songs: RefCell<Option<Rc<[subsonic::Song]>>>,
        pub client: RefCell<Option<subsonic::Client>>,
        pub color_handler: RefCell<Option<super::ColorHandler>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FavoritesHeader {
        // Must match "template $VumiFavoritesHeader" in the Blueprint file.
        const NAME: &'static str = "VumiFavoritesHeader";
        type Type = super::FavoritesHeader;
        type ParentType = gtk::Box;

        fn class_init(klass: &mut Self::Class) {
            // Used in this template, so its type must exist.
            crate::cover_image::Square::static_type();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for FavoritesHeader {
        fn constructed(&self) {
            self.parent_constructed();
            let header = self.obj().downgrade();
            self.play_button.connect_clicked(move |_| {
                if let Some(header) = header.upgrade() {
                    header.play(false);
                }
            });
            let header = self.obj().downgrade();
            self.shuffle_button.connect_clicked(move |_| {
                if let Some(header) = header.upgrade() {
                    header.play(true);
                }
            });
            let key = Key::new(Kind::Favorites, "");
            let button = download_button::for_actions(&*self.buttons, key, || async {
                let account = downloads::account();
                let read = runtime().spawn_blocking(move || downloads::favorites(&account));
                library::or_log(read.await)
            });
            self.buttons.append(&button);
            let header = self.obj().downgrade();
            downloads::watch(move || {
                let Some(header) = header.upgrade() else {
                    return false;
                };
                header.show_usable();
                true
            });
            let _ = self.download_button.set(button);
        }
    }
    impl WidgetImpl for FavoritesHeader {}
    impl BoxImpl for FavoritesHeader {}
}

glib::wrapper! {
    pub struct FavoritesHeader(ObjectSubclass<imp::FavoritesHeader>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl FavoritesHeader {
    pub(crate) fn new() -> Self {
        glib::Object::new()
    }

    /// Play and Shuffle play the songs: they are on while one of them can play.
    fn show_usable(&self) {
        let imp = self.imp();
        let songs = imp.songs.borrow();
        let any = songs.as_deref().is_some_and(crate::downloads::any_playable);
        imp.play_button.set_sensitive(any);
        imp.shuffle_button.set_sensitive(any);
    }

    /// Shows what the Favorites hold: the starred albums (for the cover
    /// and the count) and the starred songs (the count, the length, and what
    /// the buttons play).
    pub(crate) fn set_content(
        &self,
        albums: &[Arc<subsonic::Album>],
        songs: &[subsonic::Song],
        client: Option<subsonic::Client>,
    ) {
        let imp = self.imp();

        let mut parts = Vec::new();
        if !albums.is_empty() {
            parts.push(crate::format::albums_text(albums.len() as u32));
        }
        if !songs.is_empty() {
            parts.push(crate::format::tracks_text(songs.len() as u32));
            let seconds: u32 = songs.iter().filter_map(|song| song.duration).sum();
            if seconds > 0 {
                parts.push(crate::format::short_duration(seconds));
            }
        }
        imp.summary.set_label(&parts.join(" · "));

        if let Some(button) = imp.download_button.get() {
            button.set_visible(!songs.is_empty() || !albums.is_empty());
        }
        imp.songs.replace(Some(songs.into()));
        self.show_usable();
        imp.client.replace(client.clone());

        // The covers of the starred albums, then of the albums of the starred songs.
        let album_covers = albums.iter().filter_map(|album| album.cover_art.clone());
        let song_covers = songs.iter().filter_map(covers::song_cover);
        let ids = tiled_cover::candidates(album_covers.chain(song_covers));
        let changed = imp.covers.replace(ids.clone()) != ids;
        // With a connection those that could not be had before may be there now.
        if !changed && client.is_none() {
            return;
        }
        let side = tiled_cover::pixels(self, tiled_cover::PAGE);
        let covers = ids.clone();
        let wants = move |header: &Self| *header.imp().covers.borrow() == covers;
        tiled_cover::load_for(self, client, ids, side, wants, |header, texture| {
            let imp = header.imp();
            covers::show(&imp.cover, texture.as_ref());
            if let Some(handler) = imp.color_handler.borrow().as_ref() {
                handler(texture.as_ref().and_then(tint::dominant_color));
            }
        });
    }

    /// Runs `f` with the colour of the cover whenever it changes; None when there
    /// is no cover.
    pub(crate) fn connect_color(&self, f: impl Fn(Option<(u8, u8, u8)>) + 'static) {
        self.imp().color_handler.replace(Some(Box::new(f)));
    }

    /// A narrow page: the cover above the text, everything centred, as on album
    /// pages.
    pub(crate) fn set_stacked(&self, stacked: bool) {
        let imp = self.imp();
        let (orientation, align, xalign) = if stacked {
            (gtk::Orientation::Vertical, gtk::Align::Center, 0.5)
        } else {
            (gtk::Orientation::Horizontal, gtk::Align::Fill, 0.0)
        };
        self.set_orientation(orientation);
        imp.cover_frame.set_halign(align);
        imp.text.set_halign(align);
        for label in [&imp.kind, &imp.name, &imp.summary] {
            label.set_xalign(xalign);
        }
        let justify = if stacked {
            gtk::Justification::Center
        } else {
            gtk::Justification::Left
        };
        imp.name.set_justify(justify);
        imp.summary.set_justify(justify);
        imp.buttons.set_halign(align);
        imp.buttons.set_align(xalign);
    }

    fn play(&self, shuffle: bool) {
        let imp = self.imp();
        let Some(songs) = imp.songs.borrow().clone() else {
            return;
        };
        player::play_list(
            imp.client.borrow().clone(),
            songs,
            shuffle,
            player::QueueOf::Songs,
        );
    }
}
