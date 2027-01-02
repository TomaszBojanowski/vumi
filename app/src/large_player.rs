//! The song that plays, over the whole window. One page for the whole run
//! (MainView::open_large_player); its large cover is there only while it is on
//! screen.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};

use crate::main_view::MainView;
use crate::player_controls::PlayerControls;
use crate::tint_layer::TintPlayer;
use crate::{covers, player, reconnect, tint};

/// Between the cover and the text under it, or beside it.
const GAP: i32 = 24;
const WIDE_GAP: i32 = 36;
/// The text's width where the cover is narrower, and its largest beside a cover.
const TEXT: i32 = 312;
const WIDE_TEXT: i32 = 440;
/// A cover lower than this stands beside the text, where there is room.
const LOW: i32 = 240;
/// The smallest cover; a window too low for it has none.
const SMALLEST: i32 = 96;
/// A cover with fewer pixels than the window has room for is not blown up,
/// but takes at least the place it has on its album's page.
const ALBUM_PAGE: i32 = 240;

/// Where the parts stand, from the start of the page: x, y, width, height.
#[derive(Debug, PartialEq)]
struct Places {
    /// None: no room for it.
    cover: Option<(i32, i32, i32)>,
    text: (i32, i32, i32, i32),
}

/// The text keeps the height it needs (`text_height`, for a width), the cover
/// gets what is left, up to `largest`.
fn places(width: i32, height: i32, largest: i32, text_height: impl Fn(i32) -> i32) -> Places {
    let narrow = TEXT.min(width);
    let under = (height - GAP - text_height(narrow)).min(width).min(largest);
    let beside = (width - WIDE_GAP - TEXT).min(height).min(largest);
    if under < LOW.min(largest) && beside > under.max(SMALLEST) {
        let text_width = WIDE_TEXT.min(width - WIDE_GAP - beside);
        let text_height = text_height(text_width).min(height);
        let x = (width - beside - WIDE_GAP - text_width) / 2;
        return Places {
            cover: Some((x, (height - beside) / 2, beside)),
            text: (
                x + beside + WIDE_GAP,
                (height - text_height) / 2,
                text_width,
                text_height,
            ),
        };
    }
    let text_width = narrow.max(under);
    let text_height = text_height(text_width).min(height);
    let x = (width - text_width) / 2;
    if under < SMALLEST {
        return Places {
            cover: None,
            text: (x, (height - text_height) / 2, text_width, text_height),
        };
    }
    let y = (height - under - GAP - text_height) / 2;
    Places {
        cover: Some(((width - under) / 2, y, under)),
        text: (x, y + under + GAP, text_width, text_height),
    }
}

mod imp {
    use super::*;

    /// Lays out the cover (its first child) and the text with the controls
    /// (its second): `places`.
    pub struct LargeBody {
        /// The side a cover of any size would have, and the largest this one may
        /// have (load_large_cover).
        pub room: Cell<i32>,
        pub largest: Cell<i32>,
        /// Told when the room has changed.
        pub on_room: RefCell<Option<Box<dyn Fn()>>>,
    }

