/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Tees, notes and bookmarks as separate items.
//!
//! A [`NodeId`] counts up on each Mac by itself, so every row that is synced also has a name that
//! is the same everywhere. Where a row is and what it says are different items, so that moving it
//! on one Mac and renaming it on another both count. A row says between which others it is with
//! some text that sorts between theirs, so that nothing else changes when it moves.
//!
//! Nobody marks what changes in the sidebar. It is compared with what is tracked, which says what
//! is new on this Mac.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::items::{Category, category};
use super::merge::{Items, Tracked};
use super::{Edit, Item};
use crate::{LinkTree, Node, NodeId, NodeKind, Place};

/// Where a page, folder, project or note is.
const TEE: &str = "tee";
/// The address and title of a page.
const PAGE: &str = "tee_page";
/// What the person chose for it: its name, icon, lock and links.
const LOOK: &str = "tee_look";
/// The text of a note.
pub(crate) const TEXT: &str = "tee_text";
/// Everything about a bookmark, or a folder of them.
const BOOKMARK: &str = "bookmark";

/// The server takes 64 KB for a record, and encrypting makes it larger. Longer notes stay on
/// their Mac.
const MOST_BYTES: usize = 40_000;

/// The names of rows that are the same on every Mac. They stay after a row was deleted, as that
/// can be undone.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub(crate) struct Names(BTreeMap<i64, String>);

pub(crate) fn category_of(kind: &str) -> Option<Category> {
    match kind {
        TEE | PAGE | LOOK | TEXT => Some(Category::Tees),
        BOOKMARK => Some(Category::Bookmarks),
        _ => None,
    }
}

fn place_kind(wanted: Category) -> &'static str {
    match wanted {
        Category::Bookmarks => BOOKMARK,
        _ => TEE,
    }
}

impl Names {
    /// The name of a row. One that moves into the folder of bookmarks or out of it gets another.
    fn of(&mut self, id: NodeId, wanted: Category, new_id: &mut dyn FnMut() -> String) -> String {
        let prefix = match wanted {
            Category::Bookmarks => 'b',
            _ => 't',
        };
        match self.0.get(&id.0).filter(|name| name.starts_with(prefix)) {
            Some(name) => name.clone(),
            None => {
                let name = format!("{prefix}{}", new_id());
                self.0.insert(id.0, name.clone());
                name
            },
        }
    }
}

// The order of rows.

const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
/// How many digits count up when rows are added at an end, so that the texts stay short.
const COUNTED: usize = 4;

fn digit(text: &str, index: usize) -> usize {
    let byte = text.as_bytes().get(index).copied().unwrap_or(b'0');
    DIGITS.iter().position(|digit| *digit == byte).unwrap_or(0)
}

/// The text of [`COUNTED`] digits that is `by` away from the start of another, if there is one.
fn counted(text: &str, by: isize) -> Option<String> {
    let number = (0..COUNTED).fold(0, |number, index| number * 36 + digit(text, index));
    let mut number = number.checked_add_signed(by)?;
    if number == 0 || number >= 36_usize.pow(COUNTED as u32) {
        return None;
    }
    let mut digits = [0; COUNTED];
    for place in digits.iter_mut().rev() {
        *place = DIGITS[number % 36];
        number /= 36;
    }
    Some(String::from_utf8_lossy(&digits).into_owned())
}

/// A short text between two others, which may not end in zeros. No upper one means the end.
fn middle(low: &str, high: Option<&str>) -> String {
    let mut text = String::new();
    let mut high = high;
    for index in 0.. {
        let from = digit(low, index);
        let to = match high {
            Some(high) if index < high.len() => digit(high, index),
            // Only wrong texts get here with an upper one.
            _ => 36,
        };
        if to > from + 1 {
            text.push(char::from(DIGITS[(from + to) / 2]));
            break;
        }
        text.push(char::from(DIGITS[from]));
        if to != from {
            // Everything that begins like this is below the upper one.
            high = None;
        }
    }
    text
}

