use std::collections::HashMap;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::{App, short_duration};
use crate::diff::{Kind, Row};
use crate::domain::{
    ChangeRequest, ChangedFile, Check, CheckState, Comment, CrDetail, DraftComment, DraftKind,
    FileStatus, Mergeability, ReviewState, ReviewStatus, ReviewThread, Side, ThreadId, Viewed,
};
use crate::markdown;
use crate::page::{DiffJob, DiffKey, ImageKey, PageTab};
use crate::text::{Wrap, spans_width, truncate, wrap_prefixed};

const FILES_MIN_WIDTH: u16 = 100;
const GUTTER_W: usize = 11;

fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageAreas {
    pub files: Option<Rect>,
    pub body: Rect,
}

#[must_use]
pub fn page_areas(body: Rect, tab: PageTab) -> PageAreas {
    if tab != PageTab::Files {
        return PageAreas {
            files: None,
            body: reading_column(body),
        };
    }
    if body.width < FILES_MIN_WIDTH {
        return PageAreas { files: None, body };
    }
    let list_w = (body.width / 3).min(44);
    let [files, _, body] = Layout::horizontal([
        Constraint::Length(list_w),
        Constraint::Length(1),
        Constraint::Fill(1),
    ])
    .areas(body);
    PageAreas {
        files: Some(files),
        body,
    }
}

const READ_MAX: u16 = 100;

fn reading_column(area: Rect) -> Rect {
    let width = area.width.saturating_sub(4).min(READ_MAX);
    let x = area.x.saturating_add(area.width.saturating_sub(width) / 2);
    Rect { x, width, ..area }
}

#[must_use]
pub fn sorted_checks(detail: &CrDetail) -> Vec<&Check> {
    let rank = |s: CheckState| match s {
        CheckState::Fail => 0,
        CheckState::Pending => 1,
        CheckState::Pass => 2,
        CheckState::Skip => 3,
    };
    let mut checks: Vec<&Check> = detail.checks.iter().collect();
    checks.sort_by(|a, b| {
        rank(a.state)
            .cmp(&rank(b.state))
            .then_with(|| a.name.cmp(&b.name))
    });
    checks
}

#[must_use]
pub fn current_files<'a>(app: &'a App, cr: &ChangeRequest) -> Option<&'a [ChangedFile]> {
    app.store
        .files
        .get(&cr.key)
        .and_then(|r| r.current(&cr.head_sha))
        .map(Vec::as_slice)
}

#[must_use]
pub fn current_detail<'a>(app: &'a App, cr: &ChangeRequest) -> Option<&'a CrDetail> {
    app.store
        .details
        .get(&cr.key)
        .and_then(|r| r.value.as_ref())
}

#[must_use]
pub fn language<'a>(app: &'a App, cr: &ChangeRequest, file: &ChangedFile) -> Option<&'a str> {
    app.page
        .langs
        .get(&(cr.key.clone(), file.path.clone()))
        .map(String::as_str)
        .or_else(|| app.config.language_for(file.path.as_str()))
}

pub fn diff_job(
    app: &App,
    cr: &ChangeRequest,
    index: usize,
    width: u16,
) -> Result<DiffJob, &'static str> {
    let files = current_files(app, cr).ok_or("loading files…")?;
    let file = files.get(index).ok_or("no files changed")?;
    let engine = app.page.engine;
    if file.patch.is_none() && engine != crate::diff::Engine::Difft {
        return Err("GitHub sent no patch for this file (binary or too large). Press d for difft.");
    }
    Ok(DiffJob {
        key: DiffKey {
            cr: cr.key.clone(),
            head: cr.head_sha.clone(),
            path: file.path.clone(),
            engine,
            split: app.page.split && engine != crate::diff::Engine::Native,
            lang: language(app, cr, file).map(str::to_owned),
            width: if engine.fixed_width() { width } else { 0 },
        },
        file: file.clone(),
        base: cr.base_ref.clone(),
        clone: app
            .config
            .clone_of(&cr.key.repo.to_string())
            .map(Into::into),
    })
}

#[must_use]
pub fn body_lines(app: &App, cr: &ChangeRequest, body: Rect) -> Vec<Line<'static>> {
    page_body(app, cr, body).lines
}

#[must_use]
pub fn page_body(app: &App, cr: &ChangeRequest, body: Rect) -> Body {
    let width = usize::from(body.width);
    match app.page.tab {
        PageTab::Overview => overview(app, cr, body.width),
        PageTab::Checks => Body {
            lines: checks(app, cr, width),
            ..Body::default()
        },
        PageTab::Files => files_body(app, cr, body.width),
    }
}

pub fn meta_lines(app: &App, cr: &ChangeRequest, width: usize) -> Vec<Line<'static>> {
    let title = [Span::styled(
        cr.title.as_str().to_owned(),
        Style::new().bold(),
    )];
    let mut lines = wrap_prefixed(&title, width, &[], &[], Wrap::Words);
    let byline = vec![
        Span::styled(format!("{} · ", cr.key), dim()),
        Span::raw(cr.author.as_str().to_owned()),
        Span::styled(
            format!(
                " · updated {} ago · {} ← {} {}",
                short_duration(app.now.duration_since(cr.updated_at)),
                cr.base_ref,
                cr.head_ref,
                cr.head_sha.short()
            ),
            dim(),
        ),
    ];
    lines.extend(wrap_prefixed(&byline, width, &[], &[], Wrap::Words));
    lines.push(Line::raw(""));
    let (text, style) = headline(cr);
    lines.push(Line::from(Span::styled(text, style)));
    let facts = [Span::styled(facts(app, cr), dim())];
    lines.extend(wrap_prefixed(&facts, width, &[], &[], Wrap::Words));
    lines
}

