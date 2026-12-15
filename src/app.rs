use std::collections::{BTreeSet, HashMap, HashSet};

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use jiff::{SignedDuration, Timestamp};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Matcher, Utf32Str};
use ratatui::layout::{Constraint, Layout, Position, Rect};

use crate::cache::Snapshot;
use crate::config::{Config, Density};
use crate::diff;
use crate::domain::{
    ChangeRequest, ChangedFile, CommitSha, CrDetail, CrKey, DraftKind, Login, Owner, ReadyReview,
    RepoPath, ReviewDraft, Section, StackNode, TabSpec, ThreadId, WebUrl,
};
use crate::domain::{build_stacks, classify};
use crate::forge::{ApprovalResult, ForgeError, Inbox, RateBudget};
use crate::page::Purpose;
use crate::page::{self, DiffKey, Page, PageTab, Store, Want};
use crate::page_view;
use crate::review::{self, Posted};

const STALE_AT_START: SignedDuration = SignedDuration::from_secs(120);
const REFRESH_DEBOUNCE: SignedDuration = SignedDuration::from_secs(10);
const UNFOCUSED_PAUSE: SignedDuration = SignedDuration::from_secs(60);
const MAX_BACKOFF: SignedDuration = SignedDuration::from_secs(900);
const BUDGET_FLOOR: u32 = 100;
const FLASH_FOR: SignedDuration = SignedDuration::from_secs(5);
const PREVIEW_AFTER: SignedDuration = SignedDuration::from_millis(250);
const PREFETCH_AROUND: usize = 2;

#[derive(Debug)]
pub enum Event {
    Key(KeyEvent),
    Mouse(MouseEvent),
    Resize(u16, u16),
    Focus(bool),
    Tick,
    Synced(Result<Inbox, ForgeError>),
    Approved(Vec<ApprovalResult>),
    Merged(CrKey, Result<crate::forge::MergeOutcome, String>),
    Detail {
        key: CrKey,
        head: CommitSha,
        result: Result<CrDetail, String>,
        cached: bool,
    },
    Files {
        key: CrKey,
        head: CommitSha,
        result: Result<Vec<ChangedFile>, String>,
        cached: bool,
    },
    Diff {
        key: DiffKey,
        result: Result<Vec<diff::Row>, String>,
    },
    Image {
        key: page::ImageKey,
        result: Result<page::Shown, String>,
    },
    Edited {
        purpose: Purpose,
        text: Option<String>,
    },
    Posted {
        key: CrKey,
        what: Posted,
        result: Result<(), String>,
    },
}

#[derive(Debug, PartialEq)]
pub enum Effect {
    Sync,
    Approve(Vec<ChangeRequest>),
    Open(WebUrl),
    Save(Box<Snapshot>),
    Fetch(Want),
    Remember(String, String),
    Forget(String),
    Edit { purpose: Purpose, text: String },
    Submit(Box<(CrKey, ReadyReview)>),
    Reply(CrKey, ThreadId, String),
    Resolve(CrKey, ThreadId, bool),
    Viewed(CrKey, String, RepoPath, bool),
    Merge(Box<ChangeRequest>),
    Export(Box<crate::notes::Notes>),
    Quit,
}

impl PartialEq for Snapshot {
    fn eq(&self, other: &Self) -> bool {
        self.viewer == other.viewer && self.synced_at == other.synced_at && self.crs == other.crs
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tab {
    All,
    Custom(TabSpec),
    Owner(Owner),
    Other(BTreeSet<Owner>),
}

impl Tab {
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::All => "All",
            Self::Custom(spec) => spec.name.as_str(),
            Self::Owner(owner) => owner.as_str(),
            Self::Other(_) => "Other",
        }
    }

    #[must_use]
    pub fn contains(&self, cr: &ChangeRequest) -> bool {
        match self {
            Self::All => true,
            Self::Custom(spec) => spec.matches(&cr.key.repo),
            Self::Owner(owner) => &cr.key.repo.owner == owner,
            Self::Other(owners) => owners.contains(&cr.key.repo.owner),
        }
    }
}

#[must_use]
pub fn build_tabs(config: &Config, data: Option<&Data>) -> Vec<Tab> {
    let mut tabs = vec![Tab::All];
    tabs.extend(config.tabs.iter().cloned().map(Tab::Custom));
    let Some(data) = data.filter(|_| config.owner_tabs) else {
        return tabs;
    };
    let mut counts: HashMap<&Owner, usize> = HashMap::new();
    for cr in &data.crs {
        if classify(cr, &data.viewer).is_some_and(|s| config.sections.contains(&s)) {
            let n = counts.entry(&cr.key.repo.owner).or_default();
            *n = n.saturating_add(1);
        }
    }
    let mut owners: Vec<(&Owner, usize)> = counts.into_iter().collect();
    owners.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let (big, small): (Vec<_>, Vec<_>) = owners
        .into_iter()
        .partition(|(_, n)| *n >= config.owner_tab_min);
    tabs.extend(big.into_iter().map(|(o, _)| Tab::Owner(o.clone())));
    if !small.is_empty() {
        tabs.push(Tab::Other(
            small.into_iter().map(|(o, _)| o.clone()).collect(),
        ));
    }
    tabs
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Filter,
    Confirm(BulkPlan),
    Merge(CrKey, bool),
    Help,
    Detail,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkPlan {
    pub approve: Vec<CrKey>,
    pub skipped: Vec<(CrKey, &'static str)>,
}

#[derive(Debug, Clone)]
pub struct Data {
    pub viewer: Login,
    pub crs: Vec<ChangeRequest>,
    index: HashMap<CrKey, usize>,
}

impl Data {
    pub fn remove(&mut self, key: &CrKey) {
        let crs = std::mem::take(&mut self.crs);
        *self = Self::new(
            self.viewer.clone(),
            crs.into_iter().filter(|c| &c.key != key).collect(),
        );
    }

    pub fn reviewed(&mut self, key: &CrKey) {
        if let Some(cr) = self.index.get(key).and_then(|i| self.crs.get_mut(*i)) {
            cr.ask = crate::domain::ReviewAsk::NotAsked;
        }
    }

    fn new(viewer: Login, mut crs: Vec<ChangeRequest>) -> Self {
        crs.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.key.cmp(&b.key))
        });
        let index = crs
            .iter()
            .enumerate()
            .map(|(i, cr)| (cr.key.clone(), i))
            .collect();
        Self { viewer, crs, index }
    }

    #[must_use]
    pub fn get(&self, key: &CrKey) -> Option<&ChangeRequest> {
        self.index.get(key).and_then(|&i| self.crs.get(i))
    }
}

