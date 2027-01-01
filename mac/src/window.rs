/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! A window: the sidebar with the link tree, next to the selected page or note.

mod commands;
mod layout;
mod overlays;
pub mod tools;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use linktree::{
    Command, Node, NodeId, NodeKind, Outline, Place, Row, SearchEngine, WindowState, parse_address,
};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBackingStoreType, NSButton, NSSplitView, NSSplitViewDividerStyle,
    NSTextField, NSTextView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindow, NSWindowStyleMask,
    NSWindowTitleVisibility,
};
use objc2_foundation::{NSRange, NSSize, ns_string};
use objc2_web_kit::WKWebViewConfiguration;
use url::Url;

use crate::app::App;
use crate::controller::WindowController;
use crate::engine::{WebView, WebViewId};
use crate::page::{Page, Playback};
use crate::page_view::PageView;
use crate::panels::Panel;
use crate::run_loop::defer;
use crate::sidebar::{EditKind, Sidebar};
use crate::ui::{self, LayoutView, rect};

const DEFAULT_SIDEBAR_WIDTH: f64 = 280.0;
/// How long the sidebar takes to slide in or out, in seconds.
const SIDEBAR_SLIDE: f64 = 0.32;
/// How long the page area takes to fade from one Tee to another, in seconds.
const CARD_FADE: f64 = 0.15;
/// How round the corners of the page area are.
const CARD_RADIUS: f64 = 8.0;
/// The space between the page area and the edges of the window.
const CARD_GAP: f64 = 4.0;
pub const MIN_SIDEBAR_WIDTH: f64 = 200.0;
/// The height of the bar across the top of a window whose sidebar is collapsed, with the
/// window's buttons.
pub const STRIP_HEIGHT: f64 = 30.0;
/// The width of a collapsed sidebar: a column of icons.
pub const RAIL_WIDTH: f64 = 52.0;

define_class!(
    /// The split view between the sidebar and the page. It draws no line between them, since the
    /// page area has an outline of its own.
    // SAFETY: The overridden method has no special requirements, and this does not implement
    // `Drop`.
    #[unsafe(super = NSSplitView)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSSplitView"]
    #[ivars = ()]
    pub struct SplitView;

    impl SplitView {
        #[unsafe(method(drawDividerInRect:))]
        fn draw_divider(&self, _: objc2_foundation::NSRect) {}
    }
);

define_class!(
    /// The outline of the page area, which lies over it and leaves the mouse to it.
    // SAFETY: The overridden methods have no special requirements, and this does not implement
    // `Drop`.
    #[unsafe(super = objc2_app_kit::NSView)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSCardOutline"]
    #[ivars = ()]
    struct CardOutline;

    impl CardOutline {
        #[unsafe(method(drawRect:))]
        fn draw(&self, _: objc2_foundation::NSRect) {
            let bounds = self.bounds();
            // Half a point in, so that the whole line is inside of the view.
            let line = rect(
                0.5,
                0.5,
                (bounds.size.width - 1.0).max(0.0),
                (bounds.size.height - 1.0).max(0.0),
            );
            let radius = CARD_RADIUS - 0.5;
            crate::theme::separator().setStroke();
            objc2_app_kit::NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                line, radius, radius,
            )
            .stroke();
        }

        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _: objc2_foundation::NSPoint) -> *mut objc2_app_kit::NSView {
            std::ptr::null_mut()
        }
    }
);

impl CardOutline {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: This is the right signature for `init`.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        // The line is drawn again when the size changes, rather than stretched.
        this.setLayerContentsRedrawPolicy(
            objc2_app_kit::NSViewLayerContentsRedrawPolicy::DuringViewResize,
        );
        this
    }
}

define_class!(
    /// A browser window, which does not beep at keys that a page left to it. Pages hear every
    /// key, and many act on keys without saying so, such as a video's play and pause on K.
    // SAFETY: The overridden method has no special requirements, and this does not implement
    // `Drop`.
    #[unsafe(super = NSWindow)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSBrowserWindow"]
    #[ivars = Cell<bool>]
    pub struct Window;

    impl Window {
        #[unsafe(method(constrainFrameRect:toScreen:))]
        fn constrain(
            &self,
            frame: objc2_foundation::NSRect,
            screen: Option<&objc2_app_kit::NSScreen>,
        ) -> objc2_foundation::NSRect {
            match self.ivars().get() {
                true => frame,
                // SAFETY: This passes on the same arguments.
                false => unsafe {
                    msg_send![super(self), constrainFrameRect: frame, toScreen: screen]
                },
            }
        }

        /// Escape closes a page of the app, such as the settings.
        #[unsafe(method(cancelOperation:))]
        fn cancel(&self, _: Option<&objc2::runtime::AnyObject>) {
            let window = App::get().and_then(|app| app.window_for(self));
            if let Some(window) = window {
                defer(move |app| {
                    let is_settings = window.tool_kind() == Some(tools::ToolKind::Settings);
                    if !is_settings || !crate::sync_settings::go_back(app) {
                        window.close_tool(app);
                    }
                });
            }
        }

        #[unsafe(method(noResponderFor:))]
        fn no_responder_for(&self, selector: objc2::runtime::Sel) {
            let from_page = selector == objc2::sel!(keyDown:) &&
                self.firstResponder()
                    .and_then(|responder| responder.downcast::<objc2_app_kit::NSView>().ok())
                    .is_some_and(|view| is_in_page(&view));
            if !from_page {
                // SAFETY: This passes on the same argument.
                let _: () = unsafe { msg_send![super(self), noResponderFor: selector] };
            }
        }
    }
);

impl Window {
    /// Let the window go where macOS does not let windows go, on the way to full screen.
    fn set_free(&self, is_free: bool) {
        self.ivars().set(is_free);
    }
}

/// Whether a view is a page or part of one.
fn is_in_page(view: &objc2_app_kit::NSView) -> bool {
    let mut view = Some(objc2::Message::retain(view));
    while let Some(current) = view {
        if objc2_foundation::NSObjectProtocol::isKindOfClass(
            &*current,
            <objc2_web_kit::WKWebView as objc2::ClassType>::class(),
        ) {
            return true;
        }
        // SAFETY: The view is in a window, on the main thread.
        view = unsafe { current.superview() };
    }
    false
}

