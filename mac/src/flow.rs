/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Fits pages that are made for one width, such as the settings, into narrower windows: words
//! wrap, and controls go below their names when there is no room beside them.

use objc2::Message;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSAttributedStringNSStringDrawing as _,
    NSBox, NSButton, NSCellImagePosition, NSControl, NSLineBreakMode, NSScrollView, NSTextField,
    NSView,
};
use objc2_foundation::{NSRect, NSSize};

use crate::ui::{LayoutView, rect};

/// Controls that begin after this keep their distance to the right side.
const RIGHT_SIDE: f64 = 360.0;
/// The least space beside each other, and below each other.
const GAP: f64 = 8.0;
/// The least width of a field, or of words after something else.
const LEAST: f64 = 110.0;

enum Kind {
    /// Words, which wrap. With how they are cut off when there is room.
    Words(Retained<NSControl>, NSLineBreakMode),
    /// Something to type into, which gets narrower.
    Field,
    /// One of the tiles of a grid.
    Tile,
    /// What is as wide as the page, with the page inside it if it scrolls one.
    Wide(Option<(Retained<LayoutView>, Flow)>),
    Other,
}

struct Item {
    view: Retained<NSView>,
    /// Where it is when there is room.
    frame: NSRect,
    kind: Kind,
}

impl Item {
    fn bottom(&self) -> f64 {
        self.frame.origin.y + self.frame.size.height
    }

    /// The width it needs to stay where it is.
    fn needs(&self) -> f64 {
        let width = self.frame.size.width;
        match &self.kind {
            Kind::Words(words, _) => {
                let natural = match words.downcast_ref::<NSTextField>() {
                    Some(label) => label.attributedStringValue().size().width.ceil() + 6.0,
                    None => words.cell().map_or(width, |cell| cell.cellSize().width.ceil()),
                };
                natural.min(width).min(LEAST)
            },
            Kind::Field => width.min(LEAST),
            _ => width,
        }
    }

    /// Its height at a width.
    fn height(&self, width: f64) -> f64 {
        let height = self.frame.size.height;
        let Kind::Words(words, _) = &self.kind else {
            return height;
        };
        let room = NSSize::new(width, 10_000.0);
        let needed = match (words.downcast_ref::<NSTextField>(), words.cell()) {
            (None, Some(cell)) => cell.cellSizeForBounds(rect(0.0, 0.0, width, 10_000.0)),
            _ => words.sizeThatFits(room),
        };
        // One line keeps the height it has.
        match needed.height > height + 6.0 {
            true => needed.height.ceil(),
            false => height,
        }
    }
}

/// Where the parts of a page are when there is room, and how to move them when there is not.
pub struct Flow {
    items: Vec<Item>,
    width: f64,
    height: f64,
    left: f64,
}

/// What was added to the page, and below which place.
#[derive(Default)]
struct Added(Vec<(f64, f64)>);

impl Added {
    fn moved(&self, top: f64) -> f64 {
        let before = self.0.iter().filter(|(place, _)| *place <= top);
        top + before.map(|(_, height)| height).sum::<f64>()
    }
}

impl Flow {
    /// Remember a page that is complete. `left` is the space at both sides of what is on it.
    pub fn new(page: &LayoutView, width: f64, height: f64, left: f64) -> Self {
        let items = page
            .subviews()
            .iter()
            .map(|view| {
                let frame = view.frame();
                let is_wide = frame.origin.x <= left && frame.size.width >= width - 2.0 * left;
                let kind = if view.downcast_ref::<NSBox>().is_some() {
                    Kind::Wide(None)
                } else if let Some(scroll) = view.downcast_ref::<NSScrollView>() {
                    let inside = scroll
                        .documentView()
                        .and_then(|inside| inside.downcast::<LayoutView>().ok());
                    Kind::Wide(inside.map(|inside| {
                        let size = inside.frame().size;
                        let flow = Flow::new(&inside, size.width, size.height, 0.0);
                        (inside, flow)
                    }))
                } else if let Some(field) = view.downcast_ref::<NSTextField>() {
                    match field.isEditable() {
                        true => Kind::Field,
                        false => Kind::Words(field.retain().into_super(), field.lineBreakMode()),
                    }
                } else if let Some(button) = view.downcast_ref::<NSButton>() {
                    match button.imagePosition() {
                        NSCellImagePosition::ImageAbove => Kind::Tile,
                        // Checkboxes, which are the only buttons with a picture before words.
                        NSCellImagePosition::ImageLeft | NSCellImagePosition::ImageLeading => {
                            Kind::Words(button.retain().into_super(), button.lineBreakMode())
                        },
                        _ => Kind::Other,
                    }
                } else if is_wide {
                    Kind::Wide(None)
                } else {
                    Kind::Other
                };
                Item { view, frame, kind }
            })
            .collect();
        Self {
            items,
            width,
            height,
            left,
        }
    }

