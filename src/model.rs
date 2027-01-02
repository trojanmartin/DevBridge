//! Shared application models. These are the shapes the UI renders and the cache stores.

use chrono::{DateTime, Datelike, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};

/// An Azure DevOps organization, identified by its normalized URL.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Org {
    pub name: String,
    pub url: String,
}

impl Org {
    pub fn new(name: impl Into<String>, url: impl Into<String>) -> Org {
        Org {
            name: name.into(),
            url: url.into(),
        }
    }
}

/// A project that belongs to an organization. `selected` is app state and never cached.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub org_url: String,
    pub org_name: String,
    pub name: String,
    pub id: String,
    pub description: String,
    pub visibility: String,
    pub last_update: Option<String>,
    #[serde(skip)]
    pub selected: bool,
}

impl Project {
    pub fn key(&self) -> String {
        format!("{}|{}", self.org_url, self.name)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Repo {
    pub org_url: String,
    pub org_name: String,
    pub project: String,
    pub id: String,
    pub name: String,
    pub default_branch: String,
    pub web_url: String,
    pub size: u64,
}

impl Repo {
    pub fn key(&self) -> String {
        format!("{}|{}|{}", self.org_url, self.project, self.id)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Reviewer {
    /// Azure DevOps identity id. Older cached snapshots may not have it.
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub unique_name: String,
    pub vote: i32,
    pub required: bool,
    /// Azure DevOps' `isReapprove` flag on `IdentityRefWithVote`: an approval vote that must be
    /// refreshed after newer source changes (for example when branch policies reset approvals).
    /// Newer responses and snapshots carry it; older cached reviewers default to false.
    #[serde(default)]
    pub is_reapprove: bool,
    /// Azure DevOps' `IdentityRef.isContainer` flag: groups and teams assigned as reviewers carry
    /// it. Older cached snapshots default to an individual reviewer.
    #[serde(default)]
    pub is_container: bool,
    /// Graph subject descriptor from the reviewer payload when present. Used to expand group
    /// members; older cached snapshots and individual identities leave it empty.
    #[serde(default)]
    pub descriptor: String,
}

/// One direct or nested member of an Azure DevOps reviewer group, resolved through the Graph
/// API. Fields default so partial payloads still render.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMember {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub unique_name: String,
    /// Mail address reported by Graph when it differs from the principal name.
    #[serde(default)]
    pub mail: String,
}

impl GroupMember {
    /// The member's display name, falling back to the principal name or id.
    pub fn label(&self) -> String {
        let display = self.display_name.trim();
        if !display.is_empty() {
            return display.to_string();
        }
        let unique = self.unique_name.trim();
        if !unique.is_empty() {
            return unique.to_string();
        }
        self.mail.trim().to_string()
    }

    /// Whether this group member is the signed-in user. Matches Azure DevOps id, unique name or
    /// email (mail address or principal name).
    pub fn matches_me(&self, me: &Me) -> bool {
        let id_match = !me.id.trim().is_empty()
            && !self.id.trim().is_empty()
            && self.id.trim().eq_ignore_ascii_case(me.id.trim());
        let unique = me.unique_name.trim();
        let email_match = !unique.is_empty()
            && ((!self.unique_name.trim().is_empty()
                && self.unique_name.trim().eq_ignore_ascii_case(unique))
                || (!self.mail.trim().is_empty() && self.mail.trim().eq_ignore_ascii_case(unique)));
        let fallback_name = unique.is_empty()
            && self.unique_name.trim().is_empty()
            && self.mail.trim().is_empty()
            && !me.display_name.trim().is_empty()
            && !self.display_name.trim().is_empty()
            && self
                .display_name
                .trim()
                .eq_ignore_ascii_case(me.display_name.trim());
        id_match || email_match || fallback_name
    }
}

impl Reviewer {
    /// Azure DevOps vote values: 10 approved, 5 approved with suggestions, 0 no vote,
    /// -5 waiting, -10 rejected.
    pub fn vote_label(&self) -> &'static str {
        match self.vote {
            10 => "Approved",
            5 => "Approved with suggestions",
            0 => "No vote",
            -5 => "Waiting",
            -10 => "Rejected",
            _ => "No vote",
        }
    }

    pub fn approved(&self) -> bool {
        self.vote >= 5
    }

    pub fn rejected(&self) -> bool {
        self.vote <= -10
    }

    /// Azure DevOps marks an existing approval with `isReapprove` when new changes or a reset
    /// policy require the reviewer to approve again. The flag only applies to an approval vote.
    pub fn requires_reapproval(&self) -> bool {
        self.is_reapprove && self.approved()
    }

    /// The reviewer's state as Azure DevOps surfaces it: an approval that must be refreshed is
    /// shown as `Reapprove`, while every other vote keeps its normal label.
    pub fn state_label(&self) -> &'static str {
        if self.requires_reapproval() {
            "Reapprove"
        } else {
            self.vote_label()
        }
    }

    /// Whether this individual reviewer row is the signed-in user. Group rows are matched
    /// through their resolved members instead.
    pub fn matches_me(&self, me: &Me) -> bool {
        let id_match = !me.id.trim().is_empty()
            && !self.id.trim().is_empty()
            && self.id.trim().eq_ignore_ascii_case(me.id.trim());
        let unique_match = !me.unique_name.trim().is_empty()
            && !self.unique_name.trim().is_empty()
            && self
                .unique_name
                .trim()
                .eq_ignore_ascii_case(me.unique_name.trim());
        let name_match = !me.display_name.trim().is_empty()
            && !self.name.trim().is_empty()
            && self
                .name
                .trim()
                .eq_ignore_ascii_case(me.display_name.trim());
        id_match || unique_match || name_match
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RepoTag {
    pub name: String,
    /// Short commit label displayed in rows.
    pub commit: String,
    /// The ref's current object id (a tag object for annotated tags), used when deleting.
    #[serde(default)]
    pub object_id: String,
    /// The full peeled commit id this tag points to, used as a create-branch/tag source.
    #[serde(default)]
    pub commit_id: String,
}

/// One branch-policy scope from Azure DevOps' Git policy configuration list. Enabled policy
/// configurations scoped to a branch mark that branch as protected in the branch pickers.
/// The policy name/kind travel with the scope so branch picker popovers can explain which
/// validations protect a branch, not just that some policy does.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchPolicyScope {
    pub repository_id: String,
    pub ref_name: String,
    pub match_kind: String,
    /// Human-readable policy name, for example `Build: Catalog CI`.
    #[serde(default)]
    pub policy_name: String,
    /// Azure DevOps policy type display name, for example `Build` or `Required reviewers`.
    #[serde(default)]
    pub policy_kind: String,
    /// Whether the policy blocks completion until it passes.
    #[serde(default)]
    pub is_blocking: bool,
}

impl BranchPolicyScope {
    /// The policy name shown to the user, falling back to the kind when no custom name exists.
    pub fn policy_label(&self) -> String {
        let name = self.policy_name.trim();
        if !name.is_empty() {
            return name.to_string();
        }
        let kind = self.policy_kind.trim();
        if !kind.is_empty() {
            return kind.to_string();
        }
        "Branch policy".into()
    }

    /// The branch pattern this scope matches, with `refs/heads/` removed and Prefix scopes
    /// rendered as their effective wildcard (`release/` → `release/*`).
    pub fn pattern_label(&self) -> String {
        let kind = self.match_kind.trim().to_ascii_lowercase();
        if kind == "defaultbranch" {
            return "Default branch".into();
        }
        let raw = self.ref_name.trim();
        let branch = raw
            .strip_prefix("refs/heads/")
            .or_else(|| raw.strip_prefix("refs/"))
            .unwrap_or(raw)
            .trim_start_matches('/');
        if kind == "prefix" && !branch.contains(['*', '?']) {
            format!("{branch}*")
        } else {
            branch.to_string()
        }
    }

    /// Whether this scope follows the repository default branch.
    pub fn is_default_branch(&self) -> bool {
        self.match_kind.trim().eq_ignore_ascii_case("defaultbranch")
    }

    /// Whether the scope is an exact branch, a wildcard/prefix pattern, or the default branch.
    pub fn match_label(&self) -> &'static str {
        if self.is_default_branch() {
            "Default branch"
        } else if self.match_kind.trim().eq_ignore_ascii_case("prefix")
            || self.ref_name.contains(['*', '?'])
        {
            "Wildcard"
        } else {
            "Exact match"
        }
    }

    /// Whether this scope applies to `branch` in the repository. Project-wide scopes have an
    /// empty repository id; `DefaultBranch` follows the repository's default branch.
    pub fn applies_to(&self, repository_id: &str, default_branch: &str, branch: &str) -> bool {
        let branch = branch.trim().trim_start_matches("refs/heads/");
        if branch.is_empty() {
            return false;
        }
        let scope_repo = self.repository_id.trim();
        if !scope_repo.is_empty() && !scope_repo.eq_ignore_ascii_case(repository_id.trim()) {
            return false;
        }
        let target = format!("refs/heads/{branch}");
        let kind = self.match_kind.trim().to_ascii_lowercase();
        if kind == "defaultbranch" {
            let default = default_branch.trim().trim_start_matches("refs/heads/");
            return !default.is_empty() && target == format!("refs/heads/{default}");
        }
        let raw_scope = self.ref_name.trim();
        if raw_scope.is_empty() {
            return false;
        }
        let scope = if raw_scope.starts_with("refs/") {
            raw_scope.to_string()
        } else {
            format!("refs/heads/{}", raw_scope.trim_start_matches('/'))
        };
        let wildcard = scope.contains(['*', '?']);
        match kind.as_str() {
            "exact" | "" => {
                if wildcard {
                    ref_pattern_matches(&scope, &target)
                } else {
                    target == scope
                }
            }
            "prefix" => {
                if wildcard {
                    // Azure DevOps stores `rc/*` as `refs/heads/rc/` with `Prefix`; tolerate the
                    // literal wildcard form too, including a bare `rc/*`.
                    ref_pattern_matches(&scope, &target)
                } else {
                    target.starts_with(&scope)
                }
            }
            _ => false,
        }
    }
}

/// Match a ref against a branch-policy pattern. `*` matches any run of characters and `?` one.
fn ref_pattern_matches(pattern: &str, value: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let value: Vec<char> = value.chars().collect();
    let (mut pi, mut vi) = (0, 0);
    let mut star: Option<usize> = None;
    let mut star_value = 0;
    while vi < value.len() {
        if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == value[vi]) {
            pi += 1;
            vi += 1;
        } else if pi < pattern.len() && pattern[pi] == '*' {
            star = Some(pi);
            star_value = vi;
            pi += 1;
        } else if let Some(star_index) = star {
            pi = star_index + 1;
            star_value += 1;
            vi = star_value;
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}

/// Expand policy scopes into the repository's protected branch names, including the default
/// branch when a `DefaultBranch` scope protects it.
pub fn protected_branches(
    scopes: &[BranchPolicyScope],
    repository_id: &str,
    default_branch: &str,
    branches: &[String],
) -> Vec<String> {
    let default = default_branch.trim();
    let mut out = Vec::new();
    let candidates = branches
        .iter()
        .map(String::as_str)
        .chain((!default.is_empty()).then_some(default));
    for branch in candidates {
        let branch = branch.trim();
        if branch.is_empty()
            || out
                .iter()
                .any(|existing: &String| existing.as_str() == branch)
        {
            continue;
        }
        if scopes
            .iter()
            .any(|scope| scope.applies_to(repository_id, default, branch))
        {
            out.push(branch.to_string());
        }
    }
    out
}

/// A README found at the repository's default branch, already bounded for rendering.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoReadme {
    pub path: String,
    pub content: String,
    /// The file was longer than the overview render budget.
    pub truncated: bool,
}

/// Compare tag names as versions when possible, ignoring a leading `v` and a prerelease suffix.
/// Azure DevOps' refs endpoint does not return tag creation dates, so version order is the most
/// reliable "newest first" order available.
pub fn tag_version(name: &str) -> Option<Vec<u64>> {
    let name = name.trim();
    let name = name
        .strip_prefix('v')
        .or_else(|| name.strip_prefix('V'))
        .unwrap_or(name);
    let core = name.split(['-', '+']).next().unwrap_or(name);
    core.split('.')
        .map(|part| part.parse::<u64>().ok())
        .collect()
}

pub fn compare_tag_names(a: &str, b: &str) -> std::cmp::Ordering {
    match (tag_version(a), tag_version(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        _ => a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()),
    }
}

/// Newest versions first. Non-version tags fall back to descending case-insensitive order.
pub fn sort_tags_newest_first(tags: &mut [RepoTag]) {
    tags.sort_by(|a, b| compare_tag_names(&b.name, &a.name));
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PullRequest {
    pub org_url: String,
    pub org_name: String,
    pub project: String,
    pub project_id: String,
    pub repo: String,
    pub id: i64,
    pub title: String,
    pub description: String,
    pub author: String,
    pub author_unique: String,
    pub source: String,
    pub target: String,
    pub created: String,
    pub updated: String,
    pub closed: Option<String>,
    pub status: String,
    pub merge_status: String,
    pub draft: bool,
    pub reviewers: Vec<Reviewer>,
    pub web_url: String,
    /// The source commit Azure DevOps expects back when completing the PR. Empty in old cached
    /// snapshots until the next refresh.
    #[serde(default)]
    pub last_merge_source_commit: String,
    /// Azure DevOps auto-complete state, when one has been set.
    #[serde(default)]
    pub auto_complete: Option<PrAutoComplete>,
}

/// Azure DevOps' cap on reviewers when a pull request is created.
pub const MAX_PR_REVIEWERS: usize = 50;

/// Explicit fields for creating a pull request. Branch values may be typed with or without the
/// `refs/heads/` prefix; [`crate::az_rest::AzRest::create_pull_request`] normalizes them.
///
/// Reviewers are owned rather than borrowed so the form can move them across into the worker
/// thread that sends the request. The REST body deduplicates them by identity id.
#[derive(Clone, Debug)]
pub struct NewPullRequest<'a> {
    pub source: &'a str,
    pub target: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub draft: bool,
    pub reviewers: Vec<IdentityRef>,
}

/// The completion options stored with an Azure DevOps auto-complete request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrAutoComplete {
    /// Display name or unique name of the user who set auto-complete.
    pub set_by: String,
    /// API merge-strategy value, such as `squash`.
    pub merge_strategy: String,
    pub delete_source_branch: bool,
}

