/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! What a project shows when its row is chosen: its name, and a card for each of its Tees with
//! a picture of the page, in the manner of the start page. A Tee with Tees within it has a badge
//! that shows them the same way, with a trail above the name back to the project.

use std::cell::{Cell, RefCell};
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
const GAP: f64 = 16.0;
/// How tall pictures are for their width, as a window of about 16:10.
const PICTURE_RATIO: f64 = 0.625;
/// Room under a picture for two lines of title and one of site.
const TEXT_HEIGHT: f64 = 66.0;
/// The tallest a title gets: two lines.
const TITLE_HEIGHT: f64 = 36.0;
/// How many lines of a note its card shows.
const NOTE_LINES: isize = 6;
/// The space between the edge of a card and its picture.
const INSET: f64 = 8.0;

/// Has the same center as the corner of the card around it.
const PICTURE_RADIUS: f64 = ui::TRAY_RADIUS - INSET;

pub struct ProjectView {
    pub view: Retained<NSScrollView>,
    document: Retained<LayoutView>,
    name: Retained<NSTextField>,
    count: Retained<NSTextField>,
    /// The Tees above the one shown, up to the project, to go back up to.
    trail: Retained<NSButton>,
    cards: Rc<RefCell<Vec<Card>>>,
    /// The project shown.
    shown: Cell<Option<NodeId>>,
    /// The Tee of the project whose Tees are shown, if not the project's own.
    within: Cell<Option<NodeId>>,
}

/// The card of one Tee of the project.
struct Card {
    id: NodeId,
    /// What holds the picture and the words together.
    tray: Retained<NSBox>,
    /// What lights up on the card and around it while the pointer is on it.
    plate: Retained<NSBox>,
    outline: Retained<NSBox>,
    frame: Retained<NSBox>,
    picture: Retained<NSImageView>,
    /// The icon of the site, or a symbol, while there is no picture.
    icon: Retained<NSImageView>,
    note: Retained<NSTextField>,
    title: Retained<NSTextField>,
    detail: Retained<NSTextField>,
    button: Retained<NSButton>,
    /// How many Tees are within it, to show them: hidden when there are none.
    badge: Retained<NSBox>,
    /// The badge in the accent's colors, which fades in over it while the pointer is on it.
    badge_lit: Retained<NSBox>,
    badge_label: Retained<NSTextField>,
    badge_button: Retained<NSButton>,
    /// Whether the pointer is on the badge, which grows a little then.
    is_hovered: Rc<Cell<bool>>,
}

