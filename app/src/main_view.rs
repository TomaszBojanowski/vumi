//! Main view: the sidebar and the sections (Start, Albums, Artists, Genres,
//! Playlists, Favorites, search), the library sync, and the connection state, which the
//! offline banner of every page shows (offline_banner).

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::{gio, glib};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use crate::album_card::AlbumCard;
use crate::album_page::AlbumPage;
use crate::artist_card::ArtistCard;
use crate::artist_page::{ArtistPage, LocalArtist};
use crate::download_store::{Entry, Kind};
use crate::large_player::LargePlayer;
use crate::search_page::ShownArtist;
use crate::{
    APP_NAME, covers, error_message, library, list_fill, runtime, since_start, tiled_cover,
};

/// One artist in the Artists grid.
pub(crate) struct ArtistItem {
    pub(crate) id: String,
    pub(crate) name: String,
    /// The name folded, to find the artist by.
    key: String,
    pub(crate) albums: u32,
    /// The cover id of the artist's picture, if the server has one.
    pub(crate) picture: Option<String>,
    /// The letter this artist is the first one under, if it is.
    letter: Option<String>,
}

/// How many artists a search shows, as many as a shelf of the Start page.
const ARTISTS_FOUND: usize = 12;

/// Which of the artists `keys` (their folded names, in the order of the list)
/// a search for `query` shows. Every word of it must start a word of the name,
/// as in the search of albums and songs. First the names that start with the
/// whole of it, then the others, each in the order of the list.
pub(crate) fn artists_found(keys: impl IntoIterator<Item = String>, query: &str) -> Vec<u32> {
    fn words(text: &str) -> impl Iterator<Item = &str> {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
    }
    let query = library::fold(query.trim());
    if words(&query).next().is_none() {
        return Vec::new();
    }
    let (mut found, mut others) = (Vec::new(), Vec::new());
    for (position, key) in keys.into_iter().enumerate() {
        if key.starts_with(&query) {
            found.push(position as u32);
        } else if words(&query).all(|wanted| words(&key).any(|word| word.starts_with(wanted))) {
            others.push(position as u32);
        }
    }
    found.append(&mut others);
    found.truncate(ARTISTS_FOUND);
    found
}

/// A result of GNOME Shell's search, as the library has it.
enum Found {
    /// The id and the name.
    Artist(String, String),
    Album(subsonic::Album),
    Song(AlbumSong),
}

/// A song in its album: the album, the songs of it and which of them it is.
pub struct AlbumSong {
    album: subsonic::Album,
    songs: Vec<subsonic::Song>,
    index: usize,
}

impl AlbumSong {
    fn is_downloaded(&self) -> bool {
        crate::downloads::file(&self.songs[self.index].id).is_some()
    }

    fn play(self, client: Option<subsonic::Client>) {
        let of = crate::player::QueueOf::Album(self.album.id);
        crate::player::get().play(client, self.songs.into(), self.index, of);
    }
}

/// None: a sync has taken it out of the library since the search.
fn find_result(server: &str, result: &str) -> rusqlite::Result<Option<Found>> {
    use crate::search_provider::Item;
    let mut albums = library::load_albums(server)?.into_iter();
    Ok(match Item::parse(result) {
        Some(Item::Artist(id)) => albums
            .find(|album| album.artist_id.as_deref() == Some(id))
            .and_then(|album| album.artist)
            .map(|name| Found::Artist(id.to_owned(), name)),
        Some(Item::Album(id)) => albums.find(|album| album.id == id).map(Found::Album),
        Some(Item::Song(id)) => {
            let album_id = library::load_song(server, id)?.and_then(|song| song.album_id);
            let Some(album) = albums.find(|album| Some(&album.id) == album_id.as_ref()) else {
                return Ok(None);
            };
            let songs = library::load_album_songs(server, &album.id)?;
            let index = songs.iter().position(|song| song.id == id);
            index.map(|index| {
                Found::Song(AlbumSong {
                    album,
                    songs,
                    index,
                })
            })
        }
        None => None,
    })
}

/// The letter an artist is listed under, from its sort key: the first of the
/// name without its accent, or "#" for digits and symbols.
fn artist_letter(key: &str) -> String {
    key.chars()
        .next()
        .filter(|c| c.is_alphabetic())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "#".to_string())
}

/// What the last attempt to reach the server came to.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Connection {
    /// No account in use.
    #[default]
    None,
    /// Asked, no answer yet.
    Connecting,
    /// The server answered: its software (e.g. "navidrome") and version,
    /// where it says them.
    Connected {
        server: Option<String>,
        version: Option<String>,
    },
    /// No usable answer; the message says why.
    Offline(String),
}

impl Connection {
    pub(crate) fn from_response(r: &subsonic::Response) -> Self {
        Self::Connected {
            server: r.server_type.clone(),
            version: r.server_version.clone(),
        }
    }
}

