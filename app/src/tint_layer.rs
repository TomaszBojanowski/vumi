//! A layer in the colour of a cover, drawn by the widget itself. A new colour
//! redraws this layer alone, where a CSS rule reloads the app's stylesheet and
//! restyles the whole window.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

use crate::tint;

mod imp {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    pub struct TintLayer {
        /// The cover colour; none draws nothing.
        pub color: Cell<Option<(u8, u8, u8)>>,
        /// Redraws in the colours of the other style (light, dark).
        pub dark_handler: RefCell<Option<glib::SignalHandlerId>>,
        /// Redraws when "Cover Colors" is turned on or off in Preferences.
        pub setting_handler: RefCell<Option<glib::SignalHandlerId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TintLayer {
        const NAME: &'static str = "VumiTintLayer";
        type Type = super::TintLayer;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for TintLayer {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_can_target(false);
            let layer = obj.downgrade();
            let handler = adw::StyleManager::default().connect_dark_notify(move |_| {
                if let Some(layer) = layer.upgrade() {
                    layer.queue_draw();
                }
            });
            self.dark_handler.replace(Some(handler));
            let layer = obj.downgrade();
            let handler = crate::settings().connect_changed(Some("cover-colors"), move |_, _| {
                if let Some(layer) = layer.upgrade() {
                    layer.queue_draw();
                }
            });
            self.setting_handler.replace(Some(handler));
        }

        fn dispose(&self) {
            if let Some(handler) = self.dark_handler.take() {
                adw::StyleManager::default().disconnect(handler);
            }
            if let Some(handler) = self.setting_handler.take() {
                crate::settings().disconnect(handler);
            }
        }
    }

    impl WidgetImpl for TintLayer {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(color) = self.color.get().filter(|_| tint::enabled()) else {
                return;
            };
            let obj = self.obj();
            let (width, height) = (obj.width() as f32, obj.height() as f32);
            if width <= 0.0 || height <= 0.0 {
                return;
            }
            // The gradient line ends at the last stop, wherever the layer
            // ends: below it the layer stays transparent, as in CSS.
            let stops = tint::page_stops(color, adw::StyleManager::default().is_dark());
            let end = stops[2].at;
            append_page(snapshot, width, height, end, &stops);
        }
    }
}

/// The gradient of a page, from its top to `end` pixels down.
fn append_page(
    snapshot: &gtk::Snapshot,
    width: f32,
    height: f32,
    end: f32,
    stops: &[tint::Stop; 3],
) {
    let color_stops = stops.map(|stop| {
        let [r, g, b, a] = stop.rgba;
        gsk::ColorStop::new(stop.at / stops[2].at, gdk::RGBA::new(r, g, b, a))
    });
    snapshot.append_linear_gradient(
        &graphene::Rect::new(0.0, 0.0, width, height),
        &graphene::Point::new(0.0, 0.0),
        &graphene::Point::new(0.0, end),
        &color_stops,
    );
}

glib::wrapper! {
    pub struct TintLayer(ObjectSubclass<imp::TintLayer>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl TintLayer {
    fn new() -> Self {
        glib::Object::new()
    }

    /// The page gradient in `color` (tint::page_stops); none clears it.
    pub(crate) fn set_page(&self, color: Option<(u8, u8, u8)>) {
        self.imp().color.set(color);
        self.queue_draw();
    }

    /// A new layer under `widget`, and so under everything it shows, its
    /// header bar too: `widget` moves into an overlay over the layer, in its
    /// own place. For a widget in an AdwBreakpointBin or an AdwNavigationPage
    /// (a page's toolbar view); None elsewhere.
    pub(crate) fn under(widget: &impl IsA<gtk::Widget>) -> Option<Self> {
        let widget = widget.upcast_ref::<gtk::Widget>().clone();
        let parent = widget.parent()?;
        let layer = Self::new();
        widget.add_css_class("on-cover");
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&layer));
        let reparent = |set_child: &dyn Fn(Option<&gtk::Widget>)| {
            set_child(None);
            overlay.add_overlay(&widget);
            overlay.set_measure_overlay(&widget, true);
            set_child(Some(overlay.upcast_ref()));
        };
        if let Some(bin) = parent.downcast_ref::<adw::BreakpointBin>() {
            reparent(&|child| bin.set_child(child));
        } else {
            let page = parent.downcast_ref::<adw::NavigationPage>()?;
            reparent(&|child| page.set_child(child));
        }
        Some(layer)
    }
}

/// Adwaita's corner radius of a card: the colour fills the card's rounded box.
const CARD_RADIUS: f32 = 12.0;

