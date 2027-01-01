/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The colors the browser's own parts can have instead of the system's.

use serde::{Deserialize, Serialize};

/// A color without transparency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// A color written as `#rrggbb`, with or without the `#`, in either case.
    pub fn parse(text: &str) -> Option<Rgb> {
        let text = text.trim();
        let digits = text.strip_prefix('#').unwrap_or(text);
        if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let part = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
        Some(Rgb(part(0)?, part(2)?, part(4)?))
    }

    /// The color written as `#RRGGBB`.
    pub fn hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.0, self.1, self.2)
    }

    /// How far apart two colors are to the eye, from 1 for none to 21 for black on white, as
    /// WCAG measures it.
    pub fn contrast(self, other: Rgb) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// This color, or, when it is too close to `background`, this color moved just far enough
    /// toward black or white to have a contrast of `wanted` with it, or as much as either has.
    pub fn legible_on(self, background: Rgb, wanted: f64) -> Rgb {
        if self.contrast(background) >= wanted {
            return self;
        }
        let (black, white) = (Rgb(0, 0, 0), Rgb(255, 255, 255));
        let target = match black.contrast(background) > white.contrast(background) {
            true => black,
            false => white,
        };
        (1..=100)
            .map(|step| target.over(self, f64::from(step) / 100.0))
            .find(|color| color.contrast(background) >= wanted)
            .unwrap_or(target)
    }

    /// This color drawn at `alpha` over `below`.
    pub fn over(self, below: Rgb, alpha: f64) -> Rgb {
        let mix = |top: u8, bottom: u8| {
            (f64::from(top) * alpha + f64::from(bottom) * (1.0 - alpha)).round() as u8
        };
        Rgb(
            mix(self.0, below.0),
            mix(self.1, below.1),
            mix(self.2, below.2),
        )
    }

    /// This color made brighter, with its hue kept for as long as it can be, until it has a
    /// contrast of `wanted` with `background`.
    fn brighter_on(self, background: Rgb, wanted: f64) -> Rgb {
        let most = f64::from(self.0.max(self.1).max(self.2).max(1));
        let scaled = |to: f64| {
            let part = |part: u8| (f64::from(part) * to / most).round() as u8;
            Rgb(part(self.0), part(self.1), part(self.2))
        };
        (most as u8..=255)
            .map(|to| scaled(f64::from(to)))
            .find(|color| color.contrast(background) >= wanted)
            .unwrap_or_else(|| scaled(255.0).legible_on(background, wanted))
    }

    /// How bright the color looks, from 0 for black to 1 for white.
    fn luminance(self) -> f64 {
        let linear = |part: u8| {
            let part = f64::from(part) / 255.0;
            match part <= 0.04045 {
                true => part / 12.92,
                false => ((part + 0.055) / 1.055).powf(2.4),
            }
        };
        0.2126 * linear(self.0) + 0.7152 * linear(self.1) + 0.0722 * linear(self.2)
    }
}

/// The three colors of a theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colors {
    pub background: Rgb,
    pub foreground: Rgb,
    pub accent: Rgb,
}

/// The least contrast that text has with what it is on: WCAG's level for ordinary text, 4.5,
/// and a little more, so that smoothing the edges of small text never takes it below.
pub const LEGIBLE: f64 = 4.8;
/// The least contrast that lines and other shapes that matter have: WCAG's 3:1.
pub const VISIBLE: f64 = 3.0;
/// The contrast of the shape behind the selected row where the accent is too dark to show. Not
/// more, as the text on it has to stay legible.
const SELECTED: f64 = 1.35;

impl Colors {
    /// The color of text: the foreground, or, when that is too close to the background to read,
    /// the foreground moved just far enough toward black or white.
    pub fn text(&self) -> Rgb {
        self.foreground.legible_on(self.background, LEGIBLE)
    }

    /// The opacity for text that says less, at least `wanted` and as much more as it takes to
    /// stay legible.
    pub fn text_alpha(&self, wanted: f64) -> f64 {
        let text = self.text();
        (0..=100)
            .map(|step| wanted + (1.0 - wanted) * f64::from(step) / 100.0)
            .find(|alpha| text.over(self.background, *alpha).contrast(self.background) >= LEGIBLE)
            .unwrap_or(1.0)
    }

    /// The color of text that the accent marks, such as headings: the accent, moved toward
    /// black or white as far as it takes to be legible on the background.
    pub fn accent_text(&self) -> Rgb {
        self.accent.legible_on(self.background, LEGIBLE)
    }

