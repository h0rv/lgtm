use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::app::{
    App, Data, INDENT_W, MARKER_W, Mode, Row, page_back_label, short_duration, tab_label,
};
use crate::page::PageTab;
use crate::page_view;
use std::fmt::Write as _;

use crate::config::Density;

use crate::domain::{ChangeRequest, CheckStatus, Mergeability, ReviewStatus};

pub fn view(app: &App, frame: &mut Frame<'_>) {
    let areas = app.areas();
    let page_cr = app.cursor_cr().filter(|_| app.mode == Mode::Detail);
    if let Some(cr) = page_cr {
        let (back, hits) = app.page_hits(cr);
        frame.render_widget(
            Span::styled(page_back_label(cr), Style::new().fg(Color::Blue)),
            back,
        );
        page_view::draw_page_tabs(app, cr, frame, &hits);
        page_view::draw_page(app, cr, frame, app.page_body());
        if let Some(input) = app
            .page
            .input
            .as_ref()
            .filter(|i| !matches!(i.purpose, crate::page::Purpose::Lang(..)))
        {
            draw_editor(frame, input);
        }
    } else {
        draw_tabs(app, frame, &areas.tab_hits);
        draw_list(app, frame, areas.list, &app.rows());
        if let Some(detail) = areas.detail {
            draw_detail(app, frame, detail, true);
        }
    }
    draw_status(app, frame, areas.status);
    match &app.mode {
        Mode::Confirm(_) => draw_confirm(app, frame),
        Mode::Merge(key, _) => draw_merge(app, frame, key),
        Mode::Help => draw_help(frame),
        Mode::Normal | Mode::Filter | Mode::Detail => {}
    }
}

fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

fn draw_tabs(app: &App, frame: &mut Frame<'_>, hits: &[Rect]) {
    if let Some(first) = hits.first().filter(|r| r.width == 0) {
        frame.render_widget(Span::styled("‹", dim()), Rect::new(first.x, first.y, 1, 1));
    }
    for ((i, tab), (hit, count)) in app
        .tabs
        .iter()
        .enumerate()
        .zip(hits.iter().zip(app.tab_counts()))
    {
        let style = if i == app.tab {
            Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            dim()
        };
        frame.render_widget(Span::styled(tab_label(tab, count), style), *hit);
    }
}

fn draw_list(app: &App, frame: &mut Frame<'_>, area: Rect, rows: &[Row]) {
    let Some(data) = &app.data else {
        let msg = if app.sync.in_flight {
            "loading…"
        } else {
            "no data yet, press r to sync"
        };
        frame.render_widget(
            Paragraph::new(msg)
                .style(dim())
                .alignment(Alignment::Center),
            area,
        );
        return;
    };
    let cursor = app.cursor_in(rows);
    let width = usize::from(area.width);
    let lines: Vec<Line<'_>> = rows
        .iter()
        .enumerate()
        .skip(app.scroll)
        .flat_map(|(i, row)| {
            let here = i == cursor && app.mode != Mode::Help;
            match app.density {
                Density::Compact => vec![compact_row(app, data, row, here, width)],
                Density::Comfy => comfy_row(app, data, row, here, width),
            }
        })
        .take(usize::from(area.height))
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

fn compact_row<'a>(app: &App, data: &'a Data, row: &Row, here: bool, width: usize) -> Line<'a> {
    let line = match row {
        Row::Header {
            section,
            count,
            collapsed,
        } => {
            let chevron = if *collapsed { "▸ " } else { "▾ " };
            let style = if *count == 0 {
                dim().add_modifier(Modifier::BOLD)
            } else {
                Style::new().bold()
            };
            Line::from(vec![
                Span::raw(chevron),
                Span::styled(section.title(), style),
                Span::styled(format!("  {count}"), dim()),
            ])
        }
        Row::Cr {
            key,
            depth,
            ghost,
            expandable,
            expanded,
            ..
        } => match data.get(key) {
            Some(cr) => cr_line(app, cr, *depth, *ghost, (*expandable, *expanded), width),
            None => Line::raw(""),
        },
    };
    if here {
        line.patch_style(Style::new().reversed())
    } else {
        line
    }
}

fn pill(text: &str, bg: Color) -> Span<'static> {
    let fg = if bg == Color::DarkGray {
        Color::Reset
    } else {
        Color::Black
    };
    Span::styled(format!(" {text} "), Style::new().bg(bg).fg(fg))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Ci,
    Review,
    Flag,
}

