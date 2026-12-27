/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The bookmark manager: what the window shows for the folder of bookmarks, or a folder in it.
//! It lists the folder's bookmarks and folders with their addresses, to open, search, rename,
//! move and delete them, in the theme's colors like notes.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use linktree::{Node, NodeId, NodeKind, Place};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSControlTextEditingDelegate, NSDragOperation, NSDraggingInfo,
    NSEvent, NSImageView, NSMenu, NSMenuItem, NSOutlineView, NSOutlineViewDataSource,
    NSOutlineViewDelegate, NSPasteboardItem, NSPasteboardWriting, NSPopUpButton, NSScrollView,
    NSSearchField, NSTableCellView, NSTableColumn, NSTableRowView, NSTableViewDataSource,
    NSTableViewDelegate, NSTextField, NSView,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSIndexSet, NSNumber, NSSize, NSString, ns_string,
};

use crate::app::App;
use crate::run_loop::defer;
use crate::ui::{self, LayoutView, rect};

/// What a dragged row carries: its id.
const ROW_TYPE: &str = "local.t-shirt.bookmark";
const ROW_HEIGHT: f64 = crate::cell::ROW_HEIGHT;
/// How far rows are moved in from the edge of the list, past where the shape of a chosen row
/// starts, so that it takes in the arrows of folders.
const ROW_INSET: f64 = 12.0;

pub struct Ivars {
    /// The folder that is shown.
    folder: Cell<Option<NodeId>>,
    /// What the search field holds. While it holds something, the list is the bookmarks found.
    query: RefCell<String>,
    found: RefCell<Vec<NodeId>>,
    /// The object that stands for each row in the outline view, which compares them by address.
    items: RefCell<HashMap<i64, Retained<NSNumber>>>,
    /// The row under the pointer, which shows the star of its bookmark.
    hovered: Cell<isize>,
}

/// Where the ids of starred bookmarks are kept.
const STARRED: &str = "starred bookmarks";
/// The tag of the star in a row.
const STAR_TAG: isize = 77;

/// The starred bookmarks, which the start page lists first.
pub fn starred(app: &App) -> Vec<NodeId> {
    app.with_store(|store| store.value::<Vec<NodeId>>(STARRED))
        .unwrap_or_default()
}

/// Star a bookmark, or take its star away.
pub fn toggle_star(app: &App, id: NodeId) -> bool {
    let mut ids = starred(app);
    let is_starred = !ids.contains(&id);
    match is_starred {
        true => ids.push(id),
        false => ids.retain(|other| *other != id),
    }
    // Stars of bookmarks that are gone go with them.
    {
        let library = app.library.borrow();
        ids.retain(|id| library.tree().get(*id).is_some());
    }
    app.with_store(|store| store.set_value(STARRED, &ids));
    is_starred
}

