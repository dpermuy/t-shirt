/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Formatting in notes: bold, italic and struck-out text, bullets and to-dos, shown as they look
//! while the note keeps them as Markdown (see `linktree::note`).
//!
//! The look of text is kept in attributes of the app's own, from which the fonts and lines are
//! drawn again after every change, so that pasted text takes the look of the note. Bullets and
//! to-dos are characters at the start of their lines, `•`, `☐` and `☑`, after a tab for every
//! level they are in.

use linktree::note::{Line, LineKind, Span};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, Message};
use objc2_app_kit::{
    NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSLinkAttributeName,
    NSMutableParagraphStyle, NSParagraphStyleAttributeName, NSStrikethroughStyleAttributeName,
    NSTextStorage, NSTextView,
};
use objc2_foundation::{
    NSAttributedString, NSCopying, NSDictionary, NSMutableAttributedString, NSMutableCopying,
    NSNumber, NSRange, NSString,
};

/// The size of a note's text.
const SIZE: f64 = 15.0;
/// How far a level of bullets or to-dos is in.
const LEVEL: f64 = 24.0;
/// What a to-do's box links to, so that clicking it reaches the app.
pub const TODO_LINK: &str = "tee-todo:";

const BOLD: &str = "TeeBold";
const ITALIC: &str = "TeeItalic";
const STRIKE: &str = "TeeStrike";
/// Marks the `•`, `☐` or `☑` at the start of a line.
const MARKER: &str = "TeeMarker";

/// A change of look that the Format menu or the note's buttons ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Bold,
    Italic,
    Strike,
    Bullet,
    Todo,
}

fn marker_text(kind: LineKind) -> &'static str {
    match kind {
        LineKind::Text => "",
        LineKind::Bullet => "• ",
        LineKind::Todo(false) => "☐ ",
        LineKind::Todo(true) => "☑ ",
    }
}

fn storage_of(text_view: &NSTextView) -> Option<Retained<NSTextStorage>> {
    // SAFETY: Text views always have their storage.
    unsafe { text_view.textStorage() }
}

/// The italic of a font: its own, or the font slanted, for fonts without one.
fn italic(font: &NSFont) -> Retained<NSFont> {
    let mtm = objc2::MainThreadMarker::new().expect("Notes are drawn on the main thread");
    let manager = objc2_app_kit::NSFontManager::sharedFontManager(mtm);
    let converted =
        manager.convertFont_toHaveTrait(font, objc2_app_kit::NSFontTraitMask::ItalicFontMask);
    let is_italic = manager
        .traitsOfFont(&converted)
        .contains(objc2_app_kit::NSFontTraitMask::ItalicFontMask);
    if is_italic {
        return converted;
    }
    let slant = objc2_foundation::NSAffineTransform::transform();
    let size = font.pointSize();
    slant.setTransformStruct(objc2_foundation::NSAffineTransformStruct {
        m11: size,
        m12: 0.0,
        tX: 0.0,
        m21: size * 0.2,
        m22: size,
        tY: 0.0,
    });
    NSFont::fontWithDescriptor_textTransform(&font.fontDescriptor(), Some(&slant))
        .unwrap_or_else(|| font.retain())
}

fn name(text: &str) -> Retained<NSString> {
    NSString::from_str(text)
}

/// The attributes of the app's own for a look, which `restyle` draws from.
fn look_attributes(bold: bool, italic: bool, strike: bool) -> Vec<(&'static str, bool)> {
    vec![(BOLD, bold), (ITALIC, italic), (STRIKE, strike)]
}

/// Show a note's Markdown in a text view.
pub fn show(text_view: &NSTextView, markdown: &str) {
    let result = NSMutableAttributedString::new();
    let lines = linktree::note::parse(markdown);
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            append(&result, "\n", &[]);
        }
        append(&result, &"\t".repeat(line.indent), &[]);
        if line.kind != LineKind::Text {
            append(&result, marker_text(line.kind), &[(MARKER, true)]);
        }
        for span in &line.spans {
            append(
                &result,
                &span.text,
                &look_attributes(span.bold, span.italic, span.strike),
            );
        }
    }
    if let Some(storage) = storage_of(text_view) {
        storage.setAttributedString(&result);
        restyle(text_view);
    }
}