/// An Azure DevOps identity returned by the identity picker.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityRef {
    pub id: String,
    pub display_name: String,
    pub unique_name: String,
}

impl IdentityRef {
    pub fn label(&self) -> String {
        if self.display_name.trim().is_empty() {
            self.unique_name.clone()
        } else if self.unique_name.trim().is_empty()
            || self
                .unique_name
                .eq_ignore_ascii_case(self.display_name.trim())
        {
            self.display_name.clone()
        } else {
            format!("{} ({})", self.display_name, self.unique_name)
        }
    }
}

/// The merge strategy sent when completing a pull request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MergeStrategy {
    #[default]
    NoFastForward,
    Squash,
    Rebase,
    RebaseMerge,
}

impl MergeStrategy {
    pub const ALL: [MergeStrategy; 4] = [
        MergeStrategy::NoFastForward,
        MergeStrategy::Squash,
        MergeStrategy::Rebase,
        MergeStrategy::RebaseMerge,
    ];

    pub fn label(self) -> &'static str {
        match self {
            MergeStrategy::NoFastForward => "Merge (no fast-forward)",
            MergeStrategy::Squash => "Squash merge",
            MergeStrategy::Rebase => "Rebase and fast-forward",
            MergeStrategy::RebaseMerge => "Rebase with merge commit",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            MergeStrategy::NoFastForward => {
                "Creates a merge commit and keeps the source branch history."
            }
            MergeStrategy::Squash => {
                "Combines all source commits into one commit on the target branch."
            }
            MergeStrategy::Rebase => {
                "Rebases the source commits and fast-forwards the target branch."
            }
            MergeStrategy::RebaseMerge => {
                "Rebases the source commits, then creates a merge commit on the target."
            }
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            MergeStrategy::NoFastForward => "no-fast-forward",
            MergeStrategy::Squash => "squash",
            MergeStrategy::Rebase => "rebase",
            MergeStrategy::RebaseMerge => "rebase-merge",
        }
    }

    /// The value Azure DevOps' `completionOptions.mergeStrategy` expects.
    pub fn api_value(self) -> &'static str {
        match self {
            MergeStrategy::NoFastForward => "noFastForward",
            MergeStrategy::Squash => "squash",
            MergeStrategy::Rebase => "rebase",
            MergeStrategy::RebaseMerge => "rebaseMerge",
        }
    }

    pub fn from_api_value(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "nofastforward" | "no-fast-forward" => Some(MergeStrategy::NoFastForward),
            "squash" => Some(MergeStrategy::Squash),
            "rebase" => Some(MergeStrategy::Rebase),
            "rebasemerge" | "rebase-merge" => Some(MergeStrategy::RebaseMerge),
            _ => None,
        }
    }
}

/// Cached review progress for one pull request, derived only from reviewer votes and flags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewSummary<'a> {
    /// Current approvals. Reapproval-flagged approvals are excluded.
    pub approved: usize,
    pub total: usize,
    /// Reviewers whose approval Azure DevOps flagged for reapproval.
    pub reapproval: Vec<&'a str>,
    /// Required reviewers who have neither approved nor rejected.
    pub required_pending: Vec<&'a str>,
    pub rejected: Vec<&'a str>,
}

impl ReviewSummary<'_> {
    pub fn label(&self) -> String {
        if self.total == 0 {
            "No reviewers".to_string()
        } else if !self.reapproval.is_empty() {
            let noun = if self.reapproval.len() == 1 {
                "reapproval"
            } else {
                "reapprovals"
            };
            format!(
                "{}/{} approved, {} {noun} needed",
                self.approved,
                self.total,
                self.reapproval.len()
            )
        } else {
            format!("{}/{} approved", self.approved, self.total)
        }
    }

    pub fn help(&self) -> String {
        let mut help = if self.total == 0 {
            "No reviewers requested".to_string()
        } else {
            format!("{} of {} reviewers approved", self.approved, self.total)
        };
        if !self.required_pending.is_empty() {
            help.push_str(&format!(
                "; waiting on required {}",
                join_names(&self.required_pending)
            ));
        }
        if !self.rejected.is_empty() {
            help.push_str(&format!("; rejected by {}", join_names(&self.rejected)));
        }
        if !self.reapproval.is_empty() {
            help.push_str(&format!(
                "; reapproval requested from {}",
                join_names(&self.reapproval)
            ));
        }
        help
    }
}

pub(crate) fn join_names(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [only] => (*only).to_string(),
        [first, second] => format!("{first} and {second}"),
        _ => {
            let (last, rest) = names.split_last().expect("non-empty names");
            format!("{} and {last}", rest.join(", "))
        }
    }
}

impl PullRequest {
    pub fn key(&self) -> String {
        format!("{}|{}|{}", self.org_url, self.project, self.id)
    }

    pub fn has_conflicts(&self) -> bool {
        self.merge_status.eq_ignore_ascii_case("conflicts")
    }

    /// A short, human-readable merge readiness label. Draft state wins over the REST merge
    /// status, and an empty/notSet status means Azure DevOps has not evaluated the PR yet.
    pub fn merge_label(&self) -> &'static str {
        if self.draft {
            "Draft"
        } else if self.has_conflicts() {
            "Conflicts"
        } else {
            match self.merge_status.to_ascii_lowercase().as_str() {
                "succeeded" => "Mergeable",
                "rejectedbypolicy" | "blocked" => "Blocked by policy",
                "failure" | "failed" => "Merge blocked",
                "" | "notset" => "Merge status pending",
                _ => "Merge status unknown",
            }
        }
    }

    /// A stable signature of the pull-request fields a reviewer actually cares about. Local
    /// timestamps, labels, descriptions and unrelated metadata are deliberately excluded so a
    /// refresh only turns a read row into "Updated" when its meaningful state changed.
    pub fn fingerprint(&self) -> String {
        let mut reviewers: Vec<String> = self
            .reviewers
            .iter()
            .map(|reviewer| {
                let identity = if reviewer.unique_name.is_empty() {
                    reviewer.name.to_ascii_lowercase()
                } else {
                    reviewer.unique_name.to_ascii_lowercase()
                };
                format!("{identity}:{}:{}", reviewer.vote, reviewer.required)
            })
            .collect();
        reviewers.sort();
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}",
            self.updated.trim(),
            self.status.to_ascii_lowercase(),
            self.merge_status.to_ascii_lowercase(),
            self.draft,
            self.title,
            self.source,
            self.target,
            reviewers.join(",")
        )
    }

    pub fn is_active(&self) -> bool {
        self.status.eq_ignore_ascii_case("active")
    }

    /// Whether this pull request was abandoned. Only these can be reactivated; completed pull
    /// requests stay immutable.
    pub fn is_abandoned(&self) -> bool {
        self.status.eq_ignore_ascii_case("abandoned")
    }

    /// The green "Mergeable" state used by the PR header. Drafts and conflicts are never
    /// mergeable; an empty/notSet status means Azure DevOps has not finished evaluating the PR.
    pub fn is_mergeable(&self) -> bool {
        self.merge_label() == "Mergeable"
    }

    /// Whether the explicit Complete action can be offered. Azure DevOps still validates
    /// policies and branch state; this only filters states the API always rejects.
    pub fn can_complete(&self) -> bool {
        self.complete_block_reason().is_none()
    }

    pub fn complete_block_reason(&self) -> Option<&'static str> {
        if !self.is_active() {
            Some("Only active pull requests can be completed.")
        } else if self.draft {
            Some("Publish the draft before completing this pull request.")
        } else if self.has_conflicts() {
            Some("Resolve the merge conflicts before completing this pull request.")
        } else if self.last_merge_source_commit.trim().is_empty() {
            Some("Refresh the pull request before completing it.")
        } else {
            None
        }
    }

    pub fn is_merged(&self) -> bool {
        self.status.eq_ignore_ascii_case("completed")
    }

    /// Whether the signed-in user authored this pull request. Matches the author's unique name
    /// or display name case-insensitively, and never matches missing identities.
    pub fn is_mine(&self, me: Option<&Me>) -> bool {
        me.is_some_and(|me| me.matches_name(&self.author_unique) || me.matches_name(&self.author))
    }

    /// Group-aware variant: `is_group_member` answers whether the signed-in user is a member of
    /// the given group reviewer. Individual reviewer matches keep their existing behavior.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn awaiting_my_review_with(
        &self,
        me: Option<&Me>,
        is_group_member: impl Fn(&Reviewer) -> bool,
    ) -> bool {
        let Some(me) = me else { return false };
        self.reviewers.iter().any(|reviewer| {
            let matches = if reviewer.is_container {
                is_group_member(reviewer)
            } else {
                reviewer.matches_me(me)
            };
            matches && (reviewer.vote <= 0 || reviewer.requires_reapproval())
        })
    }

    /// Current approvals only: an approval Azure DevOps marked for reapproval no longer counts
    /// as approved until the reviewer refreshes it.
    pub fn approvals(&self) -> usize {
        self.reviewers
            .iter()
            .filter(|r| r.approved() && !r.requires_reapproval())
            .count()
    }

    /// Shared review summary used by the PR header, Reviewers card, Review details sheet and
    /// inbox rows so reapproval never appears as a current approval in one place and a warning
    /// in another.
    pub fn review_summary(&self) -> ReviewSummary<'_> {
        let total = self.reviewers.len();
        let approved = self.approvals();
        let reapproval = self
            .reviewers
            .iter()
            .filter(|reviewer| reviewer.requires_reapproval())
            .map(|reviewer| reviewer.name.as_str())
            .collect();
        let required_pending = self
            .reviewers
            .iter()
            .filter(|reviewer| reviewer.required && !reviewer.approved() && !reviewer.rejected())
            .map(|reviewer| reviewer.name.as_str())
            .collect();
        let rejected = self
            .reviewers
            .iter()
            .filter(|reviewer| reviewer.rejected())
            .map(|reviewer| reviewer.name.as_str())
            .collect();
        ReviewSummary {
            approved,
            total,
            reapproval,
            required_pending,
            rejected,
        }
    }

    /// Whether a local page filter matches this row. The filter covers the fields the inbox
    /// lists: title, author, repository, project and both branch refs.
    pub fn matches_search(&self, query: &str) -> bool {
        let query = query.trim();
        if query.is_empty() {
            return true;
        }
        [
            self.title.as_str(),
            self.repo.as_str(),
            self.project.as_str(),
            self.author.as_str(),
        ]
        .iter()
        .any(|field| contains_ignore_ascii_case(field, query))
            || branch_matches_search(&self.source, query)
            || branch_matches_search(&self.target, query)
    }

    /// The date used for "recently merged" and activity ordering.
    pub fn activity_time(&self) -> &str {
        self.closed
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.updated)
    }
}

