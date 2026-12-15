use std::collections::HashMap;
use std::fmt::Write as _;
use std::process::Command;
use std::thread;
use std::time::Duration;

use reqwest::blocking::{Client, Response};
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue, USER_AGENT};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::domain::{
    BranchName, ChangeRequest, ChangedFile, CheckSummary, CommitSha, CrDetail, CrKey, CrNumber,
    DiffStat, DraftComment, ForgeId, ForgeKind, Login, Mergeability, Owner, ReadyReview, RepoId,
    RepoName, RepoPath, ReviewAsk, ReviewStatus, Side, TeamSlug, ThreadId, Title, Verdict, WebUrl,
};
use crate::forge::{ApprovalResult, ForgeError, ForgeProvider, Inbox, MergeOutcome, RateBudget};

mod detail;

// Sized to stay under GitHub's secondary limits on content creation.
const APPROVE_BATCH: usize = 20;

pub fn token_from_env() -> Result<String, ForgeError> {
    let from_env = ["GH_TOKEN", "GITHUB_TOKEN"]
        .iter()
        .filter_map(|var| std::env::var(var).ok())
        .map(|t| t.trim().to_owned())
        .find(|t| !t.is_empty());
    if let Some(token) = from_env {
        return Ok(token);
    }
    let out = Command::new("gh")
        .args(["auth", "token"])
        .output()
        .map_err(|_| ForgeError::NoToken)?;
    let token = String::from_utf8(out.stdout).map_err(|_| ForgeError::NoToken)?;
    let token = token.trim();
    if out.status.success() && !token.is_empty() {
        Ok(token.to_owned())
    } else {
        Err(ForgeError::NoToken)
    }
}

#[derive(Debug, Clone)]
pub struct GitHubProvider {
    client: Client,
    graphql_url: String,
    rest_url: String,
    plain: Client,
}

fn graphql_url(api_url: &str) -> String {
    match api_url.strip_suffix("/v3") {
        Some(enterprise) => format!("{enterprise}/graphql"),
        None => format!("{api_url}/graphql"),
    }
}

impl GitHubProvider {
    pub fn new(api_url: &str, token: &str) -> Result<Self, ForgeError> {
        let mut headers = HeaderMap::new();
        let auth = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| ForgeError::Api("token contains invalid characters".to_owned()))?;
        headers.insert(AUTHORIZATION, auth);
        headers.insert(
            USER_AGENT,
            HeaderValue::from_static(concat!("lgtm/", env!("CARGO_PKG_VERSION"))),
        );
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/vnd.github+json"),
        );
        let client = Client::builder()
            .default_headers(headers)
            .timeout(Duration::from_secs(30))
            .build()?;
        let graphql_url = graphql_url(api_url);
        Ok(Self {
            client,
            graphql_url,
            rest_url: api_url.trim_end_matches('/').to_owned(),
            plain: Client::builder()
                .user_agent(concat!("lgtm/", env!("CARGO_PKG_VERSION")))
                .timeout(Duration::from_secs(20))
                .build()?,
        })
    }

    // One retry on 502/503; anything longer is left to the app's backoff.
    fn graphql(&self, query: &str, variables: &Value) -> Result<GqlReply, ForgeError> {
        let body = json!({ "query": query, "variables": variables });
        let mut response = self.client.post(&self.graphql_url).json(&body).send()?;
        if matches!(response.status().as_u16(), 502 | 503) {
            std::thread::sleep(Duration::from_millis(500));
            response = self.client.post(&self.graphql_url).json(&body).send()?;
        }
        let response = check_status(response)?;
        let reply: GqlReply = response.json()?;
        if reply.data.is_none() {
            return Err(ForgeError::Api(reply.error_text()));
        }
        Ok(reply)
    }
}

fn check_status(response: Response) -> Result<Response, ForgeError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    if status.as_u16() == 401 {
        return Err(ForgeError::Unauthorized);
    }
    let headers = response.headers();
    let header_u64 = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
    };
    let limited = matches!(status.as_u16(), 403 | 429)
        && (header_u64("x-ratelimit-remaining") == Some(0) || header_u64("retry-after").is_some());
    if limited {
        let now = jiff::Timestamp::now();
        let reset_at = header_u64("retry-after")
            .and_then(|secs| i64::try_from(secs).ok())
            .and_then(|secs| now.checked_add(jiff::SignedDuration::from_secs(secs)).ok())
            .or_else(|| {
                header_u64("x-ratelimit-reset")
                    .and_then(|t| i64::try_from(t).ok())
                    .and_then(|t| jiff::Timestamp::from_second(t).ok())
            })
            .unwrap_or(now);
        return Err(ForgeError::RateLimited { reset_at });
    }
    let message = response.text().unwrap_or_default();
    Err(ForgeError::Status {
        status: status.as_u16(),
        message: message.chars().take(200).collect(),
    })
}

