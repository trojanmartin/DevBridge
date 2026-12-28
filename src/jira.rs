//! Optional Jira Server / Data Center integration.
//!
//! Talks to the Jira REST API 8.2.0 (`/rest/api/2`) over HTTPS using HTTP Basic auth
//! (`email:api_token`). Reads are `GET` requests. The only writes this module can make are
//! explicit, user-initiated actions: creating an issue ([`JiraClient::create_issue`]), moving a
//! linked issue to a resolved workflow status ([`JiraClient::transition_issue`], with the
//! transition id resolved first from `GET /issue/{key}/transitions`), logging work
//! ([`JiraClient::log_work`]), and commenting with the pull request link
//! ([`JiraClient::add_comment`]). Nothing in a refresh, render or test path calls a write method,
//! and tests never contact a real Jira instance. The caller owns caching (SQLite);
//! [`JiraClient`] is stateless apart from its HTTP connection pool and the in-memory auth header.
//!
//! Tokens live only in the platform credential store under [`CREDENTIAL_SERVICE`], keyed by the
//! configured email. [`read_token`], [`write_token`] and [`delete_token`] block on that store and
//! must be called off the UI thread.

// The client intentionally exposes a small general read API (batch issues, JQL search) beyond
// what the current screen uses.
#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use regex::Regex;
use reqwest::StatusCode;
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, RETRY_AFTER};
use rune::credentials::Credentials;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::encode_component;
use crate::release_tracker::compare_versions;

/// Service name used in the platform credential store.
pub const CREDENTIAL_SERVICE: &str = "dev.devbridge.jira";
/// Jira Server / Data Center 8.2.0 exposes the stable REST API at `/rest/api/2`.
pub const DEFAULT_API_VERSION: u8 = 2;
/// `User-Agent` sent with every request.
pub const USER_AGENT: &str = "DevBridge/0.1";

const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const ISSUE_FIELDS: &str =
    "summary,status,issuetype,assignee,priority,updated,description,fixVersions,components";
/// At most this many issue requests are in flight at once.
const MAX_PARALLEL_REQUESTS: usize = 4;
/// Jira 8.2.0 returns at most 100 results per search page.
const MAX_SEARCH_RESULTS: u32 = 100;
/// Jira accepts bounded JQL clauses; issue reads are requested in batches of this size.
const ISSUES_BATCH_CHUNK_SIZE: usize = 50;

/// One scoped worker's indexed issues, including a possible panic from `join`.
type IssueBatch = std::thread::Result<Result<Vec<(usize, JiraIssue)>, JiraError>>;

/// `PROJECT-123` style keys. Jira project keys are conventionally upper-case; keeping the
/// detector case-sensitive prevents lower-case branch words such as `tokens-4` from looking
/// like issue keys.
static ISSUE_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[^A-Za-z0-9])([A-Z][A-Z0-9]{1,9})-([0-9]{1,9})(?:_|\b)")
        .expect("valid issue key regex")
});

/// Connection settings. These contain no secret and are safe for the caller to persist.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JiraConfig {
    /// Site root such as `https://company.atlassian.net`, without an `/rest` suffix.
    pub base_url: String,
    /// The Jira account email used as the Basic auth username.
    pub email: String,
    /// REST API version; defaults to [`DEFAULT_API_VERSION`]. `0` also means the default.
    pub api_version: u8,
}

impl Default for JiraConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            email: String::new(),
            api_version: DEFAULT_API_VERSION,
        }
    }
}

impl JiraConfig {
    pub fn new(base_url: impl Into<String>, email: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            email: email.into(),
            api_version: DEFAULT_API_VERSION,
        }
    }

    pub fn with_api_version(mut self, api_version: u8) -> Self {
        self.api_version = api_version;
        self
    }
}

/// An issue as DevBridge renders and caches it. Timestamps stay in Jira's wire format.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JiraIssue {
    pub key: String,
    pub summary: String,
    /// Status name, such as `In Progress`.
    pub status: String,
    /// Status category key, such as `indeterminate`.
    pub status_category_key: String,
    /// Status category name, such as `In Progress`.
    pub status_category_name: String,
    pub issue_type: String,
    pub assignee: Option<String>,
    pub priority: Option<String>,
    /// Jira's description, plain text (Jira wiki markup or flattened ADF).
    #[serde(default)]
    pub description: String,
    /// Names of the `fixVersions` entries.
    #[serde(default)]
    pub fix_versions: Vec<String>,
    /// Names of the Jira `components` entries, used to scope the Platform release view.
    #[serde(default)]
    pub components: Vec<String>,
    /// The Epic Link issue key, when the issue has one.
    #[serde(default)]
    pub epic: Option<String>,
    /// Jira's `updated` timestamp normalized to RFC 3339, such as
    /// `2026-11-20T09:14:00.000+00:00`, so [`crate::model::parse_time`] understands it.
    pub updated: String,
    /// `{base_url}/browse/{key}`.
    pub web_url: String,
}

/// The account behind the configured token, as returned by `/myself`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JiraUser {
    /// Jira Cloud account id. Empty on Jira Server / Data Center.
    #[serde(default)]
    pub account_id: String,
    pub display_name: String,
    pub email: String,
    pub name: String,
}

/// The standard issue types DevBridge offers when creating an issue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum JiraIssueType {
    #[default]
    Story,
    Task,
    Bug,
}

impl JiraIssueType {
    pub const ALL: [JiraIssueType; 3] = [Self::Story, Self::Task, Self::Bug];

    pub fn name(self) -> &'static str {
        match self {
            JiraIssueType::Story => "Story",
            JiraIssueType::Task => "Task",
            JiraIssueType::Bug => "Bug",
        }
    }

    /// Stable lower-case suffix for UI element keys.
    pub fn key(self) -> &'static str {
        match self {
            JiraIssueType::Story => "story",
            JiraIssueType::Task => "task",
            JiraIssueType::Bug => "bug",
        }
    }
}

/// The assignee identity accepted by the Jira create endpoint. Jira Cloud requires `accountId`;
/// Jira Server / Data Center only knows the user name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JiraAssignee {
    AccountId(String),
    Name(String),
}

impl JiraAssignee {
    /// Prefer the Cloud account id, then fall back to the Server user name.
    pub fn from_user(user: &JiraUser) -> Option<Self> {
        let account_id = user.account_id.trim();
        if !account_id.is_empty() {
            return Some(JiraAssignee::AccountId(account_id.to_string()));
        }
        let name = user.name.trim();
        (!name.is_empty()).then(|| JiraAssignee::Name(name.to_string()))
    }

    pub fn body(&self) -> Value {
        match self {
            JiraAssignee::AccountId(account_id) => json!({ "accountId": account_id }),
            JiraAssignee::Name(name) => json!({ "name": name }),
        }
    }
}

/// The selectable project metadata used by the inline create form.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JiraProjectMetadata {
    pub components: Vec<String>,
    pub fix_versions: Vec<String>,
    /// Epics available in the project, used by the create form's searchable selector.
    pub epics: Vec<JiraIssue>,
}

/// Everything the user selected in the inline create form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JiraIssueDraft {
    pub project_key: String,
    pub issue_type: JiraIssueType,
    pub summary: String,
    pub description: String,
    pub components: Vec<String>,
    pub fix_versions: Vec<String>,
    /// Optional Epic Link key selected in the create form.
    pub epic: Option<String>,
}

impl JiraIssueDraft {
    pub fn new(
        project_key: impl Into<String>,
        issue_type: JiraIssueType,
        summary: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            project_key: project_key.into(),
            issue_type,
            summary: summary.into(),
            description: description.into(),
            components: Vec::new(),
            fix_versions: Vec::new(),
            epic: None,
        }
    }

    pub fn with_selections(mut self, components: Vec<String>, fix_versions: Vec<String>) -> Self {
        self.components = components;
        self.fix_versions = fix_versions;
        self
    }

    pub fn with_epic(mut self, epic: Option<String>) -> Self {
        self.epic = epic.filter(|key| !key.trim().is_empty());
        self
    }

    /// Required fields are a project, one of the three issue types and a summary. The assignee
    /// is always the authenticated user and is therefore not part of the draft.
    pub fn validate(&self) -> Result<(), JiraError> {
        if self.project_key.trim().is_empty() {
            return Err(JiraError::Config(
                "Choose a Jira project before creating an issue.".into(),
            ));
        }
        if self.summary.trim().is_empty() {
            return Err(JiraError::Config(
                "Add a summary before creating a Jira issue.".into(),
            ));
        }
        if self.summary.chars().count() > 255 {
            return Err(JiraError::Config(
                "Keep the Jira summary under 255 characters.".into(),
            ));
        }
        validate_project_key(&self.project_key)?;
        Ok(())
    }
}

/// Build the `POST /rest/api/2/issue` body. Kept pure so request-shape tests never touch Jira.
pub fn create_issue_body(draft: &JiraIssueDraft, assignee: &JiraAssignee) -> Value {
    create_issue_body_with_epic(draft, assignee, None)
}

/// Build the POST body with the discovered Epic Link custom field. The field id comes from
/// `/rest/api/2/field`; when the project does not expose it, a selected epic is rejected before
/// the write.
pub fn create_issue_body_with_epic(
    draft: &JiraIssueDraft,
    assignee: &JiraAssignee,
    epic_field: Option<&str>,
) -> Value {
    let mut fields = serde_json::Map::new();
    fields.insert("project".into(), json!({ "key": draft.project_key.trim() }));
    fields.insert(
        "issuetype".into(),
        json!({ "name": draft.issue_type.name() }),
    );
    fields.insert("summary".into(), json!(draft.summary.trim()));
    if !draft.description.trim().is_empty() {
        fields.insert("description".into(), json!(draft.description.trim()));
    }
    let components = selected_names(&draft.components);
    if !components.is_empty() {
        fields.insert("components".into(), json!(components));
    }
    let fix_versions = selected_names(&draft.fix_versions);
    if !fix_versions.is_empty() {
        fields.insert("fixVersions".into(), json!(fix_versions));
    }
    if let (Some(field), Some(epic)) = (
        epic_field.map(str::trim).filter(|field| !field.is_empty()),
        draft
            .epic
            .as_deref()
            .map(str::trim)
            .filter(|epic| !epic.is_empty()),
    ) {
        fields.insert(field.to_string(), json!(epic));
    }
    fields.insert("assignee".into(), assignee.body());
    json!({ "fields": fields })
}

/// The resolved workflow destination for a linked Jira issue when its pull request succeeds.
/// Bugs default to Fixed; every other non-empty issue type defaults to Done. Type matching is
/// case-insensitive and the user may override the target per linked issue in the follow-up form.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JiraFollowupTarget {
    Done,
    Fixed,
}

impl JiraFollowupTarget {
    pub const ALL: [JiraFollowupTarget; 2] = [JiraFollowupTarget::Done, JiraFollowupTarget::Fixed];

    pub fn status_name(self) -> &'static str {
        match self {
            JiraFollowupTarget::Done => "Done",
            JiraFollowupTarget::Fixed => "Fixed",
        }
    }

    /// Map a Jira issue type name to its default target status. Every non-empty issue type gets
    /// a usable target: Bug moves to Fixed and all other types, including Epic and custom types,
    /// move to Done. An empty issue type yields no target.
    pub fn for_issue_type(issue_type: &str) -> Option<Self> {
        let issue_type = issue_type.trim();
        if issue_type.is_empty() {
            return None;
        }
        if issue_type.eq_ignore_ascii_case("bug") {
            Some(JiraFollowupTarget::Fixed)
        } else {
            Some(JiraFollowupTarget::Done)
        }
    }

    pub fn for_issue(issue: &JiraIssue) -> Option<Self> {
        Self::for_issue_type(&issue.issue_type)
    }
}

/// One workflow transition offered by `GET /rest/api/2/issue/{key}/transitions`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JiraTransition {
    pub id: String,
    pub name: String,
    /// Destination status name (`to.name`), the value used to resolve the target status.
    pub to_status: String,
    /// Destination status category key (`to.statusCategory.key`), kept for diagnostics.
    pub to_status_category_key: String,
}

/// Build the `POST /rest/api/2/issue/{key}/transitions` body. Kept pure for request tests.
pub fn transition_issue_body(transition_id: &str) -> Value {
    json!({ "transition": { "id": transition_id.trim() } })
}

fn usable_transition(transition: &&JiraTransition) -> bool {
    let id = transition.id.trim();
    !id.is_empty() && id.chars().count() <= 64
}

fn transition_destination(transition: &JiraTransition) -> &str {
    if transition.to_status.trim().is_empty() {
        transition.name.trim()
    } else {
        transition.to_status.trim()
    }
}

fn direct_target_transition<'a>(
    transitions: &'a [JiraTransition],
    target: &str,
) -> Option<&'a JiraTransition> {
    let target = target.trim();
    if target.is_empty() {
        return None;
    }
    transitions
        .iter()
        .filter(usable_transition)
        .find(|transition| transition.to_status.trim().eq_ignore_ascii_case(target))
        .or_else(|| {
            transitions
                .iter()
                .filter(usable_transition)
                .find(|transition| transition.name.trim().eq_ignore_ascii_case(target))
        })
}

fn available_statuses(transitions: &[JiraTransition]) -> Vec<String> {
    transitions
        .iter()
        .map(|transition| transition_destination(transition).to_string())
        .filter(|name| !name.is_empty())
        .collect()
}

fn unreachable_target_error(target: &str, visited: &[String], available: &[String]) -> JiraError {
    let available = if available.is_empty() {
        String::new()
    } else {
        format!(" Available statuses: {}.", available.join(", "))
    };
    let detail = if visited.is_empty() {
        format!("Jira did not offer a transition to {target} for this issue.{available}")
    } else {
        format!(
            "Jira could not reach {target} after moving through {}.{available}",
            visited.join(" → ")
        )
    };
    JiraError::Config(detail)
}

/// Resolve the target transition dynamically from Jira's transition list. The destination status
/// name must match `target` case-insensitively; if a workflow labels the transition itself with
/// the target name, that transition is the secondary match. Never guesses by a hard-coded id or a
/// category alone.
pub fn resolve_transition_id(
    transitions: &[JiraTransition],
    target: &str,
) -> Result<String, JiraError> {
    let target = target.trim();
    if target.is_empty() {
        return Err(JiraError::Config(
            "Choose a target Jira status before transitioning an issue.".into(),
        ));
    }
    if let Some(found) = direct_target_transition(transitions, target) {
        return Ok(found.id.trim().to_string());
    }
    Err(unreachable_target_error(
        target,
        &[],
        &available_statuses(transitions),
    ))
}

/// Maximum intermediate transitions followed when reaching a target workflow state. Bounded so a
/// misconfigured workflow can never loop indefinitely.
pub const MAX_FOLLOWUP_TRANSITION_STEPS: usize = 8;

fn negative_forward_status(label: &str) -> bool {
    [
        "won't",
        "wont",
        "cancel",
        "reject",
        "decline",
        "duplicate",
        "invalid",
        "not a bug",
        "notabug",
        "abandon",
        "obsolete",
        "closed",
        "done",
    ]
    .iter()
    .any(|needle| label.contains(needle))
}