define_class!(
    // SAFETY: The overridden methods have no special requirements, and this does not implement
    // `Drop`.
    #[unsafe(super = NSOutlineView)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSBookmarkOutline"]
    #[ivars = Ivars]
    pub struct BookmarkOutline;

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for BookmarkOutline {}

    impl BookmarkOutline {
        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            let row = self.rowAtPoint(point);
            if row >= 0 && !self.isRowSelected(row) {
                self.selectRowIndexes_byExtendingSelection(
                    &NSIndexSet::indexSetWithIndex(row as usize),
                    false,
                );
            }
            Some(self.menu_for(row))
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            // SAFETY: This calls the method being overridden.
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
            if self.trackingAreas().is_empty() {
                use objc2::AnyThread;
                use objc2_app_kit::{NSTrackingArea, NSTrackingAreaOptions};
                let options = NSTrackingAreaOptions::MouseMoved |
                    NSTrackingAreaOptions::MouseEnteredAndExited |
                    NSTrackingAreaOptions::ActiveAlways |
                    NSTrackingAreaOptions::InVisibleRect;
                // SAFETY: The owner is this view, which outlives its tracking area.
                let area = unsafe {
                    NSTrackingArea::initWithRect_options_owner_userInfo(
                        NSTrackingArea::alloc(),
                        objc2_foundation::NSRect::ZERO,
                        options,
                        Some(self),
                        None,
                    )
                };
                self.addTrackingArea(&area);
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            self.hover(self.rowAtPoint(point));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            self.hover(-1);
        }

        /// Moves the arrow of a folder in from the edge, into the shape of a chosen row.
        #[unsafe(method(frameOfOutlineCellAtRow:))]
        fn frame_of_outline_cell(&self, row: isize) -> objc2_foundation::NSRect {
            // SAFETY: The method takes a row and returns a rectangle.
            let mut frame: objc2_foundation::NSRect =
                unsafe { msg_send![super(self), frameOfOutlineCellAtRow: row] };
            frame.origin.x += ROW_INSET;
            frame
        }

        /// Moves what the rows show in by as much as the arrows.
        #[unsafe(method(frameOfCellAtColumn:row:))]
        fn frame_of_cell(&self, column: isize, row: isize) -> objc2_foundation::NSRect {
            // SAFETY: The method takes a column and a row, and returns a rectangle.
            let mut frame: objc2_foundation::NSRect =
                unsafe { msg_send![super(self), frameOfCellAtColumn: column, row: row] };
            frame.origin.x += ROW_INSET;
            frame
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            match event.keyCode() {
                // Return and Enter.
                0x24 | 0x4c => self.open_selected(),
                // Delete and Forward Delete.
                0x33 | 0x75 => self.delete_selected(),
                // SAFETY: This passes on the same argument.
                _ => unsafe { msg_send![super(self), keyDown: event] },
            }
        }
    }

    // SAFETY: The methods have the types that the protocol asks for.
    unsafe impl NSTableViewDataSource for BookmarkOutline {}

    // SAFETY: The methods have the types that the protocol asks for.
    unsafe impl NSOutlineViewDataSource for BookmarkOutline {
        #[unsafe(method(outlineView:numberOfChildrenOfItem:))]
        fn number_of_children(&self, _: &NSOutlineView, item: Option<&AnyObject>) -> isize {
            self.children(self.id_of(item)).len() as isize
        }

        #[unsafe(method_id(outlineView:child:ofItem:))]
        fn child(&self, _: &NSOutlineView, index: isize, item: Option<&AnyObject>) -> Retained<AnyObject> {
            let id = self.children(self.id_of(item))[index as usize];
            Retained::into_super(Retained::into_super(Retained::into_super(self.item(id))))
        }

        #[unsafe(method(outlineView:isItemExpandable:))]
        fn is_expandable(&self, _: &NSOutlineView, item: &AnyObject) -> bool {
            self.ivars().query.borrow().is_empty() &&
                self.node(self.id_of(Some(item)))
                    .is_some_and(|node| node.kind == NodeKind::Folder)
        }

        #[unsafe(method_id(outlineView:pasteboardWriterForItem:))]
        fn writer(
            &self,
            _: &NSOutlineView,
            item: &AnyObject,
        ) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
            self.writer_for(item)
        }

        #[unsafe(method(outlineView:validateDrop:proposedItem:proposedChildIndex:))]
        fn validate_drop(
            &self,
            outline: &NSOutlineView,
            _: &ProtocolObject<dyn NSDraggingInfo>,
            item: Option<&AnyObject>,
            index: isize,
        ) -> NSDragOperation {
            if !self.ivars().query.borrow().is_empty() {
                return NSDragOperation::None;
            }
            let target = self.id_of(item);
            let is_folder = target.is_none_or(|id| {
                self.node(Some(id))
                    .is_some_and(|node| node.kind == NodeKind::Folder)
            });
            if !is_folder {
                // Onto a bookmark: just below it instead.
                let Some(id) = target else {
                    return NSDragOperation::None;
                };
                let Some(place) = self.place_of(id) else {
                    return NSDragOperation::None;
                };
                let parent = place
                    .parent
                    .filter(|parent| Some(*parent) != self.ivars().folder.get())
                    .map(|parent| self.item(parent));
                // SAFETY: The item is one of the outline's, or none for its top.
                unsafe {
                    outline.setDropItem_dropChildIndex(
                        parent.as_deref().map(|item| item as &AnyObject),
                        place.index as isize + 1,
                    );
                }
            } else if index < 0 && target.is_none() {
                return NSDragOperation::None;
            }
            NSDragOperation::Move
        }

        #[unsafe(method(outlineView:acceptDrop:item:childIndex:))]
        fn accept_drop(
            &self,
            _: &NSOutlineView,
            info: &ProtocolObject<dyn NSDraggingInfo>,
            item: Option<&AnyObject>,
            index: isize,
        ) -> bool {
            self.accept(info, item, index)
        }
    }

    // SAFETY: There are no requirements.
    unsafe impl NSControlTextEditingDelegate for BookmarkOutline {}

    // SAFETY: The methods have the types that the protocol asks for.
    unsafe impl NSTableViewDelegate for BookmarkOutline {}

    // SAFETY: The methods have the types that the protocol asks for.
    unsafe impl NSOutlineViewDelegate for BookmarkOutline {
        #[unsafe(method_id(outlineView:viewForTableColumn:item:))]
        fn view_for(
            &self,
            _: &NSOutlineView,
            column: Option<&NSTableColumn>,
            item: &AnyObject,
        ) -> Option<Retained<NSView>> {
            self.view_for_item(column, item)
        }

        #[unsafe(method_id(outlineView:rowViewForItem:))]
        fn row_view(&self, _: &NSOutlineView, _: &AnyObject) -> Option<Retained<NSTableRowView>> {
            Some(Retained::into_super(crate::cell::RowBackground::new(self.mtm())))
        }

        #[unsafe(method(outlineView:heightOfRowByItem:))]
        fn row_height(&self, _: &NSOutlineView, _: &AnyObject) -> f64 {
            ROW_HEIGHT
        }
    }
);

