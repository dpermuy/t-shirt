/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The card that appears next to a row of the sidebar when the pointer rests on it: the row's
//! title and site, and a small picture of the page, or the start of a note. The row that is
//! showing gets no picture, since it is right there.

use std::cell::{Cell, RefCell};

use linktree::{NodeId, NodeKind};
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSImageScaling, NSImageView, NSPanel, NSTextField, NSView,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use crate::app::App;
use crate::ui;

/// How long the pointer rests on a row before its card appears, in seconds.
const DELAY: f64 = 0.5;
const WIDTH: f64 = 260.0;
const PADDING: f64 = 10.0;
/// How wide pictures of pages are kept.
pub const PICTURE_WIDTH: f64 = 480.0;

struct Card {
    panel: Retained<NSPanel>,
    background: Retained<NSVisualEffectView>,
    title: Retained<NSTextField>,
    site: Retained<NSTextField>,
    picture: Retained<NSImageView>,
    text: Retained<NSTextField>,
}

thread_local! {
    static CARD: RefCell<Option<Card>> = const { RefCell::new(None) };
    /// Goes up whenever the pointer moves to another row or leaves, so that a card that was
    /// waiting to appear knows it is no longer wanted.
    static GENERATION: Cell<u64> = const { Cell::new(0) };
    /// The row the pointer rests on.
    static HOVERED: Cell<Option<NodeId>> = const { Cell::new(None) };
}

/// The pointer rests on a row: show its card after a moment.
pub fn hovered(row: &NSView, id: NodeId) {
    HOVERED.set(Some(id));
    let generation = GENERATION.get() + 1;
    GENERATION.set(generation);
    let row = row.retain();
    ui::after(DELAY, move || {
        if GENERATION.get() == generation {
            show(&row, id);
        }
    });
}

/// The pointer left a row. The card goes, unless the pointer is on another row already.
pub fn left(id: NodeId) {
    if HOVERED.get() == Some(id) {
        ended();
    }
}

/// Something happened that the card should not stay for, such as a click: take it away.
pub fn ended() {
    HOVERED.set(None);
    GENERATION.set(GENERATION.get() + 1);
    CARD.with_borrow(|card| {
        if let Some(card) = card {
            card.panel.orderOut(None);
        }
    });
}

fn show(row: &NSView, id: NodeId) {
    let (Some(app), Some(ns_window)) = (App::get(), row.window()) else {
        return;
    };
    let Some(window) = app.window_for(&ns_window) else {
        return;
    };
    let (title, site, kind, text) = {
        let library = window.library.borrow();
        let Some(node) = library.tree().get(id) else {
            return;
        };
        (
            node.label().to_owned(),
            linktree::site(&node.url),
            node.kind,
            node.text.clone(),
        )
    };
    let is_showing = window.selected_id() == Some(id);
    let picture = match (is_showing, kind) {
        (false, NodeKind::Page) => window.picture_of(id),
        _ => None,
    };
    let note = match (is_showing, kind) {
        (false, NodeKind::Note) => note_start(&text),
        _ => String::new(),
    };

    present(&app, &window, row, &title, &site, picture.as_deref(), &note);
}

/// The pointer rests on a button: show its name, and what else `detail` says, after a moment,
/// as rows show theirs.
pub fn hovered_label(view: &NSView, title: String, detail: String) {
    HOVERED.set(None);
    let generation = GENERATION.get() + 1;
    GENERATION.set(generation);
    let view = view.retain();
    ui::after(DELAY, move || {
        if GENERATION.get() != generation {
            return;
        }
        let (Some(app), Some(ns_window)) = (App::get(), view.window()) else {
            return;
        };
        if let Some(window) = app.window_for(&ns_window) {
            present(&app, &window, &view, &title, &detail, None, "");
        }
    });
}

