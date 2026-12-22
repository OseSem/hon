//! What the novel reader draws: the bars, the text as a column or as pages, the contents
//! and bookmarks, how the text looks, the search, and the controls for reading aloud.

use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, DispatchPhase, Div, ElementId, InteractiveElement, IntoElement, MouseButton,
    ParentElement, RenderOnce, SharedString, Stateful, Styled, StyledText, Window, canvas, div,
    list, px, relative,
};
use hon_core::model::ChapterRef;
use hon_core::novels::{self, chapter_name};
use hon_core::text::{Align, Block};

use super::layout::{self, Part, Piece, QUOTE, Set, Type, fit, page_of, paginate};
use super::{Art, FIND_INPUT, Load, Msg, Section, Side, Text, TextReader};
use crate::Message;
use crate::books::volume_name;
use crate::fonts;
use crate::reader::view::{LIGHTS, Responsive, centered, column, round, row, seg, segments};
use crate::reader::{BAR_H, BOTTOM_H, LINE_H};
use crate::settings::{
    Gap, LINE_HEIGHTS, Margins, Mode, Paper, SPEECH_RATES, TEXT_SIZES, TextSettings,
};
use crate::theme::{self, Color, Palette, alpha, colors, icon, mix};
use crate::ui::{self, Handler, Look, Status, ValueHandler};

pub const SIDE_W: f32 = 320.0;
pub const PANEL_W: f32 = 340.0;
/// Room above and under the text on a page; the page's number is under it.
const PAGE_TOP: f32 = 44.0;
const PAGE_BOTTOM: f32 = 56.0;
const TITLE: f32 = 34.0;
const TITLE_LINE: f32 = 40.0;
const TITLE_OVER: f32 = 30.0;
const TITLE_UNDER: f32 = 30.0;
const CONTENTS_ROW: f32 = 40.0;
const CONTENTS: &str = "text-contents";
const RATES: [f32; 7] = [0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5];

/// What the text is printed on and with.
#[derive(Clone, Copy)]
struct Inks {
    paper: Color,
    text: Color,
    muted: Color,
    accent: Color,
}

impl Inks {
    fn of(paper: Paper, accent: Color) -> Inks {
        let c = colors();
        match paper {
            Paper::App => Inks {
                paper: c.bg,
                text: mix(c.text, c.muted, 0.18),
                muted: c.muted,
                accent,
            },
            Paper::Black => Inks {
                paper: Color::BLACK,
                text: Color::hex(0xc8c8ce),
                muted: Color::hex(0x7c7c86),
                accent: if c.light {
                    Palette::DARK.accent
                } else {
                    accent
                },
            },
            Paper::White => Inks {
                paper: Color::WHITE,
                text: Color::hex(0x1b1b1f),
                muted: Color::hex(0x74747d),
                accent: Palette::LIGHT.accent,
            },
            Paper::Sepia => Inks {
                paper: Color::hex(0xf3e7d0),
                text: Color::hex(0x43352a),
                muted: Color::hex(0x8a7559),
                accent: Color::hex(0xa0621a),
            },
        }
    }
}

/// A chapter's name over its text: "Chapter 7" small, and "A Mad Tea-Party" big under it.
pub struct Title {
    pub over: Option<String>,
    pub name: String,
}

pub fn title(c: &ChapterRef) -> Title {
    let number = format!("Chapter {}", c.number.value());
    let name = c.title.as_deref().map(str::trim).unwrap_or("");
    // "Chapter 7: A Mad Tea-Party" and "7. A Mad Tea-Party" both say the number first.
    let bare = |start: &str| {
        let head = name.get(..start.len())?;
        let rest = &name[start.len()..];
        let ends = rest.chars().next().is_none_or(|c| !c.is_alphanumeric());
        (head.eq_ignore_ascii_case(start) && ends).then(|| {
            rest.trim_start_matches(|c: char| c.is_whitespace() || ":.-–—".contains(c))
                .to_string()
        })
    };
    let rest = bare(&number).or_else(|| bare(&c.number.value().to_string()));
    let volume = c.number.volume().map(|v| format!("Volume {v}"));
    // A book's chapters are counted by hon: the book itself may number them differently.
    let counted = c.source.slug() == novels::SLUG;
    match rest {
        Some(rest) if !rest.is_empty() => Title {
            over: Some(match volume {
                Some(volume) => format!("{volume}, chapter {}", c.number.value()),
                None => number,
            }),
            name: rest,
        },
        None if !name.is_empty() => Title {
            over: volume.or((!counted).then_some(number)),
            name: name.to_string(),
        },
        _ => Title {
            over: volume,
            name: number,
        },
    }
}

/// How the pages were cut, kept until something that moves lines changes.
pub struct Laid {
    key: Key,
    pages: Vec<Vec<Piece>>,
    /// Where each line of each part starts, in bytes.
    starts: Vec<Vec<usize>>,
}

#[derive(Debug, Clone, PartialEq)]
struct Key {
    generation: u64,
    images: u32,
    text: Type,
    width: f32,
    height: f32,
    /// How many pages are side by side.
    per: usize,
}

impl Laid {
    pub fn generation(&self) -> u64 {
        self.key.generation
    }

    pub fn len(&self) -> usize {
        self.pages.len()
    }

    pub fn per(&self) -> usize {
        self.key.per
    }

    /// The pages side by side where `line` of `part` is.
    pub fn shown(&self, part: usize, line: usize) -> Range<usize> {
        let page = page_of(&self.pages, part, line);
        let first = page - page % self.key.per;
        first..(first + self.key.per).min(self.len())
    }

    /// The part and line a page starts with.
    pub fn first_on(&self, page: usize) -> (usize, usize) {
        self.pages
            .get(page)
            .and_then(|p| p.first())
            .map_or((0, 0), |p| (p.part, p.lines.start))
    }

    /// The last part that starts on the pages shown with `line` of `part`.
    pub fn last_on_screen(&self, part: usize, line: usize) -> Option<usize> {
        let shown = self.shown(part, line);
        let pieces = self.pages.get(shown)?.iter().flatten();
        pieces
            .filter(|p| p.lines.start == 0)
            .map(|p| p.part)
            .next_back()
    }

    /// Whether any of `which` is on the pages shown with `line` of `part`.
    pub fn shows(&self, part: usize, line: usize, which: usize) -> bool {
        let shown = self.shown(part, line);
        self.pages
            .get(shown)
            .is_some_and(|pages| pages.iter().flatten().any(|p| p.part == which))
    }

    /// The line of `part` with byte `at` of its block's text in it.
    pub fn line_of(&self, part: usize, at: usize) -> usize {
        self.starts.get(part).map_or(0, |starts| {
            starts.partition_point(|&s| s <= at).saturating_sub(1)
        })
    }

    /// How far into `part` a line is, 0 to 1.
    pub fn into(&self, part: usize, line: usize) -> f32 {
        let lines = self.starts.get(part).map_or(1, |s| s.len().max(1));
        line as f32 / lines as f32
    }
}

/// How wide the column of text is, in ems of its size.
fn ems(margins: Margins) -> f32 {
    match margins {
        Margins::Narrow => 46.0,
        Margins::Medium => 37.0,
        Margins::Wide => 29.0,
    }
}

