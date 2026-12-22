/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Listening to what T-Shirt plays, for the visualizer, with a Core Audio process tap. Pages are
//! heard through WebKit's own processes, which T-Shirt is responsible for, so the tap takes in
//! those and nothing else: never the sound of other apps. macOS asks the user once whether
//! T-Shirt may do this.

use std::ffi::c_void;
use std::sync::{Arc, Mutex};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};

type AudioObjectId = u32;
type OsStatus = i32;

const SYSTEM_OBJECT: AudioObjectId = 1;
const fn code(text: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*text)
}
const GLOBAL: u32 = code(b"glob");
const PROCESS_LIST: u32 = code(b"prs#");
const PROCESS_PID: u32 = code(b"ppid");
const DEFAULT_OUTPUT: u32 = code(b"dOut");
const DEVICE_UID: u32 = code(b"uid ");
const TAP_UID: u32 = code(b"tuid");
const TAP_FORMAT: u32 = code(b"tfmt");

#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

#[repr(C)]
#[derive(Default)]
struct StreamFormat {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

#[repr(C)]
struct AudioBuffer {
    channels: u32,
    size: u32,
    data: *mut c_void,
}

#[repr(C)]
struct AudioBufferList {
    count: u32,
    buffers: [AudioBuffer; 1],
}

type IoProc = extern "C" fn(
    AudioObjectId,
    *const c_void,
    *const AudioBufferList,
    *const c_void,
    *mut AudioBufferList,
    *const c_void,
    *mut c_void,
) -> OsStatus;

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyDataSize(
        object: AudioObjectId,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
    ) -> OsStatus;
    fn AudioObjectGetPropertyData(
        object: AudioObjectId,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> OsStatus;
    fn AudioHardwareCreateProcessTap(
        description: *mut AnyObject,
        tap: *mut AudioObjectId,
    ) -> OsStatus;
    fn AudioHardwareDestroyProcessTap(tap: AudioObjectId) -> OsStatus;
    fn AudioHardwareCreateAggregateDevice(
        description: *const c_void,
        device: *mut AudioObjectId,
    ) -> OsStatus;
    fn AudioHardwareDestroyAggregateDevice(device: AudioObjectId) -> OsStatus;
    fn AudioDeviceCreateIOProcID(
        device: AudioObjectId,
        process: IoProc,
        client: *mut c_void,
        id: *mut *mut c_void,
    ) -> OsStatus;
    fn AudioDeviceDestroyIOProcID(device: AudioObjectId, id: *mut c_void) -> OsStatus;
    fn AudioDeviceStart(device: AudioObjectId, id: *mut c_void) -> OsStatus;
    fn AudioDeviceStop(device: AudioObjectId, id: *mut c_void) -> OsStatus;
}

unsafe extern "C" {
    /// The process that macOS holds responsible for another, such as the app that a WebKit
    /// process plays for.
    fn responsibility_get_pid_responsible_for_pid(pid: i32) -> i32;
}

fn address(selector: u32) -> Address {
    Address {
        selector,
        scope: GLOBAL,
        element: 0,
    }
}

/// A property that is a plain value.
fn value<T: Default>(object: AudioObjectId, selector: u32) -> Option<T> {
    let mut result = T::default();
    let mut size = std::mem::size_of::<T>() as u32;
    // SAFETY: The buffer is as big as the size says.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            &address(selector),
            0,
            std::ptr::null(),
            &mut size,
            (&raw mut result).cast(),
        )
    };
    (status == 0).then_some(result)
}

/// A property that is a string.
fn string(object: AudioObjectId, selector: u32) -> Option<String> {
    let mut text: *mut NSString = std::ptr::null_mut();
    let mut size = std::mem::size_of::<*mut NSString>() as u32;
    // SAFETY: The property is a CFString, which the caller owns and is the same as an NSString.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            &address(selector),
            0,
            std::ptr::null(),
            &mut size,
            (&raw mut text).cast(),
        )
    };
    if status != 0 {
        return None;
    }
    // SAFETY: The string was copied for the caller, so it is released when dropped.
    unsafe { Retained::from_raw(text) }.map(|text| text.to_string())
}

