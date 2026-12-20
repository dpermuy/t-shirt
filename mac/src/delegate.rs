/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! What Servo tells the app. Everything is put off until Servo is done, see [`crate::run_loop`].

use std::rc::Rc;

use linktree::{LinkDecision, Node, NodeId, NodeKind, Place, decide_link, may_navigate};
use servo::{
    AuthenticationRequest, CreateNewWebViewRequest, Cursor, Download, EmbedderControl,
    EmbedderControlId, LoadStatus, MediaSessionEvent, NavigationRequest, NavigationSource,
    PermissionRequest, ScreenGeometry, ServoDelegate, ServoError, WebResourceLoad,
    WebResourceResponse, WebView, WebViewDelegate,
};
use url::Url;

use crate::app::App;
use crate::controls;
use crate::page::{Page, Playback};
use crate::run_loop::defer;
use crate::window::BrowserWindow;

pub struct Delegate;

impl ServoDelegate for Delegate {
    fn notify_error(&self, error: ServoError) {
        log::error!("Servo: {error:?}");
    }
}

/// Run something with the window, row and page of a [`WebView`], if it is still open by then.
fn with_page(
    webview: WebView,
    action: impl FnOnce(&App, &Rc<BrowserWindow>, NodeId, &Rc<Page>) + 'static,
) {
    let id = webview.id();
    // The page must be able to close before the task runs.
    drop(webview);
    defer(move |app| {
        let found = app.windows().into_iter().find_map(|window| {
            let (node, page) = window.page_of(id)?;
            Some((window, node, page))
        });
        if let Some((window, node, page)) = found {
            action(app, &window, node, &page);
        }
    });
}

impl WebViewDelegate for Delegate {
    fn show_console_message(
        &self,
        webview: WebView,
        level: servo::ConsoleLogLevel,
        message: String,
    ) {
        if let Some(report) = linktree::logins::LoginReport::from_console_message(&message) {
            with_page(webview, move |app, window, _, page| {
                crate::passwords::offer_to_save(app, window, page, report);
            });
            return;
        }
        // Tests of the automation build read what pages log.
        if cfg!(feature = "automation") {
            eprintln!("console {level:?}: {message}");
        }
    }

    fn screen_geometry(&self, webview: WebView) -> Option<ScreenGeometry> {
        App::get()?
            .windows()
            .into_iter()
            .find(|window| window.page_of(webview.id()).is_some())?
            .screen_geometry()
    }

    fn notify_new_frame_ready(&self, webview: WebView) {
        let app = App::get();
        for window in app.iter().flat_map(|app| app.windows()) {
            if window.page_of(webview.id()).is_some() {
                window.needs_paint.set(true);
            }
        }
        crate::run_loop::wake();
    }

    fn notify_url_changed(&self, webview: WebView, url: Url) {
        with_page(webview, move |app, window, node, _| {
            if url.as_str() != "about:blank" {
                window.edit(app, |library| {
                    library.update(node, |node| node.url = url.into())
                });
            }
        });
    }

    fn notify_page_title_changed(&self, webview: WebView, title: Option<String>) {
        with_page(webview, move |app, window, node, page| {
            // Pages have no title while they load or after they crash. The last one is still the
            // best name for the row then.
            let title = title.unwrap_or_default().trim().to_owned();
            if title.is_empty() {
                return;
            }
            window.edit(app, |library| {
                library.update(node, |node| node.title = title.clone())
            });
            if let Some(url) = page.webview.url() &&
                !window.is_private
            {
                record_visit(app, &url, &title);
            }
        });
    }

    fn notify_favicon_changed(&self, webview: WebView) {
        with_page(webview, |app, _, _, page| {
            if let (Some(url), Some(image)) = (page.webview.url(), page.webview.favicon()) {
                app.icons.add(&url, &image);
            }
            for window in app.windows() {
                window.refresh(app);
            }
        });
    }

