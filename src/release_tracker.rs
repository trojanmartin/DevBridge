//! Read-only ReleaseTracker client and platform-release evidence classification.
//!
//! ReleaseTracker is an internal service that classifies platform manifests, merged pull
//! requests and Jira links. DevBridge only issues `GET` requests: there is no release creation,
//! RC creation, deployment or Jira write path in this module.
//!
//! The list endpoint is cheap. `/api/releases/{version}` gathers delivery evidence and is
//! loaded lazily for the selected release only. `/api/releases/jira-references` is batched for
//! the visible list rows.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::time::Duration;

use reqwest::StatusCode;
use reqwest::blocking::Client;
use reqwest::header::ACCEPT;
use serde::{Deserialize, Serialize};

use crate::model::encode_component;

/// ReleaseTracker's base URL is a placeholder. Configure your deployment in Settings, where it
/// is stored as `release_tracker_url`.
pub const DEFAULT_BASE_URL: &str = "https://release-tracker.example.com";
/// `User-Agent` sent with every ReleaseTracker request.
pub const USER_AGENT: &str = "DevBridge/0.1";
/// Jira component names that scope the Platform release view by default. ReleaseTracker does not
/// expose a Jira component, so this is a configurable Jira-side filter persisted in Settings.
pub const DEFAULT_PLATFORM_COMPONENTS: &str = "Platform";

const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Summary row from `GET /api/releases`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseManifest {
    pub version: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub manifest_url: String,
    #[serde(default)]
    pub commit_id: String,
    #[serde(default)]
    pub committed_at: Option<String>,
    #[serde(default)]
    pub platform_helm_version: String,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub components: Vec<ReleaseComponent>,
    #[serde(default)]
    pub jira_key: Option<String>,
    #[serde(default)]
    pub jira_url: Option<String>,
}

impl ReleaseManifest {
    /// A platform release is stable when no component and not the platform Helm chart carries an
    /// RC selector. This mirrors ReleaseTracker's backend classifier instead of the list UI.
    pub fn is_stable(&self) -> bool {
        !self
            .platform_helm_version
            .to_ascii_lowercase()
            .contains("-rc")
            && self.components.iter().all(|component| {
                !component
                    .requested_version
                    .to_ascii_lowercase()
                    .contains("-rc")
            })
    }

    pub fn changed_services(&self) -> usize {
        self.components
            .iter()
            .filter(|component| component.is_changed)
            .count()
    }

    /// Components configured with an RC selector or explicitly flagged as a release candidate.
    /// Used as a compact readiness hint on the Dashboard; stability still follows [`Self::is_stable`].
    pub fn rc_components(&self) -> usize {
        self.components
            .iter()
            .filter(|component| {
                component.is_release_candidate
                    || component
                        .requested_version
                        .to_ascii_lowercase()
                        .contains("-rc")
            })
            .count()
    }
}

/// A component entry. The list endpoint and detail endpoint return slightly different shapes;
/// nullable delivery fields are optional so one model parses both.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseComponent {
    #[serde(default)]
    pub image_name: String,
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub requested_version: String,
    #[serde(default)]
    pub is_changed: bool,
    #[serde(default)]
    pub is_release_candidate: bool,
    #[serde(default)]
    pub source_branch: String,
    #[serde(default)]
    pub resolved_version: Option<String>,
    #[serde(default)]
    pub service_key: Option<String>,
    #[serde(default)]
    pub service_display_name: Option<String>,
    #[serde(default)]
    pub azure_project: Option<String>,
    #[serde(default)]
    pub source_commit: Option<String>,
    #[serde(default)]
    pub candidate_kind: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub requires_preparation: bool,
    #[serde(default)]
    pub build_id: Option<i64>,
    #[serde(default)]
    pub build_url: Option<String>,
    #[serde(default)]
    pub build_tag: Option<String>,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub commits: Vec<ReleaseCommit>,
    #[serde(default)]
    pub missing_commits: Vec<ReleaseCommit>,
    #[serde(default)]
    pub jira_key: Option<String>,
    #[serde(default)]
    pub jira_url: Option<String>,
    #[serde(default)]
    pub tickets: Vec<serde_json::Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCommit {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub committed_at: Option<String>,
    #[serde(default)]
    pub is_maintenance: bool,
}

/// Full `GET /api/releases/{version}` payload.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseDetail {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub base_version: Option<String>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub platform_helm_version: String,
    #[serde(default)]
    pub platform_helm_changed: bool,
    #[serde(default)]
    pub manifest_yaml: String,
    #[serde(default)]
    pub git_path: Option<String>,
    #[serde(default)]
    pub git_branch: Option<String>,
    #[serde(default)]
    pub git_commit: Option<String>,
    #[serde(default)]
    pub git_url: Option<String>,
    #[serde(default)]
    pub git_commit_url: Option<String>,
    #[serde(default)]
    pub pull_request_id: Option<i64>,
    #[serde(default)]
    pub pull_request_url: Option<String>,
    #[serde(default)]
    pub jira_key: Option<String>,
    #[serde(default)]
    pub jira_url: Option<String>,
    #[serde(default)]
    pub jira: Option<ReleaseJiraInformation>,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub last_synchronized_at: Option<String>,
    #[serde(default)]
    pub is_imported: bool,
    #[serde(default)]
    pub attention_reason: Option<String>,
    #[serde(default)]
    pub components: Vec<ReleaseComponent>,
    #[serde(default)]
    pub pull_requests: Vec<ReleasePullRequest>,
}

