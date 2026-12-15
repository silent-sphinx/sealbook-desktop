//! The printed recovery sheet as a one-page PDF. Written by hand rather than
//! with a library: one page of text in the standard PDF fonts needs no font
//! files and no layout engine.

use std::fmt::Write;
use std::io::Write as _;

use zeroize::Zeroizing;

use super::sheet::{self, COLUMNS};

/// A4. It prints on Letter too, scaled to fit.
const PAGE_WIDTH: f32 = 595.0;
const PAGE_HEIGHT: f32 = 842.0;
const MARGIN: f32 = 64.0;
const TEXT_WIDTH: f32 = PAGE_WIDTH - 2.0 * MARGIN;

/// Both buffers hold the words, so they are sized never to grow and leave a copy
/// behind.
const OPS_CAPACITY: usize = 16 * 1024;
/// What the file holds around the page's drawing commands.
const FRAME_CAPACITY: usize = 4 * 1024;

const INK: &str = "0.12 0.12 0.14";
const MUTED: &str = "0.42 0.42 0.46";
const RULE: &str = "0.80 0.80 0.84";

#[derive(Clone, Copy)]
enum Font {
    Regular,
    Bold,
    Mono,
}

impl Font {
    fn name(self) -> &'static str {
        match self {
            Self::Regular => "/F1",
            Self::Bold => "/F2",
            Self::Mono => "/F3",
        }
    }
}

/// Builds the page's drawing commands top down.
struct Page {
    ops: Zeroizing<String>,
    y: f32,
}

impl Page {
    fn text(&mut self, font: Font, size: f32, colour: &str, x: f32, text: &str) {
        let _ = writeln!(
            *self.ops,
            "BT {} {size} Tf {colour} rg {x:.1} {:.1} Td ({}) Tj ET",
            font.name(),
            self.y,
            escape(text).as_str()
        );
    }

    fn paragraph(&mut self, size: f32, colour: &str, first: &str, rest: &str, text: &str) {
        let leading = size * 1.45;
        let indent = text_width(rest, size);
        for (index, line) in wrap(text, size, TEXT_WIDTH - indent).iter().enumerate() {
            if index == 0 && !first.is_empty() {
                self.text(Font::Regular, size, colour, MARGIN, first);
            }
            self.text(Font::Regular, size, colour, MARGIN + indent, line);
            self.y -= leading;
        }
    }

    fn heading(&mut self, text: &str) {
        self.y -= 10.0;
        self.text(Font::Bold, 12.5, INK, MARGIN, text);
        self.y -= 20.0;
    }
}

/// The recovery sheet for `words`, made on `date`.
pub fn document(words: &[&str], date: jiff::civil::Date) -> Zeroizing<Vec<u8>> {
    let mut page = Page {
        ops: Zeroizing::new(String::with_capacity(OPS_CAPACITY)),
        y: PAGE_HEIGHT - MARGIN - 18.0,
    };
    page.text(Font::Bold, 22.0, INK, MARGIN, sheet::TITLE);
    page.y -= 20.0;
    page.text(
        Font::Regular,
        10.0,
        MUTED,
        MARGIN,
        &sheet::created_line(date),
    );
    page.y -= 28.0;
    page.paragraph(10.5, INK, "", "", sheet::INTRO);
    page.y -= 4.0;
    page.paragraph(10.5, MUTED, "", "", sheet::NO_USERNAME);

    page.heading(sheet::WORDS_HEADING);
    let rows = words.len().div_ceil(COLUMNS);
    let row_height = 30.0;
    let box_height = rows as f32 * row_height + 16.0;
    let top = page.y + 14.0;
    page.ops.push_str(&format!(
        "{RULE} RG 0.8 w {MARGIN:.1} {:.1} {TEXT_WIDTH:.1} {box_height:.1} re S\n",
        top - box_height
    ));
    let cell = TEXT_WIDTH / COLUMNS as f32;
    page.y = top - 8.0 - row_height + 10.0;
    for (row, chunk) in words.chunks(COLUMNS).enumerate() {
        for (column, word) in chunk.iter().enumerate() {
            let x = MARGIN + column as f32 * cell + 14.0;
            let number = format!("{}.", row * COLUMNS + column + 1);
            page.text(
                Font::Regular,
                9.5,
                MUTED,
                x + 16.0 - text_width(&number, 9.5),
                &number,
            );
            page.text(Font::Mono, 13.0, INK, x + 22.0, word);
        }
        page.y -= row_height;
    }
    page.y = top - box_height - 18.0;

    page.heading(sheet::USE_HEADING);
    page.paragraph(10.5, INK, "", "", sheet::USE_TEXT);
    page.heading(sheet::KEEP_HEADING);
    for point in sheet::KEEP_POINTS {
        page.paragraph(10.5, INK, "\u{2022}", "    ", point);
        page.y -= 3.0;
    }

    assemble(&page.ops)
}

fn assemble(content: &str) -> Zeroizing<Vec<u8>> {
    const CONTENT: usize = 3;
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_WIDTH} {PAGE_HEIGHT}] \
             /Resources << /Font << /F1 5 0 R /F2 6 0 R /F3 7 0 R >> >> /Contents 4 0 R >>"
        ),
        // The content stream, written straight from `content` below.
        String::new(),
        font("Helvetica"),
        font("Helvetica-Bold"),
        font("Courier"),
        format!("<< /Title ({}) >>", escape(sheet::TITLE).as_str()),
    ];
    let mut out = Zeroizing::new(Vec::with_capacity(content.len() + FRAME_CAPACITY));
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = Vec::with_capacity(objects.len());
    // Writing to a Vec cannot fail.
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        let _ = writeln!(*out, "{} 0 obj", index + 1);
        if index == CONTENT {
            let _ = write!(
                *out,
                "<< /Length {} >>\nstream\n{content}endstream",
                content.len()
            );
        } else {
            out.extend_from_slice(object.as_bytes());
        }
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    let _ = write!(*out, "xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for offset in offsets {
        let _ = writeln!(*out, "{offset:010} 00000 n ");
    }
    let _ = write!(
        *out,
        "trailer\n<< /Size {} /Root 1 0 R /Info {} 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1,
        objects.len()
    );
    out
}

