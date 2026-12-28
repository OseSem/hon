//! A novel's chapter in the terminal: its text wrapped into a column, what's found in it, and
//! where the reader is.

use std::collections::HashMap;
use std::ops::Range;

use hon_core::text::{Align, Block, ChapterText, Found, Span, minutes};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span as Styled};
use ratatui_image::FontSize;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Rows of the last screen still shown after paging, to keep your place.
const OVERLAP: usize = 2;
const QUOTE_INDENT: u16 = 4;

/// The chapter's text as the reader shows it.
#[derive(Debug, Default)]
pub struct TextView {
    /// `None` while it loads.
    pub text: Option<Result<ChapterText, String>>,
    /// The block at the top of the screen and the byte of its text the top row starts at,
    /// which hold when the column changes width.
    at: (usize, usize),
    /// Words up to each block.
    words: Vec<usize>,
    /// Each image's size in pixels, once it has loaded.
    sizes: HashMap<usize, (u32, u32)>,
    pub layout: Layout,
    pub find: Option<Find>,
    /// The cursor in the list of chapters, while that's open.
    pub contents: Option<usize>,
}

#[derive(Debug, Default)]
pub struct Find {
    pub query: String,
    /// Still being typed.
    pub typing: bool,
    pub hits: Vec<Found>,
    pub current: usize,
}

/// The text wrapped for one size of screen.
#[derive(Debug, Default)]
pub struct Layout {
    key: Option<(u16, u16, usize)>,
    pub rows: Vec<Row>,
    pub top: usize,
    height: usize,
}

#[derive(Debug)]
pub struct Row {
    pub block: usize,
    pub kind: RowKind,
}

#[derive(Debug)]
pub enum RowKind {
    Text {
        /// Columns before the text.
        x: u16,
        /// The bytes of the block's text it shows.
        range: Range<usize>,
        line: Line<'static>,
        quote: bool,
    },
    Rule,
    Blank,
    /// Row `.0` of the `.1` rows the image takes.
    Image(u16, u16),
}

impl TextView {
    /// Shows `text` from paragraph `block` on.
    pub fn show(&mut self, text: Result<ChapterText, String>, block: usize) {
        if let Ok(text) = &text {
            let mut sum = 0;
            let count = |b: &Block| b.text().split_whitespace().count();
            self.words = text
                .blocks
                .iter()
                .map(|b| {
                    sum += count(b);
                    sum
                })
                .collect();
        }
        self.at = (block, 0);
        self.text = Some(text);
    }

    fn blocks(&self) -> &[Block] {
        match &self.text {
            Some(Ok(text)) => &text.blocks,
            _ => &[],
        }
    }

    /// The paragraph at the top of the screen, and how many there are.
    pub fn position(&self) -> (usize, usize) {
        (self.at.0, self.blocks().len())
    }

    /// Whether the end of the chapter is on screen.
    pub fn at_end(&self) -> bool {
        self.layout.key.is_some() && self.layout.top >= self.max_top()
    }

    pub fn percent(&self) -> usize {
        match self.position() {
            _ if self.at_end() => 100,
            (_, 0) => 0,
            (at, of) => at * 100 / of,
        }
    }

    /// About how long the rest takes to read; `None` at the end.
    pub fn minutes_left(&self) -> Option<usize> {
        let total = *self.words.last()?;
        let before = self.at.0.checked_sub(1).map_or(0, |i| self.words[i]);
        (!self.at_end()).then(|| minutes(total - before))
    }

    /// Takes in the size of the image in `block`, so the text makes room for it.
    pub fn image_size(&mut self, block: usize, size: (u32, u32)) {
        self.sizes.insert(block, size);
    }

    /// The images from the screen on that a reader gets to next.
    pub fn images_ahead(&self) -> impl Iterator<Item = (usize, &hon_core::model::PageRef)> {
        let ahead = self.blocks().iter().enumerate().skip(self.at.0);
        ahead.filter_map(|(i, b)| match b {
            Block::Image { page, .. } => Some((i, page)),
            _ => None,
        })
    }