    /// The color of lines and of the insertion point that the accent marks: the accent, moved
    /// as far as it takes to stand out as much as WCAG asks of such things.
    pub fn accent_line(&self) -> Rgb {
        self.accent.legible_on(self.background, VISIBLE)
    }

    /// The color of the shape behind the selected row, and its opacity: the accent, let through.
    /// Where that all but disappears into a dark background, as a dark accent does, it is the
    /// accent made brighter instead, or the background, if the accent is darker still.
    pub fn selection(&self) -> (Rgb, f64) {
        const ALPHA: f64 = 0.3;
        if !self.hides_selection() {
            return (self.accent, ALPHA);
        }
        let color = match self.accent.luminance() > self.background.luminance() {
            true => self.accent,
            false => self.background,
        };
        (color.brighter_on(self.background, SELECTED), 1.0)
    }

    /// The color of a line around the selected row, where its shape alone says too little.
    pub fn selection_line(&self) -> Option<Rgb> {
        self.hides_selection()
            .then(|| self.selection().0.legible_on(self.background, VISIBLE))
    }

    /// The color of text on the selected row, where that is not the color of other text: the
    /// text, moved as far as it takes to stay legible on a shape made brighter.
    pub fn selection_text(&self) -> Option<Rgb> {
        let text = self.text();
        let (shape, _) = self.selection();
        (self.hides_selection() && text.contrast(shape) < LEGIBLE)
            .then(|| text.legible_on(shape, LEGIBLE))
    }

    /// Whether the accent, let through, cannot be told from a dark background.
    fn hides_selection(&self) -> bool {
        let is_dark = Rgb(255, 255, 255).contrast(self.background)
            > Rgb(0, 0, 0).contrast(self.background);
        let shape = self.accent.over(self.background, 0.3);
        is_dark && shape.contrast(self.background) < 1.1
    }

    /// Whether the theme has light text on a darker background, so that system controls
    /// should look as they do in dark mode.
    pub fn is_dark(&self) -> bool {
        self.foreground.luminance() > self.background.luminance()
    }
}

/// The colors of a theme the user made, as `#RRGGBB`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct CustomTheme {
    pub background: String,
    pub foreground: String,
    pub accent: String,
}

/// The name of the theme with the system's colors.
pub const DEFAULT_THEME: &str = "Default";
/// The name of the theme the user made.
pub const CUSTOM_THEME: &str = "Custom";

/// The themes to choose from besides the default and custom ones: their names, and their
/// background, foreground and accent colors.
pub const THEMES: &[(&str, [&str; 3])] = &[
    ("Warm Clay", ["#442f29", "#e7e0de", "#7ebab5"]),
    ("Academic", ["#0400A6", "#F5BE41", "#FFFFFF"]),
    ("Red and Pink", ["#CC2B1D", "#F4B9C1", "#FFFFFF"]),
    ("Green", ["#4AA43C", "#000000", "#CC2B1D"]),
    ("UPS", ["#734214", "#F2A93B", "#FFFFFF"]),
    ("Johanna", ["#D6FEFD", "#4956E9", "#3246C1"]),
    ("Robbie", ["#4AA43C", "#F5BE41", "#CC2B1D"]),
    ("Iris", ["#DE34BC", "#1411E8", "#F7F753"]),
    ("Fiona", ["#353D30", "#9EADCF", "#D74528"]),
    ("Will", ["#BE2B20", "#171712", "#86AC35"]),
    ("Jennie", ["#000000", "#FFFFFF", "#CE3160"]),
    ("Michael", ["#FFFFFF", "#0400A6", "#CC2B1D"]),
    ("Peter", ["#5CC9A5", "#D32DDF", "#FFFF7F"]),
    ("Violette", ["#000000", "#CC2B1D", "#00007A"]),
    ("Calloway", ["#4983C9", "#CC2B1D", "#F5BE41"]),
    ("Donut", ["#FFFFFF", "#ED7138", "#5F3A1F"]),
    ("Cameron", ["#EFEAD8", "#F6C543", "#000000"]),
    ("Dakota", ["#18013C", "#B9FD4F", "#000000"]),
    ("Caroline", ["#80271B", "#D0CCDB", "#F4EDF0"]),
    ("Blake", ["#6A4F3A", "#8EFC5B", "#EB489E"]),
    // For the night: little light, and hardly any of it blue.
    ("Amber", ["#1F1510", "#DDB07C", "#D98032"]),
];

