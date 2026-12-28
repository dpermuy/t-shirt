/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! What comes over the page for a moment: the address field at the top of a window whose sidebar
//! does not have space for it, and the note that text was copied.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use linktree::NodeKind;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBox, NSBoxType, NSEvent, NSFocusRingType, NSImageView,
    NSTextField, NSTitlePosition, NSView,
};
use objc2_foundation::{NSPoint, ns_string};

use super::BrowserWindow;
use super::layout::SidebarPlace;
use crate::app::App;
use crate::ui::{self, LayoutView, rect};

define_class!(
    /// A view that leaves the mouse to what is below it.
    // SAFETY: The overridden methods have no special requirements, and this does not implement
    // `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSPassiveView"]
    #[ivars = ()]
    pub struct PassiveView;

    impl PassiveView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

impl PassiveView {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: This is the right signature for `init`.
        unsafe { msg_send![super(this), init] }
    }
}

/// Give a view a soft shadow.
pub(super) fn cast_shadow(view: &NSView) {
    view.setWantsLayer(true);
    let shadow = objc2_app_kit::NSShadow::new();
    shadow.setShadowColor(Some(
        &objc2_app_kit::NSColor::blackColor().colorWithAlphaComponent(0.35),
    ));
    shadow.setShadowBlurRadius(22.0);
    shadow.setShadowOffset(objc2_foundation::NSSize::new(0.0, -6.0));
    view.setShadow(Some(&shadow));
}

/// A solid shape in the theme's colors, with an outline.
fn plate(radius: f64, mtm: MainThreadMarker) -> Retained<NSBox> {
    let plate = NSBox::new(mtm);
    plate.setBoxType(NSBoxType::Custom);
    plate.setTitlePosition(NSTitlePosition::NoTitle);
    plate.setCornerRadius(radius);
    plate.setBorderWidth(1.0);
    plate.setBorderColor(&crate::theme::separator());
    plate.setFillColor(&crate::theme::background());
    plate
}

const BAR_HEIGHT: f64 = 48.0;
const BAR_TOP: f64 = 14.0;
const BAR_WIDTH: f64 = 620.0;
/// How far overlays move as they come and go.
const DRIFT: f64 = 16.0;

/// The address field at the top of the window.
pub(super) struct AddressBar {
    pub view: Retained<LayoutView>,
    field: Retained<NSTextField>,
    typed: RefCell<String>,
    pages: RefCell<Vec<(String, String)>>,
    is_open: Cell<bool>,
}

impl AddressBar {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let view = LayoutView::new(mtm);
        view.setHidden(true);
        cast_shadow(&view);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMaxXMargin,
        );
        let plate = plate(14.0, mtm);
        let icon = NSImageView::new(mtm);
        icon.setImage(ui::symbol("magnifyingglass", 15.0).as_deref());
        icon.setContentTintColor(Some(&crate::theme::secondary()));
        let field = NSTextField::new(mtm);
        field.setBordered(false);
        field.setBezeled(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        field.setFont(Some(&ui::font(16.0, 0.0)));
        field.setTextColor(Some(&crate::theme::foreground()));
        field.setPlaceholderString(Some(ns_string!("Search or enter address")));
        field.setUsesSingleLineMode(true);
        if let Some(cell) = field.cell() {
            cell.setScrollable(true);
        }
        view.addSubview(&plate);
        view.addSubview(&icon);
        view.addSubview(&field);
        let field_ = field.clone();
        view.set_layout(move |view| {
            let size = view.frame().size;
            plate.setFrame(rect(0.0, 0.0, size.width, size.height));
            icon.setFrame(rect(16.0, 14.0, 20.0, 20.0));
            field_.setFrame(rect(46.0, 13.0, (size.width - 62.0).max(0.0), 22.0));
        });
        Self {
            view,
            field,
            typed: RefCell::default(),
            pages: RefCell::default(),
            is_open: Cell::default(),
        }
    }
}

/// The note at the bottom of the page area.
pub(super) struct Toast {
    pub view: Retained<PassiveView>,
    label: Retained<NSTextField>,
    plate: Retained<NSBox>,
    /// Counts the notes, so that an old one does not take a new one away.
    count: Cell<u64>,
}

