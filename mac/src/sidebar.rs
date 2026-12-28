/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The list of rows, and changing them in place.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use linktree::{Command, LinkTree, NodeId, NodeKind, Place, Row, Shortcuts, markdown};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSButton, NSColor, NSEvent, NSFilePromiseProvider, NSFocusRingType, NSMenu,
    NSMenuItem, NSPasteboard, NSPasteboardType, NSPasteboardTypeString, NSPasteboardWriting,
    NSScrollView, NSTableColumn, NSTableView, NSTableViewAnimationOptions,
    NSTableViewDropOperation, NSTableViewStyle, NSTextField,
};
use objc2_foundation::{
    NSArray, NSCopying, NSIndexSet, NSNotFound, NSPoint, NSRange, NSRect, NSSize, ns_string,
};

use crate::app::App;
use crate::cell::{RowCell, RowContent};
use crate::page::Playback;
use crate::run_loop::defer;
use crate::ui::{self, LayoutView, rect};
use crate::window::BrowserWindow;

/// The kind of data that is used to drag rows within the app.
pub const ROW_TYPE: &str = "local.t-shirt.row";

#[derive(Clone, Copy, PartialEq)]
pub enum EditKind {
    Address,
    Name,
    Icon,
}

struct Editor {
    id: NodeId,
    kind: EditKind,
    field: Retained<NSTextField>,
    /// Set if the row was just added. Holds what was selected before.
    is_new: Option<Option<NodeId>>,
}

/// The height of the line at the bottom of the sidebar.
const FOOTER_HEIGHT: f64 = 30.0;
/// Below this width, the rows show only their icons.
const COMPACT_BELOW: f64 = 100.0;

pub struct Sidebar {
    pub view: Retained<LayoutView>,
    pub table: Retained<SidebarTable>,
    pub back: Retained<NSButton>,
    pub forward: Retained<NSButton>,
    buttons: Vec<(Command, &'static str, Retained<NSButton>)>,
    /// The buttons at the bottom, which open the panels.
    panel_buttons: Vec<(Command, &'static str, Retained<NSButton>)>,
    /// The ad blocker's button at the bottom, with what it blocked on the page.
    pub shield: Retained<NSButton>,
    /// Says that the window is private, next to the panel buttons.
    pub private_label: Retained<objc2_app_kit::NSTextField>,
    scroll: Retained<NSScrollView>,
    /// Find, downloads or history.
    pub panel: Retained<LayoutView>,
    pub panel_height: Rc<Cell<f64>>,
    has_title_bar: Rc<Cell<bool>>,
    editor: RefCell<Option<Editor>>,
    /// Set while the app changes the selection, rather than the user.
    pub is_updating: Cell<bool>,
    /// While an address is edited: what the user typed, without the completion, and the
    /// addresses to complete it from.
    address_typed: RefCell<String>,
    address_pages: RefCell<Vec<(String, String)>>,
    /// Whether the rows show only their icons, which they do when the sidebar is narrow: when
    /// it is collapsed, and on the way there.
    collapsed: Rc<Cell<bool>>,
    /// The line at the top of a window whose sidebar is collapsed, with buttons of its own in the
    /// same places as those of the sidebar, so that one fades into the other.
    pub top_bar: Retained<LayoutView>,
    /// Back, forward, expanding the sidebar and a new tee, in the top bar.
    top_bar_buttons: Vec<(Command, &'static str, Retained<NSButton>)>,
    /// While the sidebar slides, the width its buttons are placed for, so that they stay where
    /// they are as its edge goes over them, instead of moving along.
    pub layout_width: Rc<Cell<f64>>,
    /// What plays, above the buttons at the bottom.
    pub player: Rc<crate::player::Player>,
    /// In a collapsed sidebar, the player is a button to play and pause, above a line.
    player_button: Retained<NSButton>,
    player_line: Retained<objc2_app_kit::NSBox>,
    /// Whether something plays or is paused, if anything does.
    player_state: Rc<Cell<Option<bool>>>,
}

define_class!(
    // SAFETY: The overridden methods have no special requirements, and this does not implement
    // `Drop`.
    #[unsafe(super = NSTableView)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSSidebarTable"]
    pub struct SidebarTable;

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for SidebarTable {}

    impl SidebarTable {
        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
            self.menu_for_event_(event)
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let command = match event.keyCode() {
                0x24 => Some(Command::EditName),
                0x33 => Some(Command::Delete),
                0x7b => Some(Command::Collapse),
                0x7c => Some(Command::Expand),
                _ => None,
            };
            match command {
                Some(command) => defer(move |app| crate::menu::perform_command(app, command)),
                // SAFETY: This passes on the same argument.
                None => unsafe { msg_send![super(self), keyDown: event] },
            }
        }
    }
);

impl SidebarTable {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: This is the right signature for `init`.
        unsafe { msg_send![super(this), init] }
    }
}

define_class!(
    /// Rows that are being dragged. Other apps get them as Markdown, either as text or as a file.
    // SAFETY: The overridden methods add to what the superclass offers, and this does not
    // implement `Drop`.
    #[unsafe(super = NSFilePromiseProvider)]
    #[thread_kind = objc2::AllocAnyThread]
    #[name = "TSRowDrag"]
    #[ivars = RowDragContent]
    pub struct RowDrag;

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for RowDrag {}

    // SAFETY: The superclass implements the rest of this protocol.
    unsafe impl NSPasteboardWriting for RowDrag {
        #[unsafe(method_id(writableTypesForPasteboard:))]
        fn writable_types(&self, pasteboard: &NSPasteboard) -> Retained<NSArray<NSPasteboardType>> {
            let mut types = vec![ui::string(ROW_TYPE)];
            if self.ivars().markdown.is_some() {
                // SAFETY: The constant is always there, and the method has this signature.
                let promised: Retained<NSArray<NSPasteboardType>> = unsafe {
                    types.push(NSPasteboardTypeString.copy());
                    msg_send![super(self), writableTypesForPasteboard: pasteboard]
                };
                types.extend(promised.iter());
            }
            NSArray::from_retained_slice(&types)
        }

        #[unsafe(method_id(pasteboardPropertyListForType:))]
        fn property_list(&self, kind: &NSPasteboardType) -> Option<Retained<AnyObject>> {
            self.property_list_(kind)
        }
    }
);

pub struct RowDragContent {
    id: NodeId,
    /// Everything that is being dragged. Only one of the rows has it.
    pub markdown: Option<String>,
    pub file_name: String,
}

impl RowDrag {
    pub fn new(content: RowDragContent) -> Retained<Self> {
        use objc2::AllocAnyThread;
        let this = Self::alloc().set_ivars(content);
        // SAFETY: This is the right signature for `init`.
        unsafe { msg_send![super(this), init] }
    }
}

impl Sidebar {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let command_button = |command: Command, symbol: &str| {
            ui::icon_button(symbol, command.title(), mtm, move |_| {
                defer(move |app| crate::menu::perform_command(app, command));
            })
        };
        let back = command_button(Command::Back, "chevron.left");
        let forward = command_button(Command::Forward, "chevron.right");
        let buttons = vec![
            (
                Command::NewProject,
                "New Project",
                "rectangle.stack.badge.plus",
            ),
            (Command::NewFolder, "New Folder", "folder.badge.plus"),
            (Command::NewNote, "New Note", "note.text.badge.plus"),
            (Command::NewTee, "New Tee", "plus"),
            (Command::ToggleSidebar, "Collapse Sidebar", "sidebar.left"),
        ];
        let buttons: Vec<_> = buttons
            .into_iter()
            .map(|(command, help, symbol)| (command, help, command_button(command, symbol)))
            .collect();
        let private_label = ui::label("Private", 11.0, mtm);
        private_label.setTextColor(Some(&crate::theme::secondary()));
        private_label.setAlignment(objc2_app_kit::NSTextAlignment::Right);
        private_label.setHidden(true);
        let shield = command_button(Command::BlockAdsOnSite, "shield.lefthalf.filled");
        shield.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeft);
        shield.setFont(Some(&crate::ui::font(11.0, 0.0)));
        shield.setAlignment(objc2_app_kit::NSTextAlignment::Left);
        let panel_buttons: Vec<_> = [
            (Command::ToggleDownloads, "Downloads", "arrow.down.circle"),
            (Command::ToggleHistory, "History", "clock"),
        ]
        .into_iter()
        .map(|(command, help, symbol)| (command, help, command_button(command, symbol)))
        .collect();

