/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Bookmarks brought over from other browsers.
//!
//! Every browser keeps its bookmarks in a file of its own. This reads them into [`Imported`]
//! bookmarks and folders, which become rows of the Bookmarks folder. Finding the files is left to
//! the user interface, which knows where each browser keeps them.

use std::path::Path;

use serde::Deserialize;

use crate::markdown::Entry;
use crate::tree::{LinkTree, Node, NodeId, NodeKind};

/// A bookmark, or a folder of them when it has no address.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Imported {
    pub title: String,
    pub url: Option<String>,
    pub children: Vec<Imported>,
}

impl Imported {
    pub fn bookmark(title: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            url: Some(url.into()),
            children: Vec::new(),
        }
    }

    pub fn folder(title: impl Into<String>, children: Vec<Imported>) -> Self {
        Self {
            title: title.into(),
            url: None,
            children,
        }
    }

    /// How many bookmarks there are, in folders or not.
    pub fn count(items: &[Imported]) -> usize {
        items
            .iter()
            .map(|item| match item.url {
                Some(_) => 1,
                None => Self::count(&item.children),
            })
            .sum()
    }
}

/// Only addresses that a browser can open again are worth bringing over.
fn is_worth_keeping(url: &str) -> bool {
    ["http://", "https://", "file://"].iter().any(|scheme| {
        url.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    })
}

/// Leave out folders that end up empty.
fn without_empty_folders(items: Vec<Imported>) -> Vec<Imported> {
    items
        .into_iter()
        .filter_map(|mut item| match item.url {
            Some(ref url) => is_worth_keeping(url).then_some(item),
            None => {
                item.children = without_empty_folders(item.children);
                (!item.children.is_empty()).then_some(item)
            },
        })
        .collect()
}

/// The rows for bookmarks, `depth` levels deep.
pub fn entries(items: &[Imported], depth: usize) -> Vec<Entry> {
    let mut result = Vec::new();
    for item in items {
        let node = match &item.url {
            Some(url) => Node {
                url: url.clone(),
                title: item.title.clone(),
                ..Node::new(NodeKind::Bookmark)
            },
            None => Node::named(NodeKind::Folder, item.title.clone()),
        };
        result.push(Entry { depth, node });
        result.extend(entries(&item.children, depth + 1));
    }
    result
}

/// The `Bookmarks` file of Chrome and of the browsers made from it: Brave, Edge, Arc and others.
pub fn from_chrome(json: &str) -> Result<Vec<Imported>, String> {
    #[derive(Deserialize)]
    struct File {
        roots: Roots,
    }
    #[derive(Deserialize)]
    struct Roots {
        bookmark_bar: Option<Item>,
        other: Option<Item>,
        synced: Option<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        #[serde(default)]
        name: String,
        #[serde(rename = "type")]
        kind: String,
        url: Option<String>,
        #[serde(default)]
        children: Vec<Item>,
    }
    fn convert(item: Item) -> Imported {
        match (item.kind.as_str(), item.url) {
            ("url", Some(url)) => Imported::bookmark(item.name, url),
            _ => Imported::folder(item.name, item.children.into_iter().map(convert).collect()),
        }
    }
    let file: File = serde_json::from_str(json).map_err(|error| error.to_string())?;
    let roots = [file.roots.bookmark_bar, file.roots.other, file.roots.synced];
    Ok(without_empty_folders(
        roots.into_iter().flatten().map(convert).collect(),
    ))
}

/// Safari's `Bookmarks.plist`, turned into XML, as `plutil -convert xml1` does.
pub fn from_safari(xml: &str) -> Result<Vec<Imported>, String> {
    let root = plist::parse(xml)?;
    let children = root
        .get("Children")
        .map(plist::Value::items)
        .unwrap_or_default();
    Ok(without_empty_folders(
        children.iter().filter_map(safari_item).collect(),
    ))
}

fn safari_item(value: &plist::Value) -> Option<Imported> {
    let string = |key: &str| value.get(key).and_then(plist::Value::text);
    match string("WebBookmarkType")? {
        "WebBookmarkTypeLeaf" => {
            let title = value
                .get("URIDictionary")
                .and_then(|uri| uri.get("title"))
                .and_then(plist::Value::text)
                .unwrap_or_default();
            Some(Imported::bookmark(title, string("URLString")?))
        },
        "WebBookmarkTypeList" => {
            let title = match string("Title")? {
                "BookmarksBar" => "Favorites",
                "BookmarksMenu" => "Bookmarks Menu",
                "com.apple.ReadingList" => "Reading List",
                title => title,
            };
            let children = value
                .get("Children")
                .map(plist::Value::items)
                .unwrap_or_default();
            Some(Imported::folder(
                title,
                children.iter().filter_map(safari_item).collect(),
            ))
        },
        // History and other places that are not bookmarks.
        _ => None,
    }
}

