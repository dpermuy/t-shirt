/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The state that all windows share.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use linktree::{Library, LibraryError, NodeId, Settings, Store, WindowState};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSApplicationTerminateReply, NSMenuItem, NSWindow,
};
use objc2_foundation::{NSArray, NSNotification, NSObject, NSObjectProtocol, NSURL};
use servo::{
    Opts, Preferences, Servo, ServoBuilder, UserContentManager, UserScript, UserStyleSheet,
};

use crate::delegate::Delegate;
use crate::downloads::Downloads;
use crate::icons::Icons;
use crate::run_loop::{Waker, defer};
use crate::window::BrowserWindow;
use crate::{menu, ui};

/// Features that Servo leaves off by default, but that everyday websites rely on.
const ENABLED_FEATURES: &[&str] = &[
    "dom_async_clipboard_enabled",
    "dom_entries_api_enabled",
    "dom_exec_command_enabled",
    "dom_fontface_enabled",
    "dom_indexeddb_enabled",
    "dom_intersection_observer_enabled",
    "dom_notification_enabled",
    "dom_media_source_enabled",
    "dom_offscreen_canvas_enabled",
    "dom_permissions_enabled",
    "dom_sanitizer_enabled",
    "dom_storage_manager_api_enabled",
    "dom_webgl2_enabled",
    "downloads_enabled",
    "layout_css_aspect_ratio_enabled",
    "layout_css_backdrop_filter_enabled",
    "layout_css_columns_enabled",
    "layout_css_container_queries_enabled",
    "layout_css_font_variations_enabled",
    "layout_css_has_selector_enabled",
    "layout_css_writing_mode_enabled",
];

/// Styles that pages can override. Servo takes the dark mode of the system for a wish of every page
/// that does not say otherwise, but then pages without any colors get light text on white.
const DEFAULT_STYLES: &str = ":root { color-scheme: light }";

/// How often cookies are saved, in seconds.
const SAVE_INTERVAL: f64 = 60.0;

thread_local! {
    static APP: OnceCell<Rc<App>> = const { OnceCell::new() };
}

pub struct App {
    pub mtm: MainThreadMarker,
    pub library: Rc<RefCell<Library>>,
    pub icons: Icons,
    pub downloads: Downloads,
    pub delegate: Rc<Delegate>,
    windows: RefCell<Vec<Rc<BrowserWindow>>>,
    /// Started when the first page is opened, so that the sidebar does not have to wait for it.
    servo: RefCell<Option<Servo>>,
    /// Set together with `servo`.
    user_content: RefCell<Option<Rc<UserContentManager>>>,
    pub data_directory: PathBuf,
    /// Goes up whenever a page is shown, to find the one that was used the longest ago.
    clock: Cell<u64>,
    /// Windows that belong to the app instead of showing the tree: settings and import.
    pub panels: RefCell<Vec<(&'static str, Retained<NSWindow>)>>,
}

impl App {
    pub fn get() -> Option<Rc<App>> {
        APP.with(|app| app.get().cloned())
    }

    pub fn tick_clock(&self) -> u64 {
        self.clock.set(self.clock.get() + 1);
        self.clock.get()
    }

    pub fn servo(&self) -> Servo {
        self.servo
            .borrow_mut()
            .get_or_insert_with(|| {
                let mut preferences = Preferences::default();
                for feature in ENABLED_FEATURES {
                    preferences.set_value(feature, servo::PrefValue::Bool(true));
                }
                // This lets tests crash a page on purpose.
                preferences.dom_servo_helpers_enabled = cfg!(feature = "automation");
                let opts = Opts {
                    storage_directory: Some(self.data_directory.join("Profile")),
                    cache_directory: Some(self.data_directory.join("Cache")),
                    // Show a message in place of a page that crashes, and keep everything else.
                    hard_fail: false,
                    ..Default::default()
                };
                let servo = ServoBuilder::default()
                    .opts(opts)
                    .preferences(preferences)
                    .event_loop_waker(Box::new(Waker))
                    .build();
                servo.set_delegate(self.delegate.clone());
                // Besides printing messages, this is how Servo finds out that a page crashed.
                servo.setup_logging();
                save_regularly(self.mtm);
                let styles = UserStyleSheet::new(
                    DEFAULT_STYLES.to_owned(),
                    url::Url::parse("about:blank").expect("This is an address"),
                );
                let content = UserContentManager::new(&servo);
                content.add_stylesheet(Rc::new(styles));
                // Servo has no Web Animations yet; this keeps sites that use them working.
                content.add_script(Rc::new(UserScript::new(ANIMATE_SCRIPT.to_owned(), None)));
                content.add_script(Rc::new(UserScript::new(
                    crate::passwords::SCRIPT.to_owned(),
                    None,
                )));
                *self.user_content.borrow_mut() = Some(Rc::new(content));
                servo
            })
            .clone()
    }

