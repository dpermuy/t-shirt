/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! What the commands in the menus do to a window.

use std::rc::Rc;

use linktree::{
    Command, LinkBehavior, Node, NodeId, NodeKind, Place, Refusal, TreeError, markdown,
};
use url::Url;

use super::BrowserWindow;
use crate::app::App;
use crate::panels::PanelKind;
use crate::run_loop::defer;
use crate::sidebar::EditKind;
use crate::ui;

impl BrowserWindow {
    pub(super) fn can_traverse(&self, _app: &App) -> (bool, bool) {
        let page = self.current_page();
        let library = self.library.borrow();
        let has_parent = self
            .selected
            .get()
            .and_then(|id| library.tree().get(id)?.parent)
            .and_then(|parent| library.tree().get(parent))
            .is_some_and(|parent| matches!(parent.kind, NodeKind::Page | NodeKind::Note));
        (
            has_parent || page.as_ref().is_some_and(|page| page.webview.can_go_back()),
            !self.forward.borrow().is_empty() ||
                page.is_some_and(|page| page.webview.can_go_forward()),
        )
    }

    /// Go back or forward within the page. Beyond its history, continue with the tree.
    pub fn traverse(self: &Rc<Self>, app: &App, is_back: bool) {
        let page = self.current_page();
        if let Some(page) = page {
            let is_possible = match is_back {
                true => page.webview.can_go_back(),
                false => page.webview.can_go_forward(),
            };
            if is_possible {
                match is_back {
                    true => page.webview.go_back(),
                    false => page.webview.go_forward(),
                };
                crate::run_loop::wake();
                return;
            }
        }
        let mut forward = self.forward.take();
        let target = match is_back {
            true => {
                if !self.can_traverse(app).0 {
                    *self.forward.borrow_mut() = forward;
                    return;
                }
                forward.extend(self.selected.get());
                let library = self.library.borrow();
                self.selected
                    .get()
                    .and_then(|id| library.tree().get(id)?.parent)
            },
            false => forward.pop(),
        };
        if let Some(target) = target {
            self.select(app, target);
            self.focus_content();
        }
        *self.forward.borrow_mut() = forward;
    }

    pub fn is_available(&self, app: &App, command: Command) -> bool {
        let library = self.library.borrow();
        let node = self.selected.get().and_then(|id| library.tree().get(id));
        let is_page = node.is_some_and(|node| node.kind == NodeKind::Page);
        let shows_page = self.current_page().is_some() && self.tool_kind().is_none();
        match command {
            // This closes a page of the app, such as the settings.
            Command::Delete if self.tool_kind().is_some() => true,
            Command::NewSubtee |
            Command::NewSideTee |
            Command::Duplicate |
            Command::CopyMarkdown |
            Command::EditName |
            Command::SetIcon |
            Command::ToggleLock |
            Command::Delete |
            Command::DeleteBranch |
            Command::Collapse |
            Command::Expand |
            Command::MoveLeft |
            Command::MoveRight |
            Command::MoveUp |
            Command::MoveDown => node.is_some(),
            Command::EditLink => is_page || self.uses_address_bar(),
            Command::CopyLink | Command::ToggleLinks => is_page,
            Command::Reload |
            Command::ForceReload |
            Command::Print |
            Command::Find |
            Command::FindNext |
            Command::FindPrevious |
            Command::ActualSize |
            Command::ZoomIn |
            Command::ZoomOut => shows_page,
            Command::Back => self.can_traverse(app).0,
            Command::Forward => self.can_traverse(app).1,
            _ => true,
        }
    }

    /// Whether a command that switches something has it switched on.
    pub fn is_on(&self, app: &App, command: Command) -> bool {
        let is_open = |kind| {
            self.panel
                .borrow()
                .as_ref()
                .is_some_and(|panel| panel.kind == kind)
        };
        match command {
            Command::ToggleFocus => self.outline.borrow().focus.is_some(),
            Command::ToggleHistory => is_open(PanelKind::History),
            Command::ToggleDownloads => is_open(PanelKind::Downloads),
            Command::ToggleFind => is_open(PanelKind::Find),
            Command::ToggleSidebar => self.sidebar_place() == super::layout::SidebarPlace::Wide,
            Command::BlockAdsOnSite => self.current_page().is_some_and(|page| {
                crate::ad_blocker::host_of(&page.webview)
                    .is_some_and(|host| crate::ad_blocker::is_on_for(app, &host))
            }),
            Command::ToggleAdBlocker => app.library.borrow().settings().ad_blocker,
            Command::ToggleMute => self.current_page().is_some_and(|page| page.muted.get()),
            Command::ToggleLinks => {
                let library = self.library.borrow();
                let node = self.selected.get().and_then(|id| library.tree().get(id));
                node.is_some_and(|node| !branches(node, library.settings()))
            },
            _ => false,
        }
    }