impl Colors {
    /// The colors of one of [`THEMES`].
    pub fn named(name: &str) -> Option<Colors> {
        let (_, [background, foreground, accent]) =
            THEMES.iter().find(|(theme, _)| *theme == name)?;
        Some(Colors {
            background: Rgb::parse(background)?,
            foreground: Rgb::parse(foreground)?,
            accent: Rgb::parse(accent)?,
        })
    }
}

/// A custom theme that was given a name, to choose it again.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct SavedTheme {
    /// What stays the same when the theme is renamed, on all of a person's Macs. It starts with
    /// when the theme was made, so that sorting by it keeps themes in that order.
    pub id: String,
    pub name: String,
    pub colors: CustomTheme,
}

/// The longest that the name of a saved theme gets, in characters.
const LONGEST_NAME: usize = 40;

impl CustomTheme {
    /// The colors, if all three are written right.
    pub fn colors(&self) -> Option<Colors> {
        Some(Colors {
            background: Rgb::parse(&self.background)?,
            foreground: Rgb::parse(&self.foreground)?,
            accent: Rgb::parse(&self.accent)?,
        })
    }

    pub fn new(colors: Colors) -> CustomTheme {
        CustomTheme {
            background: colors.background.hex(),
            foreground: colors.foreground.hex(),
            accent: colors.accent.hex(),
        }
    }
}

