/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Bringing over the bookmarks of the other browsers on this Mac.

use std::path::{Path, PathBuf};
use std::process::Command;

use linktree::bookmarks::{self, Imported};

use crate::app::App;
use crate::{run_loop, ui};

/// A browser whose bookmarks can be brought over.
#[derive(Clone, Copy)]
pub struct Browser {
    pub name: &'static str,
    kind: Kind,
}

#[derive(Clone, Copy)]
enum Kind {
    Safari,
    /// Chrome or one made from it, with its folder in Application Support.
    Chromium(&'static str),
    Firefox,
}

const BROWSERS: &[Browser] = &[
    Browser {
        name: "Safari",
        kind: Kind::Safari,
    },
    Browser {
        name: "Chrome",
        kind: Kind::Chromium("Google/Chrome"),
    },
    Browser {
        name: "Arc",
        kind: Kind::Chromium("Arc/User Data"),
    },
    Browser {
        name: "Brave",
        kind: Kind::Chromium("BraveSoftware/Brave-Browser"),
    },
    Browser {
        name: "Edge",
        kind: Kind::Chromium("Microsoft Edge"),
    },
    Browser {
        name: "Firefox",
        kind: Kind::Firefox,
    },
];

fn library() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join("Library")
}

fn application_support() -> PathBuf {
    library().join("Application Support")
}

impl Browser {
    /// Where the browser keeps its bookmarks, if it is installed.
    fn file(&self) -> Option<PathBuf> {
        let file = match self.kind {
            // Safari's folder is always there, but reading it needs Full Disk Access.
            Kind::Safari => library().join("Safari/Bookmarks.plist"),
            Kind::Chromium(folder) => application_support().join(folder).join("Default/Bookmarks"),
            Kind::Firefox => firefox_places()?,
        };
        match self.kind {
            Kind::Safari => Some(file),
            _ => file.exists().then_some(file),
        }
    }

    fn read(&self, file: &Path) -> Result<Vec<Imported>, String> {
        match self.kind {
            Kind::Safari => {
                let output = Command::new("/usr/bin/plutil")
                    .args(["-convert", "xml1", "-o", "-"])
                    .arg(file)
                    .output()
                    .map_err(|error| error.to_string())?;
                if !output.status.success() {
                    return Err(FULL_DISK_ACCESS.into());
                }
                bookmarks::from_safari(&String::from_utf8_lossy(&output.stdout))
            },
            Kind::Chromium(_) => {
                let json = std::fs::read_to_string(file).map_err(|error| error.to_string())?;
                bookmarks::from_chrome(&json)
            },
            Kind::Firefox => {
                // Firefox locks its database while it runs, so read a copy, with its journal.
                let copy = std::env::temp_dir()
                    .join(format!("T-Shirt Firefox bookmarks {}", std::process::id()));
                std::fs::create_dir_all(&copy).map_err(|error| error.to_string())?;
                let places = copy.join("places.sqlite");
                let result = std::fs::copy(file, &places)
                    .map_err(|error| error.to_string())
                    .and_then(|_| {
                        let journal = file.with_file_name("places.sqlite-wal");
                        if journal.exists() {
                            let _ = std::fs::copy(&journal, copy.join("places.sqlite-wal"));
                        }
                        bookmarks::from_firefox(&places)
                    });
                let _ = std::fs::remove_dir_all(&copy);
                result
            },
        }
    }
}

const FULL_DISK_ACCESS: &str = "macOS keeps Safari's bookmarks private. To bring them over, open \
    System Settings, then Privacy & Security, then Full Disk Access, turn it on for T-Shirt, and \
    try again.";

/// The places database of the Firefox profile used last.
fn firefox_places() -> Option<PathBuf> {
    let profiles = application_support().join("Firefox/Profiles");
    std::fs::read_dir(profiles)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("places.sqlite"))
        .filter(|places| places.exists())
        .max_by_key(|places| places.metadata().and_then(|data| data.modified()).ok())
}

/// The browsers that are on this Mac.
pub fn browsers() -> Vec<Browser> {
    BROWSERS
        .iter()
        .copied()
        .filter(|browser| browser.file().is_some())
        .collect()
}

/// Bring over the bookmarks of the browser at `index` in [`browsers`], in the background.
pub fn import(index: usize) {
    let Some(browser) = browsers().get(index).copied() else {
        return;
    };
    std::thread::spawn(move || {
        let result = browser
            .file()
            .ok_or_else(|| format!("{} has no bookmarks on this Mac.", browser.name))
            .and_then(|file| browser.read(&file));
        run_loop::defer_from_any_thread(move |app| finish(app, browser, result));
    });
}

fn finish(app: &App, browser: Browser, result: Result<Vec<Imported>, String>) {
    let (title, message) = match result {
        Ok(imported) if imported.is_empty() => {
            (format!("{} has no bookmarks", browser.name), String::new())
        },
        Ok(imported) => {
            let folder = format!("From {}", browser.name);
            match app.edit(|library| library.import_bookmarks(&folder, &imported)) {
                Ok(id) => {
                    if let Some(window) = app.front_window() {
                        window.select(app, id);
                    }
                    let count = Imported::count(&imported);
                    (
                        format!("Brought over {count} bookmarks from {}", browser.name),
                        format!("They are in the folder {folder}, in Bookmarks."),
                    )
                },
                Err(_) => (
                    format!("Could not bring over the bookmarks of {}", browser.name),
                    String::new(),
                ),
            }
        },
        Err(error) => (
            format!("Could not read the bookmarks of {}", browser.name),
            error,
        ),
    };
    let window = app.front_window();
    ui::alert(
        window.as_ref().map(|window| &*window.ns),
        &title,
        &message,
        &["OK"],
        None,
        app.mtm,
        |_| {},
    );
}
