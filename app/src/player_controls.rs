//! The position in the song that plays and the buttons of the player. Only while
//! music plays, and they are on screen, do they refresh the position, twice a
//! second.

use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::glib;
use gtk::prelude::*;
use std::cell::RefCell;
use std::time::Duration;

use crate::{format, player};

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(file = "src/player_controls.blp")]
    pub struct PlayerControls {
        #[template_child]
        pub progress: gtk::TemplateChild<gtk::Scale>,
        #[template_child]
        pub elapsed: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub total: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub volume_button: gtk::TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub volume_scale: gtk::TemplateChild<gtk::Scale>,
        #[template_child]
        pub queue_button: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub repeat_button: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub previous: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub play_pause: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub next: gtk::TemplateChild<gtk::Button>,
        /// A seek waiting for the drag to pause; the timer leaves the slider alone meanwhile.
        pub seek_pending: RefCell<Option<glib::SourceId>>,
        /// The progress timer; it exists only while music plays and the position
        /// is on screen.
        pub timer: RefCell<Option<glib::SourceId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PlayerControls {
        // Must match "template $VumiPlayerControls" in the Blueprint file.
        const NAME: &'static str = "VumiPlayerControls";
        type Type = super::PlayerControls;
        type ParentType = gtk::Box;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for PlayerControls {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().follow_player();
        }
    }
    impl WidgetImpl for PlayerControls {}
    impl BoxImpl for PlayerControls {}
}