        let top_bar = LayoutView::new(mtm);
        let top_bar_buttons: Vec<_> = [
            (Command::Back, "Back", "chevron.left"),
            (Command::Forward, "Forward", "chevron.right"),
            (Command::ToggleSidebar, "Expand Sidebar", "sidebar.left"),
            (Command::NewTee, "New Tee", "plus"),
        ]
        .into_iter()
        .map(|(command, help, symbol)| {
            let button = command_button(command, symbol);
            top_bar.addSubview(&button);
            (command, help, button)
        })
        .collect();

        let table = SidebarTable::new(mtm);
        let column =
            NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), ns_string!("rows"));
        column.setResizingMask(objc2_app_kit::NSTableColumnResizingOptions::AutoresizingMask);
        table.addTableColumn(&column);
        table.setHeaderView(None);
        table.setStyle(NSTableViewStyle::FullWidth);
        table.setBackgroundColor(&NSColor::clearColor());
        table.setIntercellSpacing(NSSize::new(0.0, 0.0));
        table.setAllowsMultipleSelection(true);
        table.setAllowsEmptySelection(true);
        table.setFocusRingType(NSFocusRingType::None);
        table.setVerticalMotionCanBeginDrag(true);
        // SAFETY: The constant is always there.
        table.registerForDraggedTypes(&NSArray::from_slice(&[&*ui::string(ROW_TYPE), unsafe {
            NSPasteboardTypeString
        }]));

        let scroll = NSScrollView::new(mtm);
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setAutomaticallyAdjustsContentInsets(false);
        scroll.setDocumentView(Some(&table));

        let view = LayoutView::new(mtm);
        let panel = LayoutView::new(mtm);
        view.addSubview(&back);
        view.addSubview(&forward);
        for (_, _, button) in &buttons {
            view.addSubview(button);
        }
        view.addSubview(&scroll);
        view.addSubview(&panel);
        for (_, _, button) in &panel_buttons {
            view.addSubview(button);
        }
        view.addSubview(&shield);
        view.addSubview(&private_label);
        name_card(&shield, "Ad Blocker");
        let player = crate::player::Player::new(mtm);
        player.view.setHidden(true);
        view.addSubview(&player.view);
        let player_button = ui::icon_button("play.fill", "Play", mtm, |sender| {
            let ns_window = sender
                .downcast_ref::<objc2_app_kit::NSView>()
                .and_then(|view| view.window());
            defer(move |app| {
                if let Some(window) = ns_window.and_then(|ns| app.window_for(&ns)) &&
                    let Some(page) = window.sidebar.player.playing_page()
                {
                    page.toggle_playback();
                }
            });
        });
        player_button.setHidden(true);
        view.addSubview(&player_button);
        let weak = objc2::rc::Weak::from_retained(&player_button);
        ui::on_hover(&player_button, move |is_on| {
            let Some(button) = weak.load() else {
                return;
            };
            let window = button.window().and_then(|ns| App::get()?.window_for(&ns));
            if let Some(window) = window {
                crate::player::hover_button(&window, &button, is_on);
            }
        });
        let player_line = objc2_app_kit::NSBox::new(mtm);
        player_line.setBoxType(objc2_app_kit::NSBoxType::Custom);
        player_line.setBorderWidth(0.0);
        player_line.setFillColor(&crate::theme::secondary());
        player_line.setHidden(true);
        view.addSubview(&player_line);
        for (_, title, button) in &panel_buttons {
            name_card(button, title);
        }

        Self {
            view,
            table,
            back,
            forward,
            buttons,
            panel_buttons,
            shield,
            private_label,
            scroll,
            panel,
            panel_height: Rc::default(),
            has_title_bar: Rc::default(),
            editor: RefCell::default(),
            is_updating: Cell::default(),
            address_typed: RefCell::default(),
            address_pages: RefCell::default(),
            collapsed: Rc::default(),
            top_bar,
            top_bar_buttons,
            layout_width: Rc::default(),
            player,
            player_button,
            player_line,
            player_state: Rc::default(),
        }
    }

    /// Whether going back and forward can, on the buttons of the sidebar and the top bar.
    pub fn set_can_go(&self, back: bool, forward: bool) {
        self.back.setEnabled(back);
        self.forward.setEnabled(forward);
        for (command, _, button) in &self.top_bar_buttons {
            match command {
                Command::Back => button.setEnabled(back),
                Command::Forward => button.setEnabled(forward),
                _ => {},
            }
        }
    }

    pub fn attach(&self, window: &Rc<BrowserWindow>) {
        let controller = &*window.controller;
        // SAFETY: The controller lives as long as the window, and understands the action.
        unsafe {
            self.table
                .setDataSource(Some(ProtocolObject::from_ref(controller)));
            self.table
                .setDelegate(Some(ProtocolObject::from_ref(controller)));
            self.table.setTarget(Some(controller));
            self.table.setAction(Some(sel!(clicked:)));
            self.table.setDoubleAction(Some(sel!(doubleClicked:)));
        }
        self.table
            .setDraggingSourceOperationMask_forLocal(objc2_app_kit::NSDragOperation::Copy, false);

        let (back, forward) = (self.back.clone(), self.forward.clone());
        let buttons: Vec<_> = self
            .buttons
            .iter()
            .map(|(_, _, button)| button.clone())
            .collect();
        let panel_buttons: Vec<_> = self
            .panel_buttons
            .iter()
            .map(|(_, _, button)| button.clone())
            .collect();
        let (scroll, panel) = (self.scroll.clone(), self.panel.clone());
        let shield = self.shield.clone();
        let private_label = self.private_label.clone();
        let (table, panel_height) = (self.table.clone(), self.panel_height.clone());
        let has_title_bar = self.has_title_bar.clone();
        let player = self.player.clone();
        let (player_button, player_line) = (self.player_button.clone(), self.player_line.clone());
        let player_state = self.player_state.clone();
        let collapsed = self.collapsed.clone();
        let layout_width = self.layout_width.clone();
        {
            let has_title_bar = has_title_bar.clone();
            let top_bar_buttons: Vec<_> = self
                .top_bar_buttons
                .iter()
                .map(|(_, _, button)| button.clone())
                .collect();
            self.top_bar.set_layout(move |_| {
                // After the window's buttons, where the sidebar has back and forward: back and
                // forward, then expanding and a new tee.
                let (mut left, top) = match has_title_bar.get() {
                    true => (10.0, 4.0),
                    false => (78.0, 4.0),
                };
                for (index, button) in top_bar_buttons.iter().enumerate() {
                    if index == 2 {
                        left += 10.0;
                    }
                    let width = match index < 2 {
                        true => 22.0,
                        false => 25.0,
                    };
                    button.setFrame(rect(left, top, width, 24.0));
                    left += width;
                }
            });
        }
        let table_for_cells = self.table.clone();
        self.view.set_layout(move |view| {
            let NSSize { width, height } = view.frame().size;
            // Narrow, the rows show only their icons. They change where an icon is in the same
            // place either way, so that it does not jump.
            let is_compact = width < COMPACT_BELOW;
            let changes = collapsed.replace(is_compact) != is_compact;
            if changes {
                for row in 0..table_for_cells.numberOfRows().max(0) as usize {
                    let cell = table_for_cells
                        .viewAtColumn_row_makeIfNecessary(0, row as isize, false)
                        .and_then(|view| view.downcast::<RowCell>().ok());
                    if let Some(cell) = cell {
                        cell.set_compact(is_compact);
                    }
                }
                panel.setHidden(is_compact);
                shield.setImagePosition(match is_compact {
                    true => objc2_app_kit::NSCellImagePosition::ImageOnly,
                    false => objc2_app_kit::NSCellImagePosition::ImageLeft,
                });
            }
            let (left, top) = match has_title_bar.get() {
                true => (10.0, 4.0),
                false => (78.0, 4.0),
            };
            // The buttons at the bottom glide between their places for either width.
            let place_footer = || {
                let footer = height - FOOTER_HEIGHT;
                let state = player_state.get();
                player.view.setHidden(is_compact || state.is_none());
                player_button.setHidden(!is_compact || state.is_none());
                player_line.setHidden(!is_compact || state.is_none());
                if is_compact {
                    let center = ((width - 24.0) / 2.0).floor();
                    let mut bottom = height - 6.0;
                    for button in panel_buttons.iter().rev().chain([&shield]) {
                        bottom -= 28.0;
                        button.setFrame(rect(center, bottom, 24.0, 24.0));
                    }
                    // Above them, past a line, the button of the player.
                    if state.is_some() {
                        bottom -= 8.0;
                        player_line.setFrame(rect(center + 3.0, bottom, 18.0, 1.0));
                        bottom -= 32.0;
                        player_button.setFrame(rect(center, bottom, 24.0, 24.0));
                    }
                    private_label.setFrame(NSRect::ZERO);
                    return bottom - 6.0;
                }
                let mut right = width - 10.0;
                for button in panel_buttons.iter().rev() {
                    right -= 25.0;
                    button.setFrame(rect(right, footer + 3.0, 24.0, 24.0));
                }
                if !private_label.isHidden() {
                    right -= 72.0;
                    private_label.setFrame(rect(right, footer + 7.0, 66.0, 16.0));
                }
                shield.setFrame(rect(10.0, footer + 3.0, right - 20.0, 24.0));
                // What plays sits right above the buttons.
                let above = match state {
                    Some(_) => {
                        let tall = player.height();
                        player.view.setFrame(rect(0.0, footer - tall, width, tall));
                        tall
                    },
                    None => 0.0,
                };
                footer - above - panel_height.get()
            };
            let bottom = match changes {
                true => {
                    let bottom = Cell::new(0.0);
                    let changes = block2::RcBlock::new(
                        |context: std::ptr::NonNull<objc2_app_kit::NSAnimationContext>| {
                            // SAFETY: AppKit passes the context of the group.
                            let context = unsafe { context.as_ref() };
                            context.setDuration(0.18);
                            context.setAllowsImplicitAnimation(true);
                            bottom.set(place_footer());
                        },
                    );
                    objc2_app_kit::NSAnimationContext::runAnimationGroup_completionHandler(
                        &changes, None,
                    );
                    bottom.get()
                },
                false => place_footer(),
            };
            if is_compact {
                // The top bar has the buttons now.
                for button in buttons.iter().chain([&back, &forward]) {
                    button.setHidden(true);
                }
                scroll.setFrame(rect(0.0, top + 30.0, width, bottom - top - 30.0));
                table.sizeLastColumnToFit();
                return;
            }
            back.setHidden(false);
            forward.setHidden(false);
            back.setFrame(rect(left, top, 22.0, 24.0));
            forward.setFrame(rect(left + 22.0, top, 22.0, 24.0));
            let mut right = width.max(layout_width.get()) - 10.0;
            for button in buttons.iter().rev() {
                right -= 25.0;
                button.setFrame(rect(right, top, 24.0, 24.0));
                // A narrow sidebar has no space for everything.
                button.setHidden(right < left + 46.0);
            }
            scroll.setFrame(rect(0.0, top + 30.0, width, bottom - top - 30.0));
            table.sizeLastColumnToFit();
            panel.setFrame(rect(0.0, bottom, width, panel_height.get()));
        });
    }

    pub fn set_has_title_bar(&self, has_title_bar: bool) {
        self.has_title_bar.set(has_title_bar);
        self.view.place_subviews();
        self.top_bar.place_subviews();
    }

    /// Show the current shortcuts when pointing at the buttons.
    pub fn update_shortcuts(&self, app: &App) {
        let library = app.library.borrow();
        let shortcuts = Shortcuts(library.settings());
        let set = |command: Command, title: &str, button: &NSButton| {
            let text = match shortcuts.get(command) {
                Some(shortcut) => format!("{title}  {}", shortcut.symbols()),
                None => title.to_owned(),
            };
            button.setToolTip(Some(&ui::string(&text)));
        };
        for (command, title, button) in self.buttons.iter().chain(&self.top_bar_buttons) {
            set(*command, title, button);
        }
        // The buttons at the bottom show a card with their name instead, as rows do.
        for (command, _, button) in &self.panel_buttons {
            let shortcut = shortcuts
                .get(*command)
                .map(|shortcut| shortcut.symbols())
                .unwrap_or_default();
            set_card_detail(button, &shortcut);
        }
        set(Command::Back, "Back", &self.back);
        set(Command::Forward, "Forward", &self.forward);
    }

    /// Show which panel is open on its button.
    pub fn mark_open_panel(&self, open: Option<Command>) {
        for (command, _, button) in &self.panel_buttons {
            let color = match Some(*command) == open {
                true => crate::theme::accent(),
                false => crate::theme::secondary(),
            };
            button.setContentTintColor(Some(&color));
        }
    }

    pub fn scroll(&self) -> f64 {
        self.scroll.contentView().bounds().origin.y
    }

    pub fn set_scroll(&self, position: f64) {
        self.scroll.layoutSubtreeIfNeeded();
        self.table.scrollPoint(NSPoint::new(0.0, position));
    }

    pub fn selected_rows(&self) -> Vec<usize> {
        let indexes = self.table.selectedRowIndexes();
        let next = |index: usize| (index != NSNotFound as usize).then_some(index);
        std::iter::successors(next(indexes.firstIndex()), |index| {
            next(indexes.indexGreaterThanIndex(*index))
        })
        .collect()
    }

    // Keeping up with the tree

    /// Show a new list of rows, with as few changes as possible, so that text fields and the
    /// scroll position stay what they are.
    pub fn update(&self, app: &App, window: &Rc<BrowserWindow>, rows: Vec<Row>) {
        let old = window.rows.replace(rows.clone());
        let is_same = |(a, b): &(&Row, &Row)| a.id == b.id;
        let before = old.iter().zip(&rows).take_while(is_same).count();
        let after = old[before..]
            .iter()
            .rev()
            .zip(rows[before..].iter().rev())
            .take_while(is_same)
            .count();
        let removed = old.len() - before - after;
        let added = rows.len() - before - after;
        if removed > 0 || added > 0 {
            self.is_updating.set(true);
            let range =
                |length| NSIndexSet::indexSetWithIndexesInRange(NSRange::new(before, length));
            self.table.beginUpdates();
            let animation = NSTableViewAnimationOptions::EffectNone;
            self.table
                .removeRowsAtIndexes_withAnimation(&range(removed), animation);
            self.table
                .insertRowsAtIndexes_withAnimation(&range(added), animation);
            self.table.endUpdates();
            // What is above a row decides how much space it needs.
            let next = before + added;
            if next < rows.len() {
                self.table
                    .noteHeightOfRowsWithIndexesChanged(&NSIndexSet::indexSetWithIndex(next));
            }
            self.select_current(window);
            self.is_updating.set(false);
        }
        for (index, row) in rows.iter().enumerate() {
            // Only the rows that can be seen have views.
            if let Some(cell) = self.cell_at(index) {
                self.configure(app, window, &cell, row);
            }
        }
    }

    pub fn update_row(&self, app: &App, window: &Rc<BrowserWindow>, id: NodeId) {
        let found = window
            .rows
            .borrow()
            .iter()
            .copied()
            .enumerate()
            .find(|(_, row)| row.id == id);
        if let Some((index, row)) = found &&
            let Some(cell) = self.cell_at(index)
        {
            self.configure(app, window, &cell, &row);
        }
    }

    /// Put the pointer on a row, or take it off, as moving the mouse would.
    #[cfg(feature = "automation")]
    pub fn hover_for_test(&self, row: Option<usize>) {
        for index in 0..self.table.numberOfRows() as usize {
            if let Some(cell) = self.cell_at(index) {
                cell.set_hovered(Some(index) == row);
            }
        }
    }

    fn cell_at(&self, row: usize) -> Option<Retained<RowCell>> {
        self.table
            .viewAtColumn_row_makeIfNecessary(0, row as isize, false)?
            .downcast::<RowCell>()
            .ok()
    }

    pub fn configure(&self, app: &App, window: &BrowserWindow, cell: &RowCell, row: &Row) {
        let library = window.library.borrow();
        let tree = library.tree();
        let Some(node) = tree.get(row.id) else {
            return;
        };
        let page = window.page(row.id);
        let is_in_project = tree
            .get(tree.root_of(row.id))
            .is_some_and(|root| root.kind == NodeKind::Project);
        let indent = row.depth.saturating_sub(usize::from(is_in_project));
        let mut goes_on = Vec::with_capacity(indent);
        let mut inner = node;
        while goes_on.len() < indent &&
            let Some(outer) = inner.parent.and_then(|parent| tree.get(parent))
        {
            goes_on.push(tree.children(Some(outer.id)).last() != Some(&inner.id));
            inner = outer;
        }
        goes_on.reverse();
        let content = RowContent {
            node,
            indent,
            goes_on,
            has_children: row.has_children,
            folded: match row.has_children && !row.is_expanded {
                true => tree.children(Some(row.id)).len(),
                false => 0,
            },
            is_expanded: row.is_expanded,
            is_awake: page.is_some(),
            is_loading: page.as_ref().is_some_and(|page| page.is_loading.get()),
            playback: page
                .as_ref()
                .map_or(Playback::None, |page| page.playback.get()),
            muted: page.as_ref().is_some_and(|page| page.muted.get()),
            icon: app.icons.get(&node.url),
            is_compact: self.collapsed.get(),
        };
        let editor = self
            .editor
            .borrow()
            .as_ref()
            .filter(|editor| editor.id == row.id)
            .map(|editor| editor.field.clone());
        cell.configure(&content, editor);
    }

    fn select_current(&self, window: &BrowserWindow) {
        let row = window
            .rows
            .borrow()
            .iter()
            .position(|row| Some(row.id) == window.selected.get());
        match row {
            Some(row) => self
                .table
                .selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false),
            // SAFETY: The sender is not used.
            None => unsafe { self.table.deselectAll(None) },
        }
    }

    /// Highlight the selected row, and scroll to it.
    pub fn show_selection(&self, _: &App, window: &BrowserWindow) {
        self.is_updating.set(true);
        self.select_current(window);
        self.is_updating.set(false);
        let row = self.table.selectedRow();
        if row >= 0 {
            self.table.scrollRowToVisible(row);
        }
    }

    // Changing rows in place

    pub fn is_editing(&self) -> bool {
        self.editor.borrow().is_some()
    }

    pub fn is_editor(&self, field: &NSTextField) -> bool {
        self.editor
            .borrow()
            .as_ref()
            .is_some_and(|editor| std::ptr::eq(&*editor.field, field))
    }

    /// Turn the name of a row into a text field.
    pub fn edit(
        &self,
        app: &App,
        window: &Rc<BrowserWindow>,
        id: NodeId,
        kind: EditKind,
        is_new: Option<Option<NodeId>>,
    ) {
        self.finish_editing(app, window, false);
        let text = {
            let library = window.library.borrow();
            let Some(node) = library.tree().get(id) else {
                return;
            };
            match kind {
                EditKind::Address if node.kind != NodeKind::Page => return,
                EditKind::Address => node.url.clone(),
                EditKind::Name if is_new.is_some() => String::new(),
                EditKind::Name => node.label().to_owned(),
                EditKind::Icon => String::new(),
            }
        };
        if kind == EditKind::Address {
            *self.address_typed.borrow_mut() = text.clone();
            *self.address_pages.borrow_mut() = completion_pages(app, window);
        }
        let field = NSTextField::new(app.mtm);
        field.setStringValue(&ui::string(&text));
        field.setPlaceholderString(Some(&ui::string(match kind {
            EditKind::Address => "Search or enter address",
            EditKind::Name => "Name",
            EditKind::Icon => "Pick an emoji",
        })));
        field.setFont(Some(&crate::ui::font(13.0, 0.0)));
        field.setBezelStyle(objc2_app_kit::NSTextFieldBezelStyle::RoundedBezel);
        field.setUsesSingleLineMode(true);
        if let Some(cell) = field.cell() {
            cell.setScrollable(true);
        }
        // SAFETY: The controller lives as long as the window.
        unsafe {
            field.setDelegate(Some(ProtocolObject::from_ref(&*window.controller)));
        }
        *self.editor.borrow_mut() = Some(Editor {
            id,
            kind,
            field: field.clone(),
            is_new,
        });
        let library = window.library.borrow();
        window.outline.borrow_mut().reveal(library.tree(), id);
        drop(library);
        window.refresh(app);

        let row = window.rows.borrow().iter().position(|row| row.id == id);
        if let Some(row) = row {
            self.table.scrollRowToVisible(row as isize);
            // Make sure that there is a view, so that the field is in the window.
            self.table
                .viewAtColumn_row_makeIfNecessary(0, row as isize, true);
        }
        self.update_row(app, window, id);
        window.ns.makeFirstResponder(Some(&field));
        if kind == EditKind::Icon {
            NSApplication::sharedApplication(app.mtm).orderFrontCharacterPalette(None);
        }
    }

    /// The user typed into the field. Picking an emoji is all that it takes to set an icon.
    pub fn editor_changed(&self, app: &App, window: &Rc<BrowserWindow>) {
        self.complete_address();
        let editor = self.editor.borrow();
        if let Some(editor) = editor
            .as_ref()
            .filter(|editor| editor.kind == EditKind::Address)
        {
            let typed = self.address_typed.borrow().clone();
            crate::suggestions::update(window, &editor.field, &typed, &self.address_pages.borrow());
        }
        drop(editor);
        let is_done = self.editor.borrow().as_ref().is_some_and(|editor| {
            editor.kind == EditKind::Icon &&
                markdown::is_emoji(editor.field.stringValue().to_string().trim())
        });
        if is_done {
            self.finish_editing(app, window, true);
        }
    }

    fn complete_address(&self) {
        let editor = self.editor.borrow();
        if let Some(editor) = editor
            .as_ref()
            .filter(|editor| editor.kind == EditKind::Address)
        {
            complete_address(
                &editor.field,
                &self.address_typed,
                &self.address_pages.borrow(),
            );
        }
    }

    /// The field lost the focus. Names are kept, as in the Finder, but addresses that were not
    /// confirmed are not opened.
    pub fn editor_left(&self, app: &App, window: &Rc<BrowserWindow>) {
        let keeps_text = self
            .editor
            .borrow()
            .as_ref()
            .is_some_and(|editor| editor.kind == EditKind::Name);
        self.finish_editing(app, window, keeps_text);
    }

    /// Open an address that was chosen from the suggestions.
    pub fn open_address(&self, app: &App, window: &Rc<BrowserWindow>, address: &str) {
        if let Some(editor) = self.editor.borrow().as_ref() {
            editor.field.setStringValue(&ui::string(address));
        }
        self.finish_editing(app, window, true);
    }

    pub fn finish_editing(&self, app: &App, window: &Rc<BrowserWindow>, keeps_text: bool) {
        crate::suggestions::hide();
        let Some(editor) = self.editor.take() else {
            return;
        };
        let text = editor.field.stringValue().to_string().trim().to_owned();
        let had_focus = editor.field.currentEditor().is_some();
        self.update_row(app, window, editor.id);
        if had_focus {
            window.ns.makeFirstResponder(None);
        }
        let (url, label) = {
            let library = window.library.borrow();
            let Some(node) = library.tree().get(editor.id) else {
                return;
            };
            (node.url.clone(), node.label().to_owned())
        };
        match editor.kind {
            EditKind::Address if keeps_text && !text.is_empty() => {
                if text != url {
                    window.go(app, editor.id, &text);
                }
            },
            EditKind::Address => {
                if let Some(previous) = editor.is_new.filter(|_| url.is_empty()) {
                    window.discard(app, editor.id);
                    if let Some(previous) = previous {
                        window.select(app, previous);
                    }
                }
            },
            EditKind::Name if keeps_text && text != label => {
                window.edit(app, |library| {
                    library.update(editor.id, |node| node.name = text)
                });
                for window in app.windows() {
                    window.show_note_name(app);
                }
            },
            EditKind::Icon if keeps_text => {
                window.edit(app, |library| {
                    library.update(editor.id, |node| node.emoji = text)
                });
            },
            _ => {},
        }
        window.focus_content();
    }

    /// Clicking an icon picks one, or removes the one that was picked.
    pub fn toggle_icon(&self, app: &App, window: &Rc<BrowserWindow>, id: NodeId) {
        let has_emoji = app
            .library
            .borrow()
            .tree()
            .get(id)
            .is_some_and(|node| !node.emoji.is_empty());
        match has_emoji {
            true => {
                window.edit(app, |library| {
                    library.update(id, |node| node.emoji = String::new())
                });
            },
            false => self.edit(app, window, id, EditKind::Icon, None),
        }
    }

    pub fn return_to_locked_page(&self, app: &App, window: &Rc<BrowserWindow>, id: NodeId) {
        let locked = {
            let library = window.library.borrow();
            library
                .tree()
                .get(id)
                .filter(|node| {
                    node.locked
                        .as_ref()
                        .is_some_and(|locked| *locked != node.url)
                })
                .and_then(|node| node.locked.clone())
        };
        if let Some(url) = locked {
            window.go(app, id, &url);
        }
    }

    // The menu of a row

    pub fn row_menu(
        &self,
        app: &App,
        window: &Rc<BrowserWindow>,
        ids: Vec<NodeId>,
    ) -> Retained<NSMenu> {
        let mtm = app.mtm;
        let menu = ui::menu(mtm);
        let add =
            |title: &str, is_enabled: bool, action: fn(&App, &Rc<BrowserWindow>, &[NodeId])| {
                let window = Rc::downgrade(window);
                let ids = ids.clone();
                let item = ui::menu_item(title, is_enabled, mtm, move |_| {
                    let (window, ids) = (window.clone(), ids.clone());
                    defer(move |app| {
                        if let Some(window) = window.upgrade() {
                            action(app, &window, &ids);
                        }
                    });
                });
                menu.addItem(&item);
            };
        let separate = || menu.addItem(&NSMenuItem::separatorItem(mtm));

        let library = window.library.borrow();
        let tree = library.tree();
        if ids.len() > 1 {
            let count = ids.len();
            add(
                &format!("New Folder with {count} Tees"),
                true,
                |app, window, ids| match window.edit(app, |library| library.group(ids)) {
                    Ok(folder) => {
                        window.select(app, folder);
                        window
                            .sidebar
                            .edit(app, window, folder, EditKind::Name, None);
                    },
                    Err(_) => {
                        objc2_app_kit::NSBeep();
                    },
                },
            );
            add(
                &format!("Copy {count} Tees as Markdown"),
                true,
                |_, window, ids| copy_markdown(window, ids),
            );
            separate();
            add(
                &format!("Delete {count} Tees…"),
                true,
                |app, window, ids| {
                    window.delete(app, ids.to_vec(), true);
                },
            );
            return menu;
        }

        let Some(node) = ids.first().and_then(|id| tree.get(*id)) else {
            return menu;
        };
        if node.kind == NodeKind::Bookmarks {
            // The folder of bookmarks is not a page: it can only hold bookmarks and folders, and
            // leave the sidebar, which Settings > General undoes.
            add("New Folder Inside", true, |app, window, ids| {
                add_inside(app, window, ids, NodeKind::Folder)
            });
            add("Copy as Markdown", true, |_, window, ids| {
                copy_markdown(window, ids)
            });
            separate();
            add("Remove from Sidebar", true, |app, _, _| {
                app.change_settings(|settings| settings.show_bookmarks = false);
            });
            return menu;
        }
        let is_page = node.kind == NodeKind::Page;
        let is_awake = window.page(node.id).is_some();
        if is_page {
            add("Edit Link", true, |app, window, ids| {
                window
                    .sidebar
                    .edit(app, window, ids[0], EditKind::Address, None);
            });
            add("Copy Link", !node.url.is_empty(), |_, window, ids| {
                if let Some(node) = window.library.borrow().tree().get(ids[0]) {
                    ui::copy_text(&node.url);
                }
            });
        }
        add("Set Name", true, |app, window, ids| {
            window
                .sidebar
                .edit(app, window, ids[0], EditKind::Name, None);
        });
        let icon_title = match node.emoji.is_empty() {
            true => "Set Icon",
            false => "Remove Icon",
        };
        add(icon_title, true, |app, window, ids| {
            window.sidebar.toggle_icon(app, window, ids[0]);
        });
        separate();
        if is_page {
            add("Reload", is_awake, |app, window, ids| {
                window.select(app, ids[0]);
                window.reload(app, false);
            });
            let sleep = "Put to Sleep";
            add(
                sleep,
                is_awake && window.selected.get() != Some(node.id),
                |app, _, ids| {
                    app.put_to_sleep(ids[0]);
                },
            );
            separate();
        }
        add("New Subtee", true, |app, window, ids| {
            add_inside(app, window, ids, NodeKind::Page);
        });
        if node.kind != NodeKind::Project {
            add("New Side Tee", true, |app, window, ids| {
                let place = window.library.borrow().tree().place_of(ids[0]);
                if let Some(place) = place {
                    let place = Place {
                        index: place.index + 1,
                        ..place
                    };
                    window.add_row(app, NodeKind::Page, place);
                }
            });
        }
        for (title, kind) in [
            ("New Folder Inside", NodeKind::Folder),
            ("New Note Inside", NodeKind::Note),
        ] {
            let action: fn(&App, &Rc<BrowserWindow>, &[NodeId]) = match kind {
                NodeKind::Folder => {
                    |app, window, ids| add_inside(app, window, ids, NodeKind::Folder)
                },
                _ => |app, window, ids| add_inside(app, window, ids, NodeKind::Note),
            };
            add(title, true, action);
        }
        add("Duplicate", true, |app, window, ids| {
            if let Ok(copy) = window.edit(app, |library| library.duplicate(ids[0])) {
                window.select(app, copy);
            }
        });
        separate();
        add("Copy as Markdown", true, |_, window, ids| {
            copy_markdown(window, ids)
        });
        let lock_title = match node.is_locked() {
            true => "Unlock",
            false => "Lock",
        };
        let is_muted = window.page(ids[0]).is_some_and(|page| page.muted.get());
        let mute_title = match is_muted {
            true => "Unmute",
            false => "Mute",
        };
        add(
            mute_title,
            window.page(ids[0]).is_some(),
            |app, window, ids| {
                window.toggle_mute(app, ids[0]);
            },
        );
        add(lock_title, true, |app, window, ids| {
            window.edit(app, |library| library.toggle_lock(ids[0]));
        });
        separate();
        add("Delete", !node.is_locked(), |app, window, ids| {
            window.delete(app, ids.to_vec(), false);
        });
        if !tree.children(Some(node.id)).is_empty() {
            add(
                "Delete with Subtees…",
                !node.is_locked(),
                |app, window, ids| {
                    window.delete(app, ids.to_vec(), true);
                },
            );
        }
        menu
    }

    // Dragging

    /// What a row stands for when it is dragged.
    pub fn drag(&self, _app: &App, window: &BrowserWindow, row: usize) -> Option<RowDragContent> {
        let rows = window.rows.borrow();
        let id = rows.get(row)?.id;
        let selected = self.selected_rows();
        let dragged: Vec<_> = match selected.contains(&row) {
            true => selected
                .iter()
                .filter_map(|row| Some(rows.get(*row)?.id))
                .collect(),
            false => vec![id],
        };
        let is_first = !selected.contains(&row) || selected.first() == Some(&row);
        let library = window.library.borrow();
        let tree = library.tree();
        Some(RowDragContent {
            id,
            markdown: is_first.then(|| markdown::export(tree, &dragged)),
            file_name: tree.get(id)?.label().to_owned(),
        })
    }

    /// Find out where something would end up if it was dropped now. The horizontal position of
    /// the mouse decides between the rows that end at the same place.
    pub fn drop_place(
        &self,
        tree: &LinkTree,
        rows: &[Row],
        row: usize,
        operation: NSTableViewDropOperation,
        x: f64,
    ) -> Place {
        if operation == NSTableViewDropOperation::On &&
            let Some(row) = rows.get(row)
        {
            return Place {
                parent: Some(row.id),
                index: 0,
            };
        }
        let top = Place {
            parent: None,
            index: 0,
        };
        let Some(above) = row.checked_sub(1).and_then(|row| rows.get(row)) else {
            return top;
        };
        let below = rows.get(row);
        if let Some(below) = below.filter(|below| below.depth > above.depth) {
            return tree.place_of(below.id).unwrap_or(top);
        }
        let shallowest = below.map_or(0, |below| below.depth);
        let is_in_project = tree
            .get(tree.root_of(above.id))
            .is_some_and(|root| root.kind == NodeKind::Project);
        let wanted = ((x - 14.0) / 16.0).floor().max(0.0) as usize + usize::from(is_in_project);
        let depth = wanted.clamp(shallowest, above.depth.max(shallowest));
        let sibling = std::iter::once(above.id)
            .chain(tree.ancestors(above.id))
            .nth(above.depth - depth)
            .and_then(|id| tree.place_of(id));
        sibling.map_or(top, |place| Place {
            index: place.index + 1,
            ..place
        })
    }
}

