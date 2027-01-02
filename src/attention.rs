//! The Attention center: a read-only digest of loaded items that need the signed-in user's eyes.
//!
//! Everything here is derived from in-memory state that is already loaded: unread pull requests
//! and failed checks for PRs the user authored or follows, failing pipeline runs they requested,
//! and pending approvals assigned to them (or on their run when no approver is set). Unknown
//! users see no items. It never starts network work, reads credentials or mutates the cache.

use std::collections::HashSet;

use crate::model::{Me, PipelineApproval, PipelineRun, Policy, PullRequest, RunDetail};
use crate::state::{PrActivityKind, RunDetailTab, Screen, State};

/// The four actionable groups the Attention popover presents, in urgency order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AttentionKind {
    FailedCheck,
    FailingRun,
    PendingApproval,
    UnreadPr,
}

impl AttentionKind {
    pub fn label(self) -> &'static str {
        match self {
            AttentionKind::FailedCheck => "Failed checks",
            AttentionKind::FailingRun => "Failed runs",
            AttentionKind::PendingApproval => "Pending approvals",
            AttentionKind::UnreadPr => "Unread pull requests",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            AttentionKind::FailedCheck => "failed-check",
            AttentionKind::FailingRun => "failing-run",
            AttentionKind::PendingApproval => "pending-approval",
            AttentionKind::UnreadPr => "unread-pr",
        }
    }

    /// Whether this group represents a red failure (failed checks or failed runs) rather than
    /// waiting work such as approvals or unread activity.
    pub fn is_failure(self) -> bool {
        matches!(self, AttentionKind::FailedCheck | AttentionKind::FailingRun)
    }
}

/// Where activating one Attention row goes. Items own their target so a click handler can
/// outlive the frame that built it.
#[derive(Clone, Debug)]
pub enum AttentionTarget {
    PullRequest(Box<PullRequest>),
    Run {
        run: Box<PipelineRun>,
        /// Pending approvals live on the run's Evidence tab; failures open the Timeline.
        evidence: bool,
    },
}

#[derive(Clone, Debug)]
pub struct AttentionItem {
    pub kind: AttentionKind,
    /// Stable DOM/test key for this row.
    pub key: String,
    pub title: String,
    pub meta: String,
    pub badge: String,
    pub target: AttentionTarget,
}

#[derive(Clone, Debug)]
pub struct AttentionGroup {
    pub kind: AttentionKind,
    pub items: Vec<AttentionItem>,
}

impl AttentionGroup {
    pub fn count(&self) -> usize {
        self.items.len()
    }
}

#[derive(Clone, Debug, Default)]
pub struct AttentionDigest {
    /// Non-empty groups in urgency order.
    pub groups: Vec<AttentionGroup>,
    pub total: usize,
    /// Whether a signed-in user is known. When false the digest is empty because ownership cannot
    /// be determined, not because the user has nothing to do.
    pub user_known: bool,
}

impl AttentionDigest {
    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    /// Whether any loaded attention item is a hard failure, used for the topbar badge tone.
    pub fn has_failures(&self) -> bool {
        self.groups.iter().any(|group| group.kind.is_failure())
    }
}

/// Build the Attention digest without touching the network or SQLite. Groups are assembled in
/// fixed urgency order without an intermediate map, so one render shares one compact digest.
pub fn digest(s: &State) -> AttentionDigest {
    let Some(me) = s.env.user.as_ref().filter(|me| me.is_known()) else {
        return AttentionDigest::default();
    };
    let collected = [
        (AttentionKind::FailedCheck, failed_checks(s, me)),
        (AttentionKind::FailingRun, failing_runs(s, me)),
        (AttentionKind::PendingApproval, pending_approvals(s, me)),
        (AttentionKind::UnreadPr, unread_prs(s, me)),
    ];
    let mut groups = Vec::with_capacity(collected.len());
    let mut total = 0;
    for (kind, items) in collected {
        if items.is_empty() {
            continue;
        }
        total += items.len();
        groups.push(AttentionGroup { kind, items });
    }
    AttentionDigest {
        groups,
        total,
        user_known: true,
    }
}

fn unread_prs(s: &State, _me: &Me) -> Vec<AttentionItem> {
    s.unread_pr_activities()
        .into_iter()
        .filter(|(pr, _)| s.pr_is_mine_or_followed(pr))
        .map(|(pr, kind)| attention_pr_item(pr, kind))
        .collect()
}