/// The space between a block and the one before it.
fn before(text: &Text, block: usize, t: &Type) -> f32 {
    let Some(previous) = block.checked_sub(1).filter(|&p| p >= text.repeated) else {
        return 0.0;
    };
    let space = |lines: f32| (t.line * lines).round();
    match (&text.blocks()[previous], &text.blocks()[block]) {
        (Block::Rule, _) | (_, Block::Rule) => 0.0,
        (_, Block::Heading { .. }) => space(1.4),
        (Block::Heading { .. }, _) => space(0.5),
        (Block::Image { .. }, _) | (_, Block::Image { .. }) => space(0.7),
        // Told apart by the space when nothing else does it.
        _ if !t.indent && t.gap == 0.0 => space(0.25),
        _ => t.gap,
    }
}

/// Whether a paragraph follows something other than a paragraph.
fn first(text: &Text, block: usize) -> bool {
    block <= text.repeated || !matches!(text.blocks()[block - 1], Block::Paragraph { .. })
}

fn title_lines(title: &Title, width: f32, window: &Window) -> usize {
    let mut font = gpui::font(theme::BLACK.family);
    font.weight = theme::BLACK.weight;
    let run = gpui::TextRun {
        len: title.name.len(),
        font,
        color: Color::WHITE.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let lines = window.text_system().shape_text(
        title.name.clone().into(),
        px(TITLE),
        &[run],
        Some(px(width)),
        None,
    );
    lines.map_or(1, |l| l.iter().map(|l| l.wrap_boundaries().len() + 1).sum())
}

fn title_words(title: &Title, inks: Inks) -> Div {
    column(0.)
        .w_full()
        .when_some(title.over.clone(), |d, over| {
            d.child(
                ui::text(over, 14., theme::BOLD)
                    .h(px(TITLE_OVER))
                    .text_color(inks.accent),
            )
        })
        .child(
            ui::text(title.name.clone(), TITLE, theme::BLACK)
                .line_height(px(TITLE_LINE))
                .text_color(inks.text),
        )
}

/// A block's text, `width` wide.
fn words(set: Set, width: f32) -> Div {
    div()
        .w(px(width))
        .when(set.quote, |d| d.px(px(QUOTE)))
        .text_size(px(set.size))
        .line_height(px(set.line))
        .map(|d| match set.align {
            Align::Start => d,
            Align::Center => d.text_center(),
            Align::End => d.text_right(),
        })
        .child(StyledText::new(set.text).with_runs(set.runs))
}

fn stars(inks: Inks) -> Div {
    let dot = || div().size(px(4.)).rounded(px(2.)).bg(inks.muted);
    row(14.)
        .w_full()
        .h_full()
        .justify_center()
        .child(dot())
        .child(dot())
        .child(dot())
}

impl TextReader {
    fn inks(&self) -> Inks {
        Inks::of(self.settings.paper, self.accent)
    }

    pub fn view(&self) -> AnyElement {
        let mut middle = div().flex().flex_row().flex_1().min_h_0().w_full();
        if let Some(side) = self.side {
            middle = middle.child(self.side_panel(side));
        }
        middle = middle.child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .when_some(self.search.as_ref(), |d, s| d.child(self.find_bar(s)))
                .child(self.stage()),
        );
        if self.panel {
            middle = middle.child(self.settings_panel());
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .when(self.bars, |d| d.child(self.bar()))
            .child(self.progress_line())
            .child(middle)
            .when(self.bars, |d| d.child(self.bottom()))
            .into_any_element()
    }

    fn send(&self, msg: Msg) -> Handler {
        crate::send(Message::Text(self.tab, msg))
    }

    fn send_with<T: 'static>(&self, f: impl Fn(T) -> Msg + 'static) -> ValueHandler<T> {
        let tab = self.tab;
        crate::send_with(move |v| Message::Text(tab, f(v)))
    }

    /// Sends the settings with `change` made to them.
    fn change(&self, change: impl FnOnce(&mut TextSettings)) -> Handler {
        let mut new = self.settings.clone();
        change(&mut new);
        self.send(Msg::Set(Box::new(new)))
    }

    fn change_with<T: 'static>(
        &self,
        change: impl Fn(&mut TextSettings, T) + 'static,
    ) -> ValueHandler<T> {
        let settings = self.settings.clone();
        self.send_with(move |v| {
            let mut new = settings.clone();
            change(&mut new, v);
            Msg::Set(Box::new(new))
        })
    }

    // The text.

    fn stage(&self) -> Stateful<Div> {
        let inks = self.inks();
        let tab = self.tab;
        let content = match (&self.sec().load, self.mode()) {
            (Load::Loading, _) if self.sections.len() == 1 => centered(
                ui::text(
                    format!("Loading {}", self.labels[self.sec().index]),
                    14.,
                    theme::BODY,
                )
                .text_color(inks.muted),
            ),
            (Load::Failed(e), _) if self.sections.len() == 1 => self.failed(e),
            (_, Mode::Strip) => self.strip(),
            (_, Mode::Pages) => Responsive::new(move |space, window, cx| {
                let (w, h) = (f32::from(space.width), f32::from(space.height));
                with_reader(tab, cx, |r, cx| r.spread(w, h, window, cx))
                    .unwrap_or_else(|| div().into_any_element())
            })
            .into_any_element(),
        };
        let bounds = Rc::new(std::cell::Cell::new(gpui::Bounds::default()));
        let measured = bounds.clone();
        div()
            .id("text-stage")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .bg(inks.paper)
            .on_mouse_down(MouseButton::Left, move |e, window, cx| {
                if window.default_prevented() {
                    return;
                }
                let b = bounds.get();
                let x = f32::from(e.position.x - b.left()) / f32::from(b.size.width).max(1.0);
                crate::send(Message::Text(tab, Msg::Click(x)))(window, cx);
            })
            .child(
                canvas(move |b, _, _| measured.set(b), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(content)
            .children(self.speech_bar())
            .when(self.speaking.is_none(), |d| {
                d.child(AskFont {
                    font: self.settings.font.clone(),
                    bottom: self.above_bottom(),
                })
            })
    }

    fn failed(&self, error: &str) -> AnyElement {
        let inks = self.inks();
        centered(
            column(12.)
                .max_w(px(560.))
                .items_center()
                .child(
                    ui::text("This chapter's text didn't load", 22., theme::HEAVY)
                        .text_color(inks.text),
                )
                .child(ui::text(error.to_string(), 13., theme::BODY).text_color(inks.muted))
                .child(
                    ui::button("text-retry", theme::primary, Some(self.send(Msg::Retry)))
                        .px(px(22.))
                        .py(px(10.))
                        .child(ui::text("Try again", 14., theme::BOLD)),
                ),
        )
    }

    /// The column, scrolled.
    fn strip(&self) -> AnyElement {
        let tab = self.tab;
        let state = self.list.clone();
        let watch = {
            let (list, seen, measured) =
                (self.list.clone(), self.seen.clone(), self.measured.clone());
            let above = self.list.clone();
            canvas(
                move |_, window, cx| {
                    measured.set(true);
                    let top = list.logical_scroll_top();
                    let now = (
                        top.item_ix,
                        f32::from(top.offset_in_item),
                        list.item_count(),
                        f32::from(list.viewport_bounds().size.height),
                    );
                    if seen.replace(now) != now {
                        window.defer(cx, move |window, cx| {
                            crate::send(Message::Text(tab, Msg::Moved))(window, cx);
                        });
                    }
                },
                move |bounds, _, window, _| {
                    window.on_mouse_event(move |e: &gpui::ScrollEvent, phase, window, cx| {
                        let up = f32::from(e.delta.pixel_delta(px(20.)).y) > 0.0;
                        if phase == DispatchPhase::Capture
                            && up
                            && above.logical_scroll_top().item_ix == 0
                            && bounds.contains(&e.position)
                        {
                            window.defer(cx, move |window, cx| {
                                crate::send(Message::Text(tab, Msg::Above))(window, cx);
                            });
                        }
                    });
                },
            )
            .absolute()
            .size_full()
        };
        div()
            .size_full()
            .relative()
            .child(
                list(state, move |i, _, cx| {
                    with_reader(tab, cx, |r, cx| r.strip_item(i, cx))
                        .unwrap_or_else(|| div().into_any_element())
                })
                .size_full(),
            )
            .child(watch)
            .into_any_element()
    }

    /// How wide the column's text is now.
    fn column_width(&self) -> f32 {
        let wide = ems(self.settings.margins) * self.settings.size;
        wide.min(self.body().0 - 56.0).max(200.0).floor()
    }

    fn strip_item(&self, i: usize, cx: &gpui::App) -> AnyElement {
        let inks = self.inks();
        let width = self.column_width();
        let across = |content: AnyElement| {
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(div().relative().w(px(width)).flex_none().child(content))
                .into_any_element()
        };
        let Some((s, part)) = self.locate(i) else {
            return across(self.foot());
        };
        let section = &self.sections[s];
        if part == 0 {
            return across(self.strip_title(s));
        }
        let text = match &section.load {
            Load::Ready(text) => text,
            Load::Loading => {
                return across(
                    ui::text("Loading the text", 14., theme::BODY)
                        .h(px(240.))
                        .text_color(inks.muted)
                        .into_any_element(),
                );
            }
            Load::Failed(e) => {
                let retry = ui::button(
                    ("text-open", section.index),
                    theme::primary,
                    Some(self.send(Msg::Chapter(section.index))),
                )
                .px(px(22.))
                .py(px(10.))
                .child(ui::text("Try again", 14., theme::BOLD));
                return across(
                    column(14.)
                        .pb(px(120.))
                        .child(
                            ui::text(format!("Its text didn't load: {e}"), 14., theme::BODY)
                                .text_color(inks.muted),
                        )
                        .child(div().flex().child(retry))
                        .into_any_element(),
                );
            }
        };
        let block = part - 1;
        if block < text.repeated {
            return div().into_any_element();
        }
        let t = Type::of(&self.settings, cx);
        let above = before(text, block, &t);
        let content = match &text.blocks()[block] {
            Block::Image { alt, .. } => {
                let (w, h) = self.image_size(section, block, &t, width, self.body().1 * 0.92);
                row(0.)
                    .w_full()
                    .justify_center()
                    .child(self.picture(section, block, alt, w, h))
                    .into_any_element()
            }
            Block::Rule => div()
                .h(px((t.line * 2.4).round()))
                .child(stars(inks))
                .into_any_element(),
            _ => match self.block_text(section, text, block, &t) {
                Some(set) => words(set, width).into_any_element(),
                None => div().into_any_element(),
            },
        };
        let spoken = self.spoken(section.generation, part);
        across(
            div()
                .pt(px(above))
                .child(
                    div()
                        .relative()
                        .when(spoken, |d| d.child(spoken_mark(inks)))
                        .child(content),
                )
                .into_any_element(),
        )
    }

    fn strip_title(&self, s: usize) -> AnyElement {
        let inks = self.inks();
        let section = &self.sections[s];
        let title = title(&self.chapters[section.index]);
        let mut col = column(0.).w_full();
        if s > 0 {
            // The break between a chapter's end and the next one.
            col = col.pt(px(72.)).child(
                div()
                    .w_full()
                    .h(px(1.))
                    .mb(px(64.))
                    .bg(alpha(inks.text, 0.14)),
            );
        } else {
            let way = match (&self.above, section.index.checked_sub(1)) {
                (Some(above), _) => Some(
                    ui::text(
                        format!("Loading {}", self.labels[above.index]),
                        13.,
                        theme::BODY,
                    )
                    .text_color(inks.muted)
                    .into_any_element(),
                ),
                (None, Some(previous)) if section.text().is_some() => Some(
                    ui::button(
                        "text-previous",
                        move |_| Look::default().text(inks.muted),
                        Some(self.send(Msg::ChapterFromEnd(previous))),
                    )
                    .gap(px(6.))
                    .child(ui::icon(icon::LEFT, 13.))
                    .child(ui::text(self.labels[previous].clone(), 13., theme::SEMI))
                    .into_any_element(),
                ),
                _ => None,
            };
            col = col
                .pt(px(28.))
                .child(div().h(px(60.)).flex().items_start().children(way));
        }
        col.child(title_words(&title, inks))
            .pb(px(TITLE_UNDER))
            .into_any_element()
    }

    /// Under the last chapter there is, or empty room so the end can be scrolled up.
    fn foot(&self) -> AnyElement {
        let inks = self.inks();
        let last = self.sections.last().map_or(0, |s| s.index) + 1 == self.chapters.len();
        if !last {
            return div().h(px(200.)).into_any_element();
        }
        column(16.)
            .items_center()
            .pt(px(72.))
            .pb(px(140.))
            .child(stars(inks).h(px(20.)))
            .child(
                ui::text("That's the last chapter there is.", 15., theme::SEMI)
                    .text_color(inks.muted),
            )
            .child(
                ui::button("text-done", theme::secondary, Some(self.send(Msg::Close)))
                    .px(px(20.))
                    .py(px(10.))
                    .child(ui::text("Back to chapters", 14., theme::BOLD).text_color(inks.text)),
            )
            .into_any_element()
    }

    /// A block's text, with what the search found marked.
    fn block_text(&self, section: &Section, text: &Text, block: usize, t: &Type) -> Option<Set> {
        let inks = self.inks();
        let mut set = layout::set(&text.blocks()[block], t, first(text, block), inks.text)?;
        if let Some(search) = self
            .search
            .as_ref()
            .filter(|s| s.generation == section.generation)
        {
            let hits = search.hits.iter().enumerate();
            for (i, hit) in hits.filter(|(_, h)| h.block == block) {
                let strength = if i == search.at { 0.55 } else { 0.22 };
                set.mark(hit.range.clone(), alpha(inks.accent, strength));
            }
        }
        Some(set)
    }

    fn spoken(&self, generation: u64, part: usize) -> bool {
        self.speaking
            .as_ref()
            .is_some_and(|s| s.generation == generation && s.part == part && part > 0)
    }

    fn image_size(
        &self,
        section: &Section,
        block: usize,
        t: &Type,
        width: f32,
        height: f32,
    ) -> (f32, f32) {
        match section.images.get(&block) {
            Some(Art::Here(_, size)) => fit(Some(*size), width, height),
            Some(Art::Failed(_)) => (width, (t.line * 3.0).round()),
            None => fit(None, width, height),
        }
    }

    fn picture(&self, section: &Section, block: usize, alt: &str, w: f32, h: f32) -> AnyElement {
        let inks = self.inks();
        let frame = div().flex_none().w(px(w)).h(px(h));
        match section.images.get(&block) {
            Some(Art::Here(picture, _)) => frame
                .child(ui::picture(picture).size_full())
                .into_any_element(),
            other => {
                let said = match other {
                    Some(Art::Failed(e)) => format!("This picture didn't load: {e}"),
                    _ if alt.trim().is_empty() => "Loading the picture".into(),
                    _ => alt.trim().to_string(),
                };
                frame
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .overflow_hidden()
                    .p(px(12.))
                    .bg(alpha(inks.text, 0.05))
                    .child(
                        ui::text(said, 13., theme::BODY)
                            .text_center()
                            .text_color(inks.muted),
                    )
                    .into_any_element()
            }
        }
    }

    // Pages.

    /// The pages side by side in a space `w` by `h`, cut anew when that's needed.
    fn spread(&self, w: f32, h: f32, window: &mut Window, cx: &mut gpui::App) -> AnyElement {
        let inks = self.inks();
        let section = self.sec();
        let text = match &section.load {
            Load::Ready(text) => text,
            Load::Failed(e) => return self.failed(e),
            Load::Loading => {
                return centered(
                    ui::text("Loading the text", 14., theme::BODY).text_color(inks.muted),
                );
            }
        };
        let margin = match self.settings.margins {
            Margins::Narrow => 36.0f32,
            Margins::Medium => 76.0,
            Margins::Wide => 128.0,
        }
        .min(w * 0.12);
        let per = if self.settings.two_pages && w - 2.0 * margin >= 720.0 {
            2
        } else {
            1
        };
        let spine = margin.max(56.0);
        let room = (w - 2.0 * margin - spine * (per - 1) as f32) / per as f32;
        let t = Type::of(&self.settings, cx);
        let width = room.min(t.size * 44.0).max(120.0).floor();
        let height = (h - PAGE_TOP - PAGE_BOTTOM).max(t.line).floor();
        let key = Key {
            generation: section.generation,
            images: self.images,
            text: t.clone(),
            width,
            height,
            per,
        };
        let current = self.pages.borrow().as_ref().is_some_and(|l| l.key == key);
        if !current {
            let laid = self.cut(key, section, text, &t, window);
            self.pages.replace(Some(laid));
            let tab = self.tab;
            window.defer(cx, move |window, cx| {
                crate::send(Message::Text(tab, Msg::Laid))(window, cx);
            });
        }
        let laid = self.pages.borrow();
        let laid = laid.as_ref().expect("the pages were just cut");
        let shown = laid.shown(self.spot.part, self.spot.line);
        let count = laid.len();
        let label = match shown.len() {
            0 | 1 => format!("{} of {count}", shown.start + 1),
            _ => format!("{}–{} of {count}", shown.start + 1, shown.end),
        };
        let sheets = (shown.start..shown.start + per).map(|page| {
            let pieces = laid.pages.get(page).map(Vec::as_slice).unwrap_or(&[]);
            div()
                .relative()
                .flex_none()
                .w(px(width))
                .h(px(height))
                .children(
                    pieces
                        .iter()
                        .map(|p| self.piece(section, text, p, &t, width, height)),
                )
        });
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .w_full()
                    .pt(px(PAGE_TOP))
                    .flex()
                    .justify_center()
                    .gap(px(spine))
                    .children(sheets),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(18.))
                    .left_0()
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(ui::text(label, 12., theme::SEMI).text_color(inks.muted)),
            )
            .into_any_element()
    }

    fn cut(&self, key: Key, section: &Section, text: &Text, t: &Type, window: &Window) -> Laid {
        let (width, height) = (key.width, key.height);
        let title = title(&self.chapters[section.index]);
        let over = if title.over.is_some() {
            TITLE_OVER
        } else {
            0.0
        };
        let lines = title_lines(&title, width, window);
        let mut parts = vec![Part::Solid {
            height: over + lines as f32 * TITLE_LINE + TITLE_UNDER,
            before: 0.0,
        }];
        let mut starts = vec![vec![0]];
        for (i, block) in text.blocks().iter().enumerate() {
            if i < text.repeated {
                parts.push(Part::Solid {
                    height: 0.0,
                    before: 0.0,
                });
                starts.push(vec![0]);
                continue;
            }
            let space = before(text, i, t);
            let set = layout::set(block, t, first(text, i), Color::WHITE);
            let Some(set) = set else {
                let height = match block {
                    Block::Image { .. } => self.image_size(section, i, t, width, height).1,
                    _ => (t.line * 2.4).round(),
                };
                parts.push(Part::Solid {
                    height,
                    before: space,
                });
                starts.push(vec![0]);
                continue;
            };
            let lines = set.lines(width, window);
            parts.push(Part::Lines {
                lines: lines.len(),
                line: set.line,
                before: space,
                keep: set.heading,
            });
            let own = |s: usize| s.saturating_sub(set.shift);
            starts.push(lines.into_iter().map(own).collect());
        }
        Laid {
            key,
            pages: paginate(&parts, height),
            starts,
        }
    }

    /// The lines of a part that are on a page: all of its text, moved up to show only those.
    fn piece(
        &self,
        section: &Section,
        text: &Text,
        p: &Piece,
        t: &Type,
        width: f32,
        height: f32,
    ) -> AnyElement {
        /// Room beside the lines for what hangs over, as an italic f does.
        const HANG: f32 = 8.0;
        let inks = self.inks();
        let at = |d: Div| d.absolute().top(px(p.y)).left_0().w(px(width));
        let Some(block) = p.part.checked_sub(1) else {
            return at(div())
                .child(title_words(&title(&self.chapters[section.index]), inks))
                .into_any_element();
        };
        match &text.blocks()[block] {
            Block::Image { alt, .. } => {
                let (w, h) = self.image_size(section, block, t, width, height);
                at(div())
                    .flex()
                    .justify_center()
                    .child(self.picture(section, block, alt, w, h))
                    .into_any_element()
            }
            Block::Rule => at(div())
                .h(px((t.line * 2.4).round()))
                .child(stars(inks))
                .into_any_element(),
            _ => {
                let Some(set) = self.block_text(section, text, block, t) else {
                    return div().into_any_element();
                };
                let line = set.line;
                let spoken = self.spoken(section.generation, p.part);
                div()
                    .absolute()
                    .top(px(p.y))
                    .left(px(-HANG))
                    .w(px(width + 2.0 * HANG))
                    .h(px(p.lines.len() as f32 * line))
                    .overflow_hidden()
                    .when(spoken, |d| d.rounded(px(6.)).bg(alpha(inks.accent, SPOKEN)))
                    .child(
                        div()
                            .absolute()
                            .left(px(HANG))
                            .top(px(-(p.lines.start as f32) * line))
                            .child(words(set, width)),
                    )
                    .into_any_element()
            }
        }
    }

    // The bars.

    fn bar(&self) -> Div {
        let longest = self.labels.iter().map(|l| l.chars().count()).max();
        let picker = ui::dropdown(
            "text-chapter",
            self.labels.clone(),
            Some(self.sec().index),
            "Chapter",
            self.send_with(Msg::Chapter),
        )
        .text_size(13.)
        .width((longest.unwrap_or(0) as f32 * 7.0 + 60.0).clamp(120.0, 300.0));
        let mode = self.mode();
        let modes = segments(vec![
            seg(
                "text-strip",
                icon::SCROLL,
                "Scroll (M)",
                mode == Mode::Strip,
                self.change(|s| s.mode = Mode::Strip),
            ),
            seg(
                "text-pages",
                icon::PAGE,
                "Pages (M)",
                mode == Mode::Pages,
                self.change(|s| s.mode = Mode::Pages),
            ),
        ]);
        let marked = self.marked().is_some();
        let side = |s: Side| Some(self.send(Msg::Side(Some(s))));
        let tools = row(4.)
            .flex_none()
            .child(modes)
            .child(div().w(px(6.)))
            .child(round(
                "text-bookmark",
                if marked {
                    icon::BOOKMARKED
                } else {
                    icon::BOOKMARK
                },
                if marked {
                    "Remove the bookmark (B)"
                } else {
                    "Bookmark this place (B)"
                },
                marked,
                Some(self.send(Msg::ToggleBookmark)),
            ))
            .child(round(
                "text-find-open",
                icon::SEARCH,
                "Find in the chapter (/)",
                self.search.is_some(),
                Some(self.send(if self.search.is_some() {
                    Msg::CloseFind
                } else {
                    Msg::OpenFind
                })),
            ))
            .child(round(
                "text-speech",
                icon::HEADPHONES,
                "Read aloud (R)",
                self.speaking.is_some(),
                Some(self.send(if self.speaking.is_some() {
                    Msg::StopSpeech
                } else {
                    Msg::ToggleSpeech
                })),
            ))
            .child(div().w(px(6.)))
            .child(round(
                "text-contents-open",
                icon::CONTENTS,
                "Contents and bookmarks (T)",
                self.side.is_some(),
                match self.side {
                    Some(shown) => side(shown),
                    None => side(Side::Contents),
                },
            ))
            .child(round(
                "text-settings",
                icon::TEXT_SIZE,
                "How the text looks (O)",
                self.panel,
                Some(self.send(Msg::TogglePanel)),
            ))
            .child(round(
                "text-fullscreen",
                if self.fullscreen {
                    icon::WINDOWED
                } else {
                    icon::FULLSCREEN
                },
                "Full screen (F)",
                self.fullscreen,
                Some(self.send(Msg::ToggleFullscreen)),
            ));
        let drag = self.send(Msg::Drag);
        row(10.)
            .flex_none()
            .w_full()
            .h(px(BAR_H))
            .pl(px(LIGHTS))
            .pr(px(12.))
            .overflow_hidden()
            .bg(colors().deep)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if !window.default_prevented() {
                    drag(window, cx);
                }
            })
            .child(ui::tip(
                ui::button(
                    "text-back",
                    theme::round_icon(false),
                    Some(self.send(Msg::Close)),
                )
                .p(px(8.))
                .child(ui::icon(icon::LEFT, 20.)),
                "Back to chapters (Esc)",
            ))
            .child(
                ui::text(self.series.title.clone(), 15., theme::BOLD)
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis(),
            )
            .child(picker)
            .child(div().flex_1())
            .child(tools)
    }

    fn progress_line(&self) -> Div {
        div()
            .flex_none()
            .w_full()
            .h(px(LINE_H))
            .bg(alpha(colors().text, 0.08))
            .child(div().h_full().w(relative(self.fraction())).bg(self.accent))
    }

    fn bottom(&self) -> Div {
        let c = colors();
        let ready = self.sec().text().is_some();
        let fraction = self.fraction();
        let seek: AnyElement = if ready {
            ui::slider(
                "text-seek",
                0.0..=1.0,
                fraction,
                self.accent,
                self.send_with(Msg::Seek),
            )
            .into_any_element()
        } else {
            div().into_any_element()
        };
        let small = |s: String, w: f32| {
            ui::text(s, 12., theme::SEMI)
                .text_color(c.muted)
                .w(px(w))
                .flex_none()
                .text_center()
                .whitespace_nowrap()
        };
        let scrolling = self.autoscrolling();
        row(12.)
            .flex_none()
            .w_full()
            .h(px(BOTTOM_H))
            .px(px(14.))
            .bg(c.deep)
            .child(round(
                "text-previous-chapter",
                icon::SKIP_BACK,
                "Previous chapter (P)",
                false,
                self.previous().map(|i| self.send(Msg::Chapter(i))),
            ))
            .child(small(
                if ready {
                    format!("{:.0}%", (fraction * 100.0).floor())
                } else {
                    String::new()
                },
                44.,
            ))
            .child(div().flex_1().min_w_0().child(seek))
            .child(small(self.time_left().unwrap_or_default(), 150.))
            .when(self.mode() == Mode::Strip, |r| {
                r.child(round(
                    "text-autoscroll",
                    if scrolling { icon::PAUSE } else { icon::PLAY },
                    if scrolling {
                        "Stop scrolling (A)"
                    } else {
                        "Scroll by itself (A)"
                    },
                    scrolling,
                    Some(self.send(Msg::ToggleAutoScroll)),
                ))
            })
            .child(round(
                "text-next-chapter",
                icon::SKIP_FORWARD,
                "Next chapter (N)",
                false,
                self.next().map(|i| self.send(Msg::Chapter(i))),
            ))
    }

    fn find_bar(&self, search: &super::Search) -> Div {
        let c = colors();
        let found = match (search.query.trim().is_empty(), search.hits.len()) {
            (true, _) => String::new(),
            (false, 0) => "Not in this chapter".into(),
            (false, n) => format!("{} of {n}", search.at + 1),
        };
        let some = !search.hits.is_empty();
        row(10.)
            .flex_none()
            .w_full()
            .h(px(50.))
            .px(px(14.))
            .bg(c.surface)
            .child(ui::icon(icon::SEARCH, 15.).text_color(c.muted))
            .child(
                ui::text_input(FIND_INPUT, &search.query, "Find in the chapter")
                    .on_input(self.send_with(Msg::Find))
                    .on_submit(self.send(Msg::StepFind(1)))
                    .font(theme::BODY, 14.)
                    .w(px(280.))
                    .h(px(34.))
                    .px(px(12.)),
            )
            .child(
                ui::text(found, 13., theme::BODY)
                    .text_color(c.muted)
                    .flex_1()
                    .whitespace_nowrap(),
            )
            .child(round(
                "find-previous",
                icon::ARROW_LEFT,
                "The one before",
                false,
                some.then(|| self.send(Msg::StepFind(-1))),
            ))
            .child(round(
                "find-next",
                icon::ARROW_RIGHT,
                "The next one (Enter)",
                false,
                some.then(|| self.send(Msg::StepFind(1))),
            ))
            .child(round(
                "find-close",
                icon::CLOSE,
                "Close (Esc)",
                false,
                Some(self.send(Msg::CloseFind)),
            ))
    }

    /// The controls for reading aloud, over the bottom of the text while it does.
    /// Where what floats over the text sits: in pages, clear of their numbers.
    fn above_bottom(&self) -> f32 {
        match self.mode() {
            Mode::Pages => 44.,
            Mode::Strip => 22.,
        }
    }

    fn speech_bar(&self) -> Option<Div> {
        let speaking = self.speaking.as_ref()?;
        let c = colors();
        let rate = self.settings.speech_rate;
        let faster = RATES.iter().map(|r| format!("{r}×").into()).collect();
        let at = RATES.iter().position(|r| (r - rate).abs() < 0.01);
        let rates = ui::dropdown(
            "speech-rate",
            faster,
            at,
            format!("{rate:.2}×"),
            self.change_with(|s, i: usize| s.speech_rate = RATES[i]),
        )
        .text_size(13.);
        let bar = theme::floating()
            .on(row(6.))
            .occlude()
            .text_color(c.text)
            .px(px(12.))
            .py(px(8.))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .child(round(
                "speech-back",
                icon::SKIP_BACK,
                "Paragraph before",
                false,
                Some(self.send(Msg::SkipSpeech(-1))),
            ))
            .child(round(
                "speech-pause",
                if speaking.paused {
                    icon::PLAY
                } else {
                    icon::PAUSE
                },
                if speaking.paused {
                    "Go on (R)"
                } else {
                    "Pause (R)"
                },
                true,
                Some(self.send(Msg::ToggleSpeech)),
            ))
            .child(round(
                "speech-on",
                icon::SKIP_FORWARD,
                "Next paragraph",
                false,
                Some(self.send(Msg::SkipSpeech(1))),
            ))
            .child(rates)
            .child(round(
                "speech-stop",
                icon::CLOSE,
                "Stop reading aloud",
                false,
                Some(self.send(Msg::StopSpeech)),
            ));
        Some(
            div()
                .absolute()
                .bottom(px(self.above_bottom()))
                .left_0()
                .w_full()
                .flex()
                .justify_center()
                .child(bar),
        )
    }

    // The panels.

    fn side_panel(&self, side: Side) -> Div {
        let c = colors();
        let tab = |id: &'static str, label: String, to: Side| {
            ui::button(
                id,
                theme::segment(side == to),
                (side != to).then(|| self.send(Msg::Side(Some(to)))),
            )
            .px(px(12.))
            .py(px(6.))
            .child(ui::text(label, 12., theme::SEMI).whitespace_nowrap())
            .into_any_element()
        };
        let tabs = segments(vec![
            tab("side-contents", "Contents".into(), Side::Contents),
            tab(
                "side-marks",
                match self.bookmarks.len() {
                    0 => "Bookmarks".into(),
                    n => format!("Bookmarks  {n}"),
                },
                Side::Bookmarks,
            ),
        ]);
        let list = match side {
            Side::Contents => self.contents(),
            Side::Bookmarks => self.bookmark_list(),
        };
        div()
            .flex_none()
            .w(px(SIDE_W))
            .h_full()
            .flex()
            .flex_col()
            .bg(c.deep)
            .child(
                row(8.)
                    .flex_none()
                    .px(px(14.))
                    .py(px(12.))
                    .child(tabs)
                    .child(div().flex_1())
                    .child(round(
                        "side-close",
                        icon::CLOSE,
                        "Close (T)",
                        false,
                        Some(self.send(Msg::Side(Some(side)))),
                    )),
            )
            .child(div().flex_1().min_h_0().w_full().child(list))
    }

    /// The contents' rows: a volume's name before its chapters.
    fn contents_rows(&self) -> Vec<Contents> {
        let mut rows = Vec::with_capacity(self.chapters.len() + 8);
        let mut volume = None;
        for (i, c) in self.chapters.iter().enumerate() {
            let this = c.number.volume();
            if this != volume {
                rows.push(Contents::Volume(volume_name(c.number).into()));
                volume = this;
            }
            rows.push(Contents::Chapter(i));
        }
        rows
    }

    /// How far down the contents the chapter being read is, with a few rows above it.
    pub fn contents_offset(&self) -> f32 {
        let here = self.sec().index;
        let at = self
            .contents_rows()
            .iter()
            .position(|r| matches!(r, Contents::Chapter(i) if *i == here));
        at.unwrap_or(0).saturating_sub(4) as f32 * CONTENTS_ROW
    }

    fn contents(&self) -> AnyElement {
        let c = colors();
        let here = self.sec().index;
        let rows: Rc<[(Option<usize>, SharedString, bool)]> = self
            .contents_rows()
            .into_iter()
            .map(|r| match r {
                Contents::Volume(name) => (None, name, false),
                Contents::Chapter(i) => {
                    let ch = &self.chapters[i];
                    let name = chapter_name(ch.number, ch.title.as_deref(), ch.source.slug());
                    (Some(i), name.into(), self.read.contains(&ch.number))
                }
            })
            .collect();
        let tab = self.tab;
        let accent = self.accent;
        ui::rows(CONTENTS, rows.len(), move |n, _, _| {
            let (index, name, read) = &rows[n];
            let line = |ink: Color, font| {
                ui::text(name.clone(), 13., font)
                    .text_color(ink)
                    .flex_1()
                    .min_w_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
            };
            let Some(i) = *index else {
                return row(0.)
                    .h(px(CONTENTS_ROW))
                    .px(px(22.))
                    .child(line(c.muted, theme::HEAVY))
                    .into_any_element();
            };
            let on = i == here;
            div()
                .h(px(CONTENTS_ROW))
                .w_full()
                .px(px(10.))
                .child(
                    ui::button(
                        ("contents", i),
                        theme::nav(on),
                        Some(crate::send(Message::Text(tab, Msg::Chapter(i)))),
                    )
                    .w_full()
                    .h(px(CONTENTS_ROW - 2.0))
                    .px(px(12.))
                    .gap(px(10.))
                    .child(line(
                        if *read && !on { c.faint } else { c.text },
                        if on { theme::BOLD } else { theme::BODY },
                    ))
                    .when(*read, |r| {
                        r.child(ui::icon(icon::CHECK, 14.).text_color(accent))
                    }),
                )
                .into_any_element()
        })
        .size_full()
        .into_any_element()
    }

    fn bookmark_list(&self) -> AnyElement {
        let c = colors();
        if self.bookmarks.is_empty() {
            return div()
                .px(px(22.))
                .py(px(8.))
                .child(
                    ui::text(
                        "Press B or the bookmark button to mark the paragraph at the top.",
                        13.,
                        theme::BODY,
                    )
                    .text_color(c.faint),
                )
                .into_any_element();
        }
        let mut list = column(2.).px(px(10.)).pb(px(12.));
        for (n, mark) in self.bookmarks.iter().enumerate() {
            let index = self
                .chapters
                .iter()
                .position(|c| c.number.to_string() == mark.chapter);
            let name = match index {
                Some(i) => self.labels[i].clone(),
                None => format!("Chapter {}", mark.chapter).into(),
            };
            // What it says there, while the chapter is here to look in.
            let words = self
                .sections
                .iter()
                .find(|s| Some(s.index) == index)
                .and_then(|s| s.text()?.blocks().get(mark.page as usize))
                .map(|b| b.text().trim().chars().take(80).collect::<String>())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| match index {
                    Some(_) => format!("Paragraph {}", mark.page + 1),
                    None => "Not on this source".into(),
                });
            list = list.child(
                ui::button(
                    ("text-mark", n),
                    theme::nav(false),
                    index.map(|i| self.send(Msg::Open(i, mark.page))),
                )
                .w_full()
                .px(px(12.))
                .py(px(9.))
                .gap(px(12.))
                .child(ui::icon(icon::BOOKMARKED, 14.).text_color(self.accent))
                .child(
                    column(2.)
                        .flex_1()
                        .min_w_0()
                        .child(
                            ui::text(name, 13., theme::BOLD)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        )
                        .child(
                            ui::text(words, 12., theme::BODY)
                                .text_color(c.muted)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        ),
                ),
            );
        }
        ui::scrollable("text-bookmarks", list)
            .size_full()
            .into_any_element()
    }

    fn settings_panel(&self) -> Div {
        let c = colors();
        let s = &self.settings;
        let label = |t: &'static str| ui::text(t, 13., theme::SEMI);
        let heading = |t: &'static str| ui::text(t, 14., theme::HEAVY).text_color(c.muted);
        let slider = |name: &'static str,
                      value: String,
                      range: std::ops::RangeInclusive<f32>,
                      at: f32,
                      change: ValueHandler<f32>| {
            column(6.)
                .child(
                    row(0.)
                        .child(label(name).flex_1())
                        .child(ui::text(value, 12., theme::BODY).text_color(c.muted)),
                )
                .child(ui::slider(
                    ElementId::Name(format!("text-slider-{name}").into()),
                    range,
                    at,
                    c.accent,
                    change,
                ))
        };
        let switch =
            |id: &'static str, name: &'static str, on: bool, change: ValueHandler<bool>| {
                row(12.)
                    .child(label(name).flex_1())
                    .child(ui::toggle(id, on, 22., Some(change)))
            };
        let papers = [
            (Paper::App, "App"),
            (Paper::Black, "Black"),
            (Paper::White, "White"),
            (Paper::Sepia, "Sepia"),
        ];
        let swatches = papers.into_iter().enumerate().map(|(i, (paper, name))| {
            let inks = Inks::of(paper, self.accent);
            let on = s.paper == paper;
            let look = move |status: Status| {
                let edge = match status {
                    _ if on => (2.0, colors().accent),
                    Status::Hovered | Status::Pressed => (2.0, alpha(colors().text, 0.4)),
                    _ => (2.0, alpha(colors().text, 0.12)),
                };
                Look::fill(inks.paper, 10.0)
                    .text(inks.text)
                    .border(edge.0, edge.1)
            };
            ui::button(("paper", i), look, Some(self.change(|s| s.paper = paper)))
                .flex_1()
                .h(px(62.))
                .flex_col()
                .justify_center()
                .gap(px(2.))
                .child(ui::text("Aa", 17., theme::BOLD))
                .child(ui::text(name, 11., theme::SEMI).text_color(inks.muted))
        });
        let margins = match s.margins {
            Margins::Narrow => (0.0, "Narrow"),
            Margins::Medium => (1.0, "Medium"),
            Margins::Wide => (2.0, "Wide"),
        };
        let gap = match s.gap {
            Gap::None => (0.0, "None"),
            Gap::Small => (1.0, "Small"),
            Gap::Large => (2.0, "Large"),
        };
        let mut voices: Vec<SharedString> = vec!["System voice".into()];
        voices.extend(self.voices.iter().flatten().map(|v| v.clone().into()));
        let voice = match &s.voice {
            None => Some(0),
            Some(name) => voices.iter().position(|v| v.as_ref() == name),
        };
        let names = voices.clone();
        let col = column(20.)
            .px(px(20.))
            .py(px(18.))
            .child(
                row(0.)
                    .child(ui::text("Text", 18., theme::HEAVY).flex_1())
                    .child(ui::tip(
                        ui::button(
                            "text-panel-close",
                            theme::round_icon(false),
                            Some(self.send(Msg::TogglePanel)),
                        )
                        .p(px(7.))
                        .child(ui::icon(icon::CLOSE, 16.)),
                        "Close (O)",
                    )),
            )
            .child(div().flex().flex_row().gap(px(8.)).children(swatches))
            .child(slider(
                "Size",
                format!("{:.0}", s.size),
                TEXT_SIZES,
                s.size,
                self.change_with(|s, v: f32| s.size = v.round()),
            ))
            .child(slider(
                "Line height",
                format!("{:.1}", s.line_height),
                LINE_HEIGHTS,
                s.line_height,
                self.change_with(|s, v: f32| s.line_height = (v * 10.0).round() / 10.0),
            ))
            .child(slider(
                "Page margins",
                margins.1.into(),
                0.0..=2.0,
                margins.0,
                self.change_with(|s, v: f32| {
                    s.margins = match v.round() as u8 {
                        0 => Margins::Narrow,
                        1 => Margins::Medium,
                        _ => Margins::Wide,
                    }
                }),
            ))
            .child(slider(
                "Paragraph gap",
                gap.1.into(),
                0.0..=2.0,
                gap.0,
                self.change_with(|s, v: f32| {
                    s.gap = match v.round() as u8 {
                        0 => Gap::None,
                        1 => Gap::Small,
                        _ => Gap::Large,
                    }
                }),
            ))
            .child(column(8.).child(label("Font")).child(Fonts {
                tab: self.tab,
                settings: s.clone(),
            }))
            .child(switch(
                "text-indent",
                "First-line indent",
                s.indent,
                self.change_with(|s, on| s.indent = on),
            ))
            .child(switch(
                "text-two",
                "Two pages side by side",
                s.two_pages,
                self.change_with(|s, on| s.two_pages = on),
            ))
            .child(slider(
                "Auto-scroll speed",
                format!("{:.0}", s.scroll_speed),
                5.0..=200.0,
                s.scroll_speed.min(200.0),
                self.change_with(|s, v: f32| s.scroll_speed = (v / 5.0).round() * 5.0),
            ))
            .child(heading("Reading aloud"))
            .child(slider(
                "Speed",
                format!("{:.2}×", s.speech_rate),
                SPEECH_RATES,
                s.speech_rate,
                self.change_with(|s, v: f32| s.speech_rate = (v * 20.0).round() / 20.0),
            ))
            .child(
                column(8.).child(label("Voice")).child(
                    ui::dropdown(
                        "text-voice",
                        voices,
                        voice,
                        s.voice.clone().unwrap_or_default(),
                        self.change_with(move |s, i: usize| {
                            s.voice = (i > 0).then(|| names[i].to_string());
                        }),
                    )
                    .text_size(13.)
                    .width(PANEL_W - 40.0),
                ),
            );
        div()
            .flex_none()
            .w(px(PANEL_W))
            .h_full()
            .bg(c.deep)
            .child(ui::scrollable("text-settings-list", col).size_full())
    }
}