/// The last state of a pull request the user opened. The fingerprint is compared with the
/// current snapshot row to classify activity as New, Updated or Read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrSeen {
    pub org_url: String,
    pub project: String,
    pub pr_id: i64,
    pub fingerprint: String,
    pub seen_at: String,
}

impl PrSeen {
    pub fn key(&self) -> String {
        format!("{}|{}|{}", self.org_url, self.project, self.pr_id)
    }
}

/// An app-local follow/watch marker for one pull request. Keyed like [`PullRequest::key`] so the
/// inbox can match cached rows without another lookup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FollowedPr {
    pub org_url: String,
    pub project: String,
    pub pr_id: i64,
}

impl FollowedPr {
    pub fn key(&self) -> String {
        format!("{}|{}|{}", self.org_url, self.project, self.pr_id)
    }
}

/// The definition queue state Azure DevOps stores as `queueStatus`. Paused and disabled both
/// stop new runs; paused is the reversible queue pause while disabled is the fuller stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PipelineQueueStatus {
    Enabled,
    Paused,
    Disabled,
}

impl PipelineQueueStatus {
    pub fn api_value(self) -> &'static str {
        match self {
            PipelineQueueStatus::Enabled => "enabled",
            PipelineQueueStatus::Paused => "paused",
            PipelineQueueStatus::Disabled => "disabled",
        }
    }

    pub fn from_api(value: &str) -> Option<Self> {
        if value.eq_ignore_ascii_case("enabled") {
            Some(PipelineQueueStatus::Enabled)
        } else if value.eq_ignore_ascii_case("paused") {
            Some(PipelineQueueStatus::Paused)
        } else if value.eq_ignore_ascii_case("disabled") {
            Some(PipelineQueueStatus::Disabled)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Pipeline {
    pub org_url: String,
    pub org_name: String,
    pub project: String,
    pub id: i64,
    pub name: String,
    pub folder: String,
    pub web_url: String,
    /// The definition is paused/disabled in Azure DevOps. Defaults keep old snapshots readable.
    #[serde(default)]
    pub disabled: bool,
    /// The definition is paused (`queueStatus: paused`), a distinct state from disabled.
    #[serde(default)]
    pub paused: bool,
}

impl Pipeline {
    pub fn key(&self) -> String {
        format!("{}|{}|{}", self.org_url, self.project, self.id)
    }
}

/// Azure DevOps returns folder paths with either slash style, and a leading separator. Grouping
/// and the persisted collapse keys use one canonical `Parent/Child` form without the prefix.
pub fn normalize_pipeline_folder(folder: &str) -> String {
    let mut out = String::with_capacity(folder.len());
    for segment in folder
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty() && *segment != ".")
    {
        if !out.is_empty() {
            out.push('/');
        }
        out.push_str(segment);
    }
    out
}

/// One runtime or template parameter recorded on a pipeline run. Values are formatted for
/// display from Azure DevOps' JSON parameter payload.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunParameter {
    pub name: String,
    pub value: String,
}

impl RunParameter {
    /// Azure DevOps system/template parameters use the reserved `system.*` prefix (occasionally
    /// normalized with an underscore). They are hidden by default and only shown when the user
    /// opts into system parameters in the Pipelines UI.
    pub fn is_system(&self) -> bool {
        let name = self.name.trim().to_ascii_lowercase();
        name == "system" || name.starts_with("system.") || name.starts_with("system_")
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PipelineRun {
    pub org_url: String,
    pub org_name: String,
    pub project: String,
    pub pipeline_id: i64,
    pub pipeline_name: String,
    pub id: i64,
    pub build_number: String,
    pub status: String,
    pub result: String,
    pub queue_time: String,
    pub start_time: Option<String>,
    pub finish_time: Option<String>,
    pub source_branch: String,
    pub requested_by: String,
    pub repo: String,
    pub web_url: String,
    /// Runtime and template parameters used for this run. Defaults keep older cached snapshots
    /// and queued responses readable.
    #[serde(default)]
    pub parameters: Vec<RunParameter>,
    /// Pull-request id when this run was queued for PR validation or a PR trigger. Older cached
    /// snapshots deserialize `None`; [`Self::pull_request_id`] can still recover it from a
    /// `refs/pull/{id}/...` source branch.
    #[serde(default)]
    pub pr_id: Option<i64>,
    /// Azure DevOps' build URI (`vstfs:///Build/Build/{id}`), used by the fallback test-run
    /// lookup. Older cached snapshots default to empty.
    #[serde(default)]
    pub build_uri: String,
}

/// Parse a pull-request id from Azure DevOps' `refs/pull/{id}/merge` / `head` build branch.
pub fn pull_request_id_from_ref(value: &str) -> Option<i64> {
    let value = value.trim();
    let rest = value
        .strip_prefix("refs/pull/")
        .or_else(|| value.strip_prefix("pull/"))?;
    let number = rest.split('/').next()?.trim();
    number.parse::<i64>().ok().filter(|id| *id > 0)
}

/// The mutually exclusive status group a run shows as, shared by row labels and status facets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    Running,
    Queued,
    Cancelling,
    Failed,
    Succeeded,
    Canceled,
    Completed,
}

impl RunOutcome {
    pub fn label(self) -> &'static str {
        match self {
            RunOutcome::Running => "Running",
            RunOutcome::Queued => "Queued",
            RunOutcome::Cancelling => "Cancelling",
            RunOutcome::Failed => "Failed",
            RunOutcome::Succeeded => "Succeeded",
            RunOutcome::Canceled => "Canceled",
            RunOutcome::Completed => "Completed",
        }
    }

    pub fn is_active(self) -> bool {
        matches!(
            self,
            RunOutcome::Running | RunOutcome::Queued | RunOutcome::Cancelling
        )
    }
}

impl PipelineRun {
    pub fn key(&self) -> String {
        format!("{}|{}|{}", self.org_url, self.project, self.id)
    }

    /// The pull-request associated with this run, when Azure DevOps reported one via
    /// `triggerInfo.pr.number` or the build source ref.
    pub fn pull_request_id(&self) -> Option<i64> {
        self.pr_id
            .filter(|id| *id > 0)
            .or_else(|| pull_request_id_from_ref(&self.source_branch))
    }

    pub fn running(&self) -> bool {
        matches!(
            self.status.to_ascii_lowercase().as_str(),
            "inprogress" | "cancelling" | "notstarted" | "postponed"
        )
    }

    /// The single display and status-filter category for this run. Facets use these categories
    /// exactly, so every row belongs to one status group and the counts partition All.
    pub fn outcome(&self) -> RunOutcome {
        if self.status.eq_ignore_ascii_case("inprogress") {
            RunOutcome::Running
        } else if self.status.eq_ignore_ascii_case("cancelling") {
            RunOutcome::Cancelling
        } else if self.status.eq_ignore_ascii_case("notstarted")
            || self.status.eq_ignore_ascii_case("postponed")
        {
            RunOutcome::Queued
        } else if self.failed() {
            RunOutcome::Failed
        } else if self.succeeded() {
            RunOutcome::Succeeded
        } else if self.result.eq_ignore_ascii_case("canceled") {
            RunOutcome::Canceled
        } else {
            RunOutcome::Completed
        }
    }

    pub fn failed(&self) -> bool {
        matches!(
            self.result.to_ascii_lowercase().as_str(),
            "failed" | "partiallysucceeded"
        )
    }

    pub fn succeeded(&self) -> bool {
        self.result.eq_ignore_ascii_case("succeeded")
    }

    /// Whether the signed-in user triggered this run. Azure DevOps reports `requestedBy` as a
    /// display name or unique name, so both are matched case-insensitively.
    pub fn requested_by_me(&self, me: Option<&Me>) -> bool {
        me.is_some_and(|me| me.matches_name(&self.requested_by))
    }