/// How the view connects with the saved login; `true` for a quiet attempt.
type Reconnect = Rc<dyn Fn(bool)>;

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(file = "src/main_view.blp")]
    pub struct MainView {
        #[template_child]
        pub status: gtk::TemplateChild<adw::StatusPage>,
        #[template_child]
        pub stack: gtk::TemplateChild<gtk::Stack>,
        #[template_child]
        pub grid: gtk::TemplateChild<gtk::GridView>,
        #[template_child]
        pub player_slot: gtk::TemplateChild<adw::Bin>,
        #[template_child]
        pub mini_slot: gtk::TemplateChild<adw::Bin>,
        #[template_child]
        pub window_bin: gtk::TemplateChild<adw::BreakpointBin>,
        #[template_child]
        pub split: gtk::TemplateChild<adw::OverlaySplitView>,
        #[template_child]
        pub queue_split: gtk::TemplateChild<adw::OverlaySplitView>,
        /// Made when it is first opened.
        pub large_player: OnceCell<LargePlayer>,
        #[template_child]
        pub views: gtk::TemplateChild<adw::ViewStack>,
        #[template_child]
        pub sections: gtk::TemplateChild<adw::ViewSwitcherSidebar>,
        #[template_child]
        pub sidebar_bin: gtk::TemplateChild<adw::BreakpointBin>,
        #[template_child]
        pub low_window: gtk::TemplateChild<adw::Breakpoint>,
        #[template_child]
        pub library_nav: gtk::TemplateChild<adw::NavigationView>,
        #[template_child]
        pub albums_page: gtk::TemplateChild<adw::ViewStackPage>,
        #[template_child]
        pub artists_page: gtk::TemplateChild<adw::ViewStackPage>,
        #[template_child]
        pub artists_stack: gtk::TemplateChild<gtk::Stack>,
        #[template_child]
        pub artists_grid: gtk::TemplateChild<gtk::GridView>,
        #[template_child]
        pub artists_letters: gtk::TemplateChild<adw::WrapBox>,
        /// The artists in the grid, in the order shown.
        pub artist_items: OnceCell<gio::ListStore>,
        #[template_child]
        pub genres_page: gtk::TemplateChild<adw::ViewStackPage>,
        #[template_child]
        pub genres_grid: gtk::TemplateChild<gtk::GridView>,
        #[template_child]
        pub genres_letters: gtk::TemplateChild<adw::WrapBox>,
        /// The genres in the order shown, and the same as items of the grid.
        pub(crate) genres: RefCell<Arc<Vec<crate::genres::GenreItem>>>,
        pub genre_items: OnceCell<gio::ListStore>,
        /// Bumped by every read of the genres; an older one is dropped.
        pub genres_read: Cell<u32>,
        /// follow_genres() waits for its turn.
        pub genres_pending: Cell<bool>,
        #[template_child]
        pub random_button: gtk::TemplateChild<gtk::Button>,
        /// Whether the library has songs.
        pub any_songs: Cell<bool>,
        #[template_child]
        pub playlists_page: gtk::TemplateChild<adw::ViewStackPage>,
        #[template_child]
        pub downloads_page: gtk::TemplateChild<adw::ViewStackPage>,
        #[template_child]
        pub playlists_stack: gtk::TemplateChild<gtk::Stack>,
        #[template_child]
        pub playlists_grid: gtk::TemplateChild<gtk::Grid>,
        #[template_child]
        pub playlists_wide: gtk::TemplateChild<adw::Breakpoint>,
        /// Whether the Playlists section has room for two columns of cards.
        pub playlists_two_columns: Cell<bool>,
        /// The playlists as the server lists them.
        pub playlists: RefCell<Vec<subsonic::Playlist>>,
        /// The artists as the server lists them (with their pictures); empty
        /// until the sync, when the albums in memory stand in.
        pub artists: RefCell<Vec<subsonic::Artist>>,
        /// What the grid shows now, so an unchanged list is not put into the
        /// grid again.
        pub(crate) artists_shown: RefCell<Vec<ShownArtist>>,
        #[template_child]
        pub search_entry: gtk::TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub sync_button: gtk::TemplateChild<gtk::Button>,
        /// True while albums and then songs are being synced.
        pub syncing: Cell<bool>,
        /// Bumped by every sync; a sync that is no longer the newest (another
        /// account was connected meanwhile) drops its results.
        pub sync_generation: Cell<u64>,
        /// The search results, made on first use and reused.
        pub search_page: OnceCell<crate::search_page::SearchPage>,
        /// A song chosen in GNOME Shell before the connection was there.
        pub to_play: RefCell<Option<AlbumSong>>,
        /// Bumped by every search; results of an older one are dropped.
        pub search_generation: Cell<u32>,
        #[template_child]
        pub start_page: gtk::TemplateChild<crate::start_page::StartPage>,
        #[template_child]
        pub favorites: gtk::TemplateChild<crate::results_view::ResultsView>,
        #[template_child]
        pub favorites_narrow: gtk::TemplateChild<adw::Breakpoint>,
        #[template_child]
        pub favorites_upright: gtk::TemplateChild<adw::Breakpoint>,
        #[template_child]
        pub favorites_bar: gtk::TemplateChild<adw::HeaderBar>,
        #[template_child]
        pub favorites_toolbar: gtk::TemplateChild<adw::ToolbarView>,
        /// The colour behind the header of the Favorites page.
        pub favorites_layer: OnceCell<crate::tint_layer::TintLayer>,
        /// The top of the Favorites page, put into its list.
        pub favorites_header: OnceCell<crate::favorites_header::FavoritesHeader>,
        /// What the Favorites page shows, as read from the database (songs
        /// most recently starred first), and the client it came with.
        pub favorite_content: RefCell<crate::results_view::Content>,
        /// How the favourite songs are sorted: the switch on their heading.
        pub favorites_sort: OnceCell<adw::ToggleGroup>,
        /// The Favorites page is below its breakpoint.
        pub favorites_is_narrow: Cell<bool>,
        /// How the grid is sorted (see sort_albums).
        pub sort: RefCell<String>,
        /// Albums shown in the grid; items are subsonic::Album wrapped for GTK.
        pub albums: OnceCell<gio::ListStore>,
        /// A copy of what the grid shows, to skip redraws when nothing changed.
        pub current: RefCell<Vec<Arc<subsonic::Album>>>,
        /// The connected client, used by cards to fetch their covers.
        pub client: RefCell<Option<subsonic::Client>>,
        /// What the last attempt to reach the server came to.
        pub connection: RefCell<Connection>,
        /// Connects with the saved login (main.rs: auto_connect); `true` for a
        /// quiet attempt, which leaves the screen as it is unless it succeeds.
        pub reconnect: RefCell<Option<super::Reconnect>>,
        /// An attempt to connect is on its way: no second one meanwhile.
        pub attempting: Cell<bool>,
        /// Failed attempts since the server last answered (the retry delay).
        pub retry_attempt: Cell<u32>,
        /// The next attempt, while the server cannot be reached.
        pub retry_timer: RefCell<Option<glib::SourceId>>,
        /// Attempts started by the window becoming active, or by the network.
        pub activation_gate: RefCell<crate::reconnect::Gate>,
        pub network_gate: RefCell<crate::reconnect::Gate>,
        /// The offline state is a lost connection (not a server error): the
        /// banners say so in their own words.
        pub offline_lost: Cell<bool>,
        /// The certificate the server showed, while it is why Vumi is offline:
        /// the banners offer to check it.
        pub refused: RefCell<Option<subsonic::Refused>>,
        /// Retry was pressed and its attempt is on its way: "Connecting…".
        pub user_retrying: Cell<bool>,
        /// A check after a failed request: one at a time, at most every 5 s.
        pub checking: Cell<bool>,
        pub check_gate: RefCell<crate::reconnect::Gate>,
        /// Every card the grid created (only as many as fit on screen, plus a few).
        pub cards: RefCell<Vec<glib::WeakRef<AlbumCard>>>,
        /// Whether the startup time was already reported.
        pub reported: Cell<bool>,
        /// The account ("user@url") whose library is on screen, or empty.
        pub server: RefCell<String>,
        /// The stars changed in this session up to the start of the running
        /// sync (favorites::changes): once it has stored the server's stars,
        /// the earlier ones follow them (favorites::settle).
        pub stars_since: Cell<u64>,
        /// The same for the stars in the database (library::star_changes):
        /// those changed later outlast what the sync stores
        /// (library::keep_stars).
        pub stored_stars_since: Cell<usize>,
        /// What the running full sync stores of the scan status it began with
        /// (library::scan_to_store).
        pub scan_to_store: RefCell<Option<String>>,
        /// True once the server's own album list was shown (even an empty one):
        /// the local copy read at the same time must not replace it.
        pub synced: Cell<bool>,
        /// The last sync got all it asked for; false while one runs.
        pub sync_done: Cell<bool>,
        /// The note about a sync that failed (sync_ended).
        pub sync_note: glib::WeakRef<adw::Toast>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MainView {
        // Must match "template $VumiMainView" in the Blueprint file.
        const NAME: &'static str = "VumiMainView";
        type Type = super::MainView;
        type ParentType = adw::NavigationPage;

        fn class_init(klass: &mut Self::Class) {
            // The Start page is used in this template, so its type must exist first.
            crate::start_page::StartPage::static_type();
            crate::results_view::ResultsView::static_type();
            crate::queue_page::QueuePage::static_type();
            crate::downloads_page::DownloadsPage::static_type();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for MainView {
        fn signals() -> &'static [glib::subclass::Signal] {
            static SIGNALS: std::sync::OnceLock<Vec<glib::subclass::Signal>> =
                std::sync::OnceLock::new();
            // "connection-changed": connection() gives another answer now.
            // "library-changed": a sync started or ended, or the artists came.
            SIGNALS.get_or_init(|| {
                vec![
                    glib::subclass::Signal::builder("connection-changed").build(),
                    glib::subclass::Signal::builder("library-changed").build(),
                ]
            })
        }
    }
    impl WidgetImpl for MainView {}
    impl NavigationPageImpl for MainView {}
}

glib::wrapper! {
    pub struct MainView(ObjectSubclass<imp::MainView>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl MainView {
    /// The main view `widget` is in, or that the large player over it came from.
    pub(crate) fn of(widget: &impl IsA<gtk::Widget>) -> Option<Self> {
        let main = widget.ancestor(Self::static_type()).and_downcast();
        main.or_else(|| {
            let page = widget.ancestor(LargePlayer::static_type());
            page.and_downcast::<LargePlayer>()?.main()
        })
    }

    /// `view` while the sync `generation` is still the newest one.
    fn in_sync(view: &glib::WeakRef<Self>, generation: u64) -> Option<Self> {
        view.upgrade()
            .filter(|view| view.imp().sync_generation.get() == generation)
    }

    pub(crate) fn new() -> Self {
        let view: Self = glib::Object::new();
        view.set_title(APP_NAME);
        view.setup_grid();
        view.setup_artists_grid();
        view.setup_genres();
        view.setup_queue();
        view.setup_overlays();
        view.setup_sections();
        view.setup_playlists();
        view.setup_favorites();
        view.setup_sorting();
        view.setup_search();
        view.setup_retry();
        view.setup_downloads();
        view.setup_random();
        // An empty star, as on the star buttons of songs not yet starred.
        view.imp().favorites.set_empty(
            "vumi-star-outline-symbolic",
            &gettext("No Favorites"),
            &gettext("Star albums and songs to see them here."),
        );
        view
    }

    /// Connects the grid to the album store and tells it how to draw a card.
    fn setup_grid(&self) {
        let imp = self.imp();
        let albums = gio::ListStore::new::<glib::BoxedAnyObject>();

        let factory = gtk::SignalListItemFactory::new();
        // Called only for as many cards as fit on screen.
        let view = self.downgrade();
        factory.connect_setup(move |_, item| {
            if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                let card = AlbumCard::new();
                // The grid makes its cards as wide as its cells.
                card.set_cover_grows(true);
                if let Some(view) = view.upgrade() {
                    view.imp().cards.borrow_mut().push(card.downgrade());
                }
                item.set_child(Some(&card));
            }
        });
        // Called whenever a card is (re)used for a given album.
        let view = self.downgrade();
        factory.connect_bind(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let card = item.child().and_downcast::<AlbumCard>();
            let object = item.item().and_downcast::<glib::BoxedAnyObject>();
            let (Some(card), Some(object)) = (card, object) else {
                return;
            };

            // Covers come from the disk cache even before the server answers;
            // the client is only needed for covers that are not cached yet.
            let client = view.upgrade().and_then(|v| v.imp().client.borrow().clone());
            card.set_album(&object.borrow::<Arc<subsonic::Album>>(), client);
        });

        // A click on a card opens the album page on top of the library.
        let view = self.downgrade();
        imp.grid.connect_activate(move |grid, position| {
            let Some(view) = view.upgrade() else {
                return;
            };
            let Some(object) = grid
                .model()
                .and_then(|model| model.item(position))
                .and_downcast::<glib::BoxedAnyObject>()
            else {
                return;
            };
            let album = (**object.borrow::<Arc<subsonic::Album>>()).clone();
            if let Some(nav) = grid
                .ancestor(adw::NavigationView::static_type())
                .and_downcast::<adw::NavigationView>()
            {
                crate::album_page::open(&view, &nav, &album);
            }
        });

        // The grid gets its albums only when the section is first opened: with
        // them it makes cards (and loads covers) for a few hundred albums even
        // while hidden, which cost the start about 40 ms of work and frames of
        // up to 50 ms. Then they come in parts, as in the Artists grid.
        list_fill::attach(imp.grid.upcast_ref(), &albums, 48, 12);
        imp.grid.set_factory(Some(&factory));
        let _ = imp.albums.set(albums);
    }

    /// Connects the Artists grid to its store. As in the album grid, cards
    /// exist only for the artists on screen and are reused while scrolling.
    fn setup_artists_grid(&self) {
        let imp = self.imp();
        let artists = gio::ListStore::new::<glib::BoxedAnyObject>();

        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                item.set_child(Some(&ArtistCard::new()));
            }
        });
        let view = self.downgrade();
        factory.connect_bind(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let card = item.child().and_downcast::<ArtistCard>();
            let object = item.item().and_downcast::<glib::BoxedAnyObject>();
            let (Some(card), Some(object)) = (card, object) else {
                return;
            };
            let client = view.upgrade().and_then(|v| v.imp().client.borrow().clone());
            let artist = object.borrow::<ArtistItem>();
            card.set_artist(
                &artist.name,
                artist.albums,
                artist.picture.clone(),
                artist.letter.as_deref(),
                client,
            );
        });
        // Scrolled out of sight: the card lets go of the picture. The cover
        // cache still has it for a while, should the artist come back.
        factory.connect_unbind(|_, item| {
            let card = item
                .downcast_ref::<gtk::ListItem>()
                .and_then(|item| item.child())
                .and_downcast::<ArtistCard>();
            if let Some(card) = card {
                card.clear();
            }
        });

        // A click on a card opens the artist page on top of the list.
        let view = self.downgrade();
        imp.artists_grid.connect_activate(move |grid, position| {
            let Some(view) = view.upgrade() else {
                return;
            };
            let Some(object) = grid
                .model()
                .and_then(|model| model.item(position))
                .and_downcast::<glib::BoxedAnyObject>()
            else {
                return;
            };
            // Offline too: the page shows the albums in the library.
            let client = view.imp().client.borrow().clone();
            let artist = object.borrow::<ArtistItem>();
            view.open_artist_from(grid, &artist.id, &artist.name, client);
        });

        // The grid gets its artists only when the section is first opened: with
        // them it makes cards (and loads pictures) for a few hundred artists
        // even while hidden, and many never open this section. Then they come
        // in parts: about a screen of cards at once, then 7 a frame (measured:
        // a card on screen takes about 0.9 ms, one below it about 0.3 ms).
        list_fill::attach(imp.artists_grid.upcast_ref(), &artists, 36, 7);
        imp.artists_grid.set_factory(Some(&factory));
        let _ = imp.artist_items.set(artists);
    }

    /// Fills the grid from the local database, without touching the network.
    pub(crate) fn load_cached(&self, server: String) {
        covers::set_server(server.clone());
        self.imp().server.replace(server.clone());
        crate::downloads::open(server.clone());
        let account = server.clone();
        let view = self.downgrade();
        glib::spawn_future_local(async move {
            let result = runtime()
                .spawn_blocking(move || library::load_albums(&server))
                .await;
            let Some(view) = view.upgrade() else {
                return;
            };
            // Another account meanwhile (logged out, or in again), or the
            // server's own list is already on screen: this copy is not wanted.
            if *view.imp().server.borrow() != account || view.imp().synced.get() {
                return;
            }
            let albums = library::or_log(result).unwrap_or_default();
            if !albums.is_empty() {
                view.show_albums(albums.into_iter().map(Arc::new).collect())
            }
        });
    }

    pub(crate) fn show_connecting(&self) {
        self.set_connection(Connection::Connecting);
        self.imp()
            .status
            .set_description(Some(&gettext("Connecting…")));
    }

    /// Called after a successful ping; syncs the album list in the background.
    pub(crate) fn show_connected(&self, r: &subsonic::Response, client: subsonic::Client) {
        let imp = self.imp();
        self.cancel_retry();
        imp.retry_attempt.set(0);
        self.set_connection(Connection::from_response(r));
        // Listens finished while the server could not be reached go now.
        crate::player::send_unsent_listens(client.clone());
        crate::downloads::connected(client.clone());
        let player = crate::player::get();
        player.connected(client.clone());
        // A song chosen meanwhile comes before the queue of the last run.
        match imp.to_play.take() {
            Some(song) => song.play(Some(client.clone())),
            None => player.restore(client.server_key(), Some(client.clone())),
        }
        // Pages opened offline get the client and refresh; those that could
        // not be loaded try again.
        for page in self.open_pages() {
            if let Some(page) = page.downcast_ref::<AlbumPage>() {
                page.set_client(client.clone());
            } else if let Some(page) = page.downcast_ref::<ArtistPage>() {
                page.set_client(client.clone());
            } else if let Some(page) = page.downcast_ref::<crate::playlist_page::PlaylistPage>() {
                page.set_client(client.clone());
            } else if let Some(page) = page.downcast_ref::<crate::genre_page::GenrePage>() {
                page.set_client(client.clone());
            }
        }
        let text = match r.server_type.as_deref() {
            Some(server) => {
                // Translators: {server} is the server software (e.g. navidrome), {version} its version.
                let text = gettext("Connected to {server} {version}");
                text.replace("{server}", server)
                    .replace("{version}", r.server_version.as_deref().unwrap_or(""))
                    .trim_end()
                    .to_string()
            }
            None => gettext("Connected"),
        };
        // The description is markup; the server names itself.
        imp.status
            .set_description(Some(&glib::markup_escape_text(&text)));
        self.sync(client, false);
    }

    /// The server could not be reached, or did not answer as it should.
    pub(crate) fn show_offline(&self, error: &subsonic::Error) {
        self.imp().refused.replace(match error {
            subsonic::Error::Certificate(refused) => Some((**refused).clone()),
            _ => None,
        });
        self.go_offline(
            &error_message(error),
            matches!(
                error,
                subsonic::Error::Unreachable(_) | subsonic::Error::Unavailable(_)
            ),
        );
    }

    /// The same, with a message of its own (a failure that is not the server's).
    pub(crate) fn show_offline_message(&self, message: &str) {
        self.imp().refused.replace(None);
        self.go_offline(message, false);
    }

    fn go_offline(&self, message: &str, lost: bool) {
        let imp = self.imp();
        imp.offline_lost.set(lost);
        self.set_connection(Connection::Offline(message.to_string()));
        imp.status.set_description(Some(&gettext("Offline")));
        // What is downloaded plays without the server.
        match imp.to_play.take() {
            Some(song) => song.play(None),
            None => crate::player::get().restore(self.server_key(), None),
        }
        self.refresh_banners();
        self.schedule_retry();
    }

    /// The banner on every page: shown while offline, with Retry; while the
    /// attempt Retry started is on its way, "Connecting…" without the button.
    fn refresh_banners(&self) {
        let imp = self.imp();
        // Retry's attempt (it shows "Connecting…" in Preferences too) keeps
        // the banners up, saying so.
        if imp.user_retrying.get() {
            crate::offline_banner::show(true, &gettext("Connecting…"), None);
            return;
        }
        let message = match &*imp.connection.borrow() {
            Connection::Offline(message) => message.clone(),
            _ => {
                crate::offline_banner::show(false, "", None);
                return;
            }
        };
        if imp.offline_lost.get() {
            crate::offline_banner::show(
                true,
                // Translators: the banner on every page while the server cannot be reached.
                &gettext("Offline — showing the library saved on this computer"),
                Some(&gettext("Retry")),
            );
        } else {
            // A server error, an answer that is not Subsonic, a certificate
            // that is not trusted: the error itself.
            let button = if imp.refused.borrow().is_some() {
                // Translators: a button on the banner; it opens a dialog with the server's certificate.
                gettext("Check…")
            } else {
                gettext("Retry")
            };
            crate::offline_banner::show(true, &message, Some(&button));
        }
    }

    /// Check in the banners: shows the certificate the server has now. Trusted,
    /// it is kept, and Vumi connects at once.
    fn check_certificate(&self) {
        let Some(refused) = self.imp().refused.borrow().clone() else {
            return;
        };
        let view = self.clone();
        let session = self.session();
        glib::spawn_future_local(async move {
            if crate::certificate::ask(&view, &refused).await && view.session() == session {
                crate::certificate::save(&refused.address);
                view.retry_now(false);
            }
        });
    }

    /// How Vumi connects with the saved login (main.rs), for Retry and for
    /// the attempts it makes by itself while the server cannot be reached.
    pub(crate) fn set_reconnect(&self, reconnect: impl Fn(bool) + 'static) {
        self.imp().reconnect.replace(Some(Rc::new(reconnect)));
    }

    /// Tries to connect now, unless an attempt is on its way. A `quiet` one
    /// (by itself) shows nothing until it succeeds; Retry and the start are
    /// not quiet.
    pub(crate) fn retry_now(&self, quiet: bool) {
        let imp = self.imp();
        // Retry while offline: the banners say an attempt is on its way, also
        // when one Vumi started by itself is (its answer counts).
        if !quiet && self.is_offline() {
            imp.user_retrying.set(true);
            self.refresh_banners();
        }
        if imp.attempting.get() {
            return;
        }
        let Some(reconnect) = imp.reconnect.borrow().clone() else {
            imp.user_retrying.set(false);
            return;
        };
        self.cancel_retry();
        imp.attempting.set(true);
        reconnect(quiet);
    }

    /// The attempt of retry_now has an answer (whatever it was). The banners
    /// follow from what comes next (connected, offline, logged out), so they
    /// never hide for a moment between "Connecting…" and the offline text.
    pub(crate) fn attempt_done(&self) {
        let imp = self.imp();
        imp.attempting.set(false);
        imp.user_retrying.set(false);
    }

    /// The next quiet attempt, later each time: 5 s, 15 s, 30 s, 60 s, then
    /// every 2 minutes (reconnect::retry_delay).
    fn schedule_retry(&self) {
        let imp = self.imp();
        if imp.reconnect.borrow().is_none() {
            return;
        }
        self.cancel_retry();
        let attempt = imp.retry_attempt.get();
        imp.retry_attempt.set(attempt.saturating_add(1));
        let view = self.downgrade();
        let id = glib::timeout_add_local_once(crate::reconnect::retry_delay(attempt), move || {
            if let Some(view) = view.upgrade() {
                // It has run: nothing left to remove.
                view.imp().retry_timer.take();
                view.retry_now(true);
            }
        });
        imp.retry_timer.replace(Some(id));
    }

    /// The pages open in every section's navigation (Start, Albums,
    /// Favorites... each has its own).
    pub(crate) fn open_pages(&self) -> Vec<adw::NavigationPage> {
        let mut found = Vec::new();
        let sections = self.imp().views.pages();
        for i in 0..sections.n_items() {
            let Some(nav) = sections
                .item(i)
                .and_downcast::<adw::ViewStackPage>()
                .and_then(|page| page.child().downcast::<adw::NavigationView>().ok())
            else {
                continue;
            };
            let stack = nav.navigation_stack();
            for j in 0..stack.n_items() {
                if let Some(page) = stack.item(j).and_downcast::<adw::NavigationPage>() {
                    found.push(page);
                }
            }
        }
        found
    }

    fn cancel_retry(&self) {
        if let Some(id) = self.imp().retry_timer.take() {
            id.remove();
        }
    }

    fn is_offline(&self) -> bool {
        matches!(*self.imp().connection.borrow(), Connection::Offline(_))
    }

    /// The network came back, or went (GNetworkMonitor). Back: an attempt now,
    /// and the delays start over. Gone: the server is asked once; the monitor
    /// alone never decides (a server in the local network works without the
    /// internet, and the monitor may be wrong).
    pub(crate) fn network_changed(&self, available: bool) {
        let imp = self.imp();
        let now = Instant::now();
        if available && self.is_offline() {
            if imp
                .network_gate
                .borrow_mut()
                .allow(now, std::time::Duration::from_secs(2))
            {
                imp.retry_attempt.set(0);
                self.retry_now(true);
            }
        } else if !available {
            self.check_connection();
        }
    }

    /// The window became active again, or something wanted the server (Play):
    /// while offline, an attempt now (at most every 10 s).
    pub(crate) fn retry_soon(&self) {
        if self.is_offline()
            && self
                .imp()
                .activation_gate
                .borrow_mut()
                .allow(Instant::now(), std::time::Duration::from_secs(10))
        {
            self.retry_now(true);
        }
    }

    /// A request failed (reconnect::request_failed) or the network went: the
    /// server is asked once, at most every 5 s and one question at a time;
    /// only if it cannot be reached does the offline state show.
    pub(crate) fn check_connection(&self) {
        let imp = self.imp();
        let connected = matches!(*imp.connection.borrow(), Connection::Connected { .. });
        // An attempt to connect on its way (the login was refused) asks too.
        if !connected || imp.checking.get() || imp.attempting.get() {
            return;
        }
        let Some(client) = imp.client.borrow().clone() else {
            return;
        };
        if !imp
            .check_gate
            .borrow_mut()
            .allow(Instant::now(), std::time::Duration::from_secs(5))
        {
            return;
        }
        imp.checking.set(true);
        let session = self.session();
        let view = self.downgrade();
        glib::spawn_future_local(async move {
            // On a new connection: one kept from before may be dead (the
            // network went) and hold the answer up for the whole timeout.
            let result = runtime()
                .spawn(async move { client.ping_fresh().await })
                .await;
            let Some(view) = view.upgrade() else {
                return;
            };
            view.imp().checking.set(false);
            // Logged out, or connected anew, meanwhile.
            if view.session() != session {
                return;
            }
            match result {
                Ok(Err(e)) if e.is_connection() => view.show_offline(&e),
                // The password was changed on the server: connecting with the
                // saved one tells for sure, and leads to the login page.
                Ok(Err(e)) if e.is_refused_login() => view.retry_now(true),
                _ => {}
            }
        });
    }

    /// The player asked the server after a failed stream and got no answer:
    /// the view asks it too, now, however lately it did.
    pub(crate) fn server_lost(&self) {
        self.imp().check_gate.replace(Default::default());
        self.check_connection();
    }

    /// What is known about the connection now (Preferences shows it).
    pub(crate) fn connection(&self) -> Connection {
        self.imp().connection.borrow().clone()
    }

    /// Remembers the state and tells whoever listens ("connection-changed").
    fn set_connection(&self, connection: Connection) {
        if *self.imp().connection.borrow() == connection {
            return;
        }
        // Playing waits for the server while offline, and while the attempt
        // Retry started is on its way.
        let offline = match &connection {
            Connection::Offline(_) => true,
            Connection::Connecting => crate::reconnect::is_offline(),
            _ => false,
        };
        self.imp().connection.replace(connection);
        crate::reconnect::set_offline(offline);
        self.refresh_start_state();
        self.refresh_banners();
        self.emit_by_name::<()>("connection-changed", &[]);
    }

    /// Runs `f` whenever connection() changes, until the handler is disconnected.
    pub(crate) fn connect_connection_changed<F: Fn(&Self) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_local("connection-changed", false, move |values| {
            if let Ok(view) = values[0].get::<Self>() {
                f(&view);
            }
            None
        })
    }

    /// The client of the account in use, once the server has answered.
    pub(crate) fn client(&self) -> Option<subsonic::Client> {
        self.imp().client.borrow().clone()
    }

    /// Retry in the offline banners: an attempt now, shown as one. Every
    /// section's first page gets its banner here; other pages add theirs.
    fn setup_retry(&self) {
        let view = self.downgrade();
        crate::offline_banner::set_retry(move || {
            if let Some(view) = view.upgrade() {
                if view.imp().refused.borrow().is_some() {
                    view.check_certificate();
                } else {
                    view.retry_now(false);
                }
            }
        });
        let pages = self.imp().views.pages();
        for i in 0..pages.n_items() {
            let root = pages
                .item(i)
                .and_downcast::<adw::ViewStackPage>()
                .and_then(|page| page.child().downcast::<adw::NavigationView>().ok())
                .and_then(|nav| nav.navigation_stack().item(0))
                .and_downcast::<adw::NavigationPage>();
            if let Some(root) = root {
                crate::offline_banner::attach(&root);
            }
        }
    }

    /// Syncs the library of `client`'s account: in full when `full` (Ctrl+R),
    /// or when the server has scanned its library since the last full sync
    /// (getScanStatus); otherwise only what changes without a scan
    /// (sync_light).
    fn sync(&self, client: subsonic::Client, full: bool) {
        // A new sync supersedes a running one (another account, say): the
        // client changes right away, and the older sync drops its results.
        let generation = self.imp().sync_generation.get() + 1;
        self.imp().sync_generation.set(generation);
        self.imp().stars_since.set(crate::favorites::changes());
        self.imp().stored_stars_since.set(library::star_changes());
        self.imp().sync_done.set(false);
        self.set_syncing(true);
        self.imp().client.replace(Some(client.clone()));
        // Covers on the Start page can now come from the server too.
        self.refresh_start();
        self.refresh_favorites();
        // Results found before the connection get the client, to play songs.
        let text = self.imp().search_entry.text();
        if !text.trim().is_empty() {
            self.search_library(&text);
        }
        // Cards drawn before the connection could not fetch uncached covers:
        // every card that still shows the placeholder tries again now.
        for card in self.imp().cards.borrow().iter().filter_map(|c| c.upgrade()) {
            card.retry_cover(client.clone());
        }
        self.retry_genre_covers();
        let server = client.server_key();
        covers::set_server(server.clone());
        self.imp().server.replace(server.clone());
        let view = self.downgrade();
        glib::spawn_future_local(async move {
            let (stored, status) = last_scans(&client).await;
            let Some(view) = Self::in_sync(&view, generation) else {
                return;
            };
            if !full && library::library_unchanged(stored.as_deref(), status.as_ref()) {
                view.sync_light(client, generation);
            } else {
                view.imp()
                    .scan_to_store
                    .replace(library::scan_to_store(status.as_ref()));
                view.sync_albums(client, generation, full);
            }
        });
    }

    /// Fetches the album list from the server, shows it and stores it locally;
    /// the songs, playlists and artists follow.
    fn sync_albums(&self, client: subsonic::Client, generation: u64, by_hand: bool) {
        let server = client.server_key();
        let view = self.downgrade();
        glib::spawn_future_local(async move {
            let started = Instant::now();
            let result = runtime()
                .spawn(async move { client.all_albums().await })
                .await;
            let Some(view) = view.upgrade() else {
                return;
            };
            // Superseded meanwhile: the newer sync owns both the view and the
            // database, so this response is neither shown nor saved.
            let stale = view.imp().sync_generation.get() != generation;
            match result {
                Ok(Ok(albums)) => {
                    eprintln!(
                        "Synced {} albums in {:.2?}",
                        albums.len(),
                        started.elapsed()
                    );
                    // Shared, not copied: the grid and the save below point at the same albums.
                    let albums: Vec<Arc<subsonic::Album>> =
                        albums.into_iter().map(Arc::new).collect();
                    if stale {
                        return;
                    }
                    view.imp().synced.set(true);
                    let to_save = albums.clone();
                    let since = view.imp().stored_stars_since.get();
                    let saving = runtime().spawn_blocking(move || {
                        library::save_albums(&server, &to_save)
                            .and_then(|()| library::keep_stars(&server, since))
                    });
                    view.show_albums(albums);
                    view.sync_playlists();
                    let saved = match saving.await {
                        Ok(Ok(())) => true,
                        Ok(Err(e)) => {
                            eprintln!("Could not save the library database: {e}");
                            false
                        }
                        Err(_) => false,
                    };
                    if view.imp().sync_generation.get() != generation {
                        return;
                    }
                    // Songs next, in the background: album pages open already filled. Once
                    // they are stored the sync counts, so not without the albums.
                    if saved {
                        view.sync_songs(by_hand);
                    } else {
                        view.sync_ended(false, by_hand);
                    }
                }
                Ok(Err(e)) if !stale => {
                    view.show_offline(&e);
                    view.set_syncing(false);
                }
                Err(_) if !stale => view.sync_ended(false, by_hand),
                _ => {}
            }
        });
    }

    pub(crate) fn show_albums(&self, albums: Vec<Arc<subsonic::Album>>) {
        let imp = self.imp();

        // Same list as on screen: nothing to redraw.
        if *imp.current.borrow() == albums {
            return;
        }

        imp.albums_page.set_badge_number(albums.len() as u32);
        imp.current.replace(albums);
        self.refresh_grid();
        self.refresh_artists();
        self.refresh_genres();
        self.refresh_start();
        self.refresh_favorites();
        imp.stack.set_visible_child_name("library");
        // A search that came before the library finds its artists and albums.
        if !imp.search_entry.text().is_empty() {
            self.search_library(&imp.search_entry.text());
        }

        if !imp.reported.replace(true) {
            eprintln!("Library on screen {:.0?} after start", since_start());
        }
    }

    /// Puts the now-playing card at the bottom of the sidebar; on a low window
    /// it takes a small cover (low_window).
    pub(crate) fn set_now_playing(&self, card: &crate::now_playing::NowPlaying) {
        let imp = self.imp();
        imp.player_slot.set_child(Some(card));
        // Its queue button says whether the queue is shown.
        let split = imp.queue_split.get();
        card.set_queue_shown(split.shows_sidebar());
        let weak = card.downgrade();
        split.connect_show_sidebar_notify(move |split| {
            if let Some(card) = weak.upgrade() {
                card.set_queue_shown(split.shows_sidebar());
            }
        });
        let low = imp.low_window.get();
        let applied = imp.sidebar_bin.current_breakpoint().as_ref() == Some(&low);
        card.set_compact(applied);
        let weak = card.downgrade();
        low.connect_apply(move |_| {
            if let Some(card) = weak.upgrade() {
                card.set_compact(true);
            }
        });
        let weak = card.downgrade();
        low.connect_unapply(move |_| {
            if let Some(card) = weak.upgrade() {
                card.set_compact(false);
            }
        });
    }

    /// Puts the compact now-playing bar under the content (narrow windows).
    pub(crate) fn set_mini_player(&self, widget: &impl IsA<gtk::Widget>) {
        self.imp().mini_slot.set_child(Some(widget));
    }

    fn mini_player(&self) -> Option<crate::mini_player::MiniPlayer> {
        self.imp().mini_slot.child().and_downcast()
    }

    /// The height of the now-playing bar at the bottom of a narrow window; 0
    /// when it is not there, or the sidebar or the queue lies over it.
    pub(crate) fn bar_height(&self) -> i32 {
        let imp = self.imp();
        let covered = imp.split.shows_sidebar() || imp.queue_split.shows_sidebar();
        match self.mini_player() {
            Some(mini) if self.is_mapped() && imp.split.is_collapsed() && !covered => {
                mini.height_shown()
            }
            _ => 0,
        }
    }

    /// Runs `f` when bar_height() may have changed.
    pub(crate) fn connect_bar_changed(&self, f: impl Fn() + Clone + 'static) {
        let imp = self.imp();
        for split in [imp.split.get(), imp.queue_split.get()] {
            for property in ["collapsed", "show-sidebar"] {
                let f = f.clone();
                split.connect_notify_local(Some(property), move |_, _| f());
            }
        }
        let (mapped, unmapped) = (f.clone(), f.clone());
        self.connect_map(move |_| mapped());
        self.connect_unmap(move |_| unmapped());
        if let Some(mini) = self.mini_player() {
            let revealer = mini.imp().revealer.get();
            revealer.connect_reveal_child_notify(move |_| f());
        }
    }

    /// The song that plays over the whole window: another page beside this
    /// view.
    pub(crate) fn open_large_player(&self) {
        let Some(nav) = self.window_nav() else {
            return;
        };
        let here = nav.visible_page().is_some_and(|page| page == *self);
        if !here || crate::player::get().current().is_none() {
            return;
        }
        let page = self
            .imp()
            .large_player
            .get_or_init(|| LargePlayer::new(self));
        nav.push(page);
        page.imp().controls.imp().play_pause.grab_focus();
    }

    /// Back from the large player, if it is open: what opens next is in this
    /// view.
    pub(crate) fn leave_large_player(&self) {
        if let Some(nav) = self.window_nav()
            && nav
                .visible_page()
                .is_some_and(|page| page.is::<LargePlayer>())
        {
            nav.pop();
        }
    }

    /// The navigation around this whole view.
    fn window_nav(&self) -> Option<adw::NavigationView> {
        self.ancestor(adw::NavigationView::static_type())
            .and_downcast()
    }

    /// Opens an album page in the Albums section, e.g. the album that plays
    /// (from the large player, which belongs to no section).
    pub(crate) fn open_album(&self, album: subsonic::Album) {
        self.leave_large_player();
        let imp = self.imp();
        imp.views.set_visible_child_name("library");
        self.open_album_on(&imp.library_nav.get(), album);
    }

    /// The navigation view of the section `from` is in, where a page opened
    /// from it goes so that Back returns there. A widget outside the sections
    /// (a row of the queue panel) has none: its pages go to the Albums
    /// section, which comes to the front, and a queue lying over the content
    /// (narrow windows) gets out of the way.
    pub(crate) fn section_of(&self, from: &impl IsA<gtk::Widget>) -> adw::NavigationView {
        let imp = self.imp();
        let section = from
            .ancestor(adw::NavigationView::static_type())
            .and_downcast::<adw::NavigationView>()
            // The window has a navigation view too, around this whole view:
            // that one is not a section.
            .filter(|nav| nav.is_ancestor(self));
        section.unwrap_or_else(|| {
            self.leave_large_player();
            imp.views.set_visible_child_name("library");
            if imp.queue_split.is_collapsed() {
                imp.queue_split.set_show_sidebar(false);
            }
            imp.library_nav.get()
        })
    }

    /// Opens an album page in the section `from` belongs to (Start, Favorites,
    /// search results), so that Back returns there.
    pub(crate) fn open_album_from(&self, from: &impl IsA<gtk::Widget>, album: subsonic::Album) {
        let nav = self.section_of(from);
        self.open_album_on(&nav, album);
    }

    /// Opens an artist page in the section `from` belongs to, as
    /// open_album_from does for albums.
    /// Offline (no `client`) the page shows what the library knows.
    pub(crate) fn open_artist_from(
        &self,
        from: &impl IsA<gtk::Widget>,
        id: &str,
        name: &str,
        client: Option<subsonic::Client>,
    ) {
        let imp = self.imp();
        let nav = self.section_of(from);
        if imp.split.is_collapsed() {
            imp.split.set_show_sidebar(false);
        }

        if back_to::<ArtistPage>(&nav, |page| page.artist_id() == id) {
            return;
        }
        // The client stays when the connection is lost.
        let online = |_: &subsonic::Client| !crate::reconnect::is_offline();
        let client = client.filter(online);
        if client.is_some() {
            nav.push(&ArtistPage::new(id, name, client, LocalArtist::default()));
            return;
        }
        // Offline: the albums with songs by the artist come from the
        // database, off the main thread; the page opens with them.
        let server = imp.server.borrow().clone();
        let view = self.downgrade();
        let (id, name) = (id.to_owned(), name.to_owned());
        glib::spawn_future_local(async move {
            let artist = id.clone();
            let result = runtime()
                .spawn_blocking(move || library::albums_with_songs_by(&server, &artist))
                .await;
            let Some(view) = view.upgrade() else {
                return;
            };
            let with_songs = library::or_log(result).unwrap_or_default();
            // Opened meanwhile (a second click): once is enough.
            if !back_to::<ArtistPage>(&nav, |page| page.artist_id() == id) {
                let local = view.local_artist(&id, &with_songs);
                // The connection may have come during the read.
                let client = view.client().filter(online);
                nav.push(&ArtistPage::new(&id, &name, client, local));
            }
        });
    }

    /// What the library knows of the artist `id`: the albums in memory that
    /// are theirs or have songs of theirs (`with_songs`: compilations), by
    /// year, and the picture from the server's list if it came this session.
    fn local_artist(&self, id: &str, with_songs: &[String]) -> LocalArtist {
        let imp = self.imp();
        let with_songs: std::collections::HashSet<&str> =
            with_songs.iter().map(String::as_str).collect();
        let mut albums: Vec<subsonic::Album> = imp
            .current
            .borrow()
            .iter()
            .filter(|album| {
                album.artist_id.as_deref() == Some(id) || with_songs.contains(album.id.as_str())
            })
            .map(|album| (**album).clone())
            .collect();
        albums.sort_by(|a, b| a.year.cmp(&b.year).then_with(|| a.name.cmp(&b.name)));
        let picture = imp
            .artists
            .borrow()
            .iter()
            .find(|artist| artist.id == id)
            .and_then(|artist| artist.cover_art.clone());
        LocalArtist { albums, picture }
    }

    /// The other albums of the artist of `album` in the library.
    pub(crate) fn more_by(&self, album: &subsonic::Album) -> Vec<Arc<subsonic::Album>> {
        more_by(&self.imp().current.borrow(), album)
    }

    /// Uses the full album from the library if it is there, else `album`.
    fn open_album_on(&self, nav: &adw::NavigationView, album: subsonic::Album) {
        let imp = self.imp();
        let album = imp
            .current
            .borrow()
            .iter()
            .find(|a| a.id == album.id)
            .cloned()
            .unwrap_or_else(|| Arc::new(album));
        if imp.split.is_collapsed() {
            imp.split.set_show_sidebar(false);
        }

        if !back_to::<AlbumPage>(nav, |page| page.album_id() == album.id) {
            crate::album_page::open(self, nav, &album);
        }
    }

    /// The cover to show for `song` (covers::song_cover): its album's, as the
    /// album page and the grid show it (and as the cache keeps it, offline
    /// too); the song's own when its album is not in the library. Tracks have
    /// cover ids of their own on the server, which the cache has only if they
    /// were shown.
    pub(crate) fn song_cover(&self, song: &subsonic::Song) -> Option<String> {
        let album = song.album_id.as_deref().and_then(|id| {
            self.imp()
                .current
                .borrow()
                .iter()
                .find(|album| album.id == id)
                .and_then(|album| album.cover_art.clone())
        });
        album.or_else(|| song.cover_art.clone())
    }

    /// Fills the grid from `current`, in the order chosen in the sort menu.
    fn refresh_grid(&self) {
        let imp = self.imp();
        let Some(store) = imp.albums.get() else {
            return;
        };
        let mut albums = imp.current.borrow().clone();
        sort_albums(&mut albums, &imp.sort.borrow());
        // GTK keeps a card only for the very object it was made for, so an
        // album that is the same as before keeps its object. With new ones a
        // single changed album would cost about 400 cards made anew.
        let mut shown: std::collections::HashMap<String, glib::BoxedAnyObject> = store
            .iter::<glib::BoxedAnyObject>()
            .flatten()
            .map(|object| {
                let id = object.borrow::<Arc<subsonic::Album>>().id.clone();
                (id, object)
            })
            .collect();
        let objects: Vec<glib::BoxedAnyObject> = albums
            .into_iter()
            .map(|album| {
                shown
                    .remove(&album.id)
                    .filter(|object| *object.borrow::<Arc<subsonic::Album>>() == album)
                    .unwrap_or_else(|| glib::BoxedAnyObject::new(album))
            })
            .collect();
        // One change notification for the whole list, not one per album.
        store.splice(0, store.n_items(), &objects);
    }

    /// The "library.sort" action behind the sort menu; the choice is remembered.
    fn setup_sorting(&self) {
        let settings = crate::settings();
        let mode = settings.string("album-sort").to_string();
        self.imp().sort.replace(mode.clone());

        let action = gio::SimpleAction::new_stateful(
            "sort",
            Some(glib::VariantTy::STRING),
            &mode.to_variant(),
        );
        let view = self.downgrade();
        action.connect_activate(move |action, parameter| {
            let Some(view) = view.upgrade() else {
                return;
            };
            let Some(mode) = parameter.and_then(|p| p.get::<String>()) else {
                return;
            };
            action.set_state(&mode.to_variant());
            let _ = settings.set_string("album-sort", &mode);
            let imp = view.imp();
            imp.sort.replace(mode);
            // Emptied, the grid gets its albums in parts, as when first shown
            // (list_fill).
            if let Some(store) = imp.albums.get() {
                store.remove_all();
            }
            view.refresh_grid();

            // A new order starts from the top (once the grid has its albums:
            // it gets them when first shown).
            if imp.grid.model().is_some_and(|model| model.n_items() > 0) {
                imp.grid.scroll_to(0, gtk::ListScrollFlags::NONE, None);
            }
        });

        let group = gio::SimpleActionGroup::new();
        group.add_action(&action);
        self.insert_action_group("library", Some(&group));
    }
}

