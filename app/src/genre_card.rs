//! One genre in the Genres grid: a cover, the name and the number of albums.
//! The grid reuses cards while scrolling, so set_genre() is called many times
//! on the same card.

use adw::subclass::prelude::*;
use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};

use crate::cover_image::Square;
use crate::{covers, tiled_cover};

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(file = "src/genre_card.blp")]
    pub struct GenreCard {
        #[template_child]
        pub cover_frame: gtk::TemplateChild<Square>,
        #[template_child]
        pub cover: gtk::TemplateChild<gtk::Picture>,
        #[template_child]
        pub name: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub albums: gtk::TemplateChild<gtk::Label>,
        /// The covers this card's own is made of.
        pub covers: RefCell<Vec<String>>,
        /// The size of the cover it shows or is waiting for, in pixels; 0: none.
        pub side: Cell<usize>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for GenreCard {
        const NAME: &'static str = "VumiGenreCard";
        type Type = super::GenreCard;
        type ParentType = gtk::Box;

        fn class_init(klass: &mut Self::Class) {
            // The template uses it.
            Square::static_type();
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
            self.cover_frame.set_grows(true);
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

    /// The cover comes once the card is near what the grid shows (show_cover).
    pub(crate) fn set_genre(&self, name: &str, albums: u32, covers: Vec<String>) {
        let imp = self.imp();
        imp.name.set_label(name);
        let count = crate::format::albums_text(albums);
        imp.albums.set_label(&count);
        self.update_property(&[gtk::accessible::Property::Label(&crate::a11y::join([
            name,
            count.as_str(),
        ]))]);

        self.drop_cover();
        imp.covers.replace(covers);
    }

    /// Loads the cover at the size the card has now, unless it is there.
    pub(crate) fn show_cover(&self, client: Option<subsonic::Client>) {
        let imp = self.imp();
        let side = tiled_cover::pixels(self, imp.cover_frame.width());
        if imp.side.replace(side) == side {
            return;
        }
        let ids = imp.covers.borrow().clone();
        let covers = ids.clone();
        // Another genre, another size, or off the screen meanwhile.
        let wants = move |card: &Self| {
            let imp = card.imp();
            imp.side.get() == side && *imp.covers.borrow() == covers
        };
        tiled_cover::load_for(self, client, ids, side, wants, |card, texture| {
            covers::show(&card.imp().cover, texture.as_ref());
        });
    }

    pub(crate) fn drop_cover(&self) {
        let imp = self.imp();
        if imp.side.replace(0) != 0 {
            covers::show(&imp.cover, None);
        }
    }

    /// The next show_cover() loads the cover again; until then this one stays.
    pub(crate) fn ask_again(&self) {
        self.imp().side.set(0);
    }
}
