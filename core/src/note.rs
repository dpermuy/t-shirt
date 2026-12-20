/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The text of notes: lines of plain text, bullets and to-dos, with bold, italic and struck-out
//! parts, kept as Markdown: `**bold**`, `*italic*`, `~~struck out~~`, `- bullet`, `- [ ] to-do`
//! and `- [x] done`, indented by two spaces a level.

/// What a line is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Text,
    Bullet,
    /// A to-do, and whether it is done.
    Todo(bool),
}

/// A part of a line with one look.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
}

impl Span {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    /// How many levels in the line is.
    pub indent: usize,
    pub spans: Vec<Span>,
}

impl Line {
    /// The line's text without its look.
    pub fn text(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }
}

/// The lines of a note's Markdown.
pub fn parse(markdown: &str) -> Vec<Line> {
    markdown.split('\n').map(parse_line).collect()
}

fn parse_line(line: &str) -> Line {
    let rest = line.trim_start_matches(' ');
    let indent = (line.len() - rest.len()) / 2;
    let rest = &line[indent * 2..];
    let (kind, text) = if let Some(text) = rest
        .strip_prefix("- [ ] ")
        .or_else(|| (rest == "- [ ]").then_some(""))
    {
        (LineKind::Todo(false), text)
    } else if let Some(text) = ["- [x] ", "- [X] "]
        .iter()
        .find_map(|prefix| rest.strip_prefix(prefix))
        .or_else(|| (rest == "- [x]" || rest == "- [X]").then_some(""))
    {
        (LineKind::Todo(true), text)
    } else if let Some(text) = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))
        .or_else(|| (rest == "-").then_some(""))
    {
        (LineKind::Bullet, text)
    } else {
        (LineKind::Text, rest)
    };
    Line {
        kind,
        indent,
        spans: parse_spans(text),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    Bold,
    Italic,
    Strike,
}

enum Token {
    Text(char),
    Mark {
        mark: Mark,
        raw: &'static str,
        /// Whether there is text right after it, so that it can open, and right before it, so
        /// that it can close.
        can_open: bool,
        can_close: bool,
    },
}

/// The parts of a line's text, by their look. A mark counts only with a mark of its kind to
/// pair with, opening before text and closing after it.
fn parse_spans(text: &str) -> Vec<Span> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let character = chars[index];
        let run = chars[index..]
            .iter()
            .take_while(|other| **other == character)
            .count();
        let before = index.checked_sub(1).map(|at| chars[at]);
        let after = chars.get(index + run).copied();
        let can_open = after.is_some_and(|after| !after.is_whitespace());
        let can_close = before.is_some_and(|before| !before.is_whitespace());
        let marks: &[(Mark, &'static str)] = match (character, run) {
            ('\\', _) if index + 1 < chars.len() => {
                tokens.push(Token::Text(chars[index + 1]));
                index += 2;
                continue;
            },
            ('*', 1) => &[(Mark::Italic, "*")],
            ('*', 2) => &[(Mark::Bold, "**")],
            ('*', 3) => &[(Mark::Bold, "**"), (Mark::Italic, "*")],
            ('~', 2) => &[(Mark::Strike, "~~")],
            _ => &[],
        };
        if marks.is_empty() {
            tokens.extend(chars[index..index + run].iter().map(|c| Token::Text(*c)));
        } else {
            // Closing marks come in the opposite order of opening ones.
            let ordered: Vec<_> = match can_close && !can_open {
                true => marks.iter().rev().collect(),
                false => marks.iter().collect(),
            };
            for (mark, raw) in ordered {
                tokens.push(Token::Mark {
                    mark: *mark,
                    raw,
                    can_open,
                    can_close,
                });
            }
        }
        index += run;
    }

    // Pair the marks of each kind.
    let mut paired = vec![false; tokens.len()];
    for kind in [Mark::Bold, Mark::Italic, Mark::Strike] {
        let mut open = None;
        for (at, token) in tokens.iter().enumerate() {
            let Token::Mark {
                mark,
                can_open,
                can_close,
                ..
            } = token
            else {
                continue;
            };
            if *mark != kind {
                continue;
            }
            match open {
                Some(opened) if *can_close => {
                    paired[opened] = true;
                    paired[at] = true;
                    open = None;
                },
                None if *can_open => open = Some(at),
                _ => {},
            }
        }
    }

    let mut spans: Vec<Span> = Vec::new();
    let mut look = Span::default();
    let push = |text: &str, look: &Span, spans: &mut Vec<Span>| match spans.last_mut() {
        Some(last)
            if (last.bold, last.italic, last.strike) == (look.bold, look.italic, look.strike) =>
        {
            last.text.push_str(text)
        },
        _ => spans.push(Span {
            text: text.to_owned(),
            ..look.clone()
        }),
    };
    for (at, token) in tokens.iter().enumerate() {
        match token {
            Token::Text(character) => push(&character.to_string(), &look, &mut spans),
            Token::Mark { mark, .. } if paired[at] => match mark {
                Mark::Bold => look.bold = !look.bold,
                Mark::Italic => look.italic = !look.italic,
                Mark::Strike => look.strike = !look.strike,
            },
            Token::Mark { raw, .. } => push(raw, &look, &mut spans),
        }
    }
    spans.retain(|span| !span.text.is_empty());
    spans
}

/// The Markdown of lines.
pub fn write(lines: &[Line]) -> String {
    lines.iter().map(write_line).collect::<Vec<_>>().join("\n")
}

