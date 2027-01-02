//! One cover for many albums (a genre, a playlist, Favorites): of the covers of
//! four of them, where there are four that look different, or else the first one's
//! alone. No picture comes twice. Made on a worker thread, as large as it is shown.

use gtk::prelude::*;
use gtk::{gdk, glib};
use std::rc::Rc;

use crate::cover_image::{downscale, memory_texture};
use crate::covers;

const TILES: usize = 4;

/// How many covers to look at for four different ones: albums may share a
/// picture, such as what the server gives for a missing cover.
const CANDIDATES: usize = 12;

/// The covers to make one of: the first of `covers`, each once.
pub(crate) fn candidates(covers: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for cover in covers {
        if !found.contains(&cover) {
            found.push(cover);
        }
        if found.len() == CANDIDATES {
            break;
        }
    }
    found
}

/// The side of the cover at the top of a page, as an album's (album_page.blp).
pub(crate) const PAGE: i32 = 240;

/// How many pixels a cover `side` wide takes on the screen of `widget` (not shown
/// yet: on the finest screen), rounded up: a grid changes the width of its cards
/// with every pixel of the window.
pub(crate) fn pixels(widget: &impl IsA<gtk::Widget>, side: i32) -> usize {
    const STEP: f64 = 40.0;
    let scale = widget
        .native()
        .and_then(|native| native.surface())
        .map_or_else(covers::screen_scale, |surface| surface.scale());
    ((f64::from(side) * scale / STEP).ceil() * STEP) as usize
}

/// Makes the cover of `ids` (candidates) at `side` pixels and hands it to `apply`
/// on the main thread, if `owner` is still there and `wants` it. None: no cover
/// could be had.
pub(crate) fn load_for<W>(
    owner: &W,
    client: Option<subsonic::Client>,
    ids: Vec<String>,
    side: usize,
    wants: impl Fn(&W) -> bool + 'static,
    apply: impl FnOnce(&W, Option<gdk::Texture>) + 'static,
) where
    W: IsA<glib::Object>,
{
    covers::update_size();
    let weak = owner.downgrade();
    let wanted = Rc::new(move || weak.upgrade().is_some_and(|owner| wants(&owner)));
    let loading = load(client, ids, side, wanted.clone());
    covers::hand_over(owner, loading, move |owner, texture| {
        if wanted() {
            apply(owner, texture);
        }
    });
}

/// load_for(), for a playlist: its `own` cover, as the server has it, comes before
/// one made of the `songs`' (candidates; none where they are not known).
pub(crate) fn load_playlist_for<W>(
    owner: &W,
    client: Option<subsonic::Client>,
    own: Option<String>,
    songs: Vec<String>,
    side: usize,
    apply: impl FnOnce(&W, Option<gdk::Texture>) + 'static,
) where
    W: IsA<glib::Object>,
{
    covers::update_size();
    let weak = owner.downgrade();
    let wanted = Rc::new(move || weak.upgrade().is_some());
    let loading = load_playlist(client, own, songs, side, wanted);
    covers::hand_over(owner, loading, apply);
}

async fn load_playlist(
    client: Option<subsonic::Client>,
    own: Option<String>,
    songs: Vec<String>,
    side: usize,
    wanted: Rc<impl Fn() -> bool>,
) -> Option<gdk::Texture> {
    let own = match own {
        Some(id) => covers::load(client.clone(), id).await,
        None => None,
    };
    let Some(own) = own else {
        return load(client, songs, side, wanted).await;
    };
    let cover = own.clone();
    match covers::at_work(move || repeated_tile(&cover)).await? {
        Some(tile) => load(client, songs, side, wanted).await.or(Some(tile)),
        None => Some(own),
    }
}

/// A tile that comes twice in a cover the server made of four: for a playlist of
/// two or three albums Navidrome fills the four places with them again.
fn repeated_tile(cover: &gdk::Texture) -> Option<gdk::Texture> {
    /// Enough to tell pictures apart.
    const SIDE: usize = 40;
    let (pixels, width, height) = pixels_of(cover);
    let half = width / 2;
    if width != height || half < SIDE {
        return None;
    }
    let tiles = [(0, 0), (half, 0), (0, half), (half, half)]
        .map(|corner| part(&pixels, width, corner, half));
    let small = tiles
        .each_ref()
        .map(|tile| downscale(tile, half, half, SIDE, SIDE));
    let first =
        (0..TILES).find(|&a| (a + 1..TILES).any(|b| repeats(&small[a], &small[b], SIDE)))?;
    let tile = tiles.into_iter().nth(first)?;
    Some(memory_texture(tile, half as i32, half as i32))
}

