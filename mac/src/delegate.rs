/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! What pages tell the app, through [`crate::engine`]. Everything is put off until the engine is
//! done with its callback, see [`crate::run_loop`].

use std::rc::Rc;

use linktree::{LinkDecision, Node, NodeId, NodeKind, Place, decide_link, may_navigate};
use url::Url;

use crate::app::App;
use crate::controls;
use crate::engine::{Event, NavigationRequest, NavigationSource, WebView, WebViewId};
use crate::page::{Page, Playback};
use crate::run_loop::defer;
use crate::window::BrowserWindow;

/// Run something with the window, row and page of a page, if it is still open by then.
fn with_page(
    id: WebViewId,
    action: impl FnOnce(&App, &Rc<BrowserWindow>, NodeId, &Rc<Page>) + 'static,
) {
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

/// A page did something.
pub fn event(id: WebViewId, event: Event) {
    match event {
        Event::UrlChanged(url) => with_page(id, move |app, window, node, _| {
            if url.as_str() != "about:blank" {
                window.edit(app, |library| {
                    library.update(node, |node| node.url = url.into())
                });
            }
        }),
        Event::TitleChanged(title) => with_page(id, move |app, window, node, page| {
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
        }),
        Event::LoadStarted => with_page(id, |app, window, node, page| {
            page.is_loading.set(true);
            // Media of the page that was there before stopped without saying so.
            if page.playback.get() != Playback::None {
                page.playback.set(Playback::None);
                window.sidebar.update_row(app, window, node);
            }
            window.refresh(app);
        }),
        Event::InsecureSite(url) => with_page(id, move |app, window, _, page| {
            *page.insecure.borrow_mut() = Some(url);
            window.show_content(app);
        }),
        Event::LoadCommitted => with_page(id, |app, window, _, page| {
            if page.insecure.take().is_some() {
                window.show_content(app);
            }
            crate::zoom::apply(app, &page.webview);
            if page.muted.get() {
                page.webview.set_audio_muted(true);
            }
            page.has_content.set(true);
            window.refresh(app);
        }),
        Event::LoadFinished => with_page(id, |app, window, node, page| {
            page.is_loading.set(false);
            if !window.is_private {
                crate::passwords::fill(app, page);
            }
            if let Some(url) = page.webview.url() {
                let title = page.webview.page_title().unwrap_or_default();
                if !window.is_private {
                    record_visit(app, &url, title.trim());
                }
                crate::icons::fetch(app, page);
                if page.crash.borrow().is_none() && !title.trim().is_empty() {
                    window.edit(app, |library| {
                        library.update(node, |node| node.title = title.trim().to_owned())
                    });
                }
            }
            window.refresh(app);
            window.update_shield(app);
        }),
        Event::HistoryChanged => with_page(id, |app, window, _, _| window.refresh(app)),
        Event::Navigation(request) => with_page(id, move |app, window, node, page| {
            handle_navigation(app, window, node, page, request);
        }),
        Event::Closed => with_page(id, |app, window, node, _| {
            // A page closed itself, which only pages opened by a script can do.
            let parent = window
                .library
                .borrow()
                .tree()
                .get(node)
                .and_then(|node| node.parent);
            let was_selected = window.selected_id() == Some(node);
            if window
                .edit(app, |library| library.delete_alone(node))
                .is_err()
            {
                window.put_to_sleep(app, node);
            }
            if let Some(parent) = parent.filter(|_| was_selected) {
                window.select(app, parent);
            }
        }),
        Event::Crashed => with_page(id, |app, window, _, page| {
            let url = page.webview.url().map(String::from).unwrap_or_default();
            let reason = "The process that showed the page stopped.".to_owned();
            log::error!("A page crashed: {url}");
            record_crash(app, &url, &reason, None);
            *page.crash.borrow_mut() = Some(reason);
            window.show_content(app);
        }),
        Event::Print(request) => with_page(id, move |_, window, _, page| {
            // Only the page that can be seen, so that pages in the background cannot ask.
            let is_shown = window
                .current_page()
                .is_some_and(|shown| shown.webview.id() == page.webview.id());
            if is_shown {
                page.webview.print(&window.ns, Some(request));
            }
        }),
        Event::Dialog {
            kind,
            message,
            reply,
        } => with_page(id, move |app, window, _, page| {
            controls::page_dialog(
                app,
                window,
                page.webview.url(),
                kind,
                &message,
                move |answer| reply.send(answer),
            );
        }),
        Event::PickFiles {
            allows_many,
            allows_folders,
            reply,
        } => with_page(id, move |app, window, _, _| {
            controls::pick_files(app, window, allows_many, allows_folders, move |paths| {
                reply.send(paths)
            });
        }),
        Event::Login {
            who,
            is_encrypted,
            reply,
        } => with_page(id, move |app, window, _, _| {
            controls::ask_password(app, window, &who, is_encrypted, move |login| {
                reply.send(login)
            });
        }),
        Event::Permission { wish, reply } => with_page(id, move |app, window, _, page| {
            controls::ask_permission(app, window, page.webview.url(), &wish, move |allowed| {
                reply.send(allowed)
            });
        }),
        Event::MediaChanged { state, frame } => with_page(id, move |app, window, node, page| {
            let report = linktree::media::Report::parse(&state);
            let playback = match report.state {
                linktree::media::State::Playing => Playback::Playing,
                linktree::media::State::Paused => Playback::Paused,
                linktree::media::State::None => Playback::None,
            };
            *page.media_frame.borrow_mut() = Some(frame);
            *page.media.borrow_mut() = report;
            let old = page.playback.replace(playback);
            if old != playback {
                if playback == Playback::Playing {
                    page.played_at.set(app.tick_clock());
                }
                window.sidebar.update_row(app, window, node);
            }
            crate::player::update(app);
        }),
        Event::TextSelected(text) => with_page(id, move |app, window, node, _| {
            // Only the page that somebody is looking at.
            if window.selected_id() == Some(node) && window.tool_kind().is_none() {
                window.copy_selected(app, &text);
            }
        }),
        Event::LoginReported { message, site } => with_page(id, move |app, window, _, page| {
            if let Some(place) = linktree::logins::FieldPlace::from_message(&message) {
                crate::passwords::suggest(app, page, site.as_ref(), place);
            } else if let Some(report) =
                linktree::logins::LoginReport::from_console_message(&message)
            {
                crate::passwords::offer_to_save(app, window, site.as_ref(), report);
            }
        }),
        Event::Download(download) => {
            defer(move |app| {
                app.downloads.begin(download);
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
        },
    }
}

/// The scripts and rules a page needs for `url`, which it is about to load.
pub fn prepare_page(app: &App, webview: &WebView, url: &Url) {
    let controller = webview.content_controller();
    // SAFETY: Taking the scripts away is always fine.
    unsafe { controller.removeAllUserScripts() };
    crate::engine::add_script(&controller, MEDIA_SCRIPT, true, true, true);
    crate::engine::add_script(&controller, SELECTION_SCRIPT, true, true, true);
    crate::engine::add_script(&controller, MEDIA_PAGE_SCRIPT, true, false, true);
    crate::engine::add_script(&controller, BROWSER_PRINT_SCRIPT, true, false, true);
    crate::passwords::prepare_page(webview);
    crate::ad_blocker::prepare_page(app, webview, url);
}

/// The script that says whether a page plays something, and what.
const MEDIA_SCRIPT: &str = include_str!("media.js");
const SELECTION_SCRIPT: &str = include_str!("selection.js");

/// The script in the page's own world that goes to the previous or next track.
const MEDIA_PAGE_SCRIPT: &str = include_str!("media_page.js");

/// The script that lets secure pages reach Zebra's Browser Print, to print labels.
const BROWSER_PRINT_SCRIPT: &str = include_str!("browser_print.js");

/// A page opened another, as with `window.open()`. The new page is shown in a new row beneath it.
pub fn open_child(parent: WebViewId, child: WebView, _url: Option<Url>) {
    defer(move |app| {
        let found = app.windows().into_iter().find_map(|window| {
            let (node, _) = window.page_of(parent)?;
            Some((window, node))
        });
        let Some((window, node)) = found else {
            return;
        };
        let row = window.edit(app, |library| {
            let place = end_of(library.tree(), node);
            library.add(Node::new(NodeKind::Page), place)
        });
        let Ok(row) = row else {
            return;
        };
        window.add_page(app, row, child);
        if !window.page_view.is_background_click() {
            window.select(app, row);
        }
    });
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
    if request.is_top_level {
        // The rules and scripts of the page have to be ready before it loads.
        prepare_page(app, &page.webview, &request.url);
    }
    let is_internal = matches!(
        request.url.scheme(),
        "http" | "https" | "file" | "data" | "about" | "blob" | "javascript"
    );
    if !is_internal {
        let url = request.url.to_string();
        request.deny();
        controls::offer_external(app, window, url);
        return;
    }
    // For a file that somebody opens, this is already the address of the file.
    let current = page.webview.loading_url().map(String::from).unwrap_or_default();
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
    let in_background = request.in_background;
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
            let referrer = page.webview.url();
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