/// The other albums of the artist of `album`, newest first; none for a
/// compilation, whose "artist" is no artist.
fn more_by(albums: &[Arc<subsonic::Album>], album: &subsonic::Album) -> Vec<Arc<subsonic::Album>> {
    if album.artist_id.is_none() || album.artist.as_deref() == Some("Various Artists") {
        return Vec::new();
    }
    let mut others: Vec<_> = albums
        .iter()
        .filter(|other| other.artist_id == album.artist_id && other.id != album.id)
        .cloned()
        .collect();
    others.sort_by(|a, b| b.year.cmp(&a.year).then_with(|| a.name.cmp(&b.name)));
    others
}

/// Sorts albums in place: "name", "artist" (then by year), "year-desc",
/// "year-asc" (albums without a year go last) or "added" (newest first).
/// Each sort key is computed once per album, not on every comparison.
fn sort_albums(albums: &mut [Arc<subsonic::Album>], mode: &str) {
    use std::cmp::Reverse;

    let lower = |text: &str| text.to_lowercase();
    match mode {
        "artist" => albums.sort_by_cached_key(|a| {
            (
                lower(a.artist.as_deref().unwrap_or("")),
                a.year,
                lower(&a.name),
            )
        }),
        "year-desc" => albums.sort_by_cached_key(|a| (Reverse(a.year), lower(&a.name))),
        "year-asc" => albums.sort_by_cached_key(|a| (a.year.unwrap_or(i32::MAX), lower(&a.name))),
        // Dates compare as text (ISO 8601), so no key needs to be built.
        "added" => albums.sort_by(|a, b| b.created.cmp(&a.created)),
        _ => albums.sort_by_cached_key(|a| lower(&a.name)),
    }
}