fn append(result: &NSMutableAttributedString, text: &str, flags: &[(&str, bool)]) {
    if text.is_empty() {
        return;
    }
    let part = NSMutableAttributedString::from_nsstring(&name(text));
    let range = NSRange::new(0, part.length());
    for (flag, is_on) in flags {
        if *is_on {
            // SAFETY: The value is a number, which any attribute may have.
            unsafe { part.addAttribute_value_range(&name(flag), &NSNumber::new_bool(true), range) };
        }
    }
    result.appendAttributedString(&part);
}

/// The Markdown of what a text view shows.
pub fn markdown(text_view: &NSTextView) -> String {
    let Some(storage) = storage_of(text_view) else {
        return String::new();
    };
    linktree::note::write(&lines_of(&storage))
}

/// The lines of a text, from its characters and the app's own attributes.
fn lines_of(text: &NSAttributedString) -> Vec<Line> {
    let mut lines = vec![Line {
        kind: LineKind::Text,
        indent: 0,
        spans: Vec::new(),
    }];
    let length = text.length();
    let mut index = 0;
    while index < length {
        let mut range = NSRange::new(0, 0);
        // SAFETY: The index is within the text.
        let attributes = unsafe { text.attributesAtIndex_effectiveRange(index, &mut range) };
        let has = |flag: &str| {
            attributes
                .objectForKey(&name(flag))
                .and_then(|value| value.downcast::<NSNumber>().ok())
                .is_some_and(|value| value.as_bool())
        };
        let chunk = text.string().substringWithRange(range).to_string();
        let is_marker = has(MARKER);
        let (bold, italic, strike) = (has(BOLD), has(ITALIC), has(STRIKE));
        for (part_index, part) in chunk.split('\n').enumerate() {
            if part_index > 0 {
                lines.push(Line {
                    kind: LineKind::Text,
                    indent: 0,
                    spans: Vec::new(),
                });
            }
            let line = lines.last_mut().expect("There is always a line");
            let mut part = part;
            // Tabs before anything else on the line are its level.
            if line.spans.is_empty() && line.kind == LineKind::Text || is_marker {
                let rest = part.trim_start_matches('\t');
                if line.spans.is_empty() {
                    line.indent += part.len() - rest.len();
                }
                part = rest;
            }
            if is_marker {
                let symbol = part.trim();
                line.kind = match symbol {
                    "☐" => LineKind::Todo(false),
                    "☑" => LineKind::Todo(true),
                    "" => line.kind,
                    _ => LineKind::Bullet,
                };
                continue;
            }
            if part.is_empty() {
                continue;
            }
            match line.spans.last_mut() {
                Some(last) if (last.bold, last.italic, last.strike) == (bold, italic, strike) => {
                    last.text.push_str(part)
                },
                _ => line.spans.push(Span {
                    text: part.to_owned(),
                    bold,
                    italic,
                    strike,
                }),
            }
        }
        index = range.location + range.length;
    }
    lines
}

