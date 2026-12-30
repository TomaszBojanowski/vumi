//! A header above a grid that scroll as one page (a genre: its name, then its
//! albums). In a box in a scrolled window the grid would make a card for every
//! item. Here it stays as tall as the page, so it makes cards only for what is
//! on screen: first the page scrolls the header away and moves the grid up,
//! then the grid scrolls inside itself.
//!
//! Two children, in this order: the header, then the GridView.

use adw::subclass::prelude::*;
use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};

mod imp {
    use super::*;

    #[derive(glib::Properties)]
    #[properties(wrapper_type = super::HeadedGrid)]
    pub struct HeadedGrid {
        #[property(get, set, nullable, override_interface = gtk::Scrollable)]
        pub hadjustment: RefCell<Option<gtk::Adjustment>>,
        /// The place on the whole page.
        #[property(get, set = Self::set_vadjustment, nullable, override_interface = gtk::Scrollable)]
        pub vadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(get, set, override_interface = gtk::Scrollable, builder(gtk::ScrollablePolicy::Minimum))]
        pub hscroll_policy: Cell<gtk::ScrollablePolicy>,
        #[property(get, set, override_interface = gtk::Scrollable, builder(gtk::ScrollablePolicy::Minimum))]
        pub vscroll_policy: Cell<gtk::ScrollablePolicy>,
        /// The place inside the grid.
        pub inner: gtk::Adjustment,
        pub header_height: Cell<i32>,
        /// The page is being laid out: it sets the place of the grid itself.
        pub allocating: Cell<bool>,
        pub focus_handler: RefCell<Option<glib::SignalHandlerId>>,
    }

    impl Default for HeadedGrid {
        fn default() -> Self {
            Self {
                hadjustment: RefCell::default(),
                vadjustment: RefCell::default(),
                hscroll_policy: Cell::new(gtk::ScrollablePolicy::Minimum),
                vscroll_policy: Cell::new(gtk::ScrollablePolicy::Minimum),
                inner: gtk::Adjustment::default(),
                header_height: Cell::default(),
                allocating: Cell::default(),
                focus_handler: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for HeadedGrid {
        // Must match "$VumiHeadedGrid" in the Blueprint files.
        const NAME: &'static str = "VumiHeadedGrid";
        type Type = super::HeadedGrid;
        type ParentType = gtk::Widget;
        type Interfaces = (gtk::Buildable, gtk::Scrollable);
    }

    impl BuildableImpl for HeadedGrid {
        fn add_child(&self, builder: &gtk::Builder, child: &glib::Object, type_: Option<&str>) {
            let Some(widget) = child.downcast_ref::<gtk::Widget>() else {
                return self.parent_add_child(builder, child, type_);
            };
            widget.set_parent(&*self.obj());
            if let Some(grid) = widget.downcast_ref::<gtk::GridView>() {
                grid.set_vadjustment(Some(&self.inner));
            }
        }
    }

    impl ScrollableImpl for HeadedGrid {}

    #[glib::derived_properties]
    impl ObjectImpl for HeadedGrid {
        fn constructed(&self) {
            self.parent_constructed();
            let page = self.obj();
            page.set_overflow(gtk::Overflow::Hidden);
            // The grid moved by itself: to the item a key went to.
            self.inner.connect_value_changed(glib::clone!(
                #[weak]
                page,
                move |inner| {
                    let imp = page.imp();
                    let header = f64::from(imp.header_height.get());
                    if let Some(place) = page.vadjustment().filter(|_| !imp.allocating.get())
                        && (inner.value() > 0.0 || place.value() > header)
                    {
                        place.set_value(header + inner.value());
                    }
                }
            ));
        }

        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for HeadedGrid {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let (mut minimum, mut natural) = (0, 0);
            let mut child = self.obj().first_child();
            while let Some(widget) = child {
                let (least, wanted, _, _) = widget.measure(orientation, for_size);
                if orientation == gtk::Orientation::Horizontal {
                    minimum = minimum.max(least);
                    natural = natural.max(wanted);
                } else {
                    natural += wanted;
                }
                child = widget.next_sibling();
            }
            (minimum, natural, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let page = self.obj();
            let (Some(header), Some(grid)) = (page.first_child(), page.last_child()) else {
                return;
            };
            let Some(place) = page.vadjustment() else {
                return;
            };
            let (_, header_height, _, _) = header.measure(gtk::Orientation::Vertical, width);
            self.header_height.set(header_height);
            let top = f64::from(header_height);
            let value = place.value();

            self.allocating.set(true);
            self.inner.set_value((value - top).max(0.0));
            let down = |y: f64| {
                let point = gtk::graphene::Point::new(0.0, y as f32);
                Some(gtk::gsk::Transform::new().translate(&point))
            };
            header.allocate(width, header_height, -1, down(-value.min(top)));
            grid.allocate(width, height, -1, down((top - value).max(0.0)));
            self.allocating.set(false);

            // The grid keeps its first item in place in another width, stops at
            // its end, and goes to the item a key went to.
            let inner = self.inner.value();
            if inner != (value - top).max(0.0) {
                page.show_focus();
            }
            let value = if inner > 0.0 {
                top + inner
            } else {
                value.min(top)
            };
            let shown = f64::from(height);
            let upper = (top + self.grid_height(&grid, height)).max(shown);
            place.configure(value, 0.0, upper, shown * 0.1, shown * 0.9, shown);
        }

        fn root(&self) {
            self.parent_root();
            let page = self.obj().downgrade();
            let handler = self.obj().root().map(|root| {
                root.connect_notify_local(Some("focus-widget"), move |_, _| {
                    if let Some(page) = page.upgrade() {
                        page.show_focus();
                    }
                })
            });
            self.focus_handler.replace(handler);
        }

        fn unroot(&self) {
            if let (Some(root), Some(handler)) = (self.obj().root(), self.focus_handler.take()) {
                root.disconnect(handler);
            }
            self.parent_unroot();
        }
    }

    impl HeadedGrid {
        fn set_vadjustment(&self, place: Option<gtk::Adjustment>) {
            if let Some(place) = &place {
                let page = self.obj().downgrade();
                place.connect_value_changed(move |_| {
                    if let Some(page) = page.upgrade() {
                        page.queue_allocate();
                    }
                });
            }
            self.vadjustment.replace(place);
            self.obj().queue_allocate();
        }

        /// How tall all of the grid is. It says so itself only when that is
        /// more than the `height` it has.
        fn grid_height(&self, grid: &gtk::Widget, height: i32) -> f64 {
            let padding = f64::from(height - grid.height());
            if self.inner.upper() > self.inner.page_size() {
                return self.inner.upper() + padding;
            }
            let mut end = 0.0_f32;
            let mut cell = grid.first_child();
            while let Some(widget) = cell {
                if let Some(bounds) = widget.compute_bounds(grid) {
                    end = end.max(bounds.y() + bounds.height());
                }
                cell = widget.next_sibling();
            }
            f64::from(end) + padding
        }
    }
}

glib::wrapper! {
    pub struct HeadedGrid(ObjectSubclass<imp::HeadedGrid>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Scrollable;
}

impl HeadedGrid {
    /// The keyboard is on something here: it is on screen in the next
    /// frame, once the grid has moved by itself. With the first row the header
    /// comes back too, as far as there is room.
    fn show_focus(&self) {
        let here = |page: &Self| {
            let focus = page.root().and_then(|root| root.focus())?;
            (focus.is_ancestor(page) && focus.has_visible_focus()).then_some(focus)
        };
        if here(self).is_none() {
            return;
        }
        self.add_tick_callback(move |page, _| {
            let place = page.vadjustment();
            let bounds = here(page).and_then(|focus| focus.compute_bounds(page));
            if let (Some(place), Some(bounds)) = (place, bounds) {
                let start = place.value() + f64::from(bounds.y());
                let end = start + f64::from(bounds.height());
                let first_row = f64::from(page.imp().header_height.get() + 1);
                let from = if start <= first_row { 0.0 } else { start };
                // The nearest place that shows it whole.
                let least = (end - place.page_size()).max(0.0);
                place.set_value(place.value().min(from.max(least)).max(least));
            }
            glib::ControlFlow::Break
        });
    }
}
