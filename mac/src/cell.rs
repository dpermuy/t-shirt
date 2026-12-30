/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The views that make up a row of the sidebar.

use std::cell::{Cell, RefCell};

use linktree::{Node, NodeId, NodeKind};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
};
use objc2_app_kit::{
    NSBezierPath, NSBox, NSButton, NSColor, NSEvent, NSFont, NSFontAttributeName,
    NSFontWeightMedium, NSForegroundColorAttributeName, NSImage, NSImageScaling, NSLineBreakMode,
    NSMutableParagraphStyle, NSParagraphStyleAttributeName, NSProgressIndicator,
    NSProgressIndicatorStyle, NSTableRowView, NSTextField, NSTrackingArea, NSTrackingAreaOptions,
    NSUserInterfaceItemIdentification, NSView,
};
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSMutableAttributedString, NSObjectProtocol, NSRect, NSSize,
    NSString, ns_string,
};

use crate::page::Playback;
use crate::run_loop::defer;
use crate::ui::{self, rect};

pub const ROW_HEIGHT: f64 = 28.0;
/// Projects, and whatever follows them without being part of them, keep some distance.
pub const SPACED_ROW_HEIGHT: f64 = 36.0;
const INDENT: f64 = 16.0;

define_class!(
    /// Draws the highlight of a selected row.
    // SAFETY: The overridden methods have no special requirements, and this does not implement
    // `Drop`.
    #[unsafe(super = NSTableRowView)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSRowBackground"]
    pub struct RowBackground;

    impl RowBackground {
        /// Keeps the text from turning white.
        #[unsafe(method(isEmphasized))]
        fn is_emphasized(&self) -> bool {
            false
        }

        #[unsafe(method(drawSelectionInRect:))]
        fn draw_selection(&self, _: NSRect) {
            let size = self.bounds().size;
            // Projects have some space above them that is not part of the row.
            let top = (size.height - ROW_HEIGHT).max(0.0);
            let shape = rect(8.0, top + 1.0, size.width - 16.0, ROW_HEIGHT - 2.0);
            crate::theme::selection().setFill();
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(shape, ui::ROW_RADIUS, ui::ROW_RADIUS);
            path.fill();
            // In a collapsed sidebar, the current row is outlined too, to tell it from the row
            // the pointer is on.
            let is_compact = self.subviews().iter().any(|view| {
                view.downcast_ref::<RowCell>()
                    .is_some_and(|cell| cell.ivars().is_compact.get())
            });
            if is_compact {
                crate::theme::accent().colorWithAlphaComponent(0.7).setStroke();
                path.setLineWidth(1.0);
                path.stroke();
            }
            // Inside the shape, on whole pixels.
            let line = rect(
                shape.origin.x + 0.5,
                shape.origin.y + 0.5,
                shape.size.width - 1.0,
                shape.size.height - 1.0,
            );
            let radius = ui::ROW_RADIUS - 0.5;
            crate::theme::selection_line().setStroke();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(line, radius, radius).stroke();
        }

        #[unsafe(method(setSelected:))]
        fn set_selected(&self, is_selected: bool) {
            // SAFETY: This passes on the same argument.
            let _: () = unsafe { msg_send![super(self), setSelected: is_selected] };
            for view in self.subviews() {
                if let Some(cell) = view.downcast_ref::<RowCell>() {
                    cell.show_colors();
                }
            }
        }
    }
);

impl RowBackground {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: This is the right signature for `init`.
        unsafe { msg_send![super(this), init] }
    }
}

/// Everything that a row shows.
pub struct RowContent<'a> {
    pub node: &'a Node,
    pub indent: usize,
    /// For the row and each row it is within, from the outermost, whether another follows it at
    /// the same level: where the lines that join sub-Tees go on.
    pub goes_on: Vec<bool>,
    pub has_children: bool,
    /// How many rows are right within it and out of sight, as it is folded.
    pub folded: usize,
    pub is_expanded: bool,
    pub is_awake: bool,
    pub is_loading: bool,
    pub playback: Playback,
    pub muted: bool,
    pub icon: Option<Retained<NSImage>>,
    /// Whether the sidebar is collapsed, so that the row only shows its icon.
    pub is_compact: bool,
}