impl ForgeProvider for GitHubProvider {
    fn list_open(&self) -> Result<Inbox, ForgeError> {
        let base = "is:pr is:open archived:false";
        let queries = [
            format!("{base} author:@me"),
            format!("{base} review-requested:@me"),
        ];
        let [mine, asked] = thread::scope(|scope| {
            queries
                .map(|q| scope.spawn(move || self.search_pages(&q)))
                .map(|handle| {
                    handle.join().unwrap_or_else(|_| {
                        Err(ForgeError::Api("search thread panicked".to_owned()))
                    })
                })
        });
        inbox_from([(mine?, ReviewAsk::NotAsked), (asked?, ReviewAsk::Team)])
    }

    fn detail(&self, key: &CrKey) -> Result<CrDetail, ForgeError> {
        let vars = json!({
            "owner": key.repo.owner.as_str(),
            "name": key.repo.name.as_str(),
            "number": key.number.get(),
        });
        let reply = self.graphql(detail::DETAIL_QUERY, &vars)?;
        detail::detail_from(reply.data.as_ref().unwrap_or(&Value::Null))
    }

    // GitHub stops listing at 3000 files; 30 pages of 100 covers that.
    fn files(&self, key: &CrKey) -> Result<Vec<ChangedFile>, ForgeError> {
        let mut out = Vec::new();
        for page in 1..=30_u32 {
            let mut url = self.repo_url(key, &["pulls", &key.number.get().to_string(), "files"])?;
            url.query_pairs_mut()
                .append_pair("per_page", "100")
                .append_pair("page", &page.to_string());
            let batch: Vec<detail::RestFile> =
                check_status(self.client.get(url).send()?)?.json()?;
            let full = batch.len() == 100;
            for f in batch {
                out.push(detail::changed_file(f)?);
            }
            if !full {
                break;
            }
        }
        Ok(out)
    }

    fn merge_base(
        &self,
        key: &CrKey,
        base: &BranchName,
        head: &CommitSha,
    ) -> Result<CommitSha, ForgeError> {
        #[derive(Deserialize)]
        struct Compare {
            merge_base_commit: Sha,
        }
        #[derive(Deserialize)]
        struct Sha {
            sha: String,
        }
        let url = self.repo_url(key, &["compare", &format!("{base}...{}", head.as_str())])?;
        let compare: Compare = check_status(self.client.get(url).send()?)?.json()?;
        Ok(CommitSha::parse(compare.merge_base_commit.sha)?)
    }

    fn file_at(
        &self,
        key: &CrKey,
        rev: &CommitSha,
        path: &RepoPath,
    ) -> Result<Option<String>, ForgeError> {
        let mut segments = vec!["contents"];
        segments.extend(path.as_str().split('/'));
        let mut url = self.repo_url(key, &segments)?;
        url.query_pairs_mut().append_pair("ref", rev.as_str());
        let response = self
            .client
            .get(url)
            .header(ACCEPT, "application/vnd.github.raw+json")
            .send()?;
        if response.status().as_u16() == 404 {
            return Ok(None);
        }
        let bytes = check_status(response)?.bytes()?;
        String::from_utf8(bytes.to_vec())
            .map(Some)
            .map_err(|_| ForgeError::Api(format!("{path} is not text")))
    }

    // Signed URLs from bodyHTML need no token, so the plain client never carries one.
    fn image(&self, url: &str) -> Result<Vec<u8>, ForgeError> {
        const MAX: usize = 16 << 20;
        let response = check_status(self.plain.get(url).send()?)?;
        if response.content_length().is_some_and(|n| n > MAX as u64) {
            return Err(ForgeError::Api("image larger than 16 MiB".to_owned()));
        }
        let bytes = response.bytes()?;
        if bytes.len() > MAX {
            return Err(ForgeError::Api("image larger than 16 MiB".to_owned()));
        }
        Ok(bytes.to_vec())
    }

