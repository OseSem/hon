//! How a novel's text is set: each block's text in runs of one style, and in page mode
//! which lines go on which page.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ops::Range;

use gpui::{FontStyle, FontWeight, SharedString, TextRun, Window, px};
use hon_core::text::{Align, Block, Span};

use crate::settings::{Gap, TextSettings};
use crate::theme::Color;

/// Serifs that read well, best first, for when the chosen font isn't installed: macOS's,
/// Windows', then what Linux desktops come with.
const SERIFS: [&str; 9] = [
    "Literata",
    "Charter",
    "Iowan Old Style",
    "Georgia",
    "Cambria",
    "Noto Serif",
    "Source Serif 4",
    "DejaVu Serif",
    "Liberation Serif",
];

thread_local! {
    static INSTALLED: RefCell<Option<BTreeSet<String>>> = const { RefCell::new(None) };
}

/// Every font family there is, hon's and the system's, by name.
pub fn installed<R>(cx: &gpui::App, f: impl FnOnce(&BTreeSet<String>) -> R) -> R {
    INSTALLED.with_borrow_mut(|known| {
        let known = known.get_or_insert_with(|| {
            let names = cx.text_system().all_font_names().into_iter();
            // macOS lists the fonts of its own interface under names with a dot first.
            names
                .filter(|n| !n.starts_with('.') && n != "lucide")
                .collect()
        });
        f(known)
    })
}

/// Looks again which families there are, the next time that's asked.
pub fn fonts_changed() {
    INSTALLED.set(None);
}

/// The family `name` is set in: itself, or a serif that's here.
pub fn family(name: &str, cx: &gpui::App) -> SharedString {
    installed(cx, |known| {
        std::iter::once(name)
            .chain(SERIFS)
            .find(|n| known.contains(*n))
            .unwrap_or("Figtree")
            .to_string()
            .into()
    })
}

/// The settings that change where lines fall, in points.
#[derive(Debug, Clone, PartialEq)]
pub struct Type {
    pub family: SharedString,
    pub size: f32,
    pub line: f32,
    pub gap: f32,
    pub indent: bool,
}

impl Type {
    pub fn of(s: &TextSettings, cx: &gpui::App) -> Type {
        // Whole points, so lines add up to the page's height exactly.
        let line = (s.size * s.line_height).round();
        Type {
            family: family(&s.font, cx),
            size: s.size,
            line,
            gap: match s.gap {
                Gap::None => 0.0,
                Gap::Small => (line * 0.5).round(),
                Gap::Large => line,
            },
            indent: s.indent,
        }
    }
}

/// A block's text ready to draw.
#[derive(Clone)]
pub struct Set {
    pub text: SharedString,
    pub runs: Vec<TextRun>,
    pub size: f32,
    pub line: f32,
    pub align: Align,
    pub quote: bool,
    pub heading: bool,
    /// How many bytes the indent put before the block's own text.
    pub shift: usize,
}

/// A quote's text starts and ends this far in.
pub const QUOTE: f32 = 28.0;
/// The indent of a paragraph's first line, about 1.5 em in [`INDENT_FONT`]. Few book fonts
/// have the wide spaces, and the one a system takes them from may make them any width.
const INDENT: &str = "\u{a0}\u{a0}\u{a0}\u{a0}\u{a0}\u{a0}";
const INDENT_FONT: &str = "Figtree";