/// That of the progress line (style.css: .now-playing-progress).
const LINE_RADIUS: f32 = 3.0;

/// Colours as red, green, blue and alpha, 0 to 1.
type Rgba = [f32; 4];

/// The colour `t` of the way from one to the other. To or from a clear one only
/// the alpha changes: the colour comes in over what is under it.
fn between(from: Rgba, to: Rgba, t: f32) -> Rgba {
    let clear = |color: Rgba, other: Rgba| match color {
        [_, _, _, 0.0] => [other[0], other[1], other[2], 0.0],
        color => color,
    };
    let (from, to) = (clear(from, to), clear(to, from));
    std::array::from_fn(|i| from[i] + (to[i] - from[i]) * t)
}

mod card_imp {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    pub struct TintCard {
        /// The cover colour the card shows, if any.
        pub color: Cell<Option<(u8, u8, u8)>>,
        /// What is drawn now, over the card's own background (alpha 0: none).
        pub shown: Cell<Rgba>,
        pub animation: RefCell<Option<adw::TimedAnimation>>,
        pub dark_handler: RefCell<Option<glib::SignalHandlerId>>,
        /// "Cover Colors" turned on or off in Preferences.
        pub setting_handler: RefCell<Option<glib::SignalHandlerId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TintCard {
        const NAME: &'static str = "VumiTintCard";
        type Type = super::TintCard;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for TintCard {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().add_css_class("on-cover");
            let card = self.obj().downgrade();
            // The other style has its own mix (tint::card_color): at once.
            let handler = adw::StyleManager::default().connect_dark_notify(move |_| {
                if let Some(card) = card.upgrade() {
                    let target = card.target();
                    card.imp().shown.set(target);
                    card.queue_draw();
                }
            });
            self.dark_handler.replace(Some(handler));
            let card = self.obj().downgrade();
            let handler = crate::settings().connect_changed(Some("cover-colors"), move |_, _| {
                if let Some(card) = card.upgrade() {
                    card.settle();
                    card.queue_draw();
                }
            });
            self.setting_handler.replace(Some(handler));
        }

        fn dispose(&self) {
            if let Some(handler) = self.dark_handler.take() {
                adw::StyleManager::default().disconnect(handler);
            }
            if let Some(handler) = self.setting_handler.take() {
                crate::settings().disconnect(handler);
            }
        }
    }

    impl WidgetImpl for TintCard {
        /// The colour over the card's background and under its children, on
        /// the card's whole box: its padding too, which width() and height()
        /// leave out.
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let [r, g, b, a] = self.shown.get();
            let obj = self.obj();
            if a > 0.0
                && tint::enabled()
                && let Some(rect) = obj.compute_bounds(&*obj)
            {
                snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(rect, CARD_RADIUS));
                snapshot.append_color(&gdk::RGBA::new(r, g, b, a), &rect);
                snapshot.pop();
            }
            self.parent_snapshot(snapshot);
        }
    }

    impl BoxImpl for TintCard {}
}