    pub fn perform(self: &Rc<Self>, app: &App, command: Command) {
        let selected = self.selected.get();
        match command {
            Command::NewProject => self.add_row(
                app,
                NodeKind::Project,
                Place {
                    parent: None,
                    index: 0,
                },
            ),
            Command::NewFolder => self.add_row(app, NodeKind::Folder, self.top_of_project(app)),
            // Notes start at the top of the sidebar, right below the bookmarks.
            Command::NewNote => {
                let top = Place {
                    parent: None,
                    index: 0,
                };
                self.add_row(app, NodeKind::Note, top)
            },
            Command::NewTee => self.add_row(app, NodeKind::Page, self.end_of_project(app)),
            Command::NewSubtee => {
                if let Some(id) = selected {
                    let place = self.library.borrow().end_of(id);
                    self.add_row(app, NodeKind::Page, place);
                }
            },
            Command::NewSideTee => {
                let place = selected.and_then(|id| self.library.borrow().tree().place_of(id));
                if let Some(place) = place {
                    let place = Place {
                        index: place.index + 1,
                        ..place
                    };
                    self.add_row(app, NodeKind::Page, place);
                }
            },
            Command::Bookmark => {
                let page = selected.and_then(|id| {
                    let library = self.library.borrow();
                    let node = library.tree().get(id)?;
                    (node.kind == NodeKind::Page && !node.url.is_empty())
                        .then(|| (node.url.clone(), node.label().to_owned()))
                });
                if let Some((url, title)) = page {
                    let _ = self.edit(app, |library| library.add_bookmark(&url, &title));
                }
            },
            Command::ToggleMute => {
                if let Some(id) = selected {
                    self.toggle_mute(app, id);
                }
            },
            Command::BlockAdsOnSite => {
                let host = self
                    .current_page()
                    .and_then(|page| crate::ad_blocker::host_of(&page.webview));
                if let Some(host) = host {
                    let blocks = !crate::ad_blocker::is_on_for(app, &host);
                    if blocks && !app.library.borrow().settings().ad_blocker {
                        // Blocking on one site means the blocker has to be on.
                        app.change_settings(|settings| settings.ad_blocker = true);
                    }
                    app.change_settings(|settings| settings.set_blocks_ads_on(&host, blocks));
                    self.reload(app, false);
                }
            },
            Command::ToggleAdBlocker => {
                app.change_settings(|settings| settings.ad_blocker = !settings.ad_blocker);
                self.reload(app, false);
            },
            Command::Duplicate => {
                if let Some(id) = selected &&
                    let Ok(copy) = self.edit(app, |library| library.duplicate(id))
                {
                    self.select(app, copy);
                }
            },
            Command::CopyLink => {
                let library = self.library.borrow();
                let node = selected.and_then(|id| library.tree().get(id));
                if let Some(node) = node.filter(|node| !node.url.is_empty()) {
                    ui::copy_text(&node.url);
                }
            },
            Command::CopyMarkdown => {
                let library = self.library.borrow();
                ui::copy_text(&markdown::export(library.tree(), &self.targets()));
            },
            Command::EditLink if self.uses_address_bar() => self.open_address_bar(app),
            Command::EditLink | Command::EditName => {
                if let Some(id) = selected {
                    self.need_sidebar(app);
                    let kind = match command {
                        Command::EditLink => EditKind::Address,
                        _ => EditKind::Name,
                    };
                    self.sidebar.edit(app, self, id, kind, None);
                }
            },
            Command::SetIcon => {
                if let Some(id) = selected {
                    self.need_sidebar(app);
                    self.sidebar.edit(app, self, id, EditKind::Icon, None);
                }
            },
            Command::ToggleLock => {
                for id in self.targets() {
                    self.edit(app, |library| library.toggle_lock(id));
                }
            },
            Command::Delete => self.delete(app, self.targets(), false),
            Command::DeleteBranch => self.delete(app, self.targets(), true),
            Command::UndoDelete => {
                let restored = self.edit(app, |library| library.undo_delete());
                if let Some(id) = restored.first() {
                    self.select(app, *id);
                }
            },
            Command::CollapseAll => {
                let library = self.library.borrow();
                self.outline
                    .borrow_mut()
                    .collapse_others(library.tree(), selected);
                drop(library);
                self.outline_changed(app);
            },
            Command::Collapse | Command::Expand => {
                if let Some(id) = selected {
                    self.step_sideways(app, id, command == Command::Expand);
                }
            },
            Command::SelectAbove | Command::SelectBelow => {
                let steps = match command {
                    Command::SelectAbove => -1,
                    _ => 1,
                };
                let target = {
                    let library = self.library.borrow();
                    self.outline.borrow().step(library.tree(), selected, steps)
                };
                if let Some(target) = target {
                    self.select(app, target);
                }
            },
            Command::MoveLeft | Command::MoveRight | Command::MoveUp | Command::MoveDown => {
                if let Some(id) = selected {
                    let place = {
                        let library = self.library.borrow();
                        match command {
                            Command::MoveLeft => library.place_outside(id),
                            Command::MoveRight => library.place_inside(id),
                            Command::MoveUp => library.place_above(id),
                            _ => library.place_below(id),
                        }
                    };
                    if let Some(place) = place {
                        self.move_rows(app, &[id], place);
                    }
                }
            },
            Command::ToggleLinks => {
                if let Some(id) = selected {
                    self.edit(app, |library| {
                        let settings = library.settings().clone();
                        library.update(id, |node| {
                            node.links = match branches(node, &settings) {
                                true => LinkBehavior::InPlace,
                                false => LinkBehavior::Branch,
                            }
                        })
                    });
                }
            },
            Command::ToggleSidebar => self.toggle_sidebar(app),
            Command::ToggleHistory => self.toggle_panel(app, PanelKind::History),
            Command::ToggleDownloads => self.toggle_panel(app, PanelKind::Downloads),
            Command::ToggleFind => self.toggle_panel(app, PanelKind::Find),
            Command::Find => self.open_panel(app, PanelKind::Find),
            Command::Print => {
                if let Some(page) = self.current_page() {
                    page.webview.print(&self.ns, None);
                }
            },
            Command::FindNext => self.find(app, 1),
            Command::FindPrevious => self.find(app, -1),
            Command::ToggleFocus => {
                {
                    let mut outline = self.outline.borrow_mut();
                    outline.focus = match outline.focus {
                        Some(_) => None,
                        None => selected,
                    };
                }
                self.outline_changed(app);
            },
            Command::ActualSize | Command::ZoomIn | Command::ZoomOut => {
                if let Some(page) = self.current_page() {
                    let zoom = page.webview.page_zoom();
                    page.webview.set_page_zoom(match command {
                        Command::ActualSize => 1.0,
                        Command::ZoomIn => (zoom * 1.1).min(5.0),
                        _ => (zoom / 1.1).max(0.25),
                    });
                    if !self.is_private {
                        crate::zoom::remember(app, &page.webview);
                    }
                    crate::run_loop::wake();
                }
            },
            Command::Back => self.traverse(app, true),
            Command::Forward => self.traverse(app, false),
            Command::Reload => self.reload(app, false),
            Command::ForceReload => self.reload(app, true),
            Command::FullScreen => self.ns.toggleFullScreen(None),
            // These are not about a window.
            Command::Import |
            Command::Settings |
            Command::Sync |
            Command::Passwords |
            Command::Extensions |
            Command::NewWindow |
            Command::NewPrivateWindow => {},
        }
    }

