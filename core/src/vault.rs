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

pub const KEY_LENGTH: usize = 32;
pub const NONCE_LENGTH: usize = 12;

/// What every sealed vault starts with, which is also authenticated with it.
const VERSION: &str = "v1:";

/// A saved login with its password.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StoredLogin {
    pub host: String,
    pub username: String,
    pub password: String,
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

/// The logins, sealed with the key. The nonce must never be used with the key again.
pub fn seal(key: &[u8; KEY_LENGTH], nonce: &[u8; NONCE_LENGTH], logins: &[StoredLogin]) -> String {
    let plain = serde_json::to_vec(logins).expect("Logins are always JSON");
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

/// The logins that were sealed with the key.
pub fn open(key: &[u8; KEY_LENGTH], sealed: &str) -> Result<Vec<StoredLogin>, VaultError> {
    let hex = sealed.strip_prefix(VERSION).ok_or(VaultError::Unreadable)?;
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
                aad: VERSION.as_bytes(),
            },
        )
        .map_err(|_| VaultError::WrongKey)?;
    serde_json::from_slice(&plain).map_err(|_| VaultError::Unreadable)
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

    #[test]
    fn opens_what_it_sealed() {
        let logins = vec![
            login("example.com", "ana", "correct horse"),
            login("a.org", "", "ü 🔑"),
        ];
        let sealed = seal(&KEY, &NONCE, &logins);
        assert!(sealed.starts_with("v1:"));
        assert!(!sealed.contains("horse"));
        assert_eq!(open(&KEY, &sealed), Ok(logins));
        assert_eq!(open(&KEY, &seal(&KEY, &NONCE, &[])), Ok(Vec::new()));
    }

    #[test]
    fn refuses_another_key() {
        let sealed = seal(&KEY, &NONCE, &[login("example.com", "ana", "secret")]);
        assert_eq!(open(&[8; KEY_LENGTH], &sealed), Err(VaultError::WrongKey));
    }

    #[test]
    fn refuses_a_changed_vault() {
        let sealed = seal(&KEY, &NONCE, &[login("example.com", "ana", "secret")]);
        let last = sealed.len() - 1;
        let flipped = if &sealed[last..] == "0" { "1" } else { "0" };
        let changed = format!("{}{flipped}", &sealed[..last]);
        assert_eq!(open(&KEY, &changed), Err(VaultError::WrongKey));
    }

    #[test]
    fn refuses_what_is_not_a_vault() {
        assert_eq!(open(&KEY, ""), Err(VaultError::Unreadable));
        assert_eq!(open(&KEY, "v2:00"), Err(VaultError::Unreadable));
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