/// The Core Audio objects of the processes that play T-Shirt's sound: its own and WebKit's.
fn own_processes() -> Vec<AudioObjectId> {
    let mut size = 0;
    // SAFETY: Only the size is asked for.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            SYSTEM_OBJECT,
            &address(PROCESS_LIST),
            0,
            std::ptr::null(),
            &mut size,
        )
    };
    if status != 0 {
        return Vec::new();
    }
    let mut objects =
        vec![0 as AudioObjectId; size as usize / std::mem::size_of::<AudioObjectId>()];
    // SAFETY: The buffer is as big as the size says.
    let status = unsafe {
        AudioObjectGetPropertyData(
            SYSTEM_OBJECT,
            &address(PROCESS_LIST),
            0,
            std::ptr::null(),
            &mut size,
            objects.as_mut_ptr().cast(),
        )
    };
    if status != 0 {
        return Vec::new();
    }
    let own = std::process::id() as i32;
    objects
        .into_iter()
        .filter(|object| {
            value::<i32>(*object, PROCESS_PID).is_some_and(|pid| {
                // SAFETY: This only looks the process up.
                pid == own || unsafe { responsibility_get_pid_responsible_for_pid(pid) } == own
            })
        })
        .collect()
}

/// The last samples heard, as one channel, and how many there are a second.
struct Heard {
    samples: Vec<f32>,
    rate: f64,
}

/// Called by Core Audio, on its own thread, with what was heard.
extern "C" fn on_heard(
    _: AudioObjectId,
    _: *const c_void,
    input: *const AudioBufferList,
    _: *const c_void,
    _: *mut AudioBufferList,
    _: *const c_void,
    client: *mut c_void,
) -> OsStatus {
    // SAFETY: The client is the shared buffer that the tap keeps alive while it runs.
    let heard = unsafe { &*(client as *const Mutex<Heard>) };
    // SAFETY: Core Audio passes a valid list, or none.
    let Some(list) = (unsafe { input.as_ref() }) else {
        return 0;
    };
    if list.count == 0 || list.buffers[0].data.is_null() {
        return 0;
    }
    let buffer = &list.buffers[0];
    let channels = buffer.channels.max(1) as usize;
    let count = buffer.size as usize / std::mem::size_of::<f32>();
    // SAFETY: The buffer holds `count` floats, as the tap's format says.
    let samples = unsafe { std::slice::from_raw_parts(buffer.data as *const f32, count) };
    // Never wait on the thread that plays sound: if the buffer is busy, this goes unheard.
    if let Ok(mut heard) = heard.try_lock() {
        heard.samples.extend(
            samples
                .chunks(channels)
                .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32),
        );
        let excess = heard
            .samples
            .len()
            .saturating_sub(linktree::spectrum::WINDOW);
        heard.samples.drain(..excess);
    }
    0
}

/// A tap on T-Shirt's sound, and the device that it is heard through.
pub struct Tap {
    tap: AudioObjectId,
    device: AudioObjectId,
    process: *mut c_void,
    heard: Arc<Mutex<Heard>>,
}

/// Why a tap could not be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// Nothing of T-Shirt's plays through Core Audio yet.
    NothingPlays,
    /// macOS refused, most likely because the user did not allow it.
    Refused(OsStatus),
}

impl Tap {
    /// Start listening to what T-Shirt plays.
    pub fn start() -> Result<Tap, Failure> {
        let processes = own_processes();
        if processes.is_empty() {
            return Err(Failure::NothingPlays);
        }
        let numbers: Vec<_> = processes
            .iter()
            .map(|object| NSNumber::new_u32(*object))
            .collect();
        let numbers = NSArray::from_retained_slice(&numbers);
        // SAFETY: CATapDescription is part of Core Audio from macOS 14.2, and these are its
        // methods.
        let description: Retained<AnyObject> = unsafe {
            let allocated: *mut AnyObject = msg_send![class!(CATapDescription), alloc];
            let description: *mut AnyObject =
                msg_send![allocated, initStereoMixdownOfProcesses: &*numbers];
            let description = Retained::from_raw(description).ok_or(Failure::Refused(-1))?;
            let _: () = msg_send![&*description, setPrivate: true];
            let _: () =
                msg_send![&*description, setName: &*NSString::from_str("T-Shirt Visualizer")];
            description
        };
        let mut tap = 0;
        // SAFETY: The description is a CATapDescription.
        let status = unsafe {
            AudioHardwareCreateProcessTap(Retained::as_ptr(&description).cast_mut(), &mut tap)
        };
        if status != 0 {
            return Err(Failure::Refused(status));
        }
        let result = Self::listen(tap);
        if result.is_err() {
            // SAFETY: The tap was made above.
            unsafe { AudioHardwareDestroyProcessTap(tap) };
        }
        result
    }