/// Add a row below the ones already inside another.
fn add_inside(app: &App, window: &Rc<BrowserWindow>, ids: &[NodeId], kind: NodeKind) {
    let place = window.library.borrow().end_of(ids[0]);
    window.add_row(app, kind, place);
}

fn copy_markdown(window: &BrowserWindow, ids: &[NodeId]) {
    ui::copy_text(&markdown::export(window.library.borrow().tree(), ids));
}

/// The parts of the methods above that return early, which the macro does not allow.
impl SidebarTable {
    fn menu_for_event_(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
        let app = App::get()?;
        let window = app.window_for(&*self.window()?)?;
        let point = self.convertPoint_fromView(event.locationInWindow(), None);
        let row = usize::try_from(self.rowAtPoint(point)).ok()?;
        let id = window.rows.borrow().get(row)?.id;
        let targets = match self.isRowSelected(row as isize) {
            true => window.targets(),
            false => vec![id],
        };
        Some(window.sidebar.row_menu(&app, &window, targets))
    }
}

/// The parts of the methods above that return early, which the macro does not allow.
impl RowDrag {
    fn property_list_(&self, kind: &NSPasteboardType) -> Option<Retained<AnyObject>> {
        let content = self.ivars();
        if kind.to_string() == ROW_TYPE {
            return Some(Retained::into_super(Retained::into_super(ui::string(
                &content.id.0.to_string(),
            ))));
        }
        // SAFETY: The constant is always there.
        if *kind == *unsafe { NSPasteboardTypeString } {
            let text = ui::string(content.markdown.as_deref()?);
            return Some(Retained::into_super(Retained::into_super(text)));
        }
        // SAFETY: This passes on the same argument.
        unsafe { msg_send![super(self), pasteboardPropertyListForType: kind] }
    }
}

