/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! A window: the sidebar with the link tree, next to the selected page or note.

mod commands;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use http::{HeaderMap, HeaderValue, header};
use linktree::{
    Command, LinkDecision, Node, NodeId, NodeKind, Outline, Place, Row, SearchEngine, WindowState,
    decide_link, parse_address,
};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAutoresizingMaskOptions, NSBackingStoreType, NSButton,
    NSColor, NSSplitView, NSSplitViewDividerStyle, NSTextField, NSTextView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindow, NSWindowButton, NSWindowOrderingMode, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{NSRange, NSSize, ns_string};
use servo::{
    DeviceIntPoint, DeviceIntRect, DeviceIntSize, RenderingContext, ScreenGeometry, UrlRequest,
    WebView, WebViewBuilder, WebViewId, WindowRenderingContext,
};
use url::Url;

use crate::app::App;
use crate::controller::WindowController;
use crate::delegate::end_of;
use crate::page::{Page, Playback};
use crate::page_view::PageView;
use crate::panels::Panel;
use crate::run_loop::defer;
use crate::sidebar::{EditKind, Sidebar};
use crate::ui::{self, LayoutView, rect};

const DEFAULT_SIDEBAR_WIDTH: f64 = 280.0;
/// How long the sidebar takes to slide in or out, in seconds.
const SIDEBAR_SLIDE: f64 = 0.22;
pub const MIN_SIDEBAR_WIDTH: f64 = 200.0;
/// The height of the strip with the window buttons that replaces a hidden sidebar.
const STRIP_HEIGHT: f64 = 30.0;

pub struct BrowserWindow {
    pub ns: Retained<NSWindow>,
    pub controller: Retained<WindowController>,
    pub split: Retained<NSSplitView>,
    /// The Tees this window shows: those of the app, or for a private window, its own.
    pub library: Rc<RefCell<linktree::Library>>,
    /// Whether the window keeps nothing: its Tees are not saved, its pages are private and
    /// nothing goes in the history.
    pub is_private: bool,
    /// What the sidebar is in, which makes it translucent.
    sidebar_pane: Retained<NSVisualEffectView>,
    pub sidebar: Sidebar,
    pub page_view: Retained<PageView>,
    content: Retained<LayoutView>,
    strip: Retained<LayoutView>,
    note: NoteView,
    crash_view: Retained<LayoutView>,
    context: OnceCell<Rc<WindowRenderingContext>>,

    pub outline: RefCell<Outline>,
    pub rows: RefCell<Vec<Row>>,
    pub selected: Cell<Option<NodeId>>,
    pages: RefCell<HashMap<NodeId, Rc<Page>>>,
    /// The rows that Back left, which Forward returns to.
    forward: RefCell<Vec<NodeId>>,
    pub needs_paint: Cell<bool>,
    pub panel: RefCell<Option<Panel>>,
    /// Whether the page covers the whole window, including the sidebar.
    page_fullscreen: Cell<bool>,
    /// How often the note was changed since it was saved.
    note_edits: Cell<u64>,
    /// The note whose text is in the editor.
    shown_note: Cell<Option<NodeId>>,
    sidebar_width: Cell<f64>,
    /// Whether the sidebar has been given its width. Until then, the split view divides the
    /// window as it likes, and that is not the width to remember.
    sidebar_placed: Cell<bool>,
    /// Whether the sidebar is sliding in or out.
    sidebar_sliding: Cell<bool>,
    /// The pane next to the sidebar, with the page.
    page_pane: Retained<NSVisualEffectView>,
    sidebar_hidden: Cell<bool>,
    /// Where the list was scrolled to when the app quit.
    initial_scroll: Cell<Option<f64>>,
}

/// The editor of a note.
struct NoteView {
    text: Retained<NSTextView>,
    title: Retained<NSTextField>,
    view: Retained<LayoutView>,
}

impl BrowserWindow {
    pub fn new(
        app: &App,
        state: WindowState,
        library: Rc<RefCell<linktree::Library>>,
        is_private: bool,
    ) -> Rc<Self> {
        let mtm = app.mtm;
        let style = NSWindowStyleMask::Titled |
            NSWindowStyleMask::Closable |
            NSWindowStyleMask::Miniaturizable |
            NSWindowStyleMask::Resizable |
            NSWindowStyleMask::FullSizeContentView;
        // SAFETY: The window is not released when it closes, see below.
        let ns = unsafe {
            let ns = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(0.0, 0.0, 1200.0, 800.0),
                style,
                NSBackingStoreType::Buffered,
                false,
            );
            ns.setReleasedWhenClosed(false);
            ns
        };
        ns.setMinSize(NSSize::new(500.0, 300.0));
        ns.setTabbingMode(objc2_app_kit::NSWindowTabbingMode::Disallowed);

        let split = NSSplitView::new(mtm);
        split.setVertical(true);
        split.setDividerStyle(NSSplitViewDividerStyle::Thin);

        let effect = NSVisualEffectView::new(mtm);
        effect.setMaterial(NSVisualEffectMaterial::Sidebar);
        effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        effect.setState(NSVisualEffectState::FollowsWindowActiveState);
        let sidebar = Sidebar::new(mtm);
        fill(&effect, &sidebar.view);

        let backdrop = NSVisualEffectView::new(mtm);
        backdrop.setMaterial(NSVisualEffectMaterial::UnderWindowBackground);
        backdrop.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        let content = LayoutView::new(mtm);
        fill(&backdrop, &content);
        let page_view = PageView::new(mtm);
        let strip = LayoutView::new(mtm);
        let note = NoteView::new(mtm);
        let crash_view = crash_view(mtm);
        content.addSubview(&page_view);
        content.addSubview(&note.view);
        content.addSubview(&crash_view);
        content.addSubview(&strip);

