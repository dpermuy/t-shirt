/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Turning the link tree into Markdown, and Markdown into rows.
//!
//! Projects are headings, folders are plain list items, pages are links, and notes are list items
//! that start with 📝 and are followed by quoted text. A line (`---`) ends a project when
//! something that does not belong to it follows.

use crate::{LinkTree, Node, NodeId, NodeKind};

const NOTE: &str = "📝";
/// Asks for the emoji form of the character before it, which is how 📝 looks anyway. It tells a
/// folder with 📝 as its icon apart from a note.
const EMOJI_FORM: char = '\u{FE0F}';

/// A row in an outline. Its parent is the closest row above it that is less deep.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub depth: usize,
    pub node: Node,
}

/// List nodes and everything beneath them.
pub fn entries(tree: &LinkTree, ids: &[NodeId]) -> Vec<Entry> {
    let mut result = Vec::new();
    for root in tree.outermost(ids) {
        let outside = tree.ancestors(root).count();
        for id in tree.branch(root) {
            if let Some(node) = tree.get(id) {
                result.push(Entry {
                    depth: tree.ancestors(id).count() - outside,
                    node: node.clone(),
                });
            }
        }
    }
    result
}

/// Write nodes and everything beneath them as Markdown.
pub fn export(tree: &LinkTree, ids: &[NodeId]) -> String {
    write(&entries(tree, ids))
}

pub fn write(entries: &[Entry]) -> String {
    let mut result = String::new();
    let mut in_project = false;
    for (index, Entry { depth, node }) in entries.iter().enumerate() {
        if node.kind == NodeKind::Project {
            if !result.is_empty() && !result.ends_with("\n\n") {
                result.push('\n');
            }
            result.push_str(&format!("# {}\n\n", with_emoji(node)));
            in_project = true;
            continue;
        }
        let is_parent = entries
            .get(index + 1)
            .is_some_and(|next| next.depth > *depth);
        if node.kind == NodeKind::Page && node.url.is_empty() && !is_parent {
            // A row that was never used.
            continue;
        }
        if *depth == 0 && in_project {
            if !result.ends_with("\n\n") {
                result.push('\n');
            }
            result.push_str("---\n\n");
            in_project = false;
        }
        let indent = "  ".repeat(depth - usize::from(in_project));
        result.push_str(&format!("{indent}- {}\n", item(node)));
        if node.kind == NodeKind::Note && !node.text.is_empty() {
            for line in node.text.split('\n') {
                let space = if line.is_empty() { "" } else { " " };
                result.push_str(&format!("{indent}  >{space}{line}"));
                result.push('\n');
            }
        }
    }
    result
}

fn item(node: &Node) -> String {
    match node.kind {
        NodeKind::Note => format!("{NOTE} {}", with_emoji(node)),
        NodeKind::Page if !node.url.is_empty() => {
            let has_label = !node.name.is_empty() || !node.title.is_empty();
            if !has_label && node.emoji.is_empty() {
                return format!("<{}>", node.url.replace('<', "%3C").replace('>', "%3E"));
            }
            format!("[{}]({})", with_emoji(node), destination(&node.url))
        },
        _ => with_emoji(node),
    }
}

fn with_emoji(node: &Node) -> String {
    let label = escape(node.label());
    match node.emoji.as_str() {
        "" => label,
        NOTE => format!("{NOTE}{EMOJI_FORM} {label}"),
        emoji => format!("{emoji} {label}"),
    }
}

fn destination(url: &str) -> String {
    if url.contains([' ', '(', ')', '<', '>', '\\']) {
        let url = url
            .replace('\\', "\\\\")
            .replace('<', "\\<")
            .replace('>', "\\>");
        return format!("<{url}>");
    }
    url.to_owned()
}