    fn submit_review(&self, key: &CrKey, review: &ReadyReview) -> Result<(), ForgeError> {
        let url = self.repo_url(key, &["pulls", &key.number.get().to_string(), "reviews"])?;
        check_status(self.client.post(url).json(&review_body(review)).send()?)?;
        Ok(())
    }

    fn reply(&self, thread: &ThreadId, body: &str) -> Result<(), ForgeError> {
        const REPLY: &str = "mutation($id: ID!, $body: String!) {
          addPullRequestReviewThreadReply(input: {pullRequestReviewThreadId: $id, body: $body}) { comment { id } }
        }";
        self.mutate(REPLY, &json!({ "id": thread.as_str(), "body": body }))
    }

    fn set_resolved(&self, thread: &ThreadId, resolved: bool) -> Result<(), ForgeError> {
        const RESOLVE: &str =
            "mutation($id: ID!) { resolveReviewThread(input: {threadId: $id}) { thread { id } } }";
        const UNRESOLVE: &str = "mutation($id: ID!) { unresolveReviewThread(input: {threadId: $id}) { thread { id } } }";
        let query = if resolved { RESOLVE } else { UNRESOLVE };
        self.mutate(query, &json!({ "id": thread.as_str() }))
    }

    fn set_viewed(&self, pr: &str, path: &RepoPath, viewed: bool) -> Result<(), ForgeError> {
        const MARK: &str = "mutation($id: ID!, $path: String!) { markFileAsViewed(input: {pullRequestId: $id, path: $path}) { clientMutationId } }";
        const UNMARK: &str = "mutation($id: ID!, $path: String!) { unmarkFileAsViewed(input: {pullRequestId: $id, path: $path}) { clientMutationId } }";
        let query = if viewed { MARK } else { UNMARK };
        self.mutate(query, &json!({ "id": pr, "path": path.as_str() }))
    }

    fn merge(
        &self,
        key: &CrKey,
        base: &BranchName,
        head: &CommitSha,
    ) -> Result<MergeOutcome, ForgeError> {
        const INFO: &str = "query($owner: String!, $name: String!, $number: Int!, $base: String!) {
          repository(owner: $owner, name: $name) {
            viewerDefaultMergeMethod
            mergeQueue(branch: $base) { id }
            pullRequest(number: $number) { id }
          }
        }";
        const MERGE: &str = "mutation($id: ID!, $head: GitObjectID!, $method: PullRequestMergeMethod!) {
          mergePullRequest(input: {pullRequestId: $id, expectedHeadOid: $head, mergeMethod: $method}) { clientMutationId }
        }";
        const ENQUEUE: &str = "mutation($id: ID!, $head: GitObjectID!) {
          enqueuePullRequest(input: {pullRequestId: $id, expectedHeadOid: $head}) { clientMutationId }
        }";
        let vars = json!({
            "owner": key.repo.owner.as_str(),
            "name": key.repo.name.as_str(),
            "number": key.number.get(),
            "base": base.as_str(),
        });
        let reply = self.graphql(INFO, &vars)?;
        if !reply.errors.is_empty() {
            return Err(ForgeError::Api(reply.error_text()));
        }
        let repo = reply
            .data
            .as_ref()
            .and_then(|d| d.get("repository"))
            .ok_or_else(|| ForgeError::Api("repository not found".to_owned()))?;
        let id = repo
            .pointer("/pullRequest/id")
            .and_then(Value::as_str)
            .ok_or_else(|| ForgeError::Api("pull request not found".to_owned()))?;
        if repo.get("mergeQueue").is_some_and(|q| !q.is_null()) {
            self.mutate(ENQUEUE, &json!({ "id": id, "head": head.as_str() }))?;
            return Ok(MergeOutcome::Queued);
        }
        let method = repo
            .get("viewerDefaultMergeMethod")
            .and_then(Value::as_str)
            .unwrap_or("MERGE");
        self.mutate(
            MERGE,
            &json!({ "id": id, "head": head.as_str(), "method": method }),
        )?;
        Ok(MergeOutcome::Merged)
    }

    fn approve_many(&self, crs: &[ChangeRequest]) -> Vec<ApprovalResult> {
        crs.chunks(APPROVE_BATCH)
            .flat_map(|chunk| self.approve_chunk(chunk))
            .collect()
    }
}

