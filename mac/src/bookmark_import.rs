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
    /// Its apps, any of which shows that it is installed.
    apps: &'static [&'static str],
    kind: Kind,
}

#[derive(Clone, Copy)]
enum Kind {
    Safari,
    /// Chrome or one made from it, with its folder in Application Support.
    Chromium(&'static str),
    Firefox,
}

const fn chromium(
    name: &'static str,
    app: &'static [&'static str],
    folder: &'static str,
) -> Browser {
    Browser {
        name,
        apps: app,
        kind: Kind::Chromium(folder),
    }
}

const BROWSERS: &[Browser] = &[
    Browser {
        name: "Safari",
        apps: &["Safari.app", "Safari Technology Preview.app"],
        kind: Kind::Safari,
    },
    chromium("Chrome", &["Google Chrome.app"], "Google/Chrome"),
    chromium(
        "Chrome Beta",
        &["Google Chrome Beta.app"],
        "Google/Chrome Beta",
    ),
    chromium(
        "Chrome Dev",
        &["Google Chrome Dev.app"],
        "Google/Chrome Dev",
    ),
    chromium(
        "Chrome Canary",
        &["Google Chrome Canary.app"],
        "Google/Chrome Canary",
    ),
    chromium("Chromium", &["Chromium.app"], "Chromium"),
    chromium("Arc", &["Arc.app"], "Arc/User Data"),
    chromium("Dia", &["Dia.app"], "Dia/User Data"),
    chromium(
        "Brave",
        &["Brave Browser.app"],
        "BraveSoftware/Brave-Browser",
    ),
    chromium("Edge", &["Microsoft Edge.app"], "Microsoft Edge"),
    chromium("Vivaldi", &["Vivaldi.app"], "Vivaldi"),
    chromium("Opera", &["Opera.app"], "com.operasoftware.Opera"),
    Browser {
        name: "Firefox",
        apps: &[
            "Firefox.app",
            "Firefox Developer Edition.app",
            "Firefox Nightly.app",
        ],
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
    /// The folder with everything the browser keeps.
    fn folder(&self) -> PathBuf {
        match self.kind {
            Kind::Safari => library().join("Safari"),
            Kind::Chromium(folder) => application_support().join(folder),
            Kind::Firefox => application_support().join("Firefox/Profiles"),
        }
    }

    /// Whether the browser is on this Mac. Its folder may be there but closed to other apps, so
    /// its app counts too.
    fn is_installed(&self) -> bool {
        let home = dirs::home_dir().unwrap_or_default();
        let has_app = self.apps.iter().any(|app| {
            Path::new("/Applications").join(app).exists() ||
                home.join("Applications").join(app).exists()
        });
        has_app || self.folder().exists()
    }

    /// The bookmarks of every profile. With several profiles, each gets a folder of its own.
    fn read(&self) -> Result<Vec<Imported>, String> {
        let mut profiles = match self.kind {
            Kind::Safari => return read_safari(&self.folder().join("Bookmarks.plist")),
            Kind::Chromium(_) => {
                // Opera keeps one profile right in its folder, the others one in each folder.
                let mut files = vec![(String::new(), self.folder().join("Bookmarks"))];
                files.extend(
                    self.subfolders()?
                        .into_iter()
                        .map(|(name, path)| (name, path.join("Bookmarks"))),
                );
                files
                    .into_iter()
                    .filter(|(_, file)| file.exists())
                    .map(|(name, file)| {
                        let json =
                            std::fs::read_to_string(&file).map_err(|error| self.explain(error))?;
                        Ok((name, bookmarks::from_chrome(&json)?))
                    })
                    .collect::<Result<Vec<_>, String>>()?
            },
            Kind::Firefox => self
                .subfolders()?
                .into_iter()
                .map(|(name, path)| (name, path.join("places.sqlite")))
                .filter(|(_, places)| places.exists())
                .map(|(name, places)| {
                    // Firefox profiles are named like "x1y2z3.default-release".
                    let name = name
                        .split_once('.')
                        .map_or(name.clone(), |(_, name)| name.to_owned());
                    Ok((name, read_firefox(&places)?))
                })
                .collect::<Result<Vec<_>, String>>()?,
        };
        profiles.retain(|(_, items)| !items.is_empty());
        Ok(match profiles.len() {
            1 => profiles.remove(0).1,
            _ => profiles
                .into_iter()
                .map(|(name, items)| Imported::folder(name, items))
                .collect(),
        })
    }

    /// The folders in the browser's folder, by name.
    fn subfolders(&self) -> Result<Vec<(String, PathBuf)>, String> {
        let mut folders: Vec<_> = std::fs::read_dir(self.folder())
            .map_err(|error| self.explain(error))?
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_dir())
            .map(|entry| {
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    entry.path(),
                )
            })
            .collect();
        folders.sort();
        Ok(folders)
    }

    /// What to say when the browser's files cannot be read.
    fn explain(&self, error: std::io::Error) -> String {
        match error.kind() {
            std::io::ErrorKind::PermissionDenied => format!(
                "macOS keeps the data of {} private. To bring its bookmarks over, open System \
                 Settings, then Privacy & Security, then Full Disk Access, turn it on for T-Shirt, \
                 and try again.",
                self.name
            ),
            std::io::ErrorKind::NotFound => format!("{} has no bookmarks on this Mac.", self.name),
            _ => error.to_string(),
        }
    }
}

fn read_safari(file: &Path) -> Result<Vec<Imported>, String> {
    let output = Command::new("/usr/bin/plutil")
        .args(["-convert", "xml1", "-o", "-"])
        .arg(file)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(FULL_DISK_ACCESS.into());
    }
    bookmarks::from_safari(&String::from_utf8_lossy(&output.stdout))
}

/// Firefox locks its database while it runs, so read a copy, with its journal.
fn read_firefox(places: &Path) -> Result<Vec<Imported>, String> {
    let copy =
        std::env::temp_dir().join(format!("T-Shirt Firefox bookmarks {}", std::process::id()));
    std::fs::create_dir_all(&copy).map_err(|error| error.to_string())?;
    let copied = copy.join("places.sqlite");
    let result = std::fs::copy(places, &copied)
        .map_err(|error| error.to_string())
        .and_then(|_| {
            let journal = places.with_file_name("places.sqlite-wal");
            if journal.exists() {
                let _ = std::fs::copy(&journal, copy.join("places.sqlite-wal"));
            }
            bookmarks::from_firefox(&copied)
        });
    let _ = std::fs::remove_dir_all(&copy);
    result
}

const FULL_DISK_ACCESS: &str = "macOS keeps Safari's bookmarks private. To bring them over, open \
    System Settings, then Privacy & Security, then Full Disk Access, turn it on for T-Shirt, and \
    try again.";

/// The browsers that are on this Mac.
pub fn browsers() -> Vec<Browser> {
    BROWSERS
        .iter()
        .copied()
        .filter(Browser::is_installed)
        .collect()
}

/// Bring over the bookmarks of the browser at `index` in [`browsers`], in the background.
pub fn import(index: usize) {
    let Some(browser) = browsers().get(index).copied() else {
        return;
    };
    std::thread::spawn(move || {
        let result = browser.read();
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
