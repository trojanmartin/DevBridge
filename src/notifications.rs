//! Desktop notifications: event formatting, stable dedupe keys, bounded seen-key tracking and
//! click payload routing.
//!
//! Event detection runs from state messages and `poll`, never from render. Only items tied to the
//! signed-in user notify: review requests and approvals assigned to them, comments on authored or
//! followed PRs, checks on authored or followed PRs, and failed runs they requested. Initial loads
//! prime the relevant sources silently, so existing events never notify when the app starts.
//! Notifications are skipped while DevBridge is focused; the event is still remembered so
//! switching away later does not replay stale notifications.

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use crate::comments::PrThreadComment;
use crate::model::{Me, PipelineApproval, PipelineRun, Policy, PullRequest};

/// Preference key for the Settings switch. Missing means enabled (the default).
pub const PREF_KEY: &str = "desktop_notifications";
/// Preference key for the bounded JSON set of seen event keys.
pub const SEEN_PREF_KEY: &str = "notification_seen_keys";
/// Upper bound for remembered event keys.
pub const MAX_SEEN_KEYS: usize = 256;

/// What clicking a notification opens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NotificationTarget {
    PullRequest {
        org_url: String,
        project: String,
        repository: String,
        id: i64,
    },
    PipelineRun {
        org_url: String,
        project: String,
        run_id: i64,
    },
    Approval {
        org_url: String,
        project: String,
        run_id: i64,
        approval_id: String,
    },
}

impl NotificationTarget {
    pub fn group(&self) -> String {
        match self {
            NotificationTarget::PullRequest { id, .. } => format!("pr-{id}"),
            NotificationTarget::PipelineRun { run_id, .. }
            | NotificationTarget::Approval { run_id, .. } => format!("run-{run_id}"),
        }
    }

    fn click_info(&self) -> Vec<(String, String)> {
        match self {
            NotificationTarget::PullRequest {
                org_url,
                project,
                repository,
                id,
            } => vec![
                ("kind".into(), "pr".into()),
                ("org".into(), org_url.clone()),
                ("project".into(), project.clone()),
                ("repo".into(), repository.clone()),
                ("pr".into(), id.to_string()),
            ],
            NotificationTarget::PipelineRun {
                org_url,
                project,
                run_id,
            } => vec![
                ("kind".into(), "run".into()),
                ("org".into(), org_url.clone()),
                ("project".into(), project.clone()),
                ("run".into(), run_id.to_string()),
            ],
            NotificationTarget::Approval {
                org_url,
                project,
                run_id,
                approval_id,
            } => vec![
                ("kind".into(), "approval".into()),
                ("org".into(), org_url.clone()),
                ("project".into(), project.clone()),
                ("run".into(), run_id.to_string()),
                ("approval".into(), approval_id.clone()),
            ],
        }
    }
}

/// One detected notification ready to post and route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppNotification {
    pub key: String,
    pub target: NotificationTarget,
    pub title: String,
    pub body: String,
}

/// Phase summary for a pull request's policy checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckPhase {
    Running,
    Passed,
    Failed,
}

/// Summarize a list of policy evaluations. Failed wins over running so a failed required check
/// notifies even while another evaluation is still in flight.
pub fn check_phase(policies: &[Policy]) -> Option<CheckPhase> {
    if policies.is_empty() {
        return None;
    }
    if policies.iter().any(Policy::failed) {
        return Some(CheckPhase::Failed);
    }
    if policies.iter().any(Policy::running) {
        return Some(CheckPhase::Running);
    }
    Some(CheckPhase::Passed)
}