    /// Fit everything into a width. Returns how tall the page is then.
    pub fn place(&self, width: f64) -> f64 {
        let is_narrow = width < self.width;
        for item in &self.items {
            if let Kind::Words(words, mode) = &item.kind {
                let mode = match is_narrow {
                    true => NSLineBreakMode::ByWordWrapping,
                    false => *mode,
                };
                if words.lineBreakMode() != mode {
                    words.setLineBreakMode(mode);
                }
            }
        }
        if !is_narrow {
            for item in &self.items {
                item.view.setFrame(item.frame);
                if let Kind::Wide(Some((inside, flow))) = &item.kind {
                    flow.place(flow.width);
                    inside.setFrameSize(NSSize::new(flow.width, flow.height));
                }
            }
            return self.height;
        }
        let mut added = Added::default();
        self.place_tiles(width, &mut added);
        let mut rest: Vec<&Item> = self
            .items
            .iter()
            .filter(|item| !matches!(item.kind, Kind::Tile | Kind::Wide(_)))
            .collect();
        rest.sort_by(|a, b| a.frame.origin.y.total_cmp(&b.frame.origin.y));
        // What is beside each other makes a row.
        let mut row: Vec<&Item> = Vec::new();
        let mut bottom = f64::MIN;
        for item in rest {
            if item.frame.origin.y >= bottom && !row.is_empty() {
                self.place_row(&mut row, width, &mut added);
                row.clear();
            }
            bottom = bottom.max(item.bottom());
            row.push(item);
        }
        if !row.is_empty() {
            self.place_row(&mut row, width, &mut added);
        }
        for item in &self.items {
            let Kind::Wide(inside) = &item.kind else {
                continue;
            };
            let top = added.moved(item.frame.origin.y);
            let size = NSSize::new(
                (item.frame.size.width - (self.width - width)).max(0.0),
                added.moved(item.bottom()) - top,
            );
            item.view.setFrame(rect(item.frame.origin.x, top, size.width, size.height));
            if let Some((inside, flow)) = inside {
                let width = flow.width - (item.frame.size.width - size.width);
                let height = flow.place(width);
                inside.setFrameSize(NSSize::new(width, height));
            }
        }
        added.moved(self.height)
    }

    /// Put as many tiles beside each other as there is room for.
    fn place_tiles(&self, width: f64, added: &mut Added) {
        let tiles: Vec<&Item> = self
            .items
            .iter()
            .filter(|item| matches!(item.kind, Kind::Tile))
            .collect();
        let (Some(first), Some(last)) = (tiles.first(), tiles.last()) else {
            return;
        };
        let top = first.frame.origin.y;
        let before = tiles.iter().filter(|tile| tile.frame.origin.y == top).count();
        let row_height = match tiles.get(before) {
            Some(tile) => tile.frame.origin.y - top,
            None => first.frame.size.height + GAP,
        };
        let size = first.frame.size;
        let room = (width - 2.0 * self.left).max(size.width);
        let columns = ((room + GAP) / (size.width + GAP)).floor().clamp(1.0, before as f64);
        let space = match columns > 1.0 {
            true => (room - size.width) / (columns - 1.0),
            false => 0.0,
        };
        let columns = columns as usize;
        for (index, tile) in tiles.iter().enumerate() {
            tile.view.setFrame(rect(
                (self.left + space * (index % columns) as f64).round(),
                top + row_height * (index / columns) as f64,
                size.width,
                size.height,
            ));
        }
        let more = tiles.len().div_ceil(columns) - tiles.len().div_ceil(before);
        added.0.push((last.bottom(), row_height * more as f64));
    }

    fn place_row(&self, row: &mut [&Item], width: f64, added: &mut Added) {
        row.sort_by(|a, b| a.frame.origin.x.total_cmp(&b.frame.origin.x));
        let split = row.partition_point(|item| item.frame.origin.x < RIGHT_SIDE);
        let (lefts, rights) = row.split_at(split);
        let top = row.iter().map(|item| item.frame.origin.y).fold(f64::MAX, f64::min);
        let bottom = row.iter().map(|item| item.bottom()).fold(f64::MIN, f64::max);
        let moved = added.moved(top) - top;
        let end = width - self.left;
        // How far the ones on the right reach from the right side.
        let span = rights
            .first()
            .map_or(0.0, |item| self.width - self.left - item.frame.origin.x);
        let needed = lefts
            .iter()
            .map(|item| item.frame.origin.x + item.needs())
            .fold(0.0, f64::max);
        let is_beside = needed + GAP <= end - span;
        let left_end = match is_beside && !rights.is_empty() {
            true => end - span - GAP,
            false => end,
        };
        let mut lowest = f64::MIN;
        for (index, item) in lefts.iter().enumerate() {
            let NSRect { origin, size } = item.frame;
            let is_below = index > 0 && origin.x + item.needs() > left_end;
            let (x, y) = match is_below {
                true => (self.left, lowest + GAP),
                false => (origin.x, origin.y + moved),
            };
            let width = size.width.min(left_end - x).max(0.0);
            let height = item.height(width);
            item.view.setFrame(rect(x, y, width, height));
            lowest = lowest.max(y + height);
        }
        let too_wide = (span - (end - self.left)).max(0.0);
        let highest = rights.iter().map(|item| item.frame.origin.y).fold(f64::MAX, f64::min);
        let start = lowest + GAP;
        for (index, item) in rights.iter().enumerate() {
            let NSRect { origin, size } = item.frame;
            let (x, y, width) = match is_beside {
                true => (origin.x - (self.width - width), origin.y + moved, size.width),
                false => {
                    let x = self.left + origin.x - (self.width - self.left - span);
                    let y = start + origin.y - highest;
                    // The first gives way when even that is too wide.
                    match index {
                        0 => (x, y, size.width - too_wide),
                        _ => (x - too_wide, y, size.width),
                    }
                },
            };
            item.view.setFrame(rect(x, y, width, size.height));
            lowest = lowest.max(y + size.height);
        }
        added.0.push((bottom, (lowest - moved - bottom).max(0.0)));
    }
}