fn progress_rank(label: &str, category: &str) -> u8 {
    if label.contains("progress")
        || label.contains("develop")
        || label.contains("working")
        || label.contains("implement")
    {
        0
    } else if label.contains("review")
        || label.contains("qa")
        || label.contains("test")
        || label.contains("verify")
    {
        1
    } else if category == "indeterminate" {
        2
    } else if label.contains("resolved")
        || label.contains("ready")
        || label.contains("open")
        || label.contains("to do")
        || label.contains("todo")
        || category == "new"
    {
        3
    } else {
        4
    }
}

/// Pick the next forward workflow transition when the target is not directly available. Skips
/// already-visited destinations, non-target done-category statuses and clearly negative branches,
/// then ranks forward-looking states ahead of ambiguous ones while preserving server order on ties.
fn progress_transition<'a>(
    transitions: &'a [JiraTransition],
    target: &str,
    visited: &[String],
) -> Option<&'a JiraTransition> {
    let mut best: Option<(u8, &'a JiraTransition)> = None;
    for transition in transitions.iter().filter(usable_transition) {
        let label = transition_destination(transition);
        if label.is_empty() || label.eq_ignore_ascii_case(target) {
            continue;
        }
        if visited.iter().any(|seen| seen.eq_ignore_ascii_case(label)) {
            continue;
        }
        let lower = label.to_ascii_lowercase();
        let category = transition
            .to_status_category_key
            .trim()
            .to_ascii_lowercase();
        if category == "done" || negative_forward_status(&lower) {
            continue;
        }
        let rank = progress_rank(&lower, &category);
        if best.is_none_or(|(best_rank, _)| rank < best_rank) {
            best = Some((rank, transition));
        }
    }
    best.map(|(_, transition)| transition)
}

/// Follow available Jira workflow transitions until `target` is reached, applying intermediate
/// forward transitions when the workflow requires multiple steps. Bounded and loop-safe.
fn transition_issue_to_target<A: JiraFollowupApi>(
    api: &A,
    key: &str,
    target: &str,
) -> Result<(), JiraError> {
    let target = target.trim();
    if target.is_empty() {
        return Err(JiraError::Config(
            "Choose a target Jira status before transitioning an issue.".into(),
        ));
    }
    let mut visited: Vec<String> = Vec::new();
    let mut available: Vec<String> = Vec::new();
    for _ in 0..MAX_FOLLOWUP_TRANSITION_STEPS {
        let transitions = api.issue_transitions(key)?;
        if let Some(found) = direct_target_transition(&transitions, target) {
            return api.transition_issue(key, found.id.trim());
        }
        available = available_statuses(&transitions);
        let Some(next) = progress_transition(&transitions, target, &visited) else {
            return Err(unreachable_target_error(target, &visited, &available));
        };
        let id = validate_transition_id(&next.id)?;
        let label = transition_destination(next).to_string();
        api.transition_issue(key, &id)?;
        visited.push(label);
    }
    Err(unreachable_target_error(target, &visited, &available))
}

/// Validate a Jira transition id resolved from the transitions endpoint. Ids are opaque strings in
/// Jira, so only empty/oversized/whitespace ids are rejected.
fn validate_transition_id(transition_id: &str) -> Result<String, JiraError> {
    let id = transition_id.trim();
    if id.is_empty()
        || id.chars().count() > 64
        || id
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || !ch.is_ascii())
    {
        return Err(JiraError::Config(
            "Jira returned an invalid workflow transition id.".into(),
        ));
    }
    Ok(id.to_string())
}

/// Time spent and optional comment for one Jira worklog.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JiraWorklogDraft {
    pub time_spent: String,
    pub comment: String,
}

impl JiraWorklogDraft {
    pub fn validate(&self) -> Result<(), JiraError> {
        validate_time_spent(&self.time_spent)?;
        validate_worklog_comment(&self.comment)?;
        Ok(())
    }
}

/// Validate and normalize Jira's `timeSpent` field. Accepts one or more `<number><unit>` tokens
/// with units `w` (weeks), `d` (days), `h` (hours) and `m` (minutes), separated by optional
/// whitespace, for example `30m`, `1h 30m` or `1d 2h`. The result is at least one positive value,
/// each unit appears at most once and the string is bounded to 32 characters.
pub fn validate_time_spent(value: &str) -> Result<String, JiraError> {
    let invalid = |detail: &str| JiraError::Config(detail.to_string());
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(invalid(
            "Add a Jira time spent value, for example 1h 30m, before logging work.",
        ));
    }
    if trimmed.chars().count() > 32 {
        return Err(invalid(
            "Keep the Jira time spent entry under 32 characters.",
        ));
    }
    let bytes = trimmed.as_bytes();
    let mut index = 0;
    let mut seen = HashSet::new();
    let mut positive = false;
    let mut normalized = String::new();
    while index < bytes.len() {
        if bytes[index] == b' ' || bytes[index] == b'\t' {
            index += 1;
            continue;
        }
        let digits_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == digits_start {
            return Err(invalid(
                "Use a Jira duration such as 30m, 1h or 1h 30m. Each number needs a unit.",
            ));
        }
        let digits = &trimmed[digits_start..index];
        let amount: u64 = digits.parse().map_err(|_| {
            invalid("Use a Jira duration such as 30m, 1h or 1h 30m. Each number needs a unit.")
        })?;
        if index >= bytes.len() {
            return Err(invalid(
                "Add a Jira unit to the time entry: w (weeks), d (days), h (hours) or m (minutes).",
            ));
        }
        let unit = bytes[index].to_ascii_lowercase();
        if !matches!(unit, b'w' | b'd' | b'h' | b'm') {
            return Err(invalid(
                "Use Jira time units w (weeks), d (days), h (hours) or m (minutes), for example 1h 30m.",
            ));
        }
        index += 1;
        if !seen.insert(unit) {
            return Err(invalid(
                "Use each Jira time unit only once, for example 1h 30m.",
            ));
        }
        if amount > 0 {
            positive = true;
        }
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        normalized.push_str(digits);
        normalized.push(unit as char);
    }
    if !positive {
        return Err(invalid("Jira time spent must be greater than zero."));
    }
    Ok(normalized)
}

/// Validate the optional Jira worklog comment. Empty is allowed; the text is capped at 500
/// characters so a modal entry stays bounded.
pub fn validate_worklog_comment(value: &str) -> Result<String, JiraError> {
    let comment = value.trim();
    if comment.chars().count() > 500 {
        return Err(JiraError::Config(
            "Keep the Jira worklog comment under 500 characters.".into(),
        ));
    }
    Ok(comment.to_string())
}

/// Build the `POST /rest/api/2/issue/{key}/worklog` body. Kept pure for request tests.
pub fn worklog_body(draft: &JiraWorklogDraft) -> Value {
    let mut body = serde_json::Map::new();
    body.insert("timeSpent".into(), json!(draft.time_spent.trim()));
    let comment = draft.comment.trim();
    if !comment.is_empty() {
        body.insert("comment".into(), json!(comment));
    }
    Value::Object(body)
}

/// Maximum length of the follow-up pull request comment posted to Jira. Kept well below Jira's
/// server limit so a long pull request title can never make the request unreadable.
pub const MAX_FOLLOWUP_COMMENT_CHARS: usize = 4_000;

/// Build the concise Jira comment containing the pull request title and canonical Azure DevOps
/// URL. Kept pure so request-shape tests never touch Jira; the URL must be an absolute HTTP(S)
/// link and the title is collapsed to one line.
pub fn followup_comment_text(pr_title: &str, pr_url: &str) -> Result<String, JiraError> {
    let url = pr_url.trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) || url.chars().count() > 2_000 {
        return Err(JiraError::Config(
            "The Azure DevOps pull request URL is missing or invalid.".into(),
        ));
    }
    let title = pr_title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = if title.is_empty() {
        "Pull request".to_string()
    } else {
        title
    };
    let text = format!("Pull request: {title}\n{url}");
    if text.chars().count() > MAX_FOLLOWUP_COMMENT_CHARS {
        return Err(JiraError::Config(
            "The Jira pull request comment is too long. Shorten the pull request title.".into(),
        ));
    }
    Ok(text)
}

/// Build the `POST /rest/api/2/issue/{key}/comment` body. Kept pure for request tests.
pub fn comment_issue_body(comment: &str) -> Result<Value, JiraError> {
    let comment = comment.trim();
    if comment.is_empty() {
        return Err(JiraError::Config(
            "Add a Jira comment before posting it.".into(),
        ));
    }
    if comment.chars().count() > MAX_FOLLOWUP_COMMENT_CHARS {
        return Err(JiraError::Config(
            "The Jira comment is too long. Shorten it before posting.".into(),
        ));
    }
    Ok(json!({ "body": comment }))
}

/// One linked issue's selected follow-up actions, captured when the user confirms the modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JiraCompletionItem {
    pub key: String,
    pub transition: Option<JiraFollowupTarget>,
    pub log_work: bool,
    /// Post a concise Jira comment with the pull request title and canonical Azure DevOps URL.
    pub comment: bool,
}

/// The explicit Jira follow-up plan for one successful Azure DevOps PR action.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JiraCompletionPlan {
    pub time_spent: String,
    pub comment: String,
    /// Pull request title and canonical URL used for the optional Jira comment.
    pub pr_title: String,
    pub pr_url: String,
    pub items: Vec<JiraCompletionItem>,
}

impl JiraCompletionPlan {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Per-issue results of a Jira follow-up run. `None` means that action was not requested;
/// `Some(Err(_))` contains the user-facing Jira error message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JiraFollowupResult {
    pub key: String,
    pub transition: Option<Result<(), String>>,
    pub worklog: Option<Result<(), String>>,
    pub comment: Option<Result<(), String>>,
}

impl JiraFollowupResult {
    pub fn failure_count(&self) -> usize {
        let mut count = 0;
        if matches!(self.transition, Some(Err(_))) {
            count += 1;
        }
        if matches!(self.worklog, Some(Err(_))) {
            count += 1;
        }
        if matches!(self.comment, Some(Err(_))) {
            count += 1;
        }
        count
    }

    pub fn failed(&self) -> bool {
        self.failure_count() > 0
    }
}

/// Results when no request could run (missing configuration, worker spawn failure): every planned
/// action is marked failed with the same message so the report and retry remain coherent.
pub fn failed_followup_results(plan: &JiraCompletionPlan, error: &str) -> Vec<JiraFollowupResult> {
    plan.items
        .iter()
        .map(|item| JiraFollowupResult {
            key: item.key.clone(),
            transition: item.transition.map(|_| Err(error.to_string())),
            worklog: item.log_work.then(|| Err(error.to_string())),
            comment: item.comment.then(|| Err(error.to_string())),
        })
        .collect()
}

/// The subset of a failed plan to retry: only actions that failed (or have no result) are kept.
/// Successful actions are never repeated, and an all-successful plan returns `None`.
pub fn retry_failed_plan(
    plan: &JiraCompletionPlan,
    results: &[JiraFollowupResult],
) -> Option<JiraCompletionPlan> {
    let mut items = Vec::new();
    for item in &plan.items {
        let result = results.iter().find(|result| result.key == item.key);
        let transition_failed = item.transition.is_some()
            && !matches!(result.and_then(|r| r.transition.as_ref()), Some(Ok(())));
        let worklog_failed =
            item.log_work && !matches!(result.and_then(|r| r.worklog.as_ref()), Some(Ok(())));
        let comment_failed =
            item.comment && !matches!(result.and_then(|r| r.comment.as_ref()), Some(Ok(())));
        if transition_failed || worklog_failed || comment_failed {
            items.push(JiraCompletionItem {
                key: item.key.clone(),
                transition: transition_failed.then_some(item.transition).flatten(),
                log_work: worklog_failed,
                comment: comment_failed,
            });
        }
    }
    (!items.is_empty()).then(|| JiraCompletionPlan {
        time_spent: plan.time_spent.clone(),
        comment: plan.comment.clone(),
        pr_title: plan.pr_title.clone(),
        pr_url: plan.pr_url.clone(),
        items,
    })
}

/// The Jira operations used by [`run_completion_followups`]. Implemented by [`JiraClient`] and
/// by deterministic fakes in tests so orchestration never needs a live Jira.
pub trait JiraFollowupApi {
    fn issue_transitions(&self, key: &str) -> Result<Vec<JiraTransition>, JiraError>;
    fn transition_issue(&self, key: &str, transition_id: &str) -> Result<(), JiraError>;
    fn log_work(&self, key: &str, draft: &JiraWorklogDraft) -> Result<(), JiraError>;
    fn add_comment(&self, key: &str, body: &str) -> Result<(), JiraError>;
}

/// Run the plan sequentially per issue: resolve and apply the requested transition first, then
/// log work and post the optional pull request comment. The three actions are independent, so a
/// failed transition still lets the requested worklog and comment run; every issue is attempted
/// and every outcome is reported. The caller runs this on a background worker after Azure DevOps
/// accepted the PR action.
pub fn run_completion_followups<A: JiraFollowupApi>(
    api: &A,
    plan: &JiraCompletionPlan,
) -> Vec<JiraFollowupResult> {
    let draft = JiraWorklogDraft {
        time_spent: plan.time_spent.clone(),
        comment: plan.comment.clone(),
    };
    let comment_body =
        plan.items.iter().any(|item| item.comment).then(|| {
            followup_comment_text(&plan.pr_title, &plan.pr_url).map_err(|err| err.message())
        });
    let mut results = Vec::with_capacity(plan.items.len());
    for item in &plan.items {
        let transition = item.transition.map(|target| {
            let outcome = transition_issue_to_target(api, &item.key, target.status_name());
            outcome.map_err(|err| err.message())
        });
        let worklog = if item.log_work {
            Some(api.log_work(&item.key, &draft).map_err(|err| err.message()))
        } else {
            None
        };
        let comment = if item.comment {
            Some(match comment_body.as_ref() {
                Some(Ok(body)) => api
                    .add_comment(&item.key, body)
                    .map_err(|err| err.message()),
                Some(Err(error)) => Err(error.clone()),
                None => Err("The Jira comment could not be prepared.".into()),
            })
        } else {
            None
        };
        results.push(JiraFollowupResult {
            key: item.key.clone(),
            transition,
            worklog,
            comment,
        });
    }
    results
}

fn selected_names(values: &[String]) -> Vec<Value> {
    let mut names: Vec<&str> = values
        .iter()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
        .into_iter()
        .map(|name| json!({ "name": name }))
        .collect()
}

fn validate_project_key(project_key: &str) -> Result<(), JiraError> {
    let project_key = project_key.trim();
    if project_key.is_empty()
        || project_key.chars().count() > 32
        || project_key
            .chars()
            .any(|ch| ch.is_whitespace() || !(ch.is_ascii_alphanumeric() || ch == '_'))
    {
        return Err(JiraError::Config(format!(
            "`{project_key}` is not a valid Jira project key."
        )));
    }
    Ok(())
}