pub fn headline(cr: &ChangeRequest) -> (String, Style) {
    let (red, yellow, green) = (
        Style::new().fg(Color::Red).bold(),
        Style::new().fg(Color::Yellow).bold(),
        Style::new().fg(Color::Green).bold(),
    );
    let c = cr.checks;
    let plural = |n: u32, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    if cr.draft {
        ("Draft".into(), Style::new().bold())
    } else if cr.mergeable == Mergeability::Conflicting {
        (format!("Conflicts with {}", cr.base_ref), red)
    } else if c.failed > 0 {
        (
            format!("{} failing", plural(c.failed, "check", "checks")),
            red,
        )
    } else if cr.review == ReviewStatus::ChangesRequested {
        ("Changes requested".into(), red)
    } else if c.pending > 0 {
        (
            format!("{} running", plural(c.pending, "check", "checks")),
            yellow,
        )
    } else if cr.review == ReviewStatus::ReviewRequired {
        ("Waiting for review".into(), yellow)
    } else if cr.can_merge && cr.mergeable == Mergeability::Clean {
        ("Ready to merge".into(), green)
    } else {
        ("Open".into(), Style::new().bold())
    }
}

fn facts(app: &App, cr: &ChangeRequest) -> String {
    let c = cr.checks;
    let mut out = Vec::new();
    if c.failed == 0 && c.pending == 0 {
        out.push(if c.passed > 0 {
            format!("checks passed ({})", c.passed)
        } else {
            "no checks".to_owned()
        });
    }
    match cr.review {
        ReviewStatus::Approved => out.push("approved".to_owned()),
        ReviewStatus::NotRequired => out.push("review optional".to_owned()),
        ReviewStatus::ChangesRequested | ReviewStatus::ReviewRequired => {}
    }
    if let Some(d) = current_detail(app, cr) {
        match d.threads.iter().filter(|t| !t.resolved).count() {
            0 => {}
            1 => out.push("1 open thread".to_owned()),
            n => out.push(format!("{n} open threads")),
        }
    }
    out.push(format!(
        "+{} −{} in {} {}",
        cr.size.additions,
        cr.size.deletions,
        cr.size.files,
        if cr.size.files == 1 { "file" } else { "files" }
    ));
    out.join(" · ")
}

fn rule(title: &str, width: usize) -> Line<'static> {
    let head = format!("── {title} ");
    let fill = width.saturating_sub(crate::text::width(&head));
    Line::from(vec![
        Span::styled(
            head,
            Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ),
        Span::styled("─".repeat(fill), dim()),
    ])
}

fn status_line(app: &App, cr: &ChangeRequest, what: &str) -> Option<Line<'static>> {
    let slot = app.store.details.get(&cr.key);
    match slot {
        Some(r) if r.value.is_some() => None,
        Some(r) if r.error.is_some() => Some(Line::from(Span::styled(
            format!(
                "could not load {what}: {}",
                r.error.as_deref().unwrap_or_default()
            ),
            Style::new().fg(Color::Red),
        ))),
        Some(_) | None => Some(Line::from(Span::styled(format!("loading {what}…"), dim()))),
    }
}

enum Entry<'a> {
    Comment(&'a Comment),
    Review(&'a crate::domain::Review),
    Thread(&'a ReviewThread),
}

const DESCRIPTION_OVER: usize = 16;
const DESCRIPTION_TO: usize = 10;

fn overview(app: &App, cr: &ChangeRequest, cols: u16) -> Body {
    let width = usize::from(cols);
    let mut images = Vec::new();
    let mut lines = vec![Line::raw("")];
    lines.extend(meta_lines(app, cr, width));
    lines.push(Line::raw(""));
    lines.push(rule("Description", width));
    lines.push(Line::raw(""));
    let Some(detail) = current_detail(app, cr) else {
        lines.extend(status_line(app, cr, "description"));
        return Body {
            lines,
            ..Body::default()
        };
    };
    if detail.body.trim().is_empty() {
        lines.push(Line::from(Span::styled("No description.", dim())));
    } else {
        let key = |index| ImageKey {
            cr: cr.key.clone(),
            index,
            width: cols,
        };
        let rows = |index| {
            app.store
                .images
                .get(&key(index))
                .and_then(|r| r.value.as_ref())
                .map(|s| s.rows)
        };
        let mut rendered = markdown::render_with(&detail.body, width, &rows);
        let total = rendered.lines.len();
        let fold = !app.page.expanded && total > DESCRIPTION_OVER;
        if fold {
            rendered.lines.truncate(DESCRIPTION_TO);
        }
        let offset = lines.len();
        images.extend(
            rendered
                .images
                .into_iter()
                .filter(|(line, _)| !fold || *line < DESCRIPTION_TO)
                .map(|(line, index)| (offset.saturating_add(line), key(index))),
        );
        lines.extend(rendered.lines);
        if fold {
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                format!(
                    "… {} more lines · e expands",
                    total.saturating_sub(DESCRIPTION_TO)
                ),
                dim(),
            ));
        }
    }
    activity(app, detail, width, &mut lines);
    Body {
        lines,
        images,
        ..Body::default()
    }
}