fn font(name: &str) -> String {
    format!("<< /Type /Font /Subtype /Type1 /BaseFont /{name} /Encoding /WinAnsiEncoding >>")
}

/// A string for a PDF text operator. The sheet is ASCII apart from the bullet,
/// which is 0x95 in WinAnsi; anything else would print wrongly, so it is dropped.
fn escape(text: &str) -> Zeroizing<String> {
    // Twice the length covers every character escaped, so it never grows.
    let mut out = Zeroizing::new(String::with_capacity(text.len() * 2));
    for character in text.chars() {
        match character {
            '\\' | '(' | ')' => {
                out.push('\\');
                out.push(character);
            }
            '\u{2022}' => out.push_str("\\225"),
            ' '..='~' => out.push(character),
            _ => {}
        }
    }
    out
}

/// Helvetica's advance widths for ASCII 32 to 126, in thousandths of the font size.
const HELVETICA: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667,
    611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500,
    222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

fn text_width(text: &str, size: f32) -> f32 {
    let units: u32 = text
        .bytes()
        .map(|byte| match byte {
            32..=126 => u32::from(HELVETICA[usize::from(byte - 32)]),
            _ => 556,
        })
        .sum();
    units as f32 * size / 1000.0
}

fn wrap(text: &str, size: f32, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let candidate = if line.is_empty() {
            word.to_string()
        } else {
            format!("{line} {word}")
        };
        if !line.is_empty() && text_width(&candidate, size) > width {
            lines.push(std::mem::replace(&mut line, word.to_string()));
        } else {
            line = candidate;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::super::sheet::tests::{date, words};
    use super::*;

    #[test]
    fn the_cross_reference_table_points_at_every_object() {
        let pdf = document(&words(), date());
        let text = String::from_utf8_lossy(&pdf);
        let start: usize = text
            .rsplit("startxref\n")
            .next()
            .and_then(|tail| tail.lines().next())
            .and_then(|line| line.parse().ok())
            .unwrap();
        assert!(text[start..].starts_with("xref\n0 9\n"));
        let entries: Vec<usize> = text[start..]
            .lines()
            .skip(3)
            .take(8)
            .map(|line| line[..10].parse().unwrap())
            .collect();
        for (index, offset) in entries.iter().enumerate() {
            assert!(
                text[*offset..].starts_with(&format!("{} 0 obj\n", index + 1)),
                "object {} is not at {offset}",
                index + 1
            );
        }
        assert!(text.ends_with("%%EOF\n"));
    }

    #[test]
    fn the_stream_length_matches_its_contents() {
        let pdf = document(&words(), date());
        let text = String::from_utf8_lossy(&pdf);
        let length: usize = text
            .split("/Length ")
            .nth(1)
            .and_then(|tail| tail.split(' ').next())
            .and_then(|number| number.parse().ok())
            .unwrap();
        let (_, body) = text.split_once("stream\n").unwrap();
        assert_eq!(body.find("endstream"), Some(length));
    }

    #[test]
    fn the_buffers_never_grow_and_leave_the_words_behind() {
        let longest = ["wwwwwwww"; 24];
        let pdf = document(&longest, date());
        let text = String::from_utf8_lossy(&pdf);
        let (_, body) = text.split_once("stream\n").unwrap();
        let content = body.find("endstream").unwrap();
        assert!(content <= OPS_CAPACITY, "{content}");
        assert!(pdf.len() - content <= FRAME_CAPACITY, "{}", pdf.len());
    }

    #[test]
    fn every_word_is_on_the_page_with_its_number() {
        let pdf = document(&words(), date());
        let text = String::from_utf8_lossy(&pdf);
        for (index, word) in words().iter().enumerate() {
            assert!(text.contains(&format!("({word}) Tj")), "{word}");
            assert!(text.contains(&format!("({}.) Tj", index + 1)));
        }
        assert!(text.contains("(Created 15 December 2026) Tj"));
    }

    #[test]
    fn the_page_does_not_run_off_the_bottom() {
        let pdf = document(&words(), date());
        let text = String::from_utf8_lossy(&pdf);
        let tokens: Vec<&str> = text.split_whitespace().collect();
        let lowest = tokens
            .windows(2)
            .filter(|pair| pair[1] == "Td")
            .filter_map(|pair| pair[0].parse::<f32>().ok())
            .fold(f32::MAX, f32::min);
        assert!(lowest > 40.0, "text reaches y = {lowest}");
    }

    #[test]
    fn brackets_and_backslashes_are_escaped() {
        assert_eq!(escape(r"a (b) \c").as_str(), r"a \(b\) \\c");
        assert_eq!(escape("\u{2022} \u{00e9}").as_str(), "\\225 ");
    }

    #[test]
    fn long_text_wraps_inside_the_margins() {
        for line in wrap(sheet::INTRO, 10.5, TEXT_WIDTH) {
            assert!(text_width(&line, 10.5) <= TEXT_WIDTH, "{line}");
        }
    }
}
