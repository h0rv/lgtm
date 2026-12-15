use crossterm::event::KeyCode;
use serde::{Deserialize, Serialize};

use crate::app::{App, Effect, Mode, fit_scroll};
use crate::diff::Engine;
use crate::domain::{
    ChangeRequest, CrKey, DraftComment, DraftKind, ReviewDraft, Side, ThreadId, Verdict, Viewed,
};
use crate::editor::Outcome;
use crate::notes::Notes;
use crate::page::{Input, PageTab, Purpose, Target};
use crate::page_view::{self, Anchor};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Posted {
    Review,
    Reply,
    Resolve,
    Viewed,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StoredDraft {
    pub key: CrKey,
    pub draft: ReviewDraft,
}

pub const DRAFT_PREFIX: &str = "draft:";

#[must_use]
pub fn draft_slot(key: &CrKey) -> String {
    format!("{DRAFT_PREFIX}{key}")
}

fn persist(app: &mut App, key: &CrKey) -> Vec<Effect> {
    let slot = draft_slot(key);
    match app.drafts.get(key) {
        Some(d) if !d.comments.is_empty() => {
            let stored = StoredDraft {
                key: key.clone(),
                draft: d.clone(),
            };
            serde_json::to_string(&stored)
                .map_or_else(|_| Vec::new(), |json| vec![Effect::Remember(slot, json)])
        }
        Some(_) | None => {
            app.drafts.remove(key);
            vec![Effect::Forget(slot)]
        }
    }
}

fn files_width(app: &App) -> u16 {
    page_view::page_areas(app.page_body(), PageTab::Files)
        .body
        .width
}

#[must_use]
pub fn anchors(app: &App, cr: &ChangeRequest) -> Vec<Anchor> {
    page_view::files_body(app, cr, files_width(app)).anchors
}

fn cursor_anchor(app: &App, cr: &ChangeRequest) -> Anchor {
    anchors(app, cr)
        .get(app.page.cursor)
        .cloned()
        .unwrap_or(Anchor::None)
}

pub fn move_cursor(app: &mut App, cr: &ChangeRequest, by: usize, forward: bool) {
    let total = anchors(app, cr).len();
    let height = usize::from(
        page_view::page_areas(app.page_body(), PageTab::Files)
            .body
            .height,
    );
    app.page.cursor = if forward {
        app.page
            .cursor
            .saturating_add(by)
            .min(total.saturating_sub(1))
    } else {
        app.page.cursor.saturating_sub(by)
    };
    app.page.scroll = fit_scroll(app.page.scroll, app.page.cursor, &vec![1; total], height);
    sync_file(app, cr);
}

fn starts(app: &App, cr: &ChangeRequest) -> Vec<usize> {
    page_view::files_body(app, cr, files_width(app)).starts
}

fn sync_file(app: &mut App, cr: &ChangeRequest) {
    let starts = starts(app, cr);
    app.page.file = starts
        .iter()
        .rposition(|s| *s <= app.page.cursor)
        .unwrap_or(0);
}

pub fn jump_to(app: &mut App, cr: &ChangeRequest, index: usize) {
    if let Some(row) = starts(app, cr).get(index) {
        app.page.cursor = *row;
        app.page.scroll = *row;
        app.page.mark = None;
        app.page.file = index;
    }
}

pub fn jump_file(app: &mut App, cr: &ChangeRequest, forward: bool) {
    let starts = starts(app, cr);
    let at = app.page.cursor;
    let index = if forward {
        starts.iter().position(|s| *s > at)
    } else {
        starts.iter().rposition(|s| *s < at)
    };
    if let Some(i) = index {
        jump_to(app, cr, i);
    }
}

pub fn toggle_fold(app: &mut App, cr: &ChangeRequest) {
    let Some(file) = page_view::current_files(app, cr)
        .and_then(|f| f.get(app.page.file))
        .cloned()
    else {
        return;
    };
    let folded = page_view::folded(app, cr, &file);
    app.page.folds.insert(file.path, !folded);
    jump_to(app, cr, app.page.file);
}

pub fn toggle_viewed(app: &mut App, cr: &ChangeRequest) -> Vec<Effect> {
    let Some(file) = page_view::current_files(app, cr)
        .and_then(|f| f.get(app.page.file))
        .cloned()
    else {
        return Vec::new();
    };
    let Some(detail) = app
        .store
        .details
        .get_mut(&cr.key)
        .and_then(|r| r.value.as_mut())
    else {
        app.say("still loading this PR".to_owned(), true);
        return Vec::new();
    };
    let now_viewed = detail.viewed.get(file.path.as_str()) != Some(&Viewed::Viewed);
    if now_viewed {
        detail
            .viewed
            .insert(file.path.as_str().to_owned(), Viewed::Viewed);
    } else {
        detail.viewed.remove(file.path.as_str());
    }
    let id = detail.id.clone();
    app.page.folds.remove(&file.path);
    let index = app.page.file;
    jump_to(app, cr, index);
    if now_viewed {
        jump_file(app, cr, true);
    }
    vec![Effect::Viewed(cr.key.clone(), id, file.path, now_viewed)]
}

fn needs_native(app: &mut App) -> bool {
    if app.page.engine == Engine::Native {
        return false;
    }
    app.page.engine = Engine::Native;
    app.say(
        "switched to the native diff, which knows line numbers".to_owned(),
        false,
    );
    true
}

pub fn toggle_mark(app: &mut App) {
    if needs_native(app) {
        return;
    }
    app.page.mark = match app.page.mark {
        Some(_) => None,
        None => Some(app.page.cursor),
    };
}

pub fn start_comment(app: &mut App, cr: &ChangeRequest, kind: DraftKind) {
    if needs_native(app) {
        return;
    }
    let all = anchors(app, cr);
    if let Some(Anchor::File(_)) = all.get(app.page.cursor) {
        toggle_fold(app, cr);
        return;
    }
    if let Some(Anchor::Draft(i)) = all.get(app.page.cursor) {
        let text = app
            .drafts
            .get(&cr.key)
            .and_then(|d| d.comments.get(*i))
            .map_or_else(Default::default, |c| c.body.clone());
        app.page.input = Some(Input::new(
            Purpose::EditDraft(cr.key.clone(), *i),
            &text,
            app.config.vim,
        ));
        return;
    }
    let (lo, hi) = app.page.selection();
    let mut picked: Vec<(Side, u32, String)> = Vec::new();
    let mut in_file = None;
    for anchor in all
        .iter()
        .skip(lo)
        .take(hi.saturating_sub(lo).saturating_add(1))
    {
        if let Anchor::Code {
            file,
            side,
            line,
            text,
        } = anchor
        {
            if in_file.is_some_and(|f| f != *file) {
                app.say("a comment covers lines of one file".to_owned(), true);
                return;
            }
            in_file = Some(*file);
            if picked.last().is_none_or(|(s, l, _)| (s, l) != (side, line)) {
                picked.push((*side, *line, text.clone()));
            }
        }
    }
    let (Some(first), Some(last), Some(index)) = (picked.first(), picked.last(), in_file) else {
        app.say("put the cursor on a line of code first".to_owned(), true);
        return;
    };
    let Some(file) = page_view::current_files(app, cr).and_then(|f| f.get(index)) else {
        return;
    };
    let start = (picked.len() > 1).then_some((first.0, first.1));
    let target = Target {
        cr: cr.key.clone(),
        head: cr.head_sha.clone(),
        path: file.path.clone(),
        start,
        side: last.0,
        line: last.1,
        code: picked.iter().map(|(_, _, t)| t.clone()).collect(),
    };
    app.page.mark = None;
    app.page.input = Some(Input::new(
        Purpose::Comment(Box::new(target), kind),
        "",
        app.config.vim,
    ));
}

pub fn delete_draft(app: &mut App, cr: &ChangeRequest) -> Vec<Effect> {
    let Anchor::Draft(i) = cursor_anchor(app, cr) else {
        app.say(
            "put the cursor on a pending comment to delete it".to_owned(),
            true,
        );
        return Vec::new();
    };
    if let Some(d) = app.drafts.get_mut(&cr.key)
        && i < d.comments.len()
    {
        d.comments.remove(i);
    }
    persist(app, &cr.key)
}

fn thread_at(app: &mut App, cr: &ChangeRequest) -> Option<ThreadId> {
    if let Anchor::Thread(id) = cursor_anchor(app, cr) {
        return Some(id);
    }
    app.say("put the cursor on a review thread first".to_owned(), true);
    None
}

pub fn start_reply(app: &mut App, cr: &ChangeRequest) {
    if let Some(id) = thread_at(app, cr) {
        app.page.input = Some(Input::new(
            Purpose::Reply(cr.key.clone(), id),
            "",
            app.config.vim,
        ));
    }
}

pub fn toggle_resolved(app: &mut App, cr: &ChangeRequest) -> Vec<Effect> {
    let Some(id) = thread_at(app, cr) else {
        return Vec::new();
    };
    let resolved = page_view::current_detail(app, cr)
        .and_then(|d| d.threads.iter().find(|t| t.id == id))
        .is_some_and(|t| t.resolved);
    app.say(
        if resolved {
            "reopening…"
        } else {
            "resolving…"
        }
        .to_owned(),
        false,
    );
    vec![Effect::Resolve(cr.key.clone(), id, !resolved)]
}

pub fn start_lang(app: &mut App, cr: &ChangeRequest) {
    let Some(file) = page_view::current_files(app, cr).and_then(|f| f.get(app.page.file)) else {
        return;
    };
    let text = page_view::language(app, cr, file)
        .unwrap_or_default()
        .to_owned();
    app.page.input = Some(Input::new(
        Purpose::Lang(cr.key.clone(), file.path.clone()),
        &text,
        app.config.vim,
    ));
}

pub fn input_key(app: &mut App, code: KeyCode, ctrl: bool) -> Vec<Effect> {
    let Some(input) = app.page.input.as_mut() else {
        return Vec::new();
    };
    if ctrl && code == KeyCode::Char('e') {
        let purpose = input.purpose.clone();
        let text = input.editor.text();
        app.page.input = None;
        return vec![Effect::Edit { purpose, text }];
    }
    if ctrl && code == KeyCode::Char('g') {
        if let Purpose::Comment(t, _) = &input.purpose {
            let lead = if input.editor.text().is_empty() {
                ""
            } else {
                "\n"
            };
            let block = format!("{lead}```suggestion\n{}\n```\n", t.code.join("\n"));
            input.editor.insert_str(&block);
        }
        return Vec::new();
    }
    match input.editor.key(code, ctrl) {
        Outcome::Editing => Vec::new(),
        Outcome::Cancel => {
            app.page.input = None;
            Vec::new()
        }
        Outcome::Save => {
            let purpose = input.purpose.clone();
            let text = input.editor.text();
            app.page.input = None;
            apply(app, purpose, &text)
        }
    }
}

pub fn apply(app: &mut App, purpose: Purpose, text: &str) -> Vec<Effect> {
    let text = text.trim_end().to_owned();
    match purpose {
        Purpose::Lang(key, path) => {
            if text.trim().is_empty() {
                app.page.langs.remove(&(key, path));
            } else {
                app.page.langs.insert((key, path), text.trim().to_owned());
            }
            Vec::new()
        }
        Purpose::Comment(target, kind) => {
            if text.trim().is_empty() {
                return Vec::new();
            }
            let draft = app
                .drafts
                .entry(target.cr.clone())
                .or_insert_with(|| ReviewDraft::new(target.head.clone()));
            if draft.comments.is_empty() {
                draft.head = target.head.clone();
            }
            draft.comments.push(DraftComment {
                kind,
                path: target.path,
                start: target.start,
                side: target.side,
                line: target.line,
                body: text,
                code: target.code,
            });
            persist(app, &target.cr)
        }
        Purpose::EditDraft(key, i) => {
            if let Some(d) = app.drafts.get_mut(&key) {
                if text.trim().is_empty() {
                    if i < d.comments.len() {
                        d.comments.remove(i);
                    }
                } else if let Some(c) = d.comments.get_mut(i) {
                    c.body = text;
                }
            }
            persist(app, &key)
        }
        Purpose::Reply(key, id) => {
            if text.trim().is_empty() {
                return Vec::new();
            }
            app.say("posting reply…".to_owned(), false);
            vec![Effect::Reply(key, id, text)]
        }
        Purpose::Summary(key, verdict) => submit(app, &key, verdict, &text),
    }
}

fn submit(app: &mut App, key: &CrKey, verdict: Verdict, body: &str) -> Vec<Effect> {
    let Some(cr) = app.data.as_ref().and_then(|d| d.get(key)).cloned() else {
        return Vec::new();
    };
    let own = app.data.as_ref().is_some_and(|d| d.viewer == cr.author);
    let draft = app
        .drafts
        .get(key)
        .cloned()
        .unwrap_or_else(|| ReviewDraft::new(cr.head_sha.clone()));
    match draft.ready(verdict, body, own) {
        Ok(ready) => {
            app.say(format!("submitting review ({})…", verdict.label()), false);
            vec![Effect::Submit(Box::new((key.clone(), ready)))]
        }
        Err(e) => {
            app.say(e.to_string(), true);
            Vec::new()
        }
    }
}

pub fn start_submit(app: &mut App) {
    app.page.picking_verdict = true;
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a key table ignores every unbound key; listing all KeyCode variants adds nothing"
)]
pub fn verdict_key(app: &mut App, cr: &ChangeRequest, code: KeyCode) {
    let verdict = match code {
        KeyCode::Char('a') => Verdict::Approve,
        KeyCode::Char('r') => Verdict::RequestChanges,
        KeyCode::Char('c') => Verdict::Comment,
        KeyCode::Esc | KeyCode::Char('q') => {
            app.page.picking_verdict = false;
            return;
        }
        _ => return,
    };
    app.page.picking_verdict = false;
    app.page.input = Some(Input::new(
        Purpose::Summary(cr.key.clone(), verdict),
        "",
        app.config.vim,
    ));
}