fn activity(app: &App, detail: &CrDetail, width: usize, lines: &mut Vec<Line<'static>>) {
    let mut entries: Vec<(jiff::Timestamp, Entry<'_>)> = detail
        .comments
        .iter()
        .map(|c| (c.created_at, Entry::Comment(c)))
        .collect();
    entries.extend(detail.reviews.iter().filter_map(|r| {
        let worth = !r.body.trim().is_empty()
            || matches!(
                r.state,
                ReviewState::Approved | ReviewState::ChangesRequested
            );
        worth.then_some((r.submitted_at?, Entry::Review(r)))
    }));
    entries.extend(detail.threads.iter().filter_map(|t| {
        let last = t.comments.iter().map(|c| c.created_at).max()?;
        Some((last, Entry::Thread(t)))
    }));
    entries.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
    lines.push(Line::raw(""));
    lines.push(rule(
        &format!("Activity · newest first · {}", entries.len()),
        width,
    ));
    if entries.is_empty() {
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled("No comments yet.", dim())));
    }
    for (at, entry) in entries {
        lines.push(Line::raw(""));
        let (author, body, badge) = match entry {
            Entry::Comment(c) => (c.author.as_ref(), c.body.as_str(), None),
            Entry::Review(r) => (r.author.as_ref(), r.body.as_str(), Some(r.state)),
            Entry::Thread(t) => {
                lines.extend(thread_entry(app, t, width));
                continue;
            }
        };
        let mut head = vec![
            Span::styled(
                author.map_or("ghost", |a| a.as_str()).to_owned(),
                Style::new().add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" · {} ago", short_duration(app.now.duration_since(at))),
                dim(),
            ),
        ];
        match badge {
            Some(ReviewState::Approved) => {
                head.push(Span::styled("   ✓ approved", Style::new().fg(Color::Green)));
            }
            Some(ReviewState::ChangesRequested) => {
                head.push(Span::styled(
                    "   ✗ requested changes",
                    Style::new().fg(Color::Red),
                ));
            }
            Some(ReviewState::Commented | ReviewState::Dismissed | ReviewState::Pending) | None => {
            }
        }
        lines.push(Line::from(head));
        lines.extend(card(body, width, app.page.expanded));
    }
}

const FOLD_OVER: usize = 12;
const FOLD_TO: usize = 6;

fn card(body: &str, width: usize, expanded: bool) -> Vec<Line<'static>> {
    let bar = || Span::styled("│ ", dim());
    let mut rendered = markdown::render(body, width.saturating_sub(2));
    let hidden = rendered.len().saturating_sub(FOLD_TO);
    let fold = !expanded && rendered.len() > FOLD_OVER;
    if fold {
        rendered.truncate(FOLD_TO);
    }
    let mut out: Vec<Line<'static>> = rendered
        .into_iter()
        .map(|line| {
            let mut spans = vec![bar()];
            spans.extend(line.spans);
            Line::from(spans)
        })
        .collect();
    if fold {
        out.push(Line::from(vec![
            bar(),
            Span::styled(format!("… {hidden} more lines · e expands"), dim()),
        ]));
    }
    out
}

fn thread_entry(app: &App, t: &ReviewThread, width: usize) -> Vec<Line<'static>> {
    let place = t.line.map_or_else(
        || t.path.as_str().to_owned(),
        |l| format!("{}:{l}", t.path.as_str()),
    );
    let author = |c: &Comment| c.author.as_ref().map_or("ghost", |a| a.as_str()).to_owned();
    let ago = |c: &Comment| {
        format!(
            " · {} ago",
            short_duration(app.now.duration_since(c.created_at))
        )
    };
    if t.resolved {
        let who = t.comments.first().map_or_else(String::new, author);
        return vec![Line::styled(
            truncate(&format!("✓ resolved thread on {place} · {who}"), width),
            dim(),
        )];
    }
    let mut head = vec![
        Span::styled("◆ ", Style::new().fg(Color::Yellow)),
        Span::styled(place, Style::new().fg(Color::Cyan)),
    ];
    if t.outdated {
        head.push(Span::styled(" · outdated", dim()));
    }
    let mut lines = wrap_prefixed(&head, width, &[], &[Span::raw("  ")], Wrap::Chars);
    for (i, c) in t.comments.iter().enumerate() {
        let (lead, name) = if i == 0 { ("", "") } else { ("  ", "↳ ") };
        lines.push(Line::from(vec![
            Span::styled("│ ", dim()),
            Span::raw(lead),
            Span::styled(name, Style::new().fg(Color::Yellow)),
            Span::styled(author(c), Style::new().add_modifier(Modifier::BOLD)),
            Span::styled(ago(c), dim()),
        ]));
        for line in card(&c.body, width.saturating_sub(lead.len()), app.page.expanded) {
            let mut spans = vec![Span::raw(lead)];
            spans.extend(line.spans);
            lines.push(Line::from(spans));
        }
    }
    lines
}

fn check_glyph(state: CheckState) -> Span<'static> {
    match state {
        CheckState::Pass => Span::styled("✓", Style::new().fg(Color::Green)),
        CheckState::Fail => Span::styled("✗", Style::new().fg(Color::Red)),
        CheckState::Pending => Span::styled("◌", Style::new().fg(Color::Yellow)),
        CheckState::Skip => Span::styled("–", dim()),
    }
}

