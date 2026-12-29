/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Identifies a [`Node`] for as long as the tree exists, across launches.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct NodeId(pub i64);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum NodeKind {
    /// A heading that groups everything about one part of life. Only found at the top level.
    Project,
    Page,
    Folder,
    /// A page of plain text written by the user.
    Note,
    /// The folder of bookmarks. There is at most one, first among the top-level rows.
    Bookmarks,
    /// The address of a page, kept in the folder of bookmarks. Opening it adds a new page.
    Bookmark,
}

impl NodeKind {
    /// Whether rows of this kind may be in the folder of bookmarks, or only outside of it.
    fn fits(self, in_bookmarks: bool) -> bool {
        match self {
            NodeKind::Folder => true,
            NodeKind::Bookmark => in_bookmarks,
            NodeKind::Project | NodeKind::Page | NodeKind::Note | NodeKind::Bookmarks => {
                !in_bookmarks
            },
        }
    }
}

/// What following a link from a page does.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum LinkBehavior {
    /// Follow the site exclusions in the settings.
    #[default]
    Automatic,
    /// Always add a new row.
    Branch,
    /// Always stay in the same row.
    InPlace,
}

/// A row of the sidebar.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Node {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub kind: NodeKind,
    /// The address of a page. Empty for new pages that have not been sent anywhere yet.
    pub url: String,
    /// The title that the page gave itself.
    pub title: String,
    /// The name given by the user, which wins over the title.
    pub name: String,
    /// The icon given by the user.
    pub emoji: String,
    /// The text of a note.
    pub text: String,
    /// If the node is locked, the address it was locked to.
    pub locked: Option<String>,
    pub links: LinkBehavior,
}

impl Node {
    pub fn new(kind: NodeKind) -> Self {
        Self {
            id: NodeId(0),
            parent: None,
            kind,
            url: String::new(),
            title: String::new(),
            name: String::new(),
            emoji: String::new(),
            text: String::new(),
            locked: None,
            links: LinkBehavior::default(),
        }
    }

    pub fn page(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            ..Self::new(NodeKind::Page)
        }
    }

    pub fn named(kind: NodeKind, name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::new(kind)
        }
    }

    pub fn is_locked(&self) -> bool {
        self.locked.is_some()
    }

    /// The main text of the row.
    pub fn label(&self) -> &str {
        if !self.name.is_empty() {
            return &self.name;
        }
        if !self.title.is_empty() {
            return &self.title;
        }
        match self.kind {
            NodeKind::Page if self.url.is_empty() => "New Tee",
            NodeKind::Page => self
                .url
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .trim_end_matches('/'),
            NodeKind::Project => "Untitled Project",
            NodeKind::Folder => "Untitled Folder",
            NodeKind::Note => "Untitled Note",
            NodeKind::Bookmarks => "Bookmarks",
            NodeKind::Bookmark => self
                .url
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .trim_end_matches('/'),
        }
    }

    /// The dimmer text that follows the label: the page's own title if the user renamed it.
    pub fn detail(&self) -> &str {
        let repeats_name = self
            .title
            .to_lowercase()
            .starts_with(&self.name.to_lowercase());
        match self.name.is_empty() || repeats_name {
            true => "",
            false => &self.title,
        }
    }
}

/// A position among the children of a node, or among the top-level rows.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Place {
    pub parent: Option<NodeId>,
    pub index: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TreeError {
    /// The node does not exist.
    Missing,
    /// Projects cannot be put inside of anything.
    NestedProject,
    /// A node cannot be moved into itself.
    IntoItself,
    /// Only bookmarks and folders belong in the folder of bookmarks, and bookmarks nowhere else.
    Misplaced,
}

/// Every row of the sidebar, in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinkTree {
    nodes: HashMap<NodeId, Node>,
    /// The children of every node that has any. The key of the top level is `None`.
    children: HashMap<Option<NodeId>, Vec<NodeId>>,
}

impl LinkTree {
    pub fn get(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(&id)
    }

