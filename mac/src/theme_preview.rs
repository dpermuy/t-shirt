/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Pictures of how the window looks in a theme: small ones to choose a theme from, and a large
//! one that follows a custom theme while it is made.

use std::cell::Cell;

use linktree::theme::{Colors, Rgb};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAttributedStringNSStringDrawing, NSBezierPath, NSColor, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSGradient, NSGraphicsContext, NSImage, NSView,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSDictionary, NSRect, NSSize, NSString,
};

use crate::theme::ns_color;
use crate::ui::{self, rect};

/// How a window looks.
#[derive(Clone, Copy)]
pub struct Look {
    /// The colors of the theme, or none for the system's.
    pub colors: Option<Colors>,
    /// How opaque the window is, from 0 to 1.
    pub opacity: f64,
    /// Whether notes and the like let through what is behind the window too.
    pub is_page_see_through: bool,
}

fn rounded(frame: NSRect, radius: f64) -> Retained<NSBezierPath> {
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(frame, radius, radius)
}

/// Something colorful to stand for the desktop, so that transparency shows.
fn draw_desktop(frame: NSRect, radius: f64) {
    let colors = [
        Rgb(0xe8, 0x9b, 0x62),
        Rgb(0xb4, 0x5a, 0x8c),
        Rgb(0x56, 0x7f, 0xd6),
    ]
    .map(|color| ns_color(color, 1.0));
    let gradient =
        NSGradient::initWithColors(NSGradient::alloc(), &NSArray::from_retained_slice(&colors));
    if let Some(gradient) = gradient {
        gradient.drawInBezierPath_angle(&rounded(frame, radius), 35.0);
    }
}

/// Draw the words that fit on one line before `end`.
fn draw_text(text: &str, font: &NSFont, color: &NSColor, x: f64, y: f64, end: f64) {
    // SAFETY: The keys are constants, and the values have the types that they need.
    let text = unsafe {
        NSAttributedString::new_with_attributes(
            &ui::string(text),
            &NSDictionary::<NSString, AnyObject>::from_slices::<NSString>(
                &[NSFontAttributeName, NSForegroundColorAttributeName],
                &[font as &AnyObject, color as &AnyObject],
            ),
        )
    };
    let height = text.size().height;
    text.drawInRect(rect(x, y, (end - x).max(0.0), height));
}

