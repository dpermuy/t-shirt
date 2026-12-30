/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Keeping T-Shirt up to date.
//!
//! At every launch, and when the user chooses Check for Updates, a thread asks GitHub for the
//! latest release. When that is newer than the running app, the app shows what changed and asks
//! whether to install it. A version that the user skips is only offered again when they ask. If so, a thread downloads it, checks it and unpacks it next to the app.
//! The main thread then puts it in the place of the running app, quits, and a small script opens
//! the new app once this one is gone. Settings, pages and everything else live in Application Support, so they stay
//! as they are.
//!
//! Builds of your own have build number 0 and are never replaced.

use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use linktree::update;
use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSBundle, NSString, ns_string};

use crate::app::App;
use crate::{run_loop, ui};

/// What the signature of every release has to satisfy, see `mac/package.sh`. To sign with another
/// certificate, first release a version that accepts both.
const SIGNER: &str = "=identifier \"local.t-shirt.browser\" and \
    certificate leaf = H\"b92202758291d78d1bb77500228d07bd41759262\"";

/// Where to write to about T-Shirt.
const SUPPORT: &str = "support@trytshirt.app";
/// T-Shirt's own website.
const SITE: &str = "https://trytshirt.app";

/// The address of a page of T-Shirt's website, such as `privacy`.
pub fn site(page: &str) -> String {
    format!("{SITE}/{page}.html")
}

/// How many of a release's changes to show, so that the window fits on small screens.
const MOST_CHANGES: usize = 12;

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

/// The running app's version, as people see it, such as "1.0.0 (24)".
pub fn version() -> String {
    format!("{} ({})", short_version(), build())
}