pub struct Parts {
    node: Cell<Option<NodeId>>,
    indent: Cell<f64>,
    goes_on: RefCell<Vec<bool>>,
    has_arrow: Cell<bool>,
    is_project: Cell<bool>,
    is_hovered: Cell<bool>,
    is_compact: Cell<bool>,
    /// What the row is, for switching between its full look and only its icon on its own.
    has_lock: Cell<bool>,
    is_bare_project: Cell<bool>,
    title: RefCell<String>,
    /// The text of the label, and the same for when the row is selected.
    texts: RefCell<Option<[Retained<NSAttributedString>; 2]>>,
    arrow: Retained<NSButton>,
    icon: Retained<NSButton>,
    spinner: Retained<NSProgressIndicator>,
    label: Retained<NSTextField>,
    /// How many rows are folded away in this one.
    count: Retained<NSTextField>,
    /// Shows that the page plays sound or video, and pauses or plays it.
    media: Retained<NSButton>,
    lock: Retained<NSButton>,
    add: Retained<NSButton>,
    more: Retained<NSButton>,
    close: Retained<NSButton>,
    /// A text field that covers the label while the user changes it.
    editor: RefCell<Option<Retained<NSTextField>>>,
    /// What stands for a project in a collapsed sidebar.
    divider: Retained<NSBox>,
}

define_class!(
    // SAFETY: The overridden methods have no special requirements, and this does not implement
    // `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSRowCell"]
    #[ivars = Parts]
    pub struct RowCell;

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for RowCell {}

    impl RowCell {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            // SAFETY: This passes on the same argument.
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.place_parts();
        }

        #[unsafe(method(viewDidMoveToSuperview))]
        fn view_did_move_to_superview(&self) {
            // The row may have been selected before this was put in it.
            self.show_colors();
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            // SAFETY: There are no arguments.
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
            for area in self.trackingAreas() {
                self.removeTrackingArea(&area);
            }
            let options = NSTrackingAreaOptions::MouseEnteredAndExited |
                NSTrackingAreaOptions::ActiveInActiveApp |
                NSTrackingAreaOptions::InVisibleRect;
            // SAFETY: The view is the owner, and understands these events.
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    NSRect::ZERO,
                    options,
                    Some(self),
                    None,
                )
            };
            self.addTrackingArea(&area);
            // Scrolling moves rows away without the mouse noticing.
            let is_hovered = self.window().is_some_and(|window| {
                let point = window.mouseLocationOutsideOfEventStream();
                let point = self.convertPoint_fromView(point, None);
                self.mouse_inRect(point, self.visibleRect())
            });
            self.set_hovered(is_hovered);
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _: NSRect) {
            self.draw_branches();
            // The row the pointer is on, unless it is selected and shows that instead.
            if self.ivars().is_hovered.get() && !self.is_selected() && self.ivars().node.get().is_some() {
                let size = self.bounds().size;
                let top = (size.height - ROW_HEIGHT).max(0.0);
                let shape = rect(0.0, top + 1.0, size.width, ROW_HEIGHT - 2.0);
                crate::theme::hover().setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(shape, ui::ROW_RADIUS, ui::ROW_RADIUS).fill();
            }
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _: &NSEvent) {
            self.set_hovered(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            self.set_hovered(false);
        }
    }
);

#[derive(Clone, Copy)]
enum CellAction {
    Toggle,
    Icon,
    Media,
    Lock,
    Add,
    More,
    Close,
}

fn cell_button(
    name: &str,
    help: &str,
    action: CellAction,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    ui::icon_button(name, help, mtm, move |sender: &AnyObject| {
        let cell = sender
            .downcast_ref::<NSView>()
            // SAFETY: The superview is only used here, while it exists.
            .and_then(|view| unsafe { view.superview() })
            .and_then(|view| view.downcast::<RowCell>().ok());
        if let Some(cell) = cell {
            cell.act(action);
        }
    })
}