/// Firefox's `places.sqlite`. Firefox keeps it locked while it runs, so this should be a copy.
pub fn from_firefox(path: &Path) -> Result<Vec<Imported>, String> {
    let connection =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|error| error.to_string())?;
    // Type 1 is a bookmark, type 2 a folder.
    let mut statement = connection
        .prepare(
            "SELECT b.id, b.parent, b.type, IFNULL(b.title, ''), p.url FROM moz_bookmarks b \
             LEFT JOIN moz_places p ON p.id = b.fk WHERE b.type IN (1, 2) \
             ORDER BY b.parent, b.position",
        )
        .map_err(|error| error.to_string())?;
    let rows: Vec<(i64, i64, i64, String, Option<String>)> = statement
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .and_then(Iterator::collect)
        .map_err(|error| error.to_string())?;
    fn children_of(
        parent: i64,
        rows: &[(i64, i64, i64, String, Option<String>)],
        depth: usize,
    ) -> Vec<Imported> {
        if depth > 64 {
            return Vec::new();
        }
        rows.iter()
            .filter(|row| row.1 == parent && row.0 != parent)
            .filter_map(|(id, _, kind, title, url)| match (kind, url) {
                (1, Some(url)) => Some(Imported::bookmark(title.clone(), url.clone())),
                (2, _) => Some(Imported::folder(
                    title.clone(),
                    children_of(*id, rows, depth + 1),
                )),
                _ => None,
            })
            .collect()
    }
    // The root is 1; its folders are the menu, the toolbar, other bookmarks and mobile ones.
    let names = |title: &str| match title {
        "menu" => "Bookmarks Menu".to_owned(),
        "toolbar" => "Bookmarks Toolbar".to_owned(),
        "unfiled" => "Other Bookmarks".to_owned(),
        "mobile" => "Mobile Bookmarks".to_owned(),
        title => title.to_owned(),
    };
    let roots = children_of(1, &rows, 0)
        .into_iter()
        .map(|mut folder| {
            folder.title = names(&folder.title);
            folder
        })
        .collect();
    Ok(without_empty_folders(roots))
}

/// Just enough of property lists in XML to read Safari's bookmarks.
mod plist {
    use std::collections::HashMap;

    use xml::reader::{EventReader, XmlEvent};

    #[derive(Debug)]
    pub enum Value {
        Dictionary(HashMap<String, Value>),
        Array(Vec<Value>),
        Text(String),
        Other,
    }

    impl Value {
        pub fn get(&self, key: &str) -> Option<&Value> {
            match self {
                Value::Dictionary(entries) => entries.get(key),
                _ => None,
            }
        }

        pub fn text(&self) -> Option<&str> {
            match self {
                Value::Text(text) => Some(text),
                _ => None,
            }
        }

        pub fn items(&self) -> &[Value] {
            match self {
                Value::Array(items) => items,
                _ => &[],
            }
        }
    }

    /// The outermost value of a property list.
    pub fn parse(xml: &str) -> Result<Value, String> {
        let mut events = EventReader::from_str(xml).into_iter();
        loop {
            match events.next() {
                Some(Ok(XmlEvent::StartElement { name, .. })) if name.local_name != "plist" => {
                    return value(&name.local_name, &mut events);
                },
                Some(Ok(_)) => {},
                Some(Err(error)) => return Err(error.to_string()),
                None => return Err("The property list is empty".into()),
            }
        }
    }

    /// The value of the element `tag`, which has just started.
    fn value(
        tag: &str,
        events: &mut impl Iterator<Item = xml::reader::Result<XmlEvent>>,
    ) -> Result<Value, String> {
        let mut entries = HashMap::new();
        let mut items = Vec::new();
        let mut text = String::new();
        let mut key: Option<String> = None;
        loop {
            match events.next() {
                Some(Ok(XmlEvent::StartElement { name, .. })) => {
                    let child = value(&name.local_name, events)?;
                    match (tag, name.local_name.as_str(), child) {
                        ("dict", "key", Value::Text(name)) => key = Some(name),
                        ("dict", _, child) => {
                            if let Some(key) = key.take() {
                                entries.insert(key, child);
                            }
                        },
                        ("array", _, child) => items.push(child),
                        _ => {},
                    }
                },
                Some(Ok(XmlEvent::Characters(characters) | XmlEvent::CData(characters))) => {
                    text.push_str(&characters);
                },
                Some(Ok(XmlEvent::EndElement { .. })) => break,
                Some(Ok(_)) => {},
                Some(Err(error)) => return Err(error.to_string()),
                None => return Err("The property list ends too soon".into()),
            }
        }
        Ok(match tag {
            "dict" => Value::Dictionary(entries),
            "array" => Value::Array(items),
            "string" | "key" => Value::Text(text),
            _ => Value::Other,
        })
    }
}

