//! Which character of a block is under the pointer, and where a stretch of its
//! text is drawn. Slint keeps both to itself, so this lays the text out again
//! the way its `sharedparley` module does, with the same engine and fonts.

use std::cell::RefCell;
use std::ops::Range;

use parley::editing::{Cursor, Selection};
use parley::style::{FontFamily, FontFamilyName, FontStyle, FontWeight, GenericFamily, LineHeight};
use parley::{
    Affinity, Alignment, AlignmentOptions, FontContext, Layout, LayoutContext, StyleProperty,
};
use slint::fontique_012::fontique;

use super::editor::marks::Mark;

pub const NOTE_FAMILY: &str = "Sealbook Text";
pub const MONO_FAMILY: &str = "JetBrains Mono";
/// Slint's own, for code within a line.
const CODE_SCALE: f32 = 0.85;

thread_local! {
    static CONTEXTS: RefCell<Option<(FontContext, LayoutContext<()>)>> = const { RefCell::new(None) };
}

/// Sets inline code in the bundled font, which Slint otherwise takes from
/// whatever the system calls monospace: Courier, on a Mac.
pub fn use_bundled_mono() {
    let mut collection = slint::fontique_012::shared_collection();
    if let Some(family) = collection.family_id(MONO_FAMILY) {
        collection.set_generic_families(fontique::GenericFamily::Monospace, [family].into_iter());
    }
}

/// How a block's text is set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Setting {
    pub family: &'static str,
    pub size: f32,
    pub weight: f32,
    /// How wide the block is, and physical pixels to a logical one.
    pub width: f32,
    pub scale: f32,
}

/// In logical pixels from the text's top left corner.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

struct Paragraph {
    range: Range<usize>,
    y: f32,
    layout: Layout<()>,
}

pub struct Laid {
    paragraphs: Vec<Paragraph>,
    height: f32,
    scale: f32,
}

/// The line height each font asks for, as a share of its size. See
/// `scripts/build-note-fonts.py`; the tests hold these to what Slint draws.
fn line_height(family: &str) -> f32 {
    if family == MONO_FAMILY {
        1.32
    } else {
        3277.0 / 2048.0
    }
}

pub fn lay_out(text: &str, marks: &[(Range<usize>, Vec<Mark>)], setting: &Setting) -> Laid {
    CONTEXTS.with_borrow_mut(|contexts| {
        let (fonts, context) = contexts.get_or_insert_with(|| {
            let fonts = FontContext {
                collection: slint::fontique_012::shared_collection(),
                source_cache: Default::default(),
            };
            (fonts, LayoutContext::new())
        });
        let ratio = line_height(setting.family);
        let families = [
            FontFamilyName::named(setting.family),
            FontFamilyName::Generic(GenericFamily::SystemUi),
            FontFamilyName::Generic(GenericFamily::SansSerif),
        ];
        let mut paragraphs = Vec::new();
        let (mut start, mut y) = (0, 0.0);
        for line in text.split('\n') {
            let range = start..start + line.len();
            start = range.end + 1;
            let mut builder = context.ranged_builder(fonts, line, setting.scale, false);
            builder.push_default(StyleProperty::LineHeight(LineHeight::FontSizeRelative(
                ratio,
            )));
            builder.push_default(FontFamily::List(families.as_slice().into()));
            builder.push_default(StyleProperty::FontWeight(FontWeight::new(setting.weight)));
            builder.push_default(StyleProperty::FontSize(setting.size));
            builder.push_default(StyleProperty::OverflowWrap(
                parley::style::OverflowWrap::Anywhere,
            ));
            for (span, marks) in marks {
                let from = span.start.max(range.start);
                let to = span.end.min(range.end);
                if from >= to {
                    continue;
                }
                let within = from - range.start..to - range.start;
                for mark in marks {
                    match mark {
                        Mark::Bold => builder
                            .push(StyleProperty::FontWeight(FontWeight::BOLD), within.clone()),
                        Mark::Italic => builder
                            .push(StyleProperty::FontStyle(FontStyle::Italic), within.clone()),
                        Mark::Code => {
                            builder.push(
                                StyleProperty::FontFamily(FontFamily::Single(
                                    FontFamilyName::Generic(GenericFamily::Monospace),
                                )),
                                within.clone(),
                            );
                            builder.push(
                                StyleProperty::FontSize(setting.size * CODE_SCALE),
                                within.clone(),
                            );
                        }
                        Mark::Strike => {}
                    }
                }
            }
            let mut layout = builder.build(line);
            layout.break_all_lines(Some(setting.width * setting.scale));
            layout.align(Alignment::Left, AlignmentOptions::default());
            let height = layout.height();
            paragraphs.push(Paragraph { range, y, layout });
            y += height;
        }
        Laid {
            paragraphs,
            height: y / setting.scale,
            scale: setting.scale,
        }
    })
}