impl ReleaseDetail {
    /// Stable when the API state says Stable and no Helm selector or component version is an RC.
    pub fn is_stable(&self) -> bool {
        self.state.eq_ignore_ascii_case("stable")
            && !self
                .platform_helm_version
                .to_ascii_lowercase()
                .contains("-rc")
            && self.components.iter().all(|component| {
                !component
                    .requested_version
                    .to_ascii_lowercase()
                    .contains("-rc")
            })
    }

    pub fn fix_versions(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.jira
            .as_ref()
            .map(|jira| {
                jira.fix_versions
                    .iter()
                    .map(|version| version.trim())
                    .filter(|version| !version.is_empty())
                    .filter(|version| seen.insert(version.to_ascii_lowercase()))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn changed_services(&self) -> usize {
        self.components
            .iter()
            .filter(|component| component.is_changed)
            .count()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseJiraInformation {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub fix_versions: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleasePullRequest {
    #[serde(default)]
    pub service_display_name: String,
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub source_branch: String,
    #[serde(default)]
    pub target_branch: String,
    #[serde(default)]
    pub merge_commit_id: Option<String>,
    #[serde(default)]
    pub jira_keys: Vec<String>,
    #[serde(default)]
    pub created_by: Option<String>,
    #[serde(default)]
    pub jira_issues: Option<Vec<ReleaseJiraIssue>>,
    #[serde(default)]
    pub is_maintenance: bool,
    /// Azure DevOps pull-request status when the payload includes one. ReleaseTracker normally
    /// lists merged release PRs only, so an absent status is treated as merged. `status` is
    /// accepted as an alias because Azure DevOps itself names the field `status`; non-string
    /// values are ignored rather than failing the whole release detail.
    #[serde(
        default,
        alias = "status",
        deserialize_with = "deserialize_pull_request_state"
    )]
    pub state: Option<String>,
}

fn deserialize_pull_request_state<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| value.as_str().map(str::to_string)))
}

impl ReleasePullRequest {
    /// Release evidence normally contains merged PRs. When ReleaseTracker (or a fixture) supplies
    /// an explicit Azure DevOps state, only completed/merged values count as merged.
    pub fn is_merged(&self) -> bool {
        match self
            .state
            .as_deref()
            .map(str::trim)
            .filter(|state| !state.is_empty())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            None => true,
            Some("completed" | "merged") => true,
            Some(_) => false,
        }
    }

    pub fn state_label(&self) -> &str {
        if self.is_merged() { "Merged" } else { "Open" }
    }

    /// Every Jira key this PR carries, from both the key list and the issue summaries. Matching
    /// is case-insensitive because Jira keys are upper-case but upstream data can vary.
    pub fn all_jira_keys(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for key in self
            .jira_keys
            .iter()
            .chain(self.jira_issues.iter().flatten().map(|issue| &issue.key))
        {
            let key = key.trim();
            if key.is_empty() {
                continue;
            }
            if seen.insert(key.to_ascii_lowercase()) {
                out.push(key.to_string());
            }
        }
        out
    }

    pub fn has_jira(&self) -> bool {
        !self.all_jira_keys().is_empty()
    }

    /// URL is the stable identity across multi-image services. Fall back to the service and PR
    /// id when an upstream payload omits the URL.
    pub fn dedupe_key(&self) -> String {
        let url = self.url.trim().trim_end_matches('/').to_ascii_lowercase();
        if !url.is_empty() {
            format!("url:{url}")
        } else {
            format!(
                "id:{}:{}",
                self.service_display_name.to_ascii_lowercase(),
                self.id
            )
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseJiraIssue {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub url: String,
}

/// Per-version Jira release item from `GET /api/releases/jira-references`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseJiraReference {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub fix_versions: Vec<String>,
}

/// A compact, display-only Jira issue for the fix-version gap panel.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseJiraItem {
    pub key: String,
    pub summary: String,
    pub status: String,
    pub assignee: Option<String>,
    pub issue_type: String,
    pub url: String,
    #[serde(default)]
    pub fix_versions: Vec<String>,
    /// Jira component names. Empty for issues cached before components were requested.
    #[serde(default)]
    pub components: Vec<String>,
}

impl From<&crate::jira::JiraIssue> for ReleaseJiraItem {
    fn from(issue: &crate::jira::JiraIssue) -> Self {
        ReleaseJiraItem {
            key: issue.key.clone(),
            summary: issue.summary.clone(),
            status: issue.status.clone(),
            assignee: issue.assignee.clone(),
            issue_type: issue.issue_type.clone(),
            url: issue.web_url.clone(),
            fix_versions: issue.fix_versions.clone(),
            components: issue.components.clone(),
        }
    }
}

/// A Platform Jira item paired with every release PR that references it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReleaseJiraPair {
    pub issue: ReleaseJiraItem,
    pub pull_requests: Vec<ReleasePullRequest>,
}

impl ReleaseJiraPair {
    pub fn has_pr(&self) -> bool {
        !self.pull_requests.is_empty()
    }
}

/// The primary evidence groups for a release.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReleaseEvidence {
    pub pull_requests: Vec<ReleasePullRequest>,
    pub with_jira: Vec<ReleasePullRequest>,
    pub without_jira: Vec<ReleasePullRequest>,
    /// Fix-version + Platform-component filtered Jira issues, each with its paired PRs.
    pub jira_items: Vec<ReleaseJiraPair>,
    /// Jira fix-version issues with no linked release PR.
    pub jira_gaps: Vec<ReleaseJiraItem>,
}