/// Show the card next to `row` with what it is given.
fn present(
    app: &App,
    window: &crate::window::BrowserWindow,
    row: &NSView,
    title: &str,
    site: &str,
    picture: Option<&objc2_app_kit::NSImage>,
    note: &str,
) {
    let Some(ns_window) = row.window() else {
        return;
    };
    let mtm = app.mtm;
    CARD.with_borrow_mut(|card| {
        let card = card.get_or_insert_with(|| new_card(mtm));
        // The parts from the top, in the content view's coordinates, whose origin is at the
        // bottom.
        let inner = WIDTH - 2.0 * PADDING;
        let mut parts: Vec<(&NSView, f64)> = Vec::new();
        card.title.setStringValue(&ui::string(title));
        parts.push((&card.title, 17.0));
        card.site.setStringValue(&ui::string(site));
        card.site.setHidden(site.is_empty());
        if !site.is_empty() {
            parts.push((&card.site, 15.0));
        }
        card.picture.setHidden(picture.is_none());
        if let Some(picture) = picture {
            let size = picture.size();
            let height = match size.width > 0.0 {
                true => (inner * size.height / size.width).min(inner * 0.75),
                false => 0.0,
            };
            card.picture.setImage(Some(picture));
            parts.push((&card.picture, height));
        }
        card.text.setHidden(note.is_empty());
        if !note.is_empty() {
            card.text.setStringValue(&ui::string(note));
            let height = card
                .text
                .sizeThatFits(NSSize::new(inner, 1000.0))
                .height
                .min(90.0);
            parts.push((&card.text, height));
        }
        let gaps = parts.len().saturating_sub(1) as f64 * 6.0;
        let height = 2.0 * PADDING + parts.iter().map(|(_, height)| height).sum::<f64>() + gaps;
        let mut top = height - PADDING;
        for (view, part_height) in &parts {
            top -= part_height;
            view.setFrame(NSRect::new(
                NSPoint::new(PADDING, top),
                NSSize::new(inner, *part_height),
            ));
            top -= 6.0;
        }
        card.background
            .setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(WIDTH, height)));

        // Next to the sidebar, level with the row, and on the screen.
        let in_window = row.convertRect_toView(row.bounds(), None);
        let on_screen = ns_window.convertRectToScreen(in_window);
        let sidebar_edge = ns_window.convertRectToScreen(
            window
                .sidebar
                .view
                .convertRect_toView(window.sidebar.view.bounds(), None),
        );
        let mut origin = NSPoint::new(
            sidebar_edge.origin.x + sidebar_edge.size.width + 6.0,
            on_screen.origin.y + on_screen.size.height - height,
        );
        if let Some(screen) = ns_window.screen() {
            let visible = screen.visibleFrame();
            origin.y = origin.y.max(visible.origin.y + 4.0);
        }
        card.panel
            .setFrame_display(NSRect::new(origin, NSSize::new(WIDTH, height)), true);
        card.panel.orderFront(None);
    });
}

/// The first lines of a note, for its card.
fn note_start(text: &str) -> String {
    linktree::note::plain(text)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(5)
        .collect::<Vec<_>>()
        .join("\n")
}

fn new_card(mtm: MainThreadMarker) -> Card {
    // SAFETY: The panel is not released when it closes; the card keeps it.
    let panel = unsafe {
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            NSRect::new(NSPoint::ZERO, NSSize::new(WIDTH, 80.0)),
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        panel.setReleasedWhenClosed(false);
        panel
    };
    panel.setHasShadow(true);
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setIgnoresMouseEvents(true);
    panel.setLevel(objc2_app_kit::NSPopUpMenuWindowLevel);
    let background = NSVisualEffectView::new(mtm);
    background.setMaterial(NSVisualEffectMaterial::Popover);
    background.setState(NSVisualEffectState::Active);
    background.setWantsLayer(true);
    if let Some(layer) = background.layer() {
        layer.setCornerRadius(10.0);
        layer.setMasksToBounds(true);
    }
    panel.setContentView(Some(&background));

    let title = ui::label("", 13.0, mtm);
    title.setFont(Some(&crate::ui::bold_font(13.0)));
    title.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
    let site = ui::label("", 11.0, mtm);
    site.setTextColor(Some(&NSColor::secondaryLabelColor()));
    let picture = NSImageView::new(mtm);
    picture.setImageScaling(NSImageScaling::ScaleAxesIndependently);
    picture.setWantsLayer(true);
    if let Some(layer) = picture.layer() {
        layer.setCornerRadius(6.0);
        layer.setMasksToBounds(true);
    }
    let text = ui::label("", 11.0, mtm);
    text.setTextColor(Some(&NSColor::secondaryLabelColor()));
    text.setMaximumNumberOfLines(5);
    text.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByWordWrapping);
    for view in [&*title as &NSView, &site, &picture, &text] {
        background.addSubview(view);
    }
    Card {
        panel,
        background,
        title,
        site,
        picture,
        text,
    }
}

/// What the card shows, for tests: whether it is on the screen, its title and site, whether it
/// has a picture or a note, and its window.
#[cfg(feature = "automation")]
pub fn describe() -> String {
    CARD.with_borrow(|card| match card {
        Some(card) => format!(
            "card visible={} title={:?} site={:?} picture={} note={:?} window={}",
            card.panel.isVisible(),
            card.title.stringValue().to_string(),
            card.site.stringValue().to_string(),
            !card.picture.isHidden(),
            match card.text.isHidden() {
                true => String::new(),
                false => card.text.stringValue().to_string(),
            },
            card.panel.windowNumber(),
        ),
        None => "card none".to_owned(),
    })
}