#[derive(Debug, Clone, Default)]
pub struct SyncState {
    pub in_flight: bool,
    pub last_ok: Option<Timestamp>,
    pub last_attempt: Option<Timestamp>,
    pub budget: Option<RateBudget>,
    pub failures: u32,
    pub backoff_until: Option<Timestamp>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flash {
    pub text: String,
    pub error: bool,
    pub until: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Header {
        section: Section,
        count: usize,
        collapsed: bool,
    },
    Cr {
        section: Section,
        key: CrKey,
        depth: u16,
        ghost: bool,
        expandable: bool,
        expanded: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowId {
    Header(Section),
    Cr(Section, CrKey),
}

impl Row {
    #[must_use]
    pub fn id(&self) -> RowId {
        match self {
            Self::Header { section, .. } => RowId::Header(*section),
            Self::Cr { section, key, .. } => RowId::Cr(*section, key.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Areas {
    pub tabs: Rect,
    pub tab_hits: Vec<Rect>,
    pub list: Rect,
    pub detail: Option<Rect>,
    pub status: Rect,
}

pub const MARKER_W: u16 = 2;
pub const TAB_MORE_W: u16 = 2;
pub const INDENT_W: u16 = 2;
const SPLIT_AT: u16 = 110;

#[derive(Debug)]
pub struct App {
    pub config: Config,
    pub data: Option<Data>,
    pub tabs: Vec<Tab>,
    pub tab: usize,
    pub mode: Mode,
    pub filter: String,
    filter_hits: Option<HashSet<CrKey>>,
    pub selected: BTreeSet<CrKey>,
    pub collapsed_sections: HashSet<Section>,
    pub collapsed_nodes: HashSet<CrKey>,
    cursor: usize,
    cursor_id: Option<RowId>,
    pub scroll: usize,
    pub sync: SyncState,
    pub flash: Option<Flash>,
    pub focused: bool,
    unfocused_since: Option<Timestamp>,
    pub size: (u16, u16),
    pub density: Density,
    pending_tab: Option<String>,
    pub page: Page,
    pub store: Store,
    pub drafts: HashMap<CrKey, ReviewDraft>,
    pub images_ready: bool,
    preview: Option<(CrKey, Timestamp)>,
    pub show_preview: bool,
    pub preview_scroll: usize,
    // Footgun: main must set this before every update; update never reads the clock.
    pub now: Timestamp,
}

impl App {
    #[must_use]
    pub fn new(
        config: Config,
        snapshot: Option<Snapshot>,
        size: (u16, u16),
        now: Timestamp,
    ) -> Self {
        let mut sync = SyncState::default();
        let data = snapshot.map(|s| {
            sync.last_ok = Some(s.synced_at);
            sync.budget = s.budget;
            Data::new(s.viewer, s.crs)
        });
        let tabs = build_tabs(&config, data.as_ref());
        let mut app = Self {
            pending_tab: config.default_tab.clone(),
            page: Page::new(config.diff_engine, config.diff_split),
            store: Store::default(),
            drafts: HashMap::new(),
            images_ready: false,
            preview: None,
            show_preview: true,
            preview_scroll: 0,
            density: config.density,
            collapsed_sections: config.collapsed.iter().copied().collect(),
            config,
            data,
            tabs,
            tab: 0,
            mode: Mode::Normal,
            filter: String::new(),
            filter_hits: None,
            selected: BTreeSet::new(),
            collapsed_nodes: HashSet::new(),
            cursor: 0,
            cursor_id: None,
            scroll: 0,
            sync,
            flash: None,
            focused: true,
            unfocused_since: None,
            size,
            now,
        };
        app.apply_pending_tab();
        app
    }

    fn apply_pending_tab(&mut self) {
        let Some(want) = &self.pending_tab else {
            return;
        };
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.label().eq_ignore_ascii_case(want))
        {
            self.tab = i;
            self.pending_tab = None;
        }
    }

    #[must_use]
    pub fn startup(&mut self) -> Vec<Effect> {
        let stale = self
            .sync
            .last_ok
            .is_none_or(|t| self.age(t) >= STALE_AT_START);
        if stale { self.start_sync() } else { Vec::new() }
    }

    fn age(&self, t: Timestamp) -> SignedDuration {
        self.now.duration_since(t)
    }

    #[must_use]
    pub fn current_tab(&self) -> &Tab {
        self.tabs.get(self.tab).unwrap_or(&Tab::All)
    }

    fn shown_section(&self, data: &Data, cr: &ChangeRequest) -> Option<Section> {
        classify(cr, &data.viewer).filter(|s| self.config.sections.contains(s))
    }

    #[must_use]
    pub fn tab_counts(&self) -> Vec<usize> {
        let Some(data) = &self.data else {
            return vec![0; self.tabs.len()];
        };
        self.tabs
            .iter()
            .map(|tab| {
                data.crs
                    .iter()
                    .filter(|cr| self.shown_section(data, cr).is_some() && tab.contains(cr))
                    .count()
            })
            .collect()
    }

    #[must_use]
    pub fn rows(&self) -> Vec<Row> {
        let Some(data) = &self.data else {
            return Vec::new();
        };
        let tab = self.current_tab();
        let visible: Vec<&ChangeRequest> = data.crs.iter().filter(|cr| tab.contains(cr)).collect();
        let forest = build_stacks(&visible);
        let mut rows = Vec::new();
        for &section in &self.config.sections {
            let members: HashSet<&CrKey> = visible
                .iter()
                .filter(|cr| classify(cr, &data.viewer) == Some(section))
                .filter(|cr| {
                    self.filter_hits
                        .as_ref()
                        .is_none_or(|hits| hits.contains(&cr.key))
                })
                .map(|cr| &cr.key)
                .collect();
            let collapsed = self.collapsed_sections.contains(&section);
            rows.push(Row::Header {
                section,
                count: members.len(),
                collapsed,
            });
            if collapsed {
                continue;
            }
            for root in &forest {
                self.walk(root, 0, section, &members, &mut rows);
            }
        }
        rows
    }

    fn walk(
        &self,
        node: &StackNode,
        depth: u16,
        section: Section,
        members: &HashSet<&CrKey>,
        out: &mut Vec<Row>,
    ) -> bool {
        let mut kids = Vec::new();
        let mut any_kid = false;
        for child in &node.children {
            any_kid |= self.walk(child, depth.saturating_add(1), section, members, &mut kids);
        }
        let member = members.contains(&node.key);
        if !member && !any_kid {
            return false;
        }
        let expanded = !self.collapsed_nodes.contains(&node.key);
        out.push(Row::Cr {
            section,
            key: node.key.clone(),
            depth,
            ghost: !member,
            expandable: any_kid,
            expanded,
        });
        if expanded {
            out.extend(kids);
        }
        true
    }

    #[must_use]
    pub fn cursor_in(&self, rows: &[Row]) -> usize {
        let found = self
            .cursor_id
            .as_ref()
            .and_then(|id| rows.iter().position(|r| &r.id() == id));
        found
            .unwrap_or(self.cursor)
            .min(rows.len().saturating_sub(1))
    }

    fn set_cursor(&mut self, rows: &[Row], index: usize) {
        let index = index.min(rows.len().saturating_sub(1));
        self.cursor = index;
        self.cursor_id = rows.get(index).map(Row::id);
    }

    /// PRs within `n` rows of the cursor, nearest first, not counting the cursor's own.
    #[must_use]
    pub fn neighbours(&self, n: usize) -> Vec<ChangeRequest> {
        let rows = self.rows();
        let at = self.cursor_in(&rows);
        let Some(data) = self.data.as_ref() else {
            return Vec::new();
        };
        let cr_at = |i: usize| match rows.get(i) {
            Some(Row::Cr { key, .. }) => data.get(key).cloned(),
            Some(Row::Header { .. }) | None => None,
        };
        (1..=n)
            .flat_map(|d| [at.checked_add(d), at.checked_sub(d)])
            .flatten()
            .filter_map(cr_at)
            .collect()
    }

    #[must_use]
    pub fn cursor_cr(&self) -> Option<&ChangeRequest> {
        let rows = self.rows();
        match rows.get(self.cursor_in(&rows)) {
            Some(Row::Cr { key, .. }) => self.data.as_ref().and_then(|d| d.get(key)),
            Some(Row::Header { .. }) | None => None,
        }
    }

    #[must_use]
    pub fn areas(&self) -> Areas {
        let area = Rect::new(0, 0, self.size.0, self.size.1);
        let [tabs, body, status] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let (list, detail) = if body.width >= SPLIT_AT && self.show_preview {
            let [list, detail] =
                Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)])
                    .areas(body);
            (list, Some(detail))
        } else {
            (body, None)
        };
        let widths: Vec<u16> = self
            .tabs
            .iter()
            .zip(self.tab_counts())
            .map(|(tab, count)| {
                u16::try_from(tab_label(tab, count).chars().count()).unwrap_or(u16::MAX)
            })
            .collect();
        let span = |from: usize| -> u16 {
            widths
                .iter()
                .skip(from)
                .take(self.tab.saturating_sub(from).saturating_add(1))
                .fold(0_u16, |acc, w| acc.saturating_add(*w).saturating_add(1))
        };
        let mut first = 0;
        while first < self.tab && span(first).saturating_add(TAB_MORE_W) > tabs.width {
            first = first.saturating_add(1);
        }
        let mut x = if first > 0 {
            tabs.x.saturating_add(TAB_MORE_W)
        } else {
            tabs.x
        };
        let mut tab_hits = Vec::with_capacity(widths.len());
        for (i, w) in widths.iter().enumerate() {
            if i < first {
                tab_hits.push(Rect::new(tabs.x, tabs.y, 0, 1));
                continue;
            }
            let w = (*w).min(tabs.right().saturating_sub(x));
            tab_hits.push(Rect::new(x, tabs.y, w, 1));
            x = x.saturating_add(w).saturating_add(1);
        }
        Areas {
            tabs,
            tab_hits,
            list,
            detail,
            status,
        }
    }

    #[must_use]
    pub fn preview_pending(&self) -> bool {
        self.preview.as_ref().is_some_and(|(key, _)| {
            !self
                .store
                .details
                .get(key)
                .is_some_and(|r| r.in_flight || r.fetched_at.is_some())
        })
    }

    /// True while a worker may send an event soon, so the loop polls faster.
    #[must_use]
    pub fn busy(&self) -> bool {
        self.sync.in_flight
            || self.store.details.values().any(|r| r.in_flight)
            || self.store.files.values().any(|r| r.in_flight)
            || self.store.diffs.values().any(|r| r.in_flight)
            || self.store.images.values().any(|r| r.in_flight)
    }

    #[must_use]
    pub fn page_body(&self) -> Rect {
        let areas = self.areas();
        areas.detail.map_or(areas.list, |d| areas.list.union(d))
    }

    /// The back link and the page tab labels on the top line of a PR page.
    #[must_use]
    pub fn page_hits(&self, cr: &ChangeRequest) -> (Rect, Vec<Rect>) {
        let row = self.areas().tabs;
        let back_w = u16::try_from(page_back_label(cr).chars().count()).unwrap_or(u16::MAX);
        let back = Rect::new(row.x, row.y, back_w.min(row.width), 1);
        let mut x = back.right().saturating_add(1);
        let hits = PageTab::ALL
            .iter()
            .map(|tab| {
                let w = u16::try_from(page_view::page_tab_label(self, cr, *tab).chars().count())
                    .unwrap_or(u16::MAX)
                    .min(row.right().saturating_sub(x));
                let hit = Rect::new(x, row.y, w, 1);
                x = x.saturating_add(w).saturating_add(1);
                hit
            })
            .collect();
        (back, hits)
    }

    #[must_use]
    pub fn row_height(&self, row: &Row) -> usize {
        match (self.density, row) {
            (Density::Compact, Row::Header { .. } | Row::Cr { .. }) => 1,
            (Density::Comfy, Row::Header { .. }) => 2,
            (Density::Comfy, Row::Cr { .. }) => 3,
        }
    }

    #[must_use]
    pub fn bar_w(&self) -> u16 {
        match self.density {
            Density::Compact => 0,
            Density::Comfy => 1,
        }
    }

    #[must_use]
    pub fn row_at(&self, rows: &[Row], line: usize) -> Option<usize> {
        let mut top = 0_usize;
        for (i, row) in rows.iter().enumerate().skip(self.scroll) {
            let bottom = top.saturating_add(self.row_height(row));
            if line < bottom {
                return Some(i);
            }
            top = bottom;
        }
        None
    }

    fn list_height(&self) -> usize {
        usize::from(self.areas().list.height).max(1)
    }

    fn start_sync(&mut self) -> Vec<Effect> {
        self.sync.in_flight = true;
        self.sync.last_attempt = Some(self.now);
        vec![Effect::Sync]
    }

    fn sync_due(&self) -> bool {
        if self.sync.in_flight || self.sync.backoff_until.is_some_and(|t| self.now < t) {
            return false;
        }
        if self
            .unfocused_since
            .is_some_and(|t| self.age(t) >= UNFOCUSED_PAUSE)
        {
            return false;
        }
        if self.sync.failures > 0 {
            return true;
        }
        let Some(last) = self.sync.last_attempt.or(self.sync.last_ok) else {
            return true;
        };
        let mut interval =
            SignedDuration::try_from(self.config.refresh_interval).unwrap_or(MAX_BACKOFF);
        if let Some(budget) = self.sync.budget {
            if budget.remaining < BUDGET_FLOOR && self.now < budget.reset_at {
                return false;
            }
            if budget.is_low() {
                interval = interval.saturating_mul(4);
            }
        }
        self.age(last) >= interval
    }

    pub fn say(&mut self, text: impl Into<String>, error: bool) {
        let until = self.now.checked_add(FLASH_FOR).unwrap_or(self.now);
        self.flash = Some(Flash {
            text: text.into(),
            error,
            until,
        });
    }

    fn refilter(&mut self) {
        let Some(data) = &self.data else { return };
        if self.filter.is_empty() {
            self.filter_hits = None;
            return;
        }
        let pattern = Pattern::parse(&self.filter, CaseMatching::Smart, Normalization::Smart);
        let mut matcher = Matcher::new(nucleo_matcher::Config::DEFAULT);
        let mut buf = Vec::new();
        let hits = data
            .crs
            .iter()
            .filter(|cr| {
                let hay = format!(
                    "{}#{} {} {} {}",
                    cr.key.repo, cr.key.number, cr.title, cr.author, cr.head_ref
                );
                pattern
                    .score(Utf32Str::new(&hay, &mut buf), &mut matcher)
                    .is_some()
            })
            .map(|cr| cr.key.clone())
            .collect();
        self.filter_hits = Some(hits);
    }
}

#[must_use]
pub fn page_back_label(cr: &ChangeRequest) -> String {
    format!("‹ {}#{}", cr.key.repo.name, cr.key.number)
}

#[must_use]
pub fn tab_label(tab: &Tab, count: usize) -> String {
    format!(" {} {count} ", tab.label())
}

#[must_use]
pub fn fit_scroll(scroll: usize, cursor: usize, heights: &[usize], height: usize) -> usize {
    if cursor < scroll {
        return cursor;
    }
    let mut top = scroll;
    let span = |from: usize| -> usize {
        heights
            .iter()
            .skip(from)
            .take(cursor.saturating_sub(from).saturating_add(1))
            .sum()
    };
    while top < cursor && span(top) > height.max(1) {
        top = top.saturating_add(1);
    }
    top
}

pub fn update(app: &mut App, event: Event) -> Vec<Effect> {
    if app.flash.as_ref().is_some_and(|f| app.now >= f.until) {
        app.flash = None;
    }
    let effects = match event {
        Event::Key(key) if key.kind != KeyEventKind::Release => on_key(app, key),
        Event::Key(_) => Vec::new(),
        Event::Mouse(mouse) => on_mouse(app, mouse),
        Event::Resize(w, h) => {
            app.size = (w, h);
            Vec::new()
        }
        Event::Focus(focused) => on_focus(app, focused),
        Event::Tick => {
            if app.sync_due() {
                app.start_sync()
            } else {
                Vec::new()
            }
        }
        Event::Synced(result) => on_synced(app, result),
        Event::Approved(results) => on_approved(app, results),
        Event::Merged(key, result) => on_merged(app, &key, result),
        Event::Detail {
            key,
            head,
            result,
            cached,
        } => {
            let slot = app.store.details.entry(key.clone()).or_default();
            let remember = remember(&result, cached, &head, page::detail_slot(&key));
            slot.finish(head, result, app.now, cached);
            remember.into_iter().collect()
        }
        Event::Files {
            key,
            head,
            result,
            cached,
        } => {
            let slot = app.store.files.entry(key.clone()).or_default();
            let remember = remember(&result, cached, &head, page::files_slot(&key));
            slot.finish(head, result, app.now, cached);
            remember.into_iter().collect()
        }
        Event::Edited { purpose, text } => {
            text.map_or_else(Vec::new, |t| review::apply(app, purpose, &t))
        }
        Event::Posted { key, what, result } => review::on_posted(app, &key, what, result),
        Event::Image { key, result } => {
            let head = cr_head(app, &key.cr);
            if let Some(head) = head {
                app.store
                    .images
                    .entry(key)
                    .or_default()
                    .finish(head, result, app.now, false);
            }
            Vec::new()
        }
        Event::Diff { key, result } => {
            let head = key.head.clone();
            app.store
                .diffs
                .entry(key)
                .or_default()
                .finish(head, result, app.now, false);
            Vec::new()
        }
    };
    let mut effects = effects;
    let rows = app.rows();
    let cursor = app.cursor_in(&rows);
    app.set_cursor(&rows, cursor);
    let heights: Vec<usize> = rows.iter().map(|r| app.row_height(r)).collect();
    app.scroll = fit_scroll(app.scroll, cursor, &heights, app.list_height());
    effects.extend(ensure(app).into_iter().map(Effect::Fetch));
    effects
}

fn cr_head(app: &App, key: &CrKey) -> Option<CommitSha> {
    app.data
        .as_ref()
        .and_then(|d| d.get(key))
        .map(|cr| cr.head_sha.clone())
}

fn remember<T: serde::Serialize>(
    result: &Result<T, String>,
    cached: bool,
    head: &CommitSha,
    slot: String,
) -> Option<Effect> {
    let value = result.as_ref().ok().filter(|_| !cached)?;
    let json = serde_json::to_string(&page::Stored {
        head: head.clone(),
        value,
    })
    .ok()?;
    Some(Effect::Remember(slot, json))
}

/// Asks for whatever the screen shows but the store lacks: the open PR's detail,
/// files and selected diff, or the previewed PR's detail once the cursor rests.
fn ensure(app: &mut App) -> Vec<Want> {
    let Some(cr) = app.cursor_cr().cloned() else {
        return Vec::new();
    };
    let now = app.now;
    let mut wants = Vec::new();
    if app.mode != Mode::Detail {
        if app.areas().detail.is_none() {
            return wants;
        }
        let keys: Vec<CrKey> = app
            .data
            .as_ref()
            .map_or_else(Vec::new, |d| d.crs.iter().map(|c| c.key.clone()).collect());
        for key in &keys {
            wants.extend(app.store.warm(key));
        }
        for near in app.neighbours(PREFETCH_AROUND) {
            wants.extend(app.store.prefetch_detail(&near.key, &near.head_sha, now));
        }
        match &app.preview {
            Some((key, since)) if key == &cr.key => {
                if now.duration_since(*since) >= PREVIEW_AFTER {
                    wants.extend(app.store.want_detail(&cr, app.sync.last_ok, now));
                }
            }
            Some(_) | None => {
                app.preview = Some((cr.key.clone(), now));
                app.preview_scroll = 0;
            }
        }
        return wants;
    }
    app.page.follow(&cr.key);
    wants.extend(app.store.want_detail(&cr, app.sync.last_ok, now));
    wants.extend(app.store.want_files(&cr.key, &cr.head_sha, now));
    if app.page.tab == PageTab::Overview && app.images_ready {
        let width = page_view::page_areas(app.page_body(), PageTab::Overview)
            .body
            .width;
        let urls: Vec<String> =
            page_view::current_detail(app, &cr).map_or_else(Vec::new, |d| d.images.clone());
        for (index, url) in urls.into_iter().enumerate() {
            let key = page::ImageKey {
                cr: cr.key.clone(),
                index,
                width,
            };
            wants.extend(app.store.want_image(page::ImageJob { key, url }, now));
        }
    }
    if app.page.tab == PageTab::Files {
        let count = page_view::current_files(app, &cr).map_or(0, <[ChangedFile]>::len);
        app.page.file = app.page.file.min(count.saturating_sub(1));
        let body = page_view::page_areas(app.page_body(), PageTab::Files).body;
        // Native diffs are cheap, so every open file renders; external tools cost a
        // process each (difft also two fetches), so they render near the cursor only.
        let near = if app.page.engine == crate::diff::Engine::Native {
            0..count
        } else {
            app.page.file.saturating_sub(1)..app.page.file.saturating_add(3).min(count)
        };
        let files: Vec<ChangedFile> =
            page_view::current_files(app, &cr).map_or_else(Vec::new, <[ChangedFile]>::to_vec);
        for index in near {
            let open = files
                .get(index)
                .is_some_and(|f| !page_view::folded(app, &cr, f));
            if open && let Ok(job) = page_view::diff_job(app, &cr, index, body.width) {
                wants.extend(app.store.want_diff(job, now));
            }
        }
    }
    wants
}

fn on_focus(app: &mut App, focused: bool) -> Vec<Effect> {
    app.focused = focused;
    if !focused {
        app.unfocused_since = Some(app.now);
        return Vec::new();
    }
    app.unfocused_since = None;
    let stale = app
        .sync
        .last_ok
        .is_none_or(|t| app.age(t) >= STALE_AT_START);
    if stale && app.sync_due_ignoring_interval() {
        app.start_sync()
    } else {
        Vec::new()
    }
}

impl App {
    fn sync_due_ignoring_interval(&self) -> bool {
        !self.sync.in_flight && self.sync.backoff_until.is_none_or(|t| self.now >= t)
    }
}

fn on_synced(app: &mut App, result: Result<Inbox, ForgeError>) -> Vec<Effect> {
    app.sync.in_flight = false;
    match result {
        Ok(inbox) => {
            app.sync.last_ok = Some(app.now);
            app.sync.failures = 0;
            app.sync.backoff_until = None;
            app.sync.error = None;
            if inbox.budget.is_some() {
                app.sync.budget = inbox.budget;
            }
            let snapshot = Snapshot {
                viewer: inbox.viewer.clone(),
                crs: inbox.crs.clone(),
                synced_at: app.now,
                budget: app.sync.budget,
            };
            let data = Data::new(inbox.viewer, inbox.crs);
            app.selected.retain(|k| data.get(k).is_some());
            let label = app.current_tab().label().to_owned();
            app.tabs = build_tabs(&app.config, Some(&data));
            app.tab = app
                .tabs
                .iter()
                .position(|t| t.label() == label)
                .unwrap_or(0);
            app.apply_pending_tab();
            app.data = Some(data);
            app.refilter();
            vec![Effect::Save(Box::new(snapshot))]
        }
        Err(err) => {
            app.sync.failures = app.sync.failures.saturating_add(1);
            let backoff_until = match &err {
                ForgeError::RateLimited { reset_at } => *reset_at,
                ForgeError::NoToken
                | ForgeError::Unauthorized
                | ForgeError::Status { .. }
                | ForgeError::Http(_)
                | ForgeError::Decode(_)
                | ForgeError::Domain(_)
                | ForgeError::Api(_) => {
                    let exp = app.sync.failures.min(5);
                    let wait = SignedDuration::from_secs(30)
                        .saturating_mul(1_i32 << exp)
                        .min(MAX_BACKOFF);
                    app.now.checked_add(wait).unwrap_or(app.now)
                }
            };
            app.sync.backoff_until = Some(backoff_until);
            app.sync.error = Some(err.to_string());
            Vec::new()
        }
    }
}

fn on_approved(app: &mut App, results: Vec<ApprovalResult>) -> Vec<Effect> {
    let mut failed = Vec::new();
    let mut ok = 0_usize;
    for (key, result) in results {
        match result {
            Ok(()) => {
                ok = ok.saturating_add(1);
                app.selected.remove(&key);
                if let Some(data) = app.data.as_mut() {
                    data.reviewed(&key);
                }
            }
            Err(e) => failed.push(format!("{key}: {e}")),
        }
    }
    match failed.first() {
        None => app.say(format!("approved {ok}"), false),
        Some(first) => app.say(
            format!("approved {ok}, {} failed — {first}", failed.len()),
            true,
        ),
    }
    if app.sync.in_flight {
        Vec::new()
    } else {
        app.start_sync()
    }
}

fn on_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if ctrl && key.code == KeyCode::Char('c') {
        return vec![Effect::Quit];
    }
    match app.mode.clone() {
        Mode::Normal => normal_key(app, key.code, ctrl),
        Mode::Filter => {
            filter_key(app, key.code, ctrl);
            Vec::new()
        }
        Mode::Confirm(plan) => confirm_key(app, key.code, &plan),
        Mode::Merge(cr, back) => merge_key(app, key.code, &cr, back),
        Mode::Help => {
            app.mode = Mode::Normal;
            Vec::new()
        }
        Mode::Detail => detail_key(app, key.code, ctrl),
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a key table ignores every unbound key; listing all KeyCode variants adds nothing"
)]
fn filter_key(app: &mut App, code: KeyCode, ctrl: bool) {
    match code {
        KeyCode::Esc => {
            app.filter.clear();
            app.mode = Mode::Normal;
        }
        KeyCode::Enter => app.mode = Mode::Normal,
        KeyCode::Backspace => {
            app.filter.pop();
        }
        KeyCode::Char('u') if ctrl => app.filter.clear(),
        KeyCode::Char(c) if !ctrl => app.filter.push(c),
        _ => return,
    }
    app.refilter();
}

fn plan_merge(app: &mut App, back: bool) {
    let Some(cr) = app.cursor_cr().cloned() else {
        return;
    };
    if !cr.can_merge {
        app.say("you cannot merge this pull request", true);
    } else if cr.mergeable == crate::domain::Mergeability::Conflicting {
        app.say("this pull request conflicts with its base", true);
    } else {
        app.mode = Mode::Merge(cr.key, back);
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a key table ignores every unbound key; listing all KeyCode variants adds nothing"
)]
fn merge_key(app: &mut App, code: KeyCode, key: &CrKey, back: bool) -> Vec<Effect> {
    let after = if back { Mode::Detail } else { Mode::Normal };
    match code {
        KeyCode::Char('y') | KeyCode::Enter => {
            app.mode = after;
            let Some(cr) = app.data.as_ref().and_then(|d| d.get(key)).cloned() else {
                return Vec::new();
            };
            app.say(format!("merging {}…", cr.key), false);
            vec![Effect::Merge(Box::new(cr))]
        }
        KeyCode::Char('n' | 'q') | KeyCode::Esc => {
            app.mode = after;
            Vec::new()
        }
        _ => Vec::new(),
    }
}

fn on_merged(
    app: &mut App,
    key: &CrKey,
    result: Result<crate::forge::MergeOutcome, String>,
) -> Vec<Effect> {
    match result {
        Ok(crate::forge::MergeOutcome::Merged) => {
            if app.mode == Mode::Detail && app.cursor_cr().is_some_and(|c| &c.key == key) {
                app.mode = Mode::Normal;
            }
            if let Some(data) = app.data.as_mut() {
                data.remove(key);
            }
            app.say(format!("merged {key}"), false);
        }
        Ok(crate::forge::MergeOutcome::Queued) => {
            app.say(format!("{key} joined the merge queue"), false);
        }
        Err(e) => app.say(format!("merge failed: {e}"), true),
    }
    Vec::new()
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a key table ignores every unbound key; listing all KeyCode variants adds nothing"
)]
fn confirm_key(app: &mut App, code: KeyCode, plan: &BulkPlan) -> Vec<Effect> {
    match code {
        KeyCode::Char('y') | KeyCode::Enter => {
            app.mode = Mode::Normal;
            let Some(data) = &app.data else {
                return Vec::new();
            };
            let crs: Vec<ChangeRequest> = plan
                .approve
                .iter()
                .filter_map(|k| data.get(k))
                .cloned()
                .collect();
            app.say(format!("approving {}…", crs.len()), false);
            vec![Effect::Approve(crs)]
        }
        KeyCode::Char('n' | 'q') | KeyCode::Esc => {
            app.mode = Mode::Normal;
            Vec::new()
        }
        _ => Vec::new(),
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a key table ignores every unbound key; listing all KeyCode variants adds nothing"
)]
fn normal_key(app: &mut App, code: KeyCode, ctrl: bool) -> Vec<Effect> {
    let rows = app.rows();
    let cursor = app.cursor_in(&rows);
    let half = app.list_height() / 2;
    match code {
        KeyCode::Char('q') => return vec![Effect::Quit],
        KeyCode::Char('j') | KeyCode::Down => app.set_cursor(&rows, cursor.saturating_add(1)),
        KeyCode::Char('k') | KeyCode::Up => app.set_cursor(&rows, cursor.saturating_sub(1)),
        KeyCode::Char('g') | KeyCode::Home => app.set_cursor(&rows, 0),
        KeyCode::Char('G') | KeyCode::End => app.set_cursor(&rows, usize::MAX),
        KeyCode::Char('d') if ctrl => app.set_cursor(&rows, cursor.saturating_add(half)),
        KeyCode::Char('u') if ctrl => app.set_cursor(&rows, cursor.saturating_sub(half)),
        KeyCode::PageDown => app.set_cursor(&rows, cursor.saturating_add(half.saturating_mul(2))),
        KeyCode::PageUp => app.set_cursor(&rows, cursor.saturating_sub(half.saturating_mul(2))),
        KeyCode::Char(']') => jump_header(app, &rows, cursor, true),
        KeyCode::Char('[') => jump_header(app, &rows, cursor, false),
        KeyCode::Tab => {
            let next = app.tab.saturating_add(1);
            switch_tab(app, if next < app.tabs.len() { next } else { 0 });
        }
        KeyCode::BackTab => {
            let n = app.tabs.len().max(1);
            switch_tab(app, app.tab.checked_sub(1).unwrap_or(n.saturating_sub(1)));
        }
        KeyCode::Char('h') | KeyCode::Left => step_out(app, &rows, cursor),
        KeyCode::Char('l') | KeyCode::Right => step_in(app, &rows, cursor),
        KeyCode::Char('-') => app
            .collapsed_sections
            .extend(app.config.sections.iter().copied()),
        KeyCode::Char('=') => app.collapsed_sections.clear(),
        KeyCode::Char(d @ '1'..='9') => {
            let i = usize::from(u8::try_from(d).unwrap_or(b'1').saturating_sub(b'1'));
            if i < app.tabs.len() {
                switch_tab(app, i);
            }
        }
        KeyCode::Enter => match rows.get(cursor) {
            Some(Row::Header { .. }) => fold(app, rows.get(cursor), None),
            Some(Row::Cr { .. }) => app.mode = Mode::Detail,
            None => {}
        },
        KeyCode::Char('o') => return open_cursor(app),
        KeyCode::Char(' ') => match rows.get(cursor) {
            Some(Row::Cr {
                key, ghost: false, ..
            }) => {
                toggle(&mut app.selected, key);
                app.set_cursor(&rows, cursor.saturating_add(1));
            }
            Some(Row::Header { .. }) => fold(app, rows.get(cursor), None),
            Some(Row::Cr { ghost: true, .. }) | None => {}
        },
        KeyCode::Char('a') => select_visible(app, &rows),
        KeyCode::Char('A') => plan_approval(app),
        KeyCode::Char('p') => app.show_preview = !app.show_preview,
        KeyCode::Char('}') => {
            app.preview_scroll = app.preview_scroll.saturating_add(10);
        }
        KeyCode::Char('{') => app.preview_scroll = app.preview_scroll.saturating_sub(10),
        KeyCode::Char('M') => plan_merge(app, false),
        KeyCode::Char('r') => return manual_refresh(app),
        KeyCode::Char('/') => app.mode = Mode::Filter,
        KeyCode::Char('?') => app.mode = Mode::Help,
        KeyCode::Char('z') => {
            app.density = match app.density {
                Density::Compact => Density::Comfy,
                Density::Comfy => Density::Compact,
            };
        }
        KeyCode::Esc => {
            if !app.selected.is_empty() {
                app.selected.clear();
            } else if !app.filter.is_empty() {
                app.filter.clear();
                app.refilter();
            }
        }
        _ => {}
    }
    Vec::new()
}

fn toggle(set: &mut BTreeSet<CrKey>, key: &CrKey) {
    if !set.remove(key) {
        set.insert(key.clone());
    }
}

fn jump_header(app: &mut App, rows: &[Row], cursor: usize, forward: bool) {
    let is_header = |r: &&Row| matches!(r, Row::Header { .. });
    let target = if forward {
        rows.iter()
            .enumerate()
            .skip(cursor.saturating_add(1))
            .find(|(_, r)| is_header(r))
            .map(|(i, _)| i)
    } else {
        rows.iter()
            .enumerate()
            .take(cursor)
            .rev()
            .find(|(_, r)| is_header(r))
            .map(|(i, _)| i)
    };
    if let Some(i) = target {
        app.set_cursor(rows, i);
    }
}

fn switch_tab(app: &mut App, tab: usize) {
    app.pending_tab = None;
    if tab != app.tab {
        app.tab = tab;
        app.cursor = 0;
        app.cursor_id = None;
        app.scroll = 0;
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a key table ignores every unbound key; listing all KeyCode variants adds nothing"
)]
fn detail_key(app: &mut App, code: KeyCode, ctrl: bool) -> Vec<Effect> {
    if app.page.input.is_some() {
        return review::input_key(app, code, ctrl);
    }
    let Some(cr) = app.cursor_cr().cloned() else {
        app.mode = Mode::Normal;
        return Vec::new();
    };
    if app.page.picking_verdict {
        review::verdict_key(app, &cr, code);
        return Vec::new();
    }
    let height = usize::from(
        page_view::page_areas(app.page_body(), app.page.tab)
            .body
            .height,
    );
    let half = (height / 2).max(1);
    let page = height.max(2).saturating_sub(1);
    let tab = app.page.tab;
    let files = tab == PageTab::Files;
    match code {
        KeyCode::Esc if app.page.mark.is_some() => app.page.mark = None,
        KeyCode::Esc | KeyCode::Char('h' | 'q') | KeyCode::Left => app.mode = Mode::Normal,
        KeyCode::Tab => switch_page(app, tab.cycle(true)),
        KeyCode::BackTab => switch_page(app, tab.cycle(false)),
        KeyCode::Char('1') => switch_page(app, PageTab::Overview),
        KeyCode::Char('2') => switch_page(app, PageTab::Files),
        KeyCode::Char('3') => switch_page(app, PageTab::Checks),
        KeyCode::Char('J') => next_cr(app, true),
        KeyCode::Char('K') => next_cr(app, false),
        KeyCode::Char('o') => return open_page(app, &cr),
        KeyCode::Char('M') => plan_merge(app, true),
        KeyCode::Enter if tab == PageTab::Checks => return open_page(app, &cr),
        KeyCode::Char('d') if ctrl => move_page(app, &cr, half, true),
        KeyCode::Char('u') if ctrl => move_page(app, &cr, half, false),
        KeyCode::Char('j') | KeyCode::Down => move_page(app, &cr, 1, true),
        KeyCode::Char('k') | KeyCode::Up => move_page(app, &cr, 1, false),
        KeyCode::PageDown | KeyCode::Char(' ') => move_page(app, &cr, page, true),
        KeyCode::PageUp => move_page(app, &cr, page, false),
        KeyCode::Char('g') | KeyCode::Home => move_page(app, &cr, usize::MAX, false),
        KeyCode::Char('G') | KeyCode::End => move_page(app, &cr, usize::MAX, true),
        KeyCode::Char(']') if files => step_file(app, &cr, true),
        KeyCode::Char('[') if files => step_file(app, &cr, false),
        KeyCode::Char('d') if files => app.page.engine = app.page.engine.next(),
        KeyCode::Char('s') if files => app.page.split = !app.page.split,
        KeyCode::Char('e') if app.page.tab == PageTab::Overview => {
            app.page.expanded = !app.page.expanded;
        }
        KeyCode::Char('L') if files => review::start_lang(app, &cr),
        KeyCode::Char('v' | 'V') if files => review::toggle_mark(app),
        KeyCode::Char('c') | KeyCode::Enter if files => {
            review::start_comment(app, &cr, DraftKind::Comment);
        }
        KeyCode::Char('n') if files => review::start_comment(app, &cr, DraftKind::Note),
        KeyCode::Char('x') if files => return review::delete_draft(app, &cr),
        KeyCode::Char('m') if files => return review::toggle_viewed(app, &cr),
        KeyCode::Char('R') if files => review::start_reply(app, &cr),
        KeyCode::Char('T') if files => return review::toggle_resolved(app, &cr),
        KeyCode::Char('S') => review::start_submit(app),
        KeyCode::Char('X') => return review::export(app, &cr),
        KeyCode::Char('r') => {
            if let Some(slot) = app.store.details.get_mut(&cr.key) {
                slot.head = None;
            }
            if let Some(slot) = app.store.files.get_mut(&cr.key) {
                slot.head = None;
            }
        }
        _ => {}
    }
    Vec::new()
}

fn switch_page(app: &mut App, tab: PageTab) {
    if app.page.tab != tab {
        app.page.tab = tab;
        app.page.scroll = 0;
    }
}

fn step_file(app: &mut App, cr: &ChangeRequest, forward: bool) {
    review::jump_file(app, cr, forward);
}

fn move_page(app: &mut App, cr: &ChangeRequest, by: usize, forward: bool) {
    if app.page.tab == PageTab::Files {
        review::move_cursor(app, cr, by, forward);
        return;
    }
    let body = page_view::page_areas(app.page_body(), app.page.tab).body;
    let height = usize::from(body.height);
    if app.page.tab == PageTab::Checks {
        let Some(detail) = page_view::current_detail(app, cr) else {
            return;
        };
        let count = detail.checks.len();
        let check = if forward {
            app.page
                .check
                .saturating_add(by)
                .min(count.saturating_sub(1))
        } else {
            app.page.check.saturating_sub(by)
        };
        let line = page_view::check_line(detail, check);
        let total = page_view::check_line(detail, count).saturating_add(1);
        app.page.check = check;
        app.page.scroll = fit_scroll(app.page.scroll, line, &vec![1; total], height);
        return;
    }
    let total = page_view::body_lines(app, cr, body).len();
    let max = total.saturating_sub(height);
    app.page.scroll = if forward {
        app.page.scroll.saturating_add(by).min(max)
    } else {
        app.page.scroll.min(max).saturating_sub(by)
    };
}

fn open_page(app: &App, cr: &ChangeRequest) -> Vec<Effect> {
    let url = match app.page.tab {
        PageTab::Checks => page_view::current_detail(app, cr).and_then(|d| {
            page_view::sorted_checks(d)
                .get(app.page.check)
                .and_then(|c| c.url.clone())
        }),
        PageTab::Files => WebUrl::parse(format!("{}/files", cr.url.as_str())).ok(),
        PageTab::Overview => None,
    };
    vec![Effect::Open(url.unwrap_or_else(|| cr.url.clone()))]
}

fn next_cr(app: &mut App, forward: bool) {
    let rows = app.rows();
    let cursor = app.cursor_in(&rows);
    let is_cr = |r: &&Row| matches!(r, Row::Cr { .. });
    let target = if forward {
        rows.iter()
            .enumerate()
            .skip(cursor.saturating_add(1))
            .find(|(_, r)| is_cr(r))
    } else {
        rows.iter()
            .enumerate()
            .take(cursor)
            .rev()
            .find(|(_, r)| is_cr(r))
    };
    if let Some((i, _)) = target {
        app.set_cursor(&rows, i);
    }
}

fn step_out(app: &mut App, rows: &[Row], cursor: usize) {
    let row = rows.get(cursor);
    match row {
        Some(
            Row::Header {
                collapsed: false, ..
            }
            | Row::Cr {
                expandable: true,
                expanded: true,
                ..
            },
        ) => {
            fold(app, row, Some(true));
        }
        Some(Row::Cr { depth, .. }) => {
            let parent = rows
                .iter()
                .enumerate()
                .take(cursor)
                .rev()
                .find(|(_, r)| match r {
                    Row::Header { .. } => true,
                    Row::Cr { depth: d, .. } => d < depth,
                });
            if let Some((i, _)) = parent {
                app.set_cursor(rows, i);
            }
        }
        Some(Row::Header {
            collapsed: true, ..
        })
        | None => {}
    }
}

fn step_in(app: &mut App, rows: &[Row], cursor: usize) {
    let row = rows.get(cursor);
    match row {
        Some(
            Row::Header {
                collapsed: true, ..
            }
            | Row::Cr {
                expandable: true,
                expanded: false,
                ..
            },
        ) => {
            fold(app, row, Some(false));
        }
        Some(
            Row::Header {
                collapsed: false, ..
            }
            | Row::Cr {
                expandable: true,
                expanded: true,
                ..
            },
        ) => {
            if matches!(rows.get(cursor.saturating_add(1)), Some(Row::Cr { .. })) {
                app.set_cursor(rows, cursor.saturating_add(1));
            }
        }
        Some(Row::Cr {
            expandable: false, ..
        }) => app.mode = Mode::Detail,
        None => {}
    }
}

fn fold(app: &mut App, row: Option<&Row>, collapse: Option<bool>) {
    let apply = |set_has: bool| collapse.unwrap_or(!set_has);
    match row {
        Some(Row::Header { section, .. }) => {
            let want = apply(app.collapsed_sections.contains(section));
            if want {
                app.collapsed_sections.insert(*section);
            } else {
                app.collapsed_sections.remove(section);
            }
        }
        Some(Row::Cr {
            key,
            expandable: true,
            ..
        }) => {
            let want = apply(app.collapsed_nodes.contains(key));
            if want {
                app.collapsed_nodes.insert(key.clone());
            } else {
                app.collapsed_nodes.remove(key);
            }
        }
        Some(Row::Cr {
            expandable: false, ..
        })
        | None => {}
    }
}

fn open_cursor(app: &App) -> Vec<Effect> {
    app.cursor_cr()
        .map_or_else(Vec::new, |cr| vec![Effect::Open(cr.url.clone())])
}

fn select_visible(app: &mut App, rows: &[Row]) {
    let before = app.selected.len();
    for row in rows {
        if let Row::Cr {
            key, ghost: false, ..
        } = row
        {
            app.selected.insert(key.clone());
        }
    }
    let added = app.selected.len().saturating_sub(before);
    app.say(
        format!("selected {added} more ({} total)", app.selected.len()),
        false,
    );
}

fn plan_approval(app: &mut App) {
    let Some(data) = &app.data else { return };
    let keys: Vec<CrKey> = if app.selected.is_empty() {
        app.cursor_cr()
            .map_or_else(Vec::new, |cr| vec![cr.key.clone()])
    } else {
        app.selected.iter().cloned().collect()
    };
    let mut plan = BulkPlan {
        approve: Vec::new(),
        skipped: Vec::new(),
    };
    for key in keys {
        match data.get(&key) {
            Some(cr) if cr.author == data.viewer => plan.skipped.push((key, "yours")),
            Some(_) => plan.approve.push(key),
            None => plan.skipped.push((key, "no longer open")),
        }
    }
    if plan.approve.is_empty() {
        app.say("nothing to approve", true);
    } else {
        app.mode = Mode::Confirm(plan);
    }
}

fn manual_refresh(app: &mut App) -> Vec<Effect> {
    if app.sync.in_flight {
        return Vec::new();
    }
    if let Some(until) = app.sync.backoff_until.filter(|t| app.now < *t) {
        let wait = until.duration_since(app.now);
        app.say(
            format!("backing off, next try in {}", short_duration(wait)),
            true,
        );
        return Vec::new();
    }
    if app
        .sync
        .last_attempt
        .is_some_and(|t| app.age(t) < REFRESH_DEBOUNCE)
    {
        app.say("just refreshed", false);
        return Vec::new();
    }
    app.start_sync()
}

fn on_mouse(app: &mut App, mouse: MouseEvent) -> Vec<Effect> {
    if app.mode == Mode::Detail {
        page_mouse(app, mouse);
        return Vec::new();
    }
    if app.mode != Mode::Normal {
        return Vec::new();
    }
    let areas = app.areas();
    let pos = Position::new(mouse.column, mouse.row);
    let rows = app.rows();
    let cursor = app.cursor_in(&rows);
    match mouse.kind {
        MouseEventKind::ScrollDown if areas.list.contains(pos) => {
            app.set_cursor(&rows, cursor.saturating_add(3));
        }
        MouseEventKind::ScrollUp if areas.list.contains(pos) => {
            app.set_cursor(&rows, cursor.saturating_sub(3));
        }
        MouseEventKind::ScrollDown if areas.detail.is_some_and(|d| d.contains(pos)) => {
            app.preview_scroll = app.preview_scroll.saturating_add(3);
        }
        MouseEventKind::ScrollUp if areas.detail.is_some_and(|d| d.contains(pos)) => {
            app.preview_scroll = app.preview_scroll.saturating_sub(3);
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some(i) = areas.tab_hits.iter().position(|r| r.contains(pos)) {
                switch_tab(app, i);
            } else if areas.list.contains(pos) {
                let offset = usize::from(pos.y.saturating_sub(areas.list.y));
                let Some(index) = app.row_at(&rows, offset) else {
                    return Vec::new();
                };
                let Some(row) = rows.get(index) else {
                    return Vec::new();
                };
                app.set_cursor(&rows, index);
                let x = pos
                    .x
                    .saturating_sub(areas.list.x)
                    .saturating_sub(app.bar_w());
                click_row(app, row, x);
            }
        }
        MouseEventKind::Down(_)
        | MouseEventKind::Up(_)
        | MouseEventKind::Drag(_)
        | MouseEventKind::Moved
        | MouseEventKind::ScrollDown
        | MouseEventKind::ScrollUp
        | MouseEventKind::ScrollLeft
        | MouseEventKind::ScrollRight => {}
    }
    Vec::new()
}

fn page_mouse(app: &mut App, mouse: MouseEvent) {
    let Some(cr) = app.cursor_cr().cloned() else {
        return;
    };
    let pos = Position::new(mouse.column, mouse.row);
    let areas = page_view::page_areas(app.page_body(), app.page.tab);
    match mouse.kind {
        MouseEventKind::ScrollDown if areas.files.is_some_and(|f| f.contains(pos)) => {
            step_file(app, &cr, true);
        }
        MouseEventKind::ScrollUp if areas.files.is_some_and(|f| f.contains(pos)) => {
            step_file(app, &cr, false);
        }
        MouseEventKind::ScrollDown => move_page(app, &cr, 3, true),
        MouseEventKind::ScrollUp => move_page(app, &cr, 3, false),
        MouseEventKind::Down(MouseButton::Left) => {
            let (back, hits) = app.page_hits(&cr);
            if back.contains(pos) {
                app.mode = Mode::Normal;
            } else if let Some(i) = hits.iter().position(|r| r.contains(pos)) {
                if let Some(tab) = PageTab::ALL.get(i) {
                    switch_page(app, *tab);
                }
            } else if let Some(files) = areas.files.filter(|f| f.contains(pos)) {
                let count = page_view::current_files(app, &cr).map_or(0, <[ChangedFile]>::len);
                let height = usize::from(files.height);
                let start = app
                    .page
                    .file
                    .saturating_sub(height.saturating_sub(1) / 2)
                    .min(count.saturating_sub(height));
                let index = start.saturating_add(usize::from(pos.y.saturating_sub(files.y)));
                if index < count {
                    review::jump_to(app, &cr, index);
                }
            } else if areas.body.contains(pos) {
                let row = app
                    .page
                    .scroll
                    .saturating_add(usize::from(pos.y.saturating_sub(areas.body.y)));
                review::page_click(app, &cr, row, false);
            }
        }
        MouseEventKind::Drag(MouseButton::Left) if areas.body.contains(pos) => {
            let row = app
                .page
                .scroll
                .saturating_add(usize::from(pos.y.saturating_sub(areas.body.y)));
            review::page_click(app, &cr, row, true);
        }
        MouseEventKind::Down(_)
        | MouseEventKind::Up(_)
        | MouseEventKind::Drag(_)
        | MouseEventKind::Moved
        | MouseEventKind::ScrollLeft
        | MouseEventKind::ScrollRight => {}
    }
}

fn click_row(app: &mut App, row: &Row, x: u16) {
    match row {
        Row::Header { .. } => fold(app, Some(row), None),
        Row::Cr {
            key, ghost, depth, ..
        } => {
            let chevron_at = MARKER_W.saturating_add(depth.saturating_mul(INDENT_W));
            if x < MARKER_W && !ghost {
                toggle(&mut app.selected, key);
            } else if (chevron_at..chevron_at.saturating_add(INDENT_W)).contains(&x) {
                fold(app, Some(row), None);
            }
        }
    }
}

#[must_use]
pub fn short_duration(d: SignedDuration) -> String {
    let secs = d.as_secs().max(0);
    match secs {
        0..60 => format!("{secs}s"),
        60..3_600 => format!("{}m", secs / 60),
        3_600..86_400 => format!("{}h", secs / 3_600),
        86_400..604_800 => format!("{}d", secs / 86_400),
        604_800..31_536_000 => format!("{}w", secs / 604_800),
        _ => format!("{}y", secs / 31_536_000),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::tests::{cr, login};
    use crate::domain::{Mergeability, ReviewAsk, ReviewStatus};

    const T0: Timestamp = Timestamp::UNIX_EPOCH;

    fn at(secs: i64) -> Timestamp {
        T0.checked_add(SignedDuration::from_secs(secs))
            .unwrap_or(T0)
    }

    fn app() -> App {
        let mut ready = cr("acme/api", 1, "main", "a");
        ready.review = ReviewStatus::Approved;
        let child = cr("acme/api", 2, "a", "b");
        let mut ask = cr("acme/web", 3, "main", "c");
        ask.author = login("bob");
        ask.ask = ReviewAsk::Direct;
        let mut ext = cr("rust/x", 4, "main", "d");
        ext.author = login("carol");
        ext.ask = ReviewAsk::Direct;
        ext.mergeable = Mergeability::Unknown;
        let snap = Snapshot {
            viewer: login("alice"),
            crs: vec![ready, child, ask, ext],
            synced_at: T0,
            budget: None,
        };
        let config = Config {
            density: Density::Compact,
            tabs: vec![TabSpec {
                name: crate::domain::TabName::parse("work").unwrap_or_else(|e| unreachable!("{e}")),
                repos: vec![
                    crate::domain::RepoPattern::parse("acme/*")
                        .unwrap_or_else(|e| unreachable!("{e}")),
                ],
                exclude: Vec::new(),
            }],
            collapsed: Vec::new(),
            ..Config::default()
        };
        App::new(config, Some(snap), (100, 30), T0)
    }

    fn key(c: char) -> Event {
        Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
    }

    #[test]
    fn detail_should_stay_fresh_while_the_list_shows_no_change() {
        let mut store = crate::page::Store::default();
        let mut pr = cr("acme/api", 1, "main", "a");
        pr.updated_at = at(0);
        assert!(store.want_detail(&pr, None, at(10)).is_some());
        if let Some(slot) = store.details.get_mut(&pr.key) {
            slot.finish(pr.head_sha.clone(), Ok(CrDetail::default()), at(10), false);
        }
        assert!(
            store.want_detail(&pr, None, at(200)).is_some(),
            "stale with no newer list"
        );
        if let Some(slot) = store.details.get_mut(&pr.key) {
            slot.finish(pr.head_sha.clone(), Ok(CrDetail::default()), at(10), false);
        }
        assert!(
            store.want_detail(&pr, Some(at(190)), at(200)).is_none(),
            "a list from 190s shows no edit since the fetch"
        );
        pr.updated_at = at(250);
        assert!(
            store.want_detail(&pr, Some(at(300)), at(400)).is_some(),
            "edited after the fetch"
        );
    }

    fn crs_in(app: &App, section: Section) -> Vec<(u64, bool)> {
        app.rows()
            .into_iter()
            .filter_map(|r| match r {
                Row::Cr {
                    section: s,
                    key,
                    ghost,
                    ..
                } if s == section => Some((key.number.get(), ghost)),
                Row::Cr { .. } | Row::Header { .. } => None,
            })
            .collect()
    }

    #[test]
    fn rows_should_show_a_ghost_parent_for_a_split_stack() {
        let app = app();
        assert_eq!(crs_in(&app, Section::ReadyToMerge), vec![(1, false)]);
        assert_eq!(crs_in(&app, Section::Waiting), vec![(1, true), (2, false)]);
        assert_eq!(crs_in(&app, Section::NeedsMyReview).len(), 2);
    }

    #[test]
    fn tabs_should_scope_rows() {
        let mut app = app();
        update(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
        );
        assert_eq!(app.current_tab().label(), "work");
        assert_eq!(crs_in(&app, Section::NeedsMyReview), vec![(3, false)]);
        let labels: Vec<&str> = app.tabs.iter().map(Tab::label).collect();
        assert_eq!(labels, vec!["All", "work", "acme", "Other"]);
        assert_eq!(app.tab_counts(), vec![4, 3, 3, 1]);

        update(&mut app, key('4'));
        assert_eq!(crs_in(&app, Section::NeedsMyReview), vec![(4, false)]);
        update(&mut app, key('9'));
        assert_eq!(app.tab, 3, "a digit past the last tab does nothing");
    }

    #[test]
    fn default_tab_should_open_first_even_when_it_appears_after_sync() {
        let mut config = app().config;
        config.default_tab = Some("ACME".to_owned());
        let mut fresh = App::new(config.clone(), None, (100, 30), T0);
        assert_eq!(fresh.current_tab().label(), "All", "owner tabs need data");
        let crs = app().data.map_or_else(Vec::new, |d| d.crs);
        let inbox = |crs| Inbox {
            viewer: login("alice"),
            crs,
            budget: None,
        };
        update(&mut fresh, Event::Synced(Ok(inbox(crs.clone()))));
        assert_eq!(fresh.current_tab().label(), "acme");

        let snap = Snapshot {
            viewer: login("alice"),
            crs: crs.clone(),
            synced_at: T0,
            budget: None,
        };
        let mut cached = App::new(config, Some(snap), (100, 30), T0);
        assert_eq!(cached.current_tab().label(), "acme");
        update(&mut cached, key('1'));
        update(&mut cached, Event::Synced(Ok(inbox(crs))));
        assert_eq!(cached.current_tab().label(), "All", "a manual choice wins");
    }

    #[test]
    fn owner_tabs_should_be_optional() {
        let mut app = app();
        app.config.owner_tabs = false;
        let labels: Vec<String> = build_tabs(&app.config, app.data.as_ref())
            .iter()
            .map(|t| t.label().to_owned())
            .collect();
        assert_eq!(labels, vec!["All", "work"]);
    }

    #[test]
    fn h_and_l_should_walk_out_of_and_into_the_tree() {
        let mut app = app();
        let at_row = |app: &App| app.rows().get(app.cursor_in(&app.rows())).map(Row::id);
        let waiting_child = app
            .rows()
            .iter()
            .position(|r| {
                matches!(
                    r,
                    Row::Cr {
                        section: Section::Waiting,
                        ghost: false,
                        ..
                    }
                )
            })
            .unwrap_or_else(|| unreachable!("#2 is in Waiting"));
        let rows = app.rows();
        app.set_cursor(&rows, waiting_child);

        update(&mut app, key('h'));
        assert!(
            matches!(at_row(&app), Some(RowId::Cr(Section::Waiting, k)) if k.number.get() == 1),
            "child -> parent"
        );
        update(&mut app, key('h'));
        assert!(
            app.collapsed_nodes.iter().any(|k| k.number.get() == 1),
            "expanded parent -> collapse"
        );
        update(&mut app, key('h'));
        assert_eq!(
            at_row(&app),
            Some(RowId::Header(Section::Waiting)),
            "top level -> header"
        );
        update(&mut app, key('h'));
        assert!(
            app.collapsed_sections.contains(&Section::Waiting),
            "header -> collapse"
        );

        update(&mut app, key('l'));
        assert!(
            !app.collapsed_sections.contains(&Section::Waiting),
            "header -> expand"
        );
        update(&mut app, key('l'));
        assert!(
            matches!(at_row(&app), Some(RowId::Cr(Section::Waiting, _))),
            "open header -> first row"
        );
        update(&mut app, key('l'));
        assert!(app.collapsed_nodes.is_empty(), "collapsed parent -> expand");
        update(&mut app, key('l'));
        update(&mut app, key('l'));
        assert_eq!(app.mode, Mode::Detail, "leaf -> details");
        update(&mut app, key('h'));
        assert_eq!(app.mode, Mode::Normal);
    }

    #[test]
    fn enter_should_open_detail_and_o_the_browser() {
        let mut app = app();
        update(&mut app, key('j'));
        let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let fetches = update(&mut app, enter);
        assert_eq!(app.mode, Mode::Detail);
        assert!(
            matches!(
                fetches.as_slice(),
                [
                    Effect::Fetch(Want::Detail(..)),
                    Effect::Fetch(Want::Files(..))
                ]
            ),
            "{fetches:?}"
        );
        assert_eq!(update(&mut app, key('j')), vec![], "already fetching");
        let first = app.cursor_cr().map(|c| c.key.clone());
        update(&mut app, key('J'));
        assert_ne!(
            app.cursor_cr().map(|c| c.key.clone()),
            first,
            "J moves to the next PR"
        );
        assert!(matches!(
            update(&mut app, key('o')).as_slice(),
            [Effect::Open(_)]
        ));
        update(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
        );
        assert_eq!(app.page.tab, PageTab::Files);
        update(&mut app, key('h'));
        assert_eq!(app.mode, Mode::Normal);
    }

    #[test]
    fn dash_and_equals_should_fold_every_section() {
        let mut app = app();
        update(&mut app, key('-'));
        assert!(app.rows().iter().all(|r| matches!(
            r,
            Row::Header {
                collapsed: true,
                ..
            }
        )));
        update(&mut app, key('='));
        assert!(app.collapsed_sections.is_empty());
    }

    #[test]
    fn filter_should_narrow_and_esc_should_clear() {
        let mut app = app();
        for e in [key('/'), key('w'), key('e'), key('b')] {
            update(&mut app, e);
        }
        assert_eq!(crs_in(&app, Section::NeedsMyReview), vec![(3, false)]);
        update(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        );
        assert_eq!(crs_in(&app, Section::NeedsMyReview).len(), 2);
    }

    #[test]
    fn bulk_approve_should_confirm_exact_targets_and_skip_own() {
        let mut app = app();
        assert_eq!(update(&mut app, key('a')), vec![]);
        assert_eq!(app.selected.len(), 4, "every non-ghost row");
        update(&mut app, key('A'));
        let Mode::Confirm(plan) = app.mode.clone() else {
            unreachable!("confirm opens")
        };
        let mut approve: Vec<u64> = plan.approve.iter().map(|k| k.number.get()).collect();
        approve.sort_unstable();
        assert_eq!(approve, vec![3, 4]);
        assert_eq!(plan.skipped.len(), 2);

        let effects = update(&mut app, key('y'));
        let [Effect::Approve(crs)] = effects.as_slice() else {
            unreachable!("{effects:?}")
        };
        assert_eq!(crs.len(), 2);
        assert_eq!(app.mode, Mode::Normal);
    }

    #[test]
    fn bulk_approve_should_do_nothing_when_cancelled() {
        let mut app = app();
        update(&mut app, key('a'));
        update(&mut app, key('A'));
        assert_eq!(update(&mut app, key('n')), vec![]);
        assert_eq!(app.mode, Mode::Normal);
    }

    #[test]
    fn refresh_should_be_debounced_and_backed_off() {
        let mut app = app();
        app.now = at(1_000);
        assert_eq!(update(&mut app, key('r')), vec![Effect::Sync]);
        update(&mut app, Event::Synced(Err(ForgeError::Api("boom".into()))));
        app.now = at(1_005);
        assert_eq!(
            update(&mut app, key('r')),
            vec![],
            "debounced and backing off"
        );
        app.now = at(1_061);
        assert_eq!(
            update(&mut app, Event::Tick),
            vec![Effect::Sync],
            "backoff of 60s has passed"
        );
    }

    #[test]
    fn tick_should_follow_interval_and_pause_when_unfocused() {
        let mut app = app();
        app.now = at(60);
        assert_eq!(app.startup(), vec![], "cache is fresh");
        app.now = at(200);
        assert_eq!(
            app.startup(),
            vec![Effect::Sync],
            "cache older than two minutes"
        );
        let inbox = Inbox {
            viewer: login("alice"),
            crs: Vec::new(),
            budget: None,
        };
        let effects = update(&mut app, Event::Synced(Ok(inbox)));
        assert!(matches!(effects.as_slice(), [Effect::Save(_)]));
        app.now = at(499);
        assert_eq!(update(&mut app, Event::Tick), vec![]);
        app.now = at(500);
        assert_eq!(update(&mut app, Event::Tick), vec![Effect::Sync]);
        app.sync.in_flight = false;

        update(&mut app, Event::Focus(false));
        app.now = at(1_200);
        assert_eq!(
            update(&mut app, Event::Tick),
            vec![],
            "paused while unfocused"
        );
        assert_eq!(
            update(&mut app, Event::Focus(true)),
            vec![Effect::Sync],
            "stale on return"
        );
    }

    #[test]
    fn low_budget_should_wait_for_reset() {
        let mut app = app();
        app.sync.last_ok = Some(T0);
        app.sync.budget = Some(RateBudget {
            remaining: 50,
            limit: 5000,
            reset_at: at(10_000),
        });
        app.now = at(5_000);
        assert_eq!(update(&mut app, Event::Tick), vec![]);
        app.now = at(10_001);
        assert_eq!(update(&mut app, Event::Tick), vec![Effect::Sync]);
    }

    #[test]
    fn click_should_switch_tabs_and_toggle_selection() {
        let mut app = app();
        let hits = app.areas().tab_hits;
        let personal = hits.get(2).copied().unwrap_or_default();
        let click = |x, y| {
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            })
        };
        update(&mut app, click(personal.x, 0));
        assert_eq!(app.tab, 2);
        update(&mut app, click(hits.first().map_or(0, |r| r.x), 0));
        update(&mut app, click(0, 2));
        assert_eq!(app.selected.len(), 1);
    }

