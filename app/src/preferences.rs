//! The Preferences dialog (Ctrl+,). Every switch is bound straight to GSettings,
//! so the rest of the app reads the same values and nothing needs saving here.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::{gettext, ngettext};
use gtk::glib;
use std::cell::{Cell, RefCell};

use crate::downloads;
use crate::format;
use crate::main_view::{Connection, MainView};

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(file = "src/preferences.blp")]
    pub struct Preferences {
        #[template_child]
        pub avatar: gtk::TemplateChild<adw::Avatar>,
        #[template_child]
        pub user_name: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub server_address: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub server_status: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub server_dot: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub server_warning: gtk::TemplateChild<gtk::Image>,
        #[template_child]
        pub encryption: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub encryption_icon: gtk::TemplateChild<gtk::Image>,
        #[template_child]
        pub encryption_text: gtk::TemplateChild<gtk::Label>,
        /// The main view and the handlers that listen to it (connection,
        /// library), taken off again when the dialog closes.
        pub listening: RefCell<Option<(glib::WeakRef<MainView>, Vec<glib::SignalHandlerId>)>>,
        #[template_child]
        pub logout_side: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub logout_below: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub library_row: gtk::TemplateChild<adw::ActionRow>,
        #[template_child]
        pub sync_button: gtk::TemplateChild<gtk::Button>,
        /// The Library row: its counts line, when the library was last
        /// synced (Unix time) and whether a sync runs now.
        pub counts: RefCell<String>,
        pub synced_at: Cell<Option<i64>>,
        pub syncing: Cell<bool>,
        /// Gives the keyboard back to the button once a sync has ended.
        pub sync_focus: RefCell<Option<Box<dyn FnOnce()>>>,
        #[template_child]
        pub endless_radio: gtk::TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub background_playback: gtk::TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub color_scheme: gtk::TemplateChild<adw::ToggleGroup>,
        #[template_child]
        pub cover_colors: gtk::TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub replay_gain: gtk::TemplateChild<adw::ToggleGroup>,
        #[template_child]
        pub report_listens: gtk::TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub lower_streaming: gtk::TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub lower_metered: gtk::TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub lower_downloads: gtk::TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub downloads_row: gtk::TemplateChild<adw::ActionRow>,
        #[template_child]
        pub remove_downloads: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub covers_row: gtk::TemplateChild<adw::ActionRow>,
        #[template_child]
        pub clear_covers: gtk::TemplateChild<gtk::Button>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Preferences {
        // Must match "template $VumiPreferences" in the Blueprint file.
        const NAME: &'static str = "VumiPreferences";
        type Type = super::Preferences;
        type ParentType = adw::PreferencesDialog;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for Preferences {
        fn constructed(&self) {
            self.parent_constructed();
            let settings = crate::settings();
            let user = settings.string("username");
            self.avatar.set_text(Some(&user));
            self.user_name.set_label(&user);
            self.server_address
                .set_label(&settings.string("server-url"));
            self.obj().setup_covers();
            self.obj().setup_downloads();

            // One of the two shows, by the width of the dialog.
            for button in [&*self.logout_side, &*self.logout_below] {
                let dialog = self.obj().downgrade();
                button.connect_clicked(move |_| {
                    if let Some(dialog) = dialog.upgrade() {
                        dialog.confirm_logout();
                    }
                });
            }
            settings
                .bind("endless-radio", &*self.endless_radio, "active")
                .build();
            // Endless Radio while the server gives no similar songs
            // (similar.rs): off, insensitive, the reason under its title.
            let dialog = self.obj().downgrade();
            self.obj().show_similar(crate::similar::available());
            crate::similar::watch(move |available| {
                let Some(dialog) = dialog.upgrade() else {
                    return false;
                };
                dialog.show_similar(available);
                true
            });
            settings
                .bind("background-playback", &*self.background_playback, "active")
                .build();
            settings
                .bind("report-listens", &*self.report_listens, "active")
                .build();
            settings
                .bind("color-scheme", &*self.color_scheme, "active")
                .build();
            settings
                .bind("cover-colors", &*self.cover_colors, "active")
                .build();
            settings
                .bind("replay-gain", &*self.replay_gain, "active")
                .build();
            settings
                .bind("lower-quality-streaming", &*self.lower_streaming, "active")
                .build();
            settings
                .bind("lower-quality-metered", &*self.lower_metered, "active")
                .build();
            settings
                .bind("lower-quality-downloads", &*self.lower_downloads, "active")
                .build();
            for toggles in [&*self.color_scheme, &*self.replay_gain] {
                take_up_and_down(toggles);
            }
        }
    }

    impl WidgetImpl for Preferences {}
    impl AdwDialogImpl for Preferences {}
    impl PreferencesDialogImpl for Preferences {}
}

/// One under another, the toggles take Up and Down: the list around them would
/// go on to its next row.
pub(crate) fn take_up_and_down(toggles: &adw::ToggleGroup) {
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        toggles,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            let direction = match key {
                gtk::gdk::Key::Up => gtk::DirectionType::Up,
                gtk::gdk::Key::Down => gtk::DirectionType::Down,
                _ => return glib::Propagation::Proceed,
            };
            let upright = toggles.orientation() == gtk::Orientation::Vertical;
            (upright && toggles.child_focus(direction)).into()
        }
    ));
    toggles.add_controller(keys);
}