    /// Wraps the text for a `width`×`height` column, keeping the place in it.
    pub fn lay_out(&mut self, width: u16, height: u16, font: FontSize) {
        let key = Some((width, height, self.sizes.len()));
        if self.layout.key == key || !matches!(self.text, Some(Ok(_))) || width == 0 {
            return;
        }
        let mut rows = Vec::new();
        for (i, block) in self.blocks().iter().enumerate() {
            if i > 0 {
                rows.push(Row {
                    block: i - 1,
                    kind: RowKind::Blank,
                });
            }
            let image_rows = || match self.sizes.get(&i) {
                Some(&size) => image_rows(size, width, height, font),
                None => 1,
            };
            let kinds = block_rows(block, width, image_rows);
            rows.extend(kinds.into_iter().map(|kind| Row { block: i, kind }));
        }
        let (block, byte) = self.at;
        let top = rows.iter().rposition(|r| {
            let start = match &r.kind {
                RowKind::Text { range, .. } => range.start,
                RowKind::Image(row, _) => usize::from(*row),
                RowKind::Rule => 0,
                RowKind::Blank => return false,
            };
            r.block == block && start <= byte
        });
        self.layout = Layout {
            key,
            rows,
            top: top.unwrap_or(0),
            height: height.into(),
        };
        self.layout.top = self.layout.top.min(self.max_top());
    }

    fn max_top(&self) -> usize {
        self.layout.rows.len().saturating_sub(self.layout.height)
    }

    fn go(&mut self, top: usize) {
        self.layout.top = top.min(self.max_top());
        let from = self.layout.rows.iter().skip(self.layout.top);
        let mut shown = from.filter(|r| !matches!(r.kind, RowKind::Blank));
        if let Some(row) = shown.next() {
            let byte = match &row.kind {
                RowKind::Text { range, .. } => range.start,
                RowKind::Image(row, _) => usize::from(*row),
                _ => 0,
            };
            self.at = (row.block, byte);
        }
    }

    pub fn scroll(&mut self, by: isize) {
        self.go(self.layout.top.saturating_add_signed(by));
    }

    pub fn go_to_start(&mut self) {
        self.go(0);
    }

    pub fn go_to_end(&mut self) {
        self.go(usize::MAX);
    }

    fn step(&self) -> usize {
        self.layout.height.saturating_sub(OVERLAP).max(1)
    }

    /// A screen on, stopping at an image that isn't in full view yet.
    pub fn page_down(&mut self) {
        let top = self.layout.top;
        let next = top + self.step();
        let image = self.images().find(|image| {
            let whole = image.end <= top + self.layout.height;
            image.start > top && image.start <= next && !whole
        });
        self.go(image.map_or(next, |image| image.start));
    }

    /// A screen back, showing an image the new top would cut off in full.
    pub fn page_up(&mut self) {
        let next = self.layout.top.saturating_sub(self.step());
        let cut = self.images().find(|image| image.contains(&next));
        self.go(cut.map_or(next, |image| image.start));
    }

    /// The rows each image takes.
    fn images(&self) -> impl Iterator<Item = Range<usize>> {
        let rows = self.layout.rows.iter().enumerate();
        rows.filter_map(|(i, row)| match row.kind {
            RowKind::Image(0, count) => Some(i..i + usize::from(count)),
            _ => None,
        })
    }

    /// The first image in full view: its block and the rows on screen it takes. The terminal
    /// draws one at a time.
    pub fn image_in_view(&self) -> Option<(usize, Range<usize>)> {
        let top = self.layout.top;
        let bottom = top + self.layout.height;
        let image = self.images().find(|i| i.start >= top && i.end <= bottom)?;
        let block = self.layout.rows[image.start].block;
        Some((block, image.start - top..image.end - top))
    }

    /// Looks for `query`, going to the first place at or after the top of the screen.
    pub fn search(&mut self, query: String) {
        let hits = match &self.text {
            Some(Ok(text)) => text.find(&query),
            _ => Vec::new(),
        };
        let at = self.at;
        let next = hits.iter().position(|h| (h.block, h.range.start) >= at);
        self.find = Some(Find {
            query,
            typing: true,
            hits,
            current: next.unwrap_or(0),
        });
        self.show_hit();
    }

    /// Goes to the next place that was found, or the one before, around the ends.
    pub fn next_hit(&mut self, forward: bool) {
        let Some(find) = &mut self.find else { return };
        let count = find.hits.len();
        if count == 0 {
            return;
        }
        let by = if forward { 1 } else { count - 1 };
        find.current = (find.current + by) % count;
        self.show_hit();
    }

    fn show_hit(&mut self) {
        let Some(find) = &self.find else { return };
        let Some(hit) = find.hits.get(find.current) else {
            return;
        };
        let row = self.layout.rows.iter().position(|r| match &r.kind {
            RowKind::Text { range, .. } => r.block == hit.block && range.end > hit.range.start,
            _ => false,
        });
        let Some(row) = row else { return };
        let (top, height) = (self.layout.top, self.layout.height);
        if !(top..top + height).contains(&row) {
            self.go(row.saturating_sub(height / 3));
        }
    }
}

