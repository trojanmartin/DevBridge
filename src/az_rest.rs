//! Azure DevOps REST API provider (7.1) behind OAuth bearer tokens or a personal access token.
//!
//! OAuth tokens are minted by the signed-in Azure CLI
//! (`az account get-access-token --resource 499b84ac-1321-427f-aa17-267ca6975798`) and cached in
//! memory for the life of the process. Alternatively, a personal access token is read from the OS
//! credential store and sent as Basic auth. Neither credential is written to SQLite, logs or
//! fixtures.
//!

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD};
use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use reqwest::Method;
use reqwest::StatusCode;
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER};
use serde_json::{Map, Value, json};

use crate::az::{find_on_path, org_name_from_url};
use crate::comments::{self, PrThread};
use crate::conflicts::ConflictBlobFetch;
use crate::diff::{
    self, FileContent, FileDiff, FileSide, PrChange, PrCommit, PrDiffFiles, PrIteration,
};
use crate::explorer::{
    BranchStats, MAX_TREE_ENTRIES_PER_DIR, RepoCodeMatch, RepoCodeSearchPage, RepoCommit,
    RepoCommitChange, RepoRefKind, RepoTreeEntry, RepoTreePage, item_name, normalize_item_path,
};
use crate::model::{
    ApprovalDecision, ApprovalIdentity, ApprovalStep, BranchPolicyScope, BuildArtifact,
    GroupMember, IdentityRef, MergeStrategy, NewPullRequest, Org, Pipeline, PipelineApproval,
    PipelineQueueStatus, PipelineRun, Policy, PrAutoComplete, Project, PullRequest, Repo,
    RepoReadme, RepoTag, Reviewer, RunDetail, RunParameter, Snapshot, SnapshotSections,
    TestSummary, TimelineRecord, approvals_for_run, encode_component, now_iso, order_timeline,
    pipeline_web_url, pr_web_url, repo_web_url, run_web_url, sort_tags_newest_first, strip_ref,
};

/// Azure DevOps' well-known resource id, used when asking the CLI for a token.
const TOKEN_RESOURCE: &str = "499b84ac-1321-427f-aa17-267ca6975798";
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const TOKEN_TIMEOUT: Duration = Duration::from_secs(30);
const TOKEN_REFRESH_MARGIN_SECS: i64 = 300;
const USER_AGENT: &str = "DevBridge/0.1";
const MAX_LOG_LINES: usize = 2_000;
/// Saving a log fetches the full server log with a higher, still bounded safety cap.
const MAX_FULL_LOG_LINES: usize = 50_000;
/// Pending approvals and their steps are bounded per project response.
const MAX_PENDING_APPROVALS: usize = 100;
const MAX_APPROVAL_STEPS: usize = 100;
const MAX_APPROVAL_COMMENTS: usize = 20;
/// Reviewer group expansion is bounded in group hops, total members and lookup batch size.
const MAX_GROUP_EXPANSION_GROUPS: usize = 8;
const MAX_GROUP_EXPANSION_DEPTHS: usize = 2;
const MAX_GROUP_MEMBER_DESCRIPTORS: usize = 200;
const MAX_GROUP_MEMBERS: usize = 120;
const MAX_GROUP_LOOKUP_KEYS: usize = 300;
/// Build artifact lists are bounded so one large build cannot exhaust memory.
const MAX_ARTIFACTS: usize = 200;
/// Fallback test-run summaries read at most this many runs for one build.
const MAX_TEST_RUNS: usize = 100;
/// Changed-file lists are capped so a pathologically large PR cannot exhaust memory.
const MAX_DIFF_FILES: usize = 2_000;
const DIFF_CHANGES_PAGE: usize = 2_000;
/// Policy scopes are a small read-only metadata response; keep parsing bounded regardless.
const MAX_BRANCH_POLICY_SCOPES: usize = 2_000;
/// README rendering is bounded independently of the 1.5 MB file read so a huge document cannot
/// make the overview Markdown expensive to shape.
const README_RENDER_CHARS: usize = 40_000;
/// JSON responses escape newlines, so the transport cap is a few times the file cap.
const MAX_ITEM_RESPONSE_BYTES: usize = diff::MAX_FILE_BYTES * 3 + 65_536;
/// The transport cap for a raster preview. It is the diff image cap plus a small JSON wrapper
/// allowance; the decoded bytes are checked against the same cap again.
const MAX_IMAGE_RESPONSE_BYTES: usize = diff::MAX_IMAGE_BYTES + 65_536;
/// The Accept header for a raster read. Azure DevOps streams the raw blob for octet-stream.
const IMAGE_ACCEPT: &str = "application/octet-stream";
/// Conflict list pages ask for this many rows at a time and stop at a short page or this bound.
const PR_CONFLICTS_PAGE: usize = 1_000;
const MAX_PR_CONFLICTS: usize = 2_000;

/// How DevBridge authenticates to Azure DevOps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuthMethod {
    /// Mint an OAuth token with the signed-in Azure CLI.
    #[default]
    AzureCli,
    /// Read a personal access token from the OS credential store.
    Pat,
}

impl AuthMethod {
    pub fn parse(value: &str) -> AuthMethod {
        match value.trim().to_ascii_lowercase().as_str() {
            "pat" => AuthMethod::Pat,
            _ => AuthMethod::AzureCli,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            AuthMethod::AzureCli => "azure_cli",
            AuthMethod::Pat => "pat",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AuthMethod::AzureCli => "Azure CLI",
            AuthMethod::Pat => "Personal access token",
        }
    }
}

/// The process-wide authentication mode and token cache.
///
/// Every REST client and refresh worker shares this value, so changing the auth method or saving
/// a PAT does not require rebuilding the backend.
#[derive(Clone)]
pub struct AuthConfig {
    inner: Arc<Mutex<AuthInner>>,
    refresh: Arc<Mutex<()>>,
}

struct AuthInner {
    method: AuthMethod,
    program: Option<PathBuf>,
    pat: Option<String>,
    token: Option<Token>,
}

#[derive(Clone)]
struct Token {
    access_token: String,
    expires_at: DateTime<Utc>,
}

/// One request's credential. `Debug` never exposes the secret.
#[derive(Clone)]
enum Auth {
    Bearer(String),
    Pat(String),
}

impl Auth {
    fn header_value(&self) -> String {
        match self {
            Auth::Bearer(token) => format!("Bearer {token}"),
            Auth::Pat(token) => format!("Basic {}", STANDARD.encode(format!(":{token}"))),
        }
    }

    fn is_pat(&self) -> bool {
        matches!(self, Auth::Pat(_))
    }
}

impl fmt::Debug for Auth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Auth::Bearer(_) => f.write_str("Auth::Bearer(<redacted>)"),
            Auth::Pat(_) => f.write_str("Auth::Pat(<redacted>)"),
        }
    }
}

impl AuthConfig {
    /// The shared configuration used by every backend and refresh worker.
    pub fn shared() -> &'static AuthConfig {
        static SHARED: OnceLock<AuthConfig> = OnceLock::new();
        SHARED.get_or_init(|| AuthConfig {
            inner: Arc::new(Mutex::new(AuthInner {
                method: AuthMethod::AzureCli,
                program: detect_program(),
                pat: None,
                token: None,
            })),
            refresh: Arc::new(Mutex::new(())),
        })
    }

    /// Switch auth methods and drop the cached OAuth token. A saved PAT is kept for when the
    /// caller switches back.
    pub fn configure(&self, method: AuthMethod) {
        if let Ok(mut inner) = self.inner.lock() {
            if inner.method != method {
                inner.token = None;
            }
            inner.method = method;
            if method == AuthMethod::AzureCli {
                // The CLI may have been installed after launch. Recheck on every explicit switch
                // or environment probe so Recheck can recover without a restart.
                inner.program = detect_program();
            }
        }
    }

    /// Replace the saved PAT in memory. The caller is responsible for the credential store.
    pub fn set_pat(&self, pat: Option<String>) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.pat = pat
                .map(|token| token.trim().to_string())
                .filter(|token| !token.is_empty());
            inner.token = None;
        }
    }

    pub fn has_pat(&self) -> bool {
        self.inner
            .lock()
            .map(|inner| inner.pat.is_some())
            .unwrap_or(false)
    }

    pub fn method(&self) -> AuthMethod {
        self.inner
            .lock()
            .map(|inner| inner.method)
            .unwrap_or(AuthMethod::AzureCli)
    }

    /// Return a credential, refreshing the CLI token when needed. `force_refresh` is used once
    /// after an HTTP 401.
    fn authorization(&self, force_refresh: bool) -> Result<Auth, AzRestError> {
        // Fast path: no network and no refresh lock while the cached token is good or the method
        // needs no cache at all.
        {
            let inner = self.inner.lock().map_err(|_| {
                AzRestError::Command("The authentication cache is unavailable.".into())
            })?;
            match inner.method {
                AuthMethod::Pat => {
                    return inner
                        .pat
                        .clone()
                        .map(Auth::Pat)
                        .ok_or(AzRestError::PatMissing);
                }
                AuthMethod::AzureCli => {
                    if !force_refresh
                        && let Some(token) = inner.token.as_ref().filter(|token| fresh(token))
                    {
                        return Ok(Auth::Bearer(token.access_token.clone()));
                    }
                }
            }
        }

        // Only one thread refreshes at a time. The inner lock is not held across the CLI call so
        // saving a PAT or switching methods stays responsive.
        let _refresh = self.refresh.lock().map_err(|_| {
            AzRestError::Command("The authentication refresh lock is unavailable.".into())
        })?;
        let (method, program, pat, cached) = {
            let inner = self.inner.lock().map_err(|_| {
                AzRestError::Command("The authentication cache is unavailable.".into())
            })?;
            (
                inner.method,
                inner.program.clone(),
                inner.pat.clone(),
                inner
                    .token
                    .as_ref()
                    .filter(|token| fresh(token))
                    .map(|token| token.access_token.clone()),
            )
        };
        match method {
            AuthMethod::Pat => pat.map(Auth::Pat).ok_or(AzRestError::PatMissing),
            AuthMethod::AzureCli => {
                if !force_refresh && let Some(token) = cached {
                    return Ok(Auth::Bearer(token));
                }
                let program = program.ok_or(AzRestError::NotInstalled)?;
                let token = fetch_token(&program)?;
                let access_token = token.access_token.clone();
                if let Ok(mut inner) = self.inner.lock()
                    && inner.method == AuthMethod::AzureCli
                {
                    inner.token = Some(token);
                }
                Ok(Auth::Bearer(access_token))
            }
        }
    }
}

fn fresh(token: &Token) -> bool {
    token.expires_at.timestamp() - Utc::now().timestamp() > TOKEN_REFRESH_MARGIN_SECS
}

#[derive(Clone)]
pub struct AzRest {
    // `None` only when the TLS client could not be initialized; reported as a readable error
    // instead of panicking inside the UI thread.
    client: Option<Client>,
    /// Azure DevOps identity ids, cached per organization for the life of the process.
    user_ids: Arc<Mutex<HashMap<String, String>>>,
    /// Organizations where the Search service answered 400/401/403/404. Code search is a separate
    /// service that can be disabled, unindexed or outside the credential's scope; remembering the
    /// answer keeps a typed query from repeating a request that cannot succeed. An explicit retry
    /// clears it for that organization.
    code_search_off: Arc<Mutex<HashSet<String>>>,
    /// Which test-summary endpoint answered for an organization. A legacy-only organization
    /// would otherwise pay for a failing modern-host request on every run detail and poll tick.
    /// Only definitive summary parses are remembered; the test-runs fallback is never cached.
    test_summary_route: Arc<Mutex<HashMap<String, TestRoute>>>,
    /// Organizations whose Git Items endpoint answered a raw `$format=OctetStream` text read.
    /// Probed lazily on the first text read per organization.
    text_octet_ok: Arc<Mutex<HashSet<String>>>,
    /// Organizations where octet-stream text reads fell back to the JSON GitItem path, so later
    /// reads go straight to JSON without repeating the probe.
    text_octet_unavailable: Arc<Mutex<HashSet<String>>>,
    /// Test-only deterministic transport so REST tests never touch the network or global auth.
    #[cfg(test)]
    mock: Option<Arc<MockHandler>>,
}

/// The two test-summary endpoints whose response shapes are shared by [`parse_test_result_summary`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TestRoute {
    Modern,
    Legacy,
}

/// Classification of a raw octet-stream text read.
enum RawTextRead {
    Content(FileContent),
    Missing,
    /// The raw response cannot be classified identically to the JSON GitItem path; retry once
    /// through that path for this read and stop probing octet-stream for the organization.
    Fallback,
}

#[cfg(test)]
pub(crate) type MockHandler =
    dyn Fn(&str, &str, Option<&Value>, &str, usize) -> Result<MockReply, AzRestError> + Send + Sync;

/// One canned response for the test-only REST transport.
#[cfg(test)]
#[derive(Clone, Debug)]
pub(crate) struct MockReply {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    pub truncated: bool,
}

#[cfg(test)]
impl MockReply {
    pub(crate) fn json(value: Value) -> MockReply {
        MockReply {
            status: 200,
            content_type: "application/json".into(),
            body: value.to_string().into_bytes(),
            truncated: false,
        }
    }

    pub(crate) fn status(status: u16) -> MockReply {
        MockReply {
            status,
            content_type: "application/json".into(),
            body: Vec::new(),
            truncated: false,
        }
    }
}

struct RawResponse {
    content_type: String,
    body: Vec<u8>,
    truncated: bool,
}

/// One bounded code-search page. The Search service is a separate host, so the request also
/// carries the organization URL the page is scoped to.
#[derive(Clone, Copy, Debug)]
pub struct RepoCodeSearchRequest<'a> {
    pub org_url: &'a str,
    pub project: &'a str,
    pub repository: &'a str,
    pub reference: &'a str,
    pub reference_kind: RepoRefKind,
    pub query: &'a str,
    pub top: u32,
    pub skip: u32,
}

/// One bounded commits page request. The paging values are explicit so the state layer keeps
/// them bounded and the URL builder stays a pure function.
#[derive(Clone, Copy, Debug)]
pub struct RepoCommitsRequest<'a> {
    pub org_url: &'a str,
    pub project: &'a str,
    pub repository: &'a str,
    pub reference: &'a str,
    pub kind: RepoRefKind,
    /// `searchCriteria.itemPath` for a single file's history.
    pub path_filter: Option<&'a str>,
    pub top: u32,
    pub skip: u32,
}

impl fmt::Debug for AzRest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never expose an access token or PAT through a derived Debug output.
        f.debug_struct("AzRest")
            .field("auth", &AuthConfig::shared().method())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub enum AzRestError {
    NotInstalled,
    NotLoggedIn(String),
    PatMissing,
    PatRejected(String),
    Timeout(String),
    Malformed(String),
    Network(String),
    Http {
        status: u16,
        url: String,
        body: String,
    },
    RateLimited {
        url: String,
        retry_after: Option<u64>,
    },
    /// The Azure DevOps Search service refused this organization: the endpoint is disabled,
    /// still indexing, or the credential cannot read code. The Files browser keeps working.
    CodeSearchUnavailable(String),
    Command(String),
    Io(String),
}

impl AzRestError {
    pub fn message(&self) -> String {
        match self {
            AzRestError::NotInstalled => {
                "Azure CLI (`az`) was not found. Install it and reopen DevBridge.".into()
            }
            AzRestError::NotLoggedIn(m) => {
                format!("Azure CLI is not signed in. Run `az login` in a terminal. {m}")
            }
            AzRestError::PatMissing => {
                "No Azure DevOps personal access token is saved. Add one in Settings → Connections."
                    .into()
            }
            AzRestError::PatRejected(m) => {
                format!("Azure DevOps rejected the personal access token. {m}")
            }
            AzRestError::Timeout(m) => format!("The Azure CLI timed out. {m}"),
            AzRestError::Malformed(m) => format!("Azure DevOps returned unexpected output. {m}"),
            AzRestError::Network(m) => format!("Could not reach Azure DevOps. {m}"),
            AzRestError::Http { status, url, body } => {
                if body.is_empty() {
                    format!("Azure DevOps request failed (HTTP {status}) for {url}.")
                } else {
                    format!("Azure DevOps request failed (HTTP {status}) for {url}. {body}")
                }
            }
            AzRestError::RateLimited { url, retry_after } => match retry_after {
                Some(secs) => {
                    format!(
                        "Azure DevOps rate limit reached (HTTP 429). Retry after {secs}s. {url}"
                    )
                }
                None => {
                    format!("Azure DevOps rate limit reached (HTTP 429). Retry shortly. {url}")
                }
            },
            AzRestError::Command(m) => m.clone(),
            AzRestError::Io(m) => format!("Could not start the Azure CLI. {m}"),
            AzRestError::CodeSearchUnavailable(m) => m.clone(),
        }
    }

    /// Whether this failure means the Search service cannot be used for the organization at all.
    /// The state layer turns it into a muted, actionable message and stops asking until the
    /// reader retries.
    pub fn code_search_unavailable(&self) -> bool {
        match self {
            AzRestError::CodeSearchUnavailable(_) => true,
            AzRestError::Http { status, .. } => matches!(status, 400 | 401 | 403 | 404),
            AzRestError::NotLoggedIn(_) | AzRestError::PatMissing | AzRestError::PatRejected(_) => {
                true
            }
            _ => false,
        }
    }
}

/// One repository file commit performed through the documented Git Pushes API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoFilePushOutcome {
    pub commit_id: String,
    pub new_object_id: String,
    /// Full ref name the server reported for the updated ref.
    pub ref_name: String,
}

/// Actionable failures for a repository file commit. Stale-tip and permission failures keep their
/// own variants so the commit sheet can explain them without leaking raw API responses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepoFilePushError {
    Stale(String),
    Permission(String),
    Other(String),
}

impl RepoFilePushError {
    pub fn message(&self) -> &str {
        match self {
            RepoFilePushError::Stale(message)
            | RepoFilePushError::Permission(message)
            | RepoFilePushError::Other(message) => message,
        }
    }

    pub fn is_stale(&self) -> bool {
        matches!(self, RepoFilePushError::Stale(_))
    }

    pub fn is_permission(&self) -> bool {
        matches!(self, RepoFilePushError::Permission(_))
    }
}

impl fmt::Display for RepoFilePushError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for RepoFilePushError {}

/// Plain-language copy for missing Code (write) permission, shared by HTTP 401/403 and PAT scope
/// failures so the UI never shows a raw REST URL or token error.
const REPO_FILE_PERMISSION_MESSAGE: &str = "Your Azure DevOps account does not have permission \
    to save file changes in this repository. Ask a repository administrator for Code (write) \
    permission.";
const REPO_FILE_STALE_MESSAGE: &str = "The branch changed since you opened this file. Reload \
    the file before trying again.";

impl std::fmt::Display for AzRestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for AzRestError {}

impl AzRest {
    /// Build the REST provider. The token source is selected by [`AuthConfig`].
    pub fn new() -> AzRest {
        let client = Client::builder()
            .timeout(HTTP_TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .gzip(true)
            .user_agent(USER_AGENT)
            .build()
            .ok();
        AzRest {
            client,
            user_ids: Arc::new(Mutex::new(HashMap::new())),
            code_search_off: Arc::new(Mutex::new(HashSet::new())),
            test_summary_route: Arc::new(Mutex::new(HashMap::new())),
            text_octet_ok: Arc::new(Mutex::new(HashSet::new())),
            text_octet_unavailable: Arc::new(Mutex::new(HashSet::new())),
            #[cfg(test)]
            mock: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn test_with_mock(
        handler: impl Fn(&str, &str, Option<&Value>, &str, usize) -> Result<MockReply, AzRestError>
        + Send
        + Sync
        + 'static,
    ) -> AzRest {
        AzRest {
            mock: Some(Arc::new(handler)),
            ..AzRest::new()
        }
    }

    /// Build the REST provider.
    ///
    /// Authentication is no longer a prerequisite for construction: a PAT may be saved later,
    /// and the Azure CLI may be installed after launch. Requests report the missing credential
    /// when they run.
    pub fn detect() -> Option<AzRest> {
        Some(AzRest::new())
    }

    pub fn projects(&self, org_url: &str) -> Result<Vec<Project>, AzRestError> {
        let url = org_api(org_url, "projects?$top=500&api-version=7.1");
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_projects(&value, org_url))
    }

    /// Fetch one project's repositories, pull requests, pipelines and runs concurrently.
    ///
    /// Partial failures are collected in [`Snapshot::errors`].
    pub fn snapshot(&self, org: &Org, project: &Project) -> Snapshot {
        self.snapshot_sections(org, project, SnapshotSections::ALL)
    }

    /// Fetch only the requested sections of one project snapshot concurrently. Sections that were
    /// not requested stay empty and add no errors; `snapshot.sections` records the request.
    pub fn snapshot_sections(
        &self,
        org: &Org,
        project: &Project,
        want: SnapshotSections,
    ) -> Snapshot {
        let mut snapshot = Snapshot {
            org_url: org.url.clone(),
            project: project.name.clone(),
            fetched_at: now_iso(),
            sections: want,
            ..Snapshot::default()
        };
        let (repos, open, merged, pipelines, runs) = std::thread::scope(|scope| {
            let repos = want
                .repos
                .then(|| scope.spawn(|| self.repos(&org.url, &project.name)));
            let open = want.prs_open.then(|| {
                scope.spawn(|| self.pull_requests(&org.url, &project.name, "active", 200))
            });
            let merged = want.prs_merged.then(|| {
                scope.spawn(|| self.pull_requests(&org.url, &project.name, "completed", 100))
            });
            let pipelines = want
                .pipelines
                .then(|| scope.spawn(|| self.pipelines(&org.url, &project.name)));
            let runs = want
                .runs
                .then(|| scope.spawn(|| self.runs(&org.url, &project.name, 120)));
            let repos = repos.map(|handle| join(handle, "repositories"));
            let open = open.map(|handle| join(handle, "open pull requests"));
            let merged = merged.map(|handle| join(handle, "merged pull requests"));
            let pipelines = pipelines.map(|handle| join(handle, "pipelines"));
            let runs = runs.map(|handle| join(handle, "pipeline runs"));
            (repos, open, merged, pipelines, runs)
        });

        if let Some(repos) = repos {
            snapshot.repos = collect(repos, &mut snapshot.errors);
        }
        if let Some(open) = open {
            snapshot.prs_open = collect(open, &mut snapshot.errors);
        }
        if let Some(merged) = merged {
            snapshot.prs_merged = collect(merged, &mut snapshot.errors);
        }
        if let Some(pipelines) = pipelines {
            snapshot.pipelines = collect(pipelines, &mut snapshot.errors);
        }
        if let Some(runs) = runs {
            snapshot.runs = collect(runs, &mut snapshot.errors);
        }

        snapshot.prs_open.sort_by(|a, b| b.created.cmp(&a.created));
        snapshot
            .prs_merged
            .sort_by(|a, b| b.activity_time().cmp(a.activity_time()));
        snapshot
            .runs
            .sort_by(|a, b| b.queue_time.cmp(&a.queue_time));
        snapshot
    }

    pub fn repos(&self, org_url: &str, project: &str) -> Result<Vec<Repo>, AzRestError> {
        let url = project_api(org_url, project, "git/repositories?api-version=7.1");
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_repos(&value, org_url, project))
    }

    pub fn tags(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
    ) -> Result<Vec<RepoTag>, AzRestError> {
        let url = project_api(
            org_url,
            project,
            &format!(
                "git/repositories/{}/refs?filter=tags/&api-version=7.1",
                encode_component(repository)
            ),
        );
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_tags(&value))
    }

    #[allow(dead_code)]
    pub fn branches(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
    ) -> Result<Vec<String>, AzRestError> {
        Ok(self
            .branch_refs(org_url, project, repository)?
            .into_iter()
            .map(|(name, _)| name)
            .collect())
    }

    /// Branch names with their full tip commit ids. The same refs read backs both the branch
    /// picker and write forms that need a real source commit without guessing.
    pub fn branch_refs(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
    ) -> Result<Vec<(String, String)>, AzRestError> {
        let url = project_api(
            org_url,
            project,
            &format!(
                "git/repositories/{}/refs?filter=heads/&api-version=7.1",
                encode_component(repository)
            ),
        );
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_branch_refs(&value))
    }

    /// Create a branch at an existing commit through the documented Refs - Update API.
    pub fn create_branch(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        name: &str,
        commit: &str,
    ) -> Result<(), AzRestError> {
        self.update_git_ref(
            org_url,
            project,
            repository,
            create_ref_body(RepoRefKind::Branch, name, commit)?,
        )
    }

    /// Create a tag at an existing commit through the documented Refs - Update API.
    pub fn create_tag(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        name: &str,
        commit: &str,
    ) -> Result<(), AzRestError> {
        self.update_git_ref(
            org_url,
            project,
            repository,
            create_ref_body(RepoRefKind::Tag, name, commit)?,
        )
    }

    /// Delete a branch by moving its ref from the cached current commit to the zero object id.
    pub fn delete_branch(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        name: &str,
        old_commit: &str,
    ) -> Result<(), AzRestError> {
        self.update_git_ref(
            org_url,
            project,
            repository,
            delete_ref_body(RepoRefKind::Branch, name, old_commit)?,
        )
    }

    /// Delete a tag by moving its ref from the cached object id to the zero object id.
    pub fn delete_tag(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        name: &str,
        old_object_id: &str,
    ) -> Result<(), AzRestError> {
        self.update_git_ref(
            org_url,
            project,
            repository,
            delete_ref_body(RepoRefKind::Tag, name, old_object_id)?,
        )
    }

    fn update_git_ref(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        body: Value,
    ) -> Result<(), AzRestError> {
        let url = git_ref_update_url(org_url, project, repository);
        let value = self.request(Method::POST, &url, Some(&body))?;
        match parse_ref_update_result(&value)? {
            Some(error) => Err(AzRestError::Command(error)),
            None => Ok(()),
        }
    }

    /// Commit an edited existing text file through the documented Git Pushes API. `target_branch`
    /// is either the edited branch (direct commit) or a new branch name; `old_commit` is the base
    /// branch tip used for optimistic concurrency and as the new commit's parent, including when
    /// the target branch does not exist yet.
    #[allow(clippy::too_many_arguments)]
    pub fn push_file_change(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        path: &str,
        content: &str,
        target_branch: &str,
        old_commit: &str,
        message: &str,
    ) -> Result<RepoFilePushOutcome, RepoFilePushError> {
        let body = file_push_body(path, content, target_branch, old_commit, message)
            .map_err(RepoFilePushError::Other)?;
        let url = git_push_url(org_url, project, repository);
        let value = match self.request(Method::POST, &url, Some(&body)) {
            Ok(value) => value,
            Err(error) => return Err(map_repo_file_push_error(error)),
        };
        parse_file_push_outcome(&value)
    }

    /// Enabled branch-policy scopes for a repository. Read-only; used to mark protected
    /// branches in the pickers and to keep protected source branches on merge commits.
    pub fn branch_policy_scopes(
        &self,
        org_url: &str,
        project: &str,
        repository_id: &str,
    ) -> Result<Vec<BranchPolicyScope>, AzRestError> {
        let repository_id = repository_id.trim();
        if repository_id.is_empty() {
            return Ok(Vec::new());
        }
        let url = branch_policy_configurations_url(org_url, project, repository_id);
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_branch_policy_scopes(&value, repository_id))
    }

    /// One bounded page of commits at a branch or tag, optionally restricted to a file path.
    /// Explicit actions only: the mode entry, refresh, "load older" and file history.
    pub fn repo_commits(
        &self,
        request: RepoCommitsRequest<'_>,
    ) -> Result<Vec<RepoCommit>, AzRestError> {
        let url = repo_commits_url(&request);
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_repo_commits(&value))
    }

    /// One commit's author, committer, parents and full message.
    pub fn repo_commit(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        commit_id: &str,
    ) -> Result<RepoCommit, AzRestError> {
        let url = repo_commit_url(org_url, project, repository, commit_id);
        let value = self.request(Method::GET, &url, None)?;
        parse_repo_commit(&value).ok_or_else(|| {
            AzRestError::Malformed(format!("Azure DevOps returned no commit for {commit_id}."))
        })
    }

    /// The changed files of one commit, bounded by [`crate::explorer::MAX_COMMIT_CHANGES`].
    pub fn repo_commit_changes(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        commit_id: &str,
    ) -> Result<(Vec<RepoCommitChange>, bool), AzRestError> {
        let url = repo_commit_changes_url(org_url, project, repository, commit_id);
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_commit_changes(&value))
    }

    /// Build one commit file's before/after diff against its parent (first parent for merges).
    /// Added files and root commits compare against an empty base; deleted files compare against
    /// an empty source; renames read the original path at the parent and the new path at the
    /// commit. Both sides use the same bounded, concurrent read as the PR diff builder.
    pub fn repo_commit_file_diff(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        commit_id: &str,
        parent_id: Option<&str>,
        change: &RepoCommitChange,
    ) -> Result<FileDiff, AzRestError> {
        let parent_id = parent_id.map(str::trim).filter(|parent| !parent.is_empty());
        let pr_change = change.diff_change(parent_id.is_some());
        let old_path = parent_id
            .and_then(|_| pr_change.side_path(FileSide::Base))
            .map(str::to_string);
        let new_path = pr_change.side_path(FileSide::Source).map(str::to_string);
        let (old, new) = std::thread::scope(|scope| {
            let new_handle = new_path.as_deref().map(|path| {
                scope.spawn(|| {
                    self.file_content_at(org_url, project, repository, path, commit_id, "commit")
                })
            });
            let old_handle = old_path.as_deref().map(|path| {
                let parent = parent_id.unwrap_or_default();
                scope.spawn(|| {
                    self.file_content_at(org_url, project, repository, path, parent, "commit")
                })
            });
            // Keep the PR path's error precedence: the new side wins when both reads fail.
            let new = match new_handle {
                Some(handle) => join(handle, "new commit file side")?,
                None => FileContent::empty(),
            };
            let old = match old_handle {
                Some(handle) => join(handle, "old commit file side")?,
                None => FileContent::empty(),
            };
            Ok::<_, AzRestError>((old, new))
        })?;
        Ok(diff::build_file_diff(&pr_change, old, new))
    }

    /// Ahead/behind for one branch. `base` is the comparison branch (the default branch in the
    /// branch list). The endpoint is per branch, so callers request a small bounded set.
    pub fn branch_stats(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        branch: &str,
        base: Option<&str>,
    ) -> Result<BranchStats, AzRestError> {
        let url = branch_stats_url(org_url, project, repository, branch, base);
        let value = self.request(Method::GET, &url, None)?;
        parse_branch_stats(&value, branch).ok_or_else(|| {
            AzRestError::Malformed(format!(
                "Azure DevOps returned no branch stats for {branch}."
            ))
        })
    }

    /// Find a README variant at the repository's default branch and read a bounded preview.
    /// The root listing is one bounded Git Items request; the file itself goes through the same
    /// capped reader as the file browser. Missing READMEs return `Ok(None)`.
    pub fn repo_readme(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        default_branch: &str,
    ) -> Result<Option<RepoReadme>, AzRestError> {
        let branch = strip_ref(default_branch.trim());
        if branch.is_empty() {
            return Ok(None);
        }
        let page = self.repo_tree(
            org_url,
            project,
            repository,
            "/",
            &branch,
            RepoRefKind::Branch,
        )?;
        let Some(path) = readme_path(&page.entries) else {
            return Ok(None);
        };
        let content = self.file_content_at(
            org_url,
            project,
            repository,
            &path,
            &branch,
            RepoRefKind::Branch.version_type(),
        )?;
        if content.missing {
            return Ok(None);
        }
        if content.binary {
            return Err(AzRestError::Malformed(format!(
                "{path} looks binary and cannot be rendered as Markdown."
            )));
        }
        if content.too_large {
            return Err(AzRestError::Malformed(
                content
                    .note
                    .unwrap_or_else(|| "The README is too large to render.".into()),
            ));
        }
        let Some(text) = content.text else {
            return Ok(None);
        };
        let char_count = text.chars().count();
        let content = if char_count > README_RENDER_CHARS {
            text.chars().take(README_RENDER_CHARS).collect()
        } else {
            text
        };
        Ok(Some(RepoReadme {
            path,
            content,
            truncated: char_count > README_RENDER_CHARS,
        }))
    }

    /// Read a README preview from a path already chosen from the root listing. Callers that
    /// reuse the explorer tree only pay for the capped content read.
    pub fn repo_readme_at(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        path: &str,
        branch: &str,
    ) -> Result<Option<RepoReadme>, AzRestError> {
        let branch = strip_ref(branch.trim());
        if branch.is_empty() {
            return Ok(None);
        }
        let content = self.file_content_at(
            org_url,
            project,
            repository,
            path,
            &branch,
            RepoRefKind::Branch.version_type(),
        )?;
        if content.missing {
            return Ok(None);
        }
        if content.binary {
            return Err(AzRestError::Malformed(format!(
                "{path} looks binary and cannot be rendered as Markdown."
            )));
        }
        if content.too_large {
            return Err(AzRestError::Malformed(
                content
                    .note
                    .unwrap_or_else(|| "The README is too large to render.".into()),
            ));
        }
        let Some(text) = content.text else {
            return Ok(None);
        };
        let char_count = text.chars().count();
        let content = if char_count > README_RENDER_CHARS {
            text.chars().take(README_RENDER_CHARS).collect()
        } else {
            text
        };
        Ok(Some(RepoReadme {
            path: path.to_string(),
            content,
            truncated: char_count > README_RENDER_CHARS,
        }))
    }

    /// One directory of a repository at a branch or tag. `recursionLevel=OneLevel` keeps every
    /// request small; the caller fetches a child directory only when the user expands it.
    pub fn repo_tree(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        scope_path: &str,
        reference: &str,
        kind: RepoRefKind,
    ) -> Result<RepoTreePage, AzRestError> {
        let scope = normalize_item_path(scope_path);
        let url = repo_tree_url(org_url, project, repository, &scope, reference, kind);
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_repo_tree(&value, &scope))
    }

    /// One bounded page of code search results from the Azure DevOps Search service.
    ///
    /// The Search service lives on its own host (`almsearch.dev.azure.com`), so the URL is
    /// absolute; authentication, timeouts, the single 401 retry and the HTML sign-in guard are
    /// shared with every other REST request. The service is optional for an organization: a
    /// 400/401/403/404 answer (or a missing credential) means it cannot be used, which the session
    /// remembers so a typed query never repeats a doomed request.
    pub fn code_search(
        &self,
        request: RepoCodeSearchRequest<'_>,
    ) -> Result<RepoCodeSearchPage, AzRestError> {
        let Some(url) = code_search_url(request.org_url, request.project) else {
            return Err(AzRestError::CodeSearchUnavailable(
                CODE_SEARCH_DISABLED_MESSAGE.into(),
            ));
        };
        let org = code_search_org(request.org_url);
        if self.code_search_is_off(&org) {
            return Err(AzRestError::CodeSearchUnavailable(
                CODE_SEARCH_DISABLED_MESSAGE.into(),
            ));
        }
        let body = code_search_body(&request);
        let value = match self.request(Method::POST, &url, Some(&body)) {
            Ok(value) => value,
            Err(error) if error.code_search_unavailable() => {
                self.mark_code_search_off(&org);
                let message = match &error {
                    AzRestError::NotLoggedIn(_)
                    | AzRestError::PatMissing
                    | AzRestError::PatRejected(_) => error.message(),
                    _ => CODE_SEARCH_DISABLED_MESSAGE.to_string(),
                };
                return Err(AzRestError::CodeSearchUnavailable(message));
            }
            Err(error) => return Err(error),
        };
        Ok(parse_code_search(&value))
    }

    fn code_search_is_off(&self, org: &str) -> bool {
        self.code_search_off
            .lock()
            .map(|off| off.contains(org))
            .unwrap_or(false)
    }

    fn mark_code_search_off(&self, org: &str) {
        if let Ok(mut off) = self.code_search_off.lock() {
            off.insert(org.to_string());
        }
    }

    /// Forget a remembered "code search unavailable" answer so an explicit retry asks again.
    pub fn reset_code_search_capability(&self, org_url: &str) {
        let org = code_search_org(org_url);
        if let Ok(mut off) = self.code_search_off.lock() {
            off.remove(&org);
        }
    }

    fn remembered_test_summary_route(&self, org: &str) -> Option<TestRoute> {
        self.test_summary_route
            .lock()
            .ok()
            .and_then(|routes| routes.get(org).copied())
    }

    fn remember_test_summary_route(&self, org: &str, route: TestRoute) {
        if let Ok(mut routes) = self.test_summary_route.lock() {
            routes.insert(org.to_string(), route);
        }
    }

    /// Forget a remembered test-summary route for an organization so the next read probes the
    /// modern endpoint first again.
    pub fn reset_test_summary_route(&self, org_url: &str) {
        let org = code_search_org(org_url);
        if let Ok(mut routes) = self.test_summary_route.lock() {
            routes.remove(&org);
        }
    }

    pub fn pull_requests(
        &self,
        org_url: &str,
        project: &str,
        status: &str,
        top: u32,
    ) -> Result<Vec<PullRequest>, AzRestError> {
        self.pull_requests_page(org_url, project, status, top, 0)
    }

    /// One bounded page of the project's pull-request list. Lazy inbox history walks pages with
    /// `$skip`; it never asks for more than the caller's cap.
    pub fn pull_requests_page(
        &self,
        org_url: &str,
        project: &str,
        status: &str,
        top: u32,
        skip: u32,
    ) -> Result<Vec<PullRequest>, AzRestError> {
        let url = pull_requests_url(org_url, project, status, top, skip);
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_pull_requests(&value, org_url, project))
    }

    /// One bounded page of a single repository's pull-request history. The repository path
    /// parameter must be the repository UUID; Azure DevOps scopes the result server-side, so the
    /// pager never has to walk the whole project.
    pub fn repo_pull_requests_page(
        &self,
        org_url: &str,
        project: &str,
        repository_id: &str,
        status: &str,
        top: u32,
        skip: u32,
    ) -> Result<Vec<PullRequest>, AzRestError> {
        let url = repo_pull_requests_url(org_url, project, repository_id, status, top, skip);
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_pull_requests(&value, org_url, project))
    }

    /// Create a pull request on an explicit branch pair. Mutating; only called after the user
    /// submits the repository's New pull request form.
    pub fn create_pull_request(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        request: NewPullRequest<'_>,
    ) -> Result<PullRequest, AzRestError> {
        let (method, url, body) =
            create_pull_request_request(org_url, project, repository, request)?;
        let value = self.request(method, &url, Some(&body))?;
        let mut pr = parse_pull_request(&value, org_url, project).ok_or_else(|| {
            AzRestError::Malformed(
                "Azure DevOps accepted the pull request but returned no pull request.".into(),
            )
        })?;
        if pr.repo.is_empty() || pr.repo == "—" {
            pr.repo = repository.to_string();
        }
        Ok(pr)
    }

    /// Fetch one pull request directly. Used by the in-app Azure DevOps link opener so a PR
    /// that is not in the cached snapshot can still be shown without syncing a whole project.
    pub fn pull_request(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
    ) -> Result<PullRequest, AzRestError> {
        let url = project_api(
            org_url,
            project,
            &format!(
                "git/repositories/{}/pullRequests/{pull_request_id}?api-version=7.1",
                encode_component(repository)
            ),
        );
        let value = self.request(Method::GET, &url, None)?;
        let mut pr = parse_pull_request(&value, org_url, project).ok_or_else(|| {
            AzRestError::Malformed(format!(
                "pull request #{pull_request_id} from {url} was missing its id"
            ))
        })?;
        if pr.repo.is_empty() || pr.repo == "—" {
            pr.repo = repository.to_string();
        }
        if pr.id <= 0 {
            pr.id = pull_request_id;
        }
        Ok(pr)
    }

    pub fn pipelines(&self, org_url: &str, project: &str) -> Result<Vec<Pipeline>, AzRestError> {
        let url = project_api(
            org_url,
            project,
            "build/definitions?$top=500&api-version=7.1",
        );
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_pipelines(&value, org_url, project))
    }

    pub fn runs(
        &self,
        org_url: &str,
        project: &str,
        top: u32,
    ) -> Result<Vec<PipelineRun>, AzRestError> {
        let url = project_api(
            org_url,
            project,
            &format!("build/builds?$top={top}&queryOrder=queueTimeDescending&api-version=7.1"),
        );
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_runs(&value, org_url, project))
    }

    /// Fetch only queued/running pipeline runs. Used by the fast running-runs poll so it does not
    /// download every recent terminal build.
    pub fn runs_active(
        &self,
        org_url: &str,
        project: &str,
        top: u32,
    ) -> Result<Vec<PipelineRun>, AzRestError> {
        let url = runs_active_url(org_url, project, top);
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_runs(&value, org_url, project))
    }

    pub fn run(&self, org_url: &str, project: &str, id: i64) -> Result<PipelineRun, AzRestError> {
        let url = project_api(
            org_url,
            project,
            &format!("build/builds/{id}?api-version=7.1"),
        );
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_run_value(
            &value,
            org_url,
            &org_name_from_url(org_url),
            project,
        ))
    }

    pub fn run_detail(
        &self,
        org_url: &str,
        project: &str,
        id: i64,
    ) -> Result<RunDetail, AzRestError> {
        let run = self.run(org_url, project, id)?;
        let build_uri = run.build_uri.clone();
        let mut detail = RunDetail {
            run,
            fetched_at: now_iso(),
            ..RunDetail::default()
        };

        let url = project_api(
            org_url,
            project,
            &format!("build/builds/{id}/timeline?api-version=7.1"),
        );
        // The four follow-up reads are independent (only the run itself is a precondition), so
        // issue them concurrently like the snapshot does; each failure keeps its own field.
        let (timeline, approvals, artifacts, tests) = std::thread::scope(|scope| {
            let timeline = scope.spawn(|| self.request(Method::GET, &url, None));
            let approvals = scope.spawn(|| self.pending_approvals(org_url, project));
            let artifacts = scope.spawn(|| self.run_artifacts(org_url, project, id));
            let tests = scope.spawn(|| self.test_summary(org_url, project, id, &build_uri));
            (
                join(timeline, "timeline"),
                join(approvals, "pending approvals"),
                join(artifacts, "build artifacts"),
                join(tests, "test summary"),
            )
        });

        let timeline_loaded = match timeline {
            Ok(value) => {
                detail.records = parse_timeline(&value);
                true
            }
            Err(err) => {
                detail.error = Some(format!("Timeline unavailable: {}", err.message()));
                false
            }
        };

        // Approvals are a separate service and must never fail the run itself. Azure DevOps'
        // documented Approval object has no build/pipeline id, so query pending approvals for the
        // project and keep only those whose id appears on this run's timeline (the
        // Checkpoint.Approval record carries the approval id).
        match approvals {
            Ok(approvals) => {
                if timeline_loaded {
                    detail.approvals = approvals_for_run(approvals, &detail.run, &detail.records);
                } else if approvals.is_empty() {
                    detail.approvals.clear();
                } else {
                    detail.approvals_error = Some(
                        "The timeline is unavailable, so approvals could not be matched to this run."
                            .into(),
                    );
                }
            }
            Err(err) => detail.approvals_error = Some(err.message()),
        }

        match artifacts {
            Ok(artifacts) => detail.artifacts = artifacts,
            Err(err) => detail.artifacts_error = Some(err.message()),
        }

        match tests {
            Ok(summary) => detail.tests = summary.filter(|summary| !summary.is_empty()),
            Err(err) => detail.tests_error = Some(err.message()),
        }

        Ok(detail)
    }

    /// Pending approvals for one project, expanded with steps so assigned approvers are known.
    /// Bounded to [`MAX_PENDING_APPROVALS`] rows; state is fixed to `pending` and the project is
    /// the server-side scope because the documented Approvals Query endpoint has no build filter.
    pub fn pending_approvals(
        &self,
        org_url: &str,
        project: &str,
    ) -> Result<Vec<PipelineApproval>, AzRestError> {
        let url = pending_approvals_url(org_url, project);
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_pending_approvals(&value))
    }

    /// Approve or reject one pipeline approval after explicit user confirmation. Mutating; sends
    /// the documented `ApprovalUpdateParameters[]` PATCH body. Empty comments are omitted.
    pub fn update_approval(
        &self,
        org_url: &str,
        project: &str,
        approval_id: &str,
        decision: ApprovalDecision,
        comment: &str,
    ) -> Result<(), AzRestError> {
        let (method, url, body) =
            approval_update_request(org_url, project, approval_id, decision, comment)?;
        self.request(method, &url, Some(&body))?;
        Ok(())
    }

    /// Build artifacts for one run. Bounded to [`MAX_ARTIFACTS`] rows.
    pub fn run_artifacts(
        &self,
        org_url: &str,
        project: &str,
        build_id: i64,
    ) -> Result<Vec<BuildArtifact>, AzRestError> {
        let url = artifacts_url(org_url, project, build_id);
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_artifacts(&value))
    }

    /// Test result counts for one build. Tries the documented Test Results summary endpoint,
    /// then its legacy org-host route, then a bounded summary over the build's test runs.
    ///
    /// A route that definitively answered is remembered per organization so a legacy-only
    /// organization skips the failing modern-host request on later reads. The test-runs fallback
    /// is never remembered and never changes the remembered summary route.
    pub fn test_summary(
        &self,
        org_url: &str,
        project: &str,
        build_id: i64,
        build_uri: &str,
    ) -> Result<Option<TestSummary>, AzRestError> {
        let org = code_search_org(org_url);
        let (first, second) = match self.remembered_test_summary_route(&org) {
            Some(TestRoute::Legacy) => (TestRoute::Legacy, TestRoute::Modern),
            _ => (TestRoute::Modern, TestRoute::Legacy),
        };
        let mut modern_result: Option<Result<Value, AzRestError>> = None;
        for route in [first, second] {
            let url = match route {
                TestRoute::Modern => test_summary_url(org_url, project, build_id),
                TestRoute::Legacy => legacy_test_summary_url(org_url, project, build_id),
            };
            let result = self.request(Method::GET, &url, None);
            if let Ok(value) = &result
                && let Some(summary) = parse_test_result_summary(value)
            {
                self.remember_test_summary_route(&org, route);
                return Ok(Some(summary));
            }
            if route == TestRoute::Modern {
                modern_result = Some(result);
            }
        }
        if !build_uri.trim().is_empty() {
            let runs_url = test_runs_url(org_url, project, build_uri);
            let runs_result = self.request(Method::GET, &runs_url, None);
            if let Ok(value) = &runs_result
                && let Some(summary) = parse_test_runs_summary(value)
            {
                return Ok(Some(summary));
            }
        }
        // The summary endpoint's failure is the most useful message; fallback failures are only
        // reported when the primary parsed but the fallbacks did not (which yields no error).
        modern_result
            .expect("the modern test-summary endpoint is always attempted when both summaries fail")
            .map(|_| None)
    }

    pub fn run_log(
        &self,
        org_url: &str,
        project: &str,
        build_id: i64,
        log_id: i64,
    ) -> Result<Vec<String>, AzRestError> {
        let url = build_log_url(org_url, project, build_id, log_id);
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_log_lines(&value))
    }

    /// Fetch the complete server log for saving, with a higher bounded safety cap.
    pub fn run_log_full(
        &self,
        org_url: &str,
        project: &str,
        build_id: i64,
        log_id: i64,
    ) -> Result<Vec<String>, AzRestError> {
        let url = build_log_url(org_url, project, build_id, log_id);
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_log_lines_capped(&value, MAX_FULL_LOG_LINES))
    }

    pub fn policies(
        &self,
        org_url: &str,
        project: &str,
        project_id: &str,
        pull_request_id: i64,
    ) -> Result<Vec<Policy>, AzRestError> {
        let artifact = format!("vstfs:///CodeReview/CodeReviewId/{project_id}/{pull_request_id}");
        let url = project_api(
            org_url,
            project,
            &format!(
                "policy/evaluations?artifactId={}&api-version=7.1-preview.1",
                encode_component(&artifact)
            ),
        );
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_policies(&value))
    }

    /// Requeue one failed policy evaluation. Mutating and bodyless; only reachable from an
    /// explicit Re-run action, never from refresh or render.
    pub fn requeue_policy_evaluation(
        &self,
        org_url: &str,
        project: &str,
        evaluation_id: &str,
    ) -> Result<(), AzRestError> {
        let evaluation_id = evaluation_id.trim();
        if evaluation_id.is_empty() {
            return Err(AzRestError::Command(
                "Choose a failed policy evaluation before re-running it.".into(),
            ));
        }
        let (method, url, body) =
            policy_evaluation_requeue_request(org_url, project, evaluation_id);
        self.request(method, &url, body)?;
        Ok(())
    }

    /// The signed-in user's Azure DevOps identity id, cached per organization.
    ///
    /// `connectionData` is still a preview resource on this organization (the plain `7.1` version
    /// returns a preview-version error), so the request asks for `7.1-preview.1`.
    pub fn current_user_id(&self, org_url: &str) -> Result<String, AzRestError> {
        let cache_key = trim_org(org_url).to_ascii_lowercase();
        if let Ok(cache) = self.user_ids.lock()
            && let Some(id) = cache.get(&cache_key)
        {
            return Ok(id.clone());
        }
        let url = org_api(org_url, "connectionData?api-version=7.1-preview.1");
        let value = self.request(Method::GET, &url, None)?;
        let id = parse_current_user_id(&value).ok_or_else(|| {
            AzRestError::Malformed(
                "Azure DevOps connectionData did not include an authenticated user id.".into(),
            )
        })?;
        if let Ok(mut cache) = self.user_ids.lock() {
            cache.insert(cache_key, id.clone());
        }
        Ok(id)
    }

    /// Pull-request iterations, oldest first.
    pub fn pr_iterations(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
    ) -> Result<Vec<PrIteration>, AzRestError> {
        let url = project_api(
            org_url,
            project,
            &format!(
                "git/repositories/{}/pullRequests/{pull_request_id}/iterations?api-version=7.1",
                encode_component(repository)
            ),
        );
        let value = self.request(Method::GET, &url, None)?;
        Ok(parse_iterations(&value))
    }

    /// List every merge conflict on a pull request (preview 5.2-preview.1). Raw objects are kept
    /// so an explicit resolution PATCH can round-trip every server field. GET-only; pages with
    /// `$skip/$top` until a short page, capped at [`MAX_PR_CONFLICTS`].
    pub fn pr_conflicts(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
    ) -> Result<Vec<Value>, AzRestError> {
        let mut all: Vec<Value> = Vec::new();
        let mut skip = 0usize;
        loop {
            let url = pr_conflicts_url(
                org_url,
                project,
                repository,
                pull_request_id,
                skip,
                PR_CONFLICTS_PAGE,
            );
            let value = self.request(Method::GET, &url, None)?;
            let page = parse_conflict_page(&value)?;
            let page_len = page.len();
            all.extend(page);
            if all.len() >= MAX_PR_CONFLICTS {
                all.truncate(MAX_PR_CONFLICTS);
                break;
            }
            if conflict_page_finished(page_len, PR_CONFLICTS_PAGE, all.len(), MAX_PR_CONFLICTS) {
                break;
            }
            skip += page_len;
        }
        Ok(all)
    }

    /// Resolve one pull-request conflict. Mutating: only called by an explicit Apply action after
    /// the caller has validated the body and obtained the signed-in identity id.
    pub fn update_pr_conflict(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
        conflict_id: i64,
        body: &Value,
    ) -> Result<Value, AzRestError> {
        let url = pr_conflict_url(org_url, project, repository, pull_request_id, conflict_id);
        let value = self.request(Method::PATCH, &url, Some(body))?;
        if !value.is_object() {
            return Err(AzRestError::Malformed(
                "Azure DevOps accepted the conflict resolution but returned no conflict.".into(),
            ));
        }
        Ok(value)
    }

    /// Read one conflict blob as bounded raw bytes. The caller decodes text/binary/oversized with
    /// [`conflicts::decode_conflict_blob`] using the conflict's path.
    pub fn conflict_blob(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        blob_id: &str,
    ) -> Result<ConflictBlobFetch, AzRestError> {
        let blob_id = blob_id.trim();
        if blob_id.is_empty() {
            return Err(AzRestError::Command(
                "The conflict has no blob id to read.".into(),
            ));
        }
        let url = pr_conflict_blob_url(org_url, project, repository, blob_id);
        let response =
            self.request_limited(&url, "application/octet-stream", diff::MAX_FILE_BYTES)?;
        Ok(ConflictBlobFetch {
            bytes: response.body,
            truncated: response.truncated,
        })
    }

    /// Read-only pull-request commit history. The API's order is preserved and the list is
    /// bounded so a long-lived PR cannot grow the detail cache without limit.
    pub fn pr_commits(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
    ) -> Result<Vec<PrCommit>, AzRestError> {
        let url = project_api(
            org_url,
            project,
            &format!(
                "git/repositories/{}/pullRequests/{pull_request_id}/commits?$top=200&api-version=7.1",
                encode_component(repository)
            ),
        );
        let value = self.request(Method::GET, &url, None)?;
        let mut commits = parse_commits(&value);
        commits.truncate(200);
        Ok(commits)
    }

    /// Changed files for one iteration, paginated and capped at [`MAX_DIFF_FILES`].
    pub fn pr_changes(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
        iteration_id: i32,
        compare_to: Option<i32>,
    ) -> Result<Vec<PrChange>, AzRestError> {
        let mut files: Vec<PrChange> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut skip = 0usize;
        loop {
            let url = pr_changes_url(
                org_url,
                project,
                repository,
                pull_request_id,
                iteration_id,
                compare_to,
                skip,
            );
            let value = self.request(Method::GET, &url, None)?;
            let entries = value
                .get("changeEntries")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_else(|| array_items(&value));
            let page_len = entries.len();
            let next_skip = value
                .get("nextSkip")
                .and_then(|value| as_i64(Some(value)))
                .map(|value| value.max(0) as usize)
                .filter(|next| *next > skip);
            let before = files.len();
            for change in parse_changes(&value) {
                let key = format!("{}|{}", change.path, change.change_type);
                if seen.insert(key) {
                    files.push(change);
                }
            }
            if files.len() >= MAX_DIFF_FILES {
                files.truncate(MAX_DIFF_FILES);
                break;
            }
            if page_len == 0 {
                break;
            }
            if let Some(next) = next_skip {
                skip = next;
                continue;
            }
            if page_len < DIFF_CHANGES_PAGE {
                break;
            }
            if files.len() == before {
                // The endpoint ignored `$skip`; stop instead of looping over the same page.
                break;
            }
            skip += page_len;
        }
        files.sort_by_key(|change| change.display_path().to_ascii_lowercase());
        Ok(files)
    }

    /// The latest iteration and every changed file. The viewer fetches this once per PR.
    pub fn pr_diff_files(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
    ) -> Result<PrDiffFiles, AzRestError> {
        let iterations = self.pr_iterations(org_url, project, repository, pull_request_id)?;
        let iteration = iterations
            .iter()
            .max_by_key(|iteration| iteration.id)
            .cloned()
            .ok_or_else(|| {
                AzRestError::Malformed(format!(
                    "Pull request {pull_request_id} has no iterations to compare."
                ))
            })?;
        let files = self.pr_changes(
            org_url,
            project,
            repository,
            pull_request_id,
            iteration.id,
            None,
        )?;
        Ok(PrDiffFiles {
            iteration,
            files,
            iterations,
        })
    }

    /// Read one file at a commit, capped before download and again before diffing.
    pub fn file_content(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        path: &str,
        commit: &str,
    ) -> Result<FileContent, AzRestError> {
        self.file_content_at(org_url, project, repository, path, commit, "commit")
    }

    /// Read one file at a branch or tag for the read-only repository explorer.
    pub fn repo_file_content(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        path: &str,
        reference: &str,
        kind: RepoRefKind,
    ) -> Result<FileContent, AzRestError> {
        self.file_content_at(
            org_url,
            project,
            repository,
            path,
            reference,
            kind.version_type(),
        )
    }

    /// Read one raster image at a branch or tag for the read-only repository explorer. The read is
    /// GET-only and bounded by [`diff::MAX_IMAGE_BYTES`]; a missing file is reported as
    /// [`diff::ImageFetch::Missing`], never as an error.
    pub fn repo_file_bytes(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        path: &str,
        reference: &str,
        kind: RepoRefKind,
    ) -> Result<diff::ImageFetch, AzRestError> {
        self.file_bytes_at(
            org_url,
            project,
            repository,
            path,
            reference,
            kind.version_type(),
        )
    }

    /// Read one raster image at a fixed commit. The PR image viewer uses this for both sides.
    pub fn commit_file_bytes(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        path: &str,
        commit: &str,
    ) -> Result<diff::ImageFetch, AzRestError> {
        self.file_bytes_at(org_url, project, repository, path, commit, "commit")
    }

    /// Read the before/after sides of one changed raster image. Added files have no base and
    /// deleted files have no source; each side's failure stays local so the other side renders.
    pub fn pr_image_sides(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        change: &PrChange,
        iteration: &PrIteration,
    ) -> diff::PrImageSides {
        let base_request = diff::file_content_request(change, iteration, FileSide::Base);
        let source_request = diff::file_content_request(change, iteration, FileSide::Source);
        let (base, source) = std::thread::scope(|scope| {
            let base = base_request.map(|(path, commit)| {
                scope.spawn(move || {
                    self.commit_file_bytes(org_url, project, repository, path, commit)
                })
            });
            let source = source_request.map(|(path, commit)| {
                scope.spawn(move || {
                    self.commit_file_bytes(org_url, project, repository, path, commit)
                })
            });
            let base =
                base.map(|handle| join(handle, "base image side").map_err(|err| err.message()));
            let source =
                source.map(|handle| join(handle, "source image side").map_err(|err| err.message()));
            (base, source)
        });
        diff::PrImageSides { base, source }
    }

    /// Read one image attached to a pull request (images pasted into the description or a
    /// comment). GET-only and bounded by [`diff::MAX_IMAGE_BYTES`]; a missing attachment is
    /// reported as [`diff::ImageFetch::Missing`], never as an error. The attachment API takes the
    /// project and repository ids from the pasted-image URL, which may be GUIDs.
    pub fn pr_attachment_image(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
        file_name: &str,
    ) -> Result<diff::ImageFetch, AzRestError> {
        let file_name = file_name.trim();
        if file_name.is_empty()
            || file_name.contains(['/', '\\'])
            || !diff::is_image_path(file_name)
        {
            return Err(AzRestError::Command(format!(
                "{file_name} is not a previewable pull request image."
            )));
        }
        let url = pr_attachment_url(org_url, project, repository, pull_request_id, file_name);
        let response = match self.request_limited(&url, IMAGE_ACCEPT, MAX_IMAGE_RESPONSE_BYTES) {
            Ok(response) => response,
            Err(AzRestError::Http { status, .. }) if status == 404 || status == 400 => {
                return Ok(diff::ImageFetch::Missing);
            }
            Err(err) => return Err(err),
        };
        parse_image_body(
            file_name,
            &response.content_type,
            &response.body,
            response.truncated,
        )
    }

    /// The shared bounded raster read. `version_type` is `commit`, `branch` or `tag`.
    fn file_bytes_at(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        path: &str,
        version: &str,
        version_type: &str,
    ) -> Result<diff::ImageFetch, AzRestError> {
        if !diff::is_image_path(path) {
            return Err(AzRestError::Command(format!(
                "{path} is not a previewable image. Only PNG, JPEG, GIF, WebP and BMP are supported."
            )));
        }
        let url = repo_file_bytes_url(org_url, project, repository, path, version, version_type);
        let response = match self.request_limited(&url, IMAGE_ACCEPT, MAX_IMAGE_RESPONSE_BYTES) {
            Ok(response) => response,
            Err(AzRestError::Http { status, .. }) if status == 404 || status == 400 => {
                return Ok(diff::ImageFetch::Missing);
            }
            Err(err) => return Err(err),
        };
        parse_image_body(
            path,
            &response.content_type,
            &response.body,
            response.truncated,
        )
    }

    fn text_octet_unavailable(&self, org: &str) -> bool {
        self.text_octet_unavailable
            .lock()
            .map(|orgs| orgs.contains(org))
            .unwrap_or(false)
    }

    fn mark_text_octet_ok(&self, org: &str) {
        if let Ok(mut ok) = self.text_octet_ok.lock() {
            ok.insert(org.to_string());
        }
        if let Ok(mut unavailable) = self.text_octet_unavailable.lock() {
            unavailable.remove(org);
        }
    }

    fn mark_text_octet_unavailable(&self, org: &str) {
        if let Ok(mut ok) = self.text_octet_ok.lock() {
            ok.remove(org);
        }
        if let Ok(mut unavailable) = self.text_octet_unavailable.lock() {
            unavailable.insert(org.to_string());
        }
    }

    /// Raw octet-stream read for a text file, bounded to one byte past the text cap.
    ///
    /// `Ok(RawTextRead::Missing)` is a 404 (matching the JSON path with no retry). Other HTTP
    /// errors are returned to the caller, which falls back to the JSON path and remembers that
    /// this organization does not serve raw text.
    fn file_content_raw_at(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        path: &str,
        version: &str,
        version_type: &str,
    ) -> Result<RawTextRead, AzRestError> {
        let url = repo_file_text_url(org_url, project, repository, path, version, version_type);
        let response = match self.request_limited(
            &url,
            "application/octet-stream",
            diff::MAX_FILE_BYTES + 1,
        ) {
            Ok(response) => response,
            Err(AzRestError::Http { status: 404, .. }) => return Ok(RawTextRead::Missing),
            Err(err) => return Err(err),
        };
        // An empty body is ambiguous: the JSON path can distinguish an empty file from a
        // folder or missing item through GitItem metadata, so let it answer.
        if response.body.is_empty() {
            return Ok(RawTextRead::Fallback);
        }
        // Some proxies ignore `$format=OctetStream` and return the JSON GitItem wrapper, whose
        // folder/binary/missing metadata cannot be inferred from raw bytes.
        if response.content_type.contains("application/json") {
            return Ok(RawTextRead::Fallback);
        }
        if response.body.iter().take(8 * 1024).any(|byte| *byte == 0) {
            return Ok(RawTextRead::Content(FileContent::binary()));
        }
        // Invalid UTF-8 matches the JSON path's `isBinary` outcome for extensionless binary
        // files; a valid UTF-8 file never contains U+FFFD after lossy decoding.
        {
            let text = String::from_utf8_lossy(&response.body);
            if text.contains('\u{FFFD}') {
                return Ok(RawTextRead::Content(FileContent::binary()));
            }
        }
        if response.truncated {
            return Ok(RawTextRead::Content(FileContent::too_large(format!(
                "File is larger than {} and was not loaded.",
                diff::human_size(diff::MAX_FILE_BYTES)
            ))));
        }
        // `content_from_text` applies the same binary, size and line-count rules the JSON path
        // uses on the decoded GitItem content.
        let text = String::from_utf8_lossy(&response.body);
        Ok(RawTextRead::Content(diff::content_from_text(
            path,
            text.into_owned(),
        )))
    }

    /// The shared bounded file read. `version_type` is `commit`, `branch` or `tag`.
    ///
    /// Text files try the raw octet-stream route first (one request, no JSON wrapper) with a
    /// one-time per-organization fallback to the JSON GitItem path. A 404 maps to missing in
    /// both paths without retrying, and every caller-visible result matches the JSON path.
    fn file_content_at(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        path: &str,
        version: &str,
        version_type: &str,
    ) -> Result<FileContent, AzRestError> {
        if diff::is_binary_path(path) {
            return Ok(FileContent::binary());
        }
        let org = code_search_org(org_url);
        if !self.text_octet_unavailable(&org) {
            match self.file_content_raw_at(
                org_url,
                project,
                repository,
                path,
                version,
                version_type,
            ) {
                Ok(RawTextRead::Content(content)) => {
                    self.mark_text_octet_ok(&org);
                    return Ok(content);
                }
                Ok(RawTextRead::Missing) => return Ok(FileContent::missing()),
                Ok(RawTextRead::Fallback) | Err(_) => {
                    self.mark_text_octet_unavailable(&org);
                }
            }
        }
        let url = repo_file_url(org_url, project, repository, path, version, version_type);
        let response = match self.request_limited(&url, "application/json", MAX_ITEM_RESPONSE_BYTES)
        {
            Ok(response) => response,
            Err(AzRestError::Http { status, .. }) if status == 404 || status == 400 => {
                return Ok(FileContent::missing());
            }
            Err(err) => return Err(err),
        };
        if response.truncated {
            return Ok(FileContent::too_large(format!(
                "File is larger than {} and was not loaded.",
                diff::human_size(diff::MAX_FILE_BYTES)
            )));
        }
        let text = String::from_utf8_lossy(&response.body);
        match serde_json::from_str::<Value>(&text) {
            Ok(value) => Ok(parse_file_content(&value, path)),
            Err(_)
                if response.content_type.contains("application/json")
                    || text.trim_start().starts_with('{') =>
            {
                Err(AzRestError::Malformed(format!(
                    "invalid file content from {url}"
                )))
            }
            // Some proxies or configured repositories serve the file bytes directly instead of
            // wrapping them in a GitItem JSON object.
            Err(_) => Ok(diff::content_from_text(path, text.into_owned())),
        }
    }

    /// Build one file's unified diff from the source commit and the scope's base commit (the
    /// iteration merge base, or the previous push's source for a partial update).
    pub fn pr_file_diff(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        change: &PrChange,
        iteration: &PrIteration,
    ) -> Result<FileDiff, AzRestError> {
        let (old, new) = std::thread::scope(|scope| {
            let new_handle = if change.deleted() {
                None
            } else {
                Some(scope.spawn(move || {
                    self.file_content(
                        org_url,
                        project,
                        repository,
                        &change.path,
                        &iteration.source_commit,
                    )
                }))
            };
            let old_handle = if change.added() {
                None
            } else {
                let old_path = change.original_path.as_deref().unwrap_or(&change.path);
                Some(scope.spawn(move || {
                    self.file_content(
                        org_url,
                        project,
                        repository,
                        old_path,
                        iteration.commit_for(FileSide::Base),
                    )
                }))
            };
            // Keep today's error precedence: the new side wins when both reads fail.
            let new = match new_handle {
                Some(handle) => join(handle, "new file side")?,
                None => FileContent::empty(),
            };
            let old = match old_handle {
                Some(handle) => join(handle, "old file side")?,
                None => FileContent::empty(),
            };
            Ok::<_, AzRestError>((old, new))
        })?;
        Ok(diff::build_file_diff(change, old, new))
    }

    /// Read the whole new or old side of a changed file at the PR iteration. This is the same
    /// bounded Git Items read the diff uses; a missing side returns [`FileContent::missing`].
    pub fn pr_file_content(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        change: &PrChange,
        iteration: &PrIteration,
        side: FileSide,
    ) -> Result<FileContent, AzRestError> {
        let Some((path, commit)) = diff::file_content_request(change, iteration, side) else {
            return Ok(FileContent::missing());
        };
        self.file_content(org_url, project, repository, path, commit)
    }

    /// Every comment thread on a pull request. Deleted comments and empty threads are dropped
    /// while parsing; the viewer keeps the author, date and status of each visible thread.
    pub fn pr_threads(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
    ) -> Result<Vec<PrThread>, AzRestError> {
        let url = project_api(
            org_url,
            project,
            &format!(
                "git/repositories/{}/pullRequests/{pull_request_id}/threads?api-version=7.1",
                encode_component(repository)
            ),
        );
        let value = self.request(Method::GET, &url, None)?;
        Ok(comments::parse_threads(&value))
    }

    /// Create one thread and its first comment.
    ///
    /// Mutating. Only reachable from the explicit comment composer; the caller builds the body
    /// with [`comments::new_thread_body`] and never calls this during refresh or verification.
    pub fn create_pr_thread(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
        body: &Value,
    ) -> Result<(), AzRestError> {
        let url = project_api(
            org_url,
            project,
            &format!(
                "git/repositories/{}/pullRequests/{pull_request_id}/threads?api-version=7.1",
                encode_component(repository)
            ),
        );
        self.request(Method::POST, &url, Some(body))?;
        Ok(())
    }

    /// Add a reply to an existing comment thread.
    ///
    /// Mutating. Only reachable from an explicitly submitted reply composer; the caller builds the
    /// body with [`comments::reply_body`] and never calls this during refresh or verification.
    pub fn create_pr_thread_comment(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
        thread_id: i64,
        body: &Value,
    ) -> Result<(), AzRestError> {
        if thread_id <= 0 {
            return Err(AzRestError::Command(
                "Choose an existing comment thread before replying.".into(),
            ));
        }
        let url = project_api(
            org_url,
            project,
            &format!(
                "git/repositories/{}/pullRequests/{pull_request_id}/threads/{thread_id}/comments?api-version=7.1",
                encode_component(repository)
            ),
        );
        self.request(Method::POST, &url, Some(body))?;
        Ok(())
    }

    /// Update an existing thread's status, for example `fixed` or `closed`.
    ///
    /// Mutating. Only reachable from an explicit Resolve/Close/Reopen action; the caller builds
    /// the body with [`comments::ThreadStatus::body`] and never calls this during refresh.
    pub fn update_pr_thread(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
        thread_id: i64,
        body: &Value,
    ) -> Result<(), AzRestError> {
        if thread_id <= 0 {
            return Err(AzRestError::Command(
                "Choose an existing comment thread before changing its status.".into(),
            ));
        }
        let url = project_api(
            org_url,
            project,
            &format!(
                "git/repositories/{}/pullRequests/{pull_request_id}/threads/{thread_id}?api-version=7.1",
                encode_component(repository)
            ),
        );
        self.request(Method::PATCH, &url, Some(body))?;
        Ok(())
    }

    /// Cast a pull-request review vote for the signed-in user.
    ///
    /// Mutating. Only reachable from the explicit Approve/Reapprove/Reject buttons; the caller
    /// validates the value and this method refuses unsupported values as a second line of defence.
    /// `is_reapprove` sends Azure DevOps' `isReapprove` flag so an existing approval vote is
    /// still handled when newer changes require the reviewer to approve again.
    #[allow(clippy::too_many_arguments)]
    pub fn vote_pull_request(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
        reviewer_id: &str,
        vote: i32,
        is_reapprove: bool,
    ) -> Result<(), AzRestError> {
        let body = vote_body(vote, is_reapprove)?;
        if reviewer_id.trim().is_empty() {
            return Err(AzRestError::Command(
                "The signed-in user id is unavailable, so the vote was not sent.".into(),
            ));
        }
        let url = project_api(
            org_url,
            project,
            &format!(
                "git/repositories/{}/pullRequests/{pull_request_id}/reviewers/{}?api-version=7.1",
                encode_component(repository),
                encode_component(reviewer_id)
            ),
        );
        self.request(Method::PUT, &url, Some(&body))?;
        Ok(())
    }

    /// Abandon an active pull request. Mutating; only called after the explicit confirmation.
    pub fn abandon_pull_request(&self, pr: &PullRequest) -> Result<PullRequest, AzRestError> {
        self.patch_pull_request(pr, abandon_body())
    }

    /// Reactivate an abandoned pull request. Mutating; completed pull requests stay immutable.
    pub fn reactivate_pull_request(&self, pr: &PullRequest) -> Result<PullRequest, AzRestError> {
        self.patch_pull_request(pr, reactivate_body())
    }

    /// Edit one of the signed-in author's own thread comments.
    ///
    /// Mutating. Only reachable from the inline comment editor after an explicit Save; the caller
    /// validates ownership and builds the body with [`comments::edit_comment_body`].
    #[allow(clippy::too_many_arguments)]
    pub fn update_pr_thread_comment(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
        thread_id: i64,
        comment_id: i64,
        body: &Value,
    ) -> Result<(), AzRestError> {
        if thread_id <= 0 || comment_id <= 0 {
            return Err(AzRestError::Command(
                "Choose an existing comment before editing it.".into(),
            ));
        }
        let url = thread_comment_url(
            org_url,
            project,
            repository,
            pull_request_id,
            thread_id,
            comment_id,
        );
        self.request(Method::PATCH, &url, Some(body))?;
        Ok(())
    }

    /// Delete one of the signed-in author's own thread comments.
    ///
    /// Mutating. Only reachable from the inline delete confirmation; the caller validates
    /// ownership. The DELETE has no body, as Azure DevOps expects.
    pub fn delete_pr_thread_comment(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
        thread_id: i64,
        comment_id: i64,
    ) -> Result<(), AzRestError> {
        if thread_id <= 0 || comment_id <= 0 {
            return Err(AzRestError::Command(
                "Choose an existing comment before deleting it.".into(),
            ));
        }
        let url = thread_comment_url(
            org_url,
            project,
            repository,
            pull_request_id,
            thread_id,
            comment_id,
        );
        self.request(Method::DELETE, &url, None)?;
        Ok(())
    }

    /// Set auto-complete with the signed-in user as `autoCompleteSetBy`. The identity lookup is
    /// intentionally separate from the PATCH so the request body is easy to test.
    pub fn set_auto_complete(
        &self,
        pr: &PullRequest,
        identity_id: &str,
        strategy: MergeStrategy,
        delete_source_branch: bool,
    ) -> Result<PullRequest, AzRestError> {
        let body = auto_complete_body(identity_id, strategy, delete_source_branch)?;
        self.patch_pull_request(pr, body)
    }

    /// Clear an existing auto-complete request.
    pub fn cancel_auto_complete(&self, pr: &PullRequest) -> Result<PullRequest, AzRestError> {
        self.patch_pull_request(pr, cancel_auto_complete_body())
    }

    /// Change the target branch of an active pull request. Mutating; only reached from the
    /// explicit Change target branch dialog after validation. The PATCH sends only `targetRefName`
    /// so unrelated fields are never clobbered.
    pub fn change_pull_request_target(
        &self,
        pr: &PullRequest,
        target: &str,
    ) -> Result<PullRequest, AzRestError> {
        let (method, url, body) = change_pull_request_target_request(pr, target)?;
        let value = self.request(method, &url, Some(&body))?;
        parse_pull_request(&value, &pr.org_url, &pr.project).ok_or_else(|| {
            AzRestError::Malformed(
                "Azure DevOps accepted the target-branch update but returned no pull request."
                    .into(),
            )
        })
    }

    /// Convert a pull request to draft or publish it as ready for review.
    pub fn set_pull_request_draft(
        &self,
        pr: &PullRequest,
        draft: bool,
    ) -> Result<PullRequest, AzRestError> {
        self.patch_pull_request(pr, draft_body(draft))
    }

    /// Edit the title and description after an explicit form submission.
    pub fn edit_pull_request(
        &self,
        pr: &PullRequest,
        title: &str,
        description: &str,
    ) -> Result<PullRequest, AzRestError> {
        let body = edit_pull_request_body(title, description)?;
        self.patch_pull_request(pr, body)
    }

    /// Resolve a reviewer by Azure DevOps identity search. Read-only and bounded.
    pub fn search_identities(
        &self,
        org_url: &str,
        query: &str,
    ) -> Result<Vec<IdentityRef>, AzRestError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        if query.chars().count() > 200 {
            return Err(AzRestError::Command(
                "Reviewer search is limited to 200 characters.".into(),
            ));
        }
        let url = identity_search_url(org_url, query);
        let value = self.request(Method::GET, &url, None)?;
        let mut identities = parse_identities(&value);
        identities.truncate(20);
        Ok(identities)
    }

    /// Expand a pull-request reviewer group into its user members through the Graph API.
    /// Read-only, bounded in groups/members/lookup batches, and works from either the group's
    /// Graph descriptor (when the reviewer payload carried one) or its Azure DevOps identity id.
    pub fn group_members(
        &self,
        org_url: &str,
        group_id: &str,
        descriptor: &str,
    ) -> Result<Vec<GroupMember>, AzRestError> {
        let group_id = group_id.trim();
        let descriptor = descriptor.trim();
        if group_id.is_empty() && descriptor.is_empty() {
            return Err(AzRestError::Command(
                "Choose a reviewer group before expanding its members.".into(),
            ));
        }
        let root_descriptor = if !descriptor.is_empty() {
            descriptor.to_string()
        } else {
            let url = graph_descriptor_url(org_url, group_id);
            let value = self
                .request_graph(Method::GET, &url, None, "find the reviewer group")
                .map_err(|err| concise_group_error(err, "find the reviewer group"))?;
            parse_graph_descriptor(&value).ok_or_else(|| {
                AzRestError::Malformed("reviewer group descriptor was missing.".into())
            })?
        };
        let mut queue = std::collections::VecDeque::from([root_descriptor]);
        let mut fetched_groups: HashSet<String> = HashSet::new();
        let mut subjects: HashMap<String, GraphSubjectSummary> = HashMap::new();
        let mut members: Vec<GroupMember> = Vec::new();
        let mut seen_members: HashSet<String> = HashSet::new();
        for _depth in 0..=MAX_GROUP_EXPANSION_DEPTHS {
            if queue.is_empty() || members.len() >= MAX_GROUP_MEMBERS {
                break;
            }
            let mut next_groups: Vec<String> = Vec::new();
            while let Some(group_descriptor) = queue.pop_front() {
                if fetched_groups.len() >= MAX_GROUP_EXPANSION_GROUPS
                    || members.len() >= MAX_GROUP_MEMBERS
                {
                    break;
                }
                if !fetched_groups.insert(group_descriptor.clone()) {
                    continue;
                }
                let memberships_url = graph_memberships_url(org_url, &group_descriptor);
                let value = self
                    .request_graph(
                        Method::GET,
                        &memberships_url,
                        None,
                        "read reviewer group members",
                    )
                    .map_err(|err| concise_group_error(err, "read reviewer group members"))?;
                let descriptors = parse_membership_member_descriptors(&value).map_err(|_| {
                    AzRestError::Malformed("reviewer group membership data was unexpected.".into())
                })?;
                let unknown: Vec<String> = descriptors
                    .iter()
                    .filter(|descriptor| !subjects.contains_key(descriptor.as_str()))
                    .take(MAX_GROUP_LOOKUP_KEYS.saturating_sub(subjects.len()))
                    .cloned()
                    .collect();
                if !unknown.is_empty() {
                    let lookup_url = graph_subject_lookup_url(org_url);
                    let body = json!({
                        "lookupKeys": unknown
                            .iter()
                            .map(|descriptor| json!({ "descriptor": descriptor }))
                            .collect::<Vec<_>>()
                    });
                    let lookup = self
                        .request_graph(
                            Method::POST,
                            &lookup_url,
                            Some(&body),
                            "resolve reviewer group members",
                        )
                        .map_err(|err| {
                            concise_group_error(err, "resolve reviewer group members")
                        })?;
                    let parsed = parse_subject_lookup(&lookup).map_err(|_| {
                        AzRestError::Malformed("reviewer group member data was unexpected.".into())
                    })?;
                    subjects.extend(parsed);
                }
                for descriptor in descriptors {
                    let Some(subject) = subjects.get(&descriptor) else {
                        continue;
                    };
                    if subject.subject_kind.eq_ignore_ascii_case("group") {
                        if !fetched_groups.contains(&descriptor)
                            && !next_groups.contains(&descriptor)
                            && next_groups.len() < MAX_GROUP_EXPANSION_GROUPS
                        {
                            next_groups.push(descriptor);
                        }
                    } else if (subject.subject_kind.is_empty()
                        || subject.subject_kind.eq_ignore_ascii_case("user"))
                        && seen_members.insert(descriptor.clone())
                        && members.len() < MAX_GROUP_MEMBERS
                    {
                        members.push(GroupMember {
                            id: subject.id.clone(),
                            display_name: subject.display_name.clone(),
                            unique_name: subject.unique_name.clone(),
                            mail: subject.mail.clone(),
                        });
                    }
                }
            }
            queue = next_groups.into();
        }
        members.sort_by(|a, b| {
            a.label()
                .to_ascii_lowercase()
                .cmp(&b.label().to_ascii_lowercase())
                .then_with(|| a.unique_name.cmp(&b.unique_name))
        });
        members.truncate(MAX_GROUP_MEMBERS);
        Ok(members)
    }

    fn request_graph(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
        _action: &str,
    ) -> Result<Value, AzRestError> {
        self.request(method, url, body)
    }

    /// Add a reviewer by Azure DevOps identity id. Existing reviewers and their votes are
    /// untouched; Azure DevOps keeps the vote at 0 until that reviewer votes.
    pub fn add_pull_request_reviewer(
        &self,
        pr: &PullRequest,
        identity_id: &str,
    ) -> Result<(), AzRestError> {
        let body = reviewer_body(identity_id)?;
        let url = reviewer_url(pr, identity_id);
        self.request(Method::PUT, &url, Some(&body))?;
        Ok(())
    }

    /// Remove a reviewer by identity id.
    pub fn remove_pull_request_reviewer(
        &self,
        pr: &PullRequest,
        identity_id: &str,
    ) -> Result<(), AzRestError> {
        if identity_id.trim().is_empty() {
            return Err(AzRestError::Command(
                "Choose a reviewer with an Azure DevOps identity id.".into(),
            ));
        }
        let url = reviewer_url(pr, identity_id);
        self.request(Method::DELETE, &url, None)?;
        Ok(())
    }

    fn patch_pull_request(
        &self,
        pr: &PullRequest,
        body: Value,
    ) -> Result<PullRequest, AzRestError> {
        let url = pull_request_url(pr);
        let value = self.request(Method::PATCH, &url, Some(&body))?;
        parse_pull_request(&value, &pr.org_url, &pr.project).ok_or_else(|| {
            AzRestError::Malformed(
                "Azure DevOps accepted the pull-request update but returned no pull request."
                    .into(),
            )
        })
    }

    /// Complete a pull request with an explicit merge strategy. Mutating; only used from the
    /// confirmation dialog.
    pub fn complete_pull_request(
        &self,
        pr: &PullRequest,
        strategy: MergeStrategy,
        delete_source_branch: bool,
        bypass_policy: bool,
        bypass_reason: Option<&str>,
    ) -> Result<(), AzRestError> {
        let body = completion_body(
            &pr.last_merge_source_commit,
            strategy,
            delete_source_branch,
            bypass_policy,
            bypass_reason,
        )?;
        let url = project_api(
            &pr.org_url,
            &pr.project,
            &format!(
                "git/repositories/{}/pullRequests/{}?api-version=7.1",
                encode_component(&pr.repo),
                pr.id
            ),
        );
        self.request(Method::PATCH, &url, Some(&body))?;
        Ok(())
    }

    /// Queue a pipeline. Mutating; only used from explicit user actions.
    pub fn trigger(
        &self,
        org_url: &str,
        project: &str,
        pipeline_id: i64,
        branch: &str,
        parameters: &[(String, String)],
    ) -> Result<PipelineRun, AzRestError> {
        let body = trigger_body(pipeline_id, branch, parameters)?;
        let url = project_api(org_url, project, "build/builds?api-version=7.1");
        let value = self.request(Method::POST, &url, Some(&body))?;
        Ok(parse_run_value(
            &value,
            org_url,
            &org_name_from_url(org_url),
            project,
        ))
    }

    /// The YAML source for a pipeline definition. Read-only; the run dialog parses its runtime
    /// parameter declarations.
    ///
    /// For YAML pipelines Azure DevOps stores the pipeline in a Git repository: the definition
    /// carries `process.yamlFilename` plus its repository/default branch. `Yaml - Get` only
    /// converts classic designer definitions ("Build pipeline N is not designer" otherwise), so
    /// read the YAML file from Git first and keep the `Yaml - Get` wrapper as the designer
    /// fallback.
    pub fn pipeline_yaml(
        &self,
        org_url: &str,
        project: &str,
        pipeline_id: i64,
    ) -> Result<String, AzRestError> {
        let definition_url = project_api(
            org_url,
            project,
            &format!("build/definitions/{pipeline_id}?api-version=7.1"),
        );
        let definition = self.request(Method::GET, &definition_url, None)?;
        if let Some((repository, path, branch)) = pipeline_yaml_git_source(&definition) {
            let content =
                self.file_content_at(org_url, project, &repository, &path, &branch, "branch")?;
            if content.binary {
                return Err(AzRestError::Malformed(format!(
                    "the pipeline YAML file {path} in {repository} is binary"
                )));
            }
            if content.too_large {
                return Err(AzRestError::Malformed(format!(
                    "the pipeline YAML file {path} in {repository} is too large to parse"
                )));
            }
            if content.missing {
                return Err(AzRestError::Malformed(format!(
                    "the pipeline YAML file {path} was not found in {repository} at {branch}."
                )));
            }
            if let Some(text) = content.text {
                return Ok(text);
            }
        }
        let url = project_api(
            org_url,
            project,
            &format!("build/definitions/{pipeline_id}/yaml?api-version=7.1"),
        );
        let response = self.request_limited(&url, "application/json", MAX_ITEM_RESPONSE_BYTES)?;
        if response.truncated {
            return Err(AzRestError::Malformed(format!(
                "the YAML definition at {url} is too large to parse"
            )));
        }
        parse_pipeline_yaml_response(&response.body, &response.content_type, &url)
    }

    /// Set a pipeline definition's queue state through the Build API. Reads the current
    /// definition first so the PATCH sends the whole definition back with only `queueStatus`
    /// changed. Mutating; only used from explicit user actions.
    pub fn set_definition_queue_status(
        &self,
        org_url: &str,
        project: &str,
        pipeline_id: i64,
        status: PipelineQueueStatus,
    ) -> Result<(), AzRestError> {
        let url = project_api(
            org_url,
            project,
            &format!("build/definitions/{pipeline_id}?api-version=7.1"),
        );
        let mut definition = self.request(Method::GET, &url, None)?;
        let Some(object) = definition.as_object_mut() else {
            return Err(AzRestError::Malformed(format!(
                "the pipeline definition at {url} was not a JSON object"
            )));
        };
        object.insert("queueStatus".into(), json!(status.api_value()));
        self.request(Method::PATCH, &url, Some(&definition))?;
        Ok(())
    }

    /// Cancel a run through the Build API. Mutating; only used from explicit user actions.
    pub fn cancel_run(
        &self,
        org_url: &str,
        project: &str,
        build_id: i64,
    ) -> Result<(), AzRestError> {
        let url = project_api(
            org_url,
            project,
            &format!("build/builds/{build_id}?api-version=7.1"),
        );
        self.request(Method::PATCH, &url, Some(&json!({"status": "cancelling"})))?;
        Ok(())
    }

    fn request(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
    ) -> Result<Value, AzRestError> {
        #[cfg(test)]
        if let Some(mock) = &self.mock {
            let reply = mock(method.as_str(), url, body, "application/json", usize::MAX)?;
            return mock_json_reply(url, reply);
        }
        let mut force_refresh = false;
        loop {
            let auth = AuthConfig::shared().authorization(force_refresh)?;
            let client = self.client()?;
            let mut request = client
                .request(method.clone(), url)
                .header(AUTHORIZATION, auth.header_value())
                .header(ACCEPT, "application/json");
            if let Some(body) = body {
                request = request.json(body);
            }
            let response = request.send().map_err(|err| network_error(err, url))?;
            let status = response.status();

            if status == StatusCode::UNAUTHORIZED && !force_refresh {
                // The cached token may have been revoked or expired early. Refresh once and retry.
                force_refresh = true;
                continue;
            }
            if status == StatusCode::TOO_MANY_REQUESTS {
                let retry_after = response
                    .headers()
                    .get(RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.trim().parse::<u64>().ok());
                return Err(AzRestError::RateLimited {
                    url: url.to_string(),
                    retry_after,
                });
            }

            let content_type = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_ascii_lowercase();
            let text = response.text().map_err(|err| network_error(err, url))?;

            if status == StatusCode::UNAUTHORIZED {
                let detail = short_error_body(&text);
                let suffix = if detail.is_empty() {
                    String::new()
                } else {
                    format!(" {detail}")
                };
                return Err(if auth.is_pat() {
                    AzRestError::PatRejected(format!(
                        "The token may have expired, been revoked, or be scoped to a different \
                         organization. {url}.{suffix}"
                    ))
                } else {
                    AzRestError::NotLoggedIn(format!(
                        "Azure DevOps rejected the OAuth token for {url}.{suffix}"
                    ))
                });
            }
            if status == StatusCode::FORBIDDEN && auth.is_pat() {
                let detail = short_error_body(&text);
                let suffix = if detail.is_empty() {
                    String::new()
                } else {
                    format!(" {detail}")
                };
                return Err(AzRestError::PatRejected(format!(
                    "The token is valid but lacks permission for this organization or scope. \
                     Check the PAT scopes. {url}.{suffix}"
                )));
            }
            if !status.is_success() {
                return Err(AzRestError::Http {
                    status: status.as_u16(),
                    url: url.to_string(),
                    body: short_error_body(&text),
                });
            }
            // Azure DevOps serves an HTML sign-in page (often with 203) when a credential is not
            // accepted for the organization. Say so instead of failing JSON parsing.
            if status.as_u16() == 203 || content_type.contains("text/html") {
                return Err(AzRestError::Malformed(format!(
                    "Azure DevOps returned a sign-in page for {url}. The saved credential may not \
                     grant access to this organization."
                )));
            }
            if text.trim().is_empty() {
                return Ok(Value::Null);
            }
            return serde_json::from_str(&text)
                .map_err(|err| AzRestError::Malformed(format!("invalid JSON from {url}: {err}")));
        }
    }

    fn client(&self) -> Result<&Client, AzRestError> {
        self.client.as_ref().ok_or_else(|| {
            AzRestError::Network("the HTTPS client could not be initialized.".into())
        })
    }

    /// A GET that stops reading after `limit` bytes. Used for file contents, where a generated
    /// file can be far larger than the diff viewer can safely render.
    fn request_limited(
        &self,
        url: &str,
        accept: &str,
        limit: usize,
    ) -> Result<RawResponse, AzRestError> {
        #[cfg(test)]
        if let Some(mock) = &self.mock {
            let reply = mock("GET", url, None, accept, limit)?;
            if !(200..300).contains(&reply.status) {
                let text = String::from_utf8_lossy(&reply.body);
                return Err(AzRestError::Http {
                    status: reply.status,
                    url: url.to_string(),
                    body: short_error_body(&text),
                });
            }
            let mut body = reply.body;
            let truncated = reply.truncated || body.len() > limit;
            if truncated {
                body.truncate(limit);
            }
            return Ok(RawResponse {
                content_type: reply.content_type,
                body,
                truncated,
            });
        }
        let mut force_refresh = false;
        loop {
            let auth = AuthConfig::shared().authorization(force_refresh)?;
            let client = self.client()?;
            let response = client
                .get(url)
                .header(AUTHORIZATION, auth.header_value())
                .header(ACCEPT, accept)
                .send()
                .map_err(|err| network_error(err, url))?;
            let status = response.status();

            if status == StatusCode::UNAUTHORIZED && !force_refresh {
                force_refresh = true;
                continue;
            }
            if status == StatusCode::TOO_MANY_REQUESTS {
                let retry_after = response
                    .headers()
                    .get(RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.trim().parse::<u64>().ok());
                return Err(AzRestError::RateLimited {
                    url: url.to_string(),
                    retry_after,
                });
            }

            let content_type = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_ascii_lowercase();
            let mut response = response;
            let mut body = Vec::new();
            response
                .by_ref()
                .take(limit as u64 + 1)
                .read_to_end(&mut body)
                .map_err(|err| {
                    AzRestError::Network(format!("the request to {url} failed: {err}"))
                })?;
            let truncated = body.len() > limit;
            if truncated {
                body.truncate(limit);
            }
            let text = String::from_utf8_lossy(&body);

            if status == StatusCode::UNAUTHORIZED {
                let detail = short_error_body(&text);
                let suffix = if detail.is_empty() {
                    String::new()
                } else {
                    format!(" {detail}")
                };
                return Err(if auth.is_pat() {
                    AzRestError::PatRejected(format!(
                        "The token may have expired, been revoked, or be scoped to a different \
                         organization. {url}.{suffix}"
                    ))
                } else {
                    AzRestError::NotLoggedIn(format!(
                        "Azure DevOps rejected the OAuth token for {url}.{suffix}"
                    ))
                });
            }
            if status == StatusCode::FORBIDDEN && auth.is_pat() {
                let detail = short_error_body(&text);
                let suffix = if detail.is_empty() {
                    String::new()
                } else {
                    format!(" {detail}")
                };
                return Err(AzRestError::PatRejected(format!(
                    "The token is valid but lacks permission for this organization or scope. \
                     Check the PAT scopes. {url}.{suffix}"
                )));
            }
            if !status.is_success() {
                return Err(AzRestError::Http {
                    status: status.as_u16(),
                    url: url.to_string(),
                    body: short_error_body(&text),
                });
            }
            if status.as_u16() == 203 || content_type.contains("text/html") {
                return Err(AzRestError::Malformed(format!(
                    "Azure DevOps returned a sign-in page for {url}. The saved credential may not \
                     grant access to this organization."
                )));
            }
            return Ok(RawResponse {
                content_type,
                body,
                truncated,
            });
        }
    }
}

#[cfg(test)]
fn mock_json_reply(url: &str, reply: MockReply) -> Result<Value, AzRestError> {
    let text = String::from_utf8_lossy(&reply.body);
    if reply.status == 203 || reply.content_type.contains("text/html") {
        return Err(AzRestError::Malformed(format!(
            "Azure DevOps returned a sign-in page for {url}. The saved credential may not \
             grant access to this organization."
        )));
    }
    if !(200..300).contains(&reply.status) {
        return Err(AzRestError::Http {
            status: reply.status,
            url: url.to_string(),
            body: short_error_body(&text),
        });
    }
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(&text)
        .map_err(|err| AzRestError::Malformed(format!("invalid JSON from {url}: {err}")))
}

fn fetch_token(program: &Path) -> Result<Token, AzRestError> {
    let args = [
        "account".to_string(),
        "get-access-token".to_string(),
        "--resource".to_string(),
        TOKEN_RESOURCE.to_string(),
        "--output".to_string(),
        "json".to_string(),
    ];
    let text = run_az(program, &args, TOKEN_TIMEOUT)?;
    let value: Value = serde_json::from_str(text.trim()).map_err(|err| {
        // Never include the raw output here: it contains the access token.
        AzRestError::Malformed(format!(
            "the Azure CLI access-token command returned invalid JSON: {err}"
        ))
    })?;
    parse_token_response(&value)
}

fn run_az(program: &Path, args: &[String], timeout: Duration) -> Result<String, AzRestError> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("AZURE_CORE_ONLY_SHOW_ERRORS", "true")
        .env("AZURE_CORE_NO_COLOR", "true")
        .env("AZURE_EXTENSION_USE_DYNAMIC_INSTALL", "no")
        .env("NO_COLOR", "1");

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }

    let mut child = command.spawn().map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => AzRestError::NotInstalled,
        _ => AzRestError::Io(err.to_string()),
    })?;
    // Drain both pipes while the process runs so a large response cannot block the CLI.
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let out_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = stdout_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    });
    let err_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = stderr_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_reader.join();
                let _ = err_reader.join();
                return Err(AzRestError::Timeout(format!(
                    "`az account get-access-token` took longer than {}s.",
                    timeout.as_secs()
                )));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(40)),
            Err(err) => return Err(AzRestError::Io(err.to_string())),
        }
    };

    let stdout = String::from_utf8_lossy(&out_reader.join().unwrap_or_default()).to_string();
    let stderr = String::from_utf8_lossy(&err_reader.join().unwrap_or_default()).to_string();
    if status.success() {
        return Ok(stdout);
    }
    Err(classify_az_error(&stderr, status.code()))
}

impl Default for AzRest {
    fn default() -> Self {
        AzRest::new()
    }
}

fn configured_program() -> Option<PathBuf> {
    std::env::var_os("DEBRIDGE_AZ")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn detect_program() -> Option<PathBuf> {
    configured_program()
        .or_else(|| find_on_path(if cfg!(windows) { "az.cmd" } else { "az" }))
        .or_else(|| find_on_path("az.exe"))
        .or_else(|| find_on_path("az"))
}

fn classify_az_error(stderr: &str, code: Option<i32>) -> AzRestError {
    let lowered = stderr.to_ascii_lowercase();
    let message = clean_error(stderr);
    if lowered.contains("az login")
        || lowered.contains("aadsts")
        || lowered.contains("not logged in")
        || lowered.contains("failed to authenticate")
        || lowered.contains("please run 'az login'")
    {
        return AzRestError::NotLoggedIn(message);
    }
    if lowered.contains("command not found") || lowered.contains("not recognized") {
        return AzRestError::NotInstalled;
    }
    AzRestError::Command(if message.is_empty() {
        format!("Azure CLI exited with status {}", code.unwrap_or(1))
    } else {
        message
    })
}

fn clean_error(stderr: &str) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("WARNING:"))
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    let error_line = lines
        .iter()
        .rev()
        .find(|line| line.starts_with("ERROR:"))
        .copied();
    let line = error_line.or_else(|| lines.last().copied()).unwrap_or("");
    let line = line.strip_prefix("ERROR:").unwrap_or(line).trim();
    truncate(line, 400)
}

fn network_error(err: reqwest::Error, url: &str) -> AzRestError {
    if err.is_timeout() {
        AzRestError::Network(format!(
            "the request to {url} timed out after {}s.",
            HTTP_TIMEOUT.as_secs()
        ))
    } else {
        AzRestError::Network(format!("the request to {url} failed: {err}"))
    }
}

fn join<T>(
    handle: std::thread::ScopedJoinHandle<'_, Result<T, AzRestError>>,
    label: &str,
) -> Result<T, AzRestError> {
    handle.join().unwrap_or_else(|_| {
        Err(AzRestError::Command(format!(
            "the {label} worker stopped unexpectedly"
        )))
    })
}

fn collect<T>(result: Result<Vec<T>, AzRestError>, errors: &mut Vec<String>) -> Vec<T> {
    match result {
        Ok(items) => items,
        Err(err) => {
            errors.push(err.message());
            Vec::new()
        }
    }
}

fn trim_org(org_url: &str) -> &str {
    org_url.trim_end_matches('/')
}

fn org_api(org_url: &str, path: &str) -> String {
    format!("{}/_apis/{path}", trim_org(org_url))
}

fn project_api(org_url: &str, project: &str, path: &str) -> String {
    format!(
        "{}/{}/_apis/{path}",
        trim_org(org_url),
        encode_component(project)
    )
}

/// Documented Approvals Query endpoint. Azure DevOps has no build filter on this route, so the
/// query stays scoped to the project, asks for pending rows only, expands steps for approvers,
/// and caps the page with `top`.
fn pending_approvals_url(org_url: &str, project: &str) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "pipelines/approvals?state=pending&$expand=steps&top={MAX_PENDING_APPROVALS}&api-version=7.1"
        ),
    )
}

fn approval_update_request(
    org_url: &str,
    project: &str,
    approval_id: &str,
    decision: ApprovalDecision,
    comment: &str,
) -> Result<(Method, String, Value), AzRestError> {
    let approval_id = approval_id.trim();
    if approval_id.is_empty() {
        return Err(AzRestError::Command(
            "Choose a pending approval before approving or rejecting it.".into(),
        ));
    }
    let mut item = Map::new();
    item.insert("approvalId".into(), json!(approval_id));
    item.insert("status".into(), json!(decision.api_status()));
    let comment = comment.trim();
    if !comment.is_empty() {
        item.insert("comment".into(), json!(comment));
    }
    let url = project_api(org_url, project, "pipelines/approvals?api-version=7.1");
    Ok((Method::PATCH, url, Value::Array(vec![Value::Object(item)])))
}

fn artifacts_url(org_url: &str, project: &str, build_id: i64) -> String {
    project_api(
        org_url,
        project,
        &format!("build/builds/{build_id}/artifacts?api-version=7.1"),
    )
}

/// The documented Test Results summary host (`vstmr.dev.azure.com`) with the `-preview.1`
/// version the service requires.
fn test_summary_url(org_url: &str, project: &str, build_id: i64) -> String {
    let org = org_name_from_url(org_url);
    format!(
        "https://vstmr.dev.azure.com/{}/{}/_apis/testresults/resultsummarybybuild?buildId={build_id}&api-version=7.1-preview.1",
        encode_component(&org),
        encode_component(project)
    )
}

/// Legacy org-host route with the same response shape; some organizations and PAT scopes reach
/// only this one.
fn legacy_test_summary_url(org_url: &str, project: &str, build_id: i64) -> String {
    project_api(
        org_url,
        project,
        &format!("test/ResultSummaryByBuild?buildId={build_id}&api-version=7.1"),
    )
}

/// Bounded fallback over the documented Test Runs - List endpoint scoped by build URI.
fn test_runs_url(org_url: &str, project: &str, build_uri: &str) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "test/runs?buildUri={}&$top={MAX_TEST_RUNS}&includeRunDetails=true&api-version=7.1",
            encode_component(build_uri.trim())
        ),
    )
}

fn build_log_url(org_url: &str, project: &str, build_id: i64, log_id: i64) -> String {
    project_api(
        org_url,
        project,
        &format!("build/builds/{build_id}/logs/{log_id}?api-version=7.1"),
    )
}

/// The completed-PR history page URL. GET-only and explicit: the caller passes the page size and
/// offset that the state layer already bounded.
fn runs_active_url(org_url: &str, project: &str, top: u32) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "build/builds?$top={top}&queryOrder=queueTimeDescending&statusFilter=inProgress,notStarted,postponed,cancelling&api-version=7.1"
        ),
    )
}

fn pull_requests_url(org_url: &str, project: &str, status: &str, top: u32, skip: u32) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "git/pullrequests?searchCriteria.status={}&$top={top}&$skip={skip}&api-version=7.1",
            encode_component(status)
        ),
    )
}

/// One repository's pull-request history page. The repository id is a UUID path component, not
/// a name; callers must pass the id from the cached repository list.
fn repo_pull_requests_url(
    org_url: &str,
    project: &str,
    repository_id: &str,
    status: &str,
    top: u32,
    skip: u32,
) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "git/repositories/{}/pullrequests?searchCriteria.status={}&$top={top}&$skip={skip}&api-version=7.1",
            encode_component(repository_id),
            encode_component(status)
        ),
    )
}

/// The preview policy-evaluations endpoint re-runs one evaluation when PATCHed with no body.
fn policy_evaluation_requeue_request(
    org_url: &str,
    project: &str,
    evaluation_id: &str,
) -> (Method, String, Option<&'static Value>) {
    (
        Method::PATCH,
        project_api(
            org_url,
            project,
            &format!(
                "policy/evaluations/{}?api-version=7.1-preview.1",
                encode_component(evaluation_id)
            ),
        ),
        None,
    )
}

/// Pull-request conflicts page URL. Preview endpoint used by Microsoft's own conflict tab.
fn pr_conflicts_url(
    org_url: &str,
    project: &str,
    repository: &str,
    pull_request_id: i64,
    skip: usize,
    top: usize,
) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "git/repositories/{}/pullRequests/{pull_request_id}/conflicts?$skip={skip}&$top={top}&api-version=5.2-preview.1",
            encode_component(repository)
        ),
    )
}

/// One pull-request conflict resolution PATCH URL.
fn pr_conflict_url(
    org_url: &str,
    project: &str,
    repository: &str,
    pull_request_id: i64,
    conflict_id: i64,
) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "git/repositories/{}/pullRequests/{pull_request_id}/conflicts/{conflict_id}?api-version=5.2-preview.1",
            encode_component(repository)
        ),
    )
}

/// One conflict blob read URL (Git Blobs preview endpoint).
fn pr_conflict_blob_url(org_url: &str, project: &str, repository: &str, blob_id: &str) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "git/repositories/{}/blobs/{}?api-version=5.2-preview.1",
            encode_component(repository),
            encode_component(blob_id)
        ),
    )
}

/// Parse one conflicts listing page. Accepts a bare array or `{ "value": [...] }`; anything else
/// is a malformed response rather than an invented empty conflict list.
fn parse_conflict_page(value: &Value) -> Result<Vec<Value>, AzRestError> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    if let Some(items) = value.as_array() {
        return Ok(items.clone());
    }
    if let Some(items) = value.get("value").and_then(Value::as_array) {
        return Ok(items.clone());
    }
    Err(AzRestError::Malformed(
        "Azure DevOps returned an unexpected pull-request conflicts response.".into(),
    ))
}

/// Whether a conflicts page ends the unbounded list walk: an empty/short page or the safety cap.
fn conflict_page_finished(page_len: usize, page_size: usize, loaded: usize, max: usize) -> bool {
    page_len == 0 || page_len < page_size || loaded >= max
}

/// A one-level Git Items listing at a branch or tag. The scope path is normalized by the caller;
/// `encode_component` still encodes every slash and space so refs and paths are query-safe.
fn repo_tree_url(
    org_url: &str,
    project: &str,
    repository: &str,
    scope_path: &str,
    reference: &str,
    kind: RepoRefKind,
) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "git/repositories/{}/items?scopePath={}&recursionLevel=OneLevel&versionDescriptor.version={}&versionDescriptor.versionType={}&api-version=7.1",
            encode_component(repository),
            encode_component(scope_path),
            encode_component(reference),
            kind.version_type()
        ),
    )
}

/// The muted explanation for an organization whose Search service cannot be used. Shown once per
/// session in the Code pane; the Files browser is unaffected.
pub const CODE_SEARCH_DISABLED_MESSAGE: &str = "Code search is unavailable for this organization. The Search service may be disabled or still indexing, or the token may lack the Code (read) scope. The Files browser still works.";

/// The Search service host name. It is a separate service from the organization's git REST API.
const CODE_SEARCH_HOST: &str = "almsearch.dev.azure.com";

/// The organization name the Search host uses. [`org_name_from_url`] also accepts arbitrary hosts,
/// which the Search service cannot serve, so only Azure DevOps hosts qualify; everything else
/// reports no URL and becomes an unavailable capability instead of a doomed request.
fn code_search_org(org_url: &str) -> String {
    let trimmed = org_url.trim().trim_end_matches('/');
    let authority = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed)
        .split('/')
        .next()
        .unwrap_or_default();
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let host = authority
        .split(':')
        .next()
        .unwrap_or(authority)
        .to_ascii_lowercase();
    let azure_devops = host == "dev.azure.com" || host.ends_with(".visualstudio.com");
    if azure_devops {
        org_name_from_url(org_url).to_ascii_lowercase()
    } else {
        String::new()
    }
}

/// The absolute code-search URL. The project segment is optional: an organization-wide query is
/// valid, and the project filter still scopes the results.
fn code_search_url(org_url: &str, project: &str) -> Option<String> {
    let org = code_search_org(org_url);
    if org.is_empty() {
        return None;
    }
    let base = format!("https://{CODE_SEARCH_HOST}/{}", encode_component(&org));
    let project = project.trim();
    Some(if project.is_empty() {
        format!("{base}/_apis/search/codesearchresults?api-version=7.1")
    } else {
        format!(
            "{base}/{}/_apis/search/codesearchresults?api-version=7.1",
            encode_component(project)
        )
    })
}

/// The request body. `filters` is the Search API's facet map; the project, repository and branch
/// arrays scope one page to the repository and ref the reader is browsing. Relevance order is
/// requested explicitly with a null `$orderBy`, and snippets are off because the result rows show
/// a match count, not code.
fn code_search_body(request: &RepoCodeSearchRequest<'_>) -> Value {
    json!({
        "searchText": request.query.trim(),
        "$skip": request.skip,
        "$top": request.top,
        "filters": {
            "Project": [request.project],
            "Repository": [request.repository],
            "Branch": [request.reference],
        },
        "$orderBy": null,
        "includeSnippet": false,
    })
}

/// A non-zero `infoCode` explained for the reader. Only the codes that change what the results
/// mean are surfaced; the rest stay quiet.
fn code_search_info(code: i64) -> Option<String> {
    match code {
        1 | 7 => {
            Some("The code search index is being rebuilt, so results may be incomplete.".into())
        }
        2 | 6 => Some("This organization's code search index is still being built.".into()),
        8 => Some("Azure DevOps trimmed the page to its maximum result count.".into()),
        3 => Some("Azure DevOps rejected the code search request.".into()),
        4 => Some("Azure DevOps does not support a wildcard prefix in code search.".into()),
        5 => Some("Azure DevOps does not combine several words with a code-type filter.".into()),
        9 => Some("Branches are still being indexed, so results may be incomplete.".into()),
        10 => Some("Faceting is not enabled for this organization.".into()),
        11 => Some("Work items are not accessible to this token.".into()),
        19 => Some("Azure DevOps does not combine phrase queries with code-type filters.".into()),
        20 => Some("Azure DevOps does not combine wildcard queries with code-type filters.".into()),
        _ => None,
    }
}

/// Parse one `CodeSearchResponse`. Missing fields are tolerated: a result without a path or file
/// name is dropped, and a missing match dictionary simply reports zero hits.
fn parse_code_search(value: &Value) -> RepoCodeSearchPage {
    let total = value
        .get("count")
        .and_then(Value::as_i64)
        .unwrap_or_default()
        .max(0) as usize;
    let info = value
        .get("infoCode")
        .and_then(Value::as_i64)
        .and_then(code_search_info);
    let mut matches = Vec::new();
    let results = value
        .get("results")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for item in results {
        let raw_path = s(item, "path");
        if raw_path.trim().is_empty() {
            continue;
        }
        let path = normalize_item_path(&raw_path);
        let file_name = s(item, "fileName");
        let name = if file_name.trim().is_empty() {
            item_name(&path).to_string()
        } else {
            file_name
        };
        if name.is_empty() {
            continue;
        }
        let branch = item
            .get("versions")
            .and_then(Value::as_array)
            .and_then(|versions| {
                versions
                    .iter()
                    .find_map(|version| opt_s(version, "branchName"))
            })
            .unwrap_or_default();
        let matches_count = item
            .get("matches")
            .and_then(|matches| matches.get("content"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        matches.push(RepoCodeMatch {
            path,
            name,
            project: item
                .get("project")
                .and_then(|project| opt_s(project, "name"))
                .unwrap_or_default(),
            repository: item
                .get("repository")
                .and_then(|repository| opt_s(repository, "name"))
                .unwrap_or_default(),
            branch,
            matches: matches_count,
        });
    }
    RepoCodeSearchPage {
        matches,
        total,
        info,
        local: false,
        unavailable_message: None,
    }
}

/// The all-zero object id Azure DevOps' Refs - Update API uses when creating a ref or deleting
/// one. It is a literal protocol constant, never a guessed commit.
pub const ZERO_GIT_OBJECT_ID: &str = "0000000000000000000000000000000000000000";
/// A Git ref leaf name is capped independently of the full `refs/heads/...` path so a pasted
/// multi-kilobyte string is rejected before any request is built.
pub const MAX_GIT_REF_NAME_CHARS: usize = 200;

/// Validate and trim a branch/tag leaf name with the documented Git ref rules. The `refs/heads/`
/// or `refs/tags/` prefix is accepted and stripped when it matches the chosen kind; any other
/// `refs/` prefix is rejected so a branch form can never create a tag or an arbitrary ref.
pub fn validate_git_ref_name(kind: RepoRefKind, raw: &str) -> Result<String, String> {
    let label = match kind {
        RepoRefKind::Tag => "tag",
        _ => "branch",
    };
    let trimmed = raw.trim();
    let prefix = match kind {
        RepoRefKind::Tag => "refs/tags/",
        _ => "refs/heads/",
    };
    if trimmed.is_empty() {
        return Err(format!("Enter a {label} name."));
    }
    if trimmed.starts_with("refs/") && !trimmed.starts_with(prefix) {
        return Err(format!("Use a {label} name, not another ref."));
    }
    let name = trimmed.strip_prefix(prefix).unwrap_or(trimmed);
    if name.is_empty() {
        return Err(format!("Enter a {label} name."));
    }
    if name.chars().count() > MAX_GIT_REF_NAME_CHARS {
        return Err(format!(
            "The {label} name is longer than {MAX_GIT_REF_NAME_CHARS} characters."
        ));
    }
    if name.starts_with('/') || name.ends_with('/') {
        return Err(format!(
            "The {label} name cannot start or end with a slash."
        ));
    }
    if name.contains("//") {
        return Err(format!(
            "The {label} name cannot contain an empty path part."
        ));
    }
    if name == "@" {
        return Err(format!("“@” is not a valid {label} name."));
    }
    if name.contains("..") {
        return Err(format!(
            "The {label} name cannot contain two dots in a row."
        ));
    }
    if name.contains("@{") {
        return Err(format!("The {label} name cannot contain “@{{”."));
    }
    for ch in name.chars() {
        if ch.is_whitespace() {
            return Err(format!("The {label} name cannot contain spaces."));
        }
        if ch.is_control() || ch == '\u{7f}' {
            return Err(format!(
                "The {label} name cannot contain control characters."
            ));
        }
        if matches!(ch, '~' | '^' | ':' | '?' | '*' | '[' | '\\') {
            return Err(format!("The {label} name cannot contain “{ch}”."));
        }
    }
    for part in name.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.starts_with('.') {
            return Err(format!(
                "The {label} name cannot have a part that starts with a dot."
            ));
        }
        if part.ends_with(".lock") {
            return Err(format!(
                "The {label} name cannot have a part ending in “.lock”."
            ));
        }
        if part.ends_with('.') {
            return Err(format!(
                "The {label} name cannot have a part ending with a dot."
            ));
        }
    }
    Ok(name.to_string())
}

/// Validate a full commit/ref object id from cached refs or a typed commit form. Short or empty
/// ids are rejected instead of being padded or invented.
pub fn validate_git_object_id(raw: &str) -> Result<String, String> {
    let id = raw.trim();
    if id.is_empty() {
        return Err("Enter the full commit id.".into());
    }
    if id.len() != 40 && id.len() != 64 {
        return Err("Enter the full 40-character commit id.".into());
    }
    if !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("A commit id only contains hexadecimal characters.".into());
    }
    if id.bytes().all(|byte| byte == b'0') {
        return Err("A commit id cannot be all zeros.".into());
    }
    Ok(id.to_ascii_lowercase())
}

fn full_git_ref_name(kind: RepoRefKind, name: &str) -> String {
    match kind {
        RepoRefKind::Tag => format!("refs/tags/{name}"),
        _ => format!("refs/heads/{name}"),
    }
}

/// The documented Refs - Update request body for creating a branch or tag at a real commit.
pub fn create_ref_body(kind: RepoRefKind, name: &str, commit: &str) -> Result<Value, AzRestError> {
    let name = validate_git_ref_name(kind, name).map_err(AzRestError::Command)?;
    let commit = validate_git_object_id(commit).map_err(AzRestError::Command)?;
    Ok(json!([{
        "name": full_git_ref_name(kind, &name),
        "oldObjectId": ZERO_GIT_OBJECT_ID,
        "newObjectId": commit,
    }]))
}

/// The documented Refs - Update request body for deleting a branch or tag by moving its cached
/// current object id to the all-zero object id.
pub fn delete_ref_body(
    kind: RepoRefKind,
    name: &str,
    old_object_id: &str,
) -> Result<Value, AzRestError> {
    let name = validate_git_ref_name(kind, name).map_err(AzRestError::Command)?;
    let old_object_id = validate_git_object_id(old_object_id).map_err(AzRestError::Command)?;
    Ok(json!([{
        "name": full_git_ref_name(kind, &name),
        "oldObjectId": old_object_id,
        "newObjectId": ZERO_GIT_OBJECT_ID,
    }]))
}

/// The documented repository Refs - Update URL (7.1).
fn git_ref_update_url(org_url: &str, project: &str, repository: &str) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "git/repositories/{}/refs?api-version=7.1",
            encode_component(repository)
        ),
    )
}

/// Parse a Refs - Update response. Azure DevOps returns an array (sometimes wrapped in `value`)
/// of update results with `success`, `updateStatus` and `customMessage`; a rejected update is
/// surfaced as a concise inline error instead of looking like success.
fn parse_ref_update_result(value: &Value) -> Result<Option<String>, AzRestError> {
    if value.is_null() {
        return Ok(None);
    }
    let items = if let Some(items) = value.as_array() {
        items.as_slice()
    } else if let Some(items) = value.get("value").and_then(Value::as_array) {
        items.as_slice()
    } else {
        return Err(AzRestError::Malformed(
            "Azure DevOps returned an unexpected ref update response.".into(),
        ));
    };
    for item in items {
        let success = item.get("success").and_then(Value::as_bool);
        let status = s(item, "updateStatus");
        let failed =
            success == Some(false) || (!status.is_empty() && !status.eq_ignore_ascii_case("ok"));
        if !failed {
            continue;
        }
        let custom = s(item, "customMessage");
        let message = if !custom.trim().is_empty() {
            custom.trim().to_string()
        } else {
            match status.as_str() {
                "staleOldObjectId" => {
                    "The ref changed on the server. Refresh and try again.".into()
                }
                "rejectedByPolicy" => {
                    "Azure DevOps rejected the update because of branch policies.".into()
                }
                "invalidRefName" => "Azure DevOps rejected the ref name.".into(),
                "" => "Azure DevOps rejected the ref update.".into(),
                other => format!("Azure DevOps rejected the ref update ({other})."),
            }
        };
        return Ok(Some(message));
    }
    Ok(None)
}

/// The default branch name for editing one existing file: `edit/<slugified-file-stem>`.
/// The slug keeps ASCII letters and digits, lowercases them and joins other runs with `-`, so the
/// result always satisfies [`validate_git_ref_name`] for a branch.
pub fn suggested_file_edit_branch(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path).trim();
    let stem = if let Some((before, _extension)) = name.rsplit_once('.')
        && !before.is_empty()
    {
        before
    } else {
        name
    };
    let mut slug = String::new();
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "file" } else { slug };
    let max_slug = MAX_GIT_REF_NAME_CHARS.saturating_sub("edit/".len());
    let slug: String = slug.chars().take(max_slug).collect();
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "file" } else { slug };
    format!("edit/{slug}")
}

/// Documented Git Pushes request body for editing one existing file on a branch. Azure DevOps
/// creates a new target branch when `old_commit` names an existing source commit and the target
/// ref does not exist yet, and updates the target branch with the usual stale-tip guard otherwise.
pub fn file_push_body(
    path: &str,
    content: &str,
    target_branch: &str,
    old_commit: &str,
    message: &str,
) -> Result<Value, String> {
    let target_branch = validate_git_ref_name(RepoRefKind::Branch, target_branch)?;
    let old_commit = validate_git_object_id(old_commit)?;
    let path = normalize_item_path(path);
    if path == "/" {
        return Err("Choose a file before committing changes.".into());
    }
    let message = message.trim();
    if message.is_empty() {
        return Err("Enter a commit message.".into());
    }
    Ok(json!({
        "refUpdates": [{
            "name": full_git_ref_name(RepoRefKind::Branch, &target_branch),
            "oldObjectId": old_commit,
        }],
        "commits": [{
            "comment": message,
            "changes": [{
                "changeType": "edit",
                "item": { "path": path },
                "newContent": {
                    "content": content,
                    "contentType": "rawtext",
                },
            }],
        }],
    }))
}

/// The documented Git Pushes endpoint (7.1).
fn git_push_url(org_url: &str, project: &str, repository: &str) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "git/repositories/{}/pushes?api-version=7.1",
            encode_component(repository)
        ),
    )
}

/// Parse a successful Git Pushes response. A ref update rejected by the service is mapped to a
/// stale-tip or policy message instead of looking like success.
pub fn parse_file_push_outcome(value: &Value) -> Result<RepoFilePushOutcome, RepoFilePushError> {
    let mut ref_name = String::new();
    let mut ref_new_id = String::new();
    if let Some(updates) = value.get("refUpdates").and_then(Value::as_array) {
        for item in updates {
            let name = s(item, "name");
            if ref_name.is_empty() {
                ref_name = name.clone();
            }
            let success = item.get("success").and_then(Value::as_bool);
            let status = s(item, "updateStatus");
            let failed = success == Some(false)
                || (!status.is_empty()
                    && !status.eq_ignore_ascii_case("ok")
                    && !status.eq_ignore_ascii_case("succeeded"));
            if failed {
                let custom = s(item, "customMessage");
                let message = if !custom.trim().is_empty() {
                    custom.trim().to_string()
                } else {
                    match status.as_str() {
                        "staleOldObjectId" => REPO_FILE_STALE_MESSAGE.into(),
                        "rejectedByPolicy" => {
                            "Azure DevOps rejected this change because of branch policies.".into()
                        }
                        "invalidRefName" => "Azure DevOps rejected the branch name.".into(),
                        "" => "Azure DevOps rejected the file change.".into(),
                        other => format!("Azure DevOps rejected the file change ({other})."),
                    }
                };
                if status == "staleOldObjectId"
                    || message.to_ascii_lowercase().contains("stale")
                    || message.contains("TF401028")
                {
                    return Err(RepoFilePushError::Stale(REPO_FILE_STALE_MESSAGE.into()));
                }
                return Err(RepoFilePushError::Other(message));
            }
            let new_id = s(item, "newObjectId");
            if !new_id.trim().is_empty() && new_id.bytes().any(|byte| byte != b'0') {
                ref_new_id = new_id.to_ascii_lowercase();
            }
        }
    }
    let commit_id = value
        .get("commits")
        .and_then(Value::as_array)
        .and_then(|commits| commits.first())
        .map(|commit| s(commit, "commitId"))
        .filter(|id| !id.trim().is_empty())
        .map(|id| id.to_ascii_lowercase())
        .or_else(|| (!ref_new_id.is_empty()).then(|| ref_new_id.clone()))
        .ok_or_else(|| {
            RepoFilePushError::Other("Azure DevOps did not return the new commit id.".into())
        })?;
    let new_object_id = if ref_new_id.is_empty() {
        commit_id.clone()
    } else {
        ref_new_id
    };
    Ok(RepoFilePushOutcome {
        commit_id,
        new_object_id,
        ref_name,
    })
}

/// Turn a REST failure from the Pushes endpoint into an actionable commit-sheet error.
fn map_repo_file_push_error(error: AzRestError) -> RepoFilePushError {
    match error {
        AzRestError::NotLoggedIn(_) | AzRestError::PatMissing | AzRestError::PatRejected(_) => {
            RepoFilePushError::Permission(REPO_FILE_PERMISSION_MESSAGE.into())
        }
        AzRestError::Http { status, body, .. } => {
            let lower = body.to_ascii_lowercase();
            if status == 409
                || lower.contains("staleoldobjectid")
                || lower.contains("tf401028")
                || lower.contains("already been updated")
                || lower.contains("oldobjectid")
            {
                return RepoFilePushError::Stale(REPO_FILE_STALE_MESSAGE.into());
            }
            if matches!(status, 401 | 403) {
                return RepoFilePushError::Permission(REPO_FILE_PERMISSION_MESSAGE.into());
            }
            RepoFilePushError::Other(format!(
                "Azure DevOps could not save the file change (HTTP {status})."
            ))
        }
        AzRestError::Malformed(message)
            if message.to_ascii_lowercase().contains("sign-in")
                || message.to_ascii_lowercase().contains("credential") =>
        {
            RepoFilePushError::Permission(REPO_FILE_PERMISSION_MESSAGE.into())
        }
        AzRestError::RateLimited { .. } => RepoFilePushError::Other(
            "Azure DevOps rate limited the request. Try committing again shortly.".into(),
        ),
        AzRestError::Timeout(_) | AzRestError::Network(_) => {
            RepoFilePushError::Other("Could not reach Azure DevOps to save the file change.".into())
        }
        other => RepoFilePushError::Other(other.message()),
    }
}

/// The rendered README for a root listing. README.md wins, then other Markdown variants, then a
/// plain README, with reports and text last. Matching is case-insensitive so `readme.md` works on
/// repositories that do not use the conventional casing.
pub(crate) fn readme_path(entries: &[RepoTreeEntry]) -> Option<String> {
    let mut best: Option<((usize, usize), &str)> = None;
    for entry in entries.iter().filter(|entry| !entry.is_folder) {
        let name = entry
            .path
            .rsplit('/')
            .next()
            .unwrap_or(entry.path.as_str())
            .to_ascii_lowercase();
        let rank = match name.as_str() {
            "readme.md" => 0,
            "readme.markdown" => 1,
            "readme" => 2,
            "readme.txt" => 3,
            "readme.rst" => 4,
            _ if name.starts_with("readme") => 5,
            _ => continue,
        };
        // Root READMEs win over nested documentation, then the Markdown preference applies.
        let depth = entry.path.matches('/').count();
        let rank = (depth, rank);
        if best.is_none_or(|(best_rank, _)| rank < best_rank) {
            best = Some((rank, entry.path.as_str()));
        }
    }
    best.map(|(_, path)| path.to_string())
}

/// One page of changed entries for an iteration. Omitting `compareTo` returns the cumulative PR
/// diff against the iteration merge base; a partial update passes the previous iteration id.
fn pr_changes_url(
    org_url: &str,
    project: &str,
    repository: &str,
    pull_request_id: i64,
    iteration_id: i32,
    compare_to: Option<i32>,
    skip: usize,
) -> String {
    let compare = compare_to
        .map(|id| format!("&$compareTo={id}"))
        .unwrap_or_default();
    project_api(
        org_url,
        project,
        &format!(
            "git/repositories/{}/pullRequests/{pull_request_id}/iterations/{iteration_id}/changes?$top={DIFF_CHANGES_PAGE}&$skip={skip}{compare}&api-version=7.1-preview.1",
            encode_component(repository)
        ),
    )
}

/// One Git item with its content at a branch, tag or commit.
fn repo_file_url(
    org_url: &str,
    project: &str,
    repository: &str,
    path: &str,
    version: &str,
    version_type: &str,
) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "git/repositories/{}/items?path={}&versionDescriptor.version={}&versionDescriptor.versionType={}&includeContent=true&api-version=7.1",
            encode_component(repository),
            encode_component(path),
            encode_component(version),
            encode_component(version_type)
        ),
    )
}

/// The same Items endpoint, asked for raw octet-stream bytes instead of a JSON GitItem wrapper.
/// Azure DevOps honours `$format=OctetStream` by streaming the blob directly.
fn pr_attachment_url(
    org_url: &str,
    project: &str,
    repository: &str,
    pull_request_id: i64,
    file_name: &str,
) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "git/repositories/{}/pullRequests/{pull_request_id}/attachments/{}?api-version=7.1",
            encode_component(repository.trim()),
            encode_component(file_name.trim())
        ),
    )
}

fn repo_file_bytes_url(
    org_url: &str,
    project: &str,
    repository: &str,
    path: &str,
    version: &str,
    version_type: &str,
) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "git/repositories/{}/items?path={}&versionDescriptor.version={}&versionDescriptor.versionType={}&$format=OctetStream&api-version=7.1",
            encode_component(repository),
            encode_component(path),
            encode_component(version),
            encode_component(version_type)
        ),
    )
}

/// The same Items endpoint as [`repo_file_bytes_url`], used for raw text reads. It mirrors
/// [`repo_file_url`]'s path and version descriptor without `includeContent`, which asks the
/// server to stream the blob directly instead of wrapping it in a JSON GitItem.
fn repo_file_text_url(
    org_url: &str,
    project: &str,
    repository: &str,
    path: &str,
    version: &str,
    version_type: &str,
) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "git/repositories/{}/items?path={}&versionDescriptor.version={}&versionDescriptor.versionType={}&$format=OctetStream&api-version=7.1",
            encode_component(repository),
            encode_component(path),
            encode_component(version),
            encode_component(version_type)
        ),
    )
}

/// One commits page at a branch or tag. The item path narrows the history to one file, which is
/// how the Files preview opens a file's history without a separate endpoint.
fn repo_commits_url(request: &RepoCommitsRequest<'_>) -> String {
    let mut path = format!(
        "git/repositories/{}/commits?searchCriteria.itemVersion.version={}&searchCriteria.itemVersion.versionType={}",
        encode_component(request.repository),
        encode_component(request.reference),
        request.kind.version_type()
    );
    if let Some(filter) = request
        .path_filter
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        path.push_str(&format!(
            "&searchCriteria.itemPath={}",
            encode_component(&normalize_item_path(filter))
        ));
    }
    path.push_str(&format!(
        "&searchCriteria.$top={}&searchCriteria.$skip={}&api-version=7.1",
        request.top, request.skip
    ));
    project_api(request.org_url, request.project, &path)
}

fn repo_commit_url(org_url: &str, project: &str, repository: &str, commit_id: &str) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "git/repositories/{}/commits/{}?api-version=7.1",
            encode_component(repository),
            encode_component(commit_id)
        ),
    )
}

fn repo_commit_changes_url(
    org_url: &str,
    project: &str,
    repository: &str,
    commit_id: &str,
) -> String {
    project_api(
        org_url,
        project,
        &format!(
            // Ask for one entry past the client cap (`explorer::MAX_COMMIT_CHANGES` = 1000) so
            // the parser can still report `truncated` while huge commits stop downloading early.
            "git/repositories/{}/commits/{}/changes?$top=1001&api-version=7.1",
            encode_component(repository),
            encode_component(commit_id)
        ),
    )
}

/// The per-branch stats endpoint. `name` is a single branch and the optional base descriptor
/// compares it with the default branch.
fn branch_stats_url(
    org_url: &str,
    project: &str,
    repository: &str,
    branch: &str,
    base: Option<&str>,
) -> String {
    let mut path = format!(
        "git/repositories/{}/stats/branches?name={}",
        encode_component(repository),
        encode_component(branch)
    );
    if let Some(base) = base.map(str::trim).filter(|base| !base.is_empty()) {
        path.push_str(&format!(
            "&baseVersionDescriptor.version={}&baseVersionDescriptor.versionType=branch",
            encode_component(base)
        ));
    }
    path.push_str("&api-version=7.1");
    project_api(org_url, project, &path)
}

/// Project branch policy configurations. The Policies service lives at `_apis/policy`, not under
/// `_apis/git`; the latter returns no branch validations. The repository id narrows the request
/// where the service supports it, and `parse_branch_policy_scopes` filters every scope locally so
/// project-wide responses cannot leak another repository's policies. `BranchPolicyScope::applies_to`
/// resolves exact, prefix, wildcard and default-branch scopes locally.
fn branch_policy_configurations_url(org_url: &str, project: &str, repository_id: &str) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "policy/configurations?repositoryId={}&api-version=7.1-preview.1",
            encode_component(repository_id.trim())
        ),
    )
}

fn array_items(value: &Value) -> &[Value] {
    if let Some(items) = value.as_array() {
        items
    } else if let Some(items) = value.get("value").and_then(Value::as_array) {
        items
    } else {
        &[]
    }
}

fn s(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn opt_s(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

fn as_i64(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => number.as_i64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn as_u64(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(number)) => number.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn truncate(value: &str, max: usize) -> String {
    let mut out: String = value.chars().take(max).collect();
    if value.chars().count() > max {
        out.push('…');
    }
    out
}

fn short_error_body(body: &str) -> String {
    let body = body.trim();
    if body.is_empty() {
        return String::new();
    }
    if let Ok(value) = serde_json::from_str::<Value>(body)
        && let Some(message) = value.get("message").and_then(Value::as_str)
    {
        return truncate(message.trim(), 300);
    }
    truncate(body, 300)
}

fn parse_projects(value: &Value, org_url: &str) -> Vec<Project> {
    let org_name = org_name_from_url(org_url);
    let mut out = Vec::new();
    for item in array_items(value) {
        let name = s(item, "name");
        if name.is_empty() {
            continue;
        }
        out.push(Project {
            org_url: org_url.to_string(),
            org_name: org_name.clone(),
            name,
            id: s(item, "id"),
            description: s(item, "description"),
            visibility: s(item, "visibility"),
            last_update: opt_s(item, "lastUpdateTime"),
            selected: false,
        });
    }
    out.sort_by_key(|project| project.name.to_ascii_lowercase());
    out
}

fn parse_tags(value: &Value) -> Vec<RepoTag> {
    let mut tags: Vec<RepoTag> = array_items(value)
        .iter()
        .filter_map(|item| {
            let reference = s(item, "name");
            let name = reference
                .strip_prefix("refs/tags/")
                .or_else(|| reference.strip_prefix("tags/"))
                .unwrap_or(&reference);
            if name.is_empty() {
                return None;
            }
            let peeled = s(item, "peeledObjectId");
            let raw_object = s(item, "objectId");
            let object = if peeled.is_empty() {
                raw_object.clone()
            } else {
                peeled.clone()
            };
            let object_id = if raw_object.is_empty() {
                object.clone()
            } else {
                raw_object
            };
            Some(RepoTag {
                name: name.to_string(),
                commit: object.chars().take(8).collect(),
                object_id,
                commit_id: object,
            })
        })
        .collect();
    sort_tags_newest_first(&mut tags);
    tags
}

fn parse_branch_refs(value: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for item in array_items(value) {
        let reference = s(item, "name");
        let Some(branch) = reference
            .strip_prefix("refs/heads/")
            .or_else(|| reference.strip_prefix("heads/"))
            .filter(|branch| !branch.is_empty())
        else {
            continue;
        };
        let object_id = s(item, "objectId");
        out.push((branch.to_string(), object_id));
    }
    out.sort_by_key(|(branch, _)| branch.to_ascii_lowercase());
    out.dedup_by(|(a, _), (b, _)| a == b);
    out
}

/// Combine the policy type and its optional custom settings name into one readable label.
fn policy_display_name(kind: &str, settings_name: &str) -> String {
    let kind = kind.trim();
    let settings_name = settings_name.trim();
    match (kind.is_empty(), settings_name.is_empty()) {
        (false, true) => kind.to_string(),
        (true, false) => settings_name.to_string(),
        (false, false) if settings_name.eq_ignore_ascii_case(kind) => kind.to_string(),
        (false, false) => format!("{kind}: {settings_name}"),
        (true, true) => String::new(),
    }
}

/// Parse enabled, non-deleted policy configurations into their branch scopes. `settings` may be
/// a JSON object or a JSON-encoded string depending on the endpoint version. Scopes belonging to
/// another repository are ignored so project-level configurations cannot leak a badge into the
/// wrong repository.
fn parse_branch_policy_scopes(value: &Value, repository_id: &str) -> Vec<BranchPolicyScope> {
    let repository_id = repository_id.trim();
    let mut out = Vec::new();
    for item in array_items(value) {
        if item.get("isEnabled").and_then(Value::as_bool) == Some(false)
            || item.get("isDeleted").and_then(Value::as_bool) == Some(true)
        {
            continue;
        }
        let settings = match item.get("settings") {
            Some(Value::String(raw)) => serde_json::from_str::<Value>(raw).ok(),
            Some(settings) => Some(settings.clone()),
            None => None,
        };
        let Some(scope_value) = settings.as_ref().and_then(|settings| settings.get("scope")) else {
            continue;
        };
        let policy_kind = item
            .get("type")
            .map(|kind| s(kind, "displayName"))
            .unwrap_or_default();
        let settings_name = settings
            .as_ref()
            .and_then(|settings| opt_s(settings, "displayName"))
            .unwrap_or_default();
        let policy_name = policy_display_name(&policy_kind, &settings_name);
        let is_blocking = item
            .get("isBlocking")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let scopes: Vec<&Value> = match scope_value {
            Value::Array(items) => items.iter().collect(),
            Value::Object(_) => vec![scope_value],
            _ => continue,
        };
        for scope in scopes {
            let scope_repo = opt_s(scope, "repositoryId").unwrap_or_default();
            if !scope_repo.trim().is_empty()
                && !repository_id.is_empty()
                && !scope_repo.eq_ignore_ascii_case(repository_id)
            {
                continue;
            }
            let match_kind = opt_s(scope, "matchKind").unwrap_or_else(|| "Exact".into());
            let ref_name = opt_s(scope, "refName").unwrap_or_default();
            if ref_name.trim().is_empty() && !match_kind.eq_ignore_ascii_case("defaultbranch") {
                continue;
            }
            out.push(BranchPolicyScope {
                repository_id: scope_repo.trim().to_string(),
                ref_name: ref_name.trim().to_string(),
                match_kind: match_kind.trim().to_string(),
                policy_name: policy_name.clone(),
                policy_kind: policy_kind.trim().to_string(),
                is_blocking,
            });
            if out.len() >= MAX_BRANCH_POLICY_SCOPES {
                return out;
            }
        }
    }
    out
}

/// Parse one commit object (list row or detail response). Missing optional fields are tolerated;
/// only an empty commit id rejects the item.
fn parse_repo_commit(item: &Value) -> Option<RepoCommit> {
    let id = opt_s(item, "commitId")
        .or_else(|| opt_s(item, "id"))
        .filter(|id| !id.trim().is_empty())?;
    let author = item.get("author").unwrap_or(&Value::Null);
    let committer = item.get("committer").unwrap_or(&Value::Null);
    let parents = item
        .get("parents")
        .and_then(Value::as_array)
        .map(|parents| {
            parents
                .iter()
                .filter_map(Value::as_str)
                .filter(|parent| !parent.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(RepoCommit {
        id,
        message: truncate(
            &opt_s(item, "comment").unwrap_or_default(),
            crate::explorer::MAX_COMMIT_MESSAGE_CHARS,
        ),
        author_name: opt_s(author, "name").unwrap_or_default(),
        author_email: opt_s(author, "email").unwrap_or_default(),
        authored: opt_s(author, "date").unwrap_or_default(),
        committed: opt_s(committer, "date").unwrap_or_default(),
        parents,
        remote_url: opt_s(item, "remoteUrl").filter(|url| !url.trim().is_empty()),
    })
}

fn parse_repo_commits(value: &Value) -> Vec<RepoCommit> {
    array_items(value)
        .iter()
        .filter_map(parse_repo_commit)
        .collect()
}

/// Parse the commit changes response: `changes[].item.path` plus the change type at the entry.
/// Folder placeholders have no file diff and are omitted from the changed-file list. The returned
/// flag says the raw list was capped before it reached the state layer.
fn parse_commit_changes(value: &Value) -> (Vec<RepoCommitChange>, bool) {
    let entries = value
        .get("changes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_else(|| array_items(value));
    let mut out = Vec::new();
    for entry in entries {
        let item = entry.get("item").unwrap_or(&Value::Null);
        let is_folder = item
            .get("isFolder")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| s(item, "gitObjectType").eq_ignore_ascii_case("tree"));
        if is_folder {
            continue;
        }
        let original_path = opt_s(entry, "originalPath")
            .filter(|path| !path.is_empty())
            .or_else(|| opt_s(item, "originalPath").filter(|path| !path.is_empty()));
        let mut path = s(item, "path");
        if path.trim().is_empty() {
            path = original_path.clone().unwrap_or_default();
        }
        if path.trim().is_empty() {
            continue;
        }
        out.push(RepoCommitChange {
            path: normalize_item_path(&path),
            original_path: original_path.map(|path| normalize_item_path(&path)),
            change_type: s(entry, "changeType"),
            is_folder: false,
        });
    }
    let truncated = entries.len() > crate::explorer::MAX_COMMIT_CHANGES;
    out.truncate(crate::explorer::MAX_COMMIT_CHANGES);
    out.sort_by(|a, b| {
        a.path
            .to_ascii_lowercase()
            .cmp(&b.path.to_ascii_lowercase())
    });
    out.dedup_by(|a, b| a.path == b.path && a.change_type == b.change_type);
    (out, truncated)
}

/// Parse one branch's stats. The endpoint returns the object directly; a `value` array is also
/// accepted because some proxies wrap single-object responses.
fn parse_branch_stats(value: &Value, fallback_name: &str) -> Option<BranchStats> {
    let item = value
        .get("value")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .unwrap_or(value);
    let name = opt_s(item, "name")
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| fallback_name.to_string());
    let commit = item.get("commit").unwrap_or(&Value::Null);
    let commit_id = opt_s(commit, "commitId").unwrap_or_default();
    let author = commit.get("author").unwrap_or(&Value::Null);
    if name.is_empty() {
        return None;
    }
    Some(BranchStats {
        name,
        commit: commit_id.chars().take(8).collect(),
        author: opt_s(author, "name").unwrap_or_default(),
        authored: opt_s(author, "date").unwrap_or_default(),
        comment: opt_s(commit, "comment").unwrap_or_default(),
        ahead: as_i64(item.get("aheadCount")).unwrap_or(0),
        behind: as_i64(item.get("behindCount")).unwrap_or(0),
        is_base_version: item
            .get("isBaseVersion")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// Folders first, then names, with the requested folder itself and empty paths dropped. The
/// per-directory cap is applied here so a pathological folder never reaches the state cache whole.
fn parse_repo_tree(value: &Value, scope_path: &str) -> RepoTreePage {
    let scope = normalize_item_path(scope_path);
    let mut entries = Vec::new();
    for item in array_items(value) {
        let raw_path = s(item, "path");
        if raw_path.trim().is_empty() {
            continue;
        }
        let path = normalize_item_path(&raw_path);
        if path == scope {
            continue;
        }
        let object_type = s(item, "gitObjectType");
        let is_folder = item
            .get("isFolder")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| object_type.eq_ignore_ascii_case("tree"));
        let size = item.get("size").and_then(Value::as_u64).or_else(|| {
            item.get("contentMetadata")
                .and_then(|meta| meta.get("size"))
                .and_then(Value::as_u64)
        });
        entries.push(RepoTreeEntry {
            name: item_name(&path).to_string(),
            path,
            is_folder,
            object_id: opt_s(item, "objectId").filter(|id| !id.is_empty()),
            size,
        });
    }
    entries.sort_by(|a, b| {
        b.is_folder.cmp(&a.is_folder).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });
    let truncated = entries.len() > MAX_TREE_ENTRIES_PER_DIR;
    entries.truncate(MAX_TREE_ENTRIES_PER_DIR);
    RepoTreePage { entries, truncated }
}

fn parse_repos(value: &Value, org_url: &str, project: &str) -> Vec<Repo> {
    let org_name = org_name_from_url(org_url);
    let mut out = Vec::new();
    for item in array_items(value) {
        let name = s(item, "name");
        if name.is_empty() {
            continue;
        }
        out.push(Repo {
            org_url: org_url.to_string(),
            org_name: org_name.clone(),
            project: project.to_string(),
            id: s(item, "id"),
            default_branch: strip_ref(&s(item, "defaultBranch")),
            web_url: opt_s(item, "webUrl")
                .filter(|url| !url.is_empty())
                .unwrap_or_else(|| repo_web_url(org_url, project, &name)),
            size: as_u64(item.get("size")),
            name,
        });
    }
    out.sort_by_key(|repo| repo.name.to_ascii_lowercase());
    out
}

fn parse_pull_requests(value: &Value, org_url: &str, project: &str) -> Vec<PullRequest> {
    array_items(value)
        .iter()
        .filter_map(|item| parse_pull_request(item, org_url, project))
        .collect()
}

fn parse_pull_request(item: &Value, org_url: &str, project: &str) -> Option<PullRequest> {
    let id = as_i64(item.get("pullRequestId"))?;
    let org_name = org_name_from_url(org_url);
    let repo = item
        .get("repository")
        .map(|repository| s(repository, "name"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "—".into());
    let created = s(item, "creationDate");
    let closed = opt_s(item, "closedDate");
    let updated = opt_s(item, "lastUpdatedDate")
        .filter(|value| !value.is_empty())
        .or_else(|| closed.clone())
        .unwrap_or_else(|| created.clone());
    let author = item
        .get("createdBy")
        .map(|user| (s(user, "displayName"), s(user, "uniqueName")))
        .unwrap_or_default();
    let mut reviewers: Vec<Reviewer> = item
        .get("reviewers")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|reviewer| Reviewer {
                    id: s(reviewer, "id"),
                    name: s(reviewer, "displayName"),
                    unique_name: s(reviewer, "uniqueName"),
                    vote: as_i64(reviewer.get("vote")).unwrap_or(0) as i32,
                    required: reviewer
                        .get("isRequired")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    is_reapprove: reviewer
                        .get("isReapprove")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    is_container: reviewer
                        .get("isContainer")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    descriptor: opt_s(reviewer, "descriptor").unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default();
    reviewers.sort_by(|a, b| b.vote.cmp(&a.vote).then_with(|| a.name.cmp(&b.name)));

    let web_url = pr_web_url(org_url, project, &repo, id);
    Some(PullRequest {
        org_url: org_url.to_string(),
        org_name,
        project: project.to_string(),
        project_id: item
            .get("repository")
            .and_then(|repository| repository.get("project"))
            .map(|project| s(project, "id"))
            .unwrap_or_default(),
        repo,
        id,
        title: s(item, "title"),
        description: s(item, "description"),
        author: author.0,
        author_unique: author.1,
        source: strip_ref(&s(item, "sourceRefName")),
        target: strip_ref(&s(item, "targetRefName")),
        created,
        updated,
        closed,
        status: s(item, "status"),
        merge_status: s(item, "mergeStatus"),
        draft: item
            .get("isDraft")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        reviewers,
        web_url,
        last_merge_source_commit: item
            .get("lastMergeSourceCommit")
            .and_then(|commit| opt_s(commit, "commitId"))
            .unwrap_or_default(),
        auto_complete: item
            .get("autoCompleteSetBy")
            .filter(|value| !value.is_null())
            .and_then(|set_by| {
                let id = opt_s(set_by, "id").unwrap_or_default();
                if id.trim().eq_ignore_ascii_case(EMPTY_IDENTITY_ID) {
                    return None;
                }
                let name = opt_s(set_by, "displayName")
                    .filter(|name| !name.trim().is_empty())
                    .or_else(|| opt_s(set_by, "uniqueName"))
                    .unwrap_or_else(|| id.clone());
                if id.trim().is_empty() && name.trim().is_empty() {
                    return None;
                }
                let options = item.get("completionOptions");
                Some(PrAutoComplete {
                    set_by: name,
                    merge_strategy: options
                        .and_then(|options| opt_s(options, "mergeStrategy"))
                        .unwrap_or_default(),
                    delete_source_branch: options
                        .and_then(|options| options.get("deleteSourceBranch"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                })
            }),
    })
}

fn parse_current_user_id(value: &Value) -> Option<String> {
    value
        .get("authenticatedUser")
        .and_then(|user| opt_s(user, "id"))
        .filter(|id| !id.trim().is_empty())
}

fn parse_commits(value: &Value) -> Vec<PrCommit> {
    array_items(value)
        .iter()
        .filter_map(|item| {
            let id = opt_s(item, "commitId").filter(|id| !id.is_empty())?;
            let author = item.get("author").unwrap_or(&Value::Null);
            Some(PrCommit {
                id,
                message: opt_s(item, "comment").unwrap_or_default(),
                author_name: opt_s(author, "name").unwrap_or_default(),
                author_email: opt_s(author, "email").unwrap_or_default(),
                authored: opt_s(author, "date").unwrap_or_default(),
            })
        })
        .collect()
}

fn parse_iterations(value: &Value) -> Vec<PrIteration> {
    let mut out: Vec<PrIteration> = array_items(value)
        .iter()
        .filter_map(|item| {
            let id = as_i64(item.get("id"))?;
            let commit = |key: &str| {
                item.get(key)
                    .and_then(|commit| opt_s(commit, "commitId"))
                    .unwrap_or_default()
            };
            Some(PrIteration {
                id: id as i32,
                source_commit: commit("sourceRefCommit"),
                target_commit: commit("targetRefCommit"),
                common_commit: commit("commonRefCommit"),
                created: s(item, "createdDate"),
            })
        })
        .collect();
    out.sort_by_key(|iteration| iteration.id);
    out
}

fn parse_changes(value: &Value) -> Vec<PrChange> {
    let entries = value
        .get("changeEntries")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_else(|| array_items(value));
    let mut out = Vec::new();
    for entry in entries {
        let item = entry.get("item").unwrap_or(&Value::Null);
        let original_path = opt_s(entry, "originalPath")
            .filter(|path| !path.is_empty())
            .or_else(|| opt_s(item, "originalPath").filter(|path| !path.is_empty()));
        let mut path = s(item, "path");
        if path.is_empty() {
            path = original_path.clone().unwrap_or_default();
        }
        if path.is_empty() {
            continue;
        }
        out.push(PrChange {
            path,
            original_path,
            change_type: s(entry, "changeType"),
            object_id: opt_s(item, "objectId").filter(|id| !id.is_empty()),
            is_folder: item
                .get("isFolder")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            is_binary: item.get("isBinary").and_then(Value::as_bool),
        });
    }
    out
}

/// Turn one bounded Items response into raster bytes. Azure DevOps normally streams the blob, but
/// some proxies or configured repositories wrap it in a GitItem JSON object with base64 `content`.
/// Non-image content types and bodies are rejected before they reach the image cache.
fn parse_image_body(
    path: &str,
    content_type: &str,
    body: &[u8],
    truncated: bool,
) -> Result<diff::ImageFetch, AzRestError> {
    if truncated {
        return Err(AzRestError::Command(format!(
            "{path} is larger than {} and was not loaded.",
            diff::human_size(diff::MAX_IMAGE_BYTES)
        )));
    }
    if body.is_empty() {
        return Ok(diff::ImageFetch::Missing);
    }
    let first_content = body.iter().position(|byte| !byte.is_ascii_whitespace());
    let starts_with_json = first_content
        .map(|index| body[index] == b'{')
        .unwrap_or(false);
    if content_type.contains("application/json") || starts_with_json {
        match serde_json::from_slice::<Value>(body) {
            Ok(value) => {
                if value
                    .get("isFolder")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || value
                        .get("gitObjectType")
                        .and_then(Value::as_str)
                        .is_some_and(|kind| kind.eq_ignore_ascii_case("tree"))
                {
                    return Ok(diff::ImageFetch::Missing);
                }
                return match value.get("content") {
                    Some(Value::String(content)) => {
                        let decoded = STANDARD
                            .decode(content.trim())
                            .or_else(|_| URL_SAFE.decode(content.trim()))
                            .map_err(|err| {
                                AzRestError::Malformed(format!(
                                    "the image content for {path} was not valid base64: {err}"
                                ))
                            })?;
                        if decoded.len() > diff::MAX_IMAGE_BYTES {
                            return Err(AzRestError::Command(format!(
                                "{path} is larger than {} and was not loaded.",
                                diff::human_size(diff::MAX_IMAGE_BYTES)
                            )));
                        }
                        if !diff::looks_like_image(&decoded) {
                            return Err(AzRestError::Command(format!(
                                "Azure DevOps returned data that is not a supported raster image for {path}."
                            )));
                        }
                        Ok(diff::ImageFetch::Bytes(diff::ImageBytes {
                            bytes: decoded,
                            content_type: None,
                        }))
                    }
                    Some(Value::Null) | None => Ok(diff::ImageFetch::Missing),
                    Some(_) => Err(AzRestError::Malformed(format!(
                        "the image content for {path} was not text"
                    ))),
                };
            }
            Err(err) if content_type.contains("application/json") => {
                return Err(AzRestError::Malformed(format!(
                    "invalid image content from {path}: {err}"
                )));
            }
            // A binary blob whose first byte happens to be `{` is not JSON; fall through.
            Err(_) => {}
        }
    }
    if !content_type.is_empty()
        && !content_type.starts_with("image/")
        && !content_type.contains("application/octet-stream")
    {
        return Err(AzRestError::Command(format!(
            "Azure DevOps returned {content_type} instead of image data for {path}."
        )));
    }
    if !diff::looks_like_image(body) {
        return Err(AzRestError::Command(format!(
            "The response for {path} is not a supported raster image."
        )));
    }
    Ok(diff::ImageFetch::Bytes(diff::ImageBytes {
        bytes: body.to_vec(),
        content_type: Some(content_type.to_string()).filter(|value| !value.is_empty()),
    }))
}

fn parse_file_content(value: &Value, path: &str) -> FileContent {
    if value
        .get("isFolder")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || value
            .get("gitObjectType")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind.eq_ignore_ascii_case("tree"))
    {
        return FileContent {
            missing: true,
            note: Some("This path is a folder, not a file.".into()),
            ..FileContent::default()
        };
    }
    if value
        .get("isBinary")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return FileContent::binary();
    }
    match value.get("content") {
        Some(Value::String(content)) => diff::content_from_text(path, content.clone()),
        Some(Value::Null) | None => FileContent {
            missing: true,
            note: Some("File content is unavailable at this version.".into()),
            ..FileContent::default()
        },
        Some(other) => diff::content_from_text(path, other.to_string()),
    }
}

fn vote_body(vote: i32, is_reapprove: bool) -> Result<Value, AzRestError> {
    if !matches!(vote, 10 | 5 | -5 | -10 | 0) {
        return Err(AzRestError::Command(format!(
            "A pull-request vote must be 10, 5, -5, -10 or 0, not {vote}."
        )));
    }
    if is_reapprove && !matches!(vote, 10 | 5) {
        return Err(AzRestError::Command(
            "Reapproval only applies to an approval vote.".into(),
        ));
    }
    if is_reapprove {
        Ok(json!({ "vote": vote, "isReapprove": true }))
    } else {
        Ok(json!({ "vote": vote }))
    }
}

fn pull_request_url(pr: &PullRequest) -> String {
    project_api(
        &pr.org_url,
        &pr.project,
        &format!(
            "git/repositories/{}/pullRequests/{}?api-version=7.1",
            encode_component(&pr.repo),
            pr.id
        ),
    )
}

fn thread_comment_url(
    org_url: &str,
    project: &str,
    repository: &str,
    pull_request_id: i64,
    thread_id: i64,
    comment_id: i64,
) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "git/repositories/{}/pullRequests/{pull_request_id}/threads/{thread_id}/comments/{comment_id}?api-version=7.1",
            encode_component(repository)
        ),
    )
}

fn create_pull_request_url(org_url: &str, project: &str, repository: &str) -> String {
    project_api(
        org_url,
        project,
        &format!(
            "git/repositories/{}/pullRequests?api-version=7.1",
            encode_component(repository)
        ),
    )
}

fn create_pull_request_request(
    org_url: &str,
    project: &str,
    repository: &str,
    request: NewPullRequest<'_>,
) -> Result<(Method, String, Value), AzRestError> {
    Ok((
        Method::POST,
        create_pull_request_url(org_url, project, repository),
        create_pull_request_body(request)?,
    ))
}

/// Normalize a branch the form may receive as either `main` or `refs/heads/main`.
fn branch_ref(value: &str) -> Option<String> {
    let name = strip_ref(value.trim()).trim().to_string();
    if name.is_empty() {
        None
    } else {
        Some(format!("refs/heads/{name}"))
    }
}

fn create_pull_request_body(request: NewPullRequest<'_>) -> Result<Value, AzRestError> {
    let source = branch_ref(request.source).ok_or_else(|| {
        AzRestError::Command("Choose a source branch for the pull request.".into())
    })?;
    let target = branch_ref(request.target).ok_or_else(|| {
        AzRestError::Command("Choose a target branch for the pull request.".into())
    })?;
    if source.chars().count() > 1_024 || target.chars().count() > 1_024 {
        return Err(AzRestError::Command(
            "A branch name is limited to 1,024 characters.".into(),
        ));
    }
    if source.eq_ignore_ascii_case(&target) {
        return Err(AzRestError::Command(
            "The source and target branches must be different.".into(),
        ));
    }
    let title = request.title.trim();
    if title.is_empty() {
        return Err(AzRestError::Command(
            "A pull-request title cannot be empty.".into(),
        ));
    }
    if title.chars().count() > 4_000 {
        return Err(AzRestError::Command(
            "The pull-request title is limited to 4,000 characters.".into(),
        ));
    }
    if request.description.chars().count() > 100_000 {
        return Err(AzRestError::Command(
            "The pull-request description is limited to 100,000 characters.".into(),
        ));
    }
    let mut body = json!({
        "sourceRefName": source,
        "targetRefName": target,
        "title": title,
        "description": request.description,
        "isDraft": request.draft,
    });
    let reviewers = create_reviewers(&request.reviewers)?;
    if !reviewers.is_empty() {
        body["reviewers"] = Value::Array(reviewers);
    }
    Ok(body)
}

/// Azure DevOps caps a pull request at 50 reviewers. The form is expected to stay well below that;
/// the REST body still enforces it so a malformed form can never become a write.
const MAX_CREATE_REVIEWERS: usize = crate::model::MAX_PR_REVIEWERS;

/// The `reviewers` array for a creation request: trimmed, deduplicated by identity id, in the
/// order the form selected them. Blank ids are rejected instead of silently dropped.
fn create_reviewers(reviewers: &[IdentityRef]) -> Result<Vec<Value>, AzRestError> {
    let mut out: Vec<Value> = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for reviewer in reviewers {
        let id = reviewer.id.trim();
        if id.is_empty() {
            return Err(AzRestError::Command(
                "Every selected reviewer needs an Azure DevOps identity id.".into(),
            ));
        }
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        out.push(json!({ "id": id }));
    }
    if out.len() > MAX_CREATE_REVIEWERS {
        return Err(AzRestError::Command(format!(
            "A pull request can have at most {MAX_CREATE_REVIEWERS} reviewers."
        )));
    }
    Ok(out)
}

fn reviewer_url(pr: &PullRequest, identity_id: &str) -> String {
    project_api(
        &pr.org_url,
        &pr.project,
        &format!(
            "git/repositories/{}/pullRequests/{}/reviewers/{}?api-version=7.1",
            encode_component(&pr.repo),
            pr.id,
            encode_component(identity_id)
        ),
    )
}

fn identity_search_url(org_url: &str, query: &str) -> String {
    let org = org_name_from_url(org_url);
    format!(
        "https://vssps.dev.azure.com/{}/_apis/identities?searchFilter=General&filterValue={}&queryMembership=None&api-version=7.1",
        encode_component(&org),
        encode_component(query)
    )
}

fn graph_descriptor_url(org_url: &str, storage_key: &str) -> String {
    let org = org_name_from_url(org_url);
    format!(
        "https://vssps.dev.azure.com/{}/_apis/graph/descriptors/{}?api-version=7.1",
        encode_component(&org),
        encode_component(storage_key)
    )
}

fn graph_memberships_url(org_url: &str, descriptor: &str) -> String {
    let org = org_name_from_url(org_url);
    format!(
        "https://vssps.dev.azure.com/{}/_apis/graph/Memberships/{}?direction=Down&depth=1&api-version=7.1-preview.1",
        encode_component(&org),
        encode_component(descriptor)
    )
}

fn graph_subject_lookup_url(org_url: &str) -> String {
    let org = org_name_from_url(org_url);
    format!(
        "https://vssps.dev.azure.com/{}/_apis/graph/subjectlookup?api-version=7.1-preview.1",
        encode_component(&org)
    )
}

#[derive(Clone, Debug, Default)]
struct GraphSubjectSummary {
    id: String,
    display_name: String,
    unique_name: String,
    mail: String,
    subject_kind: String,
}

fn parse_graph_descriptor(value: &Value) -> Option<String> {
    let descriptor = match value {
        Value::String(text) => text.trim().to_string(),
        _ => opt_s(value, "value").unwrap_or_default().trim().to_string(),
    };
    (!descriptor.is_empty()).then_some(descriptor)
}

fn parse_membership_member_descriptors(value: &Value) -> Result<Vec<String>, AzRestError> {
    let rows = value
        .get("value")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            AzRestError::Malformed("reviewer group membership data was unexpected.".into())
        })?;
    let mut out = Vec::new();
    for row in rows {
        let Some(descriptor) = opt_s(row, "memberDescriptor") else {
            continue;
        };
        let descriptor = descriptor.trim();
        if descriptor.is_empty() || out.iter().any(|existing| existing == descriptor) {
            continue;
        }
        if out.len() >= MAX_GROUP_MEMBER_DESCRIPTORS {
            break;
        }
        out.push(descriptor.to_string());
    }
    Ok(out)
}

fn parse_subject_lookup(
    value: &Value,
) -> Result<HashMap<String, GraphSubjectSummary>, AzRestError> {
    let map = value
        .get("value")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            AzRestError::Malformed("reviewer group member data was unexpected.".into())
        })?;
    let mut out = HashMap::new();
    for (descriptor, item) in map {
        if !item.is_object() {
            continue;
        }
        let subject_kind = opt_s(item, "subjectKind").unwrap_or_default();
        let display_name = opt_s(item, "displayName").unwrap_or_default();
        let mail = opt_s(item, "mailAddress").unwrap_or_default();
        let unique_name = opt_s(item, "principalName")
            .filter(|name| !name.trim().is_empty())
            .or_else(|| (!mail.trim().is_empty()).then(|| mail.clone()))
            .unwrap_or_default();
        out.insert(
            descriptor.clone(),
            GraphSubjectSummary {
                id: opt_s(item, "originId").unwrap_or_default(),
                display_name,
                unique_name,
                mail,
                subject_kind,
            },
        );
    }
    Ok(out)
}

/// Map Graph request failures to concise user-facing errors instead of raw URLs and bodies.
fn concise_group_error(err: AzRestError, action: &str) -> AzRestError {
    match err {
        AzRestError::Http { status, .. } => match status {
            401 => AzRestError::Command(format!(
                "Azure DevOps rejected the credential while trying to {action}."
            )),
            403 => AzRestError::Command(format!(
                "Azure DevOps did not allow the credential to {action}. Check the Graph (Read) and Identity (Read) scopes."
            )),
            404 => AzRestError::Command(format!(
                "Azure DevOps could not find the reviewer group while trying to {action}."
            )),
            _ => AzRestError::Command(format!("Azure DevOps could not {action} (HTTP {status}).")),
        },
        AzRestError::Malformed(_) => AzRestError::Malformed(format!(
            "graph data was unexpected while trying to {action}."
        )),
        other => other,
    }
}

fn abandon_body() -> Value {
    json!({ "status": "abandoned" })
}

fn reactivate_body() -> Value {
    json!({ "status": "active" })
}

fn auto_complete_body(
    identity_id: &str,
    strategy: MergeStrategy,
    delete_source_branch: bool,
) -> Result<Value, AzRestError> {
    let identity_id = identity_id.trim();
    if identity_id.is_empty() {
        return Err(AzRestError::Command(
            "The signed-in user id is unavailable, so auto-complete was not set.".into(),
        ));
    }
    Ok(json!({
        "autoCompleteSetBy": { "id": identity_id },
        "completionOptions": {
            "mergeStrategy": strategy.api_value(),
            "deleteSourceBranch": delete_source_branch,
        }
    }))
}

/// Identity GUID Azure DevOps treats as "unset" when clearing `autoCompleteSetBy`.
const EMPTY_IDENTITY_ID: &str = "00000000-0000-0000-0000-000000000000";

fn cancel_auto_complete_body() -> Value {
    json!({ "autoCompleteSetBy": { "id": EMPTY_IDENTITY_ID } })
}

fn draft_body(draft: bool) -> Value {
    json!({ "isDraft": draft })
}

fn change_pull_request_target_request(
    pr: &PullRequest,
    target: &str,
) -> Result<(Method, String, Value), AzRestError> {
    let body = change_target_body(target)?;
    let name = strip_ref(target.trim());
    let name = name.trim();
    let current = strip_ref(pr.target.trim());
    let current = current.trim();
    if name.eq_ignore_ascii_case(current) {
        return Err(AzRestError::Command(
            "The target branch is already set to this branch.".into(),
        ));
    }
    let source = strip_ref(pr.source.trim());
    let source = source.trim();
    if name.eq_ignore_ascii_case(source) {
        return Err(AzRestError::Command(
            "The target branch must be different from the source branch.".into(),
        ));
    }
    Ok((Method::PATCH, pull_request_url(pr), body))
}

/// `targetRefName` is the only pull-request property Azure DevOps accepts for retargeting
/// (when the PR retargeting feature is enabled). Send nothing else so the PATCH cannot clobber
/// unrelated fields such as title, description or completion options.
fn change_target_body(target: &str) -> Result<Value, AzRestError> {
    let name = strip_ref(target.trim());
    let name = name.trim();
    if name.is_empty() {
        return Err(AzRestError::Command(
            "Choose a target branch for the pull request.".into(),
        ));
    }
    if name.chars().count() > 1_024 {
        return Err(AzRestError::Command(
            "A branch name is limited to 1,024 characters.".into(),
        ));
    }
    Ok(json!({ "targetRefName": format!("refs/heads/{name}") }))
}

fn edit_pull_request_body(title: &str, description: &str) -> Result<Value, AzRestError> {
    let title = title.trim();
    if title.is_empty() {
        return Err(AzRestError::Command(
            "A pull-request title cannot be empty.".into(),
        ));
    }
    if title.chars().count() > 4_000 {
        return Err(AzRestError::Command(
            "The pull-request title is limited to 4,000 characters.".into(),
        ));
    }
    if description.chars().count() > 100_000 {
        return Err(AzRestError::Command(
            "The pull-request description is limited to 100,000 characters.".into(),
        ));
    }
    Ok(json!({ "title": title, "description": description }))
}

fn reviewer_body(identity_id: &str) -> Result<Value, AzRestError> {
    let identity_id = identity_id.trim();
    if identity_id.is_empty() {
        return Err(AzRestError::Command(
            "Choose a reviewer with an Azure DevOps identity id.".into(),
        ));
    }
    Ok(json!({ "id": identity_id }))
}

fn parse_identities(value: &Value) -> Vec<IdentityRef> {
    let mut out = Vec::new();
    for item in array_items(value) {
        let id = opt_s(item, "id").unwrap_or_default();
        if id.trim().is_empty() || out.iter().any(|identity: &IdentityRef| identity.id == id) {
            continue;
        }
        let account = item
            .get("properties")
            .and_then(|properties| properties.get("Account"))
            .and_then(|account| account.get("$value"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let unique_name = opt_s(item, "uniqueName")
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(account);
        out.push(IdentityRef {
            id,
            display_name: opt_s(item, "displayName").unwrap_or_default(),
            unique_name,
        });
    }
    out.sort_by(|a, b| {
        a.display_name
            .to_ascii_lowercase()
            .cmp(&b.display_name.to_ascii_lowercase())
            .then_with(|| a.unique_name.cmp(&b.unique_name))
    });
    out
}

fn completion_body(
    last_merge_source_commit: &str,
    strategy: MergeStrategy,
    delete_source_branch: bool,
    bypass_policy: bool,
    bypass_reason: Option<&str>,
) -> Result<Value, AzRestError> {
    let commit = last_merge_source_commit.trim();
    if commit.is_empty() {
        return Err(AzRestError::Command(
            "The pull request has no source commit. Refresh it and try again.".into(),
        ));
    }
    let mut options = json!({
        "mergeStrategy": strategy.api_value(),
        "deleteSourceBranch": delete_source_branch,
    });
    if bypass_policy {
        options["bypassPolicy"] = json!(true);
        if let Some(reason) = bypass_reason
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
        {
            options["bypassReason"] = json!(reason);
        }
    }
    Ok(json!({
        "status": "completed",
        "lastMergeSourceCommit": { "commitId": commit },
        "completionOptions": options,
    }))
}

fn parse_pipelines(value: &Value, org_url: &str, project: &str) -> Vec<Pipeline> {
    let org_name = org_name_from_url(org_url);
    let mut out = Vec::new();
    for item in array_items(value) {
        let Some(id) = as_i64(item.get("id")) else {
            continue;
        };
        let name = s(item, "name");
        if name.is_empty() {
            continue;
        }
        let folder = s(item, "path");
        let queue_status = PipelineQueueStatus::from_api(&s(item, "queueStatus"));
        let paused = queue_status == Some(PipelineQueueStatus::Paused);
        let disabled = matches!(
            queue_status,
            Some(PipelineQueueStatus::Paused | PipelineQueueStatus::Disabled)
        );
        out.push(Pipeline {
            org_url: org_url.to_string(),
            org_name: org_name.clone(),
            project: project.to_string(),
            id,
            name,
            folder: folder.trim_start_matches('\\').to_string(),
            web_url: pipeline_web_url(org_url, project, id),
            disabled,
            paused,
        });
    }
    out.sort_by_key(|pipeline| pipeline.name.to_ascii_lowercase());
    out
}

fn parse_runs(value: &Value, org_url: &str, project: &str) -> Vec<PipelineRun> {
    let org_name = org_name_from_url(org_url);
    array_items(value)
        .iter()
        .map(|item| parse_run_value(item, org_url, &org_name, project))
        .collect()
}

fn parse_run_value(item: &Value, org_url: &str, org_name: &str, project: &str) -> PipelineRun {
    let definition = item.get("definition").unwrap_or(&Value::Null);
    let id = as_i64(item.get("id")).unwrap_or(0);
    let source_branch = s(item, "sourceBranch");
    PipelineRun {
        org_url: org_url.to_string(),
        org_name: org_name.to_string(),
        project: project.to_string(),
        pipeline_id: as_i64(definition.get("id")).unwrap_or(0),
        pipeline_name: s(definition, "name"),
        id,
        build_number: s(item, "buildNumber"),
        status: s(item, "status"),
        result: s(item, "result"),
        queue_time: opt_s(item, "queueTime").unwrap_or_default(),
        start_time: opt_s(item, "startTime"),
        finish_time: opt_s(item, "finishTime"),
        source_branch: strip_ref(&source_branch),
        requested_by: item
            .get("requestedBy")
            .map(|user| s(user, "displayName"))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "—".into()),
        repo: item
            .get("repository")
            .map(|repository| s(repository, "name"))
            .filter(|name| !name.is_empty())
            .unwrap_or_default(),
        web_url: run_web_url(org_url, project, id),
        parameters: parse_run_parameters(item),
        pr_id: parse_run_pr_id(item, &source_branch),
        build_uri: opt_s(item, "uri").unwrap_or_default(),
    }
}

/// Extract the pull-request id from a build. PR validation and PR-trigger runs carry it in
/// `triggerInfo["pr.number"]` (sometimes `pr.id`), while their source ref is also
/// `refs/pull/{id}/merge` or `head`.
fn parse_run_pr_id(item: &Value, source_branch: &str) -> Option<i64> {
    if let Some(info) = item.get("triggerInfo").and_then(Value::as_object) {
        for key in ["pr.number", "pr.id"] {
            if let Some(id) = info.get(key).and_then(positive_i64_value) {
                return Some(id);
            }
        }
    }
    crate::model::pull_request_id_from_ref(source_branch)
}

fn positive_i64_value(value: &Value) -> Option<i64> {
    let id = match value {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }?;
    (id > 0).then_some(id)
}

const MAX_RUN_PARAMETERS: usize = 100;
const MAX_RUN_PARAMETER_VALUE_CHARS: usize = 2_000;

/// Parse the parameters recorded on an Azure DevOps build. `parameters` is normally a JSON string
/// holding an object, while `templateParameters` is an object of template-expression values.
/// Explicit runtime parameters win over duplicate template keys.
fn parse_run_parameters(item: &Value) -> Vec<RunParameter> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(parameters) = item.get("parameters") {
        append_run_parameters(parameters, &mut out, &mut seen);
    }
    if let Some(template) = item.get("templateParameters") {
        append_run_parameters(template, &mut out, &mut seen);
    }
    out
}

fn append_run_parameters(value: &Value, out: &mut Vec<RunParameter>, seen: &mut HashSet<String>) {
    if out.len() >= MAX_RUN_PARAMETERS {
        return;
    }
    match value {
        Value::Null => {}
        Value::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return;
            }
            match serde_json::from_str::<Value>(trimmed) {
                Ok(parsed @ Value::Object(_)) => append_run_parameter_map(&parsed, out, seen),
                Ok(parsed) => push_run_parameter(
                    "parameters",
                    &format_run_parameter_value(&parsed),
                    out,
                    seen,
                ),
                Err(_) => push_run_parameter("parameters", trimmed, out, seen),
            }
        }
        Value::Object(_) => append_run_parameter_map(value, out, seen),
        other => push_run_parameter("parameters", &format_run_parameter_value(other), out, seen),
    }
}

fn append_run_parameter_map(
    value: &Value,
    out: &mut Vec<RunParameter>,
    seen: &mut HashSet<String>,
) {
    let Some(map) = value.as_object() else {
        return;
    };
    for (name, raw) in map {
        if out.len() >= MAX_RUN_PARAMETERS {
            break;
        }
        push_run_parameter(name, &format_run_parameter_value(raw), out, seen);
    }
}

fn push_run_parameter(
    name: &str,
    value: &str,
    out: &mut Vec<RunParameter>,
    seen: &mut HashSet<String>,
) {
    if out.len() >= MAX_RUN_PARAMETERS {
        return;
    }
    let name = name.trim();
    if name.is_empty() || !seen.insert(name.to_string()) {
        return;
    }
    out.push(RunParameter {
        name: name.to_string(),
        value: clip_run_parameter_value(value),
    });
}

fn format_run_parameter_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".into(),
        other => serde_json::to_string(other).unwrap_or_else(|_| other.to_string()),
    }
}

fn clip_run_parameter_value(value: &str) -> String {
    if value.chars().count() <= MAX_RUN_PARAMETER_VALUE_CHARS {
        return value.to_string();
    }
    let mut clipped: String = value.chars().take(MAX_RUN_PARAMETER_VALUE_CHARS).collect();
    clipped.push('…');
    clipped
}

fn parse_timeline(value: &Value) -> Vec<TimelineRecord> {
    let mut records = Vec::new();
    let timeline_items = value
        .get("records")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_else(|| array_items(value));
    for (index, item) in timeline_items.iter().enumerate() {
        let record_id = s(item, "id");
        if record_id.is_empty() {
            continue;
        }
        let parent = opt_s(item, "parentId").filter(|parent| !parent.is_empty());
        let order = item
            .get("order")
            .and_then(Value::as_f64)
            .unwrap_or(index as f64);
        records.push(TimelineRecord {
            id: record_id,
            parent,
            kind: s(item, "type"),
            name: s(item, "name"),
            state: s(item, "state"),
            result: s(item, "result"),
            start_time: opt_s(item, "startTime"),
            finish_time: opt_s(item, "finishTime"),
            log_id: item.get("log").and_then(|log| as_i64(log.get("id"))),
            order,
            depth: 0,
        });
    }
    order_timeline(records)
}

fn parse_log_lines(value: &Value) -> Vec<String> {
    parse_log_lines_capped(value, MAX_LOG_LINES)
}

fn parse_log_lines_capped(value: &Value, max: usize) -> Vec<String> {
    let mut lines: Vec<String> = value
        .get("value")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|row| match row {
                    Value::String(line) => line.clone(),
                    other => other.to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    if lines.len() > max {
        lines = lines.split_off(lines.len() - max);
        lines.insert(0, "… earlier lines omitted …".into());
    }
    lines
}

fn parse_approval_identity(value: Option<&Value>) -> ApprovalIdentity {
    let Some(value) = value.filter(|value| value.is_object()) else {
        return ApprovalIdentity::default();
    };
    let display_name = s(value, "displayName");
    let unique_name = s(value, "uniqueName");
    let id = s(value, "id");
    ApprovalIdentity {
        id: truncate(id.trim(), 200),
        display_name: truncate(display_name.trim(), 200),
        unique_name: truncate(unique_name.trim(), 260),
    }
}

fn parse_pending_approvals(value: &Value) -> Vec<PipelineApproval> {
    let mut out = Vec::new();
    for item in array_items(value).iter().take(MAX_PENDING_APPROVALS) {
        let id = opt_s(item, "id")
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty());
        let Some(id) = id else {
            continue;
        };
        let approval_type = match item.get("approvalType") {
            Some(Value::String(text)) => text.trim().to_string(),
            Some(Value::Number(number)) => number.to_string(),
            _ => String::new(),
        };
        let mut steps = Vec::new();
        let mut comments = Vec::new();
        if let Some(raw_steps) = item.get("steps").and_then(Value::as_array) {
            for step in raw_steps.iter().take(MAX_APPROVAL_STEPS) {
                let assigned = parse_approval_identity(step.get("assignedApprover"));
                let actual = parse_approval_identity(step.get("actualApprover"));
                let comment = opt_s(step, "comment")
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if !comment.is_empty() && comments.len() < MAX_APPROVAL_COMMENTS {
                    comments.push(truncate(&comment, 2_000));
                }
                if let Some(history) = step.get("history").and_then(Value::as_array) {
                    for entry in history.iter().take(MAX_APPROVAL_COMMENTS) {
                        let comment = opt_s(entry, "comment")
                            .unwrap_or_default()
                            .trim()
                            .to_string();
                        if !comment.is_empty() && comments.len() < MAX_APPROVAL_COMMENTS {
                            comments.push(truncate(&comment, 2_000));
                        }
                    }
                }
                steps.push(ApprovalStep {
                    assigned_approver: assigned,
                    actual_approver: (!actual.is_empty()).then_some(actual),
                    status: opt_s(step, "status").unwrap_or_default(),
                    comment: truncate(&comment, 2_000),
                    order: as_i64(step.get("order"))
                        .unwrap_or(0)
                        .clamp(0, i32::MAX as i64) as i32,
                    initiated_on: opt_s(step, "initiatedOn").unwrap_or_default(),
                    last_modified_on: opt_s(step, "lastModifiedOn").unwrap_or_default(),
                });
            }
        }
        if let Some(extra) = item.get("comments").and_then(Value::as_array) {
            for comment in extra.iter().take(MAX_APPROVAL_COMMENTS) {
                if let Some(comment) = comment.as_str().map(str::trim).filter(|c| !c.is_empty())
                    && comments.len() < MAX_APPROVAL_COMMENTS
                {
                    comments.push(truncate(comment, 2_000));
                }
            }
        }
        let blocked_approvers: Vec<ApprovalIdentity> = item
            .get("blockedApprovers")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .take(MAX_APPROVAL_STEPS)
                    .map(|row| parse_approval_identity(Some(row)))
                    .filter(|identity| !identity.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let build_id = as_i64(item.get("buildId"))
            .or_else(|| item.get("build").and_then(|build| as_i64(build.get("id"))));
        let pipeline_id = as_i64(item.get("pipelineId")).or_else(|| {
            item.get("pipeline")
                .and_then(|pipeline| as_i64(pipeline.get("id")))
        });
        out.push(PipelineApproval {
            id: truncate(&id, 200),
            status: opt_s(item, "status").unwrap_or_default(),
            approval_type,
            instructions: truncate(
                opt_s(item, "instructions").unwrap_or_default().trim(),
                2_000,
            ),
            created_on: opt_s(item, "createdOn").unwrap_or_default(),
            last_modified_on: opt_s(item, "lastModifiedOn").unwrap_or_default(),
            execution_order: opt_s(item, "executionOrder").unwrap_or_default(),
            min_required_approvers: as_i64(item.get("minRequiredApprovers"))
                .unwrap_or(0)
                .clamp(0, u32::MAX as i64) as u32,
            steps,
            comments,
            blocked_approvers,
            build_id,
            pipeline_id,
        });
    }
    out
}

/// Only server-provided http(s) URLs are usable for an artifact row; other schemes (for example
/// `vstfs://`) are ignored instead of being guessed or handed to the browser.
fn safe_artifact_url(value: Option<&Value>) -> String {
    let Some(url) = value.and_then(Value::as_str).map(str::trim) else {
        return String::new();
    };
    if url.is_empty() || url.chars().any(char::is_control) {
        return String::new();
    }
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        truncate(url, 2_000)
    } else {
        String::new()
    }
}

fn parse_artifacts(value: &Value) -> Vec<BuildArtifact> {
    let mut out = Vec::new();
    for item in array_items(value).iter().take(MAX_ARTIFACTS) {
        let resource = item.get("resource").unwrap_or(&Value::Null);
        let name = opt_s(item, "name")
            .or_else(|| opt_s(resource, "name"))
            .unwrap_or_default()
            .trim()
            .to_string();
        let artifact_type = opt_s(resource, "type")
            .or_else(|| opt_s(item, "type"))
            .unwrap_or_default()
            .trim()
            .to_string();
        let source = opt_s(item, "source").unwrap_or_default().trim().to_string();
        let open_url = safe_artifact_url(resource.get("url"));
        let download_url = safe_artifact_url(resource.get("downloadUrl"));
        if name.is_empty()
            && artifact_type.is_empty()
            && source.is_empty()
            && open_url.is_empty()
            && download_url.is_empty()
        {
            continue;
        }
        out.push(BuildArtifact {
            id: as_i64(item.get("id")).unwrap_or(0),
            name: truncate(&name, 300),
            artifact_type: truncate(&artifact_type, 120),
            source: truncate(&source, 300),
            download_url,
            open_url,
        });
    }
    out
}

fn outcome_bucket(outcome: &str) -> &'static str {
    let lower = outcome.trim().to_ascii_lowercase();
    match lower.as_str() {
        "passed" => "passed",
        "failed" | "error" => "failed",
        "notexecuted" | "skipped" | "blocked" | "notapplicable" => "skipped",
        _ => "other",
    }
}

fn add_outcome_bucket(buckets: &mut TestSummary, outcomes: &Value) {
    if let Some(map) = outcomes.as_object() {
        for (outcome, value) in map {
            let count = as_i64(Some(value))
                .or_else(|| value.get("count").and_then(|count| as_i64(Some(count))))
                .unwrap_or(0)
                .max(0) as i32;
            if count == 0 {
                continue;
            }
            match outcome_bucket(outcome) {
                "passed" => buckets.passed = buckets.passed.saturating_add(count),
                "failed" => buckets.failed = buckets.failed.saturating_add(count),
                "skipped" => buckets.skipped = buckets.skipped.saturating_add(count),
                _ => buckets.other = buckets.other.saturating_add(count),
            }
        }
    }
}

fn finish_test_summary(mut buckets: TestSummary, reported_total: i32) -> TestSummary {
    let counted = buckets
        .passed
        .saturating_add(buckets.failed)
        .saturating_add(buckets.skipped)
        .saturating_add(buckets.other);
    buckets.total = reported_total.max(counted).max(0);
    buckets.other = buckets
        .other
        .saturating_add(buckets.total.saturating_sub(counted));
    buckets
}

/// Parse `TestResultSummary` from the documented Resultsummarybybuild response. Returns `None`
/// when the payload has no aggregated analysis object at all.
fn parse_test_result_summary(value: &Value) -> Option<TestSummary> {
    let analysis = value.get("aggregatedResultsAnalysis")?.as_object()?;
    let mut buckets = TestSummary::default();
    if let Some(outcomes) = analysis.get("resultsByOutcome") {
        add_outcome_bucket(&mut buckets, outcomes);
    }
    let reported_total = analysis
        .get("totalTests")
        .and_then(|value| as_i64(Some(value)))
        .unwrap_or(0)
        .clamp(0, i32::MAX as i64) as i32;
    Some(finish_test_summary(buckets, reported_total))
}

/// Parse a bounded `TestRun[]` fallback summary. Prefers each run's `runStatistics`, then falls
/// back to total/passed/unanalyzed/notApplicable counts when statistics are absent.
fn parse_test_runs_summary(value: &Value) -> Option<TestSummary> {
    let runs = array_items(value);
    if runs.is_empty() {
        return None;
    }
    let mut buckets = TestSummary::default();
    let mut reported_total = 0i32;
    for run in runs.iter().take(MAX_TEST_RUNS) {
        let total = as_i64(run.get("totalTests"))
            .unwrap_or(0)
            .clamp(0, i32::MAX as i64) as i32;
        reported_total = reported_total.saturating_add(total);
        let statistics = run
            .get("runStatistics")
            .and_then(Value::as_array)
            .filter(|rows| !rows.is_empty());
        if let Some(stats) = statistics {
            for stat in stats {
                let outcome = opt_s(stat, "outcome").unwrap_or_default();
                let count = as_i64(stat.get("count"))
                    .unwrap_or(0)
                    .clamp(0, i32::MAX as i64) as i32;
                if count == 0 {
                    continue;
                }
                match outcome_bucket(&outcome) {
                    "passed" => buckets.passed = buckets.passed.saturating_add(count),
                    "failed" => buckets.failed = buckets.failed.saturating_add(count),
                    "skipped" => buckets.skipped = buckets.skipped.saturating_add(count),
                    _ => buckets.other = buckets.other.saturating_add(count),
                }
            }
        } else {
            let passed = as_i64(run.get("passedTests"))
                .unwrap_or(0)
                .clamp(0, i32::MAX as i64) as i32;
            let failed = as_i64(run.get("unanalyzedTests"))
                .unwrap_or(0)
                .clamp(0, i32::MAX as i64) as i32;
            let skipped = as_i64(run.get("notApplicableTests"))
                .unwrap_or(0)
                .clamp(0, i32::MAX as i64) as i32;
            buckets.passed = buckets.passed.saturating_add(passed.min(total));
            buckets.failed = buckets.failed.saturating_add(failed.min(total));
            buckets.skipped = buckets.skipped.saturating_add(skipped.min(total));
        }
    }
    Some(finish_test_summary(buckets, reported_total))
}

fn parse_policies(value: &Value) -> Vec<Policy> {
    let mut out = Vec::new();
    for item in array_items(value) {
        let config = item.get("configuration").unwrap_or(&Value::Null);
        let kind = config
            .get("type")
            .map(|kind| s(kind, "displayName"))
            .filter(|kind| !kind.is_empty())
            .unwrap_or_else(|| "Policy".into());
        let build = config
            .get("settings")
            .and_then(|settings| opt_s(settings, "displayName"))
            .filter(|name| !name.is_empty())
            .or_else(|| {
                item.get("context")
                    .and_then(|context| opt_s(context, "buildDefinitionName"))
                    .filter(|name| !name.is_empty())
            });
        let name = match (kind.to_ascii_lowercase().contains("build"), build) {
            (true, Some(build)) => format!("Build: {build}"),
            (_, Some(extra)) if !extra.eq_ignore_ascii_case(&kind) => {
                format!("{kind}: {extra}")
            }
            _ => kind.clone(),
        };
        let context = item.get("context").unwrap_or(&Value::Null);
        let build_id = as_i64(context.get("buildId"))
            .or_else(|| as_i64(context.get("buildRunId")))
            .or_else(|| as_i64(context.get("runId")))
            .or_else(|| {
                context
                    .get("build")
                    .and_then(|build| as_i64(build.get("id")))
            })
            .or_else(|| as_i64(item.get("buildId")));
        out.push(Policy {
            name,
            kind,
            status: s(item, "status"),
            blocking: config
                .get("isBlocking")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            detail: config
                .get("settings")
                .and_then(|settings| {
                    opt_s(settings, "filenamePatterns").or_else(|| opt_s(settings, "displayName"))
                })
                .unwrap_or_default(),
            evaluation_id: s(item, "evaluationId"),
            build_id,
        });
    }
    out.sort_by(|a, b| {
        b.blocking.cmp(&a.blocking).then_with(|| {
            b.failed().cmp(&a.failed()).then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
        })
    });
    out
}

/// Build the JSON body for `POST /_apis/build/builds`.
///
/// YAML runtime parameters belong in `templateParameters` (an object of string values, matching
/// Azure DevOps' template-expression dictionary). The legacy `parameters` field is a stringified
/// object of queue-time variables and does not override `parameters:` declarations in YAML.
fn trigger_body(
    pipeline_id: i64,
    branch: &str,
    parameters: &[(String, String)],
) -> Result<Value, AzRestError> {
    let mut body = Map::new();
    body.insert("definition".into(), json!({ "id": pipeline_id }));

    let branch = strip_ref(branch.trim());
    if !branch.is_empty() {
        body.insert(
            "sourceBranch".into(),
            Value::String(format!("refs/heads/{branch}")),
        );
    }

    let mut template_parameters = Map::new();
    for (name, value) in parameters {
        let name = name.trim();
        if name.is_empty() {
            return Err(AzRestError::Command(
                "Runtime parameters need a name before `=`.".into(),
            ));
        }
        template_parameters.insert(name.to_string(), Value::String(value.clone()));
    }
    if !template_parameters.is_empty() {
        body.insert(
            "templateParameters".into(),
            Value::Object(template_parameters),
        );
    }
    Ok(Value::Object(body))
}

/// Resolve a build definition's YAML file from its repository metadata, returning
/// `(repository, yaml path, default branch)`. Designer definitions have no `yamlFilename` and
/// return `None`.
fn pipeline_yaml_git_source(definition: &Value) -> Option<(String, String, String)> {
    let process = definition.get("process");
    let path = process
        .and_then(|value| value.get("yamlFilename"))
        .and_then(Value::as_str)
        .or_else(|| definition.get("yamlFilename").and_then(Value::as_str))?
        .trim()
        .trim_start_matches(['/', '\\']);
    if path.is_empty() {
        return None;
    }
    let repository = definition.get("repository");
    let repository_name = repository
        .and_then(|value| value.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .or_else(|| {
            repository
                .and_then(|value| value.get("properties"))
                .and_then(|properties| properties.get("fullName"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(|full_name| {
                    full_name
                        .rsplit('/')
                        .next()
                        .unwrap_or(full_name)
                        .to_string()
                })
        })?;
    let branch = repository
        .and_then(|value| value.get("defaultBranch"))
        .and_then(Value::as_str)
        .map(strip_ref)
        .map(|branch| branch.trim().to_string())
        .filter(|branch| !branch.is_empty())
        .or_else(|| {
            repository
                .and_then(|value| value.get("properties"))
                .and_then(|properties| properties.get("defaultBranch"))
                .and_then(Value::as_str)
                .map(strip_ref)
                .map(|branch| branch.trim().to_string())
                .filter(|branch| !branch.is_empty())
        })
        .unwrap_or_else(|| "main".into());
    Some((repository_name, path.to_string(), branch))
}

/// Decode the `Yaml - Get` response. The REST contract returns JSON shaped as `{ "yaml": "..." }`;
/// older/proxied endpoints may return the YAML document directly, so accept both.
fn parse_pipeline_yaml_response(
    body: &[u8],
    content_type: &str,
    url: &str,
) -> Result<String, AzRestError> {
    let text = String::from_utf8(body.to_vec()).map_err(|_| {
        AzRestError::Malformed(format!("the YAML definition at {url} is not UTF-8"))
    })?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let content_type = content_type.to_ascii_lowercase();
    let looks_json = content_type.contains("json") || trimmed.starts_with('{');
    if looks_json {
        match serde_json::from_str::<Value>(trimmed) {
            Ok(Value::Object(mut map)) => {
                let yaml = map.remove("yaml").and_then(|value| match value {
                    Value::String(yaml) => Some(yaml),
                    _ => None,
                });
                return match yaml {
                    Some(yaml) => Ok(yaml.strip_prefix('\u{feff}').unwrap_or(&yaml).to_string()),
                    None => Err(AzRestError::Malformed(format!(
                        "the YAML definition response from {url} did not include a `yaml` field"
                    ))),
                };
            }
            Ok(_) if content_type.contains("json") => {
                return Err(AzRestError::Malformed(format!(
                    "the YAML definition response from {url} is not a JSON object"
                )));
            }
            Ok(_) => {}
            Err(err) if content_type.contains("json") => {
                return Err(AzRestError::Malformed(format!(
                    "invalid JSON from the YAML definition endpoint {url}: {err}"
                )));
            }
            Err(_) => {}
        }
    }
    Ok(text.to_string())
}

fn parse_token_response(value: &Value) -> Result<Token, AzRestError> {
    let access_token = value
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| {
            AzRestError::Malformed(
                "the Azure CLI access-token response did not include `accessToken`.".into(),
            )
        })?
        .to_string();
    let expires_at = token_expiry(value, &access_token)
        .unwrap_or_else(|| Utc::now() + chrono::Duration::minutes(30));
    Ok(Token {
        access_token,
        expires_at,
    })
}

fn token_expiry(value: &Value, access_token: &str) -> Option<DateTime<Utc>> {
    // The JWT's own `exp` claim is exact and timezone-free; prefer it over the CLI's local-time
    // `expiresOn` string.
    jwt_expiry(access_token)
        .or_else(|| value.get("expires_on").and_then(epoch_seconds))
        .or_else(|| value.get("expiresOn").and_then(epoch_seconds))
        .or_else(|| {
            value
                .get("expires_on")
                .and_then(Value::as_str)
                .and_then(parse_datetime)
        })
        .or_else(|| {
            value
                .get("expiresOn")
                .and_then(Value::as_str)
                .and_then(parse_datetime)
        })
}

fn jwt_expiry(token: &str) -> Option<DateTime<Utc>> {
    let payload = token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload)
        .or_else(|_| URL_SAFE.decode(payload))
        .ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let exp = value.get("exp")?.as_i64()?;
    DateTime::from_timestamp(exp, 0)
}

fn epoch_seconds(value: &Value) -> Option<DateTime<Utc>> {
    let secs = match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|seconds| seconds as i64))?,
        Value::String(text) if text.trim().chars().all(|c| c.is_ascii_digit()) => {
            text.trim().parse().ok()?
        }
        _ => return None,
    };
    DateTime::from_timestamp(secs, 0)
}

fn parse_datetime(value: &str) -> Option<DateTime<Utc>> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Ok(datetime) = DateTime::parse_from_rfc3339(value) {
        return Some(datetime.with_timezone(&Utc));
    }
    for format in [
        "%Y-%m-%d %H:%M:%S%.f %:z",
        "%Y-%m-%d %H:%M:%S %:z",
        "%Y-%m-%dT%H:%M:%S%.f%:z",
    ] {
        if let Ok(datetime) = DateTime::parse_from_str(value, format) {
            return Some(datetime.with_timezone(&Utc));
        }
    }
    for format in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(value, format) {
            // `az` reports `expiresOn` in local time without an offset.
            return Some(
                Local
                    .from_local_datetime(&naive)
                    .earliest()
                    .map(|datetime| datetime.with_timezone(&Utc))
                    .unwrap_or_else(|| DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc)),
            );
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Org;
    fn jwt(payload: &str) -> String {
        let encode = |part: &str| URL_SAFE_NO_PAD.encode(part);
        format!(
            "{}.{}.signature",
            encode(r#"{"alg":"none","typ":"JWT"}"#),
            encode(payload)
        )
    }
    fn assert_send_sync_clone<T: Send + Sync + Clone>() {}
    #[test]
    fn auth_methods_round_trip_and_do_not_leak_secrets_in_debug() {
        assert_eq!(AuthMethod::parse("pat"), AuthMethod::Pat);
        assert_eq!(AuthMethod::parse("azure_cli"), AuthMethod::AzureCli);
        assert_eq!(AuthMethod::parse("something-else"), AuthMethod::AzureCli);
        assert_eq!(AuthMethod::Pat.as_str(), "pat");
        assert!(format!("{:?}", Auth::Pat("secret".into())).contains("<redacted>"));
        assert!(!format!("{:?}", Auth::Pat("secret".into())).contains("secret"));
    }
    #[test]
    fn pat_uses_basic_auth_with_an_empty_username() {
        assert_eq!(Auth::Pat("abc".into()).header_value(), "Basic OmFiYw==");
        assert!(Auth::Pat("abc".into()).is_pat());
        assert_eq!(Auth::Bearer("abc".into()).header_value(), "Bearer abc");
        assert!(!Auth::Bearer("abc".into()).is_pat());
    }
    #[test]
    fn pat_authorization_never_needs_the_cli_and_reports_a_missing_token() {
        let config = AuthConfig {
            inner: Arc::new(Mutex::new(AuthInner {
                method: AuthMethod::Pat,
                program: None,
                pat: Some("abc".into()),
                token: None,
            })),
            refresh: Arc::new(Mutex::new(())),
        };
        let auth = config.authorization(false).expect("saved PAT");
        assert_eq!(auth.header_value(), "Basic OmFiYw==");

        config.set_pat(None);
        assert!(matches!(
            config.authorization(false),
            Err(AzRestError::PatMissing)
        ));
    }
    #[test]
    fn completed_pull_request_page_url_is_bounded() {
        let url = pull_requests_url(
            "https://dev.azure.com/contoso/",
            "Platform",
            "completed",
            100,
            200,
        );
        assert!(url.contains("git/pullrequests?searchCriteria.status=completed"));
        assert!(url.contains("$top=100"));
        assert!(url.contains("$skip=200"));
        assert!(url.contains("api-version=7.1"));
    }
    #[test]
    fn conflict_endpoints_use_the_preview_routes_and_encode_paths() {
        let list = pr_conflicts_url(
            "https://dev.azure.com/contoso/",
            "Platform",
            "Catalog",
            31915,
            0,
            1000,
        );
        assert_eq!(
            list,
            "https://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog/pullRequests/31915/conflicts?$skip=0&$top=1000&api-version=5.2-preview.1"
        );
        let patch = pr_conflict_url(
            "https://dev.azure.com/contoso/",
            "Platform",
            "Catalog",
            31915,
            77,
        );
        assert_eq!(
            patch,
            "https://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog/pullRequests/31915/conflicts/77?api-version=5.2-preview.1"
        );
        let blob = pr_conflict_blob_url(
            "https://dev.azure.com/contoso/",
            "Platform",
            "Catalog",
            "0123456789abcdef",
        );
        assert_eq!(
            blob,
            "https://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog/blobs/0123456789abcdef?api-version=5.2-preview.1"
        );
    }
    #[test]
    fn conflict_page_parser_and_paging_rule_are_bounded() {
        let array = json!([{ "conflictId": 1 }]);
        assert_eq!(parse_conflict_page(&array).unwrap().len(), 1);
        let wrapped = json!({ "value": [{ "conflictId": 2 }, { "conflictId": 3 }] });
        assert_eq!(parse_conflict_page(&wrapped).unwrap().len(), 2);
        assert!(parse_conflict_page(&Value::Null).unwrap().is_empty());
        assert!(matches!(
            parse_conflict_page(&json!({ "unexpected": true })),
            Err(AzRestError::Malformed(_))
        ));

        assert!(!conflict_page_finished(1000, 1000, 1000, 2000));
        assert!(
            conflict_page_finished(12, 1000, 1012, 2000),
            "short page ends"
        );
        assert!(
            conflict_page_finished(0, 1000, 1012, 2000),
            "empty page ends"
        );
        assert!(conflict_page_finished(1000, 1000, 2000, 2000), "cap ends");
    }
    #[test]
    fn repository_history_page_url_is_repository_scoped_and_bounded() {
        let url = repo_pull_requests_url(
            "https://dev.azure.com/contoso/",
            "Platform",
            "2f5b8a8e-6c2f-4a0e-9f6e-1b5a2c3d4e5f",
            "abandoned",
            100,
            200,
        );
        assert_eq!(
            url,
            "https://dev.azure.com/contoso/Platform/_apis/git/repositories/2f5b8a8e-6c2f-4a0e-9f6e-1b5a2c3d4e5f/pullrequests?searchCriteria.status=abandoned&$top=100&$skip=200&api-version=7.1"
        );
        let merged = repo_pull_requests_url(
            "https://dev.azure.com/contoso",
            "Platform",
            "2f5b8a8e",
            "completed",
            100,
            0,
        );
        assert!(merged.contains("searchCriteria.status=completed"));
        assert!(merged.contains("$skip=0"));
    }
    #[test]
    fn parses_a_project_wide_history_row_with_closed_date() {
        let value = json!([{
            "pullRequestId": 31842,
            "title": "feat: experimental checkout",
            "status": "abandoned",
            "creationDate": "2026-10-01T10:00:00.000Z",
            "closedDate": "2026-10-02T11:00:00.000Z",
            "lastUpdatedDate": "2026-10-02T11:00:00.000Z",
            "repository": { "name": "Catalog", "id": "repo-id" }
        }]);
        let prs = parse_pull_requests(&value, "https://dev.azure.com/contoso", "Platform");
        assert_eq!(prs.len(), 1);
        assert!(prs[0].is_abandoned());
        assert_eq!(prs[0].closed.as_deref(), Some("2026-10-02T11:00:00.000Z"));
        assert_eq!(prs[0].activity_time(), "2026-10-02T11:00:00.000Z");
    }
    #[test]
    fn az_rest_is_clone_and_send() {
        assert_send_sync_clone::<AzRest>();
    }
    #[test]
    fn api_urls_encode_projects_and_queries() {
        assert_eq!(
            org_api(
                "https://dev.azure.com/contoso/",
                "projects?$top=500&api-version=7.1"
            ),
            "https://dev.azure.com/contoso/_apis/projects?$top=500&api-version=7.1"
        );
        assert_eq!(
            project_api(
                "https://dev.azure.com/contoso",
                "My Project/Sub",
                "git/repositories?api-version=7.1"
            ),
            "https://dev.azure.com/contoso/My%20Project%2FSub/_apis/git/repositories?api-version=7.1"
        );

        let artifact = format!("vstfs:///CodeReview/CodeReviewId/{}/{}", "project-1", 42);
        let url = project_api(
            "https://dev.azure.com/contoso",
            "Platform",
            &format!(
                "policy/evaluations?artifactId={}&api-version=7.1-preview.1",
                encode_component(&artifact)
            ),
        );
        assert!(
            url.contains("artifactId=vstfs%3A%2F%2F%2FCodeReview%2FCodeReviewId%2Fproject-1%2F42")
        );
        assert!(url.ends_with("api-version=7.1-preview.1"));
    }
    #[test]
    fn parses_projects_from_rest() {
        let value = json!({
            "count": 2,
            "value": [
                {
                    "id": "p1",
                    "name": "Platform",
                    "description": "Core services",
                    "visibility": "private",
                    "lastUpdateTime": "2026-01-02T03:04:05.123Z"
                },
                {
                    "id": "p2",
                    "name": "zeta",
                    "description": "",
                    "visibility": "public"
                }
            ]
        });
        let projects = parse_projects(&value, "https://dev.azure.com/contoso/");
        assert_eq!(projects.len(), 2);
        assert_eq!(projects[0].name, "Platform");
        assert_eq!(projects[0].org_name, "contoso");
        assert_eq!(projects[0].id, "p1");
        assert_eq!(projects[0].visibility, "private");
        assert_eq!(
            projects[0].last_update.as_deref(),
            Some("2026-01-02T03:04:05.123Z")
        );
        assert_eq!(projects[1].name, "zeta");
        assert_eq!(projects[1].last_update, None);
    }
    #[test]
    fn parses_branches_and_excludes_tags() {
        let value = json!({
            "count": 6,
            "value": [
                { "name": "refs/heads/main" },
                { "name": "refs/heads/Zeta" },
                { "name": "refs/tags/v1.0.0" },
                { "name": "refs/heads/main" },
                { "name": "refs/heads/alpha" },
                { "name": "refs/heads/" }
            ]
        });
        assert_eq!(
            parse_branch_refs(&value),
            vec![
                ("alpha".to_string(), String::new()),
                ("main".to_string(), String::new()),
                ("Zeta".to_string(), String::new()),
            ]
        );
        assert_eq!(
            parse_branch_refs(&json!({ "value": [] })),
            Vec::<(String, String)>::new()
        );
    }
    #[test]
    fn branch_policy_url_and_parser_keep_enabled_repository_scopes() {
        let url = branch_policy_configurations_url(
            "https://dev.azure.com/contoso",
            "Platform",
            "repo-catalog",
        );
        assert_eq!(
            url,
            "https://dev.azure.com/contoso/Platform/_apis/policy/configurations?repositoryId=repo-catalog&api-version=7.1-preview.1"
        );
        let value = json!([
            {
                "isEnabled": true,
                "isDeleted": false,
                "isBlocking": true,
                "type": { "displayName": "Build" },
                "settings": {
                    "buildDefinitionId": 42,
                    "displayName": "Catalog CI",
                    "scope": [
                        { "refName": "refs/heads/main", "matchKind": "Exact", "repositoryId": "repo-catalog" },
                        { "refName": "refs/heads/rc/", "matchKind": "Prefix", "repositoryId": "repo-catalog" },
                        { "refName": "refs/heads/other", "matchKind": "Exact", "repositoryId": "repo-other" }
                    ]
                }
            },
            {
                "isEnabled": true,
                "isDeleted": false,
                "settings": { "scope": { "refName": "refs/heads/release/", "matchKind": "Prefix", "repositoryId": null } }
            },
            {
                "isEnabled": false,
                "isDeleted": false,
                "settings": { "scope": [{ "refName": "refs/heads/disabled", "matchKind": "Exact" }] }
            },
            {
                "isEnabled": true,
                "isDeleted": true,
                "settings": { "scope": [{ "refName": "refs/heads/deleted", "matchKind": "Exact" }] }
            },
            {
                "isEnabled": true,
                "settings": "{\"scope\":[{\"refName\":\"\",\"matchKind\":\"DefaultBranch\"}]}"
            }
        ]);
        let scopes = parse_branch_policy_scopes(&value, "repo-catalog");
        assert_eq!(scopes.len(), 4);
        assert_eq!(scopes[0].ref_name, "refs/heads/main");
        assert_eq!(scopes[0].policy_name, "Build: Catalog CI");
        assert_eq!(scopes[0].policy_kind, "Build");
        assert!(scopes[0].is_blocking);
        assert_eq!(scopes[1].ref_name, "refs/heads/rc/");
        assert_eq!(scopes[1].match_kind, "Prefix");
        assert!(scopes[2].repository_id.is_empty());
        assert_eq!(scopes[3].match_kind, "DefaultBranch");
        assert!(scopes[3].ref_name.is_empty());
    }
    #[test]
    fn repo_tree_url_encodes_scope_ref_and_kind() {
        let url = repo_tree_url(
            "https://dev.azure.com/contoso/",
            "Platform",
            "Catalog Repo",
            "/src",
            "feature/cache",
            RepoRefKind::Tag,
        );
        assert!(url.starts_with(
            "https://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog%20Repo/items?"
        ));
        assert!(url.contains("scopePath=%2Fsrc"));
        assert!(url.contains("recursionLevel=OneLevel"));
        assert!(url.contains("versionDescriptor.version=feature%2Fcache"));
        assert!(url.contains("versionDescriptor.versionType=tag"));
        assert!(url.ends_with("api-version=7.1"));

        let commit = repo_tree_url(
            "https://dev.azure.com/contoso",
            "Platform",
            "Catalog",
            "/",
            "213612f86b2919e08b3ea598b83ee16e321b6263",
            RepoRefKind::Commit,
        );
        assert!(
            commit.contains("versionDescriptor.version=213612f86b2919e08b3ea598b83ee16e321b6263")
        );
        assert!(commit.contains("versionDescriptor.versionType=commit"));
    }
    #[test]
    fn readme_picker_prefers_markdown_and_ignores_folders() {
        let entry = |path: &str, is_folder: bool| RepoTreeEntry {
            path: path.into(),
            name: path.rsplit('/').next().unwrap_or(path).into(),
            is_folder,
            object_id: None,
            size: None,
        };
        let entries = vec![
            entry("/README", false),
            entry("/readme.rst", false),
            entry("/README.md", false),
            entry("/docs", true),
            entry("/README2.txt", false),
        ];
        assert_eq!(readme_path(&entries).as_deref(), Some("/README.md"));

        let mixed = vec![entry("/docs/readme", false), entry("/readme.txt", false)];
        assert_eq!(readme_path(&mixed).as_deref(), Some("/readme.txt"));
        let none = vec![entry("/docs", true), entry("/Catalog.sln", false)];
        assert_eq!(readme_path(&none), None);
    }
    #[test]
    fn repo_readme_at_reads_the_supplied_path_and_reuses_the_readme_rules() {
        let urls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&urls);
        let long_text = "a".repeat(README_RENDER_CHARS + 5);
        let rest = AzRest::test_with_mock(move |_method, url, _body, _accept, _limit| {
            seen.lock().expect("url log").push(url.to_string());
            assert!(
                url.contains("$format=OctetStream") && !url.contains("includeContent=true"),
                "text reads use the raw octet-stream route: {url}"
            );
            if url.contains("path=%2Fdocs%2Freadme.txt") {
                Ok(MockReply {
                    status: 200,
                    content_type: "application/octet-stream".into(),
                    body: b"# Gateway\n".to_vec(),
                    truncated: false,
                })
            } else if url.contains("path=%2Ftruncated.md") {
                Ok(MockReply {
                    status: 200,
                    content_type: "application/octet-stream".into(),
                    body: long_text.clone().into_bytes(),
                    truncated: false,
                })
            } else if url.contains("path=%2Fmissing.md") {
                Ok(MockReply::status(404))
            } else if url.contains("path=%2Fbinary.md") {
                Ok(MockReply {
                    status: 200,
                    content_type: "application/octet-stream".into(),
                    body: b"bin\0ary".to_vec(),
                    truncated: false,
                })
            } else if url.contains("path=%2Fhuge.md") {
                Ok(MockReply {
                    status: 200,
                    content_type: "application/octet-stream".into(),
                    body: b"partial".to_vec(),
                    truncated: true,
                })
            } else {
                panic!("unexpected URL {url}")
            }
        });

        let readme = rest
            .repo_readme_at(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                "/docs/readme.txt",
                "refs/heads/main",
            )
            .expect("readme")
            .expect("some readme");
        assert_eq!(readme.path, "/docs/readme.txt");
        assert_eq!(readme.content, "# Gateway\n");
        assert!(!readme.truncated);
        {
            let urls = urls.lock().expect("url log");
            assert_eq!(urls.len(), 1);
            assert!(urls[0].contains("path=%2Fdocs%2Freadme.txt"));
            assert!(urls[0].contains("versionDescriptor.version=main"));
            assert!(urls[0].contains("versionDescriptor.versionType=branch"));
            assert!(urls[0].contains("$format=OctetStream"));
            assert!(!urls[0].contains("includeContent=true"));
        }

        let truncated = rest
            .repo_readme_at(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                "/truncated.md",
                "main",
            )
            .expect("truncated")
            .expect("some readme");
        assert!(truncated.truncated);
        assert_eq!(truncated.content.chars().count(), README_RENDER_CHARS);

        assert!(
            rest.repo_readme_at(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                "/missing.md",
                "main",
            )
            .expect("missing")
            .is_none()
        );
        let binary = rest
            .repo_readme_at(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                "/binary.md",
                "main",
            )
            .expect_err("binary README");
        assert!(binary.message().contains("looks binary"));
        let huge = rest
            .repo_readme_at(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                "/huge.md",
                "main",
            )
            .expect_err("oversized README");
        assert!(huge.message().contains("larger than"));
        assert!(
            rest.repo_readme_at(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                "/docs/readme.txt",
                "refs/heads/",
            )
            .expect("empty branch")
            .is_none()
        );
        assert_eq!(urls.lock().expect("url log").len(), 5);
    }
    #[test]
    fn pr_image_sides_keeps_both_per_side_errors_when_both_fail() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        let rest = AzRest::test_with_mock(move |_method, url, _body, _accept, _limit| {
            seen.lock().expect("request log").push(url.to_string());
            if url.contains("path=%2Fassets%2Fbase.png") {
                Ok(MockReply::status(500))
            } else if url.contains("path=%2Fassets%2Fsource.png") {
                Ok(MockReply::status(503))
            } else {
                panic!("unexpected image URL {url}")
            }
        });
        let change = PrChange {
            path: "/assets/source.png".into(),
            original_path: Some("/assets/base.png".into()),
            change_type: "edit".into(),
            ..PrChange::default()
        };
        let iteration = PrIteration {
            id: 7,
            source_commit: "source-sha".into(),
            target_commit: "target-sha".into(),
            common_commit: "base-sha".into(),
            created: String::new(),
        };
        let sides = rest.pr_image_sides(
            "https://dev.azure.com/contoso",
            "Platform",
            "Catalog",
            &change,
            &iteration,
        );
        let base = sides
            .base
            .expect("base side requested")
            .expect_err("base failed");
        assert!(base.contains("HTTP 500"), "{base}");
        assert!(base.contains("path=%2Fassets%2Fbase.png"), "{base}");
        let source = sides
            .source
            .expect("source side requested")
            .expect_err("source failed");
        assert!(source.contains("HTTP 503"), "{source}");
        assert!(source.contains("path=%2Fassets%2Fsource.png"), "{source}");
        assert_eq!(requests.lock().expect("request log").len(), 2);
    }
    #[test]
    fn pr_file_diff_reads_both_sides_and_prefers_the_new_side_error() {
        let rest = AzRest::test_with_mock(|_method, url, _body, _accept, _limit| {
            if url.contains("path=%2Fsrc%2FFoo.cs") && url.contains("version=source-sha") {
                Ok(MockReply::status(500))
            } else if url.contains("path=%2Fsrc%2FFoo.cs") && url.contains("version=base-sha") {
                Ok(MockReply::status(503))
            } else {
                panic!("unexpected file URL {url}")
            }
        });
        let change = PrChange {
            path: "/src/Foo.cs".into(),
            change_type: "edit".into(),
            ..PrChange::default()
        };
        let iteration = PrIteration {
            id: 7,
            source_commit: "source-sha".into(),
            target_commit: "target-sha".into(),
            common_commit: "base-sha".into(),
            created: String::new(),
        };
        let error = rest
            .pr_file_diff(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                &change,
                &iteration,
            )
            .expect_err("both sides failed");
        assert!(error.message().contains("HTTP 500"), "{}", error.message());
        assert!(
            error.message().contains("version=source-sha"),
            "{}",
            error.message()
        );

        let rest = AzRest::test_with_mock(|_method, url, _body, _accept, _limit| {
            if url.contains("version=source-sha") {
                Ok(MockReply::json(json!({
                    "path": "/src/Foo.cs",
                    "content": "new\n"
                })))
            } else if url.contains("version=base-sha") {
                Ok(MockReply::json(json!({
                    "path": "/src/Foo.cs",
                    "content": "old\n"
                })))
            } else {
                panic!("unexpected file URL {url}")
            }
        });
        let diff = rest
            .pr_file_diff(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                &change,
                &iteration,
            )
            .expect("diff");
        assert_eq!(diff.path, "src/Foo.cs");
        assert_eq!(diff.additions, 1);
        assert_eq!(diff.deletions, 1);
        assert!(diff.note.is_none());
    }
    #[test]
    fn commit_file_diff_reads_the_parent_and_commit_sides_for_edits_renames_and_root() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        let rest = AzRest::test_with_mock(move |_method, url, _body, _accept, _limit| {
            seen.lock().expect("request log").push(url.to_string());
            if url.contains("version=parent-sha") {
                Ok(MockReply {
                    status: 200,
                    content_type: "application/octet-stream".into(),
                    body: b"old line\n".to_vec(),
                    truncated: false,
                })
            } else if url.contains("version=commit-sha") {
                Ok(MockReply {
                    status: 200,
                    content_type: "application/octet-stream".into(),
                    body: b"new line\n".to_vec(),
                    truncated: false,
                })
            } else {
                panic!("unexpected commit file URL {url}")
            }
        });
        let rename = RepoCommitChange {
            path: "/src/new.rs".into(),
            original_path: Some("/src/old.rs".into()),
            change_type: "rename".into(),
            is_folder: false,
        };
        let diff = rest
            .repo_commit_file_diff(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                "commit-sha",
                Some("parent-sha"),
                &rename,
            )
            .expect("rename diff");
        assert_eq!(diff.path, "src/new.rs");
        assert_eq!(diff.old_path.as_deref(), Some("src/old.rs"));
        assert_eq!(diff.additions, 1);
        assert_eq!(diff.deletions, 1);
        {
            let urls = requests.lock().expect("request log");
            assert_eq!(urls.len(), 2, "{urls:?}");
            assert!(urls.iter().any(|url| {
                url.contains("path=%2Fsrc%2Fold.rs") && url.contains("version=parent-sha")
            }));
            assert!(urls.iter().any(|url| {
                url.contains("path=%2Fsrc%2Fnew.rs") && url.contains("version=commit-sha")
            }));
        }

        // Added files never read a base side.
        requests.lock().expect("request log").clear();
        let added = RepoCommitChange {
            path: "/src/new.rs".into(),
            change_type: "add".into(),
            ..RepoCommitChange::default()
        };
        let diff = rest
            .repo_commit_file_diff(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                "commit-sha",
                Some("parent-sha"),
                &added,
            )
            .expect("added diff");
        assert_eq!(diff.additions, 1);
        assert_eq!(diff.deletions, 0);
        let urls = requests.lock().expect("request log");
        assert_eq!(urls.len(), 1, "{urls:?}");
        assert!(urls[0].contains("version=commit-sha"));
        drop(urls);

        // Deleted files never read a source side.
        requests.lock().expect("request log").clear();
        let deleted = RepoCommitChange {
            path: "/src/old.rs".into(),
            change_type: "delete".into(),
            ..RepoCommitChange::default()
        };
        let diff = rest
            .repo_commit_file_diff(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                "commit-sha",
                Some("parent-sha"),
                &deleted,
            )
            .expect("deleted diff");
        assert_eq!(diff.additions, 0);
        assert_eq!(diff.deletions, 1);
        let urls = requests.lock().expect("request log");
        assert_eq!(urls.len(), 1, "{urls:?}");
        assert!(urls[0].contains("version=parent-sha"));
        drop(urls);

        // A root commit has no parent to read even when the change type says edit.
        requests.lock().expect("request log").clear();
        let root = RepoCommitChange {
            path: "/src/new.rs".into(),
            change_type: "edit".into(),
            ..RepoCommitChange::default()
        };
        let diff = rest
            .repo_commit_file_diff(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                "commit-sha",
                None,
                &root,
            )
            .expect("root diff");
        assert_eq!(diff.change_type, "add");
        assert_eq!(diff.additions, 1);
        assert_eq!(diff.deletions, 0);
        let urls = requests.lock().expect("request log");
        assert_eq!(urls.len(), 1, "{urls:?}");
        assert!(urls[0].contains("version=commit-sha"));
    }

    #[test]
    fn commit_file_diff_marks_binary_paths_without_reading_blobs() {
        let requests = Arc::new(Mutex::new(0usize));
        let seen = Arc::clone(&requests);
        let rest = AzRest::test_with_mock(move |_method, url, _body, _accept, _limit| {
            *seen.lock().expect("request count") += 1;
            panic!("binary commit diff must not request {url}")
        });
        let change = RepoCommitChange {
            path: "/assets/logo.png".into(),
            change_type: "edit".into(),
            ..RepoCommitChange::default()
        };
        let diff = rest
            .repo_commit_file_diff(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                "commit-sha",
                Some("parent-sha"),
                &change,
            )
            .expect("binary diff");
        assert!(diff.binary);
        assert!(diff.lines.is_empty());
        assert_eq!(*requests.lock().expect("request count"), 0);
    }

    const TINY_PNG_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAFUlEQVR42mP4z2DznwGE//8HETb/AUjJCOnJEx7YAAAAAElFTkSuQmCC";
    fn tiny_png() -> Vec<u8> {
        STANDARD.decode(TINY_PNG_BASE64).expect("tiny PNG fixture")
    }
    #[test]
    fn pr_attachment_url_encodes_nested_identifiers_and_file_name() {
        assert_eq!(
            pr_attachment_url(
                "https://dev.azure.com/contoso",
                "proj-guid",
                "repo-guid",
                31_915,
                "shot final.png",
            ),
            "https://dev.azure.com/contoso/proj-guid/_apis/git/repositories/repo-guid/pullRequests/31915/attachments/shot%20final.png?api-version=7.1"
        );
    }

    #[test]
    fn repo_file_bytes_url_requests_octet_stream() {
        let url = repo_file_bytes_url(
            "https://dev.azure.com/contoso",
            "Platform",
            "Catalog",
            "/assets/Logo Mark.PNG",
            "refs/heads/main",
            "branch",
        );
        assert!(url.contains("path=%2Fassets%2FLogo%20Mark.PNG"));
        assert!(url.contains("versionDescriptor.version=refs%2Fheads%2Fmain"));
        assert!(url.contains("versionDescriptor.versionType=branch"));
        assert!(url.contains("$format=OctetStream"));
        assert!(!url.contains("includeContent=true"));
        assert!(url.ends_with("api-version=7.1"));
        assert_eq!(IMAGE_ACCEPT, "application/octet-stream");
    }
    fn octet_reply(body: Vec<u8>) -> MockReply {
        MockReply {
            status: 200,
            content_type: "application/octet-stream".into(),
            body,
            truncated: false,
        }
    }
    #[test]
    fn repo_file_text_url_mirrors_the_versioned_item_url_as_octet_stream() {
        let url = repo_file_text_url(
            "https://dev.azure.com/contoso",
            "Platform",
            "Catalog",
            "/src/main.rs",
            "refs/heads/main",
            "branch",
        );
        assert!(url.contains("path=%2Fsrc%2Fmain.rs"));
        assert!(url.contains("versionDescriptor.version=refs%2Fheads%2Fmain"));
        assert!(url.contains("versionDescriptor.versionType=branch"));
        assert!(url.contains("$format=OctetStream"));
        assert!(!url.contains("includeContent="));
        assert!(url.ends_with("api-version=7.1"));
    }
    #[test]
    fn text_octet_read_succeeds_identically_and_is_remembered_per_organization() {
        let urls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&urls);
        let rest = AzRest::test_with_mock(move |_method, url, _body, accept, _limit| {
            seen.lock().expect("url log").push(url.to_string());
            if url.contains("$format=OctetStream") {
                assert_eq!(accept, "application/octet-stream");
                Ok(octet_reply(b"fn main() {}\n".to_vec()))
            } else if url.contains("includeContent=true") {
                Ok(MockReply::json(json!({
                    "path": "/src/app.rs",
                    "gitObjectType": "blob",
                    "content": "fn main() {}\n"
                })))
            } else {
                panic!("unexpected file URL {url}")
            }
        });
        let org = "https://dev.azure.com/contoso";
        let first = rest
            .file_content(org, "Platform", "Catalog", "/src/app.rs", "abc123")
            .expect("first text read");
        let expected = diff::content_from_text("/src/app.rs", "fn main() {}\n".into());
        assert_eq!(first, expected);
        assert_eq!(first, FileContent::text("fn main() {}\n"));
        assert!(
            rest.text_octet_ok
                .lock()
                .expect("octet ok set")
                .contains("contoso")
        );
        assert!(
            !rest
                .text_octet_unavailable
                .lock()
                .expect("octet unavailable set")
                .contains("contoso")
        );
        let second = rest
            .file_content(org, "Platform", "Catalog", "/src/app.rs", "abc123")
            .expect("second text read");
        assert_eq!(second, first);
        let urls = urls.lock().expect("url log");
        assert_eq!(urls.len(), 2, "one raw request per read: {urls:?}");
        for url in urls.iter() {
            assert!(url.contains("$format=OctetStream"), "{url}");
            assert!(!url.contains("includeContent=true"), "{url}");
            assert!(url.contains("path=%2Fsrc%2Fapp.rs"), "{url}");
            assert!(url.contains("versionDescriptor.version=abc123"), "{url}");
            assert!(
                url.contains("versionDescriptor.versionType=commit"),
                "{url}"
            );
        }
    }
    #[test]
    fn text_octet_http_error_falls_back_to_json_and_disables_the_route() {
        let urls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&urls);
        let rest = AzRest::test_with_mock(move |_method, url, _body, _accept, _limit| {
            seen.lock().expect("url log").push(url.to_string());
            if url.contains("$format=OctetStream") {
                Ok(MockReply::status(400))
            } else if url.contains("includeContent=true") {
                Ok(MockReply::json(json!({
                    "path": "/a.txt",
                    "gitObjectType": "blob",
                    "content": "hello\n"
                })))
            } else {
                panic!("unexpected file URL {url}")
            }
        });
        let org = "https://dev.azure.com/contoso";
        let content = rest
            .file_content(org, "Platform", "Catalog", "/a.txt", "sha")
            .expect("JSON fallback read");
        assert_eq!(content, FileContent::text("hello\n"));
        assert!(
            !rest
                .text_octet_ok
                .lock()
                .expect("octet ok set")
                .contains("contoso")
        );
        assert!(
            rest.text_octet_unavailable
                .lock()
                .expect("octet unavailable set")
                .contains("contoso")
        );
        {
            let urls = urls.lock().expect("url log");
            assert_eq!(urls.len(), 2, "octet then JSON fallback: {urls:?}");
            assert!(urls[0].contains("$format=OctetStream"));
            assert!(!urls[0].contains("includeContent=true"));
            assert!(urls[1].contains("includeContent=true"));
            assert!(!urls[1].contains("$format=OctetStream"));
        }
        rest.file_content(org, "Platform", "Catalog", "/a.txt", "sha")
            .expect("second read");
        let urls = urls.lock().expect("url log");
        assert_eq!(urls.len(), 3, "later reads skip octet: {urls:?}");
        assert!(urls[2].contains("includeContent=true"));
        assert!(!urls[2].contains("$format=OctetStream"));
    }
    #[test]
    fn text_octet_404_is_missing_without_a_json_retry() {
        let urls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&urls);
        let rest = AzRest::test_with_mock(move |_method, url, _body, _accept, _limit| {
            seen.lock().expect("url log").push(url.to_string());
            if url.contains("$format=OctetStream") {
                Ok(MockReply::status(404))
            } else {
                panic!("404 must not retry the JSON path: {url}")
            }
        });
        let content = rest
            .file_content(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                "/gone.txt",
                "sha",
            )
            .expect("missing file");
        assert!(content.missing);
        assert!(content.note.is_none());
        let urls = urls.lock().expect("url log");
        assert_eq!(urls.len(), 1);
        assert!(urls[0].contains("$format=OctetStream"));
    }
    #[test]
    fn text_octet_nul_sniff_is_binary_without_fallback() {
        let urls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&urls);
        let rest = AzRest::test_with_mock(move |_method, url, _body, _accept, _limit| {
            seen.lock().expect("url log").push(url.to_string());
            if url.contains("$format=OctetStream") {
                Ok(octet_reply(b"abc\0def".to_vec()))
            } else {
                panic!("binary sniff must not fall back to JSON: {url}")
            }
        });
        let content = rest
            .file_content(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                "/blob.txt",
                "sha",
            )
            .expect("binary content");
        assert!(content.binary);
        assert!(content.note.is_none());
        assert!(!content.missing);
        assert!(
            rest.text_octet_ok
                .lock()
                .expect("octet ok set")
                .contains("contoso")
        );
        let urls = urls.lock().expect("url log");
        assert_eq!(urls.len(), 1);
    }
    #[test]
    fn text_octet_folder_falls_back_to_the_json_folder_note() {
        let urls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&urls);
        let rest = AzRest::test_with_mock(move |_method, url, _body, _accept, _limit| {
            seen.lock().expect("url log").push(url.to_string());
            if url.contains("$format=OctetStream") {
                Ok(MockReply::status(400))
            } else if url.contains("includeContent=true") {
                Ok(MockReply::json(json!({ "path": "/src", "isFolder": true })))
            } else {
                panic!("unexpected folder URL {url}")
            }
        });
        let content = rest
            .repo_file_content(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                "/src",
                "main",
                RepoRefKind::Branch,
            )
            .expect("folder fallback");
        let expected = parse_file_content(&json!({ "path": "/src", "isFolder": true }), "/src");
        assert_eq!(content, expected);
        assert!(content.missing);
        assert_eq!(
            content.note.as_deref(),
            Some("This path is a folder, not a file.")
        );
        let urls = urls.lock().expect("url log");
        assert_eq!(urls.len(), 2, "octet then JSON: {urls:?}");
        assert!(urls[0].contains("$format=OctetStream"));
        assert!(urls[1].contains("includeContent=true"));
    }
    #[test]
    fn parse_image_body_accepts_raw_and_octet_stream_bodies() {
        let png = tiny_png();
        let raw =
            parse_image_body("/assets/logo.png", "image/png", &png, false).expect("raw image");
        match raw {
            diff::ImageFetch::Bytes(bytes) => {
                assert_eq!(bytes.bytes, png);
                assert_eq!(bytes.content_type.as_deref(), Some("image/png"));
            }
            diff::ImageFetch::Missing => panic!("raw body must not be missing"),
        }
        let streamed =
            parse_image_body("/assets/logo.png", "application/octet-stream", &png, false)
                .expect("streamed image");
        assert!(matches!(streamed, diff::ImageFetch::Bytes(_)));
        let unknown = parse_image_body("/assets/logo.png", "", &png, false)
            .expect("empty content type is tolerated for a valid image");
        assert!(matches!(unknown, diff::ImageFetch::Bytes(_)));
    }
    #[test]
    fn parse_image_body_decodes_the_json_base64_wrapper() {
        let png = tiny_png();
        let wrapped = json!({
            "path": "/assets/logo.png",
            "gitObjectType": "blob",
            "content": STANDARD.encode(&png),
        });
        let body = serde_json::to_vec(&wrapped).expect("json body");
        let parsed = parse_image_body("/assets/logo.png", "application/json", &body, false)
            .expect("wrapped image");
        match parsed {
            diff::ImageFetch::Bytes(bytes) => {
                assert_eq!(bytes.bytes, png);
                assert_eq!(bytes.content_type, None);
            }
            diff::ImageFetch::Missing => panic!("wrapped body must not be missing"),
        }

        let null = json!({ "content": null });
        let body = serde_json::to_vec(&null).expect("json body");
        assert_eq!(
            parse_image_body("/assets/logo.png", "application/json", &body, false)
                .expect("null content"),
            diff::ImageFetch::Missing
        );
    }
    #[test]
    fn parse_image_body_rejects_text_truncation_and_bad_wrappers() {
        let html = b"<!doctype html><html></html>";
        let error = parse_image_body("/assets/logo.png", "image/png", html, false)
            .expect_err("text bytes are not an image");
        assert!(error.message().contains("not a supported raster image"));

        let error = parse_image_body("/assets/logo.png", "text/plain", &tiny_png(), false)
            .expect_err("wrong content type");
        assert!(error.message().contains("text/plain"));

        let error = parse_image_body("/assets/logo.png", "image/png", &tiny_png(), true)
            .expect_err("oversized read");
        assert!(error.message().contains("larger than"));

        let error = parse_image_body("/assets/logo.png", "application/json", b"not json", false)
            .expect_err("a JSON content type must parse");
        assert!(error.message().contains("invalid image content"));

        let bad = json!({ "content": "not base64!" });
        let body = serde_json::to_vec(&bad).expect("json body");
        let error = parse_image_body("/assets/logo.png", "application/json", &body, false)
            .expect_err("bad base64");
        assert!(error.message().contains("base64"));

        let too_big = json!({ "content": STANDARD.encode(vec![0u8; diff::MAX_IMAGE_BYTES + 1]) });
        let body = serde_json::to_vec(&too_big).expect("json body");
        let error = parse_image_body("/assets/logo.png", "application/json", &body, false)
            .expect_err("decoded wrapper cap");
        assert!(error.message().contains("larger than"));
    }
    #[test]
    fn parse_image_body_treats_empty_and_folder_bodies_as_missing() {
        assert_eq!(
            parse_image_body("/assets/logo.png", "image/png", b"", false).expect("empty body"),
            diff::ImageFetch::Missing
        );
        let folder = json!({ "isFolder": true });
        let body = serde_json::to_vec(&folder).expect("json body");
        assert_eq!(
            parse_image_body("/assets", "application/json", &body, false).expect("folder body"),
            diff::ImageFetch::Missing
        );
    }
    #[test]
    fn pr_changes_url_marks_only_partial_update_compares() {
        let full = pr_changes_url(
            "https://dev.azure.com/contoso",
            "Platform",
            "Catalog",
            32413,
            3,
            None,
            0,
        );
        assert!(full.contains("/pullRequests/32413/iterations/3/changes?$top="));
        assert!(!full.contains("$compareTo"));
        assert!(full.ends_with("&api-version=7.1-preview.1"));

        let partial = pr_changes_url(
            "https://dev.azure.com/contoso",
            "Platform",
            "Catalog",
            32413,
            3,
            Some(2),
            200,
        );
        assert!(partial.contains("&$skip=200&$compareTo=2&api-version=7.1-preview.1"));
    }
    #[test]
    fn repo_file_url_uses_the_selected_version_descriptor() {
        let url = repo_file_url(
            "https://dev.azure.com/contoso",
            "Platform",
            "Catalog",
            "/src/main.rs",
            "main",
            "branch",
        );
        assert!(url.contains("path=%2Fsrc%2Fmain.rs"));
        assert!(url.contains("versionDescriptor.version=main"));
        assert!(url.contains("versionDescriptor.versionType=branch"));
        assert!(url.contains("includeContent=true"));
        assert!(url.ends_with("api-version=7.1"));
    }
    #[test]
    fn parses_repo_tree_folders_first_and_skips_the_scope_item() {
        let value = json!({
            "count": 5,
            "value": [
                { "path": "/src", "gitObjectType": "tree", "objectId": "tree-1" },
                { "path": "/README.md", "gitObjectType": "blob", "size": 123, "objectId": "blob-1" },
                { "path": "/docs", "isFolder": true },
                { "path": "/", "isFolder": true },
                {
                    "path": "/src/main.rs",
                    "gitObjectType": "blob",
                    "contentMetadata": { "size": 42 }
                }
            ]
        });
        let page = parse_repo_tree(&value, "/");
        assert_eq!(
            page.entries
                .iter()
                .map(|entry| entry.path.as_str())
                .collect::<Vec<_>>(),
            ["/docs", "/src", "/src/main.rs", "/README.md"]
        );
        assert!(page.entries[0].is_folder);
        assert_eq!(page.entries[1].object_id.as_deref(), Some("tree-1"));
        assert_eq!(page.entries[2].size, Some(42));
        assert_eq!(page.entries[3].size, Some(123));
        assert!(!page.truncated);
    }
    #[test]
    fn repo_tree_parser_caps_each_directory() {
        let value = json!({
            "value": (0..MAX_TREE_ENTRIES_PER_DIR + 25)
                .map(|index| json!({
                    "path": format!("/file-{index}.rs"),
                    "gitObjectType": "blob"
                }))
                .collect::<Vec<_>>()
        });
        let page = parse_repo_tree(&value, "/");
        assert_eq!(page.entries.len(), MAX_TREE_ENTRIES_PER_DIR);
        assert!(page.truncated);
    }
    #[test]
    fn parses_tags_newest_version_first() {
        let value = json!({
            "value": [
                { "name": "refs/tags/v1.9.8", "objectId": "11111111" },
                { "name": "refs/tags/v1.10.1", "objectId": "22222222" },
                { "name": "refs/tags/v1.10.2", "peeledObjectId": "33333333" }
            ]
        });
        let tags = parse_tags(&value);
        assert_eq!(
            tags.iter().map(|tag| tag.name.as_str()).collect::<Vec<_>>(),
            ["v1.10.2", "v1.10.1", "v1.9.8"]
        );
        assert_eq!(tags[0].commit, "33333333");
    }
    #[test]
    fn parses_repos_and_strips_refs() {
        let value = json!({
            "count": 2,
            "value": [
                {
                    "id": "r1",
                    "name": "Catalog",
                    "defaultBranch": "refs/heads/main",
                    "webUrl": "https://dev.azure.com/contoso/Platform/_git/Catalog",
                    "size": 1234
                },
                {
                    "id": "r2",
                    "name": "GatewayApi",
                    "defaultBranch": "refs/heads/develop",
                    "size": "42"
                }
            ]
        });
        let repos = parse_repos(&value, "https://dev.azure.com/contoso", "Platform");
        assert_eq!(repos.len(), 2);
        assert_eq!(repos[0].name, "Catalog");
        assert_eq!(repos[0].default_branch, "main");
        assert_eq!(
            repos[0].web_url,
            "https://dev.azure.com/contoso/Platform/_git/Catalog"
        );
        assert_eq!(repos[0].size, 1234);
        assert_eq!(repos[1].name, "GatewayApi");
        assert_eq!(repos[1].default_branch, "develop");
        assert_eq!(
            repos[1].web_url,
            "https://dev.azure.com/contoso/Platform/_git/GatewayApi"
        );
        assert_eq!(repos[1].size, 42);
    }
    #[test]
    fn parses_pull_requests_from_rest() {
        let value = json!({
            "count": 1,
            "value": [{
                "pullRequestId": 42,
                "title": "Add caching",
                "description": "Adds a read-through cache.",
                "status": "active",
                "creationDate": "2026-11-01T10:00:00.000Z",
                "lastUpdatedDate": "2026-11-02T11:00:00.000Z",
                "sourceRefName": "refs/heads/feature/cache",
                "targetRefName": "refs/heads/main",
                "mergeStatus": "succeeded",
                "isDraft": true,
                "autoCompleteSetBy": {
                    "id": "user-1",
                    "displayName": "Alex Doe",
                    "uniqueName": "alex@contoso.com"
                },
                "completionOptions": {
                    "mergeStrategy": "squash",
                    "deleteSourceBranch": true
                },
                "createdBy": {
                    "displayName": "Alex Doe",
                    "uniqueName": "alex@contoso.com"
                },
                "repository": { "name": "Catalog" },
                "reviewers": [
                    {
                        "id": "sam-id",
                        "displayName": "Sam",
                        "uniqueName": "sam@contoso.com",
                        "vote": 0,
                        "isRequired": false
                    },
                    {
                        "displayName": "Rae",
                        "uniqueName": "rae@contoso.com",
                        "vote": 10,
                        "isRequired": true,
                        "isReapprove": true
                    }
                ]
            }]
        });
        let prs = parse_pull_requests(&value, "https://dev.azure.com/contoso", "Platform");
        assert_eq!(prs.len(), 1);
        let pr = &prs[0];
        assert_eq!(pr.id, 42);
        assert_eq!(pr.repo, "Catalog");
        assert_eq!(pr.description, "Adds a read-through cache.");
        assert_eq!(pr.source, "feature/cache");
        assert_eq!(pr.target, "main");
        assert_eq!(pr.author, "Alex Doe");
        assert_eq!(pr.author_unique, "alex@contoso.com");
        assert_eq!(pr.merge_status, "succeeded");
        assert!(pr.draft);
        assert_eq!(pr.status, "active");
        assert_eq!(pr.project_id, "");
        let auto = pr.auto_complete.as_ref().expect("auto-complete");
        assert_eq!(auto.set_by, "Alex Doe");
        assert_eq!(auto.merge_strategy, "squash");
        assert!(auto.delete_source_branch);
        assert_eq!(pr.reviewers[0].name, "Rae");
        assert!(pr.reviewers[0].required);
        assert!(pr.reviewers[0].is_reapprove);
        assert!(pr.reviewers[0].requires_reapproval());
        assert_eq!(pr.reviewers[0].state_label(), "Reapprove");
        assert_eq!(pr.reviewers[1].name, "Sam");
        assert_eq!(pr.reviewers[1].id, "sam-id");
        assert!(!pr.reviewers[1].is_reapprove);
        assert!(!pr.reviewers[1].requires_reapproval());
        assert_eq!(
            pr.web_url,
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/42"
        );
    }
    #[test]
    fn empty_guid_auto_complete_identity_parses_as_cancelled() {
        let value = json!({
            "pullRequestId": 7,
            "title": "Cleared auto-complete",
            "status": "active",
            "autoCompleteSetBy": { "id": EMPTY_IDENTITY_ID },
            "completionOptions": { "mergeStrategy": "squash", "deleteSourceBranch": true }
        });
        let pr =
            parse_pull_request(&value, "https://dev.azure.com/contoso", "Platform").expect("PR");
        assert!(
            pr.auto_complete.is_none(),
            "the empty identity marks a cleared auto-complete request"
        );
    }
    #[test]
    fn parses_a_single_pull_request_for_the_link_opener() {
        let value = json!({
            "pullRequestId": 31999,
            "title": "Linked PR",
            "status": "active",
            "creationDate": "2026-11-01T10:00:00.000Z",
            "sourceRefName": "refs/heads/feature/link",
            "targetRefName": "refs/heads/main",
            "createdBy": { "displayName": "Alex Doe", "uniqueName": "alex@contoso.com" },
            "repository": {
                "name": "Catalog",
                "project": { "id": "proj-platform" }
            }
        });
        let pr = parse_pull_request(&value, "https://dev.azure.com/contoso", "Platform")
            .expect("single PR");
        assert_eq!(pr.id, 31999);
        assert_eq!(pr.repo, "Catalog");
        assert_eq!(pr.project_id, "proj-platform");
        assert_eq!(pr.status, "active");
        assert!(
            parse_pull_request(
                &json!({"title": "no id"}),
                "https://dev.azure.com/contoso",
                "Platform"
            )
            .is_none()
        );
    }
    #[test]
    fn parses_pipeline_queue_status_as_disabled_or_paused() {
        let value = json!({
            "count": 3,
            "value": [
                {
                    "id": 101,
                    "name": "Catalog CI",
                    "path": "\\",
                    "queueStatus": "enabled"
                },
                {
                    "id": 202,
                    "name": "Design tokens",
                    "path": "\\Frontend\\Design",
                    "queueStatus": "disabled"
                },
                {
                    "id": 203,
                    "name": "Billing worker",
                    "path": "\\Services",
                    "queueStatus": "paused"
                }
            ]
        });
        let pipelines = parse_pipelines(&value, "https://dev.azure.com/contoso", "Platform");
        assert_eq!(pipelines.len(), 3);
        let catalog = pipelines
            .iter()
            .find(|pipeline| pipeline.id == 101)
            .expect("Catalog CI");
        let design = pipelines
            .iter()
            .find(|pipeline| pipeline.id == 202)
            .expect("Design tokens");
        let billing = pipelines
            .iter()
            .find(|pipeline| pipeline.id == 203)
            .expect("Billing worker");
        assert!(!catalog.disabled);
        assert!(!catalog.paused);
        assert!(design.disabled);
        assert!(!design.paused);
        assert_eq!(design.folder, "Frontend\\Design");
        assert!(billing.disabled);
        assert!(billing.paused);
    }
    #[test]
    fn parses_run_parameters_from_json_string_and_template_parameters() {
        let value = json!({
            "id": 3120,
            "parameters": "{\"env\":\"prod\",\"count\":2,\"dryRun\":false,\"nested\":{\"a\":1}}",
            "templateParameters": { "env": "ignored", "team": "core" }
        });
        let run = parse_run_value(
            &value,
            "https://dev.azure.com/contoso",
            "contoso",
            "Platform",
        );
        assert_eq!(
            run.parameters,
            vec![
                RunParameter {
                    name: "count".into(),
                    value: "2".into(),
                },
                RunParameter {
                    name: "dryRun".into(),
                    value: "false".into(),
                },
                RunParameter {
                    name: "env".into(),
                    value: "prod".into(),
                },
                RunParameter {
                    name: "nested".into(),
                    value: "{\"a\":1}".into(),
                },
                RunParameter {
                    name: "team".into(),
                    value: "core".into(),
                },
            ]
        );
    }
    #[test]
    fn parses_missing_empty_or_malformed_run_parameters_safely() {
        let parse = |item: Value| {
            parse_run_value(
                &item,
                "https://dev.azure.com/contoso",
                "contoso",
                "Platform",
            )
            .parameters
        };
        assert!(parse(json!({})).is_empty());
        assert!(parse(json!({ "parameters": "", "templateParameters": {} })).is_empty());
        assert!(parse(json!({ "parameters": "{}" })).is_empty());
        assert!(parse(json!({ "parameters": null })).is_empty());
        let raw = parse(json!({ "parameters": "not-json" }));
        assert_eq!(
            raw,
            vec![RunParameter {
                name: "parameters".into(),
                value: "not-json".into(),
            }]
        );
        let object = parse(json!({ "parameters": { "configuration": "Release" } }));
        assert_eq!(
            object,
            vec![RunParameter {
                name: "configuration".into(),
                value: "Release".into(),
            }]
        );
        let mut legacy = serde_json::to_value(parse_run_value(
            &json!({ "id": 1, "parameters": { "env": "prod" } }),
            "https://dev.azure.com/contoso",
            "contoso",
            "Platform",
        ))
        .expect("run json");
        legacy
            .as_object_mut()
            .expect("run object")
            .remove("parameters");
        let legacy: PipelineRun = serde_json::from_value(legacy).expect("legacy run");
        assert!(legacy.parameters.is_empty());
    }
    #[test]
    fn run_parameter_values_are_bounded() {
        let value = json!({
            "id": 1,
            "parameters": { "huge": "x".repeat(MAX_RUN_PARAMETER_VALUE_CHARS + 10) }
        });
        let run = parse_run_value(
            &value,
            "https://dev.azure.com/contoso",
            "contoso",
            "Platform",
        );
        assert_eq!(run.parameters.len(), 1);
        assert_eq!(
            run.parameters[0].value.chars().count(),
            MAX_RUN_PARAMETER_VALUE_CHARS + 1
        );
        assert!(run.parameters[0].value.ends_with('…'));
    }
    #[test]
    fn parses_pipeline_runs_defensively() {
        let value = json!({
            "count": 2,
            "value": [
                {
                    "id": 8842,
                    "buildNumber": "20261129.1",
                    "status": "completed",
                    "result": "succeeded",
                    "queueTime": "2026-11-29T08:00:00Z",
                    "startTime": "2026-11-29T08:00:10Z",
                    "finishTime": "2026-11-29T08:05:00Z",
                    "sourceBranch": "refs/heads/main",
                    "requestedBy": { "displayName": "Alex Doe" },
                    "repository": { "name": "Catalog" },
                    "definition": { "id": 101, "name": "Catalog CI" }
                },
                {
                    "id": 8841,
                    "status": "inProgress",
                    "queueTime": "2026-11-29T07:00:00Z"
                }
            ]
        });
        let runs = parse_runs(&value, "https://dev.azure.com/contoso", "Platform");
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].id, 8842);
        assert_eq!(runs[0].pipeline_id, 101);
        assert_eq!(runs[0].pipeline_name, "Catalog CI");
        assert_eq!(runs[0].build_number, "20261129.1");
        assert_eq!(runs[0].source_branch, "main");
        assert_eq!(runs[0].requested_by, "Alex Doe");
        assert_eq!(runs[0].repo, "Catalog");
        assert_eq!(
            runs[0].web_url,
            "https://dev.azure.com/contoso/Platform/_build/results?buildId=8842"
        );
        assert_eq!(runs[1].id, 8841);
        assert_eq!(runs[1].pipeline_id, 0);
        assert_eq!(runs[1].requested_by, "—");
        assert_eq!(runs[1].repo, "");
        assert_eq!(runs[1].result, "");
    }
    #[test]
    fn parses_pull_request_runs_from_trigger_info_and_source_refs() {
        let value = json!({
            "count": 5,
            "value": [
                {
                    "id": 9001,
                    "sourceBranch": "refs/pull/31915/merge",
                    "triggerInfo": { "pr.number": "31915", "pr.id": "guid-ignored" }
                },
                {
                    "id": 9002,
                    "sourceBranch": "refs/heads/feature/cache",
                    "triggerInfo": { "pr.number": "42" }
                },
                {
                    "id": 9003,
                    "sourceBranch": "refs/pull/77/head"
                },
                {
                    "id": 9004,
                    "sourceBranch": "refs/heads/main",
                    "triggerInfo": { "pr.number": "not-a-number" }
                },
                {
                    "id": 9005,
                    "sourceBranch": "refs/heads/main",
                    "triggerInfo": { "pr.id": 88 }
                }
            ]
        });
        let runs = parse_runs(&value, "https://dev.azure.com/contoso", "Platform");
        let ids: Vec<Option<i64>> = runs.iter().map(PipelineRun::pull_request_id).collect();
        assert_eq!(ids, vec![Some(31915), Some(42), Some(77), None, Some(88)]);
        assert_eq!(runs[0].pr_id, Some(31915));
        assert_eq!(runs[2].pr_id, Some(77));
        assert_eq!(runs[3].pr_id, None);
    }
    #[test]
    fn parses_timeline_in_parent_first_order() {
        let value = json!({
            "records": [
                {
                    "id": "stage-1",
                    "type": "Stage",
                    "name": "Build",
                    "state": "completed",
                    "result": "succeeded",
                    "order": 2,
                    "startTime": "2026-11-29T08:00:00Z",
                    "finishTime": "2026-11-29T08:04:00Z",
                    "log": { "id": 5 }
                },
                {
                    "id": "job-1",
                    "parentId": "stage-1",
                    "type": "Job",
                    "name": "Compile",
                    "state": "completed",
                    "result": "succeeded",
                    "order": 1,
                    "log": { "id": 6 }
                },
                {
                    "id": "job-2",
                    "parentId": "stage-1",
                    "type": "Job",
                    "name": "Test",
                    "order": 2
                }
            ]
        });
        let records = parse_timeline(&value);
        assert_eq!(records.len(), 3);
        assert_eq!(records[0].id, "stage-1");
        assert_eq!(records[0].depth, 0);
        assert_eq!(records[0].log_id, Some(5));
        assert_eq!(records[1].id, "job-1");
        assert_eq!(records[1].depth, 1);
        assert_eq!(records[1].parent.as_deref(), Some("stage-1"));
        assert_eq!(records[2].id, "job-2");
        assert_eq!(records[2].depth, 1);
    }
    #[test]
    fn policy_requeue_uses_a_bodyless_preview_patch() {
        let (method, url, body) = policy_evaluation_requeue_request(
            "https://dev.azure.com/contoso",
            "Platform",
            "eval/catalog 1",
        );
        assert_eq!(method, Method::PATCH);
        assert_eq!(
            url,
            "https://dev.azure.com/contoso/Platform/_apis/policy/evaluations/eval%2Fcatalog%201?api-version=7.1-preview.1"
        );
        assert!(body.is_none(), "the requeue endpoint takes no request body");
    }
    #[test]
    fn parses_policies_with_names_and_blocking_order() {
        let value = json!({
            "count": 2,
            "value": [
                {
                    "evaluationId": "eval-build",
                    "status": "approved",
                    "context": { "buildId": "8842" },
                    "configuration": {
                        "isBlocking": true,
                        "type": { "displayName": "Build" },
                        "settings": {
                            "displayName": "Catalog CI",
                            "filenamePatterns": "/src/*"
                        }
                    }
                },
                {
                    "evaluationId": "eval-review",
                    "status": "rejected",
                    "context": { "build": { "id": 9001 } },
                    "configuration": {
                        "isBlocking": false,
                        "type": { "displayName": "Required reviewers" },
                        "settings": { "displayName": "Team leads" }
                    }
                }
            ]
        });
        let policies = parse_policies(&value);
        assert_eq!(policies.len(), 2);
        assert_eq!(policies[0].name, "Build: Catalog CI");
        assert_eq!(policies[0].kind, "Build");
        assert!(policies[0].blocking);
        assert_eq!(policies[0].detail, "/src/*");
        assert_eq!(policies[0].evaluation_id, "eval-build");
        assert_eq!(policies[0].build_id, Some(8842));
        assert!(policies[0].passed());
        assert!(!policies[0].can_rerun());
        assert_eq!(policies[1].name, "Required reviewers: Team leads");
        assert!(!policies[1].blocking);
        assert!(policies[1].failed());
        assert_eq!(policies[1].detail, "Team leads");
        assert_eq!(policies[1].evaluation_id, "eval-review");
        assert_eq!(policies[1].build_id, Some(9001));
        assert!(policies[1].can_rerun());
    }
    #[test]
    fn policy_cache_payloads_without_new_fields_still_deserialize() {
        let policies: Vec<Policy> = serde_json::from_value(json!([
            {
                "name": "Required reviewers",
                "kind": "Required reviewers",
                "status": "rejected",
                "blocking": true,
                "detail": ""
            }
        ]))
        .expect("legacy policy");
        assert_eq!(policies[0].evaluation_id, "");
        assert_eq!(policies[0].build_id, None);
        assert!(!policies[0].can_rerun());
    }
    #[test]
    fn caps_log_lines_and_keeps_the_note() {
        let lines: Vec<String> = (0..MAX_LOG_LINES + 5)
            .map(|i| format!("line {i}"))
            .collect();
        let value = json!({ "count": lines.len(), "value": lines });
        let parsed = parse_log_lines(&value);
        assert_eq!(parsed.len(), MAX_LOG_LINES + 1);
        assert_eq!(parsed[0], "… earlier lines omitted …");
        assert_eq!(parsed[1], "line 5");
        assert_eq!(parsed.last().unwrap(), "line 2004");
    }
    #[test]
    fn parses_jwt_expiry_before_cli_strings() {
        let token = jwt(r#"{"exp":1893456000,"aud":"499b84ac-1321-427f-aa17-267ca6975798"}"#);
        let value = json!({
            "accessToken": token,
            "expiresOn": "1999-01-01 00:00:00.000000"
        });
        let parsed = parse_token_response(&value).expect("token");
        assert_eq!(parsed.expires_at.timestamp(), 1_893_456_000);
        assert_eq!(
            parsed.access_token,
            value["accessToken"].as_str().expect("token string")
        );
    }
    #[test]
    fn accepts_epoch_and_rfc3339_expiry_fallbacks() {
        let epoch = parse_token_response(&json!({
            "accessToken": "opaque",
            "expires_on": "1893456000"
        }))
        .expect("epoch token");
        assert_eq!(epoch.expires_at.timestamp(), 1_893_456_000);

        let rfc3339 = parse_token_response(&json!({
            "accessToken": "opaque",
            "expiresOn": "2030-01-01T00:00:00Z"
        }))
        .expect("rfc3339 token");
        assert_eq!(rfc3339.expires_at.timestamp(), 1_893_456_000);

        let offset = parse_token_response(&json!({
            "accessToken": "opaque",
            "expiresOn": "2030-01-01 00:00:00.000000 +00:00"
        }))
        .expect("offset token");
        assert_eq!(offset.expires_at.timestamp(), 1_893_456_000);

        assert!(parse_token_response(&json!({ "expiresOn": "2030-01-01T00:00:00Z" })).is_err());
    }
    #[test]
    fn trigger_body_encodes_runtime_parameters_as_template_parameters() {
        let parameters = vec![
            ("env".to_string(), "prod".to_string()),
            ("count".to_string(), "2".to_string()),
            ("runSmokeTests".to_string(), "true".to_string()),
            ("releaseNotes".to_string(), "ship it".to_string()),
        ];
        let body = trigger_body(101, "refs/heads/feature/cache", &parameters).expect("body");
        assert_eq!(body["definition"]["id"], 101);
        assert_eq!(body["sourceBranch"], "refs/heads/feature/cache");
        assert_eq!(
            body["templateParameters"],
            json!({
                "env": "prod",
                "count": "2",
                "runSmokeTests": "true",
                "releaseNotes": "ship it"
            })
        );
        assert!(
            body.get("parameters").is_none(),
            "YAML runtime parameters must not be sent as legacy queue-time variables"
        );

        let body = trigger_body(101, "main", &[]).expect("body");
        assert_eq!(body["sourceBranch"], "refs/heads/main");
        assert!(body.get("templateParameters").is_none());

        let body = trigger_body(101, "", &[]).expect("body");
        assert!(body.get("sourceBranch").is_none());
        assert!(trigger_body(101, "main", &[(" ".into(), "x".into())]).is_err());
    }
    #[test]
    fn pipeline_yaml_git_source_reads_definition_repository_and_yaml_path() {
        let definition = json!({
            "id": 207,
            "process": { "type": 2, "yamlFilename": "/pipelines/validate-pr.yaml" },
            "repository": {
                "name": "ci-definitions",
                "defaultBranch": "refs/heads/main"
            }
        });
        assert_eq!(
            pipeline_yaml_git_source(&definition),
            Some((
                "ci-definitions".into(),
                "pipelines/validate-pr.yaml".into(),
                "main".into()
            ))
        );

        let full_name = json!({
            "process": { "yamlFilename": "azure-pipelines.yml" },
            "repository": {
                "properties": {
                    "fullName": "Platform/pipelines-repo",
                    "defaultBranch": "refs/heads/release/7.2"
                }
            }
        });
        assert_eq!(
            pipeline_yaml_git_source(&full_name),
            Some((
                "pipelines-repo".into(),
                "azure-pipelines.yml".into(),
                "release/7.2".into()
            ))
        );

        let designer = json!({
            "process": { "type": 1, "phases": [] },
            "repository": { "name": "Catalog", "defaultBranch": "refs/heads/main" }
        });
        assert_eq!(pipeline_yaml_git_source(&designer), None);
        let no_repository = json!({
            "process": { "yamlFilename": "azure-pipelines.yml" }
        });
        assert_eq!(pipeline_yaml_git_source(&no_repository), None);
    }
    #[test]
    fn yaml_definition_response_unwraps_the_json_yaml_build_wrapper() {
        let response = json!({
            "yaml": "parameters:\r\n- name: environment\r\n  type: string\r\n  default: staging\r\n"
        });
        let body = serde_json::to_vec(&response).expect("JSON body");
        let yaml = parse_pipeline_yaml_response(&body, "application/json", "https://test/yaml")
            .expect("yaml");
        assert!(yaml.contains("parameters:"));
        let params = crate::state::parse_pipeline_parameters(&yaml);
        assert_eq!(params.len(), 1);
        assert_eq!(params[0].name, "environment");
        assert_eq!(params[0].default.as_deref(), Some("staging"));

        // A BOM-prefixed wrapper and a raw YAML fallback both decode.
        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice(&body);
        let yaml = parse_pipeline_yaml_response(&bom, "application/json", "https://test/yaml")
            .expect("BOM wrapper");
        assert!(yaml.contains("parameters:"));
        let raw = "parameters:\n- name: retries\n  type: number\n  default: 2\n".as_bytes();
        let yaml = parse_pipeline_yaml_response(raw, "application/yaml", "https://test/raw")
            .expect("raw yaml");
        assert_eq!(yaml, String::from_utf8(raw.to_vec()).expect("utf8"));

        assert!(
            parse_pipeline_yaml_response(b"{}", "application/json", "https://test/yaml").is_err()
        );
        assert!(
            parse_pipeline_yaml_response(b"not-json", "application/json", "https://test/yaml")
                .is_err()
        );
    }
    #[test]
    fn parses_current_user_iterations_and_changes_defensively() {
        let user = json!({
            "authenticatedUser": {
                "id": "f8af34b8-2729-6305-ba16-cab0809c6f0d",
                "providerDisplayName": "Martin Trojan"
            }
        });
        assert_eq!(
            parse_current_user_id(&user).as_deref(),
            Some("f8af34b8-2729-6305-ba16-cab0809c6f0d")
        );
        assert_eq!(parse_current_user_id(&json!({})), None);

        let iterations = parse_iterations(&json!({
            "value": [
                {
                    "id": 2,
                    "createdDate": "2026-11-02T10:00:00Z",
                    "sourceRefCommit": { "commitId": "source-2" },
                    "targetRefCommit": { "commitId": "target-2" },
                    "commonRefCommit": { "commitId": "common-2" }
                },
                {
                    "id": 1,
                    "sourceRefCommit": { "commitId": "source-1" },
                    "targetRefCommit": { "commitId": "target-1" }
                }
            ]
        }));
        assert_eq!(iterations.len(), 2);
        assert_eq!(iterations[0].id, 1);
        assert_eq!(iterations[0].source_commit, "source-1");
        assert_eq!(iterations[0].target_commit, "target-1");
        assert_eq!(iterations[0].base_commit(), "target-1");
        assert_eq!(iterations[1].id, 2);
        assert_eq!(iterations[1].common_commit, "common-2");
        assert_eq!(iterations[1].target_commit, "target-2");
        assert_eq!(iterations[1].base_commit(), "common-2");

        let commits = parse_commits(&json!({
            "value": [
                {
                    "commitId": "abc123",
                    "comment": "Add pagination",
                    "author": {
                        "name": "Marta Kovač",
                        "email": "marta@contoso.com",
                        "date": "2026-11-02T10:00:00Z"
                    }
                },
                { "comment": "malformed without an id" }
            ]
        }));
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].id, "abc123");
        assert_eq!(commits[0].message, "Add pagination");
        assert_eq!(commits[0].author_name, "Marta Kovač");
        assert_eq!(commits[0].author_email, "marta@contoso.com");

        let changes = parse_changes(&json!({
            "changeEntries": [
                {
                    "changeTrackingId": 1,
                    "changeType": "edit",
                    "item": { "path": "/src/app.rs", "objectId": "abc" }
                },
                {
                    "changeTrackingId": 2,
                    "changeType": "delete",
                    "originalPath": "/old/deleted.rs",
                    "item": { "path": null, "objectId": "def" }
                },
                {
                    "changeTrackingId": 3,
                    "changeType": "rename",
                    "originalPath": "/src/before.rs",
                    "item": { "path": "/src/after.rs" }
                },
                {
                    "changeTrackingId": 4,
                    "changeType": "add",
                    "item": { "path": "/assets", "isFolder": true }
                }
            ]
        }));
        assert_eq!(changes.len(), 4);
        assert_eq!(changes[0].path, "/src/app.rs");
        assert_eq!(changes[0].label(), "M");
        assert_eq!(changes[1].path, "/old/deleted.rs");
        assert_eq!(changes[1].label(), "D");
        assert_eq!(changes[2].old_path(), Some("src/before.rs"));
        assert_eq!(changes[2].label(), "R");
        assert!(changes[3].is_folder);
    }
    #[test]
    fn parses_file_content_and_caps_it() {
        let text = parse_file_content(
            &json!({
                "path": "/src/app.rs",
                "gitObjectType": "blob",
                "content": "fn main() {}\n"
            }),
            "/src/app.rs",
        );
        assert_eq!(text.text.as_deref(), Some("fn main() {}\n"));
        assert!(!text.binary);

        let missing = parse_file_content(&json!({ "path": "/gone.txt" }), "/gone.txt");
        assert!(missing.missing);
        assert!(missing.note.is_some());

        let binary = parse_file_content(
            &json!({ "path": "/logo.png", "content": "not really a png" }),
            "/logo.png",
        );
        assert!(binary.binary);

        let folder = parse_file_content(&json!({ "path": "/src", "isFolder": true }), "/src");
        assert!(folder.missing);
    }
    #[test]
    fn vote_payload_allows_the_azure_devops_vote_set_and_reset() {
        for vote in [10, 5, -5, -10, 0] {
            assert_eq!(
                vote_body(vote, false).expect("supported vote"),
                json!({ "vote": vote })
            );
        }
        assert_eq!(
            vote_body(10, true).expect("reapprove"),
            json!({ "vote": 10, "isReapprove": true })
        );
        assert_eq!(
            vote_body(5, true).expect("reapprove with suggestions"),
            json!({ "vote": 5, "isReapprove": true })
        );
        assert!(vote_body(-10, true).is_err());
        assert!(vote_body(0, true).is_err());
        assert!(vote_body(1, false).is_err());
        assert!(vote_body(-1, false).is_err());
        assert!(vote_body(11, false).is_err());
    }
    #[test]
    fn pr_management_bodies_urls_and_identity_search_are_explicit() {
        let pr = PullRequest {
            org_url: "https://dev.azure.com/contoso".into(),
            project: "Platform".into(),
            repo: "Catalog".into(),
            id: 42,
            ..PullRequest::default()
        };
        assert_eq!(
            pull_request_url(&pr),
            "https://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog/pullRequests/42?api-version=7.1"
        );
        assert_eq!(
            reviewer_url(&pr, "identity-1"),
            "https://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog/pullRequests/42/reviewers/identity-1?api-version=7.1"
        );
        let identity = identity_search_url("https://dev.azure.com/contoso", "alex@contoso.com");
        assert!(identity.starts_with(
            "https://vssps.dev.azure.com/contoso/_apis/identities?searchFilter=General&filterValue=alex%40contoso.com"
        ));
        assert!(identity.ends_with("queryMembership=None&api-version=7.1"));

        assert_eq!(abandon_body(), json!({ "status": "abandoned" }));
        assert_eq!(reactivate_body(), json!({ "status": "active" }));
        assert_eq!(
            thread_comment_url(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                42,
                7,
                7001
            ),
            "https://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog/pullRequests/42/threads/7/comments/7001?api-version=7.1"
        );
        assert_eq!(
            cancel_auto_complete_body(),
            json!({ "autoCompleteSetBy": { "id": EMPTY_IDENTITY_ID } })
        );
        assert_eq!(
            change_target_body("  release/7.2  ").expect("target body"),
            json!({ "targetRefName": "refs/heads/release/7.2" })
        );
        assert_eq!(
            change_target_body("refs/heads/main").expect("target body"),
            json!({ "targetRefName": "refs/heads/main" })
        );
        let body = change_target_body("release/7.2").expect("target body");
        assert_eq!(
            body.as_object().map(|object| object.len()),
            Some(1),
            "the PATCH carries targetRefName only"
        );
        assert!(change_target_body("  ").is_err());
        assert!(change_target_body(&"a".repeat(1_025)).is_err());
        let mut target_pr = pr.clone();
        target_pr.source = "feature/cache".into();
        target_pr.target = "main".into();
        let (method, url, body) =
            change_pull_request_target_request(&target_pr, "release/7.2").expect("target request");
        assert_eq!(method, Method::PATCH);
        assert_eq!(
            url,
            "https://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog/pullRequests/42?api-version=7.1"
        );
        assert_eq!(body, json!({ "targetRefName": "refs/heads/release/7.2" }));
        assert!(change_pull_request_target_request(&target_pr, "main").is_err());
        assert!(change_pull_request_target_request(&target_pr, "feature/cache").is_err());
        assert!(change_pull_request_target_request(&target_pr, "  ").is_err());
        let rest = AzRest::new();
        assert!(rest.change_pull_request_target(&target_pr, "main").is_err());
        assert!(
            rest.change_pull_request_target(&target_pr, "feature/cache")
                .is_err()
        );
        assert!(rest.change_pull_request_target(&target_pr, "").is_err());
        assert_eq!(draft_body(true), json!({ "isDraft": true }));
        assert_eq!(draft_body(false), json!({ "isDraft": false }));
        assert_eq!(
            auto_complete_body("user-1", MergeStrategy::Squash, true).expect("auto-complete"),
            json!({
                "autoCompleteSetBy": { "id": "user-1" },
                "completionOptions": {
                    "mergeStrategy": "squash",
                    "deleteSourceBranch": true
                }
            })
        );
        assert!(auto_complete_body("  ", MergeStrategy::Squash, false).is_err());
        assert_eq!(
            edit_pull_request_body("  New title  ", "Body").expect("edit"),
            json!({ "title": "New title", "description": "Body" })
        );
        assert!(edit_pull_request_body("  ", "Body").is_err());
        assert_eq!(
            reviewer_body("identity-1").expect("reviewer"),
            json!({ "id": "identity-1" })
        );
        assert!(reviewer_body("").is_err());

        let identities = parse_identities(&json!({
            "value": [
                {
                    "id": "id-1",
                    "displayName": "Alex Morgan",
                    "uniqueName": "alex@contoso.com"
                },
                {
                    "id": "id-2",
                    "displayName": "Sam Lee",
                    "properties": { "Account": { "$value": "sam@contoso.com" } }
                },
                { "displayName": "missing id" }
            ]
        }));
        assert_eq!(identities.len(), 2);
        assert_eq!(identities[0].display_name, "Alex Morgan");
        assert_eq!(identities[1].unique_name, "sam@contoso.com");
    }
    #[test]
    fn create_pull_request_url_and_body_serialize_explicit_branch_refs() {
        let (method, url, body) = create_pull_request_request(
            "https://dev.azure.com/contoso/",
            "Platform",
            "Catalog Repo",
            NewPullRequest {
                source: "feature/cache",
                target: "main",
                title: "  Add a read-through cache  ",
                description: "Warms the catalog after deploys.",
                draft: false,
                reviewers: Vec::new(),
            },
        )
        .expect("create request");
        assert_eq!(method, Method::POST);
        assert_eq!(
            url,
            "https://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog%20Repo/pullRequests?api-version=7.1"
        );
        assert_eq!(
            body,
            json!({
                "sourceRefName": "refs/heads/feature/cache",
                "targetRefName": "refs/heads/main",
                "title": "Add a read-through cache",
                "description": "Warms the catalog after deploys.",
                "isDraft": false,
            })
        );

        let draft = create_pull_request_body(NewPullRequest {
            source: "refs/heads/feature/cache",
            target: "refs/heads/main",
            title: "Draft change",
            description: "",
            draft: true,
            reviewers: Vec::new(),
        })
        .expect("draft body");
        assert_eq!(draft["sourceRefName"], "refs/heads/feature/cache");
        assert_eq!(draft["targetRefName"], "refs/heads/main");
        assert_eq!(draft["isDraft"], true);
        assert_eq!(draft["description"], "");
        assert!(
            draft.get("reviewers").is_none(),
            "a form with no reviewers sends no reviewers key"
        );

        let invalid = |source, target, title| {
            create_pull_request_body(NewPullRequest {
                source,
                target,
                title,
                description: "",
                draft: false,
                reviewers: Vec::new(),
            })
        };
        assert!(invalid("main", "main", "Same branch").is_err());
        assert!(invalid("MAIN", "main", "Same branch").is_err());
        assert!(invalid("   ", "main", "Missing source").is_err());
        assert!(invalid("feature/cache", "  ", "Missing target").is_err());
        assert!(invalid("feature/cache", "main", "   ").is_err());

        let parsed = parse_pull_request(
            &json!({
                "pullRequestId": 32001,
                "title": "Add a read-through cache",
                "description": "Warms the catalog after deploys.",
                "status": "active",
                "creationDate": "2026-12-01T10:00:00.000Z",
                "sourceRefName": "refs/heads/feature/cache",
                "targetRefName": "refs/heads/main",
                "isDraft": false,
                "repository": { "name": "Catalog" },
                "createdBy": {
                    "displayName": "Alex Doe",
                    "uniqueName": "alex@contoso.com"
                }
            }),
            "https://dev.azure.com/contoso",
            "Platform",
        )
        .expect("created PR parses");
        assert_eq!(parsed.id, 32001);
        assert_eq!(parsed.repo, "Catalog");
        assert_eq!(parsed.source, "feature/cache");
        assert_eq!(parsed.target, "main");
        assert_eq!(parsed.status, "active");
        assert!(!parsed.draft);
    }
    #[test]
    fn create_pull_request_body_dedupes_and_validates_reviewers() {
        let identity = |id: &str| IdentityRef {
            id: id.into(),
            display_name: "Reviewer".into(),
            unique_name: "reviewer@contoso.com".into(),
        };
        let body = create_pull_request_body(NewPullRequest {
            source: "feature/cache",
            target: "main",
            title: "Add reviewers",
            description: "Requested review from the platform team.",
            draft: false,
            reviewers: vec![
                identity(" id-1 "),
                identity("id-2"),
                identity("id-1"),
                identity("   "),
            ],
        });
        assert!(
            body.is_err(),
            "a reviewer without an identity id is rejected"
        );

        let body = create_pull_request_body(NewPullRequest {
            source: "feature/cache",
            target: "main",
            title: "Add reviewers",
            description: "",
            draft: false,
            reviewers: vec![identity(" id-1 "), identity("id-2"), identity("id-1")],
        })
        .expect("body");
        assert_eq!(
            body["reviewers"],
            json!([{ "id": "id-1" }, { "id": "id-2" }])
        );

        let many: Vec<IdentityRef> = (0..51)
            .map(|index| identity(&format!("id-{index}")))
            .collect();
        let too_many = create_pull_request_body(NewPullRequest {
            source: "feature/cache",
            target: "main",
            title: "Add reviewers",
            description: "",
            draft: false,
            reviewers: many,
        });
        assert_eq!(
            too_many.expect_err("more than 50 reviewers").to_string(),
            "A pull request can have at most 50 reviewers."
        );
    }
    #[test]
    fn completion_payload_carries_the_source_commit_and_strategy() {
        let body =
            completion_body("abc123", MergeStrategy::Squash, true, false, None).expect("body");
        assert_eq!(
            body,
            json!({
                "status": "completed",
                "lastMergeSourceCommit": { "commitId": "abc123" },
                "completionOptions": {
                    "mergeStrategy": "squash",
                    "deleteSourceBranch": true,
                }
            })
        );
        assert!(completion_body("", MergeStrategy::NoFastForward, false, false, None).is_err());
        assert!(completion_body("   ", MergeStrategy::Rebase, false, false, None).is_err());
    }
    #[test]
    fn force_completion_payload_sets_bypass_policy_and_reason() {
        let body = completion_body(
            "abc123",
            MergeStrategy::RebaseMerge,
            false,
            true,
            Some("hotfix approved by release owners"),
        )
        .expect("force body");
        assert_eq!(
            body,
            json!({
                "status": "completed",
                "lastMergeSourceCommit": { "commitId": "abc123" },
                "completionOptions": {
                    "mergeStrategy": "rebaseMerge",
                    "deleteSourceBranch": false,
                    "bypassPolicy": true,
                    "bypassReason": "hotfix approved by release owners",
                }
            })
        );

        let blank_reason = completion_body("abc123", MergeStrategy::Squash, true, true, Some("  "))
            .expect("blank reason body");
        assert_eq!(
            blank_reason["completionOptions"],
            json!({
                "mergeStrategy": "squash",
                "deleteSourceBranch": true,
                "bypassPolicy": true,
            }),
            "a blank reason is omitted while bypassPolicy stays explicit"
        );
    }
    #[test]
    fn snapshot_sections_only_requests_wanted_sections() {
        let urls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&urls);
        let rest = AzRest::test_with_mock(move |_method, url, _body, _accept, _limit| {
            seen.lock().expect("url log").push(url.to_string());
            Ok(MockReply::json(json!({ "value": [] })))
        });
        let org = Org::new("contoso", "https://dev.azure.com/contoso");
        let project = Project {
            org_url: org.url.clone(),
            org_name: org.name.clone(),
            name: "Platform".into(),
            id: "project-1".into(),
            description: String::new(),
            visibility: "private".into(),
            last_update: None,
            selected: true,
        };

        let full = rest.snapshot(&org, &project);
        assert_eq!(full.sections, SnapshotSections::ALL);
        assert!(full.errors.is_empty());
        assert_eq!(urls.lock().expect("url log").len(), 5);

        urls.lock().expect("url log").clear();
        let only = rest.snapshot_sections(&org, &project, SnapshotSections::RUNS_ONLY);
        assert_eq!(only.sections, SnapshotSections::RUNS_ONLY);
        assert!(only.repos.is_empty());
        assert!(only.prs_open.is_empty());
        assert!(only.prs_merged.is_empty());
        assert!(only.pipelines.is_empty());
        assert!(only.errors.is_empty(), "unrequested sections add no errors");
        let requested = urls.lock().expect("url log").clone();
        assert_eq!(requested.len(), 1, "only the runs request is issued");
        assert!(requested[0].contains("build/builds?"), "{}", requested[0]);
        assert!(!requested[0].contains("git/"));
        assert!(!requested[0].contains("build/definitions"));
    }
    #[test]
    fn runs_active_url_filters_to_active_statuses() {
        assert_eq!(
            runs_active_url("https://dev.azure.com/contoso/", "Platform", 120),
            "https://dev.azure.com/contoso/Platform/_apis/build/builds?$top=120&queryOrder=queueTimeDescending&statusFilter=inProgress,notStarted,postponed,cancelling&api-version=7.1"
        );
        let urls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&urls);
        let rest = AzRest::test_with_mock(move |_method, url, _body, _accept, _limit| {
            seen.lock().expect("url log").push(url.to_string());
            Ok(MockReply::json(json!({
                "value": [
                    {
                        "id": 8842,
                        "status": "inProgress",
                        "queueTime": "2026-11-29T08:00:00Z",
                        "definition": { "id": 101, "name": "Catalog CI" }
                    }
                ]
            })))
        });
        let runs = rest
            .runs_active("https://dev.azure.com/contoso", "Platform", 120)
            .expect("active runs");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].id, 8842);
        assert!(runs[0].running());
        let requested = urls.lock().expect("url log").clone();
        assert_eq!(requested.len(), 1);
        assert!(requested[0].contains("statusFilter=inProgress,notStarted,postponed,cancelling"));
    }
    #[test]
    fn snapshot_and_methods_are_available_for_org_inputs() {
        // Compile-time coverage for the provider surface the app uses.
        let org = Org::new("contoso", "https://dev.azure.com/contoso");
        assert_eq!(org.name, "contoso");
    }
    /// Read-only smoke test against the signed-in Azure CLI. Opt in with
    /// `DEBRIDGE_LIVE_TEST=1 DEBRIDGE_LIVE_ORG=contoso cargo test live_read_only_smoke -- --ignored`.
    #[test]
    #[ignore]
    fn live_read_only_smoke() {
        if std::env::var("DEBRIDGE_LIVE_TEST").is_err() {
            return;
        }
        let Some(org) = std::env::var("DEBRIDGE_LIVE_ORG").ok() else {
            return;
        };
        let Ok(org) = crate::az::normalize_org(&org) else {
            return;
        };
        let rest = AzRest::detect().expect("Azure CLI");
        let projects = rest.projects(&org.url).expect("projects");
        assert!(!projects.is_empty());
        let project = std::env::var("DEBRIDGE_LIVE_PROJECT")
            .ok()
            .and_then(|name| {
                projects
                    .iter()
                    .find(|project| project.name == name)
                    .cloned()
            })
            .or_else(|| projects.first().cloned())
            .expect("project");
        let snapshot = rest.snapshot(&org, &project);
        println!(
            "{} / {}: {} repos, {} open PRs, {} merged, {} pipelines, {} runs; errors: {:#?}",
            org.name,
            project.name,
            snapshot.repos.len(),
            snapshot.prs_open.len(),
            snapshot.prs_merged.len(),
            snapshot.pipelines.len(),
            snapshot.runs.len(),
            snapshot.errors
        );
        let sample_repo = snapshot
            .repos
            .iter()
            .find(|repo| repo.name == "GatewayApi")
            .or_else(|| snapshot.repos.first());
        if let Some(repo) = sample_repo {
            let tags = rest
                .tags(&org.url, &project.name, &repo.name)
                .expect("repository tags");
            println!(
                "tags for {}: {} ({:?})",
                repo.name,
                tags.len(),
                tags.first().map(|tag| (&tag.name, &tag.commit))
            );
            assert!(tags.iter().all(|tag| !tag.name.starts_with("refs/")));

            let branches = rest
                .branches(&org.url, &project.name, &repo.name)
                .expect("repository branches");
            println!(
                "branches for {}: {} ({:?})",
                repo.name,
                branches.len(),
                branches.first()
            );
            assert!(branches.iter().all(|branch| !branch.starts_with("refs/")));
        }
        if let Some(pr) = snapshot.prs_open.first() {
            let policies = rest
                .policies(&org.url, &project.name, &project.id, pr.id)
                .expect("policies");
            println!("policies for #{}: {}", pr.id, policies.len());
        }
        if let Some(run) = snapshot
            .runs
            .iter()
            .find(|run| run.status.eq_ignore_ascii_case("completed"))
        {
            let detail = rest
                .run_detail(&org.url, &project.name, run.id)
                .expect("run detail");
            assert!(detail.error.is_none(), "{:?}", detail.error);
        }
    }
    #[test]
    fn repository_commits_url_pages_and_filters_by_path() {
        let url = repo_commits_url(&RepoCommitsRequest {
            org_url: "https://dev.azure.com/contoso/",
            project: "Platform",
            repository: "Catalog Repo",
            reference: "feature/cache",
            kind: RepoRefKind::Branch,
            path_filter: Some("src/My File.cs"),
            top: 50,
            skip: 100,
        });
        assert!(url.contains("git/repositories/Catalog%20Repo/commits?"));
        assert!(url.contains("searchCriteria.itemVersion.version=feature%2Fcache"));
        assert!(url.contains("searchCriteria.itemVersion.versionType=branch"));
        assert!(url.contains("searchCriteria.itemPath=%2Fsrc%2FMy%20File.cs"));
        assert!(url.contains("searchCriteria.$top=50"));
        assert!(url.contains("searchCriteria.$skip=100"));
        assert!(url.ends_with("api-version=7.1"));

        let whole_ref = repo_commits_url(&RepoCommitsRequest {
            org_url: "https://dev.azure.com/contoso",
            project: "Platform",
            repository: "Catalog",
            reference: "v2.4.0",
            kind: RepoRefKind::Tag,
            path_filter: None,
            top: 50,
            skip: 0,
        });
        assert!(!whole_ref.contains("itemPath"));
        assert!(whole_ref.contains("versionType=tag"));
        assert!(whole_ref.contains("searchCriteria.$skip=0"));
    }
    #[test]
    fn parses_repository_commits_tolerantly() {
        let value = json!({
            "value": [
                {
                    "commitId": "9f2c4e1a7b8d3c5f6a0e2d4b8c1f3a5e7d9b0c2a",
                    "comment": "Bound the search page\n\nLarge results are sliced.",
                    "author": {
                        "name": "Mara Jensen",
                        "email": "mara@contoso.example",
                        "date": "2026-01-02T03:04:05Z"
                    },
                    "committer": { "date": "2026-01-02T04:05:06Z" },
                    "parents": ["p1", "", "p2"],
                    "remoteUrl": "https://dev.azure.com/contoso/Platform/_git/Catalog/commit/9f2c"
                },
                { "commitId": "", "comment": "skipped" },
                { "comment": "missing id is skipped" }
            ]
        });
        let commits = parse_repo_commits(&value);
        assert_eq!(commits.len(), 1);
        let commit = &commits[0];
        assert_eq!(commit.short_id(), "9f2c4e1a");
        assert_eq!(commit.summary(), "Bound the search page");
        assert_eq!(commit.body(), "Large results are sliced.");
        assert_eq!(commit.author_name, "Mara Jensen");
        assert_eq!(commit.author_email, "mara@contoso.example");
        assert_eq!(commit.authored, "2026-01-02T03:04:05Z");
        assert_eq!(commit.committed, "2026-01-02T04:05:06Z");
        assert_eq!(commit.parents, ["p1", "p2"]);
        assert!(commit.remote_url.is_some());

        let sparse = parse_repo_commit(&json!({ "commitId": "abc" })).expect("sparse commit");
        assert!(sparse.message.is_empty());
        assert_eq!(sparse.authored, "");
        assert!(sparse.parents.is_empty());
    }
    #[test]
    fn parses_commit_changes_with_types_and_omits_folders() {
        let value = json!({
            "changeCounts": { "Add": 1, "Edit": 2 },
            "changes": [
                {
                    "item": { "path": "/src/Catalog.Core/Search/ISearchIndex.cs", "gitObjectType": "blob" },
                    "changeType": "add"
                },
                {
                    "item": { "path": "/src/Catalog.Core/Products/ProductService.cs" },
                    "changeType": "edit"
                },
                {
                    "item": { "path": "/src/Catalog.Core", "isFolder": true, "gitObjectType": "tree" },
                    "changeType": "edit"
                },
                {
                    "item": { "path": "/src/Catalog.Core/Products", "gitObjectType": "tree" },
                    "changeType": "rename",
                    "originalPath": "/src/Catalog/Legacy"
                },
                {
                    "item": { "path": "/src/Catalog.Core/Search", "isFolder": true },
                    "changeType": "add"
                }
            ]
        });
        let (changes, truncated) = parse_commit_changes(&value);
        assert!(!truncated);
        assert_eq!(changes.len(), 2);
        assert_eq!(
            changes
                .iter()
                .find(|change| change.path == "/src/Catalog.Core/Products/ProductService.cs")
                .map(RepoCommitChange::label),
            Some("Edited")
        );
        assert!(
            changes.iter().all(|change| !change.is_folder),
            "folder placeholders are not changed-file entries: {changes:?}"
        );
        assert!(
            changes.iter().all(|change| !matches!(
                change.path.as_str(),
                "/src/Catalog.Core" | "/src/Catalog.Core/Products" | "/src/Catalog.Core/Search"
            )),
            "folder paths stay out of the change list: {changes:?}"
        );
        assert!(changes.iter().all(|change| change.path.starts_with('/')));
    }
    #[test]
    fn repo_commit_changes_url_requests_one_past_the_client_cap() {
        let url = repo_commit_changes_url(
            "https://dev.azure.com/contoso",
            "Platform",
            "Catalog",
            "9f2c4e1a",
        );
        assert!(
            url.ends_with("/commits/9f2c4e1a/changes?$top=1001&api-version=7.1"),
            "{url}"
        );
        let entries = (0..crate::explorer::MAX_COMMIT_CHANGES + 1)
            .map(|index| {
                json!({
                    "item": { "path": format!("/src/file-{index}.rs"), "gitObjectType": "blob" },
                    "changeType": "edit"
                })
            })
            .collect::<Vec<_>>();
        let (changes, truncated) = parse_commit_changes(&json!({ "changes": entries }));
        assert!(truncated);
        assert_eq!(changes.len(), crate::explorer::MAX_COMMIT_CHANGES);
        let exact = (0..crate::explorer::MAX_COMMIT_CHANGES)
            .map(|index| {
                json!({
                    "item": { "path": format!("/src/file-{index}.rs"), "gitObjectType": "blob" },
                    "changeType": "edit"
                })
            })
            .collect::<Vec<_>>();
        let (changes, truncated) = parse_commit_changes(&json!({ "changes": exact }));
        assert!(!truncated);
        assert_eq!(changes.len(), crate::explorer::MAX_COMMIT_CHANGES);
    }
    #[test]
    fn branch_stats_url_names_one_branch_and_base() {
        let url = branch_stats_url(
            "https://dev.azure.com/contoso/",
            "Platform",
            "Catalog",
            "feature/cache",
            Some("main"),
        );
        assert!(url.contains("git/repositories/Catalog/stats/branches?name=feature%2Fcache"));
        assert!(url.contains("baseVersionDescriptor.version=main"));
        assert!(url.contains("baseVersionDescriptor.versionType=branch"));
        assert!(url.ends_with("api-version=7.1"));

        let default_base = branch_stats_url(
            "https://dev.azure.com/contoso",
            "Platform",
            "Catalog",
            "main",
            None,
        );
        assert!(!default_base.contains("baseVersionDescriptor"));
    }
    #[test]
    fn parses_branch_stats_object_and_value_wrapper() {
        let value = json!({
            "name": "feature/cache",
            "aheadCount": 3,
            "behindCount": 1,
            "isBaseVersion": false,
            "commit": {
                "commitId": "9f2c4e1a7b8d3c5f6a0e2d4b8c1f3a5e7d9b0c2a",
                "comment": "Cache price snapshots",
                "author": { "name": "Ivo Petrov", "date": "2026-02-03T04:05:06Z" }
            }
        });
        let stats = parse_branch_stats(&value, "feature/cache").expect("stats");
        assert_eq!(stats.name, "feature/cache");
        assert_eq!(stats.commit, "9f2c4e1a");
        assert_eq!(stats.ahead, 3);
        assert_eq!(stats.behind, 1);
        assert_eq!(stats.author, "Ivo Petrov");
        assert_eq!(stats.authored, "2026-02-03T04:05:06Z");
        assert!(!stats.is_base_version);

        let wrapped =
            parse_branch_stats(&json!({ "value": [value] }), "fallback").expect("wrapped stats");
        assert_eq!(wrapped.name, "feature/cache");
        let fallback = parse_branch_stats(&json!({ "name": "" }), "main").expect("fallback name");
        assert_eq!(fallback.name, "main");
        assert_eq!(fallback.ahead, 0);
    }
    #[test]
    fn code_search_url_uses_the_search_host_and_encodes_every_scope() {
        assert_eq!(
            code_search_url("https://dev.azure.com/Contoso/", "Catalog Api").as_deref(),
            Some(
                "https://almsearch.dev.azure.com/contoso/Catalog%20Api/_apis/search/codesearchresults?api-version=7.1"
            )
        );
        assert_eq!(
            code_search_url(
                "https://contoso.visualstudio.com/DefaultCollection",
                "Platform"
            )
            .as_deref(),
            Some(
                "https://almsearch.dev.azure.com/contoso/Platform/_apis/search/codesearchresults?api-version=7.1"
            )
        );
        assert_eq!(
            code_search_url("https://dev.azure.com/contoso", "").as_deref(),
            Some(
                "https://almsearch.dev.azure.com/contoso/_apis/search/codesearchresults?api-version=7.1"
            )
        );
        assert!(
            code_search_url("https://example.test/contoso", "Platform").is_none(),
            "an arbitrary host cannot serve the Search API"
        );
        assert_eq!(code_search_org("https://dev.azure.com/Contoso"), "contoso");
        assert_eq!(
            code_search_org("https://contoso.visualstudio.com"),
            "contoso"
        );
        assert_eq!(code_search_org("https://example.test/contoso"), "");
    }
    #[test]
    fn code_search_body_scopes_the_project_repository_and_branch() {
        let body = code_search_body(&RepoCodeSearchRequest {
            org_url: "https://dev.azure.com/contoso",
            project: "Platform",
            repository: "Catalog",
            reference: "release/2.4",
            reference_kind: RepoRefKind::Branch,
            query: "  health  ",
            top: 50,
            skip: 100,
        });
        assert_eq!(body["searchText"], "health");
        assert_eq!(body["$top"], 50);
        assert_eq!(body["$skip"], 100);
        assert_eq!(body["filters"]["Project"], json!(["Platform"]));
        assert_eq!(body["filters"]["Repository"], json!(["Catalog"]));
        assert_eq!(body["filters"]["Branch"], json!(["release/2.4"]));
        assert!(
            body["filters"].get("Path").is_none(),
            "the Path filter stays out unless the reader narrows a folder"
        );
        assert!(body["$orderBy"].is_null(), "relevance order is explicit");
        assert_eq!(body["includeSnippet"], false);
    }
    #[test]
    fn code_search_parser_keeps_paths_hits_and_branch() {
        let value = json!({
            "count": 2,
            "infoCode": 0,
            "results": [
                {
                    "fileName": "Startup.cs",
                    "path": "/src/Catalog.Api/Startup.cs",
                    "project": { "name": "Platform" },
                    "repository": { "name": "Catalog" },
                    "versions": [{ "branchName": "main", "changeId": "abc" }],
                    "matches": {
                        "content": [
                            { "charOffset": 12, "length": 6 },
                            { "charOffset": 88, "length": 6 }
                        ],
                        "fileName": [{ "charOffset": 0, "length": -1 }]
                    }
                },
                {
                    "fileName": "architecture.md",
                    "path": "/docs/architecture.md",
                    "versions": [],
                    "matches": {}
                }
            ]
        });
        let page = parse_code_search(&value);
        assert_eq!(page.total, 2);
        assert!(page.info.is_none());
        assert_eq!(page.matches.len(), 2);
        let first = &page.matches[0];
        assert_eq!(first.path, "/src/Catalog.Api/Startup.cs");
        assert_eq!(first.name, "Startup.cs");
        assert_eq!(first.directory(), "/src/Catalog.Api");
        assert_eq!(first.project, "Platform");
        assert_eq!(first.repository, "Catalog");
        assert_eq!(first.branch, "main");
        assert_eq!(first.matches, 2);
        let second = &page.matches[1];
        assert_eq!(second.branch, "");
        assert_eq!(second.matches, 0);
        assert_eq!(second.project, "");
    }
    #[test]
    fn code_search_parser_tolerates_missing_fields_and_explains_info_codes() {
        let value = json!({
            "results": [
                { "path": "/src/main.rs" },
                {},
                { "path": "", "fileName": "ghost.cs" }
            ]
        });
        let page = parse_code_search(&value);
        assert_eq!(page.matches.len(), 1, "only a result with a path is kept");
        assert_eq!(
            page.matches[0].name, "main.rs",
            "the file name falls back to the path"
        );
        assert_eq!(page.total, 0, "a missing count is not invented");

        assert!(parse_code_search(&json!({})).matches.is_empty());
        assert!(parse_code_search(&json!(null)).matches.is_empty());

        assert!(code_search_info(0).is_none());
        assert!(code_search_info(1).is_some_and(|info| info.contains("rebuilt")));
        assert!(code_search_info(2).is_some_and(|info| info.contains("built")));
        assert!(code_search_info(8).is_some_and(|info| info.contains("maximum")));
        assert!(code_search_info(99).is_none());
        let page = parse_code_search(&json!({ "infoCode": 6, "results": [] }));
        assert!(page.info.is_some(), "an indexing account is explained once");
    }
    #[test]
    fn search_refusals_are_classified_as_an_unavailable_capability() {
        for status in [400u16, 401, 403, 404] {
            let error = AzRestError::Http {
                status,
                url: "https://almsearch.dev.azure.com/contoso/_apis/search/codesearchresults"
                    .into(),
                body: String::new(),
            };
            assert!(
                error.code_search_unavailable(),
                "HTTP {status} is unavailable"
            );
        }
        assert!(
            !AzRestError::Http {
                status: 500,
                url: "u".into(),
                body: String::new(),
            }
            .code_search_unavailable(),
            "a server failure stays retryable"
        );
        assert!(AzRestError::PatMissing.code_search_unavailable());
        assert!(AzRestError::PatRejected("denied".into()).code_search_unavailable());
        assert!(!AzRestError::Timeout("slow".into()).code_search_unavailable());
        assert!(AzRestError::CodeSearchUnavailable("off".into()).code_search_unavailable());
    }
    #[test]
    fn the_code_search_capability_is_remembered_per_organization() {
        let rest = AzRest::new();
        assert!(!rest.code_search_is_off("contoso"));
        rest.mark_code_search_off("contoso");
        assert!(rest.code_search_is_off("contoso"));
        assert!(
            !rest.code_search_is_off("fabrikam"),
            "another organization is unaffected"
        );
        rest.reset_code_search_capability("https://dev.azure.com/Contoso");
        assert!(
            !rest.code_search_is_off("contoso"),
            "an explicit retry forgets the answer"
        );
    }
    #[test]
    fn pending_approvals_query_is_project_scoped_pending_and_bounded() {
        let url = pending_approvals_url("https://dev.azure.com/contoso", "Platform Ops");
        assert_eq!(
            url,
            "https://dev.azure.com/contoso/Platform%20Ops/_apis/pipelines/approvals?state=pending&$expand=steps&top=100&api-version=7.1"
        );
        assert!(url.contains("state=pending"));
        assert!(url.contains("$expand=steps"));
        assert!(url.contains(&format!("top={MAX_PENDING_APPROVALS}")));
        assert!(
            !url.contains("buildId"),
            "the documented endpoint has no build filter"
        );
    }
    #[test]
    fn parses_pending_approvals_with_steps_identities_and_comments() {
        let value = json!({
            "count": 4,
            "value": [
                {
                    "id": "a5f4b1c2-6d3e-4f70-9a8b-1c2d3e4f5a6b",
                    "status": "pending",
                    "approvalType": "preDeploy",
                    "instructions": "  Check smoke tests  ",
                    "createdOn": "2026-11-29T08:00:00Z",
                    "lastModifiedOn": "2026-11-29T08:05:00Z",
                    "executionOrder": "anyOrder",
                    "minRequiredApprovers": 2,
                    "steps": [
                        {
                            "assignedApprover": {
                                "id": "id-1",
                                "displayName": "Marta Kovač",
                                "uniqueName": "marta@contoso.com"
                            },
                            "actualApprover": {
                                "id": "id-3",
                                "displayName": "Sam Lee"
                            },
                            "status": "approved",
                            "comment": "Looks good",
                            "order": 1,
                            "initiatedOn": "2026-11-29T08:01:00Z",
                            "lastModifiedOn": "2026-11-29T08:02:00Z",
                            "history": [
                                { "comment": "Reassigned" }
                            ]
                        },
                        {
                            "assignedApprover": { "displayName": "Alex Morgan" },
                            "status": "pending",
                            "order": 2
                        }
                    ],
                    "blockedApprovers": [
                        { "id": "id-9", "displayName": "Requester" },
                        { "displayName": " " }
                    ],
                    "buildId": 3120,
                    "pipelineId": 102,
                    "_links": { "self": { "href": "https://example.test/approval" } }
                },
                { "status": "pending" },
                { "id": "second", "status": "pending" }
            ]
        });
        let approvals = parse_pending_approvals(&value);
        assert_eq!(approvals.len(), 2);
        let first = &approvals[0];
        assert_eq!(first.id, "a5f4b1c2-6d3e-4f70-9a8b-1c2d3e4f5a6b");
        assert_eq!(first.status, "pending");
        assert_eq!(first.approval_type, "preDeploy");
        assert_eq!(first.instructions, "Check smoke tests");
        assert_eq!(first.execution_order, "anyOrder");
        assert_eq!(first.min_required_approvers, 2);
        assert_eq!(first.created_on, "2026-11-29T08:00:00Z");
        assert_eq!(first.last_modified_on, "2026-11-29T08:05:00Z");
        assert_eq!(first.steps.len(), 2);
        assert_eq!(first.steps[0].assigned_approver.label(), "Marta Kovač");
        assert_eq!(
            first.steps[0].actual_approver.as_ref().map(|id| id.label()),
            Some("Sam Lee".into())
        );
        assert_eq!(first.steps[0].comment, "Looks good");
        assert_eq!(first.steps[0].order, 1);
        assert_eq!(first.steps[0].initiated_on, "2026-11-29T08:01:00Z");
        assert_eq!(first.comments, vec!["Looks good", "Reassigned"]);
        assert_eq!(first.approver_names(), vec!["Marta Kovač", "Alex Morgan"]);
        assert_eq!(first.blocked_approvers.len(), 1);
        assert_eq!(first.blocked_approvers[0].label(), "Requester");
        assert_eq!(first.build_id, Some(3120));
        assert_eq!(first.pipeline_id, Some(102));
        assert!(first.is_pending());
        assert_eq!(approvals[1].id, "second");
        assert!(approvals[1].steps.is_empty());
    }
    #[test]
    fn approval_update_request_uses_the_documented_batch_body() {
        let (method, url, body) = approval_update_request(
            "https://dev.azure.com/contoso",
            "Platform",
            " a5f4b1c2-6d3e-4f70-9a8b-1c2d3e4f5a6b ",
            ApprovalDecision::Approve,
            "  Ready to deploy  ",
        )
        .expect("approve request");
        assert_eq!(method, Method::PATCH);
        assert_eq!(
            url,
            "https://dev.azure.com/contoso/Platform/_apis/pipelines/approvals?api-version=7.1"
        );
        assert_eq!(
            body,
            json!([
                {
                    "approvalId": "a5f4b1c2-6d3e-4f70-9a8b-1c2d3e4f5a6b",
                    "status": "approved",
                    "comment": "Ready to deploy"
                }
            ])
        );
        let (_, _, reject) = approval_update_request(
            "https://dev.azure.com/contoso",
            "Platform",
            "approval-1",
            ApprovalDecision::Reject,
            "   ",
        )
        .expect("reject request");
        assert_eq!(
            reject,
            json!([{ "approvalId": "approval-1", "status": "rejected" }])
        );
        assert!(
            approval_update_request(
                "https://dev.azure.com/contoso",
                "Platform",
                "  ",
                ApprovalDecision::Approve,
                ""
            )
            .is_err()
        );
        assert_eq!(ApprovalDecision::Reject.api_status(), "rejected");
    }
    #[test]
    fn artifacts_url_and_parser_keep_only_server_http_urls() {
        assert_eq!(
            artifacts_url("https://dev.azure.com/contoso", "Platform", 3120),
            "https://dev.azure.com/contoso/Platform/_apis/build/builds/3120/artifacts?api-version=7.1"
        );
        let value = json!({
            "value": [
                {
                    "id": 1,
                    "name": "drop",
                    "source": "Publish artifacts",
                    "resource": {
                        "type": "Container",
                        "url": "https://dev.azure.com/contoso/_apis/resources/drop",
                        "downloadUrl": "https://dev.azure.com/contoso/_apis/resources/drop/download"
                    }
                },
                {
                    "id": "2",
                    "name": "vstfs only",
                    "source": "Publish",
                    "resource": {
                        "type": "FileContainer",
                        "url": "vstfs:///Build/Artifact/2",
                        "downloadUrl": "javascript:alert(1)"
                    }
                },
                {
                    "name": "relative",
                    "resource": { "url": "/_apis/resources/relative" }
                },
                { "name": "  " }
            ]
        });
        let artifacts = parse_artifacts(&value);
        assert_eq!(artifacts.len(), 3);
        assert_eq!(artifacts[0].id, 1);
        assert_eq!(artifacts[0].name, "drop");
        assert_eq!(artifacts[0].artifact_type, "Container");
        assert_eq!(artifacts[0].source, "Publish artifacts");
        assert_eq!(
            artifacts[0].open_url,
            "https://dev.azure.com/contoso/_apis/resources/drop"
        );
        assert_eq!(
            artifacts[0].download_url,
            "https://dev.azure.com/contoso/_apis/resources/drop/download"
        );
        assert_eq!(artifacts[1].id, 2);
        assert!(artifacts[1].open_url.is_empty());
        assert!(artifacts[1].download_url.is_empty());
        assert_eq!(artifacts[2].name, "relative");
        assert!(artifacts[2].open_url.is_empty());
        assert!(parse_artifacts(&json!([])).is_empty());
        let many: Vec<Value> = (0..MAX_ARTIFACTS + 5)
            .map(|i| json!({ "id": i, "name": format!("a{i}") }))
            .collect();
        assert_eq!(
            parse_artifacts(&json!({ "value": many })).len(),
            MAX_ARTIFACTS
        );
    }
    #[test]
    fn test_result_summary_parses_counts_and_is_bounded() {
        let value = json!({
            "aggregatedResultsAnalysis": {
                "totalTests": 142,
                "resultsByOutcome": {
                    "Passed": { "count": 137 },
                    "Failed": { "count": 2 },
                    "Error": { "count": 1 },
                    "NotExecuted": { "count": 2 }
                }
            },
            "totalRunsCount": 3
        });
        let summary = parse_test_result_summary(&value).expect("summary");
        assert_eq!(
            summary,
            TestSummary {
                total: 142,
                passed: 137,
                failed: 3,
                skipped: 2,
                other: 0
            }
        );
        assert!(summary.has_failures());
        let missing_total = json!({
            "aggregatedResultsAnalysis": {
                "resultsByOutcome": {
                    "Passed": 10,
                    "Failed": { "count": 2 },
                    "Blocked": { "count": 1 }
                }
            }
        });
        let summary = parse_test_result_summary(&missing_total).expect("derived total");
        assert_eq!(summary.total, 13);
        assert_eq!(summary.other, 0);
        assert_eq!(summary.skipped, 1);
        assert!(parse_test_result_summary(&json!({})).is_none());
        assert!(parse_test_result_summary(&json!({ "aggregatedResultsAnalysis": null })).is_none());

        let test_summary_url =
            test_summary_url("https://dev.azure.com/contoso", "Platform Ops", 3120);
        assert_eq!(
            test_summary_url,
            "https://vstmr.dev.azure.com/contoso/Platform%20Ops/_apis/testresults/resultsummarybybuild?buildId=3120&api-version=7.1-preview.1"
        );
        let legacy = legacy_test_summary_url("https://dev.azure.com/contoso", "Platform Ops", 3120);
        assert_eq!(
            legacy,
            "https://dev.azure.com/contoso/Platform%20Ops/_apis/test/ResultSummaryByBuild?buildId=3120&api-version=7.1"
        );
        let runs = test_runs_url(
            "https://dev.azure.com/contoso",
            "Platform",
            "vstfs:///Build/Build/3120",
        );
        assert!(runs.contains("_apis/test/runs?buildUri=vstfs%3A%2F%2F%2FBuild%2FBuild%2F3120"));
        assert!(runs.contains("$top=100"));
        assert!(runs.contains("includeRunDetails=true"));
    }
    #[test]
    fn fallback_test_runs_summary_prefers_statistics_and_handles_missing_fields() {
        let value = json!({
            "value": [
                {
                    "id": 1,
                    "totalTests": 10,
                    "passedTests": 8,
                    "runStatistics": [
                        { "outcome": "Passed", "count": 8 },
                        { "outcome": "Failed", "count": 1 },
                        { "outcome": "NotExecuted", "count": 1 }
                    ]
                },
                {
                    "id": 2,
                    "totalTests": 5,
                    "passedTests": 4,
                    "unanalyzedTests": 1,
                    "notApplicableTests": 0
                },
                {
                    "id": 3,
                    "totalTests": 2,
                    "passedTests": 1
                }
            ]
        });
        let summary = parse_test_runs_summary(&value).expect("fallback summary");
        assert_eq!(summary.total, 17);
        assert_eq!(summary.passed, 13);
        assert_eq!(summary.failed, 2);
        assert_eq!(summary.skipped, 1);
        assert_eq!(summary.other, 1);
        assert!(parse_test_runs_summary(&json!({ "value": [] })).is_none());
        assert!(parse_test_runs_summary(&json!({})).is_none());
        let malformed = parse_test_runs_summary(&json!({
            "value": [{ "totalTests": -4, "passedTests": "bad" }]
        }))
        .expect("defensive zero summary");
        assert_eq!(malformed.total, 0);
        assert_eq!(malformed.passed, 0);
    }
    fn test_summary_payload(total: i32) -> Value {
        json!({
            "aggregatedResultsAnalysis": {
                "totalTests": total,
                "resultsByOutcome": { "Passed": { "count": total } }
            }
        })
    }
    #[test]
    fn test_summary_remembers_the_modern_route_after_success() {
        let urls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&urls);
        let rest = AzRest::test_with_mock(move |_method, url, _body, _accept, _limit| {
            seen.lock().expect("url log").push(url.to_string());
            if url.contains("vstmr.dev.azure.com") {
                Ok(MockReply::json(test_summary_payload(3)))
            } else {
                panic!("unexpected test-summary URL {url}")
            }
        });
        let org = "https://dev.azure.com/contoso";
        let first = rest
            .test_summary(org, "Platform", 42, "vstfs:///Build/Build/42")
            .expect("first summary")
            .expect("some summary");
        assert_eq!(first.total, 3);
        let second = rest
            .test_summary(org, "Platform", 42, "vstfs:///Build/Build/42")
            .expect("second summary")
            .expect("some summary");
        assert_eq!(second, first);
        let urls = urls.lock().expect("url log");
        assert_eq!(urls.len(), 2, "modern only on both calls: {urls:?}");
        assert!(urls.iter().all(|url| url.contains("vstmr.dev.azure.com")));
        assert!(!urls.iter().any(|url| url.contains("ResultSummaryByBuild")));
        assert_eq!(
            rest.remembered_test_summary_route("contoso"),
            Some(TestRoute::Modern)
        );
    }
    #[test]
    fn test_summary_remembers_a_legacy_only_route_per_organization() {
        let urls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&urls);
        let rest = AzRest::test_with_mock(move |_method, url, _body, _accept, _limit| {
            seen.lock().expect("url log").push(url.to_string());
            if url.contains("vstmr.dev.azure.com") {
                Ok(MockReply::status(500))
            } else if url.contains("ResultSummaryByBuild") {
                Ok(MockReply::json(test_summary_payload(7)))
            } else {
                panic!("unexpected test-summary URL {url}")
            }
        });
        let org = "https://dev.azure.com/contoso";
        let first = rest
            .test_summary(org, "Platform", 42, "")
            .expect("first summary")
            .expect("some summary");
        assert_eq!(first.total, 7);
        {
            let urls = urls.lock().expect("url log");
            assert_eq!(urls.len(), 2, "modern then legacy: {urls:?}");
            assert!(urls[0].contains("vstmr.dev.azure.com"));
            assert!(urls[1].contains("ResultSummaryByBuild"));
        }
        let second = rest
            .test_summary(org, "Platform", 42, "")
            .expect("second summary")
            .expect("some summary");
        assert_eq!(second, first);
        {
            let urls = urls.lock().expect("url log");
            assert_eq!(urls.len(), 3, "legacy only on the second call: {urls:?}");
            assert!(
                urls[2].contains("ResultSummaryByBuild"),
                "the failing modern route is skipped: {urls:?}"
            );
        }
        assert_eq!(
            rest.remembered_test_summary_route("contoso"),
            Some(TestRoute::Legacy)
        );

        // Another organization has its own route entry and probes modern first.
        let other = rest
            .test_summary("https://dev.azure.com/fabrikam", "Platform", 42, "")
            .expect("other org summary")
            .expect("some summary");
        assert_eq!(other.total, 7);
        {
            let urls = urls.lock().expect("url log");
            assert_eq!(
                urls.len(),
                5,
                "fabrikam probes modern then legacy: {urls:?}"
            );
            assert!(urls[3].contains("vstmr.dev.azure.com/fabrikam"));
            assert!(urls[4].contains("fabrikam"));
            assert!(urls[4].contains("ResultSummaryByBuild"));
        }
        assert_eq!(
            rest.remembered_test_summary_route("fabrikam"),
            Some(TestRoute::Legacy)
        );

        rest.reset_test_summary_route("https://dev.azure.com/Contoso");
        assert_eq!(rest.remembered_test_summary_route("contoso"), None);
        assert_eq!(
            rest.remembered_test_summary_route("fabrikam"),
            Some(TestRoute::Legacy)
        );
        rest.test_summary(org, "Platform", 42, "")
            .expect("after reset");
        let urls = urls.lock().expect("url log");
        assert_eq!(urls.len(), 7, "a reset org probes modern first: {urls:?}");
        assert!(urls[5].contains("vstmr.dev.azure.com/contoso"));
        assert!(urls[6].contains("contoso"));
        assert!(urls[6].contains("ResultSummaryByBuild"));
    }
    #[test]
    fn test_summary_runs_fallback_is_never_cached_as_a_summary_route() {
        let urls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&urls);
        let rest = AzRest::test_with_mock(move |_method, url, _body, _accept, _limit| {
            seen.lock().expect("url log").push(url.to_string());
            if url.contains("vstmr.dev.azure.com") || url.contains("ResultSummaryByBuild") {
                Ok(MockReply::status(500))
            } else if url.contains("/test/runs?") {
                Ok(MockReply::json(json!({
                    "value": [{ "totalTests": 5, "passedTests": 5 }]
                })))
            } else {
                panic!("unexpected test-summary URL {url}")
            }
        });
        let org = "https://dev.azure.com/contoso";
        let uri = "vstfs:///Build/Build/42";
        let first = rest
            .test_summary(org, "Platform", 42, uri)
            .expect("runs fallback summary")
            .expect("some summary");
        assert_eq!(first.total, 5);
        assert_eq!(rest.remembered_test_summary_route("contoso"), None);
        {
            let urls = urls.lock().expect("url log");
            assert_eq!(urls.len(), 3, "modern then legacy then runs: {urls:?}");
            assert!(urls[0].contains("vstmr.dev.azure.com"));
            assert!(urls[1].contains("ResultSummaryByBuild"));
            assert!(urls[2].contains("/test/runs?"));
        }
        let second = rest
            .test_summary(org, "Platform", 42, uri)
            .expect("second runs fallback summary")
            .expect("some summary");
        assert_eq!(second, first);
        assert_eq!(rest.remembered_test_summary_route("contoso"), None);
        let urls = urls.lock().expect("url log");
        assert_eq!(urls.len(), 6, "both summary routes retried: {urls:?}");
        assert!(
            urls[3].contains("vstmr.dev.azure.com"),
            "modern is still first when nothing was cached: {urls:?}"
        );
    }
    #[test]
    fn full_log_parsing_uses_the_higher_cap_and_text_serialization_is_plain() {
        let lines: Vec<String> = (0..MAX_LOG_LINES + 50)
            .map(|i| format!("line {i}"))
            .collect();
        let value = json!({ "count": lines.len(), "value": lines });
        let short = parse_log_lines(&value);
        assert_eq!(short.len(), MAX_LOG_LINES + 1);
        assert_eq!(short[0], "… earlier lines omitted …");
        let full = parse_log_lines_capped(&value, MAX_FULL_LOG_LINES);
        assert_eq!(full.len(), MAX_LOG_LINES + 50);
        assert_eq!(full[0], "line 0");

        let huge: Vec<String> = (0..MAX_FULL_LOG_LINES + 5)
            .map(|i| format!("line {i}"))
            .collect();
        let value = json!({ "value": huge });
        let bounded = parse_log_lines_capped(&value, MAX_FULL_LOG_LINES);
        assert_eq!(bounded.len(), MAX_FULL_LOG_LINES + 1);
        assert_eq!(bounded[0], "… earlier lines omitted …");
        assert_eq!(bounded[1], "line 5");

        assert_eq!(crate::model::log_text(&full[..2]), "line 0\nline 1\n");
    }
    #[test]
    fn git_ref_name_validation_trims_accepts_prefixes_and_rejects_bad_refs() {
        assert_eq!(
            validate_git_ref_name(RepoRefKind::Branch, "  feature/Catalog-Cache  ").unwrap(),
            "feature/Catalog-Cache"
        );
        assert_eq!(
            validate_git_ref_name(RepoRefKind::Branch, "refs/heads/release/2.4").unwrap(),
            "release/2.4"
        );
        assert_eq!(
            validate_git_ref_name(RepoRefKind::Tag, "refs/tags/v2.4.0-beta.2").unwrap(),
            "v2.4.0-beta.2"
        );
        for bad in [
            "",
            "   ",
            "bad name",
            "bad\nname",
            "a..b",
            "a@{b",
            "/leading",
            "trailing/",
            "a//b",
            "a.lock",
            "a/.hidden",
            "a.",
            "a~b",
            "a^b",
            "a:b",
            "a?b",
            "a*b",
            "a[b",
            "a\\b",
            "@",
        ] {
            assert!(
                validate_git_ref_name(RepoRefKind::Branch, bad).is_err(),
                "{bad:?} must be rejected"
            );
        }
        assert!(validate_git_ref_name(RepoRefKind::Branch, "refs/tags/v1").is_err());
        assert!(validate_git_ref_name(RepoRefKind::Tag, "refs/heads/main").is_err());
        assert!(validate_git_ref_name(RepoRefKind::Tag, &"a".repeat(201)).is_err());
        assert!(validate_git_object_id("abc").is_err());
        assert!(validate_git_object_id("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz").is_err());
        assert!(validate_git_object_id(ZERO_GIT_OBJECT_ID).is_err());
        assert_eq!(
            validate_git_object_id(" 9F2C4E1A7B8D3C5F6A0E2D4B8C1F3A5E7D9B0C2A ").unwrap(),
            "9f2c4e1a7b8d3c5f6a0e2d4b8c1f3a5e7d9b0c2a"
        );
    }
    #[test]
    fn ref_update_bodies_use_the_documented_refs_update_shape() {
        let commit = "9f2c4e1a7b8d3c5f6a0e2d4b8c1f3a5e7d9b0c2a";
        let body = create_ref_body(RepoRefKind::Branch, " feature/new ", commit).unwrap();
        assert_eq!(
            body,
            json!([{
                "name": "refs/heads/feature/new",
                "oldObjectId": ZERO_GIT_OBJECT_ID,
                "newObjectId": commit,
            }])
        );
        let body = create_ref_body(RepoRefKind::Tag, "v2.5.0", commit).unwrap();
        assert_eq!(body[0]["name"], "refs/tags/v2.5.0");
        let body = delete_ref_body(RepoRefKind::Branch, "feature/new", commit).unwrap();
        assert_eq!(
            body,
            json!([{
                "name": "refs/heads/feature/new",
                "oldObjectId": commit,
                "newObjectId": ZERO_GIT_OBJECT_ID,
            }])
        );
        let body = delete_ref_body(RepoRefKind::Tag, "v2.5.0", commit).unwrap();
        assert_eq!(body[0]["name"], "refs/tags/v2.5.0");
        assert!(create_ref_body(RepoRefKind::Branch, "bad..name", commit).is_err());
        assert!(create_ref_body(RepoRefKind::Branch, "ok", "short").is_err());
        assert!(delete_ref_body(RepoRefKind::Tag, "v1", ZERO_GIT_OBJECT_ID).is_err());
    }
    #[test]
    fn ref_update_url_encodes_org_project_repository_and_version() {
        let url = git_ref_update_url("https://dev.azure.com/Contoso/", "Catalog Api", "repo/one");
        assert_eq!(
            url,
            "https://dev.azure.com/Contoso/Catalog%20Api/_apis/git/repositories/repo%2Fone/refs?api-version=7.1"
        );
    }
    #[test]
    fn ref_update_parser_accepts_ok_and_surfaces_rejections() {
        assert_eq!(
            parse_ref_update_result(&json!([
                { "name": "refs/heads/x", "success": true, "updateStatus": "ok" }
            ]))
            .unwrap(),
            None
        );
        assert_eq!(
            parse_ref_update_result(&json!({
                "count": 1,
                "value": [{ "success": true, "updateStatus": "ok" }]
            }))
            .unwrap(),
            None
        );
        let message = parse_ref_update_result(&json!({
            "value": [{
                "success": false,
                "updateStatus": "rejectedByPolicy",
                "customMessage": "Policy blocks this branch."
            }]
        }))
        .unwrap()
        .expect("rejection message");
        assert_eq!(message, "Policy blocks this branch.");
        let message = parse_ref_update_result(&json!([{
            "success": false,
            "updateStatus": "staleOldObjectId"
        }]))
        .unwrap()
        .expect("stale message");
        assert!(message.contains("Refresh"));
        assert!(parse_ref_update_result(&json!("unexpected")).is_err());
        assert_eq!(parse_ref_update_result(&json!(null)).unwrap(), None);
    }
    #[test]
    fn file_push_body_creates_branch_or_updates_using_the_base_commit() {
        let commit = "9f2c4e1a7b8d3c5f6a0e2d4b8c1f3a5e7d9b0c2a";
        let body = file_push_body(
            "src/Catalog.Api/Startup.cs",
            "# Café\r\nline two\r\n",
            " edit/startup ",
            commit,
            "  Update Startup.cs  ",
        )
        .unwrap();
        assert_eq!(
            body["refUpdates"],
            json!([{
                "name": "refs/heads/edit/startup",
                "oldObjectId": commit,
            }])
        );
        assert_eq!(body["commits"][0]["comment"], "Update Startup.cs");
        assert_eq!(
            body["commits"][0]["changes"][0],
            json!({
                "changeType": "edit",
                "item": { "path": "/src/Catalog.Api/Startup.cs" },
                "newContent": {
                    "content": "# Café\r\nline two\r\n",
                    "contentType": "rawtext",
                },
            })
        );
        // Direct commit to an existing branch uses the same push shape and old commit.
        let direct = file_push_body(
            "/README.md",
            "text",
            "feature/cache",
            commit,
            "Update README.md",
        )
        .unwrap();
        assert_eq!(direct["refUpdates"][0]["name"], "refs/heads/feature/cache");
        assert_eq!(direct["refUpdates"][0]["oldObjectId"], commit);
        assert!(file_push_body("/README.md", "text", "bad..name", commit, "msg").is_err());
        assert!(file_push_body("/", "text", "edit/x", commit, "msg").is_err());
        assert!(file_push_body("/README.md", "text", "edit/x", "short", "msg").is_err());
        assert!(file_push_body("/README.md", "text", "edit/x", commit, "  ").is_err());
    }

    #[test]
    fn suggested_file_edit_branch_slugifies_and_stays_valid() {
        assert_eq!(suggested_file_edit_branch("/README.md"), "edit/readme");
        assert_eq!(
            suggested_file_edit_branch("/src/Catalog.Api/Startup.cs"),
            "edit/startup"
        );
        assert_eq!(
            suggested_file_edit_branch("/docs/Release Notes (2026).md"),
            "edit/release-notes-2026"
        );
        assert_eq!(suggested_file_edit_branch("/.env"), "edit/env");
        for path in ["/README.md", "/a b/c___d.txt", "/Café.md", "/"] {
            let name = suggested_file_edit_branch(path);
            assert!(
                validate_git_ref_name(RepoRefKind::Branch, &name).is_ok(),
                "{path} -> {name}"
            );
        }
    }

    #[test]
    fn file_push_outcome_parses_commit_and_reports_actionable_failures() {
        let commit = "beef67802b97da2a274df88855065b110f232973f";
        let outcome = parse_file_push_outcome(&json!({
            "commits": [{ "commitId": commit }],
            "refUpdates": [{
                "name": "refs/heads/edit/readme",
                "oldObjectId": "0000000000000000000000000000000000000000",
                "newObjectId": commit
            }]
        }))
        .unwrap();
        assert_eq!(outcome.commit_id, commit);
        assert_eq!(outcome.new_object_id, commit);
        assert_eq!(outcome.ref_name, "refs/heads/edit/readme");

        let stale = parse_file_push_outcome(&json!({
            "refUpdates": [{ "success": false, "updateStatus": "staleOldObjectId" }]
        }))
        .unwrap_err();
        assert!(stale.is_stale());
        assert!(stale.message().contains("Reload"));

        let policy = parse_file_push_outcome(&json!({
            "refUpdates": [{ "success": false, "updateStatus": "rejectedByPolicy" }]
        }))
        .unwrap_err();
        assert!(!policy.is_stale());
        assert!(policy.message().contains("branch policies"));

        let permission = map_repo_file_push_error(AzRestError::Http {
            status: 403,
            url: "https://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog/pushes"
                .into(),
            body: "denied".into(),
        });
        assert!(permission.is_permission());
        assert!(permission.message().contains("Code (write) permission"));
        assert!(!permission.message().contains("https://"));

        let stale_http = map_repo_file_push_error(AzRestError::Http {
            status: 400,
            url: "https://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog/pushes"
                .into(),
            body: "TF401028: The reference has already been updated.".into(),
        });
        assert!(stale_http.is_stale());
        assert!(!stale_http.message().contains("TF401028"));
    }

    #[test]
    fn parse_tags_keeps_raw_object_id_and_peeled_commit_id() {
        let value = json!({
            "value": [
                {
                    "name": "refs/tags/v2.4.0",
                    "objectId": "1111111111111111111111111111111111111111",
                    "peeledObjectId": "2222222222222222222222222222222222222222"
                },
                {
                    "name": "refs/tags/v2.3.0",
                    "objectId": "3333333333333333333333333333333333333333"
                }
            ]
        });
        let tags = parse_tags(&value);
        let annotated = tags.iter().find(|tag| tag.name == "v2.4.0").unwrap();
        assert_eq!(
            annotated.object_id,
            "1111111111111111111111111111111111111111"
        );
        assert_eq!(
            annotated.commit_id,
            "2222222222222222222222222222222222222222"
        );
        assert_eq!(annotated.commit, "22222222");
        let lightweight = tags.iter().find(|tag| tag.name == "v2.3.0").unwrap();
        assert_eq!(lightweight.object_id, lightweight.commit_id);
        assert_eq!(
            lightweight.commit_id,
            "3333333333333333333333333333333333333333"
        );
    }
    #[test]
    fn parses_group_reviewers_and_keeps_old_cached_reviewers_compatible() {
        let value = json!({
            "pullRequestId": 51,
            "title": "Group review",
            "status": "active",
            "repository": { "name": "Catalog" },
            "reviewers": [
                {
                    "id": "group-platform",
                    "displayName": "Platform Reviewers",
                    "uniqueName": "platform-reviewers@contoso.com",
                    "vote": 0,
                    "isRequired": true,
                    "isContainer": true,
                    "descriptor": "aadgp.platform"
                },
                {
                    "id": "user-sam",
                    "displayName": "Sam",
                    "uniqueName": "sam@contoso.com",
                    "vote": 0
                }
            ]
        });
        let pr = parse_pull_request(&value, "https://dev.azure.com/contoso", "Platform")
            .expect("pull request");
        let group = pr
            .reviewers
            .iter()
            .find(|reviewer| reviewer.id == "group-platform")
            .expect("group reviewer");
        assert!(group.is_container);
        assert_eq!(group.descriptor, "aadgp.platform");
        assert!(group.required);
        let individual = pr
            .reviewers
            .iter()
            .find(|reviewer| reviewer.id == "user-sam")
            .expect("individual reviewer");
        assert!(!individual.is_container);
        assert!(individual.descriptor.is_empty());

        // Older cached snapshots lack isContainer/descriptor and default to an individual.
        let legacy: Reviewer = serde_json::from_value(json!({
            "id": "user-old",
            "name": "Old Reviewer",
            "unique_name": "old@contoso.com",
            "vote": 0,
            "required": false
        }))
        .expect("legacy reviewer");
        assert!(!legacy.is_container);
        assert!(legacy.descriptor.is_empty());
    }

    #[test]
    fn graph_group_expansion_urls_and_parsers_match_documented_shapes() {
        assert_eq!(
            graph_descriptor_url("https://dev.azure.com/contoso", "group-1"),
            "https://vssps.dev.azure.com/contoso/_apis/graph/descriptors/group-1?api-version=7.1"
        );
        assert_eq!(
            graph_memberships_url("https://dev.azure.com/contoso", "aadgp.abc"),
            "https://vssps.dev.azure.com/contoso/_apis/graph/Memberships/aadgp.abc?direction=Down&depth=1&api-version=7.1-preview.1"
        );
        assert_eq!(
            graph_subject_lookup_url("https://dev.azure.com/contoso"),
            "https://vssps.dev.azure.com/contoso/_apis/graph/subjectlookup?api-version=7.1-preview.1"
        );
        assert_eq!(
            parse_graph_descriptor(&json!({ "value": "aadgp.abc" })),
            Some("aadgp.abc".into())
        );
        assert_eq!(
            parse_graph_descriptor(&json!("aadgp.abc")),
            Some("aadgp.abc".into())
        );
        assert_eq!(parse_graph_descriptor(&json!({ "value": "" })), None);

        let memberships = json!({
            "count": 3,
            "value": [
                { "containerDescriptor": "aadgp.abc", "memberDescriptor": "aad.user-1" },
                { "containerDescriptor": "aadgp.abc", "memberDescriptor": "aad.user-2" },
                { "containerDescriptor": "aadgp.abc", "memberDescriptor": "aad.user-1" }
            ]
        });
        let descriptors =
            parse_membership_member_descriptors(&memberships).expect("membership descriptors");
        assert_eq!(descriptors, vec!["aad.user-1", "aad.user-2"]);

        let lookup = json!({
            "count": 2,
            "value": {
                "aad.user-1": {
                    "subjectKind": "user",
                    "displayName": "Alex Morgan",
                    "principalName": "alex@contoso.com",
                    "mailAddress": "alex@contoso.com",
                    "originId": "origin-alex"
                },
                "aad.user-2": {
                    "subjectKind": "user",
                    "displayName": "Sam Okafor",
                    "principalName": "sam@contoso.com"
                }
            }
        });
        let subjects = parse_subject_lookup(&lookup).expect("subjects");
        assert_eq!(subjects.len(), 2);
        let alex = &subjects["aad.user-1"];
        assert_eq!(alex.display_name, "Alex Morgan");
        assert_eq!(alex.unique_name, "alex@contoso.com");
        assert_eq!(alex.mail, "alex@contoso.com");
        assert_eq!(alex.subject_kind, "user");
        assert!(parse_membership_member_descriptors(&json!({})).is_err());
        assert!(parse_subject_lookup(&json!({ "value": [] })).is_err());
    }

    #[test]
    fn graph_group_errors_are_concise_and_empty_requests_never_hit_the_network() {
        let forbidden = concise_group_error(
            AzRestError::Http {
                status: 403,
                url: "https://vssps.dev.azure.com/contoso/_apis/graph/Memberships/x".into(),
                body: "<html>long body</html>".into(),
            },
            "read reviewer group members",
        );
        assert!(forbidden.message().contains("Graph (Read)"));
        assert!(!forbidden.message().contains("long body"));
        assert!(!forbidden.message().contains("_apis/graph"));

        let missing = concise_group_error(
            AzRestError::Http {
                status: 404,
                url: "https://vssps.dev.azure.com/contoso/x".into(),
                body: String::new(),
            },
            "find the reviewer group",
        );
        assert!(
            missing
                .message()
                .contains("could not find the reviewer group")
        );
        let unauthorized = concise_group_error(
            AzRestError::Http {
                status: 401,
                url: "https://vssps.dev.azure.com/contoso/x".into(),
                body: String::new(),
            },
            "read reviewer group members",
        );
        assert!(unauthorized.message().contains("rejected the credential"));
        let malformed = concise_group_error(
            AzRestError::Malformed("invalid JSON".into()),
            "resolve reviewer group members",
        );
        assert_eq!(
            malformed.message(),
            "Azure DevOps returned unexpected output. graph data was unexpected while trying to resolve reviewer group members."
        );

        let empty = AzRest::new()
            .group_members("https://dev.azure.com/contoso", "", "")
            .expect_err("empty group must be rejected");
        assert!(empty.message().contains("Choose a reviewer group"));
    }
}