fn write_line(line: &Line) -> String {
    let mut text: String = line.spans.iter().map(write_span).collect();
    // Text that would read as a bullet or a to-do keeps being text.
    match line.kind {
        LineKind::Text if text.starts_with("- ") || text == "-" => text.insert(0, '\\'),
        LineKind::Bullet if text.starts_with("[ ]") || text.starts_with("[x]") => {
            text.insert(0, '\\')
        },
        _ => {},
    }
    let prefix = match line.kind {
        LineKind::Text => "",
        LineKind::Bullet => "- ",
        LineKind::Todo(false) => "- [ ] ",
        LineKind::Todo(true) => "- [x] ",
    };
    let mut result = format!("{}{prefix}{text}", "  ".repeat(line.indent));
    if line.kind != LineKind::Text && line.spans.is_empty() {
        // No space at the end of an empty bullet or to-do.
        result.truncate(result.trim_end().len());
    }
    result
}

fn write_span(span: &Span) -> String {
    let escaped: String = span
        .text
        .chars()
        .flat_map(|character| match character {
            '\\' | '*' | '~' => vec!['\\', character],
            _ => vec![character],
        })
        .collect();
    // Marks only open before text and close after it, so spaces go outside of them.
    let core = escaped.trim();
    if core.is_empty() {
        return escaped;
    }
    let start = escaped.len() - escaped.trim_start().len();
    let end = start + core.len();
    let mut opening = String::new();
    if span.strike {
        opening.push_str("~~");
    }
    if span.bold {
        opening.push_str("**");
    }
    if span.italic {
        opening.push('*');
    }
    let closing: String = opening.chars().rev().collect();
    format!(
        "{}{opening}{core}{closing}{}",
        &escaped[..start],
        &escaped[end..]
    )
}

/// A note as text to read, without Markdown: bullets as `•`, to-dos as `☐` or `☑`.
pub fn plain(markdown: &str) -> String {
    parse(markdown)
        .iter()
        .map(|line| {
            let marker = match line.kind {
                LineKind::Text => "",
                LineKind::Bullet => "• ",
                LineKind::Todo(false) => "☐ ",
                LineKind::Todo(true) => "☑ ",
            };
            format!("{}{marker}{}", "  ".repeat(line.indent), line.text())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(text: &str, bold: bool, italic: bool, strike: bool) -> Span {
        Span {
            text: text.to_owned(),
            bold,
            italic,
            strike,
        }
    }

    #[test]
    fn reads_the_look_of_text() {
        let lines = parse("Plain **bold** and *slanted* and ~~gone~~, ***both***");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].kind, LineKind::Text);
        assert_eq!(
            lines[0].spans,
            [
                span("Plain ", false, false, false),
                span("bold", true, false, false),
                span(" and ", false, false, false),
                span("slanted", false, true, false),
                span(" and ", false, false, false),
                span("gone", false, false, true),
                span(", ", false, false, false),
                span("both", true, true, false),
            ]
        );
    }

    #[test]
    fn reads_bullets_and_to_dos() {
        let lines = parse("Groceries\n- milk\n  - oat\n- [ ] call Ada\n- [x] pay rent\n\n* eggs");
        let kinds: Vec<_> = lines
            .iter()
            .map(|line| (line.kind, line.indent, line.text()))
            .collect();
        assert_eq!(
            kinds,
            [
                (LineKind::Text, 0, "Groceries".to_owned()),
                (LineKind::Bullet, 0, "milk".to_owned()),
                (LineKind::Bullet, 1, "oat".to_owned()),
                (LineKind::Todo(false), 0, "call Ada".to_owned()),
                (LineKind::Todo(true), 0, "pay rent".to_owned()),
                (LineKind::Text, 0, String::new()),
                (LineKind::Bullet, 0, "eggs".to_owned()),
            ]
        );
    }

    #[test]
    fn leaves_lone_marks_as_they_are() {
        for text in [
            "2 * 3 = 6",
            "a ~ b",
            "**not closed",
            "snake_case_name",
            "x*",
        ] {
            let lines = parse(text);
            assert_eq!(lines[0].spans, [Span::plain(text)], "{text}");
        }
    }

    #[test]
    fn writes_what_it_reads() {
        for markdown in [
            "Plain **bold** and *slanted* and ~~gone~~",
            "- milk\n  - oat\n- [ ] call Ada\n- [x] pay rent",
            "***both*** then ~~**struck bold**~~",
            "",
            "one\n\ntwo",
        ] {
            assert_eq!(write(&parse(markdown)), markdown, "{markdown}");
        }
    }

    #[test]
    fn keeps_marks_that_are_text() {
        let lines = vec![
            Line {
                kind: LineKind::Text,
                indent: 0,
                spans: vec![Span::plain("- not a bullet, 2*3, ~~ and \\")],
            },
            Line {
                kind: LineKind::Bullet,
                indent: 0,
                spans: vec![Span::plain("[ ] not a to-do")],
            },
        ];
        assert_eq!(parse(&write(&lines)), lines);
    }

    #[test]
    fn shows_notes_as_text_to_read() {
        assert_eq!(
            plain("**Groceries**\n- milk\n- [ ] eggs\n- [x] bread\n  - ~~rye~~"),
            "Groceries\n• milk\n☐ eggs\n☑ bread\n  • rye"
        );
    }
}
