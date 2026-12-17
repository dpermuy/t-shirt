/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! A page that is loaded in a window.

use std::cell::{Cell, RefCell};

use servo::WebView;

pub struct Page {
    pub webview: WebView,
    pub last_used: Cell<u64>,
    /// Whether anything has been shown yet. Until then, links load in place.
    pub has_content: Cell<bool>,
    pub is_loading: Cell<bool>,
    pub is_playing: Cell<bool>,
    /// Why the page stopped working, if it did.
    pub crash: RefCell<Option<String>>,
}

impl Page {
    pub fn new(webview: WebView) -> Self {
        Self {
            webview,
            last_used: Cell::default(),
            has_content: Cell::default(),
            is_loading: Cell::new(true),
            is_playing: Cell::default(),
            crash: RefCell::default(),
        }
    }
}