impl BookmarkOutline {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            folder: Cell::default(),
            query: RefCell::default(),
            found: RefCell::default(),
            items: RefCell::default(),
            hovered: Cell::new(-1),
        });
        // SAFETY: This is the right signature for `init`.
        unsafe { msg_send![super(this), init] }
    }

    fn writer_for(
        &self,
        item: &AnyObject,
    ) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
        let id = self.id_of(Some(item))?;
        let writer = NSPasteboardItem::new();
        writer.setString_forType(
            &NSString::from_str(&id.0.to_string()),
            &NSString::from_str(ROW_TYPE),
        );
        Some(ProtocolObject::from_retained(writer))
    }

    /// Move the dragged rows to where they were dropped.
    fn accept(
        &self,
        info: &ProtocolObject<dyn NSDraggingInfo>,
        item: Option<&AnyObject>,
        index: isize,
    ) -> bool {
        let ids: Vec<NodeId> = info
            .draggingPasteboard()
            .pasteboardItems()
            .into_iter()
            .flatten()
            .filter_map(|item| item.stringForType(&NSString::from_str(ROW_TYPE)))
            .filter_map(|text| text.to_string().parse().ok())
            .map(NodeId)
            .collect();
        let Some(parent) = self.id_of(item).or(self.ivars().folder.get()) else {
            return false;
        };
        if ids.is_empty() {
            return false;
        }
        let place = Place {
            parent: Some(parent),
            index: usize::try_from(index).unwrap_or(usize::MAX),
        };
        self.with_window(move |app, window| window.move_rows(app, &ids, place));
        true
    }

    fn view_for_item(
        &self,
        column: Option<&NSTableColumn>,
        item: &AnyObject,
    ) -> Option<Retained<NSView>> {
        let node = self.node(self.id_of(Some(item)))?;
        let is_name = column.is_none_or(|column| &*column.identifier() == ns_string!("name"));
        Some(Retained::into_super(self.cell(&node, is_name)))
    }

    /// The row that shows a node, if it shows.
    fn row_of(&self, id: NodeId) -> Option<usize> {
        // SAFETY: The item is one of the outline's.
        let row = unsafe { self.rowForItem(Some(&self.item(id))) };
        usize::try_from(row).ok()
    }

    fn is_expanded(&self, id: NodeId) -> bool {
        // SAFETY: The item is one of the outline's.
        unsafe { self.isItemExpanded(Some(&self.item(id))) }
    }

    fn set_expanded(&self, id: NodeId, is_expanded: bool) {
        let item = self.item(id);
        // SAFETY: The item is one of the outline's.
        unsafe {
            match is_expanded {
                true => self.expandItem(Some(&item)),
                false => self.collapseItem(Some(&item)),
            }
        }
    }

    fn item(&self, id: NodeId) -> Retained<NSNumber> {
        self.ivars()
            .items
            .borrow_mut()
            .entry(id.0)
            .or_insert_with(|| NSNumber::new_i64(id.0))
            .clone()
    }

    fn id_of(&self, item: Option<&AnyObject>) -> Option<NodeId> {
        item.and_then(|item| item.downcast_ref::<NSNumber>())
            .map(|number| NodeId(number.as_i64()))
    }

    fn node(&self, id: Option<NodeId>) -> Option<Node> {
        let app = App::get()?;
        let library = app.library.borrow();
        library.tree().get(id?).cloned()
    }

    fn place_of(&self, id: NodeId) -> Option<Place> {
        App::get()?.library.borrow().tree().place_of(id)
    }

    /// The rows inside a row, or at the top: the folder's, or what the search found.
    fn children(&self, parent: Option<NodeId>) -> Vec<NodeId> {
        let ivars = self.ivars();
        if parent.is_none() && !ivars.query.borrow().is_empty() {
            return ivars.found.borrow().clone();
        }
        let Some(parent) = parent.or(ivars.folder.get()) else {
            return Vec::new();
        };
        let Some(app) = App::get() else {
            return Vec::new();
        };
        let library = app.library.borrow();
        library.tree().children(Some(parent)).to_vec()
    }

    /// The ids of the selected rows.
    fn selected(&self) -> Vec<NodeId> {
        let rows = self.selectedRowIndexes();
        (0..self.numberOfRows())
            .filter(|row| rows.containsIndex(*row as usize))
            .filter_map(|row| self.id_of(self.itemAtRow(row).as_deref()))
            .collect()
    }

    /// Do something with the window that shows the manager.
    fn with_window(&self, action: impl FnOnce(&App, &Rc<crate::window::BrowserWindow>) + 'static) {
        let Some(ns_window) = self.window() else {
            return;
        };
        defer(move |app| {
            if let Some(window) = app.window_for(&ns_window) {
                action(app, &window);
            }
        });
    }

    fn open_selected(&self) {
        for id in self.selected() {
            match self.node(Some(id)).map(|node| node.kind) {
                Some(NodeKind::Bookmark) => {
                    self.with_window(move |app, window| window.open_bookmark(app, id))
                },
                Some(NodeKind::Folder) => self.set_expanded(id, !self.is_expanded(id)),
                _ => {},
            }
        }
    }

    fn delete_selected(&self) {
        let ids = self.selected();
        if !ids.is_empty() {
            self.with_window(move |app, window| window.delete(app, ids, false));
        }
    }

    /// Start changing the name or the address of a row.
    fn edit(&self, id: NodeId, column: isize) {
        let Some(row) = self.row_of(id) else {
            return;
        };
        self.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false);
        self.editColumn_row_withEvent_select(column, row as isize, None, true);
    }

    fn menu_for(&self, row: isize) -> Retained<NSMenu> {
        let mtm = self.mtm();
        let menu = ui::menu(mtm);
        let ids = self.selected();
        let first = ids.first().and_then(|id| self.node(Some(*id)));
        let this = self.retain();
        if let Some(node) = first.filter(|_| row >= 0) {
            let id = node.id;
            let is_bookmark = node.kind == NodeKind::Bookmark;
            if is_bookmark {
                let this = this.clone();
                menu.addItem(&ui::menu_item("Open in New Tee", true, mtm, move |_| {
                    this.open_selected()
                }));
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
            let renames = this.clone();
            menu.addItem(&ui::menu_item("Rename", ids.len() == 1, mtm, move |_| {
                renames.edit(id, 0)
            }));
            if is_bookmark {
                let edits = this.clone();
                menu.addItem(&ui::menu_item(
                    "Edit Address",
                    ids.len() == 1,
                    mtm,
                    move |_| edits.edit(id, 1),
                ));
            }
            let deletes = this.clone();
            menu.addItem(&ui::menu_item("Delete", true, mtm, move |_| {
                deletes.delete_selected()
            }));
            menu.addItem(&NSMenuItem::separatorItem(mtm));
        }
        let adds = this.clone();
        menu.addItem(&ui::menu_item("New Folder", true, mtm, move |_| {
            adds.add_folder()
        }));
        menu
    }

    /// Add a folder at the end of the folder that is shown, and start naming it.
    fn add_folder(&self) {
        let Some(folder) = self.ivars().folder.get() else {
            return;
        };
        let this = self.retain();
        self.with_window(move |app, window| {
            let place = Place {
                parent: Some(folder),
                index: usize::MAX,
            };
            let added = window.edit(app, |library| {
                library.add(Node::named(NodeKind::Folder, "New Folder"), place)
            });
            if let Ok(id) = added {
                this.edit(id, 0);
            }
        });
    }

    /// Show the star of the bookmark in another row, as the pointer moves.
    fn hover(&self, row: isize) {
        let old = self.ivars().hovered.replace(row);
        if old != row {
            self.show_star(old);
            self.show_star(row);
        }
    }

    /// Show a row's star if it is starred or the pointer is on it.
    fn show_star(&self, row: isize) {
        if row < 0 {
            return;
        }
        let Some(id) = self.id_of(self.itemAtRow(row).as_deref()) else {
            return;
        };
        let Some(star) = self
            .viewAtColumn_row_makeIfNecessary(0, row, false)
            .and_then(|cell| cell.viewWithTag(STAR_TAG))
            .and_then(|view| view.downcast::<objc2_app_kit::NSButton>().ok())
        else {
            return;
        };
        let is_starred = App::get().is_some_and(|app| starred(&app).contains(&id));
        set_star(&star, is_starred);
        star.setHidden(!is_starred && self.ivars().hovered.get() != row);
    }

    /// The view of a row's name, with its icon, or of its address.
    fn cell(&self, node: &Node, is_name: bool) -> Retained<NSTableCellView> {
        let mtm = self.mtm();
        let cell = NSTableCellView::new(mtm);
        // The parts keep their margins when the column gives the cell its width.
        const WIDTH: f64 = 200.0;
        cell.setFrame(rect(0.0, 0.0, WIDTH, ROW_HEIGHT));
        let field = NSTextField::new(mtm);
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFont(Some(&crate::ui::font(13.0, 0.0)));
        field.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
        field.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        let left = match is_name {
            true => 44.0,
            false => 4.0,
        };
        field.setFrame(rect(
            left,
            (ROW_HEIGHT - 18.0) / 2.0,
            WIDTH - left - 8.0,
            18.0,
        ));
        let (text, color, is_editable) = match is_name {
            true => (node.label().to_owned(), crate::theme::foreground(), true),
            false => (
                address(&node.url),
                crate::theme::secondary(),
                node.kind == NodeKind::Bookmark,
            ),
        };
        field.setStringValue(&ui::string(&text));
        field.setTextColor(Some(&color));
        field.setEditable(is_editable);
        if !is_name {
            field.setToolTip(Some(&ui::string(&node.url)));
        }
        let id = node.id;
        ui::on_action(&field, move |sender| {
            let Some(field) = sender.downcast_ref::<NSTextField>() else {
                return;
            };
            let text = field.stringValue().to_string();
            let Some(ns_window) = field.window() else {
                return;
            };
            defer(move |app| {
                let Some(window) = app.window_for(&ns_window) else {
                    return;
                };
                window.edit(app, |library| {
                    library.update(id, |node| match is_name {
                        true => node.name = text.trim().to_owned(),
                        false if !text.trim().is_empty() => node.url = full_address(text.trim()),
                        false => {},
                    })
                });
            });
        });
        cell.addSubview(&field);
        // SAFETY: The field is the cell's own.
        unsafe { cell.setTextField(Some(&field)) };
        if is_name {
            // A star, left of the icon: always there on starred bookmarks, and on the others
            // while the pointer is on their row.
            if node.kind == NodeKind::Bookmark {
                let id = node.id;
                let star = ui::icon_button("star", "Star", mtm, move |sender| {
                    let Some(star) = sender.downcast_ref::<objc2_app_kit::NSButton>() else {
                        return;
                    };
                    let star = star.retain();
                    defer(move |app| set_star(&star, toggle_star(app, id)));
                });
                star.setTag(STAR_TAG);
                star.setFrame(rect(0.0, (ROW_HEIGHT - 20.0) / 2.0, 20.0, 20.0));
                let is_starred = App::get().is_some_and(|app| starred(&app).contains(&id));
                set_star(&star, is_starred);
                star.setHidden(!is_starred);
                cell.addSubview(&star);
            }
            let icon = NSImageView::new(mtm);
            icon.setFrame(rect(22.0, (ROW_HEIGHT - 16.0) / 2.0, 16.0, 16.0));
            icon.setContentTintColor(Some(&crate::theme::secondary()));
            let image = match node.kind {
                NodeKind::Folder => ui::symbol("folder", 12.0),
                _ => App::get()
                    .and_then(|app| app.icons.get(&node.url))
                    .or_else(|| ui::symbol("bookmark", 12.0)),
            };
            icon.setImage(image.as_deref());
            cell.addSubview(&icon);
            // SAFETY: The image view is the cell's own.
            unsafe { cell.setImageView(Some(&icon)) };
        }
        cell
    }
}