    pub fn duration(&self) -> String {
        let Some(start) = self.start_time.as_deref().and_then(parse_time) else {
            return "—".to_string();
        };
        let end = self.finish_time.as_deref().and_then(parse_time);
        let secs = match end {
            Some(end) => (end - start).num_seconds().max(0),
            None => (Utc::now() - start).num_seconds().max(0),
        };
        format_duration(secs as u64)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TimelineRecord {
    pub id: String,
    pub parent: Option<String>,
    pub kind: String,
    pub name: String,
    pub state: String,
    pub result: String,
    pub start_time: Option<String>,
    pub finish_time: Option<String>,
    pub log_id: Option<i64>,
    pub order: f64,
    pub depth: usize,
}

impl TimelineRecord {
    pub fn duration(&self) -> String {
        let Some(start) = self.start_time.as_deref().and_then(parse_time) else {
            return String::new();
        };
        let Some(end) = self.finish_time.as_deref().and_then(parse_time) else {
            return String::new();
        };
        format_duration((end - start).num_seconds().max(0) as u64)
    }

    /// Azure DevOps wraps a pipeline that declares no stages in a synthetic `default` /
    /// `__default` stage record. It is not a stage the pipeline author defined; the UI unwraps
    /// its children instead of displaying a stage row for the service placeholder.
    pub fn is_implicit_stage(&self) -> bool {
        self.kind.eq_ignore_ascii_case("stage")
            && self
                .name
                .trim()
                .trim_start_matches('_')
                .eq_ignore_ascii_case("default")
    }

    /// A stage the pipeline author actually defined. Only these appear in stage summaries.
    pub fn is_defined_stage(&self) -> bool {
        self.kind.eq_ignore_ascii_case("stage") && !self.is_implicit_stage()
    }
}

/// Reorder timeline records into parent-first depth-first order, with children in `order`.
pub fn order_timeline(records: Vec<TimelineRecord>) -> Vec<TimelineRecord> {
    use std::collections::{HashMap, HashSet};

    let ids: HashSet<String> = records.iter().map(|r| r.id.clone()).collect();
    let order: HashMap<String, f64> = records.iter().map(|r| (r.id.clone(), r.order)).collect();
    let mut roots = Vec::new();
    let mut children: HashMap<String, Vec<String>> = HashMap::new();
    for record in &records {
        match record
            .parent
            .as_deref()
            .filter(|parent| ids.contains(*parent))
        {
            Some(parent) => children
                .entry(parent.to_string())
                .or_default()
                .push(record.id.clone()),
            None => roots.push(record.id.clone()),
        }
    }
    let sort_key = |a: &String, b: &String| match (order.get(a), order.get(b)) {
        (Some(a), Some(b)) => a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal),
        _ => std::cmp::Ordering::Equal,
    };
    roots.sort_by(sort_key);
    for list in children.values_mut() {
        list.sort_by(sort_key);
    }

    let mut nodes: HashMap<String, TimelineRecord> = records
        .into_iter()
        .map(|record| (record.id.clone(), record))
        .collect();
    let mut out = Vec::with_capacity(nodes.len());
    fn walk(
        id: &str,
        depth: usize,
        nodes: &mut HashMap<String, TimelineRecord>,
        children: &mut HashMap<String, Vec<String>>,
        out: &mut Vec<TimelineRecord>,
    ) {
        let Some(mut record) = nodes.remove(id) else {
            return;
        };
        record.depth = depth;
        out.push(record);
        if let Some(kids) = children.remove(id) {
            for kid in kids {
                walk(&kid, depth + 1, nodes, children, out);
            }
        }
    }
    for root in roots {
        walk(&root, 0, &mut nodes, &mut children, &mut out);
    }
    // Defensive: cycles or missing links still render every record once.
    let mut leftovers: Vec<TimelineRecord> = nodes.into_values().collect();
    leftovers.sort_by(|a, b| {
        a.order
            .partial_cmp(&b.order)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out.extend(leftovers);
    out
}

/// One identity assigned to an approval step. Azure DevOps returns `IdentityRef` objects with
/// `displayName`, `uniqueName` and `id`; every field defaults so older/minimal payloads parse.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalIdentity {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub unique_name: String,
}

impl ApprovalIdentity {
    pub fn label(&self) -> String {
        let display = self.display_name.trim();
        if !display.is_empty() {
            return display.to_string();
        }
        let unique = self.unique_name.trim();
        if !unique.is_empty() {
            return unique.to_string();
        }
        self.id.trim().to_string()
    }

    pub fn is_empty(&self) -> bool {
        self.label().is_empty()
    }

    /// Whether this assigned approver is the signed-in user. Azure DevOps returns an identity id
    /// and both display and unique names; match whichever fields are present.
    pub fn matches_me(&self, me: &Me) -> bool {
        let me_id = me.id.trim();
        let id_match = !me_id.is_empty()
            && !self.id.trim().is_empty()
            && self.id.trim().eq_ignore_ascii_case(me_id);
        id_match || me.matches_name(&self.unique_name) || me.matches_name(&self.display_name)
    }
}

/// One approval step from Azure DevOps' Pipelines Approvals API (`steps` expansion).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalStep {
    #[serde(default)]
    pub assigned_approver: ApprovalIdentity,
    #[serde(default)]
    pub actual_approver: Option<ApprovalIdentity>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub comment: String,
    #[serde(default)]
    pub order: i32,
    #[serde(default)]
    pub initiated_on: String,
    #[serde(default)]
    pub last_modified_on: String,
}

/// A pipeline approval/manual check returned by Azure DevOps' Pipelines Approvals API.
///
/// The documented `Approval` object does not carry a build id or pipeline id: Azure DevOps ties
/// an approval to a run through the build timeline's `Checkpoint.Approval` record whose `id` is
/// the approval id. Optional `build_id`/`pipeline_id` fields are parsed only when a server
/// payload includes them; matching falls back to the timeline id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineApproval {
    pub id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub approval_type: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub created_on: String,
    #[serde(default)]
    pub last_modified_on: String,
    #[serde(default)]
    pub execution_order: String,
    #[serde(default)]
    pub min_required_approvers: u32,
    #[serde(default)]
    pub steps: Vec<ApprovalStep>,
    #[serde(default)]
    pub comments: Vec<String>,
    #[serde(default)]
    pub blocked_approvers: Vec<ApprovalIdentity>,
    #[serde(default)]
    pub build_id: Option<i64>,
    #[serde(default)]
    pub pipeline_id: Option<i64>,
}

impl PipelineApproval {
    pub fn is_pending(&self) -> bool {
        self.status.eq_ignore_ascii_case("pending")
            || self.status.eq_ignore_ascii_case("uninitiated")
    }

    /// Whether any step names an assigned approver.
    pub fn has_assigned_approvers(&self) -> bool {
        self.steps
            .iter()
            .any(|step| !step.assigned_approver.is_empty())
    }

    /// Whether any assigned approver is the signed-in user.
    pub fn assigned_to_me(&self, me: &Me) -> bool {
        self.steps
            .iter()
            .any(|step| step.assigned_approver.matches_me(me))
    }

    /// Whether this approval belongs to the signed-in user's attention and notifications.
    /// Explicit assigned approvers take precedence, so another person's approval never counts
    /// just because the signed-in user triggered the run. Only approvals with no assigned
    /// approver fall back to the run requester.
    pub fn concerns_me(&self, run: &PipelineRun, me: Option<&Me>) -> bool {
        let Some(me) = me.filter(|me| me.is_known()) else {
            return false;
        };
        if self.has_assigned_approvers() {
            self.assigned_to_me(me)
        } else {
            run.requested_by_me(Some(me))
        }
    }

    /// Assigned approver display names in step order, without duplicates or empties.
    pub fn approver_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        for step in &self.steps {
            let name = step.assigned_approver.label();
            if !name.is_empty()
                && !names
                    .iter()
                    .any(|existing: &String| existing.eq_ignore_ascii_case(&name))
            {
                names.push(name);
            }
        }
        names
    }
}

/// The explicit approve/reject choice sent to the Azure DevOps approvals PATCH.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalDecision {
    Approve,
    Reject,
}

impl ApprovalDecision {
    pub fn api_status(self) -> &'static str {
        match self {
            ApprovalDecision::Approve => "approved",
            ApprovalDecision::Reject => "rejected",
        }
    }

    pub fn row_label(self) -> &'static str {
        match self {
            ApprovalDecision::Approve => "Approve",
            ApprovalDecision::Reject => "Reject",
        }
    }

    /// Action-specific confirmation heading built from the deployment/check name, for example
    /// "Approve production deployment?" or "Reject production deployment?".
    pub fn modal_title(self, approval_label: &str) -> String {
        let label = approval_label.trim();
        let target = label
            .get(..8)
            .filter(|prefix| prefix.eq_ignore_ascii_case("approve "))
            .map(|_| label[8..].trim())
            .filter(|rest| !rest.is_empty());
        let checkpoint = label
            .get(..label.len().saturating_sub(9))
            .filter(|_| label.to_ascii_lowercase().ends_with(" approval"))
            .map(str::trim)
            .filter(|target| !target.is_empty());
        match target.or(checkpoint) {
            Some(target) => format!("{} {target}?", self.row_label()),
            None if label.is_empty() || label.eq_ignore_ascii_case("approval") => {
                format!("{} approval?", self.row_label())
            }
            None => format!("{} {label}?", self.row_label()),
        }
    }

    pub fn busy_label(self) -> &'static str {
        match self {
            ApprovalDecision::Approve => "Approving…",
            ApprovalDecision::Reject => "Rejecting…",
        }
    }

    pub fn done_message(self) -> &'static str {
        match self {
            ApprovalDecision::Approve => "Approval approved",
            ApprovalDecision::Reject => "Approval rejected",
        }
    }
}

/// A build artifact returned by Azure DevOps' Build Artifacts API. URLs are only populated when
/// the server returned an http(s) URL; the app never constructs an artifact URL itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildArtifact {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub artifact_type: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub download_url: String,
    #[serde(default)]
    pub open_url: String,
}

/// Aggregated test counts for one build, parsed from Azure DevOps' Test Results summary (or a
/// bounded fallback over its test runs). Counts are non-negative and `total` includes every
/// bucket.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestSummary {
    #[serde(default)]
    pub total: i32,
    #[serde(default)]
    pub passed: i32,
    #[serde(default)]
    pub failed: i32,
    #[serde(default)]
    pub skipped: i32,
    #[serde(default)]
    pub other: i32,
}

impl TestSummary {
    pub fn is_empty(&self) -> bool {
        self.total <= 0
            && self.passed <= 0
            && self.failed <= 0
            && self.skipped <= 0
            && self.other <= 0
    }

    pub fn has_failures(&self) -> bool {
        self.failed > 0
    }
}

/// Match pending project approvals to one run using documented response fields only. Azure
/// DevOps connects an approval to its build through the timeline record whose id is the approval
/// id (typically a `Checkpoint.Approval` record); optional server `buildId`/`pipelineId` fields
/// narrow the same check when present.
pub fn approval_matches_run(
    approval: &PipelineApproval,
    run_id: i64,
    pipeline_id: i64,
    records: &[TimelineRecord],
) -> bool {
    if approval.build_id.is_some_and(|build_id| build_id != run_id) {
        return false;
    }
    if approval
        .pipeline_id
        .is_some_and(|pipeline| pipeline != pipeline_id)
    {
        return false;
    }
    if approval.build_id == Some(run_id) {
        return true;
    }
    let id = approval.id.trim();
    !id.is_empty()
        && records
            .iter()
            .any(|record| record.id.trim().eq_ignore_ascii_case(id))
}