/// Make sure that text does not turn into formatting, and fits on one line.
fn escape(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut result = String::with_capacity(text.len());
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    for (index, character) in text.char_indices() {
        let is_formatting = match character {
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' => true,
            '#' | '+' | '-' => index == 0,
            // `1. Text` is a numbered list.
            '.' | ')' => index == digits && digits > 0,
            // Keep a folder that is named like an address from becoming a page.
            ':' => text.starts_with("http") && text[index..].starts_with("://"),
            _ => false,
        };
        if is_formatting {
            result.push('\\');
        }
        result.push(character);
    }
    result
}

fn unescape(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match characters.peek() {
            Some(next) if character == '\\' && next.is_ascii_punctuation() => {
                result.extend(characters.next());
            },
            _ => result.push(character),
        }
    }
    result
}

/// Read Markdown. Text that is neither a heading, a list item nor a link becomes a note, so that
/// nothing goes missing.
pub fn parse(text: &str) -> Vec<Entry> {
    let mut parser = Parser::default();
    for line in text.lines() {
        parser.line(line);
    }
    parser.entries
}

#[derive(Default)]
struct Parser {
    entries: Vec<Entry>,
    /// The level and the entry of every heading that the current line is under.
    headings: Vec<(usize, usize)>,
    /// The indentation and the entry of every list item that the current line is under.
    items: Vec<(usize, usize)>,
    /// What the last line was added to, if the next line can add to it as well.
    open_note: Option<OpenNote>,
    in_code: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum OpenNote {
    /// An entry made from text. The next line of text belongs to it.
    Text(usize),
    /// An entry that is a note of its own. Quoted lines belong to it.
    Quote { entry: usize, has_text: bool },
}

impl Parser {
    fn line(&mut self, line: &str) {
        let content = line.trim_start();
        let indentation = line
            .chars()
            .take_while(|character| character.is_whitespace())
            .fold(0, |width, character| match character {
                '\t' => (width / 4 + 1) * 4,
                _ => width + 1,
            });

        if content.starts_with("```") || content.starts_with("~~~") {
            self.in_code = !self.in_code;
            return self.text(line);
        }
        if self.in_code {
            return self.text(line);
        }
        if let Some(quoted) = content.strip_prefix('>') {
            return self.quote(quoted.strip_prefix(' ').unwrap_or(quoted));
        }
        let content = content.trim_end();
        if content.is_empty() {
            self.open_note = None;
            return;
        }
        if is_rule(content) {
            self.open_note = None;
            self.headings.clear();
            self.items.clear();
            return;
        }
        if let Some((level, heading)) = heading(content) {
            return self.heading(level, heading);
        }
        if let Some(content) = list_item(content) {
            while self
                .items
                .last()
                .is_some_and(|(other, _)| *other >= indentation)
            {
                self.items.pop();
            }
            let entry = self.item(content);
            self.items.push((indentation, entry));
            return;
        }
        if indentation == 0 {
            self.items.clear();
        }
        match as_page(content) {
            Some(page) => {
                self.open_note = None;
                self.add(page);
            },
            None => self.text(content),
        }
    }

    /// Add an entry beneath the current list item or heading.
    fn add(&mut self, node: Node) -> usize {
        let parent = self.items.last().or(self.headings.last());
        let depth = parent.map_or(0, |(_, entry)| self.entries[*entry].depth + 1);
        self.entries.push(Entry { depth, node });
        self.entries.len() - 1
    }

    fn heading(&mut self, level: usize, text: &str) {
        self.open_note = None;
        self.items.clear();
        while self
            .headings
            .last()
            .is_some_and(|(other, _)| *other >= level)
        {
            self.headings.pop();
        }
        let page = as_page(text);
        let kind = match level {
            1 => NodeKind::Project,
            _ => NodeKind::Folder,
        };
        let mut node = Node::new(kind);
        match &page {
            Some(page) => {
                node.name = page.label().to_owned();
                node.emoji = page.emoji.clone();
            },
            None => (node.emoji, node.name) = split_emoji(text),
        }
        let entry = self.add(node);
        self.headings.push((level, entry));
        if let Some(page) = page {
            self.add(page);
        }
    }

