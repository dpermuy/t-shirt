/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! What a project shows when its row is chosen: its name, and a card for each of its Tees with
//! a picture of the page, in the manner of the start page.

use std::cell::RefCell;
use std::rc::Rc;

use linktree::{NodeId, NodeKind};
use objc2::rc::Retained;
use objc2::{MainThreadMarker, Message};
use objc2_app_kit::{
    NSBox, NSBoxType, NSButton, NSImage, NSImageAlignment, NSImageScaling, NSImageView,
    NSLineBreakMode, NSScrollView, NSTextField, NSView,
};

use crate::app::App;
use crate::run_loop::defer;
use crate::ui::{self, LayoutView, rect};
use crate::window::BrowserWindow;

/// The widest the column of the page gets, wider than the start page's to fit the cards.
const WIDTH: f64 = 880.0;
/// The narrowest a card gets before there is one column fewer.
const CARD_WIDTH: f64 = 200.0;
const GAP: f64 = 24.0;
/// How tall pictures are for their width, as a window of about 16:10.
const PICTURE_RATIO: f64 = 0.625;
const TEXT_HEIGHT: f64 = 44.0;
/// How many lines of a note its card shows.
const NOTE_LINES: isize = 6;

pub struct ProjectView {
    pub view: Retained<NSScrollView>,
    document: Retained<LayoutView>,
    name: Retained<NSTextField>,
    count: Retained<NSTextField>,
    cards: Rc<RefCell<Vec<Card>>>,
    /// The project shown.
    shown: std::cell::Cell<Option<NodeId>>,
}

/// The card of one Tee of the project.
struct Card {
    id: NodeId,
    frame: Retained<NSBox>,
    picture: Retained<NSImageView>,
    /// The icon of the site, or a symbol, while there is no picture.
    icon: Retained<NSImageView>,
    note: Retained<NSTextField>,
    title: Retained<NSTextField>,
    detail: Retained<NSTextField>,
    button: Retained<NSButton>,
}

impl Card {
    fn views(&self) -> [&NSView; 7] {
        [
            &self.frame,
            &self.picture,
            &self.icon,
            &self.note,
            &self.title,
            &self.detail,
            &self.button,
        ]
    }

    fn show_picture(&self, picture: Option<&NSImage>) {
        let picture = picture.map(top_of);
        let picture = picture.as_deref();
        self.picture.setImage(picture);
        self.picture.setHidden(picture.is_none());
        self.icon
            .setHidden(picture.is_some() || self.icon.image().is_none());
    }
}

