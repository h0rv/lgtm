use serde::Deserialize;
use serde_json::Value;

use crate::domain::{
    BlobSha, ChangedFile, Check, CheckState, Comment, CrDetail, FileStatus, Login, RepoPath,
    Review, ReviewState, ReviewThread, Side, ThreadId, Viewed, WebUrl,
};
use crate::forge::ForgeError;

pub const DETAIL_QUERY: &str = r"
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) {
    id body bodyHTML
    files(first: 100) { nodes { path viewerViewedState } }
    comments(last: 100) { nodes { author { login } body createdAt } }
    reviews(last: 50) { nodes { author { login } state body submittedAt } }
    reviewThreads(last: 100) { nodes {
      id path line originalLine diffSide isResolved isOutdated
      comments(first: 50) { nodes { author { login } body createdAt } }
    } }
    commits(last: 1) { nodes { commit { statusCheckRollup { contexts(first: 100) { nodes {
      __typename
      ... on CheckRun { name status conclusion detailsUrl }
      ... on StatusContext { context state targetUrl }
    } } } } } }
  } }
}";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlDetail {
    #[serde(default)]
    id: String,
    #[serde(default = "no_files")]
    files: Nodes<GqlFile>,
    body: Option<String>,
    #[serde(rename = "bodyHTML", default)]
    body_html: String,
    comments: Nodes<GqlComment>,
    reviews: Nodes<GqlReview>,
    review_threads: Nodes<GqlThread>,
    commits: Nodes<GqlCommitNode>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlFile {
    path: String,
    viewer_viewed_state: String,
}

const fn no_files() -> Nodes<GqlFile> {
    Nodes { nodes: Vec::new() }
}

#[derive(Debug, Deserialize)]
struct Nodes<T> {
    #[serde(default = "Vec::new")]
    nodes: Vec<Option<T>>,
}

impl<T> Nodes<T> {
    fn into_iter(self) -> impl Iterator<Item = T> {
        self.nodes.into_iter().flatten()
    }
}

