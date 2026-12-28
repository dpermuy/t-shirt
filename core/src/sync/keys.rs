/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The keys of sync, and everything that is encrypted with them.
//!
//! One random sync key encrypts the data. It is stored on the server only wrapped: encrypted with
//! a key made from the sync password, and maybe with one made from the recovery code. Keys for
//! each use are derived from the sync key, so that none of them says anything about another.

use std::fmt;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, AssociatedData, ParamsBuilder, Version};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use unicode_normalization::UnicodeNormalization;
use zeroize::{Zeroize, Zeroizing};

use super::{Edit, Item, Random};

const KEY_LENGTH: usize = 32;
const NONCE_LENGTH: usize = 12;
const SALT_LENGTH: usize = 16;

/// Records are filled up to a multiple of this many bytes, to hide how long they are.
const PADDING: usize = 256;

/// How much work it is to turn a password into a key.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PasswordSettings {
    pub memory_kib: u32,
    pub passes: u32,
    pub lanes: u32,
}

/// The settings for new passwords.
pub const PASSWORD_SETTINGS: PasswordSettings = PasswordSettings {
    memory_kib: 64 * 1024,
    passes: 3,
    lanes: 4,
};

impl PasswordSettings {
    /// Whether to use settings from the server. Weaker ones would make guessing easy, and larger
    /// ones could keep the Mac busy forever.
    fn are_sane(&self) -> bool {
        (19 * 1024..=1024 * 1024).contains(&self.memory_kib) &&
            (2..=10).contains(&self.passes) &&
            (1..=16).contains(&self.lanes)
    }
}

/// The sync key, encrypted with a password.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PasswordWrap {
    pub salt: String,
    pub settings: PasswordSettings,
    pub key: String,
}

/// Whose data something is, and which of their sync keys it is encrypted with.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Owner {
    pub user: String,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyError {
    /// Encrypted with another password, code or key, or changed since.
    WrongSecret,
    /// The server asks for a password to be used in a way that is not safe.
    RefusedSettings,
    /// Not something that this version of T-Shirt encrypted.
    Unreadable,
}

impl fmt::Display for KeyError {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str(match self {
            KeyError::WrongSecret => "It was encrypted with something else, or changed",
            KeyError::RefusedSettings => "The settings for the password are not safe",
            KeyError::Unreadable => "It is in a form T-Shirt can't read",
        })
    }
}

/// The key that everything else depends on. It is wiped from memory when it is dropped, and
/// cannot be printed.
pub struct SyncKey([u8; KEY_LENGTH]);

impl Drop for SyncKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Serialize)]
struct PlainRecordRef<'a> {
    item: &'a Item,
    edit: &'a Edit,
}

#[derive(Deserialize)]
struct PlainRecord {
    item: Item,
    edit: Edit,
}

impl SyncKey {
    pub fn new(random: Random) -> SyncKey {
        let mut key = [0; KEY_LENGTH];
        random(&mut key);
        SyncKey(key)
    }

    pub fn from_bytes(bytes: [u8; KEY_LENGTH]) -> SyncKey {
        SyncKey(bytes)
    }

    pub fn bytes(&self) -> &[u8; KEY_LENGTH] {
        &self.0
    }

    pub fn wrap_with_password(&self, password: &str, owner: &Owner, random: Random) -> PasswordWrap {
        let mut salt = [0; SALT_LENGTH];
        random(&mut salt);
        let settings = PASSWORD_SETTINGS;
        let key = password_key(password, &salt, &settings).expect("The settings are valid");
        PasswordWrap {
            salt: BASE64.encode(salt),
            settings,
            key: seal(&key, &context("password", owner, &[]), &self.0, random),
        }
    }

    /// This takes about a second, on purpose.
    pub fn from_password(
        password: &str,
        owner: &Owner,
        wrap: &PasswordWrap,
    ) -> Result<SyncKey, KeyError> {
        if !wrap.settings.are_sane() {
            return Err(KeyError::RefusedSettings);
        }
        let salt = BASE64
            .decode(&wrap.salt)
            .map_err(|_| KeyError::Unreadable)?;
        let key = password_key(password, &salt, &wrap.settings)?;
        Self::unwrap(&key, "password", owner, &wrap.key)
    }

    pub fn wrap_with_recovery(&self, code: &[u8; 16], owner: &Owner, random: Random) -> String {
        let key = recovery_key(code);
        seal(&key, &context("recovery", owner, &[]), &self.0, random)
    }

    pub fn from_recovery(
        code: &[u8; 16],
        owner: &Owner,
        wrapped: &str,
    ) -> Result<SyncKey, KeyError> {
        Self::unwrap(&recovery_key(code), "recovery", owner, wrapped)
    }