    pub(crate) fn get_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(&id)
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn children(&self, parent: Option<NodeId>) -> &[NodeId] {
        self.children.get(&parent).map_or(&[], Vec::as_slice)
    }

    pub fn place_of(&self, id: NodeId) -> Option<Place> {
        let parent = self.get(id)?.parent;
        let index = self
            .children(parent)
            .iter()
            .position(|other| *other == id)?;
        Some(Place { parent, index })
    }

    /// The parent of a node, then its parent, and so on.
    pub fn ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> {
        std::iter::successors(self.get(id).and_then(|node| node.parent), |id| {
            self.get(*id).and_then(|node| node.parent)
        })
    }

    /// The top-level node that contains a node, which can be the node itself.
    pub fn root_of(&self, id: NodeId) -> NodeId {
        self.ancestors(id).last().unwrap_or(id)
    }

    pub fn is_within(&self, id: NodeId, ancestor: NodeId) -> bool {
        id == ancestor || self.ancestors(id).any(|other| other == ancestor)
    }

    /// A node and everything beneath it, in the order that the sidebar shows them.
    pub fn branch(&self, id: NodeId) -> Vec<NodeId> {
        let mut result = Vec::new();
        let mut pending = vec![id];
        while let Some(id) = pending.pop() {
            if self.nodes.contains_key(&id) {
                result.push(id);
                pending.extend(self.children(Some(id)).iter().rev());
            }
        }
        result
    }

    /// Every node, in the order that the sidebar shows them.
    pub fn all(&self) -> Vec<NodeId> {
        self.children(None)
            .iter()
            .flat_map(|id| self.branch(*id))
            .collect()
    }

    /// Every node with its place, in the order that the sidebar shows them.
    pub(crate) fn with_places(&self) -> Vec<(&Node, Place)> {
        let mut result = Vec::with_capacity(self.len());
        let mut pending = vec![(None, 0)];
        while let Some((parent, index)) = pending.pop() {
            let Some(id) = self.children(parent).get(index).copied() else {
                continue;
            };
            pending.push((parent, index + 1));
            pending.push((Some(id), 0));
            if let Some(node) = self.get(id) {
                result.push((node, Place { parent, index }));
            }
        }
        result
    }

    /// Leave out every node that is inside another one of the given nodes, and sort the rest in
    /// the order that the sidebar shows them.
    pub fn outermost(&self, ids: &[NodeId]) -> Vec<NodeId> {
        let mut result: Vec<_> = ids
            .iter()
            .copied()
            .filter(|id| self.get(*id).is_some())
            .filter(|id| !self.ancestors(*id).any(|ancestor| ids.contains(&ancestor)))
            .collect();
        result.sort_by_cached_key(|id| self.path(*id));
        result.dedup();
        result
    }

    /// The position of a node and each of its ancestors, outermost first.
    fn path(&self, id: NodeId) -> Vec<usize> {
        let mut path: Vec<_> = std::iter::once(id)
            .chain(self.ancestors(id))
            .filter_map(|id| Some(self.place_of(id)?.index))
            .collect();
        path.reverse();
        path
    }

    pub(crate) fn check_place(&self, kind: NodeKind, place: Place) -> Result<(), TreeError> {
        match place.parent {
            Some(_) if kind == NodeKind::Project => Err(TreeError::NestedProject),
            Some(_) if kind == NodeKind::Bookmarks => Err(TreeError::Misplaced),
            Some(parent) if self.get(parent).is_none() => Err(TreeError::Missing),
            _ if !kind.fits(self.is_in_bookmarks(place.parent)) => Err(TreeError::Misplaced),
            _ => Ok(()),
        }
    }

    /// Whether a node, and everything beneath it, may move to a place.
    pub fn can_move(&self, id: NodeId, place: Place) -> bool {
        self.check_move(id, place).is_ok() &&
            !place
                .parent
                .is_some_and(|parent| self.is_within(parent, id))
    }