impl GitHubProvider {
    fn mutate(&self, query: &str, variables: &Value) -> Result<(), ForgeError> {
        let reply = self.graphql(query, variables)?;
        if reply.errors.is_empty() {
            Ok(())
        } else {
            Err(ForgeError::Api(reply.error_text()))
        }
    }

    fn repo_url(&self, key: &CrKey, tail: &[&str]) -> Result<reqwest::Url, ForgeError> {
        let mut url = reqwest::Url::parse(&self.rest_url)
            .map_err(|e| ForgeError::Api(format!("bad API URL: {e}")))?;
        url.path_segments_mut()
            .map_err(|()| ForgeError::Api("API URL cannot take a path".to_owned()))?
            .pop_if_empty()
            .extend(["repos", key.repo.owner.as_str(), key.repo.name.as_str()])
            .extend(tail);
        Ok(url)
    }

    fn search_pages(&self, query: &str) -> Result<Vec<Page>, ForgeError> {
        let mut pages = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let reply = self.graphql(SEARCH_QUERY, &json!({ "q": query, "after": after }))?;
            let page: Page = serde_json::from_value(reply.data.unwrap_or(Value::Null))?;
            let next = page
                .search
                .page_info
                .as_ref()
                .filter(|p| p.has_next_page)
                .and_then(|p| p.end_cursor.clone());
            pages.push(page);
            match next {
                Some(cursor) => after = Some(cursor),
                None => break,
            }
        }
        Ok(pages)
    }

    fn approve_chunk(&self, crs: &[ChangeRequest]) -> Vec<ApprovalResult> {
        let (query, vars) = approve_mutation(crs);
        let reply = match self.graphql(&query, &vars) {
            Ok(reply) => reply,
            Err(e) => {
                let msg = e.to_string();
                return crs
                    .iter()
                    .map(|cr| (cr.key.clone(), Err(ForgeError::Api(msg.clone()))))
                    .collect();
            }
        };
        let mut failed: HashMap<String, String> = HashMap::new();
        for err in &reply.errors {
            if let Some(alias) = err.path.first().and_then(Value::as_str) {
                failed.insert(alias.to_owned(), err.message.clone());
            }
        }
        crs.iter()
            .enumerate()
            .map(|(i, cr)| {
                let outcome = match failed.remove(&format!("a{i}")) {
                    Some(msg) => Err(ForgeError::Api(msg)),
                    None => Ok(()),
                };
                (cr.key.clone(), outcome)
            })
            .collect()
    }
}

fn side(side: Side) -> &'static str {
    match side {
        Side::Old => "LEFT",
        Side::New => "RIGHT",
    }
}

fn review_comment(c: &DraftComment) -> Value {
    let mut out = json!({
        "path": c.path.as_str(),
        "body": c.body,
        "line": c.line,
        "side": side(c.side),
    });
    if let (Some((start_side, start)), Some(map)) = (c.start, out.as_object_mut()) {
        map.insert("start_line".to_owned(), json!(start));
        map.insert("start_side".to_owned(), json!(side(start_side)));
    }
    out
}

fn review_body(review: &ReadyReview) -> Value {
    let event = match review.verdict() {
        Verdict::Approve => "APPROVE",
        Verdict::RequestChanges => "REQUEST_CHANGES",
        Verdict::Comment => "COMMENT",
    };
    json!({
        "commit_id": review.head().as_str(),
        "body": review.body(),
        "event": event,
        "comments": review.comments().iter().map(review_comment).collect::<Vec<_>>(),
    })
}

fn approve_mutation(crs: &[ChangeRequest]) -> (String, Value) {
    let mut params = String::new();
    let mut body = String::new();
    let mut vars = serde_json::Map::new();
    for (i, cr) in crs.iter().enumerate() {
        let sep = if i == 0 { "" } else { ", " };
        let _ = write!(params, "{sep}$p{i}: ID!");
        let _ = write!(
            body,
            " a{i}: addPullRequestReview(input: {{pullRequestId: $p{i}, event: APPROVE}}) {{ clientMutationId }}"
        );
        vars.insert(
            format!("p{i}"),
            Value::String(cr.forge_id.as_str().to_owned()),
        );
    }
    (
        format!("mutation({params}) {{{body} }}"),
        Value::Object(vars),
    )
}

// GitHub search costs about 0.1s per PR and cuts a request off at 10s, so
// searches page in 25s. Scale: at most 4 pages (100 PRs) per search.
const MAX_PAGES: usize = 4;

