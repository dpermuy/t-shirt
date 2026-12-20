/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Saving files that pages point to.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use block2::RcBlock;
use linktree::DownloadState;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, Message, define_class, msg_send};
use objc2_foundation::{NSData, NSError, NSProgressReporting, NSString, NSURL, NSURLResponse};
use objc2_web_kit::{WKDownload, WKDownloadDelegate};

use crate::app::App;
use crate::run_loop::defer;

/// How often the panels show how far downloads are.
const UPDATE_INTERVAL: f64 = 0.25;

pub struct DelegateState {
    /// The download's id in the library, once it has a file.
    id: Cell<Option<i64>>,
    path: RefCell<PathBuf>,
}

define_class!(
    /// Tells the app where a download goes, and when it ends.
    // SAFETY: NSObject has no subclassing requirements, and this does not implement `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSDownloadDelegate"]
    #[ivars = DelegateState]
    pub struct Delegate;

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: The methods have the right signatures.
    unsafe impl WKDownloadDelegate for Delegate {
        #[unsafe(method(download:decideDestinationUsingResponse:suggestedFilename:completionHandler:))]
        fn decide_destination(
            &self,
            download: &WKDownload,
            response: &NSURLResponse,
            suggested_name: &NSString,
            completion_handler: &block2::DynBlock<dyn Fn(*mut NSURL)>,
        ) {
            let download = download.retain();
            let handler = completion_handler.copy();
            let suggested_name = suggested_name.to_string();
            let mime_type = response.MIMEType().map(|mime_type| mime_type.to_string());
            let url = response
                .URL()
                .and_then(|url| url.absoluteString())
                .and_then(|url| url::Url::parse(&url.to_string()).ok());
            defer(move |app| {
                app.downloads
                    .place(app, &download, url, &suggested_name, mime_type, handler)
            });
        }

        #[unsafe(method(downloadDidFinish:))]
        fn did_finish(&self, _: &WKDownload) {
            let path = self.ivars().path.borrow().clone();
            if let Err(error) = quarantine(&path) {
                log::warn!("Could not mark {} as downloaded: {error}", path.display());
            }
            self.end(DownloadState::Finished);
        }

        #[unsafe(method(download:didFailWithError:resumeData:))]
        fn did_fail(&self, _: &WKDownload, error: &NSError, _: Option<&NSData>) {
            log::warn!("A download failed: {}", error.localizedDescription());
            self.end(DownloadState::Failed);
        }
    }
);

impl Delegate {
    fn new(mtm: objc2::MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DelegateState {
            id: Cell::new(None),
            path: RefCell::new(PathBuf::new()),
        });
        // SAFETY: NSObject's init is always fine.
        unsafe { msg_send![super(this), init] }
    }

    fn end(&self, state: DownloadState) {
        let Some(id) = self.ivars().id.get() else {
            return;
        };
        defer(move |app| {
            app.downloads.running.borrow_mut().remove(&id);
            app.with_store(|store| store.set_download_state(id, state));
            update_panels(app);
        });
    }
}

struct Running {
    download: Retained<WKDownload>,
    // Downloads only hold on to their delegates weakly.
    _delegate: Retained<Delegate>,
}

#[derive(Default)]
pub struct Downloads {
    /// The downloads that are still running, by their id in the library.
    running: RefCell<HashMap<i64, Running>>,
    /// The downloads that do not know their file yet.
    starting: RefCell<Vec<Running>>,
    is_updating: Cell<bool>,
}

impl Downloads {
    pub fn is_busy(&self) -> bool {
        !self.running.borrow().is_empty() || !self.starting.borrow().is_empty()
    }

    /// Take care of a download that a page started.
    pub fn begin(&self, download: Retained<WKDownload>) {
        let delegate = Delegate::new(download.mtm());
        // SAFETY: The delegate lives as long as the download is running, in `running`.
        unsafe { download.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
        self.starting.borrow_mut().push(Running {
            download,
            _delegate: delegate,
        });
    }

    /// Pick the file a download goes to, and start showing it.
    fn place(
        &self,
        app: &App,
        download: &WKDownload,
        url: Option<url::Url>,
        suggested_name: &str,
        mime_type: Option<String>,
        handler: RcBlock<dyn Fn(*mut NSURL)>,
    ) {
        let position = self
            .starting
            .borrow()
            .iter()
            .position(|running| std::ptr::eq(&*running.download, download));
        let Some(position) = position else {
            handler.call((std::ptr::null_mut(),));
            return;
        };
        let running = self.starting.borrow_mut().remove(position);
        let url = url.unwrap_or_else(|| url::Url::parse("about:blank").expect("A valid URL"));
        let name = file_name(Some(suggested_name), &url, mime_type.as_deref());
        let directory = directory();
        if let Err(error) = std::fs::create_dir_all(&directory) {
            log::warn!("Could not make {}: {error}", directory.display());
        }
        let path = unused_path(&directory, &name);
        let id = app.with_store(|store| store.add_download(url.as_str(), &path));
        running._delegate.ivars().id.set(Some(id));
        *running._delegate.ivars().path.borrow_mut() = path.clone();
        self.running.borrow_mut().insert(id, running);
        let file_url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        handler.call((Retained::as_ptr(&file_url).cast_mut(),));
        update_panels(app);
        self.update_regularly();
    }

    /// Show how far downloads are, for as long as some are running.
    fn update_regularly(&self) {
        if self.is_updating.replace(true) {
            return;
        }
        crate::ui::after(UPDATE_INTERVAL, || {
            let Some(app) = App::get() else {
                return;
            };
            app.downloads.is_updating.set(false);
            if !app.downloads.running.borrow().is_empty() {
                update_panels(&app);
                app.downloads.update_regularly();
            }
        });
    }

    /// Stop a download if it is running, and take it off the list.
    pub fn remove(&self, app: &App, id: i64) {
        if let Some(running) = self.running.borrow_mut().remove(&id) {
            // SAFETY: Cancelling without wanting data to resume from is always fine.
            unsafe { running.download.cancel(None) };
        }
        app.with_store(|store| store.remove_download(id));
        update_panels(app);
    }

    /// A description of how far a running download is.
    pub fn progress(&self, id: i64) -> Option<String> {
        let running = self.running.borrow();
        let progress = running.get(&id)?.download.progress();
        let received = progress.completedUnitCount().max(0) as u64;
        let length = progress.totalUnitCount();
        Some(
            match u64::try_from(length).ok().filter(|length| *length > 0) {
                Some(length) => format!(
                    "{} of {} · {}%",
                    size_text(received),
                    size_text(length),
                    (received * 100 / length).min(100)
                ),
                None => size_text(received),
            },
        )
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