    pub fn user_content(&self) -> Option<Rc<UserContentManager>> {
        self.user_content.borrow().clone()
    }

    pub fn spin_servo(&self) {
        let servo = self.servo.borrow().clone();
        if let Some(servo) = servo {
            servo.spin_event_loop();
        }
    }

    pub fn windows(&self) -> Vec<Rc<BrowserWindow>> {
        self.windows.borrow().clone()
    }

    pub fn window_for(&self, ns_window: &NSWindow) -> Option<Rc<BrowserWindow>> {
        self.windows()
            .into_iter()
            .find(|window| std::ptr::eq(&*window.ns, ns_window))
    }

    /// The window that commands apply to.
    pub fn front_window(&self) -> Option<Rc<BrowserWindow>> {
        let app = NSApplication::sharedApplication(self.mtm);
        app.keyWindow()
            .or_else(|| app.mainWindow())
            .and_then(|window| self.window_for(&window))
            .or_else(|| self.windows().into_iter().next_back())
    }

    pub fn open_window(&self, state: WindowState) -> Rc<BrowserWindow> {
        self.open_window_with(state, self.library.clone(), false)
    }

    /// Open a window that keeps nothing: its Tees are in a library of its own that is not saved,
    /// and its pages are private.
    pub fn open_private_window(&self) -> Rc<BrowserWindow> {
        let library = Library::in_memory().expect("A library in memory can always be made");
        let library = Rc::new(RefCell::new(library));
        library.borrow_mut().set_settings(self.settings());
        let place = linktree::Place {
            parent: None,
            index: 0,
        };
        let first = library
            .borrow_mut()
            .add(linktree::Node::new(linktree::NodeKind::Page), place);
        let state = WindowState {
            selected: first.ok(),
            ..WindowState::default()
        };
        let window = self.open_window_with(state, library, true);
        if let Some(id) = window.selected_id() {
            window.edit_address(self, id);
        }
        window
    }

    fn open_window_with(
        &self,
        state: WindowState,
        library: Rc<RefCell<Library>>,
        is_private: bool,
    ) -> Rc<BrowserWindow> {
        let window = BrowserWindow::new(self, state, library, is_private);
        self.windows.borrow_mut().push(window.clone());
        match cfg!(feature = "automation") {
            true => window.ns.orderBack(None),
            false => window.ns.makeKeyAndOrderFront(None),
        }
        window.start(self);
        window
    }

    pub fn window_closed(&self, window: &BrowserWindow) {
        window.save_note(self);
        // The last window is what the app opens with the next time.
        self.save_windows();
        self.windows
            .borrow_mut()
            .retain(|other| !std::ptr::eq(&**other, window));
        window.close_pages();
    }

    pub fn paint_windows(&self) {
        for window in self.windows() {
            window.paint_if_needed();
        }
    }

    /// Change the library, and update every window.
    pub fn edit<T>(&self, change: impl FnOnce(&mut Library) -> T) -> T {
        let result = change(&mut self.library.borrow_mut());
        self.report_library_error();
        for window in self.windows() {
            window.refresh(self);
        }
        result
    }

    fn report_library_error(&self) {
        let Some(error) = self.library.borrow_mut().take_error() else {
            return;
        };
        log::error!("Could not save: {error}");
        let mtm = self.mtm;
        defer(move |app| {
            let window = app.front_window();
            ui::alert(
                window.as_ref().map(|window| &*window.ns),
                "Your latest changes are not saved yet",
                &format!("{error}\n\nT-Shirt will try again with the next change."),
                &["OK"],
                None,
                mtm,
                |_| {},
            );
        });
    }

    pub fn settings(&self) -> Settings {
        self.library.borrow().settings().clone()
    }