impl MainView {
    /// Fetches every song in the background and stores it locally, so album
    /// pages open already filled. Runs after the albums; nothing waits for it.
    fn sync_songs(&self, by_hand: bool) {
        let Some(client) = self.imp().client.borrow().clone() else {
            return;
        };
        let server = client.server_key();
        let generation = self.imp().sync_generation.get();
        let last_scan = self.imp().scan_to_store.borrow().clone();
        let since = self.imp().stored_stars_since.get();
        let view = self.downgrade();
        glib::spawn_future_local(async move {
            // Whatever happens inside, the sync is over when this block ends.
            let done = async {
                let started = Instant::now();
                let fetched = runtime()
                    .spawn(async move { client.all_songs().await })
                    .await;
                let found = match fetched {
                    Ok(Ok(found)) => found,
                    Ok(Err(e)) => {
                        eprintln!("Could not sync songs: {e}");
                        crate::reconnect::answer_failed(&e);
                        return false;
                    }
                    Err(_) => return false,
                };
                // Superseded meanwhile: a newer sync may have saved fresher songs
                // already, so this response is dropped instead of written over them.
                if Self::in_sync(&view, generation).is_none() {
                    return false;
                }
                let count = found.len();
                let saved = runtime()
                    // The songs come last: with them stored, the sync is done.
                    .spawn_blocking(move || {
                        let genres: Vec<(String, String)> = found
                            .iter()
                            .flat_map(|found| {
                                let id = &found.song.id;
                                found.genres().map(|name| (id.clone(), name.to_owned()))
                            })
                            .collect();
                        let songs: Vec<_> = found.into_iter().map(|found| found.song).collect();
                        library::save_songs(&server, &songs)?;
                        library::save_genres(&server, &genres)?;
                        library::keep_stars(&server, since)?;
                        library::mark_synced(&server, last_scan.as_deref())
                    })
                    .await;
                match saved {
                    Ok(Ok(())) => {
                        eprintln!("Synced {count} songs in {:.2?}", started.elapsed());
                        // The "Continue" card may need songs that have only just arrived.
                        // Unless another account was connected meanwhile.
                        if let Some(view) = Self::in_sync(&view, generation) {
                            view.refresh_start();
                            view.refresh_genres();
                            // The server's stars are stored: the stars this
                            // session changed before the sync follow them.
                            view.read_favorites(Some(view.imp().stars_since.get()));
                            // After the songs, not alongside them: a busy server
                            // answers one big request at a time more reliably.
                            view.sync_artists();
                            view.check_similar();
                            if let Some(client) = view.client() {
                                crate::downloads::update(client);
                            }
                        }
                        true
                    }
                    Ok(Err(e)) => {
                        eprintln!("Could not save songs: {e}");
                        false
                    }
                    Err(_) => false,
                }
            }
            .await;
            // A newer sync ends on its own; this one must not end it early.
            if let Some(view) = Self::in_sync(&view, generation) {
                view.sync_ended(done, by_hand);
            }
        });
    }
}

/// The album of `song`, as far as the song tells.
pub(crate) fn album_of(song: &subsonic::Song) -> Option<subsonic::Album> {
    Some(subsonic::Album {
        id: song.album_id.clone()?,
        name: song.album.clone().unwrap_or_default(),
        artist: song.artist.clone(),
        cover_art: song.cover_art.clone(),
        ..Default::default()
    })
}

/// Goes back to the page of `nav` that `same` recognises, if one is open
/// (true then): opening it again does not stack another copy on top.
pub(crate) fn back_to<T: IsA<adw::NavigationPage> + IsA<glib::Object>>(
    nav: &adw::NavigationView,
    same: impl Fn(&T) -> bool,
) -> bool {
    let stack = nav.navigation_stack();
    for i in (0..stack.n_items()).rev() {
        if let Some(page) = stack.item(i).and_downcast::<T>()
            && same(&page)
        {
            nav.pop_to_page(&page);
            return true;
        }
    }
    false
}