impl ReleaseEvidence {
    /// Remove maintenance pull requests from every evidence group. Jira items survive even when
    /// their only linked PR was maintenance so they can render with an explicit no-PR state.
    pub fn without_maintenance(mut self) -> ReleaseEvidence {
        self.pull_requests.retain(|pr| !pr.is_maintenance);
        self.with_jira.retain(|pr| !pr.is_maintenance);
        self.without_jira.retain(|pr| !pr.is_maintenance);
        for pair in &mut self.jira_items {
            pair.pull_requests.retain(|pr| !pr.is_maintenance);
        }
        self.jira_gaps = self
            .jira_items
            .iter()
            .filter(|pair| !pair.has_pr())
            .map(|pair| pair.issue.clone())
            .collect();
        self
    }
}

/// Merge duplicate PRs that appear once per image of a multi-image service. Jira keys and issue
/// summaries are unioned; the first row's display fields win.
pub fn dedupe_pull_requests(pull_requests: &[ReleasePullRequest]) -> Vec<ReleasePullRequest> {
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<ReleasePullRequest> = Vec::new();
    for pr in pull_requests {
        let key = pr.dedupe_key();
        if let Some(existing) = index.get(&key).copied() {
            let target = &mut out[existing];
            let mut seen: HashSet<String> = target
                .jira_keys
                .iter()
                .map(|key| key.to_ascii_lowercase())
                .collect();
            for jira_key in &pr.jira_keys {
                if seen.insert(jira_key.trim().to_ascii_lowercase()) {
                    target.jira_keys.push(jira_key.clone());
                }
            }
            let mut issue_keys: HashSet<String> = target
                .jira_issues
                .iter()
                .flatten()
                .map(|issue| issue.key.to_ascii_lowercase())
                .collect();
            for issue in pr.jira_issues.iter().flatten() {
                if issue_keys.insert(issue.key.to_ascii_lowercase()) {
                    target
                        .jira_issues
                        .get_or_insert_with(Vec::new)
                        .push(issue.clone());
                }
            }
            if target.title.is_empty() {
                target.title = pr.title.clone();
            }
            if target.created_by.is_none() {
                target.created_by = pr.created_by.clone();
            }
            target.is_maintenance |= pr.is_maintenance;
            continue;
        }
        index.insert(key, out.len());
        out.push(pr.clone());
    }
    out
}

/// Parse a comma-separated Platform component setting. Values are trimmed and de-duplicated
/// case-insensitively; original casing is preserved for display. An empty result disables the
/// component filter.
pub fn parse_component_filter(value: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    value
        .split(',')
        .map(str::trim)
        .filter(|component| !component.is_empty())
        .filter(|component| seen.insert(component.to_ascii_lowercase()))
        .map(str::to_string)
        .collect()
}

/// True when the issue belongs to one of the release's fix versions.
pub fn issue_matches_fix_versions(issue: &ReleaseJiraItem, fix_versions: &[String]) -> bool {
    issue.fix_versions.iter().any(|issue_version| {
        fix_versions.iter().any(|release_version| {
            issue_version
                .trim()
                .eq_ignore_ascii_case(release_version.trim())
        })
    })
}

/// True when the issue has one of the configured Platform components. An empty filter accepts
/// every issue; otherwise issues with no component data are excluded.
pub fn issue_matches_components(issue: &ReleaseJiraItem, components: &[String]) -> bool {
    components.is_empty()
        || issue.components.iter().any(|issue_component| {
            components.iter().any(|component| {
                issue_component
                    .trim()
                    .eq_ignore_ascii_case(component.trim())
            })
        })
}

/// Apply the release-level Jira constraints. JQL already asks for fix versions and components,
/// but cached and hand-built payloads must be filtered client-side too.
pub fn filter_release_jira_items(
    issues: &[ReleaseJiraItem],
    fix_versions: &[String],
    components: &[String],
) -> Vec<ReleaseJiraItem> {
    let mut seen = HashSet::new();
    issues
        .iter()
        .filter(|issue| !issue.key.trim().is_empty())
        .filter(|issue| seen.insert(issue.key.trim().to_ascii_lowercase()))
        .filter(|issue| issue_matches_fix_versions(issue, fix_versions))
        .filter(|issue| issue_matches_components(issue, components))
        .cloned()
        .collect()
}

/// Classify release PRs and Jira fix-version issues into the service and Jira evidence groups.
///
/// Jira items are restricted to the release's fix versions and to the configured Platform
/// components. Matching is case-insensitive and duplicate PRs/Jira issues are removed by their
/// stable identity (PR URL, Jira key).
pub fn classify_release(
    detail: &ReleaseDetail,
    jira_issues: &[ReleaseJiraItem],
    components: &[String],
) -> ReleaseEvidence {
    let pull_requests = dedupe_pull_requests(&detail.pull_requests);
    let with_jira: Vec<ReleasePullRequest> = pull_requests
        .iter()
        .filter(|pr| pr.has_jira())
        .cloned()
        .collect();
    let without_jira: Vec<ReleasePullRequest> = pull_requests
        .iter()
        .filter(|pr| !pr.has_jira())
        .cloned()
        .collect();
    let fix_versions = detail.fix_versions();
    let jira_items: Vec<ReleaseJiraPair> =
        filter_release_jira_items(jira_issues, &fix_versions, components)
            .into_iter()
            .map(|issue| {
                let key = issue.key.to_ascii_lowercase();
                let pull_requests = pull_requests
                    .iter()
                    .filter(|pr| {
                        pr.all_jira_keys()
                            .iter()
                            .any(|pr_key| pr_key.eq_ignore_ascii_case(&key))
                    })
                    .cloned()
                    .collect();
                ReleaseJiraPair {
                    issue,
                    pull_requests,
                }
            })
            .collect();
    let jira_gaps = jira_items
        .iter()
        .filter(|pair| !pair.has_pr())
        .map(|pair| pair.issue.clone())
        .collect();
    ReleaseEvidence {
        pull_requests,
        with_jira,
        without_jira,
        jira_items,
        jira_gaps,
    }
}