/// Failures are already user-facing through [`JiraError::message`]. No variant includes the API
/// token or the Authorization header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JiraError {
    /// No site URL, email or token has been supplied yet.
    NotConfigured(String),
    /// The server answered 401 or 403.
    Unauthorized(String),
    /// The server answered 404.
    NotFound(String),
    /// The server answered 429; `retry_after` is the numeric `Retry-After` header, if any.
    RateLimited { retry_after: Option<u64> },
    /// Jira answered 400 or 422, typically with per-field validation messages.
    Rejected(String),
    /// The request exceeded the 20 second timeout.
    Timeout(String),
    /// Any other HTTP or transport failure.
    Http(String),
    /// A successful response could not be decoded.
    Parse(String),
    /// Invalid connection settings or issue key.
    Config(String),
}

impl JiraError {
    /// A sentence suitable for a banner or toast. Never contains the API token.
    pub fn message(&self) -> String {
        match self {
            JiraError::NotConfigured(detail) => {
                if detail.is_empty() {
                    "Jira is not configured. Add the site URL, email and API token in Settings."
                        .into()
                } else {
                    detail.clone()
                }
            }
            JiraError::Unauthorized(detail) => with_detail(
                "Jira rejected the credentials. Check the email and API token, and that the account can view the issue.",
                detail,
            ),
            JiraError::NotFound(detail) => with_detail(
                "The Jira issue was not found, or this account cannot view it.",
                detail,
            ),
            JiraError::RateLimited { retry_after } => match retry_after {
                Some(seconds) => {
                    format!("Jira is rate limiting requests. Try again in {seconds}s.")
                }
                None => "Jira is rate limiting requests. Try again later.".into(),
            },
            JiraError::Rejected(detail) => with_detail(
                "Jira rejected the request. Check the project, issue type and fix version.",
                detail,
            ),
            JiraError::Timeout(detail) => with_detail(
                "Jira took too long to respond. Check the site URL and network connection.",
                detail,
            ),
            JiraError::Http(detail) => {
                if detail.is_empty() {
                    "The request to Jira failed.".into()
                } else {
                    detail.clone()
                }
            }
            JiraError::Parse(detail) => with_detail(
                "Jira returned a response DevBridge could not read. Check that the site URL points at Jira.",
                detail,
            ),
            JiraError::Config(detail) => {
                if detail.is_empty() {
                    "The Jira settings are not valid.".into()
                } else {
                    detail.clone()
                }
            }
        }
    }
}

impl fmt::Display for JiraError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for JiraError {}

/// A Jira client. Reads are `GET` requests; [`create_issue`](Self::create_issue),
/// [`transition_issue`](Self::transition_issue), [`log_work`](Self::log_work) and
/// [`add_comment`](Self::add_comment) are the only writes and must only run from an explicit user
/// action. Cheap to clone; clones share the HTTP
/// connection pool.
///
/// The token is only kept as a derived Basic auth header and is redacted from `Debug`.
/// Construction validates the site URL and requires HTTPS.
#[derive(Clone)]
pub struct JiraClient {
    base_url: String,
    email: String,
    api_version: u8,
    http: Client,
    authorization: String,
    epic_field: Arc<Mutex<Option<Option<String>>>>,
}

impl fmt::Debug for JiraClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JiraClient")
            .field("base_url", &self.base_url)
            .field("email", &self.email)
            .field("api_version", &self.api_version)
            .field("authorization", &"<redacted>")
            .finish()
    }
}

impl JiraClient {
    /// Build a client from settings and an in-memory API token.
    ///
    /// The token is never persisted here; use [`write_token`] for that. The base URL must use
    /// `https` and is trimmed of trailing slashes.
    pub fn new(config: &JiraConfig, api_token: impl AsRef<str>) -> Result<JiraClient, JiraError> {
        let base_url = normalize_base_url(&config.base_url)?;
        let email = config.email.trim();
        if email.is_empty() {
            return Err(JiraError::NotConfigured(
                "Add the email address for the Jira account.".into(),
            ));
        }
        let token = api_token.as_ref().trim();
        if token.is_empty() {
            return Err(JiraError::NotConfigured("Add a Jira API token.".into()));
        }
        let api_version = if config.api_version == 0 {
            DEFAULT_API_VERSION
        } else {
            config.api_version
        };
        let http = Client::builder()
            .timeout(HTTP_TIMEOUT)
            .gzip(true)
            .user_agent(USER_AGENT)
            .build()
            .map_err(|err| {
                JiraError::Config(format!("Could not prepare the Jira HTTP client: {err}"))
            })?;

        Ok(JiraClient {
            base_url,
            email: email.to_string(),
            api_version,
            http,
            authorization: basic_auth_header(email, token),
            epic_field: Arc::new(Mutex::new(None)),
        })
    }

    /// Convenience constructor when the caller is not keeping a [`JiraConfig`] around.
    pub fn from_parts(
        base_url: &str,
        email: &str,
        api_token: &str,
    ) -> Result<JiraClient, JiraError> {
        Self::new(&JiraConfig::new(base_url, email), api_token)
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn email(&self) -> &str {
        &self.email
    }

    pub fn api_version(&self) -> u8 {
        self.api_version
    }

    /// The non-secret settings, suitable for saving by the caller.
    pub fn config(&self) -> JiraConfig {
        JiraConfig {
            base_url: self.base_url.clone(),
            email: self.email.clone(),
            api_version: self.api_version,
        }
    }

    /// `GET /rest/api/2/myself`; a cheap credentials check.
    pub fn test_connection(&self) -> Result<JiraUser, JiraError> {
        let value = self.get_json("myself", &[])?;
        Ok(parse_user(&value))
    }

    /// `GET /rest/api/2/issue/{key}` with only the fields DevBridge renders.
    pub fn issue(&self, key: &str) -> Result<JiraIssue, JiraError> {
        let key = normalize_issue_key(key)?;
        let path = format!("issue/{}", encode_component(&key));
        let epic_field = self.epic_field();
        let fields = match &epic_field {
            Some(field) => format!("{ISSUE_FIELDS},{field}"),
            None => ISSUE_FIELDS.to_string(),
        };
        let value = self.get_json(&path, &[("fields", fields.as_str())])?;
        Ok(parse_issue_with_epic(
            &value,
            &self.base_url,
            epic_field.as_deref(),
        ))
    }

    /// The custom field holding the Epic Link, discovered once from `/rest/api/2/field`.
    fn epic_field(&self) -> Option<String> {
        if let Ok(cache) = self.epic_field.lock()
            && let Some(field) = &*cache
        {
            return field.clone();
        }
        let found = self.get_json("field", &[]).ok().and_then(|value| {
            value.as_array().and_then(|fields| {
                fields.iter().find_map(|field| {
                    let name = text(field, "name");
                    let custom = field
                        .get("schema")
                        .map(|schema| text(schema, "custom"))
                        .unwrap_or_default();
                    let is_epic = name.eq_ignore_ascii_case("Epic Link")
                        || custom.eq_ignore_ascii_case("com.pyxis.greenhopper.jira:gh-epic-link")
                        || custom.to_ascii_lowercase().contains("gh-epic-link");
                    is_epic
                        .then(|| text(field, "id"))
                        .filter(|id| !id.is_empty())
                })
            })
        });
        if let Ok(mut cache) = self.epic_field.lock() {
            *cache = Some(found.clone());
        }
        found
    }

    /// Fetch several issues, de-duplicating keys and keeping the caller's order.
    ///
    /// Uses one request per unique key with at most `MAX_PARALLEL_REQUESTS` in flight. Keys
    /// that are not shaped like Jira keys and issues answered with 404 are skipped so one stale
    /// PR reference cannot fail the whole batch; any other error aborts the batch. This is
    /// read-only and the caller is responsible for caching the result.
    pub fn issues(&self, keys: &[String]) -> Result<Vec<JiraIssue>, JiraError> {
        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for key in keys {
            let Ok(key) = normalize_issue_key(key) else {
                continue;
            };
            if seen.insert(key.clone()) {
                unique.push(key);
            }
        }
        if unique.is_empty() {
            return Ok(Vec::new());
        }

        let workers = unique.len().min(MAX_PARALLEL_REQUESTS);
        let chunk_size = unique.len().div_ceil(workers);
        let results: Vec<IssueBatch> = std::thread::scope(|scope| {
            let handles: Vec<_> = unique
                .chunks(chunk_size)
                .enumerate()
                .map(|(chunk_index, chunk)| {
                    scope.spawn(move || {
                        let mut found = Vec::with_capacity(chunk.len());
                        for (offset, key) in chunk.iter().enumerate() {
                            match self.issue(key) {
                                Ok(issue) => {
                                    found.push((chunk_index * chunk_size + offset, issue));
                                }
                                Err(JiraError::NotFound(_)) => {}
                                Err(err) => return Err(err),
                            }
                        }
                        Ok(found)
                    })
                })
                .collect();
            handles.into_iter().map(|handle| handle.join()).collect()
        });

        let mut found = Vec::new();
        for result in results {
            match result {
                Ok(Ok(mut issues)) => found.append(&mut issues),
                Ok(Err(err)) => return Err(err),
                Err(_) => {
                    return Err(JiraError::Http(
                        "A Jira request worker stopped unexpectedly.".into(),
                    ));
                }
            }
        }
        found.sort_by_key(|(index, _)| *index);
        Ok(found.into_iter().map(|(_, issue)| issue).collect())
    }

    /// Fetch several issues in search chunks of at most 50 keys.
    ///
    /// Returns one entry per valid unique input key, in first-seen order. Keys missing from a
    /// successful search response and keys answered with 404 map to `Ok(None)`, matching
    /// [`issues`](Self::issues). If a chunk's search fails, that chunk falls back to the per-key
    /// [`issue`](Self::issue) path so a search outage cannot fail or skip otherwise readable issues.
    pub fn issues_batched(
        &self,
        keys: &[String],
    ) -> Vec<(String, Result<Option<JiraIssue>, JiraError>)> {
        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for key in keys {
            let Ok(key) = normalize_issue_key(key) else {
                continue;
            };
            if seen.insert(key.clone()) {
                unique.push(key);
            }
        }
        let mut results = Vec::with_capacity(unique.len());
        for chunk in unique.chunks(ISSUES_BATCH_CHUNK_SIZE) {
            let jql = batched_issues_jql(chunk);
            match self.search(&jql, chunk.len() as u32) {
                Ok(issues) => {
                    let mut by_key: HashMap<String, JiraIssue> = issues
                        .into_iter()
                        .map(|issue| (issue.key.to_ascii_uppercase(), issue))
                        .collect();
                    for key in chunk {
                        results.push((key.clone(), Ok(by_key.remove(key.as_str()))));
                    }
                }
                Err(_) => {
                    for key in chunk {
                        let result = match self.issue(key) {
                            Ok(issue) => Ok(Some(issue)),
                            Err(JiraError::NotFound(_)) => Ok(None),
                            Err(err) => Err(err),
                        };
                        results.push((key.clone(), result));
                    }
                }
            }
        }
        results
    }

    /// `GET /rest/api/2/search` with a URL-encoded JQL query.
    ///
    /// `max` is clamped to 1..=`MAX_SEARCH_RESULTS`. An empty query returns no issues without
    /// a request. This is read-only and intended for future project-wide views.
    pub fn search(&self, jql: &str, max: u32) -> Result<Vec<JiraIssue>, JiraError> {
        let jql = jql.trim();
        if jql.is_empty() {
            return Ok(Vec::new());
        }
        let max = max.clamp(1, MAX_SEARCH_RESULTS);
        let max_text = max.to_string();
        let epic_field = self.epic_field();
        let fields = match &epic_field {
            Some(field) => format!("{ISSUE_FIELDS},{field}"),
            None => ISSUE_FIELDS.to_string(),
        };
        let value = self.get_json(
            "search",
            &[
                ("jql", jql),
                ("maxResults", &max_text),
                ("fields", fields.as_str()),
            ],
        )?;
        Ok(parse_search_with_epic(
            &value,
            &self.base_url,
            epic_field.as_deref(),
        ))
    }

    /// Epics available in a project, used by the create form's searchable selector.
    pub fn epics(&self, project_key: &str) -> Result<Vec<JiraIssue>, JiraError> {
        validate_project_key(project_key)?;
        let jql = format!(
            "project = \"{}\" AND issuetype = Epic ORDER BY summary ASC",
            project_key.trim()
        );
        self.search(&jql, MAX_SEARCH_RESULTS)
    }

    /// `GET /rest/api/2/project/{key}/components`, `/versions` and the project's epics.
    /// Read-only project metadata for the inline create form; archived versions are omitted.
    /// The three reads are independent and run concurrently. Component and version failures
    /// still fail the call in that precedence order; an epics failure is tolerated as empty.
    pub fn project_metadata(&self, project_key: &str) -> Result<JiraProjectMetadata, JiraError> {
        validate_project_key(project_key)?;
        let project = encode_component(project_key.trim());
        let components_path = format!("project/{project}/components");
        let versions_path = format!("project/{project}/versions");
        let (components, versions, epics) = std::thread::scope(|scope| {
            let components = scope.spawn(|| self.get_json(&components_path, &[]));
            let versions = scope.spawn(|| self.get_json(&versions_path, &[]));
            let epics = scope.spawn(|| self.epics(project_key));
            (components.join(), versions.join(), epics.join())
        });
        let components = join_json_result(components)?;
        let versions = join_json_result(versions)?;
        let mut metadata = parse_project_metadata(&components, &versions);
        metadata.epics = match epics {
            Ok(result) => result.unwrap_or_default(),
            Err(_) => {
                return Err(JiraError::Http(
                    "A Jira request worker stopped unexpectedly.".into(),
                ));
            }
        };
        Ok(metadata)
    }

    /// `POST /rest/api/2/issue` for an explicit, user-initiated issue creation.
    ///
    /// The assignee is always the authenticated `/myself` account: Jira Cloud uses `accountId`,
    /// Jira Server / Data Center falls back to `name`. After Jira accepts the issue the client
    /// tries one normal read so the card gets the real status; if that read fails, a locally
    /// composed issue is returned because the creation itself already succeeded.
    pub fn create_issue(
        &self,
        draft: &JiraIssueDraft,
        user: &JiraUser,
    ) -> Result<JiraIssue, JiraError> {
        draft.validate()?;
        let assignee = JiraAssignee::from_user(user).ok_or_else(|| {
            JiraError::Config(
                "Jira did not return an accountId or user name for the current account. Check that /myself is available for this token."
                    .into(),
            )
        })?;
        let epic_field = self.epic_field();
        if draft
            .epic
            .as_deref()
            .is_some_and(|epic| !epic.trim().is_empty())
            && epic_field.is_none()
        {
            return Err(JiraError::Config(
                "This Jira project does not expose an Epic Link field.".into(),
            ));
        }
        let body = create_issue_body_with_epic(draft, &assignee, epic_field.as_deref());
        let value = self.post_json("issue", &body)?;
        let key = text(&value, "key").trim().to_ascii_uppercase();
        if key.is_empty() {
            return Err(JiraError::Parse(
                "Jira accepted the issue but did not return its key.".into(),
            ));
        }
        match self.issue(&key) {
            Ok(issue) => Ok(issue),
            Err(_) => Ok(issue_from_draft(&self.base_url, &key, draft, user)),
        }
    }

    /// `GET /rest/api/2/issue/{key}/transitions`: the workflow transitions available from the
    /// issue's current status. Read-only; the id is resolved dynamically by the caller.
    pub fn transitions(&self, key: &str) -> Result<Vec<JiraTransition>, JiraError> {
        let key = normalize_issue_key(key)?;
        let path = format!("issue/{}/transitions", encode_component(&key));
        let value = self.get_json(&path, &[])?;
        Ok(parse_transitions(&value))
    }

    /// `POST /rest/api/2/issue/{key}/transitions` for an explicit, user-initiated transition. The
    /// caller must resolve `transition_id` from [`transitions`](Self::transitions) first.
    pub fn transition_issue(&self, key: &str, transition_id: &str) -> Result<(), JiraError> {
        let key = normalize_issue_key(key)?;
        let transition_id = validate_transition_id(transition_id)?;
        let path = format!("issue/{}/transitions", encode_component(&key));
        self.post_json(&path, &transition_issue_body(&transition_id))
            .map(|_| ())
    }

    /// `POST /rest/api/2/issue/{key}/worklog` for an explicit, user-initiated work log entry.
    /// `timeSpent` is validated before any request is sent.
    pub fn log_work(&self, key: &str, draft: &JiraWorklogDraft) -> Result<(), JiraError> {
        let key = normalize_issue_key(key)?;
        let time_spent = validate_time_spent(&draft.time_spent)?;
        let comment = validate_worklog_comment(&draft.comment)?;
        let body = worklog_body(&JiraWorklogDraft {
            time_spent,
            comment,
        });
        let path = format!("issue/{}/worklog", encode_component(&key));
        self.post_json(&path, &body).map(|_| ())
    }

    /// `POST /rest/api/2/issue/{key}/comment` for an explicit, user-initiated pull request
    /// follow-up comment. The comment is validated before any request is sent.
    pub fn add_comment(&self, key: &str, comment: &str) -> Result<(), JiraError> {
        let key = normalize_issue_key(key)?;
        let body = comment_issue_body(comment)?;
        let path = format!("issue/{}/comment", encode_component(&key));
        self.post_json(&path, &body).map(|_| ())
    }

    fn post_json(&self, path: &str, body: &Value) -> Result<Value, JiraError> {
        let url = endpoint_url(&self.base_url, self.api_version, path, &[]);
        let response = self
            .http
            .post(url)
            .header(AUTHORIZATION, &self.authorization)
            .header(ACCEPT, "application/json")
            .json(body)
            .send()
            .map_err(map_request_error)?;
        let status = response.status();
        let retry_after = parse_retry_after(response.headers());
        let body = response.text().map_err(map_request_error)?;
        if !status.is_success() {
            return Err(error_for_status(status, retry_after, &body));
        }
        if body.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&body).map_err(|err| JiraError::Parse(err.to_string()))
    }