/// `block` as text; `None` for images and rules. `first` is a paragraph with none before it
/// to be told from, as after a heading, which has no indent.
pub fn set(block: &Block, t: &Type, first: bool, ink: Color) -> Option<Set> {
    let (spans, align, quote, level) = match block {
        Block::Heading { level, spans } => (spans, Align::Start, false, Some(*level)),
        Block::Paragraph {
            spans,
            align,
            quote,
        } => (spans, *align, *quote, None),
        Block::Image { .. } | Block::Rule => return None,
    };
    let scale = match level {
        Some(1) => 1.6,
        Some(2) => 1.4,
        Some(3) => 1.2,
        Some(_) => 1.1,
        None => 1.0,
    };
    let indent = t.indent && level.is_none() && align == Align::Start && !quote && !first;
    let shift = if indent { INDENT.len() } else { 0 };
    let mut text = String::with_capacity(shift + spans.iter().map(|s| s.text.len()).sum::<usize>());
    let mut runs = Vec::with_capacity(spans.len() + 1);
    if indent {
        text.push_str(INDENT);
        let mut indent = run(shift, t, false, false, ink);
        indent.font = gpui::font(INDENT_FONT);
        runs.push(indent);
    }
    for Span {
        text: words,
        bold,
        italic,
    } in spans
    {
        if words.is_empty() {
            continue;
        }
        text.push_str(words);
        runs.push(run(words.len(), t, *bold || level.is_some(), *italic, ink));
    }
    let size = (t.size * scale).round();
    Some(Set {
        text: text.into(),
        runs,
        size,
        line: match level {
            Some(_) => (size * 1.3).round(),
            None => t.line,
        },
        align,
        quote,
        heading: level.is_some(),
        shift,
    })
}

fn run(len: usize, t: &Type, bold: bool, italic: bool, ink: Color) -> TextRun {
    let mut font = gpui::font(t.family.clone());
    font.weight = if bold {
        FontWeight::BOLD
    } else {
        FontWeight::NORMAL
    };
    if italic {
        font.style = FontStyle::Italic;
    }
    TextRun {
        len,
        font,
        color: ink.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

impl Set {
    /// Puts `background` behind the bytes `range` of the block's own text.
    pub fn mark(&mut self, range: Range<usize>, background: Color) {
        let range = range.start + self.shift..range.end + self.shift;
        let mut at = 0;
        let mut runs = Vec::with_capacity(self.runs.len() + 2);
        for run in self.runs.drain(..) {
            let (start, end) = (at, at + run.len);
            at = end;
            let cuts = [
                start,
                range.start.clamp(start, end),
                range.end.clamp(start, end),
                end,
            ];
            for (i, w) in cuts.windows(2).enumerate() {
                if w[0] == w[1] {
                    continue;
                }
                let mut part = run.clone();
                part.len = w[1] - w[0];
                if i == 1 {
                    part.background_color = Some(background.into());
                }
                runs.push(part);
            }
        }
        self.runs = runs;
    }

    /// Where each line starts, in bytes, wrapped at `width`.
    pub fn lines(&self, width: f32, window: &Window) -> Vec<usize> {
        let width = width - if self.quote { 2.0 * QUOTE } else { 0.0 };
        let shaped = window.text_system().shape_text(
            self.text.clone(),
            px(self.size),
            &self.runs,
            Some(px(width.max(1.0))),
            None,
        );
        let mut starts = Vec::new();
        let mut from = 0;
        for line in shaped.unwrap_or_default() {
            starts.push(from);
            for b in line.wrap_boundaries() {
                let glyph = line
                    .unwrapped_layout
                    .runs
                    .get(b.run_ix)
                    .and_then(|r| r.glyphs.get(b.glyph_ix));
                starts.push(from + glyph.map_or(0, |g| g.index));
            }
            // And the line break after it.
            from += line.len() + 1;
        }
        if starts.is_empty() {
            starts.push(0);
        }
        starts
    }
}

/// What a page is filled with, in order: a chapter's title, then its blocks.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    /// Kept in one piece: a title, an image, a rule. `before` is the space above it when
    /// it isn't at the top of a page.
    Solid { height: f32, before: f32 },
    Lines {
        lines: usize,
        line: f32,
        before: f32,
        /// Stays with what follows it, as a heading does.
        keep: bool,
    },
}

/// Some of a part's lines on a page, `y` points down. A solid part has one.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub part: usize,
    pub lines: Range<usize>,
    pub y: f32,
}