    impl Default for LargeBody {
        fn default() -> Self {
            Self {
                room: Cell::new(0),
                largest: Cell::new(i32::MAX),
                on_room: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LargeBody {
        // Must match "$VumiLargeBody" in the Blueprint file.
        const NAME: &'static str = "VumiLargeBody";
        type Type = super::LargeBody;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for LargeBody {
        fn constructed(&self) {
            self.parent_constructed();
            // Measured and laid out below.
            self.obj().set_layout_manager(None::<gtk::LayoutManager>);
        }
    }

    impl WidgetImpl for LargeBody {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        /// What the text needs; the cover takes what it is given.
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(text) = self.obj().last_child() else {
                return (0, 0, -1, -1);
            };
            let for_size = match orientation {
                gtk::Orientation::Vertical if for_size >= 0 => for_size.min(TEXT),
                _ => for_size,
            };
            let (minimum, natural, _, _) = text.measure(orientation, for_size);
            (minimum, natural, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let obj = self.obj();
            let (Some(cover), Some(text)) = (obj.first_child(), obj.last_child()) else {
                return;
            };
            let places = |largest: i32| {
                places(width, height, largest, |width| {
                    text.measure(gtk::Orientation::Vertical, width).0
                })
            };
            let room = places(i32::MAX).cover.map_or(0, |(_, _, side)| side);
            let places = places(self.largest.get());
            let rtl = obj.direction() == gtk::TextDirection::Rtl;
            let place = |widget: &gtk::Widget, (x, y, w, h)| {
                let x = if rtl { width - x - w } else { x };
                widget.size_allocate(&gtk::Allocation::new(x, y, w, h), -1);
            };
            place(&text, places.text);
            cover.set_child_visible(places.cover.is_some());
            if let Some((x, y, side)) = places.cover {
                place(&cover, (x, y, side, side));
            }
            if self.room.replace(room) != room
                && let Some(on_room) = self.on_room.borrow().as_ref()
            {
                on_room();
            }
        }
    }

    impl BoxImpl for LargeBody {}

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(file = "src/large_player.blp")]
    pub struct LargePlayer {
        #[template_child]
        pub colors: gtk::TemplateChild<TintPlayer>,
        #[template_child]
        pub body: gtk::TemplateChild<super::LargeBody>,
        #[template_child]
        pub cover_button: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub cover_frame: gtk::TemplateChild<crate::cover_image::Square>,
        #[template_child]
        pub cover: gtk::TemplateChild<gtk::Picture>,
        #[template_child]
        pub names: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub title: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub artist_button: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub artist: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub album_button: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub album: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub star_slot: gtk::TemplateChild<adw::Bin>,
        #[template_child]
        pub controls: gtk::TemplateChild<PlayerControls>,
        pub main: glib::WeakRef<MainView>,
        /// The cover on screen, and the size asked of the server for it (0:
        /// the one the rest of the app shows).
        pub cover_id: RefCell<Option<String>>,
        pub cover_size: Cell<u32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LargePlayer {
        // Must match "template $VumiLargePlayer" in the Blueprint file.
        const NAME: &'static str = "VumiLargePlayer";
        type Type = super::LargePlayer;
        type ParentType = adw::NavigationPage;

        fn class_init(klass: &mut Self::Class) {
            crate::cover_image::Square::static_type();
            super::LargeBody::static_type();
            PlayerControls::static_type();
            TintPlayer::static_type();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for LargePlayer {}
    impl WidgetImpl for LargePlayer {}
    impl NavigationPageImpl for LargePlayer {}
}

glib::wrapper! {
    pub struct LargeBody(ObjectSubclass<imp::LargeBody>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

glib::wrapper! {
    pub struct LargePlayer(ObjectSubclass<imp::LargePlayer>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl LargePlayer {
    pub(crate) fn new(main: &MainView) -> Self {
        let page: Self = glib::Object::new();
        let imp = page.imp();
        imp.main.set(Some(main));
        let controls = imp.controls.imp();
        imp.colors
            .set_parts(&controls.progress, &controls.play_pause);
        imp.colors.fill_page();
        imp.cover_frame.set_grows(true);
        imp.cover_button.set_cursor_from_name(Some("pointer"));

        for button in [&imp.cover_button, &imp.album_button] {
            button.connect_clicked(glib::clone!(
                #[weak]
                page,
                move |_| page.open_album()
            ));
        }
        imp.artist_button.connect_clicked(glib::clone!(
            #[weak]
            page,
            move |_| page.open_artist()
        ));
        controls.queue_button.connect_clicked(glib::clone!(
            #[weak]
            page,
            move |_| {
                if let Some(main) = page.imp().main.upgrade() {
                    main.show_queue();
                }
            }
        ));

        let weak = page.downgrade();
        player::get().connect_changed(move || {
            if let Some(page) = weak.upgrade().filter(|page| page.is_mapped()) {
                page.update();
            }
        });
        let weak = page.downgrade();
        imp.body.imp().on_room.replace(Some(Box::new(move || {
            if let Some(page) = weak.upgrade() {
                page.load_large_cover();
            }
        })));
        page.connect_map(|page| {
            page.fit_names();
            page.update();
        });
        page.connect_unmap(|page| {
            covers::show(&page.imp().cover, None);
            page.imp().cover_id.take();
        });
        let weak = page.downgrade();
        reconnect::watch_offline(move |offline| {
            let Some(page) = weak.upgrade() else {
                return false;
            };
            // What the server could not give is asked for again.
            let imp = page.imp();
            if !offline && page.is_mapped() && imp.cover_size.get() == 0 {
                imp.cover_id.take();
                page.update();
            }
            true
        });
        page.follow_text_size();
        page
    }

    pub(crate) fn main(&self) -> Option<MainView> {
        self.imp().main.upgrade()
    }

    fn follow_text_size(&self) {
        let settings = self.settings();
        for property in ["gtk-xft-dpi", "gtk-font-name"] {
            let weak = self.downgrade();
            settings.connect_notify_local(Some(property), move |_, _| {
                if let Some(page) = weak.upgrade() {
                    page.fit_names();
                }
            });
        }
    }

    /// The names as tall as with a title of two lines: the cover and the
    /// buttons stay where they are from one song to the next.
    fn fit_names(&self) {
        let imp = self.imp();
        let (_, two_lines) = imp.title.create_pango_layout(Some("\n")).pixel_size();
        let height = |label: &gtk::Label| label.measure(gtk::Orientation::Vertical, -1).1;
        let spacing = 2 * imp.names.spacing();
        imp.names
            .set_height_request(two_lines + height(&imp.artist) + height(&imp.album) + spacing);
    }

    fn open_album(&self) {
        let album = player::get()
            .current()
            .and_then(|song| crate::main_view::album_of(&song));
        if let (Some(main), Some(album)) = (self.imp().main.upgrade(), album) {
            main.open_album(album);
        }
    }

    fn open_artist(&self) {
        let player = player::get();
        let Some(song) = player.current() else {
            return;
        };
        if let (Some(main), Some(id)) = (self.imp().main.upgrade(), song.artist_id) {
            let name = song.artist.unwrap_or_default();
            main.open_artist_from(self, &id, &name, player.client());
        }
    }

    fn update(&self) {
        let imp = self.imp();
        let player = player::get();
        let Some(song) = player.current() else {
            if let Some(main) = imp.main.upgrade() {
                main.leave_large_player();
            }
            return;
        };
        imp.title.set_label(&song.title);
        imp.artist.set_label(song.artist.as_deref().unwrap_or(""));
        imp.album.set_label(song.album.as_deref().unwrap_or(""));
        imp.artist_button.set_can_target(song.artist_id.is_some());
        imp.artist_button.set_focusable(song.artist_id.is_some());
        let has_album = song.album_id.is_some();
        for button in [&imp.cover_button, &imp.album_button] {
            button.set_can_target(has_album);
            button.set_focusable(has_album);
        }
        // The cover button is "Go to Album"; a screen reader also hears the song.
        imp.cover_button
            .update_property(&[gtk::accessible::Property::Description(&crate::a11y::join(
                [song.title.as_str(), song.artist.as_deref().unwrap_or("")],
            ))]);
        crate::favorites::show_star(&imp.star_slot, &song, player.client());
        self.show_cover(covers::song_cover(&song));
    }

    /// The cover `id`: at once as the rest of the app has it, then as sharp as
    /// its place asks for.
    fn show_cover(&self, id: Option<String>) {
        let imp = self.imp();
        let Some(id) = id else {
            imp.cover_id.take();
            covers::show(&imp.cover, None);
            imp.colors.set_color(None);
            return;
        };
        if imp.cover_id.borrow().as_ref() == Some(&id) {
            return;
        }
        imp.cover_id.replace(Some(id.clone()));
        imp.cover_size.set(0);
        covers::load_for(
            self,
            player::get().client(),
            id.clone(),
            move |page, texture| {
                let imp = page.imp();
                if imp.cover_id.borrow().as_deref() != Some(id.as_str()) {
                    return;
                }
                imp.colors
                    .set_color(texture.as_ref().and_then(tint::dominant_color));
                // A large one may have been quicker.
                if imp.cover_size.get() == 0 {
                    covers::show(&imp.cover, texture.as_ref());
                }
                page.load_large_cover();
            },
        );
    }

    /// Asks for the cover as large as the window has room for, unless it is there.
    fn load_large_cover(&self) {
        let imp = self.imp();
        let Some(id) = imp.cover_id.borrow().clone() else {
            return;
        };
        let scale = self.native().and_then(|native| native.surface());
        let scale = scale.map_or(1.0, |surface| surface.scale());
        let size = covers::large_size((f64::from(imp.body.imp().room.get()) * scale) as u32);
        if size <= imp.cover_size.get() {
            return;
        }
        imp.cover_size.set(size);
        covers::load_large_for(
            self,
            player::get().client(),
            id.clone(),
            size,
            move |page, texture| {
                let imp = page.imp();
                let current = imp.cover_id.borrow().as_deref() == Some(id.as_str());
                if !current || imp.cover_size.get() != size {
                    return;
                }
                match &texture {
                    Some(texture) => covers::show(&imp.cover, Some(texture)),
                    None => imp.cover_size.set(0),
                }
                // Smaller than asked for: the server has no more of it, or cannot be
                // reached.
                let shown = imp.cover.paintable();
                let pixels = shown.map_or(0, |shown| {
                    shown.intrinsic_width().max(shown.intrinsic_height())
                });
                page.set_largest(if pixels < size as i32 {
                    (f64::from(pixels) / scale) as i32
                } else {
                    i32::MAX
                });
            },
        );
    }

    fn set_largest(&self, side: i32) {
        let body = &self.imp().body;
        let side = side.max(ALBUM_PAGE);
        if body.imp().largest.replace(side) != side {
            body.queue_allocate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A text of 200 px, or 230 where it is narrow.
    fn text(width: i32) -> i32 {
        if width < 400 { 230 } else { 200 }
    }

    fn side(width: i32, height: i32) -> Option<i32> {
        let places = places(width, height, i32::MAX, text);
        places.cover.map(|(_, _, side)| side)
    }

    #[test]
    fn the_cover_grows_with_the_window() {
        // A phone, a small window, the usual one, a large screen.
        assert_eq!(side(312, 690), Some(312));
        assert_eq!(side(1232, 730), Some(476));
        assert_eq!(side(1232, 930), Some(676));
        assert_eq!(side(2512, 1370), Some(1116));
    }

    #[test]
    fn the_text_keeps_its_room() {
        for width in (312..2600).step_by(37) {
            for height in (230..1500).step_by(23) {
                let Places { cover, text: at } = places(width, height, i32::MAX, text);
                let (x, y, w, h) = at;
                let case = format!("{width}x{height}: {cover:?}, text {at:?}");
                assert!(h >= text(w), "{case}");
                assert!(
                    x >= 0 && y >= 0 && x + w <= width && y + h <= height,
                    "{case}"
                );
                let Some((cx, cy, side)) = cover else {
                    assert!(height < 230 + GAP + SMALLEST, "{case}");
                    continue;
                };
                assert!(side >= SMALLEST, "{case}");
                assert!(cx >= 0 && cy >= 0 && cy + side <= height, "{case}");
                assert!(cx + side + WIDE_GAP <= x || cy + side + GAP <= y, "{case}");
            }
        }
    }

    #[test]
    fn a_low_window_has_the_cover_beside_the_text() {
        let Places { cover, text: at } = places(1232, 300, i32::MAX, text);
        let (x, _, side) = cover.unwrap();
        assert_eq!((side, at.0), (300, x + 300 + WIDE_GAP));
        // Too low and too narrow for both.
        assert_eq!(places(312, 250, i32::MAX, text).cover, None);
    }

    #[test]
    fn a_small_picture_is_not_blown_up() {
        let Places { cover, text: at } = places(1232, 930, 400, text);
        let (x, y, side) = cover.unwrap();
        assert_eq!((side, x, at.0), (400, 416, 416));
        assert_eq!(at.1, y + 400 + GAP);
    }
}
