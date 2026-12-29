/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The keys that T-Shirt has in the keychain, each in an item under the library's folder, so that
//! a library somewhere else has its own.

use crate::app::App;

/// The key of the saved passwords.
pub const VAULT: &str = "T-Shirt saved passwords";
/// The key of everything that is synced.
pub const SYNC: &str = "T-Shirt sync key";

#[cfg(not(feature = "automation"))]
mod place {
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };
    use security_framework_sys::base::errSecItemNotFound;

    use super::App;

    fn account(app: &App) -> String {
        app.data_directory.to_string_lossy().into_owned()
    }

    pub fn read(app: &App, name: &str) -> Result<Option<Vec<u8>>, ()> {
        match get_generic_password(name, &account(app)) {
            Ok(key) => Ok(Some(key)),
            Err(error) if error.code() == errSecItemNotFound => Ok(None),
            Err(error) => {
                log::warn!("Could not read a key from the keychain: {error}");
                Err(())
            },
        }
    }

    pub fn write(app: &App, name: &str, key: &[u8]) -> Result<(), ()> {
        set_generic_password(name, &account(app), key).map_err(|error| {
            log::warn!("Could not keep a key in the keychain: {error}");
        })
    }

    pub fn delete(app: &App, name: &str) {
        let _ = delete_generic_password(name, &account(app));
    }
}

/// Tests keep the keys in files, so that they never touch the keychain.
#[cfg(feature = "automation")]
mod place {
    use super::App;

    fn path(app: &App, name: &str) -> std::path::PathBuf {
        app.data_directory.join(format!("{name} of a test"))
    }

    pub fn read(app: &App, name: &str) -> Result<Option<Vec<u8>>, ()> {
        println!("keychain read {name}");
        match std::env::var("T_SHIRT_TEST_KEYCHAIN").as_deref() {
            Ok("refuse") => Err(()),
            Ok("refuse passwords") if name == super::VAULT => Err(()),
            _ => Ok(std::fs::read(path(app, name)).ok()),
        }
    }

    pub fn write(app: &App, name: &str, key: &[u8]) -> Result<(), ()> {
        if std::env::var("T_SHIRT_TEST_KEYCHAIN").as_deref() == Ok("refuse to write") {
            return Err(());
        }
        std::fs::write(path(app, name), key).map_err(|_| ())
    }

    pub fn delete(app: &App, name: &str) {
        let _ = std::fs::remove_file(path(app, name));
    }
}

/// The key, or nothing if there is none, or an error if macOS does not give it out.
pub fn read(app: &App, name: &str) -> Result<Option<Vec<u8>>, ()> {
    place::read(app, name)
}

pub fn write(app: &App, name: &str, key: &[u8]) -> Result<(), ()> {
    place::write(app, name, key)
}

pub fn delete(app: &App, name: &str) {
    place::delete(app, name);
}