/// Draw a star filled, in the accent color, or as an outline.
fn set_star(star: &objc2_app_kit::NSButton, is_starred: bool) {
    let (symbol, help) = match is_starred {
        true => ("star.fill", "Unstar"),
        false => ("star", "Star"),
    };
    ui::set_symbol(star, symbol, help);
    if is_starred {
        star.setContentTintColor(Some(&crate::theme::accent_line()));
    }
}

/// An address without what every address has, such as `https://` and `www.`.
fn address(url: &str) -> String {
    let rest = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .trim_start_matches("www.");
    rest.trim_end_matches('/').to_owned()
}

/// An address the user typed, made whole.
fn full_address(text: &str) -> String {
    match text.contains("://") {
        true => text.to_owned(),
        false => format!("https://{text}"),
    }
}

/// The manager's view and what is in it.
pub struct BookmarkManager {
    pub view: Retained<LayoutView>,
    title: Retained<NSTextField>,
    count: Retained<NSTextField>,
    search: Retained<NSSearchField>,
    outline: Retained<BookmarkOutline>,
}

impl BookmarkManager {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let view = LayoutView::new(mtm);
        let title = ui::label("", 26.0, mtm);
        title.setFont(Some(&crate::ui::bold_font(26.0)));
        title.setTextColor(Some(&crate::theme::display()));
        let count = ui::label("", 12.0, mtm);
        count.setTextColor(Some(&crate::theme::secondary()));