impl SplitView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: This is the right signature for `init`.
        unsafe { msg_send![super(this), init] }
    }
}

pub struct BrowserWindow {
    pub ns: Retained<NSWindow>,
    pub controller: Retained<WindowController>,
    pub split: Retained<SplitView>,
    /// The Tees this window shows: those of the app, or for a private window, its own.
    pub library: Rc<RefCell<linktree::Library>>,
    /// Whether the window keeps nothing: its Tees are not saved, its pages are private and
    /// nothing goes in the history.
    pub is_private: bool,
    /// What the sidebar is in, which makes it translucent.
    sidebar_pane: Retained<NSVisualEffectView>,
    pub sidebar: Sidebar,
    pub page_view: Retained<PageView>,
    /// The pane next to the sidebar: the page area and the space around it.
    content: Retained<LayoutView>,
    /// The page area, with rounded corners that clip whatever shows in it.
    card: Retained<LayoutView>,
    /// What fills the page area behind what shows in it.
    card_fill: Retained<objc2_app_kit::NSBox>,
    card_outline: Retained<CardOutline>,
    /// What the page area showed last, and whether that was the start page, to fade when it
    /// shows something else.
    card_shows: Cell<Option<(Option<NodeId>, bool, Option<tools::ToolKind>)>>,
    /// The page of the app that shows instead of the chosen Tee, such as the settings.
    tool: RefCell<Option<tools::OpenTool>>,
    /// The bar across the top of the window while the sidebar is collapsed.
    strip: Retained<NSVisualEffectView>,
    note: NoteView,
    crash_view: Retained<LayoutView>,
    /// What is shown instead of a site that offers no secure connection.
    insecure_view: Retained<LayoutView>,
    start: crate::start_view::StartView,
    /// What a project shows: its name and its Tees.
    pub(crate) project: crate::project_view::ProjectView,
    /// The walkthrough of the first start, while it shows.
    welcome: RefCell<Option<Rc<crate::welcome::Welcome>>>,
    /// How the pages of a private window are set up, with a store of cookies and the like of its
    /// own, in memory only.
    private_configuration: OnceCell<Retained<WKWebViewConfiguration>>,

