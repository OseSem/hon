use std::io::{self, Write};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use image::DynamicImage;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect, Size};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph};
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::protocol::Protocol;
use ratatui_image::protocol::halfblocks::Halfblocks;
use ratatui_image::protocol::iterm2::Iterm2;
use ratatui_image::protocol::sixel::Sixel;
use ratatui_image::{FontSize, Image};
use tokio::sync::mpsc::UnboundedSender;

use super::app::{App, AppEvent, Fit, PageImage, Screen};
use super::kitty::{self, Upload};
use super::novel::{RowKind, TextView};
use super::page::{Page, Scaled};
use crate::commands::{gaps_text, latest_text, novel_tag, track, updated_text};
use crate::config::Reader;
use hon_core::db::Progress;
use hon_core::model::{ChapterNo, ChapterRef, Kind, SourceId};

const SEARCH_HINTS: &str = "↑↓ move  ⇥ pick source  enter open  / new search  q quit";
const EDIT_HINTS: &str = "enter search  esc cancel";
const SUGGEST_HINTS: &str = "↑↓ pick  ⇥ complete  enter search  esc cancel";
const CHAPTER_HINTS: &str =
    "enter read  o open in viewer  d download  m mark read  s switch source  esc back";
const VIEWER_CHAPTER_HINTS: &str =
    "enter open  o open in viewer  d download  m mark read  s switch source  esc back";
const TRACKED_CHAPTER_HINTS: &str =
    "enter read  o open in viewer  d download  m mark read  s switch source  t AniList  esc back";
const TRACKED_VIEWER_CHAPTER_HINTS: &str =
    "enter open  o open in viewer  d download  m mark read  s switch source  t AniList  esc back";
const FIRST_LINK_HINTS: &str = "↑↓ move  enter link  n/esc don't track";
const LINK_HINTS: &str = "↑↓ move  enter link  n don't track  esc keep as is";
const NOVEL_HINTS: &str =
    "↑↓ scroll  space page  ←/→ chapter  +/− width  / find  t contents  q back";
const FIND_HINTS: &str = "enter find  esc cancel";
const FOUND_HINTS: &str = "n next  N previous  esc done";
const READER_HINTS: &str = "←/→ page  f fit  o viewer  q back";
/// Spaces between the reader's status and its key hints.
const HINTS_GAP: usize = 6;
/// Fewest characters of the title kept to make room for the reader's key hints.
const MIN_TITLE: usize = 4;
/// Width `Ch N  <title>` is padded or cut to, before the dim annotations.
const LABEL_WIDTH: usize = 33;
/// Rows kept visible above and below the chapter cursor.
const CONTEXT_ROWS: usize = 2;

pub fn draw(f: &mut Frame, app: &mut App, view: &mut PageView) {
    match app.screen {
        Screen::Reader if app.reader.as_ref().is_some_and(|r| r.text.is_some()) => {
            return draw_novel(f, app, view);
        }
        Screen::Reader => return draw_reader(f, app, view),
        Screen::EndOfChapter => return draw_modal(f, end_lines(app)),
        Screen::SwitchSource => return draw_modal(f, switch_lines(app)),
        Screen::Search | Screen::Chapters => {}
    }
    let [header, _, body, status, hints] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(f.area());
    let hint = match app.screen {
        Screen::Search => {
            f.render_widget(search_header(app), header);
            if app.editing && (!app.suggestions.is_empty() || app.suggest_error.is_some()) {
                draw_suggestions(f, body, app);
                SUGGEST_HINTS
            } else {
                draw_results(f, body, app);
                if app.editing {
                    EDIT_HINTS
                } else {
                    SEARCH_HINTS
                }
            }
        }
        _ if app.link.is_some() => {
            f.render_widget(chapters_header(app), header);
            draw_chapters(f, body, app);
            match app.link.as_ref().is_some_and(|l| l.first) {
                true => FIRST_LINK_HINTS,
                false => LINK_HINTS,
            }
        }
        _ => {
            f.render_widget(chapters_header(app), header);
            draw_chapters(f, body, app);
            match (app.reader_mode, app.tracking) {
                (Reader::Terminal, false) => CHAPTER_HINTS,
                (Reader::Viewer, false) => VIEWER_CHAPTER_HINTS,
                (Reader::Terminal, true) => TRACKED_CHAPTER_HINTS,
                (Reader::Viewer, true) => TRACKED_VIEWER_CHAPTER_HINTS,
            }
        }
    };
    let status_line = match (&app.status, app.searching) {
        (Some(msg), _) => Line::raw(msg.as_str()),
        (None, true) => Line::raw("searching…").dim(),
        (None, false) => Line::default(),
    };
    f.render_widget(status_line, status);
    f.render_widget(Line::raw(hint).dim(), hints);
    if app.screen == Screen::Chapters
        && let Some(lines) = link_lines(app)
    {
        draw_modal(f, lines);
    }
}

/// The AniList entry picker.
fn link_lines(app: &App) -> Option<Vec<Line<'_>>> {
    let picker = app.link.as_ref()?;
    let title = app.chosen.as_ref().map_or("", |(g, _)| g.title.as_str());
    let mut lines = vec![Line::from(
        format!("Which AniList entry is \"{title}\"?").bold(),
    )];
    if let Some(current) = &picker.current {
        lines.push(Line::raw(format!("now: {current}")).dim());
    }
    lines.push(Line::default());
    match &picker.matches {
        None => lines.push(Line::raw("searching AniList…").dim()),
        Some(Err(e)) => lines.push(Line::raw(e.as_str())),
        Some(Ok(matches)) => lines.extend(matches.iter().enumerate().map(|(i, m)| {
            let text = track::match_line(m);
            if i == picker.cursor {
                Line::from(vec!["› ".fg(Color::Blue), text.fg(Color::Blue)])
            } else {
                Line::raw(format!("  {text}"))
            }
        })),
    }
    Some(lines)
}

fn search_header(app: &App) -> Line<'_> {
    let mut spans = vec![
        "hon".fg(Color::Blue),
        " ".into(),
        "›".dim(),
        " search: ".into(),
        app.query.as_str().into(),
    ];
    if app.editing {
        spans.push("▏".fg(Color::Blue));
    }
    Line::from(spans)
}

fn draw_results(f: &mut Frame, area: Rect, app: &mut App) {
    let now = jiff::Timestamp::now();
    let name_width = app.source_name_width;
    let mut lines = Vec::new();
    let (mut first, mut last) = (0, 0);
    for (gi, group) in app.groups.iter().enumerate() {
        let selected = gi == app.selected;
        if selected {
            first = lines.len();
        }
        let marker = if selected { " ▸ " } else { "   " };
        lines.push(Line::from(vec![
            format!("{marker}{}", group.title).into(),
            novel_tag(group).dim(),
        ]));
        for (si, s) in group.sources.iter().enumerate() {
            let picked = selected && si == app.picked_source;
            let emphasis = if picked {
                Style::new().add_modifier(Modifier::BOLD)
            } else {
                Style::new()
            };
            let mut spans = vec![
                "     ".into(),
                Span::styled(
                    format!("{:<name_width$}", s.manga.source.name()),
                    emphasis.fg(Color::Green),
                ),
                format!("   {:>3} ch   latest ", s.chapters.len()).into(),
                Span::styled(latest_text(s), emphasis),
            ];
            if let Some(updated) = s.updated {
                spans.push("   ".into());
                spans.push(updated_text(updated, now).dim());
            }
            if !s.gaps.is_empty() {
                spans.push("   ".into());
                spans.push(format!("gaps: {}", gaps_text(&s.gaps)).dim());
            }
            lines.push(Line::from(spans));
        }
        for id in &group.unavailable {
            lines.push(Line::raw(format!("     {:<name_width$}   unavailable", id.name())).dim());
        }
        if selected {
            last = lines.len() - 1;
        }
    }
    app.search_scroll = scroll(app.search_scroll, first, last, lines.len(), area.height);
    let highlight = (!app.groups.is_empty()).then_some(first);
    draw_lines(f, area, lines, app.search_scroll, highlight);
}

