/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Receives everything that the views of a window report.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use linktree::{NodeId, NodeKind, Place, markdown};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSControl, NSControlTextEditingDelegate, NSDragOperation, NSDraggingInfo,
    NSFilePromiseProvider, NSFilePromiseProviderDelegate, NSPasteboardTypeString,
    NSPasteboardWriting, NSSplitView, NSSplitViewDelegate, NSTableColumn, NSTableRowView,
    NSTableView, NSTableViewDataSource, NSTableViewDelegate, NSTableViewDropOperation,
    NSTextDelegate, NSTextField, NSTextFieldDelegate, NSTextView, NSTextViewDelegate, NSView,
    NSWindow, NSWindowDelegate,
};
use objc2_foundation::{
    NSArray, NSError, NSNotification, NSObject, NSRange, NSSize, NSString, NSURL, ns_string,
};
use objc2_uniform_type_identifiers::UTType;

use crate::app::App;
use crate::cell::{ROW_HEIGHT, RowBackground, RowCell, SPACED_ROW_HEIGHT};
use crate::run_loop::defer;
use crate::sidebar::{ROW_TYPE, RowDrag};
use crate::ui;
use crate::window::{BrowserWindow, MIN_SIDEBAR_WIDTH};

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this does not implement `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSWindowController"]
    #[ivars = RefCell<Weak<BrowserWindow>>]
    pub struct WindowController;

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for WindowController {}

    // SAFETY: The methods of this and the other protocols have the right signatures.
    unsafe impl NSWindowDelegate for WindowController {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _: &NSNotification) {
            self.later(|app, window| {
                window.sidebar.finish_editing(app, window, false);
                app.window_closed(window);
            });
        }

        #[unsafe(method(windowDidResignKey:))]
        fn did_resign_key(&self, _: &NSNotification) {
            // Whoever goes to another window may want to try it out there.
            self.later(|app, _| crate::settings::save_list(app));
        }

        #[unsafe(method(windowDidEndLiveResize:))]
        fn did_end_live_resize(&self, _: &NSNotification) {
            self.later(|app, _| app.save_windows());
        }

        #[unsafe(method(windowWillEnterFullScreen:))]
        fn will_enter_full_screen(&self, _: &NSNotification) {
            if let Some(window) = self.window() {
                window.will_enter_full_screen();
            }
        }

        #[unsafe(method(windowDidEnterFullScreen:))]
        fn did_enter_full_screen(&self, _: &NSNotification) {
            self.full_screen_ended(true);
        }

        #[unsafe(method(windowDidFailToEnterFullScreen:))]
        fn did_fail_to_enter_full_screen(&self, _: &NSWindow) {
            self.full_screen_ended(false);
        }

        #[unsafe(method(windowWillExitFullScreen:))]
        fn will_exit_full_screen(&self, _: &NSNotification) {
            if let Some(window) = self.window() {
                window.will_exit_full_screen();
            }
        }

        #[unsafe(method(windowDidExitFullScreen:))]
        fn did_exit_full_screen(&self, _: &NSNotification) {
            self.full_screen_ended(false);
        }

        #[unsafe(method(windowDidFailToExitFullScreen:))]
        fn did_fail_to_exit_full_screen(&self, _: &NSWindow) {
            self.full_screen_ended(true);
        }

        // The window itself grows into the screen and back, unless there is to be less motion,
        // when macOS fades instead.
        #[unsafe(method_id(customWindowsToEnterFullScreenForWindow:))]
        fn windows_to_enter(&self, window: &NSWindow) -> Option<Retained<NSArray<NSWindow>>> {
            (!ui::reduces_motion()).then(|| NSArray::from_slice(&[window]))
        }

        #[unsafe(method_id(customWindowsToExitFullScreenForWindow:))]
        fn windows_to_exit(&self, window: &NSWindow) -> Option<Retained<NSArray<NSWindow>>> {
            (!ui::reduces_motion()).then(|| NSArray::from_slice(&[window]))
        }

        #[unsafe(method(window:startCustomAnimationToEnterFullScreenWithDuration:))]
        fn animate_enter(&self, _: &NSWindow, duration: f64) {
            if let Some(window) = self.window() {
                window.animate_full_screen(true, duration);
            }
        }

        #[unsafe(method(window:startCustomAnimationToExitFullScreenWithDuration:))]
        fn animate_exit(&self, _: &NSWindow, duration: f64) {
            if let Some(window) = self.window() {
                window.animate_full_screen(false, duration);
            }
        }

        #[unsafe(method(windowDidMove:))]
        fn did_move(&self, _: &NSNotification) {
            self.later(|app, _| app.save_windows());
        }
    }

    unsafe impl NSSplitViewDelegate for WindowController {
        #[unsafe(method(splitView:constrainMinCoordinate:ofSubviewAt:))]
        fn min_position(&self, _: &NSSplitView, _: f64, _: isize) -> f64 {
            match self.window().is_some_and(|window| window.is_sidebar_collapsed()) {
                // A collapsed sidebar keeps its width.
                true => crate::window::RAIL_WIDTH,
                false => MIN_SIDEBAR_WIDTH,
            }
        }

        #[unsafe(method(splitView:constrainMaxCoordinate:ofSubviewAt:))]
        fn max_position(&self, split: &NSSplitView, _: f64, _: isize) -> f64 {
            match self.window().is_some_and(|window| window.is_sidebar_collapsed()) {
                true => crate::window::RAIL_WIDTH,
                false => (split.frame().size.width * 0.6).min(600.0),
            }
        }

        #[unsafe(method(splitView:shouldAdjustSizeOfSubview:))]
        fn should_adjust(&self, split: &NSSplitView, view: &NSView) -> bool {
            // Only the page grows and shrinks with the window.
            let panes = split.subviews();
            panes.len() < 2 ||
                panes
                    .firstObject()
                    .is_none_or(|first| !std::ptr::eq(&*first, view))
        }

        #[unsafe(method(splitView:resizeSubviewsWithOldSize:))]
        fn resize_subviews(&self, split: &NSSplitView, _: NSSize) {
            // While the sidebar slides, the panes are where the slide puts them.
            match self.window().filter(|window| window.is_sidebar_sliding()) {
                Some(window) => window.fill_split(),
                None => split.adjustSubviews(),
            }
        }

        #[unsafe(method(splitViewDidResizeSubviews:))]
        fn did_resize(&self, _: &NSNotification) {
            if let Some(window) = self.window() {
                window.sidebar_resized();
            }
        }
    }

    unsafe impl NSTableViewDataSource for WindowController {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn number_of_rows(&self, _: &NSTableView) -> isize {
            self.window()
                .map_or(0, |window| window.rows.borrow().len() as isize)
        }

        #[unsafe(method_id(tableView:pasteboardWriterForRow:))]
        fn pasteboard_writer(
            &self,
            _: &NSTableView,
            row: isize,
        ) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
            self.pasteboard_writer_(row)
        }

        #[unsafe(method(tableView:validateDrop:proposedRow:proposedDropOperation:))]
        fn validate_drop(
            &self,
            _: &NSTableView,
            info: &ProtocolObject<dyn NSDraggingInfo>,
            row: isize,
            operation: NSTableViewDropOperation,
        ) -> NSDragOperation {
            let found = App::get().zip(self.window());
            let Some((_, window)) = found else {
                return NSDragOperation::None;
            };
            let ids = dragged_rows(info);
            if ids.is_empty() {
                return NSDragOperation::Copy;
            }
            let library = window.library.borrow();
            let tree = library.tree();
            let place = self.drop_place(&window, tree, info, row, operation);
            if copies_into_bookmarks(tree, &ids, place) {
                return NSDragOperation::Copy;
            }
            match ids.iter().all(|id| tree.can_move(*id, place)) {
                true => NSDragOperation::Move,
                false => NSDragOperation::None,
            }
        }

        #[unsafe(method(tableView:acceptDrop:row:dropOperation:))]
        fn accept_drop(
            &self,
            _: &NSTableView,
            info: &ProtocolObject<dyn NSDraggingInfo>,
            row: isize,
            operation: NSTableViewDropOperation,
        ) -> bool {
            self.accept_drop_(info, row, operation)
        }
    }

    unsafe impl NSTableViewDelegate for WindowController {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view_for_row(
            &self,
            table: &NSTableView,
            _: Option<&NSTableColumn>,
            row: isize,
        ) -> Option<Retained<NSView>> {
            self.view_for_row_(table, row)
        }

        #[unsafe(method_id(tableView:rowViewForRow:))]
        fn row_view(&self, _: &NSTableView, _: isize) -> Option<Retained<NSTableRowView>> {
            Some(Retained::into_super(RowBackground::new(self.mtm())))
        }

        #[unsafe(method(tableView:heightOfRow:))]
        fn height_of_row(&self, _: &NSTableView, row: isize) -> f64 {
            let is_spaced = App::get().zip(self.window()).is_some_and(|(app, window)| {
                usize::try_from(row).is_ok_and(|row| window.is_row_spaced(&app, row))
            });
            match is_spaced {
                true => SPACED_ROW_HEIGHT,
                false => ROW_HEIGHT,
            }
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection_did_change(&self, _: &NSNotification) {
            let Some(window) = self.window() else {
                return;
            };
            if window.sidebar.is_updating.get() {
                return;
            }
            let selected = window.sidebar.selected_rows();
            let ids: Vec<_> = {
                let rows = window.rows.borrow();
                selected
                    .iter()
                    .filter_map(|row| Some(rows.get(*row)?.id))
                    .collect()
            };
            // Asking which buttons are down misses taps on a trackpad, which arrive after the
            // finger has left.
            let is_mouse = objc2_app_kit::NSApplication::sharedApplication(self.mtm())
                .currentEvent()
                .is_some_and(|event| {
                    use objc2_app_kit::NSEventType;
                    matches!(event.r#type(), NSEventType::LeftMouseDown | NSEventType::LeftMouseUp)
                });
            self.later(move |app, window| match ids[..] {
                [id] => {
                    window.select(app, id);
                    if is_mouse {
                        window.focus_content();
                    }
                },
                // Clicking next to the rows does not close the page.
                [] => window.sidebar.show_selection(app, window),
                _ => {},
            });
        }
    }

    unsafe impl NSControlTextEditingDelegate for WindowController {
        #[unsafe(method(controlTextDidChange:))]
        fn text_did_change(&self, notification: &NSNotification) {
            let field = text_field(notification);
            self.later(move |app, window| {
                let Some(field) = field else {
                    return;
                };
                if window.sidebar.is_editor(&field) {
                    window.sidebar.editor_changed(app, window);
                } else if window.is_address_bar(&field) {
                    window.address_bar_changed();
                }
            });
        }

        #[unsafe(method(controlTextDidEndEditing:))]
        fn text_did_end_editing(&self, notification: &NSNotification) {
            let field = text_field(notification);
            self.later(move |app, window| {
                let Some(field) = field else {
                    return;
                };
                if window.sidebar.is_editor(&field) {
                    window.sidebar.editor_left(app, window);
                } else if window.is_address_bar(&field) {
                    window.close_address_bar(app, false);
                } else if window.is_note_title(&field) {
                    window.note_title_changed(app);
                }
            });
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, control: &NSControl, _: &NSTextView, command: Sel) -> bool {
            self.do_command_(control, command)
        }
    }

    impl WindowController {
        #[unsafe(method(pasteAndMatchStyle:))]
        fn paste_and_match_style(&self, _: Option<&AnyObject>) {
            if let Some(window) = self.window() {
                crate::ui::paste_and_match_style(&window.ns);
            }
        }

        #[unsafe(method(formatBold:))]
        fn format_bold(&self, _: Option<&AnyObject>) {
            self.format(crate::note_text::Format::Bold);
        }

        #[unsafe(method(formatItalic:))]
        fn format_italic(&self, _: Option<&AnyObject>) {
            self.format(crate::note_text::Format::Italic);
        }

        #[unsafe(method(formatStrikethrough:))]
        fn format_strike(&self, _: Option<&AnyObject>) {
            self.format(crate::note_text::Format::Strike);
        }

        #[unsafe(method(formatBulletedList:))]
        fn format_bullet(&self, _: Option<&AnyObject>) {
            self.format(crate::note_text::Format::Bullet);
        }

        #[unsafe(method(formatChecklist:))]
        fn format_todo(&self, _: Option<&AnyObject>) {
            self.format(crate::note_text::Format::Todo);
        }
    }

    unsafe impl NSTextFieldDelegate for WindowController {}

    unsafe impl NSTextDelegate for WindowController {
        #[unsafe(method(textDidChange:))]
        fn note_did_change(&self, _: &NSNotification) {
            if let Some(window) = self.window() {
                window.note_typed();
            }
        }
    }

    // The note's text view: formatting as it is typed, lists, and to-dos' boxes.
    unsafe impl NSTextViewDelegate for WindowController {
        #[unsafe(method(textView:shouldChangeTextInRange:replacementString:))]
        fn note_should_change(
            &self,
            text_view: &NSTextView,
            range: NSRange,
            replacement: Option<&NSString>,
        ) -> bool {
            let replacement = replacement.map(|text| text.to_string());
            crate::note_text::should_change(text_view, range, replacement.as_deref())
        }

        #[unsafe(method(textView:doCommandBySelector:))]
        fn note_command(&self, text_view: &NSTextView, command: Sel) -> bool {
            crate::note_text::do_command(text_view, &command.name().to_string_lossy())
        }

        #[unsafe(method(textViewDidChangeSelection:))]
        fn note_selection_changed(&self, _: &NSNotification) {
            if let Some(window) = self.window() {
                window.note_selection_changed();
            }
        }

        #[unsafe(method(textView:clickedOnLink:atIndex:))]
        fn note_link(&self, text_view: &NSTextView, link: &AnyObject, index: usize) -> bool {
            let is_todo = link
                .downcast_ref::<NSString>()
                .is_some_and(|link| link.to_string() == crate::note_text::TODO_LINK);
            if is_todo {
                crate::note_text::toggle_todo(text_view, index);
            }
            is_todo
        }
    }

    unsafe impl NSFilePromiseProviderDelegate for WindowController {
        #[unsafe(method_id(filePromiseProvider:fileNameForType:))]
        fn file_name(&self, provider: &NSFilePromiseProvider, _: &NSString) -> Retained<NSString> {
            let name = provider
                .downcast_ref::<RowDrag>()
                .map_or("Tees", |drag| &drag.ivars().file_name);
            let name: String = name
                .chars()
                .map(|character| match character {
                    '/' | ':' => '-',
                    _ => character,
                })
                .take(80)
                .collect();
            ui::string(&format!("{}.md", name.trim().trim_start_matches('.')))
        }

        #[unsafe(method(filePromiseProvider:writePromiseToURL:completionHandler:))]
        fn write_file(
            &self,
            provider: &NSFilePromiseProvider,
            url: &NSURL,
            done: &block2::DynBlock<dyn Fn(*mut NSError)>,
        ) {
            let markdown = provider
                .downcast_ref::<RowDrag>()
                .and_then(|drag| drag.ivars().markdown.as_deref())
                .unwrap_or_default();
            let path = url.path().map(|path| path.to_string()).unwrap_or_default();
            let error = std::fs::write(path, markdown).err().map(|error| {
                log::error!("Could not export: {error}");
                NSError::new(error.raw_os_error().unwrap_or(1) as isize, ns_string!("NSPOSIXErrorDomain"))
            });
            let error = error.map_or(std::ptr::null_mut(), Retained::autorelease_ptr);
            done.call((error,));
        }
    }

    impl WindowController {
        /// Clicking a bookmark opens it in a new Tee; moving over it with the keys does not.
        #[unsafe(method(clicked:))]
        fn clicked(&self, table: &NSTableView) {
            if let Ok(row) = usize::try_from(table.clickedRow()) {
                self.later(move |app, window| window.row_clicked(app, row));
            }
        }

        #[unsafe(method(doubleClicked:))]
        fn double_clicked(&self, table: &NSTableView) {
            let row = usize::try_from(table.clickedRow()).ok();
            self.later(move |app, window| {
                let id = row.and_then(|row| Some(window.rows.borrow().get(row)?.id));
                if let Some(id) = id {
                    window.double_click(app, id);
                }
            });
        }
    }
);

impl WindowController {
    /// Change the look of the note's text, when the note has the keyboard.
    fn format(&self, format: crate::note_text::Format) {
        self.later(move |app, window| {
            let _ = app;
            window.format_note(format);
        });
    }
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(RefCell::default());
        // SAFETY: This is the right signature for `init`.
        unsafe { msg_send![super(this), init] }
    }

    pub fn attach(&self, window: &Rc<BrowserWindow>) {
        *self.ivars().borrow_mut() = Rc::downgrade(window);
    }

    fn window(&self) -> Option<Rc<BrowserWindow>> {
        self.ivars().borrow().upgrade()
    }

    fn full_screen_ended(&self, is_full: bool) {
        if let Some(window) = self.window() {
            window.full_screen_ended(is_full);
        }
        self.later(|app, _| app.save_windows());
    }

    fn later(&self, action: impl FnOnce(&App, &Rc<BrowserWindow>) + 'static) {
        let window = self.ivars().borrow().clone();
        defer(move |app| {
            if let Some(window) = window.upgrade() {
                action(app, &window);
            }
        });
    }

    fn drop_place(
        &self,
        window: &BrowserWindow,
        tree: &linktree::LinkTree,
        info: &ProtocolObject<dyn NSDraggingInfo>,
        row: isize,
        operation: NSTableViewDropOperation,
    ) -> Place {
        let point = window
            .sidebar
            .table
            .convertPoint_fromView(info.draggingLocation(), None);
        let rows = window.rows.borrow();
        let row = usize::try_from(row).unwrap_or(rows.len());
        window
            .sidebar
            .drop_place(tree, &rows, row, operation, point.x)
    }
}

fn text_field(notification: &NSNotification) -> Option<Retained<NSTextField>> {
    let object: Retained<AnyObject> = notification.object()?;
    object.downcast().ok()
}

/// The rows that are being dragged, if they come from this app.
fn dragged_rows(info: &ProtocolObject<dyn NSDraggingInfo>) -> Vec<NodeId> {
    let kind = ui::string(ROW_TYPE);
    info.draggingPasteboard()
        .pasteboardItems()
        .into_iter()
        .flatten()
        .filter_map(|item| item.stringForType(&kind)?.to_string().parse().ok())
        .map(NodeId)
        .collect()
}

/// The parts of the methods above that return early, which the macro does not allow.
impl WindowController {
    fn pasteboard_writer_(
        &self,
        row: isize,
    ) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
        let (app, window) = (App::get()?, self.window()?);
        if window.sidebar.is_editing() {
            return None;
        }
        let content = window
            .sidebar
            .drag(&app, &window, usize::try_from(row).ok()?)?;
        let drag = RowDrag::new(content);
        let kind = UTType::typeWithFilenameExtension(ns_string!("md"))
            .map_or_else(|| ui::string("public.plain-text"), |kind| kind.identifier());
        drag.setFileType(&kind);
        drag.setDelegate(Some(ProtocolObject::from_ref(self)));
        Some(ProtocolObject::from_retained(drag))
    }

    fn accept_drop_(
        &self,
        info: &ProtocolObject<dyn NSDraggingInfo>,
        row: isize,
        operation: NSTableViewDropOperation,
    ) -> bool {
        let found = App::get().zip(self.window());
        let Some((_, window)) = found else {
            return false;
        };
        let place = self.drop_place(
            &window,
            window.library.borrow().tree(),
            info,
            row,
            operation,
        );
        let ids = dragged_rows(info);
        if !ids.is_empty() {
            self.later(move |app, window| window.drop_rows(app, &ids, place));
            return true;
        }
        // Text and links from elsewhere become rows as well.
        let text = info
            .draggingPasteboard()
            // SAFETY: The constant is always there.
            .stringForType(unsafe { NSPasteboardTypeString })
            .map(|text| text.to_string())
            .unwrap_or_default();
        let entries = markdown::parse(&text);
        if entries.is_empty() {
            return false;
        }
        self.later(move |app, window| {
            let has_project = entries
                .iter()
                .any(|entry| entry.node.kind == NodeKind::Project);
            let place = match has_project {
                true => Place {
                    parent: None,
                    index: 0,
                },
                false => place,
            };
            let added = window.edit(app, |library| library.add_all(entries, place));
            if let Some(id) = added.ok().and_then(|ids| ids.first().copied()) {
                window.select(app, id);
            }
        });
        true
    }

    fn view_for_row_(&self, table: &NSTableView, row: isize) -> Option<Retained<NSView>> {
        let (app, window) = (App::get()?, self.window()?);
        let row = *window.rows.borrow().get(usize::try_from(row).ok()?)?;
        // SAFETY: The owner is not used, as there is no file to load the view from.
        let reused = unsafe { table.makeViewWithIdentifier_owner(ns_string!("row"), None) }
            .and_then(|view| view.downcast::<RowCell>().ok());
        let cell = reused.unwrap_or_else(|| RowCell::new(self.mtm()));
        window.sidebar.configure(&app, &window, &cell, &row);
        Some(Retained::into_super(cell))
    }

    fn do_command_(&self, control: &NSControl, command: Sel) -> bool {
        let is_confirmed = command == sel!(insertNewline:);
        let is_cancelled = command == sel!(cancelOperation:);
        let field = control
            .downcast_ref::<NSTextField>()
            .map(objc2::Message::retain);
        let (Some(field), Some(window)) = (field, self.window()) else {
            return false;
        };
        let is_up = command == sel!(moveUp:);
        let is_bar = window.is_address_bar(&field);
        let is_address = is_bar || window.sidebar.is_editor(&field);
        if (is_up || command == sel!(moveDown:)) && is_address {
            return crate::suggestions::move_selection(!is_up);
        }
        if is_confirmed &&
            is_address &&
            let Some(address) = crate::suggestions::chosen()
        {
            self.later(move |app, window| window.open_suggestion(app, &address));
            return true;
        }
        if !is_confirmed && !is_cancelled {
            return false;
        }
        if is_bar {
            self.later(move |app, window| window.close_address_bar(app, is_confirmed));
            return true;
        }
        if window.sidebar.is_editor(&field) {
            self.later(move |app, window| {
                window.sidebar.finish_editing(app, window, is_confirmed);
            });
            return true;
        }
        if window.is_note_title(&field) && is_confirmed {
            self.later(|app, window| {
                window.note_title_changed(app);
                window.focus_note_text();
            });
            return true;
        }
        false
    }
}

/// Whether rows dragged to a place are copied into the bookmarks, rather than moved.
pub fn copies_into_bookmarks(tree: &linktree::LinkTree, ids: &[NodeId], place: Place) -> bool {
    !ids.is_empty() &&
        tree.is_in_bookmarks(place.parent) &&
        ids.iter().any(|id| {
            tree.get(*id)
                .is_some_and(|node| !tree.is_in_bookmarks(node.parent))
        })
}