    fn listen(tap: AudioObjectId) -> Result<Tap, Failure> {
        let tap_uid = string(tap, TAP_UID).ok_or(Failure::Refused(-2))?;
        let output = value::<AudioObjectId>(SYSTEM_OBJECT, DEFAULT_OUTPUT)
            .and_then(|device| string(device, DEVICE_UID))
            .ok_or(Failure::Refused(-3))?;
        let rate = value::<StreamFormat>(tap, TAP_FORMAT)
            .map(|format| format.sample_rate)
            .filter(|rate| *rate > 0.0)
            .unwrap_or(48_000.0);
        let key = |text: &str| NSString::from_str(text);
        let text = |text: &str| -> Retained<AnyObject> {
            Retained::into_super(Retained::into_super(NSString::from_str(text)))
        };
        let number = |value: i32| -> Retained<AnyObject> {
            Retained::into_super(Retained::into_super(Retained::into_super(
                NSNumber::new_i32(value),
            )))
        };
        let sub_device = NSDictionary::from_retained_objects(&[&*key("uid")], &[text(&output)]);
        let sub_tap = NSDictionary::from_retained_objects(
            &[&*key("uid"), &*key("drift")],
            &[text(&tap_uid), number(1)],
        );
        let uid = format!("local.t-shirt.visualizer.{}", std::process::id());
        let description = NSDictionary::from_retained_objects(
            &[
                &*key("uid"),
                &*key("name"),
                &*key("private"),
                &*key("stacked"),
                &*key("master"),
                &*key("subdevices"),
                &*key("taps"),
                &*key("tapautostart"),
            ],
            &[
                text(&uid),
                text("T-Shirt Visualizer"),
                number(1),
                number(0),
                text(&output),
                Retained::into_super(Retained::into_super(NSArray::from_retained_slice(&[
                    sub_device,
                ]))),
                Retained::into_super(Retained::into_super(NSArray::from_retained_slice(&[
                    sub_tap,
                ]))),
                number(1),
            ],
        );
        let mut device = 0;
        // SAFETY: An NSDictionary is a CFDictionary.
        let status = unsafe {
            AudioHardwareCreateAggregateDevice(Retained::as_ptr(&description).cast(), &mut device)
        };
        if status != 0 {
            return Err(Failure::Refused(status));
        }
        let heard = Arc::new(Mutex::new(Heard {
            samples: Vec::with_capacity(linktree::spectrum::WINDOW * 2),
            rate,
        }));
        let mut process = std::ptr::null_mut();
        // SAFETY: The client is the shared buffer, which the tap keeps until the process is gone.
        let status = unsafe {
            AudioDeviceCreateIOProcID(
                device,
                on_heard,
                Arc::as_ptr(&heard) as *mut c_void,
                &mut process,
            )
        };
        if status != 0 {
            // SAFETY: The device was made above.
            unsafe { AudioHardwareDestroyAggregateDevice(device) };
            return Err(Failure::Refused(status));
        }
        // SAFETY: The device and its process were made above.
        let status = unsafe { AudioDeviceStart(device, process) };
        if status != 0 {
            // SAFETY: As above.
            unsafe {
                AudioDeviceDestroyIOProcID(device, process);
                AudioHardwareDestroyAggregateDevice(device);
            }
            return Err(Failure::Refused(status));
        }
        Ok(Tap {
            tap,
            device,
            process,
            heard,
        })
    }

