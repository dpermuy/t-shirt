/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */


//! Deciding what to send, what to take over and what to keep.
//!
//! The library remembers the last edit of every item that is synced. A sync has four parts, which
//! take turns between a worker thread, which talks to the server, and the main thread, which has
//! the library: [`fetch`], [`Library::receive`], [`send`] and [`Library::sent`]. Changes made
//! meanwhile are only marked, so nothing has to wait and nothing is lost.
//!
//! The server only takes a record that is based on the version it has. Whoever comes second sees
//! the other edit first, and the later of the two wins.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::items::{Category, Choices, apply, category, items};
use super::keys::{Owner, SyncKey};
use super::server::{MOST_RECORDS, NewKeys, Outgoing, Server, ServerError};
use super::{Edit, Item, Random};
use crate::settings::Settings;
use crate::{Library, LibraryError};

/// How far the clock of a Mac may be ahead of the server's before its edits get the server's.
const MOST_AHEAD: i64 = 24 * 60 * 60 * 1000;

/// The name under which the settings from before joining are kept.
const BEFORE: &str = "settings before sync";

/// What the library knows about the sync it takes part in.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct SyncState {
    pub user: String,
    pub email: String,
    /// The random name of this Mac.
    pub device: String,
    pub generation: u32,
    /// The revision up to which everything was fetched.
    pub fetched: i64,
    /// The highest revision that the server ever had, as far as this Mac knows.
    pub highest: i64,
    pub choices: Choices,
    /// What keeps this Mac logged in, encrypted with the sync key.
    pub session: String,
    pub last_synced: Option<i64>,
    /// How many records could not be read.
    pub damaged: usize,
}

impl SyncState {
    pub fn owner(&self) -> Owner {
        Owner {
            user: self.user.clone(),
            generation: self.generation,
        }
    }
}

/// The last edit of an item, on this Mac or another.
#[derive(Clone, Debug, PartialEq)]
pub struct Tracked {
    pub edit: Edit,
    /// The revision at which the server had the item last, or 0.
    pub based_on: i64,
    /// Whether the server has yet to hear of the edit.
    pub is_changed: bool,
}

/// An edit to send.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub item: Item,
    pub edit: Edit,
    pub based_on: i64,
}

/// What the server had to say.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fetched {
    /// The revision after which this begins.
    pub after: i64,
    pub revision: i64,
    pub server_time: i64,
    /// Edits with the revisions of their records.
    pub edits: Vec<(Item, Edit, i64)>,
    pub damaged: usize,
    /// When somebody asked to start over, if they did.
    pub start_over_at: Option<i64>,
}

/// What became of the changes that were sent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SentChanges {
    /// The items that were stored, when their edits were made, and their revisions.
    pub stored: Vec<(Item, i64, i64)>,
    /// Items that had changed on the server, with the edit it has, if it has one.
    pub refused: Vec<(Item, Option<Edit>, i64)>,
    /// Items whose record on the server cannot be read, and so is left alone.
    pub damaged: Vec<Item>,
    pub server_time: i64,
}

/// Why a sync stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stop {
    /// The server went back to an older copy of the data.
    OlderServer,
    /// The data has a new sync key, which this Mac does not have.
    NewKeys,
    Server(ServerError),
}

impl From<ServerError> for Stop {
    fn from(error: ServerError) -> Self {
        match error {
            ServerError::OldGeneration | ServerError::WrongKey => Stop::NewKeys,
            error => Stop::Server(error),
        }
    }
}

/// Get everything that is new on the server.
pub fn fetch(server: &dyn Server, key: &SyncKey, state: &SyncState) -> Result<Fetched, Stop> {
    let account = server.account()?.ok_or(ServerError::NoAccount)?;
    if account.owner.generation != state.generation {
        return Err(Stop::NewKeys);
    }
    if account.revision < state.highest {
        return Err(Stop::OlderServer);
    }
    let mut fetched = Fetched {
        after: state.fetched,
        revision: account.revision,
        server_time: server.now(),
        start_over_at: account.start_over_at,
        ..Default::default()
    };
    if account.revision == state.fetched {
        return Ok(fetched);
    }
    for record in server.records_after(state.fetched)? {
        if record.generation != state.generation {
            return Err(Stop::NewKeys);
        }
        // Something may have been stored since the account was read.
        fetched.revision = fetched.revision.max(record.revision);
        match key.open(&account.owner, &record.name, &record.sealed) {
            Ok((item, edit)) => fetched.edits.push((item, edit, record.revision)),
            Err(error) => {
                log::warn!("A synced record cannot be read: {error}");
                fetched.damaged += 1;
            },
        }
    }
    Ok(fetched)
}

/// Send changes to the server.
pub fn send(
    server: &dyn Server,
    key: &SyncKey,
    owner: &Owner,
    changes: &[Change],
    random: Random,
) -> Result<SentChanges, Stop> {
    let write_key = key.write_key();
    let mut all = SentChanges::default();
    for changes in changes.chunks(MOST_RECORDS) {
        let by_name: BTreeMap<String, &Change> = changes
            .iter()
            .map(|change| (key.name_of(&change.item), change))
            .collect();
        let records: Vec<_> = by_name
            .iter()
            .map(|(name, change)| Outgoing {
                name: name.clone(),
                based_on: change.based_on,
                sealed: key.seal(owner, &change.item, &change.edit, &mut *random),
            })
            .collect();
        let sent = server.put(&write_key, owner.generation, &records)?;
        for (name, revision) in sent.stored {
            if let Some(change) = by_name.get(&name) {
                all.stored
                    .push((change.item.clone(), change.edit.time, revision));
            }
        }
        for record in sent.refused {
            let Some(change) = by_name.get(&record.name) else {
                continue;
            };
            let item = change.item.clone();
            match key.open(owner, &record.name, &record.sealed) {
                _ if record.revision == 0 => all.refused.push((item, None, 0)),
                Ok((_, edit)) => all.refused.push((item, Some(edit), record.revision)),
                Err(_) => all.damaged.push(item),
            }
        }
    }
    all.server_time = server.now();
    Ok(all)
}

