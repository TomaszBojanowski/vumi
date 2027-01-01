//! Now-playing card at the bottom of the sidebar: cover, title, album and the
//! controls (player_controls.rs), tinted after the album cover.

use adw::subclass::prelude::*;
use gtk::glib;
use gtk::prelude::*;
use std::cell::RefCell;
use std::time::Duration;

use crate::main_view::MainView;
use crate::player_controls::PlayerControls;
use crate::{covers, player, tint};

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(file = "src/now_playing.blp")]
    pub struct NowPlaying {
        #[template_child]
        pub revealer: gtk::TemplateChild<gtk::Revealer>,
        #[template_child]
        pub card: gtk::TemplateChild<crate::tint_layer::TintPlayer>,
        #[template_child]
        pub cover: gtk::TemplateChild<gtk::Picture>,
        #[template_child]
        pub cover_button: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub cover_frame: gtk::TemplateChild<gtk::AspectFrame>,
        #[template_child]
        pub cover_placeholder: gtk::TemplateChild<gtk::Image>,
        #[template_child]
        pub top: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub title: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub artist: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub album: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub controls: gtk::TemplateChild<PlayerControls>,
        #[template_child]
        pub star_slot: gtk::TemplateChild<adw::Bin>,
        /// The song whose star is in `star_slot`.
        pub star_song: RefCell<Option<String>>,
        /// The cover on screen, so it is only reloaded when the album changes.
        pub cover_id: RefCell<Option<String>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for NowPlaying {
        // Must match "template $VumiNowPlaying" in the Blueprint file.
        const NAME: &'static str = "VumiNowPlaying";
        type Type = super::NowPlaying;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            crate::cover_image::Square::static_type();
            PlayerControls::static_type();
            crate::tint_layer::TintPlayer::static_type();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for NowPlaying {}
    impl WidgetImpl for NowPlaying {}
    impl BinImpl for NowPlaying {}
}

glib::wrapper! {
    pub struct NowPlaying(ObjectSubclass<imp::NowPlaying>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// The cover's height in the card, as in now_playing.blp, and on a low window.
const COVER: i32 = 252;
const COMPACT_COVER: i32 = 56;

impl NowPlaying {
    pub(crate) fn new() -> Self {
        let bar: Self = glib::Object::new();
        let imp = bar.imp();

        let controls = imp.controls.imp();
        imp.card.set_parts(&controls.progress, &controls.play_pause);
        controls.queue_button.connect_clicked(|button| {
            if let Some(main) = MainView::of(button) {
                main.toggle_queue();
            }
        });

        // The cover opens the album that is playing.
        let bar_weak = bar.downgrade();
        imp.cover_button.connect_clicked(move |_| {
            let Some(bar) = bar_weak.upgrade() else {
                return;
            };
            let Some(song) = player::get().current() else {
                return;
            };
            let Some(album) = crate::main_view::album_of(&song) else {
                return;
            };
            if let Some(main) = MainView::of(&bar) {
                main.open_album(album);
            }
        });
        imp.cover_button.set_cursor_from_name(Some("pointer"));

        let bar_weak = bar.downgrade();
        player::get().connect_changed(move || {
            if let Some(bar) = bar_weak.upgrade() {
                bar.update();
            }
        });
        bar
    }

    /// The card on a low window: a small cover beside the title and the
    /// artist instead of one as wide as the sidebar, so the sidebar's
    /// sections keep their room (main_view.blp, low_window). The album stays
    /// a click on the cover away.
    pub(crate) fn set_compact(&self, compact: bool) {
        let imp = self.imp();
        if compact {
            imp.top.set_orientation(gtk::Orientation::Horizontal);
            imp.cover_frame
                .set_size_request(COMPACT_COVER, COMPACT_COVER);
            imp.cover_placeholder.set_pixel_size(24);
        } else {
            imp.top.set_orientation(gtk::Orientation::Vertical);
            imp.cover_frame.set_size_request(-1, COVER);
            imp.cover_placeholder.set_pixel_size(48);
        }
        imp.album.set_visible(!compact);
    }

    /// Whether the queue is shown: a screen reader hears the queue button as
    /// expanded or collapsed.
    pub(crate) fn set_queue_shown(&self, shown: bool) {
        self.imp()
            .controls
            .imp()
            .queue_button
            .update_state(&[gtk::accessible::State::Expanded(Some(shown))]);
    }

    fn update(&self) {
        let imp = self.imp();
        let player = player::get();
        let Some(song) = player.current() else {
            imp.revealer.set_reveal_child(false);
            return;
        };

        imp.title.set_label(&song.title);
        imp.artist.set_label(song.artist.as_deref().unwrap_or(""));
        imp.album.set_label(song.album.as_deref().unwrap_or(""));
        // The cover button is "Go to Album"; a screen reader also hears the song.
        imp.cover_button
            .update_property(&[gtk::accessible::Property::Description(&crate::a11y::join(
                [song.title.as_str(), song.artist.as_deref().unwrap_or("")],
            ))]);

        // A star for the song, made anew only when the song changes: a rebuild
        // while it waits for the server would lose that wait.
        if imp.star_song.borrow().as_deref() != Some(song.id.as_str()) {
            imp.star_song.replace(Some(song.id.clone()));
            let star = crate::favorites::star_button(
                song.starred.is_some(),
                player.client(),
                crate::favorites::Favorite::Song(song.id.clone()),
            );
            adw::prelude::BinExt::set_child(&imp.star_slot.get(), Some(&star));
        }

        // A new cover, and a new colour, only when the album changes: the
        // album's cover, the one its page shows (covers::song_cover).
        let key = song.album_id.clone().or_else(|| song.cover_art.clone());
        // A hidden card waits for its cover before it slides in, so the
        // placeholder never shows first.
        let mut waiting = false;
        if *imp.cover_id.borrow() != key {
            imp.cover_id.replace(key.clone());
            match (covers::song_cover(&song), key) {
                // The old cover stays until the new one is ready: no blank flash.
                (Some(id), Some(key)) => {
                    waiting = !imp.revealer.reveals_child();
                    self.load_cover(player.client(), id, key);
                }
                _ => {
                    covers::show(&imp.cover, None);
                    imp.card.set_color(None);
                }
            }
        }
        if waiting {
            // A slow server must not hold the card back for long, though.
            let bar = self.downgrade();
            glib::timeout_add_local_once(Duration::from_millis(500), move || {
                if let Some(bar) = bar.upgrade()
                    && player::get().current().is_some()
                {
                    bar.imp().revealer.set_reveal_child(true);
                }
            });
        } else {
            imp.revealer.set_reveal_child(true);
        }
    }

    fn load_cover(&self, client: Option<subsonic::Client>, id: String, key: String) {
        covers::load_for(self, client, id, move |bar, texture| {
            let imp = bar.imp();
            if imp.cover_id.borrow().as_deref() != Some(key.as_str()) {
                return;
            }
            covers::show(&imp.cover, texture.as_ref());
            imp.card
                .set_color(texture.as_ref().and_then(tint::dominant_color));
            // The cover is in: a card that waited for it slides in now.
            imp.revealer.set_reveal_child(true);
        });
    }
}
