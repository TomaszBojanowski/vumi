//! Search results: a row of artists and the shared results view
//! (results_view.rs) on a page of its own, shown on top of the library; the
//! sidebar search field updates it.

use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::glib;
use gtk::prelude::*;
use std::cell::RefCell;
use std::sync::Arc;

use crate::artist_card::ArtistCard;
use crate::main_view::{ArtistItem, MainView};
use crate::results_view::ResultsView;
use crate::shelf::{add_arrows, connect_arrows, connect_drag, connect_wheel};

/// An artist in the row as shown: the id, the name, the number of albums, the
/// picture.
pub(crate) type ShownArtist = (String, String, u32, Option<String>);

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(file = "src/search_page.blp")]
    pub struct SearchPage {
        #[template_child]
        pub results: gtk::TemplateChild<ResultsView>,
        #[template_child]
        pub narrow: gtk::TemplateChild<adw::Breakpoint>,
        #[template_child]
        pub artists_section: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub artists_arrows: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub artists_scroll: gtk::TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub artists_row: gtk::TemplateChild<gtk::Box>,
        /// The artists in the row and whether their pictures could be fetched:
        /// the same ones again keep their cards.
        pub artists_shown: RefCell<(Vec<super::ShownArtist>, bool)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SearchPage {
        // Must match "template $VumiSearchPage" in the Blueprint file.
        const NAME: &'static str = "VumiSearchPage";
        type Type = super::SearchPage;
        type ParentType = adw::NavigationPage;

        fn class_init(klass: &mut Self::Class) {
            // The results view is used in this template, so its type must exist.
            ResultsView::static_type();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for SearchPage {
        fn constructed(&self) {
            self.parent_constructed();
            self.results.set_empty(
                "system-search-symbolic",
                &gettext("No Results"),
                &gettext("Try other words"),
            );
            self.results.set_header_top(&self.artists_section.get());
            let (previous, next) = add_arrows(
                &self.artists_arrows,
                &gettext("Previous Artists"),
                &gettext("Next Artists"),
            );
            connect_arrows(&self.artists_scroll, &previous, &next);
            connect_wheel(&self.artists_scroll);
            connect_drag(&self.artists_scroll);
            // The row stands in the song list, which would take the arrow keys.
            let keys = gtk::EventControllerKey::new();
            keys.connect_key_pressed(glib::clone!(
                #[weak(rename_to = row)]
                self.artists_row,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, key, _, _| {
                    let direction = match key {
                        gtk::gdk::Key::Left => gtk::DirectionType::Left,
                        gtk::gdk::Key::Right => gtk::DirectionType::Right,
                        _ => return glib::Propagation::Proceed,
                    };
                    row.child_focus(direction).into()
                }
            ));
            self.artists_row.add_controller(keys);
            self.narrow.connect_apply(glib::clone!(
                #[weak(rename_to = results)]
                self.results,
                move |_| results.set_narrow(true)
            ));
            self.narrow.connect_unapply(glib::clone!(
                #[weak(rename_to = results)]
                self.results,
                move |_| results.set_narrow(false)
            ));
        }
    }
    impl WidgetImpl for SearchPage {}
    impl NavigationPageImpl for SearchPage {}
}

glib::wrapper! {
    pub struct SearchPage(ObjectSubclass<imp::SearchPage>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl SearchPage {
    pub(crate) fn new() -> Self {
        let page: Self = glib::Object::new();
        crate::offline_banner::attach(&page);
        page
    }

    /// Shows what a search found.
    pub(crate) fn show(
        &self,
        artists: &[glib::BoxedAnyObject],
        albums: &[Arc<subsonic::Album>],
        songs: Vec<subsonic::Song>,
        client: Option<subsonic::Client>,
    ) {
        self.show_artists(artists, client.clone());
        self.imp()
            .results
            .show_under(!artists.is_empty(), albums, songs, client);
    }

    fn show_artists(&self, artists: &[glib::BoxedAnyObject], client: Option<subsonic::Client>) {
        let imp = self.imp();
        let shown = artists
            .iter()
            .map(|artist| {
                let artist = artist.borrow::<ArtistItem>();
                (
                    artist.id.clone(),
                    artist.name.clone(),
                    artist.albums,
                    artist.picture.clone(),
                )
            })
            .collect();
        let shown = (shown, client.is_some());
        if *imp.artists_shown.borrow() == shown {
            return;
        }
        let before = imp.artists_shown.replace(shown);

        // The buttons there are get the new artists (a search at every key).
        let mut next = imp.artists_row.first_child();
        for (index, artist) in imp.artists_shown.borrow().0.iter().enumerate() {
            let button = next.unwrap_or_else(|| {
                let button = self.artist_button(index);
                imp.artists_row.append(&button);
                button.upcast()
            });
            next = button.next_sibling();
            let same = before.1 == client.is_some() && before.0.get(index) == Some(artist);
            if let Some(card) = button
                .first_child()
                .and_downcast::<ArtistCard>()
                .filter(|_| !same)
            {
                let (_, name, albums, picture) = artist;
                card.set_artist(name, *albums, picture.clone(), None, client.clone());
            }
        }
        while let Some(button) = next {
            next = button.next_sibling();
            imp.artists_row.remove(&button);
        }
        imp.artists_scroll.hadjustment().set_value(0.0);
        imp.artists_section.set_visible(!artists.is_empty());
    }

    /// An artist card in a flat button; a click opens the page of the artist
    /// who is at `index` in the row then.
    fn artist_button(&self, index: usize) -> gtk::Button {
        let button = gtk::Button::builder()
            .child(&ArtistCard::new())
            // The picture and the room around it: the cards are as wide whatever
            // the name.
            .width_request(144)
            .css_classes(["flat", "shelf-card"])
            .build();
        let page = self.downgrade();
        button.connect_clicked(move |button| {
            let artist = page
                .upgrade()
                .and_then(|page| page.imp().artists_shown.borrow().0.get(index).cloned());
            if let (Some((id, name, ..)), Some(main)) = (artist, MainView::of(button)) {
                // Offline too: the page shows the albums in the library.
                let client = main.imp().client.borrow().clone();
                main.open_artist_from(button, &id, &name, client);
            }
        });
        button
    }
}
