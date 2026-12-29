/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::markdown::{self, Entry};
use crate::store::Along;
use crate::sync::tees::Names;
use crate::{LinkTree, Node, NodeId, NodeKind, Place, Settings, Store, TreeError};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LibraryError {
    /// Another copy of the app has the file open.
    InUse,
    /// The file is not readable.
    Damaged,
    /// The file was written by a newer version of the app.
    TooNew,
    Other(String),
}

impl std::fmt::Display for LibraryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InUse => "Another copy of T-Shirt is already using your Tees.",
            Self::Damaged => "The file that holds your Tees is damaged.",
            Self::TooNew => "Your Tees were saved by a newer version of T-Shirt.",
            Self::Other(message) => message,
        })
    }
}

/// Why something could not be done to the tree.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// This node is locked, so it and everything around it cannot be deleted.
    Locked(NodeId),
    Tree(TreeError),
}

impl From<TreeError> for Refusal {
    fn from(error: TreeError) -> Self {
        Self::Tree(error)
    }
}

/// What is needed to bring back deleted rows.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(crate) struct Deletion {
    /// Every deleted node and the place it had, with parents before their children.
    pub(crate) nodes: Vec<(Node, Place)>,
    /// If only a single row was deleted, the children that took its place.
    pub(crate) promoted: Vec<NodeId>,
}

/// The link tree together with the file that it is saved in.
///
/// Changes are made in memory first. If saving one fails, such as when the disk is full, nothing
/// is lost as long as the app is running: the error is kept for [`Self::take_error`], and the next
/// change tries to save everything again.
pub struct Library {
    pub(crate) tree: LinkTree,
    pub(crate) names: Names,
    store: Store,
    settings: Settings,
    pub(crate) next_id: i64,
    /// Goes up with every change, so that windows can tell whether they are up to date.
    pub(crate) revision: u64,
    /// Goes up with every change that was made to the tree on this Mac.
    tree_revision: u64,
    pub(crate) unsaved: bool,
    error: Option<LibraryError>,
    #[cfg(test)]
    clock: Option<i64>,
}

impl Library {
    pub fn open(path: &Path) -> Result<Self, LibraryError> {
        Self::new(Store::open(path)?)
    }

    pub fn in_memory() -> Result<Self, LibraryError> {
        Self::new(Store::in_memory()?)
    }

    fn new(store: Store) -> Result<Self, LibraryError> {
        let tree = store.load_tree()?;
        let highest_id = tree.all().into_iter().map(|id| id.0).max().unwrap_or(0);
        let mut settings = store.value("settings").ok().flatten().unwrap_or_default();
        if store.add_ids(&mut settings)? {
            store.set_value("settings", &settings)?;
        }
        let mut library = Self {
            next_id: store.value("next_id")?.unwrap_or(1).max(highest_id + 1),
            settings,
            tree,
            names: store.names()?,
            store,
            revision: 0,
            tree_revision: 0,
            unsaved: false,
            error: None,
            #[cfg(test)]
            clock: None,
        };
        library.learn_kinds();
        Ok(library)
    }

    pub fn tree(&self) -> &LinkTree {
        &self.tree
    }