enum Contents {
    Volume(SharedString),
    Chapter(usize),
}

const SPOKEN: f32 = 0.16;

/// Behind the paragraph being read aloud.
fn spoken_mark(inks: Inks) -> Div {
    div()
        .absolute()
        .top(px(-2.))
        .bottom(px(-2.))
        .left(px(-12.))
        .right(px(-12.))
        .rounded(px(6.))
        .bg(alpha(inks.accent, SPOKEN))
}

/// Puts the contents at the chapter being read, once they're drawn.
pub fn show_in_contents<M: Send + 'static>(offset: f32) -> crate::task::Task<M> {
    crate::task::window::run(move |window, _| {
        window.on_next_frame(move |_, cx| ui::scroll::scroll_to(CONTENTS, 0.0, offset, cx));
    })
}

/// Reads the text reader in tab `tab` from where the app can't be borrowed from the view.
fn with_reader<R>(
    tab: u64,
    cx: &mut gpui::App,
    f: impl FnOnce(&TextReader, &mut gpui::App) -> R,
) -> Option<R> {
    crate::root::with_app(cx, |app, cx| {
        let reader = app
            .tabs()
            .iter()
            .find(|t| t.id == tab)
            .and_then(|t| t.reader.as_ref()?.text())?;
        Some(f(reader, cx))
    })?
}