fn badges(cr: &ChangeRequest) -> Vec<(Slot, String, Color)> {
    let c = cr.checks;
    let mut out = Vec::with_capacity(3);
    match c.status() {
        CheckStatus::Passing => out.push((Slot::Ci, "ci ✓".to_owned(), Color::Green)),
        CheckStatus::Failing => out.push((Slot::Ci, format!("ci ✗{}", c.failed), Color::Red)),
        CheckStatus::Pending => out.push((Slot::Ci, format!("ci ◌{}", c.pending), Color::Yellow)),
        CheckStatus::None => {}
    }
    match cr.review {
        ReviewStatus::Approved => out.push((Slot::Review, "rv ✓".to_owned(), Color::Green)),
        ReviewStatus::ChangesRequested => out.push((Slot::Review, "rv ✗".to_owned(), Color::Red)),
        ReviewStatus::ReviewRequired => {
            out.push((Slot::Review, "rv ◌".to_owned(), Color::DarkGray));
        }
        ReviewStatus::NotRequired => {}
    }
    if cr.mergeable == Mergeability::Conflicting {
        out.push((Slot::Flag, "merge ✗".to_owned(), Color::Red));
    } else if cr.draft {
        out.push((Slot::Flag, "draft".to_owned(), Color::DarkGray));
    }
    out
}

const SLOTS: [(Slot, usize); 3] = [(Slot::Ci, 5), (Slot::Review, 4), (Slot::Flag, 7)];

fn badge_columns(cr: &ChangeRequest) -> Vec<Span<'static>> {
    let all = badges(cr);
    let mut spans = Vec::with_capacity(SLOTS.len().saturating_mul(2));
    for (slot, w) in SLOTS {
        spans.push(Span::raw(" "));
        match all.iter().find(|(s, _, _)| *s == slot) {
            Some((_, text, color)) => {
                let style = if *color == Color::DarkGray {
                    dim()
                } else {
                    Style::new().fg(*color)
                };
                spans.push(Span::styled(format!("{text:<w$}"), style));
            }
            None => spans.push(Span::raw(" ".repeat(w))),
        }
    }
    spans
}

fn width_of(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|s| s.content.chars().count()).sum()
}

fn comfy_row<'a>(app: &App, data: &'a Data, row: &Row, here: bool, width: usize) -> Vec<Line<'a>> {
    let bar = if here {
        Span::styled("▌", Style::new().fg(Color::Blue))
    } else {
        Span::raw(" ")
    };
    match row {
        Row::Header {
            section,
            count,
            collapsed,
        } => {
            let chevron = if *collapsed { "▸ " } else { "▾ " };
            let style = if *count == 0 {
                dim().add_modifier(Modifier::BOLD)
            } else {
                Style::new().bold()
            };
            vec![
                Line::from(vec![
                    bar,
                    Span::styled(chevron, dim()),
                    Span::styled(section.title(), style),
                    Span::raw("  "),
                    pill(&count.to_string(), Color::DarkGray),
                ]),
                Line::raw(""),
            ]
        }
        Row::Cr {
            key,
            depth,
            ghost,
            expandable,
            expanded,
            ..
        } => {
            let Some(cr) = data.get(key) else {
                return vec![Line::raw(""); 3];
            };
            let mut lines = comfy_card(app, cr, bar, *depth, (*expandable, *expanded), width);
            if *ghost {
                for line in &mut lines {
                    *line = line.clone().patch_style(dim());
                }
            }
            lines.push(Line::raw(""));
            lines
        }
    }
}