impl Toast {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let view = PassiveView::new(mtm);
        view.setHidden(true);
        cast_shadow(&view);
        let plate = plate(16.0, mtm);
        let label = ui::label("", 12.0, mtm);
        label.setTextColor(Some(&crate::theme::foreground()));
        let icon = NSImageView::new(mtm);
        icon.setImage(ui::symbol("doc.on.doc", 12.0).as_deref());
        icon.setContentTintColor(Some(&crate::theme::accent_line()));
        icon.setFrame(rect(13.0, 8.0, 16.0, 16.0));
        view.addSubview(&plate);
        view.addSubview(&icon);
        view.addSubview(&label);
        Self {
            view,
            label,
            plate,
            count: Cell::default(),
        }
    }
}

impl BrowserWindow {
    // The address field

    /// Whether the address is edited at the top of the window rather than in the sidebar.
    pub(super) fn uses_address_bar(&self) -> bool {
        self.is_full_screen() || self.sidebar_place() != SidebarPlace::Wide
    }

    pub fn is_address_bar(&self, field: &NSTextField) -> bool {
        self.address_bar.is_open.get() && std::ptr::eq(&*self.address_bar.field, field)
    }

    /// The Tee whose address the field changes, or none to open a new one.
    fn addressed(&self) -> Option<(linktree::NodeId, String)> {
        if self.tool_kind().is_some() {
            return None;
        }
        let library = self.library.borrow();
        let id = self.selected.get()?;
        let node = library.tree().get(id)?;
        (node.kind == NodeKind::Page).then(|| (id, node.url.clone()))
    }

    pub(super) fn open_address_bar(self: &Rc<Self>, app: &App) {
        let bar = &self.address_bar;
        if bar.is_open.replace(true) {
            self.ns.makeFirstResponder(Some(&bar.field));
            return;
        }
        self.sidebar.finish_editing(app, self, false);
        let url = self.addressed().map(|(_, url)| url).unwrap_or_default();
        bar.field.setStringValue(&ui::string(&url));
        *bar.typed.borrow_mut() = url;
        *bar.pages.borrow_mut() = crate::sidebar::completion_pages(app, self);
        // SAFETY: The controller lives as long as the window.
        unsafe {
            bar.field
                .setDelegate(Some(ProtocolObject::from_ref(&*self.controller)));
        }
        let width = self.root.frame().size.width;
        let own = BAR_WIDTH.min(width - 32.0);
        let left = ((width - own) / 2.0).round();
        if bar.view.isHidden() {
            bar.view
                .setFrame(rect(left, BAR_TOP - DRIFT, own, BAR_HEIGHT));
            bar.view.setAlphaValue(0.0);
            bar.view.setHidden(false);
        }
        self.ns.makeFirstResponder(Some(&bar.field));
        let view = bar.view.clone();
        ui::glide(0.24, move || {
            view.setAlphaValue(1.0);
            view.setFrameOrigin(NSPoint::new(left, BAR_TOP));
        });
    }

    /// Something was typed in the field.
    pub fn address_bar_changed(self: &Rc<Self>) {
        let bar = &self.address_bar;
        crate::sidebar::complete_address(&bar.field, &bar.typed, &bar.pages.borrow());
        let typed = bar.typed.borrow().clone();
        crate::suggestions::update(self, &bar.field, &typed, &bar.pages.borrow());
    }

    /// Take the field away, and go to what was typed if it was confirmed.
    pub fn close_address_bar(self: &Rc<Self>, app: &App, is_confirmed: bool) {
        let bar = &self.address_bar;
        if !bar.is_open.replace(false) {
            return;
        }
        crate::suggestions::hide();
        let had_focus = bar.field.currentEditor().is_some();
        let text = bar.field.stringValue().to_string().trim().to_owned();
        if had_focus {
            self.ns.makeFirstResponder(None);
        }
        let view = bar.view.clone();
        let left = view.frame().origin.x;
        ui::glide(0.18, move || {
            view.setAlphaValue(0.0);
            view.setFrameOrigin(NSPoint::new(left, BAR_TOP - DRIFT));
        });
        let window = Rc::downgrade(self);
        ui::after(0.18, move || {
            if let Some(window) = window.upgrade() &&
                !window.address_bar.is_open.get()
            {
                window.address_bar.view.setHidden(true);
            }
        });
        if is_confirmed && !text.is_empty() {
            match self.addressed() {
                Some((_, url)) if url == text => {},
                Some((id, _)) => return self.go(app, id, &text),
                None => return self.go_from_start(app, &text),
            }
        }
        if had_focus {
            self.focus_content();
        }
    }