    fn item(&mut self, content: &str) -> usize {
        self.open_note = None;
        if let Some(page) = as_page(content) {
            return self.add(page);
        }
        if let Some(name) = content
            .strip_prefix(NOTE)
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            let mut node = Node::new(NodeKind::Note);
            (node.emoji, node.name) = split_emoji(name.trim_start());
            let entry = self.add(node);
            self.open_note = Some(OpenNote::Quote {
                entry,
                has_text: false,
            });
            return entry;
        }
        let links = links(content);
        if !links.is_empty() {
            return self.text_with_links(content, links);
        }
        let mut node = Node::new(NodeKind::Folder);
        (node.emoji, node.name) = split_emoji(content);
        self.add(node)
    }

    fn quote(&mut self, text: &str) {
        match &mut self.open_note {
            Some(OpenNote::Quote { entry, has_text }) => {
                let note = &mut self.entries[*entry].node.text;
                if *has_text {
                    note.push('\n');
                }
                note.push_str(text);
                *has_text = true;
            },
            _ => {
                let mut node = Node::named(NodeKind::Note, summary(text));
                node.text = text.to_owned();
                let entry = self.add(node);
                self.open_note = Some(OpenNote::Quote {
                    entry,
                    has_text: true,
                });
            },
        }
    }

    fn text(&mut self, text: &str) {
        if let Some(OpenNote::Text(entry)) = self.open_note {
            let links = links(text);
            let note = &mut self.entries[entry];
            note.node.text.push('\n');
            note.node.text.push_str(text);
            let depth = note.depth + 1;
            self.entries
                .extend(links.into_iter().map(|node| Entry { depth, node }));
            return;
        }
        let links = match self.in_code {
            true => Vec::new(),
            false => links(text),
        };
        let entry = self.text_with_links(text, links);
        self.open_note = Some(OpenNote::Text(entry));
    }

    /// Add a note for the text, with a page in it for every link.
    fn text_with_links(&mut self, text: &str, links: Vec<Node>) -> usize {
        let mut node = Node::named(NodeKind::Note, summary(text));
        node.text = text.to_owned();
        let entry = self.add(node);
        let depth = self.entries[entry].depth + 1;
        self.entries
            .extend(links.into_iter().map(|node| Entry { depth, node }));
        entry
    }
}

/// A name for a note made from text.
fn summary(text: &str) -> String {
    let text = unescape(text.trim());
    match text.char_indices().nth(60) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text,
    }
}

fn is_rule(line: &str) -> bool {
    let mut characters = line.chars().filter(|character| *character != ' ');
    let Some(first @ ('-' | '*' | '_')) = characters.next() else {
        return false;
    };
    line.matches(first).count() >= 3 && characters.all(|character| character == first)
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let text = line.trim_start_matches('#');
    let level = line.len() - text.len();
    if !(1..=6).contains(&level) || !(text.is_empty() || text.starts_with(' ')) {
        return None;
    }
    Some((level, text.trim()))
}

/// The text of a list item, without its marker or checkbox.
fn list_item(line: &str) -> Option<&str> {
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let rest = match digits {
        0 => line.strip_prefix(['-', '*', '+'])?,
        1..=9 => line[digits..].strip_prefix(['.', ')'])?,
        _ => return None,
    };
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }
    let rest = rest.trim_start();
    let without_checkbox = ["[ ] ", "[x] ", "[X] "]
        .iter()
        .find_map(|checkbox| rest.strip_prefix(checkbox));
    Some(without_checkbox.unwrap_or(rest).trim_start())
}

/// Read text that consists of nothing but a link.
fn as_page(text: &str) -> Option<Node> {
    let (node, end) = link_at(text, 0)?;
    (end == text.len()).then_some(node)
}