fn comfy_card<'a>(
    app: &App,
    cr: &'a ChangeRequest,
    bar: Span<'static>,
    depth: u16,
    (expandable, expanded): (bool, bool),
    width: usize,
) -> Vec<Line<'a>> {
    let marker = if app.selected.contains(&cr.key) {
        Span::styled("● ", Style::new().fg(Color::Yellow))
    } else {
        Span::raw("  ")
    };
    let indent = " ".repeat(usize::from(depth.saturating_mul(INDENT_W)));
    let branch = match (expandable, expanded, depth) {
        (true, true, _) => "▾ ",
        (true, false, _) => "▸ ",
        (false, _, 0) => "  ",
        (false, _, _) => "└ ",
    };
    let left = 1_usize
        .saturating_add(usize::from(MARKER_W))
        .saturating_add(indent.len())
        .saturating_add(2);

    let age = format!(" {}", short_duration(app.now.duration_since(cr.updated_at)));
    let room = width
        .saturating_sub(left)
        .saturating_sub(age.chars().count());
    let title = truncate(cr.title.as_str(), room);
    let pad = room.saturating_sub(title.chars().count());
    let top = Line::from(vec![
        bar.clone(),
        marker,
        Span::raw(indent.clone()),
        Span::styled(branch, dim()),
        Span::styled(title, Style::new().bold()),
        Span::raw(" ".repeat(pad)),
        Span::styled(age, dim()),
    ]);

    let (status, style) = page_view::headline(cr);
    let pills: Vec<Span<'static>> =
        vec![Span::styled(status, style.remove_modifier(Modifier::BOLD))];
    let meta_room = width
        .saturating_sub(left)
        .saturating_sub(width_of(&pills))
        .saturating_sub(1);
    let full = format!("{}#{}", cr.key.repo, cr.key.number);
    let short = format!("{}#{}", cr.key.repo.name, cr.key.number);
    let id = truncate(
        if full.chars().count() <= meta_room {
            &full
        } else {
            &short
        },
        meta_room,
    );
    let author = truncate(
        &format!(" · {}", cr.author),
        meta_room.saturating_sub(id.chars().count()),
    );
    let pad = meta_room
        .saturating_sub(id.chars().count())
        .saturating_sub(author.chars().count());
    let mut bottom = vec![
        bar,
        Span::raw("  "),
        Span::raw(indent),
        Span::raw("  "),
        Span::styled(id, Style::new().fg(Color::Blue)),
        Span::styled(author, dim()),
        Span::raw(" ".repeat(pad.saturating_add(1))),
    ];
    bottom.extend(pills);
    vec![top, Line::from(bottom)]
}

fn cr_line<'a>(
    app: &App,
    cr: &'a ChangeRequest,
    depth: u16,
    ghost: bool,
    (expandable, expanded): (bool, bool),
    width: usize,
) -> Line<'a> {
    let marker = if app.selected.contains(&cr.key) {
        Span::styled("● ", Style::new().fg(Color::Yellow))
    } else {
        Span::raw("  ")
    };
    let indent = " ".repeat(usize::from(depth.saturating_mul(INDENT_W)));
    let branch = match (expandable, expanded, depth) {
        (true, true, _) => "▾ ",
        (true, false, _) => "▸ ",
        (false, _, 0) => "  ",
        (false, _, _) => "└ ",
    };

    let status = badge_columns(cr);
    let age = short_duration(app.now.duration_since(cr.updated_at));
    let wide = width >= 80;
    let author = if wide {
        format!(" {:>12.12}", cr.author.as_str())
    } else {
        String::new()
    };
    let right_w = width_of(&status)
        .saturating_add(author.chars().count())
        .saturating_add(4);

    let fixed = usize::from(MARKER_W)
        .saturating_add(indent.len())
        .saturating_add(2);
    let id = truncate(
        &format!("{}#{}", cr.key.repo.name, cr.key.number),
        width
            .saturating_sub(fixed)
            .saturating_sub(right_w)
            .saturating_sub(1),
    );
    let room = width
        .saturating_sub(fixed)
        .saturating_sub(id.chars().count())
        .saturating_sub(1)
        .saturating_sub(right_w);
    let title: String = truncate(cr.title.as_str(), room);
    let pad = room.saturating_sub(title.chars().count());

    let mut spans = vec![
        marker,
        Span::raw(indent),
        Span::styled(branch, dim()),
        Span::styled(id, Style::new().fg(Color::Blue)),
        Span::raw(" "),
        Span::raw(title),
        Span::raw(" ".repeat(pad)),
    ];
    spans.extend(status);
    spans.push(Span::styled(author, dim()));
    spans.push(Span::styled(format!(" {age:>3}"), dim()));
    if ghost {
        for span in &mut spans {
            span.style = span.style.add_modifier(Modifier::DIM);
        }
    }
    Line::from(spans)
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    if max > 0 {
        out.push('…');
    }
    out
}

