//! Tints from the dominant colour of an album cover: the colour itself
//! (dominant_color), the colours the pages and cards draw themselves
//! (page_stops, card_color; tint_layer.rs), and the now-playing card's style
//! rule (Dynamic). The rule follows the style the app shows through
//! Adwaita's own colours, so one rule fits light and dark.

use gtk::gdk;
use gtk::prelude::*;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeMap;

thread_local! {
    /// One app-wide stylesheet holding the rules of all tinted widgets alive now.
    static PROVIDER: OnceCell<gtk::CssProvider> = const { OnceCell::new() };
    static RULES: RefCell<BTreeMap<u64, Rule>> = const { RefCell::new(BTreeMap::new()) };
    static NEXT_ID: Cell<u64> = const { Cell::new(0) };
}

/// The cover colour of one tinted widget and the style class it is drawn for.
struct Rule {
    class: String,
    color: (u8, u8, u8),
}

fn next_id() -> u64 {
    NEXT_ID.with(|next| {
        let id = next.get();
        next.set(id + 1);
        id
    })
}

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

type Rgb = (f64, f64, f64);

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
/// The unplayed part of the progress line (style.css: .now-playing-progress).
const TROUGH: f64 = 0.15;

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

/// The colour from the top of a page down, fading into the page's own
/// background (album pages, Favorites): full at the top, less at 240 px, gone
/// at 440 px. Softer in the light style, or dark covers drown the title.
pub(crate) fn page_stops(color: (u8, u8, u8), dark: bool) -> [Stop; 3] {
    let (most, middle) = if dark { (60, 0.5) } else { (35, 0.43) };
    let top = surface_share(rgb(color), most, dark) as f32 / 100.0;
    let (r, g, b) = color;
    let with = |alpha: f32| {
        [
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            alpha,
        ]
    };
    [
        Stop {
            at: 0.0,
            rgba: with(top),
        },
        Stop {
            at: 240.0,
            rgba: with(top * middle),
        },
        Stop {
            at: 440.0,
            rgba: [0.0; 4],
        },
    ]
}

/// The colours of the now-playing card.
struct Player {
    card: Rgb,
    /// The played part of the progress line, against the card and the rest
    /// of the line.
    played: Rgb,
    /// The play button's background, under its icon and against the card.
    button: Rgb,
}

fn player(color: Rgb, dark: bool) -> Player {
    let card = mix(color, surface_share(color, 30, dark), style(dark).window);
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

/// The now-playing card in the cover's colour.
fn card_rule(class: &str, color: (u8, u8, u8), dark: bool) -> String {
    let player = player(rgb(color), dark);
    let css = |(r, g, b): Rgb| format!("rgb({r:.0} {g:.0} {b:.0})");
    let (card, played, button) = (css(player.card), css(player.played), css(player.button));
    // Two classes, so these win over the plain .now-playing-card rules.
    [
        format!(".now-playing-card.{class} {{ background-color: {card}; }}"),
        format!(".now-playing-card.{class} .now-playing-progress highlight {{ background-color: {played}; }}"),
        format!(".now-playing-card.{class} .now-playing-play {{ background-color: {button}; }}"),
    ]
    .join("\n")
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
    use gtk::gio::prelude::*;
    crate::settings().boolean("cover-colors")
}

/// Loads the rules, or none when cover colours are off. The rules are kept
/// either way, so turning the option back on shows them again at once.
pub(crate) fn reload() {
    let dark = adw::StyleManager::default().is_dark();
    let css = if enabled() {
        RULES.with(|rules| {
            rules
                .borrow()
                .values()
                .map(|rule| card_rule(&rule.class, rule.color, dark))
                .collect::<Vec<_>>()
                .join("\n")
        })
    } else {
        String::new()
    };
    PROVIDER.with(|cell| {
        let provider = cell.get_or_init(|| {
            let provider = gtk::CssProvider::new();
            if let Some(display) = gdk::Display::default() {
                gtk::style_context_add_provider_for_display(
                    &display,
                    &provider,
                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
                );
            }
            provider
        });
        provider.load_from_string(&css);
    });
}

/// A style class whose colour can change over time (the now-playing card): the
/// widget keeps one class and its rule is rewritten.
pub struct Dynamic {
    id: u64,
    class: String,
}

impl Dynamic {
    pub(crate) fn new() -> Self {
        let id = next_id();
        Self {
            id,
            class: format!("dynamic-tint-{id}"),
        }
    }

    pub(crate) fn class(&self) -> &str {
        &self.class
    }

    /// The now-playing card in the cover's colour (card_rule).
    pub(crate) fn set_solid(&self, color: (u8, u8, u8)) {
        let class = self.class.clone();
        RULES.with(|rules| rules.borrow_mut().insert(self.id, Rule { class, color }));
        reload();
    }

    /// Back to the default colours (no cover).
    pub(crate) fn clear(&self) {
        RULES.with(|rules| rules.borrow_mut().remove(&self.id));
        reload();
    }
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
            } = player(rgb(cover), dark);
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
                ("player", player(rgb(cover), dark).card),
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
        assert_eq!(
            player(rgb(red), false).card,
            mix(rgb(red), 30, LIGHT.window)
        );
        assert_eq!(player(rgb(red), true).card, mix(rgb(red), 30, DARK.window));
    }

    #[test]
    fn a_play_button_seen_on_the_card_stays_as_it_is() {
        for (dark, cover) in [(true, (231, 52, 41)), (false, (25, 108, 37))] {
            let Player { card, button, .. } = player(rgb(cover), dark);
            assert_eq!(button, mix(rgb(cover), 45, card));
        }
    }

    #[test]
    fn a_play_button_lost_on_the_card_moves_away_from_it() {
        // An almost black cover in the dark style, a light one in the light.
        let Player { card, button, .. } = player(rgb((11, 44, 8)), true);
        assert!(luminance(button) > luminance(card));
        assert!(button.1 > button.0 && button.1 > button.2, "still green");
        let Player { card, button, .. } = player(rgb((83, 219, 218)), false);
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