    fn load_web_resource(&self, webview: WebView, load: WebResourceLoad) {
        let Some(app) = App::get() else {
            return;
        };
        if !crate::ad_blocker::blocks(&app, &webview, &load.request) {
            return;
        }
        // An empty answer rather than an error: pages that notice errors load themselves again
        // to show their ads after all.
        let (content_type, body) = crate::ad_blocker::stand_in(load.request.destination.as_str());
        let url = load.request.url.clone().into_url();
        let mut headers = http::HeaderMap::new();
        headers.insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static(content_type),
        );
        let mut response = load.intercept(WebResourceResponse::new(url).headers(headers));
        if !body.is_empty() {
            response.send_body_data(body.to_vec());
        }
        response.finish();
        defer(move |app| {
            if let Some((window, page)) = app.windows().into_iter().find_map(|window| {
                let (_, page) = window.page_of(webview.id())?;
                Some((window, page))
            }) {
                page.blocked.set(page.blocked.get() + 1);
                window.update_shield(app);
            }
        });
    }

    fn notify_load_status_changed(&self, webview: WebView, status: LoadStatus) {
        with_page(webview, move |app, window, node, page| {
            if status == LoadStatus::Started {
                page.blocked.set(0);
            }
            if status == LoadStatus::HeadParsed {
                crate::zoom::apply(app, &page.webview);
            }
            if status == LoadStatus::HeadParsed &&
                let Some(script) = crate::ad_blocker::hiding_script(app, &page.webview)
            {
                page.webview.evaluate_javascript(script, |_| {});
            }
            if status == LoadStatus::Complete && !window.is_private {
                crate::passwords::fill(app, page);
            }
            page.is_loading.set(matches!(
                status,
                LoadStatus::Started | LoadStatus::HeadParsed
            ));
            // Media of the page that was there before stopped without saying so.
            if status == LoadStatus::Started && page.playback.get() != Playback::None {
                page.playback.set(Playback::None);
                *page.metadata.borrow_mut() = None;
                crate::media::forget(page.webview.id());
                window.sidebar.update_row(app, window, node);
            }
            let url = page.webview.url();
            let is_blank = url.as_ref().is_none_or(|url| url.as_str() == "about:blank");
            if status != LoadStatus::Started && !is_blank {
                page.has_content.set(true);
            }
            if status == LoadStatus::Complete &&
                let Some(url) = url
            {
                let title = page.webview.page_title().unwrap_or_default();
                let title = title.trim().to_owned();
                if !window.is_private {
                    record_visit(app, &url, &title);
                }
                if page.crash.borrow().is_none() {
                    window.edit(app, |library| {
                        library.update(node, |node| node.title = title)
                    });
                }
            }
            window.refresh(app);
            window.update_shield(app);
        });
    }

    fn notify_history_changed(&self, webview: WebView, _: Vec<Url>, _: usize) {
        with_page(webview, |app, window, _, _| window.refresh(app));
    }

    fn notify_cursor_changed(&self, webview: WebView, cursor: Cursor) {
        with_page(webview, move |_, window, node, _| {
            if window.selected.get() == Some(node) {
                window.page_view.set_cursor(&cursor);
            }
        });
    }

    fn notify_closed(&self, webview: WebView) {
        // A page closed itself, which only pages opened by a script can do.
        with_page(webview, |app, window, node, _| {
            let parent = app
                .library
                .borrow()
                .tree()
                .get(node)
                .and_then(|node| node.parent);
            let was_selected = window.selected.get() == Some(node);
            if window
                .edit(app, |library| library.delete_alone(node))
                .is_err()
            {
                window.put_to_sleep(app, node);
            }
            if let Some(parent) = parent.filter(|_| was_selected) {
                window.select(app, parent);
            }
        });
    }

    fn notify_crashed(&self, webview: WebView, reason: String, backtrace: Option<String>) {
        let url = webview.url().map(|url| url.to_string()).unwrap_or_default();
        with_page(webview, move |app, window, _, page| {
            log::error!("A page crashed: {reason}");
            record_crash(app, &url, &reason, backtrace.as_deref());
            *page.crash.borrow_mut() = Some(reason);
            window.show_content(app);
        });
    }

    fn notify_media_session_event(&self, webview: WebView, event: MediaSessionEvent) {
        with_page(webview, move |app, window, node, page| {
            match event {
                MediaSessionEvent::PlaybackStateChange(state) => {
                    page.playback.set(state.into());
                    window.sidebar.update_row(app, window, node);
                },
                MediaSessionEvent::SetMetadata(metadata) => {
                    *page.metadata.borrow_mut() = Some(metadata);
                },
                MediaSessionEvent::SetPositionState(_) => return,
            }
            let library = window.library.borrow();
            if let Some(node) = library.tree().get(node) {
                crate::media::changed(node, page);
            }
        });
    }

    fn notify_fullscreen_state_changed(&self, webview: WebView, is_fullscreen: bool) {
        with_page(webview, move |app, window, _, _| {
            window.set_page_fullscreen(app, is_fullscreen);
        });
    }

    fn request_navigation(&self, webview: WebView, request: NavigationRequest) {
        with_page(webview, move |app, window, node, page| {
            handle_navigation(app, window, node, page, request);
        });
    }

    fn request_create_new(&self, parent: WebView, request: CreateNewWebViewRequest) {
        with_page(parent, move |app, window, node, _| {
            let builder = request.builder(window.context(app));
            let child = window.edit(app, |library| {
                let place = end_of(library.tree(), node);
                library.add(Node::new(NodeKind::Page), place)
            });
            let Ok(child) = child else {
                return;
            };
            let webview = window.finish_webview(app, builder);
            window.add_page(app, child, webview);
            if !window.page_view.is_background_click() {
                window.select(app, child);
            }
        });
    }

    fn request_permission(&self, webview: WebView, request: PermissionRequest) {
        with_page(webview, move |app, window, _, page| {
            controls::ask_permission(app, window, page.webview.url(), request);
        });
    }

    fn request_authentication(&self, webview: WebView, request: AuthenticationRequest) {
        with_page(webview, move |app, window, _, _| {
            controls::ask_password(app, window, request);
        });
    }

    fn show_embedder_control(&self, webview: WebView, control: EmbedderControl) {
        with_page(webview, move |app, window, _, page| {
            controls::show(app, window, &page.webview, control);
        });
    }

    fn hide_embedder_control(&self, webview: WebView, control: EmbedderControlId) {
        with_page(webview, move |_, window, _, _| {
            controls::hide(window, control)
        });
    }

    fn start_download(&self, webview: WebView, download: Download) {
        let id = webview.id();
        defer(move |app| {
            app.downloads.start(app, download);
            let found = app.windows().into_iter().find_map(|window| {
                let (node, page) = window.page_of(id)?;
                Some((window, node, page))
            });
            let Some((window, node, page)) = found else {
                return;
            };
            window.show_downloads(app);
            if !page.has_content.get() {
                // The row was only made for this link, so there is nothing to see in it.
                window.discard(app, node);
            }
        });
    }

    fn show_notification(&self, webview: WebView, notification: servo::Notification) {
        with_page(webview, move |app, _, _, page| {
            let host = crate::ad_blocker::host_of(&page.webview).unwrap_or_default();
            crate::notifications::show(app.mtm, &host, &notification);
        });
    }
}