fn draw_suggestions(f: &mut Frame, area: Rect, app: &App) {
    if let Some(e) = &app.suggest_error {
        return f.render_widget(Line::raw(format!("   no suggestions: {e}")).dim(), area);
    }
    let width = app
        .suggestions
        .iter()
        .map(|s| Span::raw(&s.title).width())
        .max()
        .unwrap_or(0);
    let mut lines: Vec<Line> = app
        .suggestions
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let marker = if app.suggestion == Some(i) {
                " ▸ "
            } else {
                "   "
            };
            let year = s.year.map_or(String::new(), |y| format!(" · {y}"));
            // Padded by columns: CJK titles are two columns a character.
            let pad = width - Span::raw(&s.title).width() + 3;
            Line::from(vec![
                format!("{marker}{}{:pad$}", s.title, "").into(),
                format!("{}{year}", s.kind).dim(),
            ])
        })
        .collect();
    lines.push(Line::raw("   titles from AniList and MangaDex").dim());
    draw_lines(f, area, lines, 0, app.suggestion);
}

fn chapters_header(app: &App) -> Line<'_> {
    let Some((group, source)) = &app.chosen else {
        return Line::default();
    };
    let chapters = app.chapters();
    let read = chapters.iter().filter(|c| app.is_read(c.number)).count();
    Line::from(vec![
        group.title.as_str().bold(),
        "  ".into(),
        "via".dim(),
        " ".into(),
        source.name().fg(Color::Blue),
        "  ".into(),
        format!("· {read}/{} read", chapters.len()).dim(),
    ])
}

fn draw_chapters(f: &mut Frame, area: Rect, app: &mut App) {
    let Some((_, source)) = &app.chosen else {
        return;
    };
    let chapters = app.chapters();
    if chapters.is_empty() {
        f.render_widget(
            Line::raw(format!("   no chapters on {}", source.name())).dim(),
            area,
        );
        return;
    }
    let lines: Vec<Line> = chapters
        .iter()
        .enumerate()
        .map(|(i, ch)| chapter_line(app, source, ch, i == app.cursor))
        .collect();
    let context = CONTEXT_ROWS.min(usize::from(area.height.saturating_sub(1)) / 2);
    let first = app.cursor.saturating_sub(context);
    let last = (app.cursor + context).min(lines.len() - 1);
    let offset = scroll(app.chapter_scroll, first, last, lines.len(), area.height);
    let cursor = app.cursor;
    app.chapter_scroll = offset;
    draw_lines(f, area, lines, offset, Some(cursor));
}

fn chapter_line<'a>(app: &App, source: &SourceId, ch: &ChapterRef, selected: bool) -> Line<'a> {
    let n = ch.number;
    let progress = app.progress.get(&n);
    let mark = match progress {
        Some(p) if p.read => "✓ ".fg(Color::Green),
        Some(Progress {
            last_page: Some(_), ..
        }) => "◐ ".fg(Color::Yellow),
        _ => "  ".into(),
    };
    let mut label = format!("{n:#}");
    if let Some(title) = &ch.title {
        label += "  ";
        label += title;
    }
    let mut notes = Vec::new();
    let novel = app.chosen.as_ref().map(|(g, _)| g.kind) == Some(Kind::Novel);
    if let Some(p) = progress.filter(|p| novel && !p.read && p.last_page.is_some()) {
        notes.push(format!("{}% · resume", p.percent()));
    } else if let Some(Progress {
        read: false,
        last_page: Some(page),
        page_count,
        source: Some(on),
        ..
    }) = progress
        && on == source.slug()
    {
        let of = page_count.map_or(String::new(), |c| format!("/{c}"));
        notes.push(format!("p {}{of} · resume", page + 1));
    }
    if app.downloaded.contains(&n) {
        notes.push("↓ downloaded".to_string());
    } else if app.downloading.contains_key(&n) {
        notes.push("↓ downloading…".to_string());
    }
    let mut spans = vec![(if selected { " ▸ " } else { "   " }).into(), mark];
    if notes.is_empty() {
        spans.push(label.into());
    } else {
        spans.push(format!("{:<LABEL_WIDTH$} ", truncate(&label, LABEL_WIDTH)).into());
        spans.push(notes.join("  ").dim());
    }
    Line::from(spans)
}

fn draw_reader(f: &mut Frame, app: &mut App, view: &mut PageView) {
    let status_rows = u16::from(app.status.is_some());
    let [body, status, bar] = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(status_rows),
        Constraint::Length(1),
    ])
    .areas(f.area());
    if let Some(msg) = &app.status {
        f.render_widget(Line::raw(msg.as_str()), status);
    }
    f.render_widget(reader_bar(app, bar.width), bar);

    let chosen = app.fit;
    let Some(reader) = &mut app.reader else {
        return;
    };
    let fit = reader.fit(chosen);
    reader.max_scroll = 0;
    reader.view_rows = body.height;
    let n = reader.ch.number;
    let shown = reader.page + 1;
    let message = match &reader.pages {
        None => Line::raw(format!("loading {n:#}…")).dim(),
        Some(Err(e)) => Line::raw(format!("couldn't load {n:#}: {e} (r to retry)")),
        Some(Ok(_)) => match reader.images.get(&reader.page) {
            Some(PageImage::Ready(image)) => {
                let page = PageId {
                    source: reader.ch.source.clone(),
                    ch: n,
                    page: reader.page,
                };
                reader.max_scroll = view.draw(f, body, page, image, fit, &mut reader.scroll);
                return;
            }
            Some(PageImage::Failed(e)) => {
                Line::raw(format!("couldn't load page {shown}: {e} (r to retry)"))
            }
            Some(PageImage::Loading) | None => Line::raw(format!("loading page {shown}…")).dim(),
        },
    };
    draw_message(f, body, message);
}