/// Draw the text's look again from the app's own attributes: fonts, lines through text, the
/// bullets and boxes, and how far lines are in.
pub fn restyle(text_view: &NSTextView) {
    let Some(storage) = storage_of(text_view) else {
        return;
    };
    let length = storage.length();
    let regular = crate::ui::font(SIZE, 0.0);
    let bold = crate::ui::bold_font(SIZE);
    let foreground = crate::theme::foreground();
    storage.beginEditing();
    let mut index = 0;
    while index < length {
        let mut range = NSRange::new(0, 0);
        // SAFETY: The index is within the text.
        let attributes = unsafe { storage.attributesAtIndex_effectiveRange(index, &mut range) };
        let has = |flag: &str| {
            attributes
                .objectForKey(&name(flag))
                .and_then(|value| value.downcast::<NSNumber>().ok())
                .is_some_and(|value| value.as_bool())
        };
        let keys: Vec<Retained<NSString>> = [BOLD, ITALIC, STRIKE, MARKER]
            .iter()
            .filter(|flag| has(flag))
            .map(|flag| name(flag))
            .collect();
        let mut values: Vec<Retained<AnyObject>> = keys
            .iter()
            .map(|_| {
                Retained::into_super(Retained::into_super(Retained::into_super(
                    NSNumber::new_bool(true),
                )))
            })
            .collect();
        let mut keys = keys;
        // SAFETY: The constants are always there, and each value has the type its name asks
        // for.
        unsafe {
            keys.push(NSFontAttributeName.copy());
            let font = match has(BOLD) {
                true => bold.clone(),
                false => regular.clone(),
            };
            let font = match has(ITALIC) {
                true => italic(&font),
                false => font,
            };
            values.push(Retained::into_super(Retained::into_super(font)));
            keys.push(NSForegroundColorAttributeName.copy());
            values.push(Retained::into_super(Retained::into_super(
                foreground.clone(),
            )));
            if has(STRIKE) {
                keys.push(NSStrikethroughStyleAttributeName.copy());
                values.push(Retained::into_super(Retained::into_super(
                    Retained::into_super(NSNumber::new_isize(1)),
                )));
            }
            if has(MARKER) {
                let chunk = storage.string().substringWithRange(range).to_string();
                if chunk.contains('☐') || chunk.contains('☑') {
                    keys.push(NSLinkAttributeName.copy());
                    values.push(Retained::into_super(Retained::into_super(name(TODO_LINK))));
                }
            }
        }
        let key_refs: Vec<&NSString> = keys.iter().map(|key| &**key).collect();
        let value_refs: Vec<&AnyObject> = values.iter().map(|value| &**value).collect();
        let attributes = NSDictionary::from_slices(&key_refs, &value_refs);
        // SAFETY: The attributes have the types their names ask for.
        unsafe { storage.setAttributes_range(Some(&attributes), range) };
        index = range.location + range.length;
    }
    indent_lines(&storage);
    storage.endEditing();
}

/// Wrapped lines of bullets and to-dos line up with their text, after the marker.
fn indent_lines(storage: &NSMutableAttributedString) {
    let text = storage.string();
    let length = text.length();
    let mut start = 0;
    while start < length {
        let line = text.lineRangeForRange(NSRange::new(start, 0));
        let content = text.substringWithRange(line).to_string();
        let rest = content.trim_start_matches('\t');
        let level = content.len() - rest.len();
        let has_marker = rest.starts_with('•') || rest.starts_with('☐') || rest.starts_with('☑');
        let style = NSMutableParagraphStyle::new();
        let width = LEVEL * level as f64 + if has_marker { SIZE * 1.2 } else { 0.0 };
        style.setHeadIndent(width);
        style.setParagraphSpacing(2.0);
        let tabs: Vec<_> = (1..=8)
            .map(|level| {
                // SAFETY: An empty dictionary is valid options.
                unsafe {
                    objc2_app_kit::NSTextTab::initWithTextAlignment_location_options(
                        objc2_app_kit::NSTextTab::alloc(),
                        objc2_app_kit::NSTextAlignment::Left,
                        LEVEL * level as f64,
                        &NSDictionary::new(),
                    )
                }
            })
            .collect();
        style.setTabStops(Some(&objc2_foundation::NSArray::from_retained_slice(&tabs)));
        // SAFETY: The value is a paragraph style, as the name asks for.
        unsafe {
            storage.addAttribute_value_range(NSParagraphStyleAttributeName, &style, line);
        }
        if line.length == 0 {
            break;
        }
        start = line.location + line.length;
    }
}

/// Keep what is typed from taking on a marker or a link from the character before it.
pub fn clean_typing(text_view: &NSTextView) {
    let attributes = text_view.typingAttributes();
    let mutable = attributes.mutableCopy();
    for key in [MARKER] {
        mutable.removeObjectForKey(&name(key));
    }
    // SAFETY: The constant is always there.
    mutable.removeObjectForKey(unsafe { NSLinkAttributeName });
    // SAFETY: The attributes are ones the text view had.
    unsafe { text_view.setTypingAttributes(&mutable) };
}

/// A marker for the start of a line, `•`, `☐` or `☑` and a space.
fn marker(kind: LineKind) -> Retained<NSMutableAttributedString> {
    let result = NSMutableAttributedString::new();
    append(&result, marker_text(kind), &[(MARKER, true)]);
    result
}

