/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, ErrorCode, OptionalExtension, Row, Transaction, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::library::{Deletion, LibraryError};
use crate::logins::SavedLogin;
use crate::sync::tees::Names;
use crate::sync::merge::{SyncState, Tracked};
use crate::sync::{Edit, Item};
use crate::{LinkTree, Node, NodeId, NodeKind, Place};

/// Increase this and extend [`migrate`] whenever the tables change.
const SCHEMA_VERSION: i64 = 2;

/// How long deleted rows can be brought back.
const DELETIONS_KEPT_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The names of the sealed vault, and of the list of logins that used to be beside it.
const VAULT: &str = "password vault";
const LISTED: &str = "logins";
/// The name of the names that rows have on every Mac.
const NAMES: &str = "synced rows";

/// Changes to the tree.
pub(crate) struct TreeChange<'a> {
    /// Rows with their positions.
    pub nodes: Vec<(&'a Node, usize)>,
    pub removed: &'a [NodeId],
    pub next_id: i64,
    pub deletion: Option<&'a Deletion>,
}

/// What can be saved along with the sync.
#[derive(Default)]
pub(crate) struct Along<'a> {
    pub settings: Option<&'a crate::Settings>,
    pub vault: Option<&'a str>,
    pub names: Option<&'a Names>,
    pub tree: Option<TreeChange<'a>>,
}

/// Everything about a window that is restored on the next launch.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct WindowState {
    pub selected: Option<NodeId>,
    pub collapsed: Vec<NodeId>,
    pub focused: bool,
    pub scroll: f64,
    pub sidebar_width: f64,
    /// Whether the sidebar is collapsed to a column of icons. Its name is from when it hid.
    pub sidebar_hidden: bool,
    /// The position and size of the window on the screen.
    pub frame: Option<[f64; 4]>,
}

/// A page that was opened at some point.
#[derive(Clone, Debug, PartialEq)]
pub struct Visit {
    pub id: i64,
    pub url: String,
    pub title: String,
    /// Seconds since 1970.
    pub time: i64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum DownloadState {
    Running,
    Finished,
    Failed,
}

/// An entry in the list of downloads.
#[derive(Clone, Debug, PartialEq)]
pub struct Download {
    pub id: i64,
    pub url: String,
    pub path: PathBuf,
    pub state: DownloadState,
}

/// The file that the library is kept in.
pub struct Store {
    connection: Connection,
}

impl From<rusqlite::Error> for LibraryError {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Self::InUse,
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => Self::Damaged,
            _ => Self::Other(error.to_string()),
        }
    }
}

/// Keep a copy of a library before it changes to a newer version. Copies that are there already
/// stay, and only a whole one gets the name of a backup.
fn back_up(connection: &Connection, path: &Path, version: i64) -> Result<(), LibraryError> {
    let other = |error: std::io::Error| LibraryError::Other(error.to_string());
    let partial = path.with_extension(format!("version-{version}.partial"));
    if partial.exists() {
        std::fs::remove_file(&partial).map_err(other)?;
    }
    connection.execute("VACUUM INTO ?1", [partial.to_string_lossy()])?;
    let mut copy = path.with_extension(format!("version-{version}.backup"));
    let mut count = 1;
    while copy.exists() {
        count += 1;
        copy = path.with_extension(format!("version-{version}-{count}.backup"));
    }
    std::fs::rename(&partial, &copy).map_err(other)
}