/// A novel's chapter: the text in a column in the middle, with the title above it and where
/// you are below.
fn draw_novel(f: &mut Frame, app: &mut App, view: &mut PageView) {
    let [header, _, body, _, bar] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(f.area());
    let width = app.text_width.min(body.width.saturating_sub(2));
    let body = body.centered_horizontally(Constraint::Length(width));
    let Some(reader) = &mut app.reader else {
        return;
    };
    let Some(text) = &mut reader.text else {
        return;
    };
    text.lay_out(body.width, body.height, view.picker.font_size());
    let n = reader.ch.number;
    match &text.text {
        None => draw_message(f, body, Line::raw(format!("loading {n:#}…")).dim()),
        Some(Err(e)) => {
            let message = format!("couldn't load {n:#}: {e} (r to retry)");
            draw_message(f, body, Line::raw(message));
        }
        Some(Ok(_)) => {
            draw_text(f, body, text);
            if let Some((block, rows)) = text.image_in_view() {
                let area = Rect {
                    y: body.y + rows.start as u16,
                    height: rows.len() as u16,
                    ..body
                };
                match reader.images.get(&block) {
                    Some(PageImage::Ready(image)) => {
                        let page = PageId {
                            source: reader.ch.source.clone(),
                            ch: n,
                            page: block,
                        };
                        view.draw(f, area, page, image, Fit::Height, &mut 0);
                    }
                    Some(PageImage::Failed(e)) => {
                        let message = format!("couldn't load the image: {e} (r to retry)");
                        draw_message(f, area, Line::raw(message).dim());
                    }
                    _ => draw_message(f, area, Line::raw("loading an image…").dim()),
                }
            }
        }
    }
    f.render_widget(novel_header(app), header);
    draw_novel_bar(f, bar, app);
    if let Some(lines) = contents_lines(app, f.area().height) {
        draw_modal(f, lines);
    }
}

fn draw_text(f: &mut Frame, area: Rect, text: &TextView) {
    let rows = text.layout.rows.iter().skip(text.layout.top);
    for (row, y) in rows.zip(area.top()..area.bottom()) {
        let at = |x: u16| Rect {
            x: area.x + x,
            y,
            width: area.width.saturating_sub(x),
            height: 1,
        };
        match &row.kind {
            RowKind::Blank | RowKind::Image(..) => {}
            RowKind::Rule => f.render_widget(Line::raw("* * *").dim().centered(), at(0)),
            RowKind::Text {
                x,
                range,
                line,
                quote,
            } => {
                f.render_widget(line, at(*x));
                if *quote {
                    f.render_widget("│".dim(), at(1));
                }
                let Some(find) = &text.find else { continue };
                let shown: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                for (i, hit) in find.hits.iter().enumerate() {
                    let from = hit.range.start.max(range.start);
                    let to = hit.range.end.min(range.end);
                    if hit.block != row.block || from >= to {
                        continue;
                    }
                    let columns = |bytes: std::ops::Range<usize>| Span::raw(&shown[bytes]).width();
                    let before = columns(0..from - range.start) as u16;
                    let width = columns(from - range.start..to - range.start) as u16;
                    let color = match i == find.current {
                        true => Color::Yellow,
                        false => Color::DarkGray,
                    };
                    let cells = Rect {
                        width,
                        ..at(x + before)
                    };
                    let style = Style::new().bg(color).fg(match i == find.current {
                        true => Color::Black,
                        false => Color::White,
                    });
                    f.buffer_mut().set_style(cells.intersection(area), style);
                }
            }
        }
    }
}

/// `Title  Ch 7  A Mad Tea-Party`
fn novel_header(app: &App) -> Line<'_> {
    let (Some((group, _)), Some(reader)) = (&app.chosen, &app.reader) else {
        return Line::default();
    };
    let title = reader.ch.title.as_deref().unwrap_or_default();
    Line::from(vec![
        " ".into(),
        group.title.as_str().bold(),
        format!("  {:#}  {title}", reader.ch.number).dim(),
    ])
}

/// Where you are (or what's being looked for, or what hon has to say), then the keys when
/// there's room.
fn draw_novel_bar(f: &mut Frame, area: Rect, app: &App) {
    let Some(text) = app.reader.as_ref().and_then(|r| r.text.as_ref()) else {
        return;
    };
    let mut hints = NOVEL_HINTS;
    let mut spans = vec![Span::raw(" ")];
    if let Some(find) = &text.find {
        spans.push("/".dim());
        spans.push(find.query.as_str().into());
        if find.typing {
            spans.push("▏".fg(Color::Blue));
        }
        let found = match find.hits.len() {
            0 if find.query.trim().is_empty() => String::new(),
            0 => "  not found".to_string(),
            count => format!("  {} of {count}", find.current + 1),
        };
        spans.push(found.dim());
        hints = if find.typing { FIND_HINTS } else { FOUND_HINTS };
    } else if let Some(status) = &app.status {
        spans.push(status.as_str().into());
    } else if matches!(text.text, Some(Ok(_))) {
        spans.push(format!("{}%", text.percent()).fg(Color::Yellow));
        let left = match text.minutes_left() {
            Some(minutes) => format!("  {minutes} min left"),
            None => "  end of the chapter".to_string(),
        };
        spans.push(left.dim());
    }
    let line = Line::from(spans);
    let hints = Line::raw(hints).dim();
    if line.width() + HINTS_GAP + hints.width() < area.width.into() {
        let hints_area = Rect {
            width: area.width - 1,
            ..area
        };
        f.render_widget(hints.right_aligned(), hints_area);
    }
    f.render_widget(line, area);
}

/// The chapters around the cursor, while the contents are open.
fn contents_lines(app: &App, height: u16) -> Option<Vec<Line<'_>>> {
    let cursor = app.reader.as_ref()?.text.as_ref()?.contents?;
    let (_, source) = app.chosen.as_ref()?;
    let chapters = app.chapters();
    let room = usize::from(height.saturating_sub(6)).max(1);
    let offset = scroll(
        0,
        cursor.saturating_sub(room / 2),
        cursor,
        chapters.len(),
        room as u16,
    )
    .max((cursor + room / 2 + 1).saturating_sub(room))
    .min(chapters.len().saturating_sub(room));
    let shown = chapters.iter().enumerate().skip(offset).take(room);
    let lines = shown.map(|(i, ch)| {
        let line = chapter_line(app, source, ch, i == cursor);
        match i == cursor {
            true => line.style(Style::new().bg(Color::Blue)),
            false => line,
        }
    });
    Some(lines.collect())
}

/// One line, centered in `area`.
fn draw_message(f: &mut Frame, area: Rect, line: Line) {
    let row = area.centered_vertically(Constraint::Length(1));
    f.render_widget(line.centered(), row);
}

/// `Title · Ch N · p X/Y · Source` and the key hints, shortening the title to keep the
/// hints, and dropping the hints when even that isn't enough.
fn reader_bar(app: &App, width: u16) -> Line<'_> {
    let (Some((group, _)), Some(reader)) = (&app.chosen, &app.reader) else {
        return Line::default();
    };
    let page = match &reader.pages {
        Some(Ok(pages)) => format!("p {}/{}", reader.page + 1, pages.len()),
        _ => "p –".to_string(),
    };
    let rest = [
        Span::raw(format!(" · Ch {} · ", reader.ch.number)),
        page.fg(Color::Blue),
        Span::raw(format!(" · {}", reader.ch.source.name())),
    ];
    let rest_width: usize = rest.iter().map(Span::width).sum();
    let with_hints = rest_width + HINTS_GAP + READER_HINTS.chars().count();
    let width = usize::from(width);
    let title_width = group.title.chars().count();
    let (title, hints) = if title_width + with_hints <= width {
        (group.title.clone(), true)
    } else if width >= with_hints + MIN_TITLE {
        (truncate(&group.title, width - with_hints), true)
    } else {
        (group.title.clone(), false)
    };
    let mut spans = vec![Span::raw(title)];
    spans.extend(rest);
    if hints {
        spans.push(Span::raw(" ".repeat(HINTS_GAP)));
        spans.push(Span::raw(READER_HINTS));
    }
    Line::from(spans).dim()
}