/// A platform release version is three numeric components. This intentionally excludes
/// `dev`, `sandbox` and pre-release suffixes from the releases list.
pub fn is_platform_version(version: &str) -> bool {
    let parts: Vec<&str> = version.trim().split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Build the JQL search used for release Jira items. Project keys are optional; when present
/// they are quoted as a JQL list. Fix versions and Platform components are always quoted and
/// escaped. An empty fix-version list yields an empty query because a release view without a
/// fix version has nothing to show.
pub fn jira_release_jql(
    project_keys: &str,
    fix_versions: &[String],
    components: &[String],
) -> String {
    let quote_all = |values: &[String]| -> Vec<String> {
        values
            .iter()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(|value| format!("\"{}\"", escape_jql(value)))
            .collect()
    };
    let versions = quote_all(fix_versions);
    if versions.is_empty() {
        return String::new();
    }
    let projects: Vec<&str> = project_keys
        .split(',')
        .map(str::trim)
        .filter(|key| {
            !key.is_empty()
                && key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        })
        .collect();
    let project_clause = match projects.as_slice() {
        [] => String::new(),
        [only] => format!("project = {only} AND "),
        many => format!("project in ({}) AND ", many.join(", ")),
    };
    let component_clause = match quote_all(components).as_slice() {
        [] => String::new(),
        quoted => format!(" AND component in ({})", quoted.join(", ")),
    };
    format!(
        "{project_clause}fixVersion in ({}){component_clause}",
        versions.join(", ")
    )
}

fn escape_jql(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReleaseTrackerError {
    NotConfigured(String),
    Config(String),
    NotFound(String),
    Timeout(String),
    Http { status: u16, detail: String },
    Network(String),
    Parse(String),
}

impl ReleaseTrackerError {
    pub fn message(&self) -> String {
        match self {
            ReleaseTrackerError::NotConfigured(detail) => {
                if detail.is_empty() {
                    "Set the ReleaseTracker URL in Settings.".into()
                } else {
                    detail.clone()
                }
            }
            ReleaseTrackerError::Config(detail) => {
                if detail.is_empty() {
                    "The ReleaseTracker URL is not valid.".into()
                } else {
                    detail.clone()
                }
            }
            ReleaseTrackerError::NotFound(detail) => {
                if detail.is_empty() {
                    "ReleaseTracker did not find this release.".into()
                } else {
                    detail.clone()
                }
            }
            ReleaseTrackerError::Timeout(detail) => {
                let suffix = if detail.is_empty() {
                    String::new()
                } else {
                    format!(" {detail}")
                };
                format!(
                    "ReleaseTracker took too long to respond. Check the URL and network connection.{suffix}"
                )
            }
            ReleaseTrackerError::Http { status, detail } => {
                let suffix = if detail.is_empty() {
                    String::new()
                } else {
                    format!(" {detail}")
                };
                format!("ReleaseTracker returned HTTP {status}.{suffix}")
            }
            ReleaseTrackerError::Network(detail) => {
                if detail.is_empty() {
                    "Could not reach ReleaseTracker.".into()
                } else {
                    detail.clone()
                }
            }
            ReleaseTrackerError::Parse(detail) => {
                let suffix = if detail.is_empty() {
                    String::new()
                } else {
                    format!(" {detail}")
                };
                format!("ReleaseTracker returned a response DevBridge could not read.{suffix}")
            }
        }
    }
}

impl fmt::Display for ReleaseTrackerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for ReleaseTrackerError {}

/// Normalize and validate a ReleaseTracker base URL. The `/api` suffix is tolerated so users can
/// paste either the site root or an API URL. Credentials, query strings and fragments are
/// rejected because they do not belong in a settings value.
pub fn normalize_base_url(value: &str) -> Result<String, ReleaseTrackerError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(ReleaseTrackerError::NotConfigured(String::new()));
    }
    let parsed = reqwest::Url::parse(value).map_err(|err| {
        ReleaseTrackerError::Config(format!("The ReleaseTracker URL is not valid: {err}"))
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ReleaseTrackerError::Config(
            "The ReleaseTracker URL must start with https:// or http://.".into(),
        ));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(ReleaseTrackerError::Config(
            "The ReleaseTracker URL needs a host name.".into(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ReleaseTrackerError::Config(
            "The ReleaseTracker URL must not include credentials.".into(),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ReleaseTrackerError::Config(
            "The ReleaseTracker URL must not include a query or fragment.".into(),
        ));
    }
    let mut base = value.trim_end_matches('/').to_string();
    if base.to_ascii_lowercase().ends_with("/api") {
        base.truncate(base.len() - 4);
        base = base.trim_end_matches('/').to_string();
    }
    if base.is_empty() {
        return Err(ReleaseTrackerError::Config(
            "The ReleaseTracker URL needs a host name.".into(),
        ));
    }
    Ok(base)
}

/// A read-only ReleaseTracker client. Clones share the HTTP connection pool.
#[derive(Clone)]
pub struct ReleaseTrackerClient {
    base_url: String,
    http: Client,
}

impl fmt::Debug for ReleaseTrackerClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReleaseTrackerClient")
            .field("base_url", &self.base_url)
            .finish()
    }
}

impl ReleaseTrackerClient {
    pub fn new(base_url: &str) -> Result<ReleaseTrackerClient, ReleaseTrackerError> {
        let base_url = normalize_base_url(base_url)?;
        let http = Client::builder()
            .timeout(HTTP_TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .gzip(true)
            .user_agent(USER_AGENT)
            .build()
            .map_err(|err| {
                ReleaseTrackerError::Config(format!(
                    "Could not prepare the ReleaseTracker HTTP client: {err}"
                ))
            })?;
        Ok(ReleaseTrackerClient { base_url, http })
    }

    /// `GET /api/releases`; filtered and sorted for the release explorer.
    pub fn releases(&self) -> Result<Vec<ReleaseManifest>, ReleaseTrackerError> {
        let value = self.get_json("releases", &[])?;
        let mut releases: Vec<ReleaseManifest> = serde_json::from_value(value)
            .map_err(|err| ReleaseTrackerError::Parse(format!("invalid release list: {err}")))?;
        releases.retain(|release| is_platform_version(&release.version));
        releases.sort_by(|a, b| compare_versions(&b.version, &a.version));
        Ok(releases)
    }

    /// `GET /api/releases/{version}`. Expensive on the server; call lazily.
    pub fn release(&self, version: &str) -> Result<ReleaseDetail, ReleaseTrackerError> {
        let version = version.trim();
        if version.is_empty() {
            return Err(ReleaseTrackerError::Config(
                "A release version is required.".into(),
            ));
        }
        let path = format!("releases/{}", encode_component(version));
        let value = self.get_json(&path, &[])?;
        serde_json::from_value(value)
            .map_err(|err| ReleaseTrackerError::Parse(format!("invalid release detail: {err}")))
    }

    /// `GET /api/releases/jira-references?versions=a&versions=b`, batched for visible rows.
    pub fn jira_references(
        &self,
        versions: &[String],
    ) -> Result<Vec<ReleaseJiraReference>, ReleaseTrackerError> {
        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for version in versions {
            let version = version.trim();
            if !version.is_empty() && seen.insert(version.to_ascii_lowercase()) {
                unique.push(version.to_string());
            }
        }
        if unique.is_empty() {
            return Ok(Vec::new());
        }
        let pairs: Vec<(&str, &str)> = unique
            .iter()
            .map(|version| ("versions", version.as_str()))
            .collect();
        let value = self.get_json("releases/jira-references", &pairs)?;
        serde_json::from_value(value).map_err(|err| {
            ReleaseTrackerError::Parse(format!("invalid Jira release references: {err}"))
        })
    }

    fn get_json(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<serde_json::Value, ReleaseTrackerError> {
        let mut url = format!("{}/api/{path}", self.base_url);
        if !query.is_empty() {
            let encoded: Vec<String> = query
                .iter()
                .map(|(key, value)| {
                    format!("{}={}", encode_component(key), encode_component(value))
                })
                .collect();
            url.push('?');
            url.push_str(&encoded.join("&"));
        }
        let response = self
            .http
            .get(&url)
            .header(ACCEPT, "application/json")
            .send()
            .map_err(|err| {
                if err.is_timeout() {
                    ReleaseTrackerError::Timeout(format!("({url})"))
                } else {
                    ReleaseTrackerError::Network(format!("{err} ({url})"))
                }
            })?;
        let status = response.status();
        let text = response.text().map_err(|err| {
            ReleaseTrackerError::Network(format!("could not read the response: {err}"))
        })?;
        if status == StatusCode::NOT_FOUND {
            return Err(ReleaseTrackerError::NotFound(format!(
                "ReleaseTracker has no release at {}.",
                url
            )));
        }
        if !status.is_success() {
            return Err(ReleaseTrackerError::Http {
                status: status.as_u16(),
                detail: short_body(&text),
            });
        }
        if text.trim().is_empty() {
            return Ok(serde_json::Value::Null);
        }
        serde_json::from_str(&text)
            .map_err(|err| ReleaseTrackerError::Parse(format!("invalid JSON from {url}: {err}")))
    }
}

fn short_body(text: &str) -> String {
    let body = text.trim();
    if body.is_empty() {
        return String::new();
    }
    let mut short: String = body.chars().take(180).collect();
    if body.chars().count() > 180 {
        short.push('…');
    }
    short
}

/// Compare two dotted numeric versions, falling back to lexicographic order for non-numeric
/// inputs so sorting never panics.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let numeric = |value: &str| -> Option<Vec<u64>> {
        value
            .trim()
            .split('.')
            .map(|part| part.parse::<u64>().ok())
            .collect()
    };
    match (numeric(a), numeric(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        _ => a.cmp(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_json() -> serde_json::Value {
        serde_json::json!([{
            "version": "2.9.0",
            "path": "releases/2.9.0.yaml",
            "manifestUrl": "https://dev.azure.com/contoso/Platform/_git/Release?path=releases/2.9.0.yaml",
            "commitId": "abc123",
            "committedAt": "2026-11-20T09:14:00+00:00",
            "platformHelmVersion": "4.1.0",
            "warning": null,
            "jiraKey": null,
            "jiraUrl": null,
            "components": [
                {
                    "imageName": "catalog-api",
                    "repository": "Catalog",
                    "requestedVersion": "v1.10.2",
                    "isChanged": true,
                    "isReleaseCandidate": false,
                    "sourceBranch": "main",
                    "resolvedVersion": "v1.10.2",
                    "buildId": null,
                    "buildUrl": null,
                    "buildTag": null,
                    "warning": null,
                    "tickets": []
                },
                {
                    "imageName": "gateway-api",
                    "repository": "GatewayApi",
                    "requestedVersion": "v2.4.0-rc",
                    "isChanged": false,
                    "isReleaseCandidate": true,
                    "sourceBranch": "rc/v2.4.0",
                    "resolvedVersion": null,
                    "buildId": null,
                    "buildUrl": null,
                    "buildTag": null,
                    "warning": "RC selector",
                    "tickets": []
                },
                {
                    "imageName": "dev-tools",
                    "repository": "Tools",
                    "requestedVersion": "dev",
                    "isChanged": false,
                    "isReleaseCandidate": false
                }
            ]
        }, {
            "version": "dev",
            "path": "releases/dev.yaml",
            "platformHelmVersion": "4.1.0",
            "components": []
        }])
    }

    #[test]
    fn release_list_parses_nullable_fields_and_filters_non_platform_versions() {
        let mut releases: Vec<ReleaseManifest> =
            serde_json::from_value(manifest_json()).expect("parse release list");
        releases.retain(|release| is_platform_version(&release.version));
        assert_eq!(releases.len(), 1);
        let release = &releases[0];
        assert_eq!(release.version, "2.9.0");
        assert_eq!(release.warning, None);
        assert_eq!(release.jira_key, None);
        assert_eq!(
            release.committed_at.as_deref(),
            Some("2026-11-20T09:14:00+00:00")
        );
        assert_eq!(release.changed_services(), 1);
        assert_eq!(release.rc_components(), 1);
        assert!(
            !release.is_stable(),
            "an RC component makes the release a candidate"
        );
        assert!(release.components[2].requested_version == "dev");
    }

    #[test]
    fn release_list_orders_versions_numerically() {
        let mut versions = vec!["2.10.0", "2.9.0", "2.9.1", "dev"];
        versions.sort_by(|a, b| compare_versions(b, a));
        assert_eq!(versions, vec!["dev", "2.10.0", "2.9.1", "2.9.0"]);
    }

    fn detail_json() -> serde_json::Value {
        serde_json::from_str(
            r#"{
            "version": "2.9.0",
            "baseVersion": null,
            "state": "Stable",
            "platformHelmVersion": "4.1.0",
            "platformHelmChanged": false,
            "manifestYaml": "platform: catalog-api v1.10.2",
            "gitPath": "releases/2.9.0.yaml",
            "gitBranch": "main",
            "gitCommit": "abc123",
            "gitUrl": "https://dev.azure.com/contoso/Platform/_git/Release?path=releases/2.9.0.yaml",
            "gitCommitUrl": "https://dev.azure.com/contoso/Platform/_git/Release/commit/abc123",
            "pullRequestId": null,
            "pullRequestUrl": null,
            "jiraKey": "PROJ-900",
            "jiraUrl": "https://contoso.atlassian.net/browse/PROJ-900",
            "jira": {
                "key": "PROJ-900",
                "summary": "Platform 2.9.0",
                "status": "In Progress",
                "url": "https://contoso.atlassian.net/browse/PROJ-900",
                "fixVersions": ["2.9.0"],
                "deploymentInstruction": null
            },
            "createdBy": "azure-devops",
            "createdAt": "2026-11-20T09:14:00+00:00",
            "updatedAt": "2026-11-20T09:14:00+00:00",
            "lastSynchronizedAt": null,
            "isImported": true,
            "attentionReason": null,
            "components": [{
                "id": "c1",
                "serviceId": "s1",
                "serviceKey": "catalog",
                "serviceDisplayName": "Catalog API",
                "repository": "Catalog",
                "imageName": "catalog-api",
                "azureProject": "Platform",
                "requestedVersion": "v1.10.2",
                "resolvedVersion": "v1.10.2",
                "sourceBranch": "main",
                "sourceCommit": null,
                "candidateKind": "Main",
                "isChanged": true,
                "requiresPreparation": false,
                "state": "Stable",
                "jiraKey": null,
                "jiraUrl": null,
                "buildId": 8842,
                "buildUrl": "https://dev.azure.com/contoso/Platform/_build/results?buildId=8842",
                "buildTag": "v1.10.2",
                "warning": null,
                "commits": [],
                "missingCommits": [],
                "tickets": []
            }],
            "pullRequests": [
                {
                    "serviceDisplayName": "Catalog API",
                    "id": 29840,
                    "title": "feat: PROJ-41851 catalog pagination",
                    "url": "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/29840",
                    "sourceBranch": "feature/PROJ-41851-catalog",
                    "targetBranch": "main",
                    "mergeCommitId": "def456",
                    "jiraKeys": ["PROJ-41851"],
                    "createdBy": "Alex Morgan",
                    "jiraIssues": [{
                        "key": "PROJ-41851",
                        "status": "In Progress",
                        "assignee": "Alex Morgan",
                        "url": "https://contoso.atlassian.net/browse/PROJ-41851"
                    }],
                    "isMaintenance": false,
                    "status": "completed"
                },
                {
                    "serviceDisplayName": "Gateway API",
                    "id": 29841,
                    "title": "chore: bump OpenTelemetry",
                    "url": "https://dev.azure.com/contoso/Platform/_git/GatewayApi/pullrequest/29841",
                    "sourceBranch": "chore/otel-1.9",
                    "targetBranch": "main",
                    "mergeCommitId": null,
                    "jiraKeys": [],
                    "createdBy": null,
                    "jiraIssues": null,
                    "isMaintenance": true
                }
            ]
        }"#,
        )
        .expect("detail fixture")
    }

    #[test]
    fn release_detail_parses_optional_jira_and_open_fields() {
        let detail: ReleaseDetail = serde_json::from_value(detail_json()).expect("parse detail");
        assert!(detail.is_stable());
        assert_eq!(detail.fix_versions(), vec!["2.9.0"]);
        assert_eq!(detail.pull_requests.len(), 2);
        assert_eq!(detail.pull_requests[0].all_jira_keys(), vec!["PROJ-41851"]);
        assert_eq!(
            detail.pull_requests[0].state.as_deref(),
            Some("completed"),
            "Azure DevOps `status` parses as the PR state"
        );
        assert!(detail.pull_requests[0].is_merged());
        assert!(!detail.pull_requests[1].has_jira());
        assert!(detail.pull_requests[1].is_maintenance);
        assert_eq!(
            detail.components[0].resolved_version.as_deref(),
            Some("v1.10.2")
        );

        let mut no_jira = detail_json();
        no_jira["jira"] = serde_json::Value::Null;
        no_jira["pullRequests"] = serde_json::json!([]);
        let detail: ReleaseDetail = serde_json::from_value(no_jira).expect("parse no-jira detail");
        assert!(detail.fix_versions().is_empty());
        assert!(detail.pull_requests.is_empty());

        let mut object_status = detail_json();
        object_status["pullRequests"][0]["status"] = serde_json::json!({ "state": "completed" });
        let detail: ReleaseDetail = serde_json::from_value(object_status)
            .expect("unknown status shapes do not fail detail");
        assert_eq!(detail.pull_requests[0].state, None);
    }

    fn issue(key: &str) -> ReleaseJiraItem {
        ReleaseJiraItem {
            key: key.into(),
            summary: format!("Issue {key}"),
            status: "In Progress".into(),
            assignee: Some("Alex Morgan".into()),
            issue_type: "Story".into(),
            url: format!("https://contoso.atlassian.net/browse/{key}"),
            fix_versions: vec!["2.9.0".into()],
            components: vec!["Platform".into()],
        }
    }

    #[test]
    fn evidence_splits_prs_and_finds_unlinked_jira_issues() {
        let detail: ReleaseDetail = serde_json::from_value(detail_json()).expect("parse detail");
        let issues = vec![
            issue("PROJ-41851"),
            issue("proj-42007"),
            issue("PROJ-42007"),
            issue("PROJ-40522"),
        ];
        let evidence = classify_release(&detail, &issues, &["Platform".into()]);
        assert_eq!(evidence.with_jira.len(), 1);
        assert_eq!(evidence.with_jira[0].id, 29840);
        assert_eq!(evidence.without_jira.len(), 1);
        assert_eq!(evidence.without_jira[0].id, 29841);
        assert_eq!(
            evidence
                .jira_gaps
                .iter()
                .map(|issue| issue.key.as_str())
                .collect::<Vec<_>>(),
            vec!["proj-42007", "PROJ-40522"],
            "linked keys match case-insensitively and duplicate issues collapse"
        );
        let paired = evidence
            .jira_items
            .iter()
            .find(|pair| pair.issue.key == "PROJ-41851")
            .expect("paired Platform issue");
        assert_eq!(
            paired
                .pull_requests
                .iter()
                .map(|pr| pr.id)
                .collect::<Vec<_>>(),
            vec![29840]
        );
        assert!(
            !evidence
                .jira_gaps
                .iter()
                .any(|issue| issue.key == "PROJ-41851"),
            "paired issues stay out of the gap list"
        );

        let mut lower_key = detail.clone();
        lower_key.pull_requests[0].jira_keys = vec!["proj-41851".into()];
        lower_key.pull_requests[0].jira_issues = None;
        let evidence = classify_release(&lower_key, &[issue("PROJ-41851")], &[]);
        assert!(
            evidence.jira_gaps.is_empty(),
            "a lower-case PR key still links the upper-case Jira issue"
        );
    }

    #[test]
    fn release_jira_items_are_filtered_by_fix_version_and_platform_component() {
        let detail: ReleaseDetail = serde_json::from_value(detail_json()).expect("parse detail");
        let mut other_fix = issue("PROJ-43001");
        other_fix.fix_versions = vec!["2.10.0".into()];
        let mut other_component = issue("PROJ-43002");
        other_component.components = vec!["Payments".into()];
        let mut no_component = issue("PROJ-43003");
        no_component.components.clear();
        let mut multi_component = issue("PROJ-43004");
        multi_component.components = vec!["Checkout".into(), "Platform".into()];
        let mut multi_fix = issue("PROJ-43005");
        multi_fix.fix_versions = vec!["2.10.0".into(), "2.9.0".into()];
        let evidence = classify_release(
            &detail,
            &[
                other_fix,
                other_component,
                no_component.clone(),
                multi_component,
                multi_fix,
            ],
            &parse_component_filter("platform"),
        );
        assert_eq!(
            evidence
                .jira_items
                .iter()
                .map(|pair| pair.issue.key.as_str())
                .collect::<Vec<_>>(),
            vec!["PROJ-43004", "PROJ-43005"],
            "only release fix versions with the configured Platform component survive"
        );

        let all_components = classify_release(&detail, &[no_component], &[]);
        assert_eq!(
            all_components.jira_items.len(),
            1,
            "an empty component filter disables the Platform restriction"
        );
    }

    #[test]
    fn component_filter_parsing_trims_and_deduplicates() {
        assert_eq!(
            parse_component_filter(" Platform, checkout,PLATFORM , "),
            vec!["Platform", "checkout"]
        );
        assert!(parse_component_filter(" , ").is_empty());
    }

    #[test]
    fn pull_requests_default_to_merged_and_honour_explicit_state() {
        let mut pr = ReleasePullRequest::default();
        assert!(pr.is_merged(), "release evidence defaults to merged");
        assert_eq!(pr.state_label(), "Merged");
        pr.state = Some("Active".into());
        assert!(!pr.is_merged());
        assert_eq!(pr.state_label(), "Open");
        pr.state = Some("Completed".into());
        assert!(pr.is_merged());

        let detail: ReleaseDetail = serde_json::from_value(detail_json()).expect("parse detail");
        let mut open = detail.clone();
        open.pull_requests[0].state = Some("Active".into());
        let evidence = classify_release(&open, &[], &[]);
        assert_eq!(
            evidence
                .pull_requests
                .iter()
                .filter(|pr| !pr.is_merged())
                .map(|pr| pr.id)
                .collect::<Vec<_>>(),
            vec![29840]
        );
    }

    #[test]
    fn evidence_hides_maintenance_prs_without_dropping_their_jira_items() {
        let mut detail: ReleaseDetail =
            serde_json::from_value(detail_json()).expect("parse detail");
        assert!(detail.pull_requests[1].is_maintenance);
        detail.pull_requests[1].jira_keys = vec!["PROJ-43014".into()];
        detail.pull_requests[1].jira_issues = Some(vec![ReleaseJiraIssue {
            key: "PROJ-43014".into(),
            status: "In Progress".into(),
            assignee: Some("Alex Morgan".into()),
            url: "https://contoso.atlassian.net/browse/PROJ-43014".into(),
        }]);

        let evidence = classify_release(
            &detail,
            &[issue("PROJ-41851"), issue("PROJ-43014")],
            &["Platform".into()],
        );
        assert_eq!(
            evidence
                .pull_requests
                .iter()
                .map(|pr| pr.id)
                .collect::<Vec<_>>(),
            vec![29840, 29841]
        );
        assert_eq!(evidence.with_jira.len(), 2);
        assert!(evidence.without_jira.is_empty());
        let maintenance_pair = evidence
            .jira_items
            .iter()
            .find(|pair| pair.issue.key == "PROJ-43014")
            .expect("maintenance-only Jira item");
        assert_eq!(
            maintenance_pair
                .pull_requests
                .iter()
                .map(|pr| pr.id)
                .collect::<Vec<_>>(),
            vec![29841]
        );

        let visible = evidence.without_maintenance();
        assert_eq!(
            visible
                .pull_requests
                .iter()
                .map(|pr| pr.id)
                .collect::<Vec<_>>(),
            vec![29840],
            "the maintenance PR leaves every PR group"
        );
        assert_eq!(visible.with_jira.len(), 1);
        assert!(visible.without_jira.is_empty());
        let visible_pair = visible
            .jira_items
            .iter()
            .find(|pair| pair.issue.key == "PROJ-43014")
            .expect("the Jira item survives its hidden maintenance PR");
        assert!(
            visible_pair.pull_requests.is_empty(),
            "the hidden PR must not stay paired"
        );
        assert!(
            visible
                .jira_gaps
                .iter()
                .any(|issue| issue.key == "PROJ-43014"),
            "a maintenance-only Jira item becomes an explicit gap"
        );
    }

    #[test]
    fn evidence_dedupes_a_pr_shared_by_multiple_images() {
        let mut detail: ReleaseDetail =
            serde_json::from_value(detail_json()).expect("parse detail");
        let mut duplicate = detail.pull_requests[0].clone();
        duplicate.service_display_name = "Catalog Search".into();
        duplicate.jira_keys.clear();
        duplicate.jira_issues = Some(vec![ReleaseJiraIssue {
            key: "PROJ-41851".into(),
            status: "In Progress".into(),
            assignee: None,
            url: String::new(),
        }]);
        detail.pull_requests.push(duplicate);
        let evidence = classify_release(&detail, &[], &[]);
        assert_eq!(evidence.pull_requests.len(), 2);
        assert_eq!(
            evidence.pull_requests[0].all_jira_keys(),
            vec!["PROJ-41851"]
        );
        assert_eq!(evidence.with_jira.len(), 1);
        assert_eq!(evidence.without_jira.len(), 1);

        let mut key_only = detail.pull_requests[0].clone();
        key_only.jira_keys.clear();
        key_only.jira_issues = None;
        assert!(!key_only.has_jira());
    }

    #[test]
    fn jira_release_jql_quotes_projects_versions_and_components() {
        assert_eq!(
            jira_release_jql("PROJ", &["2.9.0".into()], &["Platform".into()]),
            "project = PROJ AND fixVersion in (\"2.9.0\") AND component in (\"Platform\")"
        );
        assert_eq!(
            jira_release_jql(
                "PROJ, ABC",
                &["2.9.0".into(), "2.9.1".into()],
                &["Platform".into(), "Checkout".into()]
            ),
            "project in (PROJ, ABC) AND fixVersion in (\"2.9.0\", \"2.9.1\") AND component in (\"Platform\", \"Checkout\")"
        );
        assert_eq!(
            jira_release_jql("", &["2.9 \"quoted\"".into()], &[]),
            "fixVersion in (\"2.9 \\\"quoted\\\"\")"
        );
        assert_eq!(jira_release_jql("PROJ", &[], &["Platform".into()]), "");
    }

    #[test]
    fn base_url_validation_accepts_https_and_strips_api_suffix() {
        assert_eq!(
            normalize_base_url("https://release-tracker.example.com/").unwrap(),
            "https://release-tracker.example.com"
        );
        assert_eq!(
            normalize_base_url("https://release-tracker.example.com/api").unwrap(),
            "https://release-tracker.example.com"
        );
        assert!(normalize_base_url("ftp://release-tracker").is_err());
        assert!(normalize_base_url("https://user:secret@release-tracker").is_err());
        assert!(normalize_base_url("https://release-tracker?x=1").is_err());
        assert!(normalize_base_url("   ").is_err());
    }
}