/// A new sync key, and whose it is.
pub struct Rekeyed {
    pub key: SyncKey,
    pub owner: Owner,
}

/// Encrypt everything on the server with a new sync key, so that Macs with the old one, and
/// anyone who knows the old password or recovery code, are shut out. Records that cannot be read
/// with the old key are lost.
pub fn replace_keys(
    server: &dyn Server,
    old: &SyncKey,
    state: &SyncState,
    password: &str,
    recovery: Option<&[u8; 16]>,
    random: Random,
) -> Result<Rekeyed, Stop> {
    let key = SyncKey::new(&mut *random);
    let owner = Owner {
        user: state.user.clone(),
        generation: state.generation + 1,
    };
    let keys = NewKeys {
        write_key: key.write_key(),
        wrap: key.wrap_with_password(password, &owner, &mut *random),
        key_by_recovery: recovery.map(|code| key.wrap_with_recovery(code, &owner, &mut *random)),
    };
    // Another Mac may store something in between.
    for _ in 0..3 {
        let everything = SyncState {
            fetched: 0,
            ..state.clone()
        };
        let fetched = fetch(server, old, &everything)?;
        let records: Vec<_> = fetched
            .edits
            .iter()
            .map(|(item, edit, _)| {
                let sealed = key.seal(&owner, item, edit, &mut *random);
                (key.name_of(item), sealed)
            })
            .collect();
        match server.replace(&old.write_key(), &keys, fetched.revision, &records) {
            Ok(_) => return Ok(Rekeyed { key, owner }),
            Err(ServerError::Changed) => {},
            Err(error) => return Err(error.into()),
        }
    }
    Err(Stop::Server(ServerError::Changed))
}

type Items = BTreeMap<Item, Tracked>;

/// Track every item of a category as if it had never been changed, so that whatever the account
/// has wins over it.
fn track_category(tracked: &mut Items, settings: &Settings, device: &str, wanted: Category) {
    let ours = items(settings);
    // The default sites that were removed here would come back with the next Mac that has them.
    let removed = items(&Settings::default())
        .into_keys()
        .filter(|item| !ours.contains_key(item))
        .map(|item| (item, None))
        .collect::<Vec<_>>();
    let all = ours
        .into_iter()
        .map(|(item, value)| (item, Some(value)))
        .chain(removed);
    for (item, value) in all.filter(|(item, _)| category(item) == Some(wanted)) {
        let edit = Edit {
            time: 0,
            device: device.to_owned(),
            value,
        };
        let new = Tracked {
            edit,
            based_on: 0,
            is_changed: true,
        };
        tracked.insert(item, new);
    }
}

impl Tracked {
    /// Whether this was only there when the Mac joined.
    fn is_from_joining(&self) -> bool {
        self.is_changed && self.based_on == 0 && self.edit.time == 0
    }
}

/// Take in an edit from the server.
fn merge(tracked: &mut Items, item: Item, edit: Edit, revision: i64) {
    let Some(ours) = tracked.get_mut(&item) else {
        tracked.insert(
            item,
            Tracked {
                edit,
                based_on: revision,
                is_changed: false,
            },
        );
        return;
    };
    if ours.based_on == revision {
        return;
    }
    let is_later = (edit.time, &edit.device) >= (ours.edit.time, &ours.edit.device);
    ours.based_on = match !ours.is_changed || ours.is_from_joining() || is_later {
        true => {
            ours.edit = edit;
            ours.is_changed = false;
            revision
        },
        false => revision,
    };
}

/// Forget themes of a Mac that joins if the account has the same ones under other IDs.
fn drop_doubles(tracked: &mut Items, edits: &[(Item, Edit, i64)]) {
    for (theirs, edit, _) in edits.iter().filter(|(item, ..)| item.kind == "theme") {
        if edit.value.is_none() || tracked.contains_key(theirs) {
            continue;
        }
        let double = tracked
            .iter()
            .find(|(item, ours)| {
                item.kind == "theme" && ours.is_from_joining() && ours.edit.value == edit.value
            })
            .map(|(item, _)| item.clone());
        let Some(double) = double else {
            continue;
        };
        tracked.remove(&double);
        if let Some(chosen) = tracked.get_mut(&Item::new("look", "chosen")) &&
            chosen.edit.value == Some(json!({"saved": double.id}))
        {
            chosen.edit.value = Some(json!({"saved": theirs.id}));
        }
    }
}

fn changes(tracked: &Items) -> Vec<Change> {
    tracked
        .iter()
        .filter(|(_, tracked)| tracked.is_changed)
        .map(|(item, tracked)| Change {
            item: item.clone(),
            edit: tracked.edit.clone(),
            based_on: tracked.based_on,
        })
        .collect()
}

/// Edits from a clock that is far ahead would win over everything until that time comes.
fn correct_time(time: i64, server_time: i64) -> i64 {
    match time > server_time + MOST_AHEAD {
        true => server_time,
        false => time,
    }
}

impl Library {
    /// The sync this library takes part in, if any.
    pub fn sync_state(&self) -> Option<SyncState> {
        self.store().value("sync").ok().flatten()
    }

    /// What is tracked. If that cannot be read, nothing may be written either, as it would look
    /// as if everything had been deleted.
    fn tracked(&self) -> Result<Items, LibraryError> {
        self.store().sync_items()
    }

    fn noted<T>(&mut self, result: Result<T, LibraryError>) -> Option<T> {
        result.map_err(|error| self.set_error(error)).ok()
    }

    fn save_sync(&mut self, state: &SyncState, tracked: &Items) {
        let saved = self.store().save_sync(state, tracked, None);
        self.noted(saved);
    }

