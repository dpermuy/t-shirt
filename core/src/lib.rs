/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The portable core of the T-Shirt browser.
//!
//! This crate knows nothing about windows, Macs or Servo. It holds the *link tree*: every page,
//! project, folder and note that the sidebar shows. A user interface sends changes to a
//! [`Library`], which applies them, saves them, and allows them to be undone.

mod address;
pub mod blocker;
pub mod bookmarks;
mod library;
pub mod logins;
pub mod markdown;
pub mod media;
pub mod note;
pub mod plain_text;
mod navigation;
mod outline;
pub mod settings;
mod shortcuts;
pub mod spectrum;
pub mod start;
mod store;
pub mod sync;
pub mod theme;
mod tree;
pub mod update;
pub mod vault;

pub use address::{
    SEARCH_ENGINES, SearchEngine, Suggestion, complete_address, parse_address, searched_text, site,
    suggest, upgrades_to_https,
};
pub use library::{Library, LibraryError, Refusal};
pub use navigation::{LinkDecision, decide_link, may_navigate, same_page};
pub use outline::{Outline, Row, successor};
pub use settings::Settings;
pub use shortcuts::{Command, KEY_NAMES, Shortcut, Shortcuts};
pub use store::{Download, DownloadState, Store, Visit, WindowState};
pub use tree::{LinkBehavior, LinkTree, Node, NodeId, NodeKind, Place, TreeError};