const CHECK_GROUPS: [(CheckState, &str, Color); 4] = [
    (CheckState::Fail, "Failing", Color::Red),
    (CheckState::Pending, "Running", Color::Yellow),
    (CheckState::Pass, "Passed", Color::Green),
    (CheckState::Skip, "Skipped", Color::DarkGray),
];

const CHECKS_TOP: usize = 2;

#[must_use]
pub fn check_line(detail: &CrDetail, index: usize) -> usize {
    let checks = sorted_checks(detail);
    let mut line = CHECKS_TOP;
    let mut seen = 0_usize;
    for (state, _, _) in CHECK_GROUPS {
        let n = checks.iter().filter(|c| c.state == state).count();
        if n == 0 {
            continue;
        }
        line = line.saturating_add(1);
        if index < seen.saturating_add(n) {
            return line.saturating_add(index.saturating_sub(seen));
        }
        seen = seen.saturating_add(n);
        line = line.saturating_add(n).saturating_add(1);
    }
    line
}

fn checks(app: &App, cr: &ChangeRequest, width: usize) -> Vec<Line<'static>> {
    let Some(detail) = current_detail(app, cr) else {
        return status_line(app, cr, "checks").into_iter().collect();
    };
    let checks = sorted_checks(detail);
    if checks.is_empty() {
        return vec![Line::from(Span::styled("No checks reported.", dim()))];
    }
    let count = |state| checks.iter().filter(|c| c.state == state).count();
    let summary: Vec<String> = CHECK_GROUPS
        .iter()
        .filter(|(s, _, _)| count(*s) > 0)
        .map(|(s, name, _)| format!("{} {}", count(*s), name.to_lowercase()))
        .collect();
    let mut lines = vec![
        Line::styled(
            format!(
                "{} checks · {} · enter opens the run",
                checks.len(),
                summary.join(" · ")
            ),
            dim(),
        ),
        Line::raw(""),
    ];
    let mut index = 0_usize;
    for (state, name, color) in CHECK_GROUPS {
        let group: Vec<&&Check> = checks.iter().filter(|c| c.state == state).collect();
        if group.is_empty() {
            continue;
        }
        lines.push(Line::from(vec![
            Span::styled(name, Style::new().fg(color).add_modifier(Modifier::BOLD)),
            Span::styled(format!(" · {}", group.len()), dim()),
        ]));
        for c in group {
            let selected = index == app.page.check;
            index = index.saturating_add(1);
            let bar = if selected {
                Span::styled("▌", Style::new().fg(Color::Blue))
            } else {
                Span::raw(" ")
            };
            let link = if c.url.is_some() { " ↗" } else { "" };
            let name = truncate(&c.name, width.saturating_sub(6));
            let style = match (selected, state) {
                (true, _) => Style::new().add_modifier(Modifier::BOLD),
                (false, CheckState::Pass | CheckState::Skip) => dim(),
                (false, CheckState::Fail | CheckState::Pending) => Style::new(),
            };
            lines.push(Line::from(vec![
                bar,
                Span::raw(" "),
                check_glyph(c.state),
                Span::raw(" "),
                Span::styled(name, style),
                Span::styled(link, dim()),
            ]));
        }
        lines.push(Line::raw(""));
    }
    lines
}

fn status_glyph(status: FileStatus) -> Span<'static> {
    match status {
        FileStatus::Added | FileStatus::Copied => Span::styled("A", Style::new().fg(Color::Green)),
        FileStatus::Removed => Span::styled("D", Style::new().fg(Color::Red)),
        FileStatus::Renamed => Span::styled("R", Style::new().fg(Color::Blue)),
        FileStatus::Modified | FileStatus::Changed | FileStatus::Unchanged => {
            Span::styled("M", Style::new().fg(Color::Yellow))
        }
    }
}

fn threads_by_file<'a>(
    app: &'a App,
    cr: &ChangeRequest,
) -> HashMap<&'a str, Vec<&'a ReviewThread>> {
    let mut map: HashMap<&str, Vec<&ReviewThread>> = HashMap::new();
    if let Some(d) = current_detail(app, cr) {
        for t in &d.threads {
            map.entry(t.path.as_str()).or_default().push(t);
        }
    }
    map
}

#[must_use]
pub fn file_list(app: &App, cr: &ChangeRequest, area: Rect) -> Vec<Line<'static>> {
    let Some(files) = current_files(app, cr) else {
        return vec![Line::from(Span::styled("loading files…", dim()))];
    };
    let threads = threads_by_file(app, cr);
    let width = usize::from(area.width);
    files
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let open = threads
                .get(f.path.as_str())
                .map_or(0, |ts| ts.iter().filter(|t| !t.resolved).count());
            let stat = format!(" +{} −{}", f.additions, f.deletions);
            let seen = viewed(app, cr, f);
            let note = if open > 0 {
                format!(" ◆{open}")
            } else if seen == Some(Viewed::Viewed) {
                " ✓".to_owned()
            } else if seen == Some(Viewed::Changed) {
                " •".to_owned()
            } else {
                String::new()
            };
            let room = width
                .saturating_sub(4)
                .saturating_sub(crate::text::width(&stat))
                .saturating_sub(crate::text::width(&note));
            let path = tail(f.path.as_str(), room);
            let pad = room.saturating_sub(crate::text::width(&path));
            let selected = i == app.page.file;
            let bar = if selected {
                Span::styled("▌", Style::new().fg(Color::Blue))
            } else {
                Span::raw(" ")
            };
            let style = if selected {
                Style::new().add_modifier(Modifier::BOLD)
            } else if seen == Some(Viewed::Viewed) {
                dim()
            } else {
                Style::new()
            };
            Line::from(vec![
                bar,
                status_glyph(f.status),
                Span::raw(" "),
                Span::styled(path, style),
                Span::raw(" ".repeat(pad)),
                Span::styled(note, Style::new().fg(Color::Yellow)),
                Span::styled(stat, dim()),
            ])
        })
        .collect()
}

