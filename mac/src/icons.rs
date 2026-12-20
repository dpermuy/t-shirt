/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The icons of websites, kept on disk so that sleeping pages have them too.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use image::{ImageFormat, RgbaImage, imageops};
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_app_kit::NSImage;
use objc2_foundation::{NSData, NSSize};
use url::Url;

/// The size on the screen. The files have twice as many pixels.
const SIZE: f64 = 16.0;

pub struct Icons {
    directory: PathBuf,
    /// Icons by host. `None` means that there is no file.
    loaded: RefCell<HashMap<String, Option<Retained<NSImage>>>>,
}

impl Icons {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            loaded: RefCell::default(),
        }
    }

    pub fn get(&self, url: &str) -> Option<Retained<NSImage>> {
        let host = host_of(&Url::parse(url).ok()?)?;
        self.loaded
            .borrow_mut()
            .entry(host)
            .or_insert_with_key(|host| {
                let data = std::fs::read(self.directory.join(format!("{host}.png"))).ok()?;
                from_png(&data, SIZE)
            })
            .clone()
    }

    /// Keep the icon of a site, from an image file of any common kind.
    pub fn add(&self, url: &Url, bytes: &[u8]) {
        let (Some(host), Ok(image)) = (host_of(url), image::load_from_memory(bytes)) else {
            return;
        };
        let pixels = image.to_rgba8();
        let length = (SIZE * 2.0) as u32;
        let pixels = match pixels.dimensions() {
            (width, height) if width == length && height == length => pixels,
            _ => imageops::resize(&pixels, length, length, imageops::FilterType::CatmullRom),
        };
        let Some(data) = to_png(&pixels) else {
            return;
        };
        let icon = from_png(&data, SIZE);
        self.loaded.borrow_mut().insert(host.clone(), icon);
        let path = self.directory.join(format!("{host}.png"));
        let result = std::fs::create_dir_all(&self.directory).and_then(|()| {
            // Nothing is lost if this goes wrong, as the next visit tries again.
            std::fs::write(path, data)
        });
        if let Err(error) = result {
            log::warn!("Could not keep an icon: {error}");
        }
    }
}

/// The host, as long as it can be used as the name of a file.
fn host_of(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    let is_safe = host
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || "-._".contains(character));
    (is_safe && !host.starts_with('.') && host.len() < 200).then(|| host.to_owned())
}

fn to_png(pixels: &RgbaImage) -> Option<Vec<u8>> {
    let mut data = std::io::Cursor::new(Vec::new());
    pixels.write_to(&mut data, ImageFormat::Png).ok()?;
    Some(data.into_inner())
}

fn from_png(data: &[u8], size: f64) -> Option<Retained<NSImage>> {
    let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(data))?;
    image.setSize(NSSize::new(size, size));
    Some(image)
}

/// Get the icon of a page's site, if it is not known yet: the one its page names, or else
/// `/favicon.ico`. The download happens on a thread of its own.
pub fn fetch(app: &crate::app::App, page: &crate::page::Page) {
    let Some(url) = page.webview.url() else {
        return;
    };
    if !matches!(url.scheme(), "http" | "https") || app.icons.get(url.as_str()).is_some() {
        return;
    }
    let script = "(() => { const link = [...document.querySelectorAll('link[rel~=icon], link[rel=\"shortcut icon\"], link[rel=apple-touch-icon]')]\
        .map(link => link.href).find(Boolean); return link || new URL('/favicon.ico', location.href).href; })()";
    page.webview.evaluate_javascript(script, move |result| {
        let Some(icon_url) = result.ok().and_then(|text| Url::parse(&text).ok()) else {
            return;
        };
        if !matches!(icon_url.scheme(), "http" | "https") {
            return;
        }
        std::thread::spawn(move || {
            let output = std::process::Command::new("/usr/bin/curl")
                .args([
                    "--fail",
                    "--silent",
                    "--location",
                    "--max-time",
                    "10",
                    "--max-filesize",
                    "1000000",
                ])
                .arg(icon_url.as_str())
                .output();
            let Some(output) = output.ok().filter(|output| output.status.success()) else {
                return;
            };
            crate::run_loop::defer_from_any_thread(move |app| {
                app.icons.add(&url, &output.stdout);
                for window in app.windows() {
                    window.refresh(app);
                }
            });
        });
    });
}