/// Every link in a piece of text.
fn links(text: &str) -> Vec<Node> {
    let mut result = Vec::new();
    let mut position = 0;
    while let Some(character) = text[position..].chars().next() {
        match link_at(text, position) {
            Some((node, end)) => {
                result.push(node);
                position = end;
            },
            None => position += character.len_utf8(),
        }
    }
    result
}

/// Read the link that starts at a position, and find where it ends.
fn link_at(text: &str, start: usize) -> Option<(Node, usize)> {
    let rest = &text[start..];
    if text[..start].ends_with('\\') {
        return None;
    }
    if let Some(inner) = rest.strip_prefix('<') {
        let url = &inner[..inner.find('>')?];
        return is_address(url).then(|| (Node::page(url), start + url.len() + 2));
    }
    if rest.starts_with("http://") || rest.starts_with("https://") {
        let length = rest
            .find(|character: char| character.is_whitespace() || "<>\"".contains(character))
            .unwrap_or(rest.len());
        let mut url = rest[..length].trim_end_matches(['.', ',', ';', ':', '!', '?', '\'']);
        // Text often puts an address in parentheses, but an address can have its own.
        if url.ends_with(')') && url.matches(')').count() > url.matches('(').count() {
            url = &url[..url.len() - 1];
        }
        return is_address(url).then(|| (Node::page(url), start + url.len()));
    }

    let label_end = closing(rest.strip_prefix('[')?, '[', ']')?;
    let label = &rest[1..1 + label_end];
    let target = rest[label_end + 2..].strip_prefix('(')?;
    let before_url = target.len() - target.trim_start().len();
    let (url, after_url) = match target[before_url..].strip_prefix('<') {
        Some(inner) => {
            let end = closing(inner, '\0', '>')?;
            (unescape(&inner[..end]), before_url + end + 2)
        },
        None => {
            let inner = &target[before_url..];
            let end = closing(inner, '(', ')')?;
            let end = inner[..end].find(char::is_whitespace).unwrap_or(end);
            (unescape(&inner[..end]), before_url + end)
        },
    };
    // There can be a title after the address, as in `[Page](address "Title")`.
    let title = &target[after_url..];
    let end = match title.trim_start().chars().next()? {
        ')' => title.find(')')?,
        quote @ ('"' | '\'') => {
            let opening = title.find(quote)?;
            let closing = opening + 1 + closing(&title[opening + 1..], '\0', quote)?;
            closing + title[closing..].find(')')?
        },
        _ => return None,
    };
    if !is_address(&url) {
        return None;
    }
    let (emoji, name) = split_emoji(label);
    let node = Node {
        emoji,
        name,
        ..Node::page(url)
    };
    let end = label_end + 3 + after_url + end + 1;
    Some((node, start + end))
}

/// Find the character that closes a pair whose opening has already been read.
fn closing(text: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    let mut escaped = false;
    for (index, character) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if character == close {
            if depth == 0 {
                return Some(index);
            }
            depth -= 1;
        } else if character == open {
            depth += 1;
        }
    }
    None
}

/// Whether something can be opened as a page. Notably, scripts cannot.
fn is_address(url: &str) -> bool {
    url::Url::parse(url)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https" | "file" | "about" | "data"))
}

/// Split `🎥 Films` into its icon and its text.
fn split_emoji(text: &str) -> (String, String) {
    let text = text.trim();
    if let Some((first, rest)) = text.split_once(' ') &&
        is_emoji(first)
    {
        let emoji = match first.strip_suffix(EMOJI_FORM) {
            Some(NOTE) => NOTE,
            _ => first,
        };
        return (emoji.to_owned(), unescape(rest.trim_start()));
    }
    (String::new(), unescape(text))
}

