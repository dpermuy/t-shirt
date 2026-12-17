/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Turning key presses from AppKit into the ones that the web knows.

use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
use servo::{Code, Key, KeyState, KeyboardEvent, Location, Modifiers, NamedKey};

pub fn modifiers(flags: NSEventModifierFlags) -> Modifiers {
    let mut result = Modifiers::empty();
    for (flag, modifier) in [
        (NSEventModifierFlags::Command, Modifiers::META),
        (NSEventModifierFlags::Control, Modifiers::CONTROL),
        (NSEventModifierFlags::Option, Modifiers::ALT),
        (NSEventModifierFlags::Shift, Modifiers::SHIFT),
        (NSEventModifierFlags::CapsLock, Modifiers::CAPS_LOCK),
    ] {
        result.set(modifier, flags.contains(flag));
    }
    result
}

/// Convert a key being pressed or released.
pub fn keyboard_event(event: &NSEvent) -> KeyboardEvent {
    let flags = event.modifierFlags();
    let (code, named, location) = physical_key(event.keyCode());
    let key = named.map(Key::Named).unwrap_or_else(|| {
        // With ⌘ or ⌃ held down, the characters can be control codes.
        let characters =
            match flags.intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control) {
                true => event.charactersIgnoringModifiers(),
                false => event.characters(),
            };
        match characters.map(|characters| characters.to_string()) {
            Some(characters) if characters.is_empty() => Key::Named(NamedKey::Dead),
            Some(characters) if !characters.chars().any(char::is_control) => {
                Key::Character(characters)
            },
            _ => Key::Named(NamedKey::Unidentified),
        }
    });
    let state = match event.r#type() {
        NSEventType::KeyUp => KeyState::Up,
        _ => KeyState::Down,
    };
    KeyboardEvent::new_without_event(
        state,
        key,
        code,
        location,
        modifiers(flags),
        state == KeyState::Down && event.isARepeat(),
        false,
    )
}

/// Convert a modifier key being pressed or released.
pub fn modifier_event(event: &NSEvent) -> Option<KeyboardEvent> {
    let flags = event.modifierFlags();
    let (code, named, location) = physical_key(event.keyCode());
    let flag = match named? {
        NamedKey::Meta => NSEventModifierFlags::Command,
        NamedKey::Control => NSEventModifierFlags::Control,
        NamedKey::Alt => NSEventModifierFlags::Option,
        NamedKey::Shift => NSEventModifierFlags::Shift,
        NamedKey::CapsLock => NSEventModifierFlags::CapsLock,
        _ => return None,
    };
    let state = match flags.contains(flag) {
        true => KeyState::Down,
        false => KeyState::Up,
    };
    Some(KeyboardEvent::new_without_event(
        state,
        Key::Named(named?),
        code,
        location,
        modifiers(flags),
        false,
        false,
    ))
}

