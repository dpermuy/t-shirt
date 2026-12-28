/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::fmt::{Display, Formatter};
use std::str::FromStr;

use crate::Settings;

/// Names for keys that do not produce a character, as they are written in the settings.
pub const KEY_NAMES: &[(&str, &str)] = &[("left", "←"), ("right", "→"), ("up", "↑"), ("down", "↓")];

/// A combination of keys.
#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub struct Shortcut {
    /// The main modifier of the system: ⌘ on Macs, and Ctrl elsewhere.
    pub main: bool,
    pub control: bool,
    pub option: bool,
    pub shift: bool,
    /// A lowercase character, or one of [`KEY_NAMES`].
    pub key: String,
}

impl FromStr for Shortcut {
    type Err = ();

    /// Read a shortcut such as `main+shift+left`.
    fn from_str(text: &str) -> Result<Self, ()> {
        let mut result = Self::default();
        let mut parts = text.split('+').peekable();
        while let Some(part) = parts.next() {
            let is_last = parts.peek().is_none();
            match part {
                "main" if !is_last => result.main = true,
                "control" if !is_last => result.control = true,
                "option" if !is_last => result.option = true,
                "shift" if !is_last => result.shift = true,
                key if is_last => {
                    let is_named = KEY_NAMES.iter().any(|(name, _)| *name == key);
                    if !is_named && key.chars().count() != 1 {
                        return Err(());
                    }
                    result.key = key.to_lowercase();
                },
                _ => return Err(()),
            }
        }
        // Anything less would get in the way of typing.
        match result.main || result.control || result.option {
            true => Ok(result),
            false => Err(()),
        }
    }
}

impl Display for Shortcut {
    fn fmt(&self, formatter: &mut Formatter) -> std::fmt::Result {
        let modifiers = [
            (self.main, "main+"),
            (self.control, "control+"),
            (self.option, "option+"),
            (self.shift, "shift+"),
        ];
        for (is_used, name) in modifiers {
            if is_used {
                formatter.write_str(name)?;
            }
        }
        formatter.write_str(&self.key)
    }
}

impl Shortcut {
    /// The shortcut as Macs show it, such as `⇧⌘←`.
    pub fn symbols(&self) -> String {
        let mut result = String::new();
        let modifiers = [
            (self.control, '⌃'),
            (self.option, '⌥'),
            (self.shift, '⇧'),
            (self.main, '⌘'),
        ];
        result.extend(
            modifiers
                .into_iter()
                .filter_map(|(is_used, symbol)| is_used.then_some(symbol)),
        );
        match KEY_NAMES.iter().find(|(name, _)| *name == self.key) {
            Some((_, symbol)) => result.push_str(symbol),
            None => result.push_str(&self.key.to_uppercase()),
        }
        result
    }
}