fn end_lines(app: &App) -> Vec<Line<'_>> {
    let Some(reader) = &app.reader else {
        return Vec::new();
    };
    let next = match app.next_chapter() {
        Some(ch) => {
            let mut label = format!("  Next: {:#}", ch.number);
            if let Some(title) = &ch.title {
                label += " · ";
                label += title;
            }
            Line::from(vec!["enter".fg(Color::Blue), label.into()])
        }
        None => Line::from(vec!["enter".dim(), "  No next chapter yet".dim()]),
    };
    vec![
        Line::from(vec![
            format!("Finished {:#}", reader.ch.number).bold(),
            "  ".into(),
            "✓ marked read".fg(Color::Green),
        ]),
        Line::default(),
        next,
        Line::from(vec![
            "l".fg(Color::Blue),
            "      Back to chapter list".into(),
        ]),
        Line::from(vec!["q".fg(Color::Blue), "      Quit".into()]),
    ]
}

fn switch_lines(app: &App) -> Vec<Line<'_>> {
    let (Some((_, on)), Some(ch)) = (&app.chosen, &app.switch_to) else {
        return Vec::new();
    };
    vec![Line::raw(format!(
        "{:#} isn't on {} — read it from {}? [y/n]",
        ch.number,
        on.name(),
        ch.source.name()
    ))]
}

/// `lines` in a rounded box in the middle of the screen.
fn draw_modal(f: &mut Frame, lines: Vec<Line>) {
    let width = lines.iter().map(Line::width).max().unwrap_or(0) + 4;
    let height = lines.len() + 2;
    let area = f.area().centered(
        Constraint::Length(u16::try_from(width).unwrap_or(u16::MAX)),
        Constraint::Length(u16::try_from(height).unwrap_or(u16::MAX)),
    );
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Color::Blue)
        .padding(Padding::horizontal(1));
    // A novel's text is under its contents.
    f.render_widget(Clear, area);
    f.render_widget(Paragraph::new(lines).block(block), area);
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageId {
    pub source: SourceId,
    pub ch: ChapterNo,
    pub page: usize,
}

/// What the reader shows: a page, fitted one way and scrolled, in an area of the screen.
#[derive(Clone, Debug, PartialEq)]
struct ViewKey {
    page: PageId,
    fit: Fit,
    scroll: u16,
    area: Size,
}

/// A page scaled and encoded for the terminal by the view's worker thread.
pub struct Encoded {
    key: ViewKey,
    result: Result<Drawn, Failure>,
}

/// A page ready to be drawn.
struct Drawn {
    protocol: Protocol,
    /// The page itself, when it's sent on its own rather than drawn into the cells.
    upload: Option<Upload>,
}

enum Failure {
    /// The image is broken; fetching it again may help.
    Decode(String),
    Encode(String),
}

struct Job {
    key: ViewKey,
    page: Arc<Page>,
    /// Source rows `(top, height)` to show, when fitting to width.
    rows: Option<(u32, u32)>,
}

/// What's on screen, or why it couldn't be drawn.
struct Shown {
    key: ViewKey,
    protocol: Result<Protocol, String>,
    /// The image the terminal holds for it.
    image: Option<u32>,
}

/// A page that scrolls is kept decoded this long after it was last drawn, so scrolling on
/// doesn't decode it every time.
const KEEP_DECODED: Duration = Duration::from_secs(1);

/// Draws the current page. Decoding, scaling and encoding happen on a worker thread, so the
/// event loop never waits on them: a page appears once its `Encoded` comes back through
/// `finished`, and a resize asks for a new encoding.
pub struct PageView {
    picker: Picker,
    jobs: mpsc::Sender<Job>,
    requested: Option<ViewKey>,
    shown: Option<Shown>,
}

impl PageView {
    pub fn new(picker: Picker, done: UnboundedSender<Encoded>) -> PageView {
        let (jobs, queue) = mpsc::channel::<Job>();
        let worker_picker = picker.clone();
        // Ends when the view (the only sender) is dropped.
        std::thread::spawn(move || work(&worker_picker, &queue, &done));
        PageView {
            picker,
            jobs,
            requested: None,
            shown: None,
        }
    }

    /// Takes in an encoded page and sends the terminal its image, if it's still wanted. A
    /// broken one comes back as an event.
    pub fn finished(
        &mut self,
        encoded: Encoded,
        out: &mut impl Write,
    ) -> io::Result<Option<AppEvent>> {
        let Encoded { key, result } = encoded;
        if self.requested.as_ref() != Some(&key) {
            return Ok(None);
        }
        self.clear(out)?;
        let (protocol, image) = match result {
            Ok(drawn) => {
                let image = drawn.upload.as_ref().map(|u| u.id);
                if let Some(upload) = drawn.upload {
                    upload.send(out)?;
                }
                (Ok(drawn.protocol), image)
            }
            Err(Failure::Encode(e)) => (Err(e), None),
            Err(Failure::Decode(e)) => {
                // Fetched again, the page has the same key.
                self.requested = None;
                return Ok(Some(AppEvent::PageBroken(key.page.ch, key.page.page, e)));
            }
        };
        self.shown = Some(Shown {
            key,
            protocol,
            image,
        });
        Ok(None)
    }

    /// Forgets the page on screen, and has the terminal forget it.
    pub fn clear(&mut self, out: &mut impl Write) -> io::Result<()> {
        match self.shown.take().and_then(|shown| shown.image) {
            Some(id) => kitty::delete(id, self.picker.tmux_detected(), out),
            None => Ok(()),
        }
    }

    fn draw(
        &mut self,
        f: &mut Frame,
        area: Rect,
        id: PageId,
        page: &Arc<Page>,
        fit: Fit,
        scroll: &mut u16,
    ) -> u16 {
        if area.is_empty() {
            return 0;
        }
        let font = self.picker.font_size();
        let (area, rows, max_scroll) = match fit {
            Fit::Height => {
                *scroll = 0;
                (area, None, 0)
            }
            Fit::Width => {
                let area = if page.is_strip() {
                    strip_area(area, font)
                } else {
                    area
                };
                let (rows, max) = crop_rows(page.width, page.height, area, font, scroll);
                (area, Some(rows), max)
            }
        };
        let key = ViewKey {
            page: id,
            fit,
            scroll: *scroll,
            area: area.as_size(),
        };
        if self.requested.as_ref() != Some(&key) {
            self.requested = Some(key.clone());
            let job = Job {
                key: key.clone(),
                page: Arc::clone(page),
                rows,
            };
            // The worker only stops once this view is dropped.
            let _ = self.jobs.send(job);
        }
        match &self.shown {
            Some(Shown {
                key: shown,
                protocol: Ok(protocol),
                ..
            }) if *shown == key => {
                let size = protocol.size();
                let rect = area.centered(
                    Constraint::Length(size.width),
                    Constraint::Length(size.height),
                );
                f.render_widget(Image::new(protocol), rect);
            }
            Some(Shown {
                key: shown,
                protocol: Err(e),
                ..
            }) if *shown == key => {
                let line = Line::raw(format!("couldn't draw page {}: {e}", key.page.page + 1));
                draw_message(f, area, line);
            }
            _ => {
                let line = Line::raw(format!("loading page {}…", key.page.page + 1)).dim();
                draw_message(f, area, line);
            }
        }
        max_scroll
    }
}

