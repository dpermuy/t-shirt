/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Getting work to the main thread.
//!
//! The web engine calls back into the app in the middle of its own work, when the app must not
//! call into it or show anything that runs an event loop of its own. So callbacks only queue a
//! task, and tasks run once the engine is done. Tasks use the run loop rather than a dispatch
//! queue, because a dispatch queue would stand still for as long as a task shows a menu.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use block2::RcBlock;
use objc2_core_foundation::{CFRunLoop, kCFRunLoopCommonModes};

use crate::app::App;

type Task = Box<dyn FnOnce(&App)>;
type RemoteTask = Box<dyn FnOnce(&App) + Send>;

thread_local! {
    static TASKS: RefCell<VecDeque<Task>> = const { RefCell::new(VecDeque::new()) };
}
static REMOTE_TASKS: Mutex<VecDeque<RemoteTask>> = Mutex::new(VecDeque::new());
static IS_SCHEDULED: AtomicBool = AtomicBool::new(false);

/// Run something on the main thread, once everything that is happening now is finished.
pub fn defer(task: impl FnOnce(&App) + 'static) {
    TASKS.with_borrow_mut(|tasks| tasks.push_back(Box::new(task)));
    wake();
}

/// Like [`defer`], for other threads.
pub fn defer_from_any_thread(task: impl FnOnce(&App) + Send + 'static) {
    if let Ok(mut tasks) = REMOTE_TASKS.lock() {
        tasks.push_back(Box::new(task));
    }
    wake();
}

/// Make sure that the main thread calls [`tick`] soon. Can be called from any thread.
pub fn wake() {
    if IS_SCHEDULED.swap(true, Ordering::AcqRel) {
        return;
    }
    let Some(run_loop) = CFRunLoop::main() else {
        return;
    };
    let block = RcBlock::new(tick);
    // SAFETY: The mode is a string, and the block does not capture anything.
    unsafe {
        let mode = kCFRunLoopCommonModes.map(|mode| mode.as_ref());
        run_loop.perform_block(mode, Some(&block));
    }
    run_loop.wake_up();
}

fn tick() {
    IS_SCHEDULED.store(false, Ordering::Release);
    let Some(app) = App::get() else {
        return;
    };
    loop {
        let remote_task = REMOTE_TASKS
            .lock()
            .ok()
            .and_then(|mut tasks| tasks.pop_front());
        if let Some(task) = remote_task {
            task(&app);
            continue;
        }
        let Some(task) = TASKS.with_borrow_mut(VecDeque::pop_front) else {
            break;
        };
        task(&app);
    }
}