    /// Collapse a row or go to its parent, or expand it or go to its first child.
    fn step_sideways(self: &Rc<Self>, app: &App, id: NodeId, is_inwards: bool) {
        let (is_collapsed, parent, child) = {
            let library = self.library.borrow();
            let tree = library.tree();
            (
                self.outline.borrow().is_collapsed(tree, id),
                tree.get(id).and_then(|node| node.parent),
                tree.children(Some(id)).first().copied(),
            )
        };
        let target = match is_inwards {
            _ if child.is_some() && is_collapsed == is_inwards => {
                return self.toggle_expanded(app, id);
            },
            true => child,
            false => parent,
        };
        if let Some(target) = target {
            self.select(app, target);
        }
    }

    pub fn move_rows(self: &Rc<Self>, app: &App, ids: &[NodeId], place: Place) {
        match self.edit(app, |library| library.move_to(ids, place)) {
            Ok(()) => {
                if let Some(parent) = place.parent {
                    self.outline.borrow_mut().expand(parent);
                }
                self.outline_changed(app);
            },
            Err(refusal) => self.explain(app, refusal),
        }
    }

    /// Delete rows. A single row that shows its children leaves them behind, unless the whole
    /// branch is meant.
    pub fn delete(self: &Rc<Self>, app: &App, ids: Vec<NodeId>, whole_branch: bool) {
        self.finish_editing(app);
        let (count, leaves_children) = {
            let library = self.library.borrow();
            let tree = library.tree();
            let leaves_children = match ids[..] {
                [id] => {
                    !whole_branch &&
                        !tree.children(Some(id)).is_empty() &&
                        !self.outline.borrow().is_collapsed(tree, id)
                },
                _ => false,
            };
            (library.branch_size(&ids), leaves_children)
        };
        if leaves_children {
            let first_child = app
                .library
                .borrow()
                .tree()
                .children(Some(ids[0]))
                .first()
                .copied();
            let was_selected = self.selected.get() == Some(ids[0]);
            match self.edit(app, |library| library.delete_alone(ids[0])) {
                Ok(()) => {
                    if let Some(child) = first_child.filter(|_| was_selected) {
                        self.select(app, child);
                    }
                },
                Err(refusal) => self.explain(app, refusal),
            }
            return;
        }
        let window = self.clone();
        let delete = move |app: &App| {
            let next = {
                let library = window.library.borrow();
                window.outline.borrow().after_removal(library.tree(), &ids)
            };
            let was_selected = window.selected.get().is_some_and(|selected| {
                let library = window.library.borrow();
                ids.iter().any(|id| library.tree().is_within(selected, *id))
            });
            match window.edit(app, |library| library.delete(&ids)) {
                Ok(()) => {
                    if let Some(next) = next.filter(|_| was_selected) {
                        window.select(app, next);
                    }
                },
                Err(refusal) => window.explain(app, refusal),
            }
        };
        if count <= 1 {
            return delete(app);
        }
        ui::alert(
            Some(&self.ns),
            &format!("Delete {count} Tees?"),
            "You can bring them back with Undo Delete Tee.",
            &["Delete", "Cancel"],
            None,
            app.mtm,
            move |button| {
                if button == 0 {
                    defer(delete);
                }
            },
        );
    }