/// Draw a window in a flipped view. A large one has words in it, a small one only lines.
fn draw_window(frame: NSRect, look: Look, is_large: bool) {
    let colors = look.colors;
    let pick = |of: fn(&Colors) -> Rgb, system: Retained<NSColor>| {
        colors.map_or(system, |colors| ns_color(of(&colors), 1.0))
    };
    let background = pick(|c| c.background, NSColor::windowBackgroundColor());
    let text = pick(Colors::text, NSColor::labelColor());
    let accent = pick(Colors::accent_line, NSColor::controlAccentColor());
    let accent_text = pick(Colors::accent_text, NSColor::controlAccentColor());
    let selection = match colors.map(|colors| colors.selection()) {
        Some((color, alpha)) => ns_color(color, alpha),
        None => NSColor::controlAccentColor().colorWithAlphaComponent(0.3),
    };
    let (x, y) = (frame.origin.x, frame.origin.y);
    let NSSize { width, height } = frame.size;
    let radius = if is_large { 11.0 } else { 6.0 };
    let gap = if is_large { 4.0 } else { 3.0 };

    background.colorWithAlphaComponent(look.opacity).setFill();
    rounded(frame, radius).fill();
    let side = (width * 0.33).floor();
    let card = rect(
        x + side,
        y + gap,
        width - side - gap,
        height - 2.0 * gap,
    );
    let card_path = rounded(
        rect(
            card.origin.x + 0.5,
            card.origin.y + 0.5,
            card.size.width - 1.0,
            card.size.height - 1.0,
        ),
        radius - gap + 0.5,
    );
    let page = match look.is_page_see_through {
        true => look.opacity,
        false => 1.0,
    };
    background.colorWithAlphaComponent(page).setFill();
    card_path.fill();
    text.colorWithAlphaComponent(0.22).setStroke();
    card_path.stroke();

    if !is_large {
        for (row, (color, part)) in [(&text, 0.62), (&accent, 0.45), (&text, 0.54)]
            .into_iter()
            .enumerate()
        {
            color.colorWithAlphaComponent(0.85).setFill();
            let line = rect(
                x + 7.0,
                y + 11.0 + 9.0 * row as f64,
                (side - 10.0) * part,
                3.0,
            );
            rounded(line, 1.5).fill();
        }
        text.setFill();
        let title = rect(card.origin.x + 9.0, y + 14.0, card.size.width * 0.42, 5.0);
        rounded(title, 2.5).fill();
        accent.setFill();
        NSBezierPath::fillRect(rect(
            card.origin.x + 9.0,
            y + 28.0,
            card.size.width - 22.0,
            1.5,
        ));
    } else {
        for (index, light) in [
            Rgb(0xff, 0x5f, 0x57),
            Rgb(0xfe, 0xbc, 0x2e),
            Rgb(0x28, 0xc8, 0x40),
        ]
        .into_iter()
        .enumerate()
        {
            ns_color(light, 1.0).setFill();
            let dot = rect(x + 12.0 + 14.0 * index as f64, y + 12.0, 9.0, 9.0);
            NSBezierPath::bezierPathWithOvalInRect(dot).fill();
        }
        draw_text(
            "PROJECT",
            &ui::bold_font(9.0),
            &accent_text,
            x + 14.0,
            y + 36.0,
            x + side,
        );
        selection.setFill();
        rounded(rect(x + 7.0, y + 52.0, side - 14.0, 22.0), 5.0).fill();
        for (row, label) in ["Chosen Tee", "Another Tee", "Note"].into_iter().enumerate() {
            draw_text(
                label,
                &ui::font(11.0, 0.23),
                &text,
                x + 14.0,
                y + 56.0 + 24.0 * row as f64,
                x + side,
            );
        }
        let left = card.origin.x + 22.0;
        let end = card.origin.x + card.size.width - 6.0;
        let title = pick(|c| c.foreground, NSColor::labelColor());
        draw_text(
            "Title",
            &ui::display_font(26.0, 0.23),
            &title,
            left,
            y + 24.0,
            end,
        );
        draw_text(
            "Accent heading",
            &ui::font(12.0, 0.23),
            &accent_text,
            left,
            y + 66.0,
            end,
        );
        let quiet = colors.map_or(0.66, |colors| colors.text_alpha(0.65));
        draw_text(
            "Quieter text, as on the start page.",
            &ui::font(11.0, 0.0),
            &text.colorWithAlphaComponent(quiet),
            left,
            y + 88.0,
            end,
        );
        accent.setFill();
        NSBezierPath::fillRect(rect(left, y + 116.0, card.size.width - 44.0, 1.5));
    }
    NSColor::blackColor().colorWithAlphaComponent(0.25).setStroke();
    rounded(frame, radius).stroke();
}

/// The size of [`tile`].
pub const TILE: NSSize = NSSize::new(108.0, 68.0);

/// A small window in a theme's colors, with a ring around the theme that is chosen.
pub fn tile(look: Look, is_chosen: bool) -> Retained<NSImage> {
    let draw = block2::RcBlock::new(move |frame: NSRect| -> Bool {
        NSGraphicsContext::saveGraphicsState_class();
        draw_desktop(rect(4.0, 4.0, TILE.width - 8.0, TILE.height - 8.0), 6.0);
        draw_window(
            rect(4.0, 4.0, TILE.width - 8.0, TILE.height - 8.0),
            look,
            false,
        );
        if is_chosen {
            crate::theme::accent_line().setStroke();
            let ring = rounded(
                rect(1.0, 1.0, frame.size.width - 2.0, frame.size.height - 2.0),
                9.0,
            );
            ring.setLineWidth(2.0);
            ring.stroke();
        }
        NSGraphicsContext::restoreGraphicsState_class();
        Bool::YES
    });
    NSImage::imageWithSize_flipped_drawingHandler(TILE, true, &draw)
}

define_class!(
    /// A large picture of a window in the theme being made, on a desktop.
    // SAFETY: The overridden methods have no special requirements, and this does not implement
    // `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSWindowPreview"]
    #[ivars = Cell<Look>]
    pub struct WindowPreview;

    impl WindowPreview {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _: NSRect) {
            let bounds = self.bounds();
            draw_desktop(bounds, 10.0);
            let margin = match bounds.size.width < 400.0 {
                true => 12.0,
                false => 40.0,
            };
            let frame = rect(
                margin,
                24.0,
                bounds.size.width - 2.0 * margin,
                bounds.size.height - 48.0,
            );
            draw_window(frame, self.ivars().get(), true);
        }
    }
);

impl WindowPreview {
    pub fn new(look: Look, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Cell::new(look));
        // SAFETY: This is the right signature for `init`.
        unsafe { msg_send![super(this), init] }
    }

    pub fn change(&self, change: impl FnOnce(&mut Look)) {
        let mut look = self.ivars().get();
        change(&mut look);
        self.ivars().set(look);
        self.setNeedsDisplay(true);
    }
}