    /// For visits, downloads and windows, which are not part of the tree.
    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Like [`Self::revision`], but only for changes that were made to the tree on this Mac.
    pub fn tree_revision(&self) -> u64 {
        self.tree_revision
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn set_settings(&mut self, settings: Settings) {
        let saved = match self.track(&settings) {
            Some((state, items)) => {
                let along = Along {
                    settings: Some(&settings),
                    ..Default::default()
                };
                self.store.save_sync(&state, &items, &along)
            },
            None => self.store.set_value("settings", &settings),
        };
        if let Err(error) = saved {
            self.error = Some(error);
        }
        self.replace_settings(settings);
    }

    /// Use settings that are saved already.
    pub(crate) fn replace_settings(&mut self, settings: Settings) {
        self.settings = settings;
        self.revision += 1;
    }

    pub(crate) fn set_error(&mut self, error: LibraryError) {
        self.error = Some(error);
    }

    /// A new ID that no other has, on any Mac. IDs made later sort later.
    pub fn new_id(&self) -> Result<String, LibraryError> {
        self.store.id_at(self.now())
    }

    /// The time in milliseconds since 1970.
    pub(crate) fn now(&self) -> i64 {
        #[cfg(test)]
        if let Some(clock) = self.clock {
            return clock;
        }
        crate::store::now_in_milliseconds()
    }

    #[cfg(test)]
    pub(crate) fn set_clock_for_test(&mut self, time: i64) {
        self.clock = Some(time);
    }

    /// The last problem with saving, if it has not been reported yet.
    pub fn take_error(&mut self) -> Option<LibraryError> {
        self.error.take()
    }

    /// Add a single row.
    pub fn add(&mut self, node: Node, place: Place) -> Result<NodeId, Refusal> {
        let ids = self.add_all(vec![Entry { depth: 0, node }], place)?;
        // The folder of bookmarks takes no empty pages.
        Ok(*ids.first().ok_or(TreeError::Misplaced)?)
    }

    /// Add an outline, and return its outermost rows. Projects in it go to the top level. In the
    /// folder of bookmarks, pages become bookmarks, projects folders, and notes are left out.
    pub fn add_all(&mut self, entries: Vec<Entry>, place: Place) -> Result<Vec<NodeId>, Refusal> {
        let entries = match self.tree.is_in_bookmarks(place.parent) {
            true => as_bookmarks(entries),
            false => entries,
        };
        for entry in entries.iter().filter(|entry| entry.depth == 0) {
            self.tree.check_place(entry.node.kind, place)?;
        }
        // Rows added at the top go below the bookmarks together, in their order.
        let place = match entries.first() {
            Some(first) => self.tree.below_bookmarks(first.node.kind, place),
            None => place,
        };
        let mut added = Vec::new();
        let mut outermost = Vec::new();
        // The last node at every depth above the current one.
        let mut parents: Vec<NodeId> = Vec::new();
        for mut entry in entries {
            let depth = entry.depth.min(parents.len());
            parents.truncate(depth);
            entry.node.id = NodeId(self.next_id);
            self.next_id += 1;
            let id = entry.node.id;
            let place = match parents.last() {
                Some(parent) => Place {
                    parent: Some(*parent),
                    index: usize::MAX,
                },
                None => {
                    outermost.push(id);
                    Place {
                        parent: place.parent,
                        index: place.index.saturating_add(outermost.len() - 1),
                    }
                },
            };
            if let Err(error) = self.tree.insert(entry.node, place) {
                // Only a project inside of something else gets here.
                log::error!("Could not add a row: {error:?}");
                continue;
            }
            parents.push(id);
            added.push(id);
        }
        self.save(&added, &[place.parent], &[], None, None);
        Ok(outermost)
    }

    /// Change a row. Nothing is saved if the change makes no difference. The id, parent and kind
    /// stay what they were.
    pub fn update(&mut self, id: NodeId, change: impl FnOnce(&mut Node)) -> bool {
        let Some(node) = self.tree.get_mut(id) else {
            return false;
        };
        let before = node.clone();
        change(node);
        (node.id, node.parent, node.kind) = (before.id, before.parent, before.kind);
        if *node == before {
            return false;
        }
        self.save(&[id], &[], &[], None, None);
        true
    }

    /// Move rows so that they follow each other at a place. The index counts the children that
    /// are there before the move.
    pub fn move_to(&mut self, ids: &[NodeId], place: Place) -> Result<(), Refusal> {
        let ids = self.tree.outermost(ids);
        for id in &ids {
            self.tree.check_move(*id, place)?;
            if place
                .parent
                .is_some_and(|parent| self.tree.is_within(parent, *id))
            {
                return Err(TreeError::IntoItself.into());
            }
        }
        let siblings = self.tree.children(place.parent);
        let moved_from_before = siblings
            .iter()
            .take(place.index)
            .filter(|sibling| ids.contains(sibling))
            .count();
        let first = place.index.min(siblings.len()) - moved_from_before;

        let mut parents = vec![place.parent];
        for id in &ids {
            parents.extend(self.tree.get(*id).map(|node| node.parent));
            // Move everything out of the way first, so that the indices below are right.
            let end = Place {
                parent: place.parent,
                index: usize::MAX,
            };
            self.tree.relocate(*id, end)?;
        }
        for (offset, id) in ids.iter().enumerate() {
            let place = Place {
                parent: place.parent,
                index: first + offset,
            };
            self.tree.relocate(*id, place)?;
        }
        self.save(&[], &parents, &[], None, None);
        Ok(())
    }

    /// Where a row ends up when it is moved up. It passes one sibling at a time, and leaves its
    /// parent when there are none left.
    pub fn place_above(&self, id: NodeId) -> Option<Place> {
        let place = self.tree.place_of(id)?;
        if place.index > 0 {
            return Some(Place {
                index: place.index - 1,
                ..place
            });
        }
        self.tree.place_of(place.parent?)
    }

    /// Like [`Self::place_above`], for moving down. Fit for [`Self::move_to`], where the index
    /// counts the row itself.
    pub fn place_below(&self, id: NodeId) -> Option<Place> {
        let place = self.tree.place_of(id)?;
        if place.index + 1 < self.tree.children(place.parent).len() {
            return Some(Place {
                index: place.index + 2,
                ..place
            });
        }
        self.place_outside(id)
    }

    /// The place right after a row's parent.
    pub fn place_outside(&self, id: NodeId) -> Option<Place> {
        let parent = self.tree.place_of(self.tree.get(id)?.parent?)?;
        Some(Place {
            index: parent.index + 1,
            ..parent
        })
    }

    /// The place after a row's last child, where a new one goes.
    pub fn end_of(&self, id: NodeId) -> Place {
        Place {
            parent: Some(id),
            index: self.tree.children(Some(id)).len(),
        }
    }

    /// The last place inside the sibling above a row.
    pub fn place_inside(&self, id: NodeId) -> Option<Place> {
        let place = self.tree.place_of(id)?;
        let above = self.tree.children(place.parent)[..place.index].last()?;
        (self.tree.get(id)?.kind != NodeKind::Project).then(|| Place {
            parent: Some(*above),
            index: self.tree.children(Some(*above)).len(),
        })
    }

    /// How many rows [`Self::delete`] would remove.
    pub fn branch_size(&self, ids: &[NodeId]) -> usize {
        self.tree
            .outermost(ids)
            .into_iter()
            .map(|id| self.tree.branch(id).len())
            .sum()
    }

    /// Delete rows and everything beneath them.
    pub fn delete(&mut self, ids: &[NodeId]) -> Result<(), Refusal> {
        let ids = self.tree.outermost(ids);
        let mut deletion = Deletion::default();
        let mut removed = Vec::new();
        let mut parents = Vec::new();
        for id in &ids {
            parents.extend(self.tree.get(*id).map(|node| node.parent));
            for id in self.tree.branch(*id) {
                let node = self.tree.get(id).expect("Part of the branch");
                if node.is_locked() {
                    return Err(Refusal::Locked(id));
                }
                let place = self.tree.place_of(id).expect("Part of the tree");
                deletion.nodes.push((node.clone(), place));
                removed.push(id);
            }
        }
        if removed.is_empty() {
            return Ok(());
        }
        for id in ids {
            self.tree.remove_branch(id);
        }
        self.save(&[], &parents, &removed, Some(deletion), None);
        Ok(())
    }

    /// Delete a single row. Its children take its place.
    pub fn delete_alone(&mut self, id: NodeId) -> Result<(), Refusal> {
        let node = self.tree.get(id).ok_or(TreeError::Missing)?.clone();
        if node.is_locked() {
            return Err(Refusal::Locked(id));
        }
        let place = self.tree.place_of(id).ok_or(TreeError::Missing)?;
        let promoted = self.tree.children(Some(id)).to_vec();
        for (offset, child) in promoted.iter().enumerate() {
            let place = Place {
                index: place.index + offset,
                ..place
            };
            self.tree.relocate(*child, place)?;
        }
        self.tree.remove_branch(id);
        let deletion = Deletion {
            nodes: vec![(node, place)],
            promoted,
        };
        self.save(&[], &[place.parent], &[id], Some(deletion), None);
        Ok(())
    }

    /// Remove a row that was never used, without a way to bring it back. Its children, if it has
    /// any, take its place.
    pub fn discard(&mut self, id: NodeId) {
        let Some(place) = self.tree.place_of(id) else {
            return;
        };
        for (offset, child) in self
            .tree
            .children(Some(id))
            .to_vec()
            .into_iter()
            .enumerate()
        {
            let place = Place {
                index: place.index + offset,
                ..place
            };
            // This cannot fail, as the children are allowed wherever their parent is.
            let _ = self.tree.relocate(child, place);
        }
        self.tree.remove_branch(id);
        self.save(&[], &[place.parent], &[id], None, None);
    }

    /// Bring back the rows that were deleted last, and return the outermost ones. Can be repeated
    /// to go further back.
    pub fn undo_delete(&mut self) -> Vec<NodeId> {
        let (undone, deletion) = match self.store.last_deletion() {
            Ok(Some(deletion)) => deletion,
            Ok(None) => return Vec::new(),
            Err(error) => {
                self.error = Some(error);
                return Vec::new();
            },
        };
        let mut restored = Vec::new();
        let mut outermost = Vec::new();
        let mut parents = Vec::new();
        let mut old_bookmarks = None;
        for (node, mut place) in deletion.nodes {
            let id = node.id;
            if self.tree.get(id).is_some() {
                continue;
            }
            if place.parent.is_some() && place.parent == old_bookmarks {
                place.parent = self.tree.bookmarks();
            }
            if node.kind == NodeKind::Bookmarks && self.tree.bookmarks().is_some() {
                // There is another by now, and there can only be one.
                old_bookmarks = Some(id);
                continue;
            }
            if place.parent.is_some_and(|id| self.tree.get(id).is_none()) {
                // What used to be around this is gone too.
                place = Place {
                    parent: None,
                    index: 0,
                };
            }
            if !place.parent.is_some_and(|id| restored.contains(&id)) {
                outermost.push(id);
                parents.push(place.parent);
            }
            if let Err(error) = self.tree.insert(node, place) {
                log::error!("Could not restore a row: {error:?}");
                continue;
            }
            restored.push(id);
        }
        if let Some(parent) = outermost.first().copied() {
            let mut index = 0;
            for child in deletion.promoted {
                // Leave anything alone that has been moved elsewhere since.
                let is_untouched = self.tree.get(child).is_some_and(|node| {
                    node.parent == self.tree.get(parent).and_then(|node| node.parent)
                });
                let place = Place {
                    parent: Some(parent),
                    index,
                };
                if is_untouched && self.tree.relocate(child, place).is_ok() {
                    index += 1;
                }
            }
            parents.push(Some(parent));
        }
        self.save(&restored, &parents, &[], None, Some(undone));
        outermost
    }

    /// Copy a page or note, or a project or folder with everything inside it, to the place right
    /// below it.
    pub fn duplicate(&mut self, id: NodeId) -> Result<NodeId, Refusal> {
        let kind = self.tree.get(id).ok_or(TreeError::Missing)?.kind;
        let mut entries = markdown::entries(&self.tree, &[id]);
        if matches!(kind, NodeKind::Page | NodeKind::Note) {
            entries.truncate(1);
        }
        for entry in &mut entries {
            entry.node.locked = None;
        }
        let place = self.tree.place_of(id).ok_or(TreeError::Missing)?;
        let place = Place {
            index: place.index + 1,
            ..place
        };
        Ok(self.add_all(entries, place)?[0])
    }

    /// Put rows into a new folder, at the place of the first one.
    pub fn group(&mut self, ids: &[NodeId]) -> Result<NodeId, Refusal> {
        let ids = self.tree.outermost(ids);
        if ids
            .iter()
            .filter_map(|id| self.tree.get(*id))
            .any(|node| node.kind == NodeKind::Project)
        {
            return Err(TreeError::NestedProject.into());
        }
        let first = ids.first().ok_or(TreeError::Missing)?;
        let place = self.tree.place_of(*first).ok_or(TreeError::Missing)?;
        let folder = self.add(Node::new(NodeKind::Folder), place)?;
        let inside = Place {
            parent: Some(folder),
            index: 0,
        };
        self.move_to(&ids, inside)?;
        Ok(folder)
    }

    pub fn toggle_lock(&mut self, id: NodeId) {
        self.update(id, |node| {
            node.locked = match node.locked {
                Some(_) => None,
                None => Some(node.url.clone()),
            }
        });
    }

    /// Save nodes, and the order of the children of some parents.
    pub(crate) fn save(
        &mut self,
        changed: &[NodeId],
        parents: &[Option<NodeId>],
        removed: &[NodeId],
        deletion: Option<Deletion>,
        undone: Option<i64>,
    ) {
        self.revision += 1;
        self.tree_revision += 1;
        if self.unsaved {
            match self.store.save_all(&self.tree, self.next_id) {
                Ok(()) => self.unsaved = false,
                Err(error) => {
                    self.error = Some(error);
                    return;
                },
            }
        }
        let mut ids = changed.to_vec();
        for parent in parents {
            ids.extend(self.tree.children(*parent));
        }
        ids.sort_unstable();
        ids.dedup();
        let nodes: Vec<_> = ids
            .into_iter()
            .filter_map(|id| Some((self.tree.get(id)?, self.tree.place_of(id)?.index)))
            .collect();
        let result = self
            .store
            .save(&nodes, removed, self.next_id, deletion.as_ref(), undone);
        if let Err(error) = result {
            self.unsaved = true;
            self.error = Some(error);
        }
    }
}

/// What an outline becomes in the folder of bookmarks.
fn as_bookmarks(entries: Vec<Entry>) -> Vec<Entry> {
    let mut result = Vec::new();
    // Rows beneath a note that is left out go up to its depth.
    let mut skipped_depth: Option<usize> = None;
    for mut entry in entries {
        if let Some(depth) = skipped_depth {
            match entry.depth > depth {
                true => entry.depth -= 1,
                false => skipped_depth = None,
            }
        }
        entry.node.kind = match entry.node.kind {
            NodeKind::Page if entry.node.url.is_empty() => continue,
            NodeKind::Page | NodeKind::Bookmark => NodeKind::Bookmark,
            NodeKind::Project | NodeKind::Folder => NodeKind::Folder,
            NodeKind::Note | NodeKind::Bookmarks => {
                skipped_depth = Some(entry.depth);
                continue;
            },
        };
        entry.node.locked = None;
        result.push(entry);
    }
    result
}

/// Bookmarks.
impl Library {
    /// The folder of bookmarks, which is made the first time it is needed, first in the sidebar.
    pub fn bookmarks(&mut self) -> Result<NodeId, Refusal> {
        if let Some(id) = self.tree.bookmarks() {
            return Ok(id);
        }
        self.add(
            Node::new(NodeKind::Bookmarks),
            Place {
                parent: None,
                index: 0,
            },
        )
    }