macro_rules! commands {
    ($($(#[$attribute:meta])* $name:ident, $title:literal, $shortcut:literal, $is_tee:literal;)*) => {
        /// Everything that has a menu item.
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub enum Command {
            $($(#[$attribute])* $name,)*
        }

        impl Command {
            pub const ALL: &[Command] = &[$(Command::$name,)*];

            /// The name of the command in the settings.
            pub fn name(self) -> &'static str {
                match self {
                    $(Command::$name => stringify!($name),)*
                }
            }

            pub fn title(self) -> &'static str {
                match self {
                    $(Command::$name => $title,)*
                }
            }

            fn default_shortcut(self) -> &'static str {
                match self {
                    $(Command::$name => $shortcut,)*
                }
            }

            /// Whether the command is about Tees, so that its shortcut can be changed.
            pub fn is_rebindable(self) -> bool {
                match self {
                    $(Command::$name => $is_tee,)*
                }
            }
        }
    };
}

commands! {
    NewProject, "New Project", "main+option+n", true;
    NewFolder, "New Folder", "", true;
    NewNote, "New Note", "", true;
    NewTee, "New Tee in Project", "main+t", true;
    NewSubtee, "New Subtee", "main+option+t", true;
    NewSideTee, "New Side Tee", "main+option+shift+t", true;
    Duplicate, "Duplicate Tee", "main+shift+d", true;
    Bookmark, "Bookmark This Page", "main+d", true;
    CopyLink, "Copy Link", "main+shift+c", true;
    CopyMarkdown, "Copy Tee as Markdown", "", true;
    EditLink, "Edit Link", "main+l", true;
    EditName, "Edit Name", "main+shift+l", true;
    SetIcon, "Set Icon", "", true;
    ToggleLock, "Lock or Unlock Tee", "main+shift+k", true;
    ToggleMute, "Mute or Unmute Tee", "main+control+m", true;
    Delete, "Delete Tee", "main+w", true;
    DeleteBranch, "Delete Tee and Subtees", "main+shift+w", true;
    UndoDelete, "Undo Delete Tee", "main+shift+t", true;
    CollapseAll, "Collapse Other Tees", "option+l", true;
    Collapse, "Collapse or Select Parent", "main+shift+left", true;
    Expand, "Expand or Select Subtee", "main+shift+right", true;
    SelectAbove, "Select Tee Above", "main+shift+up", true;
    SelectBelow, "Select Tee Below", "main+shift+down", true;
    MoveLeft, "Move Tee Left", "main+option+shift+left", true;
    MoveRight, "Move Tee Right", "main+option+shift+right", true;
    MoveUp, "Move Tee Up", "main+option+shift+up", true;
    MoveDown, "Move Tee Down", "main+option+shift+down", true;
    ToggleLinks, "Open Links in Same Tee", "main+y", true;
    Import, "Import Tees…", "", false;
    ToggleSidebar, "Toggle Sidebar", "main+s", false;
    ToggleHistory, "Toggle History", "main+shift+h", false;
    ToggleDownloads, "Toggle Downloads", "main+shift+j", false;
    ToggleFocus, "Toggle Focus Mode", "main+shift+b", false;
    BlockAdsOnSite, "Block Ads on This Site", "", true;
    ToggleAdBlocker, "Ad Blocker", "", false;
    Extensions, "Extensions…", "", false;
    Print, "Print…", "main+p", false;
    Find, "Find…", "main+f", false;
    ToggleFind, "Toggle Find", "main+shift+f", false;
    FindNext, "Find Next", "main+g", false;
    FindPrevious, "Find Previous", "main+shift+g", false;
    Settings, "Settings…", "main+,", false;
    Sync, "Sync…", "", false;
    Passwords, "Passwords…", "main+option+p", false;
    ActualSize, "Actual Size", "main+0", false;
    ZoomIn, "Zoom In", "main+=", false;
    ZoomOut, "Zoom Out", "main+-", false;
    Back, "Back", "main+[", false;
    Forward, "Forward", "main+]", false;
    Reload, "Reload", "main+r", false;
    ForceReload, "Force Reload", "main+shift+r", false;
    NewWindow, "New Window", "main+n", false;
    NewPrivateWindow, "New Private Window", "main+shift+n", false;
    FullScreen, "Toggle Full Screen", "main+control+f", false;
}

/// The shortcuts of every command, with the user's changes applied.
pub struct Shortcuts<'a>(pub &'a Settings);

impl Shortcuts<'_> {
    pub fn get(&self, command: Command) -> Option<Shortcut> {
        self.0
            .shortcuts
            .get(command.name())
            .filter(|_| command.is_rebindable())
            .map_or(command.default_shortcut(), String::as_str)
            .parse()
            .ok()
    }

    /// The other command that already uses a shortcut.
    pub fn conflict(&self, command: Command, shortcut: &Shortcut) -> Option<Command> {
        Command::ALL
            .iter()
            .copied()
            .find(|other| *other != command && self.get(*other).as_ref() == Some(shortcut))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_and_unique() {
        let settings = Settings::default();
        let shortcuts = Shortcuts(&settings);
        for command in Command::ALL.iter().copied() {
            let Some(shortcut) = shortcuts.get(command) else {
                assert_eq!(command.default_shortcut(), "", "{command:?}");
                continue;
            };
            assert_eq!(shortcuts.conflict(command, &shortcut), None, "{command:?}");
            assert_eq!(shortcut.to_string().parse(), Ok(shortcut));
        }
    }

    #[test]
    fn reading_and_showing() {
        let shortcut: Shortcut = "main+option+shift+left".parse().unwrap();
        assert_eq!(shortcut.symbols(), "⌥⇧⌘←");
        for text in ["", "a", "shift+a", "main", "main+", "main+ab", "x+a"] {
            assert_eq!(text.parse::<Shortcut>(), Err(()), "{text}");
        }
    }

    #[test]
    fn changes() {
        let mut settings = Settings::default();
        let mut set = |command: Command, shortcut: &str| {
            let name = command.name().to_owned();
            settings.shortcuts.insert(name, shortcut.to_owned());
        };
        set(Command::Duplicate, "main+d");
        set(Command::ToggleLock, "");
        set(Command::Reload, "main+x");
        let shortcuts = Shortcuts(&settings);
        let get = |command| shortcuts.get(command).map(|shortcut| shortcut.symbols());
        assert_eq!(get(Command::Duplicate).as_deref(), Some("⌘D"));
        assert_eq!(get(Command::ToggleLock), None);
        assert_eq!(get(Command::Reload).as_deref(), Some("⌘R"));
        let used = "main+d".parse().unwrap();
        assert_eq!(
            shortcuts.conflict(Command::CopyLink, &used),
            Some(Command::Duplicate)
        );
    }
}
