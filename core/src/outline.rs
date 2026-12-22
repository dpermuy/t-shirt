/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::collections::HashSet;

use crate::{LinkTree, NodeId};

/// A row that a sidebar shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    pub id: NodeId,
    pub depth: usize,
    pub has_children: bool,
    pub is_expanded: bool,
}

/// Which rows of the tree one window shows. Every window has its own.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outline {
    collapsed: HashSet<NodeId>,
    /// If set, only the top-level row with this node in it is shown.
    pub focus: Option<NodeId>,
    /// Whether the folder of bookmarks, and so every bookmark, is left out.
    pub hides_bookmarks: bool,
}

impl Outline {
    pub fn new(collapsed: impl IntoIterator<Item = NodeId>) -> Self {
        Self {
            collapsed: collapsed.into_iter().collect(),
            focus: None,
            hides_bookmarks: false,
        }
    }

    /// Every collapsed node that still exists, in a stable order.
    pub fn collapsed(&self, tree: &LinkTree) -> Vec<NodeId> {
        let mut result: Vec<_> = self.collapsed.iter().copied().collect();
        result.retain(|id| tree.get(*id).is_some());
        result.sort_unstable();
        result
    }

    pub fn rows(&self, tree: &LinkTree) -> Vec<Row> {
        let focus = self.focus.filter(|id| tree.get(*id).is_some());
        let mut pending: Vec<_> = match focus {
            Some(id) => vec![(tree.root_of(id), 0)],
            None => tree
                .children(None)
                .iter()
                .rev()
                .filter(|id| !self.hides_bookmarks || Some(**id) != tree.bookmarks())
                .map(|id| (*id, 0))
                .collect(),
        };
        let mut result = Vec::new();
        while let Some((id, depth)) = pending.pop() {
            let children = tree.children(Some(id));
            let is_expanded = !children.is_empty() && !self.collapsed.contains(&id);
            result.push(Row {
                id,
                depth,
                has_children: !children.is_empty(),
                is_expanded,
            });
            if is_expanded {
                pending.extend(children.iter().rev().map(|id| (*id, depth + 1)));
            }
        }
        result
    }

    pub fn is_collapsed(&self, tree: &LinkTree, id: NodeId) -> bool {
        self.collapsed.contains(&id) && !tree.children(Some(id)).is_empty()
    }

    pub fn collapse(&mut self, id: NodeId) {
        self.collapsed.insert(id);
    }

    pub fn expand(&mut self, id: NodeId) {
        self.collapsed.remove(&id);
    }

    /// Expand a node and everything beneath it.
    pub fn expand_all(&mut self, tree: &LinkTree, id: NodeId) {
        for id in tree.branch(id) {
            self.expand(id);
        }
    }

    /// Expand everything around a node so that it has a row.
    pub fn reveal(&mut self, tree: &LinkTree, id: NodeId) {
        for id in tree.ancestors(id) {
            self.expand(id);
        }
        if self.focus.is_some() {
            self.focus = Some(id);
        }
    }

    /// Collapse everything, except for what is around a node.
    pub fn collapse_others(&mut self, tree: &LinkTree, id: Option<NodeId>) {
        self.collapsed = tree
            .all()
            .into_iter()
            .filter(|id| !tree.children(Some(*id)).is_empty())
            .collect();
        if let Some(id) = id {
            for id in std::iter::once(id).chain(tree.ancestors(id)) {
                self.expand(id);
            }
        }
    }

    /// The node itself if it has a row, or else the closest one around it that does.
    pub fn visible(&self, tree: &LinkTree, id: NodeId) -> NodeId {
        tree.ancestors(id)
            .filter(|ancestor| self.collapsed.contains(ancestor))
            .last()
            .unwrap_or(id)
    }

    /// The row a number of steps below another one, or above it for negative steps.
    pub fn step(&self, tree: &LinkTree, from: Option<NodeId>, steps: isize) -> Option<NodeId> {
        let rows = self.rows(tree);
        let from = from.map(|id| self.visible(tree, id));
        match rows.iter().position(|row| Some(row.id) == from) {
            Some(index) => rows.get(index.checked_add_signed(steps)?).map(|row| row.id),
            None => rows.first().map(|row| row.id),
        }
    }

    /// What to select when nodes are about to be deleted, as [`successor`] chooses it for the
    /// first of their rows.
    pub fn after_removal(&self, tree: &LinkTree, ids: &[NodeId]) -> Option<NodeId> {
        let rows = self.rows(tree);
        let is_removed = |row: &Row| ids.iter().any(|removed| tree.is_within(row.id, *removed));
        let first = rows.iter().find(|row| is_removed(row))?.id;
        let remaining: Vec<_> = rows
            .iter()
            .copied()
            .filter(|row| !is_removed(row))
            .collect();
        successor(&rows, &remaining, first)
    }
}