fn plain_text(text: &str) -> Retained<NSMutableAttributedString> {
    NSMutableAttributedString::from_nsstring(&name(text))
}

/// Replace a range with text as typing would: with undo, and telling the delegate.
fn replace(text_view: &NSTextView, range: NSRange, text: &NSAttributedString) {
    let Some(storage) = storage_of(text_view) else {
        return;
    };
    if text_view.shouldChangeTextInRange_replacementString(range, Some(&text.string())) {
        storage.replaceCharactersInRange_withAttributedString(range, text);
        text_view.didChangeText();
    }
}

/// A line of the text: its range without the line break, how many tabs start it, and the kind
/// of marker after them.
struct TextLine {
    range: NSRange,
    tabs: usize,
    kind: LineKind,
    /// The text after the marker.
    content: String,
}

fn line_at(text_view: &NSTextView, location: usize) -> Option<TextLine> {
    let storage = storage_of(text_view)?;
    let text = storage.string();
    let mut range = text.lineRangeForRange(NSRange::new(location, 0));
    let mut line = text.substringWithRange(range).to_string();
    if line.ends_with('\n') {
        line.pop();
        range.length -= 1;
    }
    let rest = line.trim_start_matches('\t');
    let tabs = line.len() - rest.len();
    let (kind, content) = match rest.chars().next() {
        Some('•') => (LineKind::Bullet, rest.trim_start_matches('•')),
        Some('☐') => (LineKind::Todo(false), rest.trim_start_matches('☐')),
        Some('☑') => (LineKind::Todo(true), rest.trim_start_matches('☑')),
        _ => (LineKind::Text, rest),
    };
    let content = content.strip_prefix(' ').unwrap_or(content).to_owned();
    Some(TextLine {
        range,
        tabs,
        kind,
        content,
    })
}

/// The range of a line's marker, after its tabs, in UTF-16 units: one character and a space.
fn marker_range(line: &TextLine) -> NSRange {
    let length = match line.kind {
        LineKind::Text => 0,
        _ => (line.range.length - line.tabs).min(2),
    };
    NSRange::new(line.range.location + line.tabs, length)
}

/// Before text changes as typed: a space after `-`, `*`, `[]` or `[ ]` at the start of a line
/// makes it a bullet or a to-do. Returns whether the change should go ahead as typed.
pub fn should_change(text_view: &NSTextView, range: NSRange, replacement: Option<&str>) -> bool {
    clean_typing(text_view);
    if replacement != Some(" ") || range.length != 0 {
        return true;
    }
    let Some(line) = line_at(text_view, range.location) else {
        return true;
    };
    if line.kind != LineKind::Text {
        return true;
    }
    let start = line.range.location + line.tabs;
    let Some(storage) = storage_of(text_view) else {
        return true;
    };
    let typed = storage
        .string()
        .substringWithRange(NSRange::new(start, range.location.saturating_sub(start)))
        .to_string();
    let kind = match typed.as_str() {
        "-" | "*" => LineKind::Bullet,
        "[]" | "[ ]" => LineKind::Todo(false),
        _ => return true,
    };
    replace(
        text_view,
        NSRange::new(start, range.location - start),
        &marker(kind),
    );
    text_view.setSelectedRange(NSRange::new(start + 2, 0));
    false
}

/// Return, Tab and Shift-Tab on bullets and to-dos. Returns whether it took care of the key.
pub fn do_command(text_view: &NSTextView, command: &str) -> bool {
    let selection = text_view.selectedRange();
    let Some(line) = line_at(text_view, selection.location) else {
        return false;
    };
    if line.kind == LineKind::Text {
        return false;
    }
    match command {
        "insertNewline:" if selection.length == 0 => {
            if line.content.trim().is_empty() {
                // Return on an empty bullet or to-do ends the list.
                replace(
                    text_view,
                    NSRange::new(line.range.location, line.range.length),
                    &plain_text(""),
                );
            } else {
                let next = plain_text(&format!("\n{}", "\t".repeat(line.tabs)));
                let kind = match line.kind {
                    LineKind::Todo(_) => LineKind::Todo(false),
                    kind => kind,
                };
                next.appendAttributedString(&marker(kind));
                let length = next.length();
                replace(text_view, selection, &next);
                text_view.setSelectedRange(NSRange::new(selection.location + length, 0));
            }
            true
        },
        "insertTab:" => {
            replace(
                text_view,
                NSRange::new(line.range.location, 0),
                &plain_text("\t"),
            );
            true
        },
        "insertBacktab:" => {
            if line.tabs > 0 {
                replace(
                    text_view,
                    NSRange::new(line.range.location, 1),
                    &plain_text(""),
                );
            }
            true
        },
        _ => false,
    }
}