/// Finish the address that is typed with the one visited most that starts with it, selected, so
/// that typing goes on over it. Taking text away does not complete it again.
pub fn complete_address(field: &NSTextField, typed: &RefCell<String>, pages: &[(String, String)]) {
    let text = field.stringValue().to_string();
    let before = typed.replace(text.clone());
    if text.len() <= before.len() || !text.starts_with(&before) {
        return;
    }
    let urls: Vec<&str> = pages.iter().map(|(url, _)| url.as_str()).collect();
    let Some(completed) = linktree::complete_address(&text, &urls) else {
        return;
    };
    let Some(editor) = field.currentEditor() else {
        return;
    };
    field.setStringValue(&ui::string(&completed));
    let start = text.encode_utf16().count();
    let length = completed.encode_utf16().count() - start;
    editor.setSelectedRange(objc2_foundation::NSRange::new(start, length));
}

/// The pages, by address and title, that typing in the address field completes from and suggests:
/// recent visits, newest first, then bookmarks and Tees.
pub fn completion_pages(app: &App, window: &BrowserWindow) -> Vec<(String, String)> {
    let mut pages: Vec<(String, String)> = app
        .with_store(|store| store.visits(5000))
        .into_iter()
        .map(|visit| (visit.url, visit.title))
        .collect();
    let library = window.library.borrow();
    let tree = library.tree();
    pages.extend(
        tree.all()
            .into_iter()
            .filter_map(|id| tree.get(id))
            .filter(|node| matches!(node.kind, NodeKind::Page | NodeKind::Bookmark))
            .filter(|node| !node.url.is_empty())
            .map(|node| (node.url.clone(), node.label().to_owned())),
    );
    pages
}

