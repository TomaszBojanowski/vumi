//! Artist page: photo, name, biography and the artist's albums.
//! The layout lives in artist_page.blp; this file only holds the behaviour.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::glib;
use std::cell::{Cell, OnceCell, RefCell};

use crate::album_card::AlbumCard;
use crate::tint_layer::TintLayer;
use crate::{about, covers, downloads, error_message, reconnect, runtime, tint};

/// The size of a long name: that of Adwaita's title-2, next to title-1.
const SMALLER_NAME: f64 = 136.0 / 181.0;

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(file = "src/artist_page.blp")]
    pub struct ArtistPage {
        #[template_child]
        pub toolbar: gtk::TemplateChild<adw::ToolbarView>,
        /// The layer under the page in the colour of the photo.
        pub backdrop: OnceCell<TintLayer>,
        #[template_child]
        pub bar: gtk::TemplateChild<adw::HeaderBar>,
        #[template_child]
        pub header: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub content: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub scroller: gtk::TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub avatar: gtk::TemplateChild<adw::Avatar>,
        #[template_child]
        pub name: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub details: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub play_button: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub shuffle_button: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub about: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub about_text: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub about_more: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub albums: gtk::TemplateChild<gtk::FlowBox>,
        #[template_child]
        pub narrow: gtk::TemplateChild<adw::Breakpoint>,
        pub is_narrow: Cell<bool>,
        #[template_child]
        pub albums_section: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub error_status: gtk::TemplateChild<adw::StatusPage>,
        /// The albums in the same order as the cards, to know which one was clicked.
        pub album_list: RefCell<Vec<subsonic::Album>>,
        pub client: RefCell<Option<subsonic::Client>>,
        /// Which artist this page shows, so an open page can be found again.
        pub artist_id: RefCell<String>,
        /// A check of the name's size waits for the next frame.
        pub name_check: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ArtistPage {
        // Must match "template $VumiArtistPage" in the Blueprint file.
        const NAME: &'static str = "VumiArtistPage";
        type Type = super::ArtistPage;
        type ParentType = adw::NavigationPage;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for ArtistPage {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            // Another width, or another height of the page: its text size too.
            self.scroller
                .hadjustment()
                .connect_page_size_notify(glib::clone!(
                    #[weak]
                    obj,
                    move |_| obj.fit_name()
                ));
            self.scroller
                .vadjustment()
                .connect_upper_notify(glib::clone!(
                    #[weak]
                    obj,
                    move |_| obj.fit_name()
                ));
        }
    }
    impl WidgetImpl for ArtistPage {}
    impl NavigationPageImpl for ArtistPage {}
}

/// What the library knows of an artist: the page shows it while offline.
#[derive(Default)]
pub(crate) struct LocalArtist {
    pub(crate) albums: Vec<subsonic::Album>,
    /// The cover id of the artist's picture, if the server gave one.
    pub(crate) picture: Option<String>,
}

