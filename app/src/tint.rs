//! Tints from the dominant colour of an album cover: the colour itself
//! (dominant_color) and what it becomes on the pages and cards that draw it
//! (page_stops, card_color, player; tint_layer.rs), in the light and the dark
//! style.

use gtk::gdk;
use gtk::prelude::*;

/// The colour of the cover: the hue most of its colourful pixels share.
/// Pixels are sorted by hue into bins, weighted by saturation and brightness
/// (greys and black barely count); the fullest bin, with its two neighbours,
/// gives the colour, so a purple-and-yellow cover comes out purple rather
/// than brown. A cover with hardly any colour gets its weighted average.
pub(crate) fn dominant_color(texture: &gdk::Texture) -> Option<(u8, u8, u8)> {
    let width = texture.width() as usize;
    let height = texture.height() as usize;
    if width == 0 || height == 0 {
        return None;
    }
    let stride = width * 4;
    let mut pixels = vec![0u8; stride * height];
    // Default memory format: B, G, R, A bytes per pixel.
    texture.download(&mut pixels, stride);

    const BINS: usize = 12;
    // Per bin: weighted r, g, b and the weight.
    let mut bins = [(0f32, 0f32, 0f32, 0f32); BINS];
    let (mut avg_r, mut avg_g, mut avg_b, mut avg_w) = (0f32, 0f32, 0f32, 0f32);
    // Every 7th pixel is plenty.
    for px in pixels.as_chunks::<4>().0.iter().step_by(7) {
        let (pb, pg, pr) = (px[0] as f32, px[1] as f32, px[2] as f32);
        let max = pr.max(pg).max(pb);
        let min = pr.min(pg).min(pb);
        let chroma = max - min;
        let saturation = if max > 0.0 { chroma / max } else { 0.0 };
        let weight = saturation * saturation * (max / 255.0);
        avg_r += pr * (weight + 0.001);
        avg_g += pg * (weight + 0.001);
        avg_b += pb * (weight + 0.001);
        avg_w += weight + 0.001;
        if chroma <= 0.0 {
            continue;
        }
        // Hue as 0..6 (the six sectors of the colour wheel).
        let hue = if max == pr {
            ((pg - pb) / chroma).rem_euclid(6.0)
        } else if max == pg {
            (pb - pr) / chroma + 2.0
        } else {
            (pr - pg) / chroma + 4.0
        };
        let bin = ((hue / 6.0 * BINS as f32) as usize).min(BINS - 1);
        bins[bin].0 += pr * weight;
        bins[bin].1 += pg * weight;
        bins[bin].2 += pb * weight;
        bins[bin].3 += weight;
    }

    let prev = |i: usize| (i + BINS - 1) % BINS;
    let next = |i: usize| (i + 1) % BINS;
    let score = |i: usize| bins[prev(i)].3 / 2.0 + bins[i].3 + bins[next(i)].3 / 2.0;
    let best = (0..BINS).max_by(|a, b| score(*a).total_cmp(&score(*b)))?;
    let (mut r, mut g, mut b, mut w) = (0f32, 0f32, 0f32, 0f32);
    for i in [prev(best), best, next(best)] {
        r += bins[i].0;
        g += bins[i].1;
        b += bins[i].2;
        w += bins[i].3;
    }
    // Hardly any colour on the cover: the weighted average of everything.
    if w < avg_w * 0.05 {
        return Some((
            (avg_r / avg_w) as u8,
            (avg_g / avg_w) as u8,
            (avg_b / avg_w) as u8,
        ));
    }
    Some(((r / w) as u8, (g / w) as u8, (b / w) as u8))
}

/// One stop of a page gradient: how far down the page it is, in pixels, and
/// its colour as red, green, blue and alpha from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stop {
    pub(crate) at: f32,
    pub(crate) rgba: [f32; 4],
}

/// What the text of a style is drawn with, and the window under it: Adwaita's
/// window background and foreground, the foreground with its alpha.
struct Style {
    window: Rgb,
    text: Rgb,
    alpha: f64,
}

pub(crate) type Rgb = (f64, f64, f64);

const LIGHT: Style = Style {
    window: (250.0, 250.0, 251.0),
    text: (0.0, 0.0, 6.0),
    alpha: 0.8,
};
const DARK: Style = Style {
    window: (34.0, 34.0, 38.0),
    text: (255.0, 255.0, 255.0),
    alpha: 1.0,
};

fn style(dark: bool) -> &'static Style {
    if dark { &DARK } else { &LIGHT }
}

/// The least contrast (WCAG) of a text, and of a part of the interface.
const TEXT: f64 = 4.5;
const PART: f64 = 3.0;
/// The least contrast of the play button's round background and the card.
const BUTTON: f64 = 1.3;

