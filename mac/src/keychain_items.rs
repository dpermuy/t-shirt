/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The keychain items that versions up to 1.3 kept one password in each of.
//!
//! The keychain lets only the build of T-Shirt that made such an item read it without asking,
//! because T-Shirt is not signed by a registered developer and so is known by the fingerprint
//! of each build. They are moved into the vault (see `passwords`) and deleted. Where this
//! build may not read them yet, the user's keychain password lets it add itself to the builds
//! each one allows.

use std::ffi::c_void;
use std::ptr;

use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::propertylist::{
    CFPropertyList, create_data, create_with_data, kCFPropertyListImmutable,
    kCFPropertyListXMLFormat_v1_0,
};
use core_foundation::string::CFString;
use core_foundation_sys::array::CFArrayRef;
use core_foundation_sys::dictionary::CFDictionaryRef;
use core_foundation_sys::string::CFStringRef;
use security_framework::os::macos::keychain::SecKeychain;
use security_framework::os::macos::keychain_item::SecKeychainItem;
use security_framework::os::macos::passwords::find_internet_password;
use security_framework_sys::base::{SecKeychainItemRef, errSecItemNotFound};
use security_framework_sys::keychain::{
    SecAuthenticationType, SecKeychainFindInternetPassword, SecProtocolType,
};

type SecAccessRef = *mut c_void;
type SecACLRef = *const c_void;
type SecCodeRef = *mut c_void;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecKeychainItemCopyAccess(item: SecKeychainItemRef, access: *mut SecAccessRef) -> i32;
    fn SecAccessCopyMatchingACLList(access: SecAccessRef, authorization: CFStringRef)
    -> CFArrayRef;
    fn SecACLCopyContents(
        acl: SecACLRef,
        applications: *mut CFArrayRef,
        description: *mut CFStringRef,
        prompt: *mut u16,
    ) -> i32;
    fn SecACLSetContents(
        acl: SecACLRef,
        applications: CFArrayRef,
        description: CFStringRef,
        prompt: u16,
    ) -> i32;
    fn SecKeychainItemSetAccessWithPassword(
        item: SecKeychainItemRef,
        access: SecAccessRef,
        password_length: u32,
        password: *const c_void,
    ) -> i32;
    fn SecCodeCopySelf(flags: u32, code: *mut SecCodeRef) -> i32;
    fn SecCodeCopySigningInformation(
        code: SecCodeRef,
        flags: u32,
        information: *mut CFDictionaryRef,
    ) -> i32;
    fn CFRelease(object: *const c_void);
}

const SIGNING_INFORMATION: u32 = 1 << 1;
const ERR_SEC_AUTH_FAILED: i32 = -25293;
const PARTITION_ID: &str = "ACLAuthorizationPartitionID";

/// What became of a password kept in the keychain.
pub enum Kept {
    Found(String),
    /// This build may not read it without asking.
    Locked,
    Missing,
}

/// The password of an account on a site, from the keychain. Without `may_ask`, a password
/// this build may not read yet is left `Locked` instead of the keychain asking for it.
pub fn read(keychain: Option<&SecKeychain>, host: &str, username: &str, may_ask: bool) -> Kept {
    let _quiet = (!may_ask).then(SecKeychain::disable_user_interaction);
    let keychains = keychain.map(|keychain| [keychain.clone()]);
    let found = find_internet_password(
        keychains.as_ref().map(|keychains| &keychains[..]),
        host,
        None,
        username,
        "",
        None,
        SecProtocolType::Any,
        SecAuthenticationType::Any,
    );
    match found {
        Ok((password, _)) => match String::from_utf8(password.to_vec()) {
            Ok(password) => Kept::Found(password),
            Err(_) => Kept::Missing,
        },
        Err(error) if error.code() == errSecItemNotFound => Kept::Missing,
        Err(_) => Kept::Locked,
    }
}

/// Delete the keychain item of an account on a site, if this build may.
pub fn delete(keychain: Option<&SecKeychain>, host: &str, username: &str) {
    let _quiet = SecKeychain::disable_user_interaction();
    if let Some(item) = find(keychain, host, username) {
        item.delete();
    }
}

/// Why the keychain did not let this build read an item.
pub enum Refusal {
    WrongPassword,
    Other(String),
}

