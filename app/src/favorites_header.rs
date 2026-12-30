//! The top of the Favorites page: a collage of the starred albums' covers,
//! the name of the page, a line that says how much it holds, and buttons
//! that play the starred songs, in order or shuffled. The first cover also
//! gives the page its colour (main_view.rs puts it behind the header).

use adw::subclass::prelude::*;
use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use crate::cover_image::CoverImage;
use crate::download_store::{Key, Kind};
use crate::{covers, download_button, downloads, library, player, runtime};

/// The side of the collage: next to the text, and in a narrow window.
const COLLAGE: i32 = 200;
const COLLAGE_COMPACT: i32 = 120;

/// Told the colour of the first cover, or None without a cover.
type ColorHandler = Box<dyn Fn(Option<(u8, u8, u8)>)>;

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(file = "src/favorites_header.blp")]
    pub struct FavoritesHeader {
        #[template_child]
        pub top_row: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub text: gtk::TemplateChild<gtk::Box>,
        /// The buttons, and what the last of them says about the download.
        #[template_child]
        pub controls: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub buttons: gtk::TemplateChild<adw::WrapBox>,
        pub download_button: OnceCell<gtk::Button>,
        #[template_child]
        pub collage_frame: gtk::TemplateChild<gtk::Overlay>,
        #[template_child]
        pub collage: gtk::TemplateChild<gtk::Grid>,
        #[template_child]
        pub name: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub summary: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub play_button: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub shuffle_button: gtk::TemplateChild<gtk::Button>,
        /// The covers in the collage now: the same ones are not loaded again,
        /// unless they are missing.
        pub covers: RefCell<Vec<String>>,
        /// The starred songs, in the order of the list, and the client to
        /// play them with.
        pub songs: RefCell<Option<Rc<[subsonic::Song]>>>,
        pub client: RefCell<Option<subsonic::Client>>,
        pub compact: Cell<bool>,
        pub color_handler: RefCell<Option<super::ColorHandler>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FavoritesHeader {
        // Must match "template $VumiFavoritesHeader" in the Blueprint file.
        const NAME: &'static str = "VumiFavoritesHeader";
        type Type = super::FavoritesHeader;
        type ParentType = gtk::Box;

        fn class_init(klass: &mut Self::Class) {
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

    /// Shows what the Favorites hold: the starred albums (for the collage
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
                parts.push(crate::format::long_duration(seconds));
            }
        }
        imp.summary.set_label(&parts.join(" · "));

        if let Some(button) = imp.download_button.get() {
            button.set_visible(!songs.is_empty() || !albums.is_empty());
        }
        imp.songs.replace(Some(songs.into()));
        self.show_usable();
        imp.client.replace(client.clone());

        // The covers of the starred albums, then of the albums of the starred
        // songs, each once: four make a collage, fewer show the first alone.
        let mut ids: Vec<String> = Vec::new();
        let album_covers = albums.iter().filter_map(|album| album.cover_art.clone());
        let song_covers = songs.iter().filter_map(|song| song.cover_art.clone());
        for id in album_covers.chain(song_covers) {
            if !ids.contains(&id) {
                ids.push(id);
            }
            if ids.len() == 4 {
                break;
            }
        }
        if ids.len() < 4 {
            ids.truncate(1);
        }
        if *imp.covers.borrow() == ids {
            // Those that could not be fetched before may be there now.
            let mut child = imp.collage.first_child().and_downcast::<CoverImage>();
            for (index, id) in ids.into_iter().enumerate() {
                let Some(cover) = child else {
                    break;
                };
                if client.is_some() && cover.imp().texture.borrow().is_none() {
                    self.load_cover(&cover, index, id, client.clone());
                }
                child = cover.next_sibling().and_downcast();
            }
            return;
        }
        if ids.is_empty() {
            self.tell_color(None);
        }
        while let Some(child) = imp.collage.first_child() {
            imp.collage.remove(&child);
        }
        for (index, id) in ids.iter().enumerate() {
            let cover = CoverImage::new();
            let (column, row, span) = if ids.len() == 1 {
                (0, 0, 2)
            } else {
                (index as i32 % 2, index as i32 / 2, 1)
            };
            imp.collage.attach(&cover, column, row, span, span);
            self.load_cover(&cover, index, id.clone(), client.clone());
        }
        imp.covers.replace(ids);
    }

    /// Fetches the cover `id`, the one at `index` in the collage.
    fn load_cover(
        &self,
        cover: &CoverImage,
        index: usize,
        id: String,
        client: Option<subsonic::Client>,
    ) {
        let header = self.downgrade();
        let id_shown = id.clone();
        covers::load_for(cover, client, id, move |cover, texture| {
            cover.set_texture(texture.as_ref());
            // The first cover gives the page its colour, unless the collage
            // has changed again since.
            let Some(header) = header.upgrade().filter(|_| index == 0) else {
                return;
            };
            if header.imp().covers.borrow().first() == Some(&id_shown) {
                header.tell_color(texture.as_ref().and_then(crate::tint::dominant_color));
            }
        });
    }

    /// Runs `f` with the colour of the first cover whenever it changes; None
    /// when the collage has no cover.
    pub(crate) fn connect_color(&self, f: impl Fn(Option<(u8, u8, u8)>) + 'static) {
        self.imp().color_handler.replace(Some(Box::new(f)));
    }

    fn tell_color(&self, color: Option<(u8, u8, u8)>) {
        if let Some(handler) = self.imp().color_handler.borrow().as_ref() {
            handler(color);
        }
    }

    /// A narrow window: the collage is smaller, to leave the text its room,
    /// and the buttons go under the collage and the text.
    pub(crate) fn set_compact(&self, compact: bool) {
        let imp = self.imp();
        if imp.compact.replace(compact) == compact {
            return;
        }
        let side = if compact { COLLAGE_COMPACT } else { COLLAGE };
        imp.collage_frame.set_size_request(side, side);
        imp.top_row.set_spacing(if compact { 18 } else { 24 });
        let controls = imp.controls.get();
        if compact {
            imp.text.remove(&controls);
            controls.set_margin_top(0);
            self.append(&controls);
        } else {
            self.remove(&controls);
            controls.set_margin_top(6);
            imp.text.append(&controls);
        }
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
