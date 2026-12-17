/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use url::Url;

use crate::{LinkBehavior, LinkTree, NodeId, Settings};

/// What should happen when a link is followed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LinkDecision {
    /// Load the link in the row that it was followed from.
    InPlace,
    /// Add a row beneath the one that the link was followed from.
    Branch,
    /// Show a row that already has this page.
    Existing(NodeId),
}

/// Whether a page may send the user to an address. Pages from the internet must not reach the
/// files of the user or the insides of the browser. They cannot show `data:` addresses as a whole
/// page either, as those are good at pretending to be some other site.
pub fn may_navigate(from: &str, to: &Url) -> bool {
    let is_local = Url::parse(from).is_ok_and(|from| matches!(from.scheme(), "file"));
    match to.scheme() {
        "http" | "https" | "blob" | "javascript" => true,
        "about" => matches!(to.path(), "blank" | "srcdoc"),
        "file" | "data" => is_local,
        _ => false,
    }
}

/// Decide what following a link from a row does.
pub fn decide_link(tree: &LinkTree, settings: &Settings, from: NodeId, to: &Url) -> LinkDecision {
    let Some(node) = tree.get(from) else {
        return LinkDecision::InPlace;
    };
    if !matches!(
        to.scheme(),
        "http" | "https" | "file" | "data" | "about" | "servo"
    ) {
        return LinkDecision::InPlace;
    }
    let in_place = match node.links {
        LinkBehavior::Branch => false,
        LinkBehavior::InPlace => true,
        LinkBehavior::Automatic => Url::parse(&node.url)
            .ok()
            .and_then(|url| url.host_str().map(|host| settings.is_excluded(host)))
            .unwrap_or(false),
    };
    if in_place || same_page(&node.url, to.as_str()) {
        return LinkDecision::InPlace;
    }
    tree.branch(tree.root_of(from))
        .into_iter()
        .find(|id| {
            tree.get(*id)
                .is_some_and(|node| same_page(&node.url, to.as_str()))
        })
        .map_or(LinkDecision::Branch, LinkDecision::Existing)
}

/// Whether two addresses are the same, ignoring anchors.
pub fn same_page(a: &str, b: &str) -> bool {
    let without_anchor = |url: &str| url.split('#').next().unwrap_or_default().to_owned();
    !a.is_empty() && without_anchor(a) == without_anchor(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Node, NodeKind, Place};

    fn tree() -> LinkTree {
        let mut tree = LinkTree::default();
        let mut add = |id, url: &str, parent: Option<i64>| {
            let kind = match url.is_empty() {
                true => NodeKind::Project,
                false => NodeKind::Page,
            };
            let node = Node {
                id: NodeId(id),
                url: url.to_owned(),
                ..Node::new(kind)
            };
            let place = Place {
                parent: parent.map(NodeId),
                index: 99,
            };
            tree.insert(node, place).unwrap();
        };
        add(1, "", None);
        add(2, "https://a.com/", Some(1));
        add(3, "https://a.com/b#x", Some(2));
        add(4, "", None);
        add(5, "https://a.com/c", Some(4));
        tree
    }

    fn decide(tree: &LinkTree, from: i64, to: &str) -> LinkDecision {
        decide_link(
            tree,
            &Settings::default(),
            NodeId(from),
            &Url::parse(to).unwrap(),
        )
    }

    #[test]
    fn links_branch_unless_the_page_is_already_in_the_tee() {
        let tree = tree();
        assert_eq!(decide(&tree, 2, "https://a.com/new"), LinkDecision::Branch);
        assert_eq!(
            decide(&tree, 2, "https://a.com/b#y"),
            LinkDecision::Existing(NodeId(3))
        );
        // The page is open in another project, which does not count.
        assert_eq!(decide(&tree, 2, "https://a.com/c"), LinkDecision::Branch);
        assert_eq!(
            decide(&tree, 2, "https://a.com/#top"),
            LinkDecision::InPlace
        );
        assert_eq!(decide(&tree, 2, "mailto:a@b.c"), LinkDecision::InPlace);
    }

    #[test]
    fn pages_cannot_go_everywhere() {
        let may = |from: &str, to: &str| may_navigate(from, &Url::parse(to).unwrap());
        for to in [
            "http://b.com",
            "https://b.com",
            "about:blank",
            "javascript:void(0)",
        ] {
            assert!(may("https://a.com/", to), "{to}");
        }
        for to in [
            "file:///etc/passwd",
            "data:text/html,x",
            "about:config",
            "servo:preferences",
        ] {
            assert!(!may("https://a.com/", to), "{to}");
        }
        assert!(may("file:///a.html", "file:///b.html"));
        assert!(!may("", "file:///b.html"));
    }

    #[test]
    fn behavior_and_exclusions() {
        let mut tree = tree();
        tree.get_mut(NodeId(2)).unwrap().links = LinkBehavior::InPlace;
        assert_eq!(decide(&tree, 2, "https://a.com/new"), LinkDecision::InPlace);
        tree.get_mut(NodeId(2)).unwrap().links = LinkBehavior::Automatic;
        tree.get_mut(NodeId(2)).unwrap().url = "https://mail.google.com/x".to_owned();
        assert_eq!(decide(&tree, 2, "https://a.com/new"), LinkDecision::InPlace);
        tree.get_mut(NodeId(2)).unwrap().links = LinkBehavior::Branch;
        assert_eq!(decide(&tree, 2, "https://a.com/new"), LinkDecision::Branch);
    }
}