/// Filter a project's pending approvals down to the approvals attached to this run's timeline.
pub fn approvals_for_run(
    approvals: impl IntoIterator<Item = PipelineApproval>,
    run: &PipelineRun,
    records: &[TimelineRecord],
) -> Vec<PipelineApproval> {
    approvals
        .into_iter()
        .filter(|approval| approval_matches_run(approval, run.id, run.pipeline_id, records))
        .collect()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RunDetail {
    pub run: PipelineRun,
    pub records: Vec<TimelineRecord>,
    pub fetched_at: String,
    pub error: Option<String>,
    /// Pending/active approvals matched to this run. Defaults keep older cached detail JSON
    /// readable after the field was introduced.
    #[serde(default)]
    pub approvals: Vec<PipelineApproval>,
    /// Why approvals could not be loaded, when the approvals endpoint failed.
    #[serde(default)]
    pub approvals_error: Option<String>,
    #[serde(default)]
    pub artifacts: Vec<BuildArtifact>,
    #[serde(default)]
    pub artifacts_error: Option<String>,
    #[serde(default)]
    pub tests: Option<TestSummary>,
    #[serde(default)]
    pub tests_error: Option<String>,
}

impl RunDetail {
    pub fn has_pending_approvals(&self) -> bool {
        self.approvals.iter().any(PipelineApproval::is_pending)
    }

    pub fn pending_approvals(&self) -> impl Iterator<Item = &PipelineApproval> {
        self.approvals
            .iter()
            .filter(|approval| approval.is_pending())
    }
}

/// Render selected log lines as a plain text file: one line per row, with a trailing newline.
pub fn log_text(lines: &[String]) -> String {
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// A safe suggested filename for saving a run log, based on the build number and task name.
pub fn suggested_log_file_name(build_number: &str, record_name: &str, log_id: i64) -> String {
    fn component(value: &str) -> String {
        let mut out = String::new();
        for ch in value.trim().chars().take(48) {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                out.push(ch);
            } else if !out.is_empty() && !out.ends_with('-') {
                out.push('-');
            }
        }
        out.trim_matches('-').to_string()
    }
    let mut parts = Vec::new();
    let build = component(build_number);
    if !build.is_empty() {
        parts.push(build);
    }
    let record = component(record_name);
    if !record.is_empty() {
        parts.push(record);
    }
    parts.push(format!("log-{log_id}"));
    format!("{}.txt", parts.join("-"))
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Policy {
    pub name: String,
    pub kind: String,
    pub status: String,
    pub blocking: bool,
    pub detail: String,
    /// Azure DevOps policy evaluation id used by the explicit re-run endpoint.
    #[serde(default)]
    pub evaluation_id: String,
    /// The build run attached to a build-validation policy, when the evaluation reports one.
    #[serde(default)]
    pub build_id: Option<i64>,
}

impl Policy {
    /// A failed evaluation with an id can be requeued explicitly. Older cached payloads and
    /// non-build policies have no evaluation id and therefore no action.
    pub fn can_rerun(&self) -> bool {
        self.failed() && !self.evaluation_id.trim().is_empty()
    }

    pub fn passed(&self) -> bool {
        matches!(
            self.status.to_ascii_lowercase().as_str(),
            "approved" | "notapplicable"
        )
    }

    pub fn failed(&self) -> bool {
        self.status.eq_ignore_ascii_case("rejected")
    }

    pub fn running(&self) -> bool {
        matches!(
            self.status.to_ascii_lowercase().as_str(),
            "queued" | "running"
        )
    }

    pub fn is_build(&self) -> bool {
        self.kind.to_ascii_lowercase().contains("build")
    }
}

/// Everything fetched for one organization project at one point in time.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub org_url: String,
    pub project: String,
    pub repos: Vec<Repo>,
    pub prs_open: Vec<PullRequest>,
    pub prs_merged: Vec<PullRequest>,
    pub pipelines: Vec<Pipeline>,
    pub runs: Vec<PipelineRun>,
    pub fetched_at: String,
    pub errors: Vec<String>,
    #[serde(skip)]
    pub from_cache: bool,
    /// Sections carried by this payload. Partial replies merge into the cached snapshot.
    #[serde(skip)]
    pub sections: SnapshotSections,
}

impl Snapshot {
    pub fn key(org_url: &str, project: &str) -> String {
        format!("{org_url}|{project}")
    }

    #[cfg(test)]
    pub fn open_prs_for_repo(&self, repo: &str) -> usize {
        self.prs_open.iter().filter(|p| p.repo == repo).count()
    }

    pub fn latest_run_for_repo(&self, repo: &str) -> Option<&PipelineRun> {
        self.runs
            .iter()
            .filter(|r| r.repo == repo)
            .max_by_key(|r| r.queue_time.clone())
    }

    pub fn latest_run_for_pipeline(&self, pipeline_id: i64) -> Option<&PipelineRun> {
        self.runs
            .iter()
            .filter(|r| r.pipeline_id == pipeline_id)
            .max_by_key(|r| r.queue_time.clone())
    }

    pub fn running_runs(&self) -> impl Iterator<Item = &PipelineRun> {
        self.runs.iter().filter(|r| r.running())
    }
}

/// Which sections of a project snapshot a fetch asked for, and which sections a reply carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotSections {
    pub repos: bool,
    pub prs_open: bool,
    pub prs_merged: bool,
    pub pipelines: bool,
    pub runs: bool,
}

impl Default for SnapshotSections {
    fn default() -> Self {
        Self::ALL
    }
}

impl SnapshotSections {
    pub const ALL: Self = Self {
        repos: true,
        prs_open: true,
        prs_merged: true,
        pipelines: true,
        runs: true,
    };
    pub const RUNS_ONLY: Self = Self {
        repos: false,
        prs_open: false,
        prs_merged: false,
        pipelines: false,
        runs: true,
    };