    /// Whether a node, and everything beneath it, may move to a place.
    pub(crate) fn check_move(&self, id: NodeId, place: Place) -> Result<(), TreeError> {
        let node = self.get(id).ok_or(TreeError::Missing)?;
        self.check_place(node.kind, place)?;
        let in_bookmarks = self.is_in_bookmarks(place.parent);
        match self
            .branch(id)
            .iter()
            .filter_map(|id| self.get(*id))
            .all(|node| node.kind.fits(in_bookmarks))
        {
            true => Ok(()),
            false => Err(TreeError::Misplaced),
        }
    }

    /// Whether the children of `parent` are in the folder of bookmarks.
    pub fn is_in_bookmarks(&self, parent: Option<NodeId>) -> bool {
        parent.is_some_and(|parent| {
            std::iter::once(parent)
                .chain(self.ancestors(parent))
                .any(|id| {
                    self.get(id)
                        .is_some_and(|node| node.kind == NodeKind::Bookmarks)
                })
        })
    }

    /// The folder of bookmarks, if there is one.
    pub fn bookmarks(&self) -> Option<NodeId> {
        self.children(None).iter().copied().find(|id| {
            self.get(*id)
                .is_some_and(|node| node.kind == NodeKind::Bookmarks)
        })
    }

    /// Keep the folder of bookmarks first: nothing else goes above it.
    pub(crate) fn below_bookmarks(&self, kind: NodeKind, place: Place) -> Place {
        match place.parent.is_none() && kind != NodeKind::Bookmarks && self.bookmarks().is_some() {
            true => Place {
                index: place.index.max(1),
                ..place
            },
            false => place,
        }
    }

    /// Add a node that already has an id. The index is limited to the number of children.
    pub(crate) fn insert(&mut self, mut node: Node, place: Place) -> Result<(), TreeError> {
        self.check_place(node.kind, place)?;
        let place = self.below_bookmarks(node.kind, place);
        node.parent = place.parent;
        let siblings = self.children.entry(place.parent).or_default();
        siblings.insert(place.index.min(siblings.len()), node.id);
        self.nodes.insert(node.id, node);
        Ok(())
    }

    /// Move a node and everything beneath it. The index is the one that the node should have
    /// after the move.
    pub(crate) fn relocate(&mut self, id: NodeId, place: Place) -> Result<(), TreeError> {
        let node = self.get(id).ok_or(TreeError::Missing)?;
        self.check_move(id, place)?;
        let place = self.below_bookmarks(node.kind, place);
        if place
            .parent
            .is_some_and(|parent| self.is_within(parent, id))
        {
            return Err(TreeError::IntoItself);
        }
        self.detach(id);
        let siblings = self.children.entry(place.parent).or_default();
        siblings.insert(place.index.min(siblings.len()), id);
        self.nodes.get_mut(&id).expect("Checked above").parent = place.parent;
        Ok(())
    }

    /// Remove a node and everything beneath it.
    pub(crate) fn remove_branch(&mut self, id: NodeId) {
        let branch = self.branch(id);
        self.detach(id);
        for id in branch {
            self.nodes.remove(&id);
            self.children.remove(&Some(id));
        }
    }

    fn detach(&mut self, id: NodeId) {
        let Some(parent) = self.get(id).map(|node| node.parent) else {
            return;
        };
        if let Some(siblings) = self.children.get_mut(&parent) {
            siblings.retain(|other| *other != id);
            if siblings.is_empty() {
                self.children.remove(&parent);
            }
        }
    }
}

#[cfg(test)]
mod detail_tests {
    use super::*;

    fn page(name: &str, title: &str) -> Node {
        Node {
            name: name.into(),
            title: title.into(),
            ..Node::new(NodeKind::Page)
        }
    }

    #[test]
    fn shows_the_title_beside_a_name_that_says_something_else() {
        assert_eq!(page("Work mail", "Inbox (3)").detail(), "Inbox (3)");
    }

    #[test]
    fn leaves_out_a_title_that_repeats_the_name() {
        assert_eq!(page("GitHub", "GitHub · Change is constant").detail(), "");
        assert_eq!(page("github", "GitHub").detail(), "");
        assert_eq!(page("", "GitHub").detail(), "");
    }
}
