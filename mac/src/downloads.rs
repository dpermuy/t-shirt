/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Saving files that pages point to.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use linktree::DownloadState;
use servo::{Download, DownloadEvent};

use crate::app::App;
use crate::run_loop::defer_from_any_thread;

/// How often the progress is shown.
const UPDATE_INTERVAL: Duration = Duration::from_millis(250);

pub struct Progress {
    received: AtomicU64,
    length: Option<u64>,
    is_cancelled: AtomicBool,
}

#[derive(Default)]
pub struct Downloads {
    /// The downloads that are still running, by their id in the library.
    running: RefCell<HashMap<i64, Arc<Progress>>>,
}

impl Downloads {
    pub fn is_busy(&self) -> bool {
        !self.running.borrow().is_empty()
    }

    pub fn start(&self, app: &App, download: Download) {
        let directory = directory();
        let name = file_name(
            download.suggested_name.as_deref(),
            download.url.as_url(),
            download.mime_type.as_deref(),
        );
        let path = unused_path(&directory, &name);
        let id = app.with_store(|store| store.add_download(download.url.as_str(), &path));
        let progress = Arc::new(Progress {
            received: AtomicU64::new(0),
            length: download.length,
            is_cancelled: AtomicBool::new(false),
        });
        self.running.borrow_mut().insert(id, progress.clone());
        update_panels(app);

        let result = std::thread::Builder::new()
            .name("Download".to_owned())
            .spawn(move || {
                let result = save(download, &path, &progress);
                if let Err(error) = &result {
                    log::warn!("Could not download {}: {error}", path.display());
                }
                let state = match result {
                    Ok(()) => DownloadState::Finished,
                    Err(_) => DownloadState::Failed,
                };
                defer_from_any_thread(move |app| {
                    app.downloads.running.borrow_mut().remove(&id);
                    app.with_store(|store| store.set_download_state(id, state));
                    update_panels(app);
                });
            });
        if let Err(error) = result {
            log::error!("Could not start a download: {error}");
            self.running.borrow_mut().remove(&id);
            app.with_store(|store| store.set_download_state(id, DownloadState::Failed));
        }
    }

    /// Stop a download if it is running, and take it off the list.
    pub fn remove(&self, app: &App, id: i64) {
        if let Some(progress) = self.running.borrow().get(&id) {
            progress.is_cancelled.store(true, Ordering::Relaxed);
        }
        app.with_store(|store| store.remove_download(id));
        update_panels(app);
    }

    /// A description of how far a running download is.
    pub fn progress(&self, id: i64) -> Option<String> {
        let running = self.running.borrow();
        let progress = running.get(&id)?;
        let received = progress.received.load(Ordering::Relaxed);
        Some(match progress.length.filter(|length| *length > 0) {
            Some(length) => format!(
                "{} of {} · {}%",
                size_text(received),
                size_text(length),
                (received * 100 / length).min(100)
            ),
            None => size_text(received),
        })
    }
}

/// Where files go. Tests use a directory of their own.
pub fn directory() -> PathBuf {
    if let Some(directory) = std::env::var_os("T_SHIRT_DOWNLOADS") {
        return directory.into();
    }
    dirs::download_dir().unwrap_or_else(std::env::temp_dir)
}

fn update_panels(app: &App) {
    for window in app.windows() {
        window.refresh_downloads(app);
    }
}

