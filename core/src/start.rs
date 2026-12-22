/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! What the start page lists: some bookmarks, and the pages visited last.

use crate::store::Visit;
use crate::{LinkTree, NodeId, NodeKind};

/// A page that the start page links to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Link {
    pub title: String,
    /// The site, as people read it, such as `github.com`.
    pub site: String,
    pub url: String,
    /// Whether it is a starred bookmark.
    pub is_starred: bool,
}

impl Link {
    fn new(title: &str, url: &str) -> Link {
        let site = crate::site(url);
        Link {
            title: match title.trim() {
                "" => site.clone(),
                title => title.to_owned(),
            },
            site,
            url: url.to_owned(),
            is_starred: false,
        }
    }
}

/// Every bookmark, in the order of the folder of bookmarks, folders opened.
fn all_bookmarks(tree: &LinkTree) -> Vec<NodeId> {
    let mut pending: Vec<_> = match tree.bookmarks() {
        Some(folder) => tree.children(Some(folder)).iter().rev().copied().collect(),
        None => Vec::new(),
    };
    let mut found = Vec::new();
    while let Some(id) = pending.pop() {
        let Some(node) = tree.get(id) else {
            continue;
        };
        match node.kind {
            NodeKind::Bookmark if !node.url.is_empty() => found.push(id),
            _ => pending.extend(tree.children(Some(id)).iter().rev()),
        }
    }
    found
}

/// Up to `limit` bookmarks: the `starred` ones first, then the others, each in the order of the
/// folder of bookmarks.
pub fn bookmarks(tree: &LinkTree, starred: &[NodeId], limit: usize) -> Vec<Link> {
    let (first, rest): (Vec<_>, Vec<_>) = all_bookmarks(tree)
        .into_iter()
        .partition(|id| starred.contains(id));
    first
        .into_iter()
        .chain(rest)
        .take(limit)
        .filter_map(|id| Some((id, tree.get(id)?)))
        .map(|(id, node)| Link {
            is_starred: starred.contains(&id),
            ..Link::new(node.label(), &node.url)
        })
        .collect()
}

/// The last `limit` pages visited, newest first, each once. Pages without a site, such as
/// `about:blank`, are left out.
pub fn recent(visits: &[Visit], limit: usize) -> Vec<Link> {
    let mut links: Vec<Link> = Vec::new();
    for visit in visits {
        if links.len() == limit {
            break;
        }
        let has_site = url::Url::parse(&visit.url).is_ok_and(|url| url.has_host());
        if has_site && links.iter().all(|link| link.url != visit.url) {
            links.push(Link::new(&visit.title, &visit.url));
        }
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Library, Place, markdown};

    fn visit(url: &str, title: &str) -> Visit {
        Visit {
            id: 0,
            url: url.into(),
            title: title.into(),
            time: 0,
        }
    }

    #[test]
    fn lists_the_first_bookmarks_in_order() {
        let mut library = Library::in_memory().unwrap();
        let folder = library.bookmarks().unwrap();
        let entries = markdown::parse(
            "- [GitHub](https://github.com/)\n- Folder\n  - [Rust](https://www.rust-lang.org/)\n- [Example](https://example.com/)",
        );
        let place = Place {
            parent: Some(folder),
            index: 0,
        };
        library.add_all(entries, place).unwrap();
        let links = bookmarks(library.tree(), &[], 2);
        assert_eq!(
            links,
            vec![
                Link {
                    title: "GitHub".into(),
                    site: "github.com".into(),
                    url: "https://github.com/".into(),
                    is_starred: false,
                },
                Link {
                    title: "Rust".into(),
                    site: "rust-lang.org".into(),
                    url: "https://www.rust-lang.org/".into(),
                    is_starred: false,
                },
            ]
        );
        assert!(bookmarks(&LinkTree::default(), &[], 6).is_empty());
    }

    #[test]
    fn lists_starred_bookmarks_first_then_the_others_in_order() {
        let mut library = Library::in_memory().unwrap();
        let folder = library.bookmarks().unwrap();
        let entries = markdown::parse(
            "- [A](https://a.com/)\n- [B](https://b.com/)\n- [C](https://c.com/)\n- [D](https://d.com/)",
        );
        let place = Place {
            parent: Some(folder),
            index: 0,
        };
        let ids = library.add_all(entries, place).unwrap();
        let titles = |starred: &[crate::NodeId], limit| -> Vec<String> {
            bookmarks(library.tree(), starred, limit)
                .into_iter()
                .map(|link| link.title)
                .collect()
        };
        assert_eq!(titles(&[ids[2]], 3), ["C", "A", "B"]);
        let marked: Vec<_> = bookmarks(library.tree(), &[ids[2]], 2)
            .into_iter()
            .map(|link| link.is_starred)
            .collect();
        assert_eq!(marked, [true, false]);
        assert_eq!(titles(&[ids[3], ids[1]], 2), ["B", "D"]);
        // A star on something that is gone, or not a bookmark, counts for nothing.
        assert_eq!(titles(&[crate::NodeId(999), folder], 2), ["A", "B"]);
    }

    #[test]
    fn lists_each_recent_page_once() {
        let visits = [
            visit("https://github.com/", "GitHub"),
            visit("https://example.com/", ""),
            visit("https://github.com/", "GitHub"),
            visit("about:blank", ""),
            visit("https://en.wikipedia.org/", "Wikipedia"),
        ];
        let links = recent(&visits, 2);
        assert_eq!(
            links,
            vec![
                Link {
                    title: "GitHub".into(),
                    site: "github.com".into(),
                    url: "https://github.com/".into(),
                    is_starred: false,
                },
                Link {
                    title: "example.com".into(),
                    site: "example.com".into(),
                    url: "https://example.com/".into(),
                    is_starred: false,
                },
            ]
        );
    }
}