impl RowCell {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let icon = cell_button("globe", "Set Icon", CellAction::Icon, mtm);
        let media = cell_button("speaker.wave.2.fill", "Pause", CellAction::Media, mtm);
        // A collapsed sidebar shows it smaller, as a badge on the icon.
        media.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        icon.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        let spinner = NSProgressIndicator::new(mtm);
        spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        spinner.setControlSize(objc2_app_kit::NSControlSize::Small);
        spinner.setDisplayedWhenStopped(false);
        let this = Self::alloc(mtm).set_ivars(Parts {
            node: Cell::default(),
            indent: Cell::default(),
            goes_on: RefCell::default(),
            has_arrow: Cell::default(),
            is_project: Cell::default(),
            is_hovered: Cell::default(),
            is_compact: Cell::default(),
            has_lock: Cell::default(),
            is_bare_project: Cell::default(),
            title: RefCell::default(),
            texts: RefCell::default(),
            arrow: cell_button("chevron.right", "Expand", CellAction::Toggle, mtm),
            icon,
            spinner,
            label: ui::label("", 13.0, mtm),
            count: {
                let count = ui::label("", 11.0, mtm);
                count.setTextColor(Some(&crate::theme::secondary()));
                count.setAlignment(objc2_app_kit::NSTextAlignment::Right);
                count
            },
            media,
            lock: cell_button("lock.fill", "Locked", CellAction::Lock, mtm),
            add: cell_button("plus", "New Subtee", CellAction::Add, mtm),
            more: cell_button("ellipsis", "More", CellAction::More, mtm),
            close: {
                let close = cell_button("xmark", "Delete Tee", CellAction::Close, mtm);
                // A collapsed sidebar shows it smaller, in the corner of the icon.
                close.setImageScaling(NSImageScaling::ScaleProportionallyDown);
                close
            },
            editor: RefCell::default(),
            divider: {
                let divider = NSBox::new(mtm);
                divider.setBoxType(objc2_app_kit::NSBoxType::Custom);
                divider.setBorderWidth(0.0);
                // As strong as the icons around it.
                divider.setFillColor(&crate::theme::secondary());
                divider.setHidden(true);
                divider
            },
        });
        // SAFETY: This is the right signature for `init`.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setIdentifier(Some(ns_string!("row")));
        let parts = this.ivars();
        this.addSubview(&parts.arrow);
        this.addSubview(&parts.icon);
        this.addSubview(&parts.spinner);
        this.addSubview(&parts.label);
        this.addSubview(&parts.count);
        this.addSubview(&parts.media);
        this.addSubview(&parts.divider);
        for button in [&parts.lock, &parts.add, &parts.more, &parts.close] {
            this.addSubview(button);
        }
        this
    }

    pub fn node(&self) -> Option<NodeId> {
        self.ivars().node.get()
    }

    pub fn configure(&self, content: &RowContent, editor: Option<Retained<NSTextField>>) {
        let parts = self.ivars();
        let node = content.node;
        let is_project = node.kind == NodeKind::Project;
        parts.node.set(Some(node.id));
        parts.indent.set(8.0 + content.indent as f64 * INDENT);
        parts.goes_on.replace(content.goes_on.clone());
        parts.has_arrow.set(content.has_children);
        parts.count.setStringValue(&ui::string(&match content.folded {
            0 => String::new(),
            count => count.to_string(),
        }));
        self.setNeedsDisplay(true);
        parts.is_project.set(is_project);
        parts.has_lock.set(node.is_locked());
        parts
            .is_bare_project
            .set(is_project && node.emoji.is_empty());
        parts.title.replace(node.label().to_owned());
        parts.is_compact.set(content.is_compact);
        self.show_compact_look();

        let (symbol, help) = match content.is_expanded {
            true => ("chevron.down", "Collapse"),
            false => ("chevron.right", "Expand"),
        };
        parts.arrow.setImage(ui::symbol(symbol, 9.0).as_deref());
        parts.arrow.setToolTip(Some(&ui::string(help)));
        parts.arrow.setEnabled(content.has_children);

        let title = match node.emoji.as_str() {
            "" => NSAttributedString::new(),
            emoji => styled(
                emoji,
                &crate::ui::font(14.0, 0.0),
                &crate::theme::foreground(),
            ),
        };
        let default_symbol = match node.kind {
            NodeKind::Folder => "folder",
            NodeKind::Note => "doc.text",
            NodeKind::Bookmarks => "book",
            NodeKind::Bookmark => "bookmark",
            NodeKind::Project => "square.stack",
            _ => "globe",
        };
        let image = match (&content.icon, node.emoji.is_empty()) {
            (_, false) => None,
            (Some(icon), true) if matches!(node.kind, NodeKind::Page | NodeKind::Bookmark) => {
                Some(icon.clone())
            },
            _ => ui::symbol(default_symbol, 12.0),
        };
        parts.icon.setImage(image.as_deref());
        parts.icon.setAttributedTitle(&title);
        match content.is_loading {
            // SAFETY: The sender is not used.
            true => unsafe { parts.spinner.startAnimation(None) },
            false => unsafe { parts.spinner.stopAnimation(None) },
        }
        parts
            .icon
            .setHidden(content.is_loading || parts.is_bare_project.get());

        parts.texts.replace(Some(
            [false, true].map(|is_selected| row_text(node, content.is_awake, is_selected)),
        ));
        parts.label.setToolTip(Some(&ui::string(node.label())));

        parts
            .media
            .setHidden(content.playback == Playback::None && !content.muted);
        match (content.muted, content.playback) {
            (true, _) => ui::set_symbol(&parts.media, "speaker.slash", "Muted"),
            (false, Playback::Paused) => ui::set_symbol(&parts.media, "speaker.slash.fill", "Play"),
            (false, _) => ui::set_symbol(&parts.media, "speaker.wave.2.fill", "Pause"),
        }

        let has_drifted = node
            .locked
            .as_ref()
            .is_some_and(|locked| node.kind == NodeKind::Page && *locked != node.url);

        match has_drifted {
            true => ui::set_symbol(&parts.lock, "arrow.uturn.backward", "Return to Locked Page"),
            false => ui::set_symbol(&parts.lock, "lock.fill", "Locked"),
        }

        let is_same = match (&*parts.editor.borrow(), &editor) {
            (Some(old), Some(new)) => std::ptr::eq(&**old, &**new),
            (None, None) => true,
            _ => false,
        };
        if !is_same {
            let old = parts.editor.replace(editor.clone());
            if let Some(old) = old {
                old.removeFromSuperview();
            }
            if let Some(editor) = editor {
                self.addSubview(&editor);
            }
        }
        self.show_colors();
        self.place_parts();
    }

    fn is_selected(&self) -> bool {
        // SAFETY: The superview is only used here, while it exists.
        unsafe { self.superview() }
            .and_then(|view| view.downcast::<NSTableRowView>().ok())
            .is_some_and(|row| row.isSelected())
    }

    /// Color the text and symbols to be legible on what is behind them, which is something else
    /// when the row is selected.
    fn show_colors(&self) {
        let parts = self.ivars();
        let is_selected = self.is_selected();
        if let Some(texts) = &*parts.texts.borrow() {
            parts
                .label
                .setAttributedStringValue(&texts[usize::from(is_selected)]);
        }
        let color = match is_selected {
            true => crate::theme::selection_secondary(),
            false => crate::theme::secondary(),
        };
        parts.count.setTextColor(Some(&color));
        for button in [
            &parts.arrow,
            &parts.icon,
            &parts.media,
            &parts.lock,
            &parts.add,
            &parts.more,
            &parts.close,
        ] {
            button.setContentTintColor(Some(&color));
        }
    }

    /// Show only the icon, or the whole row, as the sidebar narrows or widens.
    pub fn set_compact(&self, is_compact: bool) {
        if self.ivars().is_compact.replace(is_compact) != is_compact {
            self.show_compact_look();
            self.show_colors();
            self.place_parts();
            self.setNeedsDisplay(true);
        }
    }

    /// What differs between the two looks besides where the parts are.
    fn show_compact_look(&self) {
        let parts = self.ivars();
        let is_compact = parts.is_compact.get();
        match is_compact {
            true => ui::set_symbol(&parts.close, "xmark.circle.fill", "Delete Tee"),
            false => ui::set_symbol(&parts.close, "xmark", "Delete Tee"),
        }
        // Without its title, the icon tells it.
        let title = parts.title.borrow();
        let icon_help = match is_compact {
            true => title.as_str(),
            false => "Set Icon",
        };
        parts.icon.setToolTip(Some(&ui::string(icon_help)));
        parts
            .divider
            .setHidden(!is_compact || !parts.is_bare_project.get());
        parts.lock.setHidden(!parts.has_lock.get() || is_compact);
    }

    fn place_parts(&self) {
        let parts = self.ivars();
        let size = self.frame().size;
        let top = size.height - ROW_HEIGHT;
        let middle = |height: f64| top + (ROW_HEIGHT - height) / 2.0;
        if parts.is_compact.get() {
            // Only the icon, in the middle, with what plays as a badge on it. Not further right
            // than in the whole row, so that it is where it was when the row changes its look.
            let center = (size.width / 2.0).min(parts.indent.get() + 36.0).round();
            for part in [&parts.arrow, &parts.add, &parts.more] {
                part.setHidden(true);
            }
            // Closing, in the corner, while the pointer is on the row.
            let is_editing = parts.editor.borrow().is_some();
            parts
                .close
                .setHidden(!parts.is_hovered.get() || is_editing || parts.is_project.get());
            parts
                .close
                .setFrame(rect(center + 7.0, middle(20.0) - 3.0, 12.0, 12.0));
            parts.label.setHidden(true);
            parts.count.setHidden(true);
            parts
                .icon
                .setFrame(rect(center - 10.0, middle(20.0), 20.0, 20.0));
            parts
                .spinner
                .setFrame(rect(center - 8.0, middle(16.0), 16.0, 16.0));
            parts
                .media
                .setFrame(rect(center + 8.0, middle(20.0) + 11.0, 11.0, 11.0));
            parts
                .divider
                .setFrame(rect(center - 9.0, middle(1.0), 18.0, 1.0));
            if let Some(editor) = &*parts.editor.borrow() {
                editor.setHidden(true);
            }
            return;
        }
        parts.arrow.setHidden(!parts.has_arrow.get());
        if let Some(editor) = &*parts.editor.borrow() {
            editor.setHidden(false);
        }
        let mut left = parts.indent.get() + 6.0;
        parts.arrow.setFrame(rect(left, middle(18.0), 16.0, 18.0));
        left += 20.0;
        // A project is the heading of its Tees: only its name, unless it was given an icon.
        if !parts.is_bare_project.get() {
            parts.icon.setFrame(rect(left, middle(20.0), 20.0, 20.0));
            parts
                .spinner
                .setFrame(rect(left + 2.0, middle(16.0), 16.0, 16.0));
            left += 26.0;
        }
        // The button stays in one place whether the row is hovered or not, so that it is easy to hit.
        if !parts.media.isHidden() {
            parts
                .media
                .setFrame(rect(left - 2.0, middle(20.0), 20.0, 20.0));
            left += 22.0;
        }

        let is_editing = parts.editor.borrow().is_some();
        let shows_buttons = parts.is_hovered.get() && !is_editing;
        let mut right = size.width - 14.0;
        for button in [&parts.close, &parts.more, &parts.add] {
            button.setHidden(!shows_buttons);
            if shows_buttons {
                right -= 20.0;
                button.setFrame(rect(right, middle(20.0), 20.0, 20.0));
            }
        }
        // The count makes way for the buttons.
        // With room to spare, as a label cuts off what only just fits.
        let count_width = parts.count.intrinsicContentSize().width.ceil() + 4.0;
        let shows_count = !shows_buttons && !is_editing && parts.count.stringValue().length() > 0;
        parts.count.setHidden(!shows_count);
        if shows_count {
            right -= count_width;
            parts
                .count
                .setFrame(rect(right, middle(14.0), count_width, 14.0));
            right -= 4.0;
        }
        if !parts.lock.isHidden() {
            right -= 20.0;
            parts.lock.setFrame(rect(right, middle(20.0), 20.0, 20.0));
        }
        parts
            .label
            .setFrame(rect(left, middle(17.0), right - left - 4.0, 17.0));
        parts.label.setHidden(is_editing);
        if let Some(editor) = &*parts.editor.borrow() {
            editor.setFrame(rect(
                left - 3.0,
                middle(22.0),
                size.width - left - 10.0,
                22.0,
            ));
        }
    }

    /// Draw the lines that join a sub-Tee to the row it is within: down from the arrow of that
    /// row, with a round corner to this one, and on to the next.
    fn draw_branches(&self) {
        const CORNER: f64 = 6.0;
        let parts = self.ivars();
        let goes_on = parts.goes_on.borrow();
        if parts.is_compact.get() || goes_on.is_empty() {
            return;
        }
        let height = self.bounds().size.height;
        let middle = height - ROW_HEIGHT / 2.0;
        let path = NSBezierPath::bezierPath();
        let point = objc2_foundation::NSPoint::new;
        for (level, goes_on) in goes_on.iter().enumerate() {
            // Under the arrow of the row that this level is within, on a whole pixel.
            let x = 8.0 + level as f64 * INDENT + 14.0 + 0.5;
            if level + 1 == parts.goes_on.borrow().len() {
                let end = x + if parts.has_arrow.get() { 8.0 } else { 22.0 };
                path.moveToPoint(point(x, 0.0));
                path.lineToPoint(point(x, middle - CORNER));
                path.curveToPoint_controlPoint1_controlPoint2(
                    point(x + CORNER, middle),
                    point(x, middle - CORNER / 2.0),
                    point(x + CORNER / 2.0, middle),
                );
                path.lineToPoint(point(end, middle));
            }
            if *goes_on {
                path.moveToPoint(point(x, 0.0));
                path.lineToPoint(point(x, height));
            }
        }
        path.setLineWidth(1.0);
        crate::theme::separator().setStroke();
        path.stroke();
    }

    pub fn set_hovered(&self, is_hovered: bool) {
        if self.ivars().is_hovered.replace(is_hovered) != is_hovered {
            self.place_parts();
            self.setNeedsDisplay(true);
            if let Some(id) = self.node() {
                match is_hovered {
                    true => crate::preview::hovered(self, id),
                    false => crate::preview::left(id),
                }
            }
        }
    }

    fn act(&self, action: CellAction) {
        let (Some(id), Some(ns_window)) = (self.node(), self.window()) else {
            return;
        };
        let cell = self.retain();
        defer(move |app| {
            let Some(window) = app.window_for(&ns_window) else {
                return;
            };
            match action {
                CellAction::Toggle => window.toggle_expanded(app, id),
                // In a collapsed sidebar, the icon is the whole row.
                CellAction::Icon if cell.ivars().is_compact.get() => window.select(app, id),
                CellAction::Icon => window.sidebar.toggle_icon(app, &window, id),
                CellAction::Media => {
                    if let Some(page) = window.page(id) {
                        page.toggle_playback();
                    }
                },
                CellAction::Lock => window.sidebar.return_to_locked_page(app, &window, id),
                CellAction::Add => {
                    let place = window.library.borrow().end_of(id);
                    window.add_row(app, NodeKind::Page, place);
                },
                CellAction::More => {
                    let menu = window.sidebar.row_menu(app, &window, vec![id]);
                    let button = &cell.ivars().more;
                    let below = objc2_foundation::NSPoint::new(0.0, button.frame().size.height);
                    menu.popUpMenuPositioningItem_atLocation_inView(None, below, Some(button));
                },
                CellAction::Close => window.delete(app, vec![id], false),
            }
        });
    }
}

