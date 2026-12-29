/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Saved passwords, sealed together with one key.
//!
//! The keychain ties each of its items to the exact build of an app that is not signed by a
//! registered developer, so an app with one item per password would ask for every one of them
//! after each update. The passwords are sealed together instead, with AES-256-GCM, and only the
//! key is kept in the keychain.

use std::fmt;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::logins::SavedLogin;
use crate::sync::Item;
use crate::sync::merge::Tracked;

pub const KEY_LENGTH: usize = 32;
pub const NONCE_LENGTH: usize = 12;

/// What every sealed vault starts with, which is also authenticated with it.
const VERSION: &str = "v2:";
/// Vaults of versions up to 1.3.9 only had the logins.
const FIRST_VERSION: &str = "v1:";

/// How long a password that a sync replaced or deleted is kept, in milliseconds.
pub const EARLIER_KEPT_FOR: i64 = 30 * 24 * 60 * 60 * 1000;

/// A saved login with its password.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StoredLogin {
    pub host: String,
    pub username: String,
    pub password: String,
}

/// A login as it was before a sync changed it, so that a wrong change locks nobody out.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct EarlierLogin {
    pub login: StoredLogin,
    /// When it was replaced, in milliseconds since 1970.
    pub time: i64,
}

/// Everything about passwords, which is never written down unsealed.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Vault {
    pub logins: Vec<StoredLogin>,
    /// Logins whose passwords versions up to 1.3 left in the keychain, where later ones cannot
    /// read them.
    pub missing: Vec<SavedLogin>,
    pub earlier: Vec<EarlierLogin>,
    /// The last edit of every login that is synced.
    pub(crate) synced: Vec<(Item, Tracked)>,
    /// The random name that this Mac had in the sync that `synced` is about.
    pub(crate) synced_as: String,
}

impl Vault {
    /// Take in the list of logins that versions up to 1.3.9 kept beside the vault.
    pub fn add_listed(&mut self, listed: Vec<SavedLogin>) {
        for login in listed {
            let is_known = password_of(&self.logins, &login.host, &login.username).is_some();
            if !is_known && !self.missing.contains(&login) {
                self.missing.push(login);
            }
        }
    }

    /// Every login, without its password.
    pub fn saved(&self) -> Vec<SavedLogin> {
        let kept = self.logins.iter().map(|login| SavedLogin {
            host: login.host.clone(),
            username: login.username.clone(),
        });
        let mut saved: Vec<_> = kept.chain(self.missing.iter().cloned()).collect();
        saved.sort();
        saved.dedup();
        saved
    }

    /// Keep a login, replacing the password of the same account on the same site.
    pub fn put(&mut self, login: StoredLogin) {
        self.missing
            .retain(|other| other.host != login.host || other.username != login.username);
        put(&mut self.logins, login);
    }

    /// Forget a login, also as it was earlier.
    pub fn forget(&mut self, host: &str, username: &str) {
        let is_other = |login: &StoredLogin| login.host != host || login.username != username;
        self.logins.retain(is_other);
        self.earlier.retain(|earlier| is_other(&earlier.login));
        self.missing
            .retain(|other| other.host != host || other.username != username);
    }

    /// Go back to an earlier login. The one it replaces is now the earlier one.
    pub fn restore(&mut self, login: StoredLogin, now: i64) {
        let current = self
            .logins
            .iter()
            .find(|other| other.host == login.host && other.username == login.username);
        if let Some(current) = current.cloned() {
            self.keep_earlier(current, now);
        }
        self.earlier.retain(|earlier| earlier.login != login);
        self.put(login);
    }

    /// Forget what was replaced long ago.
    pub fn drop_old(&mut self, now: i64) {
        self.earlier.retain(|earlier| now - earlier.time < EARLIER_KEPT_FOR);
    }