/// Whether text is a single emoji, which can consist of many characters.
pub fn is_emoji(text: &str) -> bool {
    let is_pictograph = |character: char| {
        matches!(character as u32,
            0x2190..=0x21FF | 0x2300..=0x23FF | 0x2460..=0x24FF | 0x25A0..=0x27BF |
            0x2900..=0x297F | 0x2B00..=0x2BFF | 0x3030..=0x303D | 0x3297..=0x3299 |
            0x1F000..=0x1FAFF)
    };
    let is_modifier = |character: char| matches!(character as u32, 0x200D | 0xFE0F | 0x20E3 | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F);
    let mut characters = text.chars().peekable();
    let Some(first) = characters.next() else {
        return false;
    };
    let is_flag = |character: char| matches!(character as u32, 0x1F1E6..=0x1F1FF);
    if is_flag(first) {
        return characters.next().is_some_and(is_flag) && characters.next().is_none();
    }
    if first.is_ascii_digit() || matches!(first, '#' | '*') {
        // Keycaps, such as 1️⃣.
        return text.ends_with('\u{20E3}') && text.chars().count() <= 3;
    }
    if matches!(first, '©' | '®' | '™') {
        return text.ends_with(EMOJI_FORM);
    }
    let mut joined = false;
    is_pictograph(first) &&
        characters.all(|character| {
            let fits = is_modifier(character) || (joined && is_pictograph(character));
            joined = character == '\u{200D}';
            fits
        })
}

#[cfg(test)]
mod tests {
    use quickcheck::{Arbitrary, Gen, quickcheck};

    use super::*;

    /// An outline with one line for every entry.
    fn summarize(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|Entry { depth, node }| {
                let details = match node.kind {
                    NodeKind::Page => &node.url,
                    _ => &node.text,
                };
                let kind = format!("{:?}", node.kind);
                let line = format!(
                    "{}{} {}|{}|{details}",
                    "-".repeat(*depth),
                    &kind[..2],
                    node.emoji,
                    node.name
                );
                line.replace('\n', "⏎")
            })
            .collect()
    }

    fn check(markdown: &str, expected: &[&str]) {
        assert_eq!(summarize(&parse(markdown)), expected, "{markdown}");
    }

    const EXAMPLE: &str = "\
# Film research

