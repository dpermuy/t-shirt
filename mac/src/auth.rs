/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Asking the person at the Mac to prove that they are its owner, with Touch ID or, when the Mac
//! has none or it fails, the password of their account, before passwords are shown or filled in.

use std::cell::RefCell;
use std::collections::HashMap;

use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2_foundation::{NSError, NSString};

#[link(name = "LocalAuthentication", kind = "framework")]
unsafe extern "C" {}

/// `LAPolicyDeviceOwnerAuthentication`: Touch ID, a paired Apple Watch, or the account's
/// password.
const DEVICE_OWNER: isize = 2;

type Done = Box<dyn FnOnce(bool)>;

thread_local! {
    /// The questions being asked, with what to do with their answers, and the contexts that ask
    /// them, which must live until they are answered.
    static ASKING: RefCell<HashMap<u64, (Retained<AnyObject>, Done)>> = RefCell::new(HashMap::new());
    static NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Ask for Touch ID or the account's password, saying why, and call `done` with whether the
/// person proved they own the Mac. macOS shows the question; `reason` completes its sentence
/// "T-Shirt is trying to …".
pub fn authenticate(reason: &str, done: impl FnOnce(bool) + 'static) {
    #[cfg(feature = "automation")]
    if let Ok(answer) = std::env::var("T_SHIRT_TEST_AUTH") {
        done(answer == "allow");
        return;
    }
    let Some(class) = AnyClass::get(c"LAContext") else {
        log::error!("LocalAuthentication is missing");
        done(false);
        return;
    };
    // SAFETY: `LAContext` is an `NSObject` made with `new`.
    let context: Retained<AnyObject> = unsafe { msg_send![class, new] };
    let mut error: *mut NSError = std::ptr::null_mut();
    // SAFETY: The policy is a known one, and the error is an out pointer.
    let can: Bool =
        unsafe { msg_send![&*context, canEvaluatePolicy: DEVICE_OWNER, error: &mut error] };
    if !can.as_bool() {
        // A Mac without a password cannot prove anything.
        log::warn!("The owner of this Mac cannot be asked to prove who they are");
        done(false);
        return;
    }
    let id = NEXT.with(|next| {
        let id = next.get();
        next.set(id + 1);
        id
    });
    ASKING.with(|asking| {
        asking
            .borrow_mut()
            .insert(id, (context.clone(), Box::new(done)))
    });
    // macOS answers on a thread of its own.
    let reply = block2::RcBlock::new(move |success: Bool, _: *mut NSError| {
        let success = success.as_bool();
        crate::run_loop::defer_from_any_thread(move |_| {
            let asked = ASKING.with(|asking| asking.borrow_mut().remove(&id));
            if let Some((_, done)) = asked {
                done(success);
            }
        });
    });
    let reason = NSString::from_str(reason);
    // SAFETY: The policy is a known one, the reason a string, and the block has the signature of
    // the reply.
    unsafe {
        let _: () = msg_send![
            &*context,
            evaluatePolicy: DEVICE_OWNER,
            localizedReason: &*reason,
            reply: &*reply
        ];
    }
}