impl Laid {
    #[cfg(test)]
    pub fn height(&self) -> f32 {
        self.height
    }

    fn paragraph_at(&self, y: f32) -> &Paragraph {
        let y = y * self.scale;
        let after = self.paragraphs.partition_point(|each| each.y <= y);
        &self.paragraphs[after.saturating_sub(1)]
    }

    /// The caret nearest a point, which may be outside the text.
    pub fn offset_at(&self, x: f32, y: f32) -> usize {
        let paragraph = self.paragraph_at(y);
        let y = y * self.scale - paragraph.y;
        let cursor = Cursor::from_point(&paragraph.layout, x * self.scale, y);
        paragraph.range.start + cursor.index()
    }

    /// The character drawn at a point, if one is.
    pub fn character_at(&self, x: f32, y: f32) -> Option<usize> {
        if y < 0.0 || y >= self.height {
            return None;
        }
        let paragraph = self.paragraph_at(y);
        let y = y * self.scale - paragraph.y;
        let (cluster, _) = parley::Cluster::from_point_exact(&paragraph.layout, x * self.scale, y)?;
        Some(paragraph.range.start + cluster.text_range().start)
    }

    pub fn word_at(&self, x: f32, y: f32) -> Range<usize> {
        let paragraph = self.paragraph_at(y);
        let y = y * self.scale - paragraph.y;
        let word = Selection::word_from_point(&paragraph.layout, x * self.scale, y).text_range();
        paragraph.range.start + word.start..paragraph.range.start + word.end
    }