impl ProjectView {
    pub fn new(mtm: MainThreadMarker) -> ProjectView {
        let document = LayoutView::new(mtm);
        let view = NSScrollView::new(mtm);
        view.setDrawsBackground(false);
        view.setHasVerticalScroller(true);
        view.setAutohidesScrollers(true);
        view.setDocumentView(Some(&document));
        view.setHidden(true);

        let name = NSTextField::labelWithString(&ui::string(""), mtm);
        name.setFont(Some(&ui::display_font(64.0, 0.23)));
        name.setTextColor(Some(&crate::theme::display()));
        name.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        document.addSubview(&name);

        let count = NSTextField::labelWithString(&ui::string(""), mtm);
        count.setFont(Some(&ui::display_font(13.0, 0.23)));
        count.setTextColor(Some(&crate::theme::accent_text()));
        document.addSubview(&count);

        // The line under the start page's field, here under what the project holds.
        let line = NSBox::new(mtm);
        line.setBoxType(NSBoxType::Custom);
        line.setBorderWidth(0.0);
        line.setFillColor(&crate::theme::tertiary());
        document.addSubview(&line);

        let cards: Rc<RefCell<Vec<Card>>> = Rc::default();
        {
            let (scroll, cards) = (view.clone(), cards.clone());
            let (name, count) = (name.clone(), count.clone());
            document.set_layout(move |document| {
                let visible = scroll.contentSize();
                let width = (visible.width - 96.0).clamp(0.0, WIDTH);
                let left = ((visible.width - width) / 2.0).round();
                let top = (visible.height * 0.16).clamp(40.0, 140.0).round();
                // As tall as the font's whole line, so a g or y keeps its tail.
                let height = name.intrinsicContentSize().height.max(80.0).ceil();
                name.setFrame(rect(left - 3.0, top, width + 3.0, height));
                count.setFrame(rect(left, top + 118.0, width, 18.0));
                line.setFrame(rect(left, top + 144.0, width, 1.0));
                let columns = ((width + GAP) / (CARD_WIDTH + GAP)).floor().max(1.0);
                let card_width = ((width - GAP * (columns - 1.0)) / columns).floor();
                let picture_height = (card_width * PICTURE_RATIO).round();
                let row_height = picture_height + TEXT_HEIGHT + GAP;
                let below = top + 176.0;
                let mut bottom = below;
                for (index, card) in cards.borrow().iter().enumerate() {
                    let column = (index as f64 % columns).floor();
                    let row = (index as f64 / columns).floor();
                    let x = left + column * (card_width + GAP);
                    let y = below + row * row_height;
                    let picture = rect(x, y, card_width, picture_height);
                    card.frame.setFrame(picture);
                    card.picture.setFrame(rect(
                        x + 1.0,
                        y + 1.0,
                        card_width - 2.0,
                        picture_height - 2.0,
                    ));
                    card.icon.setFrame(rect(
                        x + (card_width - 32.0) / 2.0,
                        y + (picture_height - 32.0) / 2.0,
                        32.0,
                        32.0,
                    ));
                    card.note.setFrame(rect(
                        x + 12.0,
                        y + 10.0,
                        card_width - 24.0,
                        picture_height - 20.0,
                    ));
                    card.title
                        .setFrame(rect(x, y + picture_height + 8.0, card_width, 18.0));
                    card.detail
                        .setFrame(rect(x, y + picture_height + 26.0, card_width, 16.0));
                    card.button
                        .setFrame(rect(x, y, card_width, picture_height + TEXT_HEIGHT));
                    bottom = y + row_height;
                }
                let height = (bottom + 24.0).max(visible.height);
                let size = document.frame().size;
                if (size.width - visible.width).abs() > 0.5 || (size.height - height).abs() > 0.5 {
                    document.setFrameSize(objc2_foundation::NSSize::new(visible.width, height));
                }
            });
        }
        ProjectView {
            view,
            document,
            name,
            count,
            cards,
            shown: std::cell::Cell::new(None),
        }
    }

    /// Show a project as it is now.
    pub fn update(&self, app: &App, window: &Rc<BrowserWindow>, project: NodeId) {
        let mtm = app.mtm;
        let entries: Vec<Entry> = {
            let library = window.library.borrow();
            let tree = library.tree();
            let Some(node) = tree.get(project) else {
                return;
            };
            self.name.setStringValue(&ui::string(node.label()));
            tree.children(Some(project))
                .iter()
                .filter_map(|id| {
                    let node = tree.get(*id)?;
                    Some(Entry {
                        id: *id,
                        kind: node.kind,
                        title: node.label().to_owned(),
                        url: node.url.clone(),
                        text: node.text.clone(),
                        within: library.branch_size(&[*id]).saturating_sub(1),
                    })
                })
                .collect()
        };
        let shown = self.shown.replace(Some(project));
        let scrolls_to_top = shown != Some(project);
        self.count.setStringValue(&ui::string(&match entries.len() {
            0 => "No Tees yet".to_owned(),
            1 => "1 Tee".to_owned(),
            count => format!("{count} Tees"),
        }));
        let mut cards = self.cards.borrow_mut();
        for card in cards.drain(..) {
            for view in card.views() {
                view.removeFromSuperview();
            }
        }
        for entry in entries {
            let picture = match entry.kind {
                NodeKind::Page => window.picture_of(entry.id),
                _ => None,
            };
            let card = new_card(app, &entry, mtm);
            card.show_picture(picture.as_deref());
            for view in card.views() {
                self.document.addSubview(view);
            }
            cards.push(card);
        }
        drop(cards);
        self.document.place_subviews();
        if scrolls_to_top {
            self.document
                .scrollPoint(objc2_foundation::NSPoint::new(0.0, 0.0));
        }
    }

    /// The project that was shown last, while the view is on the screen.
    pub fn showing(&self) -> Option<NodeId> {
        self.shown.get().filter(|_| !self.view.isHidden())
    }

    /// Show a picture of a page that was just taken, if the page has a card.
    pub fn picture_taken(&self, id: NodeId, picture: &NSImage) {
        if let Some(card) = self.cards.borrow().iter().find(|card| card.id == id) {
            card.show_picture(Some(picture));
        }
    }