    fn unwrap(
        key: &[u8; KEY_LENGTH],
        what: &str,
        owner: &Owner,
        wrapped: &str,
    ) -> Result<SyncKey, KeyError> {
        let bytes = open(key, &context(what, owner, &[]), wrapped)?;
        let bytes = bytes.as_slice().try_into();
        bytes.map(SyncKey).map_err(|_| KeyError::Unreadable)
    }

    /// The name of an item's record, which says nothing about the item without the key.
    pub fn name_of(&self, item: &Item) -> String {
        let key = self.derived("name");
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&*key).expect("Any length is fine");
        mac.update(&joined(&[item.kind.as_bytes(), item.id.as_bytes()]));
        to_hex(&mac.finalize().into_bytes())
    }

    pub fn seal(&self, owner: &Owner, item: &Item, edit: &Edit, random: Random) -> String {
        self.seal_as(owner, &self.name_of(item), item, edit, random)
    }

    fn seal_as(
        &self,
        owner: &Owner,
        name: &str,
        item: &Item,
        edit: &Edit,
        random: Random,
    ) -> String {
        let record = PlainRecordRef { item, edit };
        let mut plain = serde_json::to_vec(&record).expect("Records are always JSON");
        // JSON may end in spaces.
        plain.resize(plain.len().next_multiple_of(PADDING), b' ');
        let context = context("record", owner, name.as_bytes());
        seal(&self.derived("record"), &context, &plain, random)
    }

    /// Read a record, if it is the one that its name says it is.
    pub fn open(&self, owner: &Owner, name: &str, sealed: &str) -> Result<(Item, Edit), KeyError> {
        let context = context("record", owner, name.as_bytes());
        let plain = open(&self.derived("record"), &context, sealed)?;
        let record: PlainRecord =
            serde_json::from_slice(&plain).map_err(|_| KeyError::Unreadable)?;
        match self.name_of(&record.item) == name {
            true => Ok((record.item, record.edit)),
            false => Err(KeyError::Unreadable),
        }
    }

    /// What proves to the server that sync was unlocked here.
    pub fn write_key(&self) -> String {
        to_hex(&*self.derived("write"))
    }

    /// Encrypt what keeps this Mac logged in, to keep it in the library.
    pub fn seal_session(&self, token: &str, random: Random) -> String {
        seal(&self.derived("session"), b"", token.as_bytes(), random)
    }

    pub fn open_session(&self, sealed: &str) -> Result<String, KeyError> {
        let token = open(&self.derived("session"), b"", sealed)?;
        String::from_utf8(token.to_vec()).map_err(|_| KeyError::Unreadable)
    }

    fn derived(&self, purpose: &str) -> Zeroizing<[u8; KEY_LENGTH]> {
        let mut key = Zeroizing::new([0; KEY_LENGTH]);
        derive(&self.0, &[], label(purpose).as_bytes(), &mut *key);
        key
    }
}

fn label(purpose: &str) -> String {
    format!("t-shirt sync v1 {purpose}")
}

/// HKDF-SHA256.
fn derive(secret: &[u8], salt: &[u8], info: &[u8], output: &mut [u8]) {
    Hkdf::<Sha256>::new(Some(salt), secret)
        .expand(info, output)
        .expect("Keys are short enough");
}

fn argon2id(
    password: &[u8],
    salt: &[u8],
    secret: &[u8],
    data: &[u8],
    settings: &PasswordSettings,
) -> Result<Zeroizing<[u8; KEY_LENGTH]>, argon2::Error> {
    let mut builder = ParamsBuilder::new();
    builder
        .m_cost(settings.memory_kib)
        .t_cost(settings.passes)
        .p_cost(settings.lanes)
        .data(AssociatedData::new(data)?);
    let (algorithm, version) = (Algorithm::Argon2id, Version::V0x13);
    let hasher = Argon2::new_with_secret(secret, algorithm, version, builder.build()?)?;
    let mut key = Zeroizing::new([0; KEY_LENGTH]);
    hasher.hash_password_into(password, salt, &mut *key)?;
    Ok(key)
}

/// The key made from a password, which is the same however a keyboard writes its accents.
fn password_key(
    password: &str,
    salt: &[u8],
    settings: &PasswordSettings,
) -> Result<Zeroizing<[u8; KEY_LENGTH]>, KeyError> {
    let password = Zeroizing::new(password.nfkc().collect::<String>());
    argon2id(password.as_bytes(), salt, &[], &[], settings).map_err(|_| KeyError::Unreadable)
}

/// The key made from a recovery code. The code is random already, so this need not be slow.
fn recovery_key(code: &[u8; 16]) -> Zeroizing<[u8; KEY_LENGTH]> {
    let mut key = Zeroizing::new([0; KEY_LENGTH]);
    derive(code, &[], label("recovery").as_bytes(), &mut *key);
    key
}

