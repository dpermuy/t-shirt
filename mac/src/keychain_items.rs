/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The keychain items that versions up to 1.3 kept one password in each of.
//!
//! The keychain lets only the build of T-Shirt that made such an item read it without asking,
//! because T-Shirt is not signed by a registered developer and so is known by the fingerprint
//! of each build. So this version never reads them: it finds them without their passwords,
//! which asks nothing, only to delete them once their logins are imported again or forgotten.

use std::ptr;

use core_foundation::array::CFArray;
use core_foundation::base::TCFType;
use security_framework::os::macos::keychain::SecKeychain;
use security_framework::os::macos::keychain_item::SecKeychainItem;
use security_framework_sys::keychain::{
    SecAuthenticationType, SecKeychainFindInternetPassword, SecProtocolType,
};

/// Delete the keychain item of an account on a site, if this build may, without asking.
pub fn delete(keychain: Option<&SecKeychain>, host: &str, username: &str) {
    let _quiet = SecKeychain::disable_user_interaction();
    if let Some(item) = find(keychain, host, username) {
        item.delete();
    }
}

fn find(keychain: Option<&SecKeychain>, host: &str, username: &str) -> Option<SecKeychainItem> {
    let keychains = keychain.map(|keychain| CFArray::from_CFTypes(&[keychain.clone()]));
    let mut item = ptr::null_mut();
    // Leaving out the password finds the item without reading it, so without asking.
    let status = unsafe {
        SecKeychainFindInternetPassword(
            keychains
                .as_ref()
                .map_or(ptr::null(), |array| array.as_CFTypeRef()),
            host.len() as u32,
            host.as_ptr().cast(),
            0,
            ptr::null(),
            username.len() as u32,
            username.as_ptr().cast(),
            0,
            ptr::null(),
            0,
            SecProtocolType::Any,
            SecAuthenticationType::Any,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut item,
        )
    };
    (status == 0 && !item.is_null())
        .then(|| unsafe { SecKeychainItem::wrap_under_create_rule(item) })
}