    #[test]
    fn tab_line_should_scroll_to_the_current_tab() {
        let mut app = app();
        app.size = (16, 30);
        update(&mut app, key('4'));
        let hits = app.areas().tab_hits;
        assert_eq!(hits.first().map(|r| r.width), Some(0), "All scrolled off");
        let other = hits.get(3).copied().unwrap_or_default();
        assert!(other.width > 0 && other.right() <= 16, "{other:?}");
    }

    #[test]
    fn fit_scroll_should_keep_cursor_visible() {
        let ones = [1; 20];
        assert_eq!(fit_scroll(0, 5, &ones, 10), 0);
        assert_eq!(fit_scroll(0, 12, &ones, 10), 3);
        assert_eq!(fit_scroll(8, 2, &ones, 10), 2);
        let cards = [2, 3, 3, 3, 3];
        assert_eq!(fit_scroll(0, 3, &cards, 10), 1, "rows 1..=3 take 9 lines");
        assert_eq!(fit_scroll(0, 4, &cards, 6), 3);
    }

    #[test]
    fn comfy_clicks_should_hit_the_row_under_the_mouse() {
        let mut app = app();
        update(&mut app, key('z'));
        assert_eq!(app.density, Density::Comfy);
        let rows = app.rows();
        assert_eq!(app.row_at(&rows, 0), Some(0));
        assert_eq!(app.row_at(&rows, 1), Some(0), "header spacer");
        assert_eq!(app.row_at(&rows, 2), Some(1));
        assert_eq!(app.row_at(&rows, 4), Some(1), "card gap");
        assert_eq!(app.row_at(&rows, 5), Some(2));
    }