const SEARCH_QUERY: &str = r"
query($q: String!, $after: String) {
  viewer { login }
  rateLimit { limit remaining resetAt }
  search(query: $q, type: ISSUE, first: 25, after: $after) {
    pageInfo { hasNextPage endCursor }
    nodes { ...pr }
  }
}
fragment pr on PullRequest {
  id number title url isDraft updatedAt additions deletions changedFiles
  isCrossRepository baseRefName headRefName headRefOid mergeable reviewDecision
  author { login }
  repository { name viewerPermission owner { login } }
  reviewRequests(first: 20) {
    nodes { requestedReviewer { __typename ... on Team { combinedSlug } ... on User { login } } }
  }
  commits(last: 1) { nodes { commit { statusCheckRollup { contexts(first: 1) {
    checkRunCountsByState { state count }
    statusContextCountsByState { state count }
  } } } } }
}";

#[derive(Debug, Deserialize)]
struct GqlReply {
    data: Option<Value>,
    #[serde(default)]
    errors: Vec<GqlError>,
}

impl GqlReply {
    fn error_text(&self) -> String {
        let msgs: Vec<&str> = self.errors.iter().map(|e| e.message.as_str()).collect();
        if msgs.is_empty() {
            "empty GraphQL response".to_owned()
        } else {
            msgs.join("; ")
        }
    }
}