fn save(download: Download, path: &Path, progress: &Progress) -> Result<(), String> {
    let to_text = |error: std::io::Error| error.to_string();
    // The file only gets its real name when it is complete.
    let mut partial = path.as_os_str().to_owned();
    partial.push(".download");
    let partial = PathBuf::from(partial);
    let mut file = File::create_new(&partial).map_err(to_text)?;
    let mut last_update = Instant::now();

    let mut receive = || -> Result<(), String> {
        loop {
            if progress.is_cancelled.load(Ordering::Relaxed) {
                return Err("Cancelled".to_owned());
            }
            match download.events.recv_timeout(UPDATE_INTERVAL) {
                Ok(DownloadEvent::Data(data)) => {
                    file.write_all(&data).map_err(to_text)?;
                    progress
                        .received
                        .fetch_add(data.len() as u64, Ordering::Relaxed);
                },
                Ok(DownloadEvent::Finished) => return file.sync_all().map_err(to_text),
                Ok(DownloadEvent::Failed(reason)) => return Err(reason),
                Err(error) if error.is_timeout() => continue,
                Err(_) => return Err("The connection was lost".to_owned()),
            }
            if last_update.elapsed() > UPDATE_INTERVAL {
                last_update = Instant::now();
                defer_from_any_thread(update_panels);
            }
        }
    };
    let result = receive().and_then(|()| {
        quarantine(&partial)?;
        // Something else may have taken the name in the meantime.
        let path = match path.exists() {
            true => unused_path(
                path.parent().unwrap_or(Path::new("/")),
                &path.file_name().unwrap_or_default().to_string_lossy(),
            ),
            false => path.to_owned(),
        };
        std::fs::rename(&partial, path).map_err(to_text)
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    result
}

/// Mark a file as coming from the internet, so that macOS checks it before opening it.
fn quarantine(path: &Path) -> Result<(), String> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let path = CString::new(path.as_os_str().as_bytes()).map_err(|error| error.to_string())?;
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs());
    let value = format!("0081;{time:08x};T-Shirt;");
    // SAFETY: The pointers are valid for the duration of the call, and the length is right.
    let result = unsafe {
        libc::setxattr(
            path.as_ptr(),
            c"com.apple.quarantine".as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    match result {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error().to_string()),
    }
}

/// Find a name for the file. Suggestions come from the internet, so only a plain name is left.
fn file_name(suggested: Option<&str>, url: &url::Url, mime_type: Option<&str>) -> String {
    let from_url = || {
        let segment = url.path_segments()?.next_back()?;
        let name = percent_decode(segment);
        (!name.is_empty() && url.scheme() != "data" && url.scheme() != "blob").then_some(name)
    };
    let name = suggested
        .map(str::to_owned)
        .or_else(from_url)
        .unwrap_or_default();
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = name
        .chars()
        .map(|character| match character {
            ':' => '-',
            _ => character,
        })
        .filter(|character| !character.is_control() && !is_invisible(*character))
        .collect();
    // A leading dot would hide the file.
    let name = name.trim().trim_start_matches('.').trim();
    let mut name = match name {
        "" => "Download".to_owned(),
        _ => name.to_owned(),
    };
    if !name.contains('.') {
        let extension = mime_type
            .and_then(|mime_type| mime_type.split(';').next())
            .and_then(extension_for);
        if let Some(extension) = extension {
            name = format!("{name}.{extension}");
        }
    }
    shorten(&name, 200)
}

/// Characters that can make a name look like it has a different ending.
fn is_invisible(character: char) -> bool {
    matches!(character, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

fn extension_for(mime_type: &str) -> Option<&'static str> {
    Some(match mime_type.trim() {
        "application/pdf" => "pdf",
        "application/zip" => "zip",
        "application/json" => "json",
        "text/csv" => "csv",
        "text/plain" => "txt",
        "text/html" => "html",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/svg+xml" => "svg",
        _ => return None,
    })
}

/// Limit the number of bytes without losing the ending.
fn shorten(name: &str, limit: usize) -> String {
    if name.len() <= limit {
        return name.to_owned();
    }
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if extension.len() <= 10 => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    let end = (0..=limit - extension.len())
        .rev()
        .find(|end| stem.is_char_boundary(*end))
        .unwrap_or(0);
    format!("{}{extension}", &stem[..end])
}

fn percent_decode(text: &str) -> String {
    let query = format!("x={}", text.replace('+', "%2B").replace('&', "%26"));
    url::form_urlencoded::parse(query.as_bytes())
        .next()
        .map(|(_, value)| value.into_owned())
        .unwrap_or_default()
}

/// Add a number to the name if there already is such a file.
fn unused_path(directory: &Path, name: &str) -> PathBuf {
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    let is_free = |path: &PathBuf| {
        let partial = directory.join(format!(
            "{}.download",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
        path.symlink_metadata().is_err() && partial.symlink_metadata().is_err()
    };
    std::iter::once(directory.join(name))
        .chain((2..).map(|number| directory.join(format!("{stem} {number}{extension}"))))
        .find(is_free)
        .expect("There are infinitely many numbers")
}

fn size_text(bytes: u64) -> String {
    let units = ["KB", "MB", "GB", "TB"];
    let mut size = bytes as f64 / 1000.0;
    let mut unit = 0;
    while size >= 1000.0 && unit + 1 < units.len() {
        size /= 1000.0;
        unit += 1;
    }
    match unit {
        0 => format!("{size:.0} KB"),
        _ => format!("{size:.1} {}", units[unit]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe() {
        let url = url::Url::parse("https://a.com/files/My%20Report%2B.pdf?x=1").unwrap();
        for (suggested, expected) in [
            (None, "My Report+.pdf"),
            (Some("a.zip"), "a.zip"),
            (Some("../../.ssh/authorized_keys"), "authorized_keys"),
            (Some("..\\..\\evil.exe"), "evil.exe"),
            (Some(".zshrc"), "zshrc"),
            (Some(".."), "Download"),
            (Some("a:b\n.txt"), "a-b.txt"),
            (Some("photo\u{202E}gpj.app"), "photogpj.app"),
        ] {
            assert_eq!(file_name(suggested, &url, None), expected);
        }
        let data = url::Url::parse("data:text/csv,a").unwrap();
        assert_eq!(
            file_name(None, &data, Some("text/csv; charset=x")),
            "Download.csv"
        );
        let long = format!("{}.txt", "é".repeat(300));
        let short = file_name(Some(&long), &url, None);
        assert!(short.len() <= 200 && short.ends_with("é.txt"));
    }

    #[test]
    fn existing_files_are_not_replaced() {
        let directory = std::env::temp_dir().join(format!("t-shirt-test-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        assert_eq!(unused_path(&directory, "a.txt"), directory.join("a.txt"));
        std::fs::write(directory.join("a.txt"), "").unwrap();
        std::fs::write(directory.join("a 2.txt.download"), "").unwrap();
        assert_eq!(unused_path(&directory, "a.txt"), directory.join("a 3.txt"));
        std::fs::remove_dir_all(directory).unwrap();
    }
}