fn draw_detail(app: &App, frame: &mut Frame<'_>, area: Rect, border: bool) {
    let borders = if border { Borders::LEFT } else { Borders::NONE };
    let block = Block::new().borders(borders).border_style(dim());
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let Some(cr) = app.cursor_cr() else { return };
    let width = usize::from(inner.width.saturating_sub(4));
    let mut lines = page_view::meta_lines(app, cr, width);
    if let Some(detail) = page_view::current_detail(app, cr)
        && !detail.body.trim().is_empty()
    {
        lines.push(Line::raw(""));
        lines.extend(crate::markdown::render(&detail.body, width));
    }
    let inner = Rect {
        x: inner.x.saturating_add(2),
        width: inner.width.saturating_sub(4),
        ..inner
    };
    let top = app
        .preview_scroll
        .min(lines.len().saturating_sub(usize::from(inner.height)));
    let shown: Vec<Line<'static>> = lines.into_iter().skip(top).collect();
    frame.render_widget(Paragraph::new(shown), inner);
}

const NORMAL_HINTS: &[(&str, &str)] = &[
    ("j/k", "move"),
    ("h/l", "out/in"),
    ("[/]", "section"),
    ("1-9", "tab"),
    ("space", "select"),
    ("A", "approve"),
    ("/", "filter"),
    ("enter", "details"),
    ("p", "preview"),
    ("o", "GitHub"),
    ("r", "refresh"),
    ("z", "density"),
    ("?", "help"),
];
const FILTER_HINTS: &[(&str, &str)] = &[("enter", "keep"), ("esc", "clear"), ("^u", "erase")];
const CONFIRM_HINTS: &[(&str, &str)] = &[("y", "approve"), ("n", "cancel")];
const MERGE_HINTS: &[(&str, &str)] = &[("y", "merge"), ("n", "cancel")];
const HELP_HINTS: &[(&str, &str)] = &[("any key", "close")];
const OVERVIEW_HINTS: &[(&str, &str)] = &[
    ("j/k", "scroll"),
    ("tab", "next view"),
    ("e", "expand"),
    ("J/K", "next/prev PR"),
    ("o", "GitHub"),
    ("esc", "back"),
];
const CHECKS_HINTS: &[(&str, &str)] = &[
    ("j/k", "move"),
    ("enter", "open check"),
    ("tab", "overview"),
    ("J/K", "next/prev PR"),
    ("esc", "back"),
];
const FILES_HINTS: &[(&str, &str)] = &[
    ("j/k", "move"),
    ("v", "select"),
    ("c", "comment"),
    ("m", "viewed"),
    ("n", "note"),
    ("S", "submit"),
    ("[/]", "file"),
    ("R/T", "reply/resolve"),
    ("x", "delete draft"),
    ("X", "export"),
    ("d", "engine"),
    ("s", "split"),
    ("L", "language"),
    ("esc", "back"),
];
const INPUT_HINTS: &[(&str, &str)] = &[("^s", "save"), ("^e", "$EDITOR"), ("esc", "cancel")];
const VERDICT_HINTS: &[(&str, &str)] = &[
    ("a", "approve"),
    ("r", "request changes"),
    ("c", "comment"),
    ("esc", "cancel"),
];

fn hint_spans(app: &App, room: usize) -> Vec<Span<'static>> {
    let hints = match app.mode {
        Mode::Normal => NORMAL_HINTS,
        Mode::Filter => FILTER_HINTS,
        Mode::Confirm(_) => CONFIRM_HINTS,
        Mode::Merge(..) => MERGE_HINTS,
        Mode::Help => HELP_HINTS,
        Mode::Detail if app.page.input.is_some() => INPUT_HINTS,
        Mode::Detail if app.page.picking_verdict => VERDICT_HINTS,
        Mode::Detail => match app.page.tab {
            PageTab::Overview => OVERVIEW_HINTS,
            PageTab::Checks => CHECKS_HINTS,
            PageTab::Files => FILES_HINTS,
        },
    };
    let mut spans = Vec::with_capacity(hints.len().saturating_mul(3));
    let mut used = 0_usize;
    for (key, what) in hints {
        let w = key
            .chars()
            .count()
            .saturating_add(what.chars().count())
            .saturating_add(1);
        if used.saturating_add(w) > room {
            break;
        }
        used = used.saturating_add(w).saturating_add(2);
        spans.push(Span::styled(*key, Style::new().fg(Color::Cyan)));
        spans.push(Span::styled(format!(" {what}"), dim()));
        spans.push(Span::raw("  "));
    }
    spans
}