fn record_visit(app: &App, url: &Url, title: &str) {
    if matches!(url.scheme(), "http" | "https" | "file") {
        app.with_store(|store| store.add_visit(url.as_str(), title));
        for window in app.windows() {
            window.refresh_history(app);
        }
    }
}

pub fn end_of(tree: &linktree::LinkTree, parent: NodeId) -> Place {
    Place {
        parent: Some(parent),
        index: tree.children(Some(parent)).len(),
    }
}

fn handle_navigation(
    app: &App,
    window: &Rc<BrowserWindow>,
    from: NodeId,
    page: &Page,
    request: NavigationRequest,
) {
    let is_internal = matches!(
        request.url.scheme(),
        "http" | "https" | "file" | "data" | "about" | "blob" | "javascript" | "servo" | "resource"
    );
    if !is_internal {
        let url = request.url.to_string();
        request.deny();
        controls::offer_external(app, window, url);
        return;
    }
    let current = page.webview.url().map(String::from).unwrap_or_default();
    if request.is_top_level && !may_navigate(&current, &request.url) {
        log::warn!("Blocked a page from opening {}", request.url);
        request.deny();
        return;
    }
    let is_new_page = !page.has_content.get();
    if !request.is_top_level || request.source != NavigationSource::Link || is_new_page {
        request.allow();
        return;
    }
    let decision = {
        let library = window.library.borrow();
        decide_link(library.tree(), library.settings(), from, &request.url)
    };
    let in_background = window.page_view.is_background_click();
    match decision {
        LinkDecision::InPlace => request.allow(),
        LinkDecision::Existing(id) => {
            request.deny();
            if !in_background {
                window.select(app, id);
            }
        },
        LinkDecision::Branch => {
            let url = request.url.clone();
            let referrer = request.referrer.clone();
            request.deny();
            let child = window.edit(app, |library| {
                let place = end_of(library.tree(), from);
                library.add(Node::page(url), place)
            });
            if let Ok(child) = child {
                window.load(app, child, referrer);
                if !in_background {
                    window.select(app, child);
                }
            }
        },
    }
}

/// Keep what is known about a page that crashed in `Crashes.log`, to find out why later. The
/// oldest crashes go when the file grows past a megabyte.
fn record_crash(app: &App, url: &str, reason: &str, backtrace: Option<&str>) {
    use std::io::Write;
    const LIMIT: u64 = 1 << 20;
    let path = app.data_directory.join("Crashes.log");
    if std::fs::metadata(&path).is_ok_and(|data| data.len() > LIMIT) {
        let _ = std::fs::rename(&path, path.with_extension("old.log"));
    }
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs());
    let entry = format!(
        "--- {seconds} (seconds since 1970)\nT-Shirt {}\n{url}\n{reason}\n{}\n",
        crate::updater::version(),
        backtrace.unwrap_or("(no backtrace)")
    );
    let written = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut file| file.write_all(entry.as_bytes()));
    if let Err(error) = written {
        log::warn!("Could not keep the crash in {}: {error}", path.display());
    }
}