    /// Change something about the state, such as the session.
    pub fn change_sync_state(&mut self, change: impl FnOnce(&mut SyncState)) {
        if let Some(mut state) = self.sync_state() {
            change(&mut state);
            let saved = self.store().set_value("sync", &state);
            self.noted(saved);
        }
    }

    /// Take part in a sync. Nothing changes until the first fetch.
    pub fn join(&mut self, state: SyncState) {
        let settings = self.settings().clone();
        let mut tracked = Items::new();
        for category in Category::ALL {
            if state.choices.has(category) {
                track_category(&mut tracked, &settings, &state.device, category);
            }
        }
        let saved = self.store().set_value(BEFORE, &settings);
        self.noted(saved);
        self.save_sync(&state, &tracked);
    }

    /// Sync only what is chosen. What the account and this Mac have stays.
    pub fn choose(&mut self, choices: Choices) {
        let Some(mut state) = self.sync_state() else {
            return;
        };
        let settings = self.settings().clone();
        let tracked = self.tracked();
        let Some(mut tracked) = self.noted(tracked) else {
            return;
        };
        for wanted in Category::ALL {
            match (state.choices.has(wanted), choices.has(wanted)) {
                (true, false) => tracked.retain(|item, _| category(item) != Some(wanted)),
                (false, true) => {
                    track_category(&mut tracked, &settings, &state.device, wanted);
                    state.fetched = 0;
                    state.damaged = 0;
                },
                _ => {},
            }
        }
        state.choices = choices;
        self.save_sync(&state, &tracked);
    }

    /// Take no part in the sync any more. Settings stay as they are.
    pub fn leave(&mut self) {
        let left = self.store().forget_sync(BEFORE);
        self.noted(left);
    }

    /// Whether [`Self::undo_join`] has something to go back to.
    pub fn can_undo_join(&self) -> bool {
        matches!(self.store().value::<Settings>(BEFORE), Ok(Some(_)))
    }

    /// Forget the settings from before joining.
    pub fn accept_join(&mut self) {
        let forgotten = self.store().remove_value(BEFORE);
        self.noted(forgotten);
    }

    /// Go back to the settings from before joining, and take no part in the sync any more.
    pub fn undo_join(&mut self) {
        let before = self.store().value::<Settings>(BEFORE);
        let before = self.noted(before).flatten();
        self.leave();
        if let Some(settings) = before {
            self.set_settings(settings);
        }
    }

    /// The account has a new sync key, which this Mac has too.
    pub fn rekeyed(&mut self, generation: u32) {
        self.change_sync_state(|state| {
            state.generation = generation;
            state.fetched = 0;
            state.damaged = 0;
        });
    }

    /// Go on with a server that went back in time, and send it everything that this Mac has.
    pub fn accept_older_server(&mut self) {
        let Some(mut state) = self.sync_state() else {
            return;
        };
        (state.fetched, state.highest, state.damaged) = (0, 0, 0);
        let tracked = self.tracked();
        let Some(mut tracked) = self.noted(tracked) else {
            return;
        };
        for ours in tracked.values_mut() {
            (ours.based_on, ours.is_changed) = (0, true);
        }
        self.save_sync(&state, &tracked);
    }

    /// Take in what was fetched. Returns what to send.
    pub fn receive(&mut self, fetched: Fetched) -> Result<Vec<Change>, LibraryError> {
        // If more was chosen meanwhile, everything has to be fetched again. Until then nothing is
        // sent, as the account may have the same themes.
        let Some(mut state) = self.sync_state().filter(|state| state.fetched == fetched.after)
        else {
            return Ok(Vec::new());
        };
        let mut tracked = self.tracked()?;
        for ours in tracked.values_mut().filter(|ours| ours.is_changed) {
            ours.edit.time = correct_time(ours.edit.time, fetched.server_time);
        }
        let edits: Vec<_> = fetched
            .edits
            .into_iter()
            .filter(|(item, ..)| {
                category(item).is_some_and(|category| state.choices.has(category))
            })
            .collect();
        drop_doubles(&mut tracked, &edits);
        for (item, mut edit, revision) in edits {
            edit.time = correct_time(edit.time, fetched.server_time);
            merge(&mut tracked, item, edit, revision);
        }
        state.fetched = fetched.revision;
        state.highest = state.highest.max(fetched.revision);
        state.damaged += fetched.damaged;
        self.apply(&state, &tracked);
        Ok(changes(&tracked))
    }

    /// Note what became of the changes that were sent. Returns what is still to send.
    pub fn sent(&mut self, sent: SentChanges) -> Result<Vec<Change>, LibraryError> {
        let Some(mut state) = self.sync_state() else {
            return Ok(Vec::new());
        };
        let mut tracked = self.tracked()?;
        for (item, time, revision) in sent.stored {
            state.highest = state.highest.max(revision);
            if let Some(ours) = tracked.get_mut(&item) {
                ours.based_on = revision;
                // It may have been changed again meanwhile.
                ours.is_changed &= ours.edit.time != time;
            }
        }
        for (item, edit, revision) in sent.refused {
            match edit {
                Some(mut edit) if tracked.contains_key(&item) => {
                    edit.time = correct_time(edit.time, sent.server_time);
                    merge(&mut tracked, item, edit, revision);
                },
                Some(_) => {},
                None => {
                    if let Some(ours) = tracked.get_mut(&item) {
                        ours.based_on = 0;
                    }
                },
            }
        }
        self.apply(&state, &tracked);
        let mut changes = changes(&tracked);
        changes.retain(|change| {
            // What was chosen meanwhile waits until it was fetched.
            let is_from_joining = tracked.get(&change.item).is_some_and(Tracked::is_from_joining);
            !is_from_joining && !sent.damaged.contains(&change.item)
        });
        Ok(changes)
    }

