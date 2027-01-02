//! Genre page: a cover for all its albums, the name, how much music there is,
//! Shuffle, and the albums.
//! The layout lives in genre_page.blp; this file only holds the behaviour.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::{gio, glib};
use std::cell::{OnceCell, RefCell};
use std::sync::Arc;

use crate::album_card::AlbumCard;
use crate::main_view::MainView;
use crate::tint_layer::TintLayer;
use crate::{
    covers, downloads, format, library, list_fill, page_title, random_songs, runtime, tiled_cover,
    tint,
};

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(file = "src/genre_page.blp")]
    pub struct GenrePage {
        #[template_child]
        pub bar: gtk::TemplateChild<adw::HeaderBar>,
        #[template_child]
        pub toolbar: gtk::TemplateChild<adw::ToolbarView>,
        #[template_child]
        pub cover: gtk::TemplateChild<gtk::Picture>,
        /// What the cover is made of.
        pub covers: RefCell<Vec<String>>,
        /// The layer under the page in the colour of its cover.
        pub backdrop: OnceCell<TintLayer>,
        #[template_child]
        pub scroller: gtk::TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub header: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub name: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub details: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub shuffle_button: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub grid: gtk::TemplateChild<gtk::GridView>,
        pub albums: OnceCell<gio::ListStore>,
        /// The account the genre is of.
        pub server: RefCell<String>,
        pub client: RefCell<Option<subsonic::Client>>,
        /// The songs that have the genre themselves: those counted and those
        /// Shuffle picks from.
        pub song_ids: RefCell<Vec<String>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for GenrePage {
        // Must match "template $VumiGenrePage" in the Blueprint file.
        const NAME: &'static str = "VumiGenrePage";
        type Type = super::GenrePage;
        type ParentType = adw::NavigationPage;

        fn class_init(klass: &mut Self::Class) {
            // The template uses it.
            crate::headed_grid::HeadedGrid::static_type();
            crate::cover_image::Square::static_type();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for GenrePage {}
    impl WidgetImpl for GenrePage {}
    impl NavigationPageImpl for GenrePage {}
}

glib::wrapper! {
    pub struct GenrePage(ObjectSubclass<imp::GenrePage>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl GenrePage {
    pub(crate) fn new(
        name: &str,
        albums: &[Arc<subsonic::Album>],
        server: &str,
        client: Option<subsonic::Client>,
    ) -> Self {
        let page: Self = glib::Object::new();
        crate::offline_banner::attach(&page);
        let imp = page.imp();
        page.set_title(name);
        imp.name.set_label(name);
        page_title::follow(&imp.bar, &imp.scroller, &*imp.header, &imp.name);
        if let Some(backdrop) = TintLayer::under(&imp.toolbar.get()) {
            let _ = imp.backdrop.set(backdrop);
        }
        imp.server.replace(server.to_owned());
        imp.client.replace(client);
        page.setup_grid();

        let weak = page.downgrade();
        imp.shuffle_button.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.shuffle();
            }
        });
        let weak = page.downgrade();
        downloads::watch(move || {
            let Some(page) = weak.upgrade() else {
                return false;
            };
            page.show_usable();
            true
        });
        page.update(albums);
        page
    }

    fn setup_grid(&self) {
        let imp = self.imp();
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                let card = AlbumCard::new();
                card.set_cover_grows(true);
                item.set_child(Some(&card));
            }
        });
        let weak = self.downgrade();
        factory.connect_bind(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let card = item.child().and_downcast::<AlbumCard>();
            let object = item.item().and_downcast::<glib::BoxedAnyObject>();
            if let (Some(card), Some(object)) = (card, object) {
                let client = weak.upgrade().and_then(|p| p.imp().client.borrow().clone());
                card.set_album(&object.borrow::<Arc<subsonic::Album>>(), client);
            }
        });
        imp.grid.connect_activate(|grid, position| {
            let object = grid
                .model()
                .and_then(|model| model.item(position))
                .and_downcast::<glib::BoxedAnyObject>();
            if let (Some(object), Some(main)) = (object, MainView::of(grid)) {
                let album = (**object.borrow::<Arc<subsonic::Album>>()).clone();
                main.open_album_from(grid, album);
            }
        });
        let albums = gio::ListStore::new::<glib::BoxedAnyObject>();
        list_fill::attach(imp.grid.upcast_ref(), &albums, 24, 6);
        imp.grid.set_factory(Some(&factory));
        let _ = imp.albums.set(albums);
    }

    /// The name of the genre this page shows.
    pub(crate) fn genre(&self) -> String {
        self.imp().name.label().into()
    }

    /// The connection is back.
    pub(crate) fn set_client(&self, client: subsonic::Client) {
        for card in crate::genres::cards::<AlbumCard>(&self.imp().grid) {
            card.retry_cover(client.clone());
        }
        self.imp().client.replace(Some(client));
        self.load_cover();
    }

    fn load_cover(&self) {
        let imp = self.imp();
        let (ids, client) = (imp.covers.borrow().clone(), imp.client.borrow().clone());
        let side = tiled_cover::pixels(self, tiled_cover::PAGE);
        let covers = ids.clone();
        let wants = move |page: &Self| *page.imp().covers.borrow() == covers;
        tiled_cover::load_for(self, client, ids, side, wants, |page, texture| {
            let imp = page.imp();
            covers::show(&imp.cover, texture.as_ref());
            if let Some(backdrop) = imp.backdrop.get() {
                backdrop.set_page(texture.as_ref().and_then(tint::dominant_color));
            }
        });
    }

    /// Shows the genre as the library has it now.
    pub(crate) fn update(&self, albums: &[Arc<subsonic::Album>]) {
        if let Some(store) = self.imp().albums.get() {
            let shown = store.iter::<glib::BoxedAnyObject>().flatten();
            let same = shown.map(|object| object.borrow::<Arc<subsonic::Album>>().clone());
            if !same.eq(albums.iter().cloned()) {
                let objects: Vec<_> = albums
                    .iter()
                    .map(|album| glib::BoxedAnyObject::new(album.clone()))
                    .collect();
                store.splice(0, store.n_items(), &objects);
            }
        }
        let covers = crate::genres::covers_of(albums);
        if self.imp().covers.replace(covers.clone()) != covers {
            self.load_cover();
        }
        self.show_details();
        let (server, name) = (self.imp().server.borrow().clone(), self.genre());
        let page = self.downgrade();
        glib::spawn_future_local(async move {
            let read = runtime()
                .spawn_blocking(move || library::genre_song_ids(&server, &name))
                .await;
            if let (Some(page), Some(ids)) = (page.upgrade(), library::or_log(read)) {
                page.imp().song_ids.replace(ids);
                page.show_details();
                page.show_usable();
            }
        });
    }

    fn show_details(&self) {
        let imp = self.imp();
        let albums = imp.albums.get().map_or(0, |albums| albums.n_items());
        let mut parts = vec![format::albums_text(albums)];
        let songs = imp.song_ids.borrow().len();
        if songs > 0 {
            parts.push(format::tracks_text(songs as u32));
        }
        imp.details.set_label(&parts.join(" · "));
    }

    fn can_play(&self) -> bool {
        let ids = self.imp().song_ids.borrow();
        ids.iter().any(|id| downloads::can_play(id))
    }

    /// Shuffle is on while a song of the genre can play.
    fn show_usable(&self) {
        let button = &self.imp().shuffle_button;
        let can = self.can_play();
        if !can {
            crate::a11y::pass_focus_on(&button.get());
        }
        button.set_sensitive(can);
    }

    fn shuffle(&self) {
        let imp = self.imp();
        let mut ids = imp.song_ids.borrow().clone();
        ids.retain(|id| downloads::can_play(id));
        let ids = random_songs::pick(ids);
        let server = imp.server.borrow().clone();
        let page = self.downgrade();
        random_songs::play(
            &imp.shuffle_button,
            imp.client.borrow().clone(),
            move || library::load_songs(&server, &ids),
            gettext("Could not play random songs"),
            move || page.upgrade().is_some_and(|page| page.can_play()),
        );
    }
}
