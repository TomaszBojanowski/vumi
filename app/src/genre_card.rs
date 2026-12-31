//! One genre in the Genres grid: a cover, the name and the number of albums.
//! The grid reuses cards while scrolling, so set_genre() is called many times
//! on the same card.

use adw::subclass::prelude::*;
use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};

use crate::cover_image::CoverImage;
use crate::covers;

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(file = "src/genre_card.blp")]
    pub struct GenreCard {
        #[template_child]
        pub cover: gtk::TemplateChild<CoverImage>,
        #[template_child]
        pub name: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub albums: gtk::TemplateChild<gtk::Label>,
        /// Which cover this card shows or is waiting for right now, and
        /// whether it is on screen.
        pub cover_id: RefCell<Option<String>>,
        pub cover_shown: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for GenreCard {
        const NAME: &'static str = "VumiGenreCard";
        type Type = super::GenreCard;
        type ParentType = gtk::Box;

        fn class_init(klass: &mut Self::Class) {
            // The template uses it.
            CoverImage::static_type();
            klass.bind_template();
            // A group with a name ("Jazz, 191 albums"): the grid's cell is
            // read by that name.
            klass.set_accessible_role(gtk::AccessibleRole::Group);
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for GenreCard {
        fn constructed(&self) {
            self.parent_constructed();
            // The whole name on hover, not as tooltip-text: that would be read
            // out as well (album_card.rs).
            let card = self.obj();
            card.set_has_tooltip(true);
            card.connect_query_tooltip(|card, _, _, _, tooltip| {
                tooltip.set_text(Some(&card.imp().name.label()));
                true
            });
        }
    }
    impl WidgetImpl for GenreCard {}
    impl BoxImpl for GenreCard {}
}

glib::wrapper! {
    pub struct GenreCard(ObjectSubclass<imp::GenreCard>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl GenreCard {
    pub(crate) fn new() -> Self {
        glib::Object::new()
    }

    pub(crate) fn set_genre(
        &self,
        name: &str,
        albums: u32,
        cover: Option<String>,
        client: Option<subsonic::Client>,
    ) {
        let imp = self.imp();
        imp.name.set_label(name);
        let count = crate::format::albums_text(albums);
        imp.albums.set_label(&count);
        self.update_property(&[gtk::accessible::Property::Label(&crate::a11y::join([
            name,
            count.as_str(),
        ]))]);

        self.clear();
        imp.cover_id.replace(cover);
        self.load_cover(client);
    }

    fn load_cover(&self, client: Option<subsonic::Client>) {
        let Some(id) = self.imp().cover_id.borrow().clone() else {
            return;
        };
        covers::load_for(self, client, id.clone(), move |card, texture| {
            let imp = card.imp();
            if imp.cover_id.borrow().as_deref() == Some(id.as_str()) {
                imp.cover.set_texture(texture.as_ref());
                imp.cover_shown.set(texture.is_some());
            }
        });
    }

    /// Called once the app is connected: fetch the cover if it is not there.
    pub(crate) fn retry_cover(&self, client: subsonic::Client) {
        if !self.imp().cover_shown.get() {
            self.load_cover(Some(client));
        }
    }

    pub(crate) fn clear(&self) {
        let imp = self.imp();
        imp.cover.set_texture(None);
        imp.cover_shown.set(false);
        imp.cover_id.replace(None);
    }
}
