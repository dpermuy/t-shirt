/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The list of pages under the address field while an address is typed, from history, bookmarks
//! and Tees, ending with a search for the text. The arrow keys move through it and Return opens
//! the chosen line; so does a click.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use linktree::suggest;
use objc2::MainThreadOnly;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSBackingStoreType, NSBox, NSBoxType, NSButton, NSColor, NSPanel, NSTextField,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowOrderingMode,
    NSWindowStyleMask,
};
use objc2_foundation::NSPoint;

use crate::ui::{self, rect};
use crate::window::BrowserWindow;

const ROW_HEIGHT: f64 = 26.0;
const MOST: usize = 7;

struct Popup {
    panel: Retained<NSPanel>,
    /// The background of each line, and what the line opens.
    rows: Vec<(Retained<NSBox>, String)>,
    selected: Option<usize>,
}

thread_local! {
    static POPUP: RefCell<Option<Popup>> = const { RefCell::new(None) };
}

/// Show the pages that fit what is typed in the address field, or hide the list if there is
/// nothing typed.
pub fn update(
    window: &Rc<BrowserWindow>,
    field: &NSTextField,
    typed: &str,
    pages: &[(String, String)],
) {
    let typed = typed.trim();
    if typed.is_empty() {
        hide();
        return;
    }
    let mtm = field.mtm();
    let mut lines: Vec<(String, String, String)> = suggest(typed, pages, MOST)
        .into_iter()
        .map(|suggestion| {
            let shown = suggestion
                .url
                .split_once("://")
                .map_or(suggestion.url.as_str(), |(_, rest)| rest)
                .trim_end_matches('/')
                .to_owned();
            let title = match suggestion.title.is_empty() {
                true => shown.clone(),
                false => suggestion.title,
            };
            (title, shown, suggestion.url)
        })
        .collect();
    lines.push((
        format!("Search for “{typed}”"),
        String::new(),
        typed.to_owned(),
    ));

    let Some(ns_window) = field.window() else {
        return;
    };
    let field_frame = ns_window.convertRectToScreen(field.convertRect_toView(field.bounds(), None));
    let width = field_frame.size.width.max(420.0);
    let height = lines.len() as f64 * ROW_HEIGHT + 8.0;

    hide();
    // SAFETY: The panel is not released when it closes, and is kept until it is hidden.
    let panel = unsafe {
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            rect(0.0, 0.0, width, height),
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
    let background = NSVisualEffectView::new(mtm);
    background.setMaterial(NSVisualEffectMaterial::Menu);
    background.setState(NSVisualEffectState::Active);
    background.setWantsLayer(true);
    // Round corners, like a menu.
    background.setFrame(rect(0.0, 0.0, width, height));
    panel.setContentView(Some(&background));

    let window_ref = Rc::downgrade(window);
    let mut rows = Vec::new();
    for (index, (title, shown, target)) in lines.into_iter().enumerate() {
        // The content view is not flipped, so the first line is at the top.
        let top = height - 4.0 - (index as f64 + 1.0) * ROW_HEIGHT;
        let line = NSBox::new(mtm);
        line.setBoxType(NSBoxType::Custom);
        line.setBorderWidth(0.0);
        line.setCornerRadius(5.0);
        line.setFillColor(&NSColor::clearColor());
        line.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
        line.setFrame(rect(4.0, top, width - 8.0, ROW_HEIGHT));
        background.addSubview(&line);

        let label = ui::label(&title, 13.0, mtm);
        label.setFrame(rect(12.0, top + 4.0, width * 0.55 - 12.0, 18.0));
        background.addSubview(&label);
        if !shown.is_empty() {
            let address = ui::label(&shown, 12.0, mtm);
            address.setTextColor(Some(&NSColor::secondaryLabelColor()));
            address.setFrame(rect(width * 0.55, top + 5.0, width * 0.45 - 12.0, 16.0));
            background.addSubview(&address);
        }
        let click = NSButton::new(mtm);
        click.setBordered(false);
        click.setTransparent(true);
        click.setFrame(rect(4.0, top, width - 8.0, ROW_HEIGHT));
        let window_ref: Weak<BrowserWindow> = window_ref.clone();
        let chosen = target.clone();
        ui::on_action(&click, move |_| {
            let chosen = chosen.clone();
            let window_ref = window_ref.clone();
            crate::run_loop::defer(move |app| {
                if let Some(window) = window_ref.upgrade() {
                    window.sidebar.open_address(app, &window, &chosen);
                }
            });
        });
        background.addSubview(&click);
        rows.push((line, target));
    }

    panel.setFrameOrigin(NSPoint::new(
        field_frame.origin.x,
        field_frame.origin.y - height - 2.0,
    ));
    // SAFETY: The panel is removed from the window again when the list is hidden.
    unsafe { ns_window.addChildWindow_ordered(&panel, NSWindowOrderingMode::Above) };
    POPUP.with_borrow_mut(|popup| {
        *popup = Some(Popup {
            panel,
            rows,
            selected: None,
        })
    });
}

/// Hide the list, if it is showing.
pub fn hide() {
    if let Some(popup) = POPUP.with_borrow_mut(Option::take) {
        if let Some(parent) = popup.panel.parentWindow() {
            parent.removeChildWindow(&popup.panel);
        }
        popup.panel.orderOut(None);
    }
}

/// Move the choice up or down. Returns whether the list is showing to move in.
pub fn move_selection(down: bool) -> bool {
    POPUP.with_borrow_mut(|popup| {
        let Some(popup) = popup.as_mut() else {
            return false;
        };
        let count = popup.rows.len();
        let next = match (popup.selected, down) {
            (None, true) => Some(0),
            (None, false) => Some(count - 1),
            (Some(index), true) if index + 1 < count => Some(index + 1),
            (Some(index), false) if index > 0 => Some(index - 1),
            (Some(_), _) => None,
        };
        popup.selected = next;
        for (index, (line, _)) in popup.rows.iter().enumerate() {
            let color = match Some(index) == next {
                true => NSColor::selectedContentBackgroundColor(),
                false => NSColor::clearColor(),
            };
            line.setFillColor(&color);
        }
        true
    })
}

/// What the chosen line opens, if a line is chosen.
pub fn chosen() -> Option<String> {
    POPUP.with_borrow(|popup| {
        let popup = popup.as_ref()?;
        Some(popup.rows.get(popup.selected?)?.1.clone())
    })
}