        let search = NSSearchField::new(mtm);
        search.setPlaceholderString(Some(ns_string!("Search Bookmarks")));
        search.setSendsSearchStringImmediately(true);

        let outline = BookmarkOutline::new(mtm);
        for (identifier, title, width) in [("name", "Name", 280.0), ("address", "Address", 260.0)] {
            let column = NSTableColumn::initWithIdentifier(
                NSTableColumn::alloc(mtm),
                &NSString::from_str(identifier),
            );
            column.setTitle(&NSString::from_str(title));
            column.setWidth(width);
            column.setResizingMask(objc2_app_kit::NSTableColumnResizingOptions::UserResizingMask);
            outline.addTableColumn(&column);
            if identifier == "name" {
                // SAFETY: The column is the outline's own.
                unsafe { outline.setOutlineTableColumn(Some(&column)) };
            }
        }
        outline.setHeaderView(None);
        outline.setStyle(objc2_app_kit::NSTableViewStyle::FullWidth);
        outline.setBackgroundColor(&objc2_app_kit::NSColor::clearColor());
        outline.setIntercellSpacing(NSSize::new(0.0, 0.0));
        outline.setAllowsMultipleSelection(true);
        outline.setFocusRingType(objc2_app_kit::NSFocusRingType::None);
        outline.setColumnAutoresizingStyle(
            objc2_app_kit::NSTableViewColumnAutoresizingStyle::LastColumnOnlyAutoresizingStyle,
        );
        outline.setIndentationPerLevel(16.0);
        // SAFETY: The outline view lives as long as itself, and the type is a string.
        unsafe {
            outline.setDataSource(Some(ProtocolObject::from_ref(&*outline)));
            outline.setDelegate(Some(ProtocolObject::from_ref(&*outline)));
            outline
                .registerForDraggedTypes(&NSArray::from_slice(&[&*NSString::from_str(ROW_TYPE)]));
        }
        outline.setDraggingSourceOperationMask_forLocal(NSDragOperation::Move, true);
        {
            // Double-clicking opens a bookmark, or opens or closes a folder.
            let target = outline.clone();
            ui::on_action(&outline, move |_| target.open_selected());
            // SAFETY: The target that `on_action` set understands the action.
            unsafe {
                outline.setDoubleAction(Some(objc2::sel!(invoke:)));
                outline.setAction(None);
            }
        }

