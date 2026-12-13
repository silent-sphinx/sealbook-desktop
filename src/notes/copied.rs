//! Copied blocks, as the clipboard carries them to other apps.

use sealbook_core::markdown::{self, note_link_id, safe_href, Align, Inline, ListItem};

use super::editor::doc::{self, Block, BlockKind};
use super::editor::runs::Runs;
use super::editor::table::Grid;
use super::render;

/// The text as it reads, with bullets and numbers but no markdown.
pub fn plain(blocks: &[Block]) -> String {
    let mut out = String::new();
    let mut after_item = false;
    for (index, (block, marker)) in blocks.iter().zip(render::markers(blocks)).enumerate() {
        let item = matches!(block.kind, BlockKind::Item(_));
        if index > 0 {
            out.push_str(if item && after_item { "\n" } else { "\n\n" });
        }
        after_item = item;
        match &block.kind {
            BlockKind::Item(item) => {
                out.push_str(&"  ".repeat(usize::from(block.depth)));
                out.push_str(match item.task {
                    Some(true) => "[x]",
                    Some(false) => "[ ]",
                    None => &marker,
                });
                out.push(' ');
                out.push_str(&Runs::new(&block.inline()).text());
            }
            BlockKind::Paragraph | BlockKind::Heading(_) => {
                out.push_str(&Runs::new(&block.inline()).text());
            }
            BlockKind::Code { .. } => out.push_str(&block.text),
            BlockKind::Rule => out.push_str("---"),
            BlockKind::Image { alt, .. } => out.push_str(alt),
            BlockKind::Table(grid) => {
                if let Some(area) = grid.area(grid.first(), grid.last()) {
                    out.push_str(&grid.area_text(area));
                }
            }
        }
    }
    out
}

pub fn html(blocks: &[Block]) -> String {
    let mut out = String::new();
    let tree = doc::to_tree(blocks);
    match tree.as_slice() {
        // Part of a line, to go into another.
        [markdown::Block::Paragraph { children }] => inline(children, &mut out),
        tree => tree.iter().for_each(|each| block(each, &mut out)),
    }
    out
}

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

fn wrapped(tag: &str, out: &mut String, inner: impl FnOnce(&mut String)) {
    out.push_str(&format!("<{tag}>"));
    inner(out);
    out.push_str(&format!("</{tag}>"));
}

fn inline(nodes: &[Inline], out: &mut String) {
    for node in nodes {
        match node {
            Inline::Text { text } => escape(text, out),
            Inline::Code { text } => wrapped("code", out, |out| escape(text, out)),
            Inline::Break => out.push_str("<br>"),
            // The picture stays in the vault.
            Inline::Image { alt, .. } => escape(alt, out),
            Inline::Strong { children } => wrapped("strong", out, |out| inline(children, out)),
            Inline::Em { children } => wrapped("em", out, |out| inline(children, out)),
            Inline::Strike { children } => wrapped("s", out, |out| inline(children, out)),
            Inline::Link { href, children } => {
                // A link to a note means nothing outside the app.
                let href = safe_href(href).filter(|href| note_link_id(href).is_none());
                let Some(href) = href else {
                    inline(children, out);
                    continue;
                };
                out.push_str("<a href=\"");
                escape(&href, out);
                out.push_str("\">");
                inline(children, out);
                out.push_str("</a>");
            }
        }
    }
}

fn item(item: &ListItem, out: &mut String) {
    wrapped("li", out, |out| {
        if item.task {
            out.push_str(if item.checked { "☑ " } else { "☐ " });
        }
        inline(&item.children, out);
        item.blocks.iter().for_each(|each| block(each, out));
    });
}