    /// Say why something did not happen.
    fn explain(self: &Rc<Self>, app: &App, refusal: Refusal) {
        let message = match refusal {
            Refusal::Locked(id) => {
                app.put_to_sleep(id);
                let library = self.library.borrow();
                let name = library.tree().get(id).map_or("", |node| node.label());
                format!("“{name}” is locked, so it was put to sleep instead of being deleted.")
            },
            Refusal::Tree(TreeError::NestedProject) => {
                "A Project can only be at the top level of the sidebar.".to_owned()
            },
            Refusal::Tree(TreeError::IntoItself) => "A Tee cannot be moved into itself.".to_owned(),
            Refusal::Tree(TreeError::Misplaced) => {
                "Bookmarks stay in the Bookmarks folder, and Tees stay outside of it. Drag a Tee \
                 into Bookmarks to bookmark it."
                    .to_owned()
            },
            Refusal::Tree(TreeError::Missing) => return,
        };
        ui::alert(Some(&self.ns), &message, "", &["OK"], None, app.mtm, |_| {});
    }
}

/// Whether links in a row add new rows.
fn branches(node: &Node, settings: &linktree::Settings) -> bool {
    match node.links {
        LinkBehavior::Branch => true,
        LinkBehavior::InPlace => false,
        LinkBehavior::Automatic => !Url::parse(&node.url)
            .ok()
            .and_then(|url| url.host_str().map(|host| settings.is_excluded(host)))
            .unwrap_or(false),
    }
}