pub fn truncate_text(value: &str, max: usize) -> String {
    let value = value.trim();
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Whether a comment body mentions the signed-in user as `@Display Name` or `@unique_name`.
pub fn mentions_user(body: &str, me: &Me) -> bool {
    let body_lower = body.to_lowercase();
    let mut names: Vec<&str> = Vec::new();
    let display = me.display_name.trim();
    if !display.is_empty() {
        names.push(display);
    }
    let unique = me.unique_name.trim();
    if !unique.is_empty() && !unique.eq_ignore_ascii_case(display) {
        names.push(unique);
    }
    names.into_iter().any(|name| {
        let needle = format!("@{}", name.to_lowercase());
        body_lower.match_indices(&needle).any(|(start, _)| {
            let end = start + needle.len();
            let before_ok = body_lower[..start].chars().next_back().is_none_or(|c| {
                c.is_whitespace() || matches!(c, '(' | '[' | '{' | '<' | '"' | '\'' | '>')
            });
            let after_ok = body_lower[end..].chars().next().is_none_or(|c| {
                c.is_whitespace()
                    || matches!(
                        c,
                        ',' | '.' | ':' | ';' | '!' | '?' | ')' | ']' | '}' | '<' | '"' | '\''
                    )
            });
            before_ok && after_ok
        })
    })
}

fn pr_target(pr: &PullRequest) -> NotificationTarget {
    NotificationTarget::PullRequest {
        org_url: pr.org_url.clone(),
        project: pr.project.clone(),
        repository: pr.repo.clone(),
        id: pr.id,
    }
}

/// A pull request appears awaiting the signed-in user's review. `reapproval` distinguishes a
/// refreshed approval request from a new assignment so both can notify once.
pub fn review_request(pr: &PullRequest, reapproval: bool) -> (String, AppNotification) {
    let key = format!(
        "review:{}:{}",
        pr.key(),
        if reapproval { "reapprove" } else { "request" }
    );
    let title = if reapproval {
        "Reapproval requested"
    } else {
        "Review requested"
    };
    let body = format!("{} #{} {}", pr.repo, pr.id, truncate_text(&pr.title, 100));
    (
        key.clone(),
        AppNotification {
            key,
            target: pr_target(pr),
            title: title.into(),
            body,
        },
    )
}

pub fn comment_key(pr_key: &str, comment_id: i64) -> String {
    format!("comment:{pr_key}:{comment_id}")
}

/// A new comment on a followed or authored PR, optionally mentioning the signed-in user.
pub fn comment(
    pr: &PullRequest,
    comment: &PrThreadComment,
    mentioned: bool,
) -> (String, AppNotification) {
    let key = comment_key(&pr.key(), comment.id);
    let title = if mentioned {
        format!("You were mentioned on #{}", pr.id)
    } else {
        format!("New comment on #{}", pr.id)
    };
    let author = comment.author_name();
    let body = if comment.body().is_empty() {
        format!("{author} commented on {}", pr.repo)
    } else {
        format!("{author}: {}", truncate_text(comment.body(), 120))
    };
    (
        key.clone(),
        AppNotification {
            key,
            target: pr_target(pr),
            title,
            body,
        },
    )
}

fn failed_signature(policies: &[Policy]) -> String {
    let mut parts: Vec<String> = policies
        .iter()
        .filter(|policy| policy.failed())
        .map(|policy| {
            format!(
                "{}:{}:{}",
                policy.name,
                policy.evaluation_id,
                policy.build_id.map(|id| id.to_string()).unwrap_or_default()
            )
        })
        .collect();
    parts.sort();
    parts.join(",")
}

fn all_checks_signature(policies: &[Policy]) -> String {
    let mut parts: Vec<String> = policies
        .iter()
        .map(|policy| {
            format!(
                "{}:{}:{}",
                policy.name,
                policy.evaluation_id,
                policy.build_id.map(|id| id.to_string()).unwrap_or_default()
            )
        })
        .collect();
    parts.sort();
    parts.join(",")
}

fn checks_notification(
    pr: &PullRequest,
    phase: CheckPhase,
    policies: &[Policy],
) -> Option<(String, AppNotification)> {
    let (kind, signature, title) = match phase {
        CheckPhase::Running => return None,
        CheckPhase::Failed => (
            "failed",
            failed_signature(policies),
            format!("Checks failed on #{}", pr.id),
        ),
        CheckPhase::Passed => (
            "passed",
            all_checks_signature(policies),
            format!("Checks passed on #{}", pr.id),
        ),
    };
    let key = format!("checks:{}:{kind}:{signature}", pr.key());
    let failed: Vec<&str> = policies
        .iter()
        .filter(|policy| policy.failed())
        .map(|policy| policy.name.as_str())
        .collect();
    let body = if phase == CheckPhase::Failed && !failed.is_empty() {
        format!(
            "{} #{}: {}",
            pr.repo,
            pr.id,
            truncate_text(&failed.join(", "), 100)
        )
    } else {
        format!("{} #{} {}", pr.repo, pr.id, truncate_text(&pr.title, 100))
    };
    Some((
        key.clone(),
        AppNotification {
            key,
            target: pr_target(pr),
            title,
            body,
        },
    ))
}

/// A pipeline run failed or partially succeeded.
pub fn run_failed(run: &PipelineRun) -> (String, AppNotification) {
    let key = format!(
        "run-failed:{}:{}",
        run.key(),
        run.result.to_ascii_lowercase()
    );
    let title = if run.result.eq_ignore_ascii_case("partiallysucceeded") {
        "Pipeline run partially succeeded"
    } else {
        "Pipeline run failed"
    };
    let body = format!("{} #{}", run.pipeline_name, run.build_number);
    (
        key.clone(),
        AppNotification {
            key,
            target: NotificationTarget::PipelineRun {
                org_url: run.org_url.clone(),
                project: run.project.clone(),
                run_id: run.id,
            },
            title: title.into(),
            body,
        },
    )
}

/// A pipeline approval appeared pending on the open run.
pub fn approval_pending(
    run: &PipelineRun,
    approval: &PipelineApproval,
) -> (String, AppNotification) {
    let key = format!("approval-pending:{}:{}", run.key(), approval.id);
    let body = format!("{} #{}", run.pipeline_name, run.build_number);
    (
        key.clone(),
        AppNotification {
            key,
            target: NotificationTarget::Approval {
                org_url: run.org_url.clone(),
                project: run.project.clone(),
                run_id: run.id,
                approval_id: approval.id.clone(),
            },
            title: "Approval needed".into(),
            body,
        },
    )
}

/// Bounded event-key memory and source priming for initial-load suppression.
#[derive(Default)]
pub struct NotificationTracker {
    seen: VecDeque<String>,
    seen_set: std::collections::HashSet<String>,
    primed: std::collections::HashSet<String>,
    check_states: HashMap<String, (CheckPhase, String)>,
    dirty: bool,
}

impl NotificationTracker {
    pub fn from_payload(payload: Option<&str>) -> Self {
        let mut tracker = Self::default();
        if let Some(payload) = payload
            && let Ok(keys) = serde_json::from_str::<Vec<String>>(payload)
        {
            for key in keys {
                if tracker.seen.len() >= MAX_SEEN_KEYS {
                    break;
                }
                tracker.record(&key);
            }
            tracker.dirty = false;
        }
        tracker
    }

    /// Returns the serialized seen-key list when it changed since the last call.
    pub fn seen_payload(&mut self) -> Option<String> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        let keys: Vec<&str> = self.seen.iter().map(String::as_str).collect();
        serde_json::to_string(&keys).ok()
    }

    pub fn is_primed(&self, source: &str) -> bool {
        self.primed.contains(source)
    }

    pub fn prime_source(&mut self, source: &str) {
        self.primed.insert(source.to_string());
    }

    pub fn seen_contains(&self, key: &str) -> bool {
        self.seen_set.contains(key)
    }

    /// Remember a key without emitting, returning whether it was new.
    pub fn mark_seen(&mut self, key: &str) -> bool {
        self.record(key)
    }

    fn record(&mut self, key: &str) -> bool {
        if !self.seen_set.insert(key.to_string()) {
            return false;
        }
        self.seen.push_back(key.to_string());
        self.dirty = true;
        while self.seen.len() > MAX_SEEN_KEYS {
            if let Some(old) = self.seen.pop_front() {
                self.seen_set.remove(&old);
            }
        }
        true
    }

    /// Observe a source. The first observation of a source remembers its candidates silently;
    /// later observations emit candidates whose keys have not been seen.
    pub fn observe(
        &mut self,
        source: &str,
        candidates: Vec<(String, AppNotification)>,
    ) -> Vec<AppNotification> {
        let initial = self.primed.insert(source.to_string());
        let mut out = Vec::new();
        for (key, notification) in candidates {
            let fresh = self.record(&key);
            if fresh && !initial {
                out.push(notification);
            }
        }
        out
    }

    pub fn observe_checks(
        &mut self,
        pr: &PullRequest,
        policies: &[Policy],
        me: Option<&Me>,
        followed: bool,
    ) -> Vec<AppNotification> {
        let Some(me) = me.filter(|me| me.is_known()) else {
            return Vec::new();
        };
        if !pr.is_mine(Some(me)) && !followed {
            return Vec::new();
        }
        let Some(phase) = check_phase(policies) else {
            return Vec::new();
        };
        let key = pr.key();
        let source = format!("checks:{key}");
        let signature = if phase == CheckPhase::Failed {
            failed_signature(policies)
        } else {
            all_checks_signature(policies)
        };
        let initial = self.primed.insert(source);
        let previous = self.check_states.get(&key).cloned();
        self.check_states
            .insert(key.clone(), (phase, signature.clone()));
        if initial || previous.as_ref() == Some(&(phase, signature)) {
            return Vec::new();
        }
        let Some((dedupe, notification)) = checks_notification(pr, phase, policies) else {
            return Vec::new();
        };
        if self.record(&dedupe) {
            vec![notification]
        } else {
            Vec::new()
        }
    }

    pub fn observe_runs(
        &mut self,
        source: &str,
        runs: &[PipelineRun],
        me: Option<&Me>,
    ) -> Vec<AppNotification> {
        let Some(me) = me.filter(|me| me.is_known()) else {
            return Vec::new();
        };
        let candidates = runs
            .iter()
            .filter(|run| run.failed() && run.requested_by_me(Some(me)))
            .map(run_failed)
            .collect();
        self.observe(source, candidates)
    }

    pub fn observe_approvals(
        &mut self,
        run: &PipelineRun,
        approvals: &[PipelineApproval],
        me: Option<&Me>,
    ) -> Vec<AppNotification> {
        let Some(me) = me.filter(|me| me.is_known()) else {
            return Vec::new();
        };
        let source = format!("approvals:{}", run.key());
        let candidates = approvals
            .iter()
            .filter(|approval| approval.is_pending() && approval.concerns_me(run, Some(me)))
            .map(|approval| approval_pending(run, approval))
            .collect();
        self.observe(&source, candidates)
    }
}