#[derive(Debug, Deserialize)]
struct GqlError {
    message: String,
    #[serde(default)]
    path: Vec<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    viewer: GqlLogin,
    rate_limit: Option<GqlRate>,
    search: GqlSearch,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlPageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlRate {
    limit: u32,
    remaining: u32,
    reset_at: jiff::Timestamp,
}

#[derive(Debug, Deserialize)]
struct GqlLogin {
    login: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlSearch {
    page_info: Option<GqlPageInfo>,
    nodes: Vec<Option<serde_json::Map<String, Value>>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlPr {
    id: String,
    number: u64,
    title: String,
    url: String,
    is_draft: bool,
    updated_at: jiff::Timestamp,
    additions: u32,
    deletions: u32,
    changed_files: u32,
    is_cross_repository: bool,
    base_ref_name: String,
    head_ref_name: String,
    head_ref_oid: String,
    mergeable: String,
    review_decision: Option<String>,
    author: Option<GqlLogin>,
    repository: GqlRepo,
    review_requests: GqlNodes<GqlRequest>,
    commits: GqlNodes<GqlCommitNode>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlRepo {
    name: String,
    viewer_permission: Option<String>,
    owner: GqlLogin,
}

#[derive(Debug, Deserialize)]
struct GqlNodes<T> {
    nodes: Vec<T>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlRequest {
    requested_reviewer: Option<GqlReviewer>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlReviewer {
    combined_slug: Option<String>,
    login: Option<String>,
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
    contexts: GqlContexts,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlContexts {
    #[serde(default)]
    check_run_counts_by_state: Vec<GqlCount>,
    #[serde(default)]
    status_context_counts_by_state: Vec<GqlCount>,
}

#[derive(Debug, Deserialize)]
struct GqlCount {
    state: String,
    count: u32,
}

// One review-requested search covers team and direct asks; a request naming the viewer makes it Direct.
fn inbox_from(searches: [(Vec<Page>, ReviewAsk); 2]) -> Result<Inbox, ForgeError> {
    let mut viewer = None;
    let mut budget: Option<RateBudget> = None;
    let mut by_key: HashMap<CrKey, ChangeRequest> = HashMap::new();
    for (pages, ask) in searches {
        for page in pages {
            if viewer.is_none() {
                viewer = Some(Login::parse(page.viewer.login)?);
            }
            if let Some(r) = page.rate_limit
                && budget.is_none_or(|b| r.remaining < b.remaining)
            {
                budget = Some(RateBudget {
                    remaining: r.remaining,
                    limit: r.limit,
                    reset_at: r.reset_at,
                });
            }
            for node in page
                .search
                .nodes
                .into_iter()
                .flatten()
                .filter(|n| !n.is_empty())
            {
                let pr: GqlPr = serde_json::from_value(Value::Object(node))?;
                let me = viewer.as_ref().map(Login::as_str);
                let direct = pr.review_requests.nodes.iter().any(|r| {
                    r.requested_reviewer
                        .as_ref()
                        .and_then(|r| r.login.as_deref())
                        .is_some_and(|l| Some(l) == me)
                });
                let ask = if ask == ReviewAsk::Team && direct {
                    ReviewAsk::Direct
                } else {
                    ask
                };
                let cr = change_request(pr, ask)?;
                by_key.insert(cr.key.clone(), cr);
            }
        }
    }
    let viewer = viewer.ok_or_else(|| ForgeError::Api("search returned no pages".to_owned()))?;
    Ok(Inbox {
        viewer,
        crs: by_key.into_values().collect(),
        budget,
    })
}

fn change_request(pr: GqlPr, ask: ReviewAsk) -> Result<ChangeRequest, ForgeError> {
    let repo = RepoId {
        owner: Owner::parse(pr.repository.owner.login)?,
        name: RepoName::parse(pr.repository.name)?,
    };
    let checks = pr
        .commits
        .nodes
        .into_iter()
        .last()
        .and_then(|n| n.commit.status_check_rollup)
        .map_or_else(CheckSummary::default, |r| check_summary(&r.contexts));
    let teams = pr
        .review_requests
        .nodes
        .into_iter()
        .filter_map(|r| r.requested_reviewer.and_then(|r| r.combined_slug))
        .map(TeamSlug::parse)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ChangeRequest {
        key: CrKey {
            forge: ForgeKind::GitHub,
            repo,
            number: CrNumber::new(pr.number)?,
        },
        forge_id: ForgeId::parse(pr.id)?,
        title: Title::parse(sanitize_title(&pr.title))?,
        author: Login::parse(pr.author.map_or_else(|| "ghost".to_owned(), |a| a.login))?,
        url: WebUrl::parse(pr.url)?,
        draft: pr.is_draft,
        cross_repo: pr.is_cross_repository,
        can_merge: matches!(
            pr.repository.viewer_permission.as_deref(),
            Some("ADMIN" | "MAINTAIN" | "WRITE")
        ),
        base_ref: BranchName::parse(pr.base_ref_name)?,
        head_ref: BranchName::parse(pr.head_ref_name)?,
        head_sha: CommitSha::parse(pr.head_ref_oid)?,
        review: review_status(pr.review_decision.as_deref()),
        checks,
        mergeable: mergeability(&pr.mergeable),
        ask,
        teams,
        size: DiffStat {
            additions: pr.additions,
            deletions: pr.deletions,
            files: pr.changed_files,
        },
        updated_at: pr.updated_at,
    })
}

fn sanitize_title(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let clean = clean.trim();
    if clean.is_empty() {
        "(untitled)".to_owned()
    } else {
        clean.to_owned()
    }
}

fn review_status(decision: Option<&str>) -> ReviewStatus {
    match decision {
        Some("APPROVED") => ReviewStatus::Approved,
        Some("CHANGES_REQUESTED") => ReviewStatus::ChangesRequested,
        Some("REVIEW_REQUIRED") => ReviewStatus::ReviewRequired,
        _ => ReviewStatus::NotRequired,
    }
}

fn mergeability(raw: &str) -> Mergeability {
    match raw {
        "MERGEABLE" => Mergeability::Clean,
        "CONFLICTING" => Mergeability::Conflicting,
        _ => Mergeability::Unknown,
    }
}

// Unknown states count as pending so a new GitHub state never looks green.
fn check_summary(contexts: &GqlContexts) -> CheckSummary {
    let mut sum = CheckSummary::default();
    let counts = contexts
        .check_run_counts_by_state
        .iter()
        .chain(&contexts.status_context_counts_by_state);
    for GqlCount { state, count } in counts {
        let bucket = match state.as_str() {
            "SUCCESS" | "COMPLETED" => &mut sum.passed,
            "FAILURE" | "ERROR" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED"
            | "STARTUP_FAILURE" => &mut sum.failed,
            "SKIPPED" | "NEUTRAL" | "STALE" => &mut sum.skipped,
            _ => &mut sum.pending,
        };
        *bucket = bucket.saturating_add(*count);
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../tests/fixtures/inbox.json");

    fn inbox() -> Inbox {
        let reply: GqlReply = serde_json::from_str(FIXTURE).unwrap_or_else(|e| unreachable!("{e}"));
        let data = reply.data.unwrap_or(Value::Null);
        let page = |alias: &str| -> Vec<Page> {
            let one = json!({ "viewer": data.get("viewer"), "rateLimit": data.get("rateLimit"), "search": data.get(alias) });
            vec![serde_json::from_value(one).unwrap_or_else(|e| unreachable!("{e}"))]
        };
        inbox_from([
            (page("mine"), ReviewAsk::NotAsked),
            (page("any"), ReviewAsk::Team),
        ])
        .unwrap_or_else(|e| unreachable!("{e}"))
    }

    fn find(inbox: &Inbox, number: u64) -> &ChangeRequest {
        inbox
            .crs
            .iter()
            .find(|c| c.key.number.get() == number)
            .unwrap_or_else(|| unreachable!("#{number} missing"))
    }

    #[test]
    fn inbox_from_should_map_every_field() {
        let inbox = inbox();
        assert_eq!(inbox.viewer.as_str(), "me");
        assert_eq!(
            inbox.crs.len(),
            3,
            "null and non-PR nodes are skipped, duplicates merged"
        );
        assert_eq!(inbox.budget.map(|b| b.remaining), Some(4990));

        let mine = find(&inbox, 10);
        assert_eq!(mine.ask, ReviewAsk::NotAsked);
        assert_eq!(mine.review, ReviewStatus::Approved);
        assert_eq!(mine.mergeable, Mergeability::Clean);
        assert_eq!(
            mine.checks,
            CheckSummary {
                passed: 3,
                failed: 1,
                pending: 2,
                skipped: 1
            }
        );
        assert_eq!(
            mine.size,
            DiffStat {
                additions: 5,
                deletions: 2,
                files: 1
            }
        );
        assert_eq!(mine.title.as_str(), "Fix the thing");

        let both = find(&inbox, 20);
        assert_eq!(
            both.ask,
            ReviewAsk::Direct,
            "a direct request outranks a team request"
        );
        assert_eq!(both.teams.len(), 1);
        assert_eq!(both.review, ReviewStatus::NotRequired);
        assert_eq!(both.checks, CheckSummary::default());

        let team = find(&inbox, 30);
        assert_eq!(team.ask, ReviewAsk::Team);
        assert_eq!(team.author.as_str(), "ghost");
        assert!(team.cross_repo);
        assert!(!team.can_merge);
        assert!(mine.can_merge);
        assert_eq!(team.mergeable, Mergeability::Unknown);
    }

    #[test]
    fn approve_mutation_should_pass_ids_as_variables() {
        let inbox = inbox();
        let (query, vars) = approve_mutation(&inbox.crs);
        assert!(query.starts_with("mutation($p0: ID!, $p1: ID!, $p2: ID!)"));
        assert!(
            query.contains("a2: addPullRequestReview(input: {pullRequestId: $p2, event: APPROVE})")
        );
        assert!(
            !query.contains("PR_"),
            "ids must not be spliced into the query"
        );
        assert_eq!(vars.as_object().map(serde_json::Map::len), Some(3));
    }

    #[test]
    fn review_body_should_follow_the_rest_shape() {
        use crate::domain::{DraftKind, ReviewDraft};
        let path = |p: &str| RepoPath::parse(p).unwrap_or_else(|e| unreachable!("{e}"));
        let mut draft =
            ReviewDraft::new(CommitSha::parse("abc1234").unwrap_or_else(|e| unreachable!("{e}")));
        let comment = |kind, start| DraftComment {
            kind,
            path: path("src/a.rs"),
            start,
            side: Side::New,
            line: 9,
            body: "why?".to_owned(),
            code: vec![],
        };
        draft
            .comments
            .push(comment(DraftKind::Comment, Some((Side::Old, 7))));
        draft.comments.push(comment(DraftKind::Note, None));
        let ready = draft
            .ready(Verdict::Comment, "", false)
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(
            review_body(&ready),
            json!({
                "commit_id": "abc1234",
                "body": "",
                "event": "COMMENT",
                "comments": [{
                    "path": "src/a.rs", "body": "why?", "line": 9, "side": "RIGHT",
                    "start_line": 7, "start_side": "LEFT"
                }]
            })
        );
    }

    #[test]
    fn graphql_url_should_handle_enterprise() {
        assert_eq!(
            graphql_url("https://ghe.example.com/api/v3"),
            "https://ghe.example.com/api/graphql"
        );
        assert_eq!(
            graphql_url("https://api.github.com"),
            "https://api.github.com/graphql"
        );
    }
}