/// The running app's version, such as "1.0.0".
fn short_version() -> String {
    info("CFBundleShortVersionString").unwrap_or_else(|| "?".into())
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

/// Whether a look for an update is under way.
static CHECKING: AtomicBool = AtomicBool::new(false);

/// Show the About window: the icon, name and version, when this version was released, and where
/// to write to, the policies and the licenses.
pub fn show_about(mtm: MainThreadMarker) {
    use objc2_app_kit::{
        NSAboutPanelOptionCredits, NSFont, NSFontAttributeName, NSLinkAttributeName,
        NSMutableParagraphStyle, NSParagraphStyleAttributeName, NSTextAlignment,
    };
    use objc2_foundation::{NSDictionary, NSMutableAttributedString, NSRange, NSURL};

    let released = match (info("TShirtReleaseDate"), build()) {
        (Some(date), 0) => format!("Built {}", long_date(&date)),
        (Some(date), _) => format!("Released {}", long_date(&date)),
        (None, _) => String::new(),
    };
    let mut links = vec![
        (SUPPORT, format!("mailto:{SUPPORT}")),
        ("Privacy Policy", site("privacy")),
        ("Terms", site("terms")),
    ];
    // Only packaged apps have the licenses of what they are made of.
    let licenses = NSBundle::mainBundle()
        .URLForResource_withExtension(Some(ns_string!("Acknowledgements")), Some(ns_string!("txt")));
    if let Some(address) = licenses.and_then(|url| url.absoluteString()) {
        links.push(("Licenses", address.to_string()));
    }
    let titles: Vec<_> = links.iter().map(|(title, _)| *title).collect();
    let text = format!("{released}\n{}", titles.join("\n"));
    let credits = NSMutableAttributedString::from_nsstring(&NSString::from_str(&text));
    let style = NSMutableParagraphStyle::new();
    style.setAlignment(NSTextAlignment::Center);
    let whole = NSRange::new(0, text.encode_utf16().count());
    // SAFETY: The attributes have the types that AppKit expects.
    unsafe {
        credits.addAttribute_value_range(NSParagraphStyleAttributeName, &style, whole);
        credits.addAttribute_value_range(
            NSFontAttributeName,
            &NSFont::systemFontOfSize(NSFont::smallSystemFontSize()),
            whole,
        );
        let mut start = released.encode_utf16().count() + 1;
        for (title, address) in &links {
            let length = title.encode_utf16().count();
            if let Some(url) = NSURL::URLWithString(&NSString::from_str(address)) {
                let range = NSRange::new(start, length);
                credits.addAttribute_value_range(NSLinkAttributeName, &url, range);
            }
            start += length + 1;
        }
    }
    // SAFETY: The credits are an attributed string, as AppKit expects.
    let options = unsafe {
        NSDictionary::from_slices(
            &[NSAboutPanelOptionCredits],
            &[&*credits as &objc2::runtime::AnyObject],
        )
    };
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: The options are those of the About panel.
    unsafe { app.orderFrontStandardAboutPanelWithOptions(&options) };
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

/// Download `url` into a file.
pub(crate) fn download_file(url: &str, file: &Path) -> Result<(), String> {
    curl(&["--output", path(file), url]).map(|_| ())
}

/// A time in seconds since 1970 as a date, such as "19 December 2026".
pub(crate) fn long_date_of_seconds(seconds: u64) -> String {
    // Howard Hinnant's algorithm for the civil date of a day since 1970.
    let days = (seconds / 86_400) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    long_date(&format!("{year}-{month:02}-{day:02}"))
}

/// "2026-12-19" as "19 December 2026".
fn long_date(date: &str) -> String {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let mut parts = date.split('-');
    let (Some(year), Some(month), Some(day)) = (parts.next(), parts.next(), parts.next()) else {
        return date.to_owned();
    };
    let month = month
        .parse::<usize>()
        .ok()
        .and_then(|month| MONTHS.get(month.wrapping_sub(1)));
    match (month, day.parse::<u32>()) {
        (Some(month), Ok(day)) => format!("{day} {month} {year}"),
        _ => date.to_owned(),
    }
}

/// Look for an update when the app starts, and offer it if there is one.
pub fn start() {
    if cfg!(feature = "automation") || std::env::var_os("T_SHIRT_NO_UPDATES").is_some() {
        return;
    }
    log::info!("This is T-Shirt {}", version());
    check(false);
}

/// Look for an update in the background and offer it if there is one. When `asked`, the user
/// chose Check for Updates, so the answer is shown either way.
pub fn check(asked: bool) {
    let build = build();
    let app = PathBuf::from(NSBundle::mainBundle().bundlePath().to_string());
    if build == 0 || app.extension().is_none_or(|extension| extension != "app") {
        if asked {
            tell(
                "This T-Shirt does not update itself",
                "It is a build of your own. Releases on GitHub update themselves.",
            );
        }
        return;
    }
    if CHECKING.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("Updater".into())
        .spawn(move || {
            let result = latest(build, &short_version());
            CHECKING.store(false, Ordering::Release);
            run_loop::defer_from_any_thread(move |browser| match result {
                Ok(Some(update))
                    if !asked && browser.settings().skipped_version == update.version =>
                {
                    log::info!("T-Shirt {} was skipped", update.version);
                },
                Ok(Some(update)) => offer(app, update),
                Ok(None) if asked => tell(
                    "T-Shirt is up to date",
                    &format!("You have the latest version, {}.", version()),
                ),
                Ok(None) => log::info!("T-Shirt is up to date"),
                Err(error) if asked => tell("Could not look for updates", &error),
                Err(error) => log::warn!("Could not look for updates: {error}"),
            });
        });
    if let Err(error) = spawned {
        CHECKING.store(false, Ordering::Release);
        log::warn!("Could not look for updates: {error}");
    }
}

/// The latest release, if it is newer than the running app.
fn latest(build: u32, version: &str) -> Result<Option<update::Update>, String> {
    // Tests offer releases of their own.
    let releases = std::env::var("T_SHIRT_RELEASES").unwrap_or_else(|_| update::RELEASES.into());
    let running = update::Running { version, build };
    Ok(update::update_from(&fetch(&releases)?, running))
}

/// Show what a new release brings and let the user choose whether to install it now.
fn offer(app: PathBuf, update: update::Update) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let message = format!(
        "You have {}. T-Shirt will quit and open again, with your Tees and settings as they \
         are.{}",
        version(),
        whats_new(&update.changes())
    );
    let version = match update.build {
        Some(build) => format!("{} ({build})", update.version),
        None => update.version.clone(),
    };
    let title = format!("T-Shirt {version} is available");
    ui::alert(
        None,
        &title,
        &message,
        &["Update", "Not Now", "Skip This Version"],
        None,
        mtm,
        move |button| match button {
            0 => download(app, update),
            2 => {
                if let Some(browser) = App::get() {
                    browser.change_settings(|settings| settings.skipped_version = update.version);
                }
            },
            _ => {},
        },
    );
}

/// The changes of a release as a list under a heading, or nothing if there are none.
fn whats_new(changes: &[&str]) -> String {
    if changes.is_empty() {
        return String::new();
    }
    let mut text = String::from("\n\nWhat’s new:");
    for change in changes.iter().take(MOST_CHANGES) {
        text += &format!("\n• {change}");
    }
    if changes.len() > MOST_CHANGES {
        text += &format!("\n• And {} more", changes.len() - MOST_CHANGES);
    }
    text
}

/// Download, check and install an update the user accepted.
fn download(app: PathBuf, update: update::Update) {
    let identifier = info("CFBundleIdentifier").unwrap_or_default();
    let spawned = std::thread::Builder::new()
        .name("Updater".into())
        .spawn(move || {
            let staged = prepare(&app, &identifier, &update);
            run_loop::defer_from_any_thread(move |app| match staged {
                Ok(staged) => install(app, staged),
                Err(error) => tell("Could not update T-Shirt", &error),
            });
        });
    if let Err(error) = spawned {
        tell("Could not update T-Shirt", &error.to_string());
    }
}

/// Show a message about updating.
fn tell(title: &str, message: &str) {
    if let Some(mtm) = MainThreadMarker::new() {
        ui::alert(None, title, message, &["OK"], None, mtm, |_| {});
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

fn prepare(app: &Path, identifier: &str, update: &update::Update) -> Result<Staged, String> {
    log::info!("Downloading T-Shirt {}", update.tag);
    let folder = app
        .parent()
        .ok_or("The app is not in a folder")?
        .join(STAGING);
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir(&folder)
        .map_err(|error| format!("Could not write next to {}: {error}", app.display()))?;
    let staged = unpack(update, &folder, identifier).map(|new| Staged {
        app: app.to_owned(),
        new,
        folder: folder.clone(),
        tag: update.tag.clone(),
    });
    if staged.is_err() {
        let _ = fs::remove_dir_all(&folder);
    }
    staged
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
    check_signer(&new)?;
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
    let is_claimed = read("CFBundleShortVersionString")? == update.version &&
        update
            .build
            .is_none_or(|build| read("CFBundleVersion").ok() == Some(build.to_string()));
    if !is_claimed {
        return Err("The download is not the release that it claims to be".into());
    }
    Ok(new)
}

/// Check that an app is T-Shirt and was signed with the certificate of its releases, so that
/// putting a file on the release page is not enough to get it onto Macs.
fn check_signer(app: &Path) -> Result<(), String> {
    run("/usr/bin/codesign", &["--verify", "--strict", &format!("-R{SIGNER}"), path(app)])
        .map(|_| ())
        .map_err(|error| {
            format!(
                "The download is not signed by the makers of T-Shirt, so it was not installed. \
                 {error}"
            )
        })
}

/// Put the new app in the place of the running one, or leave everything as it was and say why.
fn swap(staged: &Staged) -> Result<(), String> {
    let old = staged.folder.join("Old.app");
    if let Err(error) = fs::rename(&staged.app, &old) {
        let _ = fs::remove_dir_all(&staged.folder);
        return Err(format!(
            "The new version could not replace {}: {error}. You still have the version you had.",
            staged.app.display()
        ));
    }
    if let Err(error) = fs::rename(&staged.new, &staged.app) {
        if fs::rename(&old, &staged.app).is_err() {
            // The folder has the only copy of the app now, so it has to stay.
            return Err(format!(
                "The new version could not be put in place: {error}. Your T-Shirt is now at {}. \
                 Move it back to {}, or download T-Shirt again from {SITE}.",
                old.display(),
                staged.app.display()
            ));
        }
        let _ = fs::remove_dir_all(&staged.folder);
        return Err(format!(
            "The new version could not be put in place: {error}. You still have the version you \
             had."
        ));
    }
    Ok(())
}

/// Put the new app in the place of the running one, quit, and have the new one opened.
fn install(app: &App, staged: Staged) {
    if let Err(error) = swap(&staged) {
        log::error!("Could not install T-Shirt {}: {error}", staged.tag);
        tell("Could not update T-Shirt", &error);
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
        tell(
            "T-Shirt was updated",
            "It could not open again by itself. Quit T-Shirt and open it to use the new version.",
        );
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A running app and a new one, each a folder with a file that tells them apart.
    fn staged(name: &str) -> (PathBuf, Staged) {
        let root = std::env::temp_dir().join(format!("t-shirt-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let staged = Staged {
            app: root.join("T-Shirt.app"),
            new: root.join(STAGING).join("T-Shirt.app"),
            folder: root.join(STAGING),
            tag: "v1.0.1".into(),
        };
        for (app, version) in [(&staged.app, "old"), (&staged.new, "new")] {
            fs::create_dir_all(app).unwrap();
            fs::write(app.join("version"), version).unwrap();
        }
        (root, staged)
    }

    fn installed(staged: &Staged) -> Option<String> {
        fs::read_to_string(staged.app.join("version")).ok()
    }

    #[test]
    fn puts_the_new_app_in_place() {
        let (root, staged) = staged("swap");
        assert_eq!(swap(&staged), Ok(()));
        assert_eq!(installed(&staged).as_deref(), Some("new"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn keeps_the_old_app_and_says_why_when_the_new_one_does_not_fit() {
        let (root, staged) = staged("missing");
        fs::remove_dir_all(&staged.new).unwrap();
        let error = swap(&staged).unwrap_err();
        assert!(error.contains("You still have the version you had"), "{error}");
        assert_eq!(installed(&staged).as_deref(), Some("old"));
        assert!(!staged.folder.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn says_why_when_the_old_app_cannot_be_moved() {
        let (root, mut staged) = staged("stuck");
        staged.app = root.join("Elsewhere.app");
        let error = swap(&staged).unwrap_err();
        assert!(error.contains("Elsewhere.app"), "{error}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refuses_an_app_that_somebody_else_signed() {
        let root = std::env::temp_dir().join(format!("t-shirt-signed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let fake = root.join("fake");
        fs::copy("/usr/bin/true", &fake).unwrap();
        // It claims to be T-Shirt, and nothing is wrong with its signature.
        let identifier = ["--force", "--sign", "-", "--identifier", "local.t-shirt.browser"];
        run("/usr/bin/codesign", &[&identifier[..], &[path(&fake)]].concat()).unwrap();
        run("/usr/bin/codesign", &["--verify", "--strict", path(&fake)]).unwrap();
        let error = check_signer(&fake).unwrap_err();
        assert!(error.contains("not signed by the makers of T-Shirt"), "{error}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn lists_what_is_new() {
        assert_eq!(whats_new(&[]), "");
        assert_eq!(whats_new(&["A", "B"]), "\n\nWhat’s new:\n• A\n• B");
        let many = vec!["A"; MOST_CHANGES + 3];
        assert!(whats_new(&many).ends_with("\n• And 3 more"));
    }
}
