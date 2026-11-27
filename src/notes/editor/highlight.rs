//! Syntax colour for code blocks that are not being typed in, written as the
//! same Slint markup the rest of a note is shown with.

use std::sync::OnceLock;

use syntect::easy::HighlightLines;
use syntect::highlighting::{Theme, ThemeSet};
use syntect::parsing::{SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

use crate::notes::render::escape;

/// Longer than this is shown plain: highlighting it would stall every redraw.
const LIMIT: usize = 20_000;

struct Assets {
    syntaxes: SyntaxSet,
    dark: Theme,
    light: Theme,
}

fn assets() -> Option<&'static Assets> {
    static ASSETS: OnceLock<Option<Assets>> = OnceLock::new();
    ASSETS
        .get_or_init(|| {
            let mut themes = ThemeSet::load_defaults().themes;
            Some(Assets {
                syntaxes: SyntaxSet::load_defaults_newlines(),
                dark: themes.remove("base16-eighties.dark")?,
                light: themes.remove("InspiredGitHub")?,
            })
        })
        .as_ref()
}

fn syntax<'a>(set: &'a SyntaxSet, language: &str) -> Option<&'a SyntaxReference> {
    let language = match language.to_ascii_lowercase().as_str() {
        // The bundled set has no TypeScript; JavaScript covers most of it.
        "typescript" | "ts" | "tsx" | "jsx" => "js".to_string(),
        "shell" | "zsh" => "bash".to_string(),
        other => other.to_string(),
    };
    set.find_syntax_by_token(&language)
}

/// Every space has to be an entity, or markdown trims and folds them.
fn literal(text: &str) -> String {
    escape(text)
        .replace(' ', "&#32;")
        .replace('\t', "&#32;&#32;&#32;&#32;")
}

/// `code` as markup with no colour of its own.
pub fn plain(code: &str) -> String {
    code.trim_end_matches('\n')
        .split('\n')
        .map(|line| match literal(line) {
            line if line.is_empty() => "&#32;".to_string(),
            line => line,
        })
        .collect::<Vec<_>>()
        .join("\\\n")
}

/// `code` as coloured markup, or `None` where it is better shown plain.
pub fn highlight(code: &str, language: &str, dark: bool) -> Option<String> {
    if code.len() > LIMIT || language.is_empty() {
        return None;
    }
    let assets = assets()?;
    let syntax = syntax(&assets.syntaxes, language)?;
    let theme = if dark { &assets.dark } else { &assets.light };
    let mut painter = HighlightLines::new(syntax, theme);
    let mut lines = Vec::new();
    for line in LinesWithEndings::from(code) {
        let mut out = String::new();
        for (style, token) in painter.highlight_line(line, &assets.syntaxes).ok()? {
            let token = token.trim_end_matches(['\n', '\r']);
            if token.is_empty() {
                continue;
            }
            if token.trim().is_empty() {
                out.push_str(&literal(token));
                continue;
            }
            let colour = style.foreground;
            out.push_str(&format!(
                "<font color=\"#{:02x}{:02x}{:02x}\">{}</font>",
                colour.r,
                colour.g,
                colour.b,
                literal(token)
            ));
        }
        // An empty line would be dropped from the markdown.
        if out.is_empty() {
            out.push_str("&#32;");
        }
        lines.push(out);
    }
    Some(lines.join("\\\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::StyledText;

    #[test]
    fn every_language_the_web_offers_is_coloured() {
        for language in [
            "bash",
            "c",
            "cpp",
            "css",
            "go",
            "java",
            "javascript",
            "json",
            "markdown",
            "python",
            "rust",
            "sql",
            "typescript",
            "xml",
            "yaml",
        ] {
            assert!(highlight("x = 1", language, true).is_some(), "{language}");
        }
        assert!(highlight("x", "", true).is_none());
        assert!(highlight("x", "no-such-language", true).is_none());
    }

    #[test]
    fn plain_code_keeps_its_layout() {
        for code in ["", "a\n\n  b\n", "# x\n    y", "\\"] {
            let markup = plain(code);
            StyledText::from_markdown(&markup).unwrap();
        }
        let shown = format!(
            "{:?}",
            StyledText::from_markdown(&plain("a\n    - b")).unwrap()
        );
        assert!(shown.contains("    - b"), "{shown}");
    }

    #[test]
    fn slint_shows_the_code_exactly() {
        let code = "fn main() {\n\n    let s = \"<a> **b** &amp;\"; // c\n\t}\n";
        for dark in [true, false] {
            let markup = highlight(code, "rust", dark).unwrap();
            let shown = format!("{:?}", StyledText::from_markdown(&markup).unwrap());
            assert!(markup.contains("<font color="), "{markup}");
            assert!(shown.contains("**b**"), "{shown}");
            assert!(shown.contains("    "), "indentation lost: {shown}");
        }
    }
}