glib::wrapper! {
    pub struct Preferences(ObjectSubclass<imp::Preferences>)
        @extends adw::PreferencesDialog, adw::Dialog, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Preferences {
    /// Endless Radio as the server allows: while it gives no similar songs the
    /// switch shows off, cannot be changed and says why; the setting itself
    /// stays as it was (unbound meanwhile), and shows again once it gives them.
    fn show_similar(&self, available: bool) {
        let row = &*self.imp().endless_radio;
        if available {
            if !row.is_sensitive() {
                crate::settings()
                    .bind("endless-radio", row, "active")
                    .build();
                row.set_sensitive(true);
                row.set_subtitle(&gettext(
                    "When the queue ends, keep playing songs similar to the last one",
                ));
            }
        } else {
            gtk::gio::Settings::unbind(row, "active");
            row.set_active(false);
            row.set_sensitive(false);
            row.set_subtitle(&gettext("This server doesn’t provide similar songs"));
        }
    }

    pub(crate) fn new(main: &MainView) -> Self {
        let dialog: Self = glib::Object::new();
        dialog.setup_connection(main);
        dialog.setup_library(main);
        // The main view outlives the dialog: its handlers go as it closes.
        dialog.connect_closed(|dialog| {
            if let Some((main, handlers)) = dialog.imp().listening.take()
                && let Some(main) = main.upgrade()
            {
                for handler in handlers {
                    main.disconnect(handler);
                }
            }
        });
        dialog
    }
}

impl Preferences {
    /// Keeps a handler connected to the main view, to take it off on closing.
    fn listen(&self, main: &MainView, handler: glib::SignalHandlerId) {
        let mut listening = self.imp().listening.borrow_mut();
        match listening.as_mut() {
            Some((_, handlers)) => handlers.push(handler),
            None => *listening = Some((main.downgrade(), vec![handler])),
        }
    }

    /// The account row: under the address, whether the server answers.
    /// What the main view knows shows at once; the server is then asked
    /// again, so the dialog does not repeat an answer from hours ago.
    fn setup_connection(&self, main: &MainView) {
        self.show_connection(&main.connection());

        // The main view may learn something new while the dialog is open (it
        // was still connecting, or Retry was pressed): it says so, and the
        // dialog listens for as long as it is open.
        let dialog = self.downgrade();
        let handler = main.connect_connection_changed(move |main| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.show_connection(&main.connection());
            }
        });
        self.listen(main, handler);

        let Some(client) = main.client() else {
            return;
        };
        let dialog = self.downgrade();
        glib::spawn_future_local(async move {
            // On a new connection: one kept from before may be dead.
            let result = crate::runtime()
                .spawn(async move { client.ping_fresh().await })
                .await;
            let Some(dialog) = dialog.upgrade() else {
                return;
            };
            match result {
                Ok(Ok(response)) => dialog.show_connection(&Connection::from_response(&response)),
                Ok(Err(e)) => {
                    dialog.show_connection(&Connection::Offline(crate::error_message(&e)))
                }
                Err(_) => {}
            }
        });
    }

    fn show_connection(&self, connection: &Connection) {
        let imp = self.imp();
        let status = match connection {
            Connection::None | Connection::Connecting => gettext("Checking the connection…"),
            Connection::Connected {
                server: Some(server),
                version,
            } => {
                // Translators: {server} is the server software (e.g. Navidrome), {version} its version.
                gettext("Connected · {server} {version}")
                    .replace("{server}", &capitalized(server))
                    // The number alone: Navidrome adds a build id, "0.64.2 (10114574)".
                    .replace(
                        "{version}",
                        version
                            .as_deref()
                            .and_then(|version| version.split_whitespace().next())
                            .unwrap_or(""),
                    )
                    .trim_end()
                    .to_string()
            }
            Connection::Connected { server: None, .. } => gettext("Connected"),
            Connection::Offline(message) => message.clone(),
        };
        imp.server_status.set_label(&status);
        imp.server_dot
            .set_visible(matches!(connection, Connection::Connected { .. }));
        imp.server_warning
            .set_visible(matches!(connection, Connection::Offline(_)));

        let address = crate::settings().string("server-url");
        let words = if address.starts_with("http:") {
            Some(("channel-insecure-symbolic", gettext("Not encrypted")))
        } else if crate::certificate::trust().accepted_at(&address).is_some() {
            Some((
                "channel-secure-symbolic",
                gettext("Encrypted, with a certificate you trusted"),
            ))
        } else {
            None
        };
        imp.encryption.set_visible(words.is_some());
        if let Some((icon, text)) = words {
            imp.encryption_icon.set_icon_name(Some(icon));
            imp.encryption_text.set_label(&text);
        }
    }
}