/// A text that sorts between two others. The end of it comes from the row's name, so that rows
/// that two Macs put at the same place do not get the same.
fn between(low: Option<&str>, high: Option<&str>, name: &str) -> String {
    let end: String = name
        .chars()
        .rev()
        .take(3)
        .filter(char::is_ascii_alphanumeric)
        .map(|c| if c == '0' { 'g' } else { c.to_ascii_lowercase() })
        .collect();
    let start = match (low, high) {
        (None, None) => Some("i000".to_owned()),
        (Some(low), None) => counted(low, 1),
        (None, Some(high)) => counted(high, -1),
        _ => None,
    };
    let start = start.unwrap_or_else(|| middle(low.unwrap_or_default(), high));
    let text = format!("{start}{end}");
    match high.is_some_and(|high| text.as_str() >= high) {
        true => start,
        false => text,
    }
}

/// Give texts to rows in the order they have, changing as few as possible.
fn orders(rows: &[(String, Option<String>)]) -> Vec<String> {
    // The longest run of rows that are in order already: for each length, the row it ends with.
    let mut ends: Vec<usize> = Vec::new();
    let mut before: Vec<Option<usize>> = vec![None; rows.len()];
    let text = |index: usize| rows[index].1.as_deref().unwrap_or_default();
    for index in 0..rows.len() {
        let is_usable = text(index).bytes().all(|byte| DIGITS.contains(&byte)) &&
            !text(index).is_empty() &&
            !text(index).ends_with('0');
        if !is_usable {
            continue;
        }
        let length = ends.partition_point(|end| text(*end) < text(index));
        before[index] = length.checked_sub(1).map(|length| ends[length]);
        match ends.get_mut(length) {
            Some(end) => *end = index,
            None => ends.push(index),
        }
    }
    let mut result: Vec<Option<String>> = vec![None; rows.len()];
    let mut last = ends.last().copied();
    while let Some(index) = last {
        result[index] = rows[index].1.clone();
        last = before[index];
    }
    let mut from = 0;
    while from < rows.len() {
        if result[from].is_some() {
            from += 1;
            continue;
        }
        let to = (from..rows.len())
            .find(|index| result[*index].is_some())
            .unwrap_or(rows.len());
        fill(rows, &mut result, from, to);
        from = to;
    }
    result.into_iter().map(Option::unwrap_or_default).collect()
}

/// Give texts to the rows from one up to another, which have none.
fn fill(
    rows: &[(String, Option<String>)],
    result: &mut [Option<String>],
    from: usize,
    to: usize,
) {
    // A list of what is left instead of calls within calls, as thousands of those at an end would
    // need more stack than Windows gives.
    let mut left = vec![(from, to)];
    while let Some((from, to)) = left.pop() {
        if from == to {
            continue;
        }
        let low = from.checked_sub(1).and_then(|index| result[index].clone());
        let high = result.get(to).cloned().flatten();
        // At an end they count up or down. Between two, halving keeps them short.
        let index = match (&low, &high) {
            (_, None) => from,
            (None, _) => to - 1,
            _ => (from + to) / 2,
        };
        result[index] = Some(between(low.as_deref(), high.as_deref(), &rows[index].0));
        left.push((index + 1, to));
        left.push((from, index));
    }
}

// From the sidebar to items.

fn fits(value: &Value) -> bool {
    value.to_string().len() <= MOST_BYTES
}

fn page_of(node: &Node) -> Value {
    json!({"url": node.url, "title": node.title})
}

fn look_of(node: &Node) -> Value {
    json!({
        "name": node.name,
        "emoji": node.emoji,
        "locked": node.locked,
        "links": node.links,
    })
}

fn alive<'a>(tracked: &'a Items, kind: &str, name: &str) -> Option<&'a Value> {
    tracked.get(&Item::new(kind, name))?.edit.value.as_ref()
}

/// Titles change all the time on some pages, and every Mac gets them from the page itself. So a
/// title that is different does not count alone.
fn with_known_title(mut ours: Value, known: Option<&Value>) -> Value {
    if let Some(title) = known.map(|known| &known["title"]).filter(|title| **title != json!("")) {
        let mut same = ours.clone();
        same["title"] = title.clone();
        if Some(&same) == known {
            ours = same;
        }
    }
    ours
}

/// Rows at the top that this Mac shows, without the folder of bookmarks, or those in it.
fn top_rows(tree: &LinkTree, wanted: Category) -> Vec<NodeId> {
    let root = tree.bookmarks();
    match wanted {
        Category::Bookmarks => root.map_or(Vec::new(), |root| tree.children(Some(root)).to_vec()),
        _ => {
            let rows = tree.children(None).iter().copied();
            rows.filter(|id| Some(*id) != root).collect()
        },
    }
}