/// Fills pages `height` tall with `parts`. A paragraph never leaves one line alone at the
/// bottom of a page or the top of the next, unless it has to.
pub fn paginate(parts: &[Part], height: f32) -> Vec<Vec<Piece>> {
    let mut pages: Vec<Vec<Piece>> = vec![Vec::new()];
    let mut y = 0.0;
    let fits = |room: f32, line: f32| ((room + 0.01) / line).floor().max(0.0) as usize;
    for (part, p) in parts.iter().enumerate() {
        match *p {
            Part::Solid { height: h, before } => {
                let h = h.min(height);
                if h <= 0.0 {
                    continue;
                }
                let gap = if y > 0.0 { before } else { 0.0 };
                let gap = if y + gap + h > height + 0.01 && y > 0.0 {
                    pages.push(Vec::new());
                    y = 0.0;
                    0.0
                } else {
                    gap
                };
                y += gap;
                pages.last_mut().expect("a page").push(Piece {
                    part,
                    lines: 0..1,
                    y,
                });
                y += h;
            }
            Part::Lines {
                lines,
                line,
                before,
                keep,
            } => {
                let mut start = 0;
                while start < lines {
                    let gap = if y > 0.0 && start == 0 { before } else { 0.0 };
                    let left = lines - start;
                    let room = fits(height - y - gap, line);
                    let mut take = room.min(left);
                    if y > 0.0 {
                        let alone = start == 0 && take == 1 && left > 1;
                        // A heading wants two lines of text under it.
                        let stranded = keep && room < left + 2;
                        if take == 0 || alone || stranded {
                            pages.push(Vec::new());
                            y = 0.0;
                            continue;
                        }
                    }
                    if left - take == 1 && take > 2 {
                        take -= 1;
                    }
                    let take = take.max(1);
                    y += gap;
                    pages.last_mut().expect("a page").push(Piece {
                        part,
                        lines: start..start + take,
                        y,
                    });
                    y += take as f32 * line;
                    start += take;
                    if start < lines {
                        pages.push(Vec::new());
                        y = 0.0;
                    }
                }
            }
        }
    }
    pages
}

/// The page that shows `line` of `part`: the last one starting at or before it.
pub fn page_of(pages: &[Vec<Piece>], part: usize, line: usize) -> usize {
    let after = pages.partition_point(|page| {
        page.first()
            .is_none_or(|p| (p.part, p.lines.start) <= (part, line))
    });
    after.saturating_sub(1)
}