/// When the server's last scan had ended at the last full sync, and what the
/// server says of its scans now: library::library_unchanged compares them.
async fn last_scans(client: &subsonic::Client) -> (Option<String>, Option<subsonic::ScanStatus>) {
    let (server, request) = (client.server_key(), client.clone());
    let status = match runtime()
        .spawn(async move { request.scan_status().await })
        .await
    {
        Ok(Ok(status)) => Some(status),
        Ok(Err(e)) => {
            eprintln!("Could not read the scan status: {e}");
            None
        }
        Err(_) => None,
    };
    let stored = runtime()
        .spawn_blocking(move || library::last_scan(&server))
        .await;
    (library::or_log(stored).flatten(), status)
}

/// Pops `nav` back to its first page, the main page of its section.
fn pop_to_root(nav: &adw::NavigationView) {
    if let Some(root) = nav
        .navigation_stack()
        .item(0)
        .and_downcast::<adw::NavigationPage>()
    {
        nav.pop_to_page(&root);
    }
}

/// Pops every navigation view under `widget` back to its first page.
fn pop_all_to_root(widget: &gtk::Widget) {
    if let Some(nav) = widget.downcast_ref::<adw::NavigationView>() {
        pop_to_root(nav);
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        pop_all_to_root(&widget);
        child = widget.next_sibling();
    }
}

/// `shown` (the sidebar's or the queue's split view) has shown or hidden its
/// panel; when it shows it over the content while `other` does too, `other`
/// hides and the focus goes into the panel shown (setup_overlays).
fn one_overlay(shown: &adw::OverlaySplitView, other: &adw::OverlaySplitView) {
    let both = shown.shows_sidebar() && other.shows_sidebar();
    if !(both && shown.is_collapsed() && other.is_collapsed()) {
        return;
    }
    other.set_show_sidebar(false);
    if let Some(panel) = shown.sidebar() {
        focus_into(panel);
    }
}

/// Moves the focus into `panel` once it is on screen, unless it is there
/// already (Ctrl+F puts it in the search field itself).
fn focus_into(panel: gtk::Widget) {
    fn focus(panel: &gtk::Widget) {
        let focused = panel.root().and_then(|root| root.focus());
        if !focused.is_some_and(|widget| widget.is_ancestor(panel)) {
            panel.child_focus(gtk::DirectionType::TabForward);
        }
    }
    if panel.is_mapped() {
        glib::idle_add_local_once(move || focus(&panel));
        return;
    }
    // A panel sliding in is mapped with the first frame of the slide.
    let handler = Rc::new(RefCell::new(None));
    let once = handler.clone();
    *handler.borrow_mut() = Some(panel.connect_map(move |panel| {
        if let Some(handler) = once.borrow_mut().take() {
            panel.disconnect(handler);
        }
        focus(panel);
    }));
}

impl MainView {
    /// Fetches the artists with their pictures; the grid is rebuilt from them.
    /// Until then (and offline) the albums in memory stand in.
    fn sync_artists(&self) {
        let Some(client) = self.imp().client.borrow().clone() else {
            return;
        };
        let generation = self.imp().sync_generation.get();
        let view = self.downgrade();
        glib::spawn_future_local(async move {
            // A server busy with other work may time out once: one more try
            // after a pause, before the list made from the albums stays.
            let mut artists = None;
            for attempt in 1..=2 {
                if attempt > 1 {
                    glib::timeout_future_seconds(5).await;
                    if Self::in_sync(&view, generation).is_none() {
                        return;
                    }
                }
                let client = client.clone();
                match runtime().spawn(async move { client.artists().await }).await {
                    Ok(Ok(list)) => {
                        artists = Some(list);
                        break;
                    }
                    Ok(Err(e)) => eprintln!("Could not fetch the artists (try {attempt}): {e}"),
                    Err(_) => return,
                }
            }
            let (Some(view), Some(artists)) = (Self::in_sync(&view, generation), artists) else {
                return;
            };
            view.imp().artists.replace(artists);
            view.refresh_artists();
            view.emit_by_name::<()>("library-changed", &[]);
        });
    }

    /// Scrolls the grid of a section with letters so that the card at
    /// `position` is in its first row, and with `focus` gives it the keyboard.
    fn scroll_to_card(grid: &gtk::GridView, position: u32, focus: bool) {
        // While the grid is still filling, all the cards first; the jump
        // needs their rows laid out, which the next frame does.
        if list_fill::finish(grid.upcast_ref()) {
            let frames = Cell::new(0);
            grid.add_tick_callback(move |grid, _| {
                frames.set(frames.get() + 1);
                if frames.get() < 2 {
                    return glib::ControlFlow::Continue;
                }
                Self::scroll_to_card(grid, position, focus);
                glib::ControlFlow::Break
            });
            return;
        }
        // scroll_to alone moves only as far as it must, which leaves a card
        // further down in the last row on screen. All rows are as tall, so the
        // place of its row is known from the size of any one card.
        let mut card = None;
        let mut cell = grid.first_child();
        while let Some(widget) = cell {
            // The whole cell, with the padding the theme gives it; one that is
            // not laid out has nothing but that.
            let laid_out = widget.width() > 0 && widget.height() > 0;
            card = widget.compute_bounds(grid).filter(|_| laid_out);
            if card.is_some() {
                break;
            }
            cell = widget.next_sibling();
        }
        if let (Some(card), Some(adjustment)) = (card, grid.vadjustment()) {
            let columns = (grid.width() as f32 / card.width()).round().max(1.0) as u32;
            let top = f64::from(position / columns) * f64::from(card.height());
            adjustment.set_value(top.min(adjustment.upper() - adjustment.page_size()));
        }
        grid.scroll_to(position, gtk::ListScrollFlags::FOCUS, None);
        if focus {
            grid.grab_focus();
        }
    }

    /// Fills `bar` with a button for each letter that the cards of `grid`,
    /// whose sort keys are `keys`, begin with: it scrolls the grid there. Gives
    /// each card the letter it is the first one under, if it is.
    pub(crate) fn show_letters(
        &self,
        bar: &adw::WrapBox,
        grid: &gtk::GridView,
        keys: impl Iterator<Item = String>,
    ) -> Vec<Option<String>> {
        while let Some(button) = bar.first_child() {
            bar.remove(&button);
        }
        let mut current: Option<String> = None;
        let mut listed = std::collections::HashSet::new();
        let mark = |(position, key): (usize, String)| {
            let letter = artist_letter(&key);
            if current.as_ref() == Some(&letter) {
                return None;
            }
            current = Some(letter.clone());
            // A letter can begin twice ("#": digits sort before the letters,
            // some symbols after them); its button goes to the first place.
            if listed.insert(letter.clone()) {
                let button = gtk::Button::builder()
                    .label(&letter)
                    .css_classes(["flat", "artists-letter"])
                    .build();
                // A key activates the button, which then clicks it; the mouse
                // only clicks, and leaves the keyboard where it is.
                let by_key = Rc::new(Cell::new(false));
                let key = by_key.clone();
                button.connect_activate(move |_| key.set(true));
                let grid = grid.downgrade();
                button.connect_clicked(move |_| {
                    if let Some(grid) = grid.upgrade() {
                        Self::scroll_to_card(&grid, position as u32, by_key.take());
                    }
                });
                bar.append(&button);
            }
            Some(letter)
        };
        keys.enumerate().map(mark).collect()
    }

    /// The Artists section: the artists by name, each a card in the grid
    /// (picture or initials, name, number of albums). From the server's list
    /// when it is there, else from the albums in memory.
    fn refresh_artists(&self) {
        let imp = self.imp();

        // (id, name, album count, picture)
        let mut artists: Vec<ShownArtist> = {
            let listed = imp.artists.borrow();
            if listed.is_empty() {
                // Grouped by artist id; albums without one are left out.
                let current = imp.current.borrow();
                let mut by_id: std::collections::HashMap<&str, (&str, u32)> =
                    std::collections::HashMap::new();
                for album in current.iter() {
                    let (Some(id), Some(name)) =
                        (album.artist_id.as_deref(), album.artist.as_deref())
                    else {
                        continue;
                    };
                    by_id.entry(id).or_insert((name, 0)).1 += 1;
                }
                by_id
                    .into_iter()
                    .map(|(id, (name, count))| (id.to_owned(), name.to_owned(), count, None))
                    .collect()
            } else {
                listed
                    .iter()
                    .map(|a| {
                        (
                            a.id.clone(),
                            a.name.clone(),
                            a.album_count.unwrap_or(0),
                            a.cover_art.clone(),
                        )
                    })
                    .collect()
            }
        };
        // Names that differ only in accents or case keep one order of their own.
        artists.sort_by_cached_key(|(_, name, _, _)| (library::fold(name), name.to_lowercase()));

        // The same artists as now: nothing to rebuild.
        if *imp.artists_shown.borrow() == artists {
            return;
        }
        imp.artists_shown.replace(artists.clone());

        let count = artists.len();
        let keys = artists.iter().map(|(_, name, _, _)| library::fold(name));
        let letters = self.show_letters(&imp.artists_letters, &imp.artists_grid, keys);
        let mut objects = Vec::with_capacity(count);
        for ((id, name, albums, picture), letter) in artists.into_iter().zip(letters) {
            let key = library::fold(&name);
            objects.push(glib::BoxedAnyObject::new(ArtistItem {
                id,
                name,
                key,
                albums,
                picture,
                letter,
            }));
        }
        if let Some(store) = imp.artist_items.get() {
            // One change notification for the whole list, not one per artist.
            store.splice(0, store.n_items(), &objects);
        }
        imp.artists_page.set_badge_number(count as u32);
        imp.artists_stack
            .set_visible_child_name(if count == 0 { "empty" } else { "list" });
    }

    /// The playlists as last fetched (for "Add to Playlist").
    pub(crate) fn playlists(&self) -> Vec<subsonic::Playlist> {
        self.imp().playlists.borrow().clone()
    }

    /// The playlist `id` was changed, but not on an open page of it: its card
    /// and its open pages follow.
    pub(crate) fn playlist_changed(&self, id: &str, client: &subsonic::Client) {
        self.sync_playlists();
        for page in self.open_pages() {
            if let Some(page) = page.downcast_ref::<crate::playlist_page::PlaylistPage>()
                && page.playlist_id() == id
            {
                page.reload(client.clone());
            }
        }
    }

    /// Fetches the playlists; the list is rebuilt from them.
    pub(crate) fn sync_playlists(&self) {
        let Some(client) = self.imp().client.borrow().clone() else {
            return;
        };
        let generation = self.imp().sync_generation.get();
        let client_now = client.clone();
        let view = self.downgrade();
        glib::spawn_future_local(async move {
            let result = runtime()
                .spawn(async move { client.playlists().await })
                .await;
            let Some(view) = Self::in_sync(&view, generation) else {
                return;
            };
            match result {
                Ok(Ok(playlists)) => {
                    view.imp().playlists.replace(playlists);
                    view.refresh_playlists();
                    // During a full sync the songs are still to come (sync_songs).
                    if view.is_syncing() {
                        return;
                    }
                    // Only a library that is up to date tells a song that left a
                    // playlist from one that left the server.
                    let (stored, status) = last_scans(&client_now).await;
                    if library::library_unchanged(stored.as_deref(), status.as_ref()) {
                        crate::downloads::update(client_now);
                    }
                }
                Ok(Err(e)) => {
                    eprintln!("Could not fetch the playlists: {e}");
                    crate::reconnect::answer_failed(&e);
                }
                Err(_) => {}
            }
        });
    }

    /// The Favorites page gets its header: the first thing in its list, so it
    /// scrolls away with the albums and the songs. In a narrow page the
    /// cover is above the text.
    fn setup_favorites(&self) {
        let imp = self.imp();
        let header = crate::favorites_header::FavoritesHeader::new();
        imp.favorites.set_header_top(&header);
        let list = imp.favorites.imp();
        crate::page_title::follow(
            &imp.favorites_bar,
            &list.scroller,
            &*list.header,
            &header.imp().name,
        );
        imp.favorites.show_counts();
        // Recently starred, title or artist: the songs are sorted again
        // right away (show_favorites).
        let sort = adw::ToggleGroup::builder()
            .valign(gtk::Align::Center)
            .build();
        for label in [
            gettext("Recently Starred"),
            gettext("Title"),
            gettext("Artist"),
        ] {
            sort.add(adw::Toggle::builder().label(label).build());
        }
        sort.set_active(0);
        sort.upcast_ref::<gtk::Widget>()
            .update_property(&[gtk::accessible::Property::Label(&gettext("Sort"))]);
        crate::preferences::take_up_and_down(&sort);
        let view = self.downgrade();
        sort.connect_active_notify(move |_| {
            if let Some(view) = view.upgrade() {
                view.show_favorites();
            }
        });
        imp.favorites.set_songs_end(&sort);
        let _ = imp.favorites_sort.set(sort);

        // A narrow page: the header stacks, less room around the list, the
        // sort switch under the heading, and no dates on the rows.
        // One breakpoint applies at a time: the one for large text does all
        // the other does.
        for (breakpoint, orientation) in [
            (&imp.favorites_narrow, gtk::Orientation::Horizontal),
            (&imp.favorites_upright, gtk::Orientation::Vertical),
        ] {
            breakpoint.connect_apply(glib::clone!(
                #[weak(rename_to = view)]
                self,
                move |_| view.set_favorites_narrow(true, orientation)
            ));
            breakpoint.connect_unapply(glib::clone!(
                #[weak(rename_to = view)]
                self,
                move |_| view.set_favorites_narrow(false, gtk::Orientation::Horizontal)
            ));
        }
        // The page takes the colour of the header's cover, fading
        // into its own background below the header.
        if imp.favorites_layer.get().is_none()
            && let Some(layer) = crate::tint_layer::TintLayer::under(&imp.favorites_toolbar.get())
        {
            let _ = imp.favorites_layer.set(layer);
        }
        let view = self.downgrade();
        header.connect_color(move |color| {
            if let Some(view) = view.upgrade()
                && let Some(layer) = view.imp().favorites_layer.get()
            {
                layer.set_page(color);
            }
        });
        let _ = imp.favorites_header.set(header);
    }