/// Every item of the Tees or of the bookmarks, as this Mac has them.
pub(crate) fn items(
    tree: &LinkTree,
    names: &mut Names,
    tracked: &Items,
    wanted: Category,
    new_id: &mut dyn FnMut() -> String,
) -> BTreeMap<Item, Value> {
    let kind = place_kind(wanted);
    let mut all = BTreeMap::new();
    let mut add = |item: Item, value: Value, is_default: bool| {
        let known = tracked.get(&item).and_then(|known| known.edit.value.clone());
        match fits(&value) {
            true if is_default => {},
            true => _ = all.insert(item, value),
            false => _ = known.map(|known| all.insert(item, known)),
        }
    };
    let mut here = BTreeSet::new();
    let mut pending = vec![(None::<String>, top_rows(tree, wanted))];
    while let Some((parent, children)) = pending.pop() {
        let rows: Vec<(&Node, String)> = children
            .iter()
            .filter_map(|id| tree.get(*id))
            .filter(|node| {
                // A new Tee that was not used yet is nobody else's concern.
                node.kind != NodeKind::Page ||
                    !node.url.is_empty() ||
                    !node.name.is_empty() ||
                    !tree.children(Some(node.id)).is_empty() ||
                    names.0.get(&node.id.0).is_some_and(|name| alive(tracked, TEE, name).is_some())
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|node| (node, names.of(node.id, wanted, new_id)))
            .collect();
        let known: Vec<_> = rows
            .iter()
            .map(|(_, name)| {
                let place = alive(tracked, kind, name).filter(|place| place["parent"] == json!(parent));
                (name.clone(), place.and_then(|place| Some(place["order"].as_str()?.to_owned())))
            })
            .collect();
        for ((node, name), order) in rows.into_iter().zip(orders(&known)) {
            let mut place = json!({"kind": node.kind, "parent": parent, "order": order});
            let item = |kind| Item::new(kind, &name);
            match wanted {
                Category::Bookmarks => {
                    for (key, value) in [
                        ("url", &node.url),
                        ("title", &node.title),
                        ("name", &node.name),
                        ("emoji", &node.emoji),
                    ] {
                        place[key] = json!(value);
                    }
                    let place = with_known_title(place, alive(tracked, kind, &name));
                    add(item(BOOKMARK), place, false);
                },
                _ => {
                    add(item(TEE), place, false);
                    let page = with_known_title(page_of(node), alive(tracked, PAGE, &name));
                    add(item(PAGE), page, node.url.is_empty() && node.title.is_empty());
                    let look = look_of(node);
                    let is_plain = look == look_of(&Node::new(node.kind));
                    add(item(LOOK), look, is_plain);
                    add(item(TEXT), json!(node.text), node.text.is_empty());
                },
            }
            pending.push((Some(name.clone()), tree.children(Some(node.id)).to_vec()));
            here.insert(name);
        }
    }
    // What this Mac cannot show, because a part of it did not arrive yet or it is from a later
    // version, is not deleted here.
    let shown: BTreeSet<_> = shown(tracked, wanted).into_iter().map(|row| row.name).collect();
    for (item, known) in tracked {
        let Some(value) = known.edit.value.as_ref().filter(|_| category(item) == Some(wanted))
        else {
            continue;
        };
        let place = tracked.get(&Item::new(kind, &item.id));
        let is_deleted = place.is_some_and(|place| place.edit.value.is_none());
        if !here.contains(&item.id) && !shown.contains(&item.id) && !is_deleted {
            all.insert(item.clone(), value.clone());
        }
    }
    all
}

// From items to the sidebar.

/// A row that the items say there is.
struct Shown {
    name: String,
    kind: NodeKind,
    parent: Option<String>,
}

/// Every row that can be shown, parents before their children and in their order. It depends only
/// on the items, so that all Macs agree. A row whose parent was deleted goes to the top, as does
/// the last one moved when rows were put into each other.
fn shown(tracked: &Items, wanted: Category) -> Vec<Shown> {
    struct Found<'a> {
        kind: NodeKind,
        parent: Option<&'a str>,
        order: &'a str,
        moved: (i64, &'a str, &'a str),
    }
    let place = place_kind(wanted);
    let places: BTreeMap<&str, &Tracked> = tracked
        .iter()
        .filter(|(item, _)| item.kind == place)
        .map(|(item, tracked)| (item.id.as_str(), tracked))
        .collect();
    let mut found: BTreeMap<&str, Found> = BTreeMap::new();
    for (name, tracked) in &places {
        let Some(value) = &tracked.edit.value else {
            continue;
        };
        let kind = serde_json::from_value(value["kind"].clone()).ok();
        let kind = kind.filter(|kind| match wanted {
            Category::Bookmarks => matches!(kind, NodeKind::Bookmark | NodeKind::Folder),
            _ => !matches!(kind, NodeKind::Bookmark | NodeKind::Bookmarks),
        });
        let (Some(kind), Some(order)) = (kind, value["order"].as_str()) else {
            continue;
        };
        let parent = value["parent"].as_str().filter(|parent| {
            let is_deleted = places.get(parent).is_some_and(|other| other.edit.value.is_none());
            !is_deleted && kind != NodeKind::Project
        });
        let moved = (tracked.edit.time, tracked.edit.device.as_str(), *name);
        let row = Found {
            kind,
            parent,
            order,
            moved,
        };
        found.insert(name, row);
    }
    loop {
        let mut children: HashMap<Option<&str>, Vec<&str>> = HashMap::new();
        for (name, row) in &found {
            children.entry(row.parent).or_default().push(name);
        }
        for names in children.values_mut() {
            names.sort_by_key(|name| (found[name].order, *name));
        }
        let mut result: Vec<&str> = Vec::new();
        let mut pending: Vec<&str> = children.get(&None).cloned().unwrap_or_default();
        pending.reverse();
        while let Some(name) = pending.pop() {
            result.push(name);
            pending.extend(children.get(&Some(name)).into_iter().flatten().rev());
        }
        let reached: BTreeSet<&str> = result.iter().copied().collect();
        // Whoever goes up from the rest gets to a parent that is not there, or goes in circles.
        let circle = found.keys().filter(|name| !reached.contains(*name)).find_map(|name| {
            let mut path = vec![*name];
            loop {
                let parent = found[path.last()?].parent?;
                if let Some(start) = path.iter().position(|other| *other == parent) {
                    return Some(path.split_off(start));
                }
                found.get(parent)?;
                path.push(parent);
            }
        });
        if let Some(last) = circle.and_then(|circle| {
            circle.into_iter().max_by_key(|name| found[name].moved)
        }) {
            if let Some(row) = found.get_mut(last) {
                row.parent = None;
            }
            continue;
        }
        return result
            .into_iter()
            .map(|name| Shown {
                name: name.to_owned(),
                kind: found[name].kind,
                parent: found[name].parent.map(str::to_owned),
            })
            .collect();
    }
}

