use std::collections::HashMap;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::diff::{self, Engine};
use crate::domain::{
    BranchName, ChangeRequest, ChangedFile, CommitSha, CrDetail, CrKey, DraftKind, RepoPath, Side,
    ThreadId, Verdict,
};

const FRESH_FOR: SignedDuration = SignedDuration::from_secs(120);
const RETRY_AFTER: SignedDuration = SignedDuration::from_secs(30);
// Rendered diffs are kept for the open PR and evicted for others past this many.
const MAX_DIFFS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote<T> {
    pub value: Option<T>,
    pub head: Option<CommitSha>,
    pub fetched_at: Option<Timestamp>,
    pub in_flight: bool,
    pub tried_at: Option<Timestamp>,
    pub error: Option<String>,
}

impl<T> Default for Remote<T> {
    fn default() -> Self {
        Self {
            value: None,
            head: None,
            fetched_at: None,
            in_flight: false,
            tried_at: None,
            error: None,
        }
    }
}

impl<T> Remote<T> {
    fn wants(&self, head: &CommitSha, now: Timestamp, fresh: Option<SignedDuration>) -> bool {
        if self.in_flight {
            return false;
        }
        if self.error.is_some()
            && self
                .tried_at
                .is_some_and(|t| now.duration_since(t) < RETRY_AFTER)
        {
            return false;
        }
        match (&self.value, &self.head, self.fetched_at) {
            (Some(_), Some(h), Some(at)) if h == head => {
                fresh.is_some_and(|f| now.duration_since(at) >= f)
            }
            (Some(_), Some(h), None) if h == head => fresh.is_some(),
            _ => true,
        }
    }

    fn start(&mut self, now: Timestamp) {
        self.in_flight = true;
        self.tried_at = Some(now);
    }