/// How many rows an image of `size` pixels takes in a `width` columns wide text: its own size,
/// or smaller to fit the screen.
fn image_rows(size: (u32, u32), width: u16, height: u16, font: FontSize) -> u16 {
    let (w, h) = (f64::from(size.0.max(1)), f64::from(size.1.max(1)));
    let scale = (f64::from(width) * f64::from(font.width) / w).min(1.0);
    let rows = (h * scale / f64::from(font.height.max(1))).ceil();
    (rows as u16).clamp(1, height.max(1))
}

fn block_rows(block: &Block, width: u16, image_rows: impl Fn() -> u16) -> Vec<RowKind> {
    match block {
        Block::Rule => vec![RowKind::Rule],
        Block::Image { .. } => {
            let count = image_rows();
            (0..count).map(|i| RowKind::Image(i, count)).collect()
        }
        Block::Heading { spans, .. } => {
            let bold = Style::new().add_modifier(Modifier::BOLD);
            text_rows(spans, bold, width, Align::Start, false)
        }
        Block::Paragraph {
            spans,
            align,
            quote,
        } => text_rows(spans, Style::new(), width, *align, *quote),
    }
}

fn text_rows(spans: &[Span], base: Style, width: u16, align: Align, quote: bool) -> Vec<RowKind> {
    let indent = match quote && width > QUOTE_INDENT * 2 {
        true => QUOTE_INDENT,
        false => 0,
    };
    let room = width - indent;
    let text: String = spans.iter().map(|s| s.text.as_str()).collect();
    wrap(&text, room.into())
        .into_iter()
        .map(|range| {
            let used = u16::try_from(text[range.clone()].width()).unwrap_or(u16::MAX);
            let left = room.saturating_sub(used);
            let x = match align {
                Align::Start => 0,
                Align::Center => left / 2,
                Align::End => left,
            };
            RowKind::Text {
                x: indent + x,
                line: styled(spans, &range, base),
                range,
                quote,
            }
        })
        .collect()
}

/// The part `range` of the text `spans` make up, in their styles.
fn styled(spans: &[Span], range: &Range<usize>, base: Style) -> Line<'static> {
    let mut start = 0;
    let mut line = Vec::new();
    for span in spans {
        let end = start + span.text.len();
        let (from, to) = (range.start.max(start), range.end.min(end));
        if from < to {
            let mut style = base;
            if span.bold {
                style = style.add_modifier(Modifier::BOLD);
            }
            if span.italic {
                style = style.add_modifier(Modifier::ITALIC);
            }
            let text = span.text[from - start..to - start].to_string();
            line.push(Styled::styled(text, style));
        }
        start = end;
    }
    Line::from(line)
}

/// Breaks `text` into rows at most `width` columns wide: at spaces, after dashes and between
/// CJK characters, or inside a word that doesn't fit a row.
fn wrap(text: &str, width: usize) -> Vec<Range<usize>> {
    let mut rows = Vec::new();
    let mut line_start = 0;
    for line in text.split('\n') {
        wrap_line(text, line_start..line_start + line.len(), width, &mut rows);
        line_start += line.len() + 1;
    }
    rows
}

fn wrap_line(text: &str, line: Range<usize>, width: usize, rows: &mut Vec<Range<usize>>) {
    let mut start = line.start;
    let mut used = 0;
    // The last place the row can end, and where the next one then starts.
    let mut last_break: Option<(usize, usize)> = None;
    let mut before: Option<char> = None;
    let chars = text[line.clone()].char_indices();
    for (i, c) in chars {
        let at = line.start + i;
        let wide = c.width().unwrap_or(0);
        if c != ' ' && before.is_some_and(|b| breaks_after(b) || (is_cjk(b) && is_cjk(c))) {
            last_break = Some((at, at));
        }
        if c == ' ' {
            last_break = Some((at, at + 1));
        }
        before = Some(c);
        used += wide;
        // A space may stick out: it's cut off.
        if used <= width || c == ' ' || at == start {
            continue;
        }
        let (end, next) = last_break.take().unwrap_or((at, at));
        rows.push(start..end.max(start));
        start = next;
        used = text[start..at + c.len_utf8()].width();
    }
    let end = start + text[start..line.end].trim_end_matches(' ').len();
    rows.push(start..end);
}

fn breaks_after(c: char) -> bool {
    matches!(c, '-' | '–' | '—' | '…')
}

