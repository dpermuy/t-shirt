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
use servo::{Image, PixelFormat};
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

    pub fn add(&self, url: &Url, image: &Image) {
        let (Some(host), Some(pixels)) = (host_of(url), to_rgba(image)) else {
            return;
        };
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

fn to_rgba(image: &Image) -> Option<RgbaImage> {
    let data = image.data();
    let pixels = match image.format {
        PixelFormat::K8 => data.iter().flat_map(|k| [*k, *k, *k, 255]).collect(),
        PixelFormat::KA8 => data
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|pixel| [pixel[0], pixel[0], pixel[0], pixel[1]])
            .collect(),
        PixelFormat::RGB8 => data
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|pixel| [pixel[0], pixel[1], pixel[2], 255])
            .collect(),
        PixelFormat::RGBA8 => data.to_vec(),
        PixelFormat::BGRA8 => data
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], pixel[3]])
            .collect(),
    };
    RgbaImage::from_raw(image.width, image.height, pixels)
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

pub fn to_ns_image(image: &Image) -> Option<Retained<NSImage>> {
    let data = to_png(&to_rgba(image)?)?;
    NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&data))
}
