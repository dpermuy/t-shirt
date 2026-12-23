/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! A page that is loaded in a window.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2_web_kit::WKFrameInfo;

use crate::engine::WebView;

pub struct Page {
    pub webview: WebView,
    pub last_used: Cell<u64>,
    /// Whether anything has been shown yet. Until then, links load in place.
    pub has_content: Cell<bool>,
    pub is_loading: Cell<bool>,
    pub playback: Cell<Playback>,
    /// The frame that last said what plays, to play it again there.
    pub media_frame: RefCell<Option<Retained<WKFrameInfo>>>,
    /// Why the page stopped working, if it did.
    pub crash: RefCell<Option<String>>,
    /// Whether the user muted the page.
    pub muted: Cell<bool>,
    /// What the page last said it plays.
    pub media: RefCell<linktree::media::Report>,
    /// When the page last started playing, by the app's clock, so that the player shows what
    /// started last.
    pub played_at: Cell<u64>,
    /// The plain address of a site that could not be loaded securely, while the page warns
    /// about it instead.
    pub insecure: RefCell<Option<url::Url>>,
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
            media_frame: RefCell::default(),
            crash: RefCell::default(),
            insecure: RefCell::default(),
            muted: Cell::default(),
            media: RefCell::default(),
            played_at: Cell::default(),
        }
    }

    /// Pause what the page plays, or play it again.
    pub fn toggle_playback(&self) {
        let view = self.webview.view();
        // SAFETY: These only pause or resume the media of the page.
        match self.playback.get() {
            Playback::Playing => unsafe { view.pauseAllMediaPlaybackWithCompletionHandler(None) },
            Playback::Paused => self.webview.evaluate_apps_own_javascript(
                "window.__teeResume && window.__teeResume()",
                self.media_frame.borrow().as_deref(),
            ),
            Playback::None => {},
        }
    }

    /// Press the page's own previous or next button, as Media Session knows it.
    pub fn skip(&self, is_next: bool) {
        let action = match is_next {
            true => "nexttrack",
            false => "previoustrack",
        };
        self.webview.evaluate_javascript_in(
            format!("window.__teeAction ? window.__teeAction('{action}') : false"),
            self.media_frame.borrow().as_deref(),
            |_| {},
        );
    }
}