glib::wrapper! {
    pub struct PlayerControls(ObjectSubclass<imp::PlayerControls>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl PlayerControls {
    fn follow_player(&self) {
        let imp = self.imp();
        imp.play_pause
            .connect_clicked(|_| player::get().toggle_pause());
        imp.volume_scale
            .connect_value_changed(|scale| player::get().set_volume(scale.value()));
        // The scroll wheel over the button: 5% a step, without opening it.
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        scroll.connect_scroll(|_, _, dy| {
            let player = player::get();
            player.set_volume(player.volume() - dy * 0.05);
            glib::Propagation::Stop
        });
        imp.volume_button.add_controller(scroll);
        imp.previous.connect_clicked(|_| player::get().previous());
        imp.next.connect_clicked(|_| player::get().next());

        self.show_repeat();
        let weak = self.downgrade();
        crate::settings().connect_changed(Some("repeat"), move |_, _| {
            if let Some(controls) = weak.upgrade() {
                controls.show_repeat();
            }
        });

        // Only a drag by the user seeks; updates from the timer do not. The seek
        // waits until the drag pauses for a moment: seeking on every step
        // flushes the stream and asks the server again each time.
        let weak = self.downgrade();
        imp.progress.connect_change_value(move |_, _, value| {
            let Some(controls) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if let Some(id) = controls.imp().seek_pending.take() {
                id.remove();
            }
            // A screen reader hears the new place at once (arrow keys too).
            let progress = &controls.imp().progress;
            progress.update_property(&[gtk::accessible::Property::ValueText(
                &crate::a11y::position(value.max(0.0) as u64, progress.adjustment().upper() as u64),
            )]);
            let weak = controls.downgrade();
            let id = glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if let Some(controls) = weak.upgrade() {
                    controls.imp().seek_pending.take();
                }
                player::get().seek(value);
            });
            controls.imp().seek_pending.replace(Some(id));
            glib::Propagation::Proceed
        });

        let weak = self.downgrade();
        player::get().connect_changed(move || {
            if let Some(controls) = weak.upgrade() {
                controls.update();
            }
        });
        // The volume, whoever changed it (here, the scroll wheel, MPRIS).
        let weak = self.downgrade();
        player::get().connect_volume_changed(move |volume| {
            if let Some(controls) = weak.upgrade() {
                controls.show_volume(volume);
            }
        });
        self.show_volume(player::get().volume());
        // A jump while paused: the timer is not running, and the player
        // still answers with the old position until the seek has landed.
        let weak = self.downgrade();
        player::get().connect_seeked(move |seconds| {
            if let Some(controls) = weak.upgrade() {
                controls.show_position(seconds);
            }
        });
        // The timer runs only while the card is on screen: a hidden window
        // or a folded sidebar shows no position.
        self.connect_map(|controls| {
            if player::get().is_playing() {
                controls.start_timer();
            }
            controls.tick();
        });
        self.connect_unmap(|controls| controls.stop_timer());
    }

    /// The repeat button in the mode it is in: another icon for each, and a
    /// background while anything repeats.
    fn show_repeat(&self) {
        let mode = player::repeat_mode();
        let button = &self.imp().repeat_button;
        button.set_icon_name(match mode.as_str() {
            "queue" => "media-playlist-repeat-symbolic",
            "track" => "media-playlist-repeat-song-symbolic",
            _ => "media-playlist-consecutive-symbolic",
        });
        button.set_tooltip_text(Some(&player::repeat_text(&mode)));
        if mode == "none" {
            button.remove_css_class("repeating");
        } else {
            button.add_css_class("repeating");
        }
    }

    /// The slider and the icon of the volume button.
    fn show_volume(&self, volume: f64) {
        let imp = self.imp();
        if (imp.volume_scale.value() - volume).abs() > 1e-4 {
            imp.volume_scale.set_value(volume);
        }
        // "40%", not the slider's 0.4.
        imp.volume_scale
            .update_property(
                &[gtk::accessible::Property::ValueText(&crate::a11y::percent(
                    volume,
                ))],
            );
        imp.volume_button.set_icon_name(match volume {
            v if v <= 0.0 => "audio-volume-muted-symbolic",
            v if v < 0.34 => "audio-volume-low-symbolic",
            v if v < 0.67 => "audio-volume-medium-symbolic",
            _ => "audio-volume-high-symbolic",
        });
    }

    fn update(&self) {
        let imp = self.imp();
        let player = player::get();
        let Some(song) = player.current() else {
            self.stop_timer();
            return;
        };
        imp.progress
            .adjustment()
            .set_upper(song.duration.unwrap_or(0).max(1) as f64);

        if player.is_playing() {
            imp.play_pause
                .set_icon_name("media-playback-pause-symbolic");
            imp.play_pause.set_tooltip_text(Some(&gettext("Pause")));
            self.start_timer();
        } else {
            imp.play_pause
                .set_icon_name("media-playback-start-symbolic");
            imp.play_pause.set_tooltip_text(Some(&gettext("Play")));
            self.stop_timer();
        }
        self.tick();
    }

    fn start_timer(&self) {
        let imp = self.imp();
        if imp.timer.borrow().is_some() || !self.is_mapped() {
            return;
        }
        let controls = self.downgrade();
        let id = glib::timeout_add_local(Duration::from_millis(500), move || {
            match controls.upgrade() {
                Some(controls) => {
                    controls.tick();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            }
        });
        imp.timer.replace(Some(id));
    }

    fn stop_timer(&self) {
        if let Some(id) = self.imp().timer.take() {
            id.remove();
        }
    }

    /// Moves the progress line and the time label to the current position:
    /// where the track is, or where it is going to start (resuming, and after
    /// a failed stream, where Play goes on from).
    fn tick(&self) {
        self.show_position(player::get().resume_position().unwrap_or(0.0));
    }

    fn show_position(&self, position: f64) {
        let imp = self.imp();
        // The user is dragging the slider: do not pull it back.
        if imp.seek_pending.borrow().is_some() {
            return;
        }
        imp.progress.set_value(position);
        let duration = imp.progress.adjustment().upper() as u64;
        imp.elapsed.set_label(&format::clock(position as u64));
        imp.total.set_label(&format::clock(duration));
        // "1:23 of 2:18", not a number of seconds.
        imp.progress
            .update_property(&[gtk::accessible::Property::ValueText(
                &crate::a11y::position(position as u64, duration),
            )]);
    }
}