glib::wrapper! {
    pub struct ArtistPage(ObjectSubclass<imp::ArtistPage>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ArtistPage {
    /// The id of the artist this page shows.
    pub(crate) fn artist_id(&self) -> String {
        self.imp().artist_id.borrow().clone()
    }

    /// `client` is None while offline: the page shows what the library
    /// knows (`local`), and set_client fills it from the server once it is
    /// back.
    pub(crate) fn new(
        id: &str,
        name: &str,
        client: Option<subsonic::Client>,
        local: LocalArtist,
    ) -> Self {
        let page: Self = glib::Object::new();
        crate::offline_banner::attach(&page);
        let imp = page.imp();

        page.set_title(name);
        imp.name.set_label(name);
        crate::page_title::follow(&imp.bar, &imp.scroller, &*imp.content, &imp.name);
        if let Some(backdrop) = TintLayer::under(&imp.toolbar.get()) {
            let _ = imp.backdrop.set(backdrop);
        }
        imp.avatar.set_text(Some(name));
        imp.client.replace(client.clone());
        imp.artist_id.replace(id.to_string());

        // A click on an album card opens that album on top of this page.
        let page_weak = page.downgrade();
        imp.albums.connect_child_activated(move |_, child| {
            let Some(page) = page_weak.upgrade() else {
                return;
            };
            let imp = page.imp();
            let album = imp.album_list.borrow().get(child.index() as usize).cloned();
            let Some(album) = album else {
                return;
            };
            // Back to the album's page if it is open already.
            if let Some(main) = crate::main_view::MainView::of(&page) {
                main.open_album_from(&page, album);
            }
        });

        for (button, shuffle) in [(&imp.play_button, false), (&imp.shuffle_button, true)] {
            button.connect_clicked(glib::clone!(
                #[weak]
                page,
                move |_| {
                    let songs = crate::player::QueueOf::Songs;
                    crate::cover_play::play_albums(&page, page.playable_albums(), shuffle, songs);
                }
            ));
        }
        imp.narrow.connect_apply(glib::clone!(
            #[weak]
            page,
            move |_| page.set_narrow(true)
        ));
        imp.narrow.connect_unapply(glib::clone!(
            #[weak]
            page,
            move |_| page.set_narrow(false)
        ));
        let weak = page.downgrade();
        downloads::watch(move || {
            let Some(page) = weak.upgrade() else {
                return false;
            };
            page.show_usable();
            true
        });

        match client {
            Some(client) => {
                page.load_artist(client.clone(), id.to_string());
                page.load_biography(client, id.to_string());
            }
            None => page.show_albums(local.albums, None, local.picture),
        }
        page
    }

    /// In a narrow page the covers are as wide as their cells.
    fn set_narrow(&self, narrow: bool) {
        let imp = self.imp();
        imp.is_narrow.set(narrow);
        let mut cell = imp.albums.first_child();
        while let Some(widget) = cell {
            if let Some(card) = widget.first_child().and_downcast::<AlbumCard>() {
                card.set_cover_grows(narrow);
            }
            cell = widget.next_sibling();
        }
    }

    /// The albums on the page that can play, in its order: all with the server,
    /// without it those with a song on this computer.
    fn playable_albums(&self) -> Vec<String> {
        let albums = self.imp().album_list.borrow();
        let mut ids: Vec<String> = albums.iter().map(|album| album.id.clone()).collect();
        if reconnect::is_offline() {
            let here = downloads::songs_here();
            ids.retain(|id| here.iter().any(|song| song.album_id.as_ref() == Some(id)));
        }
        ids
    }

    /// Play and Shuffle are on while an album here can play.
    fn show_usable(&self) {
        let can = !self.playable_albums().is_empty();
        for button in [&self.imp().play_button, &self.imp().shuffle_button] {
            if !can {
                crate::a11y::pass_focus_on(&button.get());
            }
            button.set_sensitive(can);
        }
    }

    /// A name that takes more than two lines at its usual size is a size
    /// smaller. On the next frame, when the page has its width.
    fn fit_name(&self) {
        if self.imp().name_check.replace(true) {
            return;
        }
        let page = self.downgrade();
        self.add_tick_callback(move |_, _| {
            let Some(page) = page.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let imp = page.imp();
            imp.name_check.set(false);
            // Without the attributes below: always at the usual size.
            let layout = imp.name.create_pango_layout(Some(&imp.name.text()));
            let mut width = imp.header.width();
            if imp.header.orientation() == gtk::Orientation::Horizontal {
                width -= imp.avatar.size() + imp.header.spacing();
            }
            layout.set_width(width * gtk::pango::SCALE);
            layout.set_wrap(gtk::pango::WrapMode::WordChar);
            let smaller = gtk::pango::AttrList::new();
            if layout.line_count() > 2 {
                smaller.insert(gtk::pango::AttrFloat::new_scale(SMALLER_NAME));
            }
            imp.name.set_attributes(Some(&smaller));
            glib::ControlFlow::Break
        });
    }

    /// The connection is back: a page made offline fetches the artist (its
    /// cards stay until the answer replaces them), and one without its albums
    /// tries again: the answer it waits for may have gone with the connection.
    pub(crate) fn set_client(&self, client: subsonic::Client) {
        let imp = self.imp();
        if imp.client.borrow().is_some() && imp.albums.first_child().is_some() {
            return;
        }
        imp.client.replace(Some(client.clone()));
        let id = self.artist_id();
        self.load_artist(client.clone(), id.clone());
        self.load_biography(client, id);
    }

    fn load_artist(&self, client: subsonic::Client, id: String) {
        let page = self.downgrade();
        let client_for_cards = client.clone();
        glib::spawn_future_local(async move {
            let result = runtime()
                .spawn(async move { client.artist(&id).await })
                .await;
            let Some(page) = page.upgrade() else {
                return;
            };
            match result {
                Ok(Ok(artist)) => {
                    page.show_albums(artist.album, Some(client_for_cards), artist.cover_art)
                }
                Ok(Err(e)) => {
                    eprintln!("Could not fetch the artist: {e}");
                    reconnect::answer_failed(&e);
                    // The albums shown stay when they could not be fetched again;
                    // the next connection tries once more.
                    page.imp().client.take();
                    if page.imp().albums.first_child().is_none() {
                        page.show_error(&error_message(&e));
                    }
                }
                Err(_) => page.show_error(&gettext("Something went wrong. Please try again.")),
            }
        });
    }

    /// The albums give way to why they could not be fetched.
    fn show_error(&self, message: &str) {
        let imp = self.imp();
        imp.albums_section.set_visible(false);
        // The description is markup; a server's message may hold "&" or "<".
        imp.error_status
            .set_description(Some(&glib::markup_escape_text(message)));
        imp.error_status.set_visible(true);
    }

    /// The artist's albums as cards, and the photo; without a client (offline)
    /// the covers and the photo come from the disk cache. Cards shown before
    /// (the library's, offline) get the new albums, so the keyboard stays.
    fn show_albums(
        &self,
        albums: Vec<subsonic::Album>,
        client: Option<subsonic::Client>,
        picture: Option<String>,
    ) {
        let imp = self.imp();

        imp.details
            .set_label(&crate::format::albums_text(albums.len() as u32));

        imp.error_status.set_visible(false);
        imp.albums_section.set_visible(true);
        for (index, album) in (0..).zip(&albums) {
            let shown = imp.albums.child_at_index(index);
            let card = shown.and_then(|cell| cell.child()).and_downcast();
            let card: AlbumCard = card.unwrap_or_else(|| {
                let card = AlbumCard::new();
                card.set_cover_grows(imp.is_narrow.get());
                imp.albums.append(&card);
                card
            });
            card.set_album(album, client.clone());
        }
        while let Some(cell) = imp.albums.child_at_index(albums.len() as i32) {
            imp.albums.remove(&cell);
        }

        // The photo goes through the same disk cache as album covers, and gives the
        // page its colour; without one the first album does.
        let photo = picture.is_some();
        let first = || albums.first().and_then(|album| album.cover_art.clone());
        if let Some(cover) = picture.or_else(first) {
            covers::load_for(self, client, cover, move |page, texture| {
                let Some(texture) = texture else {
                    return;
                };
                let imp = page.imp();
                if photo {
                    imp.avatar.set_custom_image(Some(&texture));
                }
                if let Some(backdrop) = imp.backdrop.get() {
                    backdrop.set_page(tint::dominant_color(&texture));
                }
            });
        }

        imp.album_list.replace(albums);
        self.show_usable();
    }

    fn load_biography(&self, client: subsonic::Client, id: String) {
        let page = self.downgrade();
        glib::spawn_future_local(async move {
            let result = runtime()
                .spawn(async move { client.artist_info(&id).await })
                .await;
            let (Some(page), Ok(Ok(info))) = (page.upgrade(), result) else {
                return;
            };
            let text = info
                .biography
                .as_deref()
                .map(about::plain_text)
                .unwrap_or_default();
            if !text.is_empty() {
                let imp = page.imp();
                about::fill(&imp.about, &imp.about_text, &imp.about_more, &text);
            }
        });
    }
}