    pub fn is_all(self) -> bool {
        self == Self::ALL
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Me {
    /// Azure DevOps identity id when known. Older cached environments and CLI sign-in leave it
    /// empty; PAT sign-in can read it from the connection response.
    #[serde(default)]
    pub id: String,
    pub display_name: String,
    pub unique_name: String,
}

impl Me {
    /// Whether any identity field is present. Incomplete cached environment probes must not be
    /// treated as a signed-in user when matching ownership.
    pub fn is_known(&self) -> bool {
        !self.id.trim().is_empty()
            || !self.display_name.trim().is_empty()
            || !self.unique_name.trim().is_empty()
    }

    /// Whether a display name, unique name or email equals this user's display or unique name,
    /// ignoring case and surrounding whitespace. Empty values never match.
    pub fn matches_name(&self, value: &str) -> bool {
        let value = value.trim();
        if value.is_empty() {
            return false;
        }
        let display = self.display_name.trim();
        let unique = self.unique_name.trim();
        (!display.is_empty() && value.eq_ignore_ascii_case(display))
            || (!unique.is_empty() && value.eq_ignore_ascii_case(unique))
    }
}

/// The result of probing the local Azure CLI for installation and sign-in state.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Environment {
    pub installed: bool,
    pub version: Option<String>,
    pub logged_in: bool,
    pub user: Option<Me>,
    pub default_org: Option<String>,
    pub default_project: Option<String>,
    pub checked_at: String,
    pub error: Option<String>,
}

impl Environment {
    pub fn summary(&self) -> String {
        if !self.installed {
            "Azure CLI not found".into()
        } else if !self.logged_in {
            "Not signed in".into()
        } else {
            "Connected".into()
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Favorite {
    pub kind: String,
    pub org_url: String,
    pub project: String,
    pub item_id: String,
    pub name: String,
}

impl Favorite {
    pub fn key(&self) -> String {
        favorite_key(&self.kind, &self.org_url, &self.project, &self.item_id)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Recent {
    pub kind: String,
    pub org_url: String,
    pub project: String,
    pub item_id: String,
    pub name: String,
}

impl Recent {
    pub fn key(&self) -> String {
        favorite_key(&self.kind, &self.org_url, &self.project, &self.item_id)
    }
}

pub fn favorite_key(kind: &str, org_url: &str, project: &str, item_id: &str) -> String {
    format!("{kind}|{org_url}|{project}|{item_id}")
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Whether `haystack` contains `needle`, ignoring ASCII case. `needle` must already be
/// lowercased (the page search is normalized once); this avoids allocating a lowercase copy of
/// every field for every row on every frame.
pub fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let needle = needle.as_bytes();
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

/// Branch text without a leading `refs/heads/` prefix (matched ASCII case-insensitively). Cached
/// pull requests store plain branch names such as `feature/foo` and `main`; stripping the prefix
/// from both sides keeps a pasted full ref and a plain branch name equivalent without allocating.
fn without_heads_ref(value: &str) -> &str {
    const PREFIX: &str = "refs/heads/";
    value
        .get(..PREFIX.len())
        .filter(|prefix| prefix.eq_ignore_ascii_case(PREFIX))
        .map_or(value, |_| &value[PREFIX.len()..])
}

/// Whether a branch field contains a page-filter term, ignoring ASCII case. The query may be the
/// full branch name, part of it, or a full `refs/heads/...` ref.
pub fn branch_matches_search(branch: &str, query: &str) -> bool {
    let branch = without_heads_ref(branch);
    if contains_ignore_ascii_case(branch, query) {
        return true;
    }
    let query = without_heads_ref(query);
    !query.is_empty() && contains_ignore_ascii_case(branch, query)
}

pub fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Ok(t) = DateTime::parse_from_rfc3339(value) {
        return Some(t.with_timezone(&Utc));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f%:z",
        "%Y-%m-%dT%H:%M:%S%.fZ",
        "%Y-%m-%d %H:%M:%S%.f",
    ] {
        if let Ok(t) = DateTime::parse_from_str(value, fmt) {
            return Some(t.with_timezone(&Utc));
        }
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(t) = NaiveDateTime::parse_from_str(value, fmt) {
            return Some(DateTime::<Utc>::from_naive_utc_and_offset(t, Utc));
        }
    }
    None
}

/// "just now", "4m ago", "3h ago", "2d ago", then a calendar date.
pub fn relative_time(value: &str) -> String {
    let Some(t) = parse_time(value) else {
        return "—".into();
    };
    let secs = (Utc::now() - t).num_seconds();
    if secs <= 30 {
        "just now".into()
    } else if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3_600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3_600)
    } else if secs < 7 * 86_400 {
        format!("{}d ago", secs / 86_400)
    } else {
        format!("{} {}", month_name(t.month()), t.day())
    }
}

pub fn age_secs(value: &str) -> Option<i64> {
    parse_time(value).map(|t| (Utc::now() - t).num_seconds())
}

fn month_name(month: u32) -> &'static str {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    MONTHS
        .get(month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("—")
}

pub fn format_duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3_600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3_600, (secs % 3_600) / 60)
    }
}

pub fn initials(name: &str) -> String {
    let parts: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect();
    match (parts.first(), parts.get(1)) {
        (Some(a), Some(b)) => format!("{}{}", first_char(a), first_char(b)).to_ascii_uppercase(),
        (Some(a), None) => first_char(a).to_ascii_uppercase().to_string(),
        _ => "?".into(),
    }
}

fn first_char(s: &str) -> char {
    s.chars().next().unwrap_or('?')
}

pub fn strip_ref(value: &str) -> String {
    value
        .strip_prefix("refs/heads/")
        .unwrap_or(value)
        .to_string()
}

pub fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub fn pr_web_url(org_url: &str, project: &str, repo: &str, id: i64) -> String {
    format!(
        "{}/{}/_git/{}/pullrequest/{id}",
        org_url.trim_end_matches('/'),
        encode_component(project),
        encode_component(repo)
    )
}

pub fn pipeline_web_url(org_url: &str, project: &str, id: i64) -> String {
    format!(
        "{}/{}/_build?definitionId={id}",
        org_url.trim_end_matches('/'),
        encode_component(project)
    )
}

pub fn run_web_url(org_url: &str, project: &str, id: i64) -> String {
    format!(
        "{}/{}/_build/results?buildId={id}",
        org_url.trim_end_matches('/'),
        encode_component(project)
    )
}

pub fn repo_web_url(org_url: &str, project: &str, repo: &str) -> String {
    format!(
        "{}/{}/_git/{}",
        org_url.trim_end_matches('/'),
        encode_component(project),
        encode_component(repo)
    )
}

/// The Azure DevOps web page for a repository's branch policies, focused on one branch when
/// provided. Repository ids select the repository's settings page; without one the project's
/// repositories settings page opens with the branch filter applied.
pub fn repo_branch_policies_web_url(
    org_url: &str,
    project: &str,
    repository_id: &str,
    branch: &str,
) -> String {
    let mut url = format!(
        "{}/{}/_settings/repositories?_a=policies",
        org_url.trim_end_matches('/'),
        encode_component(project.trim())
    );
    let repository_id = repository_id.trim();
    if !repository_id.is_empty() {
        url.push_str("&repositoryId=");
        url.push_str(&encode_component(repository_id));
    }
    let branch = branch.trim().trim_start_matches("refs/heads/");
    if !branch.is_empty() {
        url.push_str("&refs=");
        url.push_str(&encode_component(branch));
    }
    url
}

/// The Azure DevOps web page for one commit in a repository.
pub fn repo_commit_web_url(org_url: &str, project: &str, repo: &str, commit: &str) -> String {
    format!(
        "{}/commit/{}",
        repo_web_url(org_url, project, repo),
        encode_component(commit)
    )
}

/// The Azure DevOps web page for one file at a ref. `version` is the ref name or commit id; the
/// prefix follows Azure DevOps' convention: `GB` branch, `GT` tag, `GC` commit.
pub fn repo_item_web_url(
    org_url: &str,
    project: &str,
    repo: &str,
    path: &str,
    version_prefix: &str,
    version: &str,
) -> String {
    format!(
        "{}?path={}&version={}{}",
        repo_web_url(org_url, project, repo),
        encode_component(path),
        version_prefix,
        encode_component(version)
    )
}

pub fn project_web_url(org_url: &str, project: &str) -> String {
    format!(
        "{}/{}",
        org_url.trim_end_matches('/'),
        encode_component(project)
    )
}

/// The shareable canonical form of a URL: trimmed, with any `devbridge` routing query parameter
/// removed while every other query parameter, their order, and any fragment are preserved. Plain
/// copies use this so pasting a link does not force the browser override.
pub fn canonical_web_url(url: &str) -> String {
    let url = url.trim();
    if url.is_empty() {
        return String::new();
    }
    let (base, fragment) = url
        .split_once('#')
        .map_or((url, None), |(base, fragment)| (base, Some(fragment)));
    let (path, query) = base
        .split_once('?')
        .map_or((base, None), |(path, query)| (path, Some(query)));
    let params: Vec<&str> = query
        .unwrap_or("")
        .split('&')
        .filter(|param| {
            !param.is_empty() && param.split_once('=').map_or(*param, |(key, _)| key) != "devbridge"
        })
        .collect();
    let mut out = String::from(path);
    if !params.is_empty() {
        out.push('?');
        out.push_str(&params.join("&"));
    }
    if let Some(fragment) = fragment.filter(|fragment| !fragment.is_empty()) {
        out.push('#');
        out.push_str(fragment);
    }
    out
}

/// Append the Finicky override that forces an Azure DevOps link into the normal browser. Any
/// existing `devbridge` route parameter is replaced so a stale `devbridge=app` cannot win.
pub fn browser_web_url(url: &str) -> String {
    let url = url.trim();
    if url.is_empty() {
        return String::new();
    }
    let (base, fragment) = url.split_once('#').unwrap_or((url, ""));
    let (path, query) = base.split_once('?').unwrap_or((base, ""));
    let mut params: Vec<&str> = query
        .split('&')
        .filter(|param| {
            !param.is_empty() && param.split_once('=').map_or(*param, |(key, _)| key) != "devbridge"
        })
        .collect();
    params.push("devbridge=web");
    let query = params.join("&");
    if fragment.is_empty() {
        format!("{path}?{query}")
    } else {
        format!("{path}?{query}#{fragment}")
    }
}

/// Whether a URL points at an Azure DevOps host whose pull requests, runs or repositories the
/// macOS link router can rewrite back into DevBridge.
fn is_azure_devops_url(url: &str) -> bool {
    let Some((_, rest)) = url.trim().split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    host.eq_ignore_ascii_case("dev.azure.com")
        || host.to_ascii_lowercase().ends_with(".visualstudio.com")
}

/// The URL to hand to the system browser. Azure DevOps links get the browser override so the
/// link router cannot hand them straight back to DevBridge; every other link is unchanged.
pub fn external_web_url(url: &str) -> String {
    if is_azure_devops_url(url) {
        browser_web_url(url)
    } else {
        url.trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_pr() -> PullRequest {
        PullRequest {
            org_url: "https://dev.azure.com/contoso".into(),
            project: "Platform".into(),
            repo: "GatewayApi".into(),
            id: 31_931,
            title: "Retry gateway timeouts".into(),
            author: "Alex Morgan".into(),
            author_unique: "alex@contoso.com".into(),
            source: "fix/retry".into(),
            target: "main".into(),
            created: "2026-11-29T08:00:00Z".into(),
            updated: "2026-11-29T09:00:00Z".into(),
            status: "active".into(),
            merge_status: "succeeded".into(),
            draft: false,
            reviewers: vec![
                Reviewer {
                    id: "id-marta".into(),
                    name: "Marta Kovač".into(),
                    unique_name: "marta@contoso.com".into(),
                    vote: 10,
                    required: false,
                    is_reapprove: false,
                    ..Reviewer::default()
                },
                Reviewer {
                    id: "id-alex".into(),
                    name: "Alex Morgan".into(),
                    unique_name: "alex@contoso.com".into(),
                    vote: 0,
                    required: true,
                    is_reapprove: false,
                    ..Reviewer::default()
                },
            ],
            web_url: "https://example.test/pr/31931".into(),
            ..PullRequest::default()
        }
    }

    #[test]
    fn tags_sort_newest_version_first_without_a_v_prefix() {
        let mut tags = vec![
            RepoTag {
                name: "v1.9.8".into(),
                commit: "a".into(),
                ..RepoTag::default()
            },
            RepoTag {
                name: "v1.10.2".into(),
                commit: "b".into(),
                ..RepoTag::default()
            },
            RepoTag {
                name: "2.0.0-rc.1".into(),
                commit: "c".into(),
                ..RepoTag::default()
            },
            RepoTag {
                name: "release".into(),
                commit: "d".into(),
                ..RepoTag::default()
            },
        ];
        sort_tags_newest_first(&mut tags);
        assert_eq!(
            tags.iter().map(|tag| tag.name.as_str()).collect::<Vec<_>>(),
            ["2.0.0-rc.1", "v1.10.2", "v1.9.8", "release"]
        );
    }

    #[test]
    fn fingerprint_ignores_unrelated_metadata_and_reviewer_order() {
        let pr = sample_pr();
        let mut same = pr.clone();
        same.project_id = "different-project-id".into();
        same.author = "Someone Else".into();
        same.created = "2020-01-01T00:00:00Z".into();
        same.closed = Some("2026-11-30T00:00:00Z".into());
        same.web_url = "https://example.test/other".into();
        same.reviewers.reverse();
        assert_eq!(pr.fingerprint(), same.fingerprint());
    }

    #[test]
    fn fingerprint_tracks_each_meaningful_field() {
        let pr = sample_pr();
        let baseline = pr.fingerprint();

        let mut updated = pr.clone();
        updated.updated = "2026-11-29T10:00:00Z".into();
        assert_ne!(baseline, updated.fingerprint());

        let mut status = pr.clone();
        status.status = "completed".into();
        assert_ne!(baseline, status.fingerprint());

        let mut merge = pr.clone();
        merge.merge_status = "conflicts".into();
        assert_ne!(baseline, merge.fingerprint());

        let mut draft = pr.clone();
        draft.draft = true;
        assert_ne!(baseline, draft.fingerprint());

        let mut title = pr.clone();
        title.title = "Retry gateway timeouts with jitter".into();
        assert_ne!(baseline, title.fingerprint());

        let mut branches = pr.clone();
        branches.source = "fix/retry-v2".into();
        assert_ne!(baseline, branches.fingerprint());

        let mut vote = pr.clone();
        vote.reviewers[1].vote = 10;
        assert_ne!(baseline, vote.fingerprint());

        let mut required = pr.clone();
        required.reviewers[1].required = false;
        assert_ne!(baseline, required.fingerprint());

        let mut reviewer = pr.clone();
        reviewer.reviewers.pop();
        assert_ne!(baseline, reviewer.fingerprint());
    }

    #[test]
    fn canonical_url_strips_route_parameters_and_preserves_the_rest() {
        assert_eq!(
            canonical_web_url(
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/1?devbridge=web"
            ),
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/1"
        );
        assert_eq!(
            canonical_web_url(
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/1?devbridge=app&view=files&devbridge=web#discussion"
            ),
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/1?view=files#discussion"
        );
        assert_eq!(
            canonical_web_url("https://example.test/pr?x=1&devbridge=web#discussion"),
            "https://example.test/pr?x=1#discussion"
        );
        assert_eq!(
            canonical_web_url("https://example.test/pr?devbridge#discussion"),
            "https://example.test/pr#discussion"
        );
        assert_eq!(
            canonical_web_url("https://dev.azure.com/contoso/Platform/_git/Catalog"),
            "https://dev.azure.com/contoso/Platform/_git/Catalog"
        );
        assert_eq!(
            canonical_web_url("  https://example.test/pr?devbridge=web  "),
            "https://example.test/pr"
        );
        assert_eq!(canonical_web_url(""), "");
    }

    #[test]
    fn web_copy_readds_only_devbridge_web() {
        let canonical = canonical_web_url(
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/1?devbridge=app&view=files#discussion",
        );
        assert_eq!(
            canonical,
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/1?view=files#discussion"
        );
        assert_eq!(
            browser_web_url(&canonical),
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/1?view=files&devbridge=web#discussion"
        );
    }

    #[test]
    fn browser_override_appends_the_magic_query_parameter() {
        assert_eq!(
            browser_web_url("https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/1"),
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/1?devbridge=web"
        );
        assert_eq!(
            browser_web_url("https://example.test/pr?x=1#discussion"),
            "https://example.test/pr?x=1&devbridge=web#discussion"
        );
        assert_eq!(browser_web_url(""), "");
    }

    #[test]
    fn browser_override_replaces_an_existing_route_parameter() {
        assert_eq!(
            browser_web_url(
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/1?devbridge=app&view=files#discussion"
            ),
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/1?view=files&devbridge=web#discussion"
        );
        assert_eq!(
            browser_web_url(
                "https://dev.azure.com/contoso/Platform/_build/results?buildId=1&devbridge=app"
            ),
            "https://dev.azure.com/contoso/Platform/_build/results?buildId=1&devbridge=web"
        );
    }

    #[test]
    fn external_urls_force_only_azure_devops_links_into_the_browser() {
        assert_eq!(
            external_web_url("https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/1"),
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/1?devbridge=web"
        );
        assert_eq!(
            external_web_url(
                "https://contoso.visualstudio.com/DefaultCollection/Platform/_build/results?buildId=1"
            ),
            "https://contoso.visualstudio.com/DefaultCollection/Platform/_build/results?buildId=1&devbridge=web"
        );
        assert_eq!(
            external_web_url("https://contoso.atlassian.net/browse/PROJ-1"),
            "https://contoso.atlassian.net/browse/PROJ-1"
        );
        assert_eq!(
            external_web_url("https://example.test/dev.azure.com/Platform/_git/Catalog"),
            "https://example.test/dev.azure.com/Platform/_git/Catalog"
        );
        assert_eq!(external_web_url(""), "");
    }

    #[test]
    fn merge_strategies_have_distinct_api_values() {
        for strategy in MergeStrategy::ALL {
            assert!(!strategy.label().is_empty());
            assert!(!strategy.description().is_empty());
            assert!(!strategy.slug().is_empty());
            assert!(!strategy.api_value().is_empty());
        }
        assert_eq!(MergeStrategy::NoFastForward.api_value(), "noFastForward");
        assert_eq!(MergeStrategy::Squash.api_value(), "squash");
        assert_eq!(MergeStrategy::Rebase.api_value(), "rebase");
        assert_eq!(MergeStrategy::RebaseMerge.api_value(), "rebaseMerge");
    }

    #[test]
    fn pipeline_folders_normalize_both_separators_without_empty_segments() {
        assert_eq!(normalize_pipeline_folder(""), "");
        assert_eq!(normalize_pipeline_folder("\\"), "");
        assert_eq!(normalize_pipeline_folder("/Services/API/"), "Services/API");
        assert_eq!(
            normalize_pipeline_folder("\\Services\\\\API\\"),
            "Services/API"
        );
        assert_eq!(
            normalize_pipeline_folder("./Services/./API/."),
            "Services/API"
        );
        assert_eq!(normalize_pipeline_folder("Root"), "Root");
    }

    #[test]
    fn case_insensitive_contains_matches_lowercased_needle() {
        assert!(contains_ignore_ascii_case(
            "Retry Gateway timeouts",
            "gateway"
        ));
        assert!(contains_ignore_ascii_case("PROJ-41851", "proj"));
        assert!(contains_ignore_ascii_case("anything", ""));
        assert!(!contains_ignore_ascii_case("Catalog", "gateway"));
        assert!(contains_ignore_ascii_case("Café", "café"));
        assert!(!contains_ignore_ascii_case("Café", "cafe"));
        assert!(contains_ignore_ascii_case("prefix-Foo-suffix", "foo"));
        assert!(!contains_ignore_ascii_case("short", "longer"));
    }

    #[test]
    fn page_filter_matches_source_and_target_branches() {
        let mut pr = sample_pr();
        pr.title = "Neutral title".into();
        pr.source = "feature/Checkout-Cache".into();
        pr.target = "release/2026-Q4".into();

        for query in [
            "feature/Checkout-Cache",
            "CHECKOUT-CACHE",
            "checkout",
            "release/2026-Q4",
            "2026-q4",
            "  RELEASE/2026-Q4  ",
            "refs/heads/feature/checkout-cache",
            "REFS/HEADS/Release/2026-Q4",
            "refs/heads/checkout",
        ] {
            assert!(pr.matches_search(query), "{query:?} matches a branch");
        }
        assert!(pr.matches_search("gateway"));
        assert!(pr.matches_search("alex"));
        assert!(pr.matches_search("GatewayApi"));
        assert!(pr.matches_search("Platform"));
        assert!(
            pr.matches_search("   "),
            "blank query leaves every row visible"
        );
        assert!(!pr.matches_search("feature/missing"));
        assert!(!pr.matches_search("hotfix"));
        assert!(
            !pr.matches_search("refs/heads/"),
            "a ref prefix alone does not turn an empty branch query into a wildcard"
        );
        assert!(!branch_matches_search("feature/foo", "refs/heads/"));
        assert!(branch_matches_search("refs/heads/feature/foo", "FOO"));
        assert!(branch_matches_search("feature/foo", "refs/heads/foo"));
    }

    #[test]
    fn complete_blockers_cover_closed_draft_conflict_and_missing_commit() {
        let mut pr = sample_pr();
        pr.last_merge_source_commit = "abc123".into();
        assert!(pr.can_complete());

        pr.draft = true;
        assert!(pr.complete_block_reason().unwrap().contains("draft"));
        pr.draft = false;
        pr.merge_status = "conflicts".into();
        assert!(pr.complete_block_reason().unwrap().contains("conflicts"));
        pr.merge_status = "succeeded".into();
        pr.status = "completed".into();
        assert!(pr.complete_block_reason().unwrap().contains("active"));
        pr.status = "active".into();
        pr.last_merge_source_commit.clear();
        assert!(pr.complete_block_reason().unwrap().contains("Refresh"));
    }

    #[test]
    fn repository_commit_and_item_web_urls_encode_the_ref() {
        assert_eq!(
            repo_commit_web_url(
                "https://dev.azure.com/contoso/",
                "Platform",
                "Catalog Repo",
                "9f2c4e1a"
            ),
            "https://dev.azure.com/contoso/Platform/_git/Catalog%20Repo/commit/9f2c4e1a"
        );
        assert_eq!(
            repo_item_web_url(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                "/src/My File.cs",
                "GB",
                "feature/cache"
            ),
            "https://dev.azure.com/contoso/Platform/_git/Catalog?path=%2Fsrc%2FMy%20File.cs&version=GBfeature%2Fcache"
        );
    }

    #[test]
    fn synthetic_default_stage_is_not_a_defined_stage() {
        for placeholder in ["__default", "default", "Default", " _default "] {
            let record = TimelineRecord {
                kind: "Stage".into(),
                name: placeholder.into(),
                ..TimelineRecord::default()
            };
            assert!(
                record.is_implicit_stage(),
                "{placeholder:?} is the synthetic no-stage wrapper"
            );
            assert!(!record.is_defined_stage());
        }
        let defined = TimelineRecord {
            kind: "Stage".into(),
            name: "Build".into(),
            ..TimelineRecord::default()
        };
        assert!(defined.is_defined_stage());
        assert!(!defined.is_implicit_stage());
        let task = TimelineRecord {
            kind: "Task".into(),
            name: "__default".into(),
            ..TimelineRecord::default()
        };
        assert!(!task.is_implicit_stage());
        assert!(!task.is_defined_stage());
    }

    #[test]
    fn pipeline_run_detects_pull_request_ids_from_refs_and_trigger_info() {
        assert_eq!(
            pull_request_id_from_ref("refs/pull/31915/merge"),
            Some(31915)
        );
        assert_eq!(pull_request_id_from_ref("pull/42/head"), Some(42));
        assert_eq!(pull_request_id_from_ref("refs/heads/main"), None);
        assert_eq!(pull_request_id_from_ref("refs/pull/0/merge"), None);
        assert_eq!(
            pull_request_id_from_ref("refs/pull/not-a-number/merge"),
            None
        );
        let run = PipelineRun {
            source_branch: "refs/pull/55/merge".into(),
            ..PipelineRun::default()
        };
        assert_eq!(run.pull_request_id(), Some(55));
        let explicit = PipelineRun {
            pr_id: Some(31915),
            source_branch: "main".into(),
            ..PipelineRun::default()
        };
        assert_eq!(explicit.pull_request_id(), Some(31915));
        let mut legacy = serde_json::to_value(PipelineRun::default()).expect("run JSON");
        legacy.as_object_mut().expect("run object").remove("pr_id");
        let legacy: PipelineRun = serde_json::from_value(legacy).expect("older cached run JSON");
        assert_eq!(legacy.pr_id, None);
        assert_eq!(legacy.pull_request_id(), None);
    }

    #[test]
    fn branch_policy_scopes_mark_exact_prefix_wildcard_and_default_branches_protected() {
        let scopes = vec![
            BranchPolicyScope {
                repository_id: "repo-1".into(),
                ref_name: "refs/heads/release/".into(),
                match_kind: "Prefix".into(),
                ..BranchPolicyScope::default()
            },
            BranchPolicyScope {
                repository_id: "repo-1".into(),
                ref_name: "refs/heads/hotfix".into(),
                match_kind: "Exact".into(),
                ..BranchPolicyScope::default()
            },
            BranchPolicyScope {
                repository_id: String::new(),
                ref_name: String::new(),
                match_kind: "DefaultBranch".into(),
                ..BranchPolicyScope::default()
            },
            BranchPolicyScope {
                repository_id: "other-repo".into(),
                ref_name: "refs/heads/other".into(),
                match_kind: "Exact".into(),
                ..BranchPolicyScope::default()
            },
            BranchPolicyScope {
                repository_id: "repo-1".into(),
                ref_name: "refs/heads/rc/*".into(),
                match_kind: "Prefix".into(),
                ..BranchPolicyScope::default()
            },
            BranchPolicyScope {
                repository_id: "repo-1".into(),
                ref_name: "rc/*".into(),
                match_kind: "Prefix".into(),
                ..BranchPolicyScope::default()
            },
        ];
        assert!(scopes[0].applies_to("repo-1", "main", "release/7.2"));
        assert!(!scopes[0].applies_to("repo-1", "main", "feature/login"));
        assert!(scopes[1].applies_to("repo-1", "main", "hotfix"));
        assert!(!scopes[1].applies_to("repo-1", "main", "hotfixes"));
        assert!(scopes[2].applies_to("repo-1", "main", "main"));
        assert!(!scopes[2].applies_to("repo-1", "main", "release/7.2"));
        assert!(!scopes[3].applies_to("repo-1", "main", "other"));
        assert!(scopes[4].applies_to("repo-1", "main", "rc/2.58"));
        assert!(!scopes[4].applies_to("repo-1", "main", "rcx/2.58"));
        assert!(scopes[4].applies_to("repo-1", "main", "rc/2.59"));
        assert!(scopes[5].applies_to("repo-1", "main", "rc/2.58"));
        assert!(!scopes[5].applies_to("repo-1", "main", "release/7.2"));

        let branches = vec![
            "main".to_string(),
            "release/7.2".to_string(),
            "rc/2.58".to_string(),
            "feature/login".to_string(),
        ];
        assert_eq!(
            protected_branches(&scopes, "repo-1", "main", &branches),
            vec![
                "main".to_string(),
                "release/7.2".to_string(),
                "rc/2.58".to_string()
            ]
        );

        // Policy detail labels travel with each scope for the branch-policy popover.
        let main_scope = BranchPolicyScope {
            repository_id: "repo-1".into(),
            ref_name: "refs/heads/main".into(),
            match_kind: "Exact".into(),
            policy_name: "Build: Catalog CI".into(),
            policy_kind: "Build".into(),
            is_blocking: true,
        };
        assert_eq!(main_scope.policy_label(), "Build: Catalog CI");
        assert_eq!(main_scope.match_label(), "Exact match");
        assert_eq!(main_scope.pattern_label(), "main");
        let prefix_scope = BranchPolicyScope {
            repository_id: "repo-1".into(),
            ref_name: "refs/heads/release/".into(),
            match_kind: "Prefix".into(),
            ..BranchPolicyScope::default()
        };
        assert_eq!(prefix_scope.match_label(), "Wildcard");
        assert_eq!(prefix_scope.pattern_label(), "release/*");
        assert_eq!(prefix_scope.policy_label(), "Branch policy");
        let default_scope = BranchPolicyScope {
            match_kind: "DefaultBranch".into(),
            policy_kind: "Required reviewers".into(),
            ..BranchPolicyScope::default()
        };
        assert_eq!(default_scope.match_label(), "Default branch");
        assert!(default_scope.is_default_branch());
        assert_eq!(default_scope.policy_label(), "Required reviewers");
        let wildcard_scope = BranchPolicyScope {
            ref_name: "refs/heads/rc/*".into(),
            match_kind: "Exact".into(),
            ..BranchPolicyScope::default()
        };
        assert_eq!(wildcard_scope.pattern_label(), "rc/*");
        assert_eq!(wildcard_scope.match_label(), "Wildcard");
    }

    #[test]
    fn branch_policies_web_url_selects_repo_and_branch() {
        assert_eq!(
            repo_branch_policies_web_url(
                "https://dev.azure.com/contoso/",
                "Platform",
                "repo-catalog",
                "release/7.2"
            ),
            "https://dev.azure.com/contoso/Platform/_settings/repositories?_a=policies&repositoryId=repo-catalog&refs=release%2F7.2"
        );
        assert_eq!(
            repo_branch_policies_web_url(
                "https://dev.azure.com/contoso",
                "Platform",
                "",
                "refs/heads/main"
            ),
            "https://dev.azure.com/contoso/Platform/_settings/repositories?_a=policies&refs=main"
        );
    }
    #[test]
    fn approval_matching_uses_timeline_ids_and_optional_build_ids() {
        let record = TimelineRecord {
            id: "approval-1".into(),
            kind: "Checkpoint.Approval".into(),
            name: "Approve production".into(),
            ..TimelineRecord::default()
        };
        let run = PipelineRun {
            id: 3120,
            pipeline_id: 102,
            ..PipelineRun::default()
        };
        let by_timeline = PipelineApproval {
            id: "APPROVAL-1".into(),
            status: "pending".into(),
            ..PipelineApproval::default()
        };
        assert!(approval_matches_run(
            &by_timeline,
            run.id,
            run.pipeline_id,
            std::slice::from_ref(&record)
        ));
        let unrelated = PipelineApproval {
            id: "approval-other".into(),
            status: "pending".into(),
            ..PipelineApproval::default()
        };
        assert!(!approval_matches_run(
            &unrelated,
            run.id,
            run.pipeline_id,
            std::slice::from_ref(&record)
        ));
        let by_build = PipelineApproval {
            id: "approval-other".into(),
            status: "pending".into(),
            build_id: Some(3120),
            ..PipelineApproval::default()
        };
        assert!(approval_matches_run(
            &by_build,
            run.id,
            run.pipeline_id,
            &[]
        ));
        let wrong_build = PipelineApproval {
            id: "approval-1".into(),
            status: "pending".into(),
            build_id: Some(9999),
            ..PipelineApproval::default()
        };
        assert!(!approval_matches_run(
            &wrong_build,
            run.id,
            run.pipeline_id,
            std::slice::from_ref(&record)
        ));
        let wrong_pipeline = PipelineApproval {
            id: "approval-other".into(),
            status: "pending".into(),
            pipeline_id: Some(999),
            ..PipelineApproval::default()
        };
        assert!(!approval_matches_run(
            &wrong_pipeline,
            run.id,
            run.pipeline_id,
            &[]
        ));
        let filtered = approvals_for_run(
            vec![by_timeline.clone(), unrelated],
            &run,
            std::slice::from_ref(&record),
        );
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "APPROVAL-1");
        assert!(by_timeline.is_pending());
    }

    #[test]
    fn approval_model_lists_distinct_approvers_and_comments() {
        let approval = PipelineApproval {
            id: "a".into(),
            status: "pending".into(),
            steps: vec![
                ApprovalStep {
                    assigned_approver: ApprovalIdentity {
                        display_name: "Marta Kovač".into(),
                        unique_name: "marta@contoso.com".into(),
                        ..ApprovalIdentity::default()
                    },
                    comment: "Ready".into(),
                    ..ApprovalStep::default()
                },
                ApprovalStep {
                    assigned_approver: ApprovalIdentity {
                        display_name: "Marta Kovač".into(),
                        ..ApprovalIdentity::default()
                    },
                    ..ApprovalStep::default()
                },
                ApprovalStep {
                    assigned_approver: ApprovalIdentity {
                        unique_name: "alex@contoso.com".into(),
                        ..ApprovalIdentity::default()
                    },
                    ..ApprovalStep::default()
                },
            ],
            comments: vec!["Looked at the logs".into(), "Ready".into(), " ".into()],
            ..PipelineApproval::default()
        };
        assert_eq!(
            approval.approver_names(),
            vec!["Marta Kovač".to_string(), "alex@contoso.com".to_string()]
        );
        assert_eq!(ApprovalDecision::Approve.api_status(), "approved");
        assert_eq!(ApprovalDecision::Reject.api_status(), "rejected");
        assert_eq!(ApprovalDecision::Approve.row_label(), "Approve");
        assert_eq!(
            ApprovalDecision::Approve.modal_title("Approve production deployment"),
            "Approve production deployment?"
        );
        assert_eq!(
            ApprovalDecision::Reject.modal_title("Approve production deployment"),
            "Reject production deployment?"
        );
        assert_eq!(
            ApprovalDecision::Reject.modal_title("Checkpoint approval"),
            "Reject Checkpoint?"
        );
    }

    #[test]
    fn log_text_and_suggested_file_names_are_plain_and_bounded() {
        assert_eq!(log_text(&[]), "");
        assert_eq!(
            log_text(&["first".into(), "second".into()]),
            "first\nsecond\n"
        );
        assert_eq!(
            suggested_log_file_name("20261129.11", "Build solution", 1640),
            "20261129-11-Build-solution-log-1640.txt"
        );
        assert_eq!(suggested_log_file_name("", "../", 7), "log-7.txt");
        let long = "a".repeat(300);
        let name = suggested_log_file_name(&long, &long, 1);
        assert!(name.len() < 160, "{name}");
        assert!(name.ends_with("-log-1.txt"));
    }

    #[test]
    fn snapshot_default_sections_are_all_and_sections_are_not_serialized() {
        assert_eq!(SnapshotSections::default(), SnapshotSections::ALL);
        assert!(Snapshot::default().sections.is_all());
        let json = serde_json::to_value(Snapshot::default()).expect("snapshot JSON");
        assert!(
            json.get("sections").is_none(),
            "sections are request metadata, never cached"
        );
        let loaded: Snapshot = serde_json::from_value(json).expect("cached snapshot");
        assert_eq!(loaded.sections, SnapshotSections::ALL);
    }

    #[test]
    fn legacy_run_detail_json_defaults_new_evidence_fields() {
        let mut legacy = serde_json::to_value(RunDetail::default()).expect("run detail JSON");
        let object = legacy.as_object_mut().expect("detail object");
        for field in [
            "approvals",
            "approvals_error",
            "artifacts",
            "artifacts_error",
            "tests",
            "tests_error",
        ] {
            object.remove(field);
        }
        let parsed: RunDetail = serde_json::from_value(legacy).expect("older cached detail JSON");
        assert!(parsed.approvals.is_empty());
        assert!(parsed.approvals_error.is_none());
        assert!(parsed.artifacts.is_empty());
        assert!(parsed.artifacts_error.is_none());
        assert!(parsed.tests.is_none());
        assert!(parsed.tests_error.is_none());
        assert!(!parsed.has_pending_approvals());
        let mut run_json = serde_json::to_value(PipelineRun::default()).expect("run JSON");
        run_json
            .as_object_mut()
            .expect("run object")
            .remove("build_uri");
        let run: PipelineRun = serde_json::from_value(run_json).expect("older cached run JSON");
        assert!(run.build_uri.is_empty());
    }

    #[test]
    fn ownership_helpers_match_case_insensitively_and_ignore_empty_identities() {
        let me = Me {
            id: "id-alex".into(),
            display_name: "Alex Morgan".into(),
            unique_name: "alex@contoso.com".into(),
        };
        let pr = sample_pr();
        assert!(pr.is_mine(Some(&me)));
        let by_display = PullRequest {
            author: " alex morgan ".into(),
            author_unique: String::new(),
            ..pr.clone()
        };
        assert!(by_display.is_mine(Some(&me)));
        let other = PullRequest {
            author: "Marta Kovač".into(),
            author_unique: "marta.kovac@contoso.com".into(),
            ..pr.clone()
        };
        assert!(!other.is_mine(Some(&me)));
        assert!(!other.is_mine(None));
        assert!(!PullRequest::default().is_mine(Some(&Me::default())));

        let run = PipelineRun {
            requested_by: " ALEX@CONTOSO.COM ".into(),
            ..PipelineRun::default()
        };
        assert!(run.requested_by_me(Some(&me)));
        assert!(!run.requested_by_me(None));
        assert!(!run.requested_by_me(Some(&Me::default())));
        assert!(
            !PipelineRun {
                requested_by: "Sam Okafor".into(),
                ..PipelineRun::default()
            }
            .requested_by_me(Some(&me))
        );

        let assigned_me = PipelineApproval {
            id: "a".into(),
            status: "pending".into(),
            steps: vec![ApprovalStep {
                assigned_approver: ApprovalIdentity {
                    id: "ID-ALEX".into(),
                    display_name: String::new(),
                    unique_name: String::new(),
                },
                ..ApprovalStep::default()
            }],
            ..PipelineApproval::default()
        };
        assert!(assigned_me.has_assigned_approvers());
        assert!(assigned_me.concerns_me(&run, Some(&me)));
        let assigned_other = PipelineApproval {
            id: "b".into(),
            status: "pending".into(),
            steps: vec![ApprovalStep {
                assigned_approver: ApprovalIdentity {
                    id: "id-sam".into(),
                    display_name: "Sam Okafor".into(),
                    unique_name: "sam.okafor@contoso.com".into(),
                },
                ..ApprovalStep::default()
            }],
            ..PipelineApproval::default()
        };
        assert!(!assigned_other.concerns_me(&run, Some(&me)));
        let unassigned = PipelineApproval {
            id: "c".into(),
            status: "pending".into(),
            ..PipelineApproval::default()
        };
        assert!(!unassigned.has_assigned_approvers());
        assert!(unassigned.concerns_me(&run, Some(&me)));
        let other_run = PipelineRun {
            requested_by: "Sam Okafor".into(),
            ..PipelineRun::default()
        };
        assert!(!unassigned.concerns_me(&other_run, Some(&me)));
        assert!(!unassigned.concerns_me(&run, None));
    }
}