fn tail(path: &str, max: usize) -> String {
    if crate::text::width(path) <= max {
        return path.to_owned();
    }
    let chars: Vec<char> = path.chars().collect();
    let keep = max.saturating_sub(1);
    let start = chars.len().saturating_sub(keep);
    let mut out = String::from("…");
    out.extend(chars.get(start..).unwrap_or_default());
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Anchor {
    None,
    File(usize),
    Code {
        file: usize,
        side: Side,
        line: u32,
        text: String,
    },
    Thread(ThreadId),
    Draft(usize),
}

#[derive(Debug, Default)]
pub struct Body {
    pub lines: Vec<Line<'static>>,
    pub anchors: Vec<Anchor>,
    pub images: Vec<(usize, ImageKey)>,
    pub starts: Vec<usize>,
}

impl Body {
    fn push(&mut self, line: Line<'static>, anchor: Anchor) {
        self.lines.push(line);
        self.anchors.push(anchor);
    }

    fn extend(&mut self, lines: Vec<Line<'static>>, anchor: &Anchor) {
        for line in lines {
            self.push(line, anchor.clone());
        }
    }

    fn note(&mut self, text: impl Into<String>, style: Style) {
        self.push(Line::from(Span::styled(text.into(), style)), Anchor::None);
    }
}

#[must_use]
pub fn folded(app: &App, cr: &ChangeRequest, file: &ChangedFile) -> bool {
    app.page
        .folds
        .get(&file.path)
        .copied()
        .unwrap_or_else(|| viewed(app, cr, file) == Some(Viewed::Viewed))
}

#[must_use]
pub fn viewed(app: &App, cr: &ChangeRequest, file: &ChangedFile) -> Option<Viewed> {
    current_detail(app, cr).and_then(|d| d.viewed.get(file.path.as_str()).copied())
}

#[must_use]
pub fn files_body(app: &App, cr: &ChangeRequest, width: u16) -> Body {
    let w = usize::from(width);
    let mut body = Body::default();
    let Some(files) = current_files(app, cr) else {
        match app
            .store
            .files
            .get(&cr.key)
            .and_then(|r| r.error.as_deref())
        {
            Some(e) => body.note(
                format!("could not load files: {e}"),
                Style::new().fg(Color::Red),
            ),
            None => body.note("loading files…", dim()),
        }
        return body;
    };
    if files.is_empty() {
        body.note("No files changed.", dim());
        return body;
    }
    body.note(
        format!(
            "{} file{} · {}{} · m marks viewed · enter folds",
            files.len(),
            if files.len() == 1 { "" } else { "s" },
            app.page.engine.label(),
            if app.page.split { " split" } else { "" }
        ),
        dim(),
    );
    body.push(Line::raw(""), Anchor::None);
    let threads = threads_by_file(app, cr);
    for (index, file) in files.iter().enumerate() {
        if index > 0 {
            body.push(Line::raw(""), Anchor::None);
        }
        body.starts.push(body.lines.len());
        body.extend(file_header(app, cr, file, w), &Anchor::File(index));
        if folded(app, cr, file) {
            continue;
        }
        body.push(Line::raw(""), Anchor::None);
        let file_threads: &[&ReviewThread] =
            threads.get(file.path.as_str()).map_or(&[], Vec::as_slice);
        let (placed, loose): (Vec<&ReviewThread>, Vec<&ReviewThread>) = file_threads
            .iter()
            .partition(|t| t.line.is_some() && !t.outdated);
        for t in &loose {
            body.extend(
                thread_lines(app, t, w, "outdated"),
                &Anchor::Thread(t.id.clone()),
            );
        }
        let drafts: Vec<(usize, &DraftComment)> =
            app.drafts.get(&cr.key).map_or_else(Vec::new, |d| {
                d.comments
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| c.path == file.path)
                    .collect()
            });
        diff_rows(app, cr, index, width, &placed, &drafts, &mut body);
    }
    body
}