fn styled(text: &str, font: &NSFont, color: &NSColor) -> Retained<NSAttributedString> {
    // SAFETY: The constants are always there, and the values have the types that they ask for.
    unsafe {
        // The text brings its own rules for what happens when there is not enough space.
        let paragraph = NSMutableParagraphStyle::new();
        paragraph.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let attributes = NSDictionary::<NSString, AnyObject>::from_slices::<NSString>(
            &[
                NSFontAttributeName,
                NSForegroundColorAttributeName,
                NSParagraphStyleAttributeName,
            ],
            &[font as &AnyObject, color as &AnyObject, &paragraph],
        );
        NSAttributedString::new_with_attributes(&ui::string(text), &attributes)
    }
}

fn row_text(node: &Node, is_awake: bool, is_selected: bool) -> Retained<NSAttributedString> {
    // SAFETY: The constants are always there.
    let medium = unsafe { NSFontWeightMedium };
    // The name of a project is a heading, quieter than the Tees below it.
    let (size, weight) = match node.kind {
        NodeKind::Project => (12.0, medium),
        _ => (13.0, 0.0),
    };
    let font = crate::ui::font(size, weight);
    // Bookmarks are not pages that sleep.
    let is_quiet = match node.kind {
        NodeKind::Page => !is_awake,
        kind => kind == NodeKind::Project,
    };
    let (text, secondary) = match is_selected {
        true => (
            crate::theme::selection_text(),
            crate::theme::selection_secondary(),
        ),
        false => (crate::theme::foreground(), crate::theme::secondary()),
    };
    let color = if is_quiet { &secondary } else { &text };
    let result = NSMutableAttributedString::new();
    result.appendAttributedString(&styled(node.label(), &font, color));
    if !node.detail().is_empty() {
        let detail = format!("  {}", node.detail());
        let font = crate::ui::font(13.0, 0.0);
        result.appendAttributedString(&styled(&detail, &font, &secondary));
    }
    Retained::into_super(result)
}