/// Adds the click-routing info to a notification ready for `rune_notify::post`.
pub fn rune_notification(notification: &AppNotification) -> rune_notify::Notification {
    let mut out =
        rune_notify::Notification::new(notification.key.clone(), notification.title.clone())
            .body(notification.body.clone())
            .group(notification.target.group());
    for (key, value) in notification.target.click_info() {
        out = out.info(key, value);
    }
    out
}

/// Parse the notification target carried by a clicked notification.
pub fn target_from_info(info: &[(String, String)]) -> Option<NotificationTarget> {
    let get = |key: &str| {
        info.iter()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, value)| value.trim())
    };
    let org_url = get("org").filter(|value| !value.is_empty())?.to_string();
    let project = get("project")
        .filter(|value| !value.is_empty())?
        .to_string();
    match get("kind")? {
        "pr" => Some(NotificationTarget::PullRequest {
            org_url,
            project,
            repository: get("repo").unwrap_or_default().to_string(),
            id: get("pr")?.parse().ok().filter(|id| *id > 0)?,
        }),
        "run" => Some(NotificationTarget::PipelineRun {
            org_url,
            project,
            run_id: get("run")?.parse().ok().filter(|id| *id > 0)?,
        }),
        "approval" => Some(NotificationTarget::Approval {
            org_url,
            project,
            run_id: get("run")?.parse().ok().filter(|id| *id > 0)?,
            approval_id: get("approval")
                .filter(|value| !value.is_empty())?
                .to_string(),
        }),
        _ => None,
    }
}

