//! The global sync and freshness indicator shown in the topbar.
//!
//! It reads only in-memory sync state: the last successful sync timestamp, the in-flight count
//! and the last error. It never fetches, probes the network or writes preferences.

use rune::{El, row, text};
use rune_kit::{Kit, Spinner};

use super::components::*;
use super::shortcut_label;
use crate::model::relative_time;
use crate::state::State;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncTone {
    Fresh,
    Busy,
    Offline,
    Failed,
    Idle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncStatus {
    pub tone: SyncTone,
    /// Short topbar label. It always states freshness or failure honestly.
    pub label: String,
    /// Secondary inline detail rendered as a separate span (for example cache age).
    pub secondary: Option<String>,
    /// Tooltip/accessible description with the full explanation and retry hint.
    pub detail: String,
    pub busy: bool,
    /// True only when the last failure looks like an unreachable backend.
    pub offline: bool,
}

/// Transport-like failures that mean Azure DevOps itself could not be reached. Match specific
/// prefixes/phrases rather than broad words such as "network" so policy, permission or worker
/// errors are not mislabeled offline.
fn looks_offline(error: &str) -> bool {
    let lower = error.trim().to_ascii_lowercase();
    const PREFIXES: [&str; 10] = [
        "azure devops is unreachable",
        "connection refused",
        "connection timed out",
        "connection reset",
        "failed to connect",
        "error sending request",
        "network is unreachable",
        "network error",
        "dns lookup",
        "dns error",
    ];
    const PHRASES: [&str; 5] = [
        "timed out",
        "unreachable",
        "no such host",
        "could not resolve",
        "connection reset by peer",
    ];
    PREFIXES.iter().any(|prefix| lower.starts_with(prefix))
        || PHRASES.iter().any(|phrase| lower.contains(phrase))
        || lower == "offline"
}

/// Derive the compact status view from loaded state. A failed refresh never reports a plain
/// "Synced…" freshness; cached data is labelled with its age and the failure.
pub fn status(s: &State) -> SyncStatus {
    let refresh_hint = shortcut_label("mod+r");
    let error = s
        .sync
        .error
        .as_deref()
        .map(str::trim)
        .filter(|error| !error.is_empty());
    let last = s
        .sync
        .last_synced
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let last_rel = last.map(relative_time).filter(|value| value != "—");
    let offline_error = error.is_some_and(looks_offline);

    if s.sync.in_flight > 0 {
        let count = s.sync.in_flight;
        let label = if error.is_some() {
            if count == 1 {
                "Retrying sync…".to_string()
            } else {
                format!("Retrying {count} projects…")
            }
        } else if count == 1 {
            "Syncing…".to_string()
        } else {
            format!("Syncing {count} projects…")
        };
        let detail = match &last_rel {
            Some(age) => format!(
                "Last successful sync {age}. Refreshing in the background; cached data stays visible."
            ),
            None => {
                "Refreshing in the background. No successful sync has completed yet.".to_string()
            }
        };
        return SyncStatus {
            tone: SyncTone::Busy,
            label,
            secondary: None,
            detail,
            busy: true,
            offline: offline_error,
        };
    }

    if let Some(error) = error {
        let (tone, label, offline) = if offline_error {
            (SyncTone::Offline, "Offline".to_string(), true)
        } else {
            (SyncTone::Failed, "Sync failed".to_string(), false)
        };
        let secondary = last_rel.as_ref().map(|age| format!("Cached {age}"));
        let detail = match &last_rel {
            Some(age) => format!(
                "Showing cached data from {age}. Last refresh failed: {error}. Press {refresh_hint} to retry."
            ),
            None => format!(
                "Last refresh failed: {error}. No cached sync is available yet. Press {refresh_hint} to retry."
            ),
        };
        return SyncStatus {
            tone,
            label,
            secondary,
            detail,
            busy: false,
            offline,
        };
    }

    if s.env_loading {
        return SyncStatus {
            tone: SyncTone::Idle,
            label: "Checking sign-in…".to_string(),
            secondary: None,
            detail: "Checking the Azure CLI sign-in or saved personal access token.".to_string(),
            busy: false,
            offline: false,
        };
    }

    if !s.ready() {
        return SyncStatus {
            tone: SyncTone::Idle,
            label: s.env.summary(),
            secondary: None,
            detail: format!("{}. Finish setup to sync projects.", s.env.summary()),
            busy: false,
            offline: false,
        };
    }

    if let Some(age) = last_rel {
        return SyncStatus {
            tone: SyncTone::Fresh,
            label: format!("Synced {age}"),
            secondary: None,
            detail: format!("Last successful sync {age}. Press {refresh_hint} to refresh now."),
            busy: false,
            offline: false,
        };
    }

    SyncStatus {
        tone: SyncTone::Idle,
        label: "Not synced yet".to_string(),
        secondary: None,
        detail: format!("No successful sync yet. Press {refresh_hint} to load your projects."),
        busy: false,
        offline: false,
    }
}

pub fn tone(status: &SyncStatus) -> Tone {
    match status.tone {
        SyncTone::Fresh => Tone::Success,
        SyncTone::Busy => Tone::Accent,
        SyncTone::Offline => Tone::Warning,
        SyncTone::Failed => Tone::Danger,
        SyncTone::Idle => Tone::Muted,
    }
}

/// The subtle topbar status indicator. Busy states show a spinner; failures keep their warning
/// or danger ink and full explanation in the tooltip and accessible description.
pub fn chip(s: &State, k: &Kit) -> El {
    let status = status(s);
    let tone = tone(&status);
    let lead = if status.busy {
        Spinner::new().size(11.0).color(tone_fg(k, tone)).build(k)
    } else {
        dot(k, tone, 6.0)
    };
    let color = match status.tone {
        SyncTone::Offline => k.c.warning.fg,
        SyncTone::Failed => k.c.danger.fg,
        SyncTone::Busy | SyncTone::Idle => k.c.text_muted,
        SyncTone::Fresh => k.c.text_faint,
    };
    let mut content = row()
        .key("sync-status")
        .role("status")
        .label(status.detail.clone())
        .help(status.detail.clone())
        .min_h(k.text_size(26.0))
        .px(6.0)
        .py(3.0)
        .gap(6.0)
        .center_y()
        .radius(k.radius.md)
        .child(lead)
        .child(
            text(status.label)
                .key("sync-status-label")
                .font(k.ty.small)
                .color(color)
                .max_w(120.0)
                .truncate()
                .help(status.detail.clone()),
        );
    if let Some(secondary) = &status.secondary {
        content = content.child(
            text(secondary.clone())
                .key("sync-status-secondary")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .max_w(100.0)
                .truncate()
                .help(status.detail),
        );
    }
    content
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_wording_never_claims_freshness() {
        let mut state = State::init();
        state.env.installed = true;
        state.env.logged_in = true;
        state.sync.last_synced = Some("2026-01-01T10:00:00Z".into());
        state.sync.error = Some("Azure DevOps is unreachable. Showing cached data.".into());
        let status = status(&state);
        assert_eq!(status.tone, SyncTone::Offline);
        assert!(status.offline);
        assert_eq!(status.label, "Offline");
        assert!(
            status
                .secondary
                .as_deref()
                .is_some_and(|text| text.starts_with("Cached ")),
            "{:?}",
            status.secondary
        );
        assert!(!status.label.starts_with("Synced"));
        assert!(status.detail.contains("Showing cached data"));
    }

    #[test]
    fn offline_without_a_cache_says_not_synced() {
        let mut state = State::init();
        state.env.installed = true;
        state.env.logged_in = true;
        state.sync.error = Some("Connection timed out".into());
        let status = status(&state);
        assert_eq!(status.label, "Offline");
        assert_eq!(status.secondary, None);
        assert!(status.detail.contains("No cached sync is available yet"));
    }

    #[test]
    fn non_network_errors_do_not_masquerade_as_offline() {
        let mut state = State::init();
        state.env.installed = true;
        state.env.logged_in = true;
        state.sync.last_synced = Some("2026-01-01T10:00:00Z".into());
        state.sync.error = Some("The refresh worker is not running.".into());
        let status = status(&state);
        assert_eq!(status.tone, SyncTone::Failed);
        assert!(!status.offline);
        assert_eq!(status.label, "Sync failed");
        assert!(
            status
                .secondary
                .as_deref()
                .is_some_and(|text| text.starts_with("Cached ")),
            "{:?}",
            status.secondary
        );
    }

    #[test]
    fn offline_heuristic_ignores_unrelated_network_words() {
        assert!(!looks_offline(
            "Network policy denied access to the repository."
        ));
        assert!(!looks_offline("The refresh worker is not running."));
        assert!(looks_offline(
            "Azure DevOps is unreachable. Showing cached data."
        ));
        assert!(looks_offline("Network error: connection reset by peer"));
        assert!(looks_offline("DNS lookup failed for dev.azure.com"));
    }

    #[test]
    fn busy_retry_is_labeled_distinctly() {
        let mut state = State::init();
        state.env.installed = true;
        state.env.logged_in = true;
        state.sync.error = Some("Azure DevOps is unreachable.".into());
        state.sync.in_flight = 2;
        let status = status(&state);
        assert_eq!(status.tone, SyncTone::Busy);
        assert!(status.busy);
        assert_eq!(status.label, "Retrying 2 projects…");
    }

    #[test]
    fn fresh_and_unsynced_states_are_honest() {
        let mut state = State::init();
        state.env.installed = true;
        state.env.logged_in = true;
        let unsynced = status(&state);
        assert_eq!(unsynced.label, "Not synced yet");
        assert_eq!(unsynced.tone, SyncTone::Idle);

        state.sync.last_synced = Some(crate::model::now_iso());
        let synced = status(&state);
        assert_eq!(synced.label, "Synced just now");
        assert_eq!(synced.tone, SyncTone::Fresh);
    }
}
