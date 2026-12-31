//! Search in GNOME Shell: the artists, albums and songs of the library, from
//! the local database. While Vumi is not running, D-Bus starts it for this
//! without a window (--gapplication-service): it then only answers, and quits
//! after a while without questions (main).

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::{gio, glib};

use crate::{covers, library, main_view};

const PATH: &str = "/io/github/tomaszbojanowski/Vumi/SearchProvider";
const INTERFACE: &str = "org.gnome.Shell.SearchProvider2";
const XML: &str = r#"
<node>
  <interface name="org.gnome.Shell.SearchProvider2">
    <method name="GetInitialResultSet">
      <arg type="as" name="terms" direction="in"/>
      <arg type="as" name="results" direction="out"/>
    </method>
    <method name="GetSubsearchResultSet">
      <arg type="as" name="previous_results" direction="in"/>
      <arg type="as" name="terms" direction="in"/>
      <arg type="as" name="results" direction="out"/>
    </method>
    <method name="GetResultMetas">
      <arg type="as" name="identifiers" direction="in"/>
      <arg type="aa{sv}" name="metas" direction="out"/>
    </method>
    <method name="ActivateResult">
      <arg type="s" name="identifier" direction="in"/>
      <arg type="as" name="terms" direction="in"/>
      <arg type="u" name="timestamp" direction="in"/>
    </method>
    <method name="LaunchSearch">
      <arg type="as" name="terms" direction="in"/>
      <arg type="u" name="timestamp" direction="in"/>
    </method>
  </interface>
</node>
"#;

/// How many artists and albums come before the songs: GNOME Shell shows the
/// first five results.
const ARTISTS_FIRST: usize = 2;
const ALBUMS_FIRST: usize = 2;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct App;

    #[glib::object_subclass]
    impl ObjectSubclass for App {
        const NAME: &'static str = "VumiApp";
        type Type = super::App;
        type ParentType = adw::Application;
    }

    impl ObjectImpl for App {}
    impl ApplicationImpl for App {
        /// Here, before the app takes its name on the bus: GNOME Shell asks as
        /// soon as the name is there.
        fn dbus_register(
            &self,
            connection: &gio::DBusConnection,
            object_path: &str,
        ) -> Result<(), glib::Error> {
            self.parent_dbus_register(connection, object_path)?;
            export(&self.obj(), connection)
        }
    }
    impl GtkApplicationImpl for App {}
    impl AdwApplicationImpl for App {}
}

glib::wrapper! {
    /// The application, which also answers GNOME Shell's searches.
    pub struct App(ObjectSubclass<imp::App>)
        @extends adw::Application, gtk::Application, gio::Application,
        @implements gio::ActionGroup, gio::ActionMap;
}

impl App {
    pub(crate) fn new() -> Self {
        glib::Object::builder()
            .property("application-id", crate::APP_ID)
            .build()
    }
}

