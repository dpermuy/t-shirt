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
part!(
    /// Text and symbols, legible on the background whatever the theme.
    foreground,
    |colors| ns_color(colors.text(), 1.0),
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
    /// The shape behind the selected row.
    selection,
    |colors| ns_color(colors.accent, 0.3),
    || NSColor::labelColor().colorWithAlphaComponent(0.11)
);
part!(
    /// The shape behind a row the pointer is on.
    hover,
    |colors| ns_color(colors.foreground, 0.08),
    || NSColor::labelColor().colorWithAlphaComponent(0.06)
);