fn attention_pr_item(pr: PullRequest, kind: PrActivityKind) -> AttentionItem {
    let meta = if pr.author.trim().is_empty() {
        format!("{} in {}", pr.repo, pr.project)
    } else {
        format!("{} in {} by {}", pr.repo, pr.project, pr.author)
    };
    AttentionItem {
        kind: AttentionKind::UnreadPr,
        key: format!("attention-unread-{}", pr.key()),
        title: format!("#{} {}", pr.id, pr.title),
        meta,
        badge: kind.label().to_string(),
        target: AttentionTarget::PullRequest(Box::new(pr)),
    }
}

fn open_prs(s: &State) -> Vec<PullRequest> {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for snapshot in s.all_snapshots() {
        for pr in &snapshot.prs_open {
            if !s.repo_allowed(&pr.org_url, &pr.project, &pr.repo) {
                continue;
            }
            if seen.insert((pr.org_url.clone(), pr.project.clone(), pr.id)) {
                rows.push(pr.clone());
            }
        }
    }
    for pr in &s.pr_inbox_open.rows {
        if !s.repo_allowed(&pr.org_url, &pr.project, &pr.repo) {
            continue;
        }
        if seen.insert((pr.org_url.clone(), pr.project.clone(), pr.id)) {
            rows.push(pr.clone());
        }
    }
    rows
}

fn failed_checks(s: &State, _me: &Me) -> Vec<AttentionItem> {
    let mut items = Vec::new();
    for pr in open_prs(s)
        .into_iter()
        .filter(|pr| s.pr_is_mine_or_followed(pr))
    {
        let policies = loaded_policies(s, &pr);
        for policy in policies {
            if policy.failed() && (policy.is_build() || policy.blocking) {
                let badge = if policy.is_build() {
                    "Build failed".to_string()
                } else {
                    "Check failed".to_string()
                };
                items.push(AttentionItem {
                    kind: AttentionKind::FailedCheck,
                    key: format!(
                        "attention-check-{}-{}",
                        pr.key(),
                        slug(&policy_key(&policy))
                    ),
                    title: policy.name.clone(),
                    meta: format!("#{} {} in {}", pr.id, pr.title, pr.repo),
                    badge,
                    target: AttentionTarget::PullRequest(Box::new(pr.clone())),
                });
            }
        }
    }
    items
}

fn loaded_policies(s: &State, pr: &PullRequest) -> Vec<Policy> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push = |policies: &[Policy]| {
        for policy in policies {
            if seen.insert(policy_key(policy)) {
                out.push(policy.clone());
            }
        }
    };
    if let Some(policies) = s.pr_checks.get(&pr.key()) {
        push(policies);
    }
    if let Some(checks) = s.dashboard_checks.get(&pr.key())
        && checks.error.is_none()
    {
        push(&checks.policies);
    }
    if let Some(detail) = &s.pr_detail
        && detail.key == pr.key()
    {
        push(&detail.policies);
    }
    out
}

fn policy_key(policy: &Policy) -> String {
    let evaluation = policy.evaluation_id.trim();
    if !evaluation.is_empty() {
        format!("eval:{evaluation}")
    } else {
        format!("{}|{}", policy.kind.trim(), policy.name.trim())
    }
}