/// Parse the notification target from a `rune-notify` click.
pub fn target_from_click(click: &rune_notify::Click) -> Option<NotificationTarget> {
    target_from_info(&click.info)
}

/// Whether a notification should be posted for the current setting and focus state.
pub fn should_post(enabled: bool, app_focused: bool) -> bool {
    enabled && !app_focused
}

/// Post a notification through the OS unless tests or a headless run are active. Returns whether
/// the event was handed to the notification layer (tests record it separately).
pub fn post(notification: &AppNotification) -> bool {
    if cfg!(test) || rune::is_headless() || rune_notify::is_headless() {
        return true;
    }
    if !should_post(true, rune_notify::app_focused()) {
        return false;
    }
    rune_notify::post(&rune_notification(notification))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::comments::{PrThread, PrThreadAuthor, PrThreadComment};
    use crate::model::{GroupMember, Reviewer};

    fn me() -> Me {
        Me {
            id: "user-alex".into(),
            display_name: "Alex Morgan".into(),
            unique_name: "alex@contoso.com".into(),
        }
    }

    fn pr() -> PullRequest {
        PullRequest {
            org_url: "https://dev.azure.com/contoso".into(),
            org_name: "contoso".into(),
            project: "Platform".into(),
            project_id: "proj-platform".into(),
            repo: "Catalog".into(),
            id: 42,
            title: "Add pagination".into(),
            author: "Marta Kovač".into(),
            author_unique: "marta.kovac@contoso.com".into(),
            source: "feat/pagination".into(),
            target: "main".into(),
            status: "active".into(),
            merge_status: "succeeded".into(),
            reviewers: vec![Reviewer {
                id: "id-alex".into(),
                name: "Alex Morgan".into(),
                unique_name: "alex@contoso.com".into(),
                vote: 0,
                required: true,
                ..Reviewer::default()
            }],
            ..PullRequest::default()
        }
    }

    fn own_pr() -> PullRequest {
        PullRequest {
            author: "Alex Morgan".into(),
            author_unique: "alex@contoso.com".into(),
            ..pr()
        }
    }

    fn run(result: &str) -> PipelineRun {
        PipelineRun {
            org_url: "https://dev.azure.com/contoso".into(),
            project: "Platform".into(),
            pipeline_id: 101,
            pipeline_name: "Catalog CI".into(),
            id: 8842,
            build_number: "20261203.1".into(),
            status: "completed".into(),
            result: result.into(),
            requested_by: "Alex Morgan".into(),
            ..PipelineRun::default()
        }
    }

    fn policy(name: &str, status: &str) -> Policy {
        Policy {
            name: name.into(),
            kind: "Build".into(),
            status: status.into(),
            blocking: true,
            evaluation_id: format!("eval-{name}"),
            ..Policy::default()
        }
    }

    fn comment_fixture(id: i64, author: &str, body: &str) -> PrThreadComment {
        PrThreadComment {
            id,
            author: Some(PrThreadAuthor {
                display_name: Some(author.into()),
                unique_name: Some(format!(
                    "{}@contoso.com",
                    author.to_ascii_lowercase().replace(' ', ".")
                )),
            }),
            content: Some(body.into()),
            ..PrThreadComment::default()
        }
    }

    #[test]
    fn formats_review_comment_check_run_and_approval_notifications() {
        let pr = pr();
        let (key, review) = review_request(&pr, false);
        assert_eq!(
            key,
            "review:https://dev.azure.com/contoso|Platform|42:request"
        );
        assert_eq!(review.title, "Review requested");
        assert_eq!(review.body, "Catalog #42 Add pagination");
        assert_eq!(
            review.target,
            NotificationTarget::PullRequest {
                org_url: "https://dev.azure.com/contoso".into(),
                project: "Platform".into(),
                repository: "Catalog".into(),
                id: 42,
            }
        );

        let (_, reapprove) = review_request(&pr, true);
        assert_eq!(reapprove.title, "Reapproval requested");

        let (key, new_comment) = super::comment(
            &pr,
            &comment_fixture(7, "Sam Okafor", "Can you split this?"),
            false,
        );
        assert_eq!(key, "comment:https://dev.azure.com/contoso|Platform|42:7");
        assert_eq!(new_comment.title, "New comment on #42");
        assert_eq!(new_comment.body, "Sam Okafor: Can you split this?");
        let (_, mention) = super::comment(
            &pr,
            &comment_fixture(8, "Sam Okafor", "Hi @Alex Morgan please check"),
            true,
        );
        assert_eq!(mention.title, "You were mentioned on #42");

        let failed = run("failed");
        let (key, failed_notification) = run_failed(&failed);
        assert_eq!(
            key,
            "run-failed:https://dev.azure.com/contoso|Platform|8842:failed"
        );
        assert_eq!(failed_notification.title, "Pipeline run failed");
        assert_eq!(failed_notification.body, "Catalog CI #20261203.1");

        let approval = PipelineApproval {
            id: "approval-1".into(),
            status: "pending".into(),
            ..PipelineApproval::default()
        };
        let (key, pending) = approval_pending(&failed, &approval);
        assert_eq!(
            key,
            "approval-pending:https://dev.azure.com/contoso|Platform|8842:approval-1"
        );
        assert_eq!(pending.title, "Approval needed");
        assert!(matches!(
            pending.target,
            NotificationTarget::Approval { .. }
        ));

        let silent = run("succeeded");
        assert_eq!(
            NotificationTarget::PipelineRun {
                org_url: "https://dev.azure.com/contoso".into(),
                project: "Platform".into(),
                run_id: 1,
            }
            .group(),
            "run-1"
        );
        assert!(!silent.failed());
    }

    #[test]
    fn review_payload_round_trips_through_click_info_and_rune_notification() {
        let pr = pr();
        let (_, review) = review_request(&pr, false);
        let _rune_notification = rune_notification(&review);
        let click = rune_notify::Click {
            id: review.key.clone(),
            info: review.target.click_info(),
        };
        assert_eq!(target_from_click(&click), Some(review.target.clone()));

        let failed = run("failed");
        let approval = PipelineApproval {
            id: "approval-1".into(),
            status: "pending".into(),
            ..PipelineApproval::default()
        };
        let (_, pending) = approval_pending(&failed, &approval);
        let click = rune_notify::Click {
            id: pending.key.clone(),
            info: pending.target.click_info(),
        };
        assert_eq!(target_from_click(&click), Some(pending.target));

        let unknown = rune_notify::Click {
            id: "x".into(),
            info: vec![("kind".into(), "unknown".into())],
        };
        assert_eq!(target_from_click(&unknown), None);
    }

    #[test]
    fn mention_detection_matches_names_and_rejects_email_substrings() {
        let me = me();
        assert!(mentions_user("Hi @Alex Morgan, please look", &me));
        assert!(mentions_user("ping @alex@contoso.com.", &me));
        assert!(!mentions_user("email me at alex@contoso.com", &me));
        assert!(!mentions_user("@Alexandra Morgan is different", &me));
        assert!(!mentions_user("no mentions here", &me));
    }

    #[test]
    fn group_member_matches_id_unique_name_or_mail() {
        let me = Me {
            id: "user-alex".into(),
            display_name: "Alex Morgan".into(),
            unique_name: "alex@contoso.com".into(),
        };
        let by_id = GroupMember {
            id: "USER-ALEX".into(),
            display_name: "Someone".into(),
            ..GroupMember::default()
        };
        let by_unique = GroupMember {
            id: "other".into(),
            display_name: "Alex".into(),
            unique_name: "ALEX@contoso.com".into(),
            ..GroupMember::default()
        };
        let by_mail = GroupMember {
            id: "other".into(),
            display_name: "Alex".into(),
            unique_name: "a.morgan@contoso.com".into(),
            mail: "alex@contoso.com".into(),
        };
        let other = GroupMember {
            id: "other".into(),
            display_name: "Alex Morgan".into(),
            unique_name: "someone@contoso.com".into(),
            mail: "someone@contoso.com".into(),
        };
        assert!(by_id.matches_me(&me));
        assert!(by_unique.matches_me(&me));
        assert!(by_mail.matches_me(&me));
        assert!(!other.matches_me(&me));
    }

    #[test]
    fn tracker_primes_initial_sources_and_dedupes_later_events() {
        let pr = pr();
        let mut tracker = NotificationTracker::default();
        let (key, notification) = review_request(&pr, false);
        let source = "review:snapshot";
        assert!(
            tracker
                .observe(source, vec![(key.clone(), notification.clone())])
                .is_empty()
        );
        assert!(
            tracker
                .observe(source, vec![(key.clone(), notification.clone())])
                .is_empty()
        );
        let pr2 = PullRequest {
            id: 43,
            ..pr.clone()
        };
        let (key2, notification2) = review_request(&pr2, false);
        let events = tracker.observe(
            source,
            vec![(key, notification), (key2.clone(), notification2.clone())],
        );
        assert_eq!(events, vec![notification2.clone()]);
        // A second observation never repeats the same key.
        assert!(
            tracker
                .observe(source, vec![(key2, notification2)])
                .is_empty()
        );
    }

    #[test]
    fn tracker_notifies_on_check_transitions_only_after_initial_observation() {
        let me = me();
        let pr = own_pr();
        let mut tracker = NotificationTracker::default();
        let running = vec![policy("Build", "queued")];
        assert!(
            tracker
                .observe_checks(&pr, &running, Some(&me), false)
                .is_empty()
        );
        let failed = vec![policy("Build", "rejected")];
        let events = tracker.observe_checks(&pr, &failed, Some(&me), false);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].title, "Checks failed on #42");
        assert_eq!(events[0].body, "Catalog #42: Build");
        // Repeating the same failed state does not notify again.
        assert!(
            tracker
                .observe_checks(&pr, &failed, Some(&me), false)
                .is_empty()
        );
        let passed = vec![policy("Build", "approved")];
        let events = tracker.observe_checks(&pr, &passed, Some(&me), false);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].title, "Checks passed on #42");
        // An already-failed PR primed on first observation does not notify during initial load.
        let mut initial = NotificationTracker::default();
        assert!(
            initial
                .observe_checks(&pr, &failed, Some(&me), false)
                .is_empty()
        );
        assert!(initial.observe_checks(&pr, &passed, Some(&me), false).len() == 1);
    }

    #[test]
    fn tracker_ignores_checks_for_other_users_prs_and_unknown_users() {
        let me = me();
        let other = pr();
        let mut tracker = NotificationTracker::default();
        let running = vec![policy("Build", "queued")];
        let failed = vec![policy("Build", "rejected")];
        assert!(
            tracker
                .observe_checks(&other, &running, Some(&me), false)
                .is_empty()
        );
        assert!(
            tracker
                .observe_checks(&other, &failed, Some(&me), false)
                .is_empty()
        );

        let own = own_pr();
        let mut unknown = NotificationTracker::default();
        assert!(
            unknown
                .observe_checks(&own, &running, None, false)
                .is_empty()
        );
        assert!(
            unknown
                .observe_checks(&own, &failed, None, false)
                .is_empty()
        );
        assert!(
            unknown
                .observe_checks(&own, &running, Some(&Me::default()), false)
                .is_empty()
        );
    }

    #[test]
    fn tracker_notifies_checks_for_followed_other_prs_until_unfollowed() {
        let me = me();
        let other = pr();
        let running = vec![policy("Build", "queued")];
        let failed = vec![policy("Build", "rejected")];
        let passed = vec![policy("Build", "approved")];

        let mut tracker = NotificationTracker::default();
        assert!(
            tracker
                .observe_checks(&other, &running, Some(&me), true)
                .is_empty()
        );
        let events = tracker.observe_checks(&other, &failed, Some(&me), true);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].title, "Checks failed on #42");
        // After unfollowing, further status changes on someone else's PR stay silent.
        assert!(
            tracker
                .observe_checks(&other, &passed, Some(&me), false)
                .is_empty()
        );

        // Unfollowed other-user PRs never prime or notify, and unknown users notify for none.
        let mut unfollowed = NotificationTracker::default();
        assert!(
            unfollowed
                .observe_checks(&other, &running, Some(&me), false)
                .is_empty()
        );
        assert!(
            unfollowed
                .observe_checks(&other, &failed, Some(&me), false)
                .is_empty()
        );
        let mut unknown = NotificationTracker::default();
        assert!(
            unknown
                .observe_checks(&other, &running, None, true)
                .is_empty()
        );
        assert!(
            unknown
                .observe_checks(&other, &failed, None, true)
                .is_empty()
        );
    }

    #[test]
    fn tracker_primes_initial_runs_and_notifies_when_a_run_transitions_to_failed() {
        let me = me();
        let mut tracker = NotificationTracker::default();
        let mut running = run("");
        running.status = "inProgress".into();
        let failed = run("failed");
        assert!(
            tracker
                .observe_runs(
                    "runs:contoso|Platform",
                    std::slice::from_ref(&running),
                    Some(&me)
                )
                .is_empty()
        );
        let events = tracker.observe_runs(
            "runs:contoso|Platform",
            std::slice::from_ref(&failed),
            Some(&me),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].title, "Pipeline run failed");
        assert!(
            tracker
                .observe_runs(
                    "runs:contoso|Platform",
                    std::slice::from_ref(&failed),
                    Some(&me)
                )
                .is_empty()
        );

        let mut initial = NotificationTracker::default();
        assert!(
            initial
                .observe_runs(
                    "runs:contoso|Platform",
                    std::slice::from_ref(&failed),
                    Some(&me)
                )
                .is_empty()
        );
    }

    #[test]
    fn tracker_ignores_runs_triggered_by_other_users_or_without_a_known_user() {
        let me = me();
        let mut tracker = NotificationTracker::default();
        let other_running = PipelineRun {
            id: 9001,
            requested_by: "Sam Okafor".into(),
            ..run("")
        };
        let other_failed = PipelineRun {
            status: "completed".into(),
            result: "failed".into(),
            ..other_running.clone()
        };
        let own_running = PipelineRun {
            id: 9002,
            status: "inProgress".into(),
            result: String::new(),
            ..run("")
        };
        let own_failed = PipelineRun {
            status: "completed".into(),
            result: "failed".into(),
            ..own_running.clone()
        };
        assert!(
            tracker
                .observe_runs(
                    "runs:contoso|Platform",
                    &[other_running, own_running],
                    Some(&me)
                )
                .is_empty()
        );
        let events = tracker.observe_runs(
            "runs:contoso|Platform",
            &[other_failed.clone(), own_failed],
            Some(&me),
        );
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events[0].target,
            NotificationTarget::PipelineRun { run_id: 9002, .. }
        ));

        let mut unknown = NotificationTracker::default();
        assert!(
            unknown
                .observe_runs("runs:contoso|Platform", &[failed_run()], None)
                .is_empty()
        );
        // First observation after the user becomes known primes silently instead of replaying.
        assert!(
            unknown
                .observe_runs("runs:contoso|Platform", &[failed_run()], Some(&me))
                .is_empty()
        );
    }

    fn failed_run() -> PipelineRun {
        run("failed")
    }

    #[test]
    fn tracker_notifies_once_when_pending_approval_appears() {
        let me = me();
        let run = run("");
        let pending = PipelineApproval {
            id: "approval-1".into(),
            status: "pending".into(),
            ..PipelineApproval::default()
        };
        let approved = PipelineApproval {
            id: "approval-2".into(),
            status: "approved".into(),
            ..PipelineApproval::default()
        };
        let mut tracker = NotificationTracker::default();
        assert!(tracker.observe_approvals(&run, &[], Some(&me)).is_empty());
        let events = tracker.observe_approvals(&run, std::slice::from_ref(&pending), Some(&me));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].title, "Approval needed");
        assert!(
            tracker
                .observe_approvals(&run, std::slice::from_ref(&pending), Some(&me))
                .is_empty()
        );
        assert!(
            tracker
                .observe_approvals(&run, &[pending, approved], Some(&me))
                .is_empty()
        );
    }

    #[test]
    fn tracker_filters_approvals_by_assignee_then_run_requester() {
        let me = me();
        let own_run = run("");
        let other_run = PipelineRun {
            id: 9901,
            requested_by: "Sam Okafor".into(),
            ..run("")
        };
        let assigned_other = PipelineApproval {
            id: "assigned-other".into(),
            status: "pending".into(),
            steps: vec![crate::model::ApprovalStep {
                assigned_approver: crate::model::ApprovalIdentity {
                    id: "id-sam".into(),
                    display_name: "Sam Okafor".into(),
                    unique_name: "sam.okafor@contoso.com".into(),
                },
                status: "pending".into(),
                ..crate::model::ApprovalStep::default()
            }],
            ..PipelineApproval::default()
        };
        let assigned_me = PipelineApproval {
            id: "assigned-me".into(),
            status: "pending".into(),
            steps: vec![crate::model::ApprovalStep {
                assigned_approver: crate::model::ApprovalIdentity {
                    id: "id-alex".into(),
                    display_name: String::new(),
                    unique_name: "ALEX@CONTOSO.COM".into(),
                },
                status: "pending".into(),
                ..crate::model::ApprovalStep::default()
            }],
            ..PipelineApproval::default()
        };
        let unassigned = PipelineApproval {
            id: "unassigned".into(),
            status: "pending".into(),
            ..PipelineApproval::default()
        };

        // Explicitly assigned to someone else stays excluded even on the user's own run.
        let mut tracker = NotificationTracker::default();
        assert!(
            tracker
                .observe_approvals(&own_run, std::slice::from_ref(&assigned_other), Some(&me))
                .is_empty()
        );
        let events = tracker.observe_approvals(
            &own_run,
            &[assigned_other.clone(), unassigned.clone()],
            Some(&me),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].key,
            format!("approval-pending:{}:unassigned", own_run.key())
        );

        // A new approval assigned to the user notifies even on another user's run.
        let mut other = NotificationTracker::default();
        assert!(
            other
                .observe_approvals(&other_run, &[], Some(&me))
                .is_empty()
        );
        let events = other.observe_approvals(
            &other_run,
            &[assigned_me.clone(), assigned_other.clone()],
            Some(&me),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].key,
            format!("approval-pending:{}:assigned-me", other_run.key())
        );

        // Without an assigned approver, only runs the user triggered count.
        let mut fallback = NotificationTracker::default();
        assert!(
            fallback
                .observe_approvals(&other_run, &[], Some(&me))
                .is_empty()
        );
        assert!(
            fallback
                .observe_approvals(&other_run, std::slice::from_ref(&unassigned), Some(&me))
                .is_empty(),
            "unassigned approval on another user's run is excluded"
        );
        let mut own_fallback = NotificationTracker::default();
        assert!(
            own_fallback
                .observe_approvals(&own_run, &[], Some(&me))
                .is_empty()
        );
        let events =
            own_fallback.observe_approvals(&own_run, std::slice::from_ref(&unassigned), Some(&me));
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].key,
            format!("approval-pending:{}:unassigned", own_run.key())
        );
    }

    #[test]
    fn tracker_persists_a_bounded_seen_key_list() {
        let mut tracker = NotificationTracker::default();
        for index in 0..(MAX_SEEN_KEYS + 10) {
            tracker.mark_seen(&format!("key-{index}"));
        }
        let payload = tracker.seen_payload().expect("dirty payload");
        let restored = NotificationTracker::from_payload(Some(&payload));
        assert_eq!(restored.seen.len(), MAX_SEEN_KEYS);
        assert!(restored.seen_contains(&format!("key-{}", MAX_SEEN_KEYS + 9)));
        assert!(!restored.seen_contains("key-0"));
        assert!(!restored.seen_contains("key-9"));
    }

    #[test]
    fn focus_suppresses_posting_when_enabled() {
        assert!(should_post(true, false));
        assert!(!should_post(true, true));
        assert!(!should_post(false, false));
        assert!(!should_post(false, true));
    }

    #[test]
    fn comments_use_stable_keys_and_threads_are_only_shapes() {
        let pr = pr();
        let thread = PrThread {
            id: 1,
            comments: vec![
                comment_fixture(11, "Marta Kovač", "First"),
                comment_fixture(12, "Sam Okafor", "Second"),
            ],
            ..PrThread::default()
        };
        assert_eq!(thread.comments.len(), 2);
        assert_eq!(comment_key(&pr.key(), 11), comment_key(&pr.key(), 11));
        assert_ne!(comment_key(&pr.key(), 11), comment_key(&pr.key(), 12));
    }
}