/// What a result is, as GNOME Shell gets it and gives it back: "song:ID".
#[derive(Debug, PartialEq)]
pub(crate) enum Item<'a> {
    Artist(&'a str),
    Album(&'a str),
    Song(&'a str),
}

impl<'a> Item<'a> {
    pub(crate) fn parse(identifier: &'a str) -> Option<Self> {
        match identifier.split_once(':')? {
            ("artist", id) => Some(Self::Artist(id)),
            ("album", id) => Some(Self::Album(id)),
            ("song", id) => Some(Self::Song(id)),
            _ => None,
        }
    }
}

fn export(app: &App, connection: &gio::DBusConnection) -> Result<(), glib::Error> {
    let node = gio::DBusNodeInfo::for_xml(XML)?;
    let interface = node
        .lookup_interface(INTERFACE)
        .expect("the interface is in the description above");
    let app = app.downgrade();
    connection
        .register_object(PATH, &interface)
        .method_call(move |_, _, _, _, method, params, invocation| {
            if let Some(app) = app.upgrade() {
                handle(&app, method, &params, invocation);
            }
        })
        .build()?;
    Ok(())
}

fn handle(app: &App, method: &str, params: &glib::Variant, invocation: gio::DBusMethodInvocation) {
    let strings = |index| {
        params
            .child_value(index)
            .get::<Vec<String>>()
            .unwrap_or_default()
    };
    // The timestamps are of no use: on Wayland a window comes forward with an
    // activation token, which GNOME Shell does not give here.
    match method {
        "GetInitialResultSet" => reply(app, invocation, strings(0), |server, terms| {
            Ok((results(server, &terms.join(" "))?,).to_variant())
        }),
        "GetSubsearchResultSet" => reply(app, invocation, strings(1), |server, terms| {
            Ok((results(server, &terms.join(" "))?,).to_variant())
        }),
        "GetResultMetas" => reply(app, invocation, strings(0), metas),
        "ActivateResult" => {
            invocation.return_value(None);
            app.activate();
            app.activate_action("open-result", Some(&params.child_value(0)));
        }
        "LaunchSearch" => {
            invocation.return_value(None);
            app.activate();
            app.activate_action("search-for", Some(&strings(0).join(" ").to_variant()));
        }
        _ => {}
    }
}

/// Answers with what `read` finds for the saved account, off the main thread.
/// Not on the tokio runtime of the rest of the app: its threads would be
/// started for this alone.
fn reply(
    app: &App,
    invocation: gio::DBusMethodInvocation,
    asked: Vec<String>,
    read: fn(&str, Vec<String>) -> rusqlite::Result<glib::Variant>,
) {
    let settings = crate::settings();
    let (url, user) = (settings.string("server-url"), settings.string("username"));
    let server = subsonic::server_key(&url, &user);
    let app = app.hold();
    glib::spawn_future_local(async move {
        match gio::spawn_blocking(move || read(&server, asked)).await {
            Ok(Ok(answer)) => invocation.return_value(Some(&answer)),
            Ok(Err(e)) => {
                eprintln!("Could not read the library database: {e}");
                invocation.return_dbus_error("org.freedesktop.DBus.Error.Failed", &e.to_string());
            }
            Err(_) => {}
        }
        drop(app);
    });
}

/// The identifiers of what `query` finds: a few artists and albums, the songs,
/// then the other albums and artists.
fn results(server: &str, query: &str) -> rusqlite::Result<Vec<String>> {
    let mut names = std::collections::HashMap::new();
    for album in library::load_albums(server)? {
        if let (Some(id), Some(name)) = (album.artist_id, album.artist) {
            names.entry(id).or_insert(name);
        }
    }
    let mut artists: Vec<(String, String)> = names
        .into_iter()
        .map(|(id, name)| (library::fold(&name), id))
        .collect();
    artists.sort();
    let mut artists: Vec<String> =
        main_view::artists_found(artists.iter().map(|(key, _)| key.clone()), query)
            .into_iter()
            .map(|position| format!("artist:{}", artists[position as usize].1))
            .collect();

    let found = library::search(server, query, 30)?;
    let mut albums: Vec<String> = found
        .album_ids
        .iter()
        .map(|id| format!("album:{id}"))
        .collect();
    let songs = found.songs.iter().map(|song| format!("song:{}", song.id));

    let more_artists = artists.split_off(artists.len().min(ARTISTS_FIRST));
    let more_albums = albums.split_off(albums.len().min(ALBUMS_FIRST));
    let mut results = artists;
    results.append(&mut albums);
    results.extend(songs);
    results.extend(more_albums);
    results.extend(more_artists);
    Ok(results)
}

/// What GNOME Shell shows of each of `identifiers`: aa{sv}.
fn metas(server: &str, identifiers: Vec<String>) -> rusqlite::Result<glib::Variant> {
    covers::set_server(server.to_owned());
    let albums = library::load_albums(server)?;
    let mut metas = Vec::new();
    for identifier in &identifiers {
        let song = match Item::parse(identifier) {
            Some(Item::Song(id)) => library::load_song(server, id)?,
            _ => None,
        };
        metas.extend(meta(identifier, &albums, song));
    }
    let metas = glib::Variant::array_from_iter_with_type(glib::VariantTy::VARDICT, metas);
    Ok(glib::Variant::tuple_from_iter([metas]))
}

/// The name, the description and the picture of one result; `song` is it, if
/// it is a song. None: the library no longer has it.
fn meta(
    identifier: &str,
    albums: &[subsonic::Album],
    song: Option<subsonic::Song>,
) -> Option<glib::Variant> {
    let album = |id: &str| albums.iter().find(|album| album.id == id);
    let (name, description, cover, icon) = match Item::parse(identifier)? {
        Item::Artist(id) => {
            let by = |album: &&subsonic::Album| album.artist_id.as_deref() == Some(id);
            let name = albums.iter().find(by)?.artist.clone()?;
            (name, gettext("Artist"), None, "avatar-default-symbolic")
        }
        Item::Album(id) => {
            let album = album(id)?;
            (
                album.name.clone(),
                joined([Some(gettext("Album")), album.artist.clone()]),
                album.cover_art.clone(),
                "media-optical-cd-audio-symbolic",
            )
        }
        Item::Song(_) => {
            let song = song?;
            let of_album = song.album_id.as_deref().and_then(album);
            (
                song.title,
                joined([song.artist, song.album]),
                of_album
                    .and_then(|album| album.cover_art.clone())
                    .or(song.cover_art),
                "audio-x-generic-symbolic",
            )
        }
    };
    let icon: gio::Icon = match cover.and_then(|cover| covers::cached_path(&cover)) {
        Some(path) => gio::FileIcon::new(&gio::File::for_path(path)).upcast(),
        None => gio::ThemedIcon::new(icon).upcast(),
    };
    let meta = glib::VariantDict::new(None);
    meta.insert("id", identifier);
    meta.insert("name", name);
    meta.insert("description", description);
    meta.insert_value("icon", &icon.serialize()?);
    Some(meta.end())
}

fn joined(parts: [Option<String>; 2]) -> String {
    parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::tests::{Temporary, album, song};
    use std::sync::Arc;

    const SERVER: &str = "user@http://server";

    fn save(albums: &[(&str, &str, &str)], songs: &[(&str, &str, &str)]) {
        let albums: Vec<_> = albums
            .iter()
            .map(|(id, name, artist)| {
                let mut album = (*album(id, name, artist, 2000)).clone();
                album.artist_id = Some(format!("by-{artist}"));
                Arc::new(album)
            })
            .collect();
        library::save_albums(SERVER, &albums).unwrap();
        let songs: Vec<_> = songs
            .iter()
            .map(|(id, title, album)| song(id, title, album, 1, 1))
            .collect();
        library::save_songs(SERVER, &songs).unwrap();
    }

    #[test]
    fn two_artists_and_two_albums_come_before_the_songs() {
        let _temporary = Temporary::new("provider-order");
        save(
            &[
                ("1", "Blue One", "Blue A"),
                ("2", "Blue Two", "Blue B"),
                ("3", "Blue Three", "Blue C"),
                ("4", "Red", "Other"),
            ],
            &[("s", "Blue Song", "4")],
        );
        let found = results(SERVER, "blue").unwrap();
        assert_eq!(found[..2], ["artist:by-Blue A", "artist:by-Blue B"]);
        assert!(found[2..4].iter().all(|id| id.starts_with("album:")));
        assert_eq!(found[4], "song:s");
        assert!(found[5].starts_with("album:"));
        assert_eq!(found[6..], ["artist:by-Blue C"]);
        // Without artists and albums the songs take their place.
        assert_eq!(results(SERVER, "song").unwrap(), ["song:s"]);
        // Another account, or none: nothing.
        assert!(results("@", "blue").unwrap().is_empty());
    }

    #[test]
    fn each_result_has_its_name_description_and_icon() {
        let _temporary = Temporary::new("provider-metas");
        save(&[("1", "Red", "Someone")], &[("s", "Blue Song", "1")]);
        let asked = ["artist:by-Someone", "album:1", "song:s", "song:gone", "?"];
        let answer = metas(SERVER, asked.map(String::from).to_vec()).unwrap();
        let found: Vec<glib::VariantDict> = answer.child_value(0).get().unwrap();
        let text = |meta: &glib::VariantDict, key: &str| {
            meta.lookup::<String>(key).unwrap().unwrap_or_default()
        };
        let found: Vec<[String; 3]> = found
            .iter()
            .map(|meta| ["id", "name", "description"].map(|key| text(meta, key)))
            .collect();
        assert_eq!(answer.type_().as_str(), "(aa{sv})");
        assert_eq!(
            found,
            [
                ["artist:by-Someone", "Someone", "Artist"],
                ["album:1", "Red", "Album · Someone"],
                ["song:s", "Blue Song", "Artist · 1"],
            ]
        );
        for meta in answer.child_value(0).iter() {
            let meta = glib::VariantDict::new(Some(&meta));
            let icon = meta.lookup_value("icon", None).expect("no icon");
            assert!(gio::Icon::deserialize(&icon).is_some(), "{icon}");
        }
    }
}