impl Card {
    /// Its views, in the order they stack: the badge over the button that opens the Tee.
    fn views(&self) -> [&NSView; 14] {
        [
            &self.tray,
            &self.plate,
            &self.frame,
            &self.picture,
            &self.icon,
            &self.note,
            &self.outline,
            &self.title,
            &self.detail,
            &self.button,
            &self.badge,
            &self.badge_lit,
            &self.badge_label,
            &self.badge_button,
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
        // Layered, for sliding between a Tee and the Tees within it, and clipped so that what
        // slides stays off the sidebar.
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.setMasksToBounds(true);
        }

        let name = NSTextField::labelWithString(&ui::string(""), mtm);
        name.setFont(Some(&ui::display_font(40.0, 0.23)));
        name.setTextColor(Some(&crate::theme::display()));
        name.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        document.addSubview(&name);

        let trail = NSButton::new(mtm);
        trail.setBordered(false);
        trail.setHidden(true);
        trail.setAlignment(objc2_app_kit::NSTextAlignment::Left);
        trail.setLineBreakMode(NSLineBreakMode::ByTruncatingHead);
        ui::on_action(&trail, move |sender| {
            let ns_window = sender
                .downcast_ref::<NSView>()
                .and_then(|view| view.window());
            defer(move |app| {
                if let Some(window) = ns_window.and_then(|ns| app.window_for(&ns)) {
                    window.project.go_up(app, &window);
                }
            });
        });
        document.addSubview(&trail);

        let count = NSTextField::labelWithString(&ui::string(""), mtm);
        count.setFont(Some(&ui::display_font(14.0, 0.0)));
        count.setTextColor(Some(&crate::theme::secondary()));
        document.addSubview(&count);

        let cards: Rc<RefCell<Vec<Card>>> = Rc::default();
        {
            let (scroll, cards) = (view.clone(), cards.clone());
            let (name, count, trail) = (name.clone(), count.clone(), trail.clone());
            document.set_layout(move |document| {
                let visible = scroll.contentSize();
                let width = (visible.width - 96.0).clamp(0.0, WIDTH);
                let left = ((visible.width - width) / 2.0).round();
                let top = (visible.height * 0.1).clamp(40.0, 88.0).round();
                // As tall as the font's whole line, so a g or y keeps its tail.
                let height = name.intrinsicContentSize().height.ceil();
                name.setFrame(rect(left - 2.0, top, width + 2.0, height));
                trail.setFrame(rect(left, top - 24.0, width, 18.0));
                count.setFrame(rect(left, top + height + 2.0, width, 20.0));
                let columns = ((width + GAP) / (CARD_WIDTH + GAP)).floor().max(1.0);
                let outer = ((width - GAP * (columns - 1.0)) / columns).floor();
                let card_width = outer - 2.0 * INSET;
                let picture_height = (card_width * PICTURE_RATIO).round();
                let card_height = INSET + picture_height + TEXT_HEIGHT;
                let row_height = card_height + GAP;
                let below = top + height + 48.0;
                let mut bottom = below;
                for (index, card) in cards.borrow().iter().enumerate() {
                    let column = (index as f64 % columns).floor();
                    let row = (index as f64 / columns).floor();
                    let edge = rect(
                        left + column * (outer + GAP),
                        below + row * row_height,
                        outer,
                        card_height,
                    );
                    let (x, y) = (edge.origin.x + INSET, edge.origin.y + INSET);
                    let picture = rect(x, y, card_width, picture_height);
                    card.frame.setFrame(picture);
                    for view in [&card.tray, &card.plate, &card.outline] {
                        view.setFrame(edge);
                    }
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
                    // Long titles wrap onto a second line, and the site follows the title.
                    let words = card_width - 8.0;
                    let title_height = card.title.cell().map_or(18.0, |cell| {
                        cell.cellSizeForBounds(rect(0.0, 0.0, words, TITLE_HEIGHT))
                            .height
                            .ceil()
                            .clamp(18.0, TITLE_HEIGHT)
                    });
                    card.title
                        .setFrame(rect(x + 4.0, y + picture_height + 8.0, words, title_height));
                    card.detail.setFrame(rect(
                        x + 4.0,
                        y + picture_height + 8.0 + title_height,
                        words,
                        16.0,
                    ));
                    card.button.setFrame(edge);
                    let badge_width = (card.badge_label.intrinsicContentSize().width + 24.0)
                        .ceil()
                        .min(card_width - 16.0);
                    let badge = rect(
                        x + card_width - badge_width - 6.0,
                        y + 6.0,
                        badge_width,
                        22.0,
                    );
                    let grow = if card.is_hovered.get() { 2.0 } else { 0.0 };
                    let grown = rect(
                        badge.origin.x - grow,
                        badge.origin.y - grow,
                        badge_width + grow * 2.0,
                        22.0 + grow * 2.0,
                    );
                    card.badge.setFrame(grown);
                    card.badge_lit.setFrame(grown);
                    card.badge_label.setFrame(rect(
                        badge.origin.x + 10.0,
                        badge.origin.y + 3.0,
                        badge_width - 16.0,
                        16.0,
                    ));
                    card.badge_button.setFrame(badge);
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
            trail,
            cards,
            shown: Cell::new(None),
            within: Cell::new(None),
        }
    }

    /// Show a project as it is now, at the Tee within it that was shown last, if it is still
    /// there.
    pub fn update(&self, app: &App, window: &Rc<BrowserWindow>, project: NodeId) {
        let mtm = app.mtm;
        let previous = (self.shown.get(), self.within.get());
        let entries: Vec<Entry> = {
            let library = window.library.borrow();
            let tree = library.tree();
            let Some(project_node) = tree.get(project) else {
                return;
            };
            // The Tees from the one shown up to the project, if it is still within the project.
            let mut above = Vec::new();
            let within = self.within.get().filter(|_| previous.0 == Some(project));
            let mut next = within;
            while let Some(id) = next {
                if id == project {
                    break;
                }
                let Some(node) = tree.get(id) else {
                    above.clear();
                    break;
                };
                above.push(id);
                next = node.parent;
                if next.is_none() {
                    above.clear();
                }
            }
            let shown = above.first().copied().unwrap_or(project);
            self.within.set(above.first().copied());
            let node = tree.get(shown).unwrap_or(project_node);
            self.name.setStringValue(&ui::string(node.label()));
            let path = std::iter::once(project)
                .chain(above.iter().skip(1).rev().copied())
                .filter_map(|id| tree.get(id).map(|node| node.label().to_owned()))
                .collect::<Vec<_>>();
            self.trail.setHidden(above.is_empty());
            if !above.is_empty() {
                let text = format!("‹  {}", path.join("  ›  "));
                self.trail.setAttributedTitle(&crate::welcome::styled(
                    &text,
                    &ui::display_font(13.0, 0.23),
                    &crate::theme::secondary(),
                    0.0,
                ));
                self.trail.setToolTip(Some(&ui::string(&format!(
                    "Back to {}",
                    path.last().map_or("", String::as_str)
                ))));
            }
            tree.children(Some(shown))
                .iter()
                .filter_map(|id| {
                    let node = tree.get(*id)?;
                    Some(Entry {
                        id: *id,
                        kind: node.kind,
                        title: node.label().to_owned(),
                        url: node.url.clone(),
                        text: node.text.clone(),
                        within: tree.children(Some(*id)).len(),
                    })
                })
                .collect()
        };
        self.shown.set(Some(project));
        let scrolls_to_top = previous != (Some(project), self.within.get());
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
            let document = objc2::rc::Weak::from_retained(&self.document);
            let (lit, is_hovered) = (card.badge_lit.clone(), card.is_hovered.clone());
            ui::on_hover(&card.badge_button, move |is_on| {
                is_hovered.set(is_on);
                ui::animate(0.15, || {
                    lit.setAlphaValue(if is_on { 1.0 } else { 0.0 });
                    if let Some(document) = document.load() {
                        document.place_subviews();
                    }
                });
            });
            let (plate, outline) = (card.plate.clone(), card.outline.clone());
            ui::on_hover(&card.button, move |is_on| {
                ui::animate(0.15, || {
                    for view in [&plate, &outline] {
                        view.setAlphaValue(if is_on { 1.0 } else { 0.0 });
                    }
                });
            });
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

    /// Show the Tees within one of the project's Tees.
    fn open(&self, app: &App, window: &Rc<BrowserWindow>, id: NodeId) {
        let Some(project) = self.shown.get() else {
            return;
        };
        self.within.set(Some(id));
        self.slide(true);
        self.update(app, window, project);
    }

    /// Show the Tees of the Tee above the one shown, or of the project.
    fn go_up(&self, app: &App, window: &Rc<BrowserWindow>) {
        let Some(project) = self.shown.get() else {
            return;
        };
        let parent = self.within.get().and_then(|id| {
            window
                .library
                .borrow()
                .tree()
                .get(id)
                .and_then(|node| node.parent)
        });
        self.within.set(parent.filter(|parent| *parent != project));
        self.slide(false);
        self.update(app, window, project);
    }

    /// Slide what changes next in: from the right going into a Tee, from the left coming back.
    fn slide(&self, from_right: bool) {
        use objc2_quartz_core::{
            CAMediaTiming, CAMediaTimingFunction, CATransition, kCAMediaTimingFunctionEaseOut,
            kCATransitionFromLeft, kCATransitionFromRight, kCATransitionPush,
        };
        let Some(layer) = self.view.layer() else {
            return;
        };
        // SAFETY: The constants are AppKit's own.
        let (kind, side, timing) = unsafe {
            (
                kCATransitionPush,
                match from_right {
                    true => kCATransitionFromRight,
                    false => kCATransitionFromLeft,
                },
                kCAMediaTimingFunctionEaseOut,
            )
        };
        let transition = CATransition::animation();
        transition.setType(kind);
        transition.setSubtype(Some(side));
        transition.setDuration(0.28);
        transition.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(timing)));
        layer.addAnimation_forKey(&transition, Some(&ui::string("slide")));
    }

    /// Hide the view. The project shows its own Tees when it is chosen again.
    pub fn hide(&self) {
        self.view.setHidden(true);
        self.within.set(None);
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
    /// How many Tees are right within it.
    within: usize,
}

fn new_card(app: &App, entry: &Entry, mtm: MainThreadMarker) -> Card {
    let tray = NSBox::new(mtm);
    tray.setBoxType(NSBoxType::Custom);
    tray.setBorderWidth(1.0);
    tray.setCornerRadius(ui::TRAY_RADIUS);
    tray.setBorderColor(&crate::theme::hover());
    tray.setFillColor(&crate::theme::tray());
    let plate = NSBox::new(mtm);
    plate.setBoxType(NSBoxType::Custom);
    plate.setBorderWidth(0.0);
    plate.setCornerRadius(ui::TRAY_RADIUS);
    plate.setFillColor(&crate::theme::hover());
    // Without a layer of its own, a box that starts out see-through never appears.
    plate.setWantsLayer(true);
    plate.setAlphaValue(0.0);
    let outline = NSBox::new(mtm);
    outline.setBoxType(NSBoxType::Custom);
    outline.setBorderWidth(1.5);
    outline.setCornerRadius(ui::TRAY_RADIUS);
    outline.setBorderColor(&crate::theme::accent_line());
    outline.setFillColor(&objc2_app_kit::NSColor::clearColor());
    outline.setWantsLayer(true);
    outline.setAlphaValue(0.0);

    let frame = NSBox::new(mtm);
    frame.setBoxType(NSBoxType::Custom);
    frame.setBorderWidth(1.0);
    frame.setCornerRadius(PICTURE_RADIUS);
    frame.setBorderColor(&crate::theme::separator());
    frame.setFillColor(&crate::theme::tertiary().colorWithAlphaComponent(0.08));

    let picture = NSImageView::new(mtm);
    picture.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    picture.setImageAlignment(NSImageAlignment::AlignTop);
    picture.setWantsLayer(true);
    if let Some(layer) = picture.layer() {
        layer.setCornerRadius(PICTURE_RADIUS - 1.0);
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

    let title = NSTextField::wrappingLabelWithString(&ui::string(&entry.title), mtm);
    title.setFont(Some(&ui::display_font(14.0, 0.0)));
    title.setTextColor(Some(&crate::theme::foreground()));
    title.setMaximumNumberOfLines(2);
    if let Some(cell) = title.cell() {
        cell.setTruncatesLastVisibleLine(true);
    }

    let site = match entry.kind {
        NodeKind::Page if entry.url.is_empty() => "Start page".to_owned(),
        NodeKind::Page => linktree::site(&entry.url),
        NodeKind::Note => "Note".to_owned(),
        _ => String::new(),
    };
    let detail = NSTextField::labelWithString(&ui::string(&site), mtm);
    detail.setFont(Some(&ui::display_font(12.0, 0.0)));
    detail.setTextColor(Some(&crate::theme::secondary()));
    detail.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);

    let button = NSButton::new(mtm);
    button.setBordered(false);
    button.setTransparent(true);
    button.setTitle(&ui::string(""));
    button.setToolTip(Some(&ui::string(&entry.title)));
    title.setToolTip(Some(&ui::string(&entry.title)));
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

    let badge = NSBox::new(mtm);
    badge.setBoxType(NSBoxType::Custom);
    badge.setBorderWidth(1.0);
    badge.setCornerRadius(5.0);
    badge.setBorderColor(&crate::theme::separator());
    badge.setFillColor(&crate::theme::background().colorWithAlphaComponent(0.9));
    let badge_text = match entry.within {
        1 => "1 Tee  ›".to_owned(),
        count => format!("{count} Tees  ›"),
    };
    let badge_label = NSTextField::labelWithString(&ui::string(&badge_text), mtm);
    badge_label.setFont(Some(&ui::display_font(11.0, 0.23)));
    badge_label.setTextColor(Some(&crate::theme::foreground()));
    badge_label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    let badge_button = NSButton::new(mtm);
    badge_button.setBordered(false);
    badge_button.setTransparent(true);
    badge_button.setTitle(&ui::string(""));
    badge_button.setToolTip(Some(&ui::string(&format!(
        "Show the Tees within {}",
        entry.title
    ))));
    ui::on_action(&badge_button, move |sender| {
        let ns_window = sender
            .downcast_ref::<NSView>()
            .and_then(|view| view.window());
        defer(move |app| {
            if let Some(window) = ns_window.and_then(|ns| app.window_for(&ns)) {
                window.project.open(app, &window, id);
            }
        });
    });
    let badge_lit = NSBox::new(mtm);
    badge_lit.setBoxType(NSBoxType::Custom);
    badge_lit.setBorderWidth(1.0);
    badge_lit.setCornerRadius(6.0);
    badge_lit.setBorderColor(&crate::theme::accent_line());
    badge_lit.setFillColor(&crate::theme::selection());
    badge_lit.setAlphaValue(0.0);
    for view in [&*badge, &*badge_lit, &*badge_label, &*badge_button] as [&NSView; 4] {
        view.setHidden(entry.within == 0);
    }

    Card {
        id,
        tray,
        plate,
        outline,
        frame,
        picture,
        icon,
        note,
        title,
        detail,
        button,
        badge,
        badge_lit,
        badge_label,
        badge_button,
        is_hovered: Rc::default(),
    }
}