        let scroll = NSScrollView::new(mtm);
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDocumentView(Some(&outline));

        {
            let outline = outline.clone();
            ui::on_action(&search, move |sender| {
                let query = sender
                    .downcast_ref::<NSSearchField>()
                    .map(|field| field.stringValue().to_string())
                    .unwrap_or_default();
                outline.ivars().query.replace(query);
                if let Some(app) = App::get() {
                    reload(&app, &outline);
                }
            });
        }

        let new_folder = ui::icon_button("folder.badge.plus", "New Folder", mtm, {
            let outline = outline.clone();
            move |_| outline.add_folder()
        });
        let import = NSPopUpButton::new(mtm);
        import.setPullsDown(true);
        import.setBordered(false);
        import.addItemWithTitle(ns_string!("Import"));
        for browser in crate::bookmark_import::browsers() {
            import.addItemWithTitle(&ui::string(&format!("From {}", browser.name)));
        }
        if let Some(first) = import.itemAtIndex(0) {
            first.setImage(ui::symbol("square.and.arrow.down", 12.0).as_deref());
        }
        ui::on_action(&import, |sender| {
            if let Some(button) = sender.downcast_ref::<NSPopUpButton>() {
                let index = button.indexOfSelectedItem();
                if index > 0 {
                    crate::bookmark_import::import(index as usize - 1);
                }
            }
        });

