//! Login page: server address, username and password (an API key for a server
//! that takes no password), with clear errors.
//! The layout lives in login_page.blp; this file only holds the behaviour.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::{gio, glib};
use subsonic::Login;

use crate::{MainView, certificate, error_message, runtime, secrets};

mod imp {
    use super::*;

    /// Widgets from the Blueprint file that the code needs to reach.
    #[derive(Default, gtk::CompositeTemplate)]
    #[template(file = "src/login_page.blp")]
    pub struct LoginPage {
        #[template_child]
        pub address_group: gtk::TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub login_group: gtk::TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub address_hint: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub address_error: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub url_row: gtk::TemplateChild<adw::EntryRow>,
        #[template_child]
        pub user_row: gtk::TemplateChild<adw::EntryRow>,
        #[template_child]
        pub password_row: gtk::TemplateChild<adw::PasswordEntryRow>,
        #[template_child]
        pub key_hint: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub error_label: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub connect_button: gtk::TemplateChild<gtk::Button>,
        /// The server at this address takes an API key: the password field is
        /// for it, and whose key it is the server says.
        pub by_key: Cell<bool>,
        /// The server the user agreed to reach over http: asked once, also
        /// when the password has to be typed again; an API key needs a new
        /// yes.
        pub unencrypted: RefCell<Option<String>>,
        /// When the server refused the saved password (ask_again).
        pub refused: Cell<Option<Instant>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LoginPage {
        // Must match "template $VumiLoginPage" in the Blueprint file.
        const NAME: &'static str = "VumiLoginPage";
        type Type = super::LoginPage;
        type ParentType = adw::NavigationPage;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for LoginPage {}
    impl WidgetImpl for LoginPage {}
    impl NavigationPageImpl for LoginPage {}
}

glib::wrapper! {
    pub struct LoginPage(ObjectSubclass<imp::LoginPage>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// After a few logins with a wrong password Navidrome refuses the right one too,
/// for as long as this.
const LOGIN_PAUSE: Duration = Duration::from_secs(20);

/// The settings key: the account logs in with an API key, not a password.
const API_KEY_LOGIN: &str = "api-key-login";

/// Whether the account logs in with an API key, for what Vumi says about it.
pub(crate) fn is_by_key() -> bool {
    crate::settings().boolean(API_KEY_LOGIN)
}

/// Remembers what the account logs in with.
pub(crate) fn remember_kind(login: &Login) {
    let key = matches!(login, Login::ApiKey(_));
    let _ = crate::settings().set_boolean(API_KEY_LOGIN, key);
}

impl LoginPage {
    pub(crate) fn new(
        nav: &adw::NavigationView,
        settings: &gio::Settings,
        main: &MainView,
    ) -> Self {
        let page: Self = glib::Object::new();
        let imp = page.imp();

        // Pre-filled with the last server that connected successfully.
        imp.url_row.set_text(&settings.string("server-url"));
        imp.user_row.set_text(&settings.string("username"));
        if is_by_key() {
            page.ask_for(true);
        }

        // A weak reference, so the button does not keep its own page alive forever.
        let page_weak = page.downgrade();
        let nav = nav.clone();
        let main = main.clone();
        imp.connect_button.connect_clicked(move |_| {
            if let Some(page) = page_weak.upgrade() {
                page.try_connect(&nav, &main);
            }
        });

        // The keyboard waits where something is missing: in the password, once
        // the address and the user are known.
        page.connect_showing(|page| {
            let imp = page.imp();
            let no_user = imp.user_row.text().is_empty() && !imp.by_key.get();
            if imp.url_row.text().is_empty() || no_user {
                imp.url_row.grab_focus();
            } else {
                imp.password_row.grab_focus();
            }
        });

        // Another server may take the password.
        let page_weak = page.downgrade();
        imp.url_row.connect_changed(move |_| {
            if let Some(page) = page_weak.upgrade()
                && page.imp().by_key.get()
            {
                page.ask_for(false);
            }
        });

        // Enter in any field connects, as the button does; not while a
        // connection is being tried (the button is insensitive then).
        let rows: [&adw::EntryRow; 3] =
            [&imp.url_row, &imp.user_row, imp.password_row.upcast_ref()];
        for row in rows {
            let button = imp.connect_button.downgrade();
            row.connect_entry_activated(move |_| {
                if let Some(button) = button.upgrade()
                    && button.is_sensitive()
                {
                    button.emit_clicked();
                }
            });
        }

        page
    }

    /// Shown under the form: why the app is not connected (the saved
    /// password could not be read, say).
    pub(crate) fn show_error(&self, message: &str) {
        let imp = self.imp();
        imp.error_label.set_label(message);
        imp.error_label.set_visible(true);
    }

    /// The server refused the saved login: why the page is there, and what to
    /// type again.
    pub(crate) fn ask_again(&self, refused: &subsonic::Error) {
        self.forget_consent();
        self.imp().password_row.set_text("");
        self.login_refused(refused);
        self.imp().refused.set(Some(Instant::now()));
    }

    fn login_refused(&self, error: &subsonic::Error) {
        match error {
            subsonic::Error::NeedsApiKey => self.ask_for(true),
            subsonic::Error::WrongApiKey => {
                self.ask_for(true);
                self.show_error(&error_message(error));
            }
            _ => self.show_error(&error_message(error)),
        }
    }

    /// Asks for an API key, or for a username and a password. What was typed
    /// goes: a password must not become a key, which is sent as it is.
    fn ask_for(&self, key: bool) {
        let imp = self.imp();
        if imp.by_key.replace(key) != key {
            self.forget_consent();
        }
        imp.password_row.set_text("");
        imp.user_row.set_visible(!key);
        imp.key_hint.set_visible(key);
        imp.error_label.set_visible(false);
        imp.password_row.set_title(&if key {
            gettext("API Key")
        } else {
            gettext("Password")
        });
    }

    fn try_connect(&self, nav: &adw::NavigationView, main: &MainView) {
        let imp = self.imp();
        let url = imp.url_row.text().to_string();
        let user = imp.user_row.text().trim().to_string();
        let secret = imp.password_row.text();
        let login = if imp.by_key.get() {
            Login::ApiKey(secret.trim().into())
        } else {
            Login::Password(secret.as_str().into())
        };

        let give_focus_back = crate::a11y::keep_focus(self);
        self.set_busy(true);
        imp.error_label.set_visible(false);
        self.show_address_error(None);

        let page = self.clone();
        let nav = nav.clone();
        let main = main.clone();

        // Runs on the GTK main loop; only the network calls go to tokio.
        glib::spawn_future_local(async move {
            let found = page.find_server(&url).await;
            let Ok(Some(server)) = found else {
                page.set_busy(false);
                give_focus_back();
                if let Err(e) = found {
                    page.show_address_error(Some(&e));
                }
                return;
            };
            let server = Arc::new(server);
            let log_in = || {
                let (server, user, login) = (server.clone(), user.clone(), login.clone());
                runtime().spawn(async move {
                    let client = server.client(&user, login.clone());
                    let response = server.log_in(&client).await?;
                    let client = match login {
                        Login::Password(_) => client,
                        Login::ApiKey(_) => server.client(&client.key_owner().await?, login),
                    };
                    Ok((client, response))
                })
            };
            let mut result = log_in().await;
            // Everything Vumi asked with the old password counts against the
            // new one: refused at first, it gets another try.
            if let Ok(Err(subsonic::Error::WrongCredentials)) = result
                && let Some(refused) = page.imp().refused.take()
                && let Some(pause) = LOGIN_PAUSE.checked_sub(refused.elapsed())
            {
                glib::timeout_future(pause).await;
                result = log_in().await;
            }

            page.set_busy(false);
            give_focus_back();
            match result {
                Ok(Ok((client, response))) => {
                    let user = client.user().to_owned();
                    save_account(&main, server.address.clone(), user, login, None);
                    // As at startup: the local copy first, the server after it.
                    main.load_cached(client.server_key());
                    main.show_connected(&response, client);
                    nav.replace(&[main.clone().upcast()]);
                }
                Ok(Err(e)) if e.is_connection() => page.show_address_error(Some(&e)),
                Ok(Err(e)) => {
                    page.login_refused(&e);
                    if page.imp().by_key.get() {
                        page.imp().password_row.grab_focus();
                    }
                }
                Err(_) => page.show_error(&gettext("Something went wrong. Please try again.")),
            }
        });
    }

    /// The server at the typed address, with what the user has to agree to
    /// first. None: they did not. The login has gone nowhere yet.
    async fn find_server(&self, typed: &str) -> subsonic::Result<Option<subsonic::Server>> {
        let mut address = typed.to_owned();
        loop {
            let asked = address.clone();
            let found = runtime()
                .spawn(async move { subsonic::find_server(&asked, certificate::trust()).await })
                .await
                .unwrap_or_else(|e| Err(subsonic::Error::Unreachable(e.to_string())));
            match found {
                Err(subsonic::Error::Certificate(refused)) => {
                    if !certificate::ask(self, &refused).await {
                        return Ok(None);
                    }
                    address = refused.address;
                }
                Ok(server) if server.address.starts_with("http:") => {
                    let url = &server.address;
                    let agreed = self.imp().unencrypted.borrow().as_ref() == Some(url);
                    let key = self.imp().by_key.get();
                    if !agreed && !certificate::ask_unencrypted(self, url, key).await {
                        return Ok(None);
                    }
                    self.imp().unencrypted.replace(Some(url.clone()));
                    return Ok(Some(server));
                }
                found => {
                    self.imp().unencrypted.replace(None);
                    return found.map(Some);
                }
            }
        }
    }

    /// While connecting: a spinner instead of the button's label, the form
    /// locked.
    fn set_busy(&self, busy: bool) {
        let imp = self.imp();
        if busy {
            imp.connect_button.set_child(Some(&adw::Spinner::new()));
        } else {
            imp.connect_button.set_label(&gettext("Connect"));
        }
        imp.connect_button.set_sensitive(!busy);
        imp.address_group.set_sensitive(!busy);
        imp.login_group.set_sensitive(!busy);
    }

    /// Under the address, in the hint's place: why nothing there will do.
    pub(crate) fn show_address_error(&self, error: Option<&subsonic::Error>) {
        let imp = self.imp();
        if let Some(error) = error {
            imp.address_error.set_label(&error_message(error));
            imp.url_row.add_css_class("error");
        } else {
            imp.url_row.remove_css_class("error");
        }
        imp.address_error.set_visible(error.is_some());
        imp.address_hint.set_visible(error.is_none());
    }

    /// Logged out: the next login begins anew.
    pub(crate) fn forget(&self) {
        self.forget_consent();
        crate::settings().reset(API_KEY_LOGIN);
        self.ask_for(false);
    }

    /// The next login over http asks again.
    fn forget_consent(&self) {
        self.imp().unencrypted.replace(None);
    }
}

/// Keeps the account for the next starts: only after the server has accepted
/// it, so a typo is never remembered. `moved_from` is the address the account
/// had before, if it has moved: the login kept for that one goes.
pub(crate) fn save_account(
    main: &MainView,
    url: String,
    user: String,
    login: Login,
    moved_from: Option<String>,
) {
    let settings = crate::settings();
    let _ = settings.set_string("server-url", &url);
    certificate::save(&url);
    let _ = settings.set_string("username", &user);
    remember_kind(&login);
    // In the background. If the keyring refuses it, the next start asks for
    // the password again: the window says so.
    let key = matches!(login, Login::ApiKey(_));
    let saving = runtime().spawn(async move {
        secrets::save_login(&url, &user, &login)
            .await
            .map_err(|e| e.to_string())?;
        if let Some(old) = moved_from
            && let Err(e) = secrets::delete_login(&old, &user).await
        {
            eprintln!("Could not remove the login of the old address: {e}");
        }
        Ok(())
    });
    let shown = main.downgrade();
    glib::spawn_future_local(async move {
        let failure = match saving.await {
            Ok(Ok(())) => return,
            Ok(Err(e)) => e,
            Err(e) => e.to_string(),
        };
        eprintln!("Could not save the login: {failure}");
        if let Some(main) = shown.upgrade() {
            let message = if key {
                gettext("Could not save the API key")
            } else {
                gettext("Could not save the password")
            };
            crate::toast(&main, &message);
        }
    });
}