fn file_header(app: &App, cr: &ChangeRequest, file: &ChangedFile, w: usize) -> Vec<Line<'static>> {
    let fold = if folded(app, cr, file) {
        "▸ "
    } else {
        "▾ "
    };
    let mut head = vec![
        Span::styled(fold, dim()),
        status_glyph(file.status),
        Span::raw(" "),
        Span::styled(
            file.path.as_str().to_owned(),
            Style::new().add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(old) = &file.old_path {
        head.push(Span::styled(format!(" ← {old}"), dim()));
    }
    head.push(Span::styled(
        format!("  +{}", file.additions),
        Style::new().fg(Color::Green),
    ));
    head.push(Span::styled(
        format!(" −{}", file.deletions),
        Style::new().fg(Color::Red),
    ));
    match viewed(app, cr, file) {
        Some(Viewed::Viewed) => head.push(Span::styled("  ✓ viewed", dim())),
        Some(Viewed::Changed) => head.push(Span::styled(
            "  changed since viewed",
            Style::new().fg(Color::Yellow),
        )),
        None => {}
    }
    let lang = language(app, cr, file);
    if let Some(l) = lang {
        head.push(Span::styled(format!("  {l}"), dim()));
    }
    let mut lines = wrap_prefixed(&head, w, &[], &[Span::raw("    ")], Wrap::Chars);
    let used = lines.last().map_or(0, |l| spans_width(&l.spans));
    if let Some(last) = lines.last_mut() {
        last.spans.push(Span::raw(" "));
        last.spans.push(Span::styled(
            "─".repeat(w.saturating_sub(used).saturating_sub(1)),
            dim(),
        ));
    }
    lines
}

fn diff_rows(
    app: &App,
    cr: &ChangeRequest,
    index: usize,
    width: u16,
    placed: &[&ReviewThread],
    drafts: &[(usize, &DraftComment)],
    body: &mut Body,
) {
    let w = usize::from(width);
    let rows = match diff_job(app, cr, index, width) {
        Ok(job) => app.store.diffs.get(&job.key),
        Err(msg) => return body.note(msg, dim()),
    };
    let Some(slot) = rows else {
        return body.note("rendering diff…", dim());
    };
    let rows = match (&slot.value, &slot.error) {
        (Some(rows), _) => rows,
        (None, Some(e)) => return body.note(e.clone(), Style::new().fg(Color::Red)),
        (None, None) => return body.note("rendering diff…", dim()),
    };
    let split = app.page.split && app.page.engine == crate::diff::Engine::Native;
    let mut run: Vec<CodeRow<'_>> = Vec::new();
    let mut first_hunk = true;
    for row in rows {
        let code = match row {
            Row::Code {
                kind,
                old,
                new,
                spans,
            } => CodeRow {
                kind: *kind,
                old: *old,
                new: *new,
                spans,
            },
            Row::Hunk(_) | Row::Raw(_) => {
                split_run(
                    app,
                    index,
                    &std::mem::take(&mut run),
                    w,
                    placed,
                    drafts,
                    body,
                );
                if let Row::Hunk(text) = row {
                    if !first_hunk {
                        body.push(Line::raw(""), Anchor::None);
                    }
                    first_hunk = false;
                    body.note(
                        truncate(text, w),
                        Style::new().fg(Color::Cyan).add_modifier(Modifier::DIM),
                    );
                } else if let Row::Raw(line) = row {
                    body.push(line.clone(), Anchor::None);
                }
                continue;
            }
        };
        if split {
            run.push(code);
        } else {
            body.extend(
                code_lines(code.kind, code.old, code.new, code.spans, w),
                &code.anchor(index),
            );
            place_comments(app, &code, w, placed, drafts, body);
        }
    }
    split_run(app, index, &run, w, placed, drafts, body);
}

#[derive(Clone, Copy)]
struct CodeRow<'a> {
    kind: Kind,
    old: Option<u32>,
    new: Option<u32>,
    spans: &'a [Span<'static>],
}

impl CodeRow<'_> {
    fn anchor(&self, file: usize) -> Anchor {
        let (side, line) = match (self.new, self.old) {
            (Some(n), _) => (Side::New, n),
            (None, Some(o)) => (Side::Old, o),
            (None, None) => (Side::New, 0),
        };
        let text = self.spans.iter().map(|s| s.content.as_ref()).collect();
        Anchor::Code {
            file,
            side,
            line,
            text,
        }
    }

    fn holds(&self, side: Side, line: Option<u32>) -> bool {
        match side {
            Side::New => self.new.is_some() && line == self.new,
            Side::Old => self.old.is_some() && line == self.old && self.new.is_none(),
        }
    }
}

fn place_comments(
    app: &App,
    code: &CodeRow<'_>,
    w: usize,
    placed: &[&ReviewThread],
    drafts: &[(usize, &DraftComment)],
    body: &mut Body,
) {
    for t in placed.iter().filter(|t| code.holds(t.side, t.line)) {
        body.extend(thread_lines(app, t, w, ""), &Anchor::Thread(t.id.clone()));
    }
    for (i, d) in drafts
        .iter()
        .filter(|(_, d)| code.holds(d.side, Some(d.line)))
    {
        body.extend(draft_lines(d, w), &Anchor::Draft(*i));
    }
}

fn split_run(
    app: &App,
    file: usize,
    run: &[CodeRow<'_>],
    w: usize,
    placed: &[&ReviewThread],
    drafts: &[(usize, &DraftComment)],
    body: &mut Body,
) {
    let mut pairs: Vec<(Option<CodeRow<'_>>, Option<CodeRow<'_>>)> = Vec::new();
    let mut i = 0;
    while let Some(row) = run.get(i) {
        if row.kind == Kind::Context {
            pairs.push((Some(*row), Some(*row)));
            i = i.saturating_add(1);
            continue;
        }
        let take = |from: usize, kind: Kind| {
            run.get(from..)
                .unwrap_or_default()
                .iter()
                .take_while(|r| r.kind == kind)
                .copied()
                .collect::<Vec<_>>()
        };
        let removed = take(i, Kind::Removed);
        let added = take(i.saturating_add(removed.len()), Kind::Added);
        let n = removed.len().max(added.len()).max(1);
        for k in 0..n {
            pairs.push((removed.get(k).copied(), added.get(k).copied()));
        }
        i = i
            .saturating_add(removed.len())
            .saturating_add(added.len())
            .max(i.saturating_add(1));
    }
    let left_w = w.saturating_sub(1) / 2;
    let right_w = w.saturating_sub(1).saturating_sub(left_w);
    for (left, right) in pairs {
        let half = |c: Option<CodeRow<'_>>, num: fn(&CodeRow<'_>) -> Option<u32>, width| {
            c.map_or_else(Vec::new, |c| half_lines(c.kind, num(&c), c.spans, width))
        };
        let l = half(left, |c| c.old, left_w);
        let r = half(right, |c| c.new, right_w);
        let mut lines = Vec::new();
        for k in 0..l.len().max(r.len()) {
            let mut spans = l.get(k).map_or_else(Vec::new, |line| line.spans.clone());
            let pad = left_w.saturating_sub(spans_width(&spans));
            spans.push(Span::raw(" ".repeat(pad)));
            spans.push(Span::styled("│", dim()));
            spans.extend(r.get(k).map_or_else(Vec::new, |line| line.spans.clone()));
            lines.push(Line::from(spans));
        }
        let Some(main) = right.or(left) else { continue };
        body.extend(lines, &main.anchor(file));
        let same = left.is_some_and(|l| l.kind == Kind::Context);
        for code in [left.filter(|_| !same), right].into_iter().flatten() {
            place_comments(app, &code, w, placed, drafts, body);
        }
    }
}