impl Store {
    pub(crate) fn open(path: &Path) -> Result<Self, LibraryError> {
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory)
                .map_err(|error| LibraryError::Other(error.to_string()))?;
        }
        Self::prepare(Connection::open(path)?, Some(path))
    }

    pub(crate) fn in_memory() -> Result<Self, LibraryError> {
        Self::prepare(Connection::open_in_memory()?, None)
    }

    fn prepare(mut connection: Connection, path: Option<&Path>) -> Result<Self, LibraryError> {
        // Nothing else may write to the file while the app has the tree in memory.
        connection.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
        let health: String = connection.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        if health != "ok" {
            return Err(LibraryError::Damaged);
        }
        connection.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
        // What is deleted is overwritten too, such as the list of sites with passwords.
        connection.query_row("PRAGMA secure_delete = ON", [], |_| Ok(()))?;

        let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(LibraryError::TooNew);
        }
        if version < SCHEMA_VERSION {
            if let Some(path) = path.filter(|_| version > 0) {
                back_up(&connection, path, version)?;
            }
            let transaction = connection.transaction()?;
            migrate(&transaction, version)?;
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            transaction.commit()?;
        }

        let oldest = now() - DELETIONS_KEPT_FOR.as_secs() as i64;
        connection.execute("DELETE FROM deletions WHERE time < ?1", [oldest])?;
        // Anything that was still running when the app quit is not running any more.
        connection.execute(
            "UPDATE downloads SET state = 'Failed' WHERE state = 'Running'",
            [],
        )?;
        Ok(Self { connection })
    }

    #[cfg(test)]
    pub(crate) fn execute_for_test(&self, sql: &str) {
        self.connection.execute_batch(sql).unwrap();
    }

    pub(crate) fn load_tree(&self) -> Result<LinkTree, LibraryError> {
        let mut statement = self.connection.prepare(
            "SELECT id, parent, kind, url, title, name, emoji, text, locked, links
             FROM nodes ORDER BY position",
        )?;
        let nodes = statement
            .query_map([], read_node)?
            .collect::<Result<Vec<_>, _>>()?;
        let mut by_parent = std::collections::HashMap::<_, Vec<_>>::new();
        for node in nodes {
            by_parent.entry(node.parent).or_default().push(node);
        }
        let mut tree = LinkTree::default();
        let mut pending = vec![None];
        let add = |tree: &mut LinkTree, parent, nodes: Vec<Node>, pending: &mut Vec<_>| {
            for mut node in nodes {
                pending.push(Some(node.id));
                let mut place = Place {
                    parent,
                    index: usize::MAX,
                };
                // Versions up to 1.3.9 let people put the folder of bookmarks into other rows, and
                // then made another.
                if node.kind == NodeKind::Bookmarks {
                    match tree.bookmarks() {
                        Some(bookmarks) => {
                            node.kind = NodeKind::Folder;
                            if node.name.is_empty() {
                                node.name = "Bookmarks".to_owned();
                            }
                            place.parent = Some(bookmarks);
                        },
                        None => (place.parent, place.index) = (None, 0),
                    }
                }
                // This only fails for a project with a parent, which is never written.
                let _ = tree.insert(node, place);
            }
        };
        while let Some(parent) = pending.pop() {
            if let Some(nodes) = by_parent.remove(&parent) {
                add(&mut tree, parent, nodes, &mut pending);
            }
        }
        // Rows whose parent is missing cannot be written either, but losing them would be worse
        // than showing them in an unexpected place.
        while let Some(parent) = by_parent.keys().next().copied() {
            let nodes = by_parent.remove(&parent).unwrap_or_default();
            add(&mut tree, None, nodes, &mut pending);
            while let Some(parent) = pending.pop() {
                if let Some(nodes) = by_parent.remove(&parent) {
                    add(&mut tree, parent, nodes, &mut pending);
                }
            }
        }
        Ok(tree)
    }

    /// Write changes to the tree, all or nothing.
    pub(crate) fn save(
        &mut self,
        nodes: &[(&Node, usize)],
        removed: &[NodeId],
        next_id: i64,
        deletion: Option<&Deletion>,
        undone: Option<i64>,
    ) -> Result<(), LibraryError> {
        let transaction = self.connection.transaction()?;
        let change = TreeChange {
            nodes: nodes.to_vec(),
            removed,
            next_id,
            deletion,
        };
        write_tree(&transaction, &change)?;
        if let Some(id) = undone {
            transaction.execute("DELETE FROM deletions WHERE id = ?1", [id])?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Replace the whole tree. This is used to catch up after a failed [`Self::save`].
    pub(crate) fn save_all(&mut self, tree: &LinkTree, next_id: i64) -> Result<(), LibraryError> {
        let nodes: Vec<_> = tree
            .all()
            .into_iter()
            .filter_map(|id| Some((tree.get(id)?, tree.place_of(id)?.index)))
            .collect();
        let saved = self.load_tree()?;
        let removed: Vec<_> = saved
            .all()
            .into_iter()
            .filter(|id| tree.get(*id).is_none())
            .collect();
        self.save(&nodes, &removed, next_id, None, None)
    }

    pub(crate) fn last_deletion(&self) -> Result<Option<(i64, Deletion)>, LibraryError> {
        let row: Option<(i64, String)> = self
            .connection
            .query_row(
                "SELECT id, data FROM deletions ORDER BY id DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        row.map(|(id, data)| Ok((id, from_json(&data)?)))
            .transpose()
    }

    /// The last edit of every item that is synced.
    pub fn sync_items(&self) -> Result<BTreeMap<Item, Tracked>, LibraryError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT kind, id, value, time, device, based_on, is_changed FROM sync_items",
        )?;
        let rows = statement.query_map([], |row| {
            let item = Item {
                kind: row.get(0)?,
                id: row.get(1)?,
            };
            let value: Option<String> = row.get(2)?;
            let tracked = Tracked {
                edit: Edit {
                    value: None,
                    time: row.get(3)?,
                    device: row.get(4)?,
                },
                based_on: row.get(5)?,
                is_changed: row.get(6)?,
            };
            Ok((item, value, tracked))
        })?;
        rows.map(|row| {
            let (item, value, mut tracked) = row?;
            tracked.edit.value = value.map(|value| from_json(&value)).transpose()?;
            Ok((item, tracked))
        })
        .collect()
    }

    /// Save everything about the sync, and what changes with it, all or nothing.
    pub(crate) fn save_sync(
        &self,
        state: &SyncState,
        items: &BTreeMap<Item, Tracked>,
        along: &Along,
    ) -> Result<(), LibraryError> {
        let transaction = self.connection.unchecked_transaction()?;
        transaction.execute("DELETE FROM sync_items", [])?;
        {
            let mut statement = transaction.prepare_cached(
                "INSERT INTO sync_items (kind, id, value, time, device, based_on, is_changed)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for (item, tracked) in items {
                statement.execute(params![
                    item.kind,
                    item.id,
                    tracked.edit.value.as_ref().map(to_json).transpose()?,
                    tracked.edit.time,
                    tracked.edit.device,
                    tracked.based_on,
                    tracked.is_changed,
                ])?;
            }
        }
        write_value(&transaction, "sync", state)?;
        if let Some(names) = along.names {
            write_value(&transaction, NAMES, names)?;
        }
        if let Some(tree) = &along.tree {
            write_tree(&transaction, tree)?;
        }
        if let Some(settings) = along.settings {
            write_value(&transaction, "settings", settings)?;
        }
        if let Some(vault) = along.vault {
            write_vault(&transaction, vault)?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// The names that rows have on every Mac.
    pub(crate) fn names(&self) -> Result<Names, LibraryError> {
        Ok(self.value(NAMES)?.unwrap_or_default())
    }

    /// The sealed vault, and the list of logins that versions up to 1.3.9 kept beside it.
    pub fn sealed_vault(&self) -> Result<(Option<String>, Vec<SavedLogin>), LibraryError> {
        Ok((self.value(VAULT)?, self.value(LISTED)?.unwrap_or_default()))
    }

    /// Save the sealed vault without anything about the sync.
    pub(crate) fn save_vault(&self, vault: &str) -> Result<(), LibraryError> {
        let transaction = self.connection.unchecked_transaction()?;
        write_vault(&transaction, vault)?;
        transaction.commit()?;
        Ok(())
    }

    /// Forget everything about the sync, and one more value.
    pub(crate) fn forget_sync(&self, also: &str) -> Result<(), LibraryError> {
        let transaction = self.connection.unchecked_transaction()?;
        transaction.execute("DELETE FROM sync_items", [])?;
        transaction.execute(
            "DELETE FROM settings WHERE key IN ('sync', ?1)",
            [also],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub(crate) fn remove_value(&self, key: &str) -> Result<(), LibraryError> {
        self.connection
            .execute("DELETE FROM settings WHERE key = ?1", [key])?;
        Ok(())
    }

    /// An ID that no other has, on any Mac: when it was made, and random digits.
    pub(crate) fn id_at(&self, time: i64) -> Result<String, LibraryError> {
        let random: String =
            self.connection
                .query_row("SELECT lower(hex(randomblob(10)))", [], |row| row.get(0))?;
        Ok(format!("{time:012x}{random}"))
    }

    /// Give an ID to the saved themes of versions that had none, in their order. Returns whether
    /// there were any.
    pub(crate) fn add_ids(&self, settings: &mut crate::Settings) -> Result<bool, LibraryError> {
        let time = now_in_milliseconds();
        let mut is_changed = false;
        for (index, theme) in settings.saved_themes.iter_mut().enumerate() {
            if theme.id.is_empty() {
                theme.id = self.id_at(time + index as i64)?;
                is_changed = true;
            }
        }
        Ok(is_changed)
    }

    /// Read something that was saved with [`Self::set_value`].
    pub fn value<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, LibraryError> {
        let data: Option<String> = self
            .connection
            .query_row("SELECT data FROM settings WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()?;
        data.map(|data| from_json(&data)).transpose()
    }

    pub fn set_value<T: Serialize>(&self, key: &str, value: &T) -> Result<(), LibraryError> {
        write_value(&self.connection, key, value)
    }

    pub fn add_visit(&self, url: &str, title: &str) -> Result<(), LibraryError> {
        let last: Option<(i64, String)> = self
            .connection
            .query_row(
                "SELECT id, url FROM visits ORDER BY id DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match last {
            // Loading the same page again, or learning its title, is not another visit.
            Some((id, last_url)) if last_url == url => self.connection.execute(
                "UPDATE visits SET title = ?2, time = ?3 WHERE id = ?1",
                params![id, title, now()],
            )?,
            _ => self.connection.execute(
                "INSERT INTO visits (url, title, time) VALUES (?1, ?2, ?3)",
                params![url, title, now()],
            )?,
        };
        Ok(())
    }

    /// The most recent visits, newest first.
    pub fn visits(&self, limit: usize) -> Result<Vec<Visit>, LibraryError> {
        let mut statement = self
            .connection
            .prepare_cached("SELECT id, url, title, time FROM visits ORDER BY id DESC LIMIT ?1")?;
        let visits = statement.query_map([limit as i64], |row| {
            Ok(Visit {
                id: row.get(0)?,
                url: row.get(1)?,
                title: row.get(2)?,
                time: row.get(3)?,
            })
        })?;
        Ok(visits.collect::<Result<_, _>>()?)
    }

    pub fn clear_visits(&self) -> Result<(), LibraryError> {
        self.connection.execute("DELETE FROM visits", [])?;
        Ok(())
    }

    pub fn add_download(&self, url: &str, path: &Path) -> Result<i64, LibraryError> {
        self.connection.execute(
            "INSERT INTO downloads (url, path, state) VALUES (?1, ?2, 'Running')",
            params![url, path.to_string_lossy()],
        )?;
        Ok(self.connection.last_insert_rowid())
    }

    pub fn set_download_state(&self, id: i64, state: DownloadState) -> Result<(), LibraryError> {
        self.connection.execute(
            "UPDATE downloads SET state = ?2 WHERE id = ?1",
            params![id, format!("{state:?}")],
        )?;
        Ok(())
    }

    /// Every download in the list, newest first.
    pub fn downloads(&self) -> Result<Vec<Download>, LibraryError> {
        let mut statement = self
            .connection
            .prepare_cached("SELECT id, url, path, state FROM downloads ORDER BY id DESC")?;
        let downloads = statement.query_map([], |row| {
            Ok(Download {
                id: row.get(0)?,
                url: row.get(1)?,
                path: PathBuf::from(row.get::<_, String>(2)?),
                state: match row.get::<_, String>(3)?.as_str() {
                    "Running" => DownloadState::Running,
                    "Finished" => DownloadState::Finished,
                    _ => DownloadState::Failed,
                },
            })
        })?;
        Ok(downloads.collect::<Result<_, _>>()?)
    }

    /// Take a download off the list. This does not touch the file.
    pub fn remove_download(&self, id: i64) -> Result<(), LibraryError> {
        self.connection
            .execute("DELETE FROM downloads WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Take every download that is not running off the list.
    pub fn clear_downloads(&self) -> Result<(), LibraryError> {
        self.connection
            .execute("DELETE FROM downloads WHERE state != 'Running'", [])?;
        Ok(())
    }
}

fn migrate(transaction: &Transaction, from: i64) -> Result<(), LibraryError> {
    if from < 1 {
        transaction.execute_batch(
            "CREATE TABLE nodes (
                id INTEGER PRIMARY KEY,
                parent INTEGER,
                position INTEGER NOT NULL,
                kind TEXT NOT NULL,
                url TEXT NOT NULL,
                title TEXT NOT NULL,
                name TEXT NOT NULL,
                emoji TEXT NOT NULL,
                text TEXT NOT NULL,
                locked TEXT,
                links TEXT NOT NULL
            );
            CREATE TABLE deletions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                time INTEGER NOT NULL,
                data TEXT NOT NULL
            );
            CREATE TABLE visits (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                url TEXT NOT NULL,
                title TEXT NOT NULL,
                time INTEGER NOT NULL
            );
            CREATE TABLE downloads (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                url TEXT NOT NULL,
                path TEXT NOT NULL,
                state TEXT NOT NULL
            );
            CREATE TABLE settings (key TEXT PRIMARY KEY, data TEXT NOT NULL);",
        )?;
    }
    if from < 2 {
        transaction.execute_batch(
            "CREATE TABLE sync_items (
                kind TEXT NOT NULL,
                id TEXT NOT NULL,
                value TEXT,
                time INTEGER NOT NULL,
                device TEXT NOT NULL,
                based_on INTEGER NOT NULL,
                is_changed INTEGER NOT NULL,
                PRIMARY KEY (kind, id)
            );",
        )?;
    }
    Ok(())
}

fn kind_name(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Project => "Project",
        NodeKind::Page => "Page",
        NodeKind::Folder => "Folder",
        NodeKind::Note => "Note",
        NodeKind::Bookmarks => "Bookmarks",
        NodeKind::Bookmark => "Bookmark",
    }
}

fn read_node(row: &Row) -> rusqlite::Result<Node> {
    Ok(Node {
        id: NodeId(row.get(0)?),
        parent: row.get::<_, Option<i64>>(1)?.map(NodeId),
        kind: match row.get::<_, String>(2)?.as_str() {
            "Project" => NodeKind::Project,
            "Folder" => NodeKind::Folder,
            "Note" => NodeKind::Note,
            "Bookmarks" => NodeKind::Bookmarks,
            "Bookmark" => NodeKind::Bookmark,
            _ => NodeKind::Page,
        },
        url: row.get(3)?,
        title: row.get(4)?,
        name: row.get(5)?,
        emoji: row.get(6)?,
        text: row.get(7)?,
        locked: row.get(8)?,
        links: serde_json::from_str(&row.get::<_, String>(9)?).unwrap_or_default(),
    })
}

fn write_value<T: Serialize>(
    connection: &Connection,
    key: &str,
    value: &T,
) -> Result<(), LibraryError> {
    connection.execute(
        "INSERT OR REPLACE INTO settings (key, data) VALUES (?1, ?2)",
        params![key, to_json(value)?],
    )?;
    Ok(())
}

fn write_tree(connection: &Connection, change: &TreeChange) -> Result<(), LibraryError> {
    for id in change.removed {
        connection.execute("DELETE FROM nodes WHERE id = ?1", [id.0])?;
    }
    {
        let mut statement = connection.prepare_cached(
            "INSERT OR REPLACE INTO nodes
             (id, parent, position, kind, url, title, name, emoji, text, locked, links)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )?;
        for (node, position) in &change.nodes {
            statement.execute(params![
                node.id.0,
                node.parent.map(|parent| parent.0),
                *position as i64,
                kind_name(node.kind),
                node.url,
                node.title,
                node.name,
                node.emoji,
                node.text,
                node.locked,
                to_json(&node.links)?,
            ])?;
        }
    }
    if let Some(deletion) = change.deletion {
        connection.execute(
            "INSERT INTO deletions (time, data) VALUES (?1, ?2)",
            params![now(), to_json(deletion)?],
        )?;
    }
    write_value(connection, "next_id", &change.next_id)
}

/// Everything about logins is in the vault now, so the list beside it goes away.
fn write_vault(connection: &Connection, vault: &str) -> Result<(), LibraryError> {
    write_value(connection, VAULT, &vault)?;
    connection.execute("DELETE FROM settings WHERE key = ?1", [LISTED])?;
    Ok(())
}

fn to_json<T: Serialize>(value: &T) -> Result<String, LibraryError> {
    serde_json::to_string(value).map_err(|error| LibraryError::Other(error.to_string()))
}

fn from_json<T: DeserializeOwned>(data: &str) -> Result<T, LibraryError> {
    serde_json::from_str(data).map_err(|error| LibraryError::Other(error.to_string()))
}

pub(crate) fn now_in_milliseconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as i64)
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as i64)
}