impl Sidebar {
    /// Show the player, with whether what it shows plays, or take it away.
    pub fn show_player(&self, state: Option<bool>) {
        if let Some(is_playing) = state {
            let (symbol, help) = match is_playing {
                true => ("pause.fill", "Pause"),
                false => ("play.fill", "Play"),
            };
            ui::set_symbol(&self.player_button, symbol, help);
        }
        if self.player_state.replace(state) != state {
            self.view.place_subviews();
        }
    }
}

/// Show a card with a button's name, and its detail below, while the pointer rests on it, as
/// rows show theirs. The detail is what [`set_card_detail`] last gave it.
fn name_card(button: &NSButton, name: &'static str) {
    let weak = objc2::rc::Weak::from_retained(&objc2::Message::retain(button));
    ui::on_hover(button, move |is_inside| {
        let Some(button) = weak.load() else {
            return;
        };
        match is_inside {
            true => {
                // SAFETY: Every view has this property.
                let detail: Option<Retained<objc2_foundation::NSString>> =
                    unsafe { msg_send![&*button, accessibilityHelp] };
                let detail = detail.map(|detail| detail.to_string()).unwrap_or_default();
                crate::preview::hovered_label(&button, name.to_owned(), detail);
            },
            false => crate::preview::ended(),
        }
    });
}

/// What the card of a button says below its name, such as its shortcut. It takes the place of a
/// tooltip, which would show as well.
pub fn set_card_detail(button: &NSButton, detail: &str) {
    button.setToolTip(None);
    // SAFETY: Every view has this property.
    let _: () = unsafe { msg_send![button, setAccessibilityHelp: &*ui::string(detail)] };
}
