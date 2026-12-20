/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! A page that is loaded in a window.

use std::cell::{Cell, RefCell};

use crate::engine::WebView;

pub struct Page {
    pub webview: WebView,
    pub last_used: Cell<u64>,
    /// Whether anything has been shown yet. Until then, links load in place.
    pub has_content: Cell<bool>,
    pub is_loading: Cell<bool>,
    pub playback: Cell<Playback>,
    /// Why the page stopped working, if it did.
    pub crash: RefCell<Option<String>>,
    /// How many requests of the page that is showing the ad blocker left out.
    pub blocked: Cell<usize>,
    /// Whether the user muted the page.
    pub muted: Cell<bool>,
}

/// Whether a page plays sound or video.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Playback {
    #[default]
    None,
    Playing,
    Paused,
}

impl Page {
    pub fn new(webview: WebView) -> Self {
        Self {
            webview,
            last_used: Cell::default(),
            has_content: Cell::default(),
            is_loading: Cell::new(true),
            playback: Cell::default(),
            crash: RefCell::default(),
            blocked: Cell::default(),
            muted: Cell::default(),
        }
    }

    /// Pause what the page plays, or play it again.
    pub fn toggle_playback(&self) {
        let view = self.webview.view();
        // SAFETY: These only pause or resume the media of the page.
        match self.playback.get() {
            Playback::Playing => unsafe { view.pauseAllMediaPlayback(None) },
            Playback::Paused => unsafe { view.resumeAllMediaPlayback(None) },
            Playback::None => {},
        }
    }
}