    /// How loud each of `bands` bands of what was heard last is, from 0 to 1.
    pub fn levels(&self, bands: usize) -> Vec<f64> {
        let heard = match self.heard.lock() {
            Ok(heard) => heard,
            Err(poisoned) => poisoned.into_inner(),
        };
        linktree::spectrum::levels(&heard.samples, heard.rate, bands)
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        // SAFETY: These were made when the tap started, and are stopped and destroyed once.
        unsafe {
            AudioDeviceStop(self.device, self.process);
            AudioDeviceDestroyIOProcID(self.device, self.process);
            AudioHardwareDestroyAggregateDevice(self.device);
            AudioHardwareDestroyProcessTap(self.tap);
        }
    }
}

/// Whether the user allowed T-Shirt to listen to the sound it plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    Allowed,
    Refused,
    /// The user was not asked yet.
    Unknown,
}

/// The privacy service of capturing audio, as macOS's privacy database names it.
const AUDIO_CAPTURE: &str = "kTCCServiceAudioCapture";

/// The functions of macOS's privacy framework, which has no public way to ask whether audio
/// may be captured. Without it, the answer is unknown, and the tap asks when it starts.
fn privacy() -> Option<(
    unsafe extern "C" fn(*const c_void, *const c_void) -> i32,
    unsafe extern "C" fn(*const c_void, *const c_void, *const c_void),
)> {
    use std::sync::OnceLock;
    static FUNCTIONS: OnceLock<Option<(usize, usize)>> = OnceLock::new();
    let (preflight, request) = (*FUNCTIONS.get_or_init(|| {
        let path = c"/System/Library/PrivateFrameworks/TCC.framework/Versions/A/TCC";
        // SAFETY: Loading a system framework, and looking up two of its functions.
        unsafe {
            let library = libc_dlopen(path.as_ptr(), 1);
            if library.is_null() {
                return None;
            }
            let preflight = libc_dlsym(library, c"TCCAccessPreflight".as_ptr());
            let request = libc_dlsym(library, c"TCCAccessRequest".as_ptr());
            (!preflight.is_null() && !request.is_null())
                .then_some((preflight as usize, request as usize))
        }
    }))?;
    // SAFETY: The addresses are those of the two functions, which have these signatures.
    unsafe { Some((std::mem::transmute(preflight), std::mem::transmute(request))) }
}

unsafe extern "C" {
    #[link_name = "dlopen"]
    fn libc_dlopen(path: *const std::ffi::c_char, mode: i32) -> *mut c_void;
    #[link_name = "dlsym"]
    fn libc_dlsym(library: *mut c_void, name: *const std::ffi::c_char) -> *mut c_void;
}

/// Whether T-Shirt may listen to the sound it plays.
pub fn permission() -> Permission {
    let Some((preflight, _)) = privacy() else {
        return Permission::Unknown;
    };
    let service = NSString::from_str(AUDIO_CAPTURE);
    // SAFETY: The service is a string, and no options are passed.
    match unsafe { preflight(Retained::as_ptr(&service).cast(), std::ptr::null()) } {
        0 => Permission::Allowed,
        1 => Permission::Refused,
        _ => Permission::Unknown,
    }
}

thread_local! {
    /// What waits for the user's answer.
    static ASKED: std::cell::RefCell<Option<Box<dyn FnOnce(bool)>>> =
        const { std::cell::RefCell::new(None) };
}

/// Ask the user whether T-Shirt may listen to the sound it plays. `done` hears the answer, on
/// the main thread.
pub fn ask(done: impl FnOnce(bool) + 'static) {
    let Some((_, request)) = privacy() else {
        done(false);
        return;
    };
    ASKED.set(Some(Box::new(done)));
    // macOS answers on a thread of its own.
    let block = block2::RcBlock::new(move |granted: objc2::runtime::Bool| {
        let granted = granted.as_bool();
        crate::run_loop::defer_from_any_thread(move |_| {
            if let Some(done) = ASKED.take() {
                done(granted);
            }
        });
    });
    let service = NSString::from_str(AUDIO_CAPTURE);
    // SAFETY: The service is a string, no options are passed, and the block takes whether the
    // user allowed it.
    unsafe {
        request(
            Retained::as_ptr(&service).cast(),
            std::ptr::null(),
            block2::RcBlock::as_ptr(&block).cast(),
        )
    };
}