        split.addSubview(&effect);
        split.addSubview(&backdrop);
        ns.setContentView(Some(&split));

        let controller = WindowController::new(mtm);
        let width = match state.sidebar_width {
            width if width >= MIN_SIDEBAR_WIDTH => width,
            _ => DEFAULT_SIDEBAR_WIDTH,
        };
        let mut outline = Outline::new(state.collapsed);
        outline.focus = state.selected.filter(|_| state.focused);
        let window = Rc::new(Self {
            ns,
            library,
            is_private,
            controller,
            split,
            sidebar_pane: effect,
            sidebar,
            page_view,
            content,
            strip,
            note,
            crash_view,
            context: OnceCell::new(),
            outline: RefCell::new(outline),
            rows: RefCell::default(),
            selected: Cell::new(state.selected),
            pages: RefCell::default(),
            forward: RefCell::default(),
            needs_paint: Cell::default(),
            panel: RefCell::default(),
            page_fullscreen: Cell::default(),
            note_edits: Cell::default(),
            shown_note: Cell::default(),
            sidebar_width: Cell::new(width),
            sidebar_placed: Cell::default(),
            sidebar_sliding: Cell::default(),
            page_pane: backdrop.clone(),
            sidebar_hidden: Cell::new(state.sidebar_hidden),
            initial_scroll: Cell::new(Some(state.scroll)),
        });
        if is_private {
            // Private windows look dark, as in other browsers.
            // SAFETY: The name is a constant of AppKit.
            let dark = objc2_app_kit::NSAppearance::appearanceNamed(unsafe {
                objc2_app_kit::NSAppearanceNameDarkAqua
            });
            objc2_app_kit::NSAppearanceCustomization::setAppearance(&*window.ns, dark.as_deref());
            window.ns.setTitle(ns_string!("Private"));
            window.sidebar.private_label.setHidden(false);
        }
        window.controller.attach(&window);
        window.sidebar.attach(&window);
        window.connect_views(mtm);
        window.apply_settings(app);
        match state.frame {
            Some([x, y, width, height]) => {
                let frame = rect(x, y, width, height);
                // This moves the window back onto the screen if that one is gone.
                let frame = window
                    .ns
                    .constrainFrameRect_toScreen(frame, window.ns.screen().as_deref());
                window.ns.setFrame_display(frame, false);
            },
            None => window.place_new_window(app),
        }
        window
    }

    fn place_new_window(&self, app: &App) {
        match app.windows().last() {
            Some(other) => {
                let mut frame = other.ns.frame();
                frame.origin.x += 24.0;
                frame.origin.y -= 24.0;
                self.ns.setFrame_display(frame, false);
            },
            None => self.ns.center(),
        }
    }

    fn connect_views(self: &Rc<Self>, mtm: MainThreadMarker) {
        let delegate = ProtocolObject::from_ref(&*self.controller);
        self.ns.setDelegate(Some(delegate));
        self.split
            .setDelegate(Some(ProtocolObject::from_ref(&*self.controller)));
        // SAFETY: The controller lives as long as the views.
        unsafe {
            self.note
                .title
                .setDelegate(Some(ProtocolObject::from_ref(&*self.controller)));
        }
        self.note
            .text
            .setDelegate(Some(ProtocolObject::from_ref(&*self.controller)));

        let show_sidebar = ui::icon_button("sidebar.left", "Show Sidebar", mtm, |_| {
            defer(|app| crate::menu::perform_command(app, Command::ToggleSidebar));
        });
        self.strip.addSubview(&show_sidebar);
        self.strip.set_layout(move |_| {
            show_sidebar.setFrame(rect(78.0, 3.0, 28.0, 24.0));
        });

        let window = Rc::downgrade(self);
        self.content.set_layout(move |content| {
            if let Some(window) = window.upgrade() {
                window.place_content(content.frame().size);
            }
        });
    }

    fn place_content(&self, size: NSSize) {
        let needs_strip = self.sidebar_hidden.get() && !self.page_fullscreen.get();
        let top = match needs_strip {
            true => STRIP_HEIGHT,
            false => 0.0,
        };
        self.strip.setHidden(!needs_strip);
        self.strip
            .setFrame(rect(0.0, 0.0, size.width, STRIP_HEIGHT));
        let below = rect(0.0, top, size.width, size.height - top);
        for view in [
            &*self.page_view as &objc2_app_kit::NSView,
            &self.note.view,
            &self.crash_view,
        ] {
            view.setFrame(below);
        }
    }

    /// Fill the window, once it is on the screen.
    pub fn start(self: &Rc<Self>, app: &App) {
        self.show_sidebar(!self.sidebar_hidden.get());
        self.refresh(app);
        if let Some(scroll) = self.initial_scroll.take() {
            self.sidebar.set_scroll(scroll);
        }
        let selected = self.selected.get();
        let window = self.clone();
        // Servo takes a moment to start, so let the sidebar appear before that.
        defer(move |app| match selected {
            Some(id) if window.library.borrow().tree().get(id).is_some() => window.select(app, id),
            _ => {
                window.show_content(app);
                if window.library.borrow().tree().is_empty() {
                    // There is nothing to see yet, so offer to go somewhere.
                    window.perform(app, Command::NewTee);
                }
            },
        });
    }

    pub fn apply_settings(&self, app: &App) {
        let show_title = app.library.borrow().settings().show_title_bar;
        let mut style = self.ns.styleMask();
        style.set(NSWindowStyleMask::FullSizeContentView, !show_title);
        self.ns.setStyleMask(style);
        self.ns.setTitlebarAppearsTransparent(!show_title);
        self.ns.setTitleVisibility(match show_title {
            true => NSWindowTitleVisibility::Visible,
            false => NSWindowTitleVisibility::Hidden,
        });
        self.sidebar.set_has_title_bar(show_title);
        self.sidebar.update_shortcuts(app);
    }

    pub fn state(&self, _app: &App) -> WindowState {
        let frame = self.ns.frame();
        let outline = self.outline.borrow();
        WindowState {
            selected: self.selected.get(),
            collapsed: outline.collapsed(self.library.borrow().tree()),
            focused: outline.focus.is_some(),
            scroll: self.sidebar.scroll(),
            sidebar_width: self.sidebar_width.get(),
            sidebar_hidden: self.sidebar_hidden.get(),
            frame: Some([
                frame.origin.x,
                frame.origin.y,
                frame.size.width,
                frame.size.height,
            ]),
        }
    }

    pub fn screen_geometry(&self) -> Option<ScreenGeometry> {
        let screen = self.ns.screen()?;
        let scale = self.ns.backingScaleFactor();
        let all = screen.frame();
        let to_size = |size: NSSize| {
            DeviceIntSize::new((size.width * scale) as i32, (size.height * scale) as i32)
        };
        let frame = self.ns.frame();
        // The web counts from the top, unlike AppKit.
        let top = all.origin.y + all.size.height - frame.origin.y - frame.size.height;
        let origin = DeviceIntPoint::new(
            ((frame.origin.x - all.origin.x) * scale) as i32,
            (top * scale) as i32,
        );
        Some(ScreenGeometry {
            size: to_size(all.size),
            available_size: to_size(screen.visibleFrame().size),
            window_rect: DeviceIntRect::from_origin_and_size(origin, to_size(frame.size)),
        })
    }

    // Rows

    /// Bring everything up to date with the library.
    pub fn refresh(self: &Rc<Self>, app: &App) {
        let (rows, missing) = {
            let library = self.library.borrow();
            let tree = library.tree();
            let missing: Vec<_> = self
                .pages
                .borrow()
                .keys()
                .copied()
                .filter(|id| tree.get(*id).is_none())
                .collect();
            (self.outline.borrow().rows(tree), missing)
        };
        let selection_is_gone = self
            .selected
            .get()
            .is_some_and(|id| self.library.borrow().tree().get(id).is_none());
        let successor = selection_is_gone
            .then(|| self.closest_remaining(&rows))
            .flatten();
        self.sidebar.update(app, self, rows);

        if selection_is_gone {
            self.selected.set(successor);
            self.sidebar.show_selection(app, self);
            self.show_content(app);
        }
        // Pages can only close after the view stopped showing them.
        for id in missing {
            self.pages.borrow_mut().remove(&id);
        }
        self.update_title(app);
        self.update_note(app);
    }

    /// Whether there is some space above a row, see [`crate::cell::SPACED_ROW_HEIGHT`].
    pub fn is_row_spaced(&self, _app: &App, index: usize) -> bool {
        let library = self.library.borrow();
        let tree = library.tree();
        let is_project = |id: NodeId| {
            tree.get(id)
                .is_some_and(|node| node.kind == NodeKind::Project)
        };
        let rows = self.rows.borrow();
        let Some(row) = rows.get(index) else {
            return false;
        };
        let above = index.checked_sub(1).and_then(|index| rows.get(index));
        is_project(row.id) ||
            (row.depth == 0 && above.is_some_and(|above| is_project(tree.root_of(above.id))))
    }

    /// The row that takes the place of the selected one when that was deleted.
    fn closest_remaining(&self, new_rows: &[Row]) -> Option<NodeId> {
        let old_rows = self.rows.borrow();
        let remains = |row: &&Row| new_rows.iter().any(|new| new.id == row.id);
        let index = old_rows
            .iter()
            .position(|row| Some(row.id) == self.selected.get())?;
        old_rows[index..]
            .iter()
            .find(remains)
            .or_else(|| old_rows[..index].iter().rev().find(remains))
            .map(|row| row.id)
    }

    fn update_title(&self, app: &App) {
        let library = self.library.borrow();
        let node = self.selected.get().and_then(|id| library.tree().get(id));
        let title = node.map_or("T-Shirt", |node| node.label());
        self.ns.setTitle(&ui::string(title));
        let (can_go_back, can_go_forward) = self.can_traverse(app);
        self.sidebar.back.setEnabled(can_go_back);
        self.sidebar.forward.setEnabled(can_go_forward);
    }

    /// Mute the page of a row, or let it be heard again.
    pub fn toggle_mute(self: &Rc<Self>, app: &App, id: NodeId) {
        let Some(page) = self.page(id) else {
            return;
        };
        let muted = !page.muted.get();
        page.muted.set(muted);
        page.webview.set_audio_muted(muted);
        self.sidebar.update_row(app, self, id);
    }

    /// Rows were dragged to a place. Tees dragged into the bookmarks stay where they are, and the
    /// bookmarks get a copy; anything else moves.
    pub fn drop_rows(self: &Rc<Self>, app: &App, ids: &[NodeId], place: linktree::Place) {
        let copies =
            crate::controller::copies_into_bookmarks(self.library.borrow().tree(), ids, place);
        match copies {
            true => {
                let entries = linktree::markdown::entries(self.library.borrow().tree(), ids);
                let _ = self.edit(app, |library| library.add_all(entries, place));
            },
            false => self.move_rows(app, ids, place),
        }
    }

    /// Show what the ad blocker does on the page that is showing.
    pub fn update_shield(&self, app: &App) {
        let page = self.current_page();
        let host = page
            .as_ref()
            .and_then(|page| crate::ad_blocker::host_of(&page.webview));
        let shield = &self.sidebar.shield;
        let Some(host) = host else {
            shield.setHidden(true);
            return;
        };
        shield.setHidden(false);
        let is_on = crate::ad_blocker::is_on_for(app, &host);
        let blocked = page.map_or(0, |page| page.blocked.get());
        let (symbol, title, help) = match is_on {
            true => (
                "shield.lefthalf.filled",
                match blocked {
                    0 => String::new(),
                    count => format!(" {count}"),
                },
                format!("Blocked {blocked} ads and trackers. Click to allow them on {host}."),
            ),
            false => (
                "shield.slash",
                String::new(),
                format!("The ad blocker is off on {host}. Click to turn it on."),
            ),
        };
        ui::set_symbol(shield, symbol, &help);
        shield.setTitle(&ui::string(&title));
    }

    /// A row was clicked once: a bookmark opens in a new Tee.
    pub fn row_clicked(self: &Rc<Self>, app: &App, row: usize) {
        let id = self.rows.borrow().get(row).map(|row| row.id);
        if let Some(id) = id &&
            self.is_bookmark(app, id)
        {
            self.open_bookmark(app, id);
        }
    }

    fn is_bookmark(&self, app: &App, id: NodeId) -> bool {
        app.library
            .borrow()
            .tree()
            .get(id)
            .is_some_and(|node| node.kind == NodeKind::Bookmark)
    }

    /// Open a bookmark in a new Tee at the end of the sidebar.
    pub fn open_bookmark(self: &Rc<Self>, app: &App, id: NodeId) {
        if let Ok(page) = self.edit(app, |library| library.open_bookmark(id)) {
            self.select(app, page);
            self.focus_content();
        }
    }

    /// Change the Tees of this window, and show the change.
    pub fn edit<T>(&self, app: &App, change: impl FnOnce(&mut linktree::Library) -> T) -> T {
        match Rc::ptr_eq(&self.library, &app.library) {
            true => app.edit(change),
            false => {
                let result = change(&mut self.library.borrow_mut());
                let this = app
                    .windows()
                    .into_iter()
                    .find(|window| std::ptr::eq(&**window, self));
                if let Some(window) = this {
                    window.refresh(app);
                }
                result
            },
        }
    }

    pub fn selected_id(&self) -> Option<NodeId> {
        self.selected.get()
    }

    /// Start typing the address of a row.
    pub fn edit_address(self: &Rc<Self>, app: &App, id: NodeId) {
        self.sidebar
            .edit(app, self, id, crate::sidebar::EditKind::Address, None);
    }

    /// Show a row and its content.
    pub fn select(self: &Rc<Self>, app: &App, id: NodeId) {
        self.save_note(app);
        {
            let library = self.library.borrow();
            if library.tree().get(id).is_none() {
                return;
            }
            self.outline.borrow_mut().reveal(library.tree(), id);
        }
        if self.selected.replace(Some(id)) != Some(id) {
            self.forward.borrow_mut().clear();
        }
        self.refresh(app);
        self.sidebar.show_selection(app, self);
        self.show_content(app);
        app.save_windows();
    }

    /// The rows that commands apply to.
    pub fn targets(&self) -> Vec<NodeId> {
        let rows = self.rows.borrow();
        let chosen: Vec<_> = self
            .sidebar
            .selected_rows()
            .into_iter()
            .filter_map(|row| Some(rows.get(row)?.id))
            .collect();
        match chosen.len() {
            0 | 1 => self.selected.get().into_iter().collect(),
            _ => chosen,
        }
    }

    // Content

    /// The surface that the pages of this window are drawn on.
    pub fn context(&self, app: &App) -> Rc<WindowRenderingContext> {
        self.context
            .get_or_init(|| {
                // The network and the like have to be there before the first surface.
                app.servo();
                Rc::new(self.page_view.create_context())
            })
            .clone()
    }

    pub fn page_of(&self, webview: WebViewId) -> Option<(NodeId, Rc<Page>)> {
        self.pages
            .borrow()
            .iter()
            .find(|(_, page)| page.webview.id() == webview)
            .map(|(id, page)| (*id, page.clone()))
    }

    pub fn page(&self, id: NodeId) -> Option<Rc<Page>> {
        self.pages.borrow().get(&id).cloned()
    }

    pub fn current_page(&self) -> Option<Rc<Page>> {
        self.page(self.selected.get()?)
    }

    /// Every loaded page that is not showing, and when it was last used.
    pub fn hidden_pages(&self) -> Vec<(NodeId, u64)> {
        self.pages
            .borrow()
            .iter()
            .filter(|(id, page)| {
                Some(**id) != self.selected.get() && page.playback.get() != Playback::Playing
            })
            .map(|(id, page)| (*id, page.last_used.get()))
            .collect()
    }

    pub fn put_to_sleep(self: &Rc<Self>, app: &App, id: NodeId) {
        let page = self.pages.borrow_mut().remove(&id);
        if page.is_some() && self.selected.get() == Some(id) {
            self.page_view.set_webview(None);
            self.page_view.setHidden(true);
        }
        drop(page);
        self.sidebar.update_row(app, self, id);
    }

    pub fn close_pages(&self) {
        self.page_view.set_webview(None);
        self.pages.borrow_mut().clear();
    }

    /// Apply what every page needs, whichever way it was created.
    pub fn finish_webview(&self, app: &App, builder: WebViewBuilder) -> WebView {
        let mut builder = builder
            .hidpi_scale_factor(euclid::Scale::new(self.page_view.device_scale()))
            .delegate(app.delegate.clone());
        if let Some(content) = app.user_content() {
            builder = builder.user_content_manager(content);
        }
        let webview = builder.build();
        webview.notify_theme_change(self.page_view.theme());
        webview.set_focused(false);
        webview
    }

    pub fn add_page(self: &Rc<Self>, app: &App, id: NodeId, webview: WebView) {
        // Pages of a window share a surface, and a new one would cover the others.
        if self.selected.get() != Some(id) {
            webview.hide();
        }
        let page = Rc::new(Page::new(webview));
        page.last_used.set(app.tick_clock());
        self.pages.borrow_mut().insert(id, page);
        self.sidebar.update_row(app, self, id);
        app.limit_awake_pages();
    }

    /// Load the page of a row, unless that has happened already.
    pub fn load(self: &Rc<Self>, app: &App, id: NodeId, referrer: Option<Url>) {
        if self.pages.borrow().contains_key(&id) {
            return;
        }
        let url = match self.library.borrow().tree().get(id) {
            Some(node) if node.kind == NodeKind::Page => Url::parse(&node.url).ok(),
            _ => None,
        };
        let Some(url) = url else {
            return;
        };
        let mut headers = HeaderMap::new();
        if let Some(value) =
            referrer.and_then(|referrer| HeaderValue::from_str(referrer.as_str()).ok())
        {
            headers.insert(header::REFERER, value);
        }
        let context = self.context(app);
        let builder = WebViewBuilder::new(&app.servo(), context)
            .private(self.is_private)
            .url_request(UrlRequest::new(url).headers(headers));
        let webview = self.finish_webview(app, builder);
        self.add_page(app, id, webview);
    }

    /// Show the page or note of the selected row.
    pub fn show_content(self: &Rc<Self>, app: &App) {
        let kind = self.selected.get().and_then(|id| {
            let library = self.library.borrow();
            let node = library.tree().get(id)?;
            Some((id, node.kind))
        });
        if let Some((id, NodeKind::Page)) = kind {
            self.load(app, id, None);
        }
        let page = self.current_page();
        let has_crashed = page
            .as_ref()
            .is_some_and(|page| page.crash.borrow().is_some());

        for (id, other) in self.pages.borrow().iter() {
            match Some(*id) == self.selected.get() {
                true => other.webview.show(),
                false => other.webview.hide(),
            }
        }
        let is_note = matches!(kind, Some((_, NodeKind::Note)));
        self.note.view.setHidden(!is_note);
        self.crash_view.setHidden(!has_crashed);
        match page {
            Some(page) if !has_crashed => {
                page.last_used.set(app.tick_clock());
                self.page_view.setHidden(false);
                self.page_view.set_webview(Some(page.webview.clone()));
                self.needs_paint.set(true);
                crate::run_loop::wake();
            },
            _ => {
                self.page_view.set_webview(None);
                self.page_view.setHidden(true);
            },
        }
        self.update_title(app);
        self.update_note(app);
        app.limit_awake_pages();
        self.update_shield(app);
    }

    /// Let the keyboard act on the page or note rather than on the sidebar.
    pub fn focus_content(&self) {
        if self.sidebar.is_editing() {
            return;
        }
        if !self.page_view.isHidden() {
            self.ns.makeFirstResponder(Some(&self.page_view));
        } else if !self.note.view.isHidden() {
            self.ns.makeFirstResponder(Some(&self.note.text));
        }
    }

    /// Scroll the page as a trackpad would, in the middle of the page.
    #[cfg(feature = "automation")]
    pub fn scroll_page_for_test(&self, delta: f64) {
        let size = self.page_view.device_size();
        let point = servo::DevicePoint::new(size.width as f32 / 2.0, size.height as f32 / 2.0);
        self.page_view
            .send(servo::InputEvent::Wheel(servo::WheelEvent::new(
                servo::WheelDelta {
                    x: 0.0,
                    y: -delta,
                    z: 0.0,
                    mode: servo::WheelMode::DeltaPixel,
                },
                point.into(),
                servo::Modifiers::empty(),
            )));
    }

    pub fn paint_if_needed(&self) {
        if !self.needs_paint.take() {
            return;
        }
        let (Some(page), Some(context)) = (self.current_page(), self.context.get()) else {
            return;
        };
        if self.page_view.isHidden() || context.make_current().is_err() {
            return;
        }
        page.webview.paint();
        context.present();
        #[cfg(feature = "automation")]
        crate::automation::record_paint();
    }

    pub fn reload(self: &Rc<Self>, app: &App, force: bool) {
        let (Some(id), Some(page)) = (self.selected.get(), self.current_page()) else {
            return;
        };
        if page.crash.borrow().is_some() || force {
            drop(page);
            if force {
                app.servo().network_manager().clear_cache();
            }
            // Starting over with a new page also gets rid of anything that Servo remembers.
            self.put_to_sleep(app, id);
            self.show_content(app);
            self.focus_content();
        } else {
            page.webview.reload();
            crate::run_loop::wake();
        }
    }

    pub fn set_page_fullscreen(self: &Rc<Self>, app: &App, is_fullscreen: bool) {
        self.page_fullscreen.set(is_fullscreen);
        self.show_sidebar(!is_fullscreen && !self.sidebar_hidden.get());
        let is_window_fullscreen = self.ns.styleMask().contains(NSWindowStyleMask::FullScreen);
        if is_fullscreen != is_window_fullscreen {
            self.ns.toggleFullScreen(None);
        }
        self.update_title(app);
    }

    /// The window left full screen, which the page has to follow.
    pub fn did_exit_fullscreen(&self) {
        if self.page_fullscreen.get() &&
            let Some(page) = self.current_page()
        {
            page.webview.exit_fullscreen();
        }
    }

    // Notes

    fn update_note(&self, _app: &App) {
        if self.note.view.isHidden() {
            self.shown_note.set(None);
            return;
        }
        let library = self.library.borrow();
        let Some(node) = self.selected.get().and_then(|id| library.tree().get(id)) else {
            return;
        };
        let is_other_note = self.shown_note.replace(Some(node.id)) != Some(node.id);
        // Replacing text moves the cursor, so leave it alone where it is being typed.
        if (is_other_note || self.note_edits.get() == 0) &&
            self.note.text.string().to_string() != node.text
        {
            self.note.text.setString(&ui::string(&node.text));
        }
        if is_other_note || self.note.title.currentEditor().is_none() {
            self.note.title.setStringValue(&ui::string(&node.name));
        }
    }

    /// Show a name that was changed in the sidebar above the note too.
    pub fn show_note_name(&self, app: &App) {
        self.update_note(app);
    }

    /// The user is typing. This waits for a pause, so that not every letter is saved.
    pub fn note_typed(self: &Rc<Self>) {
        self.note_edits.set(self.note_edits.get() + 1);
        let edits = self.note_edits.get();
        let window = Rc::downgrade(self);
        let timer = block2::RcBlock::new(move |_| {
            let window = window.clone();
            defer(move |app| {
                if let Some(window) = window.upgrade() &&
                    window.note_edits.get() == edits
                {
                    window.save_note(app);
                }
            });
        });
        // SAFETY: The block stays on the main thread, as that is where the timer is added.
        unsafe {
            objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                0.5, false, &timer,
            );
        }
    }

    /// Save the note, if there is anything new in it.
    pub fn save_note(&self, app: &App) {
        if self.note_edits.take() == 0 {
            return;
        }
        let text = self.note.text.string().to_string();
        let Some(id) = self.selected.get() else {
            return;
        };
        let is_note = app
            .library
            .borrow()
            .tree()
            .get(id)
            .is_some_and(|node| node.kind == NodeKind::Note);
        if is_note {
            self.edit(app, |library| library.update(id, |node| node.text = text));
        }
    }

    pub fn is_note_title(&self, field: &NSTextField) -> bool {
        std::ptr::eq(&*self.note.title, field)
    }

    pub fn note_title_changed(&self, app: &App) {
        let name = self.note.title.stringValue().to_string().trim().to_owned();
        if let Some(id) = self.selected.get().filter(|_| !self.note.view.isHidden()) {
            self.edit(app, |library| library.update(id, |node| node.name = name));
        }
    }

    pub fn focus_note_text(&self) {
        self.ns.makeFirstResponder(Some(&self.note.text));
    }

    // Sidebar

    /// Where the sidebar is, if it is in the window, and where the page is: x and width.
    #[cfg(feature = "automation")]
    pub fn sidebar_frames(&self) -> (Option<(f64, f64)>, (f64, f64), bool) {
        let place = |frame: objc2_foundation::NSRect| (frame.origin.x, frame.size.width);
        // SAFETY: The view is not used.
        let pane = unsafe { self.sidebar_pane.superview() }
            .is_some()
            .then(|| place(self.sidebar_pane.frame()));
        (
            pane,
            place(self.page_pane.frame()),
            self.sidebar_sliding.get(),
        )
    }

    pub fn is_sidebar_sliding(&self) -> bool {
        self.sidebar_sliding.get()
    }

    fn show_sidebar(&self, is_visible: bool) {
        // A hidden pane would leave the line next to it behind, so take it out altogether.
        let pane = &self.sidebar_pane;
        // SAFETY: The view is not used.
        let is_there = unsafe { pane.superview() }.is_some();
        match is_visible {
            true if !is_there => {
                let first = self.split.subviews().firstObject();
                self.split.addSubview_positioned_relativeTo(
                    pane,
                    NSWindowOrderingMode::Below,
                    first.as_deref(),
                );
            },
            false if is_there => pane.removeFromSuperview(),
            _ => {},
        }
        self.split.adjustSubviews();
        if is_visible {
            self.split
                .setPosition_ofDividerAtIndex(self.sidebar_width.get(), 0);
            self.sidebar_placed.set(true);
        }
        self.content.place_subviews();
        let hide_buttons = self.page_fullscreen.get();
        for kind in [
            NSWindowButton::CloseButton,
            NSWindowButton::MiniaturizeButton,
            NSWindowButton::ZoomButton,
        ] {
            if let Some(button) = self.ns.standardWindowButton(kind) {
                button.setHidden(hide_buttons);
            }
        }
    }

    pub fn sidebar_resized(&self) {
        if self.sidebar_placed.get() && !self.sidebar_hidden.get() && !self.page_fullscreen.get() {
            let width = self.sidebar.view.frame().size.width;
            if width >= MIN_SIDEBAR_WIDTH {
                self.sidebar_width.set(width);
            }
        }
    }

    fn toggle_sidebar(self: &Rc<Self>, app: &App) {
        self.sidebar_hidden.set(!self.sidebar_hidden.get());
        self.slide_sidebar(!self.sidebar_hidden.get());
        app.save_windows();
    }

    /// Show or hide the sidebar by sliding it, with the page next to it. Laying out a page again
    /// is slow, so the page changes size once: before the sidebar slides out, or after it has slid
    /// in. In between, the two only move.
    fn slide_sidebar(self: &Rc<Self>, is_visible: bool) {
        if self.sidebar_sliding.get() {
            // The slide that is under way ends where the sidebar should be now.
            return;
        }
        let reduce_motion =
            objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
        if reduce_motion || self.page_fullscreen.get() || !self.sidebar_placed.get() {
            self.show_sidebar(is_visible);
            return;
        }
        let pane = &self.sidebar_pane;
        let page = &self.page_pane;
        let size = self.split.frame().size;
        let width = match is_visible {
            true => self.sidebar_width.get(),
            false => pane.frame().size.width,
        };
        self.sidebar_sliding.set(true);
        if is_visible {
            let first = self.split.subviews().firstObject();
            self.split.addSubview_positioned_relativeTo(
                pane,
                NSWindowOrderingMode::Below,
                first.as_deref(),
            );
            pane.setFrame(rect(-width, 0.0, width, size.height));
            page.setFrame(rect(0.0, 0.0, size.width, size.height));
        } else {
            // The page takes the whole width now, starting where it is, beyond the window's edge.
            page.setFrame(rect(width, 0.0, size.width, size.height));
        }
        let (pane_x, page_x) = match is_visible {
            true => (0.0, width),
            false => (-width, 0.0),
        };
        let changes = block2::RcBlock::new({
            let pane = pane.clone();
            let page = page.clone();
            move |context: std::ptr::NonNull<objc2_app_kit::NSAnimationContext>| {
                // SAFETY: AppKit passes the context of the group.
                let context = unsafe { context.as_ref() };
                context.setDuration(SIDEBAR_SLIDE);
                let curve = objc2_quartz_core::CAMediaTimingFunction::functionWithName(
                    // SAFETY: The name is a constant of Core Animation.
                    unsafe { objc2_quartz_core::kCAMediaTimingFunctionEaseInEaseOut },
                );
                context.setTimingFunction(Some(&curve));
                pane.animator()
                    .setFrameOrigin(objc2_foundation::NSPoint::new(pane_x, 0.0));
                page.animator()
                    .setFrameOrigin(objc2_foundation::NSPoint::new(page_x, 0.0));
            }
        });
        let window = Rc::downgrade(self);
        let done = block2::RcBlock::new(move || {
            if let Some(window) = window.upgrade() {
                window.sidebar_sliding.set(false);
                window.show_sidebar(!window.sidebar_hidden.get());
            }
        });
        objc2_app_kit::NSAnimationContext::runAnimationGroup_completionHandler(
            &changes,
            Some(&done),
        );
    }

    /// Anything that needs the sidebar also brings it back.
    pub fn need_sidebar(self: &Rc<Self>, app: &App) {
        if self.sidebar_hidden.get() {
            self.toggle_sidebar(app);
        }
    }

    pub fn finish_editing(&self, app: &App) {
        self.save_note(app);
        self.ns.makeFirstResponder(None);
    }

    pub fn toggle_expanded(self: &Rc<Self>, app: &App, id: NodeId) {
        {
            let library = self.library.borrow();
            let mut outline = self.outline.borrow_mut();
            match outline.is_collapsed(library.tree(), id) {
                true => outline.expand(id),
                false => outline.collapse(id),
            }
        }
        self.outline_changed(app);
    }

    fn outline_changed(self: &Rc<Self>, app: &App) {
        self.refresh(app);
        self.sidebar.show_selection(app, self);
        app.save_windows();
    }

    pub fn double_click(self: &Rc<Self>, app: &App, id: NodeId) {
        let (is_collapsed, is_page) = {
            let library = self.library.borrow();
            let tree = library.tree();
            (
                self.outline.borrow().is_collapsed(tree, id),
                tree.get(id).is_some_and(|node| node.kind == NodeKind::Page),
            )
        };
        if is_collapsed {
            let library = self.library.borrow();
            self.outline.borrow_mut().expand_all(library.tree(), id);
            drop(library);
            self.outline_changed(app);
        } else {
            let kind = match is_page {
                true => EditKind::Address,
                false => EditKind::Name,
            };
            self.sidebar.edit(app, self, id, kind, None);
        }
    }

    // Making rows

    /// Add an empty row, and let the user fill it in.
    pub fn add_row(self: &Rc<Self>, app: &App, kind: NodeKind, place: Place) {
        self.need_sidebar(app);
        let previous = self.selected.get();
        let added = self.edit(app, |library| library.add(Node::new(kind), place));
        let Ok(id) = added else {
            return;
        };
        self.select(app, id);
        let kind = match kind {
            NodeKind::Page => EditKind::Address,
            _ => EditKind::Name,
        };
        self.sidebar.edit(app, self, id, kind, Some(previous));
    }

    /// Where a new row goes that does not belong to a specific one: at the top of the current
    /// project, or of the sidebar if there is none.
    fn top_of_project(&self, _app: &App) -> Place {
        let library = self.library.borrow();
        let tree = library.tree();
        let project = self
            .selected
            .get()
            .filter(|id| tree.get(*id).is_some())
            .map(|id| tree.root_of(id))
            .filter(|root| {
                tree.get(*root)
                    .is_some_and(|node| node.kind == NodeKind::Project)
            });
        Place {
            parent: project,
            index: 0,
        }
    }

    /// Open an address in a new row.
    pub fn open_new(self: &Rc<Self>, app: &App, url: &str) {
        let Ok(url) = Url::parse(url) else {
            return;
        };
        let place = self.top_of_project(app);
        if let Ok(id) = self.edit(app, |library| library.add(Node::page(url), place)) {
            self.select(app, id);
            self.focus_content();
        }
    }

    /// Open an address beneath the current row, or show the row that already has it.
    pub fn open_beneath(self: &Rc<Self>, app: &App, url: Url, in_background: bool) {
        let Some(from) = self.selected.get() else {
            return self.open_new(app, url.as_str());
        };
        let decision = {
            let library = self.library.borrow();
            decide_link(library.tree(), library.settings(), from, &url)
        };
        let id = match decision {
            LinkDecision::Existing(id) => id,
            _ => {
                let added = self.edit(app, |library| {
                    let place = end_of(library.tree(), from);
                    library.add(Node::page(url), place)
                });
                let Ok(id) = added else {
                    return;
                };
                id
            },
        };
        match in_background {
            true => self.load(app, id, None),
            false => self.select(app, id),
        }
    }

    /// The user typed an address or something to search for into a row.
    pub fn go(self: &Rc<Self>, app: &App, id: NodeId, input: &str) {
        let engine = SearchEngine::named(&app.library.borrow().settings().search_engine);
        let Some(url) = parse_address(input, &engine) else {
            return;
        };
        self.edit(app, |library| {
            library.update(id, |node| {
                node.url = url.as_str().to_owned();
                node.title = String::new();
            })
        });
        for window in app.windows() {
            if let Some(page) = window.page(id) {
                if page.crash.borrow().is_some() {
                    window.put_to_sleep(app, id);
                } else if std::ptr::eq(&*window, &**self) {
                    page.webview.load(url.clone());
                }
            }
        }
        self.select(app, id);
        self.focus_content();
    }

    /// Remove a row that turned out to be unnecessary.
    pub fn discard(self: &Rc<Self>, app: &App, id: NodeId) {
        let (parent, was_selected) = {
            let library = self.library.borrow();
            let Some(node) = library.tree().get(id) else {
                return;
            };
            (node.parent, self.selected.get() == Some(id))
        };
        self.edit(app, |library| library.discard(id));
        if let Some(parent) = parent.filter(|_| was_selected) {
            self.select(app, parent);
        }
    }
}