fn block(node: &markdown::Block, out: &mut String) {
    match node {
        markdown::Block::Paragraph { children } => wrapped("p", out, |out| inline(children, out)),
        markdown::Block::Heading { level, children } => {
            wrapped(&format!("h{level}"), out, |out| inline(children, out));
        }
        markdown::Block::List {
            ordered,
            start,
            items,
        } => {
            out.push_str(&match (ordered, start) {
                (false, _) => "<ul>".to_string(),
                (true, 1) => "<ol>".to_string(),
                (true, start) => format!("<ol start=\"{start}\">"),
            });
            items.iter().for_each(|each| item(each, out));
            out.push_str(if *ordered { "</ol>" } else { "</ul>" });
        }
        markdown::Block::Quote { blocks } => wrapped("blockquote", out, |out| {
            blocks.iter().for_each(|each| block(each, out));
        }),
        markdown::Block::Code { text, .. } => wrapped("pre", out, |out| {
            wrapped("code", out, |out| escape(text, out));
        }),
        markdown::Block::Rule => out.push_str("<hr>"),
        markdown::Block::Table(table) => cells(&Grid::from_table(table), out),
    }
}

fn cells(grid: &Grid, out: &mut String) {
    wrapped("table", out, |out| {
        for row in 0..grid.rows() {
            wrapped("tr", out, |out| {
                for cell in grid.cells().iter().filter(|cell| cell.row == row) {
                    let tag = if row == 0 { "th" } else { "td" };
                    out.push_str(&format!("<{tag}"));
                    if cell.rows > 1 {
                        out.push_str(&format!(" rowspan=\"{}\"", cell.rows));
                    }
                    if cell.columns > 1 {
                        out.push_str(&format!(" colspan=\"{}\"", cell.columns));
                    }
                    out.push_str(match grid.align(cell.column) {
                        Some(Align::Left) => " align=\"left\"",
                        Some(Align::Center) => " align=\"center\"",
                        Some(Align::Right) => " align=\"right\"",
                        None => "",
                    });
                    out.push('>');
                    inline(&cell.inline(), out);
                    out.push_str(&format!("</{tag}>"));
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notes::editor::doc::Ids;

    fn blocks(body: &str) -> Vec<Block> {
        doc::load(body, &mut Ids::default())
    }

    #[test]
    fn plain_text_reads_as_the_note_does() {
        let body = "# Plan\n\nSome **bold** and [a link](https://e.com)\n\n- one\n  - two\n- [x] done\n\n3. three\n4. four";
        assert_eq!(
            plain(&blocks(body)),
            "Plan\n\nSome bold and a link\n\n\u{2022} one\n  \u{2022} two\n[x] done\n3. three\n4. four"
        );
        let table = "| a | b |\n| --- | --- |\n| 1 | 2 |";
        assert_eq!(plain(&blocks(table)), "a\tb\n1\t2");
    }

    #[test]
    fn html_keeps_the_formatting() {
        assert_eq!(
            html(&blocks("a **b** *c* ~~d~~ `e`")),
            "a <strong>b</strong> <em>c</em> <s>d</s> <code>e</code>",
            "one line goes into the line it is pasted in"
        );
        assert_eq!(
            html(&blocks("## T\n\n1. a\n   - b\n\n> q")),
            "<h2>T</h2><ol><li>a<ul><li>b</li></ul></li></ol><blockquote><p>q</p></blockquote>"
        );
        assert_eq!(
            html(&blocks("| a | b |\n| --- | --: |\n| 1 | 2 |")),
            "<table><tr><th>a</th><th align=\"right\">b</th></tr>\
             <tr><td>1</td><td align=\"right\">2</td></tr></table>"
        );
    }

    #[test]
    fn nothing_in_a_note_can_write_html_of_its_own() {
        let out = html(&blocks(
            "<script>x</script> \"q\" & [a](javascript:x) [b](https://e.com/?a=1&b=2)\n\n```\n</code><b>\n```",
        ));
        assert!(!out.contains("<script>") && !out.contains("<b>"), "{out}");
        assert!(!out.contains("href=\"javascript"), "{out}");
        assert!(out.contains("href=\"https://e.com/?a=1&amp;b=2\""), "{out}");
    }

    #[test]
    fn a_link_to_another_note_is_copied_as_its_text() {
        assert_eq!(html(&blocks("[Plan](sealbook:note/abc)")), "Plan");
    }
}
