/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Keeping T-Shirt up to date.
//!
//! At every launch a thread asks GitHub for the latest release. When that is newer than the
//! running app, the thread downloads it, checks it and unpacks it next to the app. The main thread
//! then puts it in the place of the running app, quits, and a small script opens the new app once
//! this one is gone. Settings, pages and everything else live in Application Support, so they stay
//! as they are.
//!
//! Builds of your own have build number 0 and are never replaced.

use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use linktree::update;
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSBundle, NSString, ns_string};

use crate::app::App;
use crate::run_loop;

/// Where the new app is unpacked, next to the running one, so that moving it in place is a rename.
const STAGING: &str = ".T-Shirt-update";

/// Waits for the app (`$1`) to quit, removes what is left of the update (`$3`) and opens the new
/// app (`$2`). If the app is still running after a minute, because the user chose not to quit
/// after all, the new app starts at the next launch instead.
const RELAUNCH: &str = r#"
for _ in $(seq 600); do kill -0 "$1" 2>/dev/null || break; sleep 0.1; done
rm -rf "$3"
kill -0 "$1" 2>/dev/null || exec /usr/bin/open "$2"
"#;

/// The running app's version, as people see it, such as "0.1.0 (4)".
pub fn version() -> String {
    format!(
        "{} ({})",
        info("CFBundleShortVersionString").unwrap_or_else(|| "?".into()),
        build()
    )
}

/// The running app's build number: 0 for a build of your own.
fn build() -> u32 {
    info("CFBundleVersion")
        .and_then(|build| build.parse().ok())
        .unwrap_or(0)
}

fn info(key: &str) -> Option<String> {
    NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&NSString::from_str(key))?
        .downcast::<NSString>()
        .ok()
        .map(|value| value.to_string())
}

/// Look for an update in the background.
pub fn start() {
    if cfg!(feature = "automation") || std::env::var_os("T_SHIRT_NO_UPDATES").is_some() {
        return;
    }
    let build = build();
    log::info!("This is T-Shirt {}", version());
    if build == 0 {
        return;
    }
    let app = PathBuf::from(NSBundle::mainBundle().bundlePath().to_string());
    if app.extension().is_none_or(|extension| extension != "app") {
        return;
    }
    let identifier = NSBundle::mainBundle()
        .objectForInfoDictionaryKey(ns_string!("CFBundleIdentifier"))
        .and_then(|value| value.downcast::<NSString>().ok())
        .map(|value| value.to_string())
        .unwrap_or_default();
    let spawned = std::thread::Builder::new()
        .name("Updater".into())
        .spawn(move || match prepare(&app, build, &identifier) {
            Ok(Some(staged)) => run_loop::defer_from_any_thread(move |app| install(app, staged)),
            Ok(None) => log::info!("T-Shirt is up to date"),
            Err(error) => log::warn!("Could not update T-Shirt: {error}"),
        });
    if let Err(error) = spawned {
        log::warn!("Could not look for an update: {error}");
    }
}

/// A new app, unpacked and checked.
struct Staged {
    /// The running app.
    app: PathBuf,
    /// The new one.
    new: PathBuf,
    /// The folder that holds it.
    folder: PathBuf,
    tag: String,
}

fn prepare(app: &Path, build: u32, identifier: &str) -> Result<Option<Staged>, String> {
    // Tests offer releases of their own.
    let releases = std::env::var("T_SHIRT_RELEASES").unwrap_or_else(|_| update::RELEASES.into());
    let answer = fetch(&releases)?;
    let Some(update) = update::update_from(&answer, build) else {
        return Ok(None);
    };
    log::info!("Downloading T-Shirt {}", update.tag);
    let folder = app
        .parent()
        .ok_or("The app is not in a folder")?
        .join(STAGING);
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir(&folder)
        .map_err(|error| format!("Could not write next to {}: {error}", app.display()))?;
    let staged = unpack(&update, &folder, identifier).map(|new| Staged {
        app: app.to_owned(),
        new,
        folder: folder.clone(),
        tag: update.tag.clone(),
    });
    if staged.is_err() {
        let _ = fs::remove_dir_all(&folder);
    }
    staged.map(Some)
}

/// Download the update into `folder`, check it and unpack it. Returns the new app.
fn unpack(update: &update::Update, folder: &Path, identifier: &str) -> Result<PathBuf, String> {
    let zip = folder.join("T-Shirt.zip");
    curl(&["--output", path(&zip), &update.archive])?;
    let expected = update::checksum_in(&fetch(&update.checksum)?)
        .ok_or("The release has no proper checksum")?;
    let actual = update::checksum_in(&run("/usr/bin/shasum", &["-a", "256", path(&zip)])?)
        .ok_or("Could not compute the checksum of the download")?;
    if expected != actual {
        return Err("The download is damaged".into());
    }
    run("/usr/bin/ditto", &["-x", "-k", path(&zip), path(folder)])?;
    let _ = fs::remove_file(&zip);

    let new = folder.join("T-Shirt.app");
    run("/usr/bin/codesign", &["--verify", "--strict", path(&new)])?;
    let plist = new.join("Contents/Info.plist");
    let read = |key: &str| {
        run(
            "/usr/libexec/PlistBuddy",
            &["-c", &format!("Print :{key}"), path(&plist)],
        )
        .map(|value| value.trim().to_owned())
    };
    if read("CFBundleIdentifier")? != identifier {
        return Err("The download is a different app".into());
    }
    if read("CFBundleVersion")? != update.build.to_string() {
        return Err("The download is not the release that it claims to be".into());
    }
    Ok(new)
}

/// Put the new app in the place of the running one, quit, and have the new one opened.
fn install(app: &App, staged: Staged) {
    let old = staged.folder.join("Old.app");
    if let Err(error) = fs::rename(&staged.app, &old) {
        log::warn!("Could not move {} aside: {error}", staged.app.display());
        let _ = fs::remove_dir_all(&staged.folder);
        return;
    }
    if let Err(error) = fs::rename(&staged.new, &staged.app) {
        log::warn!("Could not put T-Shirt {} in place: {error}", staged.tag);
        if fs::rename(&old, &staged.app).is_err() {
            log::error!("T-Shirt was left at {}", old.display());
            return;
        }
        let _ = fs::remove_dir_all(&staged.folder);
        return;
    }
    log::info!("Installed T-Shirt {}; opening it", staged.tag);
    let relaunch = Command::new("/bin/sh")
        .args(["-c", RELAUNCH, "relaunch"])
        .arg(std::process::id().to_string())
        .arg(&staged.app)
        .arg(&staged.folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    if let Err(error) = relaunch {
        // The new app starts at the next launch.
        log::warn!("Could not reopen T-Shirt: {error}");
        return;
    }
    NSApplication::sharedApplication(app.mtm).terminate(None);
}

/// Run curl, which gives up on errors, follows redirections and does not wait forever.
fn curl(arguments: &[&str]) -> Result<String, String> {
    let mut all = vec![
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--retry",
        "2",
        "--connect-timeout",
        "20",
        "--max-time",
        "900",
    ];
    all.extend_from_slice(arguments);
    run("/usr/bin/curl", &all)
}

/// The text at `url`.
fn fetch(url: &str) -> Result<String, String> {
    curl(&["--header", "Accept: application/vnd.github+json", url])
}

fn path(path: &Path) -> &str {
    path.to_str().unwrap_or_default()
}

/// Run a program that is part of macOS and return what it prints.
fn run(program: &str, arguments: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("Could not run {program}: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "{program} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
