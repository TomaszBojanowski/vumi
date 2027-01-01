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
use crate::{library, list_fill, runtime, tiled_cover};

/// Fewer genres than this are all in sight soon enough without letters.
const LETTERS_FROM: usize = 30;

/// One genre in the grid.
#[derive(Clone, PartialEq)]
pub(crate) struct GenreItem {
    pub(crate) name: String,
    /// By artist; the first ones give the card its cover.
    pub(crate) albums: Vec<Arc<subsonic::Album>>,
}

/// What the one cover of `albums` is made of.
pub(crate) fn covers_of(albums: &[Arc<subsonic::Album>]) -> Vec<String> {
    tiled_cover::candidates(albums.iter().filter_map(|album| album.cover_art.clone()))
}

/// The cards a grid of cards holds now.
pub(crate) fn cards<T: IsA<gtk::Widget>>(grid: &gtk::GridView) -> impl Iterator<Item = T> {
    std::iter::successors(grid.first_child(), |cell| cell.next_sibling())
        .filter_map(|cell| cell.first_child().and_downcast())
}

impl MainView {
    /// Cards shown without a connection may lack covers, or some of the four.
    pub(crate) fn retry_genre_covers(&self) {
        cards::<GenreCard>(&self.imp().genres_grid).for_each(|card| card.ask_again());
        self.show_near_genres();
    }

    /// show_near_genres(), once what has changed is laid out.
    fn follow_genres(&self) {
        if self.imp().genres_pending.replace(true) {
            return;
        }
        let view = self.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(view) = view.upgrade() {
                view.imp().genres_pending.set(false);
                view.show_near_genres();
            }
        });
    }

    /// The cards on screen, and half a screen around it, have their covers; the
    /// others give them back: the grid keeps up to 180 cards.
    fn show_near_genres(&self) {
        let grid = self.imp().genres_grid.get();
        let (shown, height) = (grid.is_mapped(), grid.height() as f32);
        for card in cards::<GenreCard>(&grid) {
            let near = card.compute_bounds(&grid).is_some_and(|place| {
                place.y() < 1.5 * height && place.y() + place.height() > -0.5 * height
            });
            if shown && near {
                card.show_cover(self.client());
            } else {
                card.drop_cover();
            }
        }
    }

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
                let covers = covers_of(&genre.albums);
                card.set_genre(&genre.name, genre.albums.len() as u32, covers);
            }
            if let Some(view) = view.upgrade() {
                view.follow_genres();
            }
        });
        factory.connect_unbind(|_, item| {
            let card = item
                .downcast_ref::<gtk::ListItem>()
                .and_then(|item| item.child())
                .and_downcast::<GenreCard>();
            if let Some(card) = card {
                card.drop_cover();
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
        let follow = glib::clone!(
            #[weak(rename_to = view)]
            self,
            move || view.follow_genres()
        );
        if let Some(place) = imp.genres_grid.vadjustment() {
            let scrolled = follow.clone();
            place.connect_value_changed(move |_| scrolled());
            // The window's height, or the cards' size.
            let resized = follow.clone();
            place.connect_changed(move |_| resized());
        }
        let shown = follow.clone();
        imp.genres_grid.connect_map(move |_| shown());
        imp.genres_grid.connect_unmap(move |_| follow());
        let _ = imp.genre_items.set(genres);
    }

    /// Reads the genres of the library and whether it has songs, and puts them
    /// together with their albums, all in the background: a large library has
    /// tens of thousands of pairs of a genre and an album.
    pub(crate) fn refresh_genres(&self) {
        let imp = self.imp();
        let read = imp.genres_read.get() + 1;
        imp.genres_read.set(read);
        let server = self.server_key();
        let albums = imp.current.borrow().clone();
        let shown = imp.genres.borrow().clone();
        let view = self.downgrade();
        glib::spawn_future_local(async move {
            let found = runtime()
                .spawn_blocking(move || {
                    let genres = with_albums(library::genres(&server)?, albums);
                    let any_songs = library::stats(&server)?.songs > 0;
                    Ok(((genres != *shown).then_some(genres), any_songs))
                })
                .await;
            let (Some(view), Some((genres, any_songs))) = (view.upgrade(), library::or_log(found))
            else {
                return;
            };
            // Read again meanwhile, or logged out.
            if view.imp().genres_read.get() != read {
                return;
            }
            view.imp().any_songs.set(any_songs);
            view.show_random_usable();
            if let Some(genres) = genres {
                view.show_genres(genres);
            }
            for page in view.open_pages() {
                if let Some(page) = page.downcast_ref::<GenrePage>() {
                    let genre = view.genre(&page.genre());
                    page.update(genre.as_ref().map_or(&[], |genre| &genre.albums));
                }
            }
        });
    }

    pub(crate) fn show_genres(&self, genres: Vec<GenreItem>) {
        let imp = self.imp();
        let Some(store) = imp.genre_items.get() else {
            return;
        };
        let keys = genres.iter().map(|genre| library::fold(&genre.name));
        self.show_letters(&imp.genres_letters, &imp.genres_grid, keys);
        let letters = genres.len() >= LETTERS_FROM;
        imp.genres_letters.set_visible(letters);
        if letters {
            imp.genres_grid.remove_css_class("no-letters");
        } else {
            imp.genres_grid.add_css_class("no-letters");
        }
        let objects: Vec<_> = genres
            .iter()
            .map(|genre| glib::BoxedAnyObject::new(genre.clone()))
            .collect();
        store.splice(0, store.n_items(), &objects);
        imp.genres_page.set_badge_number(genres.len() as u32);
        imp.genres_page.set_visible(!genres.is_empty());
        imp.genres.replace(Arc::new(genres));
    }

    /// The genre called `name`, in any case, if the library has it.
    pub(crate) fn genre(&self, name: &str) -> Option<GenreItem> {
        let key = library::genre_key(name.trim());
        let genres = self.imp().genres.borrow();
        let genre = genres.iter().find(|g| library::genre_key(&g.name) == key);
        genre.cloned()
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

/// The genres that have some of `albums`, by name.
fn with_albums(
    genres: Vec<library::Genre>,
    mut albums: Vec<Arc<subsonic::Album>>,
) -> Vec<GenreItem> {
    crate::tuner::sort_by_artist(&mut albums);
    let places: HashMap<&str, usize> = albums
        .iter()
        .enumerate()
        .map(|(place, album)| (album.id.as_str(), place))
        .collect();
    let mut found: Vec<GenreItem> = genres
        .into_iter()
        .map(|genre| {
            let ids = genre.album_ids.iter();
            let mut of_genre: Vec<usize> = ids
                .filter_map(|id| places.get(id.as_str()).copied())
                .collect();
            of_genre.sort_unstable();
            GenreItem {
                name: genre.name,
                albums: of_genre.iter().map(|&at| albums[at].clone()).collect(),
            }
        })
        .filter(|genre| !genre.albums.is_empty())
        .collect();
    found.sort_by_cached_key(|genre| (library::fold(&genre.name), genre.name.to_lowercase()));
    found
}