- [🎥 New wave](https://example.com/a)
  - [Masculine Singular](https://example.com/b)
- Reading list
  - [A history](https://example.com/c)
- 📝 Packing note
  > First line
  > Second line
";

    #[test]
    fn example_from_the_design() {
        let entries = parse(EXAMPLE);
        let expected = [
            "Pr |Film research|",
            "-Pa 🎥|New wave|https://example.com/a",
            "--Pa |Masculine Singular|https://example.com/b",
            "-Fo |Reading list|",
            "--Pa |A history|https://example.com/c",
            "-No |Packing note|First line⏎Second line",
        ];
        assert_eq!(summarize(&entries), expected);
        assert_eq!(write(&entries), EXAMPLE);
    }

    #[test]
    fn markdown_from_elsewhere() {
        check(
            "Intro text\nover lines\n\n## Sub\n* [x] [A](http://a.com \"T\")\n1. https://b.com/(x)\n\t- c\n",
            &[
                "No |Intro text|Intro text⏎over lines",
                "Fo |Sub|",
                "-Pa |A|http://a.com",
                "-Pa ||https://b.com/(x)",
                "--Fo |c|",
            ],
        );
        check(
            "# One\n### Deep\n- a\n## Two\n- b\n# Next",
            &[
                "Pr |One|",
                "-Fo |Deep|",
                "--Fo |a|",
                "-Fo |Two|",
                "--Fo |b|",
                "Pr |Next|",
            ],
        );
        check(
            "- see [A](http://a.com), or (http://b.com).",
            &[
                "No |see [A](http://a.com), or (http://b.com).|see [A](http://a.com), or (http://b.com).",
                "-Pa |A|http://a.com",
                "-Pa ||http://b.com",
            ],
        );
        check(
            "```\n# not a heading\n```",
            &["No |```|```⏎# not a heading⏎```"],
        );
        check("# [A](http://a.com)", &["Pr |A|", "-Pa |A|http://a.com"]);
        check("> quoted\n> text", &["No |quoted|quoted⏎text"]);
    }

    #[test]
    fn scripts_are_not_links() {
        check(
            "- [Click](javascript:alert(1))",
            &["Fo |[Click](javascript:alert(1))|"],
        );
    }

    #[test]
    fn emoji() {
        for emoji in ["🎥", "❤️", "👩‍💻", "🇯🇵", "1️⃣", "👍🏽", "☕", "🏴󠁧󠁢󠁥󠁮󠁧󠁿", "📝"]
        {
            assert!(is_emoji(emoji), "{emoji}");
        }
        for text in ["", "a", "1", "12", "é", "—", "日", "🎥🎥", "🇯", "©"] {
            assert!(!is_emoji(text), "{text}");
        }
    }

    #[test]
    fn strange_input_does_not_panic() {
        for text in [
            "[", "[]", "[](", "[a](", "[a](<", "<", "\\", "#", "-", ">", "- 📝", "[é](é",
        ] {
            parse(text);
            links(text);
        }
    }

    /// A tree with the kinds of text that are hard to write down.
    #[derive(Clone, Debug)]
    struct Outline(Vec<Entry>);

    impl Arbitrary for Outline {
        fn arbitrary(gen_: &mut Gen) -> Self {
            const NAMES: &[&str] = &[
                "Plain",
                "# Head",
                "- dash",
                "1. one",
                "a [b] c",
                "a](b",
                "*x* _y_",
                "<b>",
                "\\",
                "https://x.com",
                "---",
                "é 日本",
                "`code`",
                "📝x",
                "> q",
                "+",
                "2024",
                "[ ] todo",
                "&amp;",
                "http",
                "a \\* b",
                "!",
                "12)",
                "A: B",
                "httpé: x",
                "http日://x",
            ];
            const URLS: &[&str] = &[
                "https://a.com/",
                "https://a.com/(x)",
                "https://a.com/x)y",
                "http://b.com/?q=a&b=*_",
                "data:text/html,<b>hi there</b>",
                "https://a.com/\\x",
                "file:///a%20b",
            ];
            const TEXTS: &[&str] = &[
                "",
                "One",
                "One\n\nTwo\n",
                "- item\n# head",
                "> quoted",
                "  spaced  ",
                "\n",
                "```",
            ];
            const EMOJI: &[&str] = &["", "", "🎥", "📝", "👩‍💻", "❤️"];
            let mut entries = Vec::new();
            let mut depth = 0;
            for _ in 0..usize::arbitrary(gen_) % 12 {
                let kinds = [
                    NodeKind::Project,
                    NodeKind::Page,
                    NodeKind::Folder,
                    NodeKind::Note,
                ];
                let kind = *gen_.choose(&kinds).unwrap();
                let mut node = Node::named(kind, *gen_.choose(NAMES).unwrap());
                node.emoji = (*gen_.choose(EMOJI).unwrap()).to_owned();
                match kind {
                    NodeKind::Project => depth = 0,
                    NodeKind::Page => node.url = (*gen_.choose(URLS).unwrap()).to_owned(),
                    NodeKind::Note => node.text = (*gen_.choose(TEXTS).unwrap()).to_owned(),
                    NodeKind::Folder | NodeKind::Bookmarks | NodeKind::Bookmark => {},
                }
                if kind != NodeKind::Project {
                    depth = usize::arbitrary(gen_) % (depth + 1);
                }
                entries.push(Entry { depth, node });
                depth += 1;
            }
            Outline(entries)
        }
    }

    quickcheck! {
        fn importing_an_export_changes_nothing(outline: Outline) -> bool {
            let markdown = write(&outline.0);
            let result = parse(&markdown);
            if result != outline.0 {
                println!("{markdown}\n{:#?}\n{:#?}", summarize(&outline.0), summarize(&result));
            }
            result == outline.0
        }

        fn any_text_can_be_imported(text: String) -> bool {
            write(&parse(&text));
            true
        }
    }
}