/// Let this build read the keychain item of an account on a site from now on, with the
/// password of the keychain it is in.
pub fn allow_this_build(
    keychain: Option<&SecKeychain>,
    host: &str,
    username: &str,
    keychain_password: &str,
) -> Result<(), Refusal> {
    let other = |text: &str| Refusal::Other(text.to_owned());
    let item = find(keychain, host, username)
        .ok_or_else(|| other("The password is no longer in the keychain."))?;
    let partition =
        own_partition().ok_or_else(|| other("T-Shirt could not tell how it is signed."))?;
    unsafe {
        let mut access = ptr::null_mut();
        check(SecKeychainItemCopyAccess(
            item.as_concrete_TypeRef(),
            &mut access,
        ))
        .map_err(Refusal::Other)?;
        let _access = CFType::wrap_under_create_rule(access.cast_const());
        // Its other rules already allow T-Shirt by its certificate, which every build shares.
        // The password authorizes only changes to which builds it allows.
        for acl in acls(access, PARTITION_ID) {
            let (applications, description, prompt) =
                contents(acl.as_CFTypeRef()).map_err(Refusal::Other)?;
            let mut partitions = partitions(&description.to_string()).unwrap_or_default();
            if !partitions.contains(&partition) {
                partitions.push(partition.clone());
            }
            let description = CFString::new(&describe_partitions(&partitions));
            check(SecACLSetContents(
                acl.as_CFTypeRef(),
                applications.map_or(ptr::null(), |apps| apps.as_concrete_TypeRef()),
                description.as_concrete_TypeRef(),
                prompt,
            ))
            .map_err(Refusal::Other)?;
        }
        let status = SecKeychainItemSetAccessWithPassword(
            item.as_concrete_TypeRef(),
            access,
            keychain_password.len() as u32,
            keychain_password.as_ptr().cast(),
        );
        match status {
            ERR_SEC_AUTH_FAILED => Err(Refusal::WrongPassword),
            status => check(status).map_err(Refusal::Other),
        }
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

unsafe fn acls(access: SecAccessRef, authorization: &str) -> Vec<CFType> {
    let authorization = CFString::new(authorization);
    let list = unsafe { SecAccessCopyMatchingACLList(access, authorization.as_concrete_TypeRef()) };
    if list.is_null() {
        return Vec::new();
    }
    let list: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(list) };
    list.iter().map(|acl| acl.clone()).collect()
}

type Contents = (Option<CFArray<CFType>>, CFString, u16);

unsafe fn contents(acl: SecACLRef) -> Result<Contents, String> {
    let mut applications = ptr::null();
    let mut description = ptr::null();
    let mut prompt = 0;
    check(unsafe { SecACLCopyContents(acl, &mut applications, &mut description, &mut prompt) })?;
    let applications =
        (!applications.is_null()).then(|| unsafe { CFArray::wrap_under_create_rule(applications) });
    let description = match description.is_null() {
        true => CFString::new(""),
        false => unsafe { CFString::wrap_under_create_rule(description) },
    };
    Ok((applications, description, prompt))
}

/// How the keychain knows this build: by its team, or else by its fingerprint.
fn own_partition() -> Option<String> {
    unsafe {
        let mut code = ptr::null_mut();
        if SecCodeCopySelf(0, &mut code) != 0 || code.is_null() {
            return None;
        }
        let mut information = ptr::null();
        let status = SecCodeCopySigningInformation(code, SIGNING_INFORMATION, &mut information);
        CFRelease(code.cast_const());
        if status != 0 || information.is_null() {
            return None;
        }
        let information: CFDictionary<CFString, CFType> =
            CFDictionary::wrap_under_create_rule(information);
        if let Some(team) = information.find(CFString::new("teamid")) &&
            let Some(team) = team.downcast::<CFString>()
        {
            return Some(format!("teamid:{team}"));
        }
        let unique = information
            .find(CFString::new("unique"))?
            .downcast::<CFData>()?;
        Some(format!("cdhash:{}", to_hex(unique.bytes())))
    }
}

/// The builds an item allows, from its description: a property list, written in hexadecimal.
fn partitions(description: &str) -> Option<Vec<String>> {
    let data = CFData::from_buffer(&from_hex(description)?);
    let (list, _) = create_with_data(data, kCFPropertyListImmutable).ok()?;
    let list = unsafe { CFPropertyList::wrap_under_create_rule(list) };
    let dictionary = list.downcast_into::<CFDictionary>()?;
    let dictionary: CFDictionary<CFString, CFType> =
        unsafe { CFDictionary::wrap_under_get_rule(dictionary.as_concrete_TypeRef()) };
    let array = dictionary
        .find(CFString::new("Partitions"))?
        .downcast::<CFArray>()?;
    let array: CFArray<CFType> =
        unsafe { CFArray::wrap_under_get_rule(array.as_concrete_TypeRef()) };
    Some(
        array
            .iter()
            .filter_map(|item| item.downcast::<CFString>().map(|text| text.to_string()))
            .collect(),
    )
}

fn describe_partitions(partitions: &[String]) -> String {
    let array = CFArray::from_CFTypes(
        &partitions
            .iter()
            .map(|partition| CFString::new(partition))
            .collect::<Vec<_>>(),
    );
    let dictionary =
        CFDictionary::from_CFType_pairs(&[(CFString::new("Partitions"), array.as_CFType())]);
    let data = create_data(dictionary.as_CFTypeRef(), kCFPropertyListXMLFormat_v1_0)
        .expect("A dictionary of strings is always a property list");
    to_hex(data.bytes())
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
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

fn check(status: i32) -> Result<(), String> {
    match status {
        0 => Ok(()),
        status => Err(security_framework::base::Error::from_code(status).to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_the_builds_an_item_allows() {
        // As the keychain wrote it for an item of T-Shirt 1.2.
        let description = "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d225554462d38223f3e0a3c21444f435459504520706c697374205055424c494320222d2f2f4170706c652f2f44544420504c49535420312e302f2f454e222022687474703a2f2f7777772e6170706c652e636f6d2f445444732f50726f70657274794c6973742d312e302e647464223e0a3c706c6973742076657273696f6e3d22312e30223e0a3c646963743e0a093c6b65793e506172746974696f6e733c2f6b65793e0a093c61727261793e0a09093c737472696e673e6364686173683a653136383865363732303264323737623362636332373537396433613538663230636134386433363c2f737472696e673e0a093c2f61727261793e0a3c2f646963743e0a3c2f706c6973743e0a";
        let found = partitions(description).unwrap();
        assert_eq!(found, ["cdhash:e1688e67202d277b3bcc27579d3a58f20ca48d36"]);
        assert_eq!(describe_partitions(&found), description);
        let more = vec![found[0].clone(), "cdhash:02eb".to_owned()];
        assert_eq!(partitions(&describe_partitions(&more)).unwrap(), more);
        assert_eq!(partitions("zz"), None);
    }
}
