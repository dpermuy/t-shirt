/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The page that played last, shown in the Now Playing part of Control Center and controlled with
//! the play and pause keys of keyboards and headphones.

use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

use block2::RcBlock;
use linktree::Node;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSDictionary, NSString};
use objc2_media_player::{
    MPMediaItemPropertyArtist, MPMediaItemPropertyTitle, MPNowPlayingInfoCenter,
    MPNowPlayingPlaybackState, MPRemoteCommand, MPRemoteCommandCenter, MPRemoteCommandEvent,
    MPRemoteCommandHandlerStatus,
};
use servo::{MediaSessionActionType, WebViewId};

use crate::page::{Page, Playback};
use crate::ui;

thread_local! {
    /// The page that played last, while it exists.
    static CURRENT: RefCell<Option<(WebViewId, Weak<Page>)>> = const { RefCell::new(None) };
}

/// What the keys and Control Center ask for.
#[derive(Clone, Copy, Debug)]
pub enum Command {
    Play,
    Pause,
    Toggle,
}

/// Answer the play and pause commands of the system. Called once, when the app starts.
pub fn start() {
    // SAFETY: The handlers have the signature that the commands expect, and run on the main thread.
    unsafe {
        let center = MPRemoteCommandCenter::sharedCommandCenter();
        add_handler(&center.playCommand(), Command::Play);
        add_handler(&center.pauseCommand(), Command::Pause);
        add_handler(&center.togglePlayPauseCommand(), Command::Toggle);
    }
}

/// # Safety
///
/// Must be called on the main thread.
unsafe fn add_handler(command: &MPRemoteCommand, which: Command) {
    let handler = RcBlock::new(move |_: NonNull<MPRemoteCommandEvent>| match run(which) {
        true => MPRemoteCommandHandlerStatus::Success,
        false => MPRemoteCommandHandlerStatus::NoActionableNowPlayingItem,
    });
    // SAFETY: The caller makes sure that this is the main thread, where the handler runs too.
    unsafe {
        command.setEnabled(true);
        // The command center keeps the target as long as the app runs.
        let _: Retained<AnyObject> = command.addTargetWithHandler(&handler);
    }
}

/// Pass a command on to the page that played last. Whether there is such a page.
pub fn run(command: Command) -> bool {
    let Some(page) = current_page() else {
        return false;
    };
    let action = match (command, page.playback.get()) {
        (Command::Play, _) => MediaSessionActionType::Play,
        (Command::Pause, _) => MediaSessionActionType::Pause,
        (Command::Toggle, Playback::Playing) => MediaSessionActionType::Pause,
        (Command::Toggle, _) => MediaSessionActionType::Play,
    };
    page.webview.notify_media_session_action_event(action);
    true
}

fn current_page() -> Option<Rc<Page>> {
    CURRENT
        .try_with(|current| current.borrow().as_ref()?.1.upgrade())
        .ok()
        .flatten()
}

/// Tell the system about a page whose playback or metadata changed.
pub fn changed(node: &Node, page: &Rc<Page>) {
    let id = page.webview.id();
    let is_current = CURRENT.with(|current| {
        let mut current = current.borrow_mut();
        if page.playback.get() == Playback::Playing {
            *current = Some((id, Rc::downgrade(page)));
        }
        current.as_ref().is_some_and(|(current, _)| *current == id)
    });
    if is_current {
        show(node, page);
    }
}

/// Forget a page that is going away.
pub fn forget(id: WebViewId) {
    let was_current = CURRENT
        .try_with(|current| {
            let mut current = current.borrow_mut();
            let is_current = current.as_ref().is_some_and(|(current, _)| *current == id);
            if is_current {
                *current = None;
            }
            is_current
        })
        .unwrap_or(false);
    if was_current {
        // SAFETY: Pages only go away on the main thread.
        unsafe {
            let center = MPNowPlayingInfoCenter::defaultCenter();
            center.setNowPlayingInfo(None);
            center.setPlaybackState(MPNowPlayingPlaybackState::Stopped);
        }
    }
}

fn show(node: &Node, page: &Page) {
    let metadata = page.metadata.borrow();
    let given = |text: Option<&String>| text.filter(|text| !text.trim().is_empty()).cloned();
    // Servo gives the address of the page as the title of media that has none.
    let address = page.webview.url().map(|url| url.to_string());
    let title = given(metadata.as_ref().map(|metadata| &metadata.title))
        .filter(|title| Some(title) != address.as_ref() && *title != node.url)
        .unwrap_or_else(|| node.label().to_owned());
    let artist = given(metadata.as_ref().map(|metadata| &metadata.artist)).unwrap_or_else(|| {
        url::Url::parse(&node.url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_default()
    });
    let state = match page.playback.get() {
        Playback::Playing => MPNowPlayingPlaybackState::Playing,
        Playback::Paused => MPNowPlayingPlaybackState::Paused,
        Playback::None => MPNowPlayingPlaybackState::Stopped,
    };
    // SAFETY: The keys are constants of the framework, with strings as values.
    unsafe {
        let values = [ui::string(&title), ui::string(&artist)];
        let info = NSDictionary::<NSString, AnyObject>::from_slices::<NSString>(
            &[MPMediaItemPropertyTitle, MPMediaItemPropertyArtist],
            &[&*values[0] as &AnyObject, &*values[1] as &AnyObject],
        );
        let center = MPNowPlayingInfoCenter::defaultCenter();
        center.setNowPlayingInfo(Some(&info));
        center.setPlaybackState(state);
    }
}

/// What Now Playing shows, for tests.
#[cfg(feature = "automation")]
pub fn describe() -> String {
    // SAFETY: Tests run this on the main thread.
    unsafe {
        let center = MPNowPlayingInfoCenter::defaultCenter();
        let text = |key: &NSString| {
            center
                .nowPlayingInfo()
                .and_then(|info| info.objectForKey(key))
                .and_then(|value| value.downcast::<NSString>().ok())
                .map(|value| value.to_string())
                .unwrap_or_default()
        };
        let state = match center.playbackState() {
            MPNowPlayingPlaybackState::Playing => "playing",
            MPNowPlayingPlaybackState::Paused => "paused",
            MPNowPlayingPlaybackState::Stopped => "stopped",
            _ => "unknown",
        };
        format!(
            "now playing {:?} by {:?}, {state}",
            text(MPMediaItemPropertyTitle),
            text(MPMediaItemPropertyArtist)
        )
    }
}