    /// Keep the address and title of a page at the end of the folder of bookmarks.
    pub fn add_bookmark(&mut self, url: &str, title: &str) -> Result<NodeId, Refusal> {
        let folder = self.bookmarks()?;
        let bookmark = Node {
            url: url.to_owned(),
            title: title.to_owned(),
            ..Node::new(NodeKind::Bookmark)
        };
        self.add(
            bookmark,
            Place {
                parent: Some(folder),
                index: usize::MAX,
            },
        )
    }

    /// Bring over the bookmarks of another browser, in a folder of their own named `name` at the
    /// end of the folder of bookmarks. Returns that folder.
    pub fn import_bookmarks(
        &mut self,
        name: &str,
        imported: &[crate::bookmarks::Imported],
    ) -> Result<NodeId, Refusal> {
        let folder = self.bookmarks()?;
        let mut entries = vec![Entry {
            depth: 0,
            node: Node::named(NodeKind::Folder, name),
        }];
        entries.extend(crate::bookmarks::entries(imported, 1));
        let place = Place {
            parent: Some(folder),
            index: usize::MAX,
        };
        Ok(self.add_all(entries, place)?[0])
    }

    /// Open a bookmark: a new page with its address, at the end of the sidebar.
    pub fn open_bookmark(&mut self, id: NodeId) -> Result<NodeId, Refusal> {
        let bookmark = self.tree.get(id).ok_or(TreeError::Missing)?;
        if bookmark.kind != NodeKind::Bookmark {
            return Err(TreeError::Missing.into());
        }
        let page = Node {
            title: bookmark.title.clone(),
            ..Node::page(bookmark.url.clone())
        };
        self.add(
            page,
            Place {
                parent: None,
                index: usize::MAX,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOP: Place = Place {
        parent: None,
        index: 0,
    };

    fn place(parent: Option<NodeId>, index: usize) -> Place {
        Place { parent, index }
    }

    fn library(outline: &str) -> Library {
        let mut library = Library::in_memory().unwrap();
        library.add_all(markdown::parse(outline), TOP).unwrap();
        library
    }

    fn find(library: &Library, label: &str) -> NodeId {
        let tree = library.tree();
        tree.all()
            .into_iter()
            .find(|id| tree.get(*id).unwrap().label() == label)
            .unwrap_or_else(|| panic!("No {label}"))
    }

    /// The whole tree, written like `A(B(C) D)`.
    #[test]
    fn rows_added_at_the_top_keep_their_order_below_the_bookmarks() {
        let mut library = Library::in_memory().unwrap();
        library.bookmarks().unwrap();
        let entries = markdown::parse("# P\n# Q");
        library.add_all(entries, TOP).unwrap();
        assert_eq!(shape(&library), "Bookmarks P Q");
    }

    fn shape(library: &Library) -> String {
        fn write(tree: &LinkTree, parent: Option<NodeId>) -> String {
            let children: Vec<_> = tree
                .children(parent)
                .iter()
                .map(|id| {
                    assert_eq!(tree.get(*id).unwrap().parent, parent);
                    let inside = write(tree, Some(*id));
                    let label = tree.get(*id).unwrap().label();
                    match inside.is_empty() {
                        true => label.to_owned(),
                        false => format!("{label}({inside})"),
                    }
                })
                .collect();
            children.join(" ")
        }
        let saved = library.store.load_tree().unwrap();
        assert_eq!(write(&saved, None), write(&library.tree, None));
        assert_eq!(saved, library.tree);
        write(&library.tree, None)
    }

    const OUTLINE: &str = "# P\n- A\n  - B\n    - C\n  - D\n- E\n# Q\n- F";

    #[test]
    fn add_puts_rows_where_asked() {
        let mut library = library(OUTLINE);
        assert_eq!(shape(&library), "P(A(B(C) D) E) Q(F)");
        let parent = find(&library, "A");
        let node = Node::named(NodeKind::Folder, "X");
        library.add(node.clone(), place(Some(parent), 1)).unwrap();
        library.add(node, TOP).unwrap();
        assert_eq!(shape(&library), "X P(A(B(C) X D) E) Q(F)");
    }

    #[test]
    fn new_subtees_go_below_the_ones_already_there() {
        let mut library = library(OUTLINE);
        for label in ["A", "C", "Q"] {
            let place = library.end_of(find(&library, label));
            library.add(Node::named(NodeKind::Page, "N"), place).unwrap();
        }
        assert_eq!(shape(&library), "P(A(B(C(N)) D N) E) Q(F N)");
    }

    #[test]
    fn projects_cannot_be_nested() {
        let mut library = library(OUTLINE);
        let (p, q) = (find(&library, "P"), find(&library, "Q"));
        let refusal = Refusal::Tree(TreeError::NestedProject);
        let project = Node::new(NodeKind::Project);
        assert_eq!(library.add(project, place(Some(p), 0)), Err(refusal));
        assert_eq!(library.move_to(&[q], place(Some(p), 0)), Err(refusal));
        assert_eq!(library.group(&[q]), Err(refusal));
        assert_eq!(shape(&library), "P(A(B(C) D) E) Q(F)");
    }

    #[test]
    fn move_several_rows() {
        let mut library = library(OUTLINE);
        let [a, b, c, e, f] = ["A", "B", "C", "E", "F"].map(|label| find(&library, label));
        let p = find(&library, "P");
        // `C` is inside `B`, so it comes along without being moved itself.
        library.move_to(&[e, c, b], place(Some(p), 1)).unwrap();
        assert_eq!(shape(&library), "P(A(D) B(C) E) Q(F)");
        library.move_to(&[a, f], place(Some(p), 2)).unwrap();
        assert_eq!(shape(&library), "P(B(C) A(D) F E) Q");
        let refusal = Refusal::Tree(TreeError::IntoItself);
        assert_eq!(library.move_to(&[b], place(Some(c), 0)), Err(refusal));
        assert_eq!(library.move_to(&[b], place(Some(b), 0)), Err(refusal));
        assert_eq!(shape(&library), "P(B(C) A(D) F E) Q");
    }

    #[test]
    fn move_with_the_keyboard() {
        let mut library = library(OUTLINE);
        let d = find(&library, "D");
        let mut step = |place: fn(&Library, NodeId) -> Option<Place>| {
            let place = place(&library, d)?;
            library.move_to(&[d], place).unwrap();
            Some(shape(&library))
        };
        assert_eq!(step(Library::place_above).unwrap(), "P(A(D B(C)) E) Q(F)");
        assert_eq!(step(Library::place_above).unwrap(), "P(D A(B(C)) E) Q(F)");
        assert_eq!(step(Library::place_below).unwrap(), "P(A(B(C)) D E) Q(F)");
        assert_eq!(step(Library::place_inside).unwrap(), "P(A(B(C) D) E) Q(F)");
        assert_eq!(step(Library::place_outside).unwrap(), "P(A(B(C)) D E) Q(F)");
        assert_eq!(step(Library::place_below).unwrap(), "P(A(B(C)) E D) Q(F)");
        assert_eq!(step(Library::place_below).unwrap(), "P(A(B(C)) E) D Q(F)");
        assert_eq!(step(Library::place_outside), None);
        assert_eq!(step(Library::place_below).unwrap(), "P(A(B(C)) E) Q(F) D");
        assert_eq!(step(Library::place_below), None);
    }

    #[test]
    fn the_folder_of_bookmarks_stays_at_the_top() {
        let mut library = library("- [A](https://a.org)");
        library.add_bookmark("b.org", "B").unwrap();
        let (page, folder) = (find(&library, "A"), library.bookmarks().unwrap());
        assert!(library.move_to(&[folder], place(Some(page), 0)).is_err());

        // Nor is there another after undoing.
        library.delete(&[folder]).unwrap();
        library.add_bookmark("c.org", "C").unwrap();
        library.undo_delete();
        assert_eq!(shape(&library), "Bookmarks(B C) A");

        // Earlier versions allowed it, and made another folder after that.
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Tees.sqlite");
        for has_another in [false, true] {
            let mut library = Library::open(&path).unwrap();
            if !has_another {
                library.add_all(markdown::parse("- [A](https://a.org)"), TOP).unwrap();
            }
            library.add_bookmark("b.org", "B").unwrap();
            library.store().execute_for_test(
                "UPDATE nodes SET parent = (SELECT id FROM nodes WHERE kind = 'Page')
                 WHERE kind = 'Bookmarks'",
            );
            if has_another {
                library.store().execute_for_test(
                    "INSERT INTO nodes SELECT 99, NULL, 0, kind, url, title, name, emoji, text, \
                     locked, links FROM nodes WHERE kind = 'Bookmarks'",
                );
            }
            drop(library);
            let library = Library::open(&path).unwrap();
            assert_eq!(shape(&library), match has_another {
                false => "Bookmarks(B) A",
                true => "Bookmarks(Bookmarks(B B)) A",
            });
        }
    }

    #[test]
    fn delete_and_undo() {
        let mut library = library(OUTLINE);
        let [a, b, e] = ["A", "B", "E"].map(|label| find(&library, label));
        assert_eq!(library.branch_size(&[a, b]), 4);
        library.delete_alone(a).unwrap();
        assert_eq!(shape(&library), "P(B(C) D E) Q(F)");
        library.delete(&[e, b]).unwrap();
        assert_eq!(shape(&library), "P(D) Q(F)");
        assert_eq!(library.undo_delete(), [b, e]);
        assert_eq!(shape(&library), "P(B(C) D E) Q(F)");
        assert_eq!(library.undo_delete(), [a]);
        assert_eq!(shape(&library), "P(A(B(C) D) E) Q(F)");
        assert_eq!(library.undo_delete(), []);
    }

    #[test]
    fn discarded_rows_do_not_come_back() {
        let mut library = library(OUTLINE);
        let a = find(&library, "A");
        library.discard(a);
        assert_eq!(shape(&library), "P(B(C) D E) Q(F)");
        assert_eq!(library.undo_delete(), []);
    }

    #[test]
    fn undo_after_the_surroundings_are_gone() {
        let mut library = library(OUTLINE);
        let [a, b, p] = ["A", "B", "P"].map(|label| find(&library, label));
        library.delete(&[b]).unwrap();
        library.delete_alone(a).unwrap();
        library.delete(&[p]).unwrap();
        // Forget the last two deletions.
        library.store.save(&[], &[], 99, None, Some(3)).unwrap();
        library.store.save(&[], &[], 99, None, Some(2)).unwrap();
        assert_eq!(library.undo_delete(), [b]);
        assert_eq!(shape(&library), "B(C) Q(F)");
    }

    #[test]
    fn locked_rows_cannot_be_deleted() {
        let mut library = library(OUTLINE);
        let [a, c] = ["A", "C"].map(|label| find(&library, label));
        library.toggle_lock(c);
        assert_eq!(library.delete(&[a]), Err(Refusal::Locked(c)));
        assert_eq!(library.delete_alone(c), Err(Refusal::Locked(c)));
        library.delete_alone(a).unwrap();
        library.toggle_lock(c);
        library.delete(&[c]).unwrap();
        assert_eq!(shape(&library), "P(B D E) Q(F)");
    }

    #[test]
    fn duplicate_and_group() {
        let mut library = library("- A\n  - B\n- <https://c.com/>\n  - D");
        let [a, b, d] = ["A", "B", "D"].map(|label| find(&library, label));
        library.duplicate(find(&library, "c.com")).unwrap();
        assert_eq!(shape(&library), "A(B) c.com(D) c.com");
        let copy = library.duplicate(a).unwrap();
        assert_ne!(copy, a);
        assert_eq!(shape(&library), "A(B) A(B) c.com(D) c.com");
        library.group(&[d, b]).unwrap();
        assert_eq!(shape(&library), "A(Untitled Folder(B D)) A(B) c.com c.com");
    }

    #[test]
    fn gives_old_themes_ids() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("library");
        let old = serde_json::json!({
            "saved_themes": [{"name": "One"}, {"name": "Two"}, {"name": "Three"}],
        });
        Library::open(&path)
            .unwrap()
            .store()
            .set_value("settings", &old)
            .unwrap();
        let ids = || -> Vec<String> {
            let library = Library::open(&path).unwrap();
            let themes = &library.settings().saved_themes;
            themes.iter().map(|theme| theme.id.clone()).collect()
        };
        let first = ids();
        assert!(first.iter().all(|id| id.len() == 32));
        assert!(first.is_sorted() && first[0] != first[1] && first[1] != first[2]);
        assert_eq!(ids(), first);
    }

    #[test]
    fn upgrades_although_there_is_a_backup() {
        // A whole one, from going back to the last version, and a part of one.
        for old in [None, Some("half a backup")] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("library.db");
            let backup = directory.path().join("library.version-1.backup");
            {
                let mut library = Library::open(&path).unwrap();
                library.add_all(markdown::parse("- One\n- Two"), TOP).unwrap();
                library
                    .store()
                    .execute_for_test("DROP TABLE sync_items; PRAGMA user_version = 1;");
            }
            match old {
                Some(text) => std::fs::write(&backup, text).unwrap(),
                None => drop(std::fs::copy(&path, &backup).unwrap()),
            }
            let before = std::fs::read(&backup).unwrap();
            // What is left of a backup that was cut short does not matter either.
            std::fs::write(directory.path().join("library.version-1.partial"), "half").unwrap();
            let library = Library::open(&path);
            assert_eq!(library.map(|library| library.tree().len()).ok(), Some(2));
            assert_eq!(std::fs::read(&backup).unwrap(), before);
            assert!(directory.path().join("library.version-1-2.backup").exists());
            assert!(!directory.path().join("library.version-1.partial").exists());
        }
    }

    #[test]
    fn upgrades_a_library_without_sync() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("library.db");
        {
            let mut library = Library::open(&path).unwrap();
            library.add_all(markdown::parse("- One\n- Two"), TOP).unwrap();
            let mut settings = library.settings().clone();
            settings.search_engine = "Google".to_owned();
            library.set_settings(settings);
            library
                .store()
                .execute_for_test("DROP TABLE sync_items; PRAGMA user_version = 1;");
        }
        let library = Library::open(&path).unwrap();
        assert_eq!(library.tree().len(), 2);
        assert_eq!(library.settings().search_engine, "Google");
        assert!(library.store().sync_items().unwrap().is_empty());
        assert!(directory.path().join("library.version-1.backup").exists());
    }