/// How long ago `then` (Unix time) was, in words: minutes and hours within
/// a day, then days by the calendar, and from a week on the date itself.
fn time_ago(then: i64) -> String {
    let (Ok(now), Ok(then_local)) = (
        glib::DateTime::now_local(),
        glib::DateTime::from_unix_local(then),
    ) else {
        return String::new();
    };
    let seconds = (now.to_unix() - then).max(0);
    if seconds < 60 {
        return gettext("just now");
    }
    if seconds < 3600 {
        let n = (seconds / 60) as u32;
        return ngettext("{n} minute ago", "{n} minutes ago", n).replace("{n}", &n.to_string());
    }
    if seconds < 86400 {
        let n = (seconds / 3600) as u32;
        return ngettext("{n} hour ago", "{n} hours ago", n).replace("{n}", &n.to_string());
    }
    match (crate::dates::day_number(&now) - crate::dates::day_number(&then_local)).max(1) {
        1 => gettext("yesterday"),
        n @ 2..=6 => {
            ngettext("{n} day ago", "{n} days ago", n as u32).replace("{n}", &n.to_string())
        }
        _ => then_local
            .format("%x")
            .map(|date| date.to_string())
            .unwrap_or_default(),
    }
}

/// "navidrome" as "Navidrome": servers name themselves in lower case.
fn capitalized(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

impl Preferences {
    /// Log Out asks first: the queue and the saved login go with it.
    fn confirm_logout(&self) {
        let mut text = if crate::login_page::is_by_key() {
            gettext(
                "Playback will stop and the saved API key will be removed. The list of albums and songs will stay on this computer.",
            )
        } else {
            gettext(
                "Playback will stop and the saved password will be removed. The list of albums and songs will stay on this computer.",
            )
        };
        let size = downloads::size();
        if size > 0 {
            // Translators: {size} is the size of the downloaded music, e.g. "1.4 GB".
            let music = gettext("Downloaded music ({size}) will also be removed.");
            text = format!(
                "{text}\n\n{}",
                music.replace("{size}", &glib::format_size(size))
            );
        }
        let alert = adw::AlertDialog::new(Some(&gettext("Log Out?")), Some(&text));
        alert.add_responses(&[
            ("cancel", &gettext("Cancel")),
            ("logout", &gettext("Log Out")),
        ]);
        alert.set_response_appearance("logout", adw::ResponseAppearance::Destructive);
        alert.set_default_response(Some("cancel"));
        alert.set_close_response("cancel");
        let dialog = self.downgrade();
        alert.connect_response(Some("logout"), move |_, _| {
            if let Some(dialog) = dialog.upgrade() {
                // app.logout (main.rs); the account is left behind, and the
                // dialog goes with it.
                let _ = dialog.activate_action("app.logout", None);
                dialog.close();
            }
        });
        alert.present(Some(self));
    }

    /// The Library row: how much the local library holds, when it was last
    /// synced, and a button that syncs it now (as Ctrl+R does).
    fn setup_library(&self, main: &MainView) {
        let imp = self.imp();

        let main_weak = main.downgrade();
        imp.sync_button.connect_clicked(move |_| {
            if let Some(main) = main_weak.upgrade() {
                main.sync_now();
            }
        });

        // A sync starts or ends, or the artists arrive: the row follows.
        let dialog = self.downgrade();
        let handler = main.connect_library_changed(move |main| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.update_library(main);
            }
        });
        self.listen(main, handler);
        self.update_library(main);

        // "5 minutes ago" grows old while the dialog stays open.
        let dialog = self.downgrade();
        glib::timeout_add_seconds_local(30, move || match dialog.upgrade() {
            Some(dialog) if dialog.imp().listening.borrow().is_some() => {
                dialog.show_library();
                glib::ControlFlow::Continue
            }
            _ => glib::ControlFlow::Break,
        });
    }

    /// Reads the numbers of the Library row anew: albums, songs and the time
    /// of the last sync from the database, the artists from the main view
    /// (they are not stored; none until they are fetched).
    fn update_library(&self, main: &MainView) {
        let imp = self.imp();
        imp.syncing.set(main.is_syncing());
        let ready = !main.is_syncing() && main.client().is_some();
        if !ready && imp.sync_button.is_sensitive() {
            let give_focus_back = crate::a11y::keep_focus(&*imp.sync_button);
            imp.sync_focus.replace(Some(Box::new(give_focus_back)));
        }
        imp.sync_button.set_sensitive(ready);
        if ready && let Some(give_focus_back) = imp.sync_focus.take() {
            give_focus_back();
        }
        self.show_library();

        let server = main.server_key();
        let artists = main.artist_count() as u32;
        let dialog = self.downgrade();
        glib::spawn_future_local(async move {
            let stats = crate::runtime()
                .spawn_blocking(move || crate::library::stats(&server))
                .await;
            let (Some(dialog), Some(stats)) = (dialog.upgrade(), crate::library::or_log(stats))
            else {
                return;
            };
            let mut parts = vec![format::albums_text(stats.albums)];
            if artists > 0 {
                parts.push(
                    ngettext("{n} artist", "{n} artists", artists)
                        .replace("{n}", &format::grouped(artists)),
                );
            }
            parts.push(format::tracks_text(stats.songs));
            dialog.imp().counts.replace(parts.join(" · "));
            dialog.imp().synced_at.set(stats.synced_at);
            dialog.show_library();
        });
    }

    /// The two lines under "Library", from what update_library last read.
    fn show_library(&self) {
        let imp = self.imp();
        let second = if imp.syncing.get() {
            gettext("Syncing the library…")
        } else {
            // Translators: {time} is how long ago, e.g. "5 minutes ago", "yesterday", "never".
            gettext("Last sync: {time}").replace(
                "{time}",
                &match imp.synced_at.get() {
                    Some(then) => time_ago(then),
                    None => gettext("never"),
                },
            )
        };
        let counts = imp.counts.borrow();
        let text = if counts.is_empty() {
            second
        } else {
            format!("{counts}\n{second}")
        };
        // The row reads its subtitle as markup.
        imp.library_row
            .set_subtitle(&glib::markup_escape_text(&text));
    }

    /// The Local Data group: the size of the cover cache (worked out in the
    /// background) and the button that clears it.
    fn setup_covers(&self) {
        let imp = self.imp();

        let dialog = self.downgrade();
        imp.clear_covers.connect_clicked(move |button| {
            let give_focus_back = crate::a11y::keep_focus(button);
            button.set_sensitive(false);
            let dialog = dialog.clone();
            let button = button.downgrade();
            glib::spawn_future_local(async move {
                let result = crate::runtime()
                    .spawn_blocking(crate::covers::clear_cache)
                    .await;
                if let Some(dialog) = dialog.upgrade() {
                    dialog.update_cache_size();
                    if !matches!(result, Ok(Ok(()))) {
                        dialog.add_toast(crate::text_toast(
                            &dialog,
                            &gettext("Could not clear the cache"),
                            None,
                        ));
                    }
                }
                if let Some(button) = button.upgrade() {
                    button.set_sensitive(true);
                    give_focus_back();
                }
            });
        });

        self.update_cache_size();
    }

    fn setup_downloads(&self) {
        let dialog = self.downgrade();
        self.imp().remove_downloads.connect_clicked(move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.confirm_remove_downloads();
            }
        });
        let dialog = self.downgrade();
        let show = move || {
            let Some(dialog) = dialog.upgrade() else {
                return false;
            };
            glib::spawn_future_local(async move {
                let size = downloads::of_all_accounts().await.map_or(0, |all| all.size);
                let imp = dialog.imp();
                imp.downloads_row.set_subtitle(&glib::format_size(size));
                let any = size > 0 || !downloads::entries().is_empty();
                if !any {
                    crate::a11y::pass_focus_on(&*imp.remove_downloads);
                }
                imp.remove_downloads.set_sensitive(any);
            });
            true
        };
        show();
        downloads::watch(show);
    }

    fn confirm_remove_downloads(&self) {
        let dialog = self.downgrade();
        glib::spawn_future_local(async move {
            let all = downloads::of_all_accounts().await;
            let Some(dialog) = dialog.upgrade() else {
                return;
            };
            let text = crate::download_button::removal_text(all.is_some_and(|all| all.only_here));
            let alert = adw::AlertDialog::new(Some(&gettext("Remove All Downloads?")), Some(&text));
            alert.add_responses(&[
                ("cancel", &gettext("Cancel")),
                ("remove", &gettext("Remove All")),
            ]);
            alert.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
            alert.set_default_response(Some("cancel"));
            alert.set_close_response("cancel");
            alert.connect_response(Some("remove"), |_, _| downloads::remove_all());
            alert.present(Some(&dialog));
        });
    }

    /// Shows the size of the cover cache, e.g. "48.2 MB".
    fn update_cache_size(&self) {
        let dialog = self.downgrade();
        glib::spawn_future_local(async move {
            let size = crate::runtime()
                .spawn_blocking(crate::covers::cache_size)
                .await
                .unwrap_or(0);
            if let Some(dialog) = dialog.upgrade() {
                dialog
                    .imp()
                    .covers_row
                    .set_subtitle(&glib::format_size(size));
            }
        });
    }
}
