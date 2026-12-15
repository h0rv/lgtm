use std::collections::{HashMap, HashSet};
use std::fmt;
use std::num::NonZeroU64;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DomainError {
    #[error("{kind} must not be empty")]
    Empty { kind: &'static str },
    #[error("{kind} contains whitespace or control characters: {value:?}")]
    BadChars { kind: &'static str, value: String },
    #[error("change request number must be greater than zero")]
    ZeroNumber,
    #[error("commit sha must be 7 to 64 hex digits: {0:?}")]
    BadSha(String),
    #[error("url must start with https:// or http://: {0:?}")]
    BadUrl(String),
    #[error("repo pattern must look like owner/name, with * as a wildcard: {0:?}")]
    BadPattern(String),
}

macro_rules! name_type {
    ($(#[$m:meta])* $name:ident, $kind:literal) => {
        name_type!(@impl $(#[$m])* $name, $kind, |c: char| c.is_whitespace() || c.is_control());
    };
    ($(#[$m:meta])* $name:ident, $kind:literal, spaces) => {
        name_type!(@impl $(#[$m])* $name, $kind, char::is_control);
    };
    (@impl $(#[$m:meta])* $name:ident, $kind:literal, $bad:expr) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            pub fn parse(value: impl Into<String>) -> Result<Self, DomainError> {
                let value = value.into();
                if value.is_empty() {
                    return Err(DomainError::Empty { kind: $kind });
                }
                if value.chars().any($bad) {
                    return Err(DomainError::BadChars { kind: $kind, value });
                }
                Ok(Self(value))
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = DomainError;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::parse(value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

name_type!(Owner, "owner");
name_type!(RepoName, "repository name");
name_type!(Login, "login");
name_type!(TeamSlug, "team slug");
name_type!(BranchName, "branch name");
name_type!(ForgeId, "forge id");
name_type!(Title, "title", spaces);

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RepoId {
    pub owner: Owner,
    pub name: RepoName,
}

impl fmt::Display for RepoId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u64", into = "u64")]
pub struct CrNumber(NonZeroU64);

impl CrNumber {
    pub fn new(n: u64) -> Result<Self, DomainError> {
        NonZeroU64::new(n).map(Self).ok_or(DomainError::ZeroNumber)
    }

    #[must_use]
    pub fn get(self) -> u64 {
        self.0.get()
    }
}

impl TryFrom<u64> for CrNumber {
    type Error = DomainError;
    fn try_from(n: u64) -> Result<Self, Self::Error> {
        Self::new(n)
    }
}

impl From<CrNumber> for u64 {
    fn from(n: CrNumber) -> Self {
        n.get()
    }
}

impl fmt::Display for CrNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

name_type!(RepoPath, "path", spaces);
name_type!(BlobSha, "blob sha");
name_type!(ThreadId, "thread id");

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CommitSha(String);

impl CommitSha {
    pub fn parse(value: impl Into<String>) -> Result<Self, DomainError> {
        let value = value.into().to_ascii_lowercase();
        let ok = (7..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit());
        if ok {
            Ok(Self(value))
        } else {
            Err(DomainError::BadSha(value))
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn short(&self) -> &str {
        self.0.get(..7).unwrap_or(&self.0)
    }
}

impl TryFrom<String> for CommitSha {
    type Error = DomainError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl From<CommitSha> for String {
    fn from(value: CommitSha) -> Self {
        value.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct WebUrl(String);

impl WebUrl {
    pub fn parse(value: impl Into<String>) -> Result<Self, DomainError> {
        let value = value.into();
        let ok = (value.starts_with("https://") || value.starts_with("http://"))
            && !value.chars().any(|c| c.is_whitespace() || c.is_control());
        if ok {
            Ok(Self(value))
        } else {
            Err(DomainError::BadUrl(value))
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for WebUrl {
    type Error = DomainError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl From<WebUrl> for String {
    fn from(value: WebUrl) -> Self {
        value.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgeKind {
    GitHub,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CrKey {
    pub forge: ForgeKind,
    pub repo: RepoId,
    pub number: CrNumber,
}

impl fmt::Display for CrKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.repo, self.number)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewStatus {
    NotRequired,
    ReviewRequired,
    Approved,
    ChangesRequested,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mergeability {
    Clean,
    Conflicting,
    Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckSummary {
    pub passed: u32,
    pub failed: u32,
    pub pending: u32,
    pub skipped: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    None,
    Passing,
    Pending,
    Failing,
}

impl CheckSummary {
    #[must_use]
    pub fn status(self) -> CheckStatus {
        if self.failed > 0 {
            CheckStatus::Failing
        } else if self.pending > 0 {
            CheckStatus::Pending
        } else if self.passed > 0 {
            CheckStatus::Passing
        } else {
            CheckStatus::None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewAsk {
    Direct,
    Team,
    NotAsked,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffStat {
    pub additions: u32,
    pub deletions: u32,
    pub files: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRequest {
    pub key: CrKey,
    pub forge_id: ForgeId,
    pub title: Title,
    pub author: Login,
    pub url: WebUrl,
    pub draft: bool,
    pub cross_repo: bool,
    pub can_merge: bool,
    pub base_ref: BranchName,
    pub head_ref: BranchName,
    pub head_sha: CommitSha,
    pub review: ReviewStatus,
    pub checks: CheckSummary,
    pub mergeable: Mergeability,
    pub ask: ReviewAsk,
    pub teams: Vec<TeamSlug>,
    pub size: DiffStat,
    pub updated_at: jiff::Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckState {
    Pass,
    Fail,
    Pending,
    Skip,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub state: CheckState,
    pub url: Option<WebUrl>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub author: Option<Login>,
    pub body: String,
    pub created_at: jiff::Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewState {
    Approved,
    ChangesRequested,
    Commented,
    Dismissed,
    Pending,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    pub author: Option<Login>,
    pub state: ReviewState,
    pub body: String,
    pub submitted_at: Option<jiff::Timestamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Side {
    Old,
    New,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewThread {
    pub id: ThreadId,
    pub path: RepoPath,
    pub line: Option<u32>,
    pub side: Side,
    pub resolved: bool,
    pub outdated: bool,
    pub comments: Vec<Comment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CrDetail {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub viewed: std::collections::BTreeMap<String, Viewed>,
    pub body: String,
    #[serde(default)]
    pub images: Vec<String>,
    pub comments: Vec<Comment>,
    pub reviews: Vec<Review>,
    pub threads: Vec<ReviewThread>,
    pub checks: Vec<Check>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Viewed {
    Viewed,
    /// Viewed, then changed by a later push.
    Changed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DraftKind {
    Comment,
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftComment {
    pub kind: DraftKind,
    pub path: RepoPath,
    pub start: Option<(Side, u32)>,
    pub side: Side,
    pub line: u32,
    pub body: String,
    pub code: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewDraft {
    pub head: CommitSha,
    pub comments: Vec<DraftComment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Approve,
    RequestChanges,
    Comment,
}

impl Verdict {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::RequestChanges => "request changes",
            Self::Comment => "comment",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReviewError {
    #[error("add a comment or a summary first")]
    Empty,
    #[error("GitHub does not let you {0} your own pull request")]
    OwnPr(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyReview {
    verdict: Verdict,
    body: String,
    head: CommitSha,
    comments: Vec<DraftComment>,
}

impl ReadyReview {
    #[must_use]
    pub fn verdict(&self) -> Verdict {
        self.verdict
    }
    #[must_use]
    pub fn body(&self) -> &str {
        &self.body
    }
    #[must_use]
    pub fn head(&self) -> &CommitSha {
        &self.head
    }
    #[must_use]
    pub fn comments(&self) -> &[DraftComment] {
        &self.comments
    }
}

impl ReviewDraft {
    #[must_use]
    pub fn new(head: CommitSha) -> Self {
        Self {
            head,
            comments: Vec::new(),
        }
    }

    pub fn postable(&self) -> impl Iterator<Item = &DraftComment> {
        self.comments
            .iter()
            .filter(|c| c.kind == DraftKind::Comment)
    }

    pub fn ready(
        &self,
        verdict: Verdict,
        body: &str,
        own: bool,
    ) -> Result<ReadyReview, ReviewError> {
        let comments: Vec<DraftComment> = self.postable().cloned().collect();
        let body = body.trim().to_owned();
        match verdict {
            Verdict::Approve | Verdict::RequestChanges if own => {
                return Err(ReviewError::OwnPr(verdict.label()));
            }
            Verdict::Comment | Verdict::RequestChanges
                if body.is_empty() && comments.is_empty() =>
            {
                return Err(ReviewError::Empty);
            }
            Verdict::Approve | Verdict::RequestChanges | Verdict::Comment => {}
        }
        Ok(ReadyReview {
            verdict,
            body,
            head: self.head.clone(),
            comments,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileStatus {
    Added,
    Modified,
    Removed,
    Renamed,
    Copied,
    Changed,
    Unchanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: RepoPath,
    pub old_path: Option<RepoPath>,
    pub status: FileStatus,
    pub additions: u32,
    pub deletions: u32,
    pub blob: Option<BlobSha>,
    pub patch: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    #[serde(rename = "needs_review")]
    NeedsMyReview,
    #[serde(rename = "team_review")]
    NeedsTeamReview,
    #[serde(rename = "drafts")]
    MyDrafts,
    Waiting,
    #[serde(rename = "attention")]
    NeedsAttention,
    #[serde(rename = "ready")]
    ReadyToMerge,
}

impl Section {
    pub const ALL: [Self; 6] = [
        Self::NeedsMyReview,
        Self::NeedsTeamReview,
        Self::NeedsAttention,
        Self::ReadyToMerge,
        Self::Waiting,
        Self::MyDrafts,
    ];

    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::NeedsMyReview => "Needs your review",
            Self::NeedsTeamReview => "Needs your teams' review",
            Self::MyDrafts => "Your drafts",
            Self::Waiting => "Waiting for review or checks",
            Self::NeedsAttention => "Needs attention",
            Self::ReadyToMerge => "Ready to merge",
        }
    }
}

#[must_use]
pub fn classify(cr: &ChangeRequest, me: &Login) -> Option<Section> {
    if &cr.author == me {
        return Some(classify_own(cr));
    }
    match cr.ask {
        ReviewAsk::Direct => Some(Section::NeedsMyReview),
        ReviewAsk::Team => Some(Section::NeedsTeamReview),
        ReviewAsk::NotAsked => None,
    }
}

fn classify_own(cr: &ChangeRequest) -> Section {
    if cr.draft {
        return Section::MyDrafts;
    }
    let checks = cr.checks.status();
    let blocked = cr.review == ReviewStatus::ChangesRequested
        || checks == CheckStatus::Failing
        || cr.mergeable == Mergeability::Conflicting;
    if blocked {
        return Section::NeedsAttention;
    }
    let reviewed = matches!(
        cr.review,
        ReviewStatus::Approved | ReviewStatus::NotRequired
    );
    let green = matches!(checks, CheckStatus::Passing | CheckStatus::None);
    if cr.can_merge && reviewed && green && cr.mergeable == Mergeability::Clean {
        Section::ReadyToMerge
    } else {
        Section::Waiting
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "String")]
pub struct RepoPattern {
    raw: String,
    matcher: wildmatch::WildMatch,
}

impl RepoPattern {
    pub fn parse(raw: impl Into<String>) -> Result<Self, DomainError> {
        let raw = raw.into();
        let well_formed = raw.split_once('/').is_some_and(|(owner, name)| {
            !owner.is_empty() && !name.is_empty() && !name.contains('/')
        });
        if !well_formed || raw.chars().any(char::is_whitespace) {
            return Err(DomainError::BadPattern(raw));
        }
        let matcher = wildmatch::WildMatch::new_case_insensitive(&raw);
        Ok(Self { raw, matcher })
    }

    #[must_use]
    pub fn matches(&self, repo: &RepoId) -> bool {
        self.matcher.matches(&repo.to_string())
    }
}

impl TryFrom<String> for RepoPattern {
    type Error = DomainError;
    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl PartialEq for RepoPattern {
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw
    }
}

impl Eq for RepoPattern {}

name_type!(TabName, "tab name", spaces);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TabSpec {
    pub name: TabName,
    pub repos: Vec<RepoPattern>,
    #[serde(default)]
    pub exclude: Vec<RepoPattern>,
}

impl TabSpec {
    #[must_use]
    pub fn matches(&self, repo: &RepoId) -> bool {
        self.repos.iter().any(|p| p.matches(repo)) && !self.exclude.iter().any(|p| p.matches(repo))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackNode {
    pub key: CrKey,
    pub children: Vec<StackNode>,
}

#[must_use]
pub fn build_stacks(crs: &[&ChangeRequest]) -> Vec<StackNode> {
    let mut by_head: HashMap<(&RepoId, &BranchName), &CrKey> = HashMap::new();
    for cr in crs.iter().filter(|cr| !cr.cross_repo) {
        by_head.insert((&cr.key.repo, &cr.head_ref), &cr.key);
    }

    let mut children: HashMap<&CrKey, Vec<&CrKey>> = HashMap::new();
    let mut has_parent: HashSet<&CrKey> = HashSet::new();
    for cr in crs {
        let parent = by_head.get(&(&cr.key.repo, &cr.base_ref));
        if let Some(&parent) = parent.filter(|p| **p != &cr.key) {
            children.entry(parent).or_default().push(&cr.key);
            has_parent.insert(&cr.key);
        }
    }

    let mut seen: HashSet<&CrKey> = HashSet::new();
    let mut roots: Vec<StackNode> = Vec::new();
    // Branch cycles have no root; their members become roots instead.
    let ordered = crs
        .iter()
        .filter(|cr| !has_parent.contains(&cr.key))
        .chain(crs.iter().filter(|cr| has_parent.contains(&cr.key)));
    for cr in ordered {
        if let Some(node) = grow(&cr.key, &children, &mut seen) {
            roots.push(node);
        }
    }
    roots
}

fn grow<'a>(
    key: &'a CrKey,
    children: &HashMap<&'a CrKey, Vec<&'a CrKey>>,
    seen: &mut HashSet<&'a CrKey>,
) -> Option<StackNode> {
    if !seen.insert(key) {
        return None;
    }
    let kids = children.get(key).map_or_else(Vec::new, |kids| {
        kids.iter()
            .filter_map(|k| grow(k, children, seen))
            .collect()
    });
    Some(StackNode {
        key: key.clone(),
        children: kids,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use proptest::prelude::*;

    pub(crate) fn login(s: &str) -> Login {
        Login::parse(s).unwrap_or_else(|e| unreachable!("{e}"))
    }

    fn ok<T>(r: Result<T, DomainError>) -> T {
        r.unwrap_or_else(|e| unreachable!("{e}"))
    }

    pub(crate) fn cr(repo: &str, number: u64, base: &str, head: &str) -> ChangeRequest {
        let (owner, name) = repo.split_once('/').unwrap_or((repo, "repo"));
        ChangeRequest {
            key: CrKey {
                forge: ForgeKind::GitHub,
                repo: RepoId {
                    owner: ok(Owner::parse(owner)),
                    name: ok(RepoName::parse(name)),
                },
                number: ok(CrNumber::new(number)),
            },
            forge_id: ok(ForgeId::parse(format!("PR_{number}"))),
            title: ok(Title::parse(format!("change {number}"))),
            author: login("alice"),
            url: ok(WebUrl::parse(format!(
                "https://github.com/{repo}/pull/{number}"
            ))),
            draft: false,
            cross_repo: false,
            can_merge: true,
            base_ref: ok(BranchName::parse(base)),
            head_ref: ok(BranchName::parse(head)),
            head_sha: ok(CommitSha::parse("abcdef0123456")),
            review: ReviewStatus::ReviewRequired,
            checks: CheckSummary::default(),
            mergeable: Mergeability::Clean,
            ask: ReviewAsk::NotAsked,
            teams: Vec::new(),
            size: DiffStat::default(),
            updated_at: jiff::Timestamp::UNIX_EPOCH,
        }
    }

    #[test]
    fn newtypes_should_reject_bad_input() {
        assert!(Login::parse("").is_err());
        assert!(Login::parse("a b").is_err());
        assert!(Title::parse("fix the thing").is_ok());
        assert!(Title::parse("bad\nline").is_err());
        assert!(CrNumber::new(0).is_err());
        assert!(CommitSha::parse("xyz").is_err());
        assert!(WebUrl::parse("javascript:alert(1)").is_err());
    }

    #[test]
    fn newtypes_should_reject_bad_values_when_deserialized() {
        assert!(serde_json::from_str::<Login>("\"\"").is_err());
        assert!(serde_json::from_str::<CrNumber>("0").is_err());
        assert!(serde_json::from_str::<CrNumber>("7").is_ok());
    }

    #[test]
    fn classify_should_follow_the_section_definitions() {
        let me = login("alice");
        let mut c = cr("o/r", 1, "main", "a");

        c.draft = true;
        assert_eq!(classify(&c, &me), Some(Section::MyDrafts));
        c.draft = false;

        c.review = ReviewStatus::ChangesRequested;
        assert_eq!(classify(&c, &me), Some(Section::NeedsAttention));
        c.review = ReviewStatus::Approved;
        c.checks.failed = 1;
        assert_eq!(classify(&c, &me), Some(Section::NeedsAttention));
        c.checks.failed = 0;
        c.mergeable = Mergeability::Conflicting;
        assert_eq!(classify(&c, &me), Some(Section::NeedsAttention));
        c.mergeable = Mergeability::Clean;

        assert_eq!(classify(&c, &me), Some(Section::ReadyToMerge));
        c.can_merge = false;
        assert_eq!(classify(&c, &me), Some(Section::Waiting));
        c.can_merge = true;
        c.checks.pending = 2;
        assert_eq!(classify(&c, &me), Some(Section::Waiting));
        c.checks.pending = 0;
        c.review = ReviewStatus::ReviewRequired;
        assert_eq!(classify(&c, &me), Some(Section::Waiting));
        c.review = ReviewStatus::NotRequired;
        c.mergeable = Mergeability::Unknown;
        assert_eq!(classify(&c, &me), Some(Section::Waiting));

        let bob = login("bob");
        c.ask = ReviewAsk::Direct;
        assert_eq!(classify(&c, &bob), Some(Section::NeedsMyReview));
        c.ask = ReviewAsk::Team;
        assert_eq!(classify(&c, &bob), Some(Section::NeedsTeamReview));
        c.ask = ReviewAsk::NotAsked;
        assert_eq!(classify(&c, &bob), None);
    }

    #[test]
    fn repo_pattern_should_reject_malformed_patterns() {
        for bad in ["", "acme", "/x", "acme/", "a/b/c", "acme/x y"] {
            assert!(RepoPattern::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn tab_spec_should_match_globs_and_honor_excludes() {
        let pat = |s: &str| RepoPattern::parse(s).unwrap_or_else(|e| unreachable!("{e}"));
        let tab = TabSpec {
            name: TabName::parse("infra").unwrap_or_else(|e| unreachable!("{e}")),
            repos: vec![pat("acme/*terraform*"), pat("acme/devops-*")],
            exclude: vec![pat("acme/old-terraform")],
        };
        let repo = |r: &str| cr(r, 1, "m", "h").key.repo;
        assert!(tab.matches(&repo("ACME/gcp-terraform")));
        assert!(tab.matches(&repo("acme/devops-argocd")));
        assert!(!tab.matches(&repo("acme/old-terraform")));
        assert!(!tab.matches(&repo("acme/api")));
        assert!(!tab.matches(&repo("other/terraform")));
    }

    #[test]
    fn build_stacks_should_nest_a_chain() {
        let a = cr("o/r", 1, "main", "a");
        let b = cr("o/r", 2, "a", "b");
        let c = cr("o/r", 3, "b", "c");
        let other_repo = cr("o/s", 4, "a", "d");
        let stacks = build_stacks(&[&c, &a, &other_repo, &b]);
        assert_eq!(stacks.len(), 2);
        let chain = stacks.iter().find(|n| n.key == a.key);
        let chain = chain.unwrap_or_else(|| unreachable!("a is a root"));
        assert_eq!(chain.children.len(), 1);
        assert_eq!(chain.children.first().map(|n| &n.key), Some(&b.key));
        let grand = chain.children.first().and_then(|n| n.children.first());
        assert_eq!(grand.map(|n| &n.key), Some(&c.key));
    }

    #[test]
    fn build_stacks_should_not_parent_from_a_fork() {
        let mut a = cr("o/r", 1, "main", "a");
        a.cross_repo = true;
        let b = cr("o/r", 2, "a", "b");
        assert_eq!(build_stacks(&[&a, &b]).len(), 2);
    }

    fn flatten(nodes: &[StackNode], out: &mut Vec<CrKey>) {
        for n in nodes {
            out.push(n.key.clone());
            flatten(&n.children, out);
        }
    }

    proptest! {
        #[test]
        fn build_stacks_should_keep_every_cr_exactly_once(
            edges in proptest::collection::vec((0u8..6, 0u8..6), 0..12)
        ) {
            let crs: Vec<ChangeRequest> = edges
                .iter()
                .enumerate()
                .map(|(i, (base, head))| {
                    let n = u64::try_from(i).unwrap_or(0).saturating_add(1);
                    cr("o/r", n, &format!("b{base}"), &format!("b{head}"))
                })
                .collect();
            let refs: Vec<&ChangeRequest> = crs.iter().collect();
            let mut keys = Vec::new();
            flatten(&build_stacks(&refs), &mut keys);
            keys.sort();
            let mut want: Vec<CrKey> = crs.iter().map(|c| c.key.clone()).collect();
            want.sort();
            prop_assert_eq!(keys, want);
        }
    }

    fn draft_comment(kind: DraftKind) -> DraftComment {
        DraftComment {
            kind,
            path: RepoPath::parse("a.rs").unwrap_or_else(|e| unreachable!("{e}")),
            start: None,
            side: Side::New,
            line: 3,
            body: "x".to_owned(),
            code: vec![],
        }
    }

    #[test]
    fn ready_should_enforce_github_review_rules() {
        let head = CommitSha::parse("abc1234").unwrap_or_else(|e| unreachable!("{e}"));
        let mut draft = ReviewDraft::new(head);
        assert_eq!(
            draft.ready(Verdict::Comment, " ", false),
            Err(ReviewError::Empty)
        );
        assert!(
            draft.ready(Verdict::Approve, "", false).is_ok(),
            "bare approval"
        );
        assert_eq!(
            draft.ready(Verdict::Approve, "", true),
            Err(ReviewError::OwnPr("approve"))
        );
        draft.comments.push(draft_comment(DraftKind::Note));
        assert_eq!(
            draft.ready(Verdict::Comment, "", false),
            Err(ReviewError::Empty),
            "notes are not posted"
        );
        draft.comments.push(draft_comment(DraftKind::Comment));
        let ready = draft.ready(Verdict::RequestChanges, " fix ", false);
        let ready = ready.unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!((ready.body(), ready.comments().len()), ("fix", 1));
    }
}