fn status_left(app: &App, area: Rect) -> Vec<Span<'_>> {
    let mut left: Vec<Span<'_>> = Vec::new();
    match &app.mode {
        Mode::Filter => {
            left.push(Span::styled("/", Style::new().fg(Color::Cyan)));
            left.push(Span::raw(app.filter.as_str()));
            left.push(Span::styled("▏", Style::new().fg(Color::Cyan)));
        }
        Mode::Detail
            if app
                .page
                .input
                .as_ref()
                .is_some_and(|i| matches!(i.purpose, crate::page::Purpose::Lang(..))) =>
        {
            if let Some(input) = &app.page.input {
                left.push(Span::styled(
                    format!("{}: ", input.purpose.label()),
                    Style::new().fg(Color::Cyan),
                ));
                let shown = input.editor.text();
                let room = usize::from(area.width)
                    .saturating_sub(input.purpose.label().len())
                    .saturating_sub(24);
                let skip = shown.chars().count().saturating_sub(room);
                left.push(Span::raw(shown.chars().skip(skip).collect::<String>()));
                left.push(Span::styled("▏", Style::new().fg(Color::Cyan)));
            }
        }
        Mode::Detail if app.page.picking_verdict => {
            left.push(Span::styled(
                "submit review as: ",
                Style::new().fg(Color::Cyan),
            ));
        }
        Mode::Normal | Mode::Confirm(_) | Mode::Merge(..) | Mode::Help | Mode::Detail => {
            if !app.filter.is_empty() {
                left.push(Span::styled(
                    format!("/{}  ", app.filter),
                    Style::new().fg(Color::Cyan),
                ));
            }
            if !app.selected.is_empty() {
                left.push(Span::styled(
                    format!("{} selected  ", app.selected.len()),
                    Style::new().fg(Color::Yellow),
                ));
            }
            if let Some(cr) = app.cursor_cr().filter(|_| app.mode == Mode::Detail) {
                let (pending, notes) = crate::review::draft_counts(app, &cr.key);
                if pending > 0 || notes > 0 {
                    left.push(Span::styled(
                        format!("{pending} pending · {notes} notes  "),
                        Style::new().fg(Color::Magenta),
                    ));
                }
            }
            if let Some(flash) = &app.flash {
                let style = if flash.error {
                    Style::new().fg(Color::Red)
                } else {
                    Style::new()
                };
                left.push(Span::styled(flash.text.as_str(), style));
            }
        }
    }

    left
}

fn draw_status(app: &App, frame: &mut Frame<'_>, area: Rect) {
    let mut left = status_left(app, area);
    let mut right: Vec<Span<'_>> = Vec::new();
    if let Some(err) = &app.sync.error {
        let mut text = format!("sync failed: {}", truncate(err, 40));
        if let Some(until) = app.sync.backoff_until.filter(|t| app.now < *t) {
            let _ = write!(
                text,
                ", retry in {}",
                short_duration(until.duration_since(app.now))
            );
        }
        right.push(Span::styled(text, Style::new().fg(Color::Red)));
        right.push(Span::styled(" · ", dim()));
    }
    let synced = if app.sync.in_flight {
        "syncing…".to_owned()
    } else {
        app.sync.last_ok.map_or_else(
            || "never synced".to_owned(),
            |t| format!("synced {} ago", short_duration(app.now.duration_since(t))),
        )
    };
    right.push(Span::styled(synced, dim()));
    if let Some(b) = app.sync.budget {
        let style = if b.is_low() {
            Style::new().fg(Color::Yellow)
        } else {
            dim()
        };
        right.push(Span::styled(" · ", dim()));
        right.push(Span::styled(format!("{}/{}", b.remaining, b.limit), style));
    }
    if !app.config.key_hints {
        right.push(Span::styled("  ? help", dim()));
    }

    if app.config.key_hints {
        let room = usize::from(area.width)
            .saturating_sub(width_of(&left))
            .saturating_sub(width_of(&right))
            .saturating_sub(2);
        if !left.is_empty() {
            left.push(Span::raw("  "));
        }
        left.extend(hint_spans(app, room));
    }
    frame.render_widget(Paragraph::new(Line::from(left)), area);
    frame.render_widget(
        Paragraph::new(Line::from(right)).alignment(Alignment::Right),
        area,
    );
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(
        area.x.saturating_add(area.width.saturating_sub(w) / 2),
        area.y.saturating_add(area.height.saturating_sub(h) / 2),
        w,
        h,
    )
}