/// Clicking a to-do's box ticks it, or takes the tick away.
pub fn toggle_todo(text_view: &NSTextView, index: usize) {
    let Some(line) = line_at(text_view, index) else {
        return;
    };
    let kind = match line.kind {
        LineKind::Todo(done) => LineKind::Todo(!done),
        _ => return,
    };
    let selection = text_view.selectedRange();
    replace(text_view, marker_range(&line), &marker(kind));
    text_view.setSelectedRange(selection);
}

/// Make the selected text bold, italic or struck out, or the selected lines bullets or to-dos,
/// or take that away if they all are already.
pub fn format(text_view: &NSTextView, format: Format) {
    let flag = match format {
        Format::Bold => BOLD,
        Format::Italic => ITALIC,
        Format::Strike => STRIKE,
        Format::Bullet => return toggle_lines(text_view, LineKind::Bullet),
        Format::Todo => return toggle_lines(text_view, LineKind::Todo(false)),
    };
    let Some(storage) = storage_of(text_view) else {
        return;
    };
    let selection = text_view.selectedRange();
    if selection.length == 0 {
        // What is typed next.
        let attributes = text_view.typingAttributes();
        let is_on = attributes
            .objectForKey(&name(flag))
            .and_then(|value| value.downcast::<NSNumber>().ok())
            .is_some_and(|value| value.as_bool());
        let mutable = attributes.mutableCopy();
        match is_on {
            true => mutable.removeObjectForKey(&name(flag)),
            false => mutable.insert(&*name(flag), &*NSNumber::new_bool(true)),
        }
        // SAFETY: The attributes are ones the text view had, and a number.
        unsafe { text_view.setTypingAttributes(&mutable) };
        return;
    }
    // Every part of the selection already has it: take it away.
    let mut all_on = true;
    let mut index = selection.location;
    let end = selection.location + selection.length;
    while index < end {
        let mut range = NSRange::new(0, 0);
        // SAFETY: The index is within the text.
        let value = unsafe {
            storage.attribute_atIndex_longestEffectiveRange_inRange(
                &name(flag),
                index,
                &mut range,
                selection,
            )
        };
        let is_on = value
            .and_then(|value| value.downcast::<NSNumber>().ok())
            .is_some_and(|value| value.as_bool());
        all_on &= is_on;
        index = range.location + range.length.max(1);
    }
    if !text_view.shouldChangeTextInRange_replacementString(selection, None) {
        return;
    }
    match all_on {
        true => storage.removeAttribute_range(&name(flag), selection),
        // SAFETY: The value is a number, which any attribute may have.
        false => unsafe {
            storage.addAttribute_value_range(&name(flag), &NSNumber::new_bool(true), selection)
        },
    }
    text_view.didChangeText();
}

fn toggle_lines(text_view: &NSTextView, kind: LineKind) {
    let Some(storage) = storage_of(text_view) else {
        return;
    };
    let selection = text_view.selectedRange();
    // The lines of the selection, from the last, so that changes leave the others in place.
    let mut lines = Vec::new();
    let mut location = selection.location;
    loop {
        let Some(line) = line_at(text_view, location) else {
            break;
        };
        let next = line.range.location + line.range.length + 1;
        lines.push(line);
        if next > selection.location + selection.length || next > storage.length() {
            break;
        }
        location = next;
    }
    let same = |other: LineKind| {
        matches!(
            (other, kind),
            (LineKind::Bullet, LineKind::Bullet) | (LineKind::Todo(_), LineKind::Todo(_))
        )
    };
    let all_same = lines.iter().all(|line| same(line.kind));
    for line in lines.iter().rev() {
        let new = match all_same {
            true => plain_text(""),
            false => marker(kind),
        };
        replace(text_view, marker_range(line), &new);
    }
}