    fn set_favorites_narrow(&self, narrow: bool, sort: gtk::Orientation) {
        let imp = self.imp();
        if let Some(switch) = imp.favorites_sort.get() {
            switch.set_orientation(sort);
        }
        imp.favorites_is_narrow.set(narrow);
        if let Some(header) = imp.favorites_header.get() {
            header.set_stacked(narrow);
        }
        imp.favorites.set_narrow(narrow);
        self.set_favorite_dates();
    }

    /// The date each song was starred, next to its length: only while the
    /// songs are sorted by it, and only where there is room for it.
    fn set_favorite_dates(&self) {
        let imp = self.imp();
        let by_date = imp
            .favorites_sort
            .get()
            .is_none_or(|sort| sort.active() == 0);
        if by_date && !imp.favorites_is_narrow.get() {
            imp.favorites.set_note(Some(|song: &subsonic::Song| {
                song.starred
                    .as_deref()
                    .map(crate::dates::starred_ago)
                    .unwrap_or_default()
            }));
        } else {
            imp.favorites
                .set_note(None::<fn(&subsonic::Song) -> String>);
        }
    }

    /// Shows the favourites as last read, the songs in the order the switch
    /// asks for. The header gets the same order: Play Songs plays them as
    /// listed.
    fn show_favorites(&self) {
        let imp = self.imp();
        let (albums, mut songs, client) = imp.favorite_content.borrow().clone();
        match imp.favorites_sort.get().map_or(0, |sort| sort.active()) {
            // As read: most recently starred first.
            0 => {}
            1 => songs.sort_by_cached_key(|song| library::fold(&song.title)),
            _ => songs.sort_by_cached_key(|song| {
                (
                    library::fold(song.artist.as_deref().unwrap_or("")),
                    library::fold(&song.title),
                )
            }),
        }
        if let Some(header) = imp.favorites_header.get() {
            header.set_content(&albums, &songs, client.clone());
        }
        self.set_favorite_dates();
        imp.favorites.show(&albums, songs, client);
    }

    /// The playlist cards go into two columns where the section is wide
    /// enough for them, else into one: the grid is laid out again whenever
    /// that changes.
    fn setup_playlists(&self) {
        // The number of columns follows the width of the section itself (its
        // breakpoint), not the window or the queue next to it.
        let view = self.downgrade();
        self.imp().playlists_wide.connect_apply(move |_| {
            if let Some(view) = view.upgrade() {
                view.imp().playlists_two_columns.set(true);
                view.refresh_playlists();
            }
        });
        let view = self.downgrade();
        self.imp().playlists_wide.connect_unapply(move |_| {
            if let Some(view) = view.upgrade() {
                view.imp().playlists_two_columns.set(false);
                view.refresh_playlists();
            }
        });
    }