/// The opacity of secondary text on a cover's colour (style.css: .on-cover).
const FAINT: f64 = 0.75;
/// The unplayed part of the progress line, in the text colour.
pub(crate) const TROUGH: f64 = 0.15;

/// The Tuner's year (style.css: .tuner-year).
fn year_color(dark: bool) -> Rgb {
    if dark {
        (255.0, 190.0, 111.0)
    } else {
        (168.0, 59.0, 0.0)
    }
}

/// The relative luminance of an sRGB colour (WCAG), 0 to 1.
fn luminance((r, g, b): Rgb) -> f64 {
    let linear = |v: f64| {
        let v = v / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `color` over `base` at `alpha`, rounded to the colour the screen shows.
fn blend(color: Rgb, alpha: f64, base: Rgb) -> Rgb {
    let blend = |c: f64, b: f64| (c * alpha + b * (1.0 - alpha)).round();
    (
        blend(color.0, base.0),
        blend(color.1, base.1),
        blend(color.2, base.2),
    )
}

/// `share` percent of `color` in `base`.
fn mix(color: Rgb, share: u32, base: Rgb) -> Rgb {
    blend(color, f64::from(share) / 100.0, base)
}

/// The text colour at `opacity` over `surface`.
fn text_on(surface: Rgb, opacity: f64, dark: bool) -> Rgb {
    let style = style(dark);
    blend(style.text, style.alpha * opacity, surface)
}

/// The one rule of every colour taken from a cover: at most `most` percent of
/// it, mixed into a neutral, and less only until what it has to stand out
/// from, or lies on it, `reads`. The hue stays; a cover too light or too dark
/// only comes nearer to the neutral.
fn strongest(most: u32, reads: impl Fn(u32) -> bool) -> u32 {
    (0..=most).rev().find(|&share| reads(share)).unwrap_or(0)
}

/// A surface in the cover's colour under secondary text, in percent.
fn surface_share(color: Rgb, most: u32, dark: bool) -> u32 {
    strongest(most, |share| {
        let surface = mix(color, share, style(dark).window);
        contrast(text_on(surface, FAINT, dark), surface) >= TEXT
    })
}

fn rgb((r, g, b): (u8, u8, u8)) -> Rgb {
    (r.into(), g.into(), b.into())
}

/// The most of a cover's colour at the top of a page, in percent, and how much
/// of it is left at the middle stop of its gradient. Softer in the light style,
/// or dark covers drown the title.
fn page_most(dark: bool) -> (u32, f32) {
    if dark { (60, 0.5) } else { (35, 0.43) }
}

/// The colour from the top of a page down, fading into the page's own
/// background (album pages, Favorites): full at the top, less at 240 px, gone
/// at 440 px.
pub(crate) fn page_stops(color: (u8, u8, u8), dark: bool) -> [Stop; 3] {
    let top = surface_share(rgb(color), page_most(dark).0, dark) as f32 / 100.0;
    let (r, g, b) = color;
    let [r, g, b] = [r, g, b].map(|v| f32::from(v) / 255.0);
    page_fade([r, g, b, top], dark)
}

/// The stops of a page gradient that is `top` at its top.
pub(crate) fn page_fade(top: [f32; 4], dark: bool) -> [Stop; 3] {
    let [r, g, b, alpha] = top;
    let with = |share: f32| [r, g, b, alpha * share];
    [
        Stop {
            at: 0.0,
            rgba: with(1.0),
        },
        Stop {
            at: 240.0,
            rgba: with(page_most(dark).1),
        },
        Stop {
            at: 440.0,
            rgba: [0.0; 4],
        },
    ]
}

/// The colours of the now-playing card, and of the large player.
pub(crate) struct Player {
    /// What the line and the button stand on.
    pub(crate) card: Rgb,
    /// The played part of the progress line, against the card and the rest
    /// of the line.
    pub(crate) played: Rgb,
    /// The play button's background, under its icon and against the card.
    pub(crate) button: Rgb,
}

pub(crate) fn player(color: (u8, u8, u8), dark: bool) -> Player {
    let share = surface_share(rgb(color), 30, dark);
    player_on(rgb(color), share, dark)
}

/// The large player's: its controls stand where the page's colour is half gone
/// (page_stops, over the whole height), or lower, down to the window's own. In
/// the light style the button is as strong as the played part of the line, with a
/// light icon.
pub(crate) fn large_player(color: (u8, u8, u8), dark: bool) -> Player {
    let (color, window) = (rgb(color), style(dark).window);
    let (most, middle) = page_most(dark);
    let share = (surface_share(color, most, dark) as f32 * middle) as u32;
    // The lighter end in the dark style, where the button is lighter still.
    let darker = luminance(mix(color, share, window)) < luminance(window);
    let player = player_on(color, if dark && darker { 0 } else { share }, dark);
    Player {
        button: if dark { player.button } else { player.played },
        ..player
    }
}

/// On a surface of `share` percent of the cover's colour.
fn player_on(color: Rgb, share: u32, dark: bool) -> Player {
    let card = mix(color, share, style(dark).window);
    let trough = text_on(card, TROUGH, dark);
    let text = style(dark).text;
    let most = if dark { 30 } else { 70 };
    let played = strongest(most, |share| {
        let played = mix(color, share, text);
        contrast(played, card) >= PART && contrast(played, trough) >= PART
    });
    let button = strongest(45, |share| {
        let button = mix(color, share, card);
        contrast(text_on(button, 1.0, dark), button) >= PART
    });
    let button = mix(color, button, card);
    // Too near the card to be seen: towards the text colour, only until it is.
    let button = (0..=100)
        .map(|share| mix(text, share, button))
        .find(|&button| contrast(button, card) >= BUTTON)
        .unwrap_or(button);
    Player {
        card,
        played: mix(color, played, text),
        button,
    }
}

/// The flat colour of a card (the Tuner on the Start page), under secondary
/// text and the orange year; red, green, blue and alpha from 0 to 1.
pub(crate) fn card_color(color: (u8, u8, u8), dark: bool) -> [f32; 4] {
    let (color, window) = (rgb(color), style(dark).window);
    let most = surface_share(color, if dark { 35 } else { 20 }, dark);
    let share = strongest(most, |share| {
        contrast(year_color(dark), mix(color, share, window)) >= TEXT
    });
    let (r, g, b) = mix(color, share, window);
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
}

/// "Cover Colors" in Preferences.
pub(crate) fn enabled() -> bool {
    crate::settings().boolean("cover-colors")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The colours of 26 real covers, from almost black to almost white.
    const COVERS: [(u8, u8, u8); 26] = [
        (24, 56, 134),
        (92, 135, 2),
        (47, 91, 99),
        (21, 154, 160),
        (78, 100, 50),
        (187, 191, 199),
        (189, 78, 101),
        (102, 99, 130),
        (11, 44, 8),
        (2, 191, 2),
        (114, 122, 59),
        (141, 150, 64),
        (104, 144, 210),
        (83, 219, 218),
        (212, 140, 45),
        (156, 139, 93),
        (184, 34, 29),
        (22, 121, 212),
        (124, 124, 124),
        (143, 143, 143),
        (90, 53, 31),
        (66, 65, 25),
        (208, 135, 51),
        (231, 52, 41),
        (25, 108, 37),
        (183, 171, 223),
    ];
    /// Black, white, grey, yellow, red and blue.
    const EXTREMES: [(u8, u8, u8); 6] = [
        (0, 0, 0),
        (255, 255, 255),
        (128, 128, 128),
        (255, 255, 0),
        (255, 0, 0),
        (0, 0, 255),
    ];

    /// The covers, the extremes and every colour of a coarse RGB cube.
    fn covers() -> impl Iterator<Item = (u8, u8, u8)> {
        let steps = || (0..=255u8).step_by(15);
        let cube =
            steps().flat_map(move |r| steps().flat_map(move |g| steps().map(move |b| (r, g, b))));
        COVERS.into_iter().chain(EXTREMES).chain(cube)
    }

    /// Whether secondary text reads on `surface`.
    fn text_reads(surface: Rgb, dark: bool) -> bool {
        contrast(text_on(surface, FAINT, dark), surface) >= TEXT
    }

    #[test]
    fn contrast_is_that_of_wcag() {
        let white = (255.0, 255.0, 255.0);
        for (color, expected) in [
            ((0.0, 0.0, 0.0), 21.0),
            ((119.0, 119.0, 119.0), 4.48),
            ((0.0, 0.0, 255.0), 8.59),
        ] {
            let found = contrast(color, white);
            assert!((found - expected).abs() < 0.01, "{color:?}: {found}");
        }
    }

    #[test]
    fn everything_reads_on_any_cover() {
        for (dark, cover) in [true, false]
            .into_iter()
            .flat_map(|d| covers().map(move |c| (d, c)))
        {
            let case = format!("{cover:?}, dark {dark}");
            let Player {
                card,
                played,
                button,
            } = player(cover, dark);
            assert!(text_reads(card, dark), "player: {case}");
            assert!(contrast(played, card) >= PART, "played on the card: {case}");
            let trough = text_on(card, TROUGH, dark);
            assert!(
                contrast(played, trough) >= PART,
                "played beside the rest: {case}"
            );
            assert!(
                contrast(text_on(button, 1.0, dark), button) >= PART,
                "play: {case}"
            );
            assert!(contrast(button, card) >= BUTTON, "play on the card: {case}");

            let large = large_player(cover, dark);
            let half = (page_stops(cover, dark)[1].rgba[3] * 100.0) as u32;
            let half = mix(rgb(cover), half, style(dark).window);
            for under in [half, style(dark).window] {
                let case = format!("large player on {under:?}: {case}");
                assert!(text_reads(under, dark), "{case}");
                assert!(contrast(large.played, under) >= PART, "played: {case}");
                // In the light style as strong as the line.
                let button = if dark { BUTTON } else { PART };
                assert!(contrast(large.button, under) >= button, "play: {case}");
            }
            let icon = if dark {
                text_on(large.button, 1.0, dark)
            } else {
                (255.0, 255.0, 255.0)
            };
            assert!(contrast(icon, large.button) >= PART, "play icon: {case}");

            let [r, g, b, _] = card_color(cover, dark).map(|v| (f64::from(v) * 255.0).round());
            assert!(text_reads((r, g, b), dark), "Tuner: {case}");
            assert!(
                contrast(year_color(dark), (r, g, b)) >= TEXT,
                "year: {case}"
            );

            let top = (page_stops(cover, dark)[0].rgba[3] * 100.0).round() as u32;
            let page = mix(rgb(cover), top, style(dark).window);
            assert!(text_reads(page, dark), "page: {case}");
        }
    }

    #[test]
    fn both_stars_read_on_any_cover() {
        // Full or an outline, a star is drawn in the text colour, whole.
        let outline = include_str!("../../data/icons/vumi-star-outline-symbolic.svg");
        assert!(!outline.contains("opacity"), "the outline is see-through");
        for rule in include_str!("style.css").split('}') {
            let (selector, body) = rule.rsplit_once('{').unwrap_or_default();
            let colored = body.lines().any(|line| line.trim().starts_with("color:"));
            assert!(!(selector.contains("star") && colored), "{selector}");
        }
        for (dark, cover) in [true, false]
            .into_iter()
            .flat_map(|d| covers().map(move |c| (d, c)))
        {
            let top = (page_stops(cover, dark)[0].rgba[3] * 100.0).round() as u32;
            let page = mix(rgb(cover), top, style(dark).window);
            // The rows of tracks lie on cards of their own, without the colour.
            let white = (255.0, 255.0, 255.0);
            let row = blend(white, if dark { 0.08 } else { 1.0 }, style(dark).window);
            for (place, surface) in [
                ("player", player(cover, dark).card),
                ("page", page),
                ("row", row),
            ] {
                assert!(
                    contrast(text_on(surface, 1.0, dark), surface) >= PART,
                    "{place}: {cover:?}, dark {dark}"
                );
            }
        }
    }

    #[test]
    fn a_cover_that_reads_keeps_its_full_share() {
        // The cover of Travel, a strong red.
        let red = (231, 52, 41);
        assert_eq!(page_stops(red, true)[0].rgba[3], 0.6);
        assert_eq!(page_stops(red, false)[0].rgba[3], 0.35);
        assert_eq!(player(red, false).card, mix(rgb(red), 30, LIGHT.window));
        assert_eq!(player(red, true).card, mix(rgb(red), 30, DARK.window));
    }

    #[test]
    fn a_play_button_seen_on_the_card_stays_as_it_is() {
        for (dark, cover) in [(true, (231, 52, 41)), (false, (25, 108, 37))] {
            let Player { card, button, .. } = player(cover, dark);
            assert_eq!(button, mix(rgb(cover), 45, card));
        }
    }

    #[test]
    fn a_play_button_lost_on_the_card_moves_away_from_it() {
        // An almost black cover in the dark style, a light one in the light.
        let Player { card, button, .. } = player((11, 44, 8), true);
        assert!(luminance(button) > luminance(card));
        assert!(button.1 > button.0 && button.1 > button.2, "still green");
        let Player { card, button, .. } = player((83, 219, 218), false);
        assert!(luminance(button) < luminance(card));
        assert!(button.0 < button.1 && button.0 < button.2, "still cyan");
    }

    #[test]
    fn the_page_fades_from_the_cover_colour_to_nothing() {
        for dark in [true, false] {
            let [top, middle, end] = page_stops((255, 0, 51), dark);
            assert_eq!([top.at, middle.at, end.at], [0.0, 240.0, 440.0]);
            assert!(top.rgba[3] > middle.rgba[3] && middle.rgba[3] > 0.0);
            assert_eq!(end.rgba, [0.0; 4], "transparent at the end");
        }
    }
}
