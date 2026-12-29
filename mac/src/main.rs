/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The T-Shirt browser for macOS.
//!
//! Everything here runs on the main thread. [`app::App`] owns the saved link tree and WebKit, each
//! [`window::BrowserWindow`] shows the tree in a native sidebar next to a page that WebKit draws.

#[cfg(target_os = "macos")]
mod ad_blocker;
#[cfg(target_os = "macos")]
mod app;
mod audio_tap;
#[cfg(target_os = "macos")]
mod auth;
#[cfg(all(target_os = "macos", feature = "automation"))]
mod automation;
#[cfg(target_os = "macos")]
mod bookmark_import;
mod bookmark_manager;
#[cfg(target_os = "macos")]
mod cell;
#[cfg(target_os = "macos")]
mod controller;
#[cfg(target_os = "macos")]
mod controls;
#[cfg(target_os = "macos")]
mod delegate;
#[cfg(target_os = "macos")]
mod downloads;
#[cfg(target_os = "macos")]
mod engine;
mod flow;
mod icons;
#[cfg(target_os = "macos")]
mod import;
mod insecure_view;
#[cfg(target_os = "macos")]
mod key_store;
#[cfg(target_os = "macos")]
mod keychain_items;
#[cfg(target_os = "macos")]
mod menu;
mod note_text;
#[cfg(target_os = "macos")]
mod page;
#[cfg(target_os = "macos")]
mod page_view;
#[cfg(target_os = "macos")]
mod panels;
#[cfg(target_os = "macos")]
mod password_manager;
mod passwords;
mod player;
mod preview;
mod project_view;
#[cfg(target_os = "macos")]
mod run_loop;
#[cfg(target_os = "macos")]
mod settings;
#[cfg(target_os = "macos")]
mod sidebar;
mod start_view;
#[cfg(target_os = "macos")]
mod suggestions;
mod sync;
#[cfg(target_os = "macos")]
mod sync_settings;
mod theme;
mod theme_preview;
#[cfg(target_os = "macos")]
mod ui;
#[cfg(target_os = "macos")]
mod updater;
#[cfg(target_os = "macos")]
mod welcome;
mod window;
#[cfg(target_os = "macos")]
mod zoom;

#[cfg(target_os = "macos")]
fn main() {
    app::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This version of T-Shirt only runs on macOS.");
}
