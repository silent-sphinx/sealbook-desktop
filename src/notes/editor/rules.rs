//! Markdown typed at the start of a block turns into the block it spells, and
//! `/` offers the same shapes as a menu.

use super::doc::{BlockKind, Item};

/// What the typed prefix makes of a block.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Kind(BlockKind),
    Quote,
}

fn item(ordered: bool, start: u32, task: Option<bool>) -> Shape {
    Shape::Kind(BlockKind::Item(Item {
        ordered,
        start,
        task,
        boundary: false,
    }))
}

fn task_mark(prefix: &str) -> Option<bool> {
    match prefix {
        "[]" | "[ ]" => Some(false),
        "[x]" | "[X]" => Some(true),
        _ => None,
    }
}

/// The shape a space just typed after `prefix` asks for, `prefix` being all of
/// the block before that space.
pub fn after_space(kind: &BlockKind, prefix: &str) -> Option<Shape> {
    // By the time the brackets are typed, `- ` has already made a bullet.
    if let BlockKind::Item(current) = kind {
        let checked = task_mark(prefix).filter(|_| current.task.is_none())?;
        return Some(item(false, 1, Some(checked)));
    }
    if *kind != BlockKind::Paragraph {
        return None;
    }
    if (1..=6).contains(&prefix.len()) && prefix.bytes().all(|byte| byte == b'#') {
        return Some(Shape::Kind(BlockKind::Heading(prefix.len() as u8)));
    }
    if matches!(prefix, "-" | "*" | "+") {
        return Some(item(false, 1, None));
    }
    if let Some(checked) = task_mark(prefix) {
        return Some(item(false, 1, Some(checked)));
    }
    if let Some(digits) = prefix.strip_suffix(['.', ')']) {
        if (1..=9).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Some(item(true, digits.parse().ok()?, None));
        }
    }
    if prefix == ">" {
        return Some(Shape::Quote);
    }
    fence(prefix).map(Shape::Kind)
}

/// ```` ``` ```` with an optional language after it.
pub fn fence(line: &str) -> Option<BlockKind> {
    let language = line.strip_prefix("```")?;
    language
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '+' | '#'))
        .then(|| BlockKind::Code {
            language: (!language.is_empty()).then(|| language.to_string()),
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Text,
    Heading(u8),
    Bullet,
    Ordered,
    Task,
    Quote,
    Code,
    Table,
    Photo,
    Rule,
    Link,
}

pub struct Entry {
    pub command: Command,
    pub label: &'static str,
    pub hint: &'static str,
    keywords: &'static [&'static str],
}

macro_rules! entry {
    ($command:expr, $label:literal, $hint:literal, $($word:literal)+) => {
        Entry { command: $command, label: $label, hint: $hint, keywords: &[$($word),+] }
    };
}

/// The web's slash menu, in its order, then what only this app has.
pub const COMMANDS: &[Entry] = &[
    entry!(Command::Text, "Text", "Plain paragraph", "paragraph" "body" "plain"),
    entry!(Command::Heading(1), "Heading 1", "Level 1 section title", "heading" "title" "h1"),
    entry!(Command::Heading(2), "Heading 2", "Level 2 section title", "heading" "title" "h2"),
    entry!(Command::Heading(3), "Heading 3", "Level 3 section title", "heading" "title" "h3"),
    entry!(Command::Bullet, "Bulleted list", "An unordered list", "bullet" "unordered" "ul" "list"),
    entry!(Command::Ordered, "Numbered list", "A list that counts", "ordered" "number" "ol" "list"),
    entry!(Command::Task, "Task list", "Checkboxes you can tick", "task" "todo" "check" "box"),
    entry!(Command::Quote, "Quote", "Set text apart", "quote" "blockquote" "cite"),
    entry!(Command::Code, "Code block", "Monospaced, with highlighting", "code" "pre" "snippet" "fence"),
    entry!(Command::Table, "Table", "Three columns to start", "table" "grid" "rows" "columns"),
    entry!(Command::Rule, "Divider", "A horizontal rule", "divider" "rule" "hr" "separator" "line"),
    entry!(Command::Photo, "Photo", "Attach an image", "photo" "image" "picture" "attachment" "upload"),
    entry!(Command::Link, "Link", "To a web address or another note", "link" "url" "note" "address"),
];

pub fn matching(query: &str) -> Vec<&'static Entry> {
    let needle = query.to_lowercase();
    COMMANDS
        .iter()
        .filter(|entry| {
            needle.is_empty()
                || entry.label.to_lowercase().contains(&needle)
                || entry.keywords.iter().any(|word| word.starts_with(&needle))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shaped(prefix: &str) -> Option<Shape> {
        after_space(&BlockKind::Paragraph, prefix)
    }

    #[test]
    fn each_prefix_makes_its_block() {
        assert_eq!(shaped("###"), Some(Shape::Kind(BlockKind::Heading(3))));
        assert_eq!(shaped("*"), Some(item(false, 1, None)));
        assert_eq!(shaped("12."), Some(item(true, 12, None)));
        assert_eq!(shaped("[x]"), Some(item(false, 1, Some(true))));
        assert_eq!(shaped(">"), Some(Shape::Quote));
        assert_eq!(
            shaped("```rust"),
            Some(Shape::Kind(BlockKind::Code {
                language: Some("rust".into())
            }))
        );
        for not in ["", "#######", "a-", "1", "1.5.", "hello", "``"] {
            assert_eq!(shaped(not), None, "{not:?}");
        }
    }

    #[test]
    fn brackets_in_a_bullet_make_a_task_once() {
        let Shape::Kind(bullet) = item(false, 1, None) else {
            unreachable!()
        };
        assert_eq!(
            after_space(&bullet, "[ ]"),
            Some(item(false, 1, Some(false)))
        );
        assert_eq!(after_space(&bullet, "#"), None);
        assert_eq!(after_space(&BlockKind::Heading(1), "-"), None);
    }

    #[test]
    fn the_menu_narrows_as_it_is_typed() {
        assert_eq!(matching("").len(), COMMANDS.len());
        let labels = |query| matching(query).iter().map(|e| e.label).collect::<Vec<_>>();
        assert_eq!(labels("tod"), ["Task list"]);
        assert_eq!(labels("HEADING 2"), ["Heading 2"]);
        assert!(labels("zzz").is_empty());
    }
}
