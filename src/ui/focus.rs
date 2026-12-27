//! Keyboard focus handoff after navigation.
//!
//! Navigation actions record a [`FocusTarget`] in [`State`]; this module maps that semantic
//! target to the keyed focus group (or first action) the next layout should focus. Keeping the
//! mapping here means the action layer never has to know render keys.

use rune::Tx;

use crate::state::{FocusTarget, RunDetailTab, State};

/// Focus a target after navigation. The request waits for the key to be shown, so a list whose
/// rows arrive with a cached snapshot still takes focus in the same interaction. The new view
/// keeps its own scroll position: focusing the first row must not scroll the page down to it.
pub(crate) fn apply(s: &mut State, tx: &mut Tx, compact: bool) {
    if let Some(key) = s.take_pending_key_focus() {
        tx.focus_when_shown(key, true);
        return;
    }
    let Some(target) = s.take_pending_focus() else {
        return;
    };
    let Some(key) = key_for(s, target, compact) else {
        return;
    };
    tx.focus_when_shown(key, true);
}

fn key_for(s: &State, target: FocusTarget, compact: bool) -> Option<String> {
    Some(match target {
        FocusTarget::Dashboard if s.selected_projects().is_empty() => "screen-dashboard".into(),
        FocusTarget::Dashboard => "dashboard-focus".into(),
        FocusTarget::SidebarRepositories => "sidebar-repo-list".into(),
        FocusTarget::RepositoryDetail
            if s.repo_mode == crate::state::RepoMode::PullRequests && !repo_pr_rows_empty(s) =>
        {
            "repo-pr-queue".into()
        }
        FocusTarget::RepositoryDetail if s.repo_mode == crate::state::RepoMode::PullRequests => {
            "repo-pr-list".into()
        }
        FocusTarget::RepositoryDetail
            if s.repo_mode == crate::state::RepoMode::Files
                && s.repo_files_view == crate::state::RepoFilesView::History =>
        {
            "repo-commits-list".into()
        }
        FocusTarget::RepositoryDetail
            if s.repo_mode == crate::state::RepoMode::Files
                && s.repo_files_view == crate::state::RepoFilesView::Refs =>
        {
            "repo-branches-list".into()
        }
        FocusTarget::RepositoryDetail => "repo-explorer-search".into(),
        FocusTarget::RepoPrQueue if repo_pr_rows_empty(s) => "repo-pr-list".into(),
        FocusTarget::RepoPrQueue => "repo-pr-queue".into(),
        FocusTarget::RepoPrDetail | FocusTarget::PrDetail if s.selected_pr.is_none() => {
            if s.screen == crate::state::Screen::Repositories {
                "repo-pr-queue".into()
            } else {
                "pr-inbox-list".into()
            }
        }
        FocusTarget::RepoPrDetail | FocusTarget::PrDetail => "pr-copy-branch".into(),
        FocusTarget::DiffView => "diff-view".into(),
        FocusTarget::PrConflicts => s
            .pr_conflicts
            .as_ref()
            .and_then(|state| state.selected.map(|id| format!("conflict-file-{id}")))
            .unwrap_or_else(|| "conflicts-view".into()),
        FocusTarget::PrCommits => "pr-commits".into(),
        FocusTarget::PrUpdates => "pr-updates".into(),
        FocusTarget::PrList if crate::ui::prs::visible_prs(s).is_empty() => "search".into(),
        FocusTarget::PrList => "pr-inbox-list".into(),
        FocusTarget::PipelineList
            if compact && s.pipeline_inspector_open && s.pipeline_inspector_has_run() =>
        {
            "pipeline-inspector-back".into()
        }
        FocusTarget::PipelineList => super::pipeline_view::selected_run_row_key(s)
            .or_else(|| super::pipeline_view::first_run_row_key(s))
            .unwrap_or_else(|| "pipeline-runs".into()),
        FocusTarget::PipelineDefinition => pipeline_definition_focus(s, compact),
        FocusTarget::RunDetail if s.run_view.is_none() => "pipeline-runs".into(),
        FocusTarget::RunDetail if s.run_detail_tab == RunDetailTab::Evidence => {
            "run-detail-tab-evidence".into()
        }
        FocusTarget::RunDetail if s.run_detail_tab == RunDetailTab::Log => {
            "run-detail-tab-log".into()
        }
        FocusTarget::RunDetail if has_timeline_row(s) => "run-timeline".into(),
        FocusTarget::RunDetail if !has_run_detail(s) => "screen-run".into(),
        FocusTarget::RunDetail => "run-again".into(),
        FocusTarget::ReleaseList if s.releases.releases.is_empty() => "screen-releases".into(),
        FocusTarget::ReleaseList => "release-list".into(),
        FocusTarget::ReleaseDetail => "release-back".into(),
    })
}

/// The definition is an explicit secondary surface with its own back control; otherwise the
/// selected preview run keeps focus beside the overview.
fn pipeline_definition_focus(s: &State, compact: bool) -> String {
    if s.pipeline_detail_open && s.selected_pipeline.is_some() {
        // Wide sizes keep the primary Run action focused; the compact surface focuses its
        // visible back control first.
        return if compact {
            "pipeline-detail-back".into()
        } else {
            "pipeline-run".into()
        };
    }
    if let Some(row) = super::pipeline_view::selected_run_row_key(s) {
        return row;
    }
    super::pipeline_view::first_run_row_key(s).unwrap_or_else(|| "pipeline-runs".into())
}

fn repo_pr_rows_empty(s: &State) -> bool {
    let Some(repo) = s.selected_repo_ref() else {
        return true;
    };
    s.repo_pr_filter
        .statuses()
        .iter()
        .all(|status| s.repo_pr_rows_for_view(repo, *status).is_empty())
}

/// Whether the open run has a timeline task whose log can be selected. The timeline card then
/// holds the first meaningful focus target; otherwise the run header's actions do.
fn has_timeline_row(s: &State) -> bool {
    s.run_view.as_ref().is_some_and(|view| {
        view.detail.as_ref().is_some_and(|detail| {
            detail.records.iter().any(|record| {
                !record.kind.eq_ignore_ascii_case("checkpoint") && record.log_id.is_some()
            })
        })
    })
}

fn has_run_detail(s: &State) -> bool {
    s.run_view
        .as_ref()
        .is_some_and(|view| view.detail.is_some())
}
