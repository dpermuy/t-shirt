/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Keeping settings and themes the same on all of a person's Macs, without the server in between
//! being able to read them.

use serde::{Deserialize, Serialize};

pub mod items;
pub mod keys;
pub mod logins;
pub mod merge;
pub mod secrets;
pub mod server;
pub(crate) mod tees;

/// Fills a slice with random bytes. The system's own source is up to the app.
pub type Random<'a> = &'a mut dyn FnMut(&mut [u8]);

/// What one record is about, such as the setting `search_engine`.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Item {
    pub kind: String,
    pub id: String,
}

impl Item {
    pub fn new(kind: &str, id: &str) -> Item {
        Item {
            kind: kind.to_owned(),
            id: id.to_owned(),
        }
    }
}

/// A change to an item.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Edit {
    /// When it was made, in milliseconds since 1970.
    pub time: i64,
    /// The random name of the Mac it was made on.
    pub device: String,
    /// What the item is since then, or nothing if it was deleted.
    pub value: Option<serde_json::Value>,
}
