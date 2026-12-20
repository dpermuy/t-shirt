/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! A page that is loaded in a window.

use std::cell::{Cell, RefCell};

use servo::{MediaMetadata, MediaSessionActionType, MediaSessionPlaybackState, WebView};

pub struct Page {
    pub webview: WebView,
    pub last_used: Cell<u64>,
    /// Whether anything has been shown yet. Until then, links load in place.
    pub has_content: Cell<bool>,
    pub is_loading: Cell<bool>,
    pub playback: Cell<Playback>,
    /// What the page says it plays.
    pub metadata: RefCell<Option<MediaMetadata>>,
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

impl From<MediaSessionPlaybackState> for Playback {
    fn from(state: MediaSessionPlaybackState) -> Self {
        match state {
            MediaSessionPlaybackState::None_ => Self::None,
            MediaSessionPlaybackState::Playing => Self::Playing,
            MediaSessionPlaybackState::Paused => Self::Paused,
        }
    }
}

impl Page {
    pub fn new(webview: WebView) -> Self {
        Self {
            webview,
            last_used: Cell::default(),
            has_content: Cell::default(),
            is_loading: Cell::new(true),
            playback: Cell::default(),
            metadata: RefCell::default(),
            crash: RefCell::default(),
            blocked: Cell::default(),
            muted: Cell::default(),
        }
    }

    /// Pause what the page plays, or play it again.
    pub fn toggle_playback(&self) {
        let action = match self.playback.get() {
            Playback::Playing => MediaSessionActionType::Pause,
            Playback::Paused => MediaSessionActionType::Play,
            Playback::None => return,
        };
        self.webview.notify_media_session_action_event(action);
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        crate::media::forget(self.webview.id());
    }
}
