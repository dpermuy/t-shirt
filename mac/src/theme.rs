/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The colors of the browser's own parts. Each is a color that asks the chosen theme what it is
//! whenever it is drawn, so that views keep it and only need to be drawn again when the theme
//! changes. With no theme, each is the system color it stands in for.

use std::cell::{Cell, OnceCell};
use std::ptr::NonNull;

use block2::RcBlock;
use linktree::theme::{Colors, Rgb};
use objc2::rc::Retained;
use objc2_app_kit::{NSAppearance, NSColor};
use objc2_foundation::NSString;

thread_local! {
    static CURRENT: Cell<Option<Colors>> = const { Cell::new(None) };
}

/// The theme whose colors to draw with, or none for the system's.
pub fn set(colors: Option<Colors>) {
    CURRENT.set(colors);
}

pub fn ns_color(color: Rgb, alpha: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(
        f64::from(color.0) / 255.0,
        f64::from(color.1) / 255.0,
        f64::from(color.2) / 255.0,
        alpha,
    )
}

/// A color as it is drawn now, in the appearance being drawn.
fn rgb_of(color: &NSColor) -> Option<Rgb> {
    let color = color.colorUsingColorSpace(&objc2_app_kit::NSColorSpace::sRGBColorSpace())?;
    let part = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(Rgb(
        part(color.redComponent()),
        part(color.greenComponent()),
        part(color.blueComponent()),
    ))
}

/// The system's accent color, made lighter or darker as far as it takes to have a contrast of
/// `wanted` with the window's background. The sidebar's material lets some of what is behind
/// it through, so the background is taken to be a little nearer the text than the window's.
fn system_accent(wanted: f64) -> Retained<NSColor> {
    let accent = NSColor::controlAccentColor();
    let colors = (
        rgb_of(&accent),
        rgb_of(&NSColor::windowBackgroundColor()),
        rgb_of(&NSColor::labelColor()),
    );
    match colors {
        (Some(color), Some(window), Some(text)) => {
            let behind = text.over(window, 0.12);
            let color = color.legible_on(window, wanted).legible_on(behind, wanted);
            ns_color(color, 1.0)
        },
        _ => accent,
    }
}

/// The color of one part, by name, made once.
fn dynamic(
    cache: &'static std::thread::LocalKey<OnceCell<Retained<NSColor>>>,
    name: &str,
    themed: fn(Colors) -> Retained<NSColor>,
    system: fn() -> Retained<NSColor>,
) -> Retained<NSColor> {
    cache.with(|cell| {
        cell.get_or_init(|| {
            let provider = RcBlock::new(move |_: NonNull<NSAppearance>| {
                let color = match CURRENT.get() {
                    Some(colors) => themed(colors),
                    None => system(),
                };
                NonNull::new(Retained::autorelease_return(color)).expect("A color is never null")
            });
            // SAFETY: The block always returns a color.
            unsafe {
                NSColor::colorWithName_dynamicProvider(
                    Some(&NSString::from_str(&format!("T-Shirt {name}"))),
                    &provider,
                )
            }
        })
        .clone()
    })
}

macro_rules! part {
    ($(#[$doc:meta])* $function:ident, $themed:expr, $system:expr) => {
        $(#[$doc])*
        pub fn $function() -> Retained<NSColor> {
            thread_local! {
                static COLOR: OnceCell<Retained<NSColor>> = const { OnceCell::new() };
            }
            dynamic(&COLOR, stringify!($function), $themed, $system)
        }
    };
}

part!(
    /// What the sidebar and the space around pages are filled with. With no theme, the window
    /// shows the system's material instead.
    background,
    |colors| ns_color(colors.background, 1.0),
    NSColor::windowBackgroundColor
);
/// What [`background`] is now, and `opacity` of it. It does not follow the theme.
pub fn background_with(opacity: f64) -> Retained<NSColor> {
    match CURRENT.get() {
        Some(colors) => ns_color(colors.background, opacity),
        None => NSColor::windowBackgroundColor().colorWithAlphaComponent(opacity),
    }
}

part!(
    /// Text and symbols, legible on the background whatever the theme.
    foreground,
    |colors| ns_color(colors.text(), 1.0),
    NSColor::labelColor
);
part!(
    /// The line between the sidebar and what it shows.
    separator,
    |colors| ns_color(colors.text(), 0.22),
    NSColor::separatorColor
);
part!(
    /// Large text, such as the titles of notes: the theme's own foreground, as it was chosen,
    /// even where small text needs a color nearer black or white to be read.
    display,
    |colors| ns_color(colors.foreground, 1.0),
    NSColor::labelColor
);
part!(
    /// Text and symbols that say less, still legible.
    secondary,
    |colors| ns_color(colors.text(), colors.text_alpha(0.65)),
    // The system's own is too faint on the sidebar, at about 3:1.
    || NSColor::labelColor().colorWithAlphaComponent(0.66)
);
part!(
    /// Lines and shapes that say the least, such as dividers. Never text, which it would make
    /// too faint to read.
    tertiary,
    |colors| ns_color(colors.text(), 0.42),
    NSColor::tertiaryLabelColor
);
part!(
    /// What is on or chosen, such as the button of the open panel.
    accent,
    |colors| ns_color(colors.accent, 1.0),
    NSColor::controlAccentColor
);
part!(
    /// Text that the accent marks, such as the headings of the start page, where the accent is
    /// legible.
    accent_text,
    |colors| ns_color(colors.accent_text(), 1.0),
    || system_accent(linktree::theme::LEGIBLE)
);
part!(
    /// Lines and the insertion point that the accent marks, where it stands out enough.
    accent_line,
    |colors| ns_color(colors.accent_line(), 1.0),
    || system_accent(linktree::theme::VISIBLE)
);
part!(
    /// The shape behind the selected row.
    selection,
    |colors| {
        let (color, alpha) = colors.selection();
        ns_color(color, alpha)
    },
    // The system's accent, as the themes use theirs.
    || NSColor::controlAccentColor().colorWithAlphaComponent(0.3)
);
part!(
    /// The line around the selected row, in themes whose accent is too dark to show without it.
    selection_line,
    |colors| match colors.selection_line() {
        Some(color) => ns_color(color, 1.0),
        None => NSColor::clearColor(),
    },
    NSColor::clearColor
);
part!(
    /// Text on the selected row.
    selection_text,
    |colors| ns_color(colors.selection_text().unwrap_or(colors.text()), 1.0),
    NSColor::labelColor
);
part!(
    /// Text and symbols on the selected row that say less.
    selection_secondary,
    |colors| match colors.selection_text() {
        Some(color) => ns_color(color, 1.0),
        None => ns_color(colors.text(), colors.text_alpha(0.65)),
    },
    || NSColor::labelColor().colorWithAlphaComponent(0.66)
);
part!(
    /// The surface behind things that belong together, just apart from the page.
    tray,
    |colors| ns_color(colors.text(), 0.045),
    || NSColor::labelColor().colorWithAlphaComponent(0.04)
);
part!(
    /// The shape behind the chosen one of a few, where the accent would say too much.
    chosen,
    |colors| ns_color(colors.text(), 0.13),
    || NSColor::labelColor().colorWithAlphaComponent(0.1)
);
part!(
    /// The shape behind a row the pointer is on.
    hover,
    |colors| ns_color(colors.foreground, 0.08),
    || NSColor::labelColor().colorWithAlphaComponent(0.06)
);