fn draw_editor(frame: &mut Frame<'_>, input: &crate::page::Input) {
    use crate::editor::Mode as EdMode;
    let screen = frame.area();
    let w = screen.width.saturating_sub(8).min(100);
    let h = screen.height.saturating_sub(6).min(20);
    let area = centered(screen, w, h);
    frame.render_widget(Clear, area);
    let ed = &input.editor;
    let mode = match (ed.vim(), ed.mode) {
        (true, EdMode::Insert) => " · insert",
        (true, EdMode::Normal) => " · normal",
        (false, _) => "",
    };
    let block = Block::bordered()
        .border_style(Style::new().fg(Color::Cyan))
        .padding(ratatui::widgets::Padding::horizontal(1))
        .title(format!(" {}{mode} ", input.purpose.label()));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut lines: Vec<Line<'_>> = Vec::new();
    if let crate::page::Purpose::Comment(t, _) = &input.purpose {
        for code in t.code.iter().take(4) {
            lines.push(Line::styled(format!("  {code}"), dim()));
        }
        if t.code.len() > 4 {
            lines.push(Line::styled(
                format!("  … {} more lines", t.code.len().saturating_sub(4)),
                dim(),
            ));
        }
        lines.push(Line::styled("─".repeat(usize::from(inner.width)), dim()));
    }
    let top = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    let text_w = usize::from(inner.width.max(1));
    let (row, col) = ed.cursor();
    let mut cursor = (0_u16, 0_u16);
    let mut shown: Vec<Line<'_>> = Vec::new();
    for (r, line) in ed.lines().iter().enumerate() {
        let chars: Vec<char> = line.chars().collect();
        let chunks: Vec<String> = if chars.is_empty() {
            vec![String::new()]
        } else {
            chars.chunks(text_w).map(|c| c.iter().collect()).collect()
        };
        if r == row {
            let at = shown
                .len()
                .saturating_add(col.checked_div(text_w).unwrap_or(0));
            cursor = (
                u16::try_from(col.checked_rem(text_w).unwrap_or(0)).unwrap_or(0),
                u16::try_from(at).unwrap_or(0),
            );
        }
        shown.extend(chunks.into_iter().map(Line::raw));
    }
    let room = usize::from(inner.height.saturating_sub(top).saturating_sub(2));
    let skip = usize::from(cursor.1).saturating_sub(room.saturating_sub(1));
    lines.extend(shown.into_iter().skip(skip).take(room));
    let hint = match (ed.vim(), ed.mode) {
        (true, EdMode::Normal) => "enter save · i insert · esc cancel",
        (true, EdMode::Insert) => "ctrl-s save · esc normal · ctrl-g suggestion · ctrl-e $EDITOR",
        (false, _) => "ctrl-s save · esc cancel · ctrl-g suggestion · ctrl-e $EDITOR",
    };
    frame.render_widget(Paragraph::new(lines), inner);
    let hint_area = Rect {
        y: inner.y.saturating_add(inner.height.saturating_sub(1)),
        height: 1,
        ..inner
    };
    frame.render_widget(Paragraph::new(Line::styled(hint, dim())), hint_area);
    let skip = u16::try_from(skip).unwrap_or(0);
    frame.set_cursor_position((
        inner.x.saturating_add(cursor.0),
        inner
            .y
            .saturating_add(top)
            .saturating_add(cursor.1.saturating_sub(skip)),
    ));
}

