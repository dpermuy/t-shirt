/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */


//! What the app asks of the sync server, which keeps records without being able to read them.

use super::keys::{Owner, PasswordWrap};

/// What the server knows about somebody's sync.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub owner: Owner,
    /// Goes up with every record that is stored.
    pub revision: i64,
    pub wrap: PasswordWrap,
    pub key_by_recovery: Option<String>,
    /// When somebody asked to start over, in milliseconds since 1970.
    pub start_over_at: Option<i64>,
}

/// A record as the server has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Sealed {
    pub name: String,
    pub revision: i64,
    pub generation: u32,
    pub sealed: String,
}

/// A record to store, if it is still at the revision it is based on. New ones are based on 0.
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    pub name: String,
    pub based_on: i64,
    pub sealed: String,
}

/// What became of the records that were sent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sent {
    /// The names of those that were stored, and their revisions.
    pub stored: Vec<(String, i64)>,
    /// Those that had changed meanwhile, as they are now. A revision of 0 means that the server
    /// has none.
    pub refused: Vec<Sealed>,
}

/// The ways into a new sync key.
#[derive(Clone)]
pub struct NewKeys {
    pub write_key: String,
    pub wrap: PasswordWrap,
    pub key_by_recovery: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServerError {
    Offline,
    /// The server is there but does not work, or is paused.
    Unavailable,
    LoggedOut,
    WrongKey,
    OldGeneration,
    /// Something was stored since the revision that this was based on.
    Changed,
    Exists,
    Full,
    TooLarge,
    TooMany,
    TooEarly,
    NoAccount,
    Unexpected,
}

/// The most records that go into one request.
pub const MOST_RECORDS: usize = 100;

/// The server, as somebody who is logged in sees it. Its methods wait for the answer, so they are
/// called away from the main thread.
pub trait Server: Send {
    /// The server's time, in milliseconds since 1970.
    fn now(&self) -> i64;
    fn account(&self) -> Result<Option<Account>, ServerError>;
    /// Every record that was stored after a revision, in order.
    fn records_after(&self, revision: i64) -> Result<Vec<Sealed>, ServerError>;
    fn create(&self, keys: &NewKeys) -> Result<(), ServerError>;
    fn put(
        &self,
        write_key: &str,
        generation: u32,
        records: &[Outgoing],
    ) -> Result<Sent, ServerError>;
    /// Wrap the same sync key anew. What is not given stays.
    fn change_keys(
        &self,
        write_key: &str,
        wrap: Option<&PasswordWrap>,
        key_by_recovery: Option<&str>,
    ) -> Result<(), ServerError>;
    /// Change to a new sync key with all records, which are names and sealed texts, if nothing
    /// was stored after `based_on`. Returns the new revision.
    fn replace(
        &self,
        write_key: &str,
        keys: &NewKeys,
        based_on: i64,
        records: &[(String, String)],
    ) -> Result<i64, ServerError>;
    fn request_start_over(&self) -> Result<(), ServerError>;
    fn cancel_start_over(&self, write_key: &str) -> Result<(), ServerError>;
    fn finish_start_over(&self) -> Result<(), ServerError>;
    fn delete_account(&self, write_key: &str) -> Result<(), ServerError>;
}

/// A server in memory that follows the same rules, for one person.
#[cfg(test)]
pub mod memory {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone, Default)]
    pub struct Data {
        pub account: Option<(Account, String)>,
        pub records: BTreeMap<String, Sealed>,
        pub now: i64,
        pub is_offline: bool,
        pub writes: usize,
    }

    #[derive(Clone, Default)]
    pub struct MemoryServer(pub Arc<Mutex<Data>>);

    pub const USER: &str = "ana";

    impl MemoryServer {
        fn data(&self) -> Result<std::sync::MutexGuard<'_, Data>, ServerError> {
            let data = self.0.lock().unwrap();
            match data.is_offline {
                true => Err(ServerError::Offline),
                false => Ok(data),
            }
        }

        fn unlocked(
            &self,
            write_key: &str,
        ) -> Result<std::sync::MutexGuard<'_, Data>, ServerError> {
            let data = self.data()?;
            match &data.account {
                None => Err(ServerError::NoAccount),
                Some((_, key)) if key != write_key => Err(ServerError::WrongKey),
                Some(_) => Ok(data),
            }
        }
    }

    impl Server for MemoryServer {
        fn now(&self) -> i64 {
            self.0.lock().unwrap().now
        }

        fn account(&self) -> Result<Option<Account>, ServerError> {
            Ok(self.data()?.account.clone().map(|(account, _)| account))
        }

        fn records_after(&self, revision: i64) -> Result<Vec<Sealed>, ServerError> {
            let data = self.data()?;
            let mut records: Vec<_> = data
                .records
                .values()
                .filter(|record| record.revision > revision)
                .cloned()
                .collect();
            records.sort_by_key(|record| record.revision);
            Ok(records)
        }

        fn create(&self, keys: &NewKeys) -> Result<(), ServerError> {
            let mut data = self.data()?;
            if data.account.is_some() {
                return Err(ServerError::Exists);
            }
            let account = Account {
                owner: Owner {
                    user: USER.to_owned(),
                    generation: 1,
                },
                revision: 0,
                wrap: keys.wrap.clone(),
                key_by_recovery: keys.key_by_recovery.clone(),
                start_over_at: None,
            };
            data.account = Some((account, keys.write_key.clone()));
            Ok(())
        }

        fn put(
            &self,
            write_key: &str,
            generation: u32,
            records: &[Outgoing],
        ) -> Result<Sent, ServerError> {
            let mut data = self.unlocked(write_key)?;
            let Data {
                account: Some((account, _)),
                records: all,
                writes,
                ..
            } = &mut *data
            else {
                return Err(ServerError::NoAccount);
            };
            if account.owner.generation != generation {
                return Err(ServerError::OldGeneration);
            }
            if records.len() > MOST_RECORDS {
                return Err(ServerError::TooLarge);
            }
            *writes += 1;
            let mut sent = Sent::default();
            for record in records {
                let current = all.get(&record.name).cloned();
                if current.as_ref().map_or(0, |current| current.revision) != record.based_on {
                    sent.refused.push(current.unwrap_or(Sealed {
                        name: record.name.clone(),
                        revision: 0,
                        generation: 0,
                        sealed: String::new(),
                    }));
                    continue;
                }
                account.revision += 1;
                all.insert(
                    record.name.clone(),
                    Sealed {
                        name: record.name.clone(),
                        revision: account.revision,
                        generation,
                        sealed: record.sealed.clone(),
                    },
                );
                sent.stored.push((record.name.clone(), account.revision));
            }
            Ok(sent)
        }

        fn change_keys(
            &self,
            write_key: &str,
            wrap: Option<&PasswordWrap>,
            key_by_recovery: Option<&str>,
        ) -> Result<(), ServerError> {
            let mut data = self.unlocked(write_key)?;
            if let Some((account, _)) = &mut data.account {
                if let Some(wrap) = wrap {
                    account.wrap = wrap.clone();
                }
                if let Some(key) = key_by_recovery {
                    account.key_by_recovery = Some(key.to_owned());
                }
            }
            Ok(())
        }

        fn replace(
            &self,
            write_key: &str,
            keys: &NewKeys,
            based_on: i64,
            records: &[(String, String)],
        ) -> Result<i64, ServerError> {
            let mut data = self.unlocked(write_key)?;
            let Data {
                account: Some((account, key)),
                records: all,
                ..
            } = &mut *data
            else {
                return Err(ServerError::NoAccount);
            };
            if account.revision != based_on {
                return Err(ServerError::Changed);
            }
            all.clear();
            account.owner.generation += 1;
            account.wrap = keys.wrap.clone();
            account.key_by_recovery = keys.key_by_recovery.clone();
            key.clone_from(&keys.write_key);
            for (name, sealed) in records {
                account.revision += 1;
                all.insert(
                    name.clone(),
                    Sealed {
                        name: name.clone(),
                        revision: account.revision,
                        generation: account.owner.generation,
                        sealed: sealed.clone(),
                    },
                );
            }
            Ok(account.revision)
        }

        fn request_start_over(&self) -> Result<(), ServerError> {
            unimplemented!("The tests of the server cover this")
        }

        fn cancel_start_over(&self, _: &str) -> Result<(), ServerError> {
            unimplemented!("The tests of the server cover this")
        }

        fn finish_start_over(&self) -> Result<(), ServerError> {
            unimplemented!("The tests of the server cover this")
        }

        fn delete_account(&self, _: &str) -> Result<(), ServerError> {
            unimplemented!("The tests of the server cover this")
        }
    }
}