/// Asks once whether to download Literata or read in a font the system has.
#[derive(IntoElement)]
struct AskFont {
    /// The font set for novels: a question only for who hasn't picked another.
    font: String,
    bottom: f32,
}

impl RenderOnce for AskFont {
    fn render(self, _: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
        let here = layout::family(fonts::FAMILY, cx);
        let state = crate::read_app(cx, |app| (app.prefs().asked_font, app.getting_font));
        let (asked, getting) = state.unwrap_or((true, false));
        if asked || self.font != fonts::FAMILY || here == fonts::FAMILY {
            return div();
        }
        let c = colors();
        let button = |id, style: fn(Status) -> Look, label: String, message| {
            ui::button(id, style, (!getting).then(|| crate::send(message)))
                .px(px(16.))
                .py(px(8.))
                .child(ui::text(label, 13., theme::SEMI))
        };
        let get = match getting {
            true => "Downloading…".to_string(),
            false => format!("Download, {}", fonts::SIZE),
        };
        let card = theme::floating()
            .on(column(14.))
            .occlude()
            .max_w(px(430.))
            .mx(px(16.))
            .p(px(20.))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .child(
                column(6.)
                    .child(
                        ui::text("Download a font for novels?", 16., theme::BOLD)
                            .text_color(c.text),
                    )
                    .child(
                        ui::text(
                            format!(
                                "{} is made for reading books. Without it, novels are in {here}. \
                                 You can change this under Aa.",
                                fonts::FAMILY
                            ),
                            13.,
                            theme::BODY,
                        )
                        .text_color(c.muted),
                    ),
            )
            .child(
                row(10.)
                    .child(button("font-get", theme::primary, get, Message::GetFont))
                    .child(button(
                        "font-system",
                        theme::secondary,
                        format!("Use {here}"),
                        Message::SystemFont,
                    )),
            );
        div()
            .absolute()
            .bottom(px(self.bottom))
            .left_0()
            .w_full()
            .flex()
            .justify_center()
            .child(card)
    }
}