/// Whether a row opens the bookmark manager: the folder of bookmarks, or a folder in it.
pub fn is_managed_folder(tree: &LinkTree, id: NodeId) -> bool {
    tree.get(id).is_some_and(|node| match node.kind {
        NodeKind::Bookmarks => true,
        NodeKind::Folder => tree.is_in_bookmarks(node.parent),
        _ => false,
    })
}

/// How many bookmarks a folder holds, at any depth.
pub fn count(tree: &LinkTree, folder: NodeId) -> usize {
    in_folder(tree, folder).count()
}

/// The bookmarks in a folder, at any depth, in the order of the sidebar.
fn in_folder(tree: &LinkTree, folder: NodeId) -> impl Iterator<Item = &Node> {
    tree.branch(folder)
        .into_iter()
        .filter_map(|id| tree.get(id))
        .filter(|node| node.kind == NodeKind::Bookmark)
}

/// The bookmarks in a folder, at any depth and in the order of the sidebar, whose name, title or
/// address holds every word of `query`, whatever the case. An empty query finds none.
pub fn search(tree: &LinkTree, folder: NodeId, query: &str) -> Vec<NodeId> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    in_folder(tree, folder)
        .filter(|node| {
            let text = format!("{}\n{}\n{}", node.name, node.title, node.url).to_lowercase();
            words.iter().all(|word| text.contains(word.as_str()))
        })
        .map(|node| node.id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library_with_bookmarks() -> (crate::Library, NodeId, NodeId, Vec<NodeId>) {
        let mut library = crate::Library::in_memory().unwrap();
        let rust = library
            .add_bookmark("https://www.rust-lang.org/learn", "Learn Rust")
            .unwrap();
        let folder = library
            .import_bookmarks(
                "Firefox",
                &[
                    Imported::bookmark("Servo, the web engine", "https://servo.org/"),
                    Imported::folder(
                        "Reading",
                        vec![Imported::bookmark(
                            "The Rust Book",
                            "https://doc.rust-lang.org/book/",
                        )],
                    ),
                ],
            )
            .unwrap();
        let bookmarks = library.tree().bookmarks().unwrap();
        let page = library
            .add(
                Node::page("https://www.rust-lang.org/"),
                crate::Place {
                    parent: None,
                    index: usize::MAX,
                },
            )
            .unwrap();
        (library, bookmarks, folder, vec![rust, page])
    }

    #[test]
    fn tells_which_rows_open_the_bookmark_manager() {
        let (library, bookmarks, folder, others) = library_with_bookmarks();
        let tree = library.tree();
        assert!(is_managed_folder(tree, bookmarks));
        assert!(is_managed_folder(tree, folder));
        let reading = tree.children(Some(folder))[1];
        assert!(is_managed_folder(tree, reading));
        // A bookmark, and a page outside of the bookmarks.
        assert!(!is_managed_folder(tree, others[0]));
        assert!(!is_managed_folder(tree, others[1]));
    }

    #[test]
    fn counts_bookmarks_at_any_depth() {
        let (library, bookmarks, folder, _) = library_with_bookmarks();
        assert_eq!(count(library.tree(), bookmarks), 3);
        assert_eq!(count(library.tree(), folder), 2);
    }

    #[test]
    fn searches_names_and_addresses() {
        let (library, bookmarks, folder, others) = library_with_bookmarks();
        let tree = library.tree();
        let titles = |ids: Vec<NodeId>| -> Vec<String> {
            ids.iter()
                .map(|id| tree.get(*id).unwrap().label().to_owned())
                .collect()
        };
        assert_eq!(titles(search(tree, bookmarks, "RUST")), ["Learn Rust", "The Rust Book"]);
        // Words may be anywhere, in any field.
        assert_eq!(titles(search(tree, bookmarks, "book doc.rust")), ["The Rust Book"]);
        assert_eq!(titles(search(tree, bookmarks, "servo.org")), ["Servo, the web engine"]);
        // Only within the folder, and never pages outside of the bookmarks.
        assert_eq!(titles(search(tree, folder, "rust")), ["The Rust Book"]);
        assert!(!search(tree, bookmarks, "rust").contains(&others[1]));
        assert!(search(tree, bookmarks, "  ").is_empty());
        assert!(search(tree, bookmarks, "nothing like it").is_empty());
    }

    #[test]
    fn reads_chrome_bookmarks() {
        let json = r#"{"checksum": "x", "roots": {
            "bookmark_bar": {"name": "Bookmarks bar", "type": "folder", "children": [
                {"name": "Servo", "type": "url", "url": "https://servo.org/"},
                {"name": "Reading", "type": "folder", "children": [
                    {"name": "Rust", "type": "url", "url": "https://www.rust-lang.org/"}
                ]},
                {"name": "Settings", "type": "url", "url": "chrome://settings/"}
            ]},
            "other": {"name": "Other bookmarks", "type": "folder", "children": []},
            "synced": {"name": "Mobile bookmarks", "type": "folder", "children": [
                {"name": "Empty", "type": "folder", "children": []}
            ]}
        }, "version": 1}"#;
        assert_eq!(
            from_chrome(json).unwrap(),
            vec![Imported::folder(
                "Bookmarks bar",
                vec![
                    Imported::bookmark("Servo", "https://servo.org/"),
                    Imported::folder(
                        "Reading",
                        vec![Imported::bookmark("Rust", "https://www.rust-lang.org/")]
                    ),
                ]
            )]
        );
        assert!(from_chrome("not json").is_err());
    }

    #[test]
    fn reads_safari_bookmarks() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Children</key>
    <array>
        <dict>
            <key>Title</key><string>History</string>
            <key>WebBookmarkType</key><string>WebBookmarkTypeProxy</string>
        </dict>
        <dict>
            <key>Children</key>
            <array>
                <dict>
                    <key>URIDictionary</key>
                    <dict><key>title</key><string>Servo &amp; friends</string></dict>
                    <key>URLString</key><string>https://servo.org/</string>
                    <key>WebBookmarkType</key><string>WebBookmarkTypeLeaf</string>
                    <key>Sync</key><dict><key>Data</key><data>AAAA</data></dict>
                </dict>
            </array>
            <key>Title</key><string>BookmarksBar</string>
            <key>WebBookmarkType</key><string>WebBookmarkTypeList</string>
        </dict>
        <dict>
            <key>Children</key><array/>
            <key>Title</key><string>BookmarksMenu</string>
            <key>WebBookmarkType</key><string>WebBookmarkTypeList</string>
        </dict>
    </array>
    <key>WebBookmarkFileVersion</key><integer>1</integer>
