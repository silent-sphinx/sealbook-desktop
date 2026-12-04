//! Bold, italic, strike, code and links, applied to the markdown being edited.
//! Offsets are UTF-8 bytes, as Slint reports them.

use sealbook_core::markdown::safe_href;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Bold,
    Italic,
    Strike,
    Code,
}

impl Mark {
    fn delimiter(self) -> &'static str {
        match self {
            Self::Bold => "**",
            Self::Italic => "*",
            Self::Strike => "~~",
            Self::Code => "`",
        }
    }

    /// Whether a run of `count` of this mark's character includes the mark.
    /// Three asterisks are both bold and italic; two are only bold.
    fn in_run(self, count: usize) -> bool {
        match self {
            Self::Italic => count % 2 == 1,
            Self::Bold | Self::Strike => count >= 2,
            Self::Code => count >= 1,
        }
    }
}

/// `offset` moved back onto the text and onto a character boundary.
pub fn boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// Adds or removes `mark` around the selection, returning the new text and
/// selection. With nothing selected, an empty pair is left around the caret.
pub fn toggle(text: &str, from: usize, to: usize, mark: Mark) -> (String, usize, usize) {
    let (mut from, mut to) = (boundary(text, from), boundary(text, to));
    // Markers have to hug the text to count, so spaces stay outside them.
    let selected = &text[from..to];
    if !selected.trim().is_empty() {
        from += selected.len() - selected.trim_start().len();
        to -= selected.len() - selected.trim_end().len();
    }
    let delimiter = mark.delimiter();
    let width = delimiter.len();
    let symbol = delimiter.chars().next().unwrap_or('*');
    let run_before = |s: &str| s.chars().rev().take_while(|c| *c == symbol).count();
    let run_after = |s: &str| s.chars().take_while(|c| *c == symbol).count();

    let around = run_before(&text[..from]).min(run_after(&text[to..]));
    if mark.in_run(around) {
        let out = format!(
            "{}{}{}",
            &text[..from - width],
            &text[from..to],
            &text[to + width..]
        );
        return (out, from - width, to - width);
    }
    let inner = &text[from..to];
    let within = run_after(inner).min(run_before(inner));
    if inner.len() >= width * 2 && mark.in_run(within) {
        let bare = &inner[width..inner.len() - width];
        let out = format!("{}{bare}{}", &text[..from], &text[to..]);
        return (out, from, from + bare.len());
    }
    let out = format!(
        "{}{delimiter}{inner}{delimiter}{}",
        &text[..from],
        &text[to..]
    );
    (out, from + width, to + width)
}

/// An address typed into the link box, as it would be stored, or `None` if it
/// is not a web or mail address.
pub fn address(typed: &str) -> Option<String> {
    let typed = typed.trim();
    let scheme = typed.split_once(':').is_some_and(|(scheme, _)| {
        !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphabetic())
    });
    // A bare "example.com" would otherwise be read as a path.
    let full = if scheme || typed.is_empty() {
        typed.to_string()
    } else if typed.contains('@') && !typed.contains('/') {
        format!("mailto:{typed}")
    } else {
        format!("https://{typed}")
    };
    // A bracket would end the markdown link early.
    safe_href(&full)
        .filter(|_| !typed.starts_with(['/', '#', '?', '.']))
        .map(|href| href.replace(')', "%29"))
}

/// The `[label](target)` holding byte `at`: its span, label and target.
pub fn link_at(text: &str, at: usize) -> Option<(std::ops::Range<usize>, &str, &str)> {
    let mut search = 0;
    while let Some(found) = text[search..].find("](") {
        let middle = search + found;
        search = middle + 2;
        let close = middle + 2 + text[middle + 2..].find(')')?;
        let Some(open) = text[..middle].rfind('[') else {
            continue;
        };
        if open > 0 && text.as_bytes()[open - 1] == b'!' {
            continue;
        }
        if (open..=close + 1).contains(&at) {
            return Some((
                open..close + 1,
                &text[open + 1..middle],
                &text[middle + 2..close],
            ));
        }
    }
    None
}

/// Links the selection to `href`, or changes the link it sits in. An empty
/// `href` takes that link off. `fallback` is the text of a link made where
/// nothing is selected.
pub fn set_link(
    text: &str,
    from: usize,
    to: usize,
    href: &str,
    fallback: &str,
) -> (String, usize, usize) {
    let (from, to) = (boundary(text, from), boundary(text, to));
    if let Some((span, label, _)) = link_at(text, from) {
        let new = if href.is_empty() {
            label.to_string()
        } else {
            format!("[{label}]({href})")
        };
        let end = span.start + new.len();
        let out = format!("{}{new}{}", &text[..span.start], &text[span.end..]);
        return (out, end, end);
    }
    if href.is_empty() {
        return (text.to_string(), from, to);
    }
    let label = if from == to {
        fallback
    } else {
        &text[from..to]
    };
    let new = format!("[{label}]({href})");
    let end = from + new.len();
    (format!("{}{new}{}", &text[..from], &text[to..]), end, end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toggled(text: &str, from: usize, to: usize, mark: Mark) -> (String, usize, usize) {
        toggle(text, from, to, mark)
    }

    #[test]
    fn a_mark_goes_on_and_comes_off_again() {
        let on = toggled("a word here", 2, 6, Mark::Bold);
        assert_eq!(on, ("a **word** here".into(), 4, 8));
        assert_eq!(
            toggled(&on.0, on.1, on.2, Mark::Bold),
            ("a word here".into(), 2, 6)
        );
        // Selecting the markers too takes them off.
        assert_eq!(
            toggled("a **word** here", 2, 10, Mark::Bold).0,
            "a word here"
        );
    }

    #[test]
    fn italic_does_not_mistake_bold_for_itself() {
        assert_eq!(toggled("**x**", 2, 3, Mark::Italic).0, "***x***");
        assert_eq!(toggled("***x***", 3, 4, Mark::Italic).0, "**x**");
        assert_eq!(toggled("***x***", 3, 4, Mark::Bold).0, "*x*");
    }

    #[test]
    fn spaces_stay_outside_the_markers() {
        assert_eq!(toggled("a word ", 1, 7, Mark::Strike).0, "a ~~word~~ ");
    }

    #[test]
    fn nothing_selected_leaves_a_pair_to_type_into() {
        let on = toggled("é ", 3, 3, Mark::Code);
        assert_eq!(on, ("é ``".into(), 4, 4));
        assert_eq!(toggled(&on.0, 4, 4, Mark::Code).0, "é ");
    }

    #[test]
    fn only_web_and_mail_addresses_are_taken() {
        assert_eq!(address("example.com").unwrap(), "https://example.com/");
        assert_eq!(address("a@example.com").unwrap(), "mailto:a@example.com");
        assert_eq!(address("http://e.com/(x)").unwrap(), "http://e.com/(x%29");
        for refused in [
            "javascript:alert(1)",
            "data:text/html,x",
            "/path",
            "#a",
            "a b",
        ] {
            assert_eq!(address(refused), None, "{refused:?}");
        }
    }

    #[test]
    fn a_link_is_made_changed_and_removed() {
        let made = set_link("see docs now", 4, 8, "https://e.com/", "https://e.com/");
        assert_eq!(made.0, "see [docs](https://e.com/) now");
        let changed = set_link(&made.0, 6, 6, "https://f.com/", "https://f.com/");
        assert_eq!(changed.0, "see [docs](https://f.com/) now");
        assert_eq!(set_link(&changed.0, 6, 6, "", "").0, "see docs now");
        assert_eq!(link_at("![a](attachment:1)", 3), None);
    }
}