    fn get_json(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, JiraError> {
        let url = endpoint_url(&self.base_url, self.api_version, path, query);
        let response = self
            .http
            .get(url)
            .header(AUTHORIZATION, &self.authorization)
            .header(ACCEPT, "application/json")
            .send()
            .map_err(map_request_error)?;
        let status = response.status();
        let retry_after = parse_retry_after(response.headers());
        let body = response.text().map_err(map_request_error)?;
        if !status.is_success() {
            return Err(error_for_status(status, retry_after, &body));
        }
        if body.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&body).map_err(|err| JiraError::Parse(err.to_string()))
    }
}

fn join_json_result(
    result: std::thread::Result<Result<Value, JiraError>>,
) -> Result<Value, JiraError> {
    match result {
        Ok(result) => result,
        Err(_) => Err(JiraError::Http(
            "A Jira request worker stopped unexpectedly.".into(),
        )),
    }
}

impl JiraFollowupApi for JiraClient {
    fn issue_transitions(&self, key: &str) -> Result<Vec<JiraTransition>, JiraError> {
        JiraClient::transitions(self, key)
    }

    fn transition_issue(&self, key: &str, transition_id: &str) -> Result<(), JiraError> {
        JiraClient::transition_issue(self, key, transition_id)
    }

    fn log_work(&self, key: &str, draft: &JiraWorklogDraft) -> Result<(), JiraError> {
        JiraClient::log_work(self, key, draft)
    }

    fn add_comment(&self, key: &str, body: &str) -> Result<(), JiraError> {
        JiraClient::add_comment(self, key, body)
    }
}

/// Read the saved API token for `email`.
///
/// Blocking: the platform credential store may show an unlock or access prompt, so call this
/// off the UI thread. Returns `Ok(None)` when nothing is stored or the stored credential belongs
/// to a different account; change the account by writing a new token.
pub fn read_token(email: &str) -> Result<Option<String>, JiraError> {
    let email = email.trim();
    if email.is_empty() {
        return Ok(None);
    }
    let credential = Credentials::system()
        .read(CREDENTIAL_SERVICE)
        .map_err(|err| {
            JiraError::Config(format!(
                "Could not read the Jira token from the system credential store: {err}"
            ))
        })?;
    let Some(credential) = credential else {
        return Ok(None);
    };
    if credential.account() != email {
        return Ok(None);
    }
    let token = std::str::from_utf8(credential.secret()).map_err(|_| {
        JiraError::Config("The saved Jira token is not valid UTF-8. Save it again.".into())
    })?;
    Ok(Some(token.to_string()))
}

/// Save `token` for `email` in the platform credential store, replacing any previous token.
///
/// Blocking: call off the UI thread. Surrounding whitespace is trimmed. Tokens are never written
/// to SQLite or anywhere else by this module.
pub fn write_token(email: &str, token: &str) -> Result<(), JiraError> {
    let email = email.trim();
    let token = token.trim();
    if email.is_empty() {
        return Err(JiraError::NotConfigured(
            "Add the email address for the Jira account.".into(),
        ));
    }
    if token.is_empty() {
        return Err(JiraError::NotConfigured("Add a Jira API token.".into()));
    }
    Credentials::system()
        .write(CREDENTIAL_SERVICE, email, token.as_bytes())
        .map_err(|err| {
            JiraError::Config(format!(
                "Could not save the Jira token in the system credential store: {err}"
            ))
        })
}

/// Remove the saved Jira credential. Nothing stored is not an error.
///
/// Blocking: call off the UI thread. The credential store keys by service, so this clears the
/// token for whichever account was saved.
pub fn delete_token() -> Result<(), JiraError> {
    Credentials::system()
        .delete(CREDENTIAL_SERVICE)
        .map(|_| ())
        .map_err(|err| {
            JiraError::Config(format!(
                "Could not remove the Jira token from the system credential store: {err}"
            ))
        })
}

/// Find `PROJECT-1234` keys in free text (PR titles, branch names), upper-cased and de-duplicated
/// in first-seen order. Matching is heuristic: anything shaped like a Jira key, including some
/// non-Jira identifiers such as `UTF-8`, will be returned.
pub fn extract_keys(text: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    for found in ISSUE_KEY.captures_iter(text) {
        let Some(project) = found.get(1) else {
            continue;
        };
        let Some(number) = found.get(2) else {
            continue;
        };
        let key = format!("{}-{}", project.as_str(), number.as_str()).to_ascii_uppercase();
        if seen.insert(key.clone()) {
            keys.push(key);
        }
    }
    keys
}

/// Like [`extract_keys`], but only keeps keys whose project appears in `projects`
/// (case-insensitive). An empty project list yields no keys.
pub fn extract_keys_for(text: &str, projects: &[String]) -> Vec<String> {
    let wanted: HashSet<String> = projects
        .iter()
        .map(|project| project.trim().to_ascii_uppercase())
        .filter(|project| !project.is_empty())
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    extract_keys(text)
        .into_iter()
        .filter(|key| {
            key.split_once('-')
                .is_some_and(|(project, _)| wanted.contains(project))
        })
        .collect()
}

/// Keys mentioned by a pull request title or its source branch, title first.
pub fn pr_keys(title: &str, source_branch: &str) -> Vec<String> {
    extract_keys(&format!("{title}\n{source_branch}"))
}

/// The Summary prefix used when the PR-detail Jira create form opens.
///
/// Repositories are named by their API area, so the convention is `<Area>Api: `:
/// a leading `Ids` team token is dropped (`Ids Sales`, `IDS Sales` and `ids-sales` all become
/// `SalesApi: `), separators are collapsed and each remaining word is capitalized, and an
/// existing trailing `Api` is kept rather than doubled (`GatewayApi: `). Any other repository
/// name gets the suffix, so `Catalog` becomes `CatalogApi: `. Empty names and names made only of
/// separators have no prefix. The trailing space is part of the prefix so typing continues the
/// summary immediately.
pub fn summary_prefix_for_repo(repo_name: &str) -> Option<String> {
    let words: Vec<&str> = repo_name
        .split(|c: char| c.is_whitespace() || matches!(c, '-' | '_' | '.'))
        .filter(|word| !word.is_empty())
        .collect();
    let words = match words.as_slice() {
        [] => return None,
        [first, rest @ ..] if first.eq_ignore_ascii_case("ids") && !rest.is_empty() => rest,
        all => all,
    };
    let mut name: String = words.iter().map(|word| capitalize_first(word)).collect();
    if !name.to_ascii_lowercase().ends_with("api") {
        name.push_str("Api");
    }
    Some(format!("{name}: "))
}