/// Whether `b` is the picture `a` again, `side` pixels wide: they differ by far less
/// than their neighbouring pixels do. Two quarters of one picture never do, two of
/// a plain colour do not count.
fn repeats(a: &[u8], b: &[u8], side: usize) -> bool {
    let detail: u64 = a
        .chunks_exact(side * 4)
        .map(|row| apart(row, &row[4..]))
        .sum();
    3 * apart(a, b) < detail
}

async fn load(
    client: Option<subsonic::Client>,
    ids: Vec<String>,
    side: usize,
    wanted: Rc<impl Fn() -> bool>,
) -> Option<gdk::Texture> {
    let key = covers::memory_key(&ids.join("\n"), side as u32);
    if let Some(made) = covers::memory_get(&key) {
        return Some(made);
    }
    let (mut first, mut tiles, mut all) = (None, Vec::new(), true);
    for id in ids {
        // A card that has left the screen: others wait for theirs.
        if !wanted() {
            return None;
        }
        let cover = match covers::load_once(client.clone(), id).await {
            Ok(Some(cover)) => cover,
            answer => {
                let lost = |e: &subsonic::Error| e.is_connection() || e.is_refused_login();
                all &= client.is_some() && !answer.is_err_and(|e| lost(&e));
                continue;
            }
        };
        let source = cover.clone();
        first.get_or_insert(cover);
        add_different(
            &mut tiles,
            covers::at_work(move || tile(&source, side / 2)).await?,
        );
        if tiles.len() == TILES {
            break;
        }
    }
    let first = first?;
    let made = covers::at_work(move || match <[Vec<u8>; TILES]>::try_from(tiles) {
        Ok(tiles) => together(&tiles, side / 2),
        Err(_) => at_most(first, side),
    });
    let made = made.await?;
    // With a cover missing for want of the server it may come out otherwise next time.
    if all {
        covers::memory_put(key, made.clone());
    }
    Some(made)
}

/// The pixels of `texture`, as downscale() takes them.
fn pixels_of(texture: &gdk::Texture) -> (Vec<u8>, usize, usize) {
    let (width, height) = (texture.width() as usize, texture.height() as usize);
    let mut pixels = vec![0u8; width * height * 4];
    texture.download(&mut pixels, width * 4);
    (pixels, width, height)
}

/// The middle of `cover` as a square of `side` pixels.
fn tile(cover: &gdk::Texture, side: usize) -> Vec<u8> {
    let (pixels, width, height) = pixels_of(cover);
    let edge = width.min(height);
    let (left, top) = ((width - edge) / 2, (height - edge) / 2);
    let square = part(&pixels, width, (left, top), edge);
    downscale(&square, edge, edge, side, side)
}

/// The square of `edge` pixels at `corner` of a picture `width` pixels wide.
fn part(pixels: &[u8], width: usize, corner: (usize, usize), edge: usize) -> Vec<u8> {
    let (left, top) = corner;
    (top..top + edge)
        .flat_map(|y| &pixels[(y * width + left) * 4..(y * width + left + edge) * 4])
        .copied()
        .collect()
}

/// Adds `tile`, unless one there looks the same.
fn add_different(tiles: &mut Vec<Vec<u8>>, tile: Vec<u8>) {
    if !tiles.iter().any(|one| alike(one, &tile)) {
        tiles.push(tile);
    }
}

/// Whether two pictures of one size are the same to the eye: the server may have
/// saved one of them again, a little differently.
fn alike(a: &[u8], b: &[u8]) -> bool {
    apart(a, b) < 4 * a.len() as u64
}

/// The differences between the values of two pictures, as far as both go.
fn apart(a: &[u8], b: &[u8]) -> u64 {
    a.iter()
        .zip(b)
        .map(|(a, b)| u64::from(a.abs_diff(*b)))
        .sum()
}

/// Four squares of `half` pixels in one.
fn together(tiles: &[Vec<u8>; TILES], half: usize) -> gdk::Texture {
    let side = half * 2;
    let mut whole = vec![0u8; side * side * 4];
    for (place, tile) in tiles.iter().enumerate() {
        for (y, row) in tile.chunks_exact(half * 4).enumerate() {
            let at = ((place / 2 * half + y) * side + place % 2 * half) * 4;
            whole[at..at + half * 4].copy_from_slice(row);
        }
    }
    memory_texture(whole, side as i32, side as i32)
}