    /// Save what is tracked, and set the settings to it.
    fn apply(&mut self, state: &SyncState, tracked: &Items) {
        let all: BTreeMap<Item, Value> = tracked
            .iter()
            .filter_map(|(item, tracked)| Some((item.clone(), tracked.edit.value.clone()?)))
            .collect();
        let mut settings = self.settings().clone();
        for category in Category::ALL {
            if state.choices.has(category) {
                apply(&mut settings, &all, category);
            }
        }
        let saved = self.store().save_sync(state, tracked, Some(&settings));
        self.noted(saved);
        if settings != *self.settings() {
            self.replace_settings(settings);
        }
    }

    /// Track the difference between the settings and new ones, if this library syncs. Returns
    /// what to save along with the new ones.
    pub(crate) fn track(&mut self, settings: &Settings) -> Option<(SyncState, Items)> {
        let state = self.sync_state()?;
        let (before, after) = (items(self.settings()), items(settings));
        let changed: Vec<_> = before
            .keys()
            .chain(after.keys())
            .filter(|item| before.get(item) != after.get(item))
            .filter(|item| category(item).is_some_and(|category| state.choices.has(category)))
            .cloned()
            .collect();
        if changed.is_empty() {
            return None;
        }
        let now = self.now();
        let mut tracked = match self.tracked() {
            Ok(tracked) => tracked,
            Err(error) => {
                log::error!("Could not track a change: {error}");
                return None;
            },
        };
        for item in changed {
            let last = tracked.get(&item);
            let edit = Edit {
                // Later than what it replaces, even if this Mac's clock is slow.
                time: last.map_or(now, |last| now.max(last.edit.time + 1)),
                device: state.device.clone(),
                value: after.get(&item).cloned(),
            };
            let new = Tracked {
                edit,
                based_on: last.map_or(0, |last| last.based_on),
                is_changed: true,
            };
            tracked.insert(item, new);
        }
        Some((state, tracked))
    }
}

#[cfg(test)]
mod tests {
    use quickcheck::{Arbitrary, Gen, quickcheck};
    use serde_json::json;

    use super::*;
    use crate::Settings;
    use crate::sync::keys::PasswordWrap;
    use crate::sync::server::memory::{MemoryServer, USER};
    use crate::theme::{Colors, Rgb};

    const DAY: i64 = 24 * 60 * 60 * 1000;
    const START: i64 = 1_800_000_000_000;