    pub outline: RefCell<Outline>,
    pub rows: RefCell<Vec<Row>>,
    pub selected: Cell<Option<NodeId>>,
    pages: RefCell<HashMap<NodeId, Rc<Page>>>,
    /// The rows that Back left, which Forward returns to.
    forward: RefCell<Vec<NodeId>>,
    pub panel: RefCell<Option<Panel>>,
    /// Whether the page covers the whole window, including the sidebar.
    /// How often the note was changed since it was saved.
    note_edits: Cell<u64>,
    /// The note whose text is in the editor.
    shown_note: Cell<Option<NodeId>>,
    sidebar_width: Cell<f64>,
    /// Whether the sidebar has been given its width. Until then, the split view divides the
    /// window as it likes, and that is not the width to remember.
    sidebar_placed: Cell<bool>,
    /// How the sidebar is sliding in or out, while it does.
    slide: Cell<Option<layout::Slide>>,
    /// Everything in the window.
    root: Retained<LayoutView>,
    /// What the sidebar is in while it floats over the page.
    float: Retained<LayoutView>,
    /// Whether the floating sidebar shows.
    is_peeking: Cell<bool>,
    /// Whether the window is in full screen, or on its way there.
    is_full: Cell<bool>,
    /// Whether the sidebar stays next to the page in full screen.
    is_pinned: Cell<bool>,
    /// Where the window was before it went into full screen.
    windowed_frame: Cell<Option<objc2_foundation::NSRect>>,
    /// How far the page area is on its way to fill the whole window, from 0 to 1.
    fullness: Cell<f64>,
    /// Whether the bar across the top may show, which it does not when the sidebar slides from
    /// or to where there is no bar.
    is_strip_allowed: Cell<bool>,
    address_bar: overlays::AddressBar,
    toast: overlays::Toast,
    /// Counts the changes of what is selected in the note, to copy it once it stays the same.
    selection_count: Cell<u64>,
    /// What was copied from the note last, while it stays selected.
    copied_selection: RefCell<String>,
    /// What shows behind the page area and between the panes.
    between: Retained<NSVisualEffectView>,
    /// Whether the sidebar is collapsed to a column of icons.
    sidebar_collapsed: Cell<bool>,
    /// Where the list was scrolled to when the app quit.
    initial_scroll: Cell<Option<f64>>,
    /// How far down the page starts, under the top bar of a collapsed sidebar.
    page_top: Cell<f64>,
    /// Small pictures of pages, taken as they stopped showing, for the cards of their rows.
    pictures: RefCell<std::collections::HashMap<NodeId, Retained<objc2_app_kit::NSImage>>>,
    /// Where the pictures are kept between launches, but not those of private windows.
    picture_folder: Option<std::path::PathBuf>,
    /// The page that shows, to take its picture when another one shows instead.
    shown_page: Cell<Option<NodeId>>,
    /// What the window shows for the folder of bookmarks, or a folder in it.
    pub bookmark_manager: crate::bookmark_manager::BookmarkManager,
    /// What fills the sidebar and the page pane with the theme's background, in place of the
    /// system's materials.
    theme_fills: [Retained<objc2_app_kit::NSBox>; 3],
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
            let ns: Retained<Window> = msg_send![
                super(Window::alloc(mtm).set_ivars(Cell::new(false))),
                initWithContentRect: rect(0.0, 0.0, 1200.0, 800.0),
                styleMask: style,
                backing: NSBackingStoreType::Buffered,
                defer: false,
            ];
            let ns = ns.into_super();
            ns.setReleasedWhenClosed(false);
            ns
        };
        ns.setMinSize(NSSize::new(500.0, 300.0));
        ns.setTabbingMode(objc2_app_kit::NSWindowTabbingMode::Disallowed);

        let split = SplitView::new(mtm);
        split.setVertical(true);
        split.setDividerStyle(NSSplitViewDividerStyle::Thin);

        let effect = NSVisualEffectView::new(mtm);
        effect.setMaterial(NSVisualEffectMaterial::Sidebar);
        effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        effect.setState(NSVisualEffectState::FollowsWindowActiveState);
        let sidebar = Sidebar::new(mtm);
        let sidebar_fill = theme_fill(mtm);
        fill(&effect, &sidebar_fill);
        fill(&effect, &sidebar.view);

        // The space around the page area looks like the sidebar, so that they read as one.
        let sidebar_material = || {
            let view = NSVisualEffectView::new(mtm);
            view.setMaterial(NSVisualEffectMaterial::Sidebar);
            view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            view.setState(NSVisualEffectState::FollowsWindowActiveState);
            view
        };
        let content = LayoutView::new(mtm);
        let card = LayoutView::new(mtm);
        card.setWantsLayer(true);
        if let Some(layer) = card.layer() {
            layer.setCornerRadius(CARD_RADIUS);
            layer.setMasksToBounds(true);
        }
        let card_fill = theme_fill(mtm);
        card_fill.setCornerRadius(CARD_RADIUS);
        card_fill.setHidden(false);
        let card_outline = CardOutline::new(mtm);
        content.addSubview(&card_fill);
        content.addSubview(&card);
        content.addSubview(&card_outline);
        let page_view = PageView::new(mtm);
        let strip = sidebar_material();
        let strip_fill = theme_fill(mtm);
        fill(&strip, &strip_fill);
        fill(&strip, &sidebar.top_bar);
        strip.setHidden(true);
        let note = NoteView::new(mtm);
        let crash_view = crash_view(mtm);
        let insecure_view = crate::insecure_view::new(mtm);
        let start = crate::start_view::StartView::new(mtm);
        card.addSubview(&start.view);
        let project = crate::project_view::ProjectView::new(mtm);
        card.addSubview(&project.view);
        card.addSubview(&page_view);
        card.addSubview(&note.view);
        card.addSubview(&crash_view);
        card.addSubview(&insecure_view);
        let bookmark_manager = crate::bookmark_manager::BookmarkManager::new(mtm);
        card.addSubview(&bookmark_manager.view);

        split.addSubview(&effect);
        split.addSubview(&content);
        // The bar lies across both panes, so that it reads as one with a collapsed sidebar.
        let root = LayoutView::new(mtm);
        // Shows between the panes, where the split view draws nothing.
        let between = sidebar_material();
        let between_fill = theme_fill(mtm);
        fill(&between, &between_fill);
        fill(&root, &between);
        root.addSubview(&split);
        root.addSubview(&strip);
        let float = LayoutView::new(mtm);
        overlays::cast_shadow(&float);
        float.setAutoresizingMask(NSAutoresizingMaskOptions::ViewHeightSizable);
        float.setHidden(true);
        root.addSubview(&float);
        let edge = overlays::PassiveView::new(mtm);
        root.addSubview(&edge);
        let address_bar = overlays::AddressBar::new(mtm);
        root.addSubview(&address_bar.view);
        let toast = overlays::Toast::new(mtm);
        root.addSubview(&toast.view);
        effect.setWantsLayer(true);
        {
            let (split, strip, edge) = (split.clone(), strip.clone(), edge.clone());
            root.set_layout(move |root| {
                let size = root.frame().size;
                split.setFrame(rect(0.0, 0.0, size.width, size.height));
                strip.setFrame(rect(0.0, 0.0, size.width, STRIP_HEIGHT));
                edge.setFrame(rect(0.0, 0.0, 4.0, size.height));
            });
        }
        ns.setContentView(Some(&root));

        let controller = WindowController::new(mtm);
        let width = match state.sidebar_width {
            width if width >= MIN_SIDEBAR_WIDTH => width,
            _ => DEFAULT_SIDEBAR_WIDTH,
        };
        let mut outline = Outline::new(state.collapsed);
        // Bookmarks start out collapsed in every window, if they are shown at all.
        if let Some(bookmarks) = library.borrow().tree().bookmarks() {
            outline.collapse(bookmarks);
        }
        outline.hides_bookmarks = !app.library.borrow().settings().show_bookmarks;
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
            card,
            card_fill,
            card_outline,
            card_shows: Cell::default(),
            tool: RefCell::default(),
            strip,
            note,
            crash_view,
            insecure_view,
            start,
            project,
            welcome: RefCell::default(),
            private_configuration: OnceCell::new(),
            outline: RefCell::new(outline),
            rows: RefCell::default(),
            selected: Cell::new(state.selected),
            pages: RefCell::default(),
            forward: RefCell::default(),
            panel: RefCell::default(),
            note_edits: Cell::default(),
            shown_note: Cell::default(),
            sidebar_width: Cell::new(width),
            sidebar_placed: Cell::default(),
            slide: Cell::default(),
            root,
            float,
            is_peeking: Cell::default(),
            is_full: Cell::default(),
            is_pinned: Cell::default(),
            windowed_frame: Cell::default(),
            fullness: Cell::default(),
            is_strip_allowed: Cell::new(true),
            address_bar,
            toast,
            selection_count: Cell::default(),
            copied_selection: RefCell::default(),
            between,
            sidebar_collapsed: Cell::new(state.sidebar_hidden),
            initial_scroll: Cell::new(Some(state.scroll)),
            theme_fills: [sidebar_fill, strip_fill, between_fill],
            pictures: RefCell::default(),
            picture_folder: (!is_private).then(|| app.data_directory.join("Pictures")),
            shown_page: Cell::default(),
            page_top: Cell::default(),
            bookmark_manager,
        });
        if is_private {
            window.ns.setTitle(ns_string!("Private"));
            window.sidebar.private_label.setHidden(false);
        }
        window.controller.attach(&window);
        window.sidebar.attach(&window);
        window.connect_views();
        window.watch_edge(&edge);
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

    fn connect_views(self: &Rc<Self>) {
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

        let window = Rc::downgrade(self);
        self.content.set_layout(move |content| {
            if let Some(window) = window.upgrade() {
                window.place_content(content.frame().size);
            }
        });
    }

    /// Put the page area in its pane: next to the sidebar, with a little space on the other
    /// sides, and under the top bar of a collapsed sidebar.
    fn place_content(&self, size: NSSize) {
        // In full screen it fills everything, and its corners and outline are gone.
        let framed = 1.0 - self.fullness.get();
        let gap = CARD_GAP * framed;
        let top = self.page_top.get().max(gap);
        let card = rect(
            0.0,
            top,
            (size.width - gap).max(0.0),
            (size.height - top - gap).max(0.0),
        );
        if let Some(layer) = self.card.layer() {
            layer.setCornerRadius(CARD_RADIUS * framed);
        }
        self.card_fill.setCornerRadius(CARD_RADIUS * framed);
        self.card_outline.setAlphaValue(framed);
        self.card_fill.setFrame(card);
        self.card.setFrame(card);
        self.card_outline.setFrame(card);
        let inside = rect(0.0, 0.0, card.size.width, card.size.height);
        for view in [
            &*self.page_view as &objc2_app_kit::NSView,
            &self.note.view,
            &self.crash_view,
            &self.insecure_view,
            &self.bookmark_manager.view,
            &self.start.view,
            &self.project.view,
        ] {
            view.setFrame(inside);
        }
        if let Some(welcome) = &*self.welcome.borrow() {
            welcome.view.setFrame(inside);
        }
        if let Some(tool) = &*self.tool.borrow() {
            tool.view.setFrame(inside);
        }
    }

    /// Fill the window, once it is on the screen.
    pub fn start(self: &Rc<Self>, app: &App) {
        self.show_sidebar();
        self.refresh(app);
        self.show_welcome(app);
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
                if window.library.borrow().tree().is_empty() && window.welcome.borrow().is_none() {
                    // There is nothing to see yet, so offer to go somewhere.
                    window.perform(app, Command::NewTee);
                }
            },
        });
    }

    pub fn apply_settings(self: &Rc<Self>, app: &App) {
        let show_title = app.library.borrow().settings().show_title_bar;
        let mut style = self.ns.styleMask();
        style.set(NSWindowStyleMask::FullSizeContentView, !show_title);
        self.ns.setStyleMask(style);
        self.ns.setTitlebarAppearsTransparent(!show_title);
        self.ns.setTitleVisibility(match show_title {
            true => NSWindowTitleVisibility::Visible,
            false => NSWindowTitleVisibility::Hidden,
        });
        self.place_top_buttons();
        self.sidebar.update_shortcuts(app);
        self.apply_theme(app);
        let hides_bookmarks = !app.library.borrow().settings().show_bookmarks;
        if self.outline.borrow().hides_bookmarks != hides_bookmarks {
            self.outline.borrow_mut().hides_bookmarks = hides_bookmarks;
            // A row that is no longer shown gives way to the first one.
            let hidden = hides_bookmarks &&
                self.selected.get().is_some_and(|id| {
                    let library = self.library.borrow();
                    let tree = library.tree();
                    Some(id) == tree.bookmarks() || tree.is_in_bookmarks(Some(id))
                });
            if hidden {
                self.selected.set(None);
            }
            self.outline_changed(app);
        }
    }

    /// Draw the window in the colors of the chosen theme, or the system's.
    fn apply_theme(&self, app: &App) {
        let colors = app.library.borrow().settings().theme_colors();
        crate::theme::set(colors);
        for fill in &self.theme_fills {
            fill.setHidden(colors.is_none());
        }
        self.set_transparency(&app.settings());
        // Private windows look dark, as in other browsers. Pages follow the window, so that
        // sites keep following the system's light or dark mode whatever the theme.
        objc2_app_kit::NSAppearanceCustomization::setAppearance(
            &*self.ns,
            appearance(self.is_private.then_some(true)).as_deref(),
        );
        // The sidebar's own controls look as they do in dark mode on dark themes.
        let sidebar_appearance = appearance(colors.map(|colors| colors.is_dark()));
        for pane in [&self.sidebar_pane, &self.strip, &self.between] {
            objc2_app_kit::NSAppearanceCustomization::setAppearance(
                &**pane,
                sidebar_appearance.as_deref(),
            );
        }
        // The manager's controls look as the theme's text needs, like the sidebar's.
        let manager: &objc2_app_kit::NSView = &self.bookmark_manager.view;
        objc2_app_kit::NSAppearanceCustomization::setAppearance(
            manager,
            sidebar_appearance.as_deref(),
        );
        if let Some(tool) = &*self.tool.borrow() {
            let view: &objc2_app_kit::NSView = &tool.view;
            objc2_app_kit::NSAppearanceCustomization::setAppearance(
                view,
                sidebar_appearance.as_deref(),
            );
        }
        self.bookmark_manager.reload(app);
        crate::note_text::restyle(&self.note.text);
        if let Some(view) = self.ns.contentView() {
            redraw(&view);
        }
    }

    /// Let as much of what is behind the window through as the settings say. With no theme, the
    /// sidebar is as see-through as macOS makes it.
    pub fn set_transparency(&self, settings: &linktree::Settings) {
        // The color is see-through and not the view: AppKit does not draw a view in a material that
        // is see-through before its window first shows, until it was hidden once.
        let see_through = crate::theme::background_with(settings.opacity());
        for fill in &self.theme_fills {
            fill.setFillColor(&see_through);
        }
        if self.is_sidebar_solid() {
            // The page is right behind it.
            self.theme_fills[0].setFillColor(&crate::theme::background());
            self.theme_fills[0].setHidden(false);
        } else {
            self.theme_fills[0].setHidden(settings.theme_colors().is_none());
        }
        self.card_fill.setAlphaValue(settings.page_opacity());
        // A see-through window stays so while another one is in front.
        let is_see_through = settings.transparency > 0 && settings.theme_colors().is_some();
        let state = match is_see_through {
            true => NSVisualEffectState::Active,
            false => NSVisualEffectState::FollowsWindowActiveState,
        };
        for pane in [&self.sidebar_pane, &self.strip, &self.between] {
            pane.setState(state);
        }
    }

    pub fn state(&self, _app: &App) -> WindowState {
        let frame = self.windowed_frame.get().unwrap_or(self.ns.frame());
        let outline = self.outline.borrow();
        WindowState {
            selected: self.selected.get(),
            collapsed: outline.collapsed(self.library.borrow().tree()),
            focused: outline.focus.is_some(),
            scroll: self.sidebar.scroll(),
            sidebar_width: self.sidebar_width.get(),
            sidebar_hidden: self.sidebar_collapsed.get(),
            frame: Some([
                frame.origin.x,
                frame.origin.y,
                frame.size.width,
                frame.size.height,
            ]),
        }
    }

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
        self.bookmark_manager.reload(app);
        {
            let library = self.library.borrow();
            self.pictures.borrow_mut().retain(|id, _| {
                let remains = library.tree().get(*id).is_some();
                if let (false, Some(path)) = (remains, self.picture_path(*id)) {
                    let _ = std::fs::remove_file(path);
                }
                remains
            });
        }

        if selection_is_gone {
            self.selected.set(successor);
            self.sidebar.show_selection(app, self);
            self.show_content(app);
        } else if let Some(project) = self.project.showing() {
            // Its name or Tees may have changed.
            self.project.update(app, self, project);
        }
        // Pages can only close after the view stopped showing them.
        let closes_pages = !missing.is_empty();
        for id in missing {
            self.pages.borrow_mut().remove(&id);
        }
        // What played may have gone with them.
        if closes_pages {
            crate::player::update(app);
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
        linktree::successor(&self.rows.borrow(), new_rows, self.selected.get()?)
    }

    fn update_title(&self, app: &App) {
        let library = self.library.borrow();
        let node = self.selected.get().and_then(|id| library.tree().get(id));
        let title = node.map_or("T-Shirt", |node| node.label());
        let title = self.tool_title().unwrap_or(title);
        self.ns.setTitle(&ui::string(title));
        let (can_go_back, can_go_forward) = self.can_traverse(app);
        self.sidebar.set_can_go(can_go_back, can_go_forward);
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
        let (symbol, title, help) = match is_on {
            true => (
                "shield.lefthalf.filled",
                String::new(),
                format!("Blocking ads and trackers. Click to allow them on {host}."),
            ),
            false => (
                "shield.slash",
                String::new(),
                format!("The ad blocker is off on {host}. Click to turn it on."),
            ),
        };
        ui::set_symbol(shield, symbol, "Ad Blocker");
        crate::sidebar::set_card_detail(shield, &help);
        shield.setTitle(&ui::string(&title));
    }

    /// A row was clicked once: a bookmark opens in a new Tee.
    pub fn row_clicked(self: &Rc<Self>, app: &App, row: usize) {
        let id = self.rows.borrow().get(row).map(|row| row.id);
        if let Some(id) = id &&
            self.is_bookmark(app, id)
        {
            self.open_bookmark(app, id);
        } else if id == self.selected.get() {
            // The Tee behind a page of the app, such as the settings.
            self.close_tool(app);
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

    /// Show a row and its content.
    pub fn select(self: &Rc<Self>, app: &App, id: NodeId) {
        crate::preview::ended();
        self.save_note(app);
        {
            let library = self.library.borrow();
            if library.tree().get(id).is_none() {
                return;
            }
            self.outline.borrow_mut().reveal(library.tree(), id);
        }
        self.drop_tool();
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

    /// The pages that are open in the window.
    pub fn pages(&self) -> Vec<Rc<Page>> {
        self.pages.borrow().values().cloned().collect()
    }

    /// Every page that is loaded, with its row.
    pub fn pages_list(&self) -> Vec<(NodeId, Rc<Page>)> {
        self.pages
            .borrow()
            .iter()
            .map(|(id, page)| (*id, page.clone()))
            .collect()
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
        crate::player::update(app);
    }

    pub fn close_pages(&self) {
        self.page_view.set_webview(None);
        self.pages.borrow_mut().clear();
    }

    /// How the pages of this window are set up.
    fn configuration(&self, app: &App) -> Retained<WKWebViewConfiguration> {
        match self.is_private {
            true => self
                .private_configuration
                .get_or_init(|| crate::engine::configuration(app.mtm, true))
                .clone(),
            false => app.configuration(),
        }
    }

    pub fn add_page(self: &Rc<Self>, app: &App, id: NodeId, webview: WebView) {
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
        let webview = WebView::new(app.mtm, &self.configuration(app));
        crate::delegate::prepare_page(app, &webview, &url);
        webview.load_with_referrer(url, referrer.as_ref());
        self.add_page(app, id, webview);
    }

    /// Show the page or note of the selected row.
    pub fn show_content(self: &Rc<Self>, app: &App) {
        if self.show_tool(app) {
            return;
        }
        let kind = self.selected.get().and_then(|id| {
            let library = self.library.borrow();
            let node = library.tree().get(id)?;
            Some((id, node.kind))
        });
        if let Some((id, NodeKind::Page)) = kind {
            self.load(app, id, None);
        }
        let page = self.current_page();
        let showing = page.as_ref().and(self.selected.get());
        let left = self.shown_page.replace(showing);
        if let Some(left) = left.filter(|left| Some(*left) != showing) {
            self.take_picture(left);
        }
        let has_crashed = page
            .as_ref()
            .is_some_and(|page| page.crash.borrow().is_some());
        let insecure = page
            .as_ref()
            .filter(|_| !has_crashed)
            .and_then(|page| page.insecure.borrow().clone());
        match &insecure {
            Some(url) => {
                crate::insecure_view::show(&self.insecure_view, url, app.mtm);
                self.insecure_view.setHidden(false);
            },
            None => self.insecure_view.setHidden(true),
        }

        let is_note = matches!(kind, Some((_, NodeKind::Note)));
        self.note.view.setHidden(!is_note);
        // Nothing chosen, or a Tee that has no address yet, shows the start page.
        let is_start = match kind {
            None => true,
            Some((id, NodeKind::Page)) => self
                .library
                .borrow()
                .tree()
                .get(id)
                .is_some_and(|node| node.url.is_empty()),
            Some(_) => false,
        };
        self.fade_to((self.selected.get(), is_start, None));
        let starts = is_start && self.start.view.isHidden();
        if is_start {
            self.start.update(app, self);
        }
        self.start.view.setHidden(!is_start);
        // The start page is there to be typed into.
        if starts && !self.sidebar.is_editing() {
            self.ns.makeFirstResponder(Some(&self.start.search));
        }
        match kind {
            Some((id, NodeKind::Project)) => {
                self.project.update(app, self, id);
                self.project.view.setHidden(false);
            },
            _ => self.project.hide(),
        }
        let managed = kind
            .map(|(id, _)| id)
            .filter(|id| linktree::bookmarks::is_managed_folder(self.library.borrow().tree(), *id));
        match managed {
            Some(folder) => self.bookmark_manager.show(app, folder),
            None => self.bookmark_manager.hide(),
        }
        self.crash_view.setHidden(!has_crashed);
        let has_crashed = has_crashed || insecure.is_some();
        // Going to another page keeps the keyboard on pages, as switching tabs does elsewhere.
        let keeps_keyboard = self.page_view.has_keyboard() && !self.sidebar.is_editing();
        match page {
            Some(page) if !has_crashed => {
                page.last_used.set(app.tick_clock());
                self.page_view.setHidden(false);
                self.page_view.set_webview(Some(page.webview.clone()));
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
        if keeps_keyboard {
            self.focus_content();
        }
    }

    /// Show the open page of the app, if there is one, and nothing else.
    fn show_tool(self: &Rc<Self>, app: &App) -> bool {
        let Some(tool) = self
            .tool
            .borrow()
            .as_ref()
            .map(|tool| (tool.view.clone(), tool.kind))
        else {
            return false;
        };
        if let Some(left) = self.shown_page.take() {
            self.take_picture(left);
        }
        self.fade_to((self.selected.get(), false, Some(tool.1)));
        for view in [
            &self.insecure_view,
            &self.note.view,
            &self.crash_view,
            &self.start.view,
        ] {
            view.setHidden(true);
        }
        self.project.hide();
        self.bookmark_manager.hide();
        self.page_view.set_webview(None);
        self.page_view.setHidden(true);
        tool.0.setHidden(false);
        self.update_title(app);
        self.update_shield(app);
        true
    }

    /// Fade when what the page area shows is not what it showed before.
    fn fade_to(&self, shows: (Option<NodeId>, bool, Option<tools::ToolKind>)) {
        if self
            .card_shows
            .replace(Some(shows))
            .is_some_and(|last| last != shows)
        {
            self.fade_card();
        }
    }

    /// Fade the page area from what it shows now to what it shows after this turn of the run
    /// loop.
    fn fade_card(&self) {
        if ui::reduces_motion() {
            return;
        }
        if let Some(layer) = self.card.layer() {
            // Fading is what a transition does unless told otherwise.
            let fade = objc2_quartz_core::CATransition::new();
            objc2_quartz_core::CAMediaTiming::setDuration(&*fade, CARD_FADE);
            layer.addAnimation_forKey(&fade, Some(ns_string!("fade")));
        }
    }

    /// Let the keyboard act on the page or note rather than on the sidebar.
    pub fn focus_content(&self) {
        if self.sidebar.is_editing() {
            return;
        }
        if !self.start.view.isHidden() {
            self.ns.makeFirstResponder(Some(&self.start.search));
        } else if !self.page_view.isHidden() {
            self.page_view.focus();
        } else if !self.note.view.isHidden() {
            self.ns.makeFirstResponder(Some(&self.note.text));
        } else if !self.bookmark_manager.view.isHidden() {
            self.bookmark_manager.focus();
        }
    }

    /// Click the page at a point of its view, as the mouse would, so that WebKit takes it for
    /// something the user did.
    #[cfg(feature = "automation")]
    pub fn click_page_for_test(&self, x: f64, y: f64, clicks: isize) {
        use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
        let Some(page) = self.current_page() else {
            return;
        };
        let view = page.webview.view();
        let height = view.bounds().size.height;
        let point = view.convertPoint_toView(objc2_foundation::NSPoint::new(x, height - y), None);
        for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
            let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                kind,
                point,
                NSEventModifierFlags::empty(),
                0.0,
                self.ns.windowNumber(),
                None,
                0,
                clicks,
                1.0,
            );
            if let Some(event) = event {
                match kind {
                    NSEventType::LeftMouseDown => view.mouseDown(&event),
                    _ => view.mouseUp(&event),
                }
            }
        }
    }

    /// Scroll the page as a trackpad would, in the middle of the page.
    #[cfg(feature = "automation")]
    pub fn scroll_page_for_test(&self, delta: f64) {
        use objc2_core_graphics::{CGEvent, CGScrollEventUnit};
        let Some(page) = self.current_page() else {
            return;
        };
        let event = CGEvent::new_scroll_wheel_event2(
            None,
            CGScrollEventUnit::Pixel,
            1,
            -(delta as i32),
            0,
            0,
        );
        if let Some(event) =
            event.and_then(|event| objc2_app_kit::NSEvent::eventWithCGEvent(&event))
        {
            page.webview.view().scrollWheel(&event);
        }
    }

    pub fn reload(self: &Rc<Self>, app: &App, force: bool) {
        let (Some(id), Some(page)) = (self.selected.get(), self.current_page()) else {
            return;
        };
        if page.crash.borrow().is_some() {
            drop(page);
            // A page whose process stopped starts over.
            self.put_to_sleep(app, id);
            self.show_content(app);
            self.focus_content();
        } else if force {
            page.webview.reload_from_origin();
        } else {
            page.webview.reload();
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
            crate::note_text::markdown(&self.note.text) != node.text
        {
            crate::note_text::show(&self.note.text, &node.text);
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
        // Typed and pasted text takes the look of the note.
        crate::note_text::restyle(&self.note.text);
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
        let text = crate::note_text::markdown(&self.note.text);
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

    /// Change the look of the note's selected text or lines.
    pub fn format_note(&self, format: crate::note_text::Format) {
        if self.note.view.isHidden() {
            return;
        }
        self.ns.makeFirstResponder(Some(&self.note.text));
        crate::note_text::format(&self.note.text, format);
    }

    #[cfg(feature = "automation")]
    pub fn note_markdown_for_test(&self) -> String {
        crate::note_text::markdown(&self.note.text)
    }

    #[cfg(feature = "automation")]
    pub fn note_command_for_test(&self, command: &str) {
        self.ns.makeFirstResponder(Some(&self.note.text));
        let selector = objc2::runtime::Sel::register(&std::ffi::CString::new(command).unwrap());
        // SAFETY: The selector is a command that text views know.
        unsafe {
            objc2_app_kit::NSTextInputClient::doCommandBySelector(&*self.note.text, selector)
        };
    }

    /// What clicking the box at a character does.
    #[cfg(feature = "automation")]
    pub fn tick_note_for_test(&self, index: usize) {
        crate::note_text::toggle_todo(&self.note.text, index);
    }

    #[cfg(feature = "automation")]
    pub fn select_note_text_for_test(&self, from: usize, length: usize) {
        self.ns.makeFirstResponder(Some(&self.note.text));
        self.note.text.setSelectedRange(NSRange::new(from, length));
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
            place(self.content.frame()),
            self.is_sidebar_sliding(),
        )
    }

    /// The picture of a page, for the card of its row and its project, from this launch or
    /// an earlier one.
    pub fn picture_of(&self, id: NodeId) -> Option<Retained<objc2_app_kit::NSImage>> {
        if let Some(picture) = self.pictures.borrow().get(&id) {
            return Some(picture.clone());
        }
        let path = self.picture_path(id)?;
        let path = ui::string(path.to_str()?);
        let image = <objc2_app_kit::NSImage as objc2::AnyThread>::alloc();
        let picture = objc2_app_kit::NSImage::initWithContentsOfFile(image, &path)?;
        self.pictures.borrow_mut().insert(id, picture.clone());
        Some(picture)
    }

    fn picture_path(&self, id: NodeId) -> Option<std::path::PathBuf> {
        Some(self.picture_folder.as_ref()?.join(format!("{}.jpg", id.0)))
    }

    /// Keep a picture for later launches, as a JPEG file.
    fn save_picture(&self, id: NodeId, picture: &objc2_app_kit::NSImage) {
        let Some(path) = self.picture_path(id) else {
            return;
        };
        let data = picture
            .TIFFRepresentation()
            .and_then(|tiff| objc2_app_kit::NSBitmapImageRep::imageRepWithData(&tiff))
            .and_then(|bitmap| {
                // SAFETY: The dictionary of properties may be empty.
                unsafe {
                    bitmap.representationUsingType_properties(
                        objc2_app_kit::NSBitmapImageFileType::JPEG,
                        &objc2_foundation::NSDictionary::new(),
                    )
                }
            });
        if let Some(data) = data {
            if let Some(folder) = path.parent() {
                let _ = std::fs::create_dir_all(folder);
            }
            if let Err(error) = std::fs::write(&path, data.to_vec()) {
                log::warn!("Could not keep a picture of a page: {error}");
            }
        }
    }

    /// Keep a small picture of a page, as it stops showing.
    fn take_picture(self: &Rc<Self>, id: NodeId) {
        let Some(page) = self.page(id) else {
            return;
        };
        let mtm = self.ns.mtm();
        // SAFETY: These are plain property changes on a new configuration.
        let configuration = unsafe {
            let configuration = objc2_web_kit::WKSnapshotConfiguration::new(mtm);
            configuration.setSnapshotWidth(Some(&objc2_foundation::NSNumber::new_f64(
                crate::preview::PICTURE_WIDTH,
            )));
            configuration
        };
        let window = Rc::downgrade(self);
        let done = block2::RcBlock::new(
            move |image: *mut objc2_app_kit::NSImage, _: *mut objc2_foundation::NSError| {
                // SAFETY: WebKit passes an image or nothing.
                let image = unsafe { image.as_ref() };
                if let (Some(image), Some(window)) = (image, window.upgrade()) {
                    use objc2::Message;
                    window.pictures.borrow_mut().insert(id, image.retain());
                    window.project.picture_taken(id, image);
                    window.save_picture(id, image);
                }
            },
        );
        // SAFETY: The handler has the types WebKit calls it with.
        unsafe {
            page.webview
                .view()
                .takeSnapshotWithConfiguration_completionHandler(Some(&configuration), &done);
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
        match kind {
            // A new Tee shows the start page, whose field takes the address.
            NodeKind::Page => self.focus_content(),
            _ => {
                self.sidebar
                    .edit(app, self, id, EditKind::Name, Some(previous));
            },
        }
    }

    /// Where a new row goes that does not belong to a specific one: at the top of the current
    /// project, or of the sidebar if there is none.
    fn top_of_project(&self, app: &App) -> Place {
        Place {
            index: 0,
            ..self.end_of_project(app)
        }
    }

    /// Where a new Tee goes: at the bottom of the current project, or of the sidebar if there is
    /// none.
    fn end_of_project(&self, _app: &App) -> Place {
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
            index: usize::MAX,
        }
    }

    /// Show the walkthrough of the first start over the page, unless it was done.
    pub fn show_welcome(self: &Rc<Self>, app: &App) {
        if self.is_private || app.settings().welcomed || self.welcome.borrow().is_some() {
            return;
        }
        let welcome = crate::welcome::Welcome::new(self, app.mtm);
        if let Some(content) = unsafe { self.start.view.superview() } {
            content.addSubview(&welcome.view);
        }
        *self.welcome.borrow_mut() = Some(welcome.clone());
        self.place_content(self.content.frame().size);
        welcome.show_step(app, 0);
    }

    /// Show a step of the walkthrough, or end it when there is none such.
    #[cfg(feature = "automation")]
    pub fn welcome_step_for_test(self: &Rc<Self>, app: &App, step: usize) {
        let welcome = self.welcome.borrow().clone();
        match welcome {
            Some(welcome) if step < 5 => welcome.show_step(app, step),
            Some(_) => {
                app.change_settings(|settings| settings.welcomed = true);
                self.end_welcome(app);
            },
            None => println!("no walkthrough"),
        }
    }

    /// The walkthrough is over: show the start page in a window without Tees chosen.
    pub fn end_welcome(self: &Rc<Self>, app: &App) {
        if let Some(welcome) = self.welcome.take() {
            welcome.view.removeFromSuperview();
        }
        self.selected.set(None);
        self.refresh(app);
        self.sidebar.show_selection(app, self);
        self.show_content(app);
        self.focus_content();
    }

    /// Go where the start page was asked to: in the Tee that shows it, if that has no address
    /// yet, else in a new one.
    pub fn go_from_start(self: &Rc<Self>, app: &App, input: &str) {
        let empty = self.selected.get().filter(|id| {
            self.library
                .borrow()
                .tree()
                .get(*id)
                .is_some_and(|node| node.kind == NodeKind::Page && node.url.is_empty())
        });
        match empty {
            Some(id) => {
                self.go(app, id, input);
                // The address the sidebar was waiting for has come from the start page.
                self.sidebar.finish_editing(app, self, false);
            },
            None => {
                let engine = SearchEngine::named(&app.library.borrow().settings().search_engine);
                if let Some(url) = parse_address(input, &engine) {
                    self.open_new(app, url.as_str());
                }
            },
        }
        self.focus_content();
    }

    /// Open an address in a new row.
    pub fn open_new(self: &Rc<Self>, app: &App, url: &str) {
        let Ok(url) = Url::parse(url) else {
            return;
        };
        let place = self.end_of_project(app);
        if let Ok(id) = self.edit(app, |library| library.add(Node::page(url), place)) {
            self.select(app, id);
            self.focus_content();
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

    /// Leave the warning about a site that has no secure connection: go on to the site, which
    /// is then loaded over plain `http` until T-Shirt quits, or go back to the page before.
    pub fn leave_insecure(self: &Rc<Self>, app: &App, go_on: bool) {
        let Some(page) = self.current_page() else {
            return;
        };
        let Some(url) = page.insecure.take() else {
            return;
        };
        match go_on {
            true => {
                if let Some(host) = url.host_str() {
                    crate::engine::allow_insecure(host);
                }
                page.webview.load(url);
            },
            // The page that was there before is still there, unless there was none.
            false if page.has_content.get() => {},
            false if page.webview.can_go_back() => page.webview.go_back(),
            // A Tee that only had this site goes away.
            false => {
                drop(page);
                self.perform(app, Command::Delete);
                return;
            },
        }
        self.show_content(app);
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
/// The system's dark or light look, or none to follow what a view is in.
fn appearance(is_dark: Option<bool>) -> Option<Retained<objc2_app_kit::NSAppearance>> {
    // SAFETY: The names are constants of AppKit.
    objc2_app_kit::NSAppearance::appearanceNamed(unsafe {
        match is_dark? {
            true => objc2_app_kit::NSAppearanceNameDarkAqua,
            false => objc2_app_kit::NSAppearanceNameAqua,
        }
    })
}

/// A view filled with the theme's background.
fn theme_fill(mtm: MainThreadMarker) -> Retained<objc2_app_kit::NSBox> {
    let fill = objc2_app_kit::NSBox::new(mtm);
    fill.setBoxType(objc2_app_kit::NSBoxType::Custom);
    fill.setBorderWidth(0.0);
    fill.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
    fill.setFillColor(&crate::theme::background());
    fill.setHidden(true);
    fill
}

/// Draw a view and everything in it again, for colors that changed.
fn redraw(view: &objc2_app_kit::NSView) {
    view.setNeedsDisplay(true);
    for inside in view.subviews() {
        redraw(&inside);
    }
}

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
        // The theme's colors, since a theme can put the note on a background of its own.
        title.setTextColor(Some(&crate::theme::display()));
        // SAFETY: The constant is always there, and the value is a color, as it asks for.
        let placeholder = unsafe {
            objc2_foundation::NSAttributedString::new_with_attributes(
                ns_string!("Untitled Note"),
                &objc2_foundation::NSDictionary::<
                    objc2_foundation::NSString,
                    objc2::runtime::AnyObject,
                >::from_slices::<objc2_foundation::NSString>(
                    &[objc2_app_kit::NSForegroundColorAttributeName],
                    &[&*crate::theme::secondary() as &objc2::runtime::AnyObject],
                ),
            )
        };
        title.setPlaceholderAttributedString(Some(&placeholder));

        let scroll = NSTextView::scrollableTextView(mtm);
        let text = scroll
            .documentView()
            .and_then(|view| view.downcast::<NSTextView>().ok())
            .expect("This is what the method is for");
        scroll.setDrawsBackground(false);
        text.setDrawsBackground(false);
        // Bold, italic and struck-out text, bullets and to-dos: see `note_text`.
        text.setRichText(true);
        text.setImportsGraphics(false);
        text.setUsesFontPanel(false);
        text.setAllowsUndo(true);
        // A to-do's box is a link, which looks like the rest of the text.
        // SAFETY: The constants are always there, and the values have the types they ask for.
        unsafe {
            let attributes = objc2_foundation::NSDictionary::<
                objc2_foundation::NSString,
                objc2::runtime::AnyObject,
            >::from_slices::<objc2_foundation::NSString>(
                &[
                    objc2_app_kit::NSForegroundColorAttributeName,
                    objc2_app_kit::NSCursorAttributeName,
                ],
                &[
                    &*crate::theme::foreground() as &objc2::runtime::AnyObject,
                    &*objc2_app_kit::NSCursor::pointingHandCursor(),
                ],
            );
            text.setLinkTextAttributes(Some(&attributes));
        }
        text.setFont(Some(&crate::ui::font(15.0, 0.0)));
        text.setTextColor(Some(&crate::theme::foreground()));
        text.setInsertionPointColor(Some(&crate::theme::foreground()));
        text.setAutomaticQuoteSubstitutionEnabled(false);
        text.setAutomaticDashSubstitutionEnabled(false);
        text.setSelectedRange(NSRange::new(0, 0));
        view.addSubview(&title);
        view.addSubview(&scroll);
        // Buttons for the look of the text, on the title's line, at the right of the text.
        use crate::note_text::Format;
        let buttons: Vec<_> = [
            (Format::Bold, "bold", "Bold  ⌘B"),
            (Format::Italic, "italic", "Italic  ⌘I"),
            (Format::Strike, "strikethrough", "Strikethrough  ⇧⌘X"),
            (Format::Bullet, "list.bullet", "Bulleted List  ⇧⌘8"),
            (Format::Todo, "checklist", "Checklist  ⇧⌘9"),
        ]
        .into_iter()
        .map(|(format, symbol, help)| {
            let button = ui::icon_button(symbol, help, mtm, move |sender| {
                let ns_window = sender
                    .downcast_ref::<objc2_app_kit::NSView>()
                    .and_then(|view| view.window());
                defer(move |app| {
                    if let Some(window) = ns_window.and_then(|ns| app.window_for(&ns)) {
                        window.format_note(format);
                    }
                });
            });
            view.addSubview(&button);
            button
        })
        .collect();
        view.setHidden(true);
        {
            let (title, scroll) = (title.clone(), scroll.clone());
            view.set_layout(move |view| {
                let size = view.frame().size;
                let width = (size.width - 80.0).min(720.0);
                let left = (size.width - width) / 2.0;
                let mut right = left + width;
                for button in buttons.iter().rev() {
                    right -= 26.0;
                    button.setFrame(rect(right, 54.0, 24.0, 24.0));
                }
                title.setFrame(rect(left, 48.0, right - left - 12.0, 36.0));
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