    /// Remember a login that a sync is about to change.
    pub(crate) fn keep_earlier(&mut self, login: StoredLogin, now: i64) {
        self.earlier.retain(|earlier| earlier.login != login);
        self.earlier.push(EarlierLogin { login, time: now });
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum VaultError {
    /// Not a vault, or one from a later version.
    Unreadable,
    /// Sealed with another key, or changed since.
    WrongKey,
}

impl fmt::Display for VaultError {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str(match self {
            VaultError::Unreadable => "The saved passwords are in a form T-Shirt can't read",
            VaultError::WrongKey => "The saved passwords don't match their key in the keychain",
        })
    }
}

/// The vault, sealed with the key. The nonce must never be used with the key again.
pub fn seal(key: &[u8; KEY_LENGTH], nonce: &[u8; NONCE_LENGTH], vault: &Vault) -> String {
    let plain = Zeroizing::new(serde_json::to_vec(vault).expect("Vaults are always JSON"));
    let cipher = Aes256Gcm::new(key.into());
    let sealed = cipher
        .encrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: &plain,
                aad: VERSION.as_bytes(),
            },
        )
        .expect("AES-GCM seals anything this small");
    let mut text = String::with_capacity(VERSION.len() + 2 * (NONCE_LENGTH + sealed.len()));
    text.push_str(VERSION);
    for byte in nonce.iter().chain(&sealed) {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// The vault that was sealed with the key.
pub fn open(key: &[u8; KEY_LENGTH], sealed: &str) -> Result<Vault, VaultError> {
    let version = [VERSION, FIRST_VERSION]
        .into_iter()
        .find(|version| sealed.starts_with(version))
        .ok_or(VaultError::Unreadable)?;
    let hex = &sealed[version.len()..];
    let bytes = from_hex(hex).ok_or(VaultError::Unreadable)?;
    if bytes.len() < NONCE_LENGTH {
        return Err(VaultError::Unreadable);
    }
    let (nonce, rest) = bytes.split_at(NONCE_LENGTH);
    let cipher = Aes256Gcm::new(key.into());
    let plain = cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: rest,
                aad: version.as_bytes(),
            },
        )
        .map_err(|_| VaultError::WrongKey)?;
    let plain = Zeroizing::new(plain);
    match version {
        FIRST_VERSION => serde_json::from_slice(&plain).map(|logins| Vault {
            logins,
            ..Default::default()
        }),
        _ => serde_json::from_slice(&plain),
    }
    .map_err(|_| VaultError::Unreadable)
}

/// Keep a login, replacing the password of the same account on the same site.
pub fn put(logins: &mut Vec<StoredLogin>, login: StoredLogin) {
    match logins
        .iter_mut()
        .find(|other| other.host == login.host && other.username == login.username)
    {
        Some(other) => other.password = login.password,
        None => logins.push(login),
    }
}