    /// Where each line of `range` is drawn, from the top.
    pub fn places(&self, range: Range<usize>) -> Vec<Place> {
        let mut out = Vec::new();
        for paragraph in &self.paragraphs {
            let from = range.start.max(paragraph.range.start);
            let to = range.end.min(paragraph.range.end);
            if from >= to {
                continue;
            }
            let at = |offset: usize| {
                Cursor::from_byte_index(
                    &paragraph.layout,
                    offset - paragraph.range.start,
                    Affinity::Downstream,
                )
            };
            Selection::new(at(from), at(to)).geometry_with(&paragraph.layout, |rect, _| {
                out.push(Place {
                    x: rect.x0 as f32 / self.scale,
                    y: (rect.y0 as f32 + paragraph.y) / self.scale,
                    width: rect.width() as f32 / self.scale,
                    height: rect.height() as f32 / self.scale,
                });
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use slint::ComponentHandle;

    use super::*;
    use crate::notes::editor::doc::parse_source;
    use crate::notes::editor::runs::Runs;
    use crate::notes::editor::shown::Shown;
    use crate::notes::{editor::highlight, render};

    slint::slint! {
        #[edition = "1.19"]
        export component Drawn inherits Window {
            in property <styled-text> text;
            in property <string> family;
            in property <length> size;
            in property <length> room;
            out property <length> tall: drawn.height;
            width: 900px;
            height: 2000px;
            VerticalLayout {
                alignment: start;
                HorizontalLayout {
                    alignment: start;
                    drawn := StyledText {
                        width: root.room;
                        text: root.text;
                        default-font-family: root.family;
                        default-font-size: root.size;
                    }
                }
            }
        }
    }

    const SAMPLES: [&str; 8] = [
        "One line.",
        "A longer paragraph that has to run over several lines in any of these columns, \
         so that where each one breaks depends on every width before it.",
        "Some **bold words that run on a while** and *italic ones that do the same* and \
         `inline code of some length` and ***both*** then ~~struck~~ text to the end of it.",
        "See [a link to somewhere](https://example.com/) among the other words of a line \
         that is long enough to wrap, and [another](https://example.com/b).",
        "a hard\nbreak and then a long second line that also has to wrap at least once, maybe more",
        "Emoji \u{1f9ad} and \u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} families, \u{00e9}\u{00e0}\u{00fc}, \u{65e5}\u{672c}\u{8a9e} and \u{0645}\u{0631}\u{062d}\u{0628}\u{0627} in one long line of mixed scripts",
        "https://example.com/an/address/with/no/spaces/that/is/far/longer/than/the/column/is/wide/and/so/breaks/anywhere",
        "one  two   three    and trailing spaces that hang at the end of a wrapped line    here",
    ];

    /// Everything else here rests on laying text out as Slint does.
    #[test]
    fn text_wraps_where_slint_wraps_it() {
        let (screen, _ui) = crate::app::controller::lock_tests::headless_window();
        let drawn = Drawn::new().unwrap();
        drawn.show().unwrap();
        for scale in [1.0, 2.0] {
            screen.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
            for (family, size) in [
                (NOTE_FAMILY, 15.0),
                (NOTE_FAMILY, 24.0),
                (MONO_FAMILY, 13.0),
            ] {
                for room in [700.0, 431.0, 260.0] {
                    for sample in SAMPLES {
                        let (text, marks, markup) = if family == MONO_FAMILY {
                            let text = Shown::code(sample).text;
                            (text, Vec::new(), highlight::plain(sample))
                        } else {
                            let tree = parse_source(sample);
                            let runs = Runs::new(&tree);
                            (runs.text(), runs.stretches(), render::markup(&tree))
                        };
                        drawn.set_family(family.into());
                        drawn.set_size(size);
                        drawn.set_room(room);
                        drawn.set_text(slint::StyledText::from_markdown(&markup).unwrap());
                        let setting = Setting {
                            family,
                            size,
                            weight: 400.0,
                            width: room,
                            scale,
                        };
                        let ours = lay_out(&text, &marks, &setting).height();
                        let theirs = drawn.get_tall();
                        assert!(
                            (ours - theirs).abs() < 1.0,
                            "{ours} against {theirs}: {family} {size} in {room} at {scale}: {text}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_place_in_the_text_is_found_again_from_where_it_is_drawn() {
        let (_screen, _ui) = crate::app::controller::lock_tests::headless_window();
        let text = "Some text that wraps over a few lines in a narrow column\nand a second one";
        let setting = Setting {
            family: NOTE_FAMILY,
            size: 15.0,
            weight: 400.0,
            width: 180.0,
            scale: 2.0,
        };
        let laid = lay_out(text, &[], &setting);
        for (at, c) in text.char_indices().filter(|(_, c)| c.is_alphabetic()) {
            let place = laid.places(at..at + c.len_utf8())[0];
            let (x, y) = (place.x + place.width * 0.25, place.y + place.height / 2.0);
            assert_eq!(laid.offset_at(x, y), at, "{c} at {at}");
            assert_eq!(laid.character_at(x, y), Some(at), "{c} at {at}");
        }
        let word = laid.places(5..9)[0];
        assert_eq!(laid.word_at(word.x + 5.0, word.y + 5.0), 5..9);
        assert_eq!(laid.offset_at(-50.0, -50.0), 0);
        assert_eq!(laid.offset_at(900.0, 900.0), text.len());
        assert_eq!(laid.character_at(900.0, 5.0), None);
        // One stretch for each line it covers, with no gap between them.
        let lines = laid.places(0..text.find('\n').unwrap());
        assert!(lines.len() > 2);
        assert!(lines
            .windows(2)
            .all(|pair| (pair[0].y + pair[0].height - pair[1].y).abs() < 0.6));
    }
}
