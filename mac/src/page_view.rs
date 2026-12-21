/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Where the page of the selected row is shown: the `WKWebView` of that page, which WebKit draws
//! and which takes the mouse and keyboard itself.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSEvent, NSEventModifierFlags, NSView};
use objc2_foundation::NSObjectProtocol;

use crate::engine::WebView;

define_class!(
    // SAFETY: The overridden methods have no special requirements, and this does not implement
    // `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSPageView"]
    #[ivars = RefCell<Option<WebView>>]
    pub struct PageView;

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for PageView {}

    impl PageView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl PageView {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(RefCell::default());
        // SAFETY: This is the right signature for `init`.
        unsafe { msg_send![super(this), init] }
    }

    /// Show the page of a row, or nothing.
    pub fn set_webview(&self, webview: Option<WebView>) {
        let same = match (&*self.ivars().borrow(), &webview) {
            (Some(old), Some(new)) => old.id() == new.id(),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        if let Some(old) = self.ivars().borrow_mut().take() {
            old.view().removeFromSuperview();
        }
        if let Some(webview) = &webview {
            let view = webview.view();
            view.setFrame(self.bounds());
            view.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable |
                    NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            self.addSubview(view);
        }
        *self.ivars().borrow_mut() = webview;
    }

    /// Give the page the keyboard.
    pub fn focus(&self) {
        if let (Some(webview), Some(window)) = (&*self.ivars().borrow(), self.window()) {
            window.makeFirstResponder(Some(webview.view()));
        }
    }

    /// Whether the keyboard acts on the page, or on nothing in the window at all.
    pub fn has_keyboard(&self) -> bool {
        let Some(window) = self.window() else {
            return false;
        };
        let Some(responder) = window.firstResponder() else {
            return true;
        };
        if std::ptr::eq(
            &*responder as *const _ as *const u8,
            &*window as *const _ as *const u8,
        ) {
            return true;
        }
        responder
            .downcast::<NSView>()
            .is_ok_and(|view| view.isDescendantOf(self))
    }

    /// Whether the click that is being handled was made with ⌘, to open a link in the background.
    pub fn is_background_click(&self) -> bool {
        NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Command)
    }
}
