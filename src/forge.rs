use crate::domain::{
    BranchName, ChangeRequest, ChangedFile, CommitSha, CrDetail, CrKey, DomainError, Login,
    ReadyReview, RepoPath, ThreadId,
};

#[derive(Debug, thiserror::Error)]
pub enum ForgeError {
    #[error("no token: set GH_TOKEN or GITHUB_TOKEN, or log in with `gh auth login`")]
    NoToken,
    #[error("the forge rejected the token (HTTP 401)")]
    Unauthorized,
    #[error("rate limited until {reset_at}")]
    RateLimited { reset_at: jiff::Timestamp },
    #[error("HTTP {status}: {message}")]
    Status { status: u16, message: String },
    #[error("network: {0}")]
    Http(#[from] reqwest::Error),
    #[error("unexpected response: {0}")]
    Decode(#[from] serde_json::Error),
    #[error("forge returned bad data: {0}")]
    Domain(#[from] DomainError),
    #[error("{0}")]
    Api(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RateBudget {
    pub remaining: u32,
    pub limit: u32,
    pub reset_at: jiff::Timestamp,
}

impl RateBudget {
    #[must_use]
    pub fn is_low(self) -> bool {
        u64::from(self.remaining).saturating_mul(10) < u64::from(self.limit)
    }
}

#[derive(Debug, Clone)]
pub struct Inbox {
    pub viewer: Login,
    pub crs: Vec<ChangeRequest>,
    pub budget: Option<RateBudget>,
}

pub type ApprovalResult = (CrKey, Result<(), ForgeError>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeOutcome {
    Merged,
    Queued,
}

pub trait ForgeProvider: Send + Sync + std::fmt::Debug {
    fn list_open(&self) -> Result<Inbox, ForgeError>;

    fn approve_many(&self, crs: &[ChangeRequest]) -> Vec<ApprovalResult>;

    /// Downloads an image for the description; implementations must not send credentials
    /// to hosts other than the forge's own.
    fn image(&self, url: &str) -> Result<Vec<u8>, ForgeError>;

    fn submit_review(&self, key: &CrKey, review: &ReadyReview) -> Result<(), ForgeError>;

    fn reply(&self, thread: &ThreadId, body: &str) -> Result<(), ForgeError>;

    fn set_resolved(&self, thread: &ThreadId, resolved: bool) -> Result<(), ForgeError>;

    fn set_viewed(&self, pr: &str, path: &RepoPath, viewed: bool) -> Result<(), ForgeError>;

    // Pinned to `head`, so a push after the confirmation is never merged unseen.
    fn merge(
        &self,
        key: &CrKey,
        base: &BranchName,
        head: &CommitSha,
    ) -> Result<MergeOutcome, ForgeError>;

    fn detail(&self, key: &CrKey) -> Result<CrDetail, ForgeError>;

    fn files(&self, key: &CrKey) -> Result<Vec<ChangedFile>, ForgeError>;

    fn merge_base(
        &self,
        key: &CrKey,
        base: &BranchName,
        head: &CommitSha,
    ) -> Result<CommitSha, ForgeError>;

    /// `Ok(None)` when the path does not exist at that commit.
    fn file_at(
        &self,
        key: &CrKey,
        rev: &CommitSha,
        path: &RepoPath,
    ) -> Result<Option<String>, ForgeError>;
}