    /// The Playlists section: a wide card per playlist (cover, name, how many
    /// tracks and how long, the description) with a Play button; a click on
    /// the card opens the playlist page.
    fn refresh_playlists(&self) {
        let imp = self.imp();
        let mut playlists = imp.playlists.borrow().clone();
        if playlists.is_empty() && crate::reconnect::is_offline() {
            playlists = crate::downloads::playlists();
        }
        let client = imp.client.borrow().clone();
        let columns: usize = if imp.playlists_two_columns.get() {
            2
        } else {
            1
        };

        // The keyboard stays on its playlist (each card is named by the id),
        // or on the button in it.
        let cards = || {
            let first = imp.playlists_grid.first_child();
            std::iter::successors(first, |card| card.next_sibling())
        };
        let focus = self.root().and_then(|root| root.focus());
        let keyboard = focus.filter(|focus| focus.has_visible_focus());
        let keyboard = keyboard.and_then(|focus| {
            let on = |card: &gtk::Widget| *card == focus || focus.is_ancestor(card);
            let id = cards().find(|card| on(card))?.widget_name();
            Some((id, focus.has_css_class("playlist-play")))
        });
        while let Some(child) = imp.playlists_grid.first_child() {
            imp.playlists_grid.remove(&child);
        }
        for (index, playlist) in playlists.iter().enumerate() {
            let count = playlist.song_count.unwrap_or(0);
            let mut parts = vec![crate::format::tracks_text(count)];
            if let Some(seconds) = playlist.duration.filter(|d| *d > 0) {
                parts.push(crate::format::short_duration(seconds));
            }

            // The cover lies over a 96 px icon, which gives its place the
            // size, and is made as small as it is on screen (cover_image.rs).
            let cover = crate::cover_image::CoverImage::new();
            let cover_frame = gtk::Overlay::builder()
                .child(
                    &gtk::Image::builder()
                        .pixel_size(96)
                        .icon_name("audio-x-generic-symbolic")
                        .accessible_role(gtk::AccessibleRole::Presentation)
                        .build(),
                )
                .overflow(gtk::Overflow::Hidden)
                .css_classes(["playlist-cover"])
                .build();
            cover_frame.add_overlay(&cover);
            let cover_place = crate::cover_image::Square::new();
            cover_place.set_valign(gtk::Align::Start);
            cover_place.set_child(Some(&cover_frame));
            tiled_cover::load_playlist_for(
                &cover,
                client.clone(),
                playlist.cover_art.clone(),
                Vec::new(),
                tiled_cover::pixels(self, 96),
                |cover, texture| {
                    if texture.is_some() {
                        cover.set_texture(texture.as_ref());
                    }
                },
            );

            // A width limit, or the card would ask for the whole name in one
            // line and the grid would give every card that width. No
            // minimum in characters: it grows with the text size and made
            // the cards wider than a 360 px window with Large Text. A long
            // name takes two lines before it is cut with "…", so names
            // that begin alike can still be told apart.
            // The whole name on hover, given when asked for: tooltip-text
            // would be read out as the card's description, the name again.
            let name = gtk::Label::builder()
                .label(playlist.name.as_str())
                .has_tooltip(true)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .lines(2)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(28)
                .css_classes(["title-4"])
                .build();
            name.connect_query_tooltip(|name, _, _, _, tooltip| {
                tooltip.set_text(Some(&name.label()));
                true
            });
            let numbers = gtk::Label::builder()
                .label(parts.join(" · "))
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["dim-label"])
                .build();
            let text = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(4)
                .hexpand(true)
                .valign(gtk::Align::Center)
                .build();
            text.append(&name);
            text.append(&numbers);
            if let Some(comment) = playlist.comment.as_deref().filter(|c| !c.trim().is_empty()) {
                let comment = gtk::Label::builder()
                    .label(comment)
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(["caption", "dim-label"])
                    .build();
                text.append(&comment);
            }

            // Play: the whole playlist, without opening it.
            let play = gtk::Button::builder()
                .icon_name("media-playback-start-symbolic")
                .tooltip_text(gettext("Play"))
                .valign(gtk::Align::Center)
                .css_classes(["circular", "playlist-play"])
                .build();
            {
                let id = playlist.id.clone();
                let view = self.downgrade();
                play.connect_clicked(move |_| {
                    if let Some(view) = view.upgrade() {
                        view.play_playlist(&id);
                    }
                });
                let id = playlist.id.clone();
                let play = play.downgrade();
                let show = move || {
                    let Some(play) = play.upgrade() else {
                        return false;
                    };
                    let stored = crate::downloads::playlist(&id);
                    play.set_sensitive(
                        !crate::reconnect::is_offline()
                            || stored.is_some_and(|p| crate::downloads::any_playable(&p.entry)),
                    );
                    true
                };
                show();
                crate::downloads::watch(show);
            }

            let row = gtk::Box::builder().spacing(16).build();
            row.append(&cover_place);
            row.append(&text);
            row.append(&play);
            // The text expands inside the card, but the card itself must not:
            // hexpand-set stops it from inheriting the expansion, or the flow
            // box measures the cards too wide and fits only one per row.
            let card = gtk::Button::builder()
                .child(&row)
                .hexpand(true)
                .css_classes(["card", "playlist-card"])
                .build();
            // Read as "Calm Indie, 21 songs, 1 h 18 min", the description
            // after it; not with the Play button inside, which has its own.
            let mut spoken = vec![playlist.name.as_str()];
            spoken.extend(parts.iter().map(String::as_str));
            card.update_property(&[gtk::accessible::Property::Label(&crate::a11y::join(spoken))]);
            if let Some(comment) = playlist.comment.as_deref().filter(|c| !c.trim().is_empty()) {
                card.update_property(&[gtk::accessible::Property::Description(comment)]);
            }
            {
                let id = playlist.id.clone();
                let name = playlist.name.clone();
                let view = self.downgrade();
                card.connect_clicked(move |button| {
                    if let Some(view) = view.upgrade() {
                        view.open_playlist_from(button, &id, &name);
                    }
                });
            }
            card.set_widget_name(&playlist.id);
            imp.playlists_grid.attach(
                &card,
                (index % columns) as i32,
                (index / columns) as i32,
                1,
                1,
            );
        }
        if let Some((id, on_play)) = keyboard
            && let Some(card) = cards().find(|card| card.widget_name() == id)
        {
            let play = card.first_child().and_then(|row| row.last_child());
            play.filter(|_| on_play).unwrap_or(card).grab_focus();
        }
        imp.playlists_page.set_badge_number(playlists.len() as u32);
        imp.playlists_stack
            .set_visible_child_name(if playlists.is_empty() {
                "empty"
            } else {
                "list"
            });
    }

    /// Plays a playlist from its first song, fetched from the server; offline
    /// as downloaded.
    fn play_playlist(&self, id: &str) {
        let client = self.imp().client.borrow().clone();
        let stored = crate::downloads::playlist(id).filter(|_| crate::reconnect::is_offline());
        if let Some(playlist) = stored {
            let of = crate::player::QueueOf::Songs;
            crate::player::play_list(client, playlist.entry.into(), false, of);
            return;
        }
        let Some(client) = client else {
            return;
        };
        let id = id.to_owned();
        let command = crate::player::get().start_request();
        let view = self.downgrade();
        glib::spawn_future_local(async move {
            let request = client.clone();
            let fetched = runtime()
                .spawn(async move { request.playlist(&id).await })
                .await;
            let playlist = match fetched {
                Ok(Ok(playlist)) => playlist,
                failed => {
                    let message = match failed {
                        Ok(Err(e)) => {
                            eprintln!("Could not fetch the playlist: {e}");
                            crate::reconnect::answer_failed(&e);
                            crate::error_note(&e)
                        }
                        _ => gettext("Something went wrong"),
                    };
                    if let Some(view) = view.upgrade() {
                        crate::toast(&view, &message);
                    }
                    return;
                }
            };
            // Something else was started meanwhile: this answer is stale.
            if !crate::player::get().is_current(command) {
                return;
            }
            if playlist.entry.is_empty() {
                if let Some(view) = view.upgrade() {
                    crate::toast(&view, &gettext("This playlist is empty"));
                }
                return;
            }
            crate::player::get().play(
                client,
                playlist.entry.into(),
                0,
                crate::player::QueueOf::Songs,
            );
        });
    }

    /// Opens a playlist page in the section `from` belongs to, as
    /// open_artist_from does for artists.
    fn open_playlist_from(&self, from: &impl IsA<gtk::Widget>, id: &str, name: &str) {
        let imp = self.imp();
        let client = imp.client.borrow().clone();
        let nav = from
            .ancestor(adw::NavigationView::static_type())
            .and_downcast::<adw::NavigationView>()
            .unwrap_or_else(|| imp.library_nav.get());

        if !back_to::<crate::playlist_page::PlaylistPage>(&nav, |page| page.playlist_id() == id) {
            nav.push(&crate::playlist_page::PlaylistPage::new(id, name, client));
        }
    }

    /// The Downloads section is there while anything is downloaded, and until
    /// the user leaves it.
    fn setup_downloads(&self) {
        let view = self.downgrade();
        let show = move || {
            let Some(view) = view.upgrade() else {
                return false;
            };
            let imp = view.imp();
            let shown = imp.views.visible_child_name().as_deref() == Some("downloads");
            imp.downloads_page
                .set_visible(shown || !crate::downloads::entries().is_empty());
            true
        };
        crate::downloads::watch(show.clone());
        // The server has not told its playlists: those downloaded are listed.
        let view = self.downgrade();
        crate::downloads::watch(move || {
            let Some(view) = view.upgrade() else {
                return false;
            };
            if view.imp().playlists.borrow().is_empty() && crate::reconnect::is_offline() {
                view.refresh_playlists();
            }
            true
        });
        self.imp().views.connect_visible_child_notify(move |_| {
            show();
        });
    }

    /// The button on the Start page that plays random songs of the library.
    fn setup_random(&self) {
        let view = self.downgrade();
        self.imp().random_button.connect_clicked(move |button| {
            let Some(view) = view.upgrade() else {
                return;
            };
            let here = crate::reconnect::is_offline()
                .then(|| crate::random_songs::pick(crate::downloads::songs_here()));
            let server = view.server_key();
            let weak = view.downgrade();
            crate::random_songs::play(
                button,
                view.client(),
                move || match here {
                    Some(songs) => Ok(songs),
                    None => library::random_songs(&server, crate::random_songs::COUNT),
                },
                gettext("Could not play random songs"),
                move || weak.upgrade().is_some_and(|view| view.has_random()),
            );
        });
        let view = self.downgrade();
        crate::downloads::watch(move || {
            let Some(view) = view.upgrade() else {
                return false;
            };
            view.show_random_usable();
            true
        });
    }

    /// Whether there is a song to pick: offline only what is downloaded plays.
    fn has_random(&self) -> bool {
        if crate::reconnect::is_offline() {
            return !crate::downloads::songs_here().is_empty();
        }
        self.imp().any_songs.get()
    }

    pub(crate) fn show_random_usable(&self) {
        let button = &self.imp().random_button;
        let has = self.has_random();
        if !has {
            crate::a11y::pass_focus_on(&button.get());
        }
        button.set_sensitive(has);
    }

    /// Opens a download, from its row in the Downloads section.
    pub(crate) fn open_download(&self, from: &impl IsA<gtk::Widget>, download: &Entry) {
        match download.key.kind {
            Kind::Album => {
                let current = self.imp().current.borrow();
                let known = current.iter().find(|album| album.id == download.key.id);
                // Gone from the server: as it was downloaded.
                let album = known.map_or_else(
                    || subsonic::Album {
                        id: download.key.id.clone(),
                        name: download.name.clone(),
                        artist: download.artist.clone(),
                        cover_art: download.cover_art.clone(),
                        ..Default::default()
                    },
                    |album| (**album).clone(),
                );
                drop(current);
                self.open_album_from(from, album);
            }
            Kind::Playlist => self.open_playlist_from(from, &download.key.id, &download.name),
            Kind::Favorites => self.imp().views.set_visible_child_name("favorites"),
            Kind::Songs => self
                .section_of(from)
                .push(&crate::downloads_page::songs_page()),
        }
    }

    /// Refreshes the Start page from the albums in memory.
    fn refresh_start(&self) {
        let imp = self.imp();
        imp.start_page.update(
            &imp.current.borrow(),
            &imp.server.borrow(),
            imp.client.borrow().clone(),
        );
        self.refresh_start_state();
    }

    /// Start without an album: syncing, no connection, or no music on the server.
    fn refresh_start_state(&self) {
        let imp = self.imp();
        let connection = imp.connection.borrow();
        let offline = matches!(*connection, Connection::Offline(_));
        let synced = matches!(*connection, Connection::Connected { .. }) && imp.sync_done.get();
        imp.start_page.show_state(
            imp.current.borrow().is_empty(),
            imp.syncing.get(),
            offline,
            synced,
        );
    }

    /// The search field in the sidebar: results update while typing; going
    /// back from the results page (or emptying the field) closes them.
    fn setup_search(&self) {
        let imp = self.imp();
        let view = self.downgrade();
        imp.search_entry.connect_search_changed(move |entry| {
            if let Some(view) = view.upgrade() {
                view.run_search(&entry.text());
            }
        });

        // Typing anywhere in the main view starts a search: keys that nothing
        // else wants go to the field, which then takes the focus (and slides
        // the sidebar in on narrow windows), so the rest is typed into it.
        // Shortcuts are not text, and a field with the focus keeps its keys.
        imp.search_entry.set_key_capture_widget(Some(self));
        let view = self.downgrade();
        imp.search_entry.connect_search_started(move |_| {
            if let Some(view) = view.upgrade() {
                view.focus_search();
            }
        });

        let entry = imp.search_entry.downgrade();
        imp.library_nav.connect_popped(move |_, page| {
            if page.is::<crate::search_page::SearchPage>()
                && let Some(entry) = entry.upgrade()
            {
                entry.set_text("");
            }
        });
    }

    fn run_search(&self, text: &str) {
        let imp = self.imp();
        let page = imp
            .search_page
            .get_or_init(crate::search_page::SearchPage::new)
            .clone();
        let nav = imp.library_nav.get();
        let page_widget = page.upcast_ref::<adw::NavigationPage>();

        // An empty field closes the results (if they are on top).
        if text.trim().is_empty() {
            if nav.visible_page().as_ref() == Some(page_widget) {
                nav.pop();
            }
            return;
        }

        // The results go on top of the library, once; typing more updates them.
        imp.views.set_visible_child_name("library");
        let stack = nav.navigation_stack();
        let on_stack = (0..stack.n_items()).any(|i| {
            stack
                .item(i)
                .and_downcast::<crate::search_page::SearchPage>()
                .is_some()
        });
        if !on_stack {
            // Straight in, without the slide: the results show as soon as
            // they are there (the slide added about a quarter of a second).
            let animate = nav.is_animate_transitions();
            nav.set_animate_transitions(false);
            nav.push(&page);
            nav.set_animate_transitions(animate);
        } else if nav.visible_page().as_ref() != Some(page_widget) {
            nav.pop_to_page(&page);
        }
        self.search_library(text);
    }

    /// The results of `text` on the search page. The library is searched in
    /// the local database: no connection is needed, only the account whose
    /// library is on screen. The client, once there, lets a song play and a
    /// missing cover come.
    fn search_library(&self, text: &str) {
        let imp = self.imp();
        let Some(page) = imp.search_page.get().cloned() else {
            return;
        };
        let server = imp.server.borrow().clone();
        if server.is_empty() {
            return;
        }
        let client = imp.client.borrow().clone();
        let generation = imp.search_generation.get() + 1;
        imp.search_generation.set(generation);
        let query = text.to_owned();
        let wanted = query.clone();
        let account = server.clone();
        let view = self.downgrade();
        glib::spawn_future_local(async move {
            let result = runtime()
                .spawn_blocking(move || library::search(&server, &wanted, 30))
                .await;
            let Some(view) = view.upgrade() else {
                return;
            };
            // A newer search has started meanwhile, or another account is on
            // screen: these results are not wanted.
            let imp = view.imp();
            if imp.search_generation.get() != generation || *imp.server.borrow() != account {
                return;
            }
            let Some(results) = library::or_log(result) else {
                return;
            };
            let albums: Vec<Arc<subsonic::Album>> = {
                let current = view.imp().current.borrow();
                results
                    .album_ids
                    .iter()
                    .filter_map(|id| current.iter().find(|a| a.id == *id).cloned())
                    .collect()
            };
            page.show(&view.artists_named(&query), &albums, results.songs, client);
        });
    }

    /// The artists of the Artists section that a search for `query` shows.
    fn artists_named(&self, query: &str) -> Vec<glib::BoxedAnyObject> {
        let Some(artists) = self.imp().artist_items.get() else {
            return Vec::new();
        };
        let keys = artists
            .iter::<glib::BoxedAnyObject>()
            .flatten()
            .map(|artist| artist.borrow::<ArtistItem>().key.clone());
        artists_found(keys, query)
            .into_iter()
            .filter_map(|position| artists.item(position).and_downcast())
            .collect()
    }

    /// GNOME Shell's search goes on here: the same text in the search field.
    pub(crate) fn search_for(&self, text: &str) {
        self.leave_large_player();
        self.imp().search_entry.set_text(text);
        self.run_search(text);
    }

    /// Opens what was chosen in GNOME Shell's search (search_provider::Item).
    /// A song opens its album and plays it from there, once there is a
    /// connection or if it is downloaded.
    pub(crate) fn open_result(&self, result: &str) {
        let server = self.imp().server.borrow().clone();
        let account = server.clone();
        let result = result.to_owned();
        let view = self.downgrade();
        glib::spawn_future_local(async move {
            let read = runtime()
                .spawn_blocking(move || find_result(&server, &result))
                .await;
            crate::downloads::settled().await;
            let (Some(view), Some(found)) = (view.upgrade(), library::or_log(read).flatten())
            else {
                return;
            };
            if *view.imp().server.borrow() != account {
                return;
            }
            let client = view.imp().client.borrow().clone();
            match found {
                Found::Artist(id, name) => view.open_artist_from(&view, &id, &name, client),
                Found::Album(album) => view.open_album_from(&view, album),
                Found::Song(song) => {
                    view.open_album_from(&view, song.album.clone());
                    if client.is_some() || view.is_offline() || song.is_downloaded() {
                        song.play(client);
                    } else {
                        view.imp().to_play.replace(Some(song));
                    }
                }
            }
        });
    }

    /// Ctrl+F: to the search field, sliding the sidebar in on narrow windows.
    pub(crate) fn focus_search(&self) {
        self.leave_large_player();
        let imp = self.imp();
        if imp.split.is_collapsed() {
            imp.split.set_show_sidebar(true);
        }
        imp.search_entry.grab_focus();
    }

    /// Which session this is: bumped by a sync and by logging out, so a
    /// connection attempt started earlier can tell that its answer is stale.
    pub(crate) fn session(&self) -> u64 {
        self.imp().sync_generation.get()
    }

    /// Logging out: the pages opened for this account go, together with the
    /// client they would play and star with, and running syncs drop their
    /// results instead of showing or saving them.
    pub(crate) fn log_out(&self) {
        let imp = self.imp();
        self.cancel_retry();
        imp.retry_attempt.set(0);
        imp.user_retrying.set(false);
        imp.sync_generation.set(imp.sync_generation.get() + 1);
        imp.client.replace(None);
        imp.to_play.replace(None);
        crate::downloads::close();
        self.set_connection(Connection::None);
        imp.server.replace(String::new());
        imp.synced.set(false);
        imp.sync_done.set(false);
        // The stars changed in this session belonged to that account.
        crate::favorites::forget();
        imp.artists.replace(Vec::new());
        imp.playlists.replace(Vec::new());
        self.refresh_playlists();
        self.set_syncing(false);
        // The old account's library leaves the screen; the next login shows
        // its own (load_cached, then the sync). The database keeps both.
        imp.current.replace(Vec::new());
        imp.albums_page.set_badge_number(0);
        self.refresh_grid();
        self.refresh_artists();
        self.refresh_genres();
        self.refresh_start();
        imp.favorite_content.replace(Default::default());
        if let Some(header) = imp.favorites_header.get() {
            header.set_content(&[], &[], None);
        }
        imp.favorites.show(&[], Vec::new(), None);
        // Every section (Start, Albums, Favorites...) has a navigation view of
        // its own, so all of them go back to their first page.
        pop_all_to_root(self.upcast_ref());
    }

    /// The library is as at the last full sync: only what changes without a
    /// scan comes - the stars (into the database, then all that shows them),
    /// the playlists and the artists (kept in memory only).
    fn sync_light(&self, client: subsonic::Client, generation: u64) {
        eprintln!(
            "Library not scanned since the last full sync: stars, playlists and artists only"
        );
        let server = client.server_key();
        let since = self.imp().stored_stars_since.get();
        let view = self.downgrade();
        glib::spawn_future_local(async move {
            let started = Instant::now();
            let fetched = runtime().spawn(async move { client.starred().await }).await;
            let saved = match fetched {
                Ok(Ok(starred)) => {
                    let account = server.clone();
                    runtime()
                        .spawn_blocking(move || {
                            library::set_stars(&account, &starred)?;
                            library::keep_stars(&account, since)?;
                            library::mark_checked(&account)?;
                            library::load_albums(&account)
                        })
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|saved| saved.map_err(|e| e.to_string()))
                }
                Ok(Err(e)) => Err(e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            let Some(view) = Self::in_sync(&view, generation) else {
                return;
            };
            let done = saved.is_ok();
            match saved {
                Ok(albums) => {
                    eprintln!("Synced the stars in {:.2?}", started.elapsed());
                    // The albums as stored now, with their stars: what was read
                    // from the database at startup must not replace them.
                    view.imp().synced.set(true);
                    view.show_albums(albums.into_iter().map(Arc::new).collect());
                    view.read_favorites(Some(view.imp().stars_since.get()));
                }
                Err(e) => eprintln!("Could not sync the stars: {e}"),
            }
            view.sync_playlists();
            view.sync_artists();
            view.check_similar();
            view.sync_ended(done, false);
        });
    }

    /// The sync is over: `done`, or it failed after the server's list of
    /// albums had come (without that the banner says what is wrong). One
    /// asked for (`by_hand`) says so, in Preferences if it was asked for
    /// there; the note of the one before makes room.
    fn sync_ended(&self, done: bool, by_hand: bool) {
        let imp = self.imp();
        imp.sync_done.set(done);
        self.set_syncing(false);
        if done || !by_hand {
            return;
        }
        if let Some(note) = imp.sync_note.upgrade() {
            note.dismiss();
        }
        let text = gettext("Could not update the library");
        let window = self.root().and_downcast::<adw::ApplicationWindow>();
        let dialog = window.and_then(|window| window.visible_dialog());
        let preferences = dialog.and_downcast::<crate::preferences::Preferences>();
        let note = if let Some(preferences) = preferences {
            let note = crate::text_toast(&preferences, &text, None);
            preferences.add_toast(note.clone());
            note
        } else if let Some(notes) = crate::toasts_of(self) {
            let note = crate::text_toast(&notes, &text, None);
            notes.add_toast(note.clone());
            note
        } else {
            return;
        };
        imp.sync_note.set(Some(&note));
    }

    /// After a sync: whether the server gives similar songs (similar.rs),
    /// asked with the song that played last, if the library has it, and
    /// songs of the library at random.
    fn check_similar(&self) {
        let Some(client) = self.imp().client.borrow().clone() else {
            return;
        };
        let server = client.server_key();
        let last = crate::resume::history()
            .into_iter()
            .next()
            .map(|played| played.song_id);
        glib::spawn_future_local(async move {
            let seeds = runtime()
                .spawn_blocking(move || library::probe_songs(&server, last.as_deref(), 3))
                .await;
            crate::similar::check(client, library::or_log(seeds).unwrap_or_default());
        });
    }

    /// Syncs albums and then songs now (Preferences), as after connecting.
    /// While a sync runs, another click does nothing: the same account would
    /// only be fetched twice, and the first result thrown away.
    pub(crate) fn sync_now(&self) {
        if self.imp().syncing.get() {
            return;
        }
        // Taken out first: in `if let`, the borrow would last for the whole block,
        // while sync stores the client (borrow_mut).
        let client = self.imp().client.borrow().clone();
        match client {
            // Offline: connecting comes first (then the usual sync), also
            // while an attempt is on its way: a sync would make it stale.
            _ if self.is_offline() || self.imp().attempting.get() => self.retry_now(false),
            Some(client) => self.sync(client, true),
            None => {}
        }
    }

    /// The Favorites page: starred albums and songs from the local database,
    /// read in the background; refreshed with the library. Like a search, it
    /// needs no connection (run_search).
    pub(crate) fn refresh_favorites(&self) {
        self.read_favorites(None);
    }

    /// refresh_favorites; after a sync that started at `settle`
    /// (favorites::changes), the stars known in this session settle on the
    /// stored ones too.
    fn read_favorites(&self, settle: Option<u64>) {
        let imp = self.imp();
        let server = imp.server.borrow().clone();
        if server.is_empty() {
            return;
        }
        let client = imp.client.borrow().clone();
        let account = server.clone();
        let view = self.downgrade();
        glib::spawn_future_local(async move {
            let result = runtime()
                .spawn_blocking(move || library::load_starred(&server))
                .await;
            let (Some(view), Some(found)) = (view.upgrade(), library::or_log(result)) else {
                return;
            };
            // Another account is on screen now (logged out meanwhile).
            if *view.imp().server.borrow() != account {
                return;
            }
            if let Some(since) = settle {
                let albums = found.album_ids.iter().cloned().collect();
                let songs = found.songs.iter().map(|song| song.id.clone()).collect();
                crate::favorites::settle(since, &albums, &songs);
            }
            let albums: Vec<Arc<subsonic::Album>> = {
                let current = view.imp().current.borrow();
                found
                    .album_ids
                    .iter()
                    .filter_map(|id| current.iter().find(|a| a.id == *id).cloned())
                    .collect()
            };
            view.imp()
                .favorite_content
                .replace((albums, found.songs, client));
            view.show_favorites();
        });
    }

    /// The icon of the sync button turns while a sync runs (style.css:
    /// .syncing).
    fn set_syncing(&self, syncing: bool) {
        let imp = self.imp();
        imp.syncing.set(syncing);
        if syncing {
            imp.sync_button.add_css_class("syncing");
        } else {
            imp.sync_button.remove_css_class("syncing");
        }
        // It stays sensitive: insensitive, it would be dimmed; sync_now ignores
        // a second click anyway.
        self.refresh_start_state();
        self.emit_by_name::<()>("library-changed", &[]);
    }

    /// True while albums and then songs are being synced.
    pub(crate) fn is_syncing(&self) -> bool {
        self.imp().syncing.get()
    }

    /// The account ("user@url") whose library is on screen, or empty.
    pub(crate) fn server_key(&self) -> String {
        self.imp().server.borrow().clone()
    }

    /// How many artists the server listed; 0 until they are fetched.
    pub(crate) fn artist_count(&self) -> usize {
        self.imp().artists.borrow().len()
    }

    /// Runs `f` when a sync starts or ends and when the artists arrive,
    /// until the handler is disconnected.
    pub(crate) fn connect_library_changed<F: Fn(&Self) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_local("library-changed", false, move |values| {
            if let Ok(view) = values[0].get::<Self>() {
                f(&view);
            }
            None
        })
    }

    /// Shows or hides the queue panel on the right.
    pub(crate) fn toggle_queue(&self) {
        let split = &self.imp().queue_split;
        // First, so that the focus goes into a queue over the content.
        split.set_collapsed(self.is_narrow());
        split.set_show_sidebar(!split.shows_sidebar());
    }

    /// Opens the queue from the large player. Once this view is laid out: the
    /// window may have got narrower meanwhile, which hides the queue
    /// (setup_queue).
    pub(crate) fn show_queue(&self) {
        self.leave_large_player();
        let frames = Cell::new(0);
        self.add_tick_callback(move |view, _| {
            if frames.replace(frames.get() + 1) == 0 {
                return glib::ControlFlow::Continue;
            }
            if !view.imp().queue_split.shows_sidebar() {
                view.toggle_queue();
            }
            glib::ControlFlow::Break
        });
    }

    /// Whether the queue has no room beside the content (main_view.blp).
    fn is_narrow(&self) -> bool {
        self.imp().window_bin.current_breakpoint().is_some()
    }

    /// The sidebar: choosing the section already shown goes back to its main
    /// page (an album opened from Start leaves, and the main page keeps its
    /// scroll, as with Back). Another section shows as it was left. On a
    /// narrow window any choice folds the sidebar away, uncovering the page.
    fn setup_sections(&self) {
        let imp = self.imp();
        // Choosing another item switches the stack in the same click or key
        // press that then activates it; the mark lasts until the loop is idle.
        let switched = Rc::new(Cell::new(false));
        {
            let switched = switched.clone();
            imp.views.connect_visible_child_notify(move |_| {
                switched.set(true);
                let switched = switched.clone();
                glib::idle_add_local_once(move || switched.set(false));
            });
        }
        let view = self.downgrade();
        imp.sections.connect_activated(move |_| {
            let Some(view) = view.upgrade() else {
                return;
            };
            let imp = view.imp();
            if imp.split.is_collapsed() {
                imp.split.set_show_sidebar(false);
            }
            if switched.get() {
                return;
            }
            if let Some(nav) = imp
                .views
                .visible_child()
                .and_downcast::<adw::NavigationView>()
            {
                pop_to_root(&nav);
            }
        });
    }

    /// One overlay at a time. In a narrow window the sidebar and the queue
    /// both slide in over the content, the sidebar above the queue: the queue
    /// opened from the sidebar's player card would open under it, and Ctrl+F
    /// would put the sidebar over an open queue. So showing one hides the
    /// other, and the focus goes into the one shown (keyboard and screen
    /// readers). With the sidebar beside the content nothing changes.
    fn setup_overlays(&self) {
        let imp = self.imp();
        let split = imp.split.get();
        let queue_split = imp.queue_split.get();
        let other = queue_split.downgrade();
        split.connect_show_sidebar_notify(move |split| {
            if let Some(queue_split) = other.upgrade() {
                one_overlay(split, &queue_split);
            }
        });
        let other = split.downgrade();
        queue_split.connect_show_sidebar_notify(move |queue_split| {
            if let Some(split) = other.upgrade() {
                one_overlay(queue_split, &split);
            }
        });
    }

    /// Whether the now-playing card, or the large player, is on screen.
    pub(crate) fn shows_player(&self) -> bool {
        let imp = self.imp();
        let large = imp.large_player.get().is_some_and(|page| page.is_mapped());
        large
            || imp
                .player_slot
                .child()
                .and_downcast::<crate::now_playing::NowPlaying>()
                .is_some_and(|player| player.imp().card.is_mapped())
    }

    /// The queue panel is pinned (main_view.blp), so it stays as it was left.
    /// On a narrow window it hides, as it would cover the page; widening
    /// brings it back if it was open before, or was opened meanwhile.
    /// Over the content the queue has a button of its own that hides it;
    /// Escape, a click on the uncovered content and a swipe do too (Adwaita).
    fn setup_queue(&self) {
        let split = self.imp().queue_split.get();
        if let Some(queue) = split
            .sidebar()
            .and_downcast::<crate::queue_page::QueuePage>()
        {
            let hide = queue.imp().hide_button.get();
            split
                .bind_property("collapsed", &hide, "visible")
                .sync_create()
                .build();
            let split = split.downgrade();
            hide.connect_clicked(move |_| {
                if let Some(split) = split.upgrade() {
                    split.set_show_sidebar(false);
                }
            });
        }
        // Opened by a swipe, which only a touchscreen has.
        let view = self.downgrade();
        split.connect_show_sidebar_notify(move |split| {
            if let Some(view) = view.upgrade()
                && split.shows_sidebar()
            {
                split.set_collapsed(view.is_narrow());
                if let Some(queue) = split.sidebar() {
                    queue.set_visible(true);
                }
            }
        });
        // The content beside the queue is laid out once per slide, at the
        // width the slide will leave it (steady_bin.rs).
        if let Some(content) = split.content() {
            let bin = crate::steady_bin::SteadyBin::default();
            split.set_content(None::<&gtk::Widget>);
            bin.set_child(&content);
            split.set_content(Some(&bin));
            split.connect_show_sidebar_notify(move |split| {
                // Over the content (narrow windows) it keeps its width anyway.
                if split.is_collapsed() {
                    return;
                }
                let total = split.width();
                let opening = split.shows_sidebar();
                let target = if opening {
                    let unit = split.sidebar_width_unit();
                    let settings = split.settings();
                    let own_minimum = split
                        .sidebar()
                        .map_or(0, |queue| queue.measure(gtk::Orientation::Horizontal, -1).0);
                    total
                        - crate::steady_bin::queue_width(
                            total,
                            split.sidebar_width_fraction(),
                            unit.to_px(split.min_sidebar_width(), Some(&settings)),
                            unit.to_px(split.max_sidebar_width(), Some(&settings)),
                            own_minimum,
                        )
                } else {
                    total
                };
                // The queue's edge draws no line while it slides into the room
                // already made for it (style.css). The class goes on the
                // split view's pane around the queue, not on the split view:
                // there it would restyle the whole content (40 ms a frame).
                let pane = split.sidebar().and_then(|queue| queue.parent());
                if let Some(pane) = pane.as_ref().filter(|_| opening) {
                    pane.add_css_class("queue-opening");
                }
                let pane = pane.map(|pane| pane.downgrade());
                bin.hold(target, opening, move || {
                    if let Some(pane) = pane.and_then(|pane| pane.upgrade()) {
                        pane.remove_css_class("queue-opening");
                    }
                });
            });
        }
        // Collapsing the split view gives the whole content a new style, one
        // frame of 70 ms and more: a closed queue waits with it until it opens,
        // unless the sidebar collapses, which costs the same anyway.
        let was_open = Cell::new(false);
        let was_narrow = Cell::new(false);
        let view = self.downgrade();
        let window_bin = &self.imp().window_bin;
        window_bin.connect_current_breakpoint_notify(move |_| {
            let Some(view) = view.upgrade() else {
                return;
            };
            let split = &view.imp().queue_split;
            let narrow = view.is_narrow();
            let open = split.shows_sidebar();
            split.set_collapsed(narrow && (open || view.imp().split.is_collapsed()));
            // Not collapsed, a closed queue is still laid out in the room
            // beside the content, here less than it needs.
            if let Some(queue) = split.sidebar() {
                queue.set_visible(!narrow || split.is_collapsed());
            }
            if narrow == was_narrow.replace(narrow) {
                return;
            }
            if narrow {
                was_open.set(open);
                split.set_show_sidebar(false);
            } else {
                split.set_show_sidebar(was_open.get() || open);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn album(
        name: &str,
        artist: &str,
        year: Option<i32>,
        created: Option<&str>,
    ) -> Arc<subsonic::Album> {
        Arc::new(subsonic::Album {
            id: name.into(),
            name: name.into(),
            artist: Some(artist.into()),
            year,
            song_count: None,
            created: created.map(Into::into),
            artist_id: None,
            starred: None,
            cover_art: None,
            genre: None,
            record_label: None,
        })
    }

    fn sorted(mode: &str) -> Vec<String> {
        let mut albums = vec![
            album("beta", "Zed", Some(2001), Some("2026-02-01T00:00:00Z")),
            album("Alpha", "abba", None, Some("2026-03-01T00:00:00Z")),
            album("gamma", "Abba", Some(1999), None),
            album("Delta", "Zed", Some(1999), Some("2026-01-01T00:00:00Z")),
        ];
        sort_albums(&mut albums, mode);
        albums.iter().map(|a| a.name.clone()).collect()
    }

    #[test]
    fn albums_sort_by_name_artist_year_or_date_added() {
        assert_eq!(sorted("name"), ["Alpha", "beta", "Delta", "gamma"]);
        // By artist (case ignored), then year, then name.
        assert_eq!(sorted("artist"), ["Alpha", "gamma", "Delta", "beta"]);
        // Newest first, the albums without a year last; oldest first, the same.
        assert_eq!(sorted("year-desc"), ["beta", "Delta", "gamma", "Alpha"]);
        assert_eq!(sorted("year-asc"), ["Delta", "gamma", "beta", "Alpha"]);
        // Added last first; without a date, at the end.
        assert_eq!(sorted("added"), ["Alpha", "beta", "Delta", "gamma"]);
    }

    #[test]
    fn more_by_the_artist_is_newest_first_without_the_album_and_not_for_compilations() {
        let by = |artist: &str, name: &str, year| {
            let mut album = (*album(name, artist, Some(year), None)).clone();
            album.artist_id = Some(format!("id of {artist}"));
            Arc::new(album)
        };
        let albums = [
            by("Zed", "First", 1999),
            by("Zed", "Third", 2005),
            by("Zed", "Second", 2001),
            by("Alone", "Only", 2003),
            by("Various Artists", "Hits", 2003),
            by("Various Artists", "More Hits", 2004),
            album("Unknown", "Nobody", None, None),
            album("Also Unknown", "Nobody", None, None),
        ];
        let names = |position: usize| -> Vec<String> {
            let others = more_by(&albums, &albums[position]);
            others.iter().map(|other| other.name.clone()).collect()
        };
        assert_eq!(names(2), ["Third", "First"]);
        for none in [3, 4, 6] {
            assert!(names(none).is_empty(), "{none}");
        }
    }

    #[test]
    fn a_search_finds_artists_by_the_start_of_their_words() {
        let found = |names: &[&str], query: &str| {
            artists_found(names.iter().map(|name| library::fold(name)), query)
        };
        let names = ["Björk", "Jan Björn", "Łona i Webber", "The Björns"];
        // The names that start with it first, each group in the list's order.
        assert_eq!(found(&names, "bjo"), [0, 1, 3]);
        assert_eq!(found(&["The Bjorns", "Björk"], "BJÖ"), [1, 0]);
        assert_eq!(found(&names, "lona"), [2]);
        // Every word must be there, in any order.
        assert_eq!(found(&names, "bjorn jan"), [1]);
        assert!(found(&names, "jork").is_empty());
        assert!(found(&names, " ").is_empty());
        assert!(found(&names, "!").is_empty());
    }

    #[test]
    fn a_search_shows_twelve_artists_at_most() {
        let mut names: Vec<String> = (0..20).map(|n| format!("the same {n}")).collect();
        names.push("same".into());
        let found = artists_found(names, "same");
        assert_eq!(found.len(), 12);
        // The best one is among them, though it is the last of the list.
        assert_eq!(found[..2], [20, 0]);
    }

    #[test]
    fn artists_sort_and_letter_without_accents() {
        assert_eq!(library::fold("Óscar"), "oscar");
        assert_eq!(library::fold("Łukasz"), "lukasz");
        assert_eq!(library::fold("Åsa"), "asa");
        assert_eq!(artist_letter(&library::fold("Ølfred")), "O");
        assert_eq!(artist_letter(&library::fold("2Pac")), "#");
    }
}