#[derive(Debug, Deserialize)]
struct GqlAuthor {
    login: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlComment {
    author: Option<GqlAuthor>,
    body: String,
    created_at: jiff::Timestamp,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlReview {
    author: Option<GqlAuthor>,
    state: String,
    body: String,
    submitted_at: Option<jiff::Timestamp>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlThread {
    id: String,
    path: String,
    line: Option<u32>,
    original_line: Option<u32>,
    diff_side: String,
    is_resolved: bool,
    is_outdated: bool,
    comments: Nodes<GqlComment>,
}

#[derive(Debug, Deserialize)]
struct GqlCommitNode {
    commit: GqlCommit,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlCommit {
    status_check_rollup: Option<GqlRollup>,
}

#[derive(Debug, Deserialize)]
struct GqlRollup {
    contexts: Nodes<GqlContext>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "__typename")]
enum GqlContext {
    CheckRun {
        name: String,
        status: String,
        conclusion: Option<String>,
        #[serde(rename = "detailsUrl")]
        details_url: Option<String>,
    },
    StatusContext {
        context: String,
        state: String,
        #[serde(rename = "targetUrl")]
        target_url: Option<String>,
    },
}

fn login(author: Option<GqlAuthor>) -> Option<Login> {
    author.and_then(|a| Login::parse(a.login).ok())
}

fn comment(c: GqlComment) -> Comment {
    Comment {
        author: login(c.author),
        body: c.body,
        created_at: c.created_at,
    }
}

fn check_state(raw: &str) -> CheckState {
    match raw {
        "SUCCESS" => CheckState::Pass,
        "FAILURE" | "ERROR" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => {
            CheckState::Fail
        }
        "SKIPPED" | "NEUTRAL" | "STALE" => CheckState::Skip,
        _ => CheckState::Pending,
    }
}

fn check(ctx: GqlContext) -> Check {
    let (name, state, url) = match ctx {
        GqlContext::CheckRun {
            name,
            status,
            conclusion,
            details_url,
        } => {
            let state = conclusion.as_deref().map_or_else(
                || {
                    if status == "COMPLETED" {
                        CheckState::Pass
                    } else {
                        CheckState::Pending
                    }
                },
                check_state,
            );
            (name, state, details_url)
        }
        GqlContext::StatusContext {
            context,
            state,
            target_url,
        } => (context, check_state(&state), target_url),
    };
    Check {
        name,
        state,
        url: url.and_then(|u| WebUrl::parse(&u).ok()),
    }
}

fn review_state(raw: &str) -> ReviewState {
    match raw {
        "APPROVED" => ReviewState::Approved,
        "CHANGES_REQUESTED" => ReviewState::ChangesRequested,
        "DISMISSED" => ReviewState::Dismissed,
        "PENDING" => ReviewState::Pending,
        _ => ReviewState::Commented,
    }
}

pub fn detail_from(data: &Value) -> Result<CrDetail, ForgeError> {
    let pr = data
        .pointer("/repository/pullRequest")
        .filter(|v| !v.is_null())
        .ok_or_else(|| ForgeError::Api("pull request not found".to_owned()))?;
    let pr = GqlDetail::deserialize(pr)?;
    let threads = pr
        .review_threads
        .into_iter()
        .filter_map(|t| {
            Some(ReviewThread {
                id: ThreadId::parse(t.id).ok()?,
                path: RepoPath::parse(&t.path).ok()?,
                line: t.line.or(t.original_line),
                side: if t.diff_side == "LEFT" {
                    Side::Old
                } else {
                    Side::New
                },
                resolved: t.is_resolved,
                outdated: t.is_outdated,
                comments: t.comments.into_iter().map(comment).collect(),
            })
        })
        .collect();
    let checks = pr
        .commits
        .into_iter()
        .filter_map(|n| n.commit.status_check_rollup)
        .flat_map(|r| r.contexts.into_iter())
        .map(check)
        .collect();
    // Scale: GitHub pages files 100 at a time; past that, files show as unviewed.
    let viewed = pr
        .files
        .into_iter()
        .filter_map(|f| match f.viewer_viewed_state.as_str() {
            "VIEWED" => Some((f.path, Viewed::Viewed)),
            "DISMISSED" => Some((f.path, Viewed::Changed)),
            _ => None,
        })
        .collect();
    Ok(CrDetail {
        id: pr.id,
        viewed,
        images: image_sources(&pr.body_html),
        body: pr.body.unwrap_or_default(),
        comments: pr.comments.into_iter().map(comment).collect(),
        reviews: pr
            .reviews
            .into_iter()
            .map(|r| Review {
                author: login(r.author),
                state: review_state(&r.state),
                body: r.body,
                submitted_at: r.submitted_at,
            })
            .collect(),
        threads,
        checks,
    })
}

#[must_use]
pub fn image_sources(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find("<img") {
        let tag_rest = rest.get(start..).unwrap_or_default();
        let end = tag_rest.find('>').unwrap_or(tag_rest.len());
        let tag = tag_rest.get(..end).unwrap_or_default();
        if let Some(src) = tag
            .split_once(" src=\"")
            .and_then(|(_, v)| v.split_once('"'))
            .map(|(v, _)| v.replace("&amp;", "&"))
        {
            out.push(src);
        }
        rest = tag_rest.get(end..).unwrap_or_default();
    }
    out
}

#[derive(Debug, Deserialize)]
pub struct RestFile {
    filename: String,
    previous_filename: Option<String>,
    status: String,
    additions: u32,
    deletions: u32,
    sha: Option<String>,
    patch: Option<String>,
}

pub fn changed_file(f: RestFile) -> Result<ChangedFile, ForgeError> {
    let status = match f.status.as_str() {
        "added" => FileStatus::Added,
        "removed" => FileStatus::Removed,
        "renamed" => FileStatus::Renamed,
        "copied" => FileStatus::Copied,
        "changed" => FileStatus::Changed,
        "unchanged" => FileStatus::Unchanged,
        _ => FileStatus::Modified,
    };
    Ok(ChangedFile {
        path: RepoPath::parse(&f.filename)?,
        old_path: f
            .previous_filename
            .as_deref()
            .map(RepoPath::parse)
            .transpose()?,
        status,
        additions: f.additions,
        deletions: f.deletions,
        blob: f.sha.as_deref().and_then(|s| BlobSha::parse(s).ok()),
        patch: f.patch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_sources_should_unescape_in_order() {
        let html = r#"<p>a <img src="https://x/1.png?a=1&amp;b=2" alt="one"></p><a><img alt="two" data-x="1" src="https://x/2.png"></a>"#;
        assert_eq!(
            image_sources(html),
            vec!["https://x/1.png?a=1&b=2", "https://x/2.png"]
        );
    }
}
