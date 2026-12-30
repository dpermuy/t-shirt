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

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::items::{Category, Choices, LOGIN, apply, category, items};
use super::keys::{Owner, SyncKey};
use super::logins::{self, Unlocked};
use super::server::{MOST_RECORDS, NewKeys, Outgoing, Server, ServerError};
use super::tees::{self, Names};
use super::{Edit, Item, Random};
use crate::library::Deletion;
use crate::settings::Settings;
use crate::store::{Along, TreeChange};
use crate::vault::Vault;
use crate::{Library, LibraryError, LinkTree};

/// How far the clock of a Mac may be ahead of the server's before its edits get the server's.
const MOST_AHEAD: i64 = 24 * 60 * 60 * 1000;

/// Goes up when this version syncs a kind of item, or a setting, that earlier ones did not. Those
/// skipped it, so everything has to be fetched again then.
const KINDS: u32 = 1;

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
    /// The [`KINDS`] of the version that fetched last.
    pub kinds: u32,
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
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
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
    // After starting over, an account has the same user and counts from the beginning. That looks
    // like an older copy, or like damaged records, but the server knows this Mac's key no more.
    let check_key = || server.put(&key.write_key(), state.generation, &[]);
    if account.revision < state.highest {
        check_key()?;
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
    if fetched.damaged > 0 {
        check_key()?;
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

pub(crate) type Items = BTreeMap<Item, Tracked>;

/// Track every item of a category as if it had never been changed, so that whatever the account
/// has wins over it.
fn track_category(
    tracked: &mut Items,
    settings: &Settings,
    others: BTreeMap<Item, Value>,
    device: &str,
    wanted: Category,
) {
    let mut ours = items(settings);
    ours.extend(others);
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
    pub(crate) fn is_from_joining(&self) -> bool {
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
    let is_theirs = ours.is_from_joining() || is_later;
    ours.based_on = revision;
    if is_theirs {
        ours.edit = edit;
        ours.is_changed = false;
    } else if edit.value != ours.edit.value {
        // Every edit is later than the one it replaces, so a Mac never replaces an edit with an
        // older one. The server did, and gets the later one again.
        ours.is_changed = true;
    }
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

/// Track the difference between items before and after a change that was made on this Mac. Returns
/// whether there is one in what is synced.
fn track_changes(
    tracked: &mut Items,
    before: &BTreeMap<Item, Value>,
    after: &BTreeMap<Item, Value>,
    state: &SyncState,
    now: i64,
) -> bool {
    let changed: Vec<_> = before
        .keys()
        .chain(after.keys())
        .filter(|item| before.get(item) != after.get(item))
        .filter(|item| category(item).is_some_and(|category| state.choices.has(category)))
        .cloned()
        .collect();
    let is_changed = !changed.is_empty();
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
    is_changed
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

/// Correct the times of the edits that the server has yet to hear of.
fn correct_times(tracked: &mut Items, server_time: i64) {
    for ours in tracked.values_mut().filter(|ours| ours.is_changed) {
        ours.edit.time = correct_time(ours.edit.time, server_time);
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

    /// The items of a category that are no settings, as they are on this Mac.
    fn others(&mut self, wanted: Category, vault: Option<&Vault>) -> BTreeMap<Item, Value> {
        match wanted {
            Category::Passwords => vault.map(logins::items).unwrap_or_default(),
            Category::Tees | Category::Bookmarks => self.rows(&Items::new(), wanted),
            _ => BTreeMap::new(),
        }
    }

    fn rows(&mut self, tracked: &Items, wanted: Category) -> BTreeMap<Item, Value> {
        let now = self.now();
        let mut names = std::mem::take(&mut self.names);
        let mut new_id = || self.new_name(now);
        let rows = tees::items(self.tree(), &mut names, tracked, wanted, &mut new_id);
        self.names = names;
        rows
    }

    /// A random name for a row. It is not used if it cannot be made, as nothing is saved then.
    fn new_name(&self, now: i64) -> String {
        self.store().id_at(now).unwrap_or_default()
    }

    /// Track what is different in the sidebar since the last time. Returns whether anything is.
    fn track_rows(&mut self, tracked: &mut Items, state: &SyncState) -> bool {
        let mut is_changed = false;
        for wanted in [Category::Tees, Category::Bookmarks] {
            if !state.choices.has(wanted) {
                continue;
            }
            let after = self.rows(tracked, wanted);
            let before: BTreeMap<_, _> = tracked
                .iter()
                .filter(|(item, _)| category(item) == Some(wanted))
                .filter_map(|(item, tracked)| Some((item.clone(), tracked.edit.value.clone()?)))
                .collect();
            is_changed |= track_changes(tracked, &before, &after, state, self.now());
        }
        is_changed
    }

    /// Remember when the sidebar was changed, also while there is no connection. Returns whether
    /// there is something to send.
    pub fn track_tees(&mut self) -> bool {
        let Some(state) = self.sync_state() else {
            return false;
        };
        let tracked = self.tracked();
        let Some(mut tracked) = self.noted(tracked) else {
            return false;
        };
        let is_changed = self.track_rows(&mut tracked, &state);
        if is_changed {
            let saved = self.save_sync(&state, tracked, None, None, None);
            self.noted(saved);
        }
        is_changed
    }

    /// What is tracked, with the logins if they are synced and unlocked, and with what changed in
    /// the sidebar.
    fn tracked_with(
        &mut self,
        state: &SyncState,
        unlocked: Option<&mut Unlocked>,
    ) -> Result<Items, LibraryError> {
        let mut tracked = self.tracked()?;
        if let Some(unlocked) = unlocked.filter(|_| state.choices.passwords) {
            let synced = std::mem::take(&mut unlocked.vault.synced);
            // It can be left over from a sync that this Mac took part in before.
            if unlocked.vault.synced_as == state.device {
                tracked.extend(synced);
            }
        }
        self.track_rows(&mut tracked, state);
        Ok(tracked)
    }

    /// Save what is tracked, each part where it belongs, and maybe settings and the tree.
    fn save_sync(
        &mut self,
        state: &SyncState,
        mut tracked: Items,
        settings: Option<&Settings>,
        unlocked: Option<&mut Unlocked>,
        tree: Option<(&Names, TreeChange)>,
    ) -> Result<(), LibraryError> {
        let logins = tracked.extract_if(.., |item, _| item.kind == LOGIN).collect();
        let vault = match unlocked {
            Some(unlocked) => {
                unlocked.vault.synced = logins;
                unlocked.vault.synced_as = state.device.clone();
                unlocked.vault.drop_old(self.now());
                Some((unlocked.seal)(&unlocked.vault).map_err(LibraryError::Other)?)
            },
            None => None,
        };
        let (names, tree) = match tree {
            Some((names, tree)) => (names, Some(tree)),
            None => (&self.names, None),
        };
        let along = Along {
            settings,
            vault: vault.as_deref(),
            names: Some(names),
            tree,
        };
        self.store().save_sync(state, &tracked, &along)
    }

    /// Fetch everything again if an earlier version skipped what this one knows, and track what it
    /// did not.
    pub(crate) fn learn_kinds(&mut self) {
        let Some(mut state) = self.sync_state().filter(|state| state.kinds < KINDS) else {
            return;
        };
        let tracked = self.tracked();
        let Some(mut tracked) = self.noted(tracked) else {
            return;
        };
        for wanted in Category::ALL.into_iter().filter(|wanted| state.choices.has(*wanted)) {
            let mut all = Items::new();
            // Nothing that is unlocked or in the sidebar was synced by a version that skipped it.
            let others = BTreeMap::new();
            track_category(&mut all, self.settings(), others, &state.device, wanted);
            for (item, new) in all {
                tracked.entry(item).or_insert(new);
            }
        }
        (state.kinds, state.fetched, state.damaged) = (KINDS, 0, 0);
        let saved = self.save_sync(&state, tracked, None, None, None);
        self.noted(saved);
    }

    /// Change the saved passwords, and track what is different.
    pub fn change_vault(
        &mut self,
        mut unlocked: Unlocked,
        change: impl FnOnce(&mut Vault),
    ) -> Result<(), LibraryError> {
        let before = logins::items(&unlocked.vault);
        change(&mut unlocked.vault);
        let after = logins::items(&unlocked.vault);
        match self.sync_state().filter(|state| state.choices.passwords) {
            Some(state) => {
                let mut tracked = self.tracked_with(&state, Some(&mut unlocked))?;
                track_changes(&mut tracked, &before, &after, &state, self.now());
                self.save_sync(&state, tracked, None, Some(&mut unlocked), None)
            },
            None => {
                unlocked.vault.synced.clear();
                unlocked.vault.drop_old(self.now());
                let sealed = (unlocked.seal)(&unlocked.vault).map_err(LibraryError::Other)?;
                self.store().save_vault(&sealed)
            },
        }
    }

    /// Change something about the state, such as the session.
    pub fn change_sync_state(&mut self, change: impl FnOnce(&mut SyncState)) {
        if let Some(mut state) = self.sync_state() {
            change(&mut state);
            let saved = self.store().set_value("sync", &state);
            self.noted(saved);
        }
    }

    /// Take part in a sync. Nothing changes until the first fetch. To sync passwords, they have to
    /// be unlocked.
    pub fn join(&mut self, mut state: SyncState, mut unlocked: Option<Unlocked>) {
        state.choices.passwords &= unlocked.is_some();
        state.kinds = KINDS;
        let settings = self.settings().clone();
        let mut tracked = Items::new();
        for category in Category::ALL {
            if state.choices.has(category) {
                let vault = unlocked.as_ref().map(|unlocked| &unlocked.vault);
                let others = self.others(category, vault);
                track_category(&mut tracked, &settings, others, &state.device, category);
            }
        }
        let saved = self.store().set_value(BEFORE, &settings);
        self.noted(saved);
        let saved = self.save_sync(&state, tracked, None, unlocked.as_mut(), None);
        self.noted(saved);
    }

    /// Sync only what is chosen. What the account and this Mac have stays. To begin with passwords,
    /// they have to be unlocked.
    pub fn choose(&mut self, mut choices: Choices, mut unlocked: Option<Unlocked>) {
        let Some(mut state) = self.sync_state() else {
            return;
        };
        choices.passwords &= unlocked.is_some() || state.choices.passwords;
        let settings = self.settings().clone();
        let tracked = self.tracked_with(&state, unlocked.as_mut());
        let Some(mut tracked) = self.noted(tracked) else {
            return;
        };
        for wanted in Category::ALL {
            match (state.choices.has(wanted), choices.has(wanted)) {
                (true, false) => tracked.retain(|item, _| category(item) != Some(wanted)),
                (false, true) => {
                    let vault = unlocked.as_ref().map(|unlocked| &unlocked.vault);
                    let others = self.others(wanted, vault);
                    track_category(&mut tracked, &settings, others, &state.device, wanted);
                    state.fetched = 0;
                    state.damaged = 0;
                },
                _ => {},
            }
        }
        state.choices = choices;
        let saved = self.save_sync(&state, tracked, None, unlocked.as_mut(), None);
        self.noted(saved);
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
    pub fn accept_older_server(&mut self, mut unlocked: Option<Unlocked>) {
        let Some(mut state) = self.sync_state() else {
            return;
        };
        (state.fetched, state.highest, state.damaged) = (0, 0, 0);
        let tracked = self.tracked_with(&state, unlocked.as_mut());
        let Some(mut tracked) = self.noted(tracked) else {
            return;
        };
        for ours in tracked.values_mut() {
            (ours.based_on, ours.is_changed) = (0, true);
        }
        let saved = self.save_sync(&state, tracked, None, unlocked.as_mut(), None);
        self.noted(saved);
    }

    /// Take in what was fetched. Returns what to send. If passwords are synced, they have to be
    /// unlocked, or nothing happens.
    pub fn receive(
        &mut self,
        fetched: Fetched,
        mut unlocked: Option<Unlocked>,
    ) -> Result<Vec<Change>, LibraryError> {
        // If more was chosen meanwhile, everything has to be fetched again. Until then nothing is
        // sent, as the account may have the same themes.
        let Some(mut state) = self.sync_state().filter(|state| {
            state.fetched == fetched.after && (unlocked.is_some() || !state.choices.passwords)
        }) else {
            return Ok(Vec::new());
        };
        if !self.is_tree_saved() {
            return Ok(Vec::new());
        }
        let mut tracked = self.tracked_with(&state, unlocked.as_mut())?;
        correct_times(&mut tracked, fetched.server_time);
        let edits: Vec<_> = fetched
            .edits
            .into_iter()
            .filter(|(item, ..)| {
                category(item).is_some_and(|category| state.choices.has(category))
            })
            .collect();
        drop_doubles(&mut tracked, &edits);
        self.match_rows(&mut tracked, &edits);
        self.merge_all(&mut tracked, edits, fetched.server_time, &state);
        state.fetched = fetched.revision;
        state.highest = state.highest.max(fetched.revision);
        state.damaged += fetched.damaged;
        let changes = changes(&tracked);
        let saved = self.apply(&state, tracked, unlocked.as_mut());
        // What could not be saved is fetched again next time.
        Ok(self.noted(saved).map(|()| changes).unwrap_or_default())
    }

    /// Note what became of the changes that were sent. Returns what is still to send.
    pub fn sent(
        &mut self,
        sent: SentChanges,
        mut unlocked: Option<Unlocked>,
    ) -> Result<Vec<Change>, LibraryError> {
        let Some(mut state) = self
            .sync_state()
            .filter(|state| unlocked.is_some() || !state.choices.passwords)
        else {
            return Ok(Vec::new());
        };
        if !self.is_tree_saved() {
            return Ok(Vec::new());
        }
        let mut tracked = self.tracked_with(&state, unlocked.as_mut())?;
        for (item, time, revision) in sent.stored {
            state.highest = state.highest.max(revision);
            if let Some(ours) = tracked.get_mut(&item) {
                ours.based_on = revision;
                // It may have been changed again meanwhile.
                ours.is_changed &= ours.edit.time != time;
            }
        }
        // The rest was changed meanwhile, and is sent next.
        correct_times(&mut tracked, sent.server_time);
        let mut edits = Vec::new();
        for (item, edit, revision) in sent.refused {
            match edit {
                Some(edit) if tracked.contains_key(&item) => edits.push((item, edit, revision)),
                Some(_) => {},
                None => {
                    if let Some(ours) = tracked.get_mut(&item) {
                        ours.based_on = 0;
                    }
                },
            }
        }
        self.merge_all(&mut tracked, edits, sent.server_time, &state);
        let mut changes = changes(&tracked);
        changes.retain(|change| {
            // What was chosen meanwhile waits until it was fetched.
            let is_from_joining = tracked.get(&change.item).is_some_and(Tracked::is_from_joining);
            !is_from_joining && !sent.damaged.contains(&change.item)
        });
        let saved = self.apply(&state, tracked, unlocked.as_mut());
        // What could not be saved is fetched again next time.
        Ok(self.noted(saved).map(|()| changes).unwrap_or_default())
    }

    /// Try again to save the tree, if that failed. What is not saved must not be sent.
    fn is_tree_saved(&mut self) -> bool {
        if self.unsaved {
            self.save(&[], &[], &[], None, None);
        }
        !self.unsaved
    }

    /// Give rows that this Mac had before joining the names of the same ones in the account.
    fn match_rows(&mut self, tracked: &mut Items, edits: &[(Item, Edit, i64)]) {
        for wanted in [Category::Tees, Category::Bookmarks] {
            let is_wanted = |item: &Item| category(item) == Some(wanted);
            if !tracked.iter().any(|(item, ours)| is_wanted(item) && ours.is_from_joining()) {
                continue;
            }
            let theirs: Items = edits
                .iter()
                .filter(|(item, ..)| is_wanted(item))
                .map(|(item, edit, revision)| {
                    let theirs = Tracked {
                        edit: edit.clone(),
                        based_on: *revision,
                        is_changed: false,
                    };
                    (item.clone(), theirs)
                })
                .collect();
            tees::match_rows(tracked, &mut self.names, &theirs, wanted);
        }
    }

    /// Take in edits from the server. Text of a note that another edit replaces or deletes gets a
    /// note of its own.
    fn merge_all(
        &mut self,
        tracked: &mut Items,
        edits: Vec<(Item, Edit, i64)>,
        server_time: i64,
        state: &SyncState,
    ) {
        let mut lost = Vec::new();
        for (item, mut edit, revision) in edits {
            edit.time = correct_time(edit.time, server_time);
            if tracked.get(&item).is_some_and(|ours| ours.based_on != revision) {
                lost.extend(tees::lost_text(tracked, &item, &edit));
            }
            merge(tracked, item, edit, revision);
        }
        let now = self.now();
        lost.dedup();
        for text in lost {
            tees::keep_text(tracked, text, self.new_name(now), &state.device, now);
        }
    }

    /// Save what is tracked, and set the settings, the saved logins and the sidebar to it.
    fn apply(
        &mut self,
        state: &SyncState,
        tracked: Items,
        mut unlocked: Option<&mut Unlocked>,
    ) -> Result<(), LibraryError> {
        if let Some(unlocked) = unlocked.as_deref_mut().filter(|_| state.choices.passwords) {
            let all = tracked
                .iter()
                .map(|(item, tracked)| (item, tracked.edit.value.as_ref()));
            logins::apply(&mut unlocked.vault, all, self.now());
        }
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
        let (mut names, mut next_id) = (self.names.clone(), self.next_id);
        let is_chosen = |wanted| state.choices.has(wanted);
        let tree = match is_chosen(Category::Tees) || is_chosen(Category::Bookmarks) {
            true => tees::tree(self.tree(), &mut names, &tracked, is_chosen, &mut next_id),
            false => self.tree().clone(),
        };
        self.save_tree(state, tracked, &settings, unlocked, (names, next_id, tree))?;
        if settings != *self.settings() {
            self.replace_settings(settings);
        }
        Ok(())
    }

    /// Save what is tracked together with the sidebar that it describes.
    fn save_tree(
        &mut self,
        state: &SyncState,
        tracked: Items,
        settings: &Settings,
        unlocked: Option<&mut Unlocked>,
        (names, next_id, tree): (Names, i64, LinkTree),
    ) -> Result<(), LibraryError> {
        let (before, after) = (self.tree.with_places(), tree.with_places());
        let known: HashMap<_, _> = before
            .iter()
            .map(|(node, place)| (node.id, (*node, place.index)))
            .collect();
        let nodes = after
            .iter()
            .map(|(node, place)| (*node, place.index))
            .filter(|new| known.get(&new.0.id) != Some(new))
            .collect::<Vec<_>>();
        // What another Mac deleted can be brought back here too.
        let deleted: Vec<_> = before
            .iter()
            .filter(|(node, _)| tree.get(node.id).is_none())
            .map(|(node, place)| ((*node).clone(), *place))
            .collect();
        let removed: Vec<_> = deleted.iter().map(|(node, _)| node.id).collect();
        let deletion = Deletion {
            nodes: deleted,
            ..Default::default()
        };
        let is_changed = !nodes.is_empty() || !removed.is_empty();
        let change = TreeChange {
            nodes,
            removed: &removed,
            next_id,
            deletion: (!removed.is_empty()).then_some(&deletion),
        };
        self.save_sync(state, tracked, Some(settings), unlocked, Some((&names, change)))?;
        (self.names, self.next_id) = (names, next_id);
        if is_changed {
            self.tree = tree;
            self.revision += 1;
        }
        Ok(())
    }

    /// Track the difference between the settings and new ones, if this library syncs. Returns
    /// what to save along with the new ones.
    pub(crate) fn track(&mut self, settings: &Settings) -> Option<(SyncState, Items)> {
        let state = self.sync_state()?;
        let (before, after) = (items(self.settings()), items(settings));
        let mut tracked = match self.tracked() {
            Ok(tracked) => tracked,
            Err(error) => {
                log::error!("Could not track a change: {error}");
                return None;
            },
        };
        if !track_changes(&mut tracked, &before, &after, &state, self.now()) {
            return None;
        }
        Some((state, tracked))
    }
}

#[cfg(test)]
mod tests {
    use quickcheck::{Arbitrary, Gen, quickcheck};
    use serde_json::json;

    use super::*;
    use crate::{Node, NodeId, NodeKind, Place, Settings};
    use crate::logins::SavedLogin;
    use crate::sync::keys::PasswordWrap;
    use crate::sync::server::Sealed;
    use crate::sync::server::memory::{MemoryServer, USER};
    use crate::theme::{Colors, Rgb};
    use crate::vault::{self, StoredLogin};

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

    fn login(host: &str, password: &str) -> StoredLogin {
        StoredLogin {
            host: host.to_owned(),
            username: "ana".to_owned(),
            password: password.to_owned(),
        }
    }

    /// Everything switched on.
    fn everything() -> Choices {
        Choices {
            passwords: true,
            tees: true,
            bookmarks: true,
            ..Default::default()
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
            let state = SyncState {
                user: USER.to_owned(),
                email: "ana@example.com".to_owned(),
                device: self.device.clone(),
                generation: 1,
                choices,
                ..Default::default()
            };
            let unlocked = self.unlocked();
            self.library.join(state, unlocked);
        }

        /// The passwords, sealed with a key that all pretend Macs have.
        fn unlocked(&self) -> Option<Unlocked<'static>> {
            let (sealed, _) = self.library.store().sealed_vault().unwrap();
            Some(Unlocked {
                vault: sealed.map_or_else(Vault::default, |sealed| {
                    vault::open(&[9; 32], &sealed).unwrap()
                }),
                seal: &|vault| {
                    let mut nonce = [0; 12];
                    random()(&mut nonce);
                    Ok(vault::seal(&[9; 32], &nonce, vault))
                },
            })
        }

        fn vault(&self) -> Vault {
            self.unlocked().unwrap().vault
        }

        fn receive(&mut self, fetched: Fetched) -> Result<Vec<Change>, LibraryError> {
            let unlocked = self.unlocked();
            self.library.receive(fetched, unlocked)
        }

        fn sent(&mut self, sent: SentChanges) -> Result<Vec<Change>, LibraryError> {
            let unlocked = self.unlocked();
            self.library.sent(sent, unlocked)
        }

        fn choose(&mut self, choices: Choices) {
            let unlocked = self.unlocked();
            self.library.choose(choices, unlocked);
        }

        fn accept_older_server(&mut self) {
            let unlocked = self.unlocked();
            self.library.accept_older_server(unlocked);
        }

        fn change_vault(&mut self, change: impl FnOnce(&mut Vault)) {
            self.tick();
            let unlocked = self.unlocked().unwrap();
            self.library.change_vault(unlocked, change).unwrap();
        }

        fn keep(&mut self, host: &str, password: &str) {
            self.change_vault(|vault| vault.put(login(host, password)));
        }

        fn passwords(&self) -> Vec<(String, String)> {
            let vault = self.vault();
            let mut all: Vec<_> = vault
                .logins
                .into_iter()
                .map(|login| (login.host, login.password))
                .collect();
            all.sort();
            all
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
            let mut changes = self.receive(fetched).unwrap();
            for _ in 0..3 {
                if changes.is_empty() {
                    break;
                }
                let sent = send(&self.server, &self.key, &state.owner(), &changes, &mut random())?;
                changes = self.sent(sent).unwrap();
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
        let changes = a.receive(fetched).unwrap();
        assert_eq!(a.engine(), "Google");
        assert_eq!(changes.len(), 1);
        let sent = send(&a.server, &a.key, &state.owner(), &changes, &mut random()).unwrap();
        a.change(|settings| settings.search_engine = "Kagi".to_owned());
        let changes = a.sent(sent).unwrap();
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
        let changes = a.receive(fetch(&a.server, &a.key, &state).unwrap()).unwrap();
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

        b.choose(Choices::default());
        b.sync().unwrap();
        a.sync().unwrap();
        for mac in [&a, &b] {
            let mut sites = mac.library.settings().ad_blocker_off_sites.clone();
            sites.sort();
            assert_eq!(sites, ["a.org", "b.org"]);
        }

        // Switching off keeps what is there, on this Mac and on the other.
        b.choose(Choices {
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
        b.choose(Choices::default());
        let changes = b.receive(fetched).unwrap();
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
        let changes = b.receive(fetch(&b.server, &b.key, &state).unwrap()).unwrap();
        let sent = send(&b.server, &b.key, &state.owner(), &changes, &mut random()).unwrap();
        b.choose(Choices::default());
        assert_eq!(b.sent(sent).unwrap().len(), 0);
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
        assert!(a.receive(fetched).is_err());
        assert!(a.sent(SentChanges::default()).is_err());
        a.choose(Choices {
            sites: false,
            ..Default::default()
        });
        a.accept_older_server();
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
        let all = items(&Settings::default());
        let chosen = all.keys().filter(|item| Choices::default().has(category(item).unwrap()));
        assert_eq!(server.0.lock().unwrap().records.len(), chosen.count());
        // Sending what this Mac has puts everything back.
        a.accept_older_server();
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
    fn notices_that_somebody_started_over() {
        for changes in [0, 9] {
            let (server, mut a, mut b) = pair();
            a.save_theme("Night", 1);
            a.sync().unwrap();
            // The new account has a key of its own, and counts from the beginning.
            server.0.lock().unwrap().account = None;
            server.0.lock().unwrap().records.clear();
            b.library.leave();
            b.key = SyncKey::from_bytes([8; 32]);
            b.join(Choices::default());
            b.sync().unwrap();
            for page in 0..changes {
                b.change(|settings| settings.awake_pages = page);
                b.save_theme(&format!("Theme {page}"), page as u8);
                b.sync().unwrap();
            }
            assert_eq!(a.sync(), Err(Stop::NewKeys), "{changes}");
        }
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

    /// Two Macs that sync everything, also passwords.
    fn pair_with_passwords() -> (MemoryServer, TestMac, TestMac) {
        let server = MemoryServer::default();
        let macs = ["a", "b"].map(|device| {
            let mut mac = TestMac::new(&server, device);
            mac.join(everything());
            mac.sync().unwrap();
            mac
        });
        let [a, b] = macs;
        (server, a, b)
    }

    fn owned(logins: &[(&str, &str)]) -> Vec<(String, String)> {
        logins
            .iter()
            .map(|(host, password)| ((*host).to_owned(), (*password).to_owned()))
            .collect()
    }

    #[test]
    fn passwords_reach_other_macs() {
        let (_, mut a, mut b) = pair_with_passwords();
        a.keep("a.org", "one");
        b.keep("b.org", "two");
        a.change(|settings| settings.never_save_passwords.push("c.org".to_owned()));
        for _ in 0..2 {
            a.sync().unwrap();
            b.sync().unwrap();
        }
        assert_eq!(a.passwords(), owned(&[("a.org", "one"), ("b.org", "two")]));
        assert_eq!(b.passwords(), a.passwords());
        assert_eq!(b.library.settings().never_save_passwords, ["c.org"]);
        // Nothing was replaced, so nothing earlier is kept.
        assert!(a.vault().earlier.is_empty() && b.vault().earlier.is_empty());
    }

    /// Have the server pass off a record that it kept as a new one.
    fn send_again(server: &MemoryServer, name: &str, old: &Sealed) {
        let mut data = server.0.lock().unwrap();
        let account = &mut data.account.as_mut().unwrap().0;
        account.revision += 1;
        let revision = account.revision;
        data.records.insert(name.to_owned(), Sealed { revision, ..old.clone() });
    }

    #[test]
    fn an_old_password_does_not_come_back() {
        let (server, mut a, mut b) = pair_with_passwords();
        let name = a.key.name_of(&Item::new(LOGIN, &json!(["bank.example", "ana"]).to_string()));
        let mut kept = Vec::new();
        // The first and the last are the same, which must not open the way for the one between.
        for password in ["one", "two", "one"] {
            a.keep("bank.example", password);
            a.sync().unwrap();
            b.sync().unwrap();
            kept.push(server.0.lock().unwrap().records[&name].clone());
        }
        for old in &kept[..2] {
            send_again(&server, &name, old);
            b.sync().unwrap();
            assert_eq!(b.passwords(), owned(&[("bank.example", "one")]));
        }
        // The newer one is on the server again, for Macs that only have the old one.
        a.sync().unwrap();
        assert_eq!(a.passwords(), owned(&[("bank.example", "one")]));
        let mut c = TestMac::new(&server, "c");
        c.join(everything());
        c.sync().unwrap();
        assert_eq!(c.passwords(), a.passwords());
        // Real changes still arrive.
        a.keep("bank.example", "three");
        a.sync().unwrap();
        b.sync().unwrap();
        assert_eq!(b.passwords(), owned(&[("bank.example", "three")]));
    }

    #[test]
    fn a_deleted_password_does_not_come_back() {
        let (server, mut a, mut b) = pair_with_passwords();
        let name = a.key.name_of(&Item::new(LOGIN, &json!(["bank.example", "ana"]).to_string()));
        a.keep("bank.example", "one");
        a.sync().unwrap();
        b.sync().unwrap();
        let old = server.0.lock().unwrap().records[&name].clone();
        a.change_vault(|vault| vault.forget("bank.example", "ana"));
        a.sync().unwrap();
        b.sync().unwrap();
        send_again(&server, &name, &old);
        for mac in [&mut b, &mut a] {
            mac.sync().unwrap();
            assert!(mac.passwords().is_empty());
        }
    }

    #[test]
    fn passwords_are_never_written_down_unsealed() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("library");
        let server = MemoryServer::default();
        let mut a = TestMac::new(&server, "a");
        a.library = Library::open(&path).unwrap();
        let listed = [SavedLogin {
            host: "listed-site.org".to_owned(),
            username: "listed-name".to_owned(),
        }];
        a.library.store().set_value("logins", &listed).unwrap();
        a.change_vault(|vault| vault.add_listed(listed.to_vec()));
        a.join(everything());
        a.keep("secret-site.org", "first-secret");
        a.sync().unwrap();
        a.keep("secret-site.org", "second-secret");
        a.sync().unwrap();
        let mut b = TestMac::new(&server, "b");
        b.join(everything());
        b.sync().unwrap();
        assert_eq!(b.passwords(), owned(&[("secret-site.org", "second-secret")]));
        assert_eq!(a.vault().missing, listed);
        drop(a);
        for file in std::fs::read_dir(directory.path()).unwrap() {
            let bytes = std::fs::read(file.unwrap().path()).unwrap();
            for secret in ["first-secret", "second-secret", "secret-site", "listed-"] {
                let has_it = bytes.windows(secret.len()).any(|part| part == secret.as_bytes());
                assert!(!has_it, "{secret}");
            }
        }
        for record in server.0.lock().unwrap().records.values() {
            assert!(!record.sealed.contains("secret"));
        }
    }

    #[test]
    fn replaced_and_deleted_passwords_are_kept_for_a_while() {
        let (_, mut a, mut b) = pair_with_passwords();
        a.keep("a.org", "one");
        a.keep("b.org", "two");
        a.sync().unwrap();
        b.sync().unwrap();
        a.keep("a.org", "new");
        a.change_vault(|vault| vault.forget("b.org", "ana"));
        a.sync().unwrap();
        b.sync().unwrap();
        assert_eq!(b.passwords(), owned(&[("a.org", "new")]));
        let earlier: Vec<_> = b.vault().earlier.into_iter().map(|earlier| earlier.login).collect();
        assert_eq!(earlier, [login("a.org", "one"), login("b.org", "two")]);
        // Whoever changed it knew what they did.
        assert!(a.vault().earlier.is_empty());
        // Taking one back is a change like any other, and it is no longer an earlier one.
        b.keep("b.org", "two");
        b.sync().unwrap();
        a.sync().unwrap();
        assert_eq!(a.passwords(), owned(&[("a.org", "new"), ("b.org", "two")]));
        b.server.0.lock().unwrap().now += 31 * DAY;
        b.keep("c.org", "three");
        assert!(b.vault().earlier.is_empty());
    }

    #[test]
    fn the_account_wins_when_a_mac_joins_with_passwords() {
        let (server, mut a, _) = pair_with_passwords();
        a.keep("a.org", "account");
        a.sync().unwrap();
        let mut c = TestMac::new(&server, "c");
        c.keep("a.org", "mine");
        c.keep("c.org", "only here");
        c.join(everything());
        c.sync().unwrap();
        a.sync().unwrap();
        assert_eq!(c.passwords(), owned(&[("a.org", "account"), ("c.org", "only here")]));
        assert_eq!(a.passwords(), c.passwords());
        assert_eq!(c.vault().earlier[0].login, login("a.org", "mine"));
    }

    #[test]
    fn passwords_stay_here_until_they_are_chosen() {
        let (server, mut a, mut b) = pair();
        a.keep("a.org", "one");
        a.sync().unwrap();
        let count = server.0.lock().unwrap().records.len();
        a.choose(everything());
        a.sync().unwrap();
        assert!(server.0.lock().unwrap().records.len() > count);
        b.sync().unwrap();
        assert!(b.passwords().is_empty());
        b.choose(everything());
        b.sync().unwrap();
        assert_eq!(b.passwords(), owned(&[("a.org", "one")]));
        // Switched off, a deletion stays on this Mac, and switching it on brings the login back.
        b.choose(Choices::default());
        b.change_vault(|vault| vault.forget("a.org", "ana"));
        b.sync().unwrap();
        a.sync().unwrap();
        assert_eq!(a.passwords(), owned(&[("a.org", "one")]));
        b.choose(everything());
        b.sync().unwrap();
        assert_eq!(b.passwords(), a.passwords());
    }

    #[test]
    fn locked_passwords_stop_the_sync_without_losing_anything() {
        let (server, mut a, mut b) = pair_with_passwords();
        a.keep("a.org", "one");
        a.sync().unwrap();
        let state = b.library.sync_state().unwrap();
        let fetched = fetch(&server, &b.key, &state).unwrap();
        assert!(b.library.receive(fetched, None).unwrap().is_empty());
        assert_eq!(b.library.sync_state(), Some(state));
        b.sync().unwrap();
        assert_eq!(b.passwords(), owned(&[("a.org", "one")]));
    }

    #[test]
    fn leaving_and_joining_again_forgets_what_was_tracked() {
        let (_, mut a, mut b) = pair_with_passwords();
        a.keep("a.org", "one");
        a.sync().unwrap();
        b.sync().unwrap();
        b.library.leave();
        b.change_vault(|vault| vault.forget("a.org", "ana"));
        b.keep("b.org", "two");
        b.device = "b2".to_owned();
        b.join(everything());
        b.sync().unwrap();
        a.sync().unwrap();
        // Somebody who joins gets everything, and does not delete what they lack.
        assert_eq!(b.passwords(), owned(&[("a.org", "one"), ("b.org", "two")]));
        assert_eq!(a.passwords(), b.passwords());
    }

    #[test]
    fn an_update_gets_what_the_last_version_skipped() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("library");
        let server = MemoryServer::default();
        let mut a = TestMac::joined(&server, "a");
        a.change(|settings| settings.show_visualizer = false);
        a.sync().unwrap();
        let mut b = TestMac::new(&server, "b");
        b.library = Library::open(&path).unwrap();
        b.join(Choices::default());
        b.sync().unwrap();
        // As if the version before did not know this setting: it has the record behind it, does
        // not track it, and shows the default.
        b.library.store().execute_for_test("DELETE FROM sync_items WHERE id = 'show_visualizer'");
        let mut settings = b.library.settings().clone();
        settings.show_visualizer = true;
        b.library.store().set_value("settings", &settings).unwrap();
        b.library.change_sync_state(|state| state.kinds = 0);
        b.library = Library::in_memory().unwrap();
        b.library = Library::open(&path).unwrap();
        assert_eq!(b.library.sync_state().unwrap().fetched, 0);
        b.sync().unwrap();
        assert!(!b.library.settings().show_visualizer);
        // That happens only once.
        b.library = Library::in_memory().unwrap();
        b.library = Library::open(&path).unwrap();
        assert_ne!(b.library.sync_state().unwrap().fetched, 0);
    }

    /// The sidebar as text: every row with what it says, and those in it.
    fn sidebar(library: &Library) -> String {
        fn write(library: &Library, parent: Option<NodeId>) -> String {
            let tree = library.tree();
            let rows = tree.children(parent).iter().map(|id| {
                let node = tree.get(*id).unwrap();
                let what = match (node.kind, node.url.is_empty()) {
                    (NodeKind::Note, _) => format!("{}={}", node.name, node.text),
                    (_, true) => node.label().to_owned(),
                    (..) => format!("{}@{}", node.name, node.url),
                };
                match write(library, Some(*id)) {
                    inside if inside.is_empty() => what,
                    inside => format!("{what}({inside})"),
                }
            });
            rows.collect::<Vec<_>>().join(" ")
        }
        write(library, None)
    }

    impl TestMac {
        fn sidebar(&self) -> String {
            sidebar(&self.library)
        }

        fn row(&self, label: &str) -> NodeId {
            let tree = self.library.tree();
            let is_it = |id: &NodeId| {
                let node = tree.get(*id).unwrap();
                node.label() == label || node.url == label
            };
            tree.all().into_iter().find(is_it).unwrap_or_else(|| panic!("No {label}"))
        }

        fn add(&mut self, node: Node, parent: Option<&str>) -> NodeId {
            let parent = parent.map(|parent| self.row(parent));
            let place = Place {
                parent,
                index: usize::MAX,
            };
            self.library.add(node, place).unwrap()
        }

        fn move_into(&mut self, label: &str, parent: Option<&str>, index: usize) {
            let place = Place {
                parent: parent.map(|parent| self.row(parent)),
                index,
            };
            self.library.move_to(&[self.row(label)], place).unwrap();
        }

        fn write(&mut self, note: &str, text: &str) {
            let id = self.row(note);
            self.library.update(id, |node| node.text = text.to_owned());
            self.tick();
            self.library.track_tees();
        }
    }

    fn folder(name: &str) -> Node {
        Node::named(NodeKind::Folder, name)
    }

    /// Have everything on both.
    fn settle(a: &mut TestMac, b: &mut TestMac) {
        for _ in 0..3 {
            a.sync().unwrap();
            b.sync().unwrap();
        }
        assert_eq!(a.sidebar(), b.sidebar());
        assert!(!a.library.track_tees() && !b.library.track_tees());
    }

    #[test]
    fn tees_reach_other_macs() {
        let (_, mut a, mut b) = pair_with_passwords();
        a.add(Node::named(NodeKind::Project, "Work"), None);
        a.add(folder("Trip"), Some("Work"));
        a.add(Node::page("a.org"), Some("Trip"));
        a.add(Node::page("b.org"), Some("a.org"));
        let mut note = Node::named(NodeKind::Note, "List");
        note.text = "milk".to_owned();
        a.add(note, Some("Trip"));
        a.library.add_bookmark("c.org", "C").unwrap();
        settle(&mut a, &mut b);
        assert_eq!(b.sidebar(), "Bookmarks(@c.org) Work(Trip(@a.org(@b.org) List=milk))");

        // Moving, renaming and going elsewhere on different Macs all count.
        a.move_into("a.org", Some("Work"), 0);
        let page = b.row("a.org");
        b.library.update(page, |node| node.name = "Named".to_owned());
        settle(&mut a, &mut b);
        assert_eq!(a.sidebar(), "Bookmarks(@c.org) Work(Named@a.org(@b.org) Trip(List=milk))");
        assert_eq!(b.row("Named"), page);

        // A deletion can be undone on the other Mac.
        a.library.delete(&[a.row("Trip")]).unwrap();
        settle(&mut a, &mut b);
        assert_eq!(b.sidebar(), "Bookmarks(@c.org) Work(Named@a.org(@b.org))");
        b.library.undo_delete();
        settle(&mut a, &mut b);
        assert_eq!(a.sidebar(), "Bookmarks(@c.org) Work(Named@a.org(@b.org) Trip(List=milk))");
    }

    #[test]
    fn new_tees_stay_where_they_are_until_they_are_used() {
        let (_, mut a, mut b) = pair_with_passwords();
        a.add(Node::page("a.org"), None);
        settle(&mut a, &mut b);
        b.library.add(Node::new(NodeKind::Page), Place { parent: None, index: 0 }).unwrap();
        a.add(Node::page("b.org"), None);
        for _ in 0..2 {
            a.sync().unwrap();
            b.sync().unwrap();
        }
        assert_eq!(a.sidebar(), "@a.org @b.org");
        assert_eq!(b.sidebar(), "New Tee @a.org @b.org");
        let page = b.row("New Tee");
        b.library.update(page, |node| node.url = "c.org".to_owned());
        settle(&mut a, &mut b);
        assert_eq!(a.sidebar(), "@c.org @a.org @b.org");
    }

    #[test]
    fn titles_do_not_count_alone() {
        let (server, mut a, mut b) = pair_with_passwords();
        let page = a.add(Node::page("a.org"), None);
        a.library.update(page, |node| node.title = "Inbox".to_owned());
        settle(&mut a, &mut b);
        assert_eq!(b.library.tree().get(b.row("a.org")).unwrap().title, "Inbox");
        let revision = server.account().unwrap().unwrap().revision;
        a.library.update(page, |node| node.title = "(1) Inbox".to_owned());
        assert!(!a.library.track_tees());
        settle(&mut a, &mut b);
        assert_eq!(server.account().unwrap().unwrap().revision, revision);
        assert_eq!(a.library.tree().get(page).unwrap().title, "(1) Inbox");
    }

    #[test]
    fn a_note_written_on_two_macs_keeps_both_versions() {
        let (_, mut a, mut b) = pair_with_passwords();
        a.add(Node::named(NodeKind::Note, "List"), None);
        a.write("List", "milk");
        a.add(Node::page("a.org"), None);
        settle(&mut a, &mut b);
        a.write("List", "milk, eggs");
        b.write("List", "milk, bread");
        settle(&mut a, &mut b);
        assert_eq!(a.sidebar(), "List=milk, bread List (other version)=milk, eggs @a.org");

        // Whoever only went on writing loses nothing, and one that was deleted comes back.
        a.write("List", "milk, bread, tea");
        b.write("List", "milk, bread, tea, rice");
        b.library.delete(&[b.row("List (other version)")]).unwrap();
        settle(&mut a, &mut b);
        assert_eq!(a.sidebar(), "List=milk, bread, tea, rice @a.org");
        a.write("List", "important");
        b.library.delete(&[b.row("List")]).unwrap();
        b.tick();
        b.library.track_tees();
        settle(&mut a, &mut b);
        assert!(a.sidebar().contains("(other version)=important"), "{}", a.sidebar());
    }

    #[test]
    fn folders_that_were_put_into_each_other_come_apart() {
        let (_, mut a, mut b) = pair_with_passwords();
        for name in ["One", "Two"] {
            a.add(folder(name), None);
            a.add(Node::page(format!("{name}.org")), Some(name));
        }
        settle(&mut a, &mut b);
        a.move_into("One", Some("Two"), 0);
        b.move_into("Two", Some("One"), 0);
        settle(&mut a, &mut b);
        let sidebar = a.sidebar();
        for name in ["One", "Two", "One.org", "Two.org"] {
            assert_eq!(sidebar.split(['(', ')', ' ', '@']).filter(|part| *part == name).count(), 1);
        }
        // What was added to a folder that another Mac deleted is still there.
        a.library.delete(&[a.row("One")]).unwrap();
        a.sync().unwrap();
        if b.library.tree().all().iter().any(|id| *id == b.row("One")) {
            b.add(Node::page("new.org"), Some("One"));
        }
        settle(&mut a, &mut b);
        assert!(a.sidebar().contains("@new.org"));
    }

    #[test]
    fn the_same_rows_are_not_doubled_when_a_mac_joins() {
        let server = MemoryServer::default();
        let mut macs = ["a", "b"].map(|device| {
            let mut mac = TestMac::new(&server, device);
            mac.add(folder("Trip"), None);
            mac.add(Node::page("a.org"), Some("Trip"));
            mac.add(Node::page(format!("{device}.only")), Some("Trip"));
            mac.library.add_bookmark("c.org", "C").unwrap();
            mac.join(everything());
            mac
        });
        let [a, b] = &mut macs;
        settle(a, b);
        assert_eq!(a.sidebar(), "Bookmarks(@c.org) Trip(@a.org @a.only @b.only)");
        // Leaving and joining again changes nothing, but what was written meanwhile is kept.
        let before = a.sidebar();
        b.library.leave();
        b.join(everything());
        settle(a, b);
        assert_eq!(a.sidebar(), before);
    }

    #[test]
    fn what_did_not_arrive_yet_is_not_deleted() {
        let (server, mut a, mut b) = pair_with_passwords();
        a.add(folder("Trip"), None);
        a.add(Node::page("a.org"), Some("Trip"));
        a.sync().unwrap();
        let all = server.0.lock().unwrap().records.clone();
        // The folder and the address of the page are missing for now.
        let state = b.library.sync_state().unwrap();
        for (name, record) in &all {
            let (item, _) = a.key.open(&state.owner(), name, &record.sealed).unwrap();
            let is_folder = item.kind == "tee" && item.id.ends_with(&trip_name(&a));
            if is_folder || item.kind == "tee_page" {
                server.0.lock().unwrap().records.remove(name);
            }
        }
        b.sync().unwrap();
        assert_eq!(b.sidebar(), "");
        b.sync().unwrap();
        server.0.lock().unwrap().records.extend(all);
        b.library.rekeyed(1);
        b.sync().unwrap();
        assert_eq!(b.sidebar(), "Trip(@a.org)");
        a.sync().unwrap();
        assert_eq!(a.sidebar(), "Trip(@a.org)");
    }

    fn trip_name(mac: &TestMac) -> String {
        let names = serde_json::to_value(&mac.library.names).unwrap();
        names[mac.row("Trip").0.to_string()].as_str().unwrap().to_owned()
    }

    #[test]
    fn long_notes_stay_on_their_mac() {
        let (_, mut a, mut b) = pair_with_passwords();
        a.add(Node::named(NodeKind::Note, "List"), None);
        a.write("List", "short");
        settle(&mut a, &mut b);
        let long = "x".repeat(50_000);
        a.write("List", &long);
        for _ in 0..2 {
            a.sync().unwrap();
            b.sync().unwrap();
        }
        assert_eq!(b.sidebar(), "List=short");
        assert_eq!(a.sidebar(), format!("List={long}"));
    }

    #[test]
    fn thousands_of_bookmarks_are_no_problem() {
        let server = MemoryServer::default();
        let macs = ["a", "b"].map(|device| {
            let mut mac = TestMac::new(&server, device);
            let parent = Some(mac.library.bookmarks().unwrap());
            let rows = (0..4000).map(|index| crate::markdown::Entry {
                depth: 0,
                node: Node {
                    url: format!("https://{index}.org/"),
                    ..Node::new(NodeKind::Bookmark)
                },
            });
            mac.library.add_all(rows.collect(), Place { parent, index: 0 }).unwrap();
            mac.join(everything());
            mac
        });
        let [mut a, mut b] = macs;
        let start = std::time::Instant::now();
        settle(&mut a, &mut b);
        assert_eq!(b.library.tree().len(), 4001);
        eprintln!("settled after {:?}", start.elapsed());
        let start = std::time::Instant::now();
        a.library.add_bookmark("new.org", "").unwrap();
        assert!(a.library.track_tees());
        eprintln!("tracked one after {:?}", start.elapsed());
    }

    #[test]
    fn rows_that_are_not_chosen_stay_apart() {
        let (_, mut a, mut b) = pair_with_passwords();
        b.choose(Choices {
            tees: false,
            ..everything()
        });
        b.add(Node::page("b.org"), None);
        a.add(Node::page("a.org"), None);
        a.library.add_bookmark("c.org", "C").unwrap();
        for _ in 0..2 {
            a.sync().unwrap();
            b.sync().unwrap();
        }
        assert_eq!(a.sidebar(), "Bookmarks(@c.org) @a.org");
        assert_eq!(b.sidebar(), "Bookmarks(@c.org) @b.org");
        b.choose(everything());
        settle(&mut a, &mut b);
        // Those of the account come first.
        assert_eq!(a.sidebar(), "Bookmarks(@c.org) @a.org @b.org");
    }

    #[test]
    fn the_tree_is_there_after_reopening() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("library");
        let (server, mut a, _) = pair_with_passwords();
        a.add(folder("Trip"), None);
        a.add(Node::page("a.org"), Some("Trip"));
        a.sync().unwrap();
        let mut c = TestMac::new(&server, "c");
        c.library = Library::open(&path).unwrap();
        c.join(everything());
        c.sync().unwrap();
        a.move_into("a.org", None, 0);
        a.sync().unwrap();
        c.sync().unwrap();
        let before = c.sidebar();
        c.library = Library::in_memory().unwrap();
        c.library = Library::open(&path).unwrap();
        assert_eq!(c.sidebar(), before);
        assert_eq!(before, "@a.org Trip");
        assert!(!c.library.track_tees());
    }

    #[derive(Clone, Debug)]
    enum Move {
        Add(u8, u8),
        Relocate(u8, u8, u8),
        Name(u8, u8),
        Visit(u8, u8),
        Text(u8, u8),
        Delete(u8),
        DeleteAlone(u8),
        Undo,
        Bookmark(u8),
        Sync,
    }

    impl Arbitrary for Move {
        fn arbitrary(g: &mut Gen) -> Self {
            let (a, b, c) = (u8::arbitrary(g), u8::arbitrary(g), u8::arbitrary(g));
            match u8::arbitrary(g) % 14 {
                0..=2 => Move::Add(a, b),
                3..=5 => Move::Relocate(a, b, c),
                6 => Move::Name(a, b % 4),
                7 => Move::Visit(a, b % 4),
                8 => Move::Text(a, b),
                9 => Move::Delete(a),
                10 => Move::DeleteAlone(a),
                11 => match a % 2 {
                    0 => Move::Undo,
                    _ => Move::Bookmark(b),
                },
                _ => Move::Sync,
            }
        }
    }

    quickcheck! {
        fn sidebars_end_up_the_same(joined: [bool; 3], steps: Vec<(u8, Move)>) -> bool {
            let server = MemoryServer::default();
            let mut macs = ["a", "b", "c"].map(|device| TestMac::new(&server, device));
            for (mac, is_joined) in macs.iter_mut().zip(joined) {
                if is_joined {
                    mac.join(everything());
                }
            }
            let mut count = 0;
            let mut kept: std::collections::BTreeSet<String> = Default::default();
            for (mac, step) in steps.into_iter().take(60) {
                let mac = &mut macs[usize::from(mac % 3)];
                let all = mac.library.tree().all();
                let pick = |index: u8| all.get(usize::from(index) % all.len().max(1)).copied();
                let urls = |mac: &TestMac, ids: Vec<NodeId>| -> Vec<String> {
                    let tree = mac.library.tree();
                    ids.into_iter().map(|id| tree.get(id).unwrap().emoji.clone()).collect()
                };
                mac.tick();
                match step {
                    Move::Add(kind, parent) => {
                        count += 1;
                        let kinds =
                            [NodeKind::Page, NodeKind::Folder, NodeKind::Note, NodeKind::Project];
                        let mut node = Node::named(kinds[usize::from(kind % 4)], "New");
                        node.emoji = format!("#{count}");
                        let place = Place { parent: pick(parent).filter(|_| kind > 80), index: 1 };
                        let emoji = node.emoji.clone();
                        if mac.library.add(node, place).is_ok() {
                            kept.insert(emoji);
                        }
                    },
                    Move::Relocate(id, parent, index) => {
                        let parent = pick(parent).filter(|_| index % 4 > 0);
                        if let Some(id) = pick(id) {
                            let place = Place { parent, index: usize::from(index % 5) };
                            let _ = mac.library.move_to(&[id], place);
                        }
                    },
                    Move::Name(id, name) => if let Some(id) = pick(id) {
                        let name = NAMES[usize::from(name)].to_owned();
                        mac.library.update(id, |node| if node.kind != NodeKind::Bookmarks {
                            node.name = name;
                        });
                    },
                    Move::Visit(id, page) => if let Some(id) = pick(id) {
                        mac.library.update(id, |node| if node.kind == NodeKind::Page {
                            node.url = format!("{page}.org");
                        });
                    },
                    Move::Text(id, text) => if let Some(id) = pick(id) {
                        mac.library.update(id, |node| if node.kind == NodeKind::Note {
                            node.text = format!("text {text}");
                        });
                    },
                    Move::Delete(id) => if let Some(id) = pick(id) {
                        let gone = urls(mac, mac.library.tree().branch(id));
                        kept.retain(|emoji| !gone.contains(emoji));
                        let _ = mac.library.delete(&[id]);
                    },
                    Move::DeleteAlone(id) => if let Some(id) = pick(id) {
                        let gone = urls(mac, vec![id]);
                        kept.retain(|emoji| !gone.contains(emoji));
                        let _ = mac.library.delete_alone(id);
                    },
                    Move::Undo => _ = mac.library.undo_delete(),
                    Move::Bookmark(page) => {
                        mac.library.add_bookmark(&format!("{page}.net"), "").unwrap();
                    },
                    Move::Sync => match mac.library.sync_state() {
                        Some(_) => mac.sync().unwrap(),
                        None => mac.join(everything()),
                    },
                }
                if count % 2 == 0 {
                    mac.library.track_tees();
                }
            }
            for _ in 0..5 {
                for mac in &mut macs {
                    if mac.library.sync_state().is_none() {
                        mac.join(everything());
                    }
                    mac.sync().unwrap();
                }
            }
            // The folder of bookmarks is there once somebody needed it on that Mac.
            let [a, b, c] = macs.each_ref().map(|mac| {
                let sidebar = mac.sidebar();
                let rest = sidebar.strip_prefix("Bookmarks").filter(|rest| !rest.starts_with('('));
                rest.unwrap_or(&sidebar).trim().to_owned()
            });
            let tree = macs[0].library.tree();
            let there: std::collections::BTreeSet<_> =
                tree.all().into_iter().map(|id| tree.get(id).unwrap().emoji.clone()).collect();
            let lost: Vec<_> = kept.iter().filter(|emoji| !there.contains(*emoji)).collect();
            if a != b || b != c || !lost.is_empty() {
                eprintln!("{a}\n{b}\n{c}\nlost {lost:?}");
            }
            a == b && b == c && lost.is_empty() &&
                macs.iter_mut().all(|mac| !mac.library.track_tees())
        }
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
        Password(u8, u8),
        Forget(u8),
        Sync,
    }

    impl Arbitrary for Step {
        fn arbitrary(g: &mut Gen) -> Self {
            let (a, b) = (u8::arbitrary(g), u8::arbitrary(g) % 4);
            match a % 16 {
                0 => Step::Engine(b),
                1 => Step::Site(b),
                2 => Step::RemoveSite(b),
                3 | 4 => Step::Save(b),
                5 => Step::Rename(b, a % 4),
                6 => Step::Recolor(b, a),
                7 => Step::Delete(b),
                8 => Step::Pick(b),
                9 => Step::Clock(i8::arbitrary(g)),
                10 | 11 => Step::Password(b, a),
                12 => Step::Forget(b),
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
                    mac.join(everything());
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
                    Step::Password(site, password) => {
                        mac.keep(&format!("{site}.org"), &password.to_string());
                    },
                    Step::Forget(site) => mac.change_vault(|vault| {
                        vault.forget(&format!("{site}.org"), "ana");
                    }),
                    Step::Sync => match mac.library.sync_state() {
                        Some(_) => mac.sync().unwrap(),
                        None => mac.join(everything()),
                    },
                }
            }
            for _ in 0..3 {
                for mac in &mut macs {
                    if mac.library.sync_state().is_none() {
                        mac.join(everything());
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
            let [one, two, three] = macs.each_ref().map(TestMac::passwords);
            one == two && two == three && a == b && b == c && made.difference(&deleted).all(|id| ids.contains(id))
        }
    }
}