    pub fn hide(&self) {
        self.view.setHidden(true);
    }
}

/// The top of a picture of a page, as much as fits a card: pages are taller than the cards,
/// and their tops say most about them.
fn top_of(picture: &NSImage) -> Retained<NSImage> {
    let size = picture.size();
    let height = (size.width * PICTURE_RATIO).min(size.height);
    if size.width <= 0.0 || height >= size.height {
        return picture.retain();
    }
    let source = picture.retain();
    let draw = block2::RcBlock::new(move |_: objc2_foundation::NSRect| {
        // Drawn unflipped, so the page's top meets the top of the smaller image.
        source.drawInRect(rect(0.0, height - size.height, size.width, size.height));
        objc2::runtime::Bool::YES
    });
    NSImage::imageWithSize_flipped_drawingHandler(
        objc2_foundation::NSSize::new(size.width, height),
        false,
        &draw,
    )
}

struct Entry {
    id: NodeId,
    kind: NodeKind,
    title: String,
    url: String,
    text: String,
    /// How many Tees are within it.
    within: usize,
}

fn new_card(app: &App, entry: &Entry, mtm: MainThreadMarker) -> Card {
    let frame = NSBox::new(mtm);
    frame.setBoxType(NSBoxType::Custom);
    frame.setBorderWidth(1.0);
    frame.setCornerRadius(8.0);
    frame.setBorderColor(&crate::theme::separator());
    frame.setFillColor(&crate::theme::tertiary().colorWithAlphaComponent(0.08));

    let picture = NSImageView::new(mtm);
    picture.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    picture.setImageAlignment(NSImageAlignment::AlignTop);
    picture.setWantsLayer(true);
    if let Some(layer) = picture.layer() {
        layer.setCornerRadius(7.0);
        layer.setMasksToBounds(true);
    }

    let icon = NSImageView::new(mtm);
    icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    let image = match entry.kind {
        NodeKind::Page => app
            .icons
            .get(&entry.url)
            .or_else(|| ui::symbol("globe", 24.0)),
        NodeKind::Folder => ui::symbol("folder", 24.0),
        _ => None,
    };
    icon.setImage(image.as_deref());
    icon.setContentTintColor(Some(&crate::theme::secondary()));

    let note = NSTextField::wrappingLabelWithString(&ui::string(""), mtm);
    if entry.kind == NodeKind::Note {
        note.setStringValue(&ui::string(&linktree::note::plain(&entry.text)));
    }
    note.setFont(Some(&ui::display_font(11.0, 0.0)));
    note.setTextColor(Some(&crate::theme::secondary()));
    note.setMaximumNumberOfLines(NOTE_LINES);
    note.setHidden(entry.kind != NodeKind::Note);

    let title = NSTextField::labelWithString(&ui::string(&entry.title), mtm);
    title.setFont(Some(&ui::display_font(14.0, 0.0)));
    title.setTextColor(Some(&crate::theme::foreground()));
    title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);

    let site = match entry.kind {
        NodeKind::Page if entry.url.is_empty() => "Start page".to_owned(),
        NodeKind::Page => linktree::site(&entry.url),
        NodeKind::Note => "Note".to_owned(),
        _ => String::new(),
    };
    let within = match entry.within {
        0 => String::new(),
        1 => "1 Tee within".to_owned(),
        count => format!("{count} Tees within"),
    };
    let detail_text = [site, within]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("  ·  ");
    let detail = NSTextField::labelWithString(&ui::string(&detail_text), mtm);
    detail.setFont(Some(&ui::display_font(12.0, 0.0)));
    detail.setTextColor(Some(&crate::theme::secondary()));
    detail.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);

    let button = NSButton::new(mtm);
    button.setBordered(false);
    button.setTransparent(true);
    button.setTitle(&ui::string(""));
    button.setToolTip(Some(&ui::string(&entry.title)));
    let id = entry.id;
    ui::on_action(&button, move |sender| {
        let ns_window = sender
            .downcast_ref::<NSView>()
            .and_then(|view| view.window());
        defer(move |app| {
            if let Some(window) = ns_window.and_then(|ns| app.window_for(&ns)) {
                window.select(app, id);
            }
        });
    });

    Card {
        id,
        frame,
        picture,
        icon,
        note,
        title,
        detail,
        button,
    }
}