    fn code(c: KeyCode) -> Event {
        Event::Key(KeyEvent::new(c, KeyModifiers::NONE))
    }

    fn ctrl(c: char) -> Event {
        Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
    }

    fn typed(app: &mut App, text: &str) -> Vec<Effect> {
        text.chars().flat_map(|c| update(app, key(c))).collect()
    }

    #[test]
    fn review_should_draft_selected_lines_then_submit_them() {
        use crate::domain::{ChangedFile, FileStatus, RepoPath, Side};
        use crate::page_view::Anchor;
        let mut app = app();
        update(&mut app, key('j'));
        update(&mut app, code(KeyCode::Enter));
        update(&mut app, key('2'));
        let cr = app.cursor_cr().cloned().unwrap_or_else(|| unreachable!());
        let file = ChangedFile {
            path: RepoPath::parse("src/a.txt").unwrap_or_else(|e| unreachable!("{e}")),
            old_path: None,
            status: FileStatus::Modified,
            additions: 1,
            deletions: 1,
            blob: None,
            patch: Some("@@ -1,2 +1,2 @@\n a\n-b\n+B".to_owned()),
        };
        app.store.files.entry(cr.key.clone()).or_default().finish(
            cr.head_sha.clone(),
            Ok(vec![file]),
            T0,
            false,
        );
        let width = page_view::page_areas(app.page_body(), PageTab::Files)
            .body
            .width;
        let job = page_view::diff_job(&app, &cr, 0, width).unwrap_or_else(|e| unreachable!("{e}"));
        app.store.diffs.entry(job.key).or_default().finish(
            cr.head_sha.clone(),
            Ok(diff::native(
                "@@ -1,2 +1,2 @@\n a\n-b\n+B",
                "src/a.txt",
                None,
            )),
            T0,
            false,
        );

        let first = review::anchors(&app, &cr)
            .iter()
            .position(|a| matches!(a, Anchor::Code { line: 1, .. }))
            .unwrap_or_else(|| unreachable!());
        app.page.cursor = first;
        for c in ['v', 'j', 'j', 'c'] {
            update(&mut app, key(c));
        }
        typed(&mut app, "why?");
        let saved = update(&mut app, ctrl('s'));
        assert!(
            matches!(saved.as_slice(), [Effect::Remember(slot, _)] if slot.starts_with("draft:")),
            "{saved:?}"
        );
        let draft = app
            .drafts
            .get(&cr.key)
            .cloned()
            .unwrap_or_else(|| unreachable!());
        let comment = draft
            .comments
            .first()
            .cloned()
            .unwrap_or_else(|| unreachable!());
        assert_eq!(
            (comment.start, comment.side, comment.line, comment.code),
            (
                Some((Side::New, 1)),
                Side::New,
                2,
                vec!["a".to_owned(), "b".to_owned(), "B".to_owned()]
            )
        );

        update(&mut app, key('S'));
        update(&mut app, key('c'));
        let sent = update(&mut app, ctrl('s'));
        assert!(
            matches!(sent.as_slice(), [Effect::Submit(job)] if job.1.comments().len() == 1),
            "{sent:?}"
        );
        let done = update(
            &mut app,
            Event::Posted {
                key: cr.key.clone(),
                what: Posted::Review,
                result: Ok(()),
            },
        );
        assert!(
            !app.drafts.contains_key(&cr.key),
            "posted comments leave the draft"
        );
        assert!(matches!(done.first(), Some(Effect::Forget(_))), "{done:?}");
    }
}