/// The middle of `area` a long strip is fitted to the width of: no wider than three
/// quarters of its height, so a wide screen shows more of the strip than a few panels.
fn strip_area(area: Rect, font: FontSize) -> Rect {
    let max_px = u32::from(area.height) * u32::from(font.height) * 3 / 4;
    let columns = max_px / u32::from(font.width.max(1));
    let columns = u16::try_from(columns)
        .unwrap_or(u16::MAX)
        .clamp(1, area.width);
    area.centered_horizontally(Constraint::Length(columns))
}

/// Encodes the jobs `queue` brings, until its sender is gone.
fn work(picker: &Picker, queue: &mpsc::Receiver<Job>, done: &UnboundedSender<Encoded>) {
    let mut kept: Option<(PageId, DynamicImage)> = None;
    loop {
        let job = if kept.is_some() {
            queue.recv_timeout(KEEP_DECODED)
        } else {
            queue.recv().map_err(RecvTimeoutError::from)
        };
        // Only the newest request matters.
        let job = match job {
            Ok(job) => queue.try_iter().last().unwrap_or(job),
            Err(RecvTimeoutError::Timeout) => {
                kept = None;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let same_page = kept.take().filter(|(page, _)| *page == job.key.page);
        let image = match same_page {
            Some((_, image)) => Ok(image),
            None => job.page.decode(),
        };
        let result = match image {
            Ok(image) => {
                let shown = match job.rows {
                    Some((top, height)) if height < image.height() => {
                        let rows = image.crop_imm(0, top, image.width(), height);
                        kept = Some((job.key.page.clone(), image));
                        rows
                    }
                    _ => image,
                };
                encode(picker, shown, job.key.area).map_err(|e| Failure::Encode(format!("{e:#}")))
            }
            Err(e) => Err(Failure::Decode(format!("not an image: {e}"))),
        };
        let encoded = Encoded {
            key: job.key,
            result,
        };
        if done.send(encoded).is_err() {
            return;
        }
    }
}

fn encode(picker: &Picker, image: DynamicImage, area: Size) -> anyhow::Result<Drawn> {
    let page = Scaled::new(image, picker.font_size(), area)?;
    let (size, tmux) = (page.size, picker.tmux_detected());
    let protocol = match picker.protocol_type() {
        ProtocolType::Kitty => {
            let upload = Upload::new(page, tmux);
            return Ok(Drawn {
                protocol: upload.placeholders()?,
                upload: Some(upload),
            });
        }
        ProtocolType::Halfblocks => Protocol::Halfblocks(Halfblocks::new(page.into_image(), size)?),
        ProtocolType::Sixel => Protocol::Sixel(Sixel::new(page.into_image(), size, tmux)?),
        ProtocolType::Iterm2 => Protocol::ITerm2(Iterm2::new(page.into_image(), size, tmux)?),
    };
    Ok(Drawn {
        protocol,
        upload: None,
    })
}

/// For a `width`×`height` px page fitted to the width of `area`: the source rows
/// `(top, height)` that fill the area when scrolled down `scroll` rows. Clamps `scroll`
/// to the bottom of the page, and returns that bottom too.
fn crop_rows(
    width: u32,
    height: u32,
    area: Rect,
    font: FontSize,
    scroll: &mut u16,
) -> ((u32, u32), u16) {
    let (width, height) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let row_px = f64::from(font.height);
    // Screen pixels per page pixel.
    let scale = f64::from(area.width) * f64::from(font.width) / width;
    let visible = (f64::from(area.height) * row_px / scale).min(height);
    let max_scroll = ((height - visible) * scale / row_px).ceil() as u16;
    *scroll = (*scroll).min(max_scroll);
    let top = (f64::from(*scroll) * row_px / scale).min(height - visible);
    ((top as u32, (visible as u32).max(1)), max_scroll)
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// Renders `lines[offset..]` into `area`, with the `highlight` line in the accent colour.
fn draw_lines(
    f: &mut Frame,
    area: Rect,
    lines: Vec<Line>,
    offset: usize,
    highlight: Option<usize>,
) {
    let visible: Vec<Line> = lines
        .into_iter()
        .skip(offset)
        .take(area.height.into())
        .collect();
    f.render_widget(Paragraph::new(visible), area);
    if let Some(row) = highlight
        .and_then(|i| i.checked_sub(offset))
        .and_then(|i| u16::try_from(i).ok())
        .filter(|&i| i < area.height)
    {
        let row = Rect {
            y: area.y + row,
            height: 1,
            ..area
        };
        f.buffer_mut().set_style(row, Style::new().bg(Color::Blue));
    }
}

/// Smallest change to `offset` that keeps lines `first..=last` (at least `first`)
/// within `height` rows, without scrolling past the end.
fn scroll(offset: usize, first: usize, last: usize, len: usize, height: u16) -> usize {
    let height = usize::from(height);
    offset
        .max((last + 1).saturating_sub(height))
        .min(first)
        .min(len.saturating_sub(height))
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyCode;
    use hon_core::model::test_ids::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use ratatui::buffer::Buffer;
    use ratatui_image::FontSize;
    use ratatui_image::picker::Picker;
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use std::collections::HashMap;

    use super::*;
    use crate::tui::app::test_data::*;
    use crate::tui::app::{AppEvent, Effect};
    use hon_core::db::Progress;

    fn view() -> (PageView, UnboundedReceiver<Encoded>) {
        let (tx, rx) = unbounded_channel();
        (PageView::new(Picker::halfblocks(), tx), rx)
    }

    fn draw_buffer(app: &mut App, view: &mut PageView, width: u16, height: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| draw(f, app, view)).unwrap();
        terminal.backend().buffer().clone()
    }

    fn lines(buf: &Buffer) -> Vec<String> {
        let area = buf.area;
        (0..area.height)
            .map(|y| {
                let row: String = (0..area.width).map(|x| buf[(x, y)].symbol()).collect();
                row.trim_end().to_string()
            })
            .collect()
    }

    fn render(app: &mut App, width: u16, height: u16) -> Vec<String> {
        lines(&draw_buffer(app, &mut view().0, width, height))
    }

    fn words(count: usize) -> String {
        let text =
            |i| format!("<p>Paragraph {i} says <i>something</i> that goes on for a bit.</p>");
        (1..=count).map(text).collect()
    }

    #[test]
    fn a_novel_reads_in_a_column() {
        let (mut app, _) = novel(&words(30), HashMap::new());
        let screen = render(&mut app, 100, 14);
        assert_eq!(screen[0], " Alice  Ch 2  Part 2");
        let indent = " ".repeat(30);
        assert_eq!(
            screen[2],
            format!("{indent}Paragraph 1 says something that goes on")
        );
        assert_eq!(screen[3], format!("{indent}for a bit."));
        assert_eq!(screen[4], "");
        assert!(screen[13].starts_with(" 0%  1 min left"), "{}", screen[13]);
        assert!(screen[13].ends_with("t contents  q back"), "{}", screen[13]);

        app.update(key(KeyCode::Char(' ')));
        let screen = render(&mut app, 100, 14);
        assert_contains(&screen, "Paragraph 4 says");
        assert!(screen[13].starts_with(" 10%"), "{}", screen[13]);

        app.update(key(KeyCode::Char('+')));
        assert_eq!(app.text_width, 44);
        let screen = render(&mut app, 60, 14);
        assert!(!screen[13].contains("contents"), "no room for the keys");

        app.update(key(KeyCode::Char('t')));
        let screen = render(&mut app, 100, 14);
        assert_contains(&screen, "▸ ◐ Ch 2  Part 2");
        let mut boxed = screen.iter().filter_map(|l| l.split('│').nth(1));
        let last = boxed.next_back().unwrap().trim_end();
        assert!(last.ends_with("Ch 3  Part 3"), "text shows through: {last}");
        app.update(key(KeyCode::Down));
        let effects = app.update(key(KeyCode::Enter));
        assert!(matches!(&effects[..], [Effect::GetText(_, ch)] if ch.number == n(3)));
    }

    #[test]
    fn what_was_found_is_marked() {
        let (mut app, _) = novel(&words(30), HashMap::new());
        render(&mut app, 100, 14);
        app.update(key(KeyCode::Char('/')));
        typed(&mut app, "paragraph 2 says");
        let (mut view, _) = view();
        let buf = draw_buffer(&mut app, &mut view, 100, 14);
        let marked: String = (0..100)
            .filter(|&x| buf[(x, 5)].bg == Color::Yellow)
            .map(|x| buf[(x, 5)].symbol())
            .collect();
        assert_eq!(marked, "Paragraph 2 says");
        assert!(lines(&buf)[13].starts_with(" /paragraph 2 says▏  1 of 1"));
        app.update(key(KeyCode::Enter));
        assert_contains(&render(&mut app, 100, 14), "n next  N previous");
        app.update(key(KeyCode::Esc));
        assert_contains(&render(&mut app, 100, 14), "min left");
    }

    #[test]
    fn the_end_of_a_novels_chapter_marks_it_read_and_goes_on() {
        let halfway = HashMap::from([(n(2), in_progress(15, 30, beta()))]);
        let (mut app, _) = novel(&words(30), halfway);
        let screen = render(&mut app, 100, 14);
        assert_contains(&screen, "Paragraph 16 says");
        assert!(
            screen[13].starts_with(" 50%"),
            "another source's place holds"
        );
        let effects = app.update(key(KeyCode::End));
        assert!(matches!(
            &effects[..],
            [Effect::SavePage { page_count: 30, .. }]
        ));
        assert_contains(&render(&mut app, 100, 14), "100%  end of the chapter");
        assert_eq!(
            app.update(key(KeyCode::Char(' '))),
            [Effect::SetRead(n(2), true)]
        );
        assert_eq!(app.screen, Screen::EndOfChapter);
        let effects = app.update(key(KeyCode::Enter));
        assert!(matches!(&effects[..], [Effect::GetText(_, ch)] if ch.number == n(3)));
    }

    #[test]
    fn images_in_a_novel_show_once_loaded() {
        let html = format!("<img src='https://x.test/a.png'>{}", words(9));
        let (mut app, effects) = novel(&html, HashMap::new());
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::FetchPage(_, 0, _))),
            "{effects:?}"
        );
        assert_contains(&render(&mut app, 100, 30), "loading an image…");
        let (mut view, mut rx) = view();
        app.update(AppEvent::PageLoaded(0, Ok(page_image())));
        draw_buffer(&mut app, &mut view, 100, 30);
        view.finished(encoded(&mut rx), &mut Vec::new()).unwrap();
        let buf = draw_buffer(&mut app, &mut view, 100, 30);
        assert!(!image_columns(&buf, 2).is_empty());
        let text = lines(&buf);
        assert_contains(&text, "Paragraph 1 says");
    }

    fn assert_contains(screen: &[String], text: &str) {
        assert!(
            screen.iter().any(|l| l.contains(text)),
            "missing {text:?} in:\n{}",
            screen.join("\n")
        );
    }

    /// Columns of row `y` an image was drawn into.
    fn image_columns(buf: &Buffer, y: u16) -> Vec<u16> {
        (0..buf.area.width)
            .filter(|&x| buf[(x, y)].bg != Color::Reset)
            .collect()
    }

    fn encoded(rx: &mut UnboundedReceiver<Encoded>) -> Encoded {
        for _ in 0..500 {
            if let Ok(done) = rx.try_recv() {
                return done;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("page wasn't encoded");
    }

    fn finish(view: &mut PageView, rx: &mut UnboundedReceiver<Encoded>) {
        let broken = view.finished(encoded(rx), &mut Vec::new()).unwrap();
        assert!(broken.is_none(), "{broken:?}");
    }

    fn assert_has(screen: &[String], line: &str) {
        assert!(
            screen.iter().any(|l| l == line),
            "missing line {line:?} in:\n{}",
            screen.join("\n")
        );
    }

    #[test]
    fn search_screen_renders_mockup_lines() {
        let mut app = searched();
        let screen = render(&mut app, 80, 24);
        assert_eq!(screen[0], "hon › search: solo leveling");
        for line in [
            " ▸ Solo Leveling",
            "     Beta    201 ch   latest 201   updated 2d ago",
            "     Alpha   179 ch   latest 200   gaps: 45–66",
            "   Solo Leveling: Ragnarok",
            "     Beta     58 ch   latest 58",
            "     Alpha    54 ch   latest 54",
            "   Solo Leveling: Side Story",
            "     Alpha    21 ch   latest 21",
        ] {
            assert_has(&screen, line);
        }
        assert_eq!(
            screen[23],
            "↑↓ move  ⇥ pick source  enter open  / new search  q quit"
        );
    }

    #[test]
    fn failed_source_listed_as_unavailable() {
        let mut app = searched();
        app.groups[0].sources.retain(|s| s.manga.source != alpha());
        app.groups[0].unavailable = vec![alpha()];
        let screen = render(&mut app, 80, 24);
        assert_eq!(
            &screen[2..5],
            [
                " ▸ Solo Leveling",
                "     Beta    201 ch   latest 201   updated 2d ago",
                "     Alpha   unavailable",
            ]
        );
    }

    #[test]
    fn search_screen_shows_cursor_and_searching() {
        let (mut app, _) = App::new(crate::tui::Start::Search, Reader::Terminal);
        typed(&mut app, "solo");
        let screen = render(&mut app, 80, 24);
        assert_eq!(screen[0], "hon › search: solo▏");
        app.update(key(KeyCode::Enter));
        assert_has(&render(&mut app, 80, 24), "searching…");
    }

    #[test]
    fn suggestions_drop_down_while_typing() {
        let (mut app, _) = App::new(crate::tui::Start::Search, Reader::Terminal);
        app.suggest = true;
        typed(&mut app, "solo");
        let year = |title: &str, kind, year| hon_core::suggest::Suggestion {
            title: title.into(),
            kind,
            year,
        };
        app.update(AppEvent::Suggested(
            "solo".into(),
            Ok(vec![
                year("Solo Leveling", "manhwa", Some(2018)),
                year("Solo Max-Level Newbie", "manhwa", None),
                year("ソロ", "manga", None),
            ]),
        ));
        app.update(key(KeyCode::Down));
        let screen = render(&mut app, 80, 24);
        assert_eq!(screen[2], " ▸ Solo Leveling           manhwa · 2018");
        assert_eq!(screen[3], "   Solo Max-Level Newbie   manhwa");
        // Each wide character fills two cells, the second blank: "manga" lines up.
        assert_eq!(screen[4], "   ソ ロ                     manga");
        assert_eq!(screen[5], "   titles from AniList and MangaDex");
        assert_eq!(screen[23], "↑↓ pick  ⇥ complete  enter search  esc cancel");
    }

    #[test]
    fn chapter_screen_renders_marks() {
        let mut progress = read((1..=111).chain([150]));
        progress.insert(
            n(112),
            Progress {
                read: false,
                last_page: Some(13),
                page_count: Some(38),
                source: Some("beta".into()),
                updated_at: 1,
            },
        );
        let mut app = chapters(progress);
        app.update(AppEvent::Downloaded(n(114), Ok("/x".into())));
        let screen = render(&mut app, 80, 24);
        assert_eq!(screen[0], "Solo Leveling  via Beta  · 112/201 read");
        assert_eq!(screen[2], "   ✓ Ch 110  The Hunter Association");
        for line in [
            "   ✓ Ch 111  Raid",
            " ▸ ◐ Ch 112  Shadow Monarch            p 14/38 · resume",
            "     Ch 113  Return",
            "     Ch 114  Jeju Island               ↓ downloaded",
            "     Ch 115  Ants",
        ] {
            assert_has(&screen, line);
        }
        assert_eq!(
            screen[23],
            "enter read  o open in viewer  d download  m mark read  s switch source  esc back"
        );

        // Progress from another source: mark only, no resume page.
        app.update(key(KeyCode::Char('s')));
        assert_has(&render(&mut app, 80, 24), " ▸ ◐ Ch 112");
    }

    #[test]
    fn chapter_hints_say_enter_opens_in_viewer_mode() {
        let mut app = chapters_in_viewer(read([]));
        assert_eq!(
            render(&mut app, 80, 24)[23],
            "enter open  o open in viewer  d download  m mark read  s switch source  esc back"
        );
    }

    #[test]
    fn renders_in_tiny_terminal() {
        let mut app = searched();
        render(&mut app, 20, 5);
        let mut app = chapters(read(1..=50));
        render(&mut app, 20, 5);
        for (w, h) in [(1, 1), (0, 0), (80, 2)] {
            render(&mut app, w, h);
        }

        let (mut view, _rx) = view();
        reading(&mut app, 51, 2);
        app.update(AppEvent::PageLoaded(0, Ok(page_image())));
        app.update(key(KeyCode::Char('f')));
        for (w, h) in [(20, 5), (1, 1), (0, 0), (80, 1), (80, 2)] {
            draw_buffer(&mut app, &mut view, w, h);
        }
        // The page is taller than the screen, so → scrolls through it before turning.
        for _ in 0..100 {
            if app.screen == Screen::EndOfChapter {
                break;
            }
            app.update(key(KeyCode::Right));
        }
        assert_eq!(app.screen, Screen::EndOfChapter);
        for (w, h) in [(20, 5), (1, 1), (0, 0)] {
            render(&mut app, w, h);
        }
    }

    #[test]
    fn reader_status_bar_renders() {
        let mut progress = read(1..=111);
        progress.insert(n(112), in_progress(13, 38, beta()));
        let mut app = chapters(progress);
        reading(&mut app, 112, 38);
        let screen = render(&mut app, 100, 30);
        assert_eq!(
            screen[29],
            "Solo Leveling · Ch 112 · p 14/38 · Beta      ←/→ page  f fit  o viewer  q back"
        );
        assert_contains(&screen, "loading page 14…");

        assert_eq!(
            render(&mut app, 73, 30)[29],
            "Solo Le… · Ch 112 · p 14/38 · Beta      ←/→ page  f fit  o viewer  q back",
            "the title gives way to the key hints"
        );
        assert_eq!(
            render(&mut app, 50, 30)[29],
            "Solo Leveling · Ch 112 · p 14/38 · Beta",
            "too narrow for hints"
        );

        app.status = Some("opening Ch 112…".into());
        assert_eq!(render(&mut app, 100, 30)[28], "opening Ch 112…");
    }

    #[test]
    fn page_error_shows_retry() {
        let mut app = chapters(read([]));
        reading(&mut app, 3, 10);
        app.update(AppEvent::PageLoaded(
            0,
            Err(anyhow::anyhow!("HTTP 404 Not Found")),
        ));
        assert_contains(
            &render(&mut app, 80, 24),
            "couldn't load page 1: HTTP 404 Not Found (r to retry)",
        );

        app.update(key(KeyCode::Char('q')));
        app.update(key(KeyCode::Enter));
        assert_contains(&render(&mut app, 80, 24), "loading Ch 3…");
        app.update(AppEvent::PagesListed(
            n(3),
            Err(anyhow::anyhow!("timed out")),
        ));
        assert_contains(
            &render(&mut app, 80, 24),
            "couldn't load Ch 3: timed out (r to retry)",
        );
    }

    #[test]
    fn end_prompt_renders() {
        let mut app = chapters(read(1..=111));
        reading(&mut app, 112, 1);
        app.update(key(KeyCode::Right));
        let screen = render(&mut app, 80, 24);
        for text in [
            "Finished Ch 112  ✓ marked read",
            "enter  Next: Ch 113 · Return",
            "l      Back to chapter list",
            "q      Quit",
        ] {
            assert_contains(&screen, text);
        }

        let mut app = chapters(read([]));
        reading(&mut app, 201, 1);
        app.update(key(KeyCode::Right));
        assert_contains(&render(&mut app, 80, 24), "enter  No next chapter yet");
    }

    #[test]
    fn switch_source_prompt_renders() {
        let mut app = chapters_on_alpha(read([]));
        reading(&mut app, 44, 1);
        app.update(key(KeyCode::Right));
        app.update(key(KeyCode::Enter));
        assert_contains(
            &render(&mut app, 80, 24),
            "Ch 45 isn't on Alpha — read it from Beta? [y/n]",
        );
    }

    #[test]
    fn page_is_encoded_off_the_draw_and_again_on_resize() {
        let (mut view, mut rx) = view();
        let mut app = chapters(read([]));
        reading(&mut app, 1, 3);
        let image =
            image::RgbImage::from_fn(40, 60, |x, y| image::Rgb([x as u8 * 6, y as u8 * 4, 90]));
        app.update(AppEvent::PageLoaded(0, Ok(page(image.into()))));

        let buf = draw_buffer(&mut app, &mut view, 40, 20);
        assert!(
            image_columns(&buf, 0).is_empty(),
            "drawn before it's encoded"
        );
        finish(&mut view, &mut rx);
        let buf = draw_buffer(&mut app, &mut view, 40, 20);
        // 40×60 px scaled into 40×19 cells of 10×20 px: 26 columns wide, centered.
        assert_eq!(image_columns(&buf, 0), (7..33).collect::<Vec<_>>());
        assert_eq!(image_columns(&buf, 18).len(), 26);

        let buf = draw_buffer(&mut app, &mut view, 60, 30);
        assert!(
            image_columns(&buf, 0).is_empty(),
            "the old size isn't drawn after a resize"
        );
        finish(&mut view, &mut rx);
        let buf = draw_buffer(&mut app, &mut view, 60, 30);
        assert_eq!(image_columns(&buf, 0).len(), 39);

        app.update(key(KeyCode::Char('f')));
        draw_buffer(&mut app, &mut view, 60, 30);
        finish(&mut view, &mut rx);
        let buf = draw_buffer(&mut app, &mut view, 60, 30);
        assert_eq!(image_columns(&buf, 0).len(), 60, "fit to width");
    }

    #[test]
    fn page_shows_a_loading_line_while_it_is_encoded() {
        let (mut view, mut rx) = view();
        let mut app = chapters(read([]));
        reading(&mut app, 1, 3);
        let image = image::RgbImage::from_pixel(40, 60, image::Rgb([200, 100, 50]));
        app.update(AppEvent::PageLoaded(0, Ok(page(image.into()))));

        let screen = lines(&draw_buffer(&mut app, &mut view, 40, 20));
        assert_contains(&screen, "loading page 1…");

        finish(&mut view, &mut rx);
        let screen = lines(&draw_buffer(&mut app, &mut view, 40, 20));
        assert!(
            !screen.iter().any(|l| l.contains("loading page")),
            "gone once it's drawn"
        );

        let screen = lines(&draw_buffer(&mut app, &mut view, 60, 30));
        assert_contains(&screen, "loading page 1…");
    }

    #[test]
    fn long_strip_fits_a_column_as_wide_as_three_quarters_of_the_height() {
        let (mut view, mut rx) = view();
        let mut app = chapters(read([]));
        reading(&mut app, 1, 3);
        let strip = image::RgbImage::from_pixel(40, 400, image::Rgb([200, 100, 50]));
        app.update(AppEvent::PageLoaded(0, Ok(page(strip.into()))));

        draw_buffer(&mut app, &mut view, 60, 30);
        finish(&mut view, &mut rx);
        let buf = draw_buffer(&mut app, &mut view, 60, 30);
        // 29 rows of 20 px make 435 px, so 43 columns of 10 px, centered.
        assert_eq!(image_columns(&buf, 0), (9..52).collect::<Vec<_>>());
        assert_eq!(image_columns(&buf, 28).len(), 43, "fills the height");
        let reader = app.reader.as_ref().unwrap();
        assert!(reader.max_scroll > 0);
        assert_eq!(reader.view_rows, 29);
    }

    #[test]
    fn a_new_page_takes_the_old_ones_place_in_a_kitty_terminal() {
        let mut picker = Picker::halfblocks();
        picker.set_protocol_type(ProtocolType::Kitty);
        let (tx, mut rx) = unbounded_channel();
        let mut view = PageView::new(picker, tx);
        let mut app = chapters(read([]));
        reading(&mut app, 1, 3);
        let mut send = |app: &mut App, view: &mut PageView| {
            draw_buffer(app, view, 60, 30);
            let mut out = Vec::new();
            view.finished(encoded(&mut rx), &mut out).unwrap();
            let buf = draw_buffer(app, view, 60, 30);
            let drawn = buf
                .content()
                .iter()
                .any(|c| c.symbol().starts_with('\u{10EEEE}'));
            assert!(drawn, "the page's place is on screen");
            (
                view.shown.as_ref().unwrap().image.unwrap(),
                String::from_utf8(out).unwrap(),
            )
        };
        app.update(AppEvent::PageLoaded(0, Ok(page_image())));
        app.update(AppEvent::PageLoaded(1, Ok(page_image())));
        let (first, out) = send(&mut app, &mut view);
        assert!(out.contains(&format!("i={first},a=T")) && !out.contains("a=d"));

        app.update(key(KeyCode::Right));
        let (second, out) = send(&mut app, &mut view);
        assert!(out.contains(&format!("a=d,d=I,i={first}\x1b")));
        assert!(out.contains(&format!("i={second},a=T")));

        let mut out = Vec::new();
        view.clear(&mut out).unwrap();
        view.clear(&mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("\x1b_Gq=2,a=d,d=I,i={second}\x1b\\"),
            "once"
        );
    }

    #[test]
    fn a_broken_page_can_be_fetched_again() {
        let (mut view, mut rx) = view();
        let mut app = chapters(read([]));
        reading(&mut app, 1, 3);
        let mut png = std::io::Cursor::new(Vec::new());
        let image = image::RgbImage::from_fn(40, 60, |x, y| image::Rgb([x as u8, y as u8, 9]));
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let mut cut = png.into_inner();
        cut.truncate(cut.len() / 2);
        let cut = Arc::new(Page::new(cut).unwrap());
        app.update(AppEvent::PageLoaded(0, Ok(cut)));
        draw_buffer(&mut app, &mut view, 80, 24);
        let broken = view.finished(encoded(&mut rx), &mut Vec::new()).unwrap();
        app.update(broken.expect("the page is broken"));
        let screen = lines(&draw_buffer(&mut app, &mut view, 80, 24));
        assert_contains(&screen, "couldn't load page 1: not an image: ");
        assert_contains(&screen, "(r to retry)");

        app.update(key(KeyCode::Char('r')));
        app.update(AppEvent::PagesListed(n(1), Ok(pages(3))));
        app.update(AppEvent::PageLoaded(0, Ok(page(image.into()))));
        draw_buffer(&mut app, &mut view, 80, 24);
        finish(&mut view, &mut rx);
        let buf = draw_buffer(&mut app, &mut view, 80, 24);
        assert!(!image_columns(&buf, 0).is_empty(), "drawn after all");
    }

    #[test]
    fn fit_width_crops_visible_rows() {
        let font = FontSize::new(10, 20);
        let area = Rect::new(0, 0, 10, 10);
        let mut scroll = 5;
        assert_eq!(
            crop_rows(100, 1000, area, font, &mut scroll),
            ((100, 200), 40)
        );
        scroll = 99;
        assert_eq!(
            crop_rows(100, 1000, area, font, &mut scroll),
            ((800, 200), 40)
        );
        assert_eq!(scroll, 40, "clamped to the bottom of the page");
        assert_eq!(crop_rows(100, 100, area, font, &mut scroll), ((0, 100), 0));
        assert_eq!(scroll, 0);
        let wide = Rect::new(0, 0, 20, 10);
        assert_eq!(
            crop_rows(100, 1000, wide, font, &mut scroll),
            ((0, 100), 90)
        );
    }
}