glib::wrapper! {
    /// A card (gtk::Box) in the colour of a cover, drawn by itself.
    pub struct TintCard(ObjectSubclass<card_imp::TintCard>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl TintCard {
    /// The card's own background goes only under a colour fully in and
    /// shown: without "Cover Colors" the card is plain.
    fn settle(&self) {
        let imp = self.imp();
        if tint::enabled() && imp.color.get().is_some() && imp.shown.get()[3] >= 1.0 {
            self.add_css_class("tint-drawn");
        } else {
            self.remove_css_class("tint-drawn");
        }
    }

    /// The colour the card should show now: none is the shown colour, clear.
    fn target(&self) -> Rgba {
        let dark = adw::StyleManager::default().is_dark();
        match self.imp().color.get() {
            Some(color) => tint::card_color(color, dark),
            None => {
                let [r, g, b, _] = self.imp().shown.get();
                [r, g, b, 0.0]
            }
        }
    }

    /// The card in `color` (tint::card_color), or plain: a quarter of a
    /// second from the colour shown, as a CSS transition of the background
    /// would, and following "Reduce animations" in GNOME.
    pub(crate) fn set_card(&self, color: Option<(u8, u8, u8)>) {
        let imp = self.imp();
        imp.color.set(color);
        // The card's own background stays under the colour while it changes.
        self.remove_css_class("tint-drawn");
        let to = self.target();
        let from = imp.shown.get();
        if let Some(animation) = imp.animation.take() {
            animation.pause();
        }
        let card = self.downgrade();
        let target = adw::CallbackAnimationTarget::new(move |t| {
            if let Some(card) = card.upgrade() {
                card.imp().shown.set(between(from, to, t as f32));
                card.queue_draw();
            }
        });
        let animation = adw::TimedAnimation::builder()
            .widget(self)
            .target(&target)
            .value_from(0.0)
            .value_to(1.0)
            .duration(250)
            .easing(adw::Easing::Ease)
            .build();
        // Once in, the colour alone fills the card: its rounded edges are
        // blended once, as a CSS background's are (style.css: .tint-drawn).
        let card = self.downgrade();
        animation.connect_done(move |_| {
            if let Some(card) = card.upgrade() {
                card.settle();
            }
        });
        animation.play();
        imp.animation.replace(Some(animation));
    }
}

/// How long the now-playing card takes to change its colour, and the part of
/// that its line and its button take.
const PLAYER_FADE: u32 = 400;
const PARTS_FADE: f64 = 0.5;

/// The now-playing card's own colours: the card (alpha 0: its background),
/// the played part of the progress line, the play button's background.
#[derive(Clone, Copy)]
struct PlayerColors {
    card: Rgba,
    played: Rgba,
    button: Rgba,
}

fn faded(color: gdk::RGBA, share: f32) -> gdk::RGBA {
    color.with_alpha(color.alpha() * share)
}

mod player_imp {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    pub struct TintPlayer {
        /// The cover colour the card shows, if any.
        pub color: Cell<Option<(u8, u8, u8)>>,
        /// What a change that is under way began from, and how far it is (0 to 1).
        pub(super) from: Cell<Option<PlayerColors>>,
        pub progress: Cell<f64>,
        pub animation: RefCell<Option<adw::TimedAnimation>>,
        /// Not a card but a whole page, its colour fading as on an album's.
        pub page: Cell<bool>,
        /// What stands on the card and has its colours drawn here too.
        pub line: glib::WeakRef<gtk::Scale>,
        pub play: glib::WeakRef<gtk::Button>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TintPlayer {
        const NAME: &'static str = "VumiTintPlayer";
        type Type = super::TintPlayer;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for TintPlayer {
        fn constructed(&self) {
            self.parent_constructed();
            // The other style, or "Cover Colors" on or off: at once.
            let card = self.obj().downgrade();
            adw::StyleManager::default().connect_dark_notify(move |_| {
                if let Some(card) = card.upgrade() {
                    card.settle();
                }
            });
            let card = self.obj().downgrade();
            crate::settings().connect_changed(Some("cover-colors"), move |_, _| {
                if let Some(card) = card.upgrade() {
                    card.settle();
                }
            });
        }
    }

    impl WidgetImpl for TintPlayer {
        /// The colours over the card's background and under its children,
        /// which draw none of their own (style.css).
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let colors = obj.shown();
            let text = obj.color();
            // The box of a widget, no rounder than it can be.
            let outline = |widget: &gtk::Widget, radius: f32| {
                let rect = widget.compute_bounds(&*obj)?;
                let round = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
                Some(gsk::RoundedRect::from_rect(rect, round))
            };
            let fill = |widget: &gtk::Widget, radius: f32, color: gdk::RGBA| {
                if let Some(outline) = outline(widget, radius) {
                    snapshot.push_rounded_clip(&outline);
                    snapshot.append_color(&color, outline.bounds());
                    snapshot.pop();
                }
            };
            let edge = |widget: &gtk::Widget, radius: f32, share: f32| {
                if let Some(outline) = outline(widget, radius) {
                    snapshot.append_border(&outline, &[1.0; 4], &[faded(text, share); 4]);
                }
            };
            let rgba = |[r, g, b, a]: Rgba| gdk::RGBA::new(r, g, b, a);
            if self.page.get() {
                let (width, height) = (obj.width() as f32, obj.height() as f32);
                let dark = adw::StyleManager::default().is_dark();
                let stops = tint::page_fade(colors.card, dark);
                append_page(snapshot, width, height, height, &stops);
            } else {
                if colors.card[3] > 0.0 {
                    fill(obj.upcast_ref(), CARD_RADIUS, rgba(colors.card));
                }
                edge(obj.upcast_ref(), CARD_RADIUS, 0.08);
            }
            // GtkRange: the scale holds the trough, and that the played part.
            let trough = self.line.upgrade().and_then(|line| line.first_child());
            if let Some(trough) = trough {
                fill(&trough, LINE_RADIUS, faded(text, tint::TROUGH as f32));
                // As Adwaita's lines have it.
                if adw::StyleManager::default().is_high_contrast() {
                    edge(&trough, LINE_RADIUS, 0.5);
                }
                // GtkRange cuts the played part to the trough.
                if let (Some(played), Some(outline)) =
                    (trough.first_child(), outline(&trough, LINE_RADIUS))
                {
                    snapshot.push_rounded_clip(&outline);
                    fill(&played, LINE_RADIUS, rgba(colors.played));
                    snapshot.pop();
                }
            }
            if let Some(play) = self.play.upgrade() {
                fill(play.upcast_ref(), f32::MAX, rgba(colors.button));
            }
            self.parent_snapshot(snapshot);
        }
    }

    impl BoxImpl for TintPlayer {}
}

glib::wrapper! {
    /// The now-playing card (gtk::Box) in the colours of a cover, drawn by
    /// itself, with those of its progress line and its play button.
    pub struct TintPlayer(ObjectSubclass<player_imp::TintPlayer>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl TintPlayer {
    pub(crate) fn set_parts(&self, line: &gtk::Scale, play: &gtk::Button) {
        self.imp().line.set(Some(line));
        self.imp().play.set(Some(play));
    }

    /// Makes it a whole page (the large player).
    pub(crate) fn fill_page(&self) {
        self.imp().page.set(true);
        self.settle();
    }

    /// The colours to end up with: none is the card's background, and the
    /// text's colour on it.
    fn target(&self) -> PlayerColors {
        if let Some(color) = self.imp().color.get().filter(|_| tint::enabled()) {
            let dark = adw::StyleManager::default().is_dark();
            let rgba = |(r, g, b)| [r, g, b, 255.0].map(|v: f64| (v / 255.0) as f32);
            let (card, player) = if self.imp().page.get() {
                let player = tint::large_player(color, dark);
                (tint::page_stops(color, dark)[0].rgba, player)
            } else {
                let player = tint::player(color, dark);
                (rgba(player.card), player)
            };
            return PlayerColors {
                card,
                played: rgba(player.played),
                button: rgba(player.button),
            };
        }
        let rgba = |c: gdk::RGBA| [c.red(), c.green(), c.blue(), c.alpha()];
        let text = self.color();
        // As with a cover's colour: a strong one under the large player's icon.
        let strong = self.imp().page.get() && !adw::StyleManager::default().is_dark();
        PlayerColors {
            card: [0.0; 4],
            played: rgba(text),
            button: rgba(faded(text, if strong { 1.0 } else { 0.15 })),
        }
    }

    /// The colours to draw now.
    fn shown(&self) -> PlayerColors {
        let to = self.target();
        let Some(from) = self.imp().from.get() else {
            return to;
        };
        let progress = self.imp().progress.get();
        let card = adw::Easing::Ease.ease(progress) as f32;
        let parts = adw::Easing::EaseOutQuad.ease((progress / PARTS_FADE).min(1.0)) as f32;
        PlayerColors {
            card: between(from.card, to.card, card),
            played: between(from.played, to.played, parts),
            button: between(from.button, to.button, parts),
        }
    }

    /// The change is over. The card's own background stays only without a
    /// colour (style.css: .tint-drawn).
    fn settle(&self) {
        let imp = self.imp();
        if let Some(animation) = imp.animation.take() {
            animation.pause();
        }
        imp.from.set(None);
        // The play button's icon on a darker button (tint::large_player, style.css).
        if imp.page.get() && !adw::StyleManager::default().is_dark() {
            self.add_css_class("light");
        } else {
            self.remove_css_class("light");
        }
        if self.target().card[3] > 0.0 {
            self.add_css_class("tint-drawn");
        } else {
            self.remove_css_class("tint-drawn");
        }
        self.queue_draw();
    }

    /// The card in `color` (tint::player), or plain.
    pub(crate) fn set_color(&self, color: Option<(u8, u8, u8)>) {
        let imp = self.imp();
        let from = self.shown();
        self.settle();
        imp.color.set(color);
        imp.from.set(Some(from));
        imp.progress.set(0.0);
        self.remove_css_class("tint-drawn");
        let card = self.downgrade();
        let target = adw::CallbackAnimationTarget::new(move |progress| {
            if let Some(card) = card.upgrade() {
                card.imp().progress.set(progress);
                card.queue_draw();
            }
        });
        let animation = adw::TimedAnimation::builder()
            .widget(self)
            .target(&target)
            .value_from(0.0)
            .value_to(1.0)
            .duration(PLAYER_FADE)
            .easing(adw::Easing::Linear)
            .build();
        let card = self.downgrade();
        animation.connect_done(move |_| {
            if let Some(card) = card.upgrade() {
                card.settle();
            }
        });
        imp.animation.replace(Some(animation.clone()));
        animation.play();
    }
}
