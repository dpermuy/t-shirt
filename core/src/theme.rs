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

impl Colors {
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
    ("Soft white", ["#FBFAF6", "#E6FEFF", "#F4B9C1"]),
    ("UPS", ["#734214", "#F2A93B", "#FFFFFF"]),
    ("Johanna", ["#D6FEFD", "#4956E9", "#3246C1"]),
    ("Robbie", ["#4AA43C", "#F5BE41", "#CC2B1D"]),
    ("Iris", ["#DE34BC", "#1411E8", "#F7F753"]),
    ("Ben", ["#000000", "#2D4B6D", "#4983C9"]),
    ("Fiona", ["#353D30", "#9EADCF", "#D74528"]),
    ("Will", ["#BE2B20", "#171712", "#86AC35"]),
    ("Jennie", ["#000000", "#FFFFFF", "#CE3160"]),
    ("Michael", ["#FFFFFF", "#0400A6", "#CC2B1D"]),
    ("Rich", ["#CC2B1D", "#F5BE41", "#CC2B1D"]),
    ("Peter", ["#5CC9A5", "#D32DDF", "#FFFF7F"]),
    ("Violette", ["#000000", "#CC2B1D", "#00007A"]),
    ("Bible", ["#C9C9C9", "#FCEFDF", "#FBE9EA"]),
    ("Calloway", ["#4983C9", "#CC2B1D", "#F5BE41"]),
    ("Donut", ["#FFFFFF", "#ED7138", "#5F3A1F"]),
    ("Camron", ["#EFEAD8", "#F6C543", "#000000"]),
    ("Dakota", ["#18013C", "#B9FD4F", "#000000"]),
    ("Caroline", ["#80271B", "#D0CCDB", "#F4EDF0"]),
    ("Blake", ["#6A4F3A", "#8EFC5B", "#EB489E"]),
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
        for dark in ["Warm Clay", "Academic", "Robbie", "Ben", "Dakota", "Jennie"] {
            assert!(colors(dark).is_dark(), "{dark}");
        }
        // Dark text, even on a green one.
        for light in ["Green", "Johanna", "Michael", "Camron", "Peter", "Will"] {
            assert!(!colors(light).is_dark(), "{light}");
        }
    }

    #[test]
    fn has_the_themes_of_the_list() {
        assert_eq!(THEMES.len(), 24);
        assert_eq!(THEMES[0], ("Warm Clay", ["#442f29", "#e7e0de", "#7ebab5"]));
        assert_eq!(THEMES[23], ("Blake", ["#6A4F3A", "#8EFC5B", "#EB489E"]));
        for (name, colors) in THEMES {
            assert!(
                colors.iter().all(|color| Rgb::parse(color).is_some()),
                "{name}"
            );
            assert!(![DEFAULT_THEME, CUSTOM_THEME].contains(name));
        }
    }
}