/// Parts with the length of each in front, so that they cannot run into each other.
fn joined(parts: &[&[u8]]) -> Vec<u8> {
    let mut all = Vec::new();
    for part in parts {
        all.extend((part.len() as u64).to_be_bytes());
        all.extend(*part);
    }
    all
}

/// What is authenticated along with something encrypted: what it is and whose.
fn context(what: &str, owner: &Owner, name: &[u8]) -> Vec<u8> {
    let generation = owner.generation.to_be_bytes();
    joined(&[
        label(what).as_bytes(),
        owner.user.as_bytes(),
        &generation,
        name,
    ])
}

/// Encrypt with AES-256-GCM and a new random nonce, which goes in front.
fn seal(key: &[u8; KEY_LENGTH], context: &[u8], plain: &[u8], random: Random) -> String {
    let mut nonce = [0; NONCE_LENGTH];
    random(&mut nonce);
    let payload = Payload {
        msg: plain,
        aad: context,
    };
    let sealed = Aes256Gcm::new(key.into())
        .encrypt(Nonce::from_slice(&nonce), payload)
        .expect("AES-GCM seals anything this small");
    BASE64.encode([nonce.as_slice(), &sealed].concat())
}

fn open(
    key: &[u8; KEY_LENGTH],
    context: &[u8],
    sealed: &str,
) -> Result<Zeroizing<Vec<u8>>, KeyError> {
    let bytes = BASE64.decode(sealed).map_err(|_| KeyError::Unreadable)?;
    let (nonce, rest) = bytes
        .split_at_checked(NONCE_LENGTH)
        .ok_or(KeyError::Unreadable)?;
    let payload = Payload {
        msg: rest,
        aad: context,
    };
    Aes256Gcm::new(key.into())
        .decrypt(Nonce::from_slice(nonce), payload)
        .map(Zeroizing::new)
        .map_err(|_| KeyError::WrongSecret)
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use sha2::Digest;

    use super::*;

    const PASSWORD: &str = "plum orbit canyon velvet";

    /// Random bytes that are the same in every run, and never the same twice in one.
    fn random() -> impl FnMut(&mut [u8]) {
        let mut next = 0u32;
        move |bytes: &mut [u8]| {
            for chunk in bytes.chunks_mut(32) {
                next += 1;
                let hash = Sha256::digest(next.to_be_bytes());
                chunk.copy_from_slice(&hash[..chunk.len()]);
            }
        }
    }

    fn owner() -> Owner {
        Owner {
            user: "ana".to_owned(),
            generation: 1,
        }
    }

    fn edit(value: &str) -> Edit {
        Edit {
            time: 1_800_000_000_000,
            device: "0123456789abcdef".to_owned(),
            value: Some(value.into()),
        }
    }

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn matches_published_vectors() {
        // RFC 9106, section 5.3.
        let settings = PasswordSettings {
            memory_kib: 32,
            passes: 3,
            lanes: 4,
        };
        let hash = argon2id(&[1; 32], &[2; 16], &[3; 8], &[4; 12], &settings).unwrap();
        assert_eq!(
            hash.to_vec(),
            hex("0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659")
        );
        // RFC 5869, case 1.
        let salt: Vec<u8> = (0..=12).collect();
        let info: Vec<u8> = (0xf0..=0xf9).collect();
        let mut derived = [0; 42];
        derive(&[0x0b; 22], &salt, &info, &mut derived);
        assert_eq!(
            derived.to_vec(),
            hex(
                "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf\
                 34007208d5b887185865"
            )
        );
    }

    #[test]
    fn unlocks_with_password_and_recovery() {
        let mut random = random();
        let key = SyncKey::new(&mut random);
        let wrap = key.wrap_with_password(PASSWORD, &owner(), &mut random);
        assert_eq!(wrap.settings, PASSWORD_SETTINGS);
        let opened = SyncKey::from_password(PASSWORD, &owner(), &wrap).unwrap();
        assert_eq!(opened.bytes(), key.bytes());
        let wrong = SyncKey::from_password("plum orbit canyon velve", &owner(), &wrap);
        assert_eq!(wrong.err(), Some(KeyError::WrongSecret));
        let other = Owner {
            user: "ben".to_owned(),
            generation: 1,
        };
        let moved = SyncKey::from_password(PASSWORD, &other, &wrap);
        assert_eq!(moved.err(), Some(KeyError::WrongSecret));

        let wrapped = key.wrap_with_recovery(&[5; 16], &owner(), &mut random);
        let opened = SyncKey::from_recovery(&[5; 16], &owner(), &wrapped).unwrap();
        assert_eq!(opened.bytes(), key.bytes());
        let wrong = SyncKey::from_recovery(&[6; 16], &owner(), &wrapped);
        assert_eq!(wrong.err(), Some(KeyError::WrongSecret));
        let garbage = SyncKey::from_recovery(&[5; 16], &owner(), "?");
        assert_eq!(garbage.err(), Some(KeyError::Unreadable));
    }

    #[test]
    fn reads_accents_from_any_keyboard() {
        let mut random = random();
        let key = SyncKey::new(&mut random);
        let wrap = key.wrap_with_password("caf\u{e9} au lait 12", &owner(), &mut random);
        let opened = SyncKey::from_password("cafe\u{301} au lait 12", &owner(), &wrap).unwrap();
        assert_eq!(opened.bytes(), key.bytes());
    }

    #[test]
    fn refuses_weak_or_huge_settings() {
        let mut random = random();
        let wrap =
            SyncKey::new(&mut random).wrap_with_password(PASSWORD, &owner(), &mut random);
        let gibibyte = 1024 * 1024;
        for (memory_kib, passes, lanes) in [
            (1024, 3, 4),
            (65536, 1, 4),
            (2 * gibibyte, 3, 4),
            (65536, 11, 4),
            (65536, 3, 17),
            (65536, 3, 0),
        ] {
            let settings = PasswordSettings {
                memory_kib,
                passes,
                lanes,
            };
            let changed = PasswordWrap {
                settings,
                ..wrap.clone()
            };
            let opened = SyncKey::from_password(PASSWORD, &owner(), &changed);
            assert_eq!(opened.err(), Some(KeyError::RefusedSettings));
        }
    }

    #[test]
    fn opens_only_the_right_record() {
        let mut random = random();
        let key = SyncKey::new(&mut random);
        let item = Item::new("setting", "search_engine");
        let name = key.name_of(&item);
        let sealed = key.seal(&owner(), &item, &edit("Kagi"), &mut random);
        assert!(!sealed.contains("Kagi") && !name.contains("search"));
        assert_eq!(key.open(&owner(), &name, &sealed), Ok((item.clone(), edit("Kagi"))));

        let refused = |key: &SyncKey, owner: &Owner, name: &str, sealed: &str| {
            assert_eq!(key.open(owner, name, sealed), Err(KeyError::WrongSecret));
        };
        refused(&key, &owner(), &key.name_of(&Item::new("setting", "x")), &sealed);
        let mut other = owner();
        other.generation = 2;
        refused(&key, &other, &name, &sealed);
        other = owner();
        other.user = "ben".to_owned();
        refused(&key, &other, &name, &sealed);
        refused(&SyncKey::new(&mut random), &owner(), &name, &sealed);
        let mut bytes = BASE64.decode(&sealed).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        refused(&key, &owner(), &name, &BASE64.encode(bytes));
        assert_eq!(key.open(&owner(), &name, "?"), Err(KeyError::Unreadable));
        assert_eq!(key.open(&owner(), &name, ""), Err(KeyError::Unreadable));
    }

    #[test]
    fn refuses_a_name_that_is_not_the_items() {
        let mut random = random();
        let key = SyncKey::new(&mut random);
        let name = key.name_of(&Item::new("setting", "one"));
        let sealed =
            key.seal_as(&owner(), &name, &Item::new("setting", "two"), &edit("x"), &mut random);
        assert_eq!(key.open(&owner(), &name, &sealed), Err(KeyError::Unreadable));
    }

    #[test]
    fn hides_length() {
        let mut random = random();
        let key = SyncKey::new(&mut random);
        let item = Item::new("setting", "search_engine");
        let mut length = |value: &str| key.seal(&owner(), &item, &edit(value), &mut random).len();
        assert_eq!(length("a"), length(&"a".repeat(100)));
        assert!(length(&"a".repeat(400)) > length("a"));
    }

    #[test]
    fn never_repeats() {
        let mut random = random();
        let key = SyncKey::new(&mut random);
        let item = Item::new("setting", "search_engine");
        let first = key.seal(&owner(), &item, &edit("a"), &mut random);
        assert_ne!(first, key.seal(&owner(), &item, &edit("a"), &mut random));
        assert_eq!(key.name_of(&item), key.name_of(&item));
        // The parts of a name cannot run into each other.
        assert_ne!(key.name_of(&Item::new("ab", "c")), key.name_of(&Item::new("a", "bc")));
    }

    #[test]
    fn derives_a_key_for_each_use() {
        let mut random = random();
        let key = SyncKey::new(&mut random);
        let write_key = key.write_key();
        assert!(write_key.len() == 64 && write_key.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(hex(&write_key), key.bytes());
        assert_eq!(SyncKey::from_bytes(*key.bytes()).write_key(), write_key);
        assert_ne!(SyncKey::new(&mut random).write_key(), write_key);

        let sealed = key.seal_session("token", &mut random);
        assert_eq!(key.open_session(&sealed), Ok("token".to_owned()));
        let other = SyncKey::new(&mut random).open_session(&sealed);
        assert_eq!(other, Err(KeyError::WrongSecret));
    }
}