</dict>
</plist>"#;
        assert_eq!(
            from_safari(xml).unwrap(),
            vec![Imported::folder(
                "Favorites",
                vec![Imported::bookmark("Servo & friends", "https://servo.org/")]
            )]
        );
    }

    #[test]
    fn reads_firefox_bookmarks() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("places.sqlite");
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE moz_places (id INTEGER PRIMARY KEY, url TEXT);
                 CREATE TABLE moz_bookmarks (id INTEGER PRIMARY KEY, type INTEGER, fk INTEGER,
                     parent INTEGER, position INTEGER, title TEXT);
                 INSERT INTO moz_places VALUES (1, 'https://servo.org/'), (2, 'place:sort=8'),
                     (3, 'https://www.rust-lang.org/');
                 INSERT INTO moz_bookmarks VALUES
                     (1, 2, NULL, 0, 0, ''),
                     (2, 2, NULL, 1, 0, 'menu'),
                     (3, 2, NULL, 1, 1, 'toolbar'),
                     (4, 1, 1, 3, 1, 'Servo'),
                     (5, 1, 2, 3, 0, 'Most Visited'),
                     (6, 2, NULL, 3, 2, 'Reading'),
                     (7, 1, 3, 6, 0, NULL);",
            )
            .unwrap();
        drop(connection);
        assert_eq!(
            from_firefox(&path).unwrap(),
            vec![Imported::folder(
                "Bookmarks Toolbar",
                vec![
                    Imported::bookmark("Servo", "https://servo.org/"),
                    Imported::folder(
                        "Reading",
                        vec![Imported::bookmark("", "https://www.rust-lang.org/")]
                    ),
                ]
            )]
        );
    }

    #[test]
    fn counts_bookmarks_in_folders() {
        let items = vec![
            Imported::bookmark("A", "https://a.example/"),
            Imported::folder("F", vec![Imported::bookmark("B", "https://b.example/")]),
        ];
        assert_eq!(Imported::count(&items), 2);
    }
}