#[must_use]
pub fn export(app: &App, cr: &ChangeRequest) -> Vec<Effect> {
    let notes = Notes::new(
        cr,
        app.drafts.get(&cr.key),
        page_view::current_detail(app, cr),
    );
    vec![Effect::Export(Box::new(notes))]
}

pub fn on_posted(
    app: &mut App,
    key: &CrKey,
    what: Posted,
    result: Result<(), String>,
) -> Vec<Effect> {
    if let Err(e) = result {
        app.say(format!("GitHub refused: {e}"), true);
        if let Some(slot) = app.store.details.get_mut(key) {
            slot.head = None;
        }
        return Vec::new();
    }
    if what == Posted::Viewed {
        return Vec::new();
    }
    if let Some(slot) = app.store.details.get_mut(key) {
        slot.head = None;
    }
    let mut effects = Vec::new();
    let text = match what {
        Posted::Review => {
            if let Some(data) = app.data.as_mut() {
                data.reviewed(key);
            }
            if let Some(d) = app.drafts.get_mut(key) {
                d.comments.retain(|c| c.kind == DraftKind::Note);
            }
            effects = persist(app, key);
            "review submitted"
        }
        Posted::Reply => "reply posted",
        Posted::Resolve => "thread updated",
        Posted::Viewed => "",
    };
    app.say(text.to_owned(), false);
    effects
}

#[must_use]
pub fn draft_counts(app: &App, key: &CrKey) -> (usize, usize) {
    app.drafts.get(key).map_or((0, 0), |d| {
        let notes = d
            .comments
            .iter()
            .filter(|c| c.kind == DraftKind::Note)
            .count();
        (d.comments.len().saturating_sub(notes), notes)
    })
}

pub fn page_click(app: &mut App, cr: &ChangeRequest, row: usize, drag: bool) {
    if app.mode != Mode::Detail || app.page.tab != PageTab::Files {
        return;
    }
    let total = anchors(app, cr).len();
    let row = row.min(total.saturating_sub(1));
    if drag {
        if let Some(from) = app.page.drag_from
            && from != row
        {
            app.page.mark = Some(from);
        }
    } else {
        app.page.drag_from = Some(row);
        app.page.mark = None;
    }
    app.page.cursor = row;
}