fn half_lines(
    kind: Kind,
    num: Option<u32>,
    spans: &[Span<'static>],
    width: usize,
) -> Vec<Line<'static>> {
    let color = match kind {
        Kind::Added => Some(Color::Green),
        Kind::Removed => Some(Color::Red),
        Kind::Context => None,
    };
    let sign = match kind {
        Kind::Added => "+",
        Kind::Removed => "-",
        Kind::Context => " ",
    };
    let num_style = color.map_or_else(dim, |c| Style::new().fg(c));
    let first = vec![
        Span::styled(
            num.map_or_else(|| "    ".to_owned(), |n| format!("{n:>4}")),
            num_style,
        ),
        Span::styled(
            format!(" {sign} "),
            color.map_or_else(Style::new, |c| {
                Style::new().fg(c).add_modifier(Modifier::BOLD)
            }),
        ),
    ];
    let rest = vec![Span::raw(" ".repeat(7))];
    wrap_prefixed(spans, width, &first, &rest, Wrap::Chars)
}

fn draft_lines(d: &DraftComment, width: usize) -> Vec<Line<'static>> {
    let indent = " ".repeat(GUTTER_W.saturating_sub(1));
    let bar = Span::styled(format!("{indent}┃ "), Style::new().fg(Color::Magenta));
    let what = match d.kind {
        DraftKind::Comment => "pending comment",
        DraftKind::Note => "note (stays local)",
    };
    let range = d.start.map_or_else(
        || format!("line {}", d.line),
        |(_, s)| format!("lines {s}-{}", d.line),
    );
    let mut lines = vec![Line::from(vec![
        bar.clone(),
        Span::styled(
            what,
            Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" · {range}"), dim()),
    ])];
    let room = width.saturating_sub(spans_width(std::slice::from_ref(&bar)));
    for line in markdown::render(&d.body, room) {
        let mut spans = vec![bar.clone()];
        spans.extend(line.spans);
        lines.push(Line::from(spans));
    }
    lines
}

fn code_lines(
    kind: Kind,
    old: Option<u32>,
    new: Option<u32>,
    spans: &[Span<'static>],
    width: usize,
) -> Vec<Line<'static>> {
    let num = |n: Option<u32>| n.map_or_else(|| "    ".to_owned(), |n| format!("{n:>4}"));
    let (sign, color) = match kind {
        Kind::Added => ("+", Some(Color::Green)),
        Kind::Removed => ("-", Some(Color::Red)),
        Kind::Context => (" ", None),
    };
    let num_style = color.map_or_else(dim, |c| Style::new().fg(c));
    let first = vec![
        Span::styled(format!("{} {} ", num(old), num(new)), num_style),
        Span::styled(
            sign,
            color.map_or_else(Style::new, |c| {
                Style::new().fg(c).add_modifier(Modifier::BOLD)
            }),
        ),
        Span::raw(" "),
    ];
    let rest = vec![Span::raw(" ".repeat(GUTTER_W.saturating_add(1)))];
    debug_assert_eq!(spans_width(&first), GUTTER_W.saturating_add(1));
    wrap_prefixed(spans, width, &first, &rest, Wrap::Chars)
}