/// How big a picture of `size` pixels is shown in a column `width` wide: as wide as the
/// column but no bigger than it is, and no taller than `height`.
pub fn fit(size: Option<(u32, u32)>, width: f32, height: f32) -> (f32, f32) {
    // Until it's there: about the shape of an illustration.
    let (w, h) = size.map_or((width * 0.6, width * 0.85), |(w, h)| {
        (w.max(1) as f32, h.max(1) as f32)
    });
    let scale = (width / w).min(height / h).min(1.0);
    ((w * scale).floor(), (h * scale).floor())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: usize) -> Part {
        Part::Lines {
            lines,
            line: 10.0,
            before: 0.0,
            keep: false,
        }
    }

    /// The parts and lines on each page.
    fn shown(pages: &[Vec<Piece>]) -> Vec<Vec<(usize, Range<usize>)>> {
        pages
            .iter()
            .map(|p| p.iter().map(|p| (p.part, p.lines.clone())).collect())
            .collect()
    }

    #[test]
    fn text_runs_over_pages_without_losing_a_line() {
        let parts = [text(7), text(12), text(1), text(30)];
        for height in [10.0, 25.0, 50.0, 95.0, 1000.0] {
            let pages = paginate(&parts, height);
            for (i, p) in parts.iter().enumerate() {
                let Part::Lines { lines, .. } = p else {
                    unreachable!()
                };
                let mut next = 0;
                for piece in pages.iter().flatten().filter(|p| p.part == i) {
                    assert_eq!(piece.lines.start, next, "at {height}");
                    next = piece.lines.end;
                }
                assert_eq!(next, *lines, "at {height}");
            }
            for page in &pages {
                assert!(!page.is_empty());
                let last = page.last().unwrap();
                let end = last.y + last.lines.len() as f32 * 10.0;
                assert!(end <= height.max(10.0) + 0.01, "at {height}: {end}");
            }
        }
    }

    #[test]
    fn a_paragraph_leaves_no_line_alone() {
        // Four lines fit under the first; the fifth would be alone on the next page.
        let pages = paginate(&[text(5), text(6)], 100.0);
        assert_eq!(shown(&pages), [vec![(0, 0..5), (1, 0..4)], vec![(1, 4..6)]]);
        // One line fits under the first: it all goes to the next page.
        let pages = paginate(&[text(9), text(3)], 100.0);
        assert_eq!(shown(&pages), [vec![(0, 0..9)], vec![(1, 0..3)]]);
    }

    #[test]
    fn a_heading_stays_with_its_text() {
        let heading = Part::Lines {
            lines: 1,
            line: 10.0,
            before: 0.0,
            keep: true,
        };
        let pages = paginate(&[text(8), heading.clone(), text(4)], 100.0);
        assert_eq!(shown(&pages), [vec![(0, 0..8)], vec![(1, 0..1), (2, 0..4)]]);
        let pages = paginate(&[text(6), heading, text(3)], 100.0);
        assert_eq!(shown(&pages), [vec![(0, 0..6), (1, 0..1), (2, 0..3)]]);
    }

    #[test]
    fn a_picture_that_doesnt_fit_goes_on_and_one_too_tall_is_shrunk() {
        let picture = |height| Part::Solid {
            height,
            before: 5.0,
        };
        let pages = paginate(&[text(5), picture(60.0), text(1), picture(500.0)], 100.0);
        assert_eq!(
            shown(&pages),
            [vec![(0, 0..5)], vec![(1, 0..1), (2, 0..1)], vec![(3, 0..1)]]
        );
        assert_eq!(pages[1][0].y, 0.0, "no space above it at the top");
        assert_eq!(fit(Some((1000, 2000)), 400.0, 300.0), (150.0, 300.0));
        assert_eq!(fit(Some((100, 100)), 400.0, 300.0), (100.0, 100.0));
    }

    #[test]
    fn a_line_is_on_the_page_it_was_put_on() {
        let pages = paginate(&[text(5), text(12), text(3)], 60.0);
        for (i, page) in pages.iter().enumerate() {
            for piece in page {
                for line in piece.lines.clone() {
                    assert_eq!(page_of(&pages, piece.part, line), i);
                }
            }
        }
        assert_eq!(page_of(&pages, usize::MAX, 0), pages.len() - 1);
        assert_eq!(page_of(&[], 0, 0), 0);
    }

    #[test]
    fn marks_cut_runs_where_they_start_and_end() {
        let t = Type {
            family: "Figtree".into(),
            size: 17.0,
            line: 27.0,
            gap: 0.0,
            indent: true,
        };
        let span = |text: &str, italic| Span {
            text: text.into(),
            bold: false,
            italic,
        };
        let block = Block::Paragraph {
            spans: vec![
                span("One ", false),
                span("two", true),
                span(" three", false),
            ],
            align: Align::Start,
            quote: false,
        };
        let mut set = set(&block, &t, false, Color::WHITE).unwrap();
        assert_eq!(set.shift, INDENT.len());
        set.mark(2..6, Color::BLACK);
        let runs: Vec<(usize, bool)> = set
            .runs
            .iter()
            .map(|r| (r.len, r.background_color.is_some()))
            .collect();
        assert_eq!(
            runs,
            [
                (INDENT.len(), false),
                (2, false),
                (2, true),
                (2, true),
                (1, false),
                (6, false)
            ]
        );
        let total: usize = set.runs.iter().map(|r| r.len).sum();
        assert_eq!(total, set.text.len());
        let first = super::set(&block, &t, true, Color::WHITE).unwrap();
        assert_eq!(first.shift, 0, "a first paragraph has no indent");
    }
}