/// The password of an account on a site, if one is kept.
pub fn password_of<'a>(logins: &'a [StoredLogin], host: &str, username: &str) -> Option<&'a str> {
    logins
        .iter()
        .find(|login| login.host == host && login.username == username)
        .map(|login| login.password.as_str())
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; KEY_LENGTH] = [7; KEY_LENGTH];
    const NONCE: [u8; NONCE_LENGTH] = [3; NONCE_LENGTH];

    fn login(host: &str, username: &str, password: &str) -> StoredLogin {
        StoredLogin {
            host: host.to_owned(),
            username: username.to_owned(),
            password: password.to_owned(),
        }
    }

    fn vault(logins: &[StoredLogin]) -> Vault {
        Vault {
            logins: logins.to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn opens_what_it_sealed() {
        let vault = vault(&[
            login("example.com", "ana", "correct horse"),
            login("a.org", "", "ü 🔑"),
        ]);
        let sealed = seal(&KEY, &NONCE, &vault);
        assert!(sealed.starts_with("v2:"));
        assert!(!sealed.contains("horse"));
        assert_eq!(open(&KEY, &sealed), Ok(vault));
        let empty = Vault::default();
        assert_eq!(open(&KEY, &seal(&KEY, &NONCE, &empty)), Ok(empty));
    }

    #[test]
    fn opens_a_vault_of_the_first_version() {
        // Sealed as 1.3.9 did, with the key and nonce of these tests.
        let sealed = "v1:0303030303030303030303037e85816b355b2a60406222728425982ec11e959cd1e7fa11\
                      42bba58bc1842ed9938b5f52fa88d637a1fa2f27b7ec882943066e990882c32a3bbc7e10c58\
                      ad514084dc780";
        assert_eq!(open(&KEY, sealed), Ok(vault(&[login("a.org", "ana", "old")])));
        // It cannot be passed off as another version.
        assert_eq!(open(&KEY, &sealed.replace("v1", "v2")), Err(VaultError::WrongKey));
    }

    #[test]
    fn takes_in_the_list_from_beside_the_vault() {
        let saved = |host: &str| SavedLogin {
            host: host.to_owned(),
            username: "ana".to_owned(),
        };
        let mut vault = vault(&[login("a.org", "ana", "secret")]);
        vault.add_listed(vec![saved("a.org"), saved("b.org")]);
        vault.add_listed(vec![saved("b.org")]);
        assert_eq!(vault.missing, [saved("b.org")]);
        assert_eq!(vault.saved(), [saved("a.org"), saved("b.org")]);
        vault.put(login("b.org", "ana", "new"));
        assert!(vault.missing.is_empty());
        vault.forget("a.org", "ana");
        assert_eq!(vault.saved(), [saved("b.org")]);
    }

    #[test]
    fn keeps_earlier_passwords_for_a_month() {
        let mut vault = Vault::default();
        vault.keep_earlier(login("a.org", "ana", "one"), 0);
        vault.keep_earlier(login("a.org", "ana", "two"), 10);
        vault.keep_earlier(login("a.org", "ana", "one"), 20);
        vault.drop_old(EARLIER_KEPT_FOR + 10);
        assert_eq!(vault.earlier.len(), 1);
        assert_eq!(vault.earlier[0].login.password, "one");
        vault.put(login("a.org", "ana", "wrong"));
        vault.restore(login("a.org", "ana", "one"), 30);
        assert_eq!(password_of(&vault.logins, "a.org", "ana"), Some("one"));
        assert_eq!(vault.earlier.len(), 1);
        assert_eq!(vault.earlier[0].login.password, "wrong");
        vault.forget("a.org", "ana");
        assert!(vault.earlier.is_empty());
    }

    #[test]
    fn refuses_another_key() {
        let sealed = seal(&KEY, &NONCE, &vault(&[login("example.com", "ana", "secret")]));
        assert_eq!(open(&[8; KEY_LENGTH], &sealed), Err(VaultError::WrongKey));
    }

    #[test]
    fn refuses_a_changed_vault() {
        let sealed = seal(&KEY, &NONCE, &vault(&[login("example.com", "ana", "secret")]));
        let last = sealed.len() - 1;
        let flipped = if &sealed[last..] == "0" { "1" } else { "0" };
        let changed = format!("{}{flipped}", &sealed[..last]);
        assert_eq!(open(&KEY, &changed), Err(VaultError::WrongKey));
    }

    #[test]
    fn refuses_what_is_not_a_vault() {
        assert_eq!(open(&KEY, ""), Err(VaultError::Unreadable));
        assert_eq!(open(&KEY, "v3:00"), Err(VaultError::Unreadable));
        assert_eq!(open(&KEY, "v1:zz"), Err(VaultError::Unreadable));
        assert_eq!(open(&KEY, "v1:abc"), Err(VaultError::Unreadable));
        assert_eq!(open(&KEY, "v1:0011"), Err(VaultError::Unreadable));
    }

    #[test]
    fn keeps_one_password_per_account() {
        let mut logins = vec![login("example.com", "ana", "old")];
        put(&mut logins, login("example.com", "ana", "new"));
        put(&mut logins, login("example.com", "ben", "other"));
        assert_eq!(logins.len(), 2);
        assert_eq!(password_of(&logins, "example.com", "ana"), Some("new"));
        assert_eq!(password_of(&logins, "example.com", "ben"), Some("other"));
        assert_eq!(password_of(&logins, "example.org", "ana"), None);
    }
}