/// The row to show after the rows in `old_rows` that are missing from `new_rows` were closed,
/// `selected` among them. A closed sub-Tee gives way to the row above it in the same Tee, so
/// that closing stays inside that Tee; anything else gives way to the next row down, or to the
/// row above when it was the last.
pub fn successor(old_rows: &[Row], new_rows: &[Row], selected: NodeId) -> Option<NodeId> {
    let remains = |row: &&Row| new_rows.iter().any(|new| new.id == row.id);
    let index = old_rows.iter().position(|row| row.id == selected)?;
    if old_rows[index].depth > 0 {
        let top = old_rows[..index].iter().rposition(|row| row.depth == 0);
        let same_tee = top.map_or(&old_rows[..0], |top| &old_rows[top..index]);
        if let Some(row) = same_tee.iter().rev().find(remains) {
            return Some(row.id);
        }
    }
    old_rows[index..]
        .iter()
        .find(remains)
        .or_else(|| old_rows[..index].iter().rev().find(remains))
        .map(|row| row.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Library, Place, markdown};

    fn library() -> Library {
        let mut library = Library::in_memory().unwrap();
        let place = Place {
            parent: None,
            index: 0,
        };
        // The ids go from 1 to 7 in this order.
        let entries = markdown::parse("# 1\n- 2\n  - 3\n    - 4\n  - 5\n# 6\n- 7");
        library.add_all(entries, place).unwrap();
        library
    }

    fn rows(outline: &Outline, tree: &LinkTree) -> Vec<(i64, usize)> {
        let rows = outline.rows(tree).into_iter();
        rows.map(|row| (row.id.0, row.depth)).collect()
    }

    #[test]
    fn leaves_out_hidden_bookmarks() {
        let mut library = library();
        let folder = library.bookmarks().unwrap();
        library
            .add_bookmark("https://example.com/", "Example")
            .unwrap();
        let tree = library.tree();
        let mut outline = Outline::default();
        assert_eq!(outline.rows(tree)[0].id, folder);
        outline.hides_bookmarks = true;
        let rows = outline.rows(tree);
        assert!(rows.iter().all(|row| tree.is_in_bookmarks(Some(row.id)) == false));
        assert_eq!(rows.len(), 7);
    }

    #[test]
    fn closing_a_subtee_selects_the_row_above_in_its_tee() {
        let library = library();
        let tree = library.tree();
        let outline = Outline::default();
        // 5 is the last child of 2, so the row below it is the next Tee.
        assert_eq!(outline.after_removal(tree, &[NodeId(5)]), Some(NodeId(4)));
        assert_eq!(outline.after_removal(tree, &[NodeId(3)]), Some(NodeId(2)));
        assert_eq!(outline.after_removal(tree, &[NodeId(1)]), Some(NodeId(6)));
    }

    #[test]
    fn collapsing() {
        let library = library();
        let tree = library.tree();
        let mut outline = Outline::default();
        let all = [(1, 0), (2, 1), (3, 2), (4, 3), (5, 2), (6, 0), (7, 1)];
        assert_eq!(rows(&outline, tree), all);
        outline.collapse(NodeId(3));
        outline.collapse(NodeId(1));
        assert_eq!(rows(&outline, tree), [(1, 0), (6, 0), (7, 1)]);
        assert_eq!(outline.visible(tree, NodeId(4)), NodeId(1));
        assert_eq!(outline.step(tree, Some(NodeId(4)), 1), Some(NodeId(6)));
        outline.reveal(tree, NodeId(4));
        assert_eq!(rows(&outline, tree), all);
        outline.collapse_others(tree, Some(NodeId(3)));
        assert_eq!(
            rows(&outline, tree),
            [(1, 0), (2, 1), (3, 2), (4, 3), (5, 2), (6, 0)]
        );
        outline.expand_all(tree, NodeId(6));
        assert_eq!(rows(&outline, tree), all);
    }

    #[test]
    fn focus_shows_one_top_level_row() {
        let library = library();
        let tree = library.tree();
        let mut outline = Outline::default();
        outline.focus = Some(NodeId(7));
        assert_eq!(rows(&outline, tree), [(6, 0), (7, 1)]);
        outline.reveal(tree, NodeId(4));
        assert_eq!(rows(&outline, tree).len(), 5);
        outline.focus = Some(NodeId(99));
        assert_eq!(rows(&outline, tree).len(), 7);
    }

    #[test]
    fn steps_and_removal() {
        let library = library();
        let tree = library.tree();
        let outline = Outline::default();
        assert_eq!(outline.step(tree, Some(NodeId(1)), -1), None);
        assert_eq!(outline.step(tree, Some(NodeId(7)), 1), None);
        assert_eq!(outline.step(tree, None, 1), Some(NodeId(1)));
        assert_eq!(outline.after_removal(tree, &[NodeId(3)]), Some(NodeId(2)));
        assert_eq!(outline.after_removal(tree, &[NodeId(6)]), Some(NodeId(5)));
        assert_eq!(outline.after_removal(tree, &[NodeId(1), NodeId(6)]), None);
    }
}

#[cfg(test)]
mod successor_tests {
    use super::*;

    fn rows(rows: &[(i64, usize)]) -> Vec<Row> {
        rows.iter()
            .map(|&(id, depth)| Row {
                id: NodeId(id),
                depth,
                has_children: false,
                is_expanded: true,
            })
            .collect()
    }

    const ALL: [(i64, usize); 6] = [(1, 0), (2, 1), (3, 1), (4, 0), (5, 1), (6, 0)];

    fn after_closing(closed: &[i64], selected: i64) -> Option<i64> {
        let old = rows(&ALL);
        let new: Vec<_> = old
            .iter()
            .copied()
            .filter(|row| !closed.contains(&row.id.0))
            .collect();
        successor(&old, &new, NodeId(selected)).map(|id| id.0)
    }

    #[test]
    fn closing_a_subtee_stays_in_its_tee_going_up() {
        assert_eq!(after_closing(&[3], 3), Some(2));
        assert_eq!(after_closing(&[2], 2), Some(1));
        assert_eq!(after_closing(&[5], 5), Some(4));
    }

    #[test]
    fn closing_a_tee_goes_down_then_up() {
        assert_eq!(after_closing(&[1, 2, 3], 1), Some(4));
        assert_eq!(after_closing(&[6], 6), Some(5));
    }

    #[test]
    fn closing_a_subtee_with_its_tee_leaves_the_tee() {
        assert_eq!(after_closing(&[4, 5], 5), Some(6));
    }
}