    fn random() -> impl FnMut(&mut [u8]) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        |bytes: &mut [u8]| {
            for chunk in bytes.chunks_mut(8) {
                let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let mixed = next.wrapping_mul(0x9e37_79b9_7f4a_7c15).to_be_bytes();
                chunk.copy_from_slice(&mixed[..chunk.len()]);
            }
        }
    }

    fn colors(red: u8) -> Colors {
        Colors {
            background: Rgb(red, 0, 0),
            foreground: Rgb(255, 255, 255),
            accent: Rgb(0, 255, 0),
        }
    }

    /// A Mac with a library of its own, and the clock it believes in.
    struct TestMac {
        library: Library,
        server: MemoryServer,
        key: SyncKey,
        device: String,
        /// How far its clock is off.
        off: i64,
    }

    impl TestMac {
        fn new(server: &MemoryServer, device: &str) -> TestMac {
            if server.0.lock().unwrap().now == 0 {
                server.0.lock().unwrap().now = START;
            }
            TestMac {
                library: Library::in_memory().unwrap(),
                server: server.clone(),
                key: SyncKey::from_bytes([7; 32]),
                device: device.to_owned(),
                off: 0,
            }
        }

        /// Time passes for everyone, and this Mac looks at its clock.
        fn tick(&mut self) {
            let mut data = self.server.0.lock().unwrap();
            data.now += 1000;
            self.library.set_clock_for_test(data.now + self.off);
        }

        fn join(&mut self, choices: Choices) {
            self.tick();
            if self.server.account().unwrap().is_none() {
                let mut random = random();
                let owner = Owner {
                    user: USER.to_owned(),
                    generation: 1,
                };
                // The password is not what is tested here, and takes long.
                let wrap = PasswordWrap {
                    salt: String::new(),
                    settings: crate::sync::keys::PASSWORD_SETTINGS,
                    key: self.key.wrap_with_recovery(&[0; 16], &owner, &mut random),
                };
                let keys = NewKeys {
                    write_key: self.key.write_key(),
                    wrap,
                    key_by_recovery: None,
                };
                self.server.create(&keys).unwrap();
            }
            self.library.join(SyncState {
                user: USER.to_owned(),
                email: "ana@example.com".to_owned(),
                device: self.device.clone(),
                generation: 1,
                choices,
                ..Default::default()
            });
        }

        fn joined(server: &MemoryServer, device: &str) -> TestMac {
            let mut mac = TestMac::new(server, device);
            mac.join(Choices::default());
            mac.sync().unwrap();
            mac
        }

        fn sync(&mut self) -> Result<(), Stop> {
            self.tick();
            let state = self.library.sync_state().unwrap();
            let fetched = fetch(&self.server, &self.key, &state)?;
            let mut changes = self.library.receive(fetched).unwrap();
            for _ in 0..3 {
                if changes.is_empty() {
                    break;
                }
                let sent = send(&self.server, &self.key, &state.owner(), &changes, &mut random())?;
                changes = self.library.sent(sent).unwrap();
            }
            Ok(())
        }

        fn change(&mut self, change: impl FnOnce(&mut Settings)) {
            self.tick();
            let mut settings = self.library.settings().clone();
            change(&mut settings);
            self.library.set_settings(settings);
        }

        fn save_theme(&mut self, name: &str, red: u8) {
            self.tick();
            let id = self.library.new_id().unwrap();
            self.change(|settings| {
                settings.save_theme(name, colors(red), id);
            });
        }

        fn themes(&self) -> Vec<&str> {
            let themes = &self.library.settings().saved_themes;
            themes.iter().map(|theme| theme.name.as_str()).collect()
        }

        fn engine(&self) -> &str {
            &self.library.settings().search_engine
        }
    }

    fn pair() -> (MemoryServer, TestMac, TestMac) {
        let server = MemoryServer::default();
        let a = TestMac::joined(&server, "a");
        let b = TestMac::joined(&server, "b");
        (server, a, b)
    }

    #[test]
    fn second_mac_gets_everything() {
        let server = MemoryServer::default();
        let mut a = TestMac::new(&server, "a");
        a.save_theme("Night", 1);
        a.change(|settings| {
            settings.search_engine = "Google".to_owned();
            settings.shortcuts.insert("NewNote".to_owned(), "main+u".to_owned());
            settings.excluded_sites = vec!["a.org".to_owned()];
        });
        a.join(Choices::default());
        a.sync().unwrap();
        let mut b = TestMac::new(&server, "b");
        b.change(|settings| settings.search_engine = "Kagi".to_owned());
        b.join(Choices::default());
        b.sync().unwrap();
        assert_eq!(b.library.settings(), a.library.settings());
        assert_eq!(b.engine(), "Google");
        assert_eq!(b.themes(), ["Night"]);
        assert_eq!(b.library.settings().theme, "Night");
        // The default sites that A removed did not come back with B.
        a.sync().unwrap();
        assert_eq!(a.library.settings().excluded_sites, ["a.org"]);
    }

    #[test]
    fn says_nothing_when_nothing_changed() {
        let (server, mut a, mut b) = pair();
        a.sync().unwrap();
        b.sync().unwrap();
        let writes = server.0.lock().unwrap().writes;
        a.sync().unwrap();
        b.sync().unwrap();
        assert_eq!(server.0.lock().unwrap().writes, writes);
    }

    #[test]
    fn joining_keeps_both_macs_themes() {
        let server = MemoryServer::default();
        let (mut a, mut b) = (TestMac::new(&server, "a"), TestMac::new(&server, "b"));
        a.save_theme("Night", 1);
        b.save_theme("Night", 2);
        b.save_theme("Dusk", 3);
        b.change(|settings| settings.ad_blocker_off_sites = vec!["b.org".to_owned()]);
        for mac in [&mut a, &mut b] {
            mac.join(Choices::default());
            mac.sync().unwrap();
        }
        a.sync().unwrap();
        assert_eq!(a.themes(), b.themes());
        assert_eq!(a.themes().len(), 3);
        assert!(a.themes().contains(&"Night 2"));
        assert_eq!(a.library.settings().ad_blocker_off_sites, ["b.org"]);
        assert_eq!(b.library.settings().theme, "Night");
    }

    #[test]
    fn joining_does_not_double_a_theme() {
        let server = MemoryServer::default();
        let (mut a, mut b) = (TestMac::new(&server, "a"), TestMac::new(&server, "b"));
        a.save_theme("Night", 1);
        b.save_theme("Night", 1);
        // A does not sync which theme is chosen, so B's own choice stays.
        for mac in [&mut a, &mut b] {
            mac.join(Choices::default());
            mac.sync().unwrap();
        }
        a.sync().unwrap();
        assert_eq!(a.themes(), ["Night"]);
        assert_eq!(b.themes(), ["Night"]);
        assert_eq!(b.library.settings().theme, "Night");
    }

    #[test]
    fn undo_brings_settings_back() {
        let server = MemoryServer::default();
        let mut a = TestMac::joined(&server, "a");
        a.save_theme("Night", 1);
        a.sync().unwrap();
        let mut b = TestMac::new(&server, "b");
        b.change(|settings| settings.search_engine = "Kagi".to_owned());
        let before = b.library.settings().clone();
        b.join(Choices::default());
        b.sync().unwrap();
        assert_ne!(*b.library.settings(), before);
        let records = server.0.lock().unwrap().records.clone();
        b.library.undo_join();
        assert_eq!(*b.library.settings(), before);
        assert_eq!(b.library.sync_state(), None);
        assert_eq!(server.0.lock().unwrap().records, records);
        a.sync().unwrap();
        assert_eq!(a.themes(), ["Night"]);
    }

    #[test]
    fn leaving_keeps_settings() {
        let (_, mut a, _) = pair();
        a.save_theme("Night", 1);
        let settings = a.library.settings().clone();
        a.library.leave();
        assert_eq!(*a.library.settings(), settings);
        assert_eq!(a.library.sync_state(), None);
        assert!(a.library.store().sync_items().unwrap().is_empty());
    }

    #[test]
    fn changes_made_during_a_sync_are_kept() {
        let (_, mut a, mut b) = pair();
        b.change(|settings| settings.search_engine = "Bing".to_owned());
        b.sync().unwrap();
        let state = a.library.sync_state().unwrap();
        let fetched = fetch(&a.server, &a.key, &state).unwrap();
        a.change(|settings| settings.search_engine = "Google".to_owned());
        let changes = a.library.receive(fetched).unwrap();
        assert_eq!(a.engine(), "Google");
        assert_eq!(changes.len(), 1);
        let sent = send(&a.server, &a.key, &state.owner(), &changes, &mut random()).unwrap();
        a.change(|settings| settings.search_engine = "Kagi".to_owned());
        let changes = a.library.sent(sent).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(a.engine(), "Kagi");
        b.sync().unwrap();
        assert_eq!(b.engine(), "Google");
        a.sync().unwrap();
        b.sync().unwrap();
        assert_eq!((a.engine(), b.engine()), ("Kagi", "Kagi"));
    }

    #[test]
    fn a_lost_answer_does_no_harm() {
        let (server, mut a, mut b) = pair();
        a.change(|settings| settings.search_engine = "Google".to_owned());
        let state = a.library.sync_state().unwrap();
        let changes = a.library.receive(fetch(&a.server, &a.key, &state).unwrap()).unwrap();
        // Stored, but this Mac never hears about it.
        send(&a.server, &a.key, &state.owner(), &changes, &mut random()).unwrap();
        a.sync().unwrap();
        b.sync().unwrap();
        assert_eq!(b.engine(), "Google");
        let writes = server.0.lock().unwrap().writes;
        a.sync().unwrap();
        assert_eq!(server.0.lock().unwrap().writes, writes);
    }

    #[test]
    fn the_later_change_wins() {
        let (_, mut a, mut b) = pair();
        a.change(|settings| settings.search_engine = "Google".to_owned());
        b.change(|settings| settings.search_engine = "Kagi".to_owned());
        b.sync().unwrap();
        a.sync().unwrap();
        b.sync().unwrap();
        assert_eq!((a.engine(), b.engine()), ("Kagi", "Kagi"));
    }

    #[test]
    fn slow_clock_does_not_undo() {
        let (_, mut a, mut b) = pair();
        a.change(|settings| settings.search_engine = "Google".to_owned());
        a.sync().unwrap();
        b.off = -365 * DAY;
        b.sync().unwrap();
        b.change(|settings| settings.search_engine = "Kagi".to_owned());
        b.sync().unwrap();
        a.sync().unwrap();
        assert_eq!((a.engine(), b.engine()), ("Kagi", "Kagi"));
    }

    #[test]
    fn fast_clock_does_not_stick() {
        let (server, mut a, mut b) = pair();
        let mut c = TestMac::joined(&server, "c");
        a.off = 365 * DAY;
        a.change(|settings| settings.search_engine = "Google".to_owned());
        for mac in [&mut a, &mut b, &mut c] {
            mac.sync().unwrap();
        }
        // Both change it without knowing of each other, B later. If they counted on from A's
        // time, they would seem to have done so at the same moment.
        c.change(|settings| settings.search_engine = "Bing".to_owned());
        b.change(|settings| settings.search_engine = "Kagi".to_owned());
        c.sync().unwrap();
        for mac in [&mut b, &mut c, &mut a] {
            mac.sync().unwrap();
        }
        assert_eq!([a.engine(), b.engine(), c.engine()], ["Kagi"; 3]);
    }

    #[test]
    fn deletes_stay_deleted() {
        let (_, mut a, mut b) = pair();
        a.save_theme("Night", 1);
        a.save_theme("Dusk", 2);
        a.sync().unwrap();
        b.sync().unwrap();
        assert_eq!(b.themes(), ["Night", "Dusk"]);
        a.change(|settings| {
            settings.delete_theme("Night");
            settings.delete_theme("Dusk");
        });
        a.sync().unwrap();
        // B, which was offline, changed one of them later.
        b.change(|settings| {
            settings.rename_theme("Dusk", "Dawn");
        });
        b.sync().unwrap();
        a.sync().unwrap();
        assert_eq!((a.themes(), b.themes()), (vec!["Dawn"], vec!["Dawn"]));
    }

    #[test]
    fn choices_are_for_one_mac() {
        let server = MemoryServer::default();
        let mut a = TestMac::joined(&server, "a");
        let mut b = TestMac::new(&server, "b");
        b.join(Choices {
            sites: false,
            ..Default::default()
        });
        b.sync().unwrap();
        a.change(|settings| settings.ad_blocker_off_sites = vec!["a.org".to_owned()]);
        a.save_theme("Night", 1);
        a.sync().unwrap();
        b.change(|settings| settings.ad_blocker_off_sites = vec!["b.org".to_owned()]);
        b.sync().unwrap();
        a.sync().unwrap();
        assert_eq!(a.library.settings().ad_blocker_off_sites, ["a.org"]);
        assert_eq!(b.library.settings().ad_blocker_off_sites, ["b.org"]);
        assert_eq!(b.themes(), ["Night"]);

        b.library.choose(Choices::default());
        b.sync().unwrap();
        a.sync().unwrap();
        for mac in [&a, &b] {
            let mut sites = mac.library.settings().ad_blocker_off_sites.clone();
            sites.sort();
            assert_eq!(sites, ["a.org", "b.org"]);
        }

        // Switching off keeps what is there, on this Mac and on the other.
        b.library.choose(Choices {
            themes: false,
            ..Default::default()
        });
        assert_eq!(b.themes(), ["Night"]);
        b.change(|settings| settings.delete_theme("Night"));
        b.sync().unwrap();
        a.sync().unwrap();
        assert_eq!((a.themes(), b.themes()), (vec!["Night"], vec![]));
    }

    /// Two Macs with the same theme under different IDs, the second of which does not sync them.
    fn pair_without_themes_on_b() -> (TestMac, TestMac) {
        let server = MemoryServer::default();
        let mut a = TestMac::new(&server, "a");
        a.save_theme("Night", 1);
        a.join(Choices::default());
        a.sync().unwrap();
        let mut b = TestMac::new(&server, "b");
        b.save_theme("Night", 1);
        b.join(Choices {
            themes: false,
            ..Default::default()
        });
        b.sync().unwrap();
        a.save_theme("Dusk", 2);
        a.sync().unwrap();
        b.sync().unwrap();
        (a, b)
    }

    #[test]
    fn choosing_more_while_fetching_gets_everything() {
        let (mut a, mut b) = pair_without_themes_on_b();
        let state = b.library.sync_state().unwrap();
        let fetched = fetch(&b.server, &b.key, &state).unwrap();
        b.library.choose(Choices::default());
        let changes = b.library.receive(fetched).unwrap();
        // Sending the themes before the account's are known would double them.
        assert_eq!(changes.len(), 0);
        b.sync().unwrap();
        a.sync().unwrap();
        assert_eq!((a.themes(), b.themes()), (vec!["Night", "Dusk"], vec!["Night", "Dusk"]));
        assert_eq!(b.library.settings().theme, "Dusk");
    }

    #[test]
    fn choosing_more_while_sending_gets_everything() {
        let (mut a, mut b) = pair_without_themes_on_b();
        b.change(|settings| settings.search_engine = "Google".to_owned());
        let state = b.library.sync_state().unwrap();
        let changes = b.library.receive(fetch(&b.server, &b.key, &state).unwrap()).unwrap();
        let sent = send(&b.server, &b.key, &state.owner(), &changes, &mut random()).unwrap();
        b.library.choose(Choices::default());
        assert_eq!(b.library.sent(sent).unwrap().len(), 0);
        b.sync().unwrap();
        a.sync().unwrap();
        assert_eq!((a.themes(), b.themes()), (vec!["Night", "Dusk"], vec!["Night", "Dusk"]));
        assert_eq!((a.engine(), b.library.settings().theme.as_str()), ("Google", "Dusk"));
    }

    #[test]
    fn unreadable_tracking_changes_nothing() {
        let (server, mut a, mut b) = pair();
        a.save_theme("Night", 1);
        a.sync().unwrap();
        b.change(|settings| settings.search_engine = "Google".to_owned());
        b.sync().unwrap();
        a.library.store().execute_for_test(
            "UPDATE sync_items SET value = '{' WHERE kind = 'setting' AND id = 'ad_blocker'",
        );
        let state = a.library.sync_state().unwrap();
        let settings = a.library.settings().clone();
        let fetched = fetch(&server, &a.key, &state).unwrap();
        assert!(a.library.receive(fetched).is_err());
        assert!(a.library.sent(SentChanges::default()).is_err());
        a.library.choose(Choices {
            sites: false,
            ..Default::default()
        });
        a.library.accept_older_server();
        assert_eq!(*a.library.settings(), settings);
        assert_eq!(a.library.sync_state(), Some(state));
        // Settings can still be changed.
        a.change(|settings| settings.awake_pages = 5);
        a.change(|settings| settings.search_engine = "Kagi".to_owned());
        assert_eq!((a.engine(), a.themes()), ("Kagi", vec!["Night"]));
        assert!(a.library.store().sync_items().is_err());
    }

    #[test]
    fn stops_when_the_server_is_older() {
        let (server, mut a, mut b) = pair();
        let old = server.0.lock().unwrap().clone();
        a.save_theme("Night", 1);
        a.sync().unwrap();
        b.sync().unwrap();
        *server.0.lock().unwrap() = old;
        a.change(|settings| settings.search_engine = "Google".to_owned());
        assert_eq!(a.sync(), Err(Stop::OlderServer));
        assert_eq!(server.0.lock().unwrap().records.len(), items(&Settings::default()).len());
        // Sending what this Mac has puts everything back.
        a.library.accept_older_server();
        a.sync().unwrap();
        let mut c = TestMac::joined(&server, "c");
        c.sync().unwrap();
        assert_eq!((c.engine(), c.themes()), ("Google", vec!["Night"]));
    }

    #[test]
    fn moves_to_new_keys() {
        let (server, mut a, mut b) = pair();
        a.save_theme("Night", 1);
        a.sync().unwrap();
        b.change(|settings| settings.search_engine = "Google".to_owned());
        let old = server.0.lock().unwrap().records.clone();
        let state = a.library.sync_state().unwrap();
        let new = replace_keys(&server, &a.key, &state, "plum orbit canyon velvet", None, &mut random())
            .unwrap();
        assert_eq!(new.owner.generation, 2);
        a.library.rekeyed(new.owner.generation);
        let bytes = *new.key.bytes();
        a.key = new.key;
        a.sync().unwrap();
        for (name, record) in &server.0.lock().unwrap().records {
            assert!(!old.contains_key(name) && a.key.open(&new.owner, name, &record.sealed).is_ok());
        }

        // The other Mac stops until it is unlocked, and then sends what it had.
        assert_eq!(b.sync(), Err(Stop::NewKeys));
        b.key = SyncKey::from_bytes(bytes);
        b.library.rekeyed(2);
        b.sync().unwrap();
        a.sync().unwrap();
        assert_eq!((a.engine(), b.engine()), ("Google", "Google"));
        assert_eq!(b.themes(), ["Night"]);
    }

    #[test]
    fn skips_a_damaged_record() {
        let (server, mut a, mut b) = pair();
        a.change(|settings| settings.search_engine = "Google".to_owned());
        a.sync().unwrap();
        let name = a.key.name_of(&Item::new("setting", "search_engine"));
        let damaged = {
            let mut data = server.0.lock().unwrap();
            let record = data.records.get_mut(&name).unwrap();
            record.sealed = "AAAA".repeat(20);
            record.clone()
        };
        a.save_theme("Night", 1);
        a.sync().unwrap();
        b.sync().unwrap();
        assert_eq!(b.themes(), ["Night"]);
        assert_eq!(b.engine(), "DuckDuckGo");
        assert_eq!(b.library.sync_state().unwrap().damaged, 1);
        b.change(|settings| settings.search_engine = "Kagi".to_owned());
        b.sync().unwrap();
        assert_eq!(server.0.lock().unwrap().records[&name], damaged);
        assert_eq!(b.engine(), "Kagi");
    }

    #[test]
    fn keeps_items_of_newer_versions() {
        let (server, mut a, mut b) = pair();
        let item = Item::new("future", "x");
        let edit = Edit {
            time: START,
            device: "z".to_owned(),
            value: Some(json!([1, 2])),
        };
        let state = a.library.sync_state().unwrap();
        let change = Change {
            item: item.clone(),
            edit: edit.clone(),
            based_on: 0,
        };
        send(&server, &a.key, &state.owner(), &[change], &mut random()).unwrap();
        for mac in [&mut a, &mut b] {
            mac.sync().unwrap();
            mac.change(|settings| settings.ad_blocker = !settings.ad_blocker);
            mac.sync().unwrap();
        }
        let new = replace_keys(&server, &a.key, &state, "plum orbit canyon velvet", None, &mut random())
            .unwrap();
        let name = new.key.name_of(&item);
        let sealed = server.0.lock().unwrap().records[&name].sealed.clone();
        assert_eq!(new.key.open(&new.owner, &name, &sealed), Ok((item, edit)));
    }

    #[test]
    fn does_nothing_without_an_account() {
        let server = MemoryServer::default();
        let mut mac = TestMac::new(&server, "a");
        mac.save_theme("Night", 1);
        assert!(mac.library.store().sync_items().unwrap().is_empty());
        assert_eq!(mac.library.sync_state(), None);
    }

    #[test]
    fn is_all_there_after_reopening() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("library");
        let server = MemoryServer::default();
        let mut a = TestMac::new(&server, "a");
        a.library = Library::open(&path).unwrap();
        a.join(Choices::default());
        a.sync().unwrap();
        a.change(|settings| settings.search_engine = "Google".to_owned());
        let state = a.library.sync_state();
        a.library = Library::in_memory().unwrap();
        a.library = Library::open(&path).unwrap();
        assert_eq!(a.library.sync_state(), state);
        a.sync().unwrap();
        assert_eq!(TestMac::joined(&server, "b").engine(), "Google");
    }

    #[derive(Clone, Debug)]
    enum Step {
        Engine(u8),
        Site(u8),
        RemoveSite(u8),
        Save(u8),
        Rename(u8, u8),
        Recolor(u8, u8),
        Delete(u8),
        Pick(u8),
        Clock(i8),
        Sync,
    }

    impl Arbitrary for Step {
        fn arbitrary(g: &mut Gen) -> Self {
            let (a, b) = (u8::arbitrary(g), u8::arbitrary(g) % 4);
            match a % 13 {
                0 => Step::Engine(b),
                1 => Step::Site(b),
                2 => Step::RemoveSite(b),
                3 | 4 => Step::Save(b),
                5 => Step::Rename(b, a % 4),
                6 => Step::Recolor(b, a),
                7 => Step::Delete(b),
                8 => Step::Pick(b),
                9 => Step::Clock(i8::arbitrary(g)),
                _ => Step::Sync,
            }
        }
    }

    const NAMES: [&str; 4] = ["Night", "Dusk", "Dawn", "Blake"];

    quickcheck! {
        fn macs_end_up_the_same(joined: [bool; 3], steps: Vec<(u8, Step)>) -> bool {
            let server = MemoryServer::default();
            let mut macs = ["a", "b", "c"].map(|device| TestMac::new(&server, device));
            for (mac, is_joined) in macs.iter_mut().zip(joined) {
                if is_joined {
                    mac.join(Choices::default());
                }
            }
            let mut deleted = std::collections::BTreeSet::new();
            let mut made = std::collections::BTreeSet::new();
            for (mac, step) in steps.into_iter().take(40) {
                let mac = &mut macs[usize::from(mac % 3)];
                let count = mac.library.settings().saved_themes.len().max(1);
                let theme = |index: u8, settings: &Settings| {
                    let theme = settings.saved_themes.get(usize::from(index) % count);
                    theme.map(|theme| (theme.id.clone(), theme.name.clone()))
                };
                match step {
                    Step::Engine(name) => mac.change(|settings| {
                        settings.search_engine = NAMES[usize::from(name)].to_owned();
                    }),
                    Step::Site(site) => mac.change(|settings| {
                        settings.set_blocks_ads_on(&format!("{site}.org"), false);
                    }),
                    Step::RemoveSite(site) => mac.change(|settings| {
                        settings.set_blocks_ads_on(&format!("{site}.org"), true);
                    }),
                    Step::Save(name) => {
                        // Every theme has colors of its own, so none counts as the same.
                        let red = made.len() as u8;
                        mac.save_theme(NAMES[usize::from(name)], red);
                        let themes = &mac.library.settings().saved_themes;
                        made.insert(themes.last().unwrap().id.clone());
                    },
                    Step::Rename(index, name) => {
                        if let Some((_, old)) = theme(index, mac.library.settings()) {
                            mac.change(|settings| {
                                settings.rename_theme(&old, NAMES[usize::from(name)]);
                            });
                        }
                    },
                    Step::Recolor(index, red) => mac.change(|settings| {
                        let index = usize::from(index) % count;
                        if let Some(theme) = settings.saved_themes.get_mut(index) {
                            theme.colors.accent = Rgb(0, 0, red).hex();
                        }
                    }),
                    Step::Delete(index) => {
                        if let Some((id, name)) = theme(index, mac.library.settings()) {
                            deleted.insert(id);
                            mac.change(|settings| settings.delete_theme(&name));
                        }
                    },
                    Step::Pick(index) => {
                        if let Some((_, name)) = theme(index, mac.library.settings()) {
                            mac.change(|settings| settings.theme = name);
                        }
                    },
                    Step::Clock(days) => mac.off = i64::from(days) * DAY / 8,
                    Step::Sync => match mac.library.sync_state() {
                        Some(_) => mac.sync().unwrap(),
                        None => mac.join(Choices::default()),
                    },
                }
            }
            for _ in 0..3 {
                for mac in &mut macs {
                    if mac.library.sync_state().is_none() {
                        mac.join(Choices::default());
                    }
                    mac.sync().unwrap();
                }
            }
            let [a, b, c] = macs.each_ref().map(|mac| items(mac.library.settings()));
            let ids: std::collections::BTreeSet<_> = macs[0]
                .library
                .settings()
                .saved_themes
                .iter()
                .map(|theme| theme.id.clone())
                .collect();
            a == b && b == c && made.difference(&deleted).all(|id| ids.contains(id))
        }
    }
}