/// A name for a saved theme from what was typed, which no built-in theme and none of `taken` has,
/// whatever the case of the letters: a number is added where it takes one.
pub(crate) fn free_name<'a>(typed: &str, taken: impl Iterator<Item = &'a str> + Clone) -> String {
    let words: String = typed
        .chars()
        .map(|char| if char.is_control() { ' ' } else { char })
        .collect();
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = words.chars().take(LONGEST_NAME).collect();
    let name = match name.trim() {
        "" => "My Theme",
        name => name,
    };
    let is_taken = |name: &str| {
        [DEFAULT_THEME, CUSTOM_THEME]
            .into_iter()
            .chain(THEMES.iter().map(|(name, _)| *name))
            .chain(taken.clone())
            .any(|other| other.to_lowercase() == name.to_lowercase())
    };
    std::iter::once(name.to_owned())
        .chain((2..).map(|number| format!("{name} {number}")))
        .find(|name| !is_taken(name))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_colors() {
        assert_eq!(Rgb::parse("#442f29"), Some(Rgb(0x44, 0x2f, 0x29)));
        assert_eq!(Rgb::parse("0400A6"), Some(Rgb(0x04, 0x00, 0xa6)));
        assert_eq!(Rgb::parse(" #FFFFFF "), Some(Rgb(255, 255, 255)));
        for wrong in [
            "", "#fff", "#12345", "#1234567", "#gg0000", "#+10000", "#é0000",
        ] {
            assert_eq!(Rgb::parse(wrong), None, "{wrong}");
        }
        assert_eq!(Rgb(0x44, 0x2f, 0x29).hex(), "#442F29");
    }

    #[test]
    fn tells_dark_themes_from_light_ones() {
        let colors = |name: &str| {
            let (_, [background, foreground, accent]) =
                THEMES.iter().find(|(theme, _)| *theme == name).unwrap();
            Colors {
                background: Rgb::parse(background).unwrap(),
                foreground: Rgb::parse(foreground).unwrap(),
                accent: Rgb::parse(accent).unwrap(),
            }
        };
        // Light text on a dark background, even a bright one.
        for dark in ["Warm Clay", "Academic", "Robbie", "Dakota", "Jennie"] {
            assert!(colors(dark).is_dark(), "{dark}");
        }
        // Dark text, even on a green one.
        for light in ["Green", "Johanna", "Michael", "Cameron", "Peter", "Will"] {
            assert!(!colors(light).is_dark(), "{light}");
        }
    }

    #[test]
    fn has_the_themes_of_the_list() {
        assert_eq!(THEMES.len(), 21);
        assert_eq!(THEMES[0], ("Warm Clay", ["#442f29", "#e7e0de", "#7ebab5"]));
        assert_eq!(THEMES[19], ("Blake", ["#6A4F3A", "#8EFC5B", "#EB489E"]));
        assert!(Colors::named("Cameron").is_some());
        assert!(Colors::named("Camron").is_none());
        assert!(Colors::named("Ben").is_none());
        for (name, colors) in THEMES {
            assert!(
                colors.iter().all(|color| Rgb::parse(color).is_some()),
                "{name}"
            );
            assert!(![DEFAULT_THEME, CUSTOM_THEME].contains(name));
        }
    }

    fn every_theme() -> Vec<(String, Colors)> {
        let mut themes: Vec<_> = THEMES
            .iter()
            .map(|(name, _)| (name.to_string(), Colors::named(name).unwrap()))
            .collect();
        for (background, foreground) in [
            ("#FFFFFF", "#FFFFFF"),
            ("#000000", "#000000"),
            ("#777777", "#808080"),
            ("#FFFF00", "#FFFFFF"),
        ] {
            let colors = Colors {
                background: Rgb::parse(background).unwrap(),
                foreground: Rgb::parse(foreground).unwrap(),
                accent: Rgb(0, 0, 0),
            };
            themes.push((format!("{background} {foreground}"), colors));
        }
        themes
    }

    #[test]
    fn text_is_legible_in_every_theme() {
        for (name, colors) in every_theme() {
            let text = colors.text();
            // Black or white, whichever stands out more, is the most any text can do.
            let best = Rgb(0, 0, 0)
                .contrast(colors.background)
                .max(Rgb(255, 255, 255).contrast(colors.background));
            let legible = LEGIBLE.min(best);
            assert!(
                text.contrast(colors.background) >= legible,
                "{name}: {:.2}",
                text.contrast(colors.background)
            );
            let dim = text.over(colors.background, colors.text_alpha(0.65));
            assert!(
                dim.contrast(colors.background) >= legible,
                "{name} dim: {:.2}",
                dim.contrast(colors.background)
            );
        }
    }

    #[test]
    fn legible_text_keeps_the_colors_of_the_theme() {
        let warm_clay = Colors::named("Warm Clay").unwrap();
        assert_eq!(warm_clay.text(), warm_clay.foreground);
        assert_eq!(warm_clay.text_alpha(0.65), 0.65);
    }


    #[test]
    fn selection_shows_in_every_theme() {
        for (name, _) in THEMES {
            let colors = Colors::named(name).unwrap();
            let (color, alpha) = colors.selection();
            let shape = color.over(colors.background, alpha);
            let contrast = shape.contrast(colors.background);
            assert!(contrast >= 1.1, "{name}: {contrast:.2}");
            // Only the themes whose accent does not show get another color.
            let is_changed = ["Violette", "Dakota"].contains(name);
            assert_eq!((color, alpha) != (colors.accent, 0.3), is_changed, "{name}");
            assert_eq!(colors.selection_line().is_some(), is_changed, "{name}");
        }
        // Red on the brighter blue needs to be lighter, but green on purple does not.
        let violette = Colors::named("Violette").unwrap();
        let text = violette.selection_text().unwrap();
        assert!(text.contrast(violette.selection().0) >= LEGIBLE);
        assert_eq!(Colors::named("Dakota").unwrap().selection_text(), None);
        // Still Violette's blue, and Dakota's purple.
        let (blue, _) = Colors::named("Violette").unwrap().selection();
        assert!(blue.0 == 0 && blue.1 == 0 && blue.2 >= 0x7a, "{blue:?}");
        let (purple, _) = Colors::named("Dakota").unwrap().selection();
        assert!(purple.2 > purple.0 && purple.0 > purple.1, "{purple:?}");
    }

    #[test]
    fn uses_the_accent_where_it_stands_out_enough() {
        // Warm Clay's teal on dark brown is legible as it is.
        let warm_clay = Colors::named("Warm Clay").unwrap();
        assert_eq!(warm_clay.accent_text(), warm_clay.accent);
        for (name, colors) in every_theme() {
            let best = Rgb(0, 0, 0)
                .contrast(colors.background)
                .max(Rgb(255, 255, 255).contrast(colors.background));
            let text = colors.accent_text().contrast(colors.background);
            let line = colors.accent_line().contrast(colors.background);
            assert!(text >= LEGIBLE.min(best), "{name} text: {text:.2}");
            assert!(line >= VISIBLE.min(best), "{name} line: {line:.2}");
        }
        // A purple too dark for a dark background is made lighter, not given up.
        let purple = Rgb(0x9a, 0x55, 0xa3).legible_on(Rgb(0x2e, 0x2e, 0x2d), LEGIBLE);
        assert!(purple.0 > 0x9a && purple.2 > purple.1);
    }

}