    pub fn change_settings(&self, change: impl FnOnce(&mut Settings)) {
        let mut settings = self.settings();
        change(&mut settings);
        self.edit(|library| library.set_settings(settings));
        menu::install(self);
        for window in self.windows() {
            window.apply_settings(self);
        }
    }

    /// Do something with the parts of the saved file that are not in the tree.
    pub fn with_store<T: Default>(
        &self,
        action: impl FnOnce(&Store) -> Result<T, LibraryError>,
    ) -> T {
        action(self.library.borrow().store()).unwrap_or_else(|error| {
            log::error!("Could not use the library: {error}");
            T::default()
        })
    }

    pub fn save_windows(&self) {
        // Private windows are not opened again.
        let states: Vec<_> = self
            .windows()
            .iter()
            .filter(|window| !window.is_private)
            .map(|window| window.state(self))
            .collect();
        if !states.is_empty() {
            self.with_store(|store| store.set_value("windows", &states));
        }
    }

    /// Put the pages that were used the longest ago to sleep.
    pub fn limit_awake_pages(&self) {
        let limit = self.library.borrow().settings().awake_pages;
        let mut hidden: Vec<_> = self
            .windows()
            .into_iter()
            .flat_map(|window| {
                let pages = window.hidden_pages();
                pages
                    .into_iter()
                    .map(move |(id, last_used)| (last_used, window.clone(), id))
            })
            .collect();
        hidden.sort_by_key(|(last_used, ..)| std::cmp::Reverse(*last_used));
        for (_, window, id) in hidden.into_iter().skip(limit) {
            window.put_to_sleep(self, id);
        }
    }

    pub fn put_to_sleep(&self, id: NodeId) {
        for window in self.windows() {
            window.put_to_sleep(self, id);
        }
    }

    /// Open addresses that come from other apps.
    fn open_urls(&self, urls: Vec<String>) {
        let window = match self.front_window() {
            Some(window) => window,
            None => self.open_window(self.saved_windows().pop().unwrap_or_default()),
        };
        for url in urls {
            window.open_new(self, &url);
        }
        window.ns.makeKeyAndOrderFront(None);
    }

    /// ⌘W closes the settings and import windows, as they have no Tees to delete.
    pub fn close_panel_window(&self) -> bool {
        let key_window = NSApplication::sharedApplication(self.mtm).keyWindow();
        match key_window.filter(|window| self.window_for(window).is_none()) {
            Some(window) => {
                window.performClose(None);
                true
            },
            None => false,
        }
    }

    /// Show the settings or import window, which is made the first time.
    pub fn show_panel_window(
        &self,
        name: &'static str,
        create: impl FnOnce() -> Retained<NSWindow>,
    ) {
        let existing = self
            .panels
            .borrow()
            .iter()
            .find(|(other, _)| *other == name)
            .map(|(_, window)| window.clone());
        let window = existing.unwrap_or_else(|| {
            let window = create();
            window.center();
            self.panels.borrow_mut().push((name, window.clone()));
            window
        });
        window.makeKeyAndOrderFront(None);
    }

    fn saved_windows(&self) -> Vec<WindowState> {
        self.with_store(|store| Ok(store.value("windows")?.unwrap_or_default()))
    }