/// Make a view cover the one that it is added to.
pub fn fill(outside: &objc2_app_kit::NSView, inside: &objc2_app_kit::NSView) {
    inside.setFrame(outside.bounds());
    inside.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    outside.addSubview(inside);
}

impl NoteView {
    fn new(mtm: MainThreadMarker) -> Self {
        let view = LayoutView::new(mtm);
        let title = NSTextField::new(mtm);
        title.setBordered(false);
        title.setDrawsBackground(false);
        title.setFocusRingType(objc2_app_kit::NSFocusRingType::None);
        title.setFont(Some(&crate::ui::bold_font(26.0)));
        title.setPlaceholderString(Some(ns_string!("Untitled Note")));

        let scroll = NSTextView::scrollableTextView(mtm);
        let text = scroll
            .documentView()
            .and_then(|view| view.downcast::<NSTextView>().ok())
            .expect("This is what the method is for");
        scroll.setDrawsBackground(false);
        text.setDrawsBackground(false);
        text.setRichText(false);
        text.setAllowsUndo(true);
        text.setFont(Some(&crate::ui::font(15.0, 0.0)));
        text.setTextColor(Some(&NSColor::labelColor()));
        text.setAutomaticQuoteSubstitutionEnabled(false);
        text.setAutomaticDashSubstitutionEnabled(false);
        text.setSelectedRange(NSRange::new(0, 0));
        view.addSubview(&title);
        view.addSubview(&scroll);
        view.setHidden(true);
        {
            let (title, scroll) = (title.clone(), scroll.clone());
            view.set_layout(move |view| {
                let size = view.frame().size;
                let width = (size.width - 80.0).min(720.0);
                let left = (size.width - width) / 2.0;
                title.setFrame(rect(left, 48.0, width, 36.0));
                scroll.setFrame(rect(left - 3.0, 100.0, width + 6.0, size.height - 100.0));
            });
        }
        Self { text, title, view }
    }
}

/// What is shown instead of a page that crashed.
fn crash_view(mtm: MainThreadMarker) -> Retained<LayoutView> {
    let view = LayoutView::new(mtm);
    let label = ui::label("This page stopped working.", 17.0, mtm);
    let button: Retained<NSButton> = ui::text_button("Reload", mtm, |_| {
        defer(|app| crate::menu::perform_command(app, Command::Reload));
    });
    view.addSubview(&label);
    view.addSubview(&button);
    view.setHidden(true);
    view.set_layout(move |view| {
        let NSSize { width, height } = view.frame().size;
        label.sizeToFit();
        let text = label.frame().size;
        let left = (width - text.width) / 2.0;
        label.setFrame(rect(left, height / 2.0 - 30.0, text.width, text.height));
        button.setFrame(rect(width / 2.0 - 45.0, height / 2.0 + 4.0, 90.0, 30.0));
    });
    view
}