    /// Open an address chosen from the suggestions, from whichever field they belong to.
    pub fn open_suggestion(self: &Rc<Self>, app: &App, address: &str) {
        if self.address_bar.is_open.get() {
            self.address_bar
                .field
                .setStringValue(&ui::string(address));
            self.close_address_bar(app, true);
        } else {
            self.sidebar.open_address(app, self, address);
        }
    }

    // Copying what is selected

    /// Copy text that was just selected, and say so.
    pub fn copy_selected(self: &Rc<Self>, app: &App, text: &str) {
        if !app.library.borrow().settings().copy_selection || text.trim().is_empty() {
            return;
        }
        ui::copy_text(text);
        self.show_toast("Copied to clipboard");
    }

    /// The selection in the note changed: copy it once it stays the same.
    pub fn note_selection_changed(self: &Rc<Self>) {
        let count = self.selection_count.get() + 1;
        self.selection_count.set(count);
        if self.note.text.selectedRange().length == 0 {
            self.copied_selection.borrow_mut().clear();
            return;
        }
        self.copy_note_later(count);
    }

    fn copy_note_later(self: &Rc<Self>, count: u64) {
        let window = Rc::downgrade(self);
        ui::after(0.3, move || {
            let Some(window) = window.upgrade() else {
                return;
            };
            if window.selection_count.get() != count || window.note.view.isHidden() {
                return;
            }
            // Still dragging.
            if NSEvent::pressedMouseButtons() & 1 != 0 {
                return window.copy_note_later(count);
            }
            let range = window.note.text.selectedRange();
            if range.length == 0 {
                return;
            }
            let text = window
                .note
                .text
                .string()
                .substringWithRange(range)
                .to_string();
            if window.copied_selection.replace(text.clone()) != text {
                crate::run_loop::defer(move |app| window.copy_selected(app, &text));
            }
        });
    }

    fn show_toast(self: &Rc<Self>, text: &str) {
        const HEIGHT: f64 = 32.0;
        let toast = &self.toast;
        let count = toast.count.get() + 1;
        toast.count.set(count);
        toast.label.setStringValue(&ui::string(text));
        toast.label.sizeToFit();
        let words = toast.label.frame().size;
        let width = (words.width + 50.0).ceil();
        toast.plate.setFrame(rect(0.0, 0.0, width, HEIGHT));
        toast.label.setFrame(rect(
            35.0,
            ((HEIGHT - words.height) / 2.0).round(),
            words.width,
            words.height,
        ));
        // In the middle of the page area, near its bottom.
        let card = self
            .root
            .convertRect_fromView(self.card.bounds(), Some(&self.card));
        let left = (card.origin.x + (card.size.width - width) / 2.0).round();
        let top = card.origin.y + card.size.height - HEIGHT - 22.0;
        if toast.view.isHidden() {
            toast.view.setAlphaValue(0.0);
            toast
                .view
                .setFrame(rect(left, top + DRIFT / 2.0, width, HEIGHT));
            toast.view.setHidden(false);
        }
        let view = toast.view.clone();
        ui::glide(0.2, move || {
            view.setAlphaValue(1.0);
            view.setFrame(rect(left, top, width, HEIGHT));
        });
        let window = Rc::downgrade(self);
        ui::after(1.5, move || {
            let Some(window) = window
                .upgrade()
                .filter(|window| window.toast.count.get() == count)
            else {
                return;
            };
            let view = window.toast.view.clone();
            ui::glide(0.25, move || view.setAlphaValue(0.0));
            ui::after(0.25, move || {
                if window.toast.count.get() == count {
                    window.toast.view.setHidden(true);
                }
            });
        });
    }
}