fn draw_merge(app: &App, frame: &mut Frame<'_>, key: &crate::domain::CrKey) {
    let Some(cr) = app.data.as_ref().and_then(|d| d.get(key)) else {
        return;
    };
    let lines = vec![
        Line::from(Span::styled(
            format!("Merge into {}?", cr.base_ref),
            Style::new().bold(),
        )),
        Line::raw(""),
        Line::from(vec![
            Span::styled(cr.key.to_string(), Style::new().fg(Color::Blue)),
            Span::raw(format!("  {}", cr.title.as_str())),
        ]),
        Line::styled(
            format!(
                "at {} · joins the merge queue if the branch has one",
                cr.head_sha.short()
            ),
            dim(),
        ),
        Line::raw(""),
        Line::from(vec![
            Span::styled("y", Style::new().fg(Color::Green).bold()),
            Span::raw(" merge   "),
            Span::styled("n", Style::new().fg(Color::Red).bold()),
            Span::raw(" cancel"),
        ]),
    ];
    let h = u16::try_from(lines.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let area = centered(frame.area(), 90, h);
    frame.render_widget(Clear, area);
    let block = Block::bordered().border_style(dim()).title(" merge ");
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_confirm(app: &App, frame: &mut Frame<'_>) {
    let Mode::Confirm(plan) = &app.mode else {
        return;
    };
    let Some(data) = &app.data else { return };
    let mut lines = vec![Line::from(Span::styled(
        format!(
            "Approve {} pull request{}?",
            plan.approve.len(),
            if plan.approve.len() == 1 { "" } else { "s" }
        ),
        Style::new().bold(),
    ))];
    lines.push(Line::raw(""));
    for key in &plan.approve {
        let title = data.get(key).map_or("", |cr| cr.title.as_str());
        lines.push(Line::from(vec![
            Span::styled("  ✓ ", Style::new().fg(Color::Green)),
            Span::styled(key.to_string(), Style::new().fg(Color::Blue)),
            Span::raw(format!("  {title}")),
        ]));
    }
    if !plan.skipped.is_empty() {
        lines.push(Line::raw(""));
        for (key, why) in &plan.skipped {
            lines.push(Line::styled(format!("  – {key}  skipped: {why}"), dim()));
        }
    }
    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled("y", Style::new().fg(Color::Green).bold()),
        Span::raw(" approve   "),
        Span::styled("n", Style::new().fg(Color::Red).bold()),
        Span::raw(" cancel"),
    ]));
    let h = u16::try_from(lines.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let area = centered(frame.area(), 90, h);
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .border_style(dim())
        .title(" bulk approve ");
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

const HELP: &[(&str, &str)] = &[
    ("j k ↑ ↓", "move"),
    ("g G", "top, bottom"),
    ("^d ^u", "half page"),
    ("[ ]", "previous, next section"),
    ("Tab S-Tab", "next, previous scope"),
    ("h l ← →", "step out, step in (folds, opens details)"),
    ("- =", "collapse, expand all sections"),
    ("1-9", "jump to tab"),
    ("Enter", "details (header: fold)"),
    ("o", "open on GitHub"),
    ("Space", "select (header: fold)"),
    ("a", "select everything shown"),
    ("A", "approve selection or cursor"),
    ("M", "merge, or join the merge queue"),
    ("p", "show, hide the preview"),
    ("{ }", "scroll the preview"),
    ("/", "filter, Esc clears"),
    ("Esc", "clear selection, then filter"),
    ("r", "refresh"),
    ("z", "cards / compact rows"),
    ("q", "quit"),
];

const LEGEND: &[(&str, Color, &str)] = &[
    ("ci ✓", Color::Green, "checks pass"),
    ("ci ✗3", Color::Red, "3 checks fail"),
    ("ci ◌2", Color::Yellow, "2 checks running"),
    ("rv ✓", Color::Green, "approved"),
    ("rv ✗", Color::Red, "changes requested"),
    ("rv ◌", Color::DarkGray, "waiting for review"),
    ("merge ✗", Color::Red, "conflicts with base"),
    ("draft", Color::DarkGray, "draft"),
];

fn draw_help(frame: &mut Frame<'_>) {
    let keys: Vec<Line<'_>> = HELP
        .iter()
        .map(|(k, what)| {
            Line::from(vec![
                Span::styled(format!(" {k:<11}"), Style::new().fg(Color::Cyan)),
                Span::raw(*what),
            ])
        })
        .collect();
    let legend: Vec<Line<'_>> = LEGEND
        .iter()
        .map(|(badge, color, what)| {
            let style = if *color == Color::DarkGray {
                dim()
            } else {
                Style::new().fg(*color)
            };
            Line::from(vec![
                Span::styled(format!(" {badge:<9}"), style),
                Span::raw(*what),
            ])
        })
        .collect();
    let h = u16::try_from(keys.len().max(legend.len()))
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let area = centered(frame.area(), 92, h);
    frame.render_widget(Clear, area);
    let block = Block::bordered().border_style(dim()).title(" keys ");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [left, right] =
        Layout::horizontal([Constraint::Length(58), Constraint::Fill(1)]).areas(inner);
    frame.render_widget(Paragraph::new(keys), left);
    frame.render_widget(Paragraph::new(legend), right);
}