    /// A cached value only fills an empty slot and leaves the fetch running.
    pub fn finish(
        &mut self,
        head: CommitSha,
        result: Result<T, String>,
        now: Timestamp,
        cached: bool,
    ) {
        if cached {
            if self.value.is_none()
                && let Ok(value) = result
            {
                self.value = Some(value);
                self.head = Some(head);
            }
            return;
        }
        self.in_flight = false;
        match result {
            Ok(value) => {
                self.value = Some(value);
                self.head = Some(head);
                self.fetched_at = Some(now);
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    #[must_use]
    pub fn current(&self, head: &CommitSha) -> Option<&T> {
        self.value
            .as_ref()
            .filter(|_| self.head.as_ref() == Some(head))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DiffKey {
    pub cr: CrKey,
    pub head: CommitSha,
    pub path: RepoPath,
    pub engine: Engine,
    pub split: bool,
    pub lang: Option<String>,
    pub width: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffJob {
    pub key: DiffKey,
    pub file: ChangedFile,
    pub base: BranchName,
    pub clone: Option<std::path::PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImageKey {
    pub cr: CrKey,
    pub index: usize,
    pub width: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageJob {
    pub key: ImageKey,
    pub url: String,
}

#[derive(Clone)]
pub struct Shown {
    pub protocol: ratatui_image::protocol::Protocol,
    pub cols: u16,
    pub rows: u16,
}

impl std::fmt::Debug for Shown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Shown({}x{})", self.cols, self.rows)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Stored<T> {
    pub head: CommitSha,
    pub value: T,
}

#[must_use]
pub fn detail_slot(key: &CrKey) -> String {
    format!("detail:{key}")
}

#[must_use]
pub fn files_slot(key: &CrKey) -> String {
    format!("files:{key}")
}

#[derive(Debug, Default)]
pub struct Store {
    pub details: HashMap<CrKey, Remote<CrDetail>>,
    pub files: HashMap<CrKey, Remote<Vec<ChangedFile>>>,
    pub diffs: HashMap<DiffKey, Remote<Vec<diff::Row>>>,
    pub images: HashMap<ImageKey, Remote<Shown>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PageTab {
    #[default]
    Overview,
    Files,
    Checks,
}

impl PageTab {
    pub const ALL: [Self; 3] = [Self::Overview, Self::Files, Self::Checks];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Checks => "Checks",
            Self::Files => "Files",
        }
    }

    #[must_use]
    pub fn cycle(self, forward: bool) -> Self {
        match (self, forward) {
            (Self::Overview, true) | (Self::Checks, false) => Self::Files,
            (Self::Files, true) | (Self::Overview, false) => Self::Checks,
            (Self::Checks, true) | (Self::Files, false) => Self::Overview,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Page {
    pub tab: PageTab,
    pub scroll: usize,
    pub file: usize,
    pub check: usize,
    pub engine: Engine,
    pub split: bool,
    pub expanded: bool,
    pub folds: HashMap<RepoPath, bool>,
    pub langs: HashMap<(CrKey, RepoPath), String>,
    pub input: Option<Input>,
    pub picking_verdict: bool,
    pub cursor: usize,
    pub mark: Option<usize>,
    pub drag_from: Option<usize>,
    pub cr: Option<CrKey>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub cr: CrKey,
    pub head: CommitSha,
    pub path: RepoPath,
    pub start: Option<(Side, u32)>,
    pub side: Side,
    pub line: u32,
    pub code: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    Lang(CrKey, RepoPath),
    Comment(Box<Target>, DraftKind),
    EditDraft(CrKey, usize),
    Reply(CrKey, ThreadId),
    Summary(CrKey, Verdict),
}

impl Purpose {
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Lang(..) => "language".to_owned(),
            Self::Comment(t, kind) => {
                let what = match kind {
                    DraftKind::Comment => "comment",
                    DraftKind::Note => "note",
                };
                match t.start {
                    Some((_, s)) => format!("{what} on lines {s}-{}", t.line),
                    None => format!("{what} on line {}", t.line),
                }
            }
            Self::EditDraft(..) => "edit".to_owned(),
            Self::Reply(..) => "reply".to_owned(),
            Self::Summary(_, v) => format!("{} · summary", v.label()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub purpose: Purpose,
    pub editor: crate::editor::Editor,
}

impl Input {
    #[must_use]
    pub fn new(purpose: Purpose, text: &str, vim: bool) -> Self {
        let single_line = matches!(purpose, Purpose::Lang(..));
        Self {
            editor: crate::editor::Editor::new(text, vim, single_line),
            purpose,
        }
    }
}

impl Page {
    #[must_use]
    pub fn selection(&self) -> (usize, usize) {
        let mark = self.mark.unwrap_or(self.cursor);
        (mark.min(self.cursor), mark.max(self.cursor))
    }

    #[must_use]
    pub fn new(engine: Engine, split: bool) -> Self {
        Self {
            engine,
            split,
            ..Self::default()
        }
    }

    pub fn follow(&mut self, key: &CrKey) {
        if self.cr.as_ref() != Some(key) {
            self.cr = Some(key.clone());
            self.scroll = 0;
            self.file = 0;
            self.check = 0;
            self.input = None;
            self.picking_verdict = false;
            self.cursor = 0;
            self.mark = None;
            self.expanded = false;
            self.folds.clear();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Want {
    Detail(CrKey, CommitSha),
    Recall(CrKey),
    Files(CrKey, CommitSha),
    Diff(Box<DiffJob>),
    Image(ImageJob),
}

impl Store {
    pub fn want_detail(
        &mut self,
        cr: &ChangeRequest,
        synced_at: Option<Timestamp>,
        now: Timestamp,
    ) -> Option<Want> {
        let slot = self.details.entry(cr.key.clone()).or_default();
        if let (Some(at), Some(synced)) = (slot.fetched_at, synced_at)
            && synced > at
            && cr.updated_at <= at
            && cr.checks.pending == 0
            && slot.head.as_ref() == Some(&cr.head_sha)
        {
            slot.fetched_at = Some(synced);
        }
        slot.wants(&cr.head_sha, now, Some(FRESH_FOR)).then(|| {
            slot.start(now);
            Want::Detail(cr.key.clone(), cr.head_sha.clone())
        })
    }

    pub fn warm(&mut self, key: &CrKey) -> Option<Want> {
        if self.details.contains_key(key) {
            return None;
        }
        self.details.insert(key.clone(), Remote::default());
        Some(Want::Recall(key.clone()))
    }

    // One at a time, so scrolling the list does not spend the quota.
    pub fn prefetch_detail(
        &mut self,
        key: &CrKey,
        head: &CommitSha,
        now: Timestamp,
    ) -> Option<Want> {
        if self.details.values().any(|r| r.in_flight) {
            return None;
        }
        let slot = self.details.entry(key.clone()).or_default();
        slot.wants(head, now, None).then(|| {
            slot.start(now);
            Want::Detail(key.clone(), head.clone())
        })
    }

    pub fn want_files(&mut self, key: &CrKey, head: &CommitSha, now: Timestamp) -> Option<Want> {
        let slot = self.files.entry(key.clone()).or_default();
        slot.wants(head, now, None).then(|| {
            slot.start(now);
            Want::Files(key.clone(), head.clone())
        })
    }

    /// One try per image: failures, such as SVG badges, keep their text placeholder.
    pub fn want_image(&mut self, job: ImageJob, now: Timestamp) -> Option<Want> {
        if self.images.contains_key(&job.key) {
            return None;
        }
        let mut slot = Remote::default();
        slot.start(now);
        self.images.insert(job.key.clone(), slot);
        Some(Want::Image(job))
    }

    pub fn want_diff(&mut self, job: DiffJob, now: Timestamp) -> Option<Want> {
        if self.diffs.len() >= MAX_DIFFS {
            let keep = job.key.cr.clone();
            self.diffs.retain(|k, r| k.cr == keep || r.in_flight);
        }
        let slot = self.diffs.entry(job.key.clone()).or_default();
        slot.wants(&job.key.head, now, None).then(|| {
            slot.start(now);
            Want::Diff(Box::new(job))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(s: &str) -> CommitSha {
        CommitSha::parse(s).unwrap_or_else(|e| unreachable!("{e}"))
    }

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap_or_else(|e| unreachable!("{e}"))
    }

    #[test]
    fn remote_should_refetch_when_stale_or_head_moves() {
        let mut r: Remote<u8> = Remote::default();
        let a = sha("aaaaaaa");
        assert!(r.wants(&a, at(0), Some(FRESH_FOR)));
        r.start(at(0));
        assert!(!r.wants(&a, at(1), Some(FRESH_FOR)), "in flight");
        r.finish(a.clone(), Ok(1), at(1), false);
        assert!(!r.wants(&a, at(60), Some(FRESH_FOR)), "fresh");
        assert!(r.wants(&a, at(200), Some(FRESH_FOR)), "stale");
        assert!(
            !r.wants(&a, at(200), None),
            "never stale without a freshness window"
        );
        let mut disk = Remote::default();
        disk.finish(a.clone(), Ok(1), at(0), true);
        assert!(
            disk.wants(&a, at(1), Some(FRESH_FOR)),
            "disk copy refreshes"
        );
        assert!(
            !disk.wants(&a, at(1), None),
            "disk copy of immutable data is final"
        );
        assert!(r.wants(&sha("bbbbbbb"), at(2), None), "new head");
    }

    #[test]
    fn remote_should_back_off_after_an_error() {
        let mut r: Remote<u8> = Remote::default();
        let a = sha("aaaaaaa");
        r.start(at(0));
        r.finish(a.clone(), Err("boom".to_owned()), at(1), false);
        assert!(!r.wants(&a, at(10), None));
        assert!(r.wants(&a, at(31), None));
    }

    #[test]
    fn remote_should_take_cached_values_only_when_empty() {
        let mut r: Remote<u8> = Remote::default();
        let a = sha("aaaaaaa");
        r.start(at(0));
        r.finish(a.clone(), Ok(7), at(0), true);
        assert_eq!(r.current(&a), Some(&7));
        assert!(r.in_flight, "fetch still running");
        r.finish(a.clone(), Ok(8), at(1), false);
        r.finish(a.clone(), Ok(9), at(2), true);
        assert_eq!(r.current(&a), Some(&8));
    }

    #[test]
    fn page_tab_should_cycle_both_ways() {
        for tab in PageTab::ALL {
            assert_eq!(tab.cycle(true).cycle(false), tab);
        }
    }
}