/// The position of a key on the keyboard, and what it does if that is the same in every layout.
fn physical_key(key_code: u16) -> (Code, Option<NamedKey>, Location) {
    use Location::{Left, Numpad, Right, Standard};
    let (code, named, location) = match key_code {
        0x00 => (Code::KeyA, None, Standard),
        0x01 => (Code::KeyS, None, Standard),
        0x02 => (Code::KeyD, None, Standard),
        0x03 => (Code::KeyF, None, Standard),
        0x04 => (Code::KeyH, None, Standard),
        0x05 => (Code::KeyG, None, Standard),
        0x06 => (Code::KeyZ, None, Standard),
        0x07 => (Code::KeyX, None, Standard),
        0x08 => (Code::KeyC, None, Standard),
        0x09 => (Code::KeyV, None, Standard),
        0x0a => (Code::IntlBackslash, None, Standard),
        0x0b => (Code::KeyB, None, Standard),
        0x0c => (Code::KeyQ, None, Standard),
        0x0d => (Code::KeyW, None, Standard),
        0x0e => (Code::KeyE, None, Standard),
        0x0f => (Code::KeyR, None, Standard),
        0x10 => (Code::KeyY, None, Standard),
        0x11 => (Code::KeyT, None, Standard),
        0x12 => (Code::Digit1, None, Standard),
        0x13 => (Code::Digit2, None, Standard),
        0x14 => (Code::Digit3, None, Standard),
        0x15 => (Code::Digit4, None, Standard),
        0x16 => (Code::Digit6, None, Standard),
        0x17 => (Code::Digit5, None, Standard),
        0x18 => (Code::Equal, None, Standard),
        0x19 => (Code::Digit9, None, Standard),
        0x1a => (Code::Digit7, None, Standard),
        0x1b => (Code::Minus, None, Standard),
        0x1c => (Code::Digit8, None, Standard),
        0x1d => (Code::Digit0, None, Standard),
        0x1e => (Code::BracketRight, None, Standard),
        0x1f => (Code::KeyO, None, Standard),
        0x20 => (Code::KeyU, None, Standard),
        0x21 => (Code::BracketLeft, None, Standard),
        0x22 => (Code::KeyI, None, Standard),
        0x23 => (Code::KeyP, None, Standard),
        0x24 => (Code::Enter, Some(NamedKey::Enter), Standard),
        0x25 => (Code::KeyL, None, Standard),
        0x26 => (Code::KeyJ, None, Standard),
        0x27 => (Code::Quote, None, Standard),
        0x28 => (Code::KeyK, None, Standard),
        0x29 => (Code::Semicolon, None, Standard),
        0x2a => (Code::Backslash, None, Standard),
        0x2b => (Code::Comma, None, Standard),
        0x2c => (Code::Slash, None, Standard),
        0x2d => (Code::KeyN, None, Standard),
        0x2e => (Code::KeyM, None, Standard),
        0x2f => (Code::Period, None, Standard),
        0x30 => (Code::Tab, Some(NamedKey::Tab), Standard),
        0x31 => (Code::Space, None, Standard),
        0x32 => (Code::Backquote, None, Standard),
        0x33 => (Code::Backspace, Some(NamedKey::Backspace), Standard),
        0x35 => (Code::Escape, Some(NamedKey::Escape), Standard),
        0x36 => (Code::MetaRight, Some(NamedKey::Meta), Right),
        0x37 => (Code::MetaLeft, Some(NamedKey::Meta), Left),
        0x38 => (Code::ShiftLeft, Some(NamedKey::Shift), Left),
        0x39 => (Code::CapsLock, Some(NamedKey::CapsLock), Standard),
        0x3a => (Code::AltLeft, Some(NamedKey::Alt), Left),
        0x3b => (Code::ControlLeft, Some(NamedKey::Control), Left),
        0x3c => (Code::ShiftRight, Some(NamedKey::Shift), Right),
        0x3d => (Code::AltRight, Some(NamedKey::Alt), Right),
        0x3e => (Code::ControlRight, Some(NamedKey::Control), Right),
        0x41 => (Code::NumpadDecimal, None, Numpad),
        0x43 => (Code::NumpadMultiply, None, Numpad),
        0x45 => (Code::NumpadAdd, None, Numpad),
        0x47 => (Code::NumLock, Some(NamedKey::Clear), Numpad),
        0x4b => (Code::NumpadDivide, None, Numpad),
        0x4c => (Code::NumpadEnter, Some(NamedKey::Enter), Numpad),
        0x4e => (Code::NumpadSubtract, None, Numpad),
        0x51 => (Code::NumpadEqual, None, Numpad),
        0x52 => (Code::Numpad0, None, Numpad),
        0x53 => (Code::Numpad1, None, Numpad),
        0x54 => (Code::Numpad2, None, Numpad),
        0x55 => (Code::Numpad3, None, Numpad),
        0x56 => (Code::Numpad4, None, Numpad),
        0x57 => (Code::Numpad5, None, Numpad),
        0x58 => (Code::Numpad6, None, Numpad),
        0x59 => (Code::Numpad7, None, Numpad),
        0x5b => (Code::Numpad8, None, Numpad),
        0x5c => (Code::Numpad9, None, Numpad),
        0x60 => (Code::F5, Some(NamedKey::F5), Standard),
        0x61 => (Code::F6, Some(NamedKey::F6), Standard),
        0x62 => (Code::F7, Some(NamedKey::F7), Standard),
        0x63 => (Code::F3, Some(NamedKey::F3), Standard),
        0x64 => (Code::F8, Some(NamedKey::F8), Standard),
        0x65 => (Code::F9, Some(NamedKey::F9), Standard),
        0x67 => (Code::F11, Some(NamedKey::F11), Standard),
        0x6d => (Code::F10, Some(NamedKey::F10), Standard),
        0x6f => (Code::F12, Some(NamedKey::F12), Standard),
        0x73 => (Code::Home, Some(NamedKey::Home), Standard),
        0x74 => (Code::PageUp, Some(NamedKey::PageUp), Standard),
        0x75 => (Code::Delete, Some(NamedKey::Delete), Standard),
        0x76 => (Code::F4, Some(NamedKey::F4), Standard),
        0x77 => (Code::End, Some(NamedKey::End), Standard),
        0x78 => (Code::F2, Some(NamedKey::F2), Standard),
        0x79 => (Code::PageDown, Some(NamedKey::PageDown), Standard),
        0x7a => (Code::F1, Some(NamedKey::F1), Standard),
        0x7b => (Code::ArrowLeft, Some(NamedKey::ArrowLeft), Standard),
        0x7c => (Code::ArrowRight, Some(NamedKey::ArrowRight), Standard),
        0x7d => (Code::ArrowDown, Some(NamedKey::ArrowDown), Standard),
        0x7e => (Code::ArrowUp, Some(NamedKey::ArrowUp), Standard),
        _ => (Code::Unidentified, None, Standard),
    };
    (code, named, location)
}