/// Uppercase the first character and leave the rest of the word as entered, so repository names
/// such as `GatewayApi` keep their internal capitalization.
fn capitalize_first(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// JQL for the bounded PR issue-link autocomplete. Exact issue keys use the key field;
/// arbitrary text uses Jira's full-text `text` field, covering summary, description and
/// comments. Each word is a separate bounded prefix clause so multi-word searches do not need
/// an exact phrase match. Configured project keys narrow the result set when present.
pub fn link_search_jql(query: &str, projects: &[String]) -> String {
    let query = query.trim();
    if query.is_empty() {
        return String::new();
    }
    let key_match = extract_keys(query)
        .into_iter()
        .find(|key| key.eq_ignore_ascii_case(query));
    let search = match key_match {
        Some(key) => format!("key = \"{key}\""),
        None => {
            let clauses: Vec<String> = query
                .split_whitespace()
                .filter_map(clean_search_term)
                .take(8)
                .map(|term| {
                    format!(
                        "text ~ \"{}*\"",
                        term.replace('\\', "\\\\").replace('"', "\\\"")
                    )
                })
                .collect();
            if clauses.is_empty() {
                return String::new();
            }
            if clauses.len() == 1 {
                clauses[0].clone()
            } else {
                format!("({})", clauses.join(" AND "))
            }
        }
    };
    let projects: Vec<String> = projects
        .iter()
        .map(|project| project.trim().to_ascii_uppercase())
        .filter(|project| !project.is_empty())
        .collect();
    if projects.is_empty() {
        format!("{search} ORDER BY updated DESC")
    } else {
        format!(
            "project in ({}) AND {search} ORDER BY updated DESC",
            projects.join(", ")
        )
    }
}

/// JQL selecting an explicit set of issue keys, quoting and escaping each value. Callers pass
/// keys normalized by [`normalize_issue_key`].
fn batched_issues_jql(keys: &[String]) -> String {
    let list = keys
        .iter()
        .map(|key| format!("\"{}\"", key.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect::<Vec<_>>()
        .join(",");
    format!("key in ({list}) ORDER BY key")
}

/// Strip punctuation that users naturally type around search terms. Quotes are escaped rather
/// than kept when they occur inside a word; a term that is only punctuation disappears.
fn clean_search_term(term: &str) -> Option<String> {
    let term = term.trim_matches(|ch: char| {
        ch.is_whitespace()
            || matches!(
                ch,
                ',' | ';'
                    | ':'
                    | '.'
                    | '!'
                    | '?'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '<'
                    | '>'
                    | '|'
                    | '/'
                    | '"'
            )
    });
    let term = term.trim_end_matches('*');
    (!term.is_empty()).then(|| term.to_string())
}

/// `{base}/browse/{key}`.
fn issue_web_url(base_url: &str, key: &str) -> String {
    format!("{}/browse/{key}", base_url.trim_end_matches('/'))
}

fn endpoint_url(base_url: &str, api_version: u8, path: &str, query: &[(&str, &str)]) -> String {
    let mut url = format!(
        "{}/rest/api/{}/{}",
        base_url.trim_end_matches('/'),
        api_version,
        path.trim_start_matches('/')
    );
    if !query.is_empty() {
        url.push('?');
        for (index, (key, value)) in query.iter().enumerate() {
            if index > 0 {
                url.push('&');
            }
            url.push_str(&encode_component(key));
            url.push('=');
            url.push_str(&encode_component(value));
        }
    }
    url
}

fn normalize_base_url(input: &str) -> Result<String, JiraError> {
    let trimmed = input.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(JiraError::NotConfigured(
            "Add the Jira site URL, for example https://company.atlassian.net.".into(),
        ));
    }
    let url = reqwest::Url::parse(trimmed).map_err(|_| {
        JiraError::Config(
            "The Jira site URL is not a valid URL. Use https://company.atlassian.net.".into(),
        )
    })?;
    match url.scheme() {
        "https" => {}
        "http" => {
            return Err(JiraError::Config(
                "Jira must use https://. DevBridge will not send an API token over plain HTTP."
                    .into(),
            ));
        }
        _ => {
            return Err(JiraError::Config(
                "The Jira site URL must start with https://.".into(),
            ));
        }
    }
    if url.host_str().is_none() {
        return Err(JiraError::Config(
            "The Jira site URL does not name a host.".into(),
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(JiraError::Config(
            "Remove the username and password from the Jira site URL; use the email and API token fields instead."
                .into(),
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(JiraError::Config(
            "The Jira site URL cannot include a query or fragment.".into(),
        ));
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

fn normalize_issue_key(key: &str) -> Result<String, JiraError> {
    let key = key.trim().to_ascii_uppercase();
    let valid = ISSUE_KEY
        .find(&key)
        .is_some_and(|found| found.start() == 0 && found.end() == key.len());
    if valid {
        Ok(key)
    } else {
        Err(JiraError::Config(format!(
            "`{key}` is not a Jira issue key such as PROJ-1234."
        )))
    }
}

/// Basic auth for `email:api_token`. The returned header is redacted from [`JiraClient`] debug
/// output and never appears in errors.
fn basic_auth_header(email: &str, api_token: &str) -> String {
    let encoded = STANDARD.encode(format!("{email}:{api_token}").as_bytes());
    format!("Basic {encoded}")
}

fn parse_transitions(value: &Value) -> Vec<JiraTransition> {
    value
        .get("transitions")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    let to = item.get("to").unwrap_or(&Value::Null);
                    let category = to.get("statusCategory").unwrap_or(&Value::Null);
                    JiraTransition {
                        id: text(item, "id"),
                        name: text(item, "name"),
                        to_status: text(to, "name"),
                        to_status_category_key: text(category, "key"),
                    }
                })
                .filter(|transition| !transition.id.trim().is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn parse_issue(value: &Value, base_url: &str) -> JiraIssue {
    parse_issue_with_epic(value, base_url, None)
}

fn parse_issue_with_epic(value: &Value, base_url: &str, epic_field: Option<&str>) -> JiraIssue {
    let fields = value.get("fields").unwrap_or(&Value::Null);
    let status = fields.get("status").unwrap_or(&Value::Null);
    let category = status.get("statusCategory").unwrap_or(&Value::Null);
    let key = text(value, "key");
    let web_url = issue_web_url(base_url, &key);
    JiraIssue {
        key,
        summary: text(fields, "summary"),
        status: text(status, "name"),
        status_category_key: text(category, "key"),
        status_category_name: text(category, "name"),
        issue_type: fields
            .get("issuetype")
            .map(|issue_type| text(issue_type, "name"))
            .unwrap_or_default(),
        assignee: fields
            .get("assignee")
            .and_then(|assignee| opt_text(assignee, "displayName")),
        priority: fields
            .get("priority")
            .and_then(|priority| opt_text(priority, "name")),
        description: description_text(fields.get("description").unwrap_or(&Value::Null)),
        fix_versions: fields
            .get("fixVersions")
            .and_then(Value::as_array)
            .map(|versions| {
                versions
                    .iter()
                    .map(|version| text(version, "name"))
                    .filter(|name| !name.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
        components: fields
            .get("components")
            .and_then(Value::as_array)
            .map(|components| {
                components
                    .iter()
                    .map(|component| text(component, "name"))
                    .filter(|name| !name.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
        epic: epic_field
            .and_then(|field| fields.get(field))
            .and_then(epic_key),
        updated: normalize_updated(&text(fields, "updated")),
        web_url,
    }
}

fn epic_key(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_string)
        .or_else(|| {
            value
                .get("key")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .map(str::to_string)
        })
}

/// Jira Server returns a wiki-markup string; newer instances may return ADF JSON. Keep both
/// readable as plain text for the narrow detail pane.
fn description_text(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.trim().to_string();
    }
    fn walk(value: &Value, out: &mut String) {
        if let Some(text) = value.get("text").and_then(Value::as_str) {
            out.push_str(text);
        }
        if let Some(content) = value.get("content").and_then(Value::as_array) {
            for child in content {
                walk(child, out);
                if child.get("type").and_then(Value::as_str) == Some("paragraph") {
                    out.push('\n');
                }
            }
        }
    }
    let mut out = String::new();
    walk(value, &mut out);
    out.trim().to_string()
}

fn parse_user(value: &Value) -> JiraUser {
    JiraUser {
        account_id: text(value, "accountId"),
        display_name: text(value, "displayName"),
        email: text(value, "emailAddress"),
        name: text(value, "name"),
    }
}

/// The local view of a just-created issue when the follow-up detail read fails. The key, fields
/// and assignee are known from the successful POST; the status is left empty until Jira answers.
fn issue_from_draft(
    base_url: &str,
    key: &str,
    draft: &JiraIssueDraft,
    user: &JiraUser,
) -> JiraIssue {
    let assignee = user.display_name.trim();
    JiraIssue {
        key: key.to_string(),
        summary: draft.summary.trim().to_string(),
        status: String::new(),
        status_category_key: String::new(),
        status_category_name: String::new(),
        issue_type: draft.issue_type.name().to_string(),
        assignee: (!assignee.is_empty()).then(|| assignee.to_string()),
        priority: None,
        description: draft.description.trim().to_string(),
        fix_versions: draft.fix_versions.clone(),
        components: draft.components.clone(),
        epic: None,
        updated: crate::model::now_iso(),
        web_url: issue_web_url(base_url, key),
    }
}

fn parse_project_metadata(components: &Value, versions: &Value) -> JiraProjectMetadata {
    let mut component_names: Vec<String> = components
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| text(item, "name").trim().to_string())
                .filter(|name| !name.is_empty())
                .collect()
        })
        .unwrap_or_default();
    component_names.sort_by_key(|name| name.to_ascii_lowercase());
    component_names.dedup();

    let mut fix_versions: Vec<String> = versions
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter(|item| {
                    !item
                        .get("archived")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                })
                .map(|item| text(item, "name").trim().to_string())
                .filter(|name| !name.is_empty())
                .collect()
        })
        .unwrap_or_default();
    // Fix-version pickers read newest first. Numeric dotted versions compare numerically
    // ("1.10.0" after "1.9.0"); non-numeric labels fall back to a descending label sort.
    fix_versions.sort_by(|a, b| compare_versions(b, a));
    fix_versions.dedup();

    JiraProjectMetadata {
        components: component_names,
        fix_versions,
        epics: Vec::new(),
    }
}

fn parse_search(value: &Value, base_url: &str) -> Vec<JiraIssue> {
    parse_search_with_epic(value, base_url, None)
}

fn parse_search_with_epic(
    value: &Value,
    base_url: &str,
    epic_field: Option<&str>,
) -> Vec<JiraIssue> {
    value
        .get("issues")
        .and_then(Value::as_array)
        .map(|issues| {
            issues
                .iter()
                .map(|item| parse_issue_with_epic(item, base_url, epic_field))
                .filter(|issue| !issue.key.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn opt_text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// Jira Server writes offsets as `+0000`; the app's time helpers want RFC 3339 `+00:00`.
/// Anything else (including `Z`) is left untouched.
fn normalize_updated(updated: &str) -> String {
    let bytes = updated.as_bytes();
    if bytes.len() > 5 {
        let split = updated.len() - 5;
        if updated.is_char_boundary(split)
            && matches!(bytes[split], b'+' | b'-')
            && bytes[split + 1..].iter().all(u8::is_ascii_digit)
        {
            return format!(
                "{}{}:{}",
                &updated[..=split],
                &updated[split + 1..split + 3],
                &updated[split + 3..]
            );
        }
    }
    updated.to_string()
}

fn map_request_error(err: reqwest::Error) -> JiraError {
    if err.is_timeout() {
        JiraError::Timeout(String::new())
    } else {
        JiraError::Http(format!("Could not reach Jira: {err}"))
    }
}

fn parse_retry_after(headers: &HeaderMap) -> Option<u64> {
    headers.get(RETRY_AFTER)?.to_str().ok()?.trim().parse().ok()
}

fn error_for_status(status: StatusCode, retry_after: Option<u64>, body: &str) -> JiraError {
    let detail = body_detail(body);
    match status.as_u16() {
        401 | 403 => JiraError::Unauthorized(detail),
        404 => JiraError::NotFound(detail),
        429 => JiraError::RateLimited { retry_after },
        400 | 422 => JiraError::Rejected(detail),
        _ => {
            if detail.is_empty() {
                JiraError::Http(format!("Jira returned HTTP {}.", status.as_u16()))
            } else {
                JiraError::Http(format!("Jira returned HTTP {}: {detail}", status.as_u16()))
            }
        }
    }
}

/// Prefer Jira's own `errorMessages` / `errors` text, then fall back to the raw body. Capped at
/// 240 characters and whitespace-collapsed so banners stay readable.
fn body_detail(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let detail = serde_json::from_str::<Value>(trimmed)
        .ok()
        .and_then(|value| {
            let messages = value
                .get("errorMessages")
                .and_then(Value::as_array)
                .map(|messages| {
                    messages
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("; ")
                })
                .unwrap_or_default();
            if !messages.is_empty() {
                return Some(messages);
            }
            value
                .get("errors")
                .and_then(Value::as_object)
                .map(|errors| {
                    errors
                        .iter()
                        .map(|(field, message)| {
                            format!("{field}: {}", message.as_str().unwrap_or_default())
                        })
                        .collect::<Vec<_>>()
                        .join("; ")
                })
                .filter(|errors| !errors.is_empty())
        })
        .unwrap_or_else(|| trimmed.to_string());
    let collapsed = detail.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let capped: String = chars.by_ref().take(240).collect();
    if chars.next().is_some() {
        format!("{capped}…")
    } else {
        capped
    }
}

fn with_detail(base: &str, detail: &str) -> String {
    if detail.is_empty() {
        base.to_string()
    } else {
        format!("{base} {detail}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client() -> JiraClient {
        JiraClient::from_parts(
            "https://example.atlassian.net/",
            "dev@example.com",
            "test-token",
        )
        .expect("client")
    }

    #[test]
    fn client_is_clone_send_and_sync() {
        fn assert_traits<T: Clone + Send + Sync>() {}
        assert_traits::<JiraClient>();
    }

    const ISSUE_JSON: &str = r#"
    {
      "expand": "renderedFields,names,schema,operations,editmeta,changelog,versionedRepresentations",
      "id": "10042",
      "self": "https://example.atlassian.net/rest/api/2/issue/10042",
      "key": "PROJ-1234",
      "fields": {
        "summary": "Checkout fails when the cart is empty",
        "status": {
          "self": "https://example.atlassian.net/rest/api/2/status/3",
          "description": "This issue is being actively worked on.",
          "iconUrl": "https://example.atlassian.net/images/icons/statuses/inprogress.png",
          "name": "In Progress",
          "id": "3",
          "statusCategory": {
            "self": "https://example.atlassian.net/rest/api/2/statuscategory/4",
            "id": 4,
            "key": "indeterminate",
            "colorName": "yellow",
            "name": "In Progress"
          }
        },
        "issuetype": {
          "self": "https://example.atlassian.net/rest/api/2/issuetype/1",
          "id": "1",
          "description": "A problem which impairs or prevents the functions of the product.",
          "iconUrl": "https://example.atlassian.net/images/icons/issuetypes/bug.png",
          "name": "Bug",
          "subtask": false
        },
        "assignee": {
          "self": "https://example.atlassian.net/rest/api/2/user?username=alex",
          "name": "alex",
          "key": "alex",
          "emailAddress": "alex@example.com",
          "displayName": "Alex Doe",
          "active": true,
          "timeZone": "Europe/London"
        },
        "priority": {
          "self": "https://example.atlassian.net/rest/api/2/priority/2",
          "iconUrl": "https://example.atlassian.net/images/icons/priorities/high.png",
          "name": "High",
          "id": "2"
        },
        "description": "1. Add a product to the cart\n2. Remove it\n3. Checkout",
        "fixVersions": [
          { "self": "https://example.atlassian.net/rest/api/2/version/101", "name": "1.4.59" }
        ],
        "components": [
          { "self": "https://example.atlassian.net/rest/api/2/component/100", "name": "Platform" },
          { "self": "https://example.atlassian.net/rest/api/2/component/101", "name": "Checkout" }
        ],
        "customfield_10008": "PROJ-40000",
        "updated": "2026-11-20T09:14:00.000+0000"
      }
    }
    "#;

    const MINIMAL_ISSUE_JSON: &str = r#"
    {
      "key": "ABC-7",
      "fields": {
        "summary": "No owner yet",
        "status": {
          "name": "Open",
          "statusCategory": { "key": "new", "name": "To Do" }
        },
        "issuetype": { "name": "Task" },
        "assignee": null,
        "priority": null,
        "updated": "2026-11-21T10:00:00.000+0000"
      }
    }
    "#;

    #[test]
    fn extracts_keys_from_titles_and_branches() {
        assert_eq!(extract_keys("PROJ-1234: fix the cart"), vec!["PROJ-1234"]);
        assert_eq!(
            extract_keys("proj-1234 and PROJ-1234, abc-9"),
            vec!["PROJ-1234"]
        );
        assert_eq!(extract_keys("feature/PROJ-1234-thing"), vec!["PROJ-1234"]);
        assert_eq!(
            extract_keys("refs/heads/bugfix/ABC-42_more"),
            vec!["ABC-42"]
        );
        assert!(extract_keys("no keys in this sentence").is_empty());
        assert!(extract_keys("PROJ-1234abc").is_empty());
    }

    #[test]
    fn link_search_jql_is_bounded_and_escaped() {
        assert_eq!(link_search_jql("", &[]), "");
        assert_eq!(link_search_jql("   ", &[]), "");
        assert_eq!(link_search_jql("...", &[]), "");
        assert_eq!(
            link_search_jql("gateway", &[]),
            "text ~ \"gateway*\" ORDER BY updated DESC"
        );
        assert_eq!(
            link_search_jql("catalog pagination", &["PROJ".into(), "abc".into()]),
            "project in (PROJ, ABC) AND (text ~ \"catalog*\" AND text ~ \"pagination*\") ORDER BY updated DESC"
        );
        assert_eq!(
            link_search_jql("PROJ-123", &["PROJ".into()]),
            "project in (PROJ) AND key = \"PROJ-123\" ORDER BY updated DESC"
        );
        assert_eq!(
            link_search_jql("quote \" and \\ slash, (v2)!", &[]),
            "(text ~ \"quote*\" AND text ~ \"and*\" AND text ~ \"\\\\*\" AND text ~ \"slash*\" AND text ~ \"v2*\") ORDER BY updated DESC"
        );
        assert_eq!(
            link_search_jql("one two three four five six seven eight nine ten", &[]),
            "(text ~ \"one*\" AND text ~ \"two*\" AND text ~ \"three*\" AND text ~ \"four*\" AND text ~ \"five*\" AND text ~ \"six*\" AND text ~ \"seven*\" AND text ~ \"eight*\") ORDER BY updated DESC"
        );
    }

    #[test]
    fn key_extraction_can_be_limited_to_configured_projects() {
        let text = "PROJ-1 and ABC-2, then proj-3";
        assert_eq!(
            extract_keys_for(text, &["proj".to_string()]),
            vec!["PROJ-1"]
        );
        assert!(extract_keys_for(text, &[]).is_empty());
    }

    #[test]
    fn pr_keys_reads_the_title_before_the_branch() {
        assert_eq!(
            pr_keys("Fix PROJ-1234", "feature/PROJ-1234-cart"),
            vec!["PROJ-1234"]
        );
        assert_eq!(
            pr_keys("ABC-1 cleanup", "feature/PROJ-2-cart"),
            vec!["ABC-1", "PROJ-2"]
        );
    }

    #[test]
    fn issue_keys_are_normalized_and_validated() {
        assert_eq!(normalize_issue_key(" proj-1234 ").unwrap(), "PROJ-1234");
        assert!(normalize_issue_key("PROJ-1234/extra").is_err());
        assert!(normalize_issue_key("not-a-key").is_err());
        assert!(normalize_issue_key("").is_err());
    }

    #[test]
    fn jira_timestamps_are_compatible_with_the_model_helpers() {
        assert_eq!(
            normalize_updated("2026-11-20T09:14:00.000+0000"),
            "2026-11-20T09:14:00.000+00:00"
        );
        assert_eq!(
            normalize_updated("2026-11-20T09:14:00.000-0500"),
            "2026-11-20T09:14:00.000-05:00"
        );
        assert_eq!(
            normalize_updated("2026-11-20T09:14:00.000Z"),
            "2026-11-20T09:14:00.000Z"
        );
        assert_eq!(
            normalize_updated("2026-11-20T09:14:00"),
            "2026-11-20T09:14:00"
        );
        assert!(
            crate::model::parse_time(&normalize_updated("2026-11-20T09:14:00.000+0000")).is_some(),
            "Jira's +0000 offset should parse for relative time display"
        );
    }

    #[test]
    fn json_parses_a_jira_8_2_issue() {
        let value: Value = serde_json::from_str(ISSUE_JSON).expect("fixture");
        let issue = parse_issue(&value, "https://example.atlassian.net");
        assert_eq!(issue.key, "PROJ-1234");
        assert_eq!(issue.summary, "Checkout fails when the cart is empty");
        assert_eq!(issue.status, "In Progress");
        assert_eq!(issue.status_category_key, "indeterminate");
        assert_eq!(issue.status_category_name, "In Progress");
        assert_eq!(issue.issue_type, "Bug");
        assert_eq!(issue.assignee.as_deref(), Some("Alex Doe"));
        assert_eq!(issue.priority.as_deref(), Some("High"));
        assert_eq!(
            issue.description,
            "1. Add a product to the cart\n2. Remove it\n3. Checkout"
        );
        assert_eq!(issue.fix_versions, vec!["1.4.59"]);
        assert_eq!(issue.components, vec!["Platform", "Checkout"]);
        assert_eq!(issue.epic, None);
        assert_eq!(issue.updated, "2026-11-20T09:14:00.000+00:00");
        assert!(crate::model::parse_time(&issue.updated).is_some());
        assert_eq!(
            issue.web_url,
            "https://example.atlassian.net/browse/PROJ-1234"
        );
    }

    #[test]
    fn json_parses_epic_link_field() {
        let value: Value = serde_json::from_str(ISSUE_JSON).expect("fixture");
        let issue = parse_issue_with_epic(
            &value,
            "https://example.atlassian.net",
            Some("customfield_10008"),
        );
        assert_eq!(issue.epic.as_deref(), Some("PROJ-40000"));
    }

    #[test]
    fn json_parses_null_assignee_and_priority() {
        let value: Value = serde_json::from_str(MINIMAL_ISSUE_JSON).expect("fixture");
        let issue = parse_issue(&value, "https://jira.example.com/jira/");
        assert_eq!(issue.key, "ABC-7");
        assert_eq!(issue.status, "Open");
        assert_eq!(issue.status_category_key, "new");
        assert_eq!(issue.status_category_name, "To Do");
        assert_eq!(issue.issue_type, "Task");
        assert_eq!(issue.assignee, None);
        assert_eq!(issue.priority, None);
        assert_eq!(issue.web_url, "https://jira.example.com/jira/browse/ABC-7");
    }

    #[test]
    fn search_and_user_responses_parse() {
        let search: Value = serde_json::from_str(
            r#"{
              "startAt": 0,
              "maxResults": 50,
              "total": 1,
              "issues": [
                {
                  "key": "PROJ-9",
                  "fields": {
                    "summary": "One result",
                    "status": { "name": "Done", "statusCategory": { "key": "done", "name": "Done" } },
                    "issuetype": { "name": "Story" },
                    "assignee": { "displayName": "Sam" },
                    "priority": { "name": "Low" },
                    "updated": "2026-11-22T08:00:00.000+0000"
                  }
                }
              ]
            }"#,
        )
        .expect("fixture");
        let issues = parse_search(&search, "https://example.atlassian.net");
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].key, "PROJ-9");
        assert_eq!(issues[0].status_category_key, "done");

        let user: Value = serde_json::from_str(
            r#"{
              "self": "https://example.atlassian.net/rest/api/2/user?username=dev",
              "accountId": "5b10ac8d82e05b22cc7d4ef5",
              "name": "dev",
              "emailAddress": "dev@example.com",
              "displayName": "Dev Example",
              "active": true
            }"#,
        )
        .expect("fixture");
        let user = parse_user(&user);
        assert_eq!(user.account_id, "5b10ac8d82e05b22cc7d4ef5");
        assert_eq!(user.display_name, "Dev Example");
        assert_eq!(user.email, "dev@example.com");
        assert_eq!(user.name, "dev");
    }

    #[test]
    fn server_users_parse_without_an_account_id() {
        let user: Value = serde_json::from_str(
            r#"{
              "self": "https://jira.example.com/jira/rest/api/2/user?username=alex",
              "name": "alex",
              "emailAddress": "alex@example.com",
              "displayName": "Alex Doe",
              "active": true
            }"#,
        )
        .expect("fixture");
        let user = parse_user(&user);
        assert!(user.account_id.is_empty());
        assert_eq!(
            JiraAssignee::from_user(&user),
            Some(JiraAssignee::Name("alex".into()))
        );
    }

    #[test]
    fn create_assignee_prefers_the_cloud_account_id() {
        let cloud = JiraUser {
            account_id: "5b10ac8d82e05b22cc7d4ef5".into(),
            display_name: "Dev Example".into(),
            email: "dev@example.com".into(),
            name: "dev".into(),
        };
        assert_eq!(
            JiraAssignee::from_user(&cloud),
            Some(JiraAssignee::AccountId("5b10ac8d82e05b22cc7d4ef5".into()))
        );
        let server = JiraUser {
            account_id: "  ".into(),
            name: "alex".into(),
            ..cloud
        };
        assert_eq!(
            JiraAssignee::from_user(&server),
            Some(JiraAssignee::Name("alex".into()))
        );
        let anonymous = JiraUser::default();
        assert_eq!(JiraAssignee::from_user(&anonymous), None);
    }

    #[test]
    fn create_issue_body_carries_the_selected_fields_and_assignee() {
        let draft = JiraIssueDraft::new(
            " PROJ ",
            JiraIssueType::Bug,
            "  Gateway timeout retries ",
            " Retry 502s with jitter. ",
        )
        .with_selections(
            vec!["Checkout".into(), " Platform ".into()],
            vec!["1.5.0".into(), "1.4.59".into()],
        );
        assert_eq!(
            create_issue_body(
                &draft,
                &JiraAssignee::AccountId("5b10ac8d82e05b22cc7d4ef5".into())
            ),
            json!({
                "fields": {
                    "project": { "key": "PROJ" },
                    "issuetype": { "name": "Bug" },
                    "summary": "Gateway timeout retries",
                    "description": "Retry 502s with jitter.",
                    "components": [{ "name": "Checkout" }, { "name": "Platform" }],
                    "fixVersions": [{ "name": "1.4.59" }, { "name": "1.5.0" }],
                    "assignee": { "accountId": "5b10ac8d82e05b22cc7d4ef5" }
                }
            })
        );
    }

    #[test]
    fn create_issue_body_writes_the_epic_link_field() {
        let draft = JiraIssueDraft::new("PROJ", JiraIssueType::Story, "Catalog cache", "")
            .with_epic(Some("PROJ-40000".into()));
        let body = create_issue_body_with_epic(
            &draft,
            &JiraAssignee::AccountId("account".into()),
            Some("customfield_10008"),
        );
        assert_eq!(body["fields"]["customfield_10008"], "PROJ-40000");
        let body_without_field = create_issue_body(&draft, &JiraAssignee::Name("alex".into()));
        assert!(
            body_without_field["fields"]
                .as_object()
                .is_some_and(|fields| !fields.keys().any(|key| key.starts_with("customfield_"))),
            "the helper without a discovered field omits the epic"
        );
    }

    #[test]
    fn create_issue_body_omits_empty_optional_fields_and_uses_server_names() {
        for issue_type in JiraIssueType::ALL {
            let draft = JiraIssueDraft::new("PROJ", issue_type, "A summary", "");
            let body = create_issue_body(&draft, &JiraAssignee::Name("alex".into()));
            assert_eq!(
                body["fields"]["issuetype"]["name"],
                Value::String(issue_type.name().into())
            );
            assert!(body["fields"].get("description").is_none());
            assert!(body["fields"].get("components").is_none());
            assert!(body["fields"].get("fixVersions").is_none());
            assert_eq!(body["fields"]["assignee"], json!({ "name": "alex" }));
        }
    }

    #[test]
    fn create_draft_requires_project_type_and_summary() {
        let valid = JiraIssueDraft::new("PROJ", JiraIssueType::Story, "Summary", "");
        assert!(valid.validate().is_ok());
        assert!(matches!(
            JiraIssueDraft::new("", JiraIssueType::Story, "Summary", "").validate(),
            Err(JiraError::Config(_))
        ));
        assert!(matches!(
            JiraIssueDraft::new("PROJ", JiraIssueType::Story, "   ", "").validate(),
            Err(JiraError::Config(_))
        ));
        assert!(matches!(
            JiraIssueDraft::new("POS 2", JiraIssueType::Story, "Summary", "").validate(),
            Err(JiraError::Config(_))
        ));
        assert!(matches!(
            JiraIssueDraft::new("PROJ", JiraIssueType::Story, "x".repeat(256), "").validate(),
            Err(JiraError::Config(_))
        ));
    }

    #[test]
    fn project_metadata_parses_components_and_skips_archived_versions() {
        let components: Value = serde_json::from_str(
            r#"[
              { "id": "101", "name": "Platform" },
              { "id": "102", "name": "Checkout" },
              { "id": "103", "name": "Platform" },
              { "id": "104", "name": "" }
            ]"#,
        )
        .expect("components fixture");
        let versions: Value = serde_json::from_str(
            r#"[
              { "id": "201", "name": "1.5.0", "released": false, "archived": false },
              { "id": "202", "name": "1.4.59", "released": true, "archived": false },
              { "id": "203", "name": "0.9.0", "released": true, "archived": true },
              { "id": "205", "name": "1.10.0", "released": false, "archived": false },
              { "id": "206", "name": "1.5.0", "released": false, "archived": false },
              { "id": "204", "name": "", "released": false, "archived": false }
            ]"#,
        )
        .expect("versions fixture");
        let metadata = parse_project_metadata(&components, &versions);
        assert_eq!(
            metadata.components,
            vec!["Checkout".to_string(), "Platform".to_string()]
        );
        assert_eq!(
            metadata.fix_versions,
            vec![
                "1.10.0".to_string(),
                "1.5.0".to_string(),
                "1.4.59".to_string()
            ],
            "fix versions are newest first, numeric, deduplicated"
        );
    }

    #[test]
    fn urls_trim_slashes_and_encode_queries() {
        assert_eq!(
            endpoint_url(
                "https://example.atlassian.net/",
                2,
                "issue/PROJ-1234",
                &[("fields", ISSUE_FIELDS)]
            ),
            "https://example.atlassian.net/rest/api/2/issue/PROJ-1234?fields=summary%2Cstatus%2Cissuetype%2Cassignee%2Cpriority%2Cupdated%2Cdescription%2CfixVersions%2Ccomponents"
        );
        assert_eq!(
            endpoint_url(
                "https://example.atlassian.net",
                2,
                "/search",
                &[
                    ("jql", "project = PROJ AND status != Done"),
                    ("maxResults", "50"),
                ]
            ),
            "https://example.atlassian.net/rest/api/2/search?jql=project%20%3D%20PROJ%20AND%20status%20%21%3D%20Done&maxResults=50"
        );
    }

    #[test]
    fn base_urls_require_https_and_drop_trailing_slashes() {
        assert_eq!(
            normalize_base_url(" https://example.atlassian.net/ ").unwrap(),
            "https://example.atlassian.net"
        );
        assert_eq!(
            normalize_base_url("https://jira.example.com/jira///").unwrap(),
            "https://jira.example.com/jira"
        );
        assert!(normalize_base_url("http://example.atlassian.net").is_err());
        assert!(normalize_base_url("example.atlassian.net").is_err());
        assert!(normalize_base_url("ftp://example.atlassian.net").is_err());
        assert!(normalize_base_url("").is_err());
        assert!(normalize_base_url("https://user:pass@example.atlassian.net").is_err());
        assert!(normalize_base_url("https://example.atlassian.net/?x=1").is_err());
    }

    #[test]
    fn basic_auth_is_base64_and_never_debugged() {
        let header = basic_auth_header("dev@example.com", "test-token");
        assert_eq!(header, "Basic ZGV2QGV4YW1wbGUuY29tOnRlc3QtdG9rZW4=");
        assert!(!header.contains("test-token"));

        let debug = format!("{:?}", client());
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("test-token"));
        assert!(!debug.contains("ZGV2QGV4YW1wbGUuY29tOnRlc3QtdG9rZW4="));
    }

    #[test]
    fn config_defaults_and_validates() {
        let config = JiraConfig {
            base_url: "https://example.atlassian.net".into(),
            email: "dev@example.com".into(),
            api_version: 0,
        };
        let client = JiraClient::new(&config, "test-token").expect("client");
        assert_eq!(client.api_version(), DEFAULT_API_VERSION);
        assert_eq!(client.base_url(), "https://example.atlassian.net");
        assert_eq!(
            client.config(),
            JiraConfig::new("https://example.atlassian.net", "dev@example.com")
        );

        assert!(matches!(
            JiraClient::new(&config, "  "),
            Err(JiraError::NotConfigured(_))
        ));
        assert!(matches!(
            JiraClient::new(
                &JiraConfig {
                    email: String::new(),
                    ..config
                },
                "test-token"
            ),
            Err(JiraError::NotConfigured(_))
        ));
    }

    #[test]
    fn http_statuses_map_to_specific_errors() {
        let unauthorized = error_for_status(
            StatusCode::UNAUTHORIZED,
            None,
            r#"{"errorMessages":["You are not authenticated."]}"#,
        );
        assert!(matches!(unauthorized, JiraError::Unauthorized(_)));
        assert!(unauthorized.message().contains("not authenticated"));

        let forbidden = error_for_status(StatusCode::FORBIDDEN, None, "");
        assert!(matches!(forbidden, JiraError::Unauthorized(_)));

        let missing = error_for_status(StatusCode::NOT_FOUND, None, "");
        assert!(matches!(missing, JiraError::NotFound(_)));

        let limited = error_for_status(StatusCode::TOO_MANY_REQUESTS, Some(17), "");
        assert!(matches!(
            limited,
            JiraError::RateLimited {
                retry_after: Some(17)
            }
        ));
        assert!(limited.message().contains("17s"));

        let rejected = error_for_status(
            StatusCode::BAD_REQUEST,
            None,
            r#"{"errors":{"fixVersions":"Version name '9.9.9' is invalid."}}"#,
        );
        assert!(matches!(rejected, JiraError::Rejected(_)));
        assert!(rejected.message().contains("Jira rejected the request"));
        assert!(rejected.message().contains("9.9.9"));

        let server = error_for_status(
            StatusCode::INTERNAL_SERVER_ERROR,
            None,
            r#"{"errorMessages":["boom"]}"#,
        );
        assert!(matches!(server, JiraError::Http(_)));
        assert!(server.message().contains("HTTP 500"));
        assert!(server.message().contains("boom"));

        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, "17".parse().expect("header value"));
        assert_eq!(parse_retry_after(&headers), Some(17));
        assert_eq!(parse_retry_after(&HeaderMap::new()), None);
    }

    #[test]
    fn followup_targets_map_issue_types_case_insensitively() {
        for (issue_type, expected) in [
            ("Task", Some(JiraFollowupTarget::Done)),
            ("task", Some(JiraFollowupTarget::Done)),
            (" Story ", Some(JiraFollowupTarget::Done)),
            ("STORY", Some(JiraFollowupTarget::Done)),
            ("Bug", Some(JiraFollowupTarget::Fixed)),
            ("bUg", Some(JiraFollowupTarget::Fixed)),
            ("Epic", Some(JiraFollowupTarget::Done)),
            ("Sub-task", Some(JiraFollowupTarget::Done)),
            ("Custom type", Some(JiraFollowupTarget::Done)),
            ("Spike", Some(JiraFollowupTarget::Done)),
            ("  ", None),
            ("", None),
        ] {
            assert_eq!(
                JiraFollowupTarget::for_issue_type(issue_type),
                expected,
                "issue type {issue_type:?}"
            );
        }
        let mut issue = JiraIssue {
            issue_type: "BUG".into(),
            ..JiraIssue::default()
        };
        assert_eq!(
            JiraFollowupTarget::for_issue(&issue),
            Some(JiraFollowupTarget::Fixed)
        );
        issue.issue_type = "Story".into();
        assert_eq!(
            JiraFollowupTarget::for_issue(&issue),
            Some(JiraFollowupTarget::Done)
        );
    }

    #[test]
    fn transitions_parse_and_resolve_dynamically_by_destination_status() {
        let value = json!({
            "expand": "transitions",
            "transitions": [
                {
                    "id": "11",
                    "name": "Start progress",
                    "to": {
                        "name": "In Progress",
                        "statusCategory": { "key": "indeterminate" }
                    }
                },
                {
                    "id": "31",
                    "name": "Resolve issue",
                    "to": {
                        "name": "Done",
                        "statusCategory": { "key": "done" }
                    }
                },
                {
                    "id": "41",
                    "name": "Mark fixed",
                    "to": {
                        "name": "fixed",
                        "statusCategory": { "key": "done" }
                    }
                },
                {
                    "id": "  ",
                    "name": "Broken row",
                    "to": { "name": "Done" }
                }
            ]
        });
        let transitions = parse_transitions(&value);
        assert_eq!(transitions.len(), 3);
        assert_eq!(transitions[1].id, "31");
        assert_eq!(transitions[1].name, "Resolve issue");
        assert_eq!(transitions[1].to_status, "Done");
        assert_eq!(transitions[1].to_status_category_key, "done");
        assert_eq!(resolve_transition_id(&transitions, "done").unwrap(), "31");
        assert_eq!(resolve_transition_id(&transitions, "FIXED").unwrap(), "41");
        assert_eq!(resolve_transition_id(&transitions, "Fixed").unwrap(), "41");

        let no_fixed = resolve_transition_id(&transitions[..2], "Fixed").unwrap_err();
        assert!(no_fixed.message().contains("transition to Fixed"));
        assert!(no_fixed.message().contains("Available statuses"));
        assert!(no_fixed.message().contains("In Progress"));
        assert!(no_fixed.message().contains("Done"));
        assert_eq!(
            transition_issue_body("31"),
            json!({ "transition": { "id": "31" } })
        );

        // A transition whose own name matches the target still resolves when the destination
        // status is labelled differently for that workflow.
        let renamed = vec![JiraTransition {
            id: "77".into(),
            name: "Done".into(),
            to_status: "Closed".into(),
            to_status_category_key: "done".into(),
        }];
        assert_eq!(resolve_transition_id(&renamed, "Done").unwrap(), "77");
        assert!(resolve_transition_id(&[], "Done").is_err());
        assert!(resolve_transition_id(&transitions, "").is_err());

        assert!(matches!(
            validate_transition_id(""),
            Err(JiraError::Config(_))
        ));
        assert!(validate_transition_id("31").is_ok());
        assert!(validate_transition_id("a b").is_err());
    }

    #[test]
    fn time_spent_and_worklog_comment_validate_and_bound_requests() {
        for (input, expected) in [
            ("30m", "30m"),
            (" 1h 30m ", "1h 30m"),
            ("1H 30M", "1h 30m"),
            ("1d 2h 30m", "1d 2h 30m"),
            ("2w", "2w"),
            ("1h30m", "1h 30m"),
        ] {
            assert_eq!(
                validate_time_spent(input).unwrap(),
                expected,
                "time spent {input:?}"
            );
        }
        for invalid in [
            "", "   ", "30", "0h", "0h 0m", "1.5h", "-1h", "1x", "1h 1h", "30 h",
        ] {
            let error = validate_time_spent(invalid).unwrap_err();
            assert!(
                !error.message().is_empty(),
                "invalid time spent {invalid:?} needs a message"
            );
        }
        let long = "1h".repeat(20);
        assert!(validate_time_spent(&long).is_err());
        assert_eq!(validate_worklog_comment("  tested  ").unwrap(), "tested");
        assert_eq!(validate_worklog_comment("").unwrap(), "");
        assert!(validate_worklog_comment(&"x".repeat(501)).is_err());
        assert_eq!(
            worklog_body(&JiraWorklogDraft {
                time_spent: " 1h 30m ".into(),
                comment: " ".into(),
            }),
            json!({ "timeSpent": "1h 30m" })
        );
        assert_eq!(
            worklog_body(&JiraWorklogDraft {
                time_spent: "30m".into(),
                comment: " cache warmup ".into(),
            }),
            json!({ "timeSpent": "30m", "comment": "cache warmup" })
        );
        let draft = JiraWorklogDraft {
            time_spent: "bad".into(),
            comment: String::new(),
        };
        assert!(draft.validate().is_err());
        assert_eq!(
            validate_worklog_comment(&"y".repeat(500)).unwrap().len(),
            500
        );
    }

    #[test]
    fn followup_comment_text_and_body_validate_and_bound_requests() {
        let text = followup_comment_text(
            "  feat: PROJ-41851\n pagination  ",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915",
        )
        .expect("comment text");
        assert_eq!(
            text,
            "Pull request: feat: PROJ-41851 pagination\nhttps://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915"
        );
        assert!(
            followup_comment_text("", "https://example.test/pr/1")
                .unwrap()
                .starts_with("Pull request: Pull request\n")
        );
        assert!(followup_comment_text("x", "").is_err());
        assert!(followup_comment_text("x", "javascript:alert(1)").is_err());
        assert!(followup_comment_text(&"x".repeat(4_100), "https://example.test/pr/1").is_err());

        assert_eq!(
            comment_issue_body("  Pull request: fix cache\nhttps://example.test/pr/1  ").unwrap(),
            json!({ "body": "Pull request: fix cache\nhttps://example.test/pr/1" })
        );
        assert!(comment_issue_body("   ").is_err());
        assert!(comment_issue_body(&"y".repeat(MAX_FOLLOWUP_COMMENT_CHARS + 1)).is_err());
    }

    struct FakeJiraApi {
        calls: std::cell::RefCell<Vec<String>>,
        transitions: std::collections::HashMap<String, Result<Vec<JiraTransition>, JiraError>>,
        transition_results: std::collections::HashMap<String, Result<(), JiraError>>,
        worklog_results: std::collections::HashMap<String, Result<(), JiraError>>,
        comment_results: std::collections::HashMap<String, Result<(), JiraError>>,
    }

    impl FakeJiraApi {
        fn new() -> Self {
            Self {
                calls: std::cell::RefCell::new(Vec::new()),
                transitions: std::collections::HashMap::new(),
                transition_results: std::collections::HashMap::new(),
                worklog_results: std::collections::HashMap::new(),
                comment_results: std::collections::HashMap::new(),
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.borrow().clone()
        }
    }

    impl JiraFollowupApi for FakeJiraApi {
        fn issue_transitions(&self, key: &str) -> Result<Vec<JiraTransition>, JiraError> {
            self.calls
                .borrow_mut()
                .push(format!("GET transitions {key}"));
            self.transitions
                .get(key)
                .cloned()
                .unwrap_or_else(|| Err(JiraError::Http("missing script".into())))
        }

        fn transition_issue(&self, key: &str, transition_id: &str) -> Result<(), JiraError> {
            self.calls
                .borrow_mut()
                .push(format!("POST transition {key} {transition_id}"));
            self.transition_results.get(key).cloned().unwrap_or(Ok(()))
        }

        fn log_work(&self, key: &str, draft: &JiraWorklogDraft) -> Result<(), JiraError> {
            self.calls.borrow_mut().push(format!(
                "POST worklog {key} {}|{}",
                draft.time_spent, draft.comment
            ));
            self.worklog_results.get(key).cloned().unwrap_or(Ok(()))
        }

        fn add_comment(&self, key: &str, body: &str) -> Result<(), JiraError> {
            self.calls
                .borrow_mut()
                .push(format!("POST comment {key} {body}"));
            self.comment_results.get(key).cloned().unwrap_or(Ok(()))
        }
    }

    fn transition(id: &str, name: &str, to: &str) -> JiraTransition {
        JiraTransition {
            id: id.into(),
            name: name.into(),
            to_status: to.into(),
            to_status_category_key: "done".into(),
        }
    }

    fn transition_status(id: &str, name: &str, to: &str, category: &str) -> JiraTransition {
        JiraTransition {
            id: id.into(),
            name: name.into(),
            to_status: to.into(),
            to_status_category_key: category.into(),
        }
    }

    struct SteppingJiraApi {
        calls: std::cell::RefCell<Vec<String>>,
        steps: std::cell::RefCell<std::collections::VecDeque<Vec<JiraTransition>>>,
    }

    impl SteppingJiraApi {
        fn new(steps: Vec<Vec<JiraTransition>>) -> Self {
            Self {
                calls: std::cell::RefCell::new(Vec::new()),
                steps: std::cell::RefCell::new(steps.into()),
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.borrow().clone()
        }
    }

    impl JiraFollowupApi for SteppingJiraApi {
        fn issue_transitions(&self, key: &str) -> Result<Vec<JiraTransition>, JiraError> {
            self.calls
                .borrow_mut()
                .push(format!("GET transitions {key}"));
            self.steps
                .borrow_mut()
                .pop_front()
                .ok_or_else(|| JiraError::Http("no more workflow steps".into()))
        }

        fn transition_issue(&self, key: &str, transition_id: &str) -> Result<(), JiraError> {
            self.calls
                .borrow_mut()
                .push(format!("POST transition {key} {transition_id}"));
            Ok(())
        }

        fn log_work(&self, key: &str, draft: &JiraWorklogDraft) -> Result<(), JiraError> {
            self.calls.borrow_mut().push(format!(
                "POST worklog {key} {}|{}",
                draft.time_spent, draft.comment
            ));
            Ok(())
        }

        fn add_comment(&self, key: &str, body: &str) -> Result<(), JiraError> {
            self.calls
                .borrow_mut()
                .push(format!("POST comment {key} {body}"));
            Ok(())
        }
    }

    #[test]
    fn followup_worker_walks_multiple_workflow_steps_to_the_target_status() {
        let api = SteppingJiraApi::new(vec![
            vec![
                transition_status("11", "Start progress", "In Progress", "indeterminate"),
                transition_status("12", "Start review", "In Review", "indeterminate"),
                transition_status("13", "Won't fix", "Won't Do", "done"),
            ],
            vec![
                transition_status("21", "Mark fixed", "Fixed", "done"),
                transition_status("22", "Reject", "Rejected", "done"),
            ],
        ]);
        let plan = JiraCompletionPlan {
            time_spent: String::new(),
            comment: String::new(),
            pr_title: String::new(),
            pr_url: String::new(),
            items: vec![JiraCompletionItem {
                key: "PROJ-42599".into(),
                transition: Some(JiraFollowupTarget::Fixed),
                log_work: false,
                comment: false,
            }],
        };
        let results = run_completion_followups(&api, &plan);
        assert_eq!(results[0].transition, Some(Ok(())));
        assert_eq!(
            api.calls(),
            vec![
                "GET transitions PROJ-42599".to_string(),
                "POST transition PROJ-42599 11".to_string(),
                "GET transitions PROJ-42599".to_string(),
                "POST transition PROJ-42599 21".to_string(),
            ],
            "the worker moves through an intermediate forward status before Fixed"
        );

        // A loop that can only revisit a visited status fails cleanly without writing twice.
        let looping = SteppingJiraApi::new(vec![
            vec![transition_status(
                "11",
                "Start progress",
                "In Progress",
                "indeterminate",
            )],
            vec![transition_status(
                "11",
                "Start progress",
                "In Progress",
                "indeterminate",
            )],
        ]);
        let results = run_completion_followups(&looping, &plan);
        let error = results[0]
            .transition
            .clone()
            .expect("transition result")
            .unwrap_err();
        assert!(error.contains("could not reach Fixed"), "{error}");
        assert!(error.contains("In Progress"), "{error}");
        assert_eq!(
            looping.calls(),
            vec![
                "GET transitions PROJ-42599".to_string(),
                "POST transition PROJ-42599 11".to_string(),
                "GET transitions PROJ-42599".to_string(),
            ]
        );

        // Only negative/terminal non-target transitions available: no write is attempted.
        let blocked = SteppingJiraApi::new(vec![vec![
            transition_status("13", "Won't fix", "Won't Do", "done"),
            transition_status("14", "Reject", "Rejected", "done"),
        ]]);
        let results = run_completion_followups(&blocked, &plan);
        let error = results[0]
            .transition
            .clone()
            .expect("transition result")
            .unwrap_err();
        assert!(
            error.contains("did not offer a transition to Fixed"),
            "{error}"
        );
        assert_eq!(
            blocked.calls(),
            vec!["GET transitions PROJ-42599".to_string()]
        );
    }

    #[test]
    fn followup_worker_resolves_transitions_then_logs_work_per_issue() {
        let mut api = FakeJiraApi::new();
        api.transitions.insert(
            "PROJ-1".into(),
            Ok(vec![transition("31", "Resolve", "Done")]),
        );
        api.transitions
            .insert("PROJ-2".into(), Ok(vec![transition("41", "Fix", "fixed")]));
        let plan = JiraCompletionPlan {
            time_spent: "1h 30m".into(),
            comment: "cache warmup".into(),
            pr_title: "feat: PROJ-1 pagination".into(),
            pr_url: "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/42".into(),
            items: vec![
                JiraCompletionItem {
                    key: "PROJ-1".into(),
                    transition: Some(JiraFollowupTarget::Done),
                    log_work: true,
                    comment: true,
                },
                JiraCompletionItem {
                    key: "PROJ-2".into(),
                    transition: Some(JiraFollowupTarget::Fixed),
                    log_work: false,
                    comment: false,
                },
            ],
        };
        let results = run_completion_followups(&api, &plan);
        assert_eq!(
            api.calls(),
            vec![
                "GET transitions PROJ-1".to_string(),
                "POST transition PROJ-1 31".to_string(),
                "POST worklog PROJ-1 1h 30m|cache warmup".to_string(),
                "POST comment PROJ-1 Pull request: feat: PROJ-1 pagination\nhttps://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/42".to_string(),
                "GET transitions PROJ-2".to_string(),
                "POST transition PROJ-2 41".to_string(),
            ]
        );
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].key, "PROJ-1");
        assert_eq!(results[0].transition, Some(Ok(())));
        assert_eq!(results[0].worklog, Some(Ok(())));
        assert_eq!(results[0].comment, Some(Ok(())));
        assert_eq!(results[1].transition, Some(Ok(())));
        assert_eq!(results[1].worklog, None);
        assert_eq!(results[1].comment, None);
        assert_eq!(
            results
                .iter()
                .map(JiraFollowupResult::failure_count)
                .sum::<usize>(),
            0
        );
        assert!(retry_failed_plan(&plan, &results).is_none());
    }

    #[test]
    fn followup_worker_reports_partial_failures_and_retries_only_failed_actions() {
        let mut api = FakeJiraApi::new();
        api.transitions.insert(
            "PROJ-1".into(),
            Err(JiraError::Http("Jira transitions unavailable".into())),
        );
        api.transitions
            .insert("PROJ-2".into(), Ok(vec![transition("41", "Fix", "Fixed")]));
        api.transition_results.insert(
            "PROJ-2".into(),
            Err(JiraError::Rejected("workflow blocked".into())),
        );
        let plan = JiraCompletionPlan {
            time_spent: "30m".into(),
            comment: String::new(),
            pr_title: "fix: retries".into(),
            pr_url: "https://example.test/pr/2".into(),
            items: vec![
                JiraCompletionItem {
                    key: "PROJ-1".into(),
                    transition: Some(JiraFollowupTarget::Done),
                    log_work: true,
                    comment: true,
                },
                JiraCompletionItem {
                    key: "PROJ-2".into(),
                    transition: Some(JiraFollowupTarget::Fixed),
                    log_work: true,
                    comment: true,
                },
            ],
        };
        api.comment_results.insert(
            "PROJ-2".into(),
            Err(JiraError::Http("Jira comments unavailable".into())),
        );
        let results = run_completion_followups(&api, &plan);
        let expected_comment = "Pull request: fix: retries\nhttps://example.test/pr/2";
        assert_eq!(
            api.calls(),
            vec![
                "GET transitions PROJ-1".to_string(),
                "POST worklog PROJ-1 30m|".to_string(),
                format!("POST comment PROJ-1 {expected_comment}"),
                "GET transitions PROJ-2".to_string(),
                "POST transition PROJ-2 41".to_string(),
                "POST worklog PROJ-2 30m|".to_string(),
                format!("POST comment PROJ-2 {expected_comment}"),
            ]
        );
        assert!(matches!(results[0].transition, Some(Err(_))));
        assert_eq!(results[0].worklog, Some(Ok(())));
        assert_eq!(results[0].comment, Some(Ok(())));
        assert!(matches!(results[1].transition, Some(Err(_))));
        assert_eq!(results[1].worklog, Some(Ok(())));
        assert!(matches!(results[1].comment, Some(Err(_))));
        let retry = retry_failed_plan(&plan, &results).expect("failed actions retry");
        assert_eq!(retry.time_spent, "30m");
        assert_eq!(retry.pr_title, "fix: retries");
        assert_eq!(retry.pr_url, "https://example.test/pr/2");
        assert_eq!(retry.items.len(), 2);
        assert!(retry.items[0].transition.is_some());
        assert!(!retry.items[0].log_work);
        assert!(!retry.items[0].comment);
        assert!(retry.items[1].transition.is_some());
        assert!(!retry.items[1].log_work);
        assert!(retry.items[1].comment);

        let failed = failed_followup_results(&plan, "worker unavailable");
        assert_eq!(failed.len(), 2);
        assert!(failed.iter().all(JiraFollowupResult::failed));
        let transition_error = match failed[0].transition.as_ref() {
            Some(Err(error)) => error,
            other => panic!("unexpected transition result: {other:?}"),
        };
        assert!(transition_error.contains("worker unavailable"));
        assert!(matches!(failed[0].comment, Some(Err(_))));
    }

    #[test]
    fn followup_worker_reports_invalid_comment_text_without_posting() {
        let api = FakeJiraApi::new();
        let plan = JiraCompletionPlan {
            time_spent: String::new(),
            comment: String::new(),
            pr_title: "invalid url".into(),
            pr_url: String::new(),
            items: vec![JiraCompletionItem {
                key: "PROJ-1".into(),
                transition: None,
                log_work: false,
                comment: true,
            }],
        };
        let results = run_completion_followups(&api, &plan);
        assert_eq!(results.len(), 1);
        assert!(matches!(results[0].comment, Some(Err(_))));
        assert!(
            api.calls().is_empty(),
            "an invalid comment never posts to Jira"
        );
    }

    fn local_client(base_url: &str) -> JiraClient {
        JiraClient {
            base_url: base_url.to_string(),
            email: "dev@example.com".into(),
            api_version: DEFAULT_API_VERSION,
            http: Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .expect("test http client"),
            authorization: basic_auth_header("dev@example.com", "test-token"),
            epic_field: Arc::new(Mutex::new(None)),
        }
    }

    fn serve_stub_connection<F>(
        mut stream: std::net::TcpStream,
        recorded: &Mutex<Vec<String>>,
        handler: &F,
    ) where
        F: Fn(&str) -> (u16, String),
    {
        use std::io::{BufRead, BufReader, Write};

        let Ok(clone) = stream.try_clone() else {
            return;
        };
        let mut reader = BufReader::new(clone);
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
            return;
        }
        let target = request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_string();
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" || header == "\n"
            {
                break;
            }
        }
        recorded.lock().expect("requests").push(target.clone());
        let (status, body) = handler(&target);
        let reason = match status {
            200 => "OK",
            404 => "Not Found",
            500 => "Internal Server Error",
            _ => "Status",
        };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
    }

    fn start_jira_stub<F>(
        expected_requests: usize,
        handler: F,
    ) -> (String, Arc<Mutex<Vec<String>>>, std::thread::JoinHandle<()>)
    where
        F: Fn(&str) -> (u16, String) + Send + Sync + 'static,
    {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let address = listener.local_addr().expect("test server address");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let handler = Arc::new(handler);
        let join = std::thread::spawn(move || {
            let mut workers = Vec::new();
            for _ in 0..expected_requests {
                let (stream, _) = listener.accept().expect("accept test request");
                let recorded = Arc::clone(&recorded);
                let handler = Arc::clone(&handler);
                workers.push(std::thread::spawn(move || {
                    serve_stub_connection(stream, &recorded, handler.as_ref());
                }));
            }
            for worker in workers {
                let _ = worker.join();
            }
        });
        (format!("http://{address}"), requests, join)
    }

    #[test]
    fn project_metadata_runs_components_versions_and_epics_concurrently() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let handler_active = Arc::clone(&active);
        let handler_max = Arc::clone(&max_active);
        let (base_url, requests, join) = start_jira_stub(4, move |target| {
            let now = handler_active.fetch_add(1, Ordering::SeqCst) + 1;
            handler_max.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(80));
            let response = if target.ends_with("/project/PROJ/components") {
                (200, r#"[{"id":"1","name":"Platform"}]"#.to_string())
            } else if target.ends_with("/project/PROJ/versions") {
                (
                    200,
                    r#"[{"id":"2","name":"1.5.0","released":false,"archived":false}]"#.to_string(),
                )
            } else if target == "/rest/api/2/field" {
                (200, "[]".to_string())
            } else if target.starts_with("/rest/api/2/search?") {
                (200, r#"{"issues":[]}"#.to_string())
            } else {
                (404, "{}".to_string())
            };
            handler_active.fetch_sub(1, Ordering::SeqCst);
            response
        });

        let client = local_client(&base_url);
        let metadata = client.project_metadata("PROJ").expect("project metadata");
        assert_eq!(metadata.components, vec!["Platform"]);
        assert_eq!(metadata.fix_versions, vec!["1.5.0"]);
        assert!(metadata.epics.is_empty());
        assert!(
            max_active.load(Ordering::SeqCst) >= 2,
            "components, versions and epics should overlap instead of running sequentially"
        );
        let requests = requests.lock().expect("requests").clone();
        assert_eq!(requests.len(), 4);
        assert!(
            requests
                .iter()
                .any(|request| request.ends_with("/components"))
        );
        assert!(
            requests
                .iter()
                .any(|request| request.ends_with("/versions"))
        );
        assert!(
            requests
                .iter()
                .any(|request| request.starts_with("/rest/api/2/search"))
        );
        let _ = join.join();
    }

    #[test]
    fn issues_batched_maps_missing_keys_to_none_with_one_search_request() {
        let (base_url, requests, join) = start_jira_stub(2, |target| {
            if target == "/rest/api/2/field" {
                (200, "[]".to_string())
            } else if target.starts_with("/rest/api/2/search?") {
                (
                    200,
                    r#"{"issues":[
                      {"key":"PROJ-1","fields":{"summary":"One","status":{"name":"Open","statusCategory":{"key":"new","name":"To Do"}},"issuetype":{"name":"Story"},"updated":"2026-11-20T09:14:00.000+0000"}},
                      {"key":"PROJ-2","fields":{"summary":"Two","status":{"name":"Done","statusCategory":{"key":"done","name":"Done"}},"issuetype":{"name":"Task"},"updated":"2026-11-20T09:14:00.000+0000"}}
                    ]}"#
                        .to_string(),
                )
            } else {
                (404, "{}".to_string())
            }
        });
        let client = local_client(&base_url);
        let keys = vec![
            "PROJ-1".to_string(),
            "PROJ-2".to_string(),
            "PROJ-3".to_string(),
        ];
        let results = client.issues_batched(&keys);
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].0, "PROJ-1");
        assert_eq!(
            results[0]
                .1
                .as_ref()
                .expect("first result")
                .as_ref()
                .expect("found issue")
                .summary,
            "One"
        );
        assert_eq!(results[1].0, "PROJ-2");
        assert_eq!(
            results[1]
                .1
                .as_ref()
                .expect("second result")
                .as_ref()
                .expect("found issue")
                .summary,
            "Two"
        );
        assert_eq!(results[2].0, "PROJ-3");
        assert!(
            results[2].1.as_ref().expect("third result").is_none(),
            "keys absent from the search response map to Ok(None)"
        );
        let requests = requests.lock().expect("requests").clone();
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.starts_with("/rest/api/2/search?"))
                .count(),
            1,
            "one search request covers the whole batch"
        );
        assert!(
            requests.iter().all(|request| !request.contains("/issue/")),
            "a successful batch never falls back to per-key reads"
        );
        let _ = join.join();
    }

    #[test]
    fn issues_batched_falls_back_to_per_key_reads_when_search_fails() {
        let (base_url, requests, join) = start_jira_stub(4, |target| {
            if target == "/rest/api/2/field" {
                (200, "[]".to_string())
            } else if target.starts_with("/rest/api/2/search?") {
                (500, r#"{"errorMessages":["boom"]}"#.to_string())
            } else if target.contains("/issue/PROJ-1") {
                (
                    200,
                    r#"{"key":"PROJ-1","fields":{"summary":"One","status":{"name":"Open","statusCategory":{"key":"new","name":"To Do"}},"issuetype":{"name":"Story"},"updated":"2026-11-20T09:14:00.000+0000"}}"#
                        .to_string(),
                )
            } else if target.contains("/issue/PROJ-2") {
                (404, "{}".to_string())
            } else {
                (500, "{}".to_string())
            }
        });
        let client = local_client(&base_url);
        let keys = vec!["PROJ-1".to_string(), "PROJ-2".to_string()];
        let results = client.issues_batched(&keys);
        assert_eq!(results.len(), 2);
        assert_eq!(
            results[0]
                .1
                .as_ref()
                .expect("fallback result")
                .as_ref()
                .expect("per-key issue")
                .summary,
            "One"
        );
        assert!(
            results[1].1.as_ref().expect("fallback result").is_none(),
            "a per-key 404 is still skipped as Ok(None)"
        );
        let requests = requests.lock().expect("requests").clone();
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.starts_with("/rest/api/2/search?"))
                .count(),
            1
        );
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.contains("/issue/PROJ-"))
                .count(),
            2
        );
        let _ = join.join();
    }

    #[test]
    fn issues_batched_chunks_keys_by_fifty() {
        let (base_url, requests, join) = start_jira_stub(3, |target| {
            if target == "/rest/api/2/field" {
                (200, "[]".to_string())
            } else if target.starts_with("/rest/api/2/search?") {
                (200, r#"{"issues":[]}"#.to_string())
            } else {
                (404, "{}".to_string())
            }
        });
        let client = local_client(&base_url);
        let keys: Vec<String> = (1..=51).map(|index| format!("PROJ-{index}")).collect();
        let results = client.issues_batched(&keys);
        assert_eq!(results.len(), 51);
        assert!(
            results
                .iter()
                .all(|(_, result)| result.as_ref().is_ok_and(Option::is_none))
        );
        let requests = requests.lock().expect("requests").clone();
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.starts_with("/rest/api/2/search?"))
                .count(),
            2,
            "51 keys require two search requests"
        );
        let _ = join.join();
    }

    #[test]
    fn batched_issues_jql_quotes_and_escapes_keys() {
        assert_eq!(
            batched_issues_jql(&["PROJ-1".to_string(), "PROJ-2".to_string()]),
            r#"key in ("PROJ-1","PROJ-2") ORDER BY key"#
        );
        assert_eq!(
            batched_issues_jql(&[r#"A"B\C"#.to_string()]),
            r#"key in ("A\"B\\C") ORDER BY key"#
        );
    }

    #[test]
    fn summary_prefix_follows_the_repository_api_convention() {
        for (repo, expected) in [
            ("User", Some("UserApi: ")),
            ("Ids Sales", Some("SalesApi: ")),
            ("IDS Sales", Some("SalesApi: ")),
            ("ids-sales", Some("SalesApi: ")),
            ("Ids_Sales", Some("SalesApi: ")),
            (" ids - sales ", Some("SalesApi: ")),
            ("ids-sales-api", Some("SalesApi: ")),
            ("Ids Sales Api", Some("SalesApi: ")),
            ("GatewayApi", Some("GatewayApi: ")),
            ("gateway-api", Some("GatewayApi: ")),
            ("GatewayAPI", Some("GatewayAPI: ")),
            ("Catalog", Some("CatalogApi: ")),
            ("catalog", Some("CatalogApi: ")),
            ("Mobile App", Some("MobileAppApi: ")),
            ("Ids", Some("IdsApi: ")),
            ("", None),
            ("   ", None),
            (" - _ . ", None),
        ] {
            assert_eq!(
                summary_prefix_for_repo(repo).as_deref(),
                expected,
                "repository {repo:?}"
            );
        }
    }
}