    #[test]
    fn everything_is_there_after_reopening() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("new").join("Tees.sqlite");
        let mut library = Library::open(&path).unwrap();
        library.add_all(markdown::parse(OUTLINE), TOP).unwrap();
        let a = find(&library, "A");
        library.update(a, |node| {
            node.emoji = "🎥".to_owned();
            node.title = "It's \"quoted\"".to_owned();
            node.text = "Line\nline".to_owned();
            node.links = crate::LinkBehavior::InPlace;
        });
        library.toggle_lock(a);
        let mut settings = library.settings().clone();
        settings.awake_pages = 3;
        library.set_settings(settings.clone());
        let deleted = find(&library, "E");
        library.delete(&[deleted]).unwrap();
        let tree = library.tree().clone();
        let next_id = library.next_id;

        assert_eq!(Library::open(&path).err(), Some(LibraryError::InUse));
        drop(library);

        let mut library = Library::open(&path).unwrap();
        assert_eq!(*library.tree(), tree);
        assert_eq!(*library.settings(), settings);
        assert_eq!(library.next_id, next_id);
        assert_eq!(library.undo_delete(), [deleted]);
    }

    #[test]
    fn bad_files_are_reported_and_left_alone() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Tees.sqlite");
        std::fs::write(&path, "This is not a database at all. ".repeat(99)).unwrap();
        let before = std::fs::read(&path).unwrap();
        assert_eq!(Library::open(&path).err(), Some(LibraryError::Damaged));
        assert_eq!(std::fs::read(&path).unwrap(), before);

