//! The Genres section: the genres by name, each a card with a cover. It is
//! there while the library has genres.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gio, glib};
use std::collections::HashMap;
use std::sync::Arc;

use crate::genre_card::GenreCard;
use crate::genre_page::GenrePage;
use crate::main_view::{MainView, back_to};
use crate::{library, list_fill, runtime};

/// One genre in the grid.
#[derive(Clone, PartialEq)]
pub(crate) struct GenreItem {
    pub(crate) name: String,
    /// By artist; the first one gives the card its cover.
    pub(crate) albums: Vec<Arc<subsonic::Album>>,
}

impl MainView {
    pub(crate) fn setup_genres(&self) {
        let imp = self.imp();
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                item.set_child(Some(&GenreCard::new()));
            }
        });
        let view = self.downgrade();
        factory.connect_bind(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let card = item.child().and_downcast::<GenreCard>();
            let object = item.item().and_downcast::<glib::BoxedAnyObject>();
            if let (Some(card), Some(object)) = (card, object) {
                let genre = object.borrow::<GenreItem>();
                let cover = genre.albums.first().and_then(|a| a.cover_art.clone());
                let client = view.upgrade().and_then(|view| view.client());
                card.set_genre(&genre.name, genre.albums.len() as u32, cover, client);
            }
        });
        factory.connect_unbind(|_, item| {
            let card = item
                .downcast_ref::<gtk::ListItem>()
                .and_then(|item| item.child())
                .and_downcast::<GenreCard>();
            if let Some(card) = card {
                card.clear();
            }
        });
        let view = self.downgrade();
        imp.genres_grid.connect_activate(move |grid, position| {
            let object = grid
                .model()
                .and_then(|model| model.item(position))
                .and_downcast::<glib::BoxedAnyObject>();
            if let (Some(view), Some(object)) = (view.upgrade(), object) {
                let name = object.borrow::<GenreItem>().name.clone();
                view.open_genre_from(grid, &name);
            }
        });
        let genres = gio::ListStore::new::<glib::BoxedAnyObject>();
        list_fill::attach(imp.genres_grid.upcast_ref(), &genres, 24, 6);
        imp.genres_grid.set_factory(Some(&factory));
        let _ = imp.genre_items.set(genres);
    }

    /// Reads the genres of the library and whether it has songs, in the
    /// background, and shows them.
    pub(crate) fn refresh_genres(&self) {
        let imp = self.imp();
        let read = imp.genres_read.get() + 1;
        imp.genres_read.set(read);
        let server = self.server_key();
        let view = self.downgrade();
        glib::spawn_future_local(async move {
            let found = runtime()
                .spawn_blocking(move || {
                    Ok((
                        library::genres(&server)?,
                        library::stats(&server)?.songs > 0,
                    ))
                })
                .await;
            let (Some(view), Some((genres, any_songs))) = (view.upgrade(), library::or_log(found))
            else {
                return;
            };
            // Read again meanwhile, or logged out.
            if view.imp().genres_read.get() == read {
                view.imp().any_songs.set(any_songs);
                view.show_random_usable();
                view.show_genres(genres);
            }
        });
    }

    fn show_genres(&self, genres: Vec<library::Genre>) {
        let imp = self.imp();
        let mut genres: Vec<GenreItem> = {
            let current = imp.current.borrow();
            let albums: HashMap<&str, &Arc<subsonic::Album>> =
                current.iter().map(|a| (a.id.as_str(), a)).collect();
            let with_albums = genres.into_iter().map(|genre| {
                let ids = genre.album_ids.iter();
                let mut found: Vec<_> = ids
                    .filter_map(|id| albums.get(id.as_str()).map(|a| (*a).clone()))
                    .collect();
                crate::tuner::sort_by_artist(&mut found);
                GenreItem {
                    name: genre.name,
                    albums: found,
                }
            });
            with_albums
                .filter(|genre| !genre.albums.is_empty())
                .collect()
        };
        genres.sort_by_cached_key(|genre| (library::fold(&genre.name), genre.name.to_lowercase()));

        for page in self.open_pages() {
            if let Some(page) = page.downcast_ref::<GenrePage>() {
                let key = library::genre_key(&page.genre());
                let genre = genres.iter().find(|g| library::genre_key(&g.name) == key);
                page.update(genre.map_or(&[], |genre| &genre.albums));
            }
        }
        let Some(store) = imp.genre_items.get() else {
            return;
        };
        let shown = store.iter::<glib::BoxedAnyObject>().flatten();
        let shown = shown.map(|object| object.borrow::<GenreItem>().clone());
        if shown.eq(genres.iter().cloned()) {
            return;
        }
        let keys = genres.iter().map(|genre| library::fold(&genre.name));
        self.show_letters(&imp.genres_letters, &imp.genres_grid, keys);
        let count = genres.len() as u32;
        let objects: Vec<_> = genres.into_iter().map(glib::BoxedAnyObject::new).collect();
        store.splice(0, store.n_items(), &objects);
        imp.genres_page.set_badge_number(count);
        imp.genres_page.set_visible(count > 0);
    }

    /// The genre called `name`, in any case, if the library has it.
    pub(crate) fn genre(&self, name: &str) -> Option<GenreItem> {
        let key = library::genre_key(name.trim());
        let genres = self.imp().genre_items.get()?;
        genres
            .iter::<glib::BoxedAnyObject>()
            .flatten()
            .map(|object| object.borrow::<GenreItem>().clone())
            .find(|genre| library::genre_key(&genre.name) == key)
    }

    /// Opens a genre page in the section `from` belongs to, so that Back
    /// returns there.
    pub(crate) fn open_genre_from(&self, from: &impl IsA<gtk::Widget>, name: &str) {
        let Some(genre) = self.genre(name) else {
            return;
        };
        let nav = self.section_of(from);
        if !back_to::<GenrePage>(&nav, |page| page.genre() == genre.name) {
            let (server, client) = (self.server_key(), self.client());
            nav.push(&GenrePage::new(&genre.name, &genre.albums, &server, client));
        }
    }
}
