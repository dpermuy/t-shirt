/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Saved logins as separate items. The library's file is not encrypted, so these items, with the
//! names of the sites, are only ever kept in the vault. See [`crate::vault`].

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::Item;
use super::items::LOGIN;
use crate::vault::{StoredLogin, Vault};

/// The saved passwords while they are unlocked, and how to seal them again. A sealed vault must
/// be new each time.
pub struct Unlocked<'a> {
    pub vault: Vault,
    pub seal: &'a dyn Fn(&Vault) -> Result<String, String>,
}

/// The item of an account on a site, which is the same on every Mac.
fn item_of(login: &StoredLogin) -> Item {
    Item::new(LOGIN, &json!([login.host, login.username]).to_string())
}

fn login_of(item: &Item, value: &Value) -> Option<StoredLogin> {
    let (host, username) = serde_json::from_str(&item.id).ok()?;
    Some(StoredLogin {
        host,
        username,
        password: value["password"].as_str()?.to_owned(),
    })
}

/// Every saved login as an item.
pub(crate) fn items(vault: &Vault) -> BTreeMap<Item, Value> {
    vault
        .logins
        .iter()
        .map(|login| (item_of(login), json!({"password": login.password})))
        .collect()
}

/// Change the saved logins to what `all` says, where nothing means that a login was deleted.
/// What this replaces is kept for a while. Values that make no sense change nothing.
pub(crate) fn apply<'a>(
    vault: &mut Vault,
    all: impl Iterator<Item = (&'a Item, Option<&'a Value>)>,
    now: i64,
) {
    let mut ours: BTreeMap<Item, StoredLogin> = vault
        .logins
        .iter()
        .map(|login| (item_of(login), login.clone()))
        .collect();
    let mut is_changed = false;
    for (item, value) in all.filter(|(item, _)| item.kind == LOGIN) {
        let theirs = match value.map(|value| login_of(item, value)) {
            Some(None) => continue,
            Some(theirs) => theirs,
            None => None,
        };
        if ours.get(item) == theirs.as_ref() {
            continue;
        }
        is_changed = true;
        let before = match &theirs {
            Some(login) => ours.insert(item.clone(), login.clone()),
            None => ours.remove(item),
        };
        if let Some(before) = before {
            vault.keep_earlier(before, now);
        }
        if let Some(login) = theirs {
            vault.earlier.retain(|earlier| earlier.login != login);
            vault
                .missing
                .retain(|other| other.host != login.host || other.username != login.username);
        }
    }
    if is_changed {
        vault.logins = ours.into_values().collect();
    }
}