        for subview in [
            &*title as &NSView,
            &count,
            &search,
            &new_folder,
            &import,
            &scroll,
        ] {
            view.addSubview(subview);
        }
        {
            let (title, count, search) = (title.clone(), count.clone(), search.clone());
            view.set_layout(move |view| {
                let NSSize { width, height } = view.frame().size;
                // Like a note: a column in the middle, not too wide to read.
                let inner = (width - 80.0).clamp(300.0, 900.0);
                let left = ((width - inner) / 2.0).floor();
                let right = left + inner;
                title.setFrame(rect(left, 48.0, inner - 340.0, 36.0));
                count.setFrame(rect(left + 2.0, 86.0, inner - 340.0, 16.0));
                search.setFrame(rect(right - 330.0, 54.0, 200.0, 24.0));
                new_folder.setFrame(rect(right - 122.0, 54.0, 28.0, 24.0));
                import.setFrame(rect(right - 90.0, 54.0, 90.0, 24.0));
                // Out to the left by as much as the rows are moved in, so that they stay in
                // line with the title.
                scroll.setFrame(rect(
                    left - ROW_INSET,
                    116.0,
                    inner + ROW_INSET,
                    (height - 116.0 - 24.0).max(0.0),
                ));
                if let Some(outline) = scroll.documentView() {
                    let _: () = unsafe { msg_send![&*outline, sizeLastColumnToFit] };
                }
            });
        }
        view.setHidden(true);
        Self {
            view,
            title,
            count,
            search,
            outline,
        }
    }

    /// Show a folder: the folder of bookmarks or one in it.
    pub fn show(&self, app: &App, folder: NodeId) {
        let ivars = self.outline.ivars();
        if ivars.folder.replace(Some(folder)) != Some(folder) {
            ivars.query.replace(String::new());
            self.search.setStringValue(ns_string!(""));
        }
        self.view.setHidden(false);
        self.reload(app);
    }

    pub fn hide(&self) {
        self.view.setHidden(true);
    }

    /// Show the bookmarks as they are now, after they changed.
    pub fn reload(&self, app: &App) {
        if self.view.isHidden() {
            return;
        }
        let ivars = self.outline.ivars();
        let Some(folder) = ivars.folder.get() else {
            return;
        };
        {
            let library = app.library.borrow();
            let tree = library.tree();
            let Some(node) = tree.get(folder) else {
                return;
            };
            self.title.setStringValue(&ui::string(node.label()));
            let count = linktree::bookmarks::count(tree, folder);
            let text = match count {
                1 => "1 bookmark".to_owned(),
                count => format!("{count} bookmarks"),
            };
            self.count.setStringValue(&ui::string(&text));
        }
        reload(app, &self.outline);
    }

    pub fn focus(&self) {
        if let Some(window) = self.view.window() {
            window.makeFirstResponder(Some(&self.outline));
        }
    }
}

/// Fill the outline view again, keeping what was expanded and selected.
fn reload(app: &App, outline: &BookmarkOutline) {
    let ivars = outline.ivars();
    if let Some(folder) = ivars.folder.get() {
        let query = ivars.query.borrow().clone();
        let found = linktree::bookmarks::search(app.library.borrow().tree(), folder, &query);
        ivars.found.replace(found);
    }
    let selected = outline.selected();
    let expanded: Vec<NodeId> = (0..outline.numberOfRows())
        .filter_map(|row| outline.id_of(outline.itemAtRow(row).as_deref()))
        .filter(|id| outline.is_expanded(*id))
        .collect();
    outline.reloadData();
    for id in expanded {
        if outline.row_of(id).is_some() {
            outline.set_expanded(id, true);
        }
    }
    let rows = objc2_foundation::NSMutableIndexSet::new();
    for row in selected.into_iter().filter_map(|id| outline.row_of(id)) {
        rows.addIndex(row);
    }
    outline.selectRowIndexes_byExtendingSelection(&rows, false);
}