    fn shut_down(&self) {
        for window in self.windows() {
            window.finish_editing(self);
        }
        self.save_windows();
        for window in self.windows() {
            window.close_pages();
        }
        self.windows.borrow_mut().clear();
        // Servo writes cookies and the like when the last reference to it goes away.
        self.user_content.borrow_mut().take();
        let servo = self.servo.borrow_mut().take();
        drop(servo);
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this does not implement `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSAppController"]
    #[ivars = RefCell<Vec<String>>]
    pub struct AppController;

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for AppController {}

    // SAFETY: The methods have the right signatures.
    unsafe impl NSApplicationDelegate for AppController {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _: &NSNotification) {
            start(self.mtm());
            let urls = self.ivars().take();
            if let Some(app) = App::get().filter(|_| !urls.is_empty()) {
                app.open_urls(urls);
            }
        }

        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, _: &NSApplication, urls: &NSArray<NSURL>) {
            let urls = urls
                .iter()
                .filter_map(|url| Some(url.absoluteString()?.to_string()))
                .collect();
            match App::get() {
                Some(app) => app.open_urls(urls),
                // This happens when a link is what launches the app.
                None => self.ivars().borrow_mut().extend(urls),
            }
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, _: &NSApplication, has_visible_windows: bool) -> bool {
            self.should_handle_reopen_(has_visible_windows)
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_terminate_after_last_window(&self, _: &NSApplication) -> bool {
            false
        }

        #[unsafe(method(applicationSupportsSecureRestorableState:))]
        fn supports_secure_restorable_state(&self, _: &NSApplication) -> bool {
            true
        }

        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _: &NSApplication) -> NSApplicationTerminateReply {
            let Some(app) = App::get().filter(|app| app.downloads.is_busy()) else {
                return NSApplicationTerminateReply::TerminateNow;
            };
            ui::alert(
                app.front_window().as_ref().map(|window| &*window.ns),
                "Quit and cancel your downloads?",
                "Some files are still being downloaded.",
                &["Quit", "Cancel"],
                None,
                self.mtm(),
                |button| {
                    let app = NSApplication::sharedApplication(
                        MainThreadMarker::new().expect("Alerts are on the main thread"),
                    );
                    app.replyToApplicationShouldTerminate(button == 0);
                },
            );
            NSApplicationTerminateReply::TerminateLater
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _: &NSNotification) {
            if let Some(app) = App::get() {
                app.shut_down();
            }
        }
    }

    impl AppController {
        #[unsafe(method(performCommand:))]
        fn perform_command(&self, item: &NSMenuItem) {
            if let Some(app) = App::get() {
                menu::perform(&app, item.tag());
            }
        }

        #[unsafe(method(showAbout:))]
        fn show_about(&self, _: Option<&AnyObject>) {
            crate::updater::show_about(self.mtm());
        }

        #[unsafe(method(importBookmarks:))]
        fn import_bookmarks(&self, item: &NSMenuItem) {
            crate::bookmark_import::import(item.tag().max(0) as usize);
        }

        #[unsafe(method(checkForUpdates:))]
        fn check_for_updates(&self, _: Option<&AnyObject>) {
            crate::updater::check(true);
        }

        #[unsafe(method(validateMenuItem:))]
        fn validate_menu_item(&self, item: &NSMenuItem) -> bool {
            App::get().is_some_and(|app| menu::validate(&app, item))
        }
    }
);

pub fn run() {
    use_bundled_gstreamer();
    report_panics();
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .expect("Nothing else sets up cryptography");

    let mtm = MainThreadMarker::new().expect("This is the main thread");
    let ns_app = NSApplication::sharedApplication(mtm);
    ns_app.setActivationPolicy(match cfg!(feature = "automation") {
        true => NSApplicationActivationPolicy::Accessory,
        false => NSApplicationActivationPolicy::Regular,
    });
    let controller = AppController::alloc(mtm).set_ivars(RefCell::default());
    // SAFETY: This is the right signature for `init`.
    let controller: Retained<AppController> = unsafe { msg_send![super(controller), init] };
    ns_app.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    ns_app.run();
}

/// Keep GStreamer to the plugins inside the app, which Servo loads itself, instead of whatever
/// is installed on this Mac.
fn use_bundled_gstreamer() {
    let registry = dirs::cache_dir().map(|caches| caches.join("T-Shirt/gstreamer-registry.bin"));
    let settings = [
        ("GST_PLUGIN_SYSTEM_PATH_1_0", Some(PathBuf::new())),
        ("GST_PLUGIN_PATH_1_0", Some(PathBuf::new())),
        ("GST_REGISTRY_1_0", registry),
        // Looking at plugins in a separate process needs a helper that the app does not have.
        ("GST_REGISTRY_FORK", Some(PathBuf::from("no"))),
    ];
    for (name, value) in settings {
        if let Some(value) = value.filter(|_| std::env::var_os(name).is_none()) {
            // SAFETY: No other thread exists yet, so nothing else reads the environment.
            unsafe { std::env::set_var(name, value) };
        }
    }
}

/// Tell Servo about panics in its threads, so that it can give up on the page that is affected.
fn report_panics() {
    std::panic::set_hook(Box::new(|info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&'static str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("Unknown problem");
        let place = info
            .location()
            .map(|location| format!(" ({}:{})", location.file(), location.line()))
            .unwrap_or_default();
        eprintln!("{message}{place}");
        log::error!("{message}");
    }));
}

/// Do not sign the user out of everything if the app crashes.
fn save_regularly(_: MainThreadMarker) {
    let save = block2::RcBlock::new(|_| {
        let servo = App::get().and_then(|app| app.servo.borrow().clone());
        if let Some(servo) = servo {
            servo.network_manager().save_state();
        }
    });
    // SAFETY: The block stays on the main thread, as that is where the timer is added.
    let timer = unsafe {
        objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_repeats_block(
            SAVE_INTERVAL,
            true,
            &save,
        )
    };
    // Let the system choose the moment, to save power.
    timer.setTolerance(SAVE_INTERVAL / 4.0);
}

/// A stand-in for `Element.animate()`, which Servo does not have yet.
const ANIMATE_SCRIPT: &str = include_str!("animate.js");

/// Where everything is kept. Tests use a directory of their own.
fn data_directory() -> PathBuf {
    if let Some(directory) = std::env::var_os("T_SHIRT_DATA") {
        return directory.into();
    }
    dirs::data_dir()
        .expect("Every user has a Library folder")
        .join("T-Shirt")
}

fn start(mtm: MainThreadMarker) {
    let directory = data_directory();
    if let Err(error) = create_private_directory(&directory) {
        log::error!("Could not create {}: {error}", directory.display());
    }
    let Some(library) = open_library(directory.join("Tees.sqlite"), mtm) else {
        NSApplication::sharedApplication(mtm).terminate(None);
        return;
    };
    let app = Rc::new(App {
        mtm,
        library: Rc::new(RefCell::new(library)),
        icons: Icons::new(directory.join("Icons")),
        downloads: Downloads::default(),
        delegate: Rc::new(Delegate),
        windows: RefCell::default(),
        servo: RefCell::default(),
        user_content: RefCell::default(),
        data_directory: directory,
        clock: Cell::default(),
        panels: RefCell::default(),
    });
    let _ = APP.with(|cell| cell.set(app.clone()));
    menu::install(&app);
    menu::watch_option_shortcuts(&app);

    let mut windows = app.saved_windows();
    if windows.is_empty() {
        windows.push(WindowState::default());
    }
    for state in windows {
        app.open_window(state);
    }
    crate::media::start();
    crate::updater::start();
    crate::ad_blocker::start(&app);
    // Tests run while somebody uses the Mac, so they stay in the background.
    if !cfg!(feature = "automation") {
        #[allow(deprecated)] // The replacement does nothing when launched from a terminal.
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    }
    #[cfg(feature = "automation")]
    crate::automation::start();
}

/// Cookies and the like are nobody else's business.
fn create_private_directory(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

/// Open the saved tree. If that is not possible, let the user decide between leaving it alone
/// and starting over with a new one. The old file is kept either way.
fn open_library(path: PathBuf, mtm: MainThreadMarker) -> Option<Library> {
    let error = match Library::open(&path) {
        Ok(library) => return Some(library),
        Err(error) => error,
    };
    log::error!("Could not open {}: {error}", path.display());
    let can_start_over = error == LibraryError::Damaged;
    let (message, buttons): (_, &[_]) = match can_start_over {
        true => (
            "You can quit and look for a backup, or start with an empty sidebar. The damaged \
             file will be kept next to the new one.",
            &["Quit", "Start Over"],
        ),
        false => ("Nothing was changed.", &["Quit"]),
    };
    let choice = Rc::new(Cell::new(0));
    let chosen = choice.clone();
    ui::alert(
        None,
        &error.to_string(),
        message,
        buttons,
        None,
        mtm,
        move |button| {
            chosen.set(button);
        },
    );
    if !can_start_over || choice.get() != 1 {
        return None;
    }
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs());
    for extension in ["sqlite", "sqlite-wal", "sqlite-shm"] {
        let file = path.with_extension(extension);
        if file.exists() {
            let copy = path.with_file_name(format!("Damaged Tees {time}.{extension}"));
            std::fs::rename(&file, copy).ok()?;
        }
    }
    Library::open(&path).ok()
}

/// The parts of the methods above that return early, which the macro does not allow.
impl AppController {
    fn should_handle_reopen_(&self, has_visible_windows: bool) -> bool {
        if let Some(app) = App::get().filter(|app| app.windows.borrow().is_empty()) {
            app.open_window(app.saved_windows().pop().unwrap_or_default());
            return false;
        }
        !has_visible_windows
    }
}