fn text_in(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

/// Set a row to what its items say. What was too long to sync stays.
fn fill_node(node: &mut Node, tracked: &Items, name: &str, wanted: Category) {
    let nothing = json!({});
    let set_page = |node: &mut Node, page: &Value| {
        let url = text_in(page, "url");
        if node.url != url || node.title.is_empty() {
            node.title = text_in(page, "title");
        }
        node.url = url;
    };
    if wanted == Category::Bookmarks {
        let all = alive(tracked, BOOKMARK, name).unwrap_or(&nothing);
        set_page(node, all);
        (node.name, node.emoji) = (text_in(all, "name"), text_in(all, "emoji"));
        return;
    }
    if fits(&page_of(node)) {
        set_page(node, alive(tracked, PAGE, name).unwrap_or(&nothing));
    }
    if fits(&look_of(node)) {
        let look = alive(tracked, LOOK, name).unwrap_or(&nothing);
        (node.name, node.emoji) = (text_in(look, "name"), text_in(look, "emoji"));
        node.locked = look["locked"].as_str().map(str::to_owned);
        node.links = serde_json::from_value(look["links"].clone()).unwrap_or_default();
    }
    if fits(&json!(node.text)) {
        let text = alive(tracked, TEXT, name).and_then(Value::as_str);
        node.text = text.unwrap_or_default().to_owned();
    }
}

/// The sidebar that the items describe. What is not synced stays as it is.
pub(crate) fn tree(
    old: &LinkTree,
    names: &mut Names,
    tracked: &Items,
    is_chosen: impl Fn(Category) -> bool,
    next_id: &mut i64,
) -> LinkTree {
    let ids: HashMap<String, NodeId> = names
        .0
        .iter()
        .map(|(id, name)| (name.clone(), NodeId(*id)))
        .collect();
    let mut new = LinkTree::default();
    let mut new_id = || {
        let id = NodeId(*next_id);
        *next_id += 1;
        id
    };
    let end = |parent| Place {
        parent,
        index: usize::MAX,
    };
    let put = |new: &mut LinkTree, node: Node, place: Place| {
        if let Err(error) = new.insert(node, place) {
            log::error!("Could not show a synced row: {error:?}");
        }
    };
    for wanted in [Category::Bookmarks, Category::Tees] {
        let rows = match is_chosen(wanted) {
            true => shown(tracked, wanted),
            false => Vec::new(),
        };
        let mut top = None;
        if wanted == Category::Bookmarks {
            let root = old.bookmarks().and_then(|root| old.get(root)).cloned();
            let root = root.or_else(|| {
                (!rows.is_empty()).then(|| Node {
                    id: new_id(),
                    ..Node::new(NodeKind::Bookmarks)
                })
            });
            let Some(root) = root else {
                continue;
            };
            top = Some(root.id);
            put(&mut new, root, end(None));
        }
        if !is_chosen(wanted) {
            for id in top_rows(old, wanted).into_iter().flat_map(|id| old.branch(id)) {
                if let Some(node) = old.get(id) {
                    put(&mut new, node.clone(), end(node.parent));
                }
            }
            continue;
        }
        let mut here: HashMap<String, NodeId> = HashMap::new();
        for row in rows {
            let id = ids.get(&row.name).copied().unwrap_or_else(&mut new_id);
            let mut node = old.get(id).cloned().unwrap_or_else(|| Node::new(row.kind));
            (node.id, node.kind) = (id, row.kind);
            fill_node(&mut node, tracked, &row.name, wanted);
            let parent = row.parent.and_then(|parent| here.get(&parent).copied()).or(top);
            put(&mut new, node, end(parent));
            names.0.insert(id.0, row.name.clone());
            here.insert(row.name, id);
        }
    }
    if is_chosen(Category::Tees) {
        // New Tees that were not used yet are not tracked, and stay where they are.
        for id in old.all() {
            let is_tracked = names.0.get(&id.0).is_some_and(|name| {
                tracked.contains_key(&Item::new(TEE, name)) ||
                    tracked.contains_key(&Item::new(BOOKMARK, name))
            });
            let (Some(node), Some(place)) = (old.get(id), old.place_of(id)) else {
                continue;
            };
            if new.get(id).is_none() && !is_tracked && node.kind == NodeKind::Page {
                let parent = place.parent.filter(|parent| new.get(*parent).is_some());
                put(&mut new, node.clone(), Place { parent, ..place });
            }
        }
    }
    new
}

// Joining.

/// What makes two rows the same for somebody who has them on two Macs that never synced.
fn looks(tracked: &Items, row: &Shown, wanted: Category) -> Option<[String; 5]> {
    let mut node = Node::new(row.kind);
    fill_node(&mut node, tracked, &row.name, wanted);
    let is_something = !node.url.is_empty() || !node.name.is_empty() || !node.text.is_empty();
    is_something.then(|| [format!("{:?}", row.kind), node.url, node.name, node.emoji, node.text])
}

/// When a Mac joins, its rows that the account has at the same place are not added again, and the
/// others go below those of the account.
pub(crate) fn match_rows(tracked: &mut Items, names: &mut Names, theirs: &Items, wanted: Category) {
    let place = place_kind(wanted);
    let ours = shown(tracked, wanted);
    let others = shown(theirs, wanted);
    // Rows of the account that are not taken, by their parent and what they say.
    let mut open: HashMap<_, VecDeque<&str>> = HashMap::new();
    for row in &others {
        let is_ours = tracked.contains_key(&Item::new(place, &row.name));
        if let Some(look) = looks(theirs, row, wanted).filter(|_| !is_ours) {
            let key = (row.parent.as_deref(), look);
            open.entry(key).or_default().push_back(&row.name);
        }
    }
    let mut same: HashMap<&str, &str> = HashMap::new();
    for row in &ours {
        let is_theirs = theirs.contains_key(&Item::new(place, &row.name));
        let is_new = tracked
            .get(&Item::new(place, &row.name))
            .is_some_and(Tracked::is_from_joining);
        if is_theirs {
            same.insert(&row.name, &row.name);
            continue;
        }
        let parent = match row.parent.as_deref() {
            None => None,
            Some(parent) => match same.get(parent) {
                Some(parent) => Some(*parent),
                None => continue,
            },
        };
        let Some(look) = looks(tracked, row, wanted).filter(|_| is_new) else {
            continue;
        };
        if let Some(other) = open.get_mut(&(parent, look)).and_then(VecDeque::pop_front) {
            same.insert(&row.name, other);
        }
    }
    let same: HashMap<String, String> = same
        .into_iter()
        .filter(|(ours, theirs)| ours != theirs)
        .map(|(ours, theirs)| (ours.to_owned(), theirs.to_owned()))
        .collect();
    let is_wanted = |item: &Item| category(item) == Some(wanted);
    let renamed: Vec<_> = tracked.extract_if(.., |item, _| is_wanted(item)).collect();
    for (mut item, mut row) in renamed {
        if let Some(name) = same.get(&item.id) {
            item.id = name.clone();
        }
        if let Some(value) = row.edit.value.as_mut().filter(|_| item.kind == place) &&
            let Some(parent) = value["parent"].as_str().and_then(|parent| same.get(parent))
        {
            value["parent"] = json!(parent);
        }
        tracked.insert(item, row);
    }
    for name in names.0.values_mut() {
        if let Some(theirs) = same.get(name) {
            name.clone_from(theirs);
        }
    }
    let order_in = |items: &Items, name: &str| {
        alive(items, place, name).and_then(|place| Some(place["order"].as_str()?.to_owned()))
    };
    let mut last: HashMap<Option<String>, String> = HashMap::new();
    for row in &others {
        // They are in order, so the last one stays.
        if let Some(order) = order_in(theirs, &row.name) {
            last.insert(row.parent.clone(), order);
        }
    }
    for row in ours {
        let item = Item::new(place, same.get(&row.name).unwrap_or(&row.name));
        let parent = row.parent.map(|parent| same.get(&parent).cloned().unwrap_or(parent));
        let Some(row) = tracked.get_mut(&item).filter(|row| {
            row.is_from_joining() && !theirs.contains_key(&item)
        }) else {
            continue;
        };
        let (Some(value), Some(low)) = (row.edit.value.as_mut(), last.get_mut(&parent)) else {
            continue;
        };
        *low = between(Some(low), None, &item.id);
        value["order"] = json!(low);
    }
}

// Notes that were changed on two Macs.

/// The text of a note that an arriving edit makes disappear, or that arrives for a note which was
/// deleted here, with the name of its row.
pub(crate) fn lost_text(tracked: &Items, item: &Item, edit: &Edit) -> Option<(String, String)> {
    let ours = tracked.get(&Item::new(TEXT, &item.id))?;
    if let (TEXT, None, Some(Value::String(theirs))) =
        (item.kind.as_str(), &ours.edit.value, &edit.value)
    {
        let is_deleted = ours.is_changed &&
            ours.based_on != 0 &&
            alive(tracked, TEE, &item.id).is_none() &&
            !theirs.trim().is_empty();
        return is_deleted.then(|| (item.id.clone(), theirs.clone()));
    }
    let text = ours.edit.value.as_ref()?.as_str()?;
    if !ours.is_changed || text.trim().is_empty() {
        return None;
    }
    let lost = match (item.kind.as_str(), &edit.value) {
        (TEE, None) if tracked.get(item)?.edit.time <= edit.time => text,
        (TEXT, Some(Value::String(theirs))) => {
            let is_theirs_later =
                (edit.time, &edit.device) >= (ours.edit.time, &ours.edit.device);
            let (lost, kept) = match is_theirs_later {
                true => (text, theirs.as_str()),
                false => (theirs.as_str(), text),
            };
            // Whoever only went on writing lost nothing.
            if kept.contains(lost.trim()) {
                return None;
            }
            lost
        },
        _ => return None,
    };
    Some((item.id.clone(), lost.to_owned()))
}

/// Keep a text that would be lost in a note of its own, below the one it was in.
pub(crate) fn keep_text(
    tracked: &mut Items,
    (note, text): (String, String),
    new_name: String,
    device: &str,
    now: i64,
) {
    let place = alive(tracked, TEE, &note).cloned();
    let parent = place.as_ref().map_or(Value::Null, |place| place["parent"].clone());
    let order = place.as_ref().and_then(|place| place["order"].as_str());
    let others = tracked.iter().filter(|(item, _)| item.kind == TEE);
    let mut orders: Vec<&str> = others
        .filter_map(|(_, tracked)| tracked.edit.value.as_ref())
        .filter(|place| place["parent"] == parent)
        .filter_map(|place| place["order"].as_str())
        .collect();
    orders.sort_unstable();
    let low = order.or(orders.last().copied());
    let high = orders.iter().copied().find(|other| low.is_some_and(|low| *other > low));
    let name = format!("t{new_name}");
    let order = between(low, high, &name);
    let title = alive(tracked, LOOK, &note).map(|look| text_in(look, "name"));
    let title = title.filter(|title| !title.is_empty()).unwrap_or_else(|| "Note".to_owned());
    let look = Node::named(NodeKind::Note, format!("{title} (other version)"));
    for (kind, value) in [
        (TEE, json!({"kind": NodeKind::Note, "parent": parent, "order": order})),
        (LOOK, look_of(&look)),
        (TEXT, json!(text)),
    ] {
        let new = Tracked {
            edit: Edit {
                time: now,
                device: device.to_owned(),
                value: Some(value),
            },
            based_on: 0,
            is_changed: true,
        };
        tracked.insert(Item::new(kind, &name), new);
    }
}

#[cfg(test)]
mod tests {
    use quickcheck::quickcheck;

    use super::*;

    fn rows(orders: &[&str]) -> Vec<(String, Option<String>)> {
        let row = |(index, order): (usize, &&str)| {
            (format!("t{index}"), Some((*order).to_owned()).filter(|order| !order.is_empty()))
        };
        orders.iter().enumerate().map(row).collect()
    }

    #[test]
    fn changes_the_order_of_as_few_rows_as_possible() {
        assert_eq!(orders(&rows(&["b", "c", "d"])), ["b", "c", "d"]);
        let moved = orders(&rows(&["d", "b", "c"]));
        assert_eq!(moved[1..], ["b", "c"]);
        assert!(moved[0].as_str() < "b");
        let doubled = orders(&rows(&["b", "b", "c"]));
        assert!(doubled.is_sorted_by(|a, b| a < b), "{doubled:?}");
        let odd = orders(&rows(&["b0", "?", ""]));
        assert!(odd.is_sorted_by(|a, b| a < b), "{odd:?}");
    }

    /// Windows gives the main thread of an app 1 MB of stack, an eighth of what a Mac does.
    #[test]
    fn many_rows_need_little_stack() {
        let many = |before: &[&str], after: &[&str]| {
            let new = [""; 5000];
            let rows = rows(&[before, &new, after].concat());
            let found = std::thread::Builder::new()
                .stack_size(256 * 1024)
                .spawn(move || orders(&rows))
                .unwrap()
                .join()
                .unwrap();
            assert!(found.is_sorted_by(|a, b| a < b));
        };
        many(&[], &[]);
        many(&["i1"], &[]);
        many(&[], &["i1"]);
        many(&["i1"], &["i2"]);
    }

    #[test]
    fn orders_stay_short() {
        let many: Vec<_> = (0..5000).map(|index| (format!("t{index}"), None)).collect();
        let first = orders(&many);
        assert!(first.is_sorted_by(|a, b| a < b));
        assert!(first.iter().all(|order| order.len() <= 8));
        // Always at the same place, which is the worst case.
        let (mut low, high) = ("i1".to_owned(), "i2".to_owned());
        for index in 0..200 {
            let next = between(Some(&low), Some(&high), &format!("t{index}"));
            assert!(low < next && next < high, "{low} {next}");
            low = next;
        }
        assert!(low.len() < 400);
    }

    quickcheck! {
        fn there_is_always_room_between(steps: Vec<(u8, u8)>) -> bool {
            let mut all: Vec<String> = Vec::new();
            for (index, end) in steps {
                let index = usize::from(index) % (all.len() + 1);
                let low = index.checked_sub(1).map(|index| all[index].as_str());
                let new = between(low, all.get(index).map(String::as_str), &format!("t{end:02x}"));
                all.insert(index, new);
            }
            all.is_sorted_by(|a, b| a < b) && all.iter().all(|order| !order.ends_with('0'))
        }
    }
}