fn slug(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

fn failing_runs(s: &State, me: &Me) -> Vec<AttentionItem> {
    let mut seen = HashSet::new();
    let mut runs: Vec<&PipelineRun> = s
        .all_runs()
        .into_iter()
        .filter(|run| run.failed() && run.requested_by_me(Some(me)))
        .collect();
    runs.sort_by(|a, b| {
        b.queue_time
            .cmp(&a.queue_time)
            .then_with(|| a.key().cmp(&b.key()))
    });
    let mut items = Vec::new();
    for run in runs {
        if !seen.insert(run.key()) {
            continue;
        }
        let number = if run.build_number.trim().is_empty() {
            format!("#{}", run.id)
        } else {
            format!("#{}", run.build_number)
        };
        let mut meta = format!("{} in {}", run.repo, run.project);
        if !run.source_branch.trim().is_empty() {
            meta = format!("{meta} on {}", run.source_branch);
        }
        items.push(AttentionItem {
            kind: AttentionKind::FailingRun,
            key: format!("attention-run-{}", run.key()),
            title: format!("{} {}", run.pipeline_name, number),
            meta,
            badge: run.outcome().label().to_string(),
            target: AttentionTarget::Run {
                run: Box::new(run.clone()),
                evidence: false,
            },
        });
    }
    items
}

fn pending_approvals(s: &State, me: &Me) -> Vec<AttentionItem> {
    let mut details: Vec<&RunDetail> = Vec::new();
    if let Some(detail) = s.run_view.as_ref().and_then(|view| view.detail.as_ref()) {
        details.push(detail);
    }
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for detail in details {
        if !s.repo_allowed(&detail.run.org_url, &detail.run.project, &detail.run.repo) {
            continue;
        }
        for approval in detail
            .pending_approvals()
            .filter(|approval| approval.concerns_me(&detail.run, Some(me)))
        {
            let dedupe = format!("{}|{}", detail.run.key(), approval.id);
            if !seen.insert(dedupe.clone()) {
                continue;
            }
            let label = approval_label(detail, approval);
            let approvers = approval.approver_names();
            let number = if detail.run.build_number.trim().is_empty() {
                format!("#{}", detail.run.id)
            } else {
                format!("#{}", detail.run.build_number)
            };
            let meta = if approvers.is_empty() {
                format!("{} {}", detail.run.pipeline_name, number)
            } else {
                format!(
                    "{} {} for {}",
                    detail.run.pipeline_name,
                    number,
                    approvers.join(", ")
                )
            };
            items.push(AttentionItem {
                kind: AttentionKind::PendingApproval,
                key: format!("attention-approval-{dedupe}"),
                title: label,
                meta,
                badge: "Pending".to_string(),
                target: AttentionTarget::Run {
                    run: Box::new(detail.run.clone()),
                    evidence: true,
                },
            });
        }
    }
    items
}

fn approval_label(detail: &RunDetail, approval: &PipelineApproval) -> String {
    if let Some(record) = detail
        .records
        .iter()
        .find(|record| record.id == approval.id && !record.name.trim().is_empty())
    {
        return record.name.trim().to_string();
    }
    let instruction = approval
        .instructions
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if !instruction.is_empty() {
        let clipped: String = instruction.chars().take(72).collect();
        if clipped.len() < instruction.len() {
            return format!("{clipped}…");
        }
        return clipped;
    }
    let kind = approval.approval_type.trim();
    if !kind.is_empty() {
        format!("{kind} approval")
    } else {
        "Pending approval".into()
    }
}

/// Navigate from an Attention row to the exact PR or pipeline run it represents. Closing the
/// popover first keeps the destination unobstructed; the normal navigation path records history
/// and hands focus to the destination.
pub fn activate(s: &mut State, target: &AttentionTarget) {
    s.close_attention();
    match target {
        AttentionTarget::PullRequest(pr) => s.open_pr(pr),
        AttentionTarget::Run { run, evidence } => {
            s.set_screen(Screen::Pipelines);
            s.select_project(run.org_url.clone(), run.project.clone());
            s.select_run(run);
            if *evidence {
                s.set_run_detail_tab(RunDetailTab::Evidence);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_is_stable_and_compact() {
        assert_eq!(slug("Build: Catalog CI"), "build-catalog-ci");
        assert_eq!(slug("  already-slug  "), "already-slug");
        assert_eq!(slug("!!!"), "");
    }

    #[test]
    fn empty_state_has_no_groups_or_total() {
        let state = State::init();
        let digest = digest(&state);
        assert!(digest.is_empty());
        assert_eq!(digest.total, 0);
        assert!(digest.groups.is_empty());
        assert!(!digest.has_failures());
        assert!(!digest.user_known);
    }

    fn item_ids(digest: &AttentionDigest, kind: AttentionKind) -> Vec<i64> {
        digest
            .groups
            .iter()
            .filter(|group| group.kind == kind)
            .flat_map(|group| &group.items)
            .map(|item| match &item.target {
                AttentionTarget::PullRequest(pr) => pr.id,
                AttentionTarget::Run { run, .. } => run.id,
            })
            .collect()
    }

    #[test]
    fn digest_includes_authored_and_followed_prs_and_removes_unfollowed() {
        let mut state = State::init();
        crate::fixtures::attention(&mut state);
        let me = state.env.user.clone().expect("fixture user");
        let followed = state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter())
            .find(|pr| pr.id == 31915)
            .cloned()
            .expect("followed PR");
        assert!(!followed.is_mine(Some(&me)));
        assert!(state.is_pr_followed(&followed));

        let before = digest(&state);
        assert_eq!(before.total, 7);
        assert_eq!(
            item_ids(&before, AttentionKind::FailedCheck),
            vec![31915, 31931],
            "followed and authored PR checks are included"
        );
        let mut unread = item_ids(&before, AttentionKind::UnreadPr);
        unread.sort();
        assert_eq!(unread, vec![31893, 31915, 31931]);
        assert!(item_ids(&before, AttentionKind::FailingRun).contains(&3121));
        assert!(
            !item_ids(&before, AttentionKind::FailedCheck).contains(&812),
            "unfollowed other-user PR is excluded"
        );

        state.toggle_pr_follow(&followed);
        assert!(!state.is_pr_followed(&followed));
        let after = digest(&state);
        assert_eq!(after.total, 5);
        assert!(!item_ids(&after, AttentionKind::FailedCheck).contains(&31915));
        assert!(!item_ids(&after, AttentionKind::UnreadPr).contains(&31915));
        assert!(item_ids(&after, AttentionKind::FailedCheck).contains(&31931));
        assert!(item_ids(&after, AttentionKind::UnreadPr).contains(&31893));
        assert!(item_ids(&after, AttentionKind::UnreadPr).contains(&31931));
    }

    #[test]
    fn digest_is_empty_when_user_is_unknown_even_with_loaded_items() {
        let mut state = State::init();
        crate::fixtures::attention(&mut state);
        assert_eq!(digest(&state).total, 7);

        state.env.user = None;
        let unknown = digest(&state);
        assert!(!unknown.user_known);
        assert!(unknown.is_empty());
        assert_eq!(unknown.total, 0);
        assert!(unknown.groups.is_empty());

        state.env.user = Some(Me::default());
        let empty_identity = digest(&state);
        assert!(!empty_identity.user_known);
        assert!(empty_identity.is_empty());
    }

    #[test]
    fn pending_approval_prefers_assigned_approver_then_run_requester() {
        let mut state = State::init();
        crate::fixtures::attention(&mut state);
        {
            let detail = state
                .run_view
                .as_mut()
                .and_then(|preview| preview.detail.as_mut())
                .expect("fixture detail");
            detail.approvals.clear();
            detail.run.requested_by = "Kenji Sato".into();
            detail.approvals.push(PipelineApproval {
                id: "unassigned".into(),
                status: "pending".into(),
                ..PipelineApproval::default()
            });
        }
        let pending_ids =
            |digest: &AttentionDigest| item_ids(digest, AttentionKind::PendingApproval);
        assert!(pending_ids(&digest(&state)).is_empty());

        // No assigned approver: the run requester decides, matching unique names case-insensitively.
        state
            .run_view
            .as_mut()
            .and_then(|preview| preview.detail.as_mut())
            .unwrap()
            .run
            .requested_by = " ALEX@CONTOSO.COM ".into();
        assert_eq!(pending_ids(&digest(&state)), vec![3120]);

        // An explicit approver other than the signed-in user excludes it even on their own run.
        {
            let approval = &mut state
                .run_view
                .as_mut()
                .and_then(|preview| preview.detail.as_mut())
                .unwrap()
                .approvals[0];
            approval.steps = vec![crate::model::ApprovalStep {
                assigned_approver: crate::model::ApprovalIdentity {
                    id: "id-sam".into(),
                    display_name: "Sam Okafor".into(),
                    unique_name: "sam.okafor@contoso.com".into(),
                },
                status: "pending".into(),
                ..crate::model::ApprovalStep::default()
            }];
        }
        assert!(pending_ids(&digest(&state)).is_empty());

        // Assigned by display name matches the signed-in user case-insensitively.
        state
            .run_view
            .as_mut()
            .and_then(|preview| preview.detail.as_mut())
            .unwrap()
            .approvals[0]
            .steps[0]
            .assigned_approver = crate::model::ApprovalIdentity {
            id: "id-other".into(),
            display_name: " alex morgan ".into(),
            unique_name: String::new(),
        };
        assert_eq!(pending_ids(&digest(&state)), vec![3120]);
    }
}