        let path = directory.path().join("Newer.sqlite");
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection.pragma_update(None, "user_version", 999).unwrap();
        drop(connection);
        assert_eq!(Library::open(&path).err(), Some(LibraryError::TooNew));
    }

    #[test]
    fn nothing_is_lost_when_saving_fails() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Tees.sqlite");
        let mut library = Library::open(&path).unwrap();
        library.add_all(markdown::parse(OUTLINE), TOP).unwrap();
        let sql = |library: &Library, sql: &str| {
            library.store.execute_for_test(sql);
        };
        sql(
            &library,
            "CREATE TEMP TRIGGER full BEFORE INSERT ON nodes
             BEGIN SELECT RAISE(ABORT, 'disk full'); END",
        );
        let a = find(&library, "A");
        library.update(a, |node| node.name = "Renamed".to_owned());
        assert!(library.take_error().is_some());
        sql(&library, "DROP TRIGGER full");
        let e = find(&library, "E");
        library.update(e, |node| node.name = "Also".to_owned());
        assert!(library.take_error().is_none());
        assert_eq!(shape(&library), "P(Renamed(B(C) D) Also) Q(F)");
    }

    #[test]
    fn visits_and_downloads() {
        let library = Library::in_memory().unwrap();
        let store = library.store();
        store.add_visit("https://a.com/", "").unwrap();
        store.add_visit("https://a.com/", "A").unwrap();
        store.add_visit("https://b.com/", "B").unwrap();
        let titles: Vec<_> = store
            .visits(9)
            .unwrap()
            .into_iter()
            .map(|v| v.title)
            .collect();
        assert_eq!(titles, ["B", "A"]);
        store.clear_visits().unwrap();
        assert!(store.visits(9).unwrap().is_empty());

        use crate::DownloadState;
        let first = store
            .add_download("https://a.com/z", Path::new("/tmp/z"))
            .unwrap();
        let second = store
            .add_download("https://a.com/y", Path::new("/tmp/y"))
            .unwrap();
        store
            .set_download_state(first, DownloadState::Finished)
            .unwrap();
        store.clear_downloads().unwrap();
        let downloads = store.downloads().unwrap();
        assert_eq!(downloads.len(), 1);
        assert_eq!(
            (downloads[0].id, downloads[0].state),
            (second, DownloadState::Running)
        );
    }

    #[test]
    fn bookmarks_live_in_a_folder_first_in_the_sidebar() {
        let mut library = library(OUTLINE);
        let bookmark = library.add_bookmark("https://servo.org/", "Servo").unwrap();
        library
            .add_bookmark("https://www.rust-lang.org/", "")
            .unwrap();
        assert_eq!(
            shape(&library),
            "Bookmarks(Servo www.rust-lang.org) P(A(B(C) D) E) Q(F)"
        );
        // Nothing goes above the folder.
        let q = find(&library, "Q");
        library.move_to(&[q], TOP).unwrap();
        assert_eq!(
            shape(&library),
            "Bookmarks(Servo www.rust-lang.org) Q(F) P(A(B(C) D) E)"
        );
        // Opening a bookmark adds a page at the end, and keeps the bookmark.
        let page = library.open_bookmark(bookmark).unwrap();
        assert_eq!(library.tree().get(page).unwrap().url, "https://servo.org/");
        assert_eq!(library.tree().get(page).unwrap().kind, NodeKind::Page);
        assert_eq!(
            shape(&library),
            "Bookmarks(Servo www.rust-lang.org) Q(F) P(A(B(C) D) E) Servo"
        );
    }

    #[test]
    fn bookmarks_and_pages_stay_on_their_own_side() {
        let mut library = library("# P\n- [A](https://a.example/)\n- [B](https://b.example/)");
        let bookmark = library.add_bookmark("https://servo.org/", "Servo").unwrap();
        let folder = library.bookmarks().unwrap();
        let (p, a) = (find(&library, "P"), find(&library, "A"));
        let refusal = Refusal::Tree(TreeError::Misplaced);
        assert_eq!(library.move_to(&[a], place(Some(folder), 0)), Err(refusal));
        assert_eq!(library.move_to(&[bookmark], TOP), Err(refusal));
        assert_eq!(
            library.move_to(&[bookmark], place(Some(p), 0)),
            Err(refusal)
        );
        assert_eq!(
            library.move_to(&[a], place(Some(bookmark), 0)),
            Err(refusal)
        );
        // A folder with a page in it cannot go in either, and nothing moves.
        let group = library.group(&[a]).unwrap();
        let b = find(&library, "B");
        assert_eq!(
            library.move_to(&[b, group], place(Some(folder), 0)),
            Err(refusal)
        );
        assert_eq!(shape(&library), "Bookmarks(Servo) P(Untitled Folder(A) B)");
        // Folders without pages can.
        let empty = library.add(Node::new(NodeKind::Folder), TOP).unwrap();
        library.move_to(&[empty], place(Some(folder), 1)).unwrap();
        assert_eq!(
            shape(&library),
            "Bookmarks(Servo Untitled Folder) P(Untitled Folder(A) B)"
        );
    }

    #[test]
    fn pages_added_to_the_bookmarks_become_bookmarks() {
        let mut library = library(
            "# P\n- [A](https://a.example/)\n  - [B](https://b.example/)\n- 📝 N\n  > Text\n  - [C](https://c.example/)",
        );
        let folder = library.bookmarks().unwrap();
        let ids = [find(&library, "P")];
        let entries = markdown::entries(library.tree(), &ids);
        library.add_all(entries, place(Some(folder), 0)).unwrap();
        assert_eq!(shape(&library), "Bookmarks(P(A(B) C)) P(A(B) N(C))");
        let bookmarks = library.tree().children(Some(folder)).to_vec();
        let p = library.tree().get(bookmarks[0]).unwrap();
        assert_eq!(p.kind, NodeKind::Folder);
        let a = library.tree().children(Some(bookmarks[0]))[0];
        assert_eq!(library.tree().get(a).unwrap().kind, NodeKind::Bookmark);
    }

    #[test]
    fn imports_bookmarks_into_a_folder_of_their_own() {
        use crate::bookmarks::Imported;
        let mut library = library("- A");
        let imported = vec![Imported::folder(
            "Bar",
            vec![
                Imported::bookmark("Servo", "https://servo.org/"),
                Imported::folder(
                    "Reading",
                    vec![Imported::bookmark("Rust", "https://www.rust-lang.org/")],
                ),
            ],
        )];
        library.import_bookmarks("From Chrome", &imported).unwrap();
        assert_eq!(
            shape(&library),
            "Bookmarks(From Chrome(Bar(Servo Reading(Rust)))) A"
        );
    }
}