fn thread_lines(app: &App, t: &ReviewThread, width: usize, tag: &str) -> Vec<Line<'static>> {
    let indent = " ".repeat(GUTTER_W.saturating_sub(1));
    let first_author = t
        .comments
        .first()
        .and_then(|c| c.author.as_ref())
        .map_or("ghost", |a| a.as_str())
        .to_owned();
    if t.resolved {
        let first = t
            .comments
            .first()
            .map_or("", |c| c.body.lines().next().unwrap_or_default());
        let text = format!("{indent}✓ resolved · {first_author}: {first}");
        return vec![Line::from(Span::styled(truncate(&text, width), dim()))];
    }
    let accent = Style::new().fg(Color::Yellow);
    let bar = Span::styled(format!("{indent}│ "), accent);
    let room = width.saturating_sub(spans_width(std::slice::from_ref(&bar)));
    let author = |c: &Comment| c.author.as_ref().map_or("ghost", |a| a.as_str()).to_owned();
    let ago = |c: &Comment| {
        format!(
            " · {} ago",
            short_duration(app.now.duration_since(c.created_at))
        )
    };
    let mut lines = vec![Line::raw("")];
    let mut head = vec![
        Span::styled(format!("{indent}╭─ ◆ "), accent),
        Span::styled(first_author, Style::new().add_modifier(Modifier::BOLD)),
    ];
    head.extend(t.comments.first().map(|c| Span::styled(ago(c), dim())));
    if !tag.is_empty() {
        let where_ = t.line.map_or_else(String::new, |l| format!(" line {l}"));
        head.push(Span::styled(format!(" · {tag}{where_}"), dim()));
    }
    head.push(Span::raw(" "));
    let fill = width.saturating_sub(spans_width(&head));
    head.push(Span::styled(
        "─".repeat(fill),
        accent.add_modifier(Modifier::DIM),
    ));
    lines.push(Line::from(head));
    for (i, c) in t.comments.iter().enumerate() {
        let lead = if i == 0 { "" } else { "  " };
        if i > 0 {
            lines.push(Line::from(bar.clone()));
            lines.push(Line::from(vec![
                bar.clone(),
                Span::styled("↳ ", accent),
                Span::styled(author(c), Style::new().add_modifier(Modifier::BOLD)),
                Span::styled(ago(c), dim()),
            ]));
        }
        for line in markdown::render(&c.body, room.saturating_sub(lead.len())) {
            let mut spans = vec![bar.clone(), Span::raw(lead)];
            spans.extend(line.spans);
            lines.push(Line::from(spans));
        }
    }
    lines.push(Line::from(vec![
        Span::styled(format!("{indent}╰─ "), accent),
        Span::styled("R reply · T resolve", dim()),
    ]));
    lines.push(Line::raw(""));
    lines
}

pub fn draw_page_tabs(app: &App, cr: &ChangeRequest, frame: &mut Frame<'_>, hits: &[Rect]) {
    for (tab, hit) in PageTab::ALL.iter().zip(hits) {
        let style = if *tab == app.page.tab {
            Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            dim()
        };
        frame.render_widget(Span::styled(page_tab_label(app, cr, *tab), style), *hit);
    }
}

#[must_use]
pub fn page_tab_label(app: &App, cr: &ChangeRequest, tab: PageTab) -> String {
    let extra = match tab {
        PageTab::Overview => String::new(),
        PageTab::Checks => {
            let c = cr.checks;
            if c.failed > 0 {
                format!(" ✗{}", c.failed)
            } else if c.pending > 0 {
                format!(" ◌{}", c.pending)
            } else {
                String::new()
            }
        }
        PageTab::Files => format!(" {}", cr.size.files),
    };
    let _ = app;
    format!(" {}{extra} ", tab.label())
}

pub fn draw_page(app: &App, cr: &ChangeRequest, frame: &mut Frame<'_>, body: Rect) {
    let areas = page_areas(body, app.page.tab);
    if let Some(files) = areas.files {
        let lines = file_list(app, cr, files);
        let height = usize::from(files.height);
        let start = app.page.file.saturating_sub(height.saturating_sub(1) / 2);
        let start = start.min(lines.len().saturating_sub(height));
        let shown: Vec<Line<'_>> = lines.into_iter().skip(start).take(height).collect();
        frame.render_widget(Paragraph::new(shown), files);
        let sep = Rect::new(files.right(), files.y, 1, files.height);
        let bar: Vec<Line<'_>> = (0..files.height)
            .map(|_| Line::from(Span::styled("│", dim())))
            .collect();
        frame.render_widget(Paragraph::new(bar), sep);
    }
    let Body { lines, images, .. } = page_body(app, cr, areas.body);
    let (lo, hi) = app.page.selection();
    let files = app.page.tab == PageTab::Files;
    let width = usize::from(areas.body.width);
    let shown: Vec<Line<'_>> = lines
        .into_iter()
        .enumerate()
        .skip(app.page.scroll)
        .take(usize::from(areas.body.height))
        .map(|(i, line)| {
            if files && (lo..=hi).contains(&i) {
                highlight(line, width)
            } else {
                line
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(shown), areas.body);
    draw_images(app, frame, areas.body, &images);
}

// An image whose top has scrolled away is skipped: the protocols can only clip the bottom.
fn draw_images(app: &App, frame: &mut Frame<'_>, body: Rect, images: &[(usize, ImageKey)]) {
    for (line, key) in images {
        let Some(shown) = app.store.images.get(key).and_then(|r| r.value.as_ref()) else {
            continue;
        };
        let Some(top) = line.checked_sub(app.page.scroll) else {
            continue;
        };
        let Ok(top) = u16::try_from(top) else {
            continue;
        };
        if top >= body.height {
            continue;
        }
        let rows = shown.rows.min(body.height.saturating_sub(top));
        let area = Rect::new(
            body.x,
            body.y.saturating_add(top),
            shown.cols.min(body.width),
            rows,
        );
        frame.render_widget(
            ratatui_image::Image::new(&shown.protocol).allow_clipping(true),
            area,
        );
    }
}

fn highlight(line: Line<'static>, width: usize) -> Line<'static> {
    let bg = Style::new().bg(Color::DarkGray);
    let pad = width.saturating_sub(spans_width(&line.spans));
    let mut spans: Vec<Span<'static>> = line
        .spans
        .into_iter()
        .map(|s| {
            let style = s.style.patch(bg).remove_modifier(Modifier::DIM);
            s.style(style)
        })
        .collect();
    spans.push(Span::styled(" ".repeat(pad), bg));
    Line::from(spans)
}