fn is_cjk(c: char) -> bool {
    c.width() == Some(2) && c.is_alphabetic()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT: FontSize = FontSize {
        width: 10,
        height: 20,
    };

    fn wrapped(text: &str, width: usize) -> Vec<&str> {
        wrap(text, width).into_iter().map(|r| &text[r]).collect()
    }

    #[test]
    fn wrapping_breaks_where_a_reader_expects() {
        assert_eq!(
            wrapped("one two three", 7),
            ["one two", "three"],
            "a word that just fits stays"
        );
        assert_eq!(wrapped("one two ", 7), ["one two"]);
        assert_eq!(wrapped("a well-known", 7), ["a well-", "known"]);
        assert_eq!(wrapped("least—at", 6), ["least—", "at"]);
        assert_eq!(wrapped("incomprehensible", 6), ["incomp", "rehens", "ible"]);
        assert_eq!(wrapped("日本語日本", 6), ["日本語", "日本"]);
        assert_eq!(wrapped("one\n\ntwo", 9), ["one", "", "two"]);
        assert_eq!(wrapped("", 9), [""]);
        assert_eq!(wrapped("日", 1), ["日"], "wider than the column");
        for width in 1..30 {
            let text = "“I didn’t know it was your table,” said Alice; “it’s laid for more.”";
            let rows = wrapped(text, width);
            assert_eq!(rows.join("").replace(' ', ""), text.replace(' ', ""));
            assert!(rows.iter().all(|r| r.width() <= width), "{width}: {rows:?}");
        }
    }

    fn view(html: &str, width: u16, height: u16) -> TextView {
        let mut view = TextView::default();
        view.show(Ok(ChapterText::from_html(html).unwrap()), 0);
        view.lay_out(width, height, FONT);
        view
    }

    fn paragraphs(count: usize) -> String {
        let text = |i| format!("<p>Paragraph {i} is about ten words long, give or take.</p>");
        (0..count).map(text).collect()
    }

    #[test]
    fn the_place_holds_when_the_column_changes() {
        let mut view = view(&paragraphs(40), 60, 10);
        view.page_down();
        view.page_down();
        assert_eq!(view.position(), (8, 40));
        assert_eq!(view.percent(), 20);
        view.lay_out(20, 10, FONT);
        assert_eq!(view.position(), (8, 40));
        let row = &view.layout.rows[view.layout.top];
        assert_eq!(row.block, 8);
        view.go_to_end();
        assert!(view.at_end());
        assert_eq!((view.percent(), view.minutes_left()), (100, None));
        view.go_to_start();
        assert_eq!((view.position().0, view.minutes_left()), (0, Some(2)));
    }

    #[test]
    fn paging_stops_at_an_image_and_shows_it_whole() {
        let html = format!(
            "{}<img src='https://x.test/a.png'>{}",
            paragraphs(3),
            paragraphs(20)
        );
        let mut view = view(&html, 60, 10);
        assert_eq!(view.images_ahead().next().unwrap().0, 3);
        view.image_size(3, (1200, 1800));
        view.lay_out(60, 10, FONT);
        assert_eq!(view.image_in_view(), None, "it starts below the third one");
        view.page_down();
        assert_eq!(view.image_in_view(), Some((3, 0..10)));
        view.page_down();
        assert_eq!(view.image_in_view(), None);
        view.page_up();
        assert_eq!(view.image_in_view(), Some((3, 0..10)));
        assert_eq!(image_rows((100, 40), 60, 10, FONT), 2, "never scaled up");
    }

    #[test]
    fn finding_goes_around() {
        let mut view = view(&paragraphs(40), 60, 10);
        view.search("paragraph 3".into());
        let find = view.find.as_ref().unwrap();
        assert_eq!(find.hits.len(), 11, "3 and 30 to 39");
        assert_eq!(view.position().0, 0, "3 is on screen already");
        view.next_hit(true);
        let rows = view.layout.top..view.layout.top + 10;
        assert!(view.layout.rows[rows].iter().any(|r| r.block == 30));
        view.next_hit(false);
        view.next_hit(false);
        assert_eq!(view.find.as_ref().unwrap().current, 10);
        view.search("nothing like it".into());
        assert!(view.find.as_ref().unwrap().hits.is_empty());
    }

    #[test]
    fn quotes_and_centred_text_are_set_in() {
        let html = "<blockquote>said</blockquote><p style='text-align:center'>mid</p><hr>";
        let view = view(html, 21, 10);
        let x: Vec<Option<(u16, bool)>> = view
            .layout
            .rows
            .iter()
            .map(|r| match &r.kind {
                RowKind::Text { x, quote, .. } => Some((*x, *quote)),
                _ => None,
            })
            .collect();
        assert_eq!(x, [Some((4, true)), None, Some((9, false)), None, None]);
    }
}