/// The fonts to choose from: hon's own, the one in use, and every one installed.
#[derive(IntoElement)]
struct Fonts {
    tab: u64,
    settings: TextSettings,
}

impl RenderOnce for Fonts {
    fn render(self, _: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
        let c = colors();
        let current = layout::family(&self.settings.font, cx);
        let serif = layout::family(fonts::FAMILY, cx);
        let missing = serif != fonts::FAMILY;
        let getting = crate::read_app(cx, |app| app.getting_font).unwrap_or(false);
        let mut names = vec![SharedString::from("Figtree"), serif];
        if !names.contains(&current) {
            names.push(current.clone());
        }
        let (tab, settings) = (self.tab, self.settings);
        let pick = move |name: &str| {
            let mut new = settings.clone();
            new.font = name.to_string();
            Message::Text(tab, Msg::Set(Box::new(new)))
        };
        let rows = names.into_iter().enumerate().map(|(i, name)| {
            let on = name == current;
            ui::button(("font", i), theme::nav(on), Some(crate::send(pick(&name))))
                .w_full()
                .px(px(12.))
                .py(px(8.))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(15.))
                        .font_family(name.clone())
                        .child(name),
                )
                .when(on, |r| {
                    r.child(ui::icon(icon::CHECK, 15.).text_color(c.accent))
                })
        });
        let rows = rows.collect::<Vec<_>>();
        let every: Vec<SharedString> =
            layout::installed(cx, |all| all.iter().map(|n| n.clone().into()).collect());
        let choose = every.clone();
        // Not set in the font itself: gpui would remember that it isn't there.
        let get = missing.then(|| {
            let note = match getting {
                true => "Downloading…".to_string(),
                false => format!("Download, {}", fonts::SIZE),
            };
            let get = (!getting).then(|| crate::send(Message::GetFont));
            ui::button("font-download", theme::nav(false), get)
                .w_full()
                .px(px(12.))
                .py(px(8.))
                .child(ui::text(fonts::FAMILY, 15., theme::BODY).flex_1())
                .child(ui::text(note, 12., theme::BODY).text_color(c.faint))
        });
        column(2.).children(rows).children(get).child(
            div().pt(px(6.)).child(
                ui::dropdown(
                    "text-fonts",
                    every,
                    None,
                    "Installed font",
                    crate::send_with(move |i: usize| pick(&choose[i])),
                )
                .text_size(13.)
                .width(PANEL_W - 40.0),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use hon_core::model::{ChapterNo, SourceId};

    use super::*;

    #[test]
    fn a_title_says_the_number_once() {
        let from = |source: &str, number: &str, name: Option<&str>| {
            let t = title(&ChapterRef {
                source: SourceId::new(source, "S"),
                id: "1".into(),
                number: ChapterNo::parse_key(number).unwrap(),
                title: name.map(String::from),
                published: None,
            });
            (t.over.unwrap_or_default(), t.name)
        };
        let of = |number: &str, name: Option<&str>| from("s", number, name);
        let two = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(of("7", None), two("", "Chapter 7"));
        assert_eq!(of("7", Some("Chapter 7")), two("", "Chapter 7"));
        let party = two("Chapter 7", "A Mad Tea-Party");
        assert_eq!(of("7", Some("A Mad Tea-Party")), party);
        assert_eq!(of("7", Some("Chapter 7: A Mad Tea-Party")), party);
        assert_eq!(of("7", Some("7. A Mad Tea-Party")), party);
        assert_eq!(of("7", Some("70 Years")), two("Chapter 7", "70 Years"));
        assert_eq!(of("3:1", Some("Prologue")), two("Volume 3", "Prologue"));
        assert_eq!(of("3:7", None), two("Volume 3", "Chapter 7"));
        let book = |name: &str| from(novels::SLUG, "4", Some(name));
        let hole = "CHAPTER I. Down the Rabbit-Hole";
        assert_eq!(book(hole), two("", hole), "4 is only its place in the file");
        assert_eq!(book("Chapter 4: Tea"), two("Chapter 4", "Tea"));
    }
}