/// `cover` itself, or its copy with a longer side of `side` pixels.
fn at_most(cover: gdk::Texture, side: usize) -> gdk::Texture {
    let (pixels, width, height) = pixels_of(&cover);
    let longer = width.max(height);
    if longer <= side {
        return cover;
    }
    let part = |length: usize| (length * side / longer).max(1);
    let (to_width, to_height) = (part(width), part(height));
    let small = downscale(&pixels, width, height, to_width, to_height);
    memory_texture(small, to_width as i32, to_height as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(side: usize, shade: u8) -> Vec<u8> {
        [shade, shade, shade, 255].repeat(side * side)
    }

    #[test]
    fn each_cover_is_a_candidate_once_and_not_all_of_them() {
        let ids = |names: &[&str]| names.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        assert_eq!(
            candidates(ids(&["a", "b", "a", "c"])),
            ids(&["a", "b", "c"])
        );
        let many = (0..100).map(|n| n.to_string());
        assert_eq!(candidates(many).len(), CANDIDATES);
    }

    /// The same picture under another id, saved again, is no other picture.
    #[test]
    fn only_pictures_that_look_different_make_tiles() {
        let mut tiles = Vec::new();
        for shade in [10, 12, 90, 9, 91, 200] {
            add_different(&mut tiles, flat(4, shade));
        }
        assert_eq!(tiles, [flat(4, 10), flat(4, 90), flat(4, 200)]);
    }

    #[test]
    fn four_tiles_stand_in_reading_order() {
        let whole = together(&[1, 2, 3, 4].map(|shade| flat(2, shade)), 2);
        let (pixels, width, height) = pixels_of(&whole);
        assert_eq!((width, height), (4, 4));
        let at = |x: usize, y: usize| pixels[(y * 4 + x) * 4];
        assert_eq!([at(0, 0), at(3, 1), at(1, 3), at(2, 2)], [1, 2, 3, 4]);
    }

    /// A picture of stripes, every `width` pixels, from `shade` up.
    fn striped(shade: u8, width: usize) -> Vec<u8> {
        let pixel = |i: usize| match i % 40 / width % 2 {
            0 => [shade, shade, shade, 255],
            _ => [shade + 50, shade + 50, shade + 50, 255],
        };
        (0..40 * 40).flat_map(pixel).collect()
    }

    /// Navidrome's covers of two and of three albums, and of four of which two have
    /// one picture.
    #[test]
    fn a_cover_with_a_tile_again_gives_that_tile() {
        let [a, b, c] = [striped(10, 4), striped(90, 5), striped(150, 8)];
        // Saved again, a little differently.
        let again: Vec<u8> = a.iter().map(|value| value.saturating_add(2)).collect();
        for (case, tiles, tile) in [
            ("two", [&a, &b, &b, &again], &a),
            ("three", [&a, &b, &c, &again], &a),
            ("one of them twice", [&c, &a, &b, &again], &a),
        ] {
            let cover = together(&tiles.map(Vec::clone), 40);
            let found = repeated_tile(&cover).map(|tile| pixels_of(&tile));
            assert!(found == Some((tile.clone(), 40, 40)), "{case}");
        }
    }

    #[test]
    fn a_picture_of_one_piece_stays_whole() {
        let soft = |from: u8| -> Vec<u8> {
            let shade = |i: usize| from + (i / 40) as u8;
            (0..40 * 40)
                .flat_map(|i| [shade(i), shade(i), shade(i), 255])
                .collect()
        };
        for (case, tiles) in [
            ("plain", [10; 4].map(|shade| flat(40, shade))),
            (
                "plain corners",
                [10, 90, 200, 10].map(|shade| flat(40, shade)),
            ),
            (
                "a sky over a sea",
                [soft(150), soft(152), soft(20), soft(23)],
            ),
        ] {
            assert!(repeated_tile(&together(&tiles, 40)).is_none(), "{case}");
        }
    }

    #[test]
    fn a_cover_alone_keeps_its_shape_and_never_grows() {
        let cover = |width: i32, height: i32| {
            let pixels = [7, 7, 7, 255].repeat((width * height) as usize);
            memory_texture(pixels, width, height)
        };
        let size = |texture: gdk::Texture| (texture.width(), texture.height());
        assert_eq!(size(at_most(cover(80, 40), 20)), (20, 10));
        assert_eq!(size(at_most(cover(8, 8), 20)), (8, 8));
    }
}
