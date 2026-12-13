//! Application state, orchestration and background work.
//!
//! The UI only reads this state and calls the action helpers. Every Azure DevOps REST request
//! runs on a worker thread and reports back through a shared inbox drained by `poll`.

use std::cell::{Ref, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rune::{ColorScheme, Cx, TextEdit, Tx, Waker};
use rune_kit::ComboboxState;

use crate::ado_link::AdoPrLink;
use crate::az::{Az, normalize_org};
use crate::az_rest::AuthMethod;
use crate::backend::Backend;
use crate::comments::{
    CommentSide, PrThread, ThreadIndex, ThreadStatus, ThreadTarget, normalize_path,
};
use crate::db::{CacheStats, Store};
use crate::deep_links::ConfigState;
use crate::diff::{
    ChangedTree, FileContent, FileDiff, FileSide, MAX_CHANGED_TREE_ROWS, PrChange, PrCommit,
    PrDiffFiles, PrIteration, changed_file_tree, prefetch_candidates,
};
use crate::explorer::{
    BRANCH_STATS_BATCH, BranchStats, COMMITS_PAGE_SIZE, MAX_BRANCH_STATS_IN_FLIGHT,
    MAX_SEARCH_IN_FLIGHT, MAX_VISIBLE_ROWS, RepoBranchesState, RepoBranchesTab, RepoCommit,
    RepoCommitChange, RepoCommitsState, RepoExplorerState, RepoRef, RepoRefKind, RepoSearchTarget,
    RepoTreePage, VisibleTree, normalize_item_path,
};
use crate::find::{FindHits, FindState};
use crate::jira::{
    self, JiraClient, JiraConfig, JiraError, JiraIssue, JiraIssueDraft, JiraIssueType,
    JiraProjectMetadata, JiraUser,
};
use crate::model::{
    Environment, Favorite, IdentityRef, Me, MergeStrategy, NewPullRequest, Org, Pipeline,
    PipelineRun, Policy, PrAutoComplete, PrSeen, Project, PullRequest, Recent, Repo, RepoReadme,
    RepoTag, Reviewer, RunDetail, Snapshot, TimelineRecord, age_secs, favorite_key,
    normalize_pipeline_folder, now_iso, relative_time, sort_tags_newest_first, strip_ref,
};
use crate::release_tracker::{
    DEFAULT_BASE_URL, DEFAULT_PLATFORM_COMPONENTS, ReleaseDetail, ReleaseJiraItem,
    ReleaseJiraReference, ReleaseManifest, ReleaseTrackerClient, compare_versions,
    filter_release_jira_items, jira_release_jql, parse_component_filter,
};
use crate::updater::{self, Release, StagedUpdate};

const SESSION_PREF: &str = "ui_session";
const AUTH_METHOD_PREF: &str = "auth_method";
const WELCOME_SEEN_PREF: &str = "welcome_seen";
/// The one-time Dashboard tips shown right after onboarding finishes.
const SETUP_TIPS_SEEN_PREF: &str = "setup_tips_seen";
const JIRA_LINKS_PREF: &str = "pr_jira_links";
/// Project components and versions change rarely; keep the inline create form fast without
/// re-reading them on every open.
const JIRA_PROJECT_METADATA_TTL: Duration = Duration::from_secs(600);
const SIDEBAR_PROJECT_ORDER_PREF: &str = "sidebar_project_order";
const SIDEBAR_REPO_ORDER_PREF: &str = "sidebar_repo_order";
const COLLAPSED_SIDEBAR_PROJECTS_PREF: &str = "collapsed_sidebar_projects";
const SIDEBAR_WIDTH_PREF: &str = "sidebar_width";
const SIDEBAR_COLLAPSED_PREF: &str = "sidebar_collapsed";

/// The expanded sidebar width, its drag limits and the icon-rail width used while collapsed.
/// The limits keep enough content width at the 1040x680 minimum window.
pub const SIDEBAR_WIDTH_DEFAULT: f32 = 252.0;
pub const SIDEBAR_WIDTH_MIN: f32 = 200.0;
pub const SIDEBAR_WIDTH_MAX: f32 = 380.0;
pub const SIDEBAR_RAIL_WIDTH: f32 = 56.0;
/// The draggable strip between the expanded sidebar and content.
pub const SIDEBAR_SPLITTER_WIDTH: f32 = 8.0;
/// Collapsed pipeline folder paths, shared by the Pipelines overview's folder tree.
const COLLAPSED_PIPELINE_FOLDERS_PREF: &str = "collapsed_pipeline_folders";
/// The saved "Only problems" preset. Stored separately so it survives a restart.
const PIPELINE_ONLY_PROBLEMS_PREF: &str = "pipeline_only_problems";
/// Named inbox view presets, serialized as one JSON array.
const PR_FILTER_PRESETS_PREF: &str = "pr_filter_presets";
/// A latest run is "recent" for the Pipelines filter when it queued within this window.
const PIPELINE_RECENT_RUN_SECS: i64 = 24 * 60 * 60;
/// Cached branch lists are a fetched detail, not workspace state, so they live in the cache table.
const BRANCH_CACHE_TTL_SECS: i64 = 600;
/// The repository Overview reuses its in-memory README for this long before a background
/// revalidation. The data is read-only and bounded; stale values stay visible while loading.
const REPO_OVERVIEW_TTL: Duration = Duration::from_secs(300);
/// At most this many repository Overview READMEs are retained, evicting the least recently loaded.
const REPO_OVERVIEW_CACHE: usize = 24;
/// ReleaseTracker list rows are cheap but not free; refresh them in the background after this.
const RELEASE_LIST_TTL_SECS: i64 = 120;
/// Release detail gathers delivery evidence on the server, so keep it longer.
const RELEASE_DETAIL_TTL_SECS: i64 = 300;
/// Jira release-item references change infrequently.
const RELEASE_JIRA_REFS_TTL_SECS: i64 = 900;
/// Fix-version issue searches are cached like other Jira reads.
const RELEASE_JIRA_GAP_TTL_SECS: i64 = 600;
/// The Dashboard hydrates build checks for its first page of pull requests. Keep the cap in one
/// place so render and the poll path agree and never fan out to every cached PR.
pub const DASHBOARD_PR_LIMIT: usize = 10;
/// Build policies change slowly; the existing PR-detail policy cache also uses this window.
const POLICY_CACHE_TTL_SECS: i64 = 180;
/// Lazy inbox history reads one 100-row page per selected project at a time, up to five pages
/// per project. The cap keeps scrolling useful without growing the in-memory list forever.
const PR_HISTORY_PAGE_SIZE: u32 = 100;
const PR_HISTORY_MAX_PAGES: usize = 5;
/// A failed Dashboard check retries sooner than a successful one, while still avoiding a request
/// on every poll.
const DASHBOARD_CHECKS_ERROR_RETRY_SECS: f64 = 60.0;
/// How often an active run's detail is refreshed in the background.
const RUN_REFRESH_SECS: f64 = 10.0;
/// While a pull request has queued/running policy checks, poll just those checks.
const RUNNING_CHECKS_REFRESH_SECS: f64 = 15.0;
/// While a scoped project has queued/running pipeline runs, poll just its run list.
const RUNNING_RUNS_REFRESH_SECS: f64 = 15.0;
/// The Settings cache card re-reads its aggregate stats at most this often. The values are
/// display-only, so a frame never runs a full cache-table aggregate.
const CACHE_STATS_REFRESH_SECS: f64 = 1.0;
/// Back/forward history is in memory only, capped like a browser session.
const HISTORY_LIMIT: usize = 50;
/// Comment threads are re-fetched when the viewer is reopened after this window. The in-memory
/// cache keeps a quick close/reopen from hitting Azure DevOps again.
const THREADS_CACHE_TTL: Duration = Duration::from_secs(30);
/// A detail-open prefetch is reused for this long. The window is deliberately short: a push or a
/// reviewer's edit should show up quickly, while switching between PR cards stays instant.
const DIFF_PREFETCH_TTL: Duration = Duration::from_secs(60);
/// The viewer prefetches at most this many readable file diffs.
const DIFF_PREFETCH_FILES: usize = 3;
/// Binary and oversized candidates are skipped by attempting a few more paths, never by walking
/// a large PR. Six requests is the hard ceiling per prefetch.
const DIFF_PREFETCH_ATTEMPTS: usize = 6;
/// Keep a handful of PR prefetches in memory; older entries are evicted first.
const DIFF_PREFETCH_CACHE_LIMIT: usize = 8;
/// Prefix for the locally persisted "viewed files" review state. This never leaves the device.
const VIEWED_PREF_PREFIX: &str = "diff_viewed";
/// Global presentation defaults for newly opened PR diffs, edited only from Settings. They live
/// in `prefs` beside the other auto-saved choices; the diff toolbar stays per-view.
const DIFF_CONTENT_MODE_PREF: &str = "diff_content_mode";
const DIFF_LAYOUT_PREF: &str = "diff_layout";
const DIFF_IGNORE_WHITESPACE_PREF: &str = "diff_ignore_whitespace";
/// One-time notice shown when the first diff toolbar control is changed in a view.
const DIFF_DEFAULTS_HINT_PREF: &str = "diff_defaults_hint_seen";
/// Update checks use the public GitHub Releases API. Only these small preferences are stored;
/// there is no token for a public repository.
const UPDATE_AUTO_CHECK_PREF: &str = "update_auto_check";
const UPDATE_LAST_CHECK_PREF: &str = "update_last_check";
const UPDATE_SKIPPED_VERSION_PREF: &str = "update_skipped_version";
/// Wait briefly after launch before touching the network, then check at most once an hour.
const UPDATE_STARTUP_DELAY_SECS: f64 = 5.0;
const UPDATE_CHECK_INTERVAL_SECS: f64 = 60.0 * 60.0;
/// Source mode opens folders progressively instead of making the user click every level. Only
/// folders at row depths 0 and 1 are opened automatically, and the pass stops after this many
/// automatic expansions or this many loaded tree entries, whichever comes first.
pub(crate) const SOURCE_AUTO_EXPAND_DEPTH: usize = 2;
pub(crate) const SOURCE_AUTO_EXPAND_DIRS: usize = 20;
pub(crate) const SOURCE_AUTO_EXPAND_ENTRIES: usize = 800;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Screen {
    Dashboard,
    Repositories,
    PullRequests,
    Pipelines,
    Releases,
    Setup,
}

/// The repository detail's topbar mode. A repository workspace has one content surface at a time;
/// the mode switch replaces the old in-content Files/Pull requests tab row and adds Overview.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoMode {
    Files,
    PullRequests,
    #[default]
    Overview,
    Commits,
    Branches,
}

impl RepoMode {
    pub const ALL: [RepoMode; 5] = [
        RepoMode::Overview,
        RepoMode::Files,
        RepoMode::Commits,
        RepoMode::Branches,
        RepoMode::PullRequests,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RepoMode::Files => "Files",
            RepoMode::PullRequests => "Pull requests",
            RepoMode::Overview => "Overview",
            RepoMode::Commits => "Commits",
            RepoMode::Branches => "Branches",
        }
    }

    pub fn help(self) -> &'static str {
        match self {
            RepoMode::Files => "Browse repository files, branches and tags",
            RepoMode::PullRequests => "Show the repository pull-request queue",
            RepoMode::Overview => "Repository README, open pull requests and pipeline status",
            RepoMode::Commits => "Browse the commit history at a branch, tag or file",
            RepoMode::Branches => "Browse branches and tags with ahead/behind",
        }
    }

    /// The chord that switches to this mode while a repository workspace is open.
    pub fn shortcut(self) -> &'static str {
        match self {
            RepoMode::Files => "mod+shift+f",
            RepoMode::PullRequests => "mod+shift+p",
            RepoMode::Overview => "mod+shift+o",
            RepoMode::Commits => "mod+shift+k",
            RepoMode::Branches => "mod+shift+b",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            RepoMode::Files => "repo-mode-files",
            RepoMode::PullRequests => "repo-mode-prs",
            RepoMode::Overview => "repo-mode-overview",
            RepoMode::Commits => "repo-mode-commits",
            RepoMode::Branches => "repo-mode-branches",
        }
    }
}

/// The first context that should receive keyboard focus after a navigation action. The view
/// layer maps each target to its focus group or first focusable control; the action layer only
/// records what changed, so navigation itself stays free of render details.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FocusTarget {
    Dashboard,
    SidebarRepositories,
    RepositoryDetail,
    RepoPrQueue,
    RepoPrDetail,
    PrList,
    PrDetail,
    DiffView,
    PrCommits,
    PrUpdates,
    PipelineList,
    /// The selected pipeline definition. Favourite and run-row navigation open the definition
    /// beside the run list without turning the definition into the run detail.
    PipelineDefinition,
    RunDetail,
    ReleaseList,
    ReleaseDetail,
}

impl Screen {
    pub fn title(self) -> &'static str {
        match self {
            Screen::Dashboard => "Dashboard",
            Screen::Repositories => "Repositories",
            Screen::PullRequests => "Pull requests",
            Screen::Pipelines => "Pipelines",
            Screen::Releases => "Platform releases",
            Screen::Setup => "Connect",
        }
    }

    pub fn from_index(i: usize) -> Screen {
        match i {
            1 => Screen::PullRequests,
            2 => Screen::Pipelines,
            3 => Screen::Releases,
            _ => Screen::Dashboard,
        }
    }
}

/// The open pull-request shell's active tab. Diff is only valid while a diff view is loaded;
/// the other tabs share the same PR, header and comment cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrTab {
    #[default]
    Overview,
    Diff,
    Commits,
    Updates,
    /// Legacy value from the retired Comments tab. It is never rendered or offered in the tab
    /// bar; history/session restores normalize it to [`PrTab::Overview`], where PR-level threads
    /// now live below the description.
    #[allow(dead_code)]
    Comments,
}

impl PrTab {
    /// Older history/session entries may still carry the retired Comments tab. Treat it as
    /// Overview instead of restoring a dead tab.
    pub(crate) fn normalized(self) -> Self {
        match self {
            PrTab::Comments => PrTab::Overview,
            tab => tab,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrView {
    #[default]
    Open,
    Merged,
    Mine,
    Review,
    Updated,
}

impl PrView {
    pub const ALL: [PrView; 5] = [
        PrView::Open,
        PrView::Merged,
        PrView::Mine,
        PrView::Review,
        PrView::Updated,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PrView::Open => "All open",
            PrView::Merged => "Recently merged",
            PrView::Mine => "Created by me",
            PrView::Review => "Awaiting my review",
            PrView::Updated => "Recently updated",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            PrView::Open => "Open",
            PrView::Merged => "Merged",
            PrView::Mine => "Mine",
            PrView::Review => "Review",
            PrView::Updated => "Updated",
        }
    }

    pub fn index(self) -> usize {
        match self {
            PrView::Open => 0,
            PrView::Merged => 1,
            PrView::Mine => 2,
            PrView::Review => 3,
            PrView::Updated => 4,
        }
    }
}

/// Ordering for the global pull-request inbox. The default keeps the freshest activity first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrSort {
    #[default]
    Updated,
    Created,
    Number,
    Title,
}

impl PrSort {
    pub const ALL: [PrSort; 4] = [
        PrSort::Updated,
        PrSort::Created,
        PrSort::Number,
        PrSort::Title,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PrSort::Updated => "Updated",
            PrSort::Created => "Created",
            PrSort::Number => "PR number",
            PrSort::Title => "Title",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            PrSort::Updated => "Most recent activity first",
            PrSort::Created => "Newest first",
            PrSort::Number => "Highest PR number first",
            PrSort::Title => "A to Z",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            PrSort::Updated => "updated",
            PrSort::Created => "created",
            PrSort::Number => "number",
            PrSort::Title => "title",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|sort| sort.id() == id)
    }
}

/// How the global pull-request inbox groups its rows. Project grouping is the default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrGroup {
    #[default]
    Project,
    Repository,
    None,
}

impl PrGroup {
    pub const ALL: [PrGroup; 3] = [PrGroup::Project, PrGroup::Repository, PrGroup::None];

    pub fn label(self) -> &'static str {
        match self {
            PrGroup::Project => "Project",
            PrGroup::Repository => "Repository",
            PrGroup::None => "None",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            PrGroup::Project => "One header per project",
            PrGroup::Repository => "One header per repository",
            PrGroup::None => "No group headers",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            PrGroup::Project => "project",
            PrGroup::Repository => "repository",
            PrGroup::None => "none",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|group| group.id() == id)
    }
}

/// A named snapshot of the inbox's view, filters, sort and grouping. Saved presets live in one
/// JSON pref so they survive a restart and are never fetched.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PrFilterPreset {
    pub name: String,
    #[serde(default)]
    pub view: PrView,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub sort: PrSort,
    #[serde(default)]
    pub group: PrGroup,
}

/// Most saved inbox views a user can keep.
pub const PR_FILTER_PRESET_LIMIT: usize = 20;
/// Longest saved inbox view name kept in the pref.
pub const PR_FILTER_PRESET_NAME_MAX: usize = 60;

/// Parse the saved-preset pref. Invalid JSON yields no presets; each parsed preset is
/// normalized and deduplicated before it can reach the UI.
pub(crate) fn parse_pr_filter_presets(payload: &str) -> Vec<PrFilterPreset> {
    let presets = serde_json::from_str::<Vec<PrFilterPreset>>(payload).unwrap_or_default();
    normalize_pr_filter_presets(presets)
}

/// Trim, clamp and deduplicate presets by case-insensitive name. This runs on load and on every
/// save so a hand-edited pref can never grow past the limits.
pub(crate) fn normalize_pr_filter_presets(presets: Vec<PrFilterPreset>) -> Vec<PrFilterPreset> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for mut preset in presets {
        preset.name = preset
            .name
            .trim()
            .chars()
            .take(PR_FILTER_PRESET_NAME_MAX)
            .collect::<String>();
        if preset.name.is_empty() {
            continue;
        }
        if !seen.insert(preset.name.to_lowercase()) {
            continue;
        }
        out.push(preset);
        if out.len() == PR_FILTER_PRESET_LIMIT {
            break;
        }
    }
    out
}

/// Whether an unread pull request has never been opened or changed since it was last opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrActivityKind {
    New,
    Updated,
}

impl PrActivityKind {
    pub fn label(self) -> &'static str {
        match self {
            PrActivityKind::New => "New",
            PrActivityKind::Updated => "Updated",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            PrActivityKind::New => "new",
            PrActivityKind::Updated => "updated",
        }
    }

    /// Stable DOM/test key for the unread marker on a pull-request row.
    pub fn badge_key(self, pr: &PullRequest) -> String {
        format!("pr-unread-{}-{}", self.slug(), pr.key())
    }
}

/// A pull request that needs attention in the sidebar, ordered by activity time. Test-only: the
/// app marks rows read from the classified PR list directly.
#[cfg(test)]
#[derive(Clone, Debug)]
pub struct PrActivity {
    pub pr: PullRequest,
    pub kind: PrActivityKind,
}

/// Which section of a repository's pull requests the workspace should show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RepoPrFilter {
    #[default]
    Open,
    All,
    Merged,
}

impl RepoPrFilter {
    pub const ALL: [RepoPrFilter; 3] =
        [RepoPrFilter::Open, RepoPrFilter::All, RepoPrFilter::Merged];

    pub fn label(self) -> &'static str {
        match self {
            RepoPrFilter::All => "Open + merged",
            RepoPrFilter::Open => "Open",
            RepoPrFilter::Merged => "Merged",
        }
    }

    pub fn includes(self, merged: bool) -> bool {
        match self {
            RepoPrFilter::All => true,
            RepoPrFilter::Open => !merged,
            RepoPrFilter::Merged => merged,
        }
    }
}

/// Sort order for a repository's pull-request list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RepoPrSort {
    #[default]
    Recent,
    Title,
}

impl RepoPrSort {
    pub fn label(self) -> &'static str {
        match self {
            RepoPrSort::Recent => "Recent",
            RepoPrSort::Title => "Title",
        }
    }

    pub fn toggle(self) -> RepoPrSort {
        match self {
            RepoPrSort::Recent => RepoPrSort::Title,
            RepoPrSort::Title => RepoPrSort::Recent,
        }
    }
}

/// Focus for the Platform releases service matrix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReleaseServiceFilter {
    #[default]
    All,
    Changed,
    NoJira,
    NoPr,
    Warnings,
}

impl ReleaseServiceFilter {
    pub const ALL: [ReleaseServiceFilter; 5] = [
        ReleaseServiceFilter::All,
        ReleaseServiceFilter::Changed,
        ReleaseServiceFilter::NoJira,
        ReleaseServiceFilter::NoPr,
        ReleaseServiceFilter::Warnings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ReleaseServiceFilter::All => "All",
            ReleaseServiceFilter::Changed => "Changed",
            ReleaseServiceFilter::NoJira => "No Jira",
            ReleaseServiceFilter::NoPr => "No PR",
            ReleaseServiceFilter::Warnings => "Warnings",
        }
    }
}

/// Which half of the Platform release detail is visible.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReleaseDetailTab {
    #[default]
    Services,
    Jira,
}

impl ReleaseDetailTab {
    pub const ALL: [ReleaseDetailTab; 2] = [ReleaseDetailTab::Services, ReleaseDetailTab::Jira];

    pub fn label(self) -> &'static str {
        match self {
            ReleaseDetailTab::Services => "Services",
            ReleaseDetailTab::Jira => "Jira",
        }
    }
}

/// Merge state filter for the release PR rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReleasePrStateFilter {
    #[default]
    All,
    Merged,
    Open,
}

impl ReleasePrStateFilter {
    pub const ALL: [ReleasePrStateFilter; 3] = [
        ReleasePrStateFilter::All,
        ReleasePrStateFilter::Merged,
        ReleasePrStateFilter::Open,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ReleasePrStateFilter::All => "All",
            ReleasePrStateFilter::Merged => "Merged",
            ReleasePrStateFilter::Open => "Open",
        }
    }

    pub fn matches(self, merged: bool) -> bool {
        match self {
            ReleasePrStateFilter::All => true,
            ReleasePrStateFilter::Merged => merged,
            ReleasePrStateFilter::Open => !merged,
        }
    }
}

/// Jira presence filter for the release PR rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReleasePrJiraFilter {
    #[default]
    All,
    WithJira,
    WithoutJira,
}

impl ReleasePrJiraFilter {
    pub const ALL: [ReleasePrJiraFilter; 3] = [
        ReleasePrJiraFilter::All,
        ReleasePrJiraFilter::WithJira,
        ReleasePrJiraFilter::WithoutJira,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ReleasePrJiraFilter::All => "Any",
            ReleasePrJiraFilter::WithJira => "With",
            ReleasePrJiraFilter::WithoutJira => "Without",
        }
    }

    pub fn matches(self, has_jira: bool) -> bool {
        match self {
            ReleasePrJiraFilter::All => true,
            ReleasePrJiraFilter::WithJira => has_jira,
            ReleasePrJiraFilter::WithoutJira => !has_jira,
        }
    }
}

/// Review progress remembered after the diff view closes, so the PR detail can keep showing
/// file/viewed/comment counts without another network request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiffStats {
    pub files: usize,
    pub viewed: usize,
    pub threads: usize,
}

/// An app-level action that the command palette can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteCommand {
    Dashboard,
    Repositories,
    PullRequests,
    Pipelines,
    Releases,
    Settings,
    RefreshAll,
    AddOrganization,
    CycleTheme,
    Shortcuts,
    OpenAdoLink,
}

impl PaletteCommand {
    pub const ALL: [PaletteCommand; 11] = [
        PaletteCommand::Dashboard,
        PaletteCommand::Repositories,
        PaletteCommand::PullRequests,
        PaletteCommand::Pipelines,
        PaletteCommand::Releases,
        PaletteCommand::Settings,
        PaletteCommand::RefreshAll,
        PaletteCommand::AddOrganization,
        PaletteCommand::CycleTheme,
        PaletteCommand::Shortcuts,
        PaletteCommand::OpenAdoLink,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PaletteCommand::Dashboard => "Dashboard",
            PaletteCommand::Repositories => "Repositories",
            PaletteCommand::PullRequests => "Pull requests",
            PaletteCommand::Pipelines => "Pipelines",
            PaletteCommand::Releases => "Platform releases",
            PaletteCommand::Settings => "Settings",
            PaletteCommand::RefreshAll => "Refresh all",
            PaletteCommand::AddOrganization => "Add organization",
            PaletteCommand::CycleTheme => "Cycle theme",
            PaletteCommand::Shortcuts => "Keyboard shortcuts",
            PaletteCommand::OpenAdoLink => "Open Azure DevOps link",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            PaletteCommand::Dashboard => "Open the dashboard overview",
            PaletteCommand::Repositories => "Browse cached repositories",
            PaletteCommand::PullRequests => "Review cached pull requests",
            PaletteCommand::Pipelines => "Browse cached pipelines",
            PaletteCommand::Releases => "Explore platform releases, PRs and Jira gaps",
            PaletteCommand::Settings => "Theme, connections, releases, links and storage",
            PaletteCommand::RefreshAll => "Refresh every selected project",
            PaletteCommand::AddOrganization => "Connect an Azure DevOps organization",
            PaletteCommand::CycleTheme => "Switch between system, light and dark",
            PaletteCommand::Shortcuts => "Show every keyboard shortcut",
            PaletteCommand::OpenAdoLink => "Jump to a pull request by pasting its URL",
        }
    }

    /// Extra words that should find a command even when they are not in its label.
    pub fn keywords(self) -> &'static str {
        match self {
            PaletteCommand::Dashboard => "home overview summary",
            PaletteCommand::Repositories => "repos code projects",
            PaletteCommand::PullRequests => "prs review merge",
            PaletteCommand::Pipelines => "builds runs",
            PaletteCommand::Releases => "versions release tracker jira fix candidate stable gaps",
            PaletteCommand::Settings => {
                "preferences configuration appearance startup unread jira releasetracker connection links storage about"
            }
            PaletteCommand::RefreshAll => "sync update reload",
            PaletteCommand::AddOrganization => "org connect workspace",
            PaletteCommand::CycleTheme => "appearance dark light system",
            PaletteCommand::Shortcuts => "help keys",
            PaletteCommand::OpenAdoLink => "ado azure devops pr pull request url link paste open",
        }
    }

    pub fn shortcut(self) -> Option<&'static str> {
        match self {
            PaletteCommand::Dashboard => Some("mod+1"),
            PaletteCommand::Repositories => None,
            PaletteCommand::PullRequests => Some("mod+2"),
            PaletteCommand::Pipelines => Some("mod+3"),
            PaletteCommand::Releases => Some("mod+4"),
            PaletteCommand::Settings => Some("mod+,"),
            PaletteCommand::RefreshAll => Some("mod+r"),
            PaletteCommand::AddOrganization => Some("mod+shift+n"),
            PaletteCommand::CycleTheme => Some("mod+shift+l"),
            PaletteCommand::Shortcuts => Some("mod+shift+/"),
            PaletteCommand::OpenAdoLink => Some("mod+l"),
        }
    }

    /// A stable fragment for the command's palette row key.
    pub fn slug(self) -> &'static str {
        match self {
            PaletteCommand::Dashboard => "dashboard",
            PaletteCommand::Repositories => "repositories",
            PaletteCommand::PullRequests => "pull-requests",
            PaletteCommand::Pipelines => "pipelines",
            PaletteCommand::Releases => "releases",
            PaletteCommand::Settings => "settings",
            PaletteCommand::RefreshAll => "refresh-all",
            PaletteCommand::AddOrganization => "add-organization",
            PaletteCommand::CycleTheme => "cycle-theme",
            PaletteCommand::Shortcuts => "shortcuts",
            PaletteCommand::OpenAdoLink => "open-ado-link",
        }
    }
}

/// A cached thing or app action the command palette can open. Items own their data so a click
/// handler can outlive the frame that built the row.
#[derive(Clone, Debug)]
pub enum PaletteItem {
    Command(PaletteCommand),
    Repository(Box<Repo>),
    PullRequest(Box<PullRequest>),
    Pipeline(Box<Pipeline>),
}

/// A meaningful workspace location for browser-style back and forward navigation.
///
/// Search text, dialogs, run detail and toasts are deliberately absent: they are transient
/// surfaces rather than places the user navigated to.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Location {
    screen: Screen,
    scope_org: Option<String>,
    scope_project: Option<String>,
    selected_repo: Option<String>,
    selected_pipeline: Option<String>,
    selected_pr: Option<String>,
    /// The pull-request diff workspace opened on top of the selected PR, keyed by PR key.
    diff: Option<String>,
    /// The active tab in the opened PR shell.
    pr_tab: Option<PrTab>,
    selected_release: Option<String>,
    repo_mode: RepoMode,
    pr_view: PrView,
    pr_repo: Option<String>,
    pr_author: Option<String>,
}

/// The small slice of UI state that is worth restoring on the next launch.
///
/// Everything here is optional so an older or partially written payload still loads. Transient
/// surfaces (dialogs, run detail, toasts, search text) are deliberately not stored.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct UiSession {
    #[serde(skip_serializing_if = "Option::is_none")]
    screen: Option<Screen>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope_org: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope_project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr_view: Option<PrView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr_repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr_author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selected_repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selected_pipeline: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selected_pr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selected_release: Option<String>,
    /// Older sessions stored only the Pull requests/Files boolean; `repo_pr_list` is read for
    /// migration and never written again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repo_pr_list: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repo_mode: Option<RepoMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expanded_orgs: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsCategory {
    General,
    Connections,
    Releases,
    Links,
    Storage,
    About,
}

impl SettingsCategory {
    pub const ALL: [SettingsCategory; 6] = [
        SettingsCategory::General,
        SettingsCategory::Connections,
        SettingsCategory::Releases,
        SettingsCategory::Links,
        SettingsCategory::Storage,
        SettingsCategory::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsCategory::General => "General",
            SettingsCategory::Connections => "Connections",
            SettingsCategory::Releases => "Releases",
            SettingsCategory::Links => "Links",
            SettingsCategory::Storage => "Storage",
            SettingsCategory::About => "About",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            SettingsCategory::General => "Theme, startup and diffs",
            SettingsCategory::Connections => "Azure DevOps and Jira",
            SettingsCategory::Releases => "Release evidence",
            SettingsCategory::Links => "Router app links",
            SettingsCategory::Storage => "Local cache and data",
            SettingsCategory::About => "Version and updates",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            SettingsCategory::General => "general",
            SettingsCategory::Connections => "connections",
            SettingsCategory::Releases => "releases",
            SettingsCategory::Links => "links",
            SettingsCategory::Storage => "storage",
            SettingsCategory::About => "about",
        }
    }

    /// Search aliases for every setting that lives in this category. The labels and
    /// descriptions above are matched too; these words cover placement, storage and common
    /// synonyms so a search for "keychain" or "cache" lands in the right place.
    pub fn keywords(self) -> &'static str {
        match self {
            SettingsCategory::General => {
                "appearance theme system light dark startup launch restore last screen dashboard \
                 notifications unread markers activity badges pull requests display diff diffs \
                 viewer content whole file layout unified split whitespace ignore defaults"
            }
            SettingsCategory::Connections => {
                "connection azure devops rest oauth token personal access pat basic auth memory \
                 only recheck sign in cli jira site url email project keys api token keychain \
                 sqlite issue tracking"
            }
            SettingsCategory::Releases => {
                "release tracker url base platform jira components fix version releases"
            }
            SettingsCategory::Links => {
                "links macos windows finicky browser tamer bt deep link devbridge default handler routing"
            }
            SettingsCategory::Storage => {
                "storage cache local sqlite clear responses size bytes data database favourites favorites"
            }
            SettingsCategory::About => {
                "about version build data paths diagnostics keychain shortcuts help keyboard privacy \
                 update updates upgrade auto check github releases notes restart"
            }
        }
    }

    /// Whether this category matches a free-text settings search.
    pub fn matches(self, query: &str) -> bool {
        let query = query.trim().to_ascii_lowercase();
        if query.is_empty() {
            return true;
        }
        query.split_whitespace().all(|term| {
            self.label().to_ascii_lowercase().contains(term)
                || self.description().to_ascii_lowercase().contains(term)
                || self.keywords().contains(term)
        })
    }
}

/// What the next launch should show. The workspace session is still restored; this only decides
/// whether the last screen is reopened or the Dashboard is the landing screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StartupScreen {
    #[default]
    Restore,
    Dashboard,
}

impl StartupScreen {
    pub fn label(self) -> &'static str {
        match self {
            StartupScreen::Restore => "Restore last screen",
            StartupScreen::Dashboard => "Open Dashboard",
        }
    }

    pub fn parse(value: &str) -> StartupScreen {
        match value.trim().to_ascii_lowercase().as_str() {
            "dashboard" => StartupScreen::Dashboard,
            _ => StartupScreen::Restore,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            StartupScreen::Restore => "restore",
            StartupScreen::Dashboard => "dashboard",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeChoice {
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub fn label(self) -> &'static str {
        match self {
            ThemeChoice::System => "System",
            ThemeChoice::Light => "Light",
            ThemeChoice::Dark => "Dark",
        }
    }

    pub fn next(self) -> ThemeChoice {
        match self {
            ThemeChoice::System => ThemeChoice::Light,
            ThemeChoice::Light => ThemeChoice::Dark,
            ThemeChoice::Dark => ThemeChoice::System,
        }
    }

    pub fn parse(value: &str) -> ThemeChoice {
        match value.to_ascii_lowercase().as_str() {
            "light" => ThemeChoice::Light,
            "dark" => ThemeChoice::Dark,
            _ => ThemeChoice::System,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ThemeChoice::System => "system",
            ThemeChoice::Light => "light",
            ThemeChoice::Dark => "dark",
        }
    }

    pub fn scheme(self) -> ColorScheme {
        match self {
            ThemeChoice::System => ColorScheme::System,
            ThemeChoice::Light => ColorScheme::Light,
            ThemeChoice::Dark => ColorScheme::Dark,
        }
    }
}

/// The status facet of the Pipelines filter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PipelineStatusFilter {
    #[default]
    All,
    Failed,
    Running,
    Succeeded,
    Disabled,
}

impl PipelineStatusFilter {
    pub const ALL: [PipelineStatusFilter; 5] = [
        PipelineStatusFilter::All,
        PipelineStatusFilter::Failed,
        PipelineStatusFilter::Running,
        PipelineStatusFilter::Succeeded,
        PipelineStatusFilter::Disabled,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PipelineStatusFilter::All => "All",
            PipelineStatusFilter::Failed => "Failed",
            PipelineStatusFilter::Running => "Running",
            PipelineStatusFilter::Succeeded => "Succeeded",
            PipelineStatusFilter::Disabled => "Disabled",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            PipelineStatusFilter::All => "all",
            PipelineStatusFilter::Failed => "failed",
            PipelineStatusFilter::Running => "running",
            PipelineStatusFilter::Succeeded => "succeeded",
            PipelineStatusFilter::Disabled => "disabled",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SyncState {
    pub in_flight: usize,
    pub last_synced: Option<String>,
    pub started_at: Option<String>,
    pub error: Option<String>,
    pub ticks: u64,
}

#[derive(Clone, Debug)]
pub struct Toast {
    pub text: String,
    pub until: f64,
    pub error: bool,
}

#[derive(Clone, Debug, Default)]
pub struct OrgForm {
    pub open: bool,
    pub input: TextEdit,
    pub filter: TextEdit,
    pub loading: bool,
    pub error: Option<String>,
    pub org: Option<Org>,
    pub projects: Vec<Project>,
    pub chosen: HashSet<String>,
    /// The value written by the wizard's automatic prefill. An auth-method switch may replace
    /// the input only while it is still empty or equal to this value, never after a user edit.
    pub prefilled: Option<String>,
}

/// The onboarding flow is one step at a time; set-up only reaches the Dashboard after the
/// repository step is finished.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SetupStep {
    #[default]
    SignIn,
    Organization,
    Repositories,
}

impl SetupStep {
    pub const ALL: [SetupStep; 3] = [
        SetupStep::SignIn,
        SetupStep::Organization,
        SetupStep::Repositories,
    ];

    pub fn index(self) -> usize {
        match self {
            SetupStep::SignIn => 0,
            SetupStep::Organization => 1,
            SetupStep::Repositories => 2,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            SetupStep::SignIn => "Sign in",
            SetupStep::Organization => "Organization",
            SetupStep::Repositories => "Repositories",
        }
    }
}

/// Repositories fetched for one chosen project during onboarding.
#[derive(Clone, Debug, Default)]
pub struct SetupRepoGroup {
    pub project: String,
    pub repos: Vec<Repo>,
    pub chosen: HashSet<String>,
}

/// The one-time welcome shown after onboarding's repository step. It reuses the Jira and
/// ReleaseTracker fields from Settings, so the explicit save runs the same persistence paths and
/// starts no work until the user opts in to either connection.
#[derive(Clone, Debug, Default)]
pub struct WelcomeState {
    pub open: bool,
    pub projects: usize,
    pub repositories: usize,
    /// Optional Jira section. Off by default; turning it on reveals the Settings fields.
    pub configure_jira: bool,
    /// Optional ReleaseTracker section. Off by default.
    pub configure_release_tracker: bool,
    /// Validation for the optional connections; shown inside the modal and never persisted.
    pub error: Option<String>,
}

/// The transient Open Azure DevOps link form. It is never persisted.
#[derive(Clone, Debug, Default)]
pub struct AdoLinkForm {
    pub open: bool,
    pub url: TextEdit,
    pub busy: bool,
    pub error: Option<String>,
    /// The normalized PR being fetched. Present while `busy` is true.
    pub pending: Option<AdoPrLink>,
    /// Monotonic request id so a stale background reply cannot open another PR.
    pub request: u64,
}

impl AdoLinkForm {
    fn reset_keeping_request(&mut self) {
        let request = self.request;
        *self = AdoLinkForm {
            request,
            ..AdoLinkForm::default()
        };
    }
}

/// The explicit confirmation shown before completing a pull request. Nothing is sent until the
/// user presses Complete here.
#[derive(Clone, Debug)]
pub struct MergeForm {
    pub pr: PullRequest,
    pub strategy: MergeStrategy,
    pub delete_source_branch: bool,
    /// Force completion explicitly bypasses blocking policies.
    pub bypass_policy: bool,
    /// Optional reason stored on the Azure DevOps completion when policies are bypassed.
    pub bypass_reason: TextEdit,
    pub busy: bool,
    pub error: Option<String>,
}

/// One explicit pull-request management action. Every variant reaches the network only after
/// the user confirms the modal or button that owns it.
#[derive(Clone, Debug)]
pub enum PrActionKind {
    Abandon,
    AutoComplete {
        strategy: MergeStrategy,
        delete_source_branch: bool,
    },
    CancelAutoComplete,
    SetDraft {
        draft: bool,
    },
    Edit {
        title: Box<TextEdit>,
        description: Box<TextEdit>,
    },
}

#[derive(Clone, Debug)]
pub struct PrActionState {
    pub pr: PullRequest,
    pub kind: PrActionKind,
    pub busy: bool,
    pub error: Option<String>,
    pub request: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrActionOutcome {
    Abandoned,
    AutoCompleteSet,
    AutoCompleteCancelled,
    DraftSet,
    Published,
    Edited,
}

impl PrActionOutcome {
    pub fn toast(self) -> &'static str {
        match self {
            PrActionOutcome::Abandoned => "Pull request abandoned",
            PrActionOutcome::AutoCompleteSet => "Auto-complete set",
            PrActionOutcome::AutoCompleteCancelled => "Auto-complete cancelled",
            PrActionOutcome::DraftSet => "Pull request converted to draft",
            PrActionOutcome::Published => "Pull request published as ready",
            PrActionOutcome::Edited => "Pull request title and description updated",
        }
    }
}

/// The repository's explicit New pull request form. Validation happens before any worker is
/// started; the target defaults to the repository's default branch.
#[derive(Clone, Debug)]
pub struct PrCreateForm {
    pub repo: Repo,
    pub source: TextEdit,
    pub target: TextEdit,
    /// Search/open state for the cached-branch comboboxes. The text edits remain the value the
    /// validation and request read.
    pub source_picker: ComboboxState,
    pub target_picker: ComboboxState,
    /// A selected branch can also be typed when a newly created branch is not in the cache yet.
    pub source_manual: bool,
    pub target_manual: bool,
    pub title: TextEdit,
    pub description: TextEdit,
    /// The form's requested reviewers, in the order the user selected them.
    pub reviewers: Vec<IdentityRef>,
    /// The inline identity search. Typing is an explicit user action that starts one bounded
    /// lookup worker; render never searches.
    pub reviewer_query: TextEdit,
    pub reviewer_results: Vec<IdentityRef>,
    pub reviewer_lookup_busy: bool,
    pub reviewer_lookup_error: Option<String>,
    /// The lookup request the results belong to; replies for an older request are ignored.
    pub reviewer_lookup_request: u64,
    /// The user typed in the description, so the repository template must never replace it.
    pub description_touched: bool,
    /// The repository template path that was applied, for the quiet hint under the description.
    pub template_hint: Option<String>,
    /// The template read this form asked for; replies for an older form request are ignored.
    pub template_request: u64,
    pub draft: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub request: u64,
}

/// The template candidates tried, in order, when the New pull request form opens. The first
/// existing text file is applied to an untouched, empty description.
pub const PR_TEMPLATE_PATHS: [&str; 3] = [
    ".azuredevops/pull_request_template.md",
    "docs/pull_request_template.md",
    "pull_request_template.md",
];

/// Templates are capped so a huge Markdown file can never fill the description field.
pub const PR_TEMPLATE_MAX_CHARS: usize = 20_000;

/// The identity picker shows a bounded number of rows; the REST lookup is capped at the same 20.
pub const PR_CREATE_REVIEWER_RESULT_LIMIT: usize = 20;

impl PrCreateForm {
    /// The explicit creation request this form would send right now. Used by the submit path so
    /// the payload is built in one place.
    pub fn request(&self) -> NewPullRequest<'_> {
        NewPullRequest {
            source: &self.source.text,
            target: &self.target.text,
            title: &self.title.text,
            description: &self.description.text,
            draft: self.draft,
            reviewers: self.reviewers.clone(),
        }
    }
}

/// Validate the creation form before a request is allowed to leave the process. The REST body
/// repeats these checks so a malformed form can never become a write.
fn validate_pr_create(
    source: &str,
    target: &str,
    title: &str,
    description: &str,
) -> Result<(), String> {
    let source = strip_ref(source.trim()).trim().to_string();
    let target = strip_ref(target.trim()).trim().to_string();
    if source.is_empty() {
        return Err("Choose a source branch.".into());
    }
    if target.is_empty() {
        return Err("Choose a target branch.".into());
    }
    if source.chars().count() > 1_024 || target.chars().count() > 1_024 {
        return Err("A branch name is limited to 1,024 characters.".into());
    }
    if source.eq_ignore_ascii_case(&target) {
        return Err("The source and target branches must be different.".into());
    }
    let title = title.trim();
    if title.is_empty() {
        return Err("Add a pull-request title.".into());
    }
    if title.chars().count() > 4_000 {
        return Err("The pull-request title is limited to 4,000 characters.".into());
    }
    if description.chars().count() > 100_000 {
        return Err("The pull-request description is limited to 100,000 characters.".into());
    }
    Ok(())
}

/// Read the repository's pull-request template with the form's one bounded background read.
/// Missing, binary and oversized candidates are skipped; the first existing text file wins and is
/// capped at [`PR_TEMPLATE_MAX_CHARS`]. A read failure is never surfaced: creation must still work.
fn read_pr_create_template(
    backend: &Backend,
    org_url: &str,
    project: &str,
    repository: &str,
    reference: &str,
) -> (Option<String>, Result<Option<String>, String>) {
    for path in PR_TEMPLATE_PATHS {
        let content = match backend.repo_file_content(
            org_url,
            project,
            repository,
            path,
            reference,
            RepoRefKind::Branch,
        ) {
            Ok(content) => content,
            // 404/400 already arrives as `FileContent::missing`; anything else is equally
            // non-fatal, so the next candidate gets its turn.
            Err(_) => continue,
        };
        if content.missing || content.binary || content.too_large {
            continue;
        }
        let Some(text) = content.text else {
            continue;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let capped: String = trimmed.chars().take(PR_TEMPLATE_MAX_CHARS).collect();
        return (Some(path.to_string()), Ok(Some(capped)));
    }
    (None, Ok(None))
}

/// Reviewer management form. Existing reviewer votes are preserved; only the targeted
/// identity is added or removed.
#[derive(Clone, Debug, Default)]
pub struct ReviewerForm {
    pub pr: PullRequest,
    pub query: TextEdit,
    pub results: Vec<IdentityRef>,
    pub lookup_busy: bool,
    pub lookup_error: Option<String>,
    pub action_busy: Option<String>,
    pub action_error: Option<String>,
    pub pending_remove: Option<IdentityRef>,
    pub lookup_request: u64,
    pub change_request: u64,
}

#[derive(Clone, Debug)]
pub enum ReviewerChange {
    Added(IdentityRef),
    Removed { id: String, unique_name: String },
}

/// The inline Jira link search never shows more than this many results.
pub const JIRA_LINK_RESULT_LIMIT: usize = 5;

/// The bounded Jira issue-link autocomplete and explicit title-save state. The search is rendered
/// inline in the linked-issues card; there is no modal form to open or close.
#[derive(Clone, Debug, Default)]
pub struct JiraLinkState {
    pub pr_key: String,
    /// Whether the inline search panel is expanded. The linked list stays visible when closed.
    pub open: bool,
    pub query: TextEdit,
    pub results: Vec<JiraIssue>,
    pub loading: bool,
    pub error: Option<String>,
    pub busy: bool,
    /// The result row currently being linked, so only that row shows the title-save spinner.
    pub busy_key: Option<String>,
    pub search_request: u64,
    pub title_request: u64,
}

/// The create-issue modal. The assignee is always the authenticated Jira user, so it has no
/// assignee field. Components and fix versions come from the read-only project metadata.
#[derive(Clone, Debug)]
pub struct JiraCreateForm {
    pub pr_key: String,
    /// Projects captured from Settings when the form opened; used for the selector.
    pub projects: Vec<String>,
    pub project: String,
    /// The single configured project suggested by the PR or its linked keys, when unambiguous.
    pub matched_project: Option<String>,
    pub issue_type: crate::jira::JiraIssueType,
    pub summary: TextEdit,
    pub description: TextEdit,
    pub components: Vec<String>,
    pub selected_component: Option<String>,
    pub fix_versions: Vec<String>,
    pub selected_fix_version: Option<String>,
    pub epics: Vec<JiraIssue>,
    pub selected_epic: Option<String>,
    pub component_combo: ComboboxState,
    pub fix_version_combo: ComboboxState,
    pub epic_combo: ComboboxState,
    pub metadata_loading: bool,
    pub metadata_error: Option<String>,
    pub metadata_request: u64,
    pub busy: bool,
    pub error: Option<String>,
    pub request: u64,
}

impl JiraCreateForm {
    /// Explain which project the create request will use. Ambiguity is always visible: the form
    /// offers a selector whenever more than one project is configured.
    pub fn project_hint(&self) -> String {
        if self.projects.is_empty() {
            return "Add Jira project keys in Settings before creating issues.".into();
        }
        if self.projects.len() == 1 {
            return format!("{} is the only configured Jira project.", self.project);
        }
        match self.matched_project.as_deref() {
            Some(matched) if matched.eq_ignore_ascii_case(&self.project) => {
                format!("{matched} matches the linked issue project.")
            }
            Some(matched) => {
                format!(
                    "{} is selected; the linked issues use {matched}.",
                    self.project
                )
            }
            None if self
                .projects
                .first()
                .is_some_and(|first| first.eq_ignore_ascii_case(&self.project)) =>
            {
                format!(
                    "{} is the first configured project. Choose another below.",
                    self.project
                )
            }
            None => "Selected project.".into(),
        }
    }
}

/// A short-lived in-memory cache for project components and versions.
#[derive(Clone, Debug)]
struct JiraProjectMetadataCache {
    fetched_at: Instant,
    metadata: JiraProjectMetadata,
}

#[derive(Clone, Debug)]
pub enum JiraTitleAction {
    Linked {
        issue: Box<JiraIssue>,
        keys: Vec<String>,
    },
    Unlinked {
        key: String,
        keys: Vec<String>,
    },
}

enum PrActionRequest {
    Abandon,
    AutoComplete {
        strategy: MergeStrategy,
        delete_source_branch: bool,
    },
    CancelAutoComplete,
    SetDraft {
        draft: bool,
    },
    Edit {
        title: String,
        description: String,
    },
}

/// A parsed PR link resolved against the current workspace. Org/project names come from stored
/// rows so case differences in a pasted URL cannot create a second workspace identity.
#[derive(Clone, Debug)]
struct ResolvedAdoLink {
    org: Org,
    project: Project,
    repository: String,
    id: i64,
}

impl ResolvedAdoLink {
    fn target(&self) -> AdoPrLink {
        AdoPrLink {
            org_name: self.org.name.clone(),
            org_url: self.org.url.clone(),
            project: self.project.name.clone(),
            repository: self.repository.clone(),
            id: self.id,
            web_url: crate::model::pr_web_url(
                &self.org.url,
                &self.project.name,
                &self.repository,
                self.id,
            ),
        }
    }
}

impl OrgForm {
    pub fn reset() -> OrgForm {
        OrgForm {
            input: TextEdit::default(),
            ..OrgForm::default()
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct JiraCacheEntry {
    fetched_at: String,
    issue: JiraIssue,
}

#[derive(Clone, Debug, Default)]
pub struct JiraSettings {
    pub enabled: bool,
    pub base_url: TextEdit,
    pub email: TextEdit,
    pub projects: TextEdit,
    /// Comma-separated Jira component names treated as Platform in the release Jira view.
    pub platform_components: TextEdit,
    pub token: TextEdit,
    pub status: Option<(bool, String)>,
    pub busy: bool,
}

/// Link-routing settings. `enabled` is the persisted user intent; `status` is the last detection
/// result, which can reveal that the router (Finicky on macOS, Browser Tamer on Windows) is no
/// longer in place.
#[derive(Clone, Debug, Default)]
pub struct DeepLinksState {
    pub enabled: bool,
    pub busy: bool,
    /// The user asked to enable routing, but DevBridge is showing the router explanation first.
    pub confirm: bool,
    pub checking: bool,
    /// A Browser Tamer installation is running off the UI thread.
    pub installing: bool,
    pub status: Option<crate::deep_links::DeepLinkStatus>,
    pub notice: Option<(bool, String)>,
    /// The generated config to copy when a user-owned Finicky config needs a manual merge.
    pub snippet: Option<String>,
    /// The browser that should receive everything that is not an Azure DevOps link.
    pub fallback_browser: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct RepoTagState {
    pub tags: Vec<RepoTag>,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct RepoTagCache {
    fetched_at: String,
    tags: Vec<RepoTag>,
}

#[derive(Clone, Debug, Default)]
pub struct BranchState {
    pub branches: Vec<String>,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct BranchCache {
    fetched_at: String,
    branches: Vec<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PolicyCache {
    fetched_at: String,
    policies: Vec<Policy>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct RunLogCache {
    fetched_at: String,
    lines: Vec<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ReleaseListCache {
    fetched_at: String,
    releases: Vec<ReleaseManifest>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ReleaseDetailCache {
    fetched_at: String,
    detail: ReleaseDetail,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ReleaseJiraRefCache {
    fetched_at: String,
    reference: ReleaseJiraReference,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ReleaseJiraGapCache {
    fetched_at: String,
    issues: Vec<ReleaseJiraItem>,
}

#[derive(Clone, Debug, Default)]
pub struct ReleaseListState {
    pub releases: Vec<ReleaseManifest>,
    pub fetched_at: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub jira_references: HashMap<String, ReleaseJiraReference>,
    pub jira_refs_loading: bool,
    pub jira_refs_error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ReleaseJiraGapState {
    pub issues: Vec<ReleaseJiraItem>,
    pub fix_versions: Vec<String>,
    /// The Platform component filter used for the fetch. Cached payloads from a different
    /// component configuration are never mixed with the current view.
    pub components: Vec<String>,
    pub fetched_at: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    /// The search either completed or was skipped for a clear reason.
    pub checked: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ReleaseDetailState {
    pub version: String,
    pub detail: Option<ReleaseDetail>,
    pub fetched_at: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub gap: ReleaseJiraGapState,
}

#[derive(Clone, Debug, Default)]
pub struct PrDetail {
    pub key: String,
    pub policies: Vec<Policy>,
    pub loading: bool,
    pub error: Option<String>,
}

/// Lazy completed-PR history for the inbox. Rows are memory only and grow one bounded page at a
/// time as the list is scrolled; the scope resets the pages when the project/repository selection
/// changes.
#[derive(Clone, Debug, Default)]
pub struct PrInboxHistory {
    pub rows: Vec<PullRequest>,
    pub scope: String,
    pub loading: bool,
    pub error: Option<String>,
    pub exhausted: bool,
    pub capped: bool,
    /// The next page index to request, starting at zero.
    pub page: usize,
}

/// The worker's answer for one completed-PR page: the rows for every selected project at this
/// page index, and whether another page exists within the cap.
#[derive(Clone, Debug, Default)]
pub struct PrInboxHistoryPage {
    pub rows: Vec<PullRequest>,
    pub has_more: bool,
    pub capped: bool,
}

#[derive(Clone, Debug)]
struct PrHistoryTarget {
    org_url: String,
    project: String,
    repos: Vec<String>,
}

impl PrHistoryTarget {
    fn scope(&self) -> String {
        format!("{}|{}|{}", self.org_url, self.project, self.repos.join(","))
    }
}

/// In-memory build-check state for one Dashboard pull-request row. The row stays usable while
/// this loads or fails; `refresh_at` is a poll timestamp, never a render-side deadline.
#[derive(Clone, Debug, Default)]
pub struct DashboardChecks {
    pub policies: Vec<Policy>,
    pub loading: bool,
    pub error: Option<String>,
    /// Next poll time that may refresh this entry. `None` marks a fixture/manual entry that should
    /// not start background work.
    pub refresh_at: Option<f64>,
}

/// A selected diff row in the comment composer. The path comes from the selected file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffLineSelection {
    pub side: CommentSide,
    pub line: u32,
}

/// A one-shot jump from a detail-card comment into the diff. The diff may still be waiting for
/// its file list, so the request is applied when the prefetch lands.
#[derive(Clone, Debug, Default)]
pub struct DiffJump {
    pub path: String,
    pub line: Option<DiffLineSelection>,
}

/// Which content the diff viewer's right pane shows for the selected file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiffContentMode {
    #[default]
    Diff,
    /// The whole file at the PR source (or base) commit, syntax highlighted and bounded.
    File,
}

impl DiffContentMode {
    pub fn as_str(self) -> &'static str {
        match self {
            DiffContentMode::Diff => "diff",
            DiffContentMode::File => "file",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "file" => DiffContentMode::File,
            _ => DiffContentMode::Diff,
        }
    }
}

/// How diff rows and the whole-file view are laid out. Whole file + SideBySide shows Base and
/// Source in one shared scroll; Unified keeps one selected side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiffLayout {
    #[default]
    Unified,
    SideBySide,
}

impl DiffLayout {
    pub fn as_str(self) -> &'static str {
        match self {
            DiffLayout::Unified => "unified",
            DiffLayout::SideBySide => "split",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "split" => DiffLayout::SideBySide,
            _ => DiffLayout::Unified,
        }
    }
}

/// Remembered presentation choices for every newly opened PR diff. They are global, not
/// per-pull-request overrides: only Settings writes them, and reopening a diff seeds a new
/// [`DiffView`] from them. The toolbar controls stay local to the open view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiffDefaults {
    pub content_mode: DiffContentMode,
    pub layout: DiffLayout,
    pub ignore_whitespace: bool,
}

/// Which tree fills the diff viewer's left pane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiffListMode {
    /// Changed files, grouped into collapsible folders.
    #[default]
    Changed,
    /// The repository at the PR source commit, loaded one directory at a time.
    Source,
}

/// The existing thread and comment a reply composer will attach to. The thread id belongs in the
/// request URL and the parent comment id in the body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadReply {
    pub thread_id: i64,
    pub parent_comment_id: i64,
    pub parent_author: Option<String>,
    /// A short excerpt of the parent comment, kept with the draft so the reply has context even
    /// when the thread list is replaced by the composer.
    pub parent_body: Option<String>,
}

/// The explicit comment composer. A draft only exists after the user asks to comment on a line,
/// a file or the pull request; selecting a line never posts anything by itself.
#[derive(Clone, Debug)]
pub struct CommentComposer {
    pub target: ThreadTarget,
    /// Set when this draft is a reply to an existing thread/comment rather than a new thread.
    pub reply: Option<ThreadReply>,
    pub text: TextEdit,
    pub posting: bool,
    pub error: Option<String>,
}

impl CommentComposer {
    pub fn new(target: ThreadTarget) -> CommentComposer {
        CommentComposer {
            target,
            reply: None,
            text: TextEdit::default(),
            posting: false,
            error: None,
        }
    }

    pub fn has_draft(&self) -> bool {
        !self.text.text.trim().is_empty()
    }

    pub fn scope_label(&self) -> String {
        match &self.reply {
            Some(_) => format!("Reply · {}", self.target.reply_label()),
            None => self.target.scope_label(),
        }
    }

    pub fn placeholder(&self) -> String {
        match &self.reply {
            Some(reply) => reply
                .parent_author
                .as_deref()
                .filter(|author| !author.trim().is_empty())
                .map(|author| format!("Reply to {author}"))
                .unwrap_or_else(|| "Write a reply".into()),
            None => self.target.placeholder(),
        }
    }
}

/// The new-thread target that mirrors an existing thread's scope, so path guards and labels keep
/// working while the reply draft is open.
fn thread_reply_target(thread: &PrThread) -> ThreadTarget {
    if let Some(anchor) = thread.anchor() {
        ThreadTarget::Line {
            path: anchor.path,
            side: anchor.side,
            line: anchor.line,
        }
    } else if let Some(path) = thread.path() {
        ThreadTarget::File { path }
    } else {
        ThreadTarget::General
    }
}

/// Capture the thread/comment context a reply needs. The newest visible comment is the parent.
fn thread_reply(thread: &PrThread) -> Option<ThreadReply> {
    if thread.id <= 0 {
        return None;
    }
    let parent = thread.reply_parent()?;
    let body = parent.body();
    Some(ThreadReply {
        thread_id: thread.id,
        parent_comment_id: parent.id,
        parent_author: parent.author.as_ref().map(|_| parent.author_name()),
        parent_body: (!body.is_empty()).then(|| excerpt(body, 160)),
    })
}

fn excerpt(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let excerpt = chars.by_ref().take(limit).collect::<String>();
    if chars.next().is_some() {
        format!("{excerpt}…")
    } else {
        excerpt
    }
}

/// The pull-request detail's comment surface. The diff keeps its own copy for inline placement,
/// but both read the same cache and in-flight request, so opening the diff after the detail does
/// not fetch the same threads twice.
#[derive(Clone, Debug, Default)]
pub struct PrComments {
    pub key: String,
    pub pr: PullRequest,
    pub threads: ThreadIndex,
    pub loading: bool,
    pub error: Option<String>,
    /// An explicit draft from the detail card. Nothing is sent until submit runs.
    pub composer: Option<CommentComposer>,
    pub thread_busy: Option<i64>,
    pub thread_error: Option<(i64, String)>,
}

/// The repository Overview's bounded, read-only README result. It is loaded by an explicit
/// repository action or the poll fallback, never by render. Stale data stays visible while a
/// refresh runs; the open pull-request list is read from the cached snapshot instead.
#[derive(Clone, Debug, Default)]
pub struct RepoOverviewState {
    pub key: String,
    pub request: u64,
    pub loading: bool,
    pub readme: Option<RepoReadme>,
    pub readme_error: Option<String>,
    pub loaded_at: Option<Instant>,
}

impl RepoOverviewState {
    fn fresh(&self, ttl: Duration) -> bool {
        self.loaded_at.is_some_and(|loaded| loaded.elapsed() < ttl)
    }
}

/// The PR commits tab's read-only result. One PR is shown at a time; switching PR replaces it.
#[derive(Clone, Debug, Default)]
pub struct PrCommitsState {
    pub key: String,
    pub pr: PullRequest,
    pub commits: Vec<crate::diff::PrCommit>,
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<String>,
    pub request: u64,
}

/// The PR updates (iteration) tab's read-only result.
#[derive(Clone, Debug, Default)]
pub struct PrUpdatesState {
    pub key: String,
    pub pr: PullRequest,
    pub iterations: Vec<PrIteration>,
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<String>,
    pub request: u64,
}

#[derive(Clone, Debug)]
pub struct CachedThreads {
    pub fetched_at: Instant,
    pub threads: Vec<PrThread>,
}

/// A PR's latest iteration and changed-file list, plus the bounded set of file diffs fetched in
/// the background when the detail opened. Only list/file *reads* are cached; posting a comment
/// always goes through the explicit composer.
#[derive(Clone, Debug)]
pub struct CachedDiffPrefetch {
    pub pr: PullRequest,
    pub fetched_at: Instant,
    pub files: PrDiffFiles,
    /// Candidate paths in the order the worker attempts them. Every path is bounded by
    /// [`DIFF_PREFETCH_ATTEMPTS`], so opening a 1,000-file PR never starts a full crawl.
    pub prefetch_plan: Vec<String>,
    pub diffs: HashMap<String, Arc<FileDiff>>,
}

impl CachedDiffPrefetch {
    fn fresh(&self) -> bool {
        self.fetched_at.elapsed() < DIFF_PREFETCH_TTL
    }

    fn readable_diff(&self, path: &str) -> Option<Arc<FileDiff>> {
        self.diffs
            .get(path)
            .filter(|diff| !diff.binary && !diff.too_large)
            .cloned()
    }

    /// The first fully converted text diff, in the PR's file order. Opening the viewer can show
    /// this immediately; binary and oversized candidates are left in the cache but not selected.
    fn first_readable(&self) -> Option<(String, Arc<FileDiff>)> {
        self.prefetch_plan
            .iter()
            .find_map(|path| self.readable_diff(path).map(|diff| (path.clone(), diff)))
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ViewedFiles {
    iteration_id: i32,
    #[serde(default)]
    files: HashMap<String, String>,
}

/// The pull-request diff workspace. The file list comes from the detail prefetch or a
/// background load; each remaining file's diff is fetched lazily and cached for the lifetime of
/// the open view.
#[derive(Clone, Debug, Default)]
pub struct DiffView {
    pub key: String,
    pub pr: PullRequest,
    pub iteration: Option<PrIteration>,
    pub files: Vec<PrChange>,
    /// Iteration history for the diff scope selector, oldest first.
    pub iterations: Vec<PrIteration>,
    /// The latest/all-changes file list, kept so switching back from a partial update is instant.
    pub all_iteration: Option<PrIteration>,
    pub all_files: Vec<PrChange>,
    /// `None` shows all changes in the latest iteration; `Some(id)` shows only that push.
    pub selected_update: Option<i32>,
    pub update_loading: bool,
    pub update_error: Option<String>,
    pub update_request: u64,
    /// The update scope selectbox is open. Transient.
    pub update_select_open: bool,
    pub loading_files: bool,
    pub error: Option<String>,
    pub filter: TextEdit,
    /// Folders expanded in the changed-file tree. A selection always reveals its ancestors.
    pub expanded_folders: HashSet<String>,
    /// Changes (left) or source at the PR source commit (right).
    pub list_mode: DiffListMode,
    pub selected: Option<String>,
    pub file_loading: bool,
    pub file_error: Option<String>,
    pub file: Option<Arc<FileDiff>>,
    /// Diffs already loaded for this open PR, keyed by path. Shared with the detail prefetch so
    /// switching files clones a pointer, not the converted diff.
    pub file_cache: HashMap<String, Arc<FileDiff>>,
    /// Diff or whole file for the selected changed file.
    pub content_mode: DiffContentMode,
    /// The whole-file side shown in the Unified layout. Split shows both sides. Reset to the
    /// change's default on every selection.
    pub file_side: FileSide,
    /// Whole-file contents for the selected changed file, keyed by side. Cleared when the
    /// selection changes so at most two bounded reads stay in memory.
    pub file_contents: HashMap<FileSide, Arc<FileContent>>,
    /// The side whose whole-file read is in flight. One read at a time; the other side of a
    /// split view waits in `file_content_queued`.
    pub file_content_loading: Option<FileSide>,
    /// The split view's other missing side, queued behind the in-flight read. It shows the same
    /// loading state without starting a second concurrent request.
    pub file_content_queued: Option<FileSide>,
    /// The last whole-file read failure, attached to its side.
    pub file_content_error: Option<(FileSide, String)>,
    /// Lazily created read-only source browser at the PR source commit.
    pub source: Option<RepoExplorerState>,
    /// Comment threads mapped by normalized file path and line.
    pub threads: ThreadIndex,
    pub threads_loading: bool,
    pub threads_error: Option<String>,
    /// The thread whose status update is in flight. One explicit mutation at a time keeps the
    /// spinner and the failure message attached to a stable thread.
    pub thread_busy: Option<i64>,
    /// The last status-update failure, shown on its thread card until a retry or refresh.
    pub thread_error: Option<(i64, String)>,
    /// The line the user last selected, highlighted in the diff.
    pub selected_line: Option<DiffLineSelection>,
    /// An explicit draft. Nothing is sent until [`State::submit_diff_comment`] runs.
    pub composer: Option<CommentComposer>,
    /// Paths marked viewed for this pull request. App-local only; never sent to Azure DevOps.
    pub viewed: HashSet<String>,
    /// Inline line threads are capped per file so a heavily reviewed file does not become an
    /// unbounded wall. "Show all" expands them for this file/selection.
    pub show_all_inline_threads: bool,
    /// Hide inline comment cards and their gutter counts in the diff workspace. The toggle is
    /// per open diff view and does not discard threads or drafts.
    pub comments_hidden: bool,
    /// Inline threads collapsed to their header by the user. Unlike `comments_hidden`, this is
    /// per thread and keeps the header visible so the comment remains discoverable.
    pub collapsed_threads: HashSet<i64>,
    /// Compact layouts make the changed-file tree the primary pane instead of squeezing two
    /// columns into the window. Wide layouts always show the tree and ignore this flag.
    pub files_open: bool,
    /// Folders the user explicitly collapsed in Source mode. Automatic expansion never reopens
    /// these for the session; a manual expand removes the path again.
    pub source_user_collapsed: HashSet<String>,
    /// Automatic Source-mode folder expansions used so far.
    pub source_auto_expanded: usize,
    /// The automatic expansion pass hit a depth, folder or entry budget.
    pub source_auto_stopped: bool,
    /// A detail-card comment jump waiting for the changed-file list to load.
    pub pending_jump: Option<DiffJump>,
    /// Unified or side-by-side code layout.
    pub diff_layout: DiffLayout,
    /// In-file find for the selected changed file's diff or whole-file preview.
    pub find: FindState,
    /// The side-by-side diff or whole-file pane the reader last worked in. Cmd/Ctrl+A selects
    /// the whole flow, but copying stays in this pane instead of mixing old and new lines.
    pub split_copy_side: Option<CommentSide>,
    /// Hide whitespace-only removed/added pairs in the presentation.
    pub ignore_whitespace: bool,
    /// Bumped whenever the file list or folder expansion changes.
    pub(crate) tree_revision: u64,
    pub(crate) tree_builds: std::cell::Cell<u64>,
    pub(crate) changed_tree_cache: RefCell<Option<ChangedTreeCache>>,
}

#[derive(Clone, Debug)]
pub(crate) struct ChangedTreeCache {
    revision: u64,
    filter: String,
    tree: ChangedTree,
}

impl DiffView {
    /// Changed files that match the filter, in Azure DevOps order (paths are sorted when the
    /// list is fetched).
    pub fn visible_files(&self) -> Vec<&PrChange> {
        let query = self.filter.text.trim().to_ascii_lowercase();
        self.files
            .iter()
            .filter(|change| change.matches_filter(&query))
            .collect()
    }

    /// The collapsible changed-file tree for the current filter and expansion set. The result is
    /// memoized by a revision bumped on folder/file-list changes and by the filter text, so
    /// rendering a 100+ file PR does not rebuild the tree every frame.
    pub fn changed_tree(&self) -> Ref<'_, ChangedTree> {
        let filter = self.filter.text.trim();
        {
            let mut cache = self.changed_tree_cache.borrow_mut();
            let stale = cache.as_ref().is_none_or(|cached| {
                cached.revision != self.tree_revision || cached.filter != filter
            });
            if stale {
                self.tree_builds
                    .set(self.tree_builds.get().saturating_add(1));
                *cache = Some(ChangedTreeCache {
                    revision: self.tree_revision,
                    filter: filter.to_string(),
                    tree: changed_file_tree(
                        &self.files,
                        &self.expanded_folders,
                        filter,
                        MAX_CHANGED_TREE_ROWS,
                    ),
                });
            }
        }
        Ref::map(self.changed_tree_cache.borrow(), |cache| {
            &cache.as_ref().expect("changed tree cache just filled").tree
        })
    }

    #[cfg(test)]
    pub fn tree_build_count(&self) -> u64 {
        self.tree_builds.get()
    }

    /// Toggle a folder in the changed-file tree. Returns whether it is now expanded.
    pub fn toggle_folder(&mut self, path: &str) -> bool {
        let path = normalize_item_path(path);
        self.tree_revision = self.tree_revision.wrapping_add(1);
        if self.expanded_folders.remove(&path) {
            false
        } else {
            self.expanded_folders.insert(path);
            true
        }
    }

    /// Expand every ancestor folder of a changed file so the selected row is visible.
    pub fn reveal_path(&mut self, path: &str) {
        let display = path.trim().trim_start_matches('/');
        let segments: Vec<&str> = display.split('/').filter(|part| !part.is_empty()).collect();
        if segments.len() < 2 {
            return;
        }
        let mut folder = String::new();
        for segment in &segments[..segments.len() - 1] {
            folder.push('/');
            folder.push_str(segment);
            if self.expanded_folders.insert(folder.clone()) {
                self.tree_revision = self.tree_revision.wrapping_add(1);
            }
        }
    }

    pub fn content(&self) -> Option<&Arc<FileContent>> {
        self.file_contents.get(&self.file_side)
    }

    pub fn content_for(&self, side: FileSide) -> Option<&Arc<FileContent>> {
        self.file_contents.get(&side)
    }

    /// The layout the code pane actually renders. Added and deleted files have only one side, so
    /// they stay unified even when the remembered/selected layout is Split. The layout choice is
    /// never rewritten here, so selecting a modified file afterwards keeps Split.
    pub fn effective_layout(&self) -> DiffLayout {
        if self
            .selected_change()
            .is_some_and(|change| !change.split_available())
        {
            DiffLayout::Unified
        } else {
            self.diff_layout
        }
    }

    /// The whole-file view is showing Base and Source together. One-sided changes always render
    /// the unified single-side body, even when the layout choice is Split.
    pub fn whole_file_split(&self) -> bool {
        self.content_mode == DiffContentMode::File
            && self.effective_layout() == DiffLayout::SideBySide
    }

    /// Whole-file sides the current content mode and layout show, in load order. Unified keeps
    /// the selected side; split needs both, starting with the side the reader was already on.
    pub fn whole_file_sides(&self) -> Vec<FileSide> {
        if !self.whole_file_split() {
            return vec![self.file_side];
        }
        if self.file_side == FileSide::Base {
            vec![FileSide::Base, FileSide::Source]
        } else {
            vec![FileSide::Source, FileSide::Base]
        }
    }

    /// A side counts as loading while it is in flight or queued behind the current bounded read.
    pub fn is_file_content_loading(&self, side: FileSide) -> bool {
        self.file_content_loading == Some(side) || self.file_content_queued == Some(side)
    }

    pub fn file_content_error(&self, side: FileSide) -> Option<&str> {
        self.file_content_error
            .as_ref()
            .filter(|(failed, _)| *failed == side)
            .map(|(_, error)| error.as_str())
    }

    /// A changed file at this source path, when the source tree row is also in the PR.
    pub fn change_for_source_path(&self, path: &str) -> Option<&PrChange> {
        let path = path.trim().trim_start_matches('/');
        self.files
            .iter()
            .find(|change| !change.is_folder && change.display_path() == path)
    }

    pub fn short_source_commit(&self) -> Option<&str> {
        self.iteration.as_ref().map(|iteration| {
            let commit = iteration.source_commit.trim();
            &commit[..commit.len().min(8)]
        })
    }

    /// Clear every whole-file result for the previous selection. Called when the user selects a
    /// different changed file; the diff cache is separate and intentionally retained.
    pub fn reset_file_content(&mut self, default_side: FileSide) {
        self.file_contents.clear();
        self.file_content_loading = None;
        self.file_content_queued = None;
        self.file_content_error = None;
        self.file_side = default_side;
    }

    /// Matches for the content the viewer is currently showing. This is recomputed from the
    /// already loaded, capped content, so switching layouts or modes can never leave a stale hit
    /// list behind. Hunk headers are not searchable; whole-file hits are keyed by the rendered
    /// zero-based preview line.
    pub fn find_hits(&self) -> FindHits {
        if !self.find.open || !self.find.has_query() {
            return FindHits::default();
        }
        let query = self.find.query.text.as_str();
        match self.content_mode {
            DiffContentMode::Diff => {
                let Some(diff) = self.file.as_deref() else {
                    return FindHits::default();
                };
                let ignored;
                let lines = if self.ignore_whitespace {
                    ignored = crate::diff::ignore_whitespace_lines(&diff.lines);
                    ignored.as_slice()
                } else {
                    diff.lines.as_slice()
                };
                let hits = crate::find::find_in_lines(
                    lines
                        .iter()
                        .enumerate()
                        .filter(|(_, line)| line.kind != crate::diff::DiffLineKind::Hunk)
                        .map(|(index, line)| (0u8, index, line.text.as_str())),
                    query,
                );
                FindHits {
                    hits,
                    rows: lines.len(),
                }
            }
            DiffContentMode::File if self.whole_file_split() => {
                let mut parts = Vec::new();
                for (part, side) in [(0u8, FileSide::Base), (1u8, FileSide::Source)] {
                    if let Some(text) = self
                        .content_for(side)
                        .and_then(|content| content.text.as_deref())
                    {
                        parts.push((part, text));
                    }
                }
                crate::find::find_in_text_parts(parts, query)
            }
            DiffContentMode::File => {
                let Some(text) = self.content().and_then(|content| content.text.as_deref()) else {
                    return FindHits::default();
                };
                crate::find::find_in_text(text, query)
            }
        }
    }

    /// Re-select the active match after the rendered content changes under an open find bar.
    pub fn sync_find(&mut self) {
        if !self.find.open {
            return;
        }
        let hits = self.find_hits();
        self.find.sync(&hits.hits, hits.rows);
    }

    pub fn selected_change(&self) -> Option<&PrChange> {
        let path = self.selected.as_deref()?;
        self.files.iter().find(|change| change.path == path)
    }

    pub fn total_files(&self) -> usize {
        self.files.len()
    }

    /// Whether changed-file navigation can move in `direction` in the current filtered list.
    pub fn diff_file_step_enabled(&self, direction: isize) -> bool {
        let files = self.visible_files();
        if files.is_empty() {
            return false;
        }
        let Some(index) = self
            .selected
            .as_deref()
            .and_then(|path| files.iter().position(|change| change.path == path))
        else {
            return true;
        };
        if direction < 0 {
            index > 0
        } else {
            index + 1 < files.len()
        }
    }

    /// All threads attached to a file, including file-level threads.
    pub fn file_threads(&self, path: &str) -> &[PrThread] {
        self.threads.file_threads(path)
    }

    pub fn file_comment_count(&self, path: &str) -> usize {
        self.threads.file_count(path)
    }

    #[cfg(test)]
    pub fn general_threads(&self) -> &[PrThread] {
        self.threads.general()
    }

    /// Find a thread by id across general, file-level and line threads.
    pub fn thread(&self, thread_id: i64) -> Option<&PrThread> {
        self.threads.thread(thread_id)
    }

    pub fn comment_count(&self) -> usize {
        self.threads.total()
    }

    pub fn is_viewed(&self, path: &str) -> bool {
        if self.viewed.contains(path) {
            return true;
        }
        let trimmed = path.trim().trim_start_matches('/');
        self.viewed.contains(trimmed)
    }

    /// Count only paths that still exist in this iteration.
    pub fn viewed_count(&self) -> usize {
        self.files
            .iter()
            .filter(|change| self.is_viewed(&change.path))
            .count()
    }

    pub fn set_viewed(&mut self, path: &str, viewed: bool) {
        let Some(path) = normalize_path(path) else {
            return;
        };
        if viewed {
            self.viewed.insert(path);
        } else {
            self.viewed.remove(&path);
        }
    }

    pub fn mark_all_viewed(&mut self) {
        self.viewed = self
            .files
            .iter()
            .filter_map(|change| normalize_path(&change.path))
            .collect();
    }

    pub fn reset_viewed(&mut self) {
        self.viewed.clear();
    }
}

#[derive(Clone, Debug, Default)]
pub struct RunLog {
    pub record: String,
    /// The complete, unfiltered log. Search never mutates it, so clearing the query restores
    /// every line without another request.
    pub lines: Vec<String>,
    pub loading: bool,
    pub error: Option<String>,
    /// True when the app picked this log (for example, the failed task). A user's pick wins and
    /// is never replaced by a later automatic selection.
    pub auto_selected: bool,
    /// Local case-insensitive search over [`Self::lines`]. This is a plain `TextEdit`, not a
    /// request; it is filtered by [`State::apply_run_log_filter`] on the edit action.
    pub query: TextEdit,
    /// Cached filtered text for the current query, so render does not rescan the log.
    visible: String,
    matched: usize,
}

impl RunLog {
    pub fn new(
        record: String,
        lines: Vec<String>,
        loading: bool,
        error: Option<String>,
        auto_selected: bool,
    ) -> RunLog {
        let mut log = RunLog {
            record,
            lines,
            loading,
            error,
            auto_selected,
            ..RunLog::default()
        };
        log.refilter();
        log
    }

    /// The already filtered log text for `run-log-text`.
    pub fn visible_text(&self) -> &str {
        &self.visible
    }

    /// Matching lines; equals all lines while the query is empty.
    pub fn matched_lines(&self) -> usize {
        self.matched
    }

    pub fn total_lines(&self) -> usize {
        self.lines.len()
    }

    pub fn searching(&self) -> bool {
        !self.query.text.trim().is_empty()
    }

    fn refilter(&mut self) {
        let query = self.query.text.trim();
        if query.is_empty() {
            self.visible = self.lines.join("\n");
            self.matched = self.lines.len();
            return;
        }
        let query = query.to_lowercase();
        let matching: Vec<&str> = self
            .lines
            .iter()
            .filter(|line| line.to_lowercase().contains(&query))
            .map(String::as_str)
            .collect();
        self.matched = matching.len();
        self.visible = matching.join("\n");
    }
}

#[derive(Clone, Debug, Default)]
pub struct RunView {
    pub key: String,
    pub detail: Option<RunDetail>,
    pub loading: bool,
    pub error: Option<String>,
    pub log: Option<RunLog>,
}

impl RunView {
    /// Whether the viewed run is still queued, running or cancelling.
    pub fn active(&self) -> bool {
        self.detail
            .as_ref()
            .is_some_and(|detail| detail.run.running())
    }
}

/// One runtime parameter declared by a YAML pipeline. Parsed values are display-only until the
/// user explicitly queues a run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PipelineParameter {
    pub name: String,
    pub display_name: Option<String>,
    pub kind: String,
    pub default: Option<String>,
    pub values: Vec<String>,
    pub help: Option<String>,
}

impl PipelineParameter {
    pub fn label(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Clone, Debug)]
pub struct TriggerParameter {
    pub definition: PipelineParameter,
    pub value: TextEdit,
}

impl TriggerParameter {
    fn new(definition: PipelineParameter) -> TriggerParameter {
        let value = definition.default.clone().unwrap_or_default();
        TriggerParameter {
            definition,
            value: TextEdit::new(value),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TriggerForm {
    pub org_url: String,
    pub org_name: String,
    pub project: String,
    pub pipeline_id: i64,
    pub pipeline_name: String,
    /// Repository whose branches the picker should suggest, when it is known.
    pub repo: String,
    pub branch: TextEdit,
    /// Free-form additional parameters for definitions whose YAML is unavailable.
    pub parameters: TextEdit,
    /// Runtime parameters parsed from the pipeline's YAML definition.
    pub parameter_fields: Vec<TriggerParameter>,
    pub parameters_loading: bool,
    pub parameters_error: Option<String>,
    pub error: Option<String>,
    pub running: bool,
}

#[derive(Clone, Debug)]
pub struct RefreshJob {
    pub org: Org,
    pub project: Project,
}

pub enum Msg {
    Environment {
        seq: u64,
        method: AuthMethod,
        env: Environment,
    },
    PatSaved {
        status: Result<String, String>,
        user: Option<Me>,
    },
    PatCleared(Result<(), String>),
    ProjectsForOrg {
        org: Org,
        result: Result<Vec<Project>, String>,
    },
    SetupRepos {
        seq: u64,
        org: Org,
        result: Result<Vec<(String, Vec<Repo>)>, String>,
    },
    Snapshot(Box<Snapshot>),
    RunsRefreshed {
        key: String,
        result: Result<Vec<PipelineRun>, String>,
    },
    RunQueued {
        result: Result<PipelineRun, String>,
    },
    PipelineParameters {
        org_url: String,
        project: String,
        pipeline_id: i64,
        result: Result<String, String>,
    },
    Cancelled {
        key: String,
        result: Result<(), String>,
    },
    RunDetail {
        key: String,
        result: Result<RunDetail, String>,
    },
    RunLog {
        record: String,
        cache_key: String,
        result: Result<Vec<String>, String>,
    },
    Policies {
        key: String,
        cache_key: String,
        result: Result<Vec<Policy>, String>,
        quiet: bool,
    },
    PrInboxHistoryPage {
        scope: String,
        page: usize,
        result: Result<PrInboxHistoryPage, String>,
    },
    PolicyRerun {
        key: String,
        evaluation_id: String,
        result: Result<(), String>,
    },
    DiffPrefetch {
        key: String,
        request: u64,
        result: Result<PrDiffFiles, String>,
    },
    DiffPrefetchFile {
        key: String,
        request: u64,
        path: String,
        result: Result<FileDiff, String>,
    },
    DiffPrefetchDone {
        key: String,
        request: u64,
    },
    DiffUpdateFiles {
        key: String,
        request: u64,
        update: i32,
        result: Result<Vec<PrChange>, String>,
    },
    DiffFile {
        key: String,
        path: String,
        result: Result<FileDiff, String>,
    },
    DiffFileContent {
        key: String,
        path: String,
        side: FileSide,
        result: Result<FileContent, String>,
    },
    DiffSourceTree {
        key: String,
        generation: u64,
        dir: String,
        result: Result<RepoTreePage, String>,
    },
    DiffSourceFile {
        key: String,
        generation: u64,
        path: String,
        result: Result<FileContent, String>,
    },
    PrCommits {
        key: String,
        request: u64,
        result: Result<Vec<PrCommit>, String>,
    },
    PrIterations {
        key: String,
        request: u64,
        result: Result<Vec<PrIteration>, String>,
    },
    PrActionDone {
        key: String,
        request: u64,
        outcome: PrActionOutcome,
        result: Result<PullRequest, String>,
    },
    PrCreated {
        request: u64,
        result: Result<PullRequest, String>,
    },
    /// Answer to the New pull request form's inline reviewer search. The request number keeps an
    /// older lookup from replacing the newest results.
    PrCreateReviewerLookup {
        request: u64,
        result: Result<Vec<IdentityRef>, String>,
    },
    /// Answer to the one bounded template read the New pull request form starts when it opens.
    /// `path` is the candidate that produced the text, used only for the quiet hint.
    PrCreateTemplate {
        request: u64,
        path: Option<String>,
        result: Result<Option<String>, String>,
    },
    ReviewerLookup {
        key: String,
        request: u64,
        result: Result<Vec<IdentityRef>, String>,
    },
    ReviewerChanged {
        key: String,
        request: u64,
        change: ReviewerChange,
        result: Result<(), String>,
    },
    JiraLinkSearch {
        key: String,
        request: u64,
        query: String,
        result: Result<Vec<JiraIssue>, String>,
    },
    JiraTitleSaved {
        key: String,
        request: u64,
        action: Box<JiraTitleAction>,
        result: Box<Result<PullRequest, String>>,
    },
    /// Result of an explicit create action. `issue` is present when Jira accepted the POST, even
    /// if the follow-up PR-title write failed.
    JiraCreated {
        key: String,
        request: u64,
        issue: Option<Box<JiraIssue>>,
        user: Option<Box<JiraUser>>,
        links: Vec<String>,
        result: Box<Result<PullRequest, String>>,
    },
    JiraCreateMetadata {
        project: String,
        request: u64,
        result: Result<JiraProjectMetadata, String>,
    },
    Threads {
        key: String,
        request: u64,
        result: Result<Vec<PrThread>, String>,
    },
    CommentPosted {
        key: String,
        result: Result<(), String>,
    },
    ThreadStatusUpdated {
        key: String,
        thread_id: i64,
        status: ThreadStatus,
        result: Result<(), String>,
    },
    Voted {
        key: String,
        vote: i32,
        result: Result<(), String>,
    },
    JiraToken(Result<Option<String>, String>),
    JiraSaved {
        status: Result<String, String>,
        token: Option<String>,
        user: Option<JiraUser>,
    },
    JiraIssue {
        key: String,
        result: Result<Option<JiraIssue>, String>,
    },
    RepoTags {
        key: String,
        result: Result<Vec<RepoTag>, String>,
    },
    RepoBranches {
        key: String,
        result: Result<Vec<String>, String>,
    },
    RepoOverview {
        key: String,
        request: u64,
        readme: Result<Option<RepoReadme>, String>,
    },
    RepoExplorerTree {
        repo_key: String,
        generation: u64,
        dir: String,
        result: Result<RepoTreePage, String>,
    },
    RepoExplorerFile {
        repo_key: String,
        generation: u64,
        path: String,
        result: Result<FileContent, String>,
    },
    RepoCommits {
        repo_key: String,
        request: u64,
        skip: usize,
        result: Result<Vec<RepoCommit>, String>,
    },
    RepoCommitDetail {
        repo_key: String,
        commit_id: String,
        request: u64,
        result: Result<(RepoCommit, Vec<RepoCommitChange>, bool), String>,
    },
    RepoCommitFile {
        repo_key: String,
        commit_id: String,
        request: u64,
        path: String,
        result: Result<FileContent, String>,
    },
    RepoBranchStats {
        repo_key: String,
        request: u64,
        branch: String,
        result: Result<BranchStats, String>,
    },
    Releases(Result<Vec<ReleaseManifest>, String>),
    ReleaseTrackerChecked(Result<usize, String>),
    ReleaseDetail {
        version: String,
        result: Result<ReleaseDetail, String>,
    },
    ReleaseJiraRefs(Result<Vec<ReleaseJiraReference>, String>),
    ReleaseJiraGap {
        version: String,
        fix_versions: Vec<String>,
        components: Vec<String>,
        result: Result<Vec<ReleaseJiraItem>, String>,
    },
    AdoLink {
        request: u64,
        result: Result<PullRequest, String>,
    },
    DeepLinkStatus(crate::deep_links::DeepLinkStatus),
    DeepLinkSetup(Result<crate::deep_links::SetupOutcome, String>),
    DeepLinkDisabled(Result<(), String>),
    BrowserTamerInstall(Result<(), String>),
    PrCompleted {
        key: String,
        org_url: String,
        project: String,
        result: Result<(), String>,
    },
    PrRefreshed {
        key: String,
        result: Result<PullRequest, String>,
    },
    UpdateChecked {
        manual: bool,
        result: Result<Release, String>,
    },
    UpdateDownloaded(Result<StagedUpdate, String>),
}

#[derive(Default)]
pub struct Shared {
    inbox: Mutex<Vec<Msg>>,
    waker: Mutex<Option<Waker>>,
}

impl Shared {
    pub fn post(&self, msg: Msg) {
        if let Ok(mut inbox) = self.inbox.lock() {
            inbox.push(msg);
        }
        let waker = self.waker.lock().ok().and_then(|w| w.clone());
        if let Some(wake) = waker {
            wake();
        }
    }

    pub fn set_waker(&self, waker: Waker) {
        if let Ok(mut slot) = self.waker.lock() {
            *slot = Some(waker);
        }
    }

    pub(crate) fn drain(&self) -> Vec<Msg> {
        self.inbox
            .lock()
            .map(|mut inbox| std::mem::take(&mut *inbox))
            .unwrap_or_default()
    }
}

/// A sidebar drag in flight. The pointer target is tracked from captured row rectangles so the
/// drop works even while the pointer is captured by the grip that started the gesture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SidebarDrag {
    Project {
        key: String,
        over: Option<String>,
        after: bool,
    },
    Repo {
        project: String,
        name: String,
        over: Option<String>,
        after: bool,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RepoPrSplitDrag {
    pub start_x: f32,
    pub start_width: f32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SidebarSplitDrag {
    pub start_x: f32,
    pub start_width: f32,
}

/// The row whose `⋯` menu is open. The project or repository is captured so the popover keeps
/// its labels while the row scrolls or a refresh replaces the snapshot behind it.
#[derive(Clone, Debug)]
pub enum SidebarMenu {
    Project(Project),
    Repo(Repo),
}

/// One project group in the filtered sidebar tree. `repos` is already limited to repositories
/// selected for sync and matching the current text filter and Pinned facet.
pub struct SidebarProjectView<'a> {
    pub project: &'a Project,
    pub repos: Vec<&'a Repo>,
    pub collapsed: bool,
}

/// The update surface's coarse lifecycle. `Available` holds release notes that have not been
/// downloaded; `Ready` holds a verified, staged build that the one-click flow installs from
/// `poll`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    Available,
    Downloading,
    Ready,
    Error,
    UpToDate,
}

impl UpdatePhase {
    /// A check or download is in flight; a second request would duplicate work.
    pub fn busy(self) -> bool {
        matches!(self, UpdatePhase::Checking | UpdatePhase::Downloading)
    }
}

/// Everything the update prompt and Settings → About read. The release notes, error text and
/// timestamps are display-only; all network/process work lives on `Shared` worker threads.
pub struct UpdateState {
    pub phase: UpdatePhase,
    pub release: Option<Release>,
    pub staged: Option<StagedUpdate>,
    /// The helper that will replace the app after this process exits. Present only after the
    /// explicit install action started it.
    pub installer: Option<updater::Installer>,
    pub modal_open: bool,
    /// The explicit one-click update asked to install as soon as the verified build is staged.
    /// `poll` consumes this flag so installation never starts from a render path.
    pub install_when_ready: bool,
    /// Whether the in-flight or last completed check was requested from Settings.
    pub manual: bool,
    pub error: Option<String>,
    pub skipped_version: Option<String>,
    pub last_checked: Option<String>,
    pub auto_check: bool,
    /// The next automatic check, armed from `poll`. Tests and headless runs never arm it.
    next_auto_check: Option<f64>,
}

impl Default for UpdateState {
    fn default() -> Self {
        UpdateState {
            phase: UpdatePhase::Idle,
            release: None,
            staged: None,
            installer: None,
            modal_open: false,
            install_when_ready: false,
            manual: false,
            error: None,
            skipped_version: None,
            last_checked: None,
            auto_check: true,
            next_auto_check: None,
        }
    }
}

pub struct State {
    pub screen: Screen,
    pub env: Environment,
    pub env_loading: bool,
    pub env_checked: bool,
    pub env_probe_started: bool,
    /// Monotonic token for environment probes. A result from a superseded probe or a different
    /// auth method must never be applied, so PAT onboarding never flashes a CLI status.
    pub env_probe_seq: u64,
    pub auth_method: AuthMethod,
    /// Draft PAT input. The saved token lives only in the OS credential store and the shared
    /// auth cache; this field is cleared after a successful save.
    pub pat: TextEdit,
    pub pat_busy: bool,
    pub pat_saved: bool,
    pub pat_status: Option<(bool, String)>,
    /// Whether the one-time post-onboarding welcome has already been shown.
    pub welcome_seen: bool,
    /// The one-time welcome modal shown after the repository step. It is never persisted.
    pub setup_welcome: WelcomeState,
    /// Whether the one-time Dashboard tips have already been shown.
    pub setup_tips_seen: bool,
    /// The onboarding tips card shown on the Dashboard after the welcome closes. It is a
    /// read-only hint; it never fetches and is dismissed locally.
    pub show_setup_tips: bool,
    pub backend: Option<Backend>,
    pub orgs: Vec<Org>,
    pub projects: Vec<Project>,
    pub selected: HashSet<String>,
    pub snapshots: HashMap<String, Snapshot>,
    /// Per-pull-request read state keyed by `PullRequest::key()`. SQLite is the source of
    /// truth; this map mirrors it for rendering and fingerprint comparisons.
    pub pr_seen: HashMap<String, PrSeen>,
    pub favorites: Vec<Favorite>,
    pub recents: Vec<Recent>,
    pub theme: ThemeChoice,
    pub scheme_applied: bool,
    pub sync: SyncState,
    pub shared: Arc<Shared>,
    pub refresh_tx: Option<Sender<RefreshJob>>,
    pub db: Store,
    pub search: TextEdit,
    /// Command palette state is transient: it is never written to `ui_session`.
    pub palette_open: bool,
    pub palette: TextEdit,
    pub palette_index: usize,
    pub scope_org: Option<String>,
    pub scope_project: Option<String>,
    pub expanded_orgs: HashSet<String>,
    pub pr_view: PrView,
    /// Ordering for the global inbox rows. Transient, like the sort control it backs.
    pub pr_sort: PrSort,
    /// Group headers for the global inbox. Project grouping is the default.
    pub pr_group: PrGroup,
    /// Project filter for the global pull-request inbox, as `Project::key()`.
    pub pr_project: Option<String>,
    pub pr_repo: Option<String>,
    pub pr_author: Option<String>,
    /// Restrict the global inbox to app-local followed pull requests. Cleared with the other
    /// filters; it never changes the five predefined views.
    pub pr_followed_only: bool,
    /// Search/open state for the global inbox's filter comboboxes. Transient.
    pub pr_project_filter: ComboboxState,
    pub pr_repo_filter: ComboboxState,
    pub pr_author_filter: ComboboxState,
    pub pr_sort_filter: ComboboxState,
    pub pr_group_filter: ComboboxState,
    /// Named inbox view presets, persisted as one JSON pref.
    pub pr_presets: Vec<PrFilterPreset>,
    /// The inline saved-views popover. Transient.
    pub pr_presets_open: bool,
    /// Draft name for the next saved view. Transient.
    pub pr_preset_name: TextEdit,
    /// The row the list cursor is on. It highlights and receives focus; `selected_pr` is the PR
    /// whose detail owns the page, and only activation (click or Enter) sets that.
    pub pr_cursor: Option<String>,
    /// The row `⋯` menu currently open, if any. Transient.
    pub pr_row_menu: Option<PullRequest>,
    pub selected_pr: Option<String>,
    pub pr_detail: Option<PrDetail>,
    /// Policy checks cached from a previously loaded PR detail, keyed by `PullRequest::key()`.
    /// The inbox reads these for row readiness; it never loads them from render.
    pub pr_checks: HashMap<String, Vec<Policy>>,
    /// App-local follow/watch markers keyed by `PullRequest::key()`. SQLite is the source of
    /// truth; this set mirrors it for rendering and filtering.
    pub followed_prs: HashSet<String>,
    /// Older completed PRs loaded lazily while the inbox is scrolled. Memory only.
    pub pr_inbox_history: PrInboxHistory,
    /// Whether the inbox has been scrolled far enough to arm automatic history loading. The page
    /// filter clears it on edit so typing can never start a fetch.
    pub pr_inbox_scrolled: bool,
    /// Build checks for the Dashboard's visible pull-request rows. Dashboard-owned and memory
    /// only; hydration runs from `poll`, never from render.
    pub dashboard_checks: HashMap<String, DashboardChecks>,
    pub pr_description_open: bool,
    pub jira_detail_open: bool,
    pub selected_repo: Option<String>,
    pub repo_tags: HashMap<String, RepoTagState>,
    pub repo_branches: HashMap<String, BranchState>,
    /// Read-only repository file trees and previews, keyed by `Repo::key()`. Memory only; a
    /// ref switch clears that repository's tree and every cached file.
    pub repo_explorer: HashMap<String, RepoExplorerState>,
    /// Read-only commit history per repository, keyed by `Repo::key()`. Memory only; entering
    /// the mode or an explicit action loads a bounded page.
    pub repo_commits: HashMap<String, RepoCommitsState>,
    /// First-class Branches/Tags mode, keyed by a repository's branch key. Holds the tab, search
    /// and the bounded ahead/behind stats cache; branch names stay in `repo_branches`.
    pub repo_branch_lists: HashMap<String, RepoBranchesState>,
    /// The repository detail's current topbar mode: Overview, Files or Pull requests.
    pub repo_mode: RepoMode,
    /// Bounded read-only Overview data, keyed by `Repo::key()`. Memory only.
    pub repo_overview: HashMap<String, RepoOverviewState>,
    /// The topbar `⋯` repository actions popover. Transient.
    pub repo_actions_menu: bool,
    pub repo_pr_filter: RepoPrFilter,
    pub repo_pr_sort: RepoPrSort,
    pub repo_pr_search: TextEdit,
    /// Persisted width and collapsed state for the repository PR queue.
    pub repo_pr_list_width: f32,
    pub repo_pr_list_collapsed: bool,
    pub(crate) repo_pr_split_drag: Option<RepoPrSplitDrag>,
    pub repo_selection: HashMap<String, HashMap<String, Vec<String>>>,
    pub expanded_projects: HashSet<String>,
    /// Global sidebar project order as `Project::key()` values; unlisted projects sort after it.
    pub sidebar_project_order: Vec<String>,
    /// Sidebar repository order per project key (`org|project`); unlisted repos sort after it.
    pub sidebar_repo_order: HashMap<String, Vec<String>>,
    /// Persisted expanded-sidebar width and collapsed state. The width applies again when the
    /// rail is expanded; collapsing never changes it.
    pub sidebar_width: f32,
    pub sidebar_collapsed: bool,
    pub(crate) sidebar_split_drag: Option<SidebarSplitDrag>,
    /// Sidebar-only collapsed project keys. Workspace uses `expanded_projects` instead.
    pub collapsed_sidebar_projects: HashSet<String>,
    /// Local, transient repository filter for the sidebar. It never changes sync selection or
    /// the workspace scope; clearing it restores the persisted project collapse state.
    pub sidebar_filter: TextEdit,
    /// Show only pinned repositories (and pinned pipelines) in the sidebar tree.
    pub sidebar_pinned_only: bool,
    /// The project or repository `⋯` menu currently open, if any. Transient.
    pub sidebar_menu: Option<SidebarMenu>,
    /// The Workspace sync popover opened from the compact scope row or the collapsed rail.
    pub workspace_menu: bool,
    /// The collapsed rail's repository jump list. Transient.
    pub sidebar_rail_repos: bool,
    pub(crate) sidebar_drag: Option<SidebarDrag>,
    pub(crate) sidebar_project_rects: HashMap<String, [f32; 4]>,
    pub(crate) sidebar_project_header_rects: HashMap<String, [f32; 4]>,
    pub(crate) sidebar_repo_rects: HashMap<String, HashMap<String, [f32; 4]>>,
    pub selected_pipeline: Option<String>,
    /// The run row selected in the Pipelines run list. The definition pane highlights it when it
    /// is among the five most recent runs; opening the run detail is a separate explicit action.
    pub selected_pipeline_run: Option<String>,
    /// Local name filter for the Pipelines overview, separate from the page-wide search.
    pub pipeline_filter: TextEdit,
    /// Project filter for the Pipelines overview, as `Project::key()`. `None` shows every
    /// selected project. This is a filter over the global project set, never the sidebar scope.
    pub pipeline_project: Option<String>,
    /// Folder filter for the Pipelines overview, as a normalized path. `None` shows every folder;
    /// `Some("")` selects pipelines that are not in a folder.
    pub pipeline_folder: Option<String>,
    pub pipeline_status: PipelineStatusFilter,
    /// Pinned/attention facets. They combine with the status facet.
    pub pipeline_mine_only: bool,
    pub pipeline_recent_only: bool,
    /// A saved preset that shows failed or running pipelines regardless of the status facet.
    pub pipeline_problems_only: bool,
    /// Narrow layouts show either the run list or the selected pipeline definition.
    pub pipeline_detail_open: bool,
    /// Collapsed project sections in the Pipelines overview, keyed by `Project::key()`.
    pub collapsed_pipeline_projects: HashSet<String>,
    /// Collapsed folder paths, normalized by [`normalize_pipeline_folder`]. Persisted as a pref.
    pub collapsed_pipeline_folders: HashSet<String>,
    pub run_view: Option<RunView>,
    pub trigger: Option<TriggerForm>,
    pub confirm_cancel: Option<PipelineRun>,
    pub org_form: OrgForm,
    pub setup_step: SetupStep,
    pub setup_repos: Vec<SetupRepoGroup>,
    pub setup_repos_loading: bool,
    pub setup_repos_error: Option<String>,
    /// Monotonic token so a slow onboarding repository read cannot overwrite a newer one.
    pub setup_repos_seq: u64,
    pub link_form: AdoLinkForm,
    /// A validated Azure DevOps link that cannot be navigated because its repository is not
    /// synced. The poll/UI handoff opens it in the browser instead.
    pub pending_external_url: Option<String>,
    /// Explicit complete/merge confirmation, when open.
    pub merge_form: Option<MergeForm>,
    pub confirm_remove_org: Option<Org>,
    pub shortcuts_open: bool,
    pub settings_open: bool,
    pub settings_category: SettingsCategory,
    /// Free-text filter over Settings labels, descriptions and keywords. Transient; cleared
    /// when the modal opens.
    pub settings_search: TextEdit,
    /// Whether the next launch restores the saved screen or lands on the Dashboard.
    pub startup_screen: StartupScreen,
    /// Show New/Updated/Unread markers on pull-request rows. Hiding them never marks PRs read.
    pub show_unread_markers: bool,
    /// Global diff presentation defaults, remembered across PRs and restarts.
    pub diff_defaults: DiffDefaults,
    /// Whether the once-per-install diff-defaults hint has been shown.
    pub diff_defaults_hint_seen: bool,
    /// Public GitHub Releases update check, download and install state.
    pub update: UpdateState,
    /// When the Azure CLI environment was last probed, for the Connections status line.
    pub env_checked_at: Option<String>,
    /// Aggregate cache-table stats, refreshed by the poll loop while the Settings storage card
    /// is visible. Rendering reads this snapshot (the query aggregates the whole cache table).
    pub cache_stats: CacheStats,
    cache_stats_at: Option<f64>,
    pub deep_links: DeepLinksState,
    pub jira: JiraSettings,
    pub jira_token: Option<String>,
    pub jira_token_checked: bool,
    pub jira_user: Option<JiraUser>,
    pub jira_issues: HashMap<String, JiraIssue>,
    pub jira_loading: HashSet<String>,
    pub jira_error: Option<String>,
    /// Explicit app-local Jira links per PR. Presence replaces title/branch detection so a
    /// branch-derived key can be unlinked locally.
    pub jira_links: HashMap<String, Vec<String>>,
    pub jira_link: JiraLinkState,
    pub jira_create: Option<JiraCreateForm>,
    jira_project_metadata: HashMap<String, JiraProjectMetadataCache>,
    jira_create_metadata_seq: u64,
    /// The most recent explicit link/create outcome, shown in the card until the next action.
    pub jira_link_notice: Option<String>,
    /// The linked issue whose inline action row is expanded, if any.
    pub jira_issue_menu: Option<String>,
    pub jira_unlink_busy: Option<String>,
    pub jira_unlink_error: Option<String>,
    jira_link_search_seq: u64,
    jira_link_search_due: Option<f64>,
    jira_title_seq: u64,
    jira_unlink_request: u64,
    /// Explicit save outcome for the release-scoped Jira Platform component filter.
    pub jira_components_status: Option<(bool, String)>,
    pub diff_view: Option<DiffView>,
    /// Review progress remembered per PR after the diff view closes.
    pub diff_stats: HashMap<String, DiffStats>,
    /// Pull-request detail comment surface for the selected PR.
    pub pr_comments: Option<PrComments>,
    /// Automatic Azure DevOps activity threads are hidden in the PR Overview by default.
    pub pr_comments_show_system: bool,
    /// Active tab in the opened pull-request shell.
    pub pr_tab: PrTab,
    /// Lazy, read-only commit and update history for the selected PR.
    pub pr_commits: Option<PrCommitsState>,
    pub pr_updates: Option<PrUpdatesState>,
    pr_commits_seq: u64,
    pr_updates_seq: u64,
    /// Short-lived, in-memory comment-thread cache keyed by the PR diff key.
    pub pr_threads_cache: HashMap<String, CachedThreads>,
    /// Changed files and first readable diffs fetched when a PR detail opens, keyed by PR key.
    pub diff_prefetch_cache: HashMap<String, CachedDiffPrefetch>,
    /// One list/diff prefetch at a time per PR. The value is the request id and PR a late
    /// response must match before it may touch the cache or an open viewer.
    diff_prefetch_in_flight: HashMap<String, (u64, PullRequest)>,
    diff_prefetch_seq: u64,
    /// Thread reads are deduplicated too; a late read never overwrites a newer one.
    pr_threads_in_flight: HashMap<String, u64>,
    pr_threads_seq: u64,
    /// A vote is a network write; one PR may have at most one in flight.
    pub pr_vote_busy: Option<String>,
    /// Failed policy evaluations with a requeue request in flight, keyed by evaluation id.
    pub policy_rerun_busy: HashSet<String>,
    /// The last requeue failure per evaluation, so only the failing row shows it.
    pub policy_rerun_errors: HashMap<String, String>,
    /// A successful requeue waits for every parallel request before refreshing policies once.
    policy_rerun_refresh_pending: bool,
    /// Reject asks for confirmation before the vote request is sent.
    pub confirm_reject: Option<PullRequest>,
    /// The ADO-style pull-request action menu for the selected active PR.
    pub pr_action_menu: Option<PullRequest>,
    /// One explicit PR management action awaiting confirmation or sending.
    pub pr_action: Option<PrActionState>,
    /// The repository's explicit New pull request form, when open.
    pub pr_create: Option<PrCreateForm>,
    /// Reviewer lookup and add/remove surface.
    pub pr_reviewers_form: Option<ReviewerForm>,
    pr_action_seq: u64,
    pr_create_seq: u64,
    pr_create_reviewer_seq: u64,
    pr_create_template_seq: u64,
    repo_overview_seq: u64,
    pr_reviewer_lookup_seq: u64,
    pr_reviewer_change_seq: u64,
    /// The URL currently in the Settings text field.
    pub release_tracker_url: TextEdit,
    /// The saved, normalized URL used for requests.
    pub release_tracker_base: String,
    pub release_tracker_status: Option<(bool, String)>,
    /// An explicit "Test connection" read is in flight.
    pub release_tracker_checking: bool,
    /// When the saved URL last answered a read-only test.
    pub release_tracker_verified_at: Option<String>,
    pub releases: ReleaseListState,
    pub selected_release: Option<String>,
    pub release_detail: Option<ReleaseDetailState>,
    pub release_detail_tab: ReleaseDetailTab,
    pub release_service_filter: ReleaseServiceFilter,
    pub release_pr_state_filter: ReleasePrStateFilter,
    pub release_pr_jira_filter: ReleasePrJiraFilter,
    /// Whether the compact Services filter toolbar is expanded.
    pub release_service_filters_expanded: bool,
    /// Show maintenance PRs in the release evidence. In-memory only and hidden by default.
    pub release_show_maintenance_prs: bool,
    pub release_jira_fix_filter: Option<String>,
    pub release_jira_status_filter: Option<String>,
    /// Whether the compact Jira filter toolbar is expanded.
    pub release_jira_filters_expanded: bool,
    /// Service groups the user collapsed in the release detail, keyed by version and service.
    pub collapsed_release_services: HashSet<String>,
    /// Empty service groups the user explicitly expanded. Empty groups start collapsed so the
    /// release detail is not dominated by cards with no evidence.
    pub expanded_release_services: HashSet<String>,
    pub next_release_refresh: Option<f64>,
    pub toast: Option<Toast>,
    pub next_auto_refresh: Option<f64>,
    pub next_run_refresh: Option<f64>,
    /// Next poll for the open PR's queued/running policy checks.
    pub next_running_checks_refresh: Option<f64>,
    /// Next poll for project run lists that contain queued/running runs.
    pub next_running_runs_refresh: Option<f64>,
    /// Background policy/check reads for the open PR, separate from the initial detail load.
    running_checks_in_flight: HashSet<String>,
    /// Background run-list reads keyed by `Snapshot::key`.
    running_runs_in_flight: HashSet<String>,
    pub refresh_interval: f64,
    pub last_poll: f64,
    /// In-memory browser-style navigation history and the cursor into it.
    history: Vec<Location>,
    history_index: usize,
    /// The first item the next layout should focus after a navigation action.
    pending_focus: Option<FocusTarget>,
    /// An explicit row key to focus after an in-place list move (J/K or Alt+↑/↓).
    pending_key_focus: Option<String>,
    /// Bumped for every focus request so the view remounts its focus handoff marker.
    focus_epoch: u64,
    /// A navigation method changed the workspace; the final location is recorded once the
    /// interaction (which may call several methods) settles.
    history_pending: bool,
    /// A screen change is still accepting its scope/selection follow-ups in the same entry.
    history_merge: bool,
    /// The payload currently in the `ui_session` pref, kept to make saves change-driven.
    last_saved_session: Option<UiSession>,
}

/// The backend coordinates a search walk needs after the UI has moved on. It mirrors `Repo`'s
/// request fields so replies from `poll` can start the next folder without resolving the repo.
fn repo_search_target(repo: &crate::model::Repo) -> RepoSearchTarget {
    RepoSearchTarget {
        repo_key: repo.key(),
        org_url: repo.org_url.clone(),
        project: repo.project.clone(),
        repository: repo.name.clone(),
    }
}

/// Load the persisted expanded-sidebar width. Older builds had no key, so the default applies;
/// invalid or out-of-range values clamp to the drag limits instead of leaving a broken shell.
pub(crate) fn load_sidebar_width(db: &Store) -> f32 {
    db.pref(SIDEBAR_WIDTH_PREF)
        .ok()
        .flatten()
        .and_then(|value| value.trim().parse::<f32>().ok())
        .filter(|width| width.is_finite())
        .unwrap_or(SIDEBAR_WIDTH_DEFAULT)
        .clamp(SIDEBAR_WIDTH_MIN, SIDEBAR_WIDTH_MAX)
}

pub(crate) fn load_sidebar_collapsed(db: &Store) -> bool {
    db.pref(SIDEBAR_COLLAPSED_PREF).ok().flatten().as_deref() == Some("1")
}

/// Remembered pull-request diff defaults. Missing or unknown values fall back to Diff, Unified
/// and whitespace visible, matching [`DiffView::default`].
fn load_diff_defaults(db: &Store) -> DiffDefaults {
    DiffDefaults {
        content_mode: db
            .pref(DIFF_CONTENT_MODE_PREF)
            .ok()
            .flatten()
            .map(|value| DiffContentMode::parse(&value))
            .unwrap_or_default(),
        layout: db
            .pref(DIFF_LAYOUT_PREF)
            .ok()
            .flatten()
            .map(|value| DiffLayout::parse(&value))
            .unwrap_or_default(),
        ignore_whitespace: db
            .pref(DIFF_IGNORE_WHITESPACE_PREF)
            .ok()
            .flatten()
            .as_deref()
            == Some("1"),
    }
}

/// Restore update preferences. Automatic checks default on; malformed timestamps are ignored so
/// the next launch can check instead of waiting on an unparseable value.
fn load_update_state(db: &Store) -> UpdateState {
    UpdateState {
        auto_check: db.pref(UPDATE_AUTO_CHECK_PREF).ok().flatten().as_deref() != Some("0"),
        last_checked: db
            .pref(UPDATE_LAST_CHECK_PREF)
            .ok()
            .flatten()
            .filter(|value| crate::model::parse_time(value).is_some()),
        skipped_version: db
            .pref(UPDATE_SKIPPED_VERSION_PREF)
            .ok()
            .flatten()
            .filter(|value| !value.trim().is_empty()),
        ..UpdateState::default()
    }
}

/// Reads one completed-PR page for every selected project. Each project advances at the same
/// page index; a project that returns a short page simply contributes nothing further.
fn load_completed_pr_page(
    backend: &Backend,
    targets: &[PrHistoryTarget],
    page: usize,
) -> Result<PrInboxHistoryPage, String> {
    let skip = page as u32 * PR_HISTORY_PAGE_SIZE;
    let mut rows: Vec<PullRequest> = Vec::new();
    let mut has_more = false;
    for target in targets {
        let page_rows = backend
            .completed_pull_requests(&target.org_url, &target.project, PR_HISTORY_PAGE_SIZE, skip)
            .map_err(|error| error.message())?;
        let full_page = page_rows.len() == PR_HISTORY_PAGE_SIZE as usize;
        has_more |= full_page;
        for pr in page_rows {
            if !target.repos.iter().any(|repo| repo == &pr.repo) {
                continue;
            }
            if rows.iter().any(|existing| existing.key() == pr.key()) {
                continue;
            }
            rows.push(pr);
        }
    }
    let capped = has_more && page + 1 >= PR_HISTORY_MAX_PAGES;
    Ok(PrInboxHistoryPage {
        rows,
        has_more: has_more && !capped,
        capped,
    })
}

impl State {
    pub fn init() -> State {
        let headless = rune::is_headless() || cfg!(test);
        let mut db_error = None;
        let opened = if headless {
            Store::open_in_memory()
        } else {
            Store::open_default()
        };
        let db = match opened {
            Ok(store) => store,
            Err(err) => {
                db_error = Some(err);
                Store::open_in_memory().expect("in-memory SQLite must open")
            }
        };

        let orgs = db.load_orgs().unwrap_or_default();
        let mut projects = Vec::new();
        for org in &orgs {
            let mut rows = db.load_projects(&org.url).unwrap_or_default();
            for project in &mut rows {
                project.org_name = org.name.clone();
            }
            projects.extend(rows);
        }
        let selected: HashSet<String> = projects
            .iter()
            .filter(|p| p.selected)
            .map(Project::key)
            .collect();

        let mut snapshots = HashMap::new();
        for snapshot in db.load_snapshots().unwrap_or_default() {
            snapshots.insert(
                Snapshot::key(&snapshot.org_url, &snapshot.project),
                snapshot,
            );
        }

        let pr_seen: HashMap<String, PrSeen> = db
            .load_pr_seen()
            .unwrap_or_default()
            .into_iter()
            .map(|seen| (seen.key(), seen))
            .collect();

        let favorites = db.favorites().unwrap_or_default();
        let recents = db.recents(40).unwrap_or_default();
        let theme = db
            .pref("theme")
            .ok()
            .flatten()
            .map(|v| ThemeChoice::parse(&v))
            .unwrap_or(ThemeChoice::System);
        let startup_screen = db
            .pref("startup_screen")
            .ok()
            .flatten()
            .map(|value| StartupScreen::parse(&value))
            .unwrap_or(StartupScreen::Restore);
        let show_unread_markers =
            db.pref("show_unread_markers").ok().flatten().as_deref() != Some("0");
        let diff_defaults = load_diff_defaults(&db);
        let diff_defaults_hint_seen =
            db.pref(DIFF_DEFAULTS_HINT_PREF).ok().flatten().as_deref() == Some("1");
        let update = load_update_state(&db);
        let last_synced = db.pref("last_sync").ok().flatten();
        let jira_enabled = db.pref("jira_enabled").ok().flatten().as_deref() == Some("1");
        let jira_url = db.pref("jira_url").ok().flatten().unwrap_or_default();
        let jira_email = db.pref("jira_email").ok().flatten().unwrap_or_default();
        let jira_projects = db.pref("jira_projects").ok().flatten().unwrap_or_default();
        let jira_platform_components = db
            .pref("jira_platform_components")
            .ok()
            .flatten()
            .unwrap_or_else(|| DEFAULT_PLATFORM_COMPONENTS.to_string());
        let deep_links_enabled =
            db.pref("deep_links_enabled").ok().flatten().as_deref() == Some("1");
        let deep_links_fallback = db
            .pref("deep_links_fallback_browser")
            .ok()
            .flatten()
            .filter(|value| !value.trim().is_empty());
        let release_tracker_url = db
            .pref("release_tracker_url")
            .ok()
            .flatten()
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());
        let release_tracker_base = crate::release_tracker::normalize_base_url(&release_tracker_url)
            .unwrap_or_else(|_| DEFAULT_BASE_URL.to_string());
        let repo_selection = db
            .pref("repo_selection")
            .ok()
            .flatten()
            .and_then(|payload| {
                serde_json::from_str::<HashMap<String, HashMap<String, Vec<String>>>>(&payload)
                    .ok()
                    .or_else(|| {
                        serde_json::from_str::<HashMap<String, Vec<String>>>(&payload)
                            .ok()
                            .map(|flat| {
                                let mut nested: HashMap<String, HashMap<String, Vec<String>>> =
                                    HashMap::new();
                                for (key, names) in flat {
                                    if let Some((org, project)) = key.split_once('|') {
                                        nested
                                            .entry(org.to_string())
                                            .or_default()
                                            .insert(project.to_string(), names);
                                    }
                                }
                                nested
                            })
                    })
            })
            .unwrap_or_default();
        let repo_pr_list_width = db
            .pref("repo_pr_list_width")
            .ok()
            .flatten()
            .and_then(|value| value.parse::<f32>().ok())
            .unwrap_or(288.0)
            .clamp(220.0, 400.0);
        let repo_pr_list_collapsed =
            db.pref("repo_pr_list_collapsed").ok().flatten().as_deref() == Some("1");
        let mut sidebar_project_order = db
            .pref(SIDEBAR_PROJECT_ORDER_PREF)
            .ok()
            .flatten()
            .and_then(|payload| serde_json::from_str::<Vec<String>>(&payload).ok())
            .unwrap_or_default();
        let mut seen_projects = HashSet::new();
        sidebar_project_order.retain(|key| !key.is_empty() && seen_projects.insert(key.clone()));
        let mut sidebar_repo_order = db
            .pref(SIDEBAR_REPO_ORDER_PREF)
            .ok()
            .flatten()
            .and_then(|payload| serde_json::from_str::<HashMap<String, Vec<String>>>(&payload).ok())
            .unwrap_or_default();
        for names in sidebar_repo_order.values_mut() {
            let mut seen = HashSet::new();
            names.retain(|name| !name.is_empty() && seen.insert(name.clone()));
        }
        let collapsed_sidebar_projects = db
            .pref(COLLAPSED_SIDEBAR_PROJECTS_PREF)
            .ok()
            .flatten()
            .and_then(|payload| serde_json::from_str::<HashSet<String>>(&payload).ok())
            .unwrap_or_default();
        let sidebar_width = load_sidebar_width(&db);
        let sidebar_collapsed = load_sidebar_collapsed(&db);
        let collapsed_pipeline_folders = db
            .pref(COLLAPSED_PIPELINE_FOLDERS_PREF)
            .ok()
            .flatten()
            .and_then(|payload| serde_json::from_str::<HashSet<String>>(&payload).ok())
            .unwrap_or_default();
        let pipeline_problems_only = db
            .pref(PIPELINE_ONLY_PROBLEMS_PREF)
            .ok()
            .flatten()
            .as_deref()
            == Some("1");
        let saved_session = db
            .pref(SESSION_PREF)
            .ok()
            .flatten()
            .and_then(|payload| serde_json::from_str::<UiSession>(&payload).ok());

        let auth_method = db
            .pref(AUTH_METHOD_PREF)
            .ok()
            .flatten()
            .as_deref()
            .map(AuthMethod::parse)
            .unwrap_or_default();
        crate::az_rest::AuthConfig::shared().configure(auth_method);
        let welcome_seen = db.pref(WELCOME_SEEN_PREF).ok().flatten().as_deref() == Some("1");
        let setup_tips_seen = db.pref(SETUP_TIPS_SEEN_PREF).ok().flatten().as_deref() == Some("1");

        let shared = Arc::new(Shared::default());
        let backend = Backend::detect();
        let refresh_tx = if headless {
            None
        } else {
            let (tx, rx) = mpsc::channel::<RefreshJob>();
            let shared = Arc::clone(&shared);
            let worker_backend = backend.clone();
            thread::Builder::new()
                .name("devbridge-refresh".into())
                .spawn(move || refresh_worker(rx, shared, worker_backend))
                .ok();
            Some(tx)
        };

        let screen = if projects.iter().any(|p| p.selected) {
            Screen::Dashboard
        } else {
            Screen::Setup
        };
        let expanded_orgs = HashSet::new();

        let jira_links = db
            .pref(JIRA_LINKS_PREF)
            .ok()
            .flatten()
            .and_then(|payload| serde_json::from_str::<HashMap<String, Vec<String>>>(&payload).ok())
            .unwrap_or_default();
        let pr_presets = db
            .pref(PR_FILTER_PRESETS_PREF)
            .ok()
            .flatten()
            .map(|payload| parse_pr_filter_presets(&payload))
            .unwrap_or_default();
        let followed_prs: HashSet<String> = db
            .load_followed_prs()
            .unwrap_or_default()
            .into_iter()
            .map(|row| row.key())
            .collect();

        let mut state = State {
            screen,
            env: Environment::default(),
            env_loading: !headless,
            env_checked: false,
            env_probe_started: false,
            env_probe_seq: 0,
            auth_method,
            pat: TextEdit::default(),
            pat_busy: false,
            pat_saved: false,
            pat_status: None,
            welcome_seen,
            setup_welcome: WelcomeState::default(),
            setup_tips_seen,
            show_setup_tips: false,
            backend,
            orgs,
            projects,
            selected,
            snapshots,
            pr_seen,
            favorites,
            recents,
            theme,
            scheme_applied: false,
            sync: SyncState {
                last_synced,
                ..SyncState::default()
            },
            shared,
            refresh_tx,
            db,
            search: TextEdit::default(),
            palette_open: false,
            palette: TextEdit::default(),
            palette_index: 0,
            scope_org: None,
            scope_project: None,
            expanded_orgs,
            pr_view: PrView::Open,
            pr_sort: PrSort::default(),
            pr_group: PrGroup::default(),
            pr_project: None,
            pr_repo: None,
            pr_author: None,
            pr_followed_only: false,
            pr_project_filter: ComboboxState::default(),
            pr_repo_filter: ComboboxState::default(),
            pr_author_filter: ComboboxState::default(),
            pr_sort_filter: ComboboxState::default(),
            pr_group_filter: ComboboxState::default(),
            pr_presets,
            pr_presets_open: false,
            pr_preset_name: TextEdit::default(),
            pr_cursor: None,
            pr_row_menu: None,
            selected_pr: None,
            pr_detail: None,
            pr_checks: HashMap::new(),
            followed_prs,
            pr_inbox_history: PrInboxHistory::default(),
            pr_inbox_scrolled: false,
            dashboard_checks: HashMap::new(),
            pr_description_open: true,
            jira_detail_open: true,
            selected_repo: None,
            repo_tags: HashMap::new(),
            repo_branches: HashMap::new(),
            repo_explorer: HashMap::new(),
            repo_commits: HashMap::new(),
            repo_branch_lists: HashMap::new(),
            repo_mode: RepoMode::Overview,
            repo_overview: HashMap::new(),
            repo_actions_menu: false,
            repo_pr_filter: RepoPrFilter::Open,
            repo_pr_sort: RepoPrSort::Recent,
            repo_pr_search: TextEdit::default(),
            repo_pr_list_width,
            repo_pr_list_collapsed,
            repo_pr_split_drag: None,
            repo_selection,
            expanded_projects: HashSet::new(),
            sidebar_project_order,
            sidebar_repo_order,
            sidebar_width,
            sidebar_collapsed,
            sidebar_split_drag: None,
            collapsed_sidebar_projects,
            sidebar_filter: TextEdit::default(),
            sidebar_pinned_only: false,
            sidebar_menu: None,
            workspace_menu: false,
            sidebar_rail_repos: false,
            sidebar_drag: None,
            sidebar_project_rects: HashMap::new(),
            sidebar_project_header_rects: HashMap::new(),
            sidebar_repo_rects: HashMap::new(),
            selected_pipeline: None,
            selected_pipeline_run: None,
            pipeline_filter: TextEdit::default(),
            pipeline_project: None,
            pipeline_folder: None,
            pipeline_status: PipelineStatusFilter::All,
            pipeline_mine_only: false,
            pipeline_recent_only: false,
            pipeline_problems_only,
            pipeline_detail_open: false,
            collapsed_pipeline_projects: HashSet::new(),
            collapsed_pipeline_folders,
            run_view: None,
            trigger: None,
            confirm_cancel: None,
            org_form: OrgForm::reset(),
            setup_step: SetupStep::SignIn,
            setup_repos: Vec::new(),
            setup_repos_loading: false,
            setup_repos_error: None,
            setup_repos_seq: 0,
            link_form: AdoLinkForm::default(),
            pending_external_url: None,
            merge_form: None,
            confirm_remove_org: None,
            shortcuts_open: false,
            settings_open: false,
            settings_category: SettingsCategory::General,
            settings_search: TextEdit::default(),
            startup_screen,
            show_unread_markers,
            diff_defaults,
            diff_defaults_hint_seen,
            update,
            env_checked_at: None,
            cache_stats: CacheStats::default(),
            cache_stats_at: None,
            deep_links: DeepLinksState {
                enabled: deep_links_enabled,
                fallback_browser: deep_links_fallback,
                ..DeepLinksState::default()
            },
            jira: JiraSettings {
                enabled: jira_enabled,
                base_url: TextEdit::new(jira_url),
                email: TextEdit::new(jira_email),
                projects: TextEdit::new(jira_projects),
                platform_components: TextEdit::new(jira_platform_components),
                ..JiraSettings::default()
            },
            jira_token: None,
            jira_token_checked: false,
            jira_user: None,
            jira_issues: HashMap::new(),
            jira_loading: HashSet::new(),
            jira_error: None,
            jira_links,
            jira_link: JiraLinkState::default(),
            jira_create: None,
            jira_project_metadata: HashMap::new(),
            jira_create_metadata_seq: 0,
            jira_link_notice: None,
            jira_issue_menu: None,
            jira_unlink_busy: None,
            jira_unlink_error: None,
            jira_link_search_seq: 0,
            jira_link_search_due: None,
            jira_title_seq: 0,
            jira_unlink_request: 0,
            jira_components_status: None,
            diff_view: None,
            diff_stats: HashMap::new(),
            pr_comments: None,
            pr_comments_show_system: false,
            pr_tab: PrTab::Overview,
            pr_commits: None,
            pr_updates: None,
            pr_commits_seq: 0,
            pr_updates_seq: 0,
            pr_threads_cache: HashMap::new(),
            diff_prefetch_cache: HashMap::new(),
            diff_prefetch_in_flight: HashMap::new(),
            diff_prefetch_seq: 0,
            pr_threads_in_flight: HashMap::new(),
            pr_threads_seq: 0,
            pr_vote_busy: None,
            policy_rerun_busy: HashSet::new(),
            policy_rerun_errors: HashMap::new(),
            policy_rerun_refresh_pending: false,
            confirm_reject: None,
            pr_action_menu: None,
            pr_action: None,
            pr_create: None,
            pr_reviewers_form: None,
            pr_action_seq: 0,
            pr_create_seq: 0,
            pr_create_reviewer_seq: 0,
            pr_create_template_seq: 0,
            repo_overview_seq: 0,
            pr_reviewer_lookup_seq: 0,
            pr_reviewer_change_seq: 0,
            release_tracker_url: TextEdit::new(release_tracker_url),
            release_tracker_base,
            release_tracker_status: None,
            release_tracker_checking: false,
            release_tracker_verified_at: None,
            releases: ReleaseListState::default(),
            selected_release: None,
            release_detail: None,
            release_detail_tab: ReleaseDetailTab::Services,
            release_service_filter: ReleaseServiceFilter::All,
            release_pr_state_filter: ReleasePrStateFilter::All,
            release_pr_jira_filter: ReleasePrJiraFilter::All,
            release_service_filters_expanded: false,
            release_show_maintenance_prs: false,
            release_jira_fix_filter: None,
            release_jira_status_filter: None,
            release_jira_filters_expanded: false,
            collapsed_release_services: HashSet::new(),
            expanded_release_services: HashSet::new(),
            next_release_refresh: None,
            toast: None,
            next_auto_refresh: None,
            next_run_refresh: None,
            next_running_checks_refresh: None,
            next_running_runs_refresh: None,
            running_checks_in_flight: HashSet::new(),
            running_runs_in_flight: HashSet::new(),
            refresh_interval: 120.0,
            last_poll: 0.0,
            history: Vec::new(),
            history_index: 0,
            pending_focus: None,
            pending_key_focus: None,
            focus_epoch: 0,
            history_pending: false,
            history_merge: false,
            last_saved_session: saved_session.clone(),
        };
        if let Some(error) = db_error {
            state.toast(format!("Local database unavailable: {error}"), true);
        }
        if let Some(session) = saved_session {
            state.restore_session(session);
        }
        state.apply_startup_screen();
        state.seed_history();
        state.request_current_context_focus();
        state
    }

    pub fn setup(&mut self, waker: Waker) {
        self.shared.set_waker(waker);
        // Do not read the Jira credential at startup. The OS credential store can prompt, so
        // wait until a Jira-aware surface actually needs the token; those paths call
        // `load_jira_token` themselves.
        if self.deep_links.enabled && !rune::is_headless() {
            self.probe_deep_links();
        }
        // Warm the restored PR detail through the regular click path so policies and Jira load
        // with the same caching rules. `select_pr` is a no-op for the fetch while Jira's token
        // check is still in flight; the token reply resumes it.
        self.restore_pr_detail();
        if self.screen == Screen::Releases {
            self.ensure_releases_loaded();
            if let Some(version) = self.selected_release.clone() {
                self.load_release_detail(&version, false);
            }
        }
    }

    /// Build the compact payload that represents the current workspace.
    fn ui_session(&self) -> UiSession {
        let mut expanded: Vec<String> = self.expanded_orgs.iter().cloned().collect();
        expanded.sort();
        UiSession {
            screen: Some(self.screen),
            scope_org: self.scope_org.clone(),
            scope_project: self.scope_project.clone(),
            pr_view: Some(self.pr_view),
            pr_repo: self.pr_repo.clone(),
            pr_author: self.pr_author.clone(),
            selected_repo: self.selected_repo.clone(),
            selected_pipeline: self.selected_pipeline.clone(),
            selected_pr: self.selected_pr.clone(),
            selected_release: self.selected_release.clone(),
            repo_pr_list: None,
            repo_mode: Some(self.repo_mode),
            expanded_orgs: Some(expanded),
        }
    }

    /// Write the session only when the visible workspace actually changed. Setup is onboarding,
    /// not a workspace, so it is never stored.
    fn persist_session(&mut self) {
        if self.screen == Screen::Setup {
            return;
        }
        let session = self.ui_session();
        if self.last_saved_session.as_ref() == Some(&session) {
            return;
        }
        let Ok(payload) = serde_json::to_string(&session) else {
            return;
        };
        if self.db.set_pref(SESSION_PREF, &payload).is_ok() {
            self.last_saved_session = Some(session);
        }
    }

    /// Apply a payload loaded from SQLite, dropping anything that no longer exists.
    fn restore_session(&mut self, session: UiSession) {
        let session = validate_session(
            session,
            &self.orgs,
            &self.projects,
            &self.selected,
            &self.snapshots,
        );
        self.apply_session(&session);
    }

    fn apply_session(&mut self, session: &UiSession) {
        if let Some(screen) = session.screen {
            self.screen = screen;
        }
        self.scope_org = session.scope_org.clone();
        self.scope_project = session.scope_project.clone();
        self.pr_view = session.pr_view.unwrap_or(PrView::Open);
        self.pr_repo = session.pr_repo.clone();
        self.pr_author = session.pr_author.clone();
        self.selected_repo = session.selected_repo.clone();
        self.selected_pipeline = session.selected_pipeline.clone();
        self.repo_mode = session.repo_mode.unwrap_or(match session.repo_pr_list {
            Some(true) => RepoMode::PullRequests,
            Some(false) => RepoMode::Files,
            None => RepoMode::Overview,
        });
        if self.release_detail.as_ref().is_some_and(|detail| {
            session.selected_release.as_deref() != Some(detail.version.as_str())
        }) {
            self.release_detail = None;
        }
        self.selected_release = session.selected_release.clone();
        if self
            .pr_detail
            .as_ref()
            .is_some_and(|detail| session.selected_pr.as_deref() != Some(detail.key.as_str()))
        {
            self.pr_detail = None;
        }
        self.selected_pr = session.selected_pr.clone();
        if let Some(expanded) = &session.expanded_orgs {
            self.expanded_orgs = expanded.iter().cloned().collect();
        }
    }

    /// Apply the startup preference after the saved session is restored. Restore keeps every
    /// saved screen; Dashboard clears the selected detail context so no hidden workspace is
    /// warmed on launch. Setup always wins because there is nothing to show yet.
    fn apply_startup_screen(&mut self) {
        if self.startup_screen != StartupScreen::Dashboard || self.screen == Screen::Setup {
            return;
        }
        self.screen = Screen::Dashboard;
        self.selected_repo = None;
        self.selected_pipeline = None;
        self.selected_pr = None;
        self.pr_detail = None;
        self.selected_release = None;
        self.release_detail = None;
        self.diff_view = None;
        self.pr_tab = PrTab::Overview;
        self.scope_org = None;
        self.scope_project = None;
    }

    /// Promote a restored PR key to a normal selection so its detail behaves as if it was clicked.
    fn restore_pr_detail(&mut self) {
        let Some(key) = self.selected_pr.clone() else {
            return;
        };
        if self
            .pr_detail
            .as_ref()
            .is_some_and(|detail| detail.key == key)
        {
            return;
        }
        let pr = self
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter().chain(snapshot.prs_merged.iter()))
            .find(|pr| pr.key() == key)
            .cloned();
        match pr {
            Some(pr) => self.select_pr(&pr),
            None => {
                self.selected_pr = None;
                self.pr_detail = None;
            }
        }
    }

    fn location(&self) -> Location {
        Location {
            screen: self.screen,
            scope_org: self.scope_org.clone(),
            scope_project: self.scope_project.clone(),
            selected_repo: self.selected_repo.clone(),
            selected_pipeline: self.selected_pipeline.clone(),
            selected_pr: self.selected_pr.clone(),
            diff: self
                .diff_view
                .as_ref()
                .filter(|_| self.pr_tab == PrTab::Diff)
                .map(|view| view.key.clone()),
            pr_tab: self.selected_pr.as_ref().map(|_| self.pr_tab.normalized()),
            selected_release: self.selected_release.clone(),
            repo_mode: self.repo_mode,
            pr_view: self.pr_view,
            pr_repo: self.pr_repo.clone(),
            pr_author: self.pr_author.clone(),
        }
    }

    /// Record the context that should receive keyboard focus on the next layout.
    pub(crate) fn request_focus(&mut self, target: FocusTarget) {
        self.pending_focus = Some(target);
        self.pending_key_focus = None;
        self.focus_epoch = self.focus_epoch.wrapping_add(1);
    }

    /// Focus one exact keyed row after an in-place list move. J/K and Alt+↑/↓ use this so the
    /// list cursor and Rune's roving focus stay together without opening a detail pane.
    pub(crate) fn request_key_focus(&mut self, key: String) {
        self.pending_focus = None;
        self.pending_key_focus = Some(key);
        self.focus_epoch = self.focus_epoch.wrapping_add(1);
    }

    /// Take the pending explicit row focus, if any, so one move focuses only once.
    pub(crate) fn take_pending_key_focus(&mut self) -> Option<String> {
        self.pending_key_focus.take()
    }

    /// Take the pending focus target, if any, so one navigation focuses only once.
    pub(crate) fn take_pending_focus(&mut self) -> Option<FocusTarget> {
        self.pending_focus.take()
    }

    /// The current handoff generation. The view keys a zero-size marker with it so each
    /// navigation mounts a fresh handler that applies the pending focus.
    pub(crate) fn focus_epoch(&self) -> u64 {
        self.focus_epoch
    }

    /// Drop a pending focus move when a modal or transient surface takes over the keyboard.
    pub(crate) fn clear_pending_focus(&mut self) {
        self.pending_focus = None;
        self.pending_key_focus = None;
    }

    /// Focus that belongs to the context currently shown, used after history restores and on
    /// launch once the screen and selections are known.
    fn request_current_context_focus(&mut self) {
        let target = match self.screen {
            Screen::Dashboard => Some(FocusTarget::Dashboard),
            Screen::PullRequests => Some(if self.selected_pr.is_some() {
                match self.pr_tab.normalized() {
                    PrTab::Diff => FocusTarget::DiffView,
                    PrTab::Commits => FocusTarget::PrCommits,
                    PrTab::Updates => FocusTarget::PrUpdates,
                    PrTab::Overview | PrTab::Comments => FocusTarget::PrDetail,
                }
            } else {
                FocusTarget::PrList
            }),
            Screen::Pipelines => Some(if self.run_view.is_some() {
                FocusTarget::RunDetail
            } else if self.selected_pipeline.is_some() {
                FocusTarget::PipelineDefinition
            } else {
                FocusTarget::PipelineList
            }),
            Screen::Releases => Some(if self.selected_release.is_some() {
                FocusTarget::ReleaseDetail
            } else {
                FocusTarget::ReleaseList
            }),
            Screen::Repositories => Some(if self.selected_repo.is_none() {
                FocusTarget::SidebarRepositories
            } else if self.selected_pr.is_some() {
                match self.pr_tab.normalized() {
                    PrTab::Diff => FocusTarget::DiffView,
                    PrTab::Commits => FocusTarget::PrCommits,
                    PrTab::Updates => FocusTarget::PrUpdates,
                    PrTab::Overview | PrTab::Comments => FocusTarget::RepoPrDetail,
                }
            } else if self.repo_mode == RepoMode::PullRequests {
                FocusTarget::RepoPrQueue
            } else {
                FocusTarget::RepositoryDetail
            }),
            Screen::Setup => None,
        };
        if let Some(target) = target {
            self.request_focus(target);
        }
    }

    /// The starting point of a session is the first history entry, so Back is disabled until
    /// the user actually navigates somewhere else.
    fn seed_history(&mut self) {
        if self.history.is_empty() && self.screen != Screen::Setup {
            self.history.push(self.location());
            self.history_index = 0;
        }
    }

    /// Capture the location before it changes. A screen change opens a transaction, so its
    /// scope and selection follow-ups (all called from the same user action) commit as one
    /// entry. A second screen change finalizes the previous one immediately.
    fn begin_navigation(&mut self, opens_action: bool) {
        if self.history_pending && (!self.history_merge || opens_action) {
            self.commit_navigation();
        }
        if !self.history_pending {
            self.seed_history();
        }
        self.history_pending = true;
        self.history_merge |= opens_action;
    }

    fn clear_history(&mut self) {
        self.history.clear();
        self.history_index = 0;
        self.history_pending = false;
        self.history_merge = false;
    }

    /// Record the workspace the user actually landed on, dropping any forward entries.
    fn commit_navigation(&mut self) {
        if !self.history_pending {
            return;
        }
        self.history_pending = false;
        self.history_merge = false;
        // Setup is onboarding, never a workspace the user can navigate back to.
        if self.screen == Screen::Setup {
            self.clear_history();
            return;
        }
        let location = self.location();
        if self.history.is_empty() {
            self.history.push(location);
            self.history_index = 0;
            return;
        }
        if self.history.get(self.history_index) == Some(&location) {
            return;
        }
        self.history.truncate(self.history_index + 1);
        self.history.push(location);
        if self.history.len() > HISTORY_LIMIT {
            let excess = self.history.len() - HISTORY_LIMIT;
            self.history.drain(0..excess);
        }
        self.history_index = self.history.len() - 1;
    }

    pub fn can_go_back(&self) -> bool {
        if self.history.is_empty() {
            return false;
        }
        if self.history_index > 0 {
            return true;
        }
        self.history_pending
            && self
                .history
                .first()
                .is_some_and(|entry| entry != &self.location())
    }

    pub fn can_go_forward(&self) -> bool {
        !self.history_pending && self.history_index + 1 < self.history.len()
    }

    pub fn go_back(&mut self) {
        self.commit_navigation();
        if self.history_index == 0 {
            return;
        }
        self.history_index -= 1;
        let location = self.history[self.history_index].clone();
        self.apply_location(&location);
    }

    pub fn go_forward(&mut self) {
        self.commit_navigation();
        if self.history_index + 1 >= self.history.len() {
            return;
        }
        self.history_index += 1;
        let location = self.history[self.history_index].clone();
        self.apply_location(&location);
    }

    /// Restore a history entry without recording another entry. Selections that no longer
    /// exist in the cached workspace are dropped rather than navigating to a ghost.
    fn apply_location(&mut self, location: &Location) {
        let scope_org = location
            .scope_org
            .clone()
            .filter(|url| self.orgs.iter().any(|org| &org.url == url));
        let scope_project = match (&scope_org, &location.scope_project) {
            (Some(org_url), Some(name))
                if self.projects.iter().any(|project| {
                    project.org_url == *org_url
                        && project.name == *name
                        && self.selected.contains(&project.key())
                }) =>
            {
                Some(name.clone())
            }
            _ => None,
        };
        let selected_repo = location
            .selected_repo
            .clone()
            .filter(|key| self.repo_exists(key));
        let selected_pipeline = location
            .selected_pipeline
            .clone()
            .filter(|key| self.pipeline_exists(key));
        let selected_pr = location
            .selected_pr
            .clone()
            .filter(|key| self.pr_exists(key));
        // A diff entry is only meaningful on the PR it was opened for.
        let diff = location
            .diff
            .clone()
            .filter(|key| selected_pr.as_deref() == Some(key.as_str()) && self.pr_exists(key));
        let mut pr_tab = location.pr_tab.unwrap_or(PrTab::Overview).normalized();
        if pr_tab == PrTab::Diff && diff.is_none() {
            pr_tab = PrTab::Overview;
        }

        self.screen = location.screen;
        self.search = TextEdit::default();
        self.scope_org = scope_org;
        self.scope_project = scope_project;
        self.selected_repo = selected_repo;
        self.selected_pipeline = selected_pipeline;
        self.selected_pipeline_run = None;
        self.repo_mode = location.repo_mode;
        self.pr_view = location.pr_view;
        self.pr_repo = location.pr_repo.clone();
        self.pr_author = location.pr_author.clone();
        self.run_view = None;
        self.trigger = None;
        self.confirm_cancel = None;
        self.diff_view = None;
        self.pr_tab = PrTab::Overview;
        // Keep the per-PR Commits/Updates snapshots: the tab renderers filter them by key, and
        // walking history back to a tab reuses the loaded read instead of fetching it again.
        self.confirm_reject = None;
        self.pr_action_menu = None;
        self.pr_action = None;
        self.pr_reviewers_form = None;
        self.reset_jira_interaction();
        self.selected_pr = selected_pr;
        if let Some(key) = self.selected_pr.clone() {
            let pr = self
                .snapshots
                .values()
                .flat_map(|snapshot| snapshot.prs_open.iter().chain(snapshot.prs_merged.iter()))
                .find(|pr| pr.key() == key)
                .cloned();
            match pr {
                Some(pr) => self.open_pr_detail(&pr),
                None => {
                    self.selected_pr = None;
                    self.pr_detail = None;
                }
            }
        } else {
            self.pr_detail = None;
        }
        if let Some(key) = diff
            && self.selected_pr.as_deref() == Some(key.as_str())
            && let Some(pr) = self.pr_by_key(&key)
        {
            self.enter_diff_view(&pr);
        } else if self.selected_pr.is_some() {
            self.pr_tab = pr_tab;
            if self.pr_tab == PrTab::Commits
                && let Some(pr) = self.selected_pr_ref().cloned()
            {
                self.load_pr_commits(&pr, false);
            } else if self.pr_tab == PrTab::Updates
                && let Some(pr) = self.selected_pr_ref().cloned()
            {
                self.load_pr_updates(&pr, false);
            }
        }
        self.selected_release = location.selected_release.clone();
        self.release_detail = None;
        if self.screen == Screen::Releases {
            self.ensure_releases_loaded();
            if let Some(version) = self.selected_release.clone() {
                self.load_release_detail(&version, false);
            }
        }
        // Restoring a repository location also resumes that mode's read: the README/PR cards for
        // Overview, the saved search walk for Files. The mode setters never record history.
        if self.screen == Screen::Repositories
            && self.selected_repo.is_some()
            && self.selected_pr.is_none()
        {
            match self.repo_mode {
                RepoMode::Files => self.show_repo_files(),
                RepoMode::PullRequests => self.show_repo_pull_requests(),
                RepoMode::Overview => self.show_repo_overview(),
                RepoMode::Commits => self.show_repo_commits(),
                RepoMode::Branches => self.show_repo_branches(),
            }
        }
        self.request_current_context_focus();
    }

    fn repo_exists(&self, key: &str) -> bool {
        self.snapshots
            .values()
            .flat_map(|snapshot| snapshot.repos.iter())
            .any(|repo| Self::repo_key_matches(key, repo))
    }

    fn pipeline_exists(&self, key: &str) -> bool {
        self.snapshots
            .values()
            .flat_map(|snapshot| snapshot.pipelines.iter())
            .any(|pipeline| pipeline.key() == key)
    }

    fn pr_exists(&self, key: &str) -> bool {
        self.snapshots.values().any(|snapshot| {
            snapshot
                .prs_open
                .iter()
                .chain(snapshot.prs_merged.iter())
                .any(|pr| pr.key() == key)
        })
    }

    /// Whether the Azure CLI is installed and signed in. The `azure-devops` extension is not
    /// required because all data comes from the REST API.
    pub fn ready(&self) -> bool {
        self.env.installed && self.env.logged_in
    }

    pub fn is_dark(&self, cx: &Cx<State>) -> bool {
        match self.theme {
            ThemeChoice::System => cx.system_dark(),
            ThemeChoice::Light => false,
            ThemeChoice::Dark => true,
        }
    }

    pub fn cycle_theme(&mut self, tx: &mut Tx) {
        self.set_theme(self.theme.next(), tx);
        self.toast("Theme: ".to_string() + self.theme.label(), false);
    }

    /// Apply an explicit theme choice. `⌘⇧L` and the sidebar button still cycle through the same
    /// three values; Settings shows them as a segmented control.
    pub fn set_theme(&mut self, theme: ThemeChoice, tx: &mut Tx) {
        self.theme = theme;
        let _ = self.db.set_pref("theme", self.theme.as_str());
        tx.set_color_scheme(self.theme.scheme());
    }

    pub fn set_startup_screen(&mut self, choice: StartupScreen) {
        self.startup_screen = choice;
        let _ = self.db.set_pref("startup_screen", choice.as_str());
    }

    pub fn set_show_unread_markers(&mut self, enabled: bool) {
        self.show_unread_markers = enabled;
        let _ = self
            .db
            .set_pref("show_unread_markers", if enabled { "1" } else { "0" });
    }

    /// Probe the selected credential source again from the Connections category. The button is
    /// explicit; render never starts this work.
    pub fn recheck_environment(&mut self) {
        self.env_loading = true;
        self.env_checked = false;
        self.probe_environment();
    }

    /// Switch between the Azure CLI OAuth source and a saved personal access token.
    pub fn set_auth_method(&mut self, method: AuthMethod) {
        if self.auth_method == method {
            return;
        }
        self.auth_method = method;
        self.pat_status = None;
        let _ = self.db.set_pref(AUTH_METHOD_PREF, method.as_str());
        crate::az_rest::AuthConfig::shared().configure(method);
        self.env = Environment::default();
        self.env_checked = false;
        self.recheck_environment();
        // Reconcile the Organization input immediately, before the probe answers, so switching
        // sources never leaves the other source's prefill behind. User edits stay untouched.
        if self.screen == Screen::Setup && self.setup_step != SetupStep::Repositories {
            self.prefill_org_input();
        }
    }

    /// Hide the one-time post-onboarding welcome without saving anything. Closing through the
    /// backdrop, × or Skip all take this path; it never writes credentials or starts a worker.
    pub fn skip_setup_welcome(&mut self) {
        if !self.setup_welcome.open {
            return;
        }
        self.close_setup_welcome();
        self.toast(
            "Jira and ReleaseTracker can be connected anytime in Settings.",
            false,
        );
    }

    /// Save the optional Jira and ReleaseTracker values through the same methods Settings uses,
    /// then finish the welcome. Only sections the user opted into are written. A Jira token is
    /// written by `save_jira` to the OS credential store; it is never persisted in SQLite.
    pub fn save_setup_welcome(&mut self) {
        if !self.setup_welcome.open {
            return;
        }
        let jira_base = self.jira.base_url.text.trim().to_string();
        let jira_email = self.jira.email.text.trim().to_string();
        if self.setup_welcome.configure_jira && (jira_base.is_empty() || jira_email.is_empty()) {
            self.setup_welcome.error =
                Some("Jira needs a site URL and an account email, or turn it off.".into());
            return;
        }
        let release_input = self.release_tracker_url.text.trim().to_string();
        let release_base = if self.setup_welcome.configure_release_tracker {
            if release_input.is_empty() {
                self.setup_welcome.error =
                    Some("Add a ReleaseTracker URL, or turn the optional connection off.".into());
                return;
            }
            match crate::release_tracker::normalize_base_url(&release_input) {
                Ok(base) => {
                    self.release_tracker_url = TextEdit::new(base.clone());
                    Some(base)
                }
                Err(err) => {
                    self.setup_welcome.error = Some(err.message());
                    return;
                }
            }
        } else {
            None
        };

        if release_base.is_some() {
            self.save_release_tracker();
        }
        if self.setup_welcome.configure_jira {
            self.jira.enabled = true;
            self.save_jira();
        }
        if self.setup_welcome.configure_release_tracker
            && !self.jira.platform_components.text.trim().is_empty()
        {
            self.save_release_components();
        }
        self.close_setup_welcome();
    }

    fn close_setup_welcome(&mut self) {
        // A typed token is a draft even when it was not saved; never keep it after dismissal.
        self.jira.token = TextEdit::default();
        self.setup_welcome = WelcomeState::default();
        self.welcome_seen = true;
        let _ = self.db.set_pref(WELCOME_SEEN_PREF, "1");
        // The Dashboard picks up a short, read-only tips card once the welcome is done. Like the
        // welcome itself, it is one-time and only persisted as seen; it never starts work.
        if !self.setup_tips_seen {
            self.show_setup_tips = true;
            self.setup_tips_seen = true;
            let _ = self.db.set_pref(SETUP_TIPS_SEEN_PREF, "1");
        }
    }

    /// Hide the one-time Dashboard tips after onboarding.
    pub fn dismiss_setup_tips(&mut self) {
        self.show_setup_tips = false;
    }

    /// Save a personal access token and, when an organization is known, verify it immediately.
    /// The token never enters a `Msg`; the worker writes it to the credential store and the
    /// shared auth cache directly.
    pub fn save_pat(&mut self) {
        if self.pat_busy {
            return;
        }
        let token = self.pat.text.trim().to_string();
        if token.is_empty() {
            self.pat_status = Some((false, "Paste an Azure DevOps personal access token.".into()));
            return;
        }
        if token
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        {
            self.pat_status = Some((
                false,
                "An Azure DevOps personal access token cannot contain spaces or line breaks."
                    .into(),
            ));
            return;
        }

        let org_url = self.orgs.first().map(|org| org.url.clone());
        self.pat_busy = true;
        self.pat_status = None;
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("devbridge-pat-save".into())
            .spawn(move || {
                let result = (|| -> Result<(String, Option<Me>), String> {
                    crate::pat::write(&token).map_err(|err| err.message())?;
                    crate::az_rest::AuthConfig::shared().set_pat(Some(token.clone()));
                    let Some(org_url) = org_url else {
                        return Ok((
                            "Personal access token saved. Add an organization to verify it.".into(),
                            None,
                        ));
                    };
                    let user = crate::pat::check(&org_url, &token).map_err(|err| err.message())?;
                    let detail = user
                        .as_ref()
                        .map(|user| {
                            if user.unique_name.is_empty() {
                                user.display_name.clone()
                            } else if user.display_name.is_empty() {
                                user.unique_name.clone()
                            } else {
                                format!("{} ({})", user.display_name, user.unique_name)
                            }
                        })
                        .filter(|detail| !detail.is_empty())
                        .map(|detail| format!(" Connected as {detail}."))
                        .unwrap_or_default();
                    Ok((format!("Personal access token accepted.{detail}"), user))
                })();
                let (status, user) = match result {
                    Ok((message, user)) => (Ok(message), user),
                    Err(error) => (Err(error), None),
                };
                shared.post(Msg::PatSaved { status, user });
            })
            .ok();
    }

    /// Remove the saved PAT. Blocking credential-store work stays on a worker thread.
    pub fn clear_pat(&mut self) {
        if self.pat_busy {
            return;
        }
        self.pat_busy = true;
        self.pat_status = None;
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("devbridge-pat-clear".into())
            .spawn(move || {
                let result = crate::pat::delete().map_err(|err| err.message());
                if result.is_ok() {
                    crate::az_rest::AuthConfig::shared().set_pat(None);
                }
                shared.post(Msg::PatCleared(result));
            })
            .ok();
    }

    pub fn toast(&mut self, text: impl Into<String>, error: bool) {
        self.toast = Some(Toast {
            text: text.into(),
            until: 0.0,
            error,
        });
    }

    pub fn selected_projects(&self) -> Vec<&Project> {
        self.projects
            .iter()
            .filter(|p| self.selected.contains(&p.key()))
            .collect()
    }

    /// Synced projects in sidebar order: an explicit persisted order first, then projects that
    /// are new since the last reorder, alphabetically by organization and project name.
    pub fn sidebar_projects(&self) -> Vec<&Project> {
        let mut projects = self.selected_projects();
        self.sort_sidebar_projects(&mut projects);
        projects
    }

    fn sort_sidebar_projects(&self, projects: &mut [&Project]) {
        let rank: HashMap<&str, usize> = self
            .sidebar_project_order
            .iter()
            .enumerate()
            .map(|(index, key)| (key.as_str(), index))
            .collect();
        projects.sort_by_cached_key(|project| {
            let key = project.key();
            (
                rank.get(key.as_str()).copied().unwrap_or(usize::MAX),
                project.org_name.to_ascii_lowercase(),
                project.name.to_ascii_lowercase(),
            )
        });
    }

    /// Every known project key in the same order the sidebar uses, including projects that are
    /// not currently selected for sync. Reorders keep those positions for later.
    fn ordered_project_keys(&self) -> Vec<String> {
        let mut projects: Vec<&Project> = self.projects.iter().collect();
        self.sort_sidebar_projects(&mut projects);
        projects.into_iter().map(Project::key).collect()
    }

    /// Move a project before or after another project and persist the resulting order. Returns
    /// `false` when either key is unknown or the drop would not move anything.
    pub fn move_project(&mut self, from: &str, to: &str, after: bool) -> bool {
        if from == to {
            return false;
        }
        let mut order = self.ordered_project_keys();
        let Some(from_index) = order.iter().position(|key| key == from) else {
            return false;
        };
        order.remove(from_index);
        let Some(mut to_index) = order.iter().position(|key| key == to) else {
            return false;
        };
        if after {
            to_index += 1;
        }
        order.insert(to_index.min(order.len()), from.to_string());
        self.sidebar_project_order = order;
        self.save_sidebar_project_order();
        true
    }

    pub fn is_sidebar_project_collapsed(&self, project_key: &str) -> bool {
        self.collapsed_sidebar_projects.contains(project_key)
    }

    pub fn toggle_sidebar_project(&mut self, project_key: &str) {
        if !self.collapsed_sidebar_projects.remove(project_key) {
            self.collapsed_sidebar_projects
                .insert(project_key.to_string());
        }
        if let Ok(payload) = serde_json::to_string(&self.collapsed_sidebar_projects) {
            let _ = self.db.set_pref(COLLAPSED_SIDEBAR_PROJECTS_PREF, &payload);
        }
    }

    /// The sidebar tree after the local text filter and Pinned facet. A text filter always
    /// expands matching groups so the matches are visible; the persisted collapse state returns
    /// when the filter is cleared. Repositories not selected for sync are never included.
    pub fn sidebar_view(&self) -> Vec<SidebarProjectView<'_>> {
        let query = self.sidebar_filter.text.trim().to_ascii_lowercase();
        let pinned = self.sidebar_pinned_only;
        let filtering = !query.is_empty() || pinned;
        let mut rows = Vec::new();
        for project in self.sidebar_projects() {
            let project_match = !query.is_empty()
                && (project.name.to_ascii_lowercase().contains(&query)
                    || project.org_name.to_ascii_lowercase().contains(&query));
            let all = self.sidebar_repos(&project.org_url, &project.name);
            let mut repos: Vec<&Repo> = if query.is_empty() || project_match {
                all
            } else {
                all.into_iter()
                    .filter(|repo| repo.name.to_ascii_lowercase().contains(&query))
                    .collect()
            };
            if pinned {
                repos.retain(|repo| {
                    self.is_favorite("repo", &repo.org_url, &repo.project, &repo.id)
                });
            }
            if filtering && repos.is_empty() {
                continue;
            }
            rows.push(SidebarProjectView {
                project,
                repos,
                collapsed: !filtering && self.is_sidebar_project_collapsed(&project.key()),
            });
        }
        rows
    }

    /// Pinned pipelines shown under the sidebar's Pinned facet. They keep pipeline favourites one
    /// click away without giving the sidebar a second permanently visible tree.
    pub fn sidebar_pinned_pipelines(&self) -> Vec<&Favorite> {
        if !self.sidebar_pinned_only {
            return Vec::new();
        }
        self.dashboard_favourites()
            .into_iter()
            .filter(|favorite| favorite.kind == "pipeline")
            .collect()
    }

    /// The visible sidebar rows in keyboard order: project headers followed by their
    /// repositories, then pinned pipelines when the Pinned facet is active.
    pub fn sidebar_nav_keys(&self) -> Vec<String> {
        let mut keys = Vec::new();
        for view in self.sidebar_view() {
            keys.push(format!("sidebar-project-toggle-{}", view.project.id));
            if !view.collapsed {
                for repo in view.repos {
                    keys.push(format!("repo-nav-{}", repo.id));
                }
            }
        }
        for favourite in self.sidebar_pinned_pipelines() {
            keys.push(format!("sidebar-favourite-{}", favourite.key()));
        }
        keys
    }

    /// Move keyboard focus through the visible sidebar rows. `None` means the tree is empty.
    pub fn sidebar_move_focus(&self, current: &str, delta: isize) -> Option<String> {
        let keys = self.sidebar_nav_keys();
        if keys.is_empty() {
            return None;
        }
        let index = keys.iter().position(|key| key == current);
        let next = match index {
            Some(index) => index
                .saturating_add_signed(delta)
                .min(keys.len().saturating_sub(1)),
            None if delta < 0 => keys.len() - 1,
            None => 0,
        };
        Some(keys[next].clone())
    }

    pub fn sidebar_first_key(&self) -> Option<String> {
        self.sidebar_nav_keys().into_iter().next()
    }

    pub fn sidebar_last_key(&self) -> Option<String> {
        self.sidebar_nav_keys().into_iter().last()
    }

    pub fn sidebar_project_for_id(&self, id: &str) -> Option<&Project> {
        self.projects
            .iter()
            .find(|project| project.id == id && self.selected.contains(&project.key()))
    }

    pub fn sidebar_repo_for_id(&self, id: &str) -> Option<&Repo> {
        self.snapshots
            .values()
            .flat_map(|snapshot| snapshot.repos.iter())
            .find(|repo| {
                repo.id == id && self.is_repo_synced(&repo.org_url, &repo.project, &repo.name)
            })
    }

    pub fn sidebar_favourite_for_key(&self, key: &str) -> Option<&Favorite> {
        self.favorites.iter().find(|favorite| favorite.key() == key)
    }

    /// The project header key for a focused repository row, used by Left arrow.
    pub fn sidebar_parent_key(&self, key: &str) -> Option<String> {
        let repo_id = key.strip_prefix("repo-nav-")?;
        let repo = self.sidebar_repo_for_id(repo_id)?;
        self.projects
            .iter()
            .find(|project| project.org_url == repo.org_url && project.name == repo.project)
            .map(|project| format!("sidebar-project-toggle-{}", project.id))
    }

    /// The first repository row inside one project, for Right on a project header.
    pub fn sidebar_first_repo_key(&self, project_id: &str) -> Option<String> {
        self.sidebar_view()
            .into_iter()
            .find(|view| view.project.id == project_id)
            .and_then(|view| {
                view.repos
                    .first()
                    .map(|repo| format!("repo-nav-{}", repo.id))
            })
    }

    /// Alt+Up/Down over the tree reorders the focused project or repository. Projects move past
    /// the adjacent project header; repositories only move inside their own project, matching the
    /// drag-and-drop rules.
    pub fn sidebar_reorder_focused(&mut self, current: &str, delta: isize) -> bool {
        if let Some(project_id) = current.strip_prefix("sidebar-project-toggle-") {
            let projects = self.sidebar_projects();
            let Some(index) = projects.iter().position(|project| project.id == project_id) else {
                return false;
            };
            let Some(target) = index
                .checked_add_signed(delta)
                .and_then(|index| projects.get(index))
            else {
                return false;
            };
            let current_key = projects[index].key();
            let target_key = target.key();
            return self.move_project(&current_key, &target_key, delta > 0);
        }

        let Some(repo_id) = current.strip_prefix("repo-nav-") else {
            return false;
        };
        let Some(repo) = self.sidebar_repo_for_id(repo_id).cloned() else {
            return false;
        };
        let repos = self.sidebar_repos(&repo.org_url, &repo.project);
        let Some(index) = repos.iter().position(|candidate| candidate.id == repo_id) else {
            return false;
        };
        let Some(target) = index
            .checked_add_signed(delta)
            .and_then(|index| repos.get(index))
        else {
            return false;
        };
        let target_name = target.name.clone();
        self.move_repo(
            &repo.org_url,
            &repo.project,
            &repo.name,
            &target_name,
            delta > 0,
        )
    }

    /// Open a sidebar repository through one path shared by pointer, keyboard and the rail's
    /// jump list. It closes sidebar popovers first so they cannot stack above the workspace.
    pub fn open_sidebar_repo(&mut self, repo: &Repo) {
        self.sidebar_menu = None;
        self.workspace_menu = false;
        self.sidebar_rail_repos = false;
        self.set_screen(Screen::Repositories);
        self.select_project(repo.org_url.clone(), repo.project.clone());
        self.select_repo(repo);
    }

    /// Hide a repository from sync using the current project list for the selection payload.
    pub fn sidebar_hide_repo(&mut self, repo: &Repo) {
        let all_repos: Vec<String> = self
            .snapshot(&repo.org_url, &repo.project)
            .map(|snapshot| {
                snapshot
                    .repos
                    .iter()
                    .map(|repo| repo.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        self.set_repo_synced(&repo.org_url, &repo.project, &repo.name, false, &all_repos);
        self.sidebar_menu = None;
    }

    pub fn open_workspace_menu(&mut self) {
        self.workspace_menu = true;
        self.sidebar_menu = None;
        self.sidebar_rail_repos = false;
    }

    pub fn close_workspace_menu(&mut self) {
        self.workspace_menu = false;
    }

    /// Open the Workspace popover with one project's repository checklist revealed.
    pub fn open_workspace_for_project(&mut self, org_url: &str, project: &str) {
        self.open_workspace_menu();
        self.expanded_orgs.insert(org_url.to_string());
        if let Some(project) = self
            .projects
            .iter()
            .find(|candidate| candidate.org_url == org_url && candidate.name == project)
        {
            self.expanded_projects.insert(project.key());
        }
    }

    pub fn open_sidebar_menu(&mut self, menu: SidebarMenu) {
        self.sidebar_menu = Some(menu);
        self.workspace_menu = false;
        self.sidebar_rail_repos = false;
    }

    pub fn close_sidebar_menu(&mut self) {
        self.sidebar_menu = None;
    }

    pub fn open_rail_repos(&mut self) {
        self.sidebar_rail_repos = true;
        self.workspace_menu = false;
        self.sidebar_menu = None;
    }

    pub fn close_rail_repos(&mut self) {
        self.sidebar_rail_repos = false;
    }

    pub fn sidebar_filter_active(&self) -> bool {
        !self.sidebar_filter.text.trim().is_empty() || self.sidebar_pinned_only
    }

    /// Close every sidebar popover when the sidebar changes shape or another location takes over.
    pub(crate) fn close_sidebar_popovers(&mut self) {
        self.sidebar_menu = None;
        self.workspace_menu = false;
        self.sidebar_rail_repos = false;
    }

    /// Live resize for the expanded sidebar; the preference is written only when a drag ends.
    pub fn set_sidebar_width(&mut self, width: f32) {
        self.sidebar_width = width.clamp(SIDEBAR_WIDTH_MIN, SIDEBAR_WIDTH_MAX);
    }

    pub fn save_sidebar_width(&mut self) {
        let _ = self
            .db
            .set_pref(SIDEBAR_WIDTH_PREF, &self.sidebar_width.to_string());
    }

    pub fn toggle_sidebar_collapsed(&mut self) {
        self.sidebar_collapsed = !self.sidebar_collapsed;
        self.close_sidebar_popovers();
        let _ = self.db.set_pref(
            SIDEBAR_COLLAPSED_PREF,
            if self.sidebar_collapsed { "1" } else { "0" },
        );
    }

    /// A folder's collapse key is its normalized path. The empty path is the root group.
    pub fn is_pipeline_folder_collapsed(&self, folder: &str) -> bool {
        self.collapsed_pipeline_folders
            .contains(&normalize_pipeline_folder(folder))
    }

    pub fn toggle_pipeline_folder(&mut self, folder: &str) {
        let collapsed = !self.is_pipeline_folder_collapsed(folder);
        self.set_pipeline_folder_collapsed(folder, collapsed);
    }

    pub fn set_pipeline_folder_collapsed(&mut self, folder: &str, collapsed: bool) {
        let key = normalize_pipeline_folder(folder);
        if collapsed {
            self.collapsed_pipeline_folders.insert(key);
        } else {
            self.collapsed_pipeline_folders.remove(&key);
        }
        if let Ok(payload) = serde_json::to_string(&self.collapsed_pipeline_folders) {
            let _ = self.db.set_pref(COLLAPSED_PIPELINE_FOLDERS_PREF, &payload);
        }
    }

    /// Expand or collapse every folder that currently has a pipeline. The keys stay project
    /// scoped, so the same folder path in two projects can still be toggled independently.
    pub fn set_all_pipeline_folders_collapsed(&mut self, collapsed: bool) {
        if !collapsed {
            self.collapsed_pipeline_folders.clear();
        } else {
            let pipelines: Vec<(String, String)> = self
                .all_pipelines()
                .into_iter()
                .map(|pipeline| {
                    (
                        format!("{}|{}", pipeline.org_url, pipeline.project),
                        pipeline.folder.clone(),
                    )
                })
                .collect();
            let mut keys = std::collections::HashSet::new();
            for (project_key, folder) in pipelines {
                let mut path = String::new();
                for segment in normalize_pipeline_folder(&folder)
                    .split('/')
                    .filter(|segment| !segment.is_empty())
                {
                    if !path.is_empty() {
                        path.push('/');
                    }
                    path.push_str(segment);
                    keys.insert(normalize_pipeline_folder(&format!("{project_key}|{path}")));
                    // The Folder grouping merges paths across projects under one key.
                    keys.insert(normalize_pipeline_folder(&format!("global|{path}")));
                }
                keys.insert(normalize_pipeline_folder(&format!("{project_key}|root")));
                keys.insert(normalize_pipeline_folder("global|root"));
            }
            self.collapsed_pipeline_folders.extend(keys);
        }
        if let Ok(payload) = serde_json::to_string(&self.collapsed_pipeline_folders) {
            let _ = self.db.set_pref(COLLAPSED_PIPELINE_FOLDERS_PREF, &payload);
        }
    }

    pub fn is_pipeline_project_collapsed(&self, project_key: &str) -> bool {
        self.collapsed_pipeline_projects.contains(project_key)
    }

    pub fn toggle_pipeline_project(&mut self, project_key: &str) {
        let collapsed = !self.is_pipeline_project_collapsed(project_key);
        self.set_pipeline_project_collapsed(project_key, collapsed);
    }

    pub fn set_pipeline_project_collapsed(&mut self, project_key: &str, collapsed: bool) {
        if collapsed {
            self.collapsed_pipeline_projects
                .insert(project_key.to_string());
        } else {
            self.collapsed_pipeline_projects.remove(project_key);
        }
    }

    pub fn set_all_pipeline_projects_collapsed(&mut self, collapsed: bool) {
        if collapsed {
            self.collapsed_pipeline_projects = self
                .sidebar_projects()
                .iter()
                .map(|project| project.key())
                .collect();
        } else {
            self.collapsed_pipeline_projects.clear();
        }
    }

    /// The saved "Only problems" view. Turning it on clears a conflicting status facet and is
    /// persisted; turning it off leaves the status at All so the list never appears empty by
    /// accident.
    pub fn set_pipeline_problems_only(&mut self, on: bool) {
        self.pipeline_problems_only = on;
        if on {
            self.pipeline_status = PipelineStatusFilter::All;
        }
        let _ = self
            .db
            .set_pref(PIPELINE_ONLY_PROBLEMS_PREF, if on { "1" } else { "0" });
    }

    pub fn set_pipeline_status_filter(&mut self, status: PipelineStatusFilter) {
        self.pipeline_status = status;
        self.pipeline_problems_only = false;
        let _ = self.db.set_pref(PIPELINE_ONLY_PROBLEMS_PREF, "0");
    }

    /// Select a project/folder group from the tree. Folder paths are canonical and include
    /// descendant pipelines; an empty string selects the project's root pipelines only.
    pub fn select_pipeline_group(&mut self, project: Option<String>, folder: Option<String>) {
        self.pipeline_project = project;
        self.pipeline_folder = folder.map(|folder| normalize_pipeline_folder(&folder));
        self.selected_pipeline = None;
        self.selected_pipeline_run = None;
        self.run_view = None;
        self.pipeline_detail_open = false;
    }

    pub fn clear_pipeline_filters(&mut self) {
        self.pipeline_filter = TextEdit::default();
        self.pipeline_project = None;
        self.pipeline_folder = None;
        self.pipeline_status = PipelineStatusFilter::All;
        self.pipeline_mine_only = false;
        self.pipeline_recent_only = false;
        self.set_pipeline_problems_only(false);
    }

    pub fn pipeline_filter_active(&self) -> bool {
        !self.pipeline_filter.text.trim().is_empty()
            || self.pipeline_project.is_some()
            || self.pipeline_folder.is_some()
            || self.pipeline_status != PipelineStatusFilter::All
            || self.pipeline_mine_only
            || self.pipeline_recent_only
            || self.pipeline_problems_only
    }

    pub fn close_pipeline_detail(&mut self) {
        self.pipeline_detail_open = false;
        self.request_focus(FocusTarget::PipelineList);
    }

    /// Escape from the definition returns to the run list; a second Escape clears the selected
    /// definition and run so the list reads as the parent group again.
    pub fn clear_pipeline_selection(&mut self) {
        self.selected_pipeline = None;
        self.selected_pipeline_run = None;
        self.run_view = None;
        self.pipeline_detail_open = false;
    }

    /// The latest run for a pipeline, matching the repo sync selection.
    pub fn pipeline_latest_run(&self, pipeline: &Pipeline) -> Option<&PipelineRun> {
        self.snapshot(&pipeline.org_url, &pipeline.project)
            .and_then(|snapshot| {
                snapshot
                    .runs
                    .iter()
                    .filter(|run| run.pipeline_id == pipeline.id)
                    .filter(|run| self.repo_allowed(&run.org_url, &run.project, &run.repo))
                    .max_by_key(|run| run.queue_time.clone())
            })
    }

    /// Recent runs for a pipeline, newest first and limited to repositories in sync.
    pub fn pipeline_runs(&self, pipeline: &Pipeline) -> Vec<&PipelineRun> {
        let mut runs: Vec<&PipelineRun> = self
            .snapshot(&pipeline.org_url, &pipeline.project)
            .map(|snapshot| {
                snapshot
                    .runs
                    .iter()
                    .filter(|run| run.pipeline_id == pipeline.id)
                    .filter(|run| self.repo_allowed(&run.org_url, &run.project, &run.repo))
                    .collect()
            })
            .unwrap_or_default();
        runs.sort_by(|a, b| b.queue_time.cmp(&a.queue_time));
        runs
    }

    pub fn pipeline_active_runs(&self, pipeline: &Pipeline) -> usize {
        self.pipeline_runs(pipeline)
            .iter()
            .filter(|run| run.running())
            .count()
    }

    /// A pipeline is "mine" when the signed-in user requested at least one of its cached runs.
    pub fn pipeline_is_mine(&self, pipeline: &Pipeline) -> bool {
        let Some(user) = self.env.user.as_ref() else {
            return false;
        };
        let display = user.display_name.trim();
        if display.is_empty() {
            return false;
        }
        self.pipeline_runs(pipeline)
            .iter()
            .any(|run| run.requested_by.eq_ignore_ascii_case(display))
    }

    /// Page search plus the local pipeline name filter.
    pub fn pipeline_matches_query(&self, pipeline: &Pipeline) -> bool {
        let query = self.search.text.trim();
        let local = self.pipeline_filter.text.trim();
        if !local.is_empty()
            && !crate::model::contains_ignore_ascii_case(&pipeline.name, local)
            && !crate::model::contains_ignore_ascii_case(
                &normalize_pipeline_folder(&pipeline.folder),
                local,
            )
        {
            return false;
        }
        if query.is_empty() {
            return true;
        }
        [
            &pipeline.name,
            &pipeline.project,
            &pipeline.folder,
            &pipeline.org_name,
        ]
        .iter()
        .any(|field| crate::model::contains_ignore_ascii_case(field, query))
    }

    fn pipeline_matches_group_filters(&self, pipeline: &Pipeline) -> bool {
        if let Some(project) = &self.pipeline_project {
            let (org, name) = project
                .split_once('|')
                .map_or((project.as_str(), ""), |(org, name)| (org, name));
            if pipeline.org_url != org || pipeline.project != name {
                return false;
            }
        }
        if let Some(folder) = &self.pipeline_folder {
            let folder = normalize_pipeline_folder(folder);
            let pipeline_folder = normalize_pipeline_folder(&pipeline.folder);
            let matches = if folder.is_empty() {
                pipeline_folder.is_empty()
            } else {
                pipeline_folder == folder
                    || pipeline_folder
                        .strip_prefix(&format!("{folder}/"))
                        .is_some()
            };
            if !matches {
                return false;
            }
        }
        true
    }

    /// Project/folder and pinned facets. Text is handled separately so the status chips can show
    /// counts for the current scope.
    pub fn pipeline_matches_scope_filters(&self, pipeline: &Pipeline) -> bool {
        self.pipeline_matches_group_filters(pipeline)
            && self.pipeline_matches_facet_filters(pipeline)
    }

    /// The pinned/attention facets without the project or folder narrowing. The left tree uses
    /// this so selecting a project filters the list without erasing the other projects' context.
    pub fn pipeline_matches_tree_filters(&self, pipeline: &Pipeline) -> bool {
        self.pipeline_matches_query(pipeline) && self.pipeline_matches_facet_filters(pipeline)
    }

    fn pipeline_matches_facet_filters(&self, pipeline: &Pipeline) -> bool {
        if self.pipeline_mine_only && !self.pipeline_is_mine(pipeline) {
            return false;
        }
        if self.pipeline_recent_only {
            let recent = self
                .pipeline_latest_run(pipeline)
                .and_then(|run| crate::model::age_secs(&run.queue_time))
                .is_some_and(|secs| (0..=PIPELINE_RECENT_RUN_SECS).contains(&secs));
            if !recent {
                return false;
            }
        }
        true
    }

    pub fn pipeline_matches_status_filter(&self, pipeline: &Pipeline) -> bool {
        // The default tree needs no run scan at all. Only compute latest/running when a status
        // facet or Only problems can actually reject the row.
        if !self.pipeline_problems_only && self.pipeline_status == PipelineStatusFilter::All {
            return true;
        }
        let latest = self.pipeline_latest_run(pipeline);
        let running =
            self.pipeline_active_runs(pipeline) > 0 || latest.is_some_and(PipelineRun::running);
        if self.pipeline_problems_only {
            return running || latest.is_some_and(PipelineRun::failed);
        }
        match self.pipeline_status {
            PipelineStatusFilter::All => true,
            PipelineStatusFilter::Failed => latest.is_some_and(PipelineRun::failed),
            PipelineStatusFilter::Running => running,
            PipelineStatusFilter::Succeeded => latest.is_some_and(PipelineRun::succeeded),
            PipelineStatusFilter::Disabled => pipeline.disabled,
        }
    }

    fn save_sidebar_project_order(&mut self) {
        if let Ok(payload) = serde_json::to_string(&self.sidebar_project_order) {
            let _ = self.db.set_pref(SIDEBAR_PROJECT_ORDER_PREF, &payload);
        }
    }

    fn save_sidebar_repo_order(&mut self) {
        if let Ok(payload) = serde_json::to_string(&self.sidebar_repo_order) {
            let _ = self.db.set_pref(SIDEBAR_REPO_ORDER_PREF, &payload);
        }
    }

    pub fn scoped_projects(&self) -> Vec<&Project> {
        self.selected_projects()
            .into_iter()
            .filter(|p| self.scope_org.as_ref().is_none_or(|org| &p.org_url == org))
            .filter(|p| {
                self.scope_project
                    .as_ref()
                    .is_none_or(|project| &p.name == project)
            })
            .collect()
    }

    pub fn scoped_snapshots(&self) -> Vec<&Snapshot> {
        self.scoped_projects()
            .iter()
            .filter_map(|p| self.snapshots.get(&Snapshot::key(&p.org_url, &p.name)))
            .collect()
    }

    pub fn snapshot(&self, org_url: &str, project: &str) -> Option<&Snapshot> {
        self.snapshots.get(&Snapshot::key(org_url, project))
    }

    /// The repository row behind `selected_repo`, resolved through the current scope and the
    /// same snapshot lookup the repository screen uses.
    pub fn selected_repo_ref(&self) -> Option<&Repo> {
        let key = self.selected_repo.as_deref()?;
        self.scoped_projects()
            .into_iter()
            .filter_map(|project| self.snapshot(&project.org_url, &project.name))
            .flat_map(|snapshot| snapshot.repos.iter())
            .find(|repo| {
                Self::repo_key_matches(key, repo)
                    && self.repo_allowed(&repo.org_url, &repo.project, &repo.name)
            })
    }

    pub fn all_prs(&self) -> (Vec<&PullRequest>, Vec<&PullRequest>) {
        let mut open = Vec::new();
        let mut merged = Vec::new();
        for snapshot in self.all_snapshots() {
            open.extend(
                snapshot
                    .prs_open
                    .iter()
                    .filter(|pr| self.repo_allowed(&pr.org_url, &pr.project, &pr.repo)),
            );
            merged.extend(
                snapshot
                    .prs_merged
                    .iter()
                    .filter(|pr| self.repo_allowed(&pr.org_url, &pr.project, &pr.repo)),
            );
        }
        (open, merged)
    }

    pub fn all_open_prs(&self) -> Vec<&PullRequest> {
        self.all_snapshots()
            .into_iter()
            .flat_map(|s| s.prs_open.iter())
            .filter(|pr| self.repo_allowed(&pr.org_url, &pr.project, &pr.repo))
            .collect()
    }

    #[cfg(test)]
    pub fn all_merged_prs(&self) -> Vec<&PullRequest> {
        self.all_snapshots()
            .into_iter()
            .flat_map(|s| s.prs_merged.iter())
            .filter(|pr| self.repo_allowed(&pr.org_url, &pr.project, &pr.repo))
            .collect()
    }

    /// Resolve a project in the global (cross-project) selection. Sidebar scope is deliberately
    /// ignored: the Dashboard and the other global screens cover every selected project.
    pub fn selected_project(&self, org_url: &str, project: &str) -> Option<&Project> {
        self.projects.iter().find(|candidate| {
            candidate.org_url == org_url
                && candidate.name == project
                && self.selected.contains(&candidate.key())
        })
    }

    /// Favourite repositories and pipelines that still resolve for the Dashboard. Favourites
    /// from deselected projects are ignored, and a repository must still be selected for sync.
    /// Legacy project favourites and unknown kinds have no Dashboard action and are skipped.
    pub fn dashboard_favourites(&self) -> Vec<&Favorite> {
        self.favorites
            .iter()
            .filter(|favorite| matches!(favorite.kind.as_str(), "repo" | "pipeline"))
            .filter(|favorite| {
                self.selected_project(&favorite.org_url, &favorite.project)
                    .is_some()
            })
            .filter(|favorite| {
                favorite.kind != "repo"
                    || self.is_repo_synced(&favorite.org_url, &favorite.project, &favorite.name)
            })
            .collect()
    }

    /// Open pull requests authored by the current Azure DevOps user, newest update first. The
    /// global open-PR list already applies the repository sync selection.
    pub fn dashboard_my_pull_requests(&self) -> Vec<&PullRequest> {
        let me = self.env.user.as_ref();
        let mut prs: Vec<&PullRequest> = self
            .all_open_prs()
            .into_iter()
            .filter(|pr| pr.is_mine(me))
            .collect();
        prs.sort_by(|a, b| {
            b.updated
                .cmp(&a.updated)
                .then_with(|| b.created.cmp(&a.created))
                .then_with(|| a.key().cmp(&b.key()))
        });
        prs
    }

    /// Every PR from selected projects whose repository is selected for sync. The activity
    /// inbox is deliberately global rather than scope-filtered so changing the workspace scope
    /// never hides unread work.
    fn activity_prs(&self) -> Vec<&PullRequest> {
        let mut seen = HashSet::new();
        let mut prs = Vec::new();
        for snapshot in self.all_snapshots() {
            for pr in snapshot.prs_open.iter().chain(snapshot.prs_merged.iter()) {
                if !self.repo_allowed(&pr.org_url, &pr.project, &pr.repo) {
                    continue;
                }
                if seen.insert((pr.org_url.as_str(), pr.project.as_str(), pr.id)) {
                    prs.push(pr);
                }
            }
        }
        prs
    }

    fn classify_pr(&self, pr: &PullRequest) -> Option<PrActivityKind> {
        if self.pr_seen.is_empty() {
            // Nothing has ever been opened, so every row is new. Skip formatting a lookup key
            // for each pull request in the common fresh-workspace case.
            return Some(PrActivityKind::New);
        }
        match self.pr_seen.get(&pr.key()) {
            None => Some(PrActivityKind::New),
            Some(seen) if seen.fingerprint != pr.fingerprint() => Some(PrActivityKind::Updated),
            Some(_) => None,
        }
    }

    /// The unread marker for one PR row, shared by the inbox and repository PR lists. Hiding
    /// markers is a display preference only; it never changes the stored seen state.
    pub fn pr_activity_kind(&self, pr: &PullRequest) -> Option<PrActivityKind> {
        if !self.show_unread_markers {
            return None;
        }
        self.classify_pr(pr)
    }

    /// Unread PR activity: New first-time rows and Updated rows whose fingerprint changed
    /// since they were last opened, newest activity first.
    #[cfg(test)]
    pub fn pr_activity(&self) -> Vec<PrActivity> {
        let mut activity: Vec<PrActivity> = self
            .activity_prs()
            .into_iter()
            .filter_map(|pr| {
                self.classify_pr(pr).map(|kind| PrActivity {
                    pr: pr.clone(),
                    kind,
                })
            })
            .collect();
        activity.sort_by(|a, b| {
            b.pr.activity_time()
                .cmp(a.pr.activity_time())
                .then_with(|| b.pr.key().cmp(&a.pr.key()))
        });
        activity
    }

    #[cfg(test)]
    pub fn new_pr_activity(&self) -> Vec<PrActivity> {
        self.pr_activity()
            .into_iter()
            .filter(|activity| activity.kind == PrActivityKind::New)
            .collect()
    }

    #[cfg(test)]
    pub fn updated_pr_activity(&self) -> Vec<PrActivity> {
        self.pr_activity()
            .into_iter()
            .filter(|activity| activity.kind == PrActivityKind::Updated)
            .collect()
    }

    #[cfg(test)]
    pub fn unread_pr_count(&self) -> usize {
        self.activity_prs()
            .into_iter()
            .filter(|pr| self.classify_pr(pr).is_some())
            .count()
    }

    /// New/updated counts for the inbox badges, without cloning or sorting every unread PR.
    pub fn pr_activity_counts(&self) -> (usize, usize) {
        let mut new = 0;
        let mut updated = 0;
        for pr in self.activity_prs() {
            match self.classify_pr(pr) {
                Some(PrActivityKind::New) => new += 1,
                Some(PrActivityKind::Updated) => updated += 1,
                None => {}
            }
        }
        (new, updated)
    }

    #[cfg(test)]
    pub fn new_pr_count(&self) -> usize {
        self.pr_activity_counts().0
    }

    #[cfg(test)]
    pub fn updated_pr_count(&self) -> usize {
        self.pr_activity_counts().1
    }

    /// Remember the current fingerprint of a PR the user is actually looking at. Selecting it
    /// again later only makes it unread when its meaningful state changes.
    pub fn mark_pr_seen(&mut self, pr: &PullRequest) {
        let key = pr.key();
        let fingerprint = pr.fingerprint();
        if self
            .pr_seen
            .get(&key)
            .is_some_and(|seen| seen.fingerprint == fingerprint)
        {
            return;
        }
        let seen = PrSeen {
            org_url: pr.org_url.clone(),
            project: pr.project.clone(),
            pr_id: pr.id,
            fingerprint,
            seen_at: now_iso(),
        };
        if self.db.set_pr_seen(&seen).is_ok() {
            self.pr_seen.insert(key, seen);
        }
    }

    /// Mark every currently unread PR as seen. Returns the number changed.
    pub fn mark_all_prs_read(&mut self) -> usize {
        let unread: Vec<PullRequest> = self
            .activity_prs()
            .into_iter()
            .filter(|pr| self.classify_pr(pr).is_some())
            .cloned()
            .collect();
        for pr in &unread {
            self.mark_pr_seen(pr);
        }
        if !unread.is_empty() {
            self.toast(
                format!(
                    "Marked {} pull request{} read",
                    unread.len(),
                    if unread.len() == 1 { "" } else { "s" }
                ),
                false,
            );
        }
        unread.len()
    }

    /// Forget every seen fingerprint so every cached PR is unread again.
    pub fn mark_all_prs_unread(&mut self) -> usize {
        let count = self.pr_seen.len();
        if count == 0 {
            return 0;
        }
        self.pr_seen.clear();
        let _ = self.db.delete_all_pr_seen();
        self.toast(
            format!(
                "Marked {} pull request{} unread",
                count,
                if count == 1 { "" } else { "s" }
            ),
            false,
        );
        count
    }

    pub fn has_seen_prs(&self) -> bool {
        !self.pr_seen.is_empty()
    }

    pub fn all_pipelines(&self) -> Vec<&Pipeline> {
        let snapshots = self.all_snapshots();
        self.collect_pipelines(&snapshots)
    }

    /// Every selected project, ignoring the sidebar scope. The cross-project Dashboard, Pull
    /// requests and Pipelines screens read from this so a scope change never hides work.
    pub fn all_snapshots(&self) -> Vec<&Snapshot> {
        self.projects
            .iter()
            .filter_map(|project| {
                let key = project.key();
                if !self.selected.contains(&key) {
                    return None;
                }
                self.snapshots.get(&key)
            })
            .collect()
    }

    fn collect_pipelines<'a>(&self, snapshots: &[&'a Snapshot]) -> Vec<&'a Pipeline> {
        let mut out = Vec::new();
        for snapshot in snapshots {
            // One pass over the runs is enough to answer "has any run?" and "has an allowed run?"
            // for every pipeline in the project. Scanning the run list once per pipeline made a
            // global Pipelines frame quadratic in runs × definitions.
            let mut run_access: HashMap<i64, bool> = HashMap::with_capacity(snapshot.runs.len());
            for run in &snapshot.runs {
                let allowed = self.repo_allowed(&run.org_url, &run.project, &run.repo);
                run_access
                    .entry(run.pipeline_id)
                    .and_modify(|any_allowed| *any_allowed |= allowed)
                    .or_insert(allowed);
            }
            for pipeline in &snapshot.pipelines {
                if run_access.get(&pipeline.id).is_none_or(|allowed| *allowed) {
                    out.push(pipeline);
                }
            }
        }
        out
    }

    /// Pipelines for an explicit scope choice. Used by the state tests; the overview itself
    /// always reads all selected projects.
    #[cfg(test)]
    pub fn pipelines_for_scope(&self, all_projects: bool) -> Vec<&Pipeline> {
        let snapshots = if all_projects {
            self.all_snapshots()
        } else {
            self.scoped_snapshots()
        };
        self.collect_pipelines(&snapshots)
    }

    pub fn all_runs(&self) -> Vec<&PipelineRun> {
        let snapshots = self.all_snapshots();
        self.collect_runs(&snapshots)
    }

    fn collect_runs<'a>(&self, snapshots: &[&'a Snapshot]) -> Vec<&'a PipelineRun> {
        snapshots
            .iter()
            .flat_map(|snapshot| snapshot.runs.iter())
            .filter(|run| self.repo_allowed(&run.org_url, &run.project, &run.repo))
            .collect()
    }

    /// Recent runs matching the same scope choice as [`Self::pipelines_for_scope`].
    #[cfg(test)]
    pub fn runs_for_scope(&self, all_projects: bool) -> Vec<&PipelineRun> {
        let snapshots = if all_projects {
            self.all_snapshots()
        } else {
            self.scoped_snapshots()
        };
        self.collect_runs(&snapshots)
    }

    pub fn project_id(&self, org_url: &str, project: &str) -> String {
        self.projects
            .iter()
            .find(|p| p.org_url == org_url && p.name == project)
            .map(|p| p.id.clone())
            .unwrap_or_default()
    }

    pub fn scoped_label(&self) -> &str {
        match (&self.scope_org, &self.scope_project) {
            (_, Some(project)) => project,
            (Some(org), None) => self
                .orgs
                .iter()
                .find(|o| &o.url == org)
                .map(|o| o.name.as_str())
                .unwrap_or("All organizations"),
            _ => "All organizations",
        }
    }

    /// Pull requests for one repository section, after the workspace filter/search/sort. This is
    /// shared by the list renderer and keyboard navigation so they cannot drift apart.
    pub fn repo_pr_rows<'a>(&'a self, repo: &Repo, merged: bool) -> Vec<&'a PullRequest> {
        if !self.repo_pr_filter.includes(merged) {
            return Vec::new();
        }
        let Some(snapshot) = self.snapshot(&repo.org_url, &repo.project) else {
            return Vec::new();
        };
        let source = if merged {
            &snapshot.prs_merged
        } else {
            &snapshot.prs_open
        };
        // The topbar page filter is hidden while a PR owns the detail surface, so it must not
        // keep narrowing the visible queue from behind the scenes. The queue's own filter field
        // stays live and is the only term applied while detail is open.
        let global = if self.selected_pr.is_none() {
            self.search.text.trim()
        } else {
            ""
        };
        let local = self.repo_pr_search.text.trim();
        let terms: Vec<&str> = [global, local]
            .into_iter()
            .filter(|term| !term.is_empty())
            .collect();
        let mut rows: Vec<&PullRequest> = source
            .iter()
            .filter(|pr| pr.repo == repo.name)
            .filter(|pr| {
                terms.iter().all(|term| {
                    [
                        pr.title.as_str(),
                        pr.repo.as_str(),
                        pr.project.as_str(),
                        pr.author.as_str(),
                        pr.source.as_str(),
                        pr.description.as_str(),
                    ]
                    .iter()
                    .any(|value| crate::model::contains_ignore_ascii_case(value, term))
                })
            })
            .collect();
        match self.repo_pr_sort {
            RepoPrSort::Recent => rows.sort_by(|a, b| {
                b.updated
                    .cmp(&a.updated)
                    .then_with(|| b.created.cmp(&a.created))
            }),
            RepoPrSort::Title => {
                rows.sort_by(|a, b| {
                    a.title
                        .to_ascii_lowercase()
                        .cmp(&b.title.to_ascii_lowercase())
                });
            }
        }
        rows
    }

    /// Live resize for the repository PR queue; persisted when the drag ends.
    pub fn set_repo_pr_list_width(&mut self, width: f32) {
        self.repo_pr_list_width = width.clamp(220.0, 400.0);
    }

    pub fn save_repo_pr_list_width(&mut self) {
        let _ = self
            .db
            .set_pref("repo_pr_list_width", &self.repo_pr_list_width.to_string());
    }

    pub fn toggle_repo_pr_list(&mut self) {
        self.repo_pr_list_collapsed = !self.repo_pr_list_collapsed;
        let _ = self.db.set_pref(
            "repo_pr_list_collapsed",
            if self.repo_pr_list_collapsed {
                "1"
            } else {
                "0"
            },
        );
    }

    pub fn toggle_repo_actions_menu(&mut self) {
        self.repo_actions_menu = !self.repo_actions_menu;
    }

    pub fn close_repo_actions_menu(&mut self) {
        self.repo_actions_menu = false;
    }

    /// Review progress for a PR, either from the currently open view or remembered after it
    /// was closed.
    pub fn diff_stats_for(&self, pr: &PullRequest) -> Option<DiffStats> {
        if let Some(view) = self.diff_view.as_ref().filter(|view| view.key == pr.key())
            && view.total_files() > 0
        {
            return Some(DiffStats {
                files: view.total_files(),
                viewed: view.viewed_count(),
                threads: view.comment_count(),
            });
        }
        self.diff_stats.get(&pr.key()).copied()
    }

    /// Open the global command palette with a clean query and selection. The caller focuses
    /// `palette-input`; the palette itself is transient and never persisted.
    pub fn open_palette(&mut self) {
        self.palette_open = true;
        self.palette = TextEdit::default();
        self.palette_index = 0;
        self.clear_pending_focus();
    }

    /// Close the palette without touching the workspace behind it.
    pub fn close_palette(&mut self) {
        self.palette_open = false;
        self.palette = TextEdit::default();
        self.palette_index = 0;
    }

    /// Open the transient Azure DevOps link form with an empty URL. The caller focuses
    /// `ado-link-input`; the form is never persisted.
    pub fn open_link_form(&mut self) {
        self.link_form.reset_keeping_request();
        self.link_form.open = true;
        self.clear_pending_focus();
    }

    /// Close the link form and invalidate any in-flight direct fetch.
    pub fn close_link_form(&mut self) {
        self.link_form.reset_keeping_request();
    }

    /// Open any queued fallback link in the default browser. Azure DevOps links carry the web
    /// override used everywhere else so the macOS link router cannot send them back to the app.
    pub fn flush_pending_external_url(&mut self, tx: &mut Tx) {
        if let Some(url) = self.pending_external_url.take() {
            let _ = tx.open_url(&crate::model::external_web_url(&url));
        }
    }

    fn open_link_in_browser(&mut self, url: &str) {
        self.pending_external_url = Some(url.to_string());
        self.link_form.reset_keeping_request();
    }

    /// Open a link the operating system handed the app. The input may be the
    /// `devbridge://open?url=...` wrapper or a raw supported Azure DevOps URL.
    pub fn open_deep_link(&mut self, raw: &str) {
        // A link arrives from outside DevBridge; put the target in front of non-destructive
        // overlays instead of navigating behind an open Settings or command palette.
        self.settings_open = false;
        self.shortcuts_open = false;
        if self.palette_open {
            self.close_palette();
        }
        match crate::ado_link::parse_deep_link(raw) {
            Ok(crate::ado_link::AdoLink::PullRequest(link)) => {
                self.open_link_form();
                self.link_form.url = TextEdit::new(link.web_url);
                self.submit_link_form();
            }
            Ok(crate::ado_link::AdoLink::PipelineRun(link)) => {
                self.close_link_form();
                if let Err(error) = self.show_pipeline_link(&link) {
                    self.open_link_form();
                    self.link_form.url = TextEdit::new(link.web_url);
                    self.link_form.error = Some(error);
                }
            }
            Ok(crate::ado_link::AdoLink::Repository(link)) => {
                self.close_link_form();
                if let Err(error) = self.show_repository_link(&link) {
                    self.open_link_form();
                    self.link_form.url = TextEdit::new(link.web_url);
                    self.link_form.error = Some(error);
                }
            }
            Err(error) => {
                self.open_link_form();
                self.link_form.error = Some(error);
            }
        }
    }

    /// Parse and open the URL currently in the link form. Cached pull requests navigate
    /// immediately; anything else is fetched directly in the background. Pipeline runs and
    /// repositories resolve against the cached workspace and never make a request.
    pub fn submit_link_form(&mut self) {
        if !self.link_form.open || self.link_form.busy {
            return;
        }
        self.link_form.error = None;
        let raw = self.link_form.url.text.trim().to_string();
        let link = match crate::ado_link::parse_deep_link(&raw) {
            Ok(link) => link,
            Err(error) => {
                self.link_form.error = Some(error);
                return;
            }
        };
        match link {
            crate::ado_link::AdoLink::PullRequest(link) => self.submit_pull_request_link(link),
            crate::ado_link::AdoLink::PipelineRun(link) => match self.show_pipeline_link(&link) {
                Ok(()) => self.close_link_form(),
                Err(error) => self.link_form.error = Some(error),
            },
            crate::ado_link::AdoLink::Repository(link) => match self.show_repository_link(&link) {
                Ok(()) => self.close_link_form(),
                Err(error) => self.link_form.error = Some(error),
            },
        }
    }

    fn submit_pull_request_link(&mut self, link: AdoPrLink) {
        let resolved = match self.resolve_link(&link) {
            Ok(resolved) => resolved,
            Err(_) => {
                self.open_link_in_browser(&link.web_url);
                return;
            }
        };

        if let Some((pr, in_merged)) = self.cached_link_pr(&resolved) {
            self.close_link_form();
            self.show_linked_pr(&resolved, &pr, in_merged || pr.is_merged());
            return;
        }

        let Some(backend) = self.backend.clone() else {
            self.open_link_in_browser(&link.web_url);
            return;
        };

        let request = self.link_form.request.wrapping_add(1);
        let target = resolved.target();
        self.link_form.request = request;
        self.link_form.busy = true;
        self.link_form.pending = Some(target);
        let shared = Arc::clone(&self.shared);
        let (org_url, project, repository, id) = (
            resolved.org.url.clone(),
            resolved.project.name.clone(),
            resolved.repository.clone(),
            resolved.id,
        );
        thread::Builder::new()
            .name("devbridge-ado-link".into())
            .spawn(move || {
                let result = backend
                    .pull_request(&org_url, &project, &repository, id)
                    .map_err(|err| err.message());
                shared.post(Msg::AdoLink { request, result });
            })
            .ok();
    }

    fn show_pipeline_link(
        &mut self,
        link: &crate::ado_link::AdoPipelineLink,
    ) -> Result<(), String> {
        let (org, project) =
            match self.resolve_org_project(&link.org_url, &link.org_name, &link.project) {
                Ok(resolved) => resolved,
                Err(_) => {
                    self.open_link_in_browser(&link.web_url);
                    return Ok(());
                }
            };
        self.set_screen(Screen::Pipelines);
        self.open_run_id(org.url, project.name, link.id);
        Ok(())
    }

    fn open_run_id(&mut self, org_url: String, project: String, id: i64) {
        let key = format!("{org_url}|{project}|{id}");
        let cached = self
            .db
            .cache_get(&format!("run|{key}"))
            .ok()
            .flatten()
            .and_then(|payload| serde_json::from_str::<RunDetail>(&payload).ok());
        self.run_view = Some(RunView {
            key: key.clone(),
            detail: cached,
            loading: true,
            error: None,
            log: None,
        });
        self.next_run_refresh = None;
        self.confirm_cancel = None;
        self.auto_select_log();
        self.load_run(&key, org_url, project, id);
    }

    fn show_repository_link(
        &mut self,
        link: &crate::ado_link::AdoRepositoryLink,
    ) -> Result<(), String> {
        let (org, project) =
            match self.resolve_org_project(&link.org_url, &link.org_name, &link.project) {
                Ok(resolved) => resolved,
                Err(_) => {
                    self.open_link_in_browser(&link.web_url);
                    return Ok(());
                }
            };
        let repository = self
            .snapshot(&org.url, &project.name)
            .and_then(|snapshot| {
                snapshot
                    .repos
                    .iter()
                    .find(|repo| repo.name.eq_ignore_ascii_case(&link.repository))
            })
            .cloned();
        let Some(repository) = repository else {
            self.open_link_in_browser(&link.web_url);
            return Ok(());
        };
        if !self.is_repo_synced(&repository.org_url, &repository.project, &repository.name) {
            self.open_link_in_browser(&link.web_url);
            return Ok(());
        }
        self.set_screen(Screen::Repositories);
        self.select_project(org.url, project.name);
        self.select_repo(&repository);
        Ok(())
    }

    fn resolve_org_project(
        &self,
        org_url: &str,
        org_name: &str,
        project: &str,
    ) -> Result<(Org, Project), String> {
        let org = self
            .orgs
            .iter()
            .find(|org| org.url.eq_ignore_ascii_case(org_url))
            .or_else(|| {
                self.orgs
                    .iter()
                    .find(|org| org.name.eq_ignore_ascii_case(org_name))
            })
            .cloned()
            .ok_or_else(|| {
                format!(
                    "Organization {org_name} is not connected to DevBridge. Add it in Workspace first."
                )
            })?;
        let project = self
            .projects
            .iter()
            .find(|candidate| {
                candidate.org_url.eq_ignore_ascii_case(&org.url)
                    && candidate.name.eq_ignore_ascii_case(project)
            })
            .cloned()
            .ok_or_else(|| {
                format!(
                    "Project {project} is not connected to DevBridge. Choose it in Workspace first."
                )
            })?;
        if !self.selected.contains(&project.key()) {
            return Err(format!(
                "Project {} is known but not synced. Select it in Workspace to open its links.",
                project.name
            ));
        }
        Ok((org, project))
    }

    fn resolve_link(&self, link: &AdoPrLink) -> Result<ResolvedAdoLink, String> {
        let (org, project) =
            self.resolve_org_project(&link.org_url, &link.org_name, &link.project)?;
        let repository = self
            .snapshot(&project.org_url, &project.name)
            .and_then(|snapshot| {
                snapshot
                    .repos
                    .iter()
                    .find(|repo| repo.name.eq_ignore_ascii_case(&link.repository))
            })
            .map(|repo| repo.name.clone())
            .unwrap_or_else(|| link.repository.clone());
        if !self.is_repo_synced(&project.org_url, &project.name, &repository) {
            return Err(format!(
                "Repository {repository} is not synced. Select it in Workspace to open this pull request."
            ));
        }
        Ok(ResolvedAdoLink {
            org,
            project,
            repository,
            id: link.id,
        })
    }

    fn cached_link_pr(&self, link: &ResolvedAdoLink) -> Option<(PullRequest, bool)> {
        let snapshot = self.snapshot(&link.org.url, &link.project.name)?;
        let matches =
            |pr: &&PullRequest| pr.id == link.id && pr.repo.eq_ignore_ascii_case(&link.repository);
        if let Some(pr) = snapshot.prs_open.iter().find(matches) {
            return Some((pr.clone(), false));
        }
        snapshot
            .prs_merged
            .iter()
            .find(matches)
            .map(|pr| (pr.clone(), true))
    }

    /// Clear the global pull-request inbox filters and close their combobox popovers.
    fn reset_pr_filters(&mut self) {
        self.pr_project = None;
        self.pr_repo = None;
        self.pr_author = None;
        self.pr_followed_only = false;
        self.pr_project_filter.close();
        self.pr_repo_filter.close();
        self.pr_author_filter.close();
    }

    /// Clear the three global inbox filters from the summary's **Clear all** action. Sort,
    /// grouping and the list cursor are view controls, not filters, so they stay put.
    pub fn clear_pr_inbox_filters(&mut self) {
        self.reset_pr_filters();
        self.disarm_pr_inbox_auto_load();
        self.request_focus(FocusTarget::PrList);
    }

    /// Toggle the inbox's **Following** chip. This is a local filter over cached rows.
    pub fn toggle_pr_followed_filter(&mut self) {
        self.pr_followed_only = !self.pr_followed_only;
        self.disarm_pr_inbox_auto_load();
    }

    /// Whether this pull request carries an app-local follow marker.
    pub fn is_pr_followed(&self, pr: &PullRequest) -> bool {
        self.followed_prs.contains(&pr.key())
    }

    /// Flip the app-local follow marker for one pull request and persist it. This is an explicit
    /// user action; it never writes to Azure DevOps.
    pub fn toggle_pr_follow(&mut self, pr: &PullRequest) {
        let key = pr.key();
        let follow = !self.followed_prs.contains(&key);
        if self
            .db
            .set_pr_followed(&pr.org_url, &pr.project, pr.id, follow)
            .is_err()
        {
            self.toast("Could not update the followed pull request.", true);
            return;
        }
        if follow {
            self.followed_prs.insert(key);
            self.toast(format!("Following #{}", pr.id), false);
        } else {
            self.followed_prs.remove(&key);
            self.toast(format!("Stopped following #{}", pr.id), false);
        }
    }

    /// Open the inline saved-views popover with an empty name field.
    pub fn open_pr_presets(&mut self) {
        self.pr_preset_name = TextEdit::default();
        self.pr_presets_open = true;
    }

    pub fn close_pr_presets(&mut self) {
        self.pr_presets_open = false;
    }

    /// The **Views** trigger: one press opens, the next closes.
    pub fn toggle_pr_presets(&mut self) {
        if self.pr_presets_open {
            self.close_pr_presets();
        } else {
            self.open_pr_presets();
        }
    }

    /// Whether a saved preset exactly describes the current view, filters, sort and grouping.
    pub fn pr_preset_matches(&self, preset: &PrFilterPreset) -> bool {
        self.pr_view == preset.view
            && self.pr_project == preset.project
            && self.pr_repo == preset.repo
            && self.pr_author == preset.author
            && self.pr_sort == preset.sort
            && self.pr_group == preset.group
    }

    /// Save the current inbox view under the typed name. Duplicate names are ignored and the
    /// list is capped; both limits are re-applied before the one JSON pref is written.
    pub fn save_pr_preset(&mut self) {
        let name: String = self
            .pr_preset_name
            .text
            .trim()
            .chars()
            .take(PR_FILTER_PRESET_NAME_MAX)
            .collect();
        if name.is_empty() {
            return;
        }
        let duplicate = self
            .pr_presets
            .iter()
            .any(|preset| preset.name.to_lowercase() == name.to_lowercase());
        if duplicate {
            self.toast("A saved view with that name already exists.", true);
            return;
        }
        if self.pr_presets.len() >= PR_FILTER_PRESET_LIMIT {
            self.toast(
                format!("You can save up to {PR_FILTER_PRESET_LIMIT} views."),
                true,
            );
            return;
        }
        self.pr_presets.push(PrFilterPreset {
            name,
            view: self.pr_view,
            project: self.pr_project.clone(),
            repo: self.pr_repo.clone(),
            author: self.pr_author.clone(),
            sort: self.pr_sort,
            group: self.pr_group,
        });
        self.pr_presets = normalize_pr_filter_presets(std::mem::take(&mut self.pr_presets));
        self.persist_pr_presets();
        self.pr_preset_name = TextEdit::default();
        self.close_pr_presets();
    }

    /// Apply a saved view. This only changes local filter state, closes the panel and resets the
    /// list cursor; it never starts a fetch or a history page.
    pub fn apply_pr_preset(&mut self, index: usize) {
        let Some(preset) = self.pr_presets.get(index).cloned() else {
            return;
        };
        self.pr_view = preset.view;
        self.pr_project = preset.project;
        self.pr_repo = preset.repo;
        self.pr_author = preset.author;
        self.pr_sort = preset.sort;
        self.pr_group = preset.group;
        self.pr_followed_only = false;
        self.pr_project_filter.close();
        self.pr_repo_filter.close();
        self.pr_author_filter.close();
        self.pr_sort_filter.close();
        self.pr_group_filter.close();
        self.pr_cursor = None;
        self.disarm_pr_inbox_auto_load();
        self.close_pr_presets();
        self.request_focus(FocusTarget::PrList);
    }

    /// Delete one saved view and persist the remaining list.
    pub fn delete_pr_preset(&mut self, index: usize) {
        if index >= self.pr_presets.len() {
            return;
        }
        self.pr_presets.remove(index);
        self.persist_pr_presets();
        self.close_pr_presets();
    }

    fn persist_pr_presets(&mut self) {
        let payload = serde_json::to_string(&self.pr_presets).unwrap_or_default();
        let _ = self.db.set_pref(PR_FILTER_PRESETS_PREF, &payload);
    }

    /// Whether a text field owns focus, so list navigation should move the cursor without
    /// stealing focus back from the page filter or an open combobox search.
    pub fn pr_navigation_field_focused(&self) -> bool {
        self.search.focused
            || self.pr_project_filter.search().focused
            || self.pr_repo_filter.search().focused
            || self.pr_author_filter.search().focused
            || self.pr_sort_filter.search().focused
            || self.pr_group_filter.search().focused
            || self.pr_preset_name.focused
    }

    /// Remember which row the keyboard cursor is on. This never opens detail or starts work.
    pub fn set_pr_cursor(&mut self, key: impl Into<String>) {
        self.pr_cursor = Some(key.into());
    }

    /// The row the list cursor should highlight, falling back to nothing when the row is gone.
    pub fn pr_cursor_matches(&self, pr: &PullRequest) -> bool {
        self.pr_cursor.as_deref() == Some(pr.key().as_str())
    }

    /// Open the compact row `⋯` menu for one PR. The menu only contains actions that already
    /// apply to the row; nothing is written until an item is pressed.
    pub fn open_pr_row_menu(&mut self, pr: &PullRequest) {
        self.pr_row_menu = Some(pr.clone());
    }

    pub fn close_pr_row_menu(&mut self) {
        self.pr_row_menu = None;
    }

    /// Targets for lazy inbox history: every selected project, narrowed to the repositories
    /// still enabled for sync. Building this never reads the network.
    fn pr_inbox_history_targets(&self) -> Vec<PrHistoryTarget> {
        let mut targets = Vec::new();
        for project in self.sidebar_projects() {
            let repos: Vec<String> = self
                .sidebar_repos(&project.org_url, &project.name)
                .into_iter()
                .map(|repo| repo.name.clone())
                .collect();
            if repos.is_empty() {
                continue;
            }
            targets.push(PrHistoryTarget {
                org_url: project.org_url.clone(),
                project: project.name.clone(),
                repos,
            });
        }
        targets
    }

    fn pr_inbox_history_scope(targets: &[PrHistoryTarget]) -> String {
        targets
            .iter()
            .map(PrHistoryTarget::scope)
            .collect::<Vec<_>>()
            .join(";")
    }

    /// Stop automatic history loading until the next scroll. The page filter calls this from its
    /// edit handler, so typing can never start a request even when a filtered list becomes short.
    pub fn disarm_pr_inbox_auto_load(&mut self) {
        self.pr_inbox_scrolled = false;
    }

    /// Explicitly load the next completed-PR page. This is the footer's action and the retry
    /// path; rendering never calls it.
    pub fn load_older_inbox_prs(&mut self) {
        self.load_older_inbox_prs_inner();
    }

    /// Called by the footer's visible callback. Automatic loading only runs after the user has
    /// scrolled the inbox, never merely because a filter changed which rows fit on screen.
    pub fn maybe_load_older_inbox_prs(&mut self) {
        if self.pr_inbox_scrolled && self.pr_inbox_history.error.is_none() {
            self.load_older_inbox_prs_inner();
        }
    }

    /// Retry a failed page from the same cursor.
    pub fn retry_inbox_history(&mut self) {
        self.pr_inbox_history.error = None;
        self.load_older_inbox_prs_inner();
    }

    fn load_older_inbox_prs_inner(&mut self) {
        if self.screen != Screen::PullRequests
            || self.selected_pr.is_some()
            || self.pr_view != PrView::Merged
        {
            return;
        }
        let targets = self.pr_inbox_history_targets();
        if targets.is_empty() {
            self.pr_inbox_history.loading = false;
            self.pr_inbox_history.error = None;
            self.pr_inbox_history.exhausted = true;
            self.pr_inbox_history.capped = false;
            return;
        }
        let scope = Self::pr_inbox_history_scope(&targets);
        if self.pr_inbox_history.scope != scope {
            self.pr_inbox_history = PrInboxHistory {
                scope: scope.clone(),
                ..PrInboxHistory::default()
            };
        }
        if self.pr_inbox_history.loading || self.pr_inbox_history.exhausted {
            return;
        }
        if self.pr_inbox_history.page >= PR_HISTORY_MAX_PAGES {
            self.pr_inbox_history.exhausted = true;
            self.pr_inbox_history.capped = true;
            return;
        }
        let page = self.pr_inbox_history.page;
        self.pr_inbox_history.loading = true;
        self.pr_inbox_history.error = None;
        let Some(backend) = self.backend.clone() else {
            self.pr_inbox_history.loading = false;
            self.pr_inbox_history.error = Some("No Azure DevOps provider is available.".into());
            return;
        };
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-pr-inbox-history".into())
            .spawn(move || {
                let result = load_completed_pr_page(&backend, &targets, page);
                shared.post(Msg::PrInboxHistoryPage {
                    scope,
                    page,
                    result,
                });
            });
        if spawned.is_err() {
            self.pr_inbox_history.loading = false;
            self.pr_inbox_history.error =
                Some("Could not start the completed-pull-request worker.".into());
        }
    }

    /// Older rows that still belong to a selected project, a synced repository, and are not
    /// already in the cached open/merged snapshots. The view, counts and keyboard order all use
    /// this, so a deselected project cannot leak back in.
    pub fn pr_inbox_history_rows_for_view(&self) -> Vec<&PullRequest> {
        let mut rows: Vec<&PullRequest> = Vec::new();
        for pr in &self.pr_inbox_history.rows {
            if self.selected_project(&pr.org_url, &pr.project).is_none()
                || !self.repo_allowed(&pr.org_url, &pr.project, &pr.repo)
                || self.pr_is_cached(pr)
                || rows.iter().any(|existing| existing.key() == pr.key())
            {
                continue;
            }
            rows.push(pr);
        }
        rows
    }

    fn pr_is_cached(&self, pr: &PullRequest) -> bool {
        self.snapshots.values().any(|snapshot| {
            snapshot
                .prs_open
                .iter()
                .chain(snapshot.prs_merged.iter())
                .any(|row| row.key() == pr.key())
        })
    }

    /// Whether a row exists only in lazily loaded history and not in the cached open/merged
    /// snapshots. Those rows carry the Older badge; a cached row stays unmarked.
    pub fn pr_is_history_only(&self, pr: &PullRequest) -> bool {
        !self.pr_is_cached(pr)
            && self
                .pr_inbox_history
                .rows
                .iter()
                .any(|row| row.key() == pr.key())
    }

    /// Navigate through the same path a repository PR click uses: the repository workspace, the
    /// matching Open/Merged queue view, then the normal detail/policy/Jira selection.
    fn show_linked_pr(&mut self, link: &ResolvedAdoLink, pr: &PullRequest, merged: bool) {
        self.pr_view = if merged { PrView::Merged } else { PrView::Open };
        self.reset_pr_filters();
        self.search = TextEdit::default();
        self.repo_pr_filter = if merged {
            RepoPrFilter::Merged
        } else {
            RepoPrFilter::Open
        };
        self.repo_pr_search = TextEdit::default();

        let repository = self
            .snapshot(&link.org.url, &link.project.name)
            .and_then(|snapshot| {
                snapshot
                    .repos
                    .iter()
                    .find(|repo| repo.name.eq_ignore_ascii_case(&link.repository))
            })
            .cloned();
        if let Some(repository) = repository {
            self.set_screen(Screen::Repositories);
            self.select_project(link.org.url.clone(), link.project.name.clone());
            self.select_repo(&repository);
            self.show_repo_pull_requests();
        } else {
            self.set_screen(Screen::PullRequests);
            self.select_project(link.org.url.clone(), link.project.name.clone());
        }
        self.activate_pr(pr);
    }

    /// Insert a directly fetched pull request into the cached snapshot the Pull requests screen
    /// reads, keeping the normal sort order.
    fn cache_linked_pr(&mut self, link: &AdoPrLink, pr: &PullRequest) {
        let key = Snapshot::key(&link.org_url, &link.project);
        let mut snapshot = self.snapshots.remove(&key).unwrap_or_else(|| Snapshot {
            org_url: link.org_url.clone(),
            project: link.project.clone(),
            fetched_at: now_iso(),
            ..Snapshot::default()
        });
        snapshot.prs_open.retain(|row| row.key() != pr.key());
        snapshot.prs_merged.retain(|row| row.key() != pr.key());
        if pr.is_merged() {
            snapshot.prs_merged.push(pr.clone());
            snapshot
                .prs_merged
                .sort_by(|a, b| b.activity_time().cmp(a.activity_time()));
        } else {
            snapshot.prs_open.push(pr.clone());
            snapshot.prs_open.sort_by(|a, b| b.created.cmp(&a.created));
        }
        let _ = self.db.save_snapshot(&snapshot);
        self.snapshots.insert(key, snapshot);
    }

    /// Run a palette result through the same navigation methods a click uses, then close the
    /// palette. Navigation history is recorded by those methods, not here.
    pub fn execute_palette_item(&mut self, item: &PaletteItem, tx: &mut Tx) {
        match item {
            PaletteItem::Command(command) => match command {
                PaletteCommand::Dashboard => self.set_screen(Screen::Dashboard),
                PaletteCommand::Repositories => self.set_screen(Screen::Repositories),
                PaletteCommand::PullRequests => self.set_screen(Screen::PullRequests),
                PaletteCommand::Pipelines => self.set_screen(Screen::Pipelines),
                PaletteCommand::Releases => self.set_screen(Screen::Releases),
                PaletteCommand::Settings => self.open_settings(),
                PaletteCommand::RefreshAll => self.refresh_all(),
                PaletteCommand::AddOrganization => self.open_org_form(),
                PaletteCommand::CycleTheme => self.cycle_theme(tx),
                PaletteCommand::Shortcuts => self.shortcuts_open = true,
                PaletteCommand::OpenAdoLink => {
                    self.open_link_form();
                    tx.focus("ado-link-input", false);
                }
            },
            PaletteItem::Repository(repo) => {
                self.set_screen(Screen::Repositories);
                self.select_project(repo.org_url.clone(), repo.project.clone());
                self.select_repo(repo);
            }
            PaletteItem::PullRequest(pr) => self.open_pr(pr),
            PaletteItem::Pipeline(pipeline) => {
                self.set_screen(Screen::Pipelines);
                self.select_project(pipeline.org_url.clone(), pipeline.project.clone());
                self.select_pipeline(pipeline);
            }
        }
        self.close_palette();
    }

    /// Open a PR on the global Pull requests screen in the view that actually contains it.
    /// Shared by the command palette and the sidebar activity inbox.
    pub fn open_pr(&mut self, pr: &PullRequest) {
        self.set_screen(Screen::PullRequests);
        self.search = TextEdit::default();
        self.select_project(pr.org_url.clone(), pr.project.clone());
        // A merged PR only lists under its own view; open PRs return to the full open list so
        // the detail pane and the list agree. Membership in a cached merged list is
        // authoritative even if the row's status is absent or older.
        let merged = pr.is_merged()
            || self
                .snapshots
                .values()
                .any(|snapshot| snapshot.prs_merged.iter().any(|row| row.key() == pr.key()));
        self.pr_view = if merged { PrView::Merged } else { PrView::Open };
        self.activate_pr(pr);
    }

    pub fn is_favorite(&self, kind: &str, org_url: &str, project: &str, item_id: &str) -> bool {
        // Compare the fields instead of formatting a `favorite_key` for every row on every
        // frame. The stored key is still used when adding or removing a favourite.
        self.favorites.iter().any(|f| {
            f.kind == kind && f.org_url == org_url && f.project == project && f.item_id == item_id
        })
    }

    pub fn toggle_favorite(
        &mut self,
        kind: &str,
        org_url: &str,
        project: &str,
        item_id: &str,
        name: &str,
    ) {
        let key = favorite_key(kind, org_url, project, item_id);
        let exists = self.favorites.iter().any(|f| f.key() == key);
        if exists {
            self.favorites.retain(|f| f.key() != key);
            let fav = Favorite {
                kind: kind.into(),
                org_url: org_url.into(),
                project: project.into(),
                item_id: item_id.into(),
                name: name.into(),
            };
            let _ = self.db.set_favorite(&fav, false);
            self.toast(format!("Removed {name} from favourites"), false);
        } else {
            let fav = Favorite {
                kind: kind.into(),
                org_url: org_url.into(),
                project: project.into(),
                item_id: item_id.into(),
                name: name.into(),
            };
            let _ = self.db.set_favorite(&fav, true);
            self.favorites.insert(0, fav);
            self.toast(format!("Added {name} to favourites"), false);
        }
    }

    pub fn touch_recent(
        &mut self,
        kind: &str,
        org_url: &str,
        project: &str,
        item_id: &str,
        name: &str,
    ) {
        let recent = Recent {
            kind: kind.into(),
            org_url: org_url.into(),
            project: project.into(),
            item_id: item_id.into(),
            name: name.into(),
            accessed_at: now_iso(),
        };
        let _ = self.db.touch_recent(&recent);
        let key = recent.key();
        self.recents.retain(|r| r.key() != key);
        self.recents.insert(0, recent);
        if self.recents.len() > 40 {
            self.recents.truncate(40);
        }
    }

    /// Open the release explorer's list, loading cached rows immediately and revalidating stale
    /// data in the background. Safe to call from navigation and polling.
    pub fn ensure_releases_loaded(&mut self) {
        self.load_releases(false);
    }

    pub fn refresh_releases(&mut self) {
        self.load_releases(true);
    }

    /// Release candidates that are still "active" for the Dashboard.
    ///
    /// The list endpoint has no explicit released/superseded state, so this uses version order:
    /// a candidate is inactive once any stable platform release at the same or a newer version
    /// exists. Candidates newer than the newest stable release (or every candidate when nothing
    /// stable is known) are active, newest first. The Releases screen keeps its full list.
    pub fn dashboard_active_releases(&self) -> Vec<&ReleaseManifest> {
        let newest_stable = self
            .releases
            .releases
            .iter()
            .filter(|release| release.is_stable())
            .max_by(|a, b| compare_versions(&a.version, &b.version));
        let mut active: Vec<&ReleaseManifest> = self
            .releases
            .releases
            .iter()
            .filter(|release| !release.is_stable())
            .filter(|release| {
                newest_stable.is_none_or(|stable| {
                    compare_versions(&release.version, &stable.version).is_gt()
                })
            })
            .collect();
        active.sort_by(|a, b| compare_versions(&b.version, &a.version));
        active
    }

    fn release_list_cache_key(&self) -> String {
        format!("release-list|{}", self.release_tracker_base)
    }

    fn release_tracker_client(&self) -> Result<ReleaseTrackerClient, String> {
        ReleaseTrackerClient::new(&self.release_tracker_base).map_err(|err| err.message())
    }

    fn load_releases(&mut self, force: bool) {
        if self.releases.loading {
            return;
        }
        if self.releases.releases.is_empty() {
            let cache_key = self.release_list_cache_key();
            if let Ok(Some(payload)) = self.db.cache_get(&cache_key)
                && let Ok(cache) = serde_json::from_str::<ReleaseListCache>(&payload)
            {
                let mut releases = cache.releases;
                releases.retain(|release| {
                    crate::release_tracker::is_platform_version(&release.version)
                });
                releases.sort_by(|a, b| compare_versions(&b.version, &a.version));
                self.releases.releases = releases;
                self.releases.fetched_at = Some(cache.fetched_at);
            }
        }
        let stale = force
            || self
                .releases
                .fetched_at
                .as_deref()
                .and_then(age_secs)
                .is_none_or(|age| age >= RELEASE_LIST_TTL_SECS);
        if !stale {
            self.load_release_jira_refs();
            return;
        }
        if !release_network_enabled() {
            self.releases.loading = false;
            return;
        }
        let client = match self.release_tracker_client() {
            Ok(client) => client,
            Err(error) => {
                self.releases.error = Some(error);
                self.next_release_refresh = Some(self.last_poll + 30.0);
                return;
            }
        };
        self.releases.loading = true;
        self.releases.error = None;
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("devbridge-releases".into())
            .spawn(move || {
                let result = client.releases().map_err(|err| err.message());
                shared.post(Msg::Releases(result));
            })
            .ok();
    }

    /// Batch Jira release-item references for the visible list rows. Cached per version.
    pub fn load_release_jira_refs(&mut self) {
        let versions: Vec<String> = self
            .releases
            .releases
            .iter()
            .take(40)
            .map(|release| release.version.clone())
            .collect();
        self.fetch_release_jira_refs(versions);
    }

    fn fetch_release_jira_refs(&mut self, versions: Vec<String>) {
        if self.releases.jira_refs_loading {
            return;
        }
        let base = self.release_tracker_base.clone();
        let mut fetch = Vec::new();
        for version in versions {
            let version = version.trim().to_string();
            if version.is_empty() || self.releases.jira_references.contains_key(&version) {
                continue;
            }
            let cache_key = format!("release-jira-ref|{base}|{version}");
            let cached = self
                .db
                .cache_get(&cache_key)
                .ok()
                .flatten()
                .and_then(|payload| serde_json::from_str::<ReleaseJiraRefCache>(&payload).ok());
            if let Some(cache) = cached {
                let fresh =
                    age_secs(&cache.fetched_at).is_some_and(|age| age < RELEASE_JIRA_REFS_TTL_SECS);
                self.releases
                    .jira_references
                    .insert(version.clone(), cache.reference);
                if fresh {
                    continue;
                }
            }
            fetch.push(version);
        }
        if fetch.is_empty() {
            return;
        }
        if !release_network_enabled() {
            self.releases.jira_refs_loading = false;
            return;
        }
        let client = match self.release_tracker_client() {
            Ok(client) => client,
            Err(error) => {
                self.releases.jira_refs_error = Some(error);
                return;
            }
        };
        self.releases.jira_refs_loading = true;
        self.releases.jira_refs_error = None;
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("devbridge-release-jira-refs".into())
            .spawn(move || {
                let result = client.jira_references(&fetch).map_err(|err| err.message());
                shared.post(Msg::ReleaseJiraRefs(result));
            })
            .ok();
    }

    pub fn select_release(&mut self, version: &str) {
        let version = version.trim();
        if version.is_empty() {
            return;
        }
        if self.selected_release.as_deref() == Some(version)
            && self
                .release_detail
                .as_ref()
                .is_some_and(|detail| detail.version == version && !detail.loading)
        {
            return;
        }
        self.begin_navigation(false);
        self.selected_release = Some(version.to_string());
        self.reset_release_filters();
        self.load_release_detail(version, false);
        self.request_focus(FocusTarget::ReleaseDetail);
    }

    pub fn release_service_collapsed(
        &self,
        version: &str,
        service: &str,
        default_collapsed: bool,
    ) -> bool {
        let key = format!("{version}|{service}");
        if self.expanded_release_services.contains(&key) {
            false
        } else if self.collapsed_release_services.contains(&key) {
            true
        } else {
            default_collapsed
        }
    }

    pub fn toggle_release_service(
        &mut self,
        version: &str,
        service: &str,
        default_collapsed: bool,
    ) {
        let key = format!("{version}|{service}");
        if self.release_service_collapsed(version, service, default_collapsed) {
            self.collapsed_release_services.remove(&key);
            self.expanded_release_services.insert(key);
        } else {
            self.expanded_release_services.remove(&key);
            self.collapsed_release_services.insert(key);
        }
    }

    pub fn close_release(&mut self) {
        if self.selected_release.is_none() && self.release_detail.is_none() {
            return;
        }
        self.begin_navigation(false);
        self.selected_release = None;
        self.release_detail = None;
        self.reset_release_filters();
        self.request_focus(FocusTarget::ReleaseList);
    }

    /// Reset every detail-only filter when a release opens or closes. The release list's own
    /// search field is separate and intentionally untouched.
    fn reset_release_filters(&mut self) {
        // The list filter selects which release to open; it must not hide that release's
        // evidence after the drill-down. The topbar field filters the detail once open.
        self.search = TextEdit::default();
        self.release_detail_tab = ReleaseDetailTab::Services;
        self.release_service_filter = ReleaseServiceFilter::All;
        self.release_pr_state_filter = ReleasePrStateFilter::All;
        self.release_pr_jira_filter = ReleasePrJiraFilter::All;
        self.release_service_filters_expanded = false;
        // Maintenance PRs are hidden by default; never carry an override into another release.
        self.release_show_maintenance_prs = false;
        self.release_jira_fix_filter = None;
        self.release_jira_status_filter = None;
        self.release_jira_filters_expanded = false;
    }

    /// The persisted Jira component names that scope the release Jira view.
    pub fn release_platform_components(&self) -> Vec<String> {
        parse_component_filter(&self.jira.platform_components.text)
    }

    pub fn reload_release_detail(&mut self) {
        if let Some(version) = self.selected_release.clone() {
            self.load_release_detail(&version, true);
        }
    }

    pub fn refresh_release_jira_gap(&mut self) {
        self.load_release_jira_gap_inner(true);
    }

    fn load_release_detail(&mut self, version: &str, force: bool) {
        let version = version.trim().to_string();
        if version.is_empty() {
            return;
        }
        if self
            .release_detail
            .as_ref()
            .is_some_and(|detail| detail.version == version && detail.loading)
            && !force
        {
            return;
        }
        if !force
            && self.release_detail.as_ref().is_some_and(|detail| {
                detail.version == version
                    && detail.detail.is_some()
                    && detail
                        .fetched_at
                        .as_deref()
                        .and_then(age_secs)
                        .is_some_and(|age| age < RELEASE_DETAIL_TTL_SECS)
            })
        {
            self.load_release_jira_gap();
            return;
        }
        let base = self.release_tracker_base.clone();
        let cache_key = format!("release-detail|{base}|{version}");
        let mut next = ReleaseDetailState {
            version: version.clone(),
            ..ReleaseDetailState::default()
        };
        if let Ok(Some(payload)) = self.db.cache_get(&cache_key)
            && let Ok(cache) = serde_json::from_str::<ReleaseDetailCache>(&payload)
            && cache.detail.version == version
        {
            next.detail = Some(cache.detail);
            next.fetched_at = Some(cache.fetched_at);
        }
        let stale = force
            || next
                .fetched_at
                .as_deref()
                .and_then(age_secs)
                .is_none_or(|age| age >= RELEASE_DETAIL_TTL_SECS);
        if next.detail.is_some() && !stale {
            self.release_detail = Some(next);
            self.load_release_jira_gap();
            return;
        }
        if !release_network_enabled() {
            next.loading = false;
            self.release_detail = Some(next);
            return;
        }
        let client = match self.release_tracker_client() {
            Ok(client) => client,
            Err(error) => {
                next.loading = false;
                next.error = Some(error);
                self.release_detail = Some(next);
                return;
            }
        };
        next.loading = true;
        self.release_detail = Some(next);
        let shared = Arc::clone(&self.shared);
        let requested = version.clone();
        thread::Builder::new()
            .name("devbridge-release-detail".into())
            .spawn(move || {
                let result = client.release(&requested).map_err(|err| err.message());
                shared.post(Msg::ReleaseDetail {
                    version: requested,
                    result,
                });
            })
            .ok();
        self.fetch_release_jira_refs(vec![version]);
    }

    /// Load (or revalidate) the Jira fix-version issues for the selected release and subtract
    /// keys that a release PR already links.
    pub fn load_release_jira_gap(&mut self) {
        self.load_release_jira_gap_inner(false);
    }

    fn load_release_jira_gap_inner(&mut self, force: bool) {
        let components = self.release_platform_components();
        let Some(view) = &self.release_detail else {
            return;
        };
        let version = view.version.clone();
        let fix_versions = view
            .detail
            .as_ref()
            .map(ReleaseDetail::fix_versions)
            .unwrap_or_default();
        if fix_versions.is_empty() {
            if let Some(view) = &mut self.release_detail {
                view.gap.checked = true;
                view.gap.loading = false;
                view.gap.fix_versions = fix_versions;
                view.gap.components = components;
                view.gap.issues.clear();
                view.gap.error = None;
            }
            return;
        }
        if !force
            && self.release_detail.as_ref().is_some_and(|view| {
                view.gap.checked
                    && !view.gap.loading
                    && view.gap.fix_versions == fix_versions
                    && view.gap.components == components
                    && view
                        .gap
                        .fetched_at
                        .as_deref()
                        .and_then(age_secs)
                        .is_some_and(|age| age < RELEASE_JIRA_GAP_TTL_SECS)
            })
        {
            return;
        }
        if !self.jira.enabled
            || self.jira.base_url.text.trim().is_empty()
            || self.jira.email.text.trim().is_empty()
        {
            if let Some(view) = &mut self.release_detail {
                view.gap.checked = true;
                view.gap.loading = false;
                view.gap.fix_versions = fix_versions;
                view.gap.components = components;
            }
            return;
        }
        if self.jira_token.is_none() {
            if !self.jira_token_checked {
                self.load_jira_token();
                if let Some(view) = &mut self.release_detail {
                    view.gap.checked = false;
                    view.gap.loading = true;
                }
            } else if let Some(view) = &mut self.release_detail {
                view.gap.checked = true;
                view.gap.loading = false;
                view.gap.fix_versions = fix_versions;
                view.gap.components = components;
            }
            return;
        }
        if view.gap.loading
            && !force
            && view.gap.fix_versions == fix_versions
            && view.gap.components == components
        {
            return;
        }
        let base = self.release_tracker_base.clone();
        let fix_key = fix_versions.join(",");
        let component_key = components.join(",");
        let cache_key = format!("release-jira-gap|{base}|{version}|{fix_key}|{component_key}");
        let cached = self
            .db
            .cache_get(&cache_key)
            .ok()
            .flatten()
            .and_then(|payload| serde_json::from_str::<ReleaseJiraGapCache>(&payload).ok());
        let fresh = cached
            .as_ref()
            .and_then(|cache| age_secs(&cache.fetched_at))
            .is_some_and(|age| age < RELEASE_JIRA_GAP_TTL_SECS);
        if let Some(cache) = &cached {
            if let Some(view) = &mut self.release_detail {
                view.gap.issues =
                    filter_release_jira_items(&cache.issues, &fix_versions, &components);
                view.gap.fetched_at = Some(cache.fetched_at.clone());
                view.gap.fix_versions = fix_versions.clone();
                view.gap.components = components.clone();
                view.gap.checked = true;
                view.gap.error = None;
            }
            if fresh && !force {
                return;
            }
        }
        let Some(client) = self.jira_client() else {
            if let Some(view) = &mut self.release_detail {
                view.gap.loading = false;
                view.gap.checked = true;
                view.gap.error =
                    Some("Jira is enabled but the saved token could not be used.".into());
            }
            return;
        };
        if !release_network_enabled() {
            if let Some(view) = &mut self.release_detail {
                view.gap.loading = false;
                view.gap.checked = true;
            }
            let _ = client;
            return;
        }
        let projects = self.jira.projects.text.clone();
        let jql = jira_release_jql(&projects, &fix_versions, &components);
        if jql.is_empty() {
            if let Some(view) = &mut self.release_detail {
                view.gap.loading = false;
                view.gap.checked = true;
            }
            return;
        }
        if let Some(view) = &mut self.release_detail {
            view.gap.loading = true;
            view.gap.error = None;
            view.gap.fix_versions = fix_versions.clone();
            view.gap.components = components.clone();
        }
        let shared = Arc::clone(&self.shared);
        let requested = version.clone();
        let requested_versions = fix_versions.clone();
        let requested_components = components.clone();
        thread::Builder::new()
            .name("devbridge-release-jira-gap".into())
            .spawn(move || {
                let result = client
                    .search(&jql, 100)
                    .map(|issues| issues.iter().map(ReleaseJiraItem::from).collect::<Vec<_>>())
                    .map(|issues| {
                        filter_release_jira_items(
                            &issues,
                            &requested_versions,
                            &requested_components,
                        )
                    })
                    .map_err(|err| err.message());
                shared.post(Msg::ReleaseJiraGap {
                    version: requested,
                    fix_versions: requested_versions,
                    components: requested_components,
                    result,
                });
            })
            .ok();
    }

    pub fn save_release_tracker(&mut self) {
        let input = self.release_tracker_url.text.trim().to_string();
        match crate::release_tracker::normalize_base_url(&input) {
            Ok(base) => {
                let changed = base != self.release_tracker_base;
                self.release_tracker_base = base.clone();
                self.release_tracker_url = TextEdit::new(base.clone());
                let _ = self.db.set_pref("release_tracker_url", &base);
                self.release_tracker_status = Some((true, "ReleaseTracker URL saved.".into()));
                if changed {
                    self.release_tracker_verified_at = None;
                    self.releases = ReleaseListState::default();
                    self.release_detail = None;
                    self.selected_release = None;
                    self.reset_release_filters();
                    self.next_release_refresh = None;
                }
                if self.screen == Screen::Releases {
                    self.ensure_releases_loaded();
                }
            }
            Err(err) => {
                self.release_tracker_status = Some((false, err.message()));
            }
        }
    }

    /// Explicitly test the saved ReleaseTracker URL with the same bounded list read the Releases
    /// screen uses. Nothing runs during render or refresh.
    pub fn test_release_tracker(&mut self) {
        if self.release_tracker_checking {
            return;
        }
        if !release_network_enabled() {
            self.release_tracker_verified_at = Some(now_iso());
            self.release_tracker_status = Some((
                true,
                "URL is valid. Network checks are disabled in tests.".into(),
            ));
            return;
        }
        let client = match self.release_tracker_client() {
            Ok(client) => client,
            Err(error) => {
                self.release_tracker_status = Some((false, error));
                return;
            }
        };
        self.release_tracker_checking = true;
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-release-tracker-test".into())
            .spawn(move || {
                let result = client
                    .releases()
                    .map(|releases| releases.len())
                    .map_err(|err| err.message());
                shared.post(Msg::ReleaseTrackerChecked(result));
            });
        if spawned.is_err() {
            self.release_tracker_checking = false;
            self.release_tracker_status = Some((
                false,
                "Could not start the ReleaseTracker test worker.".into(),
            ));
        }
    }

    pub fn set_screen(&mut self, screen: Screen) {
        self.close_sidebar_popovers();
        self.pr_action_menu = None;
        self.pr_action = None;
        self.pr_reviewers_form = None;
        self.reset_jira_interaction();
        if self.screen == screen {
            if self.diff_view.is_some() {
                // Selecting the current section leaves the diff for its pull-request overview
                // without stacking a duplicate history entry.
                self.clear_diff_context();
                self.pr_tab = PrTab::Overview;
                self.request_focus(self.pr_detail_focus());
            }
            return;
        }
        self.begin_navigation(true);
        self.clear_diff_context();
        self.pr_tab = PrTab::Overview;
        if self.screen == Screen::Repositories
            && screen != Screen::Repositories
            && let Some(key) = self.selected_repo.clone()
            && let Some(state) = self.repo_explorer.get_mut(&key)
        {
            state.find.reset();
        }
        self.screen = screen;
        self.search = TextEdit::default();
        self.run_view = None;
        self.trigger = None;
        self.confirm_cancel = None;
        if screen == Screen::Setup {
            self.clear_history();
        }
        let target = match screen {
            Screen::Dashboard => Some(FocusTarget::Dashboard),
            Screen::PullRequests => Some(FocusTarget::PrList),
            Screen::Pipelines => Some(FocusTarget::PipelineList),
            Screen::Releases => Some(if self.selected_release.is_some() {
                FocusTarget::ReleaseDetail
            } else {
                FocusTarget::ReleaseList
            }),
            Screen::Repositories => Some(FocusTarget::SidebarRepositories),
            Screen::Setup => None,
        };
        if let Some(target) = target {
            self.request_focus(target);
        }
        if screen == Screen::Releases {
            self.ensure_releases_loaded();
            if let Some(version) = self.selected_release.clone() {
                self.load_release_detail(&version, false);
            }
        }
        if matches!(screen, Screen::PullRequests | Screen::Repositories) {
            self.load_jira_for_visible_prs();
        }
        if screen == Screen::Repositories && self.selected_repo.is_none() {
            let first = self
                .scoped_projects()
                .iter()
                .filter_map(|project| self.snapshot(&project.org_url, &project.name))
                .flat_map(|snapshot| snapshot.repos.iter())
                .filter(|repo| self.is_repo_synced(&repo.org_url, &repo.project, &repo.name))
                .min_by_key(|repo| {
                    (
                        repo.org_name.to_ascii_lowercase(),
                        repo.project.to_ascii_lowercase(),
                        repo.name.to_ascii_lowercase(),
                    )
                })
                .cloned();
            if let Some(repo) = first {
                self.select_repo(&repo);
            }
        } else if screen == Screen::Repositories {
            self.request_focus(if self.selected_pr.is_some() {
                FocusTarget::RepoPrDetail
            } else if self.repo_mode == RepoMode::PullRequests {
                FocusTarget::RepoPrQueue
            } else {
                FocusTarget::RepositoryDetail
            });
        }
    }

    pub fn select_org(&mut self, org: Option<String>) {
        self.begin_navigation(false);
        self.clear_diff_context();
        self.scope_org = org;
        self.scope_project = None;
        self.reset_pr_filters();
        self.pipeline_project = None;
        self.selected_repo = None;
        self.repo_mode = RepoMode::Overview;
        self.repo_actions_menu = false;
        self.selected_pipeline = None;
        self.selected_pipeline_run = None;
        self.selected_pr = None;
        self.pr_detail = None;
        self.pr_comments = None;
        self.pr_tab = PrTab::Overview;
        self.pr_commits = None;
        self.pr_updates = None;
        self.run_view = None;
    }

    pub fn select_project(&mut self, org_url: String, project: String) {
        self.begin_navigation(false);
        self.clear_diff_context();
        self.scope_org = Some(org_url);
        self.scope_project = Some(project);
        self.reset_pr_filters();
        self.pipeline_project = None;
        self.selected_repo = None;
        self.repo_mode = RepoMode::Overview;
        self.repo_actions_menu = false;
        self.selected_pipeline = None;
        self.selected_pipeline_run = None;
        self.selected_pr = None;
        self.pr_detail = None;
        self.pr_comments = None;
        self.pr_tab = PrTab::Overview;
        self.pr_commits = None;
        self.pr_updates = None;
        self.run_view = None;
    }

    pub fn probe_environment(&mut self) {
        self.env_probe_started = true;
        self.env_probe_seq = self.env_probe_seq.wrapping_add(1);
        let seq = self.env_probe_seq;
        let shared = Arc::clone(&self.shared);
        let method = self.auth_method;
        let org_url = self.orgs.first().map(|org| org.url.clone());
        thread::Builder::new()
            .name("devbridge-env".into())
            .spawn(move || {
                // Re-detect the CLI on the worker: it may have been installed since launch.
                crate::az_rest::AuthConfig::shared().configure(method);
                let env = match method {
                    AuthMethod::AzureCli => Az::probe_environment(),
                    AuthMethod::Pat => probe_pat_environment(org_url.as_deref()),
                };
                shared.post(Msg::Environment { seq, method, env });
            })
            .ok();
    }

    /// Whether a modal or transient overlay owns the keyboard. The update prompt is separate:
    /// it can stack over Settings after an explicit manual check and is checked earlier in the
    /// UI key path.
    pub(crate) fn modal_overlay_open(&self) -> bool {
        self.setup_welcome.open
            || self.show_setup_tips
            || self.palette_open
            || self.settings_open
            || self.shortcuts_open
            || self.confirm_remove_org.is_some()
            || self.trigger.is_some()
            || self.confirm_cancel.is_some()
            || self.org_form.open
            || self.confirm_reject.is_some()
            || self.pr_action_menu.is_some()
            || self.pr_row_menu.is_some()
            || self.repo_actions_menu
            || self.workspace_menu
            || self.sidebar_rail_repos
            || self.sidebar_menu.is_some()
            || self.pr_action.is_some()
            || self.pr_create.is_some()
            || self.jira_create.is_some()
            || self.pr_reviewers_form.is_some()
            || self.merge_form.is_some()
            || self.link_form.open
    }

    /// Check GitHub Releases explicitly from Settings → About. The network request runs on a
    /// worker thread; the result arrives through `Msg::UpdateChecked`.
    pub fn check_for_updates(&mut self) {
        self.start_update_check(true);
    }

    fn start_update_check(&mut self, manual: bool) {
        if self.update.phase.busy() {
            return;
        }
        if self.update.phase == UpdatePhase::Ready {
            if manual {
                self.update.modal_open = true;
            }
            return;
        }
        if !update_network_enabled() {
            self.update.phase = UpdatePhase::Error;
            self.update.manual = manual;
            self.update.error = Some("Update checks are disabled in automated tests.".into());
            self.update.modal_open = false;
            return;
        }
        self.update.phase = UpdatePhase::Checking;
        self.update.manual = manual;
        self.update.error = None;
        self.update.modal_open = false;
        self.update.staged = None;
        self.update.install_when_ready = false;
        self.update.next_auto_check = None;
        let checked_at = now_iso();
        self.update.last_checked = Some(checked_at.clone());
        let _ = self.db.set_pref(UPDATE_LAST_CHECK_PREF, &checked_at);

        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-update-check".into())
            .spawn(move || {
                let result = updater::fetch_latest();
                shared.post(Msg::UpdateChecked { manual, result });
            });
        if spawned.is_err() {
            self.update.phase = UpdatePhase::Error;
            self.update.error =
                Some("Could not start the update check. Try again from Settings.".into());
        }
    }

    /// The prompt's one-click action: download, verify and then install/restart as soon as the
    /// verified build is staged. The user's click is the explicit install authorization; `poll`
    /// performs the install so no render path ever starts a process.
    pub fn update_and_restart(&mut self) {
        if self.update.phase != UpdatePhase::Available {
            return;
        }
        let Some(release) = self.update.release.clone() else {
            return;
        };
        self.begin_update_download(release);
    }

    fn begin_update_download(&mut self, release: Release) {
        self.update.install_when_ready = true;
        if !update_network_enabled() {
            self.update.install_when_ready = false;
            self.update.phase = UpdatePhase::Error;
            self.update.error = Some("Update downloads are disabled in automated tests.".into());
            self.update.modal_open = true;
            return;
        }
        self.update.phase = UpdatePhase::Downloading;
        self.update.manual = true;
        self.update.error = None;
        self.update.staged = None;
        self.update.modal_open = true;

        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-update-download".into())
            .spawn(move || {
                let result = updater::download_and_stage(&release);
                shared.post(Msg::UpdateDownloaded(result));
            });
        if spawned.is_err() {
            self.update.phase = UpdatePhase::Error;
            self.update.error =
                Some("Could not start the update download. Try again from Settings.".into());
        }
    }

    /// Spawn the detached installer and ask the app to quit through Rune's request channel. The
    /// helper waits for this process to exit before replacing the bundle or executable.
    pub fn install_update(&mut self, tx: &mut Tx) {
        self.update.install_when_ready = false;
        let Some(staged) = self.update.staged.as_ref() else {
            return;
        };
        if !update_network_enabled() {
            self.update.phase = UpdatePhase::Error;
            self.update.error = Some("Installing updates is disabled in automated tests.".into());
            self.update.modal_open = true;
            return;
        }
        match staged.install() {
            Ok(installer) => {
                self.update.installer = Some(installer);
                self.update.phase = UpdatePhase::Ready;
                self.update.error = None;
                tx.quit();
            }
            Err(error) => {
                self.update.phase = UpdatePhase::Error;
                self.update.error = Some(error);
                self.update.modal_open = true;
            }
        }
    }

    /// Hide the update prompt. Downloads cannot be dismissed mid-flight; the explicit Later
    /// action stays available once the build is staged.
    pub fn dismiss_update(&mut self) {
        if self.update.phase == UpdatePhase::Downloading {
            return;
        }
        self.update.install_when_ready = false;
        self.update.modal_open = false;
    }

    /// Remember the offered version so an automatic check does not prompt for it again. A manual
    /// check still opens the prompt, matching an explicit request for the latest release.
    pub fn skip_update(&mut self) {
        if self.update.phase != UpdatePhase::Available {
            return;
        }
        self.update.install_when_ready = false;
        if let Some(version) = self
            .update
            .release
            .as_ref()
            .and_then(|release| release.version().ok())
            .map(|version| version.to_string())
        {
            self.update.skipped_version = Some(version.clone());
            let _ = self.db.set_pref(UPDATE_SKIPPED_VERSION_PREF, &version);
        }
        self.update.modal_open = false;
    }

    /// Retry the failed step without inventing a second release: re-check when only the metadata
    /// request failed, otherwise download and verify the release again.
    pub fn retry_update(&mut self) {
        if self.update.phase != UpdatePhase::Error {
            return;
        }
        if self.update.staged.is_some() {
            self.update.modal_open = true;
            return;
        }
        if let Some(release) = self.update.release.clone() {
            self.begin_update_download(release);
        } else {
            self.start_update_check(true);
        }
    }

    /// Reopen the prompt for an already fetched release, for Settings → About.
    pub fn open_update_prompt(&mut self) {
        if self.update.release.is_some() {
            self.update.modal_open = true;
        }
    }

    pub fn set_update_auto_check(&mut self, enabled: bool) {
        if self.update.auto_check == enabled {
            return;
        }
        self.update.auto_check = enabled;
        self.update.next_auto_check = None;
        let _ = self
            .db
            .set_pref(UPDATE_AUTO_CHECK_PREF, if enabled { "1" } else { "0" });
    }

    /// Arm the automatic check from `poll`, never from render. It waits for the startup delay and
    /// then keeps to one check per hour, including failed and manually requested checks.
    fn update_check_due(&mut self, now: f64, tx: &mut Tx) -> bool {
        if automatic_update_checks_disabled() || !self.automatic_update_check_allowed() {
            self.update.next_auto_check = None;
            return false;
        }
        let due = match self.update.next_auto_check {
            Some(due) => due,
            None => {
                let delay = self
                    .update
                    .last_checked
                    .as_deref()
                    .and_then(age_secs)
                    .map(|age| {
                        (UPDATE_CHECK_INTERVAL_SECS - age as f64).max(UPDATE_STARTUP_DELAY_SECS)
                    })
                    .unwrap_or(UPDATE_STARTUP_DELAY_SECS);
                let due = now + delay;
                self.update.next_auto_check = Some(due);
                due
            }
        };
        if now >= due {
            self.update.next_auto_check = None;
            self.start_update_check(false);
            true
        } else {
            tx.wake_at(due);
            false
        }
    }

    /// Automatic checks stay off during first-run onboarding and while an update is already
    /// staged or a check/download is in flight. Manual checks from Settings bypass this gate.
    fn automatic_update_check_allowed(&self) -> bool {
        self.update.auto_check
            && self.screen != Screen::Setup
            && !self.update.phase.busy()
            && self.update.phase != UpdatePhase::Ready
    }

    pub fn open_settings(&mut self) {
        self.settings_open = true;
        self.settings_search = TextEdit::default();
        self.clear_pending_focus();
        if matches!(
            self.settings_category,
            SettingsCategory::Storage | SettingsCategory::About
        ) {
            self.refresh_cache_stats();
        }
        if self.jira.enabled && self.jira_token.is_none() && !self.jira_token_checked {
            self.load_jira_token();
        }
        if self.deep_links.enabled || self.settings_category == SettingsCategory::Links {
            self.probe_deep_links();
        }
    }

    pub fn open_settings_category(&mut self, category: SettingsCategory) {
        self.settings_category = category;
        if category == SettingsCategory::Links {
            self.probe_deep_links();
        }
        if matches!(
            category,
            SettingsCategory::Storage | SettingsCategory::About
        ) {
            self.refresh_cache_stats();
        }
    }

    /// Re-read the cache aggregate outside the render path. The poll loop calls this while the
    /// Settings cache card is visible; opening the card and clearing the cache refresh it once.
    fn refresh_cache_stats(&mut self) {
        self.cache_stats = self.db.cache_stats().unwrap_or_default();
        self.cache_stats_at = Some(self.last_poll);
    }

    /// Ask for confirmation before installing the platform router. The explanation lives in the
    /// Links settings card; no system change happens until `confirm_deep_link_setup`.
    pub fn begin_deep_link_setup(&mut self) {
        if !crate::deep_links::supported() {
            return;
        }
        self.deep_links.confirm = true;
        self.deep_links.notice = None;
        self.deep_links.snippet = None;
        self.probe_deep_links();
    }

    pub fn cancel_deep_link_setup(&mut self) {
        self.deep_links.confirm = false;
    }

    /// Install the router / register `devbridge://`, off the UI thread. The reply is applied by
    /// `Msg::DeepLinkSetup`.
    pub fn confirm_deep_link_setup(&mut self) {
        if !self.deep_links.confirm || self.deep_links.busy {
            return;
        }
        self.deep_links.confirm = false;
        if !crate::deep_links::supported() {
            self.deep_links.notice = Some((
                false,
                "Link routing is available on macOS and Windows only.".into(),
            ));
            return;
        }
        if rune::is_headless() {
            self.deep_links.notice = Some((
                false,
                "Link routing setup is not available in a headless DevBridge run.".into(),
            ));
            return;
        }
        self.deep_links.busy = true;
        self.deep_links.notice = None;
        let fallback = self.deep_links.fallback_browser.clone();
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-deep-links".into())
            .spawn(move || {
                let result = crate::deep_links::setup(fallback.as_deref());
                shared.post(Msg::DeepLinkSetup(result));
            });
        if spawned.is_err() {
            self.deep_links.busy = false;
            self.deep_links.notice = Some((
                false,
                "Could not start the link-routing worker. Try again.".into(),
            ));
        }
    }

    /// Turn routing off. On macOS a managed config is removed when Finicky is no longer the
    /// default browser; while Finicky is still default it becomes a pass-through so links never
    /// vanish. On Windows the per-user `devbridge://` scheme is removed.
    pub fn disable_deep_links(&mut self) {
        if self.deep_links.busy {
            return;
        }
        self.deep_links.enabled = false;
        self.deep_links.confirm = false;
        self.deep_links.snippet = None;
        let _ = self.db.set_pref("deep_links_enabled", "0");
        if !crate::deep_links::supported() {
            return;
        }
        if rune::is_headless() {
            self.deep_links.notice = Some((true, "Link routing is off.".into()));
            return;
        }
        self.deep_links.busy = true;
        let fallback = self.deep_links.fallback_browser.clone();
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-deep-links-disable".into())
            .spawn(move || {
                let result = crate::deep_links::disable(fallback.as_deref());
                shared.post(Msg::DeepLinkDisabled(result));
            });
        if spawned.is_err() {
            self.deep_links.busy = false;
            self.deep_links.notice = Some((
                false,
                "Could not start the link-routing worker. Try again.".into(),
            ));
        }
    }

    /// Install Browser Tamer with winget after an explicit click, off the UI thread.
    pub fn install_browser_tamer(&mut self) {
        if self.deep_links.installing || rune::is_headless() || !cfg!(windows) {
            return;
        }
        self.deep_links.installing = true;
        self.deep_links.notice = None;
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-browser-tamer".into())
            .spawn(move || {
                let result = crate::deep_links::install_browser_tamer();
                shared.post(Msg::BrowserTamerInstall(result));
            });
        if spawned.is_err() {
            self.deep_links.installing = false;
            self.deep_links.notice = Some((
                false,
                "Could not start the Browser Tamer installer. Try again.".into(),
            ));
        }
    }

    pub fn recheck_deep_links(&mut self) {
        self.deep_links.checking = false;
        self.deep_links.notice = None;
        self.probe_deep_links();
    }

    fn probe_deep_links(&mut self) {
        if !crate::deep_links::supported() || rune::is_headless() || self.deep_links.checking {
            return;
        }
        self.deep_links.checking = true;
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-deep-link-probe".into())
            .spawn(move || shared.post(Msg::DeepLinkStatus(crate::deep_links::probe())));
        if spawned.is_err() {
            self.deep_links.checking = false;
        }
    }

    /// Open Finicky so its first-run window can offer to become the default browser.
    pub fn open_finicky(&mut self) {
        if rune::is_headless() {
            return;
        }
        let app = self
            .deep_links
            .status
            .as_ref()
            .and_then(|status| status.finicky_app.clone());
        if let Some(app) = app {
            let _ = std::process::Command::new("/usr/bin/open").arg(app).spawn();
        }
    }

    /// Open Browser Tamer so the user can add the DevBridge custom browser and set it default.
    pub fn open_browser_tamer(&mut self) {
        if rune::is_headless() {
            return;
        }
        let app = self
            .deep_links
            .status
            .as_ref()
            .and_then(|status| status.browser_tamer.clone());
        if let Some(app) = app {
            let _ = std::process::Command::new(app).spawn();
        }
    }

    /// Open Windows Default apps so the user can make Browser Tamer the default browser.
    pub fn open_default_apps_settings(&mut self) {
        if rune::is_headless() || !cfg!(windows) {
            return;
        }
        if let Err(error) = crate::deep_links::open_default_apps_settings() {
            self.deep_links.notice = Some((false, error));
        }
    }

    pub fn diff_view_open(&self) -> bool {
        self.pr_tab == PrTab::Diff && self.diff_view.is_some()
    }

    /// Open the diff for the selected PR from the keyboard. The viewer is always available for
    /// active or merged pull requests.
    pub fn open_selected_diff(&mut self) -> bool {
        if !(self.screen == Screen::PullRequests
            || (self.screen == Screen::Repositories && self.selected_pr.is_some()))
        {
            return false;
        }
        let Some(key) = self.selected_pr.as_deref() else {
            return false;
        };
        let pr = self
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter().chain(snapshot.prs_merged.iter()))
            .find(|pr| pr.key() == key)
            .cloned();
        match pr {
            Some(pr) => {
                self.open_diff_view(&pr);
                true
            }
            None => false,
        }
    }

    /// Open the diff workspace for a PR. Opening is a navigation action, so Back (and Escape)
    /// returns to the pull-request detail and Forward returns to the diff.
    pub fn open_diff_view(&mut self, pr: &PullRequest) {
        if !pr.is_active() && !pr.is_merged() {
            self.toast("Only open or merged pull requests have a diff.", true);
            return;
        }
        let key = pr.key();
        if self.diff_view.as_ref().is_some_and(|view| view.key == key) {
            if self.pr_tab != PrTab::Diff {
                self.begin_navigation(false);
                self.pr_tab = PrTab::Diff;
                self.request_focus(FocusTarget::DiffView);
            }
            return;
        }
        self.begin_navigation(false);
        self.enter_diff_view(pr);
    }

    /// Build the diff workspace for a PR without recording navigation. History restores and the
    /// public open action both land here, so a replayed entry never stacks a second diff.
    fn enter_diff_view(&mut self, pr: &PullRequest) {
        let key = pr.key();
        if self.diff_view.as_ref().is_some_and(|view| view.key == key) {
            return;
        }
        self.selected_pr = Some(key.clone());
        self.pr_tab = PrTab::Diff;
        self.confirm_reject = None;
        self.pr_action_menu = None;
        self.pr_action = None;
        self.pr_reviewers_form = None;
        self.clear_pending_focus();
        let cached = self.diff_prefetch_cache.get(&key).cloned();
        let loading_files = cached.is_none();
        // Every newly opened or reopened diff starts from the remembered global defaults.
        let defaults = self.diff_defaults;
        self.diff_view = Some(DiffView {
            key: key.clone(),
            pr: pr.clone(),
            loading_files,
            threads_loading: true,
            content_mode: defaults.content_mode,
            diff_layout: defaults.layout,
            ignore_whitespace: defaults.ignore_whitespace,
            ..DiffView::default()
        });
        if cached.is_none()
            && self.backend.is_none()
            && let Some(view) = self.diff_view.as_mut()
        {
            view.loading_files = false;
            view.error = Some("No Azure DevOps provider is available.".into());
        }
        if let Some(cached) = cached {
            let viewed = viewed_files_for(
                &self.db,
                &cached.pr,
                &cached.files.iteration,
                &cached.files.files,
            );
            self.apply_prefetch_to_view(&key, cached, viewed);
            self.remember_diff_progress();
        }
        self.load_diff_threads(pr, false);
        // A stale cache still paints immediately; this refreshes it without blanking the viewer.
        self.prefetch_diff(pr);
        self.request_focus(FocusTarget::DiffView);
    }

    /// Leave the diff workspace. The diff entry was a navigation, so the normal path walks back
    /// to the pull-request detail and keeps the diff available under Forward. A diff restored
    /// without history (a fixture or a cold start) simply closes onto the PR detail.
    pub fn close_diff_view(&mut self) {
        if self.diff_view.is_none() {
            return;
        }
        if self.pr_tab == PrTab::Diff {
            self.show_pr_overview_tab();
        } else {
            self.diff_view = None;
        }
    }

    fn pr_detail_focus(&self) -> FocusTarget {
        if self.screen == Screen::Repositories && self.selected_pr.is_some() {
            FocusTarget::RepoPrDetail
        } else {
            FocusTarget::PrDetail
        }
    }

    /// Drop the diff without touching history. Used when the surrounding PR context itself is
    /// being replaced (another PR, project, screen or organization).
    fn clear_diff_context(&mut self) {
        self.diff_view = None;
    }

    pub fn toggle_diff_files(&mut self) {
        if let Some(view) = self.diff_view.as_mut() {
            view.files_open = !view.files_open;
        }
    }

    pub fn close_diff_files(&mut self) {
        if let Some(view) = self.diff_view.as_mut() {
            view.files_open = false;
        }
    }

    /// Mark the selected changed file viewed/unviewed from the keyboard.
    pub fn toggle_selected_diff_viewed(&mut self) -> bool {
        let Some(path) = self
            .diff_view
            .as_ref()
            .and_then(|view| view.selected.clone())
        else {
            return false;
        };
        self.toggle_diff_viewed(&path);
        true
    }

    pub fn selected_pr_ref(&self) -> Option<&PullRequest> {
        let key = self.selected_pr.as_deref()?;
        self.snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter().chain(snapshot.prs_merged.iter()))
            .find(|pr| pr.key() == key)
    }

    /// Switch to a non-diff PR tab. The loaded diff is released; the prefetch cache keeps a
    /// return to the Diff tab fast.
    pub fn show_pr_overview_tab(&mut self) {
        self.show_pr_shell_tab(PrTab::Overview);
    }

    pub fn show_pr_commits_tab(&mut self) {
        self.show_pr_shell_tab(PrTab::Commits);
        if let Some(pr) = self.selected_pr_ref().cloned() {
            self.load_pr_commits(&pr, false);
        }
    }

    pub fn show_pr_updates_tab(&mut self) {
        self.show_pr_shell_tab(PrTab::Updates);
        if let Some(pr) = self.selected_pr_ref().cloned() {
            self.load_pr_updates(&pr, false);
        }
    }

    fn show_pr_shell_tab(&mut self, tab: PrTab) {
        let tab = tab.normalized();
        if self.pr_tab == tab {
            return;
        }
        if self.selected_pr.is_none() {
            return;
        }
        self.begin_navigation(false);
        self.diff_view = None;
        self.pr_tab = tab;
        self.request_focus(match tab {
            PrTab::Overview | PrTab::Diff => self.pr_detail_focus(),
            PrTab::Commits => FocusTarget::PrCommits,
            PrTab::Updates => FocusTarget::PrUpdates,
            PrTab::Comments => FocusTarget::PrDetail,
        });
    }

    fn pr_by_key(&self, key: &str) -> Option<PullRequest> {
        self.snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter().chain(snapshot.prs_merged.iter()))
            .find(|pr| pr.key() == key)
            .cloned()
    }

    /// Apply a cached prefetch to a just-opened viewer. The first readable text file is selected
    /// so the user lands on code rather than an empty "Select a file" state.
    fn apply_prefetch_to_view(
        &mut self,
        key: &str,
        cached: CachedDiffPrefetch,
        viewed: HashSet<String>,
    ) {
        let Some(view) = self.diff_view.as_mut().filter(|view| view.key == key) else {
            return;
        };
        let first = cached.first_readable();
        view.iterations = cached.files.iterations;
        view.all_iteration = Some(cached.files.iteration.clone());
        view.all_files = cached.files.files.clone();
        if view.selected_update.is_none() {
            view.loading_files = false;
            view.error = None;
            view.iteration = Some(cached.files.iteration);
            view.files = cached.files.files;
            view.tree_revision = view.tree_revision.wrapping_add(1);
            view.viewed = viewed;
            view.file_cache = cached.diffs;
            view.file_error = None;
            if view.selected.is_none() {
                if let Some((path, diff)) = first {
                    view.reveal_path(&path);
                    view.selected = Some(path);
                    view.file = Some(diff);
                    view.file_loading = false;
                }
            } else if let Some(path) = view.selected.clone() {
                view.reveal_path(&path);
                if let Some(diff) = view.file_cache.get(&path).cloned() {
                    view.file = Some(diff);
                    view.file_loading = false;
                }
            }
        }
    }

    /// Load the selected PR's comments for the detail card. The same cache and in-flight request
    /// as the diff are used, so opening the diff afterwards applies the already-loaded threads
    /// without a second fetch.
    pub fn load_pr_comments(&mut self, pr: &PullRequest, force: bool) {
        let key = pr.key();
        if self
            .pr_comments
            .as_ref()
            .is_none_or(|comments| comments.key != key)
        {
            self.pr_comments = Some(PrComments {
                key: key.clone(),
                pr: pr.clone(),
                loading: true,
                ..PrComments::default()
            });
        }
        let cached = self.pr_threads_cache.get(&key).cloned();
        let fresh = cached
            .as_ref()
            .is_some_and(|cached| cached.fetched_at.elapsed() < THREADS_CACHE_TTL);
        if let Some(cached) = cached
            && let Some(comments) = self
                .pr_comments
                .as_mut()
                .filter(|comments| comments.key == key)
        {
            comments.threads = ThreadIndex::from_threads(cached.threads);
            comments.error = None;
            if !force && fresh {
                comments.loading = false;
                return;
            }
        }
        if let Some(comments) = self
            .pr_comments
            .as_mut()
            .filter(|comments| comments.key == key)
        {
            comments.loading = true;
            comments.error = None;
        }
        self.ensure_diff_threads_request(pr, force);
    }

    /// Lazy read of the selected PR's commit history. The tab keeps its result until the PR
    /// changes; an explicit reload bypasses it.
    pub fn load_pr_commits(&mut self, pr: &PullRequest, force: bool) {
        let key = pr.key();
        if !force
            && self
                .pr_commits
                .as_ref()
                .is_some_and(|state| state.key == key && (state.loading || state.loaded))
        {
            return;
        }
        let existing = self
            .pr_commits
            .as_ref()
            .filter(|state| state.key == key)
            .map(|state| state.commits.clone())
            .unwrap_or_default();
        self.pr_commits_seq = self.pr_commits_seq.wrapping_add(1).max(1);
        let request = self.pr_commits_seq;
        self.pr_commits = Some(PrCommitsState {
            key: key.clone(),
            pr: pr.clone(),
            commits: existing,
            loading: true,
            loaded: false,
            error: None,
            request,
        });
        let Some(backend) = self.backend.clone() else {
            if let Some(state) = self.pr_commits.as_mut() {
                state.loading = false;
                state.error = Some("No Azure DevOps provider is available.".into());
            }
            return;
        };
        let shared = Arc::clone(&self.shared);
        let pr = pr.clone();
        let spawned = thread::Builder::new()
            .name("devbridge-pr-commits".into())
            .spawn(move || {
                let result = backend
                    .pr_commits(&pr.org_url, &pr.project, &pr.repo, pr.id)
                    .map_err(|err| err.message());
                shared.post(Msg::PrCommits {
                    key,
                    request,
                    result,
                });
            });
        if spawned.is_err()
            && let Some(state) = self.pr_commits.as_mut()
        {
            state.loading = false;
            state.error = Some("Could not start the commit worker.".into());
        }
    }

    pub fn reload_pr_commits(&mut self) {
        if let Some(pr) = self.pr_commits.as_ref().map(|state| state.pr.clone()) {
            self.load_pr_commits(&pr, true);
        }
    }

    /// Lazy read of the PR iteration/update history.
    pub fn load_pr_updates(&mut self, pr: &PullRequest, force: bool) {
        let key = pr.key();
        if !force
            && self
                .pr_updates
                .as_ref()
                .is_some_and(|state| state.key == key && (state.loading || state.loaded))
        {
            return;
        }
        let existing = self
            .pr_updates
            .as_ref()
            .filter(|state| state.key == key)
            .map(|state| state.iterations.clone())
            .unwrap_or_default();
        self.pr_updates_seq = self.pr_updates_seq.wrapping_add(1).max(1);
        let request = self.pr_updates_seq;
        self.pr_updates = Some(PrUpdatesState {
            key: key.clone(),
            pr: pr.clone(),
            iterations: existing,
            loading: true,
            loaded: false,
            error: None,
            request,
        });
        let Some(backend) = self.backend.clone() else {
            if let Some(state) = self.pr_updates.as_mut() {
                state.loading = false;
                state.error = Some("No Azure DevOps provider is available.".into());
            }
            return;
        };
        let shared = Arc::clone(&self.shared);
        let pr = pr.clone();
        let spawned = thread::Builder::new()
            .name("devbridge-pr-updates".into())
            .spawn(move || {
                let result = backend
                    .pr_iterations(&pr.org_url, &pr.project, &pr.repo, pr.id)
                    .map_err(|err| err.message());
                shared.post(Msg::PrIterations {
                    key,
                    request,
                    result,
                });
            });
        if spawned.is_err()
            && let Some(state) = self.pr_updates.as_mut()
        {
            state.loading = false;
            state.error = Some("Could not start the update worker.".into());
        }
    }

    pub fn reload_pr_updates(&mut self) {
        if let Some(pr) = self.pr_updates.as_ref().map(|state| state.pr.clone()) {
            self.load_pr_updates(&pr, true);
        }
    }

    /// Retry the selected PR's Jira lookups after an explicit card action. Read-only GETs.
    pub fn reload_jira_pr(&mut self) {
        self.jira_error = None;
        if let Some(pr) = self.selected_pr_ref().cloned() {
            self.load_jira_pr(&pr, true);
        }
    }

    /// Clear the inline Jira search, create form and transient action state when the PR or
    /// screen changes.
    fn reset_jira_interaction(&mut self) {
        self.jira_link = JiraLinkState::default();
        self.jira_create = None;
        self.jira_link_notice = None;
        self.jira_issue_menu = None;
        self.jira_link_search_due = None;
        self.jira_unlink_busy = None;
        self.jira_unlink_error = None;
    }

    /// Debounce autocomplete edits; `poll` starts the worker after a short pause. The search is
    /// rendered inside the linked-issues card, so there is no form to open or close.
    pub fn jira_link_query_changed(&mut self) {
        if self.jira_link.busy {
            return;
        }
        self.jira_link.open = true;
        self.jira_link.error = None;
        self.jira_link.results.clear();
        self.jira_link.loading = false;
        self.jira_link_notice = None;
        self.jira_link_search_due = Some(self.last_poll + 0.35);
    }

    /// Reveal the inline Jira search from the linked-issues card header.
    pub fn open_jira_link_search(&mut self) {
        self.jira_link.open = true;
    }

    /// Hide the inline Jira search without discarding the linked issues or the PR itself.
    pub fn close_jira_link_search(&mut self) {
        self.jira_link.open = false;
        self.jira_link_search_due = None;
        self.jira_link.loading = false;
    }

    pub fn search_jira_link_now(&mut self) {
        self.jira_link_search_due = None;
        self.perform_jira_link_search();
    }

    /// Expand or collapse one linked issue's inline action row. This is local UI state and never
    /// starts a Jira or Azure DevOps request.
    pub fn toggle_jira_issue_menu(&mut self, key: &str) {
        self.jira_issue_menu = if self.jira_issue_menu.as_deref() == Some(key) {
            None
        } else {
            Some(key.to_string())
        };
    }

    pub fn close_jira_issue_menu(&mut self) {
        self.jira_issue_menu = None;
    }

    /// The pull-request title that linking `issue` would produce. Search results use it as a
    /// hover preview so the title write is predictable before the explicit link action.
    pub fn jira_title_with_issue(&self, pr: &PullRequest, issue: &JiraIssue) -> String {
        let mut keys = self.linked_jira_keys(pr);
        if !keys.iter().any(|key| key == &issue.key) {
            keys.push(issue.key.clone());
        }
        let types = self.jira_issue_types(&keys, Some(issue));
        crate::pr_title::format_title(&pr.title, &keys, &types)
    }

    /// Whether typing has scheduled the debounced inline search.
    #[cfg(test)]
    pub fn jira_link_search_pending(&self) -> bool {
        self.jira_link_search_due.is_some()
    }

    fn perform_jira_link_search(&mut self) {
        if self.jira_link.busy {
            return;
        }
        let query = self.jira_link.query.text.trim().to_string();
        let Some(pr) = self.selected_pr_ref().cloned() else {
            self.jira_link.loading = false;
            self.jira_link.error = Some("Select a pull request before searching Jira.".into());
            return;
        };
        let key = pr.key();
        if query.is_empty() {
            self.jira_link.results.clear();
            self.jira_link.loading = false;
            self.jira_link.error = None;
            return;
        }
        if query.chars().count() > 120 {
            self.jira_link.loading = false;
            self.jira_link.error = Some("Jira search is limited to 120 characters.".into());
            return;
        }
        if self.jira_token.is_none() && !self.jira_token_checked {
            self.load_jira_token();
        }
        let Some(client) = self.jira_client() else {
            self.jira_link.loading = false;
            self.jira_link.error =
                Some("Jira is not configured or its token is unavailable. Check Settings.".into());
            return;
        };
        let jql = jira::link_search_jql(&query, &self.jira_projects());
        self.jira_link_search_seq = self.jira_link_search_seq.wrapping_add(1).max(1);
        let request = self.jira_link_search_seq;
        self.jira_link.pr_key = key.clone();
        self.jira_link.loading = true;
        self.jira_link.error = None;
        self.jira_link.results.clear();
        self.jira_link.search_request = request;
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-jira-link-search".into())
            .spawn(move || {
                let result = client
                    .search(&jql, JIRA_LINK_RESULT_LIMIT as u32)
                    .map_err(|err| err.message());
                shared.post(Msg::JiraLinkSearch {
                    key,
                    request,
                    query,
                    result,
                });
            });
        if spawned.is_err() {
            self.jira_link.loading = false;
            self.jira_link.error = Some("Could not start the Jira search worker.".into());
        }
    }

    /// Link one Jira search result by writing the generated PR title. The local link list is
    /// committed only after Azure DevOps accepts the title.
    pub fn select_jira_link_result(&mut self, issue: &JiraIssue) {
        if self.jira_link.busy {
            return;
        }
        let Some(pr) = self.selected_pr_ref().cloned() else {
            self.jira_link.error = Some("Select a pull request before linking Jira issues.".into());
            return;
        };
        let mut keys = self.linked_jira_keys(&pr);
        if keys.iter().any(|key| key == &issue.key) {
            self.jira_link.error = Some(format!("{} is already linked.", issue.key));
            return;
        }
        keys.push(issue.key.clone());
        let types = self.jira_issue_types(&keys, Some(issue));
        let title = crate::pr_title::format_title(&pr.title, &keys, &types);
        if title.trim().is_empty() {
            self.jira_link.error = Some("The generated pull-request title would be empty.".into());
            return;
        }
        let Some(backend) = self.backend.clone() else {
            self.jira_link.error = Some("No Azure DevOps provider is available.".into());
            return;
        };
        self.jira_title_seq = self.jira_title_seq.wrapping_add(1).max(1);
        let request = self.jira_title_seq;
        self.jira_link.pr_key = pr.key();
        self.jira_link.busy = true;
        self.jira_link.busy_key = Some(issue.key.clone());
        self.jira_link.error = None;
        self.jira_link.title_request = request;
        let key = pr.key();
        let issue_for_result = issue.clone();
        let description = pr.description.clone();
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-jira-link-title".into())
            .spawn(move || {
                let result = backend
                    .edit_pull_request(&pr, &title, &description)
                    .map_err(|err| err.message());
                shared.post(Msg::JiraTitleSaved {
                    key,
                    request,
                    action: Box::new(JiraTitleAction::Linked {
                        issue: Box::new(issue_for_result),
                        keys,
                    }),
                    result: Box::new(result),
                });
            });
        if spawned.is_err() {
            self.jira_link.busy = false;
            self.jira_link.busy_key = None;
            self.jira_link.error = Some("Could not start the title update worker.".into());
        }
    }

    /// Open the inline new-issue form. The project defaults to the single configured project
    /// that matches the PR or its linked issues; otherwise the first configured project is used
    /// and the form shows a project selector. The Summary starts with the PR repository's API
    /// prefix (see [`crate::jira::summary_prefix_for_repo`]) and an empty summary when no cached
    /// repository resolves. Prefilling happens only here: an already-open form is left untouched,
    /// and editing it never rewrites the summary.
    pub fn open_jira_create_form(&mut self) {
        if !self.jira.enabled {
            self.toast("Enable Jira in Settings before creating issues.", true);
            return;
        }
        if self.jira_create.is_some() {
            // An open form owns its summary; reopening must not replace user edits.
            return;
        }
        let Some(pr) = self.selected_pr_ref().cloned() else {
            self.toast("Select a pull request before creating a Jira issue.", true);
            return;
        };
        if self.jira_token.is_none() && !self.jira_token_checked {
            self.load_jira_token();
        }
        let projects = self.jira_projects();
        let linked_projects = self.linked_jira_projects(&pr);
        let matched_project = (linked_projects.len() == 1)
            .then(|| {
                projects
                    .iter()
                    .find(|project| project.eq_ignore_ascii_case(&linked_projects[0]))
                    .cloned()
            })
            .flatten();
        let project = matched_project
            .clone()
            .or_else(|| projects.first().cloned())
            .unwrap_or_default();
        self.jira_link_search_due = None;
        self.jira_link.loading = false;
        self.jira_link_notice = None;
        self.jira_detail_open = true;
        let summary = self
            .repo_for_pr(&pr)
            .and_then(|repo| crate::jira::summary_prefix_for_repo(&repo.name))
            .map(TextEdit::new)
            .unwrap_or_default();
        self.jira_create = Some(JiraCreateForm {
            pr_key: pr.key(),
            projects,
            project,
            matched_project,
            issue_type: JiraIssueType::Story,
            summary,
            description: TextEdit::default(),
            components: Vec::new(),
            selected_component: None,
            fix_versions: Vec::new(),
            selected_fix_version: None,
            epics: Vec::new(),
            selected_epic: None,
            component_combo: ComboboxState::default(),
            fix_version_combo: ComboboxState::default(),
            epic_combo: ComboboxState::default(),
            metadata_loading: false,
            metadata_error: None,
            metadata_request: 0,
            busy: false,
            error: None,
            request: 0,
        });
        self.load_jira_create_metadata();
    }

    pub fn close_jira_create_form(&mut self) {
        if self.jira_create.as_ref().is_some_and(|form| form.busy) {
            return;
        }
        self.jira_create = None;
    }

    pub fn set_jira_create_project(&mut self, project: &str) {
        let Some(form) = self.jira_create.as_mut() else {
            return;
        };
        if form.busy {
            return;
        }
        let changed = if let Some(project) = form
            .projects
            .iter()
            .find(|candidate| candidate.eq_ignore_ascii_case(project))
        {
            if form.project.eq_ignore_ascii_case(project) {
                false
            } else {
                form.project = project.clone();
                form.components.clear();
                form.selected_component = None;
                form.fix_versions.clear();
                form.selected_fix_version = None;
                form.epics.clear();
                form.selected_epic = None;
                form.component_combo = ComboboxState::default();
                form.fix_version_combo = ComboboxState::default();
                form.epic_combo = ComboboxState::default();
                form.metadata_error = None;
                form.error = None;
                true
            }
        } else {
            false
        };
        if changed {
            self.load_jira_create_metadata();
        }
    }

    pub fn set_jira_create_type(&mut self, issue_type: JiraIssueType) {
        let Some(form) = self.jira_create.as_mut() else {
            return;
        };
        if form.busy {
            return;
        }
        form.issue_type = issue_type;
        form.error = None;
    }

    pub fn set_jira_create_component(&mut self, component: &str) {
        let Some(form) = self.jira_create.as_mut() else {
            return;
        };
        if form.busy || !form.components.iter().any(|name| name == component) {
            return;
        }
        form.selected_component = Some(component.to_string());
        form.error = None;
    }

    pub fn clear_jira_create_component(&mut self) {
        let Some(form) = self.jira_create.as_mut() else {
            return;
        };
        if form.busy {
            return;
        }
        form.selected_component = None;
        form.component_combo.close();
    }

    pub fn set_jira_create_fix_version(&mut self, version: &str) {
        let Some(form) = self.jira_create.as_mut() else {
            return;
        };
        if form.busy || !form.fix_versions.iter().any(|name| name == version) {
            return;
        }
        form.selected_fix_version = Some(version.to_string());
        form.error = None;
    }

    pub fn clear_jira_create_fix_version(&mut self) {
        let Some(form) = self.jira_create.as_mut() else {
            return;
        };
        if form.busy {
            return;
        }
        form.selected_fix_version = None;
        form.fix_version_combo.close();
    }

    pub fn set_jira_create_epic(&mut self, key: &str) {
        let Some(form) = self.jira_create.as_mut() else {
            return;
        };
        if form.busy || !form.epics.iter().any(|epic| epic.key == key) {
            return;
        }
        form.selected_epic = Some(key.to_string());
        form.error = None;
    }

    pub fn clear_jira_create_epic(&mut self) {
        let Some(form) = self.jira_create.as_mut() else {
            return;
        };
        if form.busy {
            return;
        }
        form.selected_epic = None;
        form.epic_combo.close();
    }

    pub fn reload_jira_create_metadata(&mut self) {
        self.load_jira_create_metadata();
    }

    /// Seed the short-lived project metadata cache. Fixtures and tests use this to stay
    /// deterministic; production fills it from the read-only Jira endpoints.
    pub fn cache_jira_project_metadata(&mut self, project: &str, metadata: JiraProjectMetadata) {
        let key = self.jira_project_metadata_key(project);
        self.jira_project_metadata.insert(
            key,
            JiraProjectMetadataCache {
                fetched_at: Instant::now(),
                metadata,
            },
        );
    }

    fn jira_project_metadata_key(&self, project: &str) -> String {
        format!(
            "{}|{}",
            self.jira.base_url.text.trim().trim_end_matches('/'),
            project.trim().to_ascii_uppercase()
        )
    }

    /// Load components and versions for the form's project. Cached values appear immediately and
    /// refresh only after the short TTL; no request starts from render.
    fn load_jira_create_metadata(&mut self) {
        let Some(form) = self.jira_create.as_ref() else {
            return;
        };
        if form.busy {
            return;
        }
        let project = form.project.trim().to_string();
        if project.is_empty() {
            if let Some(form) = self.jira_create.as_mut() {
                form.components.clear();
                form.selected_component = None;
                form.fix_versions.clear();
                form.selected_fix_version = None;
                form.epics.clear();
                form.selected_epic = None;
                form.metadata_loading = false;
                form.metadata_error = None;
            }
            return;
        }
        let cache_key = self.jira_project_metadata_key(&project);
        let cached = self.jira_project_metadata.get(&cache_key).cloned();
        let fresh = cached
            .as_ref()
            .is_some_and(|cache| cache.fetched_at.elapsed() < JIRA_PROJECT_METADATA_TTL);
        if let Some(cache) = &cached {
            let components = cache.metadata.components.clone();
            let fix_versions = cache.metadata.fix_versions.clone();
            let epics = cache.metadata.epics.clone();
            if let Some(form) = self.jira_create.as_mut() {
                form.components = components.clone();
                form.fix_versions = fix_versions.clone();
                form.epics = epics.clone();
                form.selected_component = form
                    .selected_component
                    .take()
                    .filter(|name| components.iter().any(|known| known == name));
                form.selected_fix_version = form
                    .selected_fix_version
                    .take()
                    .filter(|name| fix_versions.iter().any(|known| known == name));
                form.selected_epic = form
                    .selected_epic
                    .take()
                    .filter(|key| epics.iter().any(|known| &known.key == key));
                form.metadata_loading = !fresh;
                form.metadata_error = None;
            }
        } else if let Some(form) = self.jira_create.as_mut() {
            form.components.clear();
            form.selected_component = None;
            form.fix_versions.clear();
            form.selected_fix_version = None;
            form.epics.clear();
            form.selected_epic = None;
            form.metadata_loading = true;
            form.metadata_error = None;
        }
        if fresh {
            return;
        }
        let Some(client) = self.jira_client() else {
            if let Some(form) = self.jira_create.as_mut() {
                form.metadata_loading = false;
                form.metadata_error = Some(
                    "Jira is not configured or its token is unavailable. Check Settings.".into(),
                );
            }
            return;
        };
        self.jira_create_metadata_seq = self.jira_create_metadata_seq.wrapping_add(1).max(1);
        let request = self.jira_create_metadata_seq;
        if let Some(form) = self.jira_create.as_mut() {
            form.metadata_loading = true;
            form.metadata_error = None;
            form.metadata_request = request;
        }
        let project_for_request = project.clone();
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-jira-create-metadata".into())
            .spawn(move || {
                let result = client
                    .project_metadata(&project_for_request)
                    .map_err(|err| err.message());
                shared.post(Msg::JiraCreateMetadata {
                    project: project_for_request,
                    request,
                    result,
                });
            });
        if spawned.is_err()
            && let Some(form) = self.jira_create.as_mut()
        {
            form.metadata_loading = false;
            form.metadata_error = Some("Could not start the Jira metadata worker.".into());
        }
    }

    fn fail_jira_create(&mut self, message: impl Into<String>) {
        if let Some(form) = self.jira_create.as_mut() {
            form.busy = false;
            form.error = Some(message.into());
        }
    }

    /// Explicit create action. Validates locally first, then runs the Jira POST and the PR-title
    /// PATCH on a worker. Nothing here runs from render, refresh or tests.
    pub fn submit_jira_create(&mut self) {
        let Some(form) = self.jira_create.as_ref() else {
            return;
        };
        if form.busy {
            return;
        }
        let Some(pr) = self.selected_pr_ref().cloned() else {
            self.fail_jira_create("Select a pull request before creating a Jira issue.");
            return;
        };
        if form.pr_key != pr.key() {
            self.jira_create = None;
            return;
        }
        let summary = form.summary.text.trim().to_string();
        let project = form.project.trim().to_string();
        let issue_type = form.issue_type;
        let description = form.description.text.trim().to_string();
        let selected_components: Vec<String> = form
            .selected_component
            .iter()
            .filter(|name| form.components.iter().any(|known| known == *name))
            .cloned()
            .collect();
        let selected_fix_versions: Vec<String> = form
            .selected_fix_version
            .iter()
            .filter(|name| form.fix_versions.iter().any(|known| known == *name))
            .cloned()
            .collect();
        let selected_epic = form
            .selected_epic
            .clone()
            .filter(|key| form.epics.iter().any(|known| &known.key == key));
        if summary.is_empty() {
            self.fail_jira_create("Add a summary before creating an issue.");
            return;
        }
        if summary.chars().count() > 255 {
            self.fail_jira_create("Keep the summary under 255 characters.");
            return;
        }
        if project.is_empty() {
            self.fail_jira_create(
                "Choose a Jira project. Configure project keys in Settings if none are listed.",
            );
            return;
        }
        let projects = self.jira_projects();
        if !projects
            .iter()
            .any(|configured| configured.eq_ignore_ascii_case(&project))
        {
            self.fail_jira_create(format!(
                "{project} is no longer a configured Jira project. Check Settings."
            ));
            return;
        }
        let Some(backend) = self.backend.clone() else {
            self.fail_jira_create("No Azure DevOps provider is available.");
            return;
        };
        if self.jira_token.is_none() && !self.jira_token_checked {
            self.load_jira_token();
        }
        let Some(client) = self.jira_client() else {
            self.fail_jira_create(
                "Jira is not configured or its token is unavailable. Check Settings.",
            );
            return;
        };
        let draft = JiraIssueDraft::new(&project, issue_type, &summary, &description)
            .with_selections(selected_components, selected_fix_versions)
            .with_epic(selected_epic);
        let existing_keys = self.linked_jira_keys(&pr);
        let issue_types = self.jira_issue_types(&existing_keys, None);
        self.jira_title_seq = self.jira_title_seq.wrapping_add(1).max(1);
        let request = self.jira_title_seq;
        if let Some(form) = self.jira_create.as_mut() {
            form.busy = true;
            form.error = None;
            form.request = request;
        }
        let key = pr.key();
        let pr_for_title = pr.clone();
        let description_for_title = pr.description.clone();
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-jira-create".into())
            .spawn(move || {
                let mut created: Option<JiraIssue> = None;
                let mut user: Option<JiraUser> = None;
                let mut links = Vec::new();
                let result = (|| -> Result<PullRequest, String> {
                    let current_user = client.test_connection().map_err(|err| err.message())?;
                    let issue = client
                        .create_issue(&draft, &current_user)
                        .map_err(|err| err.message())?;
                    user = Some(current_user);
                    created = Some(issue.clone());
                    let mut keys = existing_keys;
                    if !keys.iter().any(|existing| existing == &issue.key) {
                        keys.push(issue.key.clone());
                    }
                    let mut types = issue_types;
                    types.insert(issue.key.clone(), issue.issue_type.clone());
                    links = keys.clone();
                    let title = crate::pr_title::format_title(&pr_for_title.title, &keys, &types);
                    if title.trim().is_empty() {
                        return Err("The generated pull-request title would be empty.".into());
                    }
                    backend
                        .edit_pull_request(&pr_for_title, &title, &description_for_title)
                        .map_err(|err| err.message())
                })();
                shared.post(Msg::JiraCreated {
                    key,
                    request,
                    issue: created.map(Box::new),
                    user: user.map(Box::new),
                    links,
                    result: Box::new(result),
                });
            });
        if spawned.is_err() {
            self.fail_jira_create("Could not start the Jira create worker.");
        }
    }

    /// Configured projects that match a key in the PR title, source branch or explicit links.
    fn linked_jira_projects(&self, pr: &PullRequest) -> Vec<String> {
        let configured = self.jira_projects();
        let mut projects: Vec<String> = Vec::new();
        for key in self
            .linked_jira_keys(pr)
            .into_iter()
            .chain(self.jira_keys(&pr.title, &pr.source))
        {
            let Some((prefix, _)) = key.split_once('-') else {
                continue;
            };
            let Some(project) = configured
                .iter()
                .find(|project| project.eq_ignore_ascii_case(prefix))
            else {
                continue;
            };
            if !projects
                .iter()
                .any(|known| known.eq_ignore_ascii_case(project))
            {
                projects.push(project.clone());
            }
        }
        projects
    }

    /// Remove one Jira link (including a branch-derived key) and save the generated title.
    pub fn unlink_jira_issue(&mut self, pr: &PullRequest, issue_key: &str) {
        if self.jira_unlink_busy.is_some() {
            return;
        }
        self.jira_link_notice = None;
        let mut keys = self.linked_jira_keys(pr);
        keys.retain(|key| key != issue_key);
        let types = self.jira_issue_types(&keys, None);
        let title = crate::pr_title::format_title(&pr.title, &keys, &types);
        if title.trim().is_empty() {
            self.jira_unlink_error = Some(
                "Removing the last Jira key would leave an empty title. Add descriptive title text first."
                    .into(),
            );
            return;
        }
        let Some(backend) = self.backend.clone() else {
            self.jira_unlink_error = Some("No Azure DevOps provider is available.".into());
            return;
        };
        self.jira_title_seq = self.jira_title_seq.wrapping_add(1).max(1);
        let request = self.jira_title_seq;
        self.jira_unlink_busy = Some(issue_key.to_string());
        self.jira_unlink_request = request;
        self.jira_unlink_error = None;
        let key = pr.key();
        let pr = pr.clone();
        let description = pr.description.clone();
        let issue_for_result = issue_key.to_string();
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-jira-unlink-title".into())
            .spawn(move || {
                let result = backend
                    .edit_pull_request(&pr, &title, &description)
                    .map_err(|err| err.message());
                shared.post(Msg::JiraTitleSaved {
                    key,
                    request,
                    action: Box::new(JiraTitleAction::Unlinked {
                        key: issue_for_result,
                        keys,
                    }),
                    result: Box::new(result),
                });
            });
        if spawned.is_err() {
            self.jira_unlink_busy = None;
            self.jira_unlink_error = Some("Could not start the title update worker.".into());
        }
    }

    /// Retry the PR-detail comments without hiding the cached threads.
    pub fn reload_pr_comments(&mut self) {
        let Some(pr) = self
            .pr_comments
            .as_ref()
            .map(|comments| comments.pr.clone())
        else {
            return;
        };
        self.load_pr_comments(&pr, true);
    }

    /// Jump from a detail-card thread into the diff. File and line threads land on their changed
    /// file; a line thread also highlights its first line. The request waits for the prefetched
    /// file list when the diff was not cached yet.
    pub fn open_thread_in_diff(&mut self, pr: &PullRequest, thread_id: i64) -> bool {
        let Some(thread) = self
            .pr_comments
            .as_ref()
            .and_then(|comments| comments.threads.thread(thread_id))
            .cloned()
        else {
            return false;
        };
        let Some(path) = thread.path() else {
            return false;
        };
        let line = thread
            .anchor_range()
            .map(|(side, start, _)| DiffLineSelection { side, line: start });
        self.open_diff_view(pr);
        if let Some(view) = self.diff_view.as_mut() {
            view.pending_jump = Some(DiffJump { path, line });
            view.content_mode = DiffContentMode::Diff;
        }
        self.apply_pending_diff_jump();
        true
    }

    fn apply_pending_diff_jump(&mut self) {
        let Some(view) = self.diff_view.as_ref() else {
            return;
        };
        let Some(jump) = view.pending_jump.clone() else {
            return;
        };
        if view.files.is_empty() {
            return;
        }
        let Some(path) = view
            .files
            .iter()
            .find(|change| change.display_path() == jump.path)
            .map(|change| change.path.clone())
        else {
            if let Some(view) = self.diff_view.as_mut() {
                view.pending_jump = None;
            }
            return;
        };
        if let Some(view) = self.diff_view.as_mut() {
            view.pending_jump = None;
        }
        self.select_diff_file(path);
        if let Some(line) = jump.line
            && let Some(view) = self.diff_view.as_mut()
        {
            view.selected_line = Some(line);
        }
    }

    /// Refresh the visible surface after a write. The diff and detail share one cache, so only
    /// the active surface starts the forced read; its reply updates both copies.
    fn reload_comments_for_key(&mut self, key: &str) {
        self.pr_threads_cache.remove(key);
        if let Some(pr) = self
            .diff_view
            .as_ref()
            .filter(|view| view.key == key)
            .map(|view| view.pr.clone())
        {
            self.load_diff_threads(&pr, true);
        } else if let Some(pr) = self
            .pr_comments
            .as_ref()
            .filter(|comments| comments.key == key)
            .map(|comments| comments.pr.clone())
        {
            self.load_pr_comments(&pr, true);
        }
    }

    /// Retry the comment threads without closing the viewer. The diff stays usable on failure.
    pub fn reload_diff_threads(&mut self) {
        let Some(pr) = self.diff_view.as_ref().map(|view| view.pr.clone()) else {
            return;
        };
        self.load_diff_threads(&pr, true);
    }

    fn load_diff_threads(&mut self, pr: &PullRequest, force: bool) {
        let key = pr.key();
        let cached = self.pr_threads_cache.get(&key).cloned();
        if let Some(view) = self.diff_view.as_mut().filter(|view| view.key == key) {
            if let Some(cached) = &cached {
                view.threads = ThreadIndex::from_threads(cached.threads.clone());
                view.threads_error = None;
                if !force && cached.fetched_at.elapsed() < THREADS_CACHE_TTL {
                    view.threads_loading = false;
                    return;
                }
            }
            view.threads_loading = true;
            view.threads_error = None;
        }
        self.ensure_diff_threads_request(pr, force);
    }

    /// Start a thread read unless a fresh cache entry or the same in-flight read already covers
    /// it. The request id makes a forced reload win over an older prefetch response.
    fn ensure_diff_threads_request(&mut self, pr: &PullRequest, force: bool) {
        let key = pr.key();
        if !force
            && self
                .pr_threads_cache
                .get(&key)
                .is_some_and(|cached| cached.fetched_at.elapsed() < THREADS_CACHE_TTL)
        {
            return;
        }
        if !force && self.pr_threads_in_flight.contains_key(&key) {
            return;
        }
        let Some(backend) = self.backend.clone() else {
            if let Some(view) = self.diff_view.as_mut().filter(|view| view.key == key) {
                view.threads_loading = false;
                view.threads_error = Some("No Azure DevOps provider is available.".into());
            }
            if let Some(comments) = self
                .pr_comments
                .as_mut()
                .filter(|comments| comments.key == key)
            {
                comments.loading = false;
                comments.error = Some("No Azure DevOps provider is available.".into());
            }
            return;
        };
        self.pr_threads_seq = self.pr_threads_seq.wrapping_add(1).max(1);
        let request = self.pr_threads_seq;
        self.pr_threads_in_flight.insert(key.clone(), request);
        let pr = pr.clone();
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-pr-threads".into())
            .spawn(move || {
                let result = backend
                    .pr_threads(&pr.org_url, &pr.project, &pr.repo, pr.id)
                    .map_err(|err| err.message());
                shared.post(Msg::Threads {
                    key: pr.key(),
                    request,
                    result,
                });
            });
        if spawned.is_err() {
            self.pr_threads_in_flight.remove(&key);
            if let Some(view) = self.diff_view.as_mut().filter(|view| view.key == key) {
                view.threads_loading = false;
                view.threads_error = Some("Could not start the comment worker.".into());
            }
            if let Some(comments) = self
                .pr_comments
                .as_mut()
                .filter(|comments| comments.key == key)
            {
                comments.loading = false;
                comments.error = Some("Could not start the comment worker.".into());
            }
        }
    }

    /// Prefetch the latest iteration, changed-file list and a few text diffs while the PR detail
    /// is visible. This is read-only and deduplicated per PR; a stale entry is replaced without
    /// clearing the viewer that may already be showing it.
    pub(crate) fn prefetch_diff(&mut self, pr: &PullRequest) {
        if !(pr.is_active() || pr.is_merged()) {
            return;
        }
        let key = pr.key();
        self.ensure_diff_threads_request(pr, false);
        if self
            .diff_prefetch_cache
            .get(&key)
            .is_some_and(CachedDiffPrefetch::fresh)
        {
            return;
        }
        if self.diff_prefetch_in_flight.contains_key(&key) {
            return;
        }
        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.diff_prefetch_seq = self.diff_prefetch_seq.wrapping_add(1).max(1);
        let request = self.diff_prefetch_seq;
        self.diff_prefetch_in_flight
            .insert(key.clone(), (request, pr.clone()));
        let pr = pr.clone();
        let shared = Arc::clone(&self.shared);
        let worker_key = key.clone();
        let spawned = thread::Builder::new()
            .name("devbridge-diff-prefetch".into())
            .spawn(move || {
                let result = backend
                    .diff_files(&pr.org_url, &pr.project, &pr.repo, pr.id)
                    .map_err(|err| err.message());
                let iteration = result.as_ref().ok().map(|files| files.iteration.clone());
                let plan = result
                    .as_ref()
                    .ok()
                    .map(|files| {
                        prefetch_candidates(&files.files, DIFF_PREFETCH_ATTEMPTS)
                            .into_iter()
                            .cloned()
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                shared.post(Msg::DiffPrefetch {
                    key: worker_key.clone(),
                    request,
                    result,
                });
                if let Some(iteration) = iteration {
                    let mut readable = 0usize;
                    for change in plan {
                        let result = backend
                            .diff_file(&pr.org_url, &pr.project, &pr.repo, &change, &iteration)
                            .map_err(|err| err.message());
                        let is_readable = result
                            .as_ref()
                            .is_ok_and(|diff| !diff.binary && !diff.too_large);
                        shared.post(Msg::DiffPrefetchFile {
                            key: worker_key.clone(),
                            request,
                            path: change.path.clone(),
                            result,
                        });
                        if is_readable {
                            readable += 1;
                            if readable >= DIFF_PREFETCH_FILES {
                                break;
                            }
                        }
                    }
                }
                shared.post(Msg::DiffPrefetchDone {
                    key: worker_key,
                    request,
                });
            });
        if spawned.is_err() {
            self.diff_prefetch_in_flight.remove(&key);
            if let Some(view) = self.diff_view.as_mut().filter(|view| view.key == key) {
                view.loading_files = false;
                view.error = Some("Could not start the diff worker.".into());
            }
        }
    }

    /// Whether a file the user just clicked is already part of the running detail prefetch.
    /// Waiting for that response avoids a duplicate two-sided download.
    fn prefetch_pending_file(&self, key: &str, path: &str) -> bool {
        self.diff_prefetch_in_flight.contains_key(key)
            && self.diff_prefetch_cache.get(key).is_some_and(|cached| {
                cached
                    .prefetch_plan
                    .iter()
                    .any(|candidate| candidate == path)
                    && !cached.diffs.contains_key(path)
            })
    }

    /// Move to the previous or next file in the current filter. The same composer guard as a
    /// click applies, so a draft is never silently moved to another file.
    pub fn select_adjacent_diff_file(&mut self, direction: isize) {
        let Some(view) = &self.diff_view else {
            return;
        };
        let files = view.visible_files();
        if files.is_empty() {
            return;
        }
        let current = view
            .selected
            .as_deref()
            .and_then(|path| files.iter().position(|change| change.path == path));
        let index = match current {
            Some(index) if direction < 0 => index.saturating_sub(1),
            Some(index) => (index + 1).min(files.len() - 1),
            None if direction < 0 => files.len() - 1,
            None => 0,
        };
        let path = files[index].path.clone();
        self.select_diff_file(path);
    }

    /// Switch the diff workspace between the full PR diff and one update/push. A partial update
    /// compares the selected iteration's source commit with the previous iteration's source
    /// commit; the latest/full view keeps the PR target commit as its base.
    pub fn select_diff_update(&mut self, update: Option<i32>) {
        let Some(view) = &self.diff_view else {
            return;
        };
        if view.selected_update == update {
            return;
        }
        let pr = view.pr.clone();
        let key = view.key.clone();
        let iterations = view.iterations.clone();
        let all_iteration = view.all_iteration.clone();
        let all_files = view.all_files.clone();
        let (iteration, compare_to, ready) = if let Some(id) = update {
            let Some(index) = iterations.iter().position(|iteration| iteration.id == id) else {
                return;
            };
            let previous = index
                .checked_sub(1)
                .and_then(|index| iterations.get(index))
                .cloned();
            let mut selected = iterations[index].clone();
            if let Some(previous) = &previous {
                selected.target_commit = previous.source_commit.clone();
            }
            (Some(selected), previous.map(|previous| previous.id), false)
        } else {
            (all_iteration, None, true)
        };
        let viewed = if ready {
            iteration
                .as_ref()
                .map(|iteration| viewed_files_for(&self.db, &pr, iteration, &all_files))
                .unwrap_or_default()
        } else {
            HashSet::new()
        };
        let Some(view) = self.diff_view.as_mut() else {
            return;
        };
        view.update_request = view.update_request.wrapping_add(1);
        view.update_select_open = false;
        view.selected_update = update;
        view.update_loading = update.is_some();
        view.update_error = None;
        view.iteration = iteration;
        view.files = if ready { all_files.clone() } else { Vec::new() };
        view.viewed = viewed;
        view.loading_files = false;
        view.file = None;
        view.file_loading = false;
        view.file_error = None;
        view.file_contents.clear();
        view.file_cache.clear();
        view.selected = None;
        view.selected_line = None;
        view.composer = None;
        view.show_all_inline_threads = false;
        view.reset_file_content(FileSide::Source);
        view.tree_revision = view.tree_revision.wrapping_add(1);
        let request = view.update_request;

        let Some(update) = update else {
            if let Some(first) = all_files.first().map(|change| change.path.clone()) {
                self.select_diff_file(first);
            }
            return;
        };
        let Some(backend) = self.backend.clone() else {
            if let Some(view) = self.diff_view.as_mut().filter(|view| view.key == key) {
                view.update_loading = false;
                view.update_error = Some("No Azure DevOps provider is available.".into());
            }
            return;
        };
        let shared = Arc::clone(&self.shared);
        let worker_key = key.clone();
        let spawned = thread::Builder::new()
            .name("devbridge-diff-update-files".into())
            .spawn(move || {
                let result = backend
                    .diff_iteration_files(
                        &pr.org_url,
                        &pr.project,
                        &pr.repo,
                        pr.id,
                        update,
                        compare_to,
                    )
                    .map_err(|error| error.message());
                shared.post(Msg::DiffUpdateFiles {
                    key: worker_key,
                    request,
                    update,
                    result,
                });
            });
        if spawned.is_err()
            && let Some(view) = self.diff_view.as_mut().filter(|view| view.key == key)
        {
            view.update_loading = false;
            view.update_error = Some("Could not start the diff update worker.".into());
        }
    }

    /// Select a changed file. Cached diffs render immediately; otherwise the two sides are
    /// fetched on a worker thread and cached for this open PR.
    pub fn select_diff_file(&mut self, path: String) {
        let Some(view) = &self.diff_view else {
            return;
        };
        if view.selected.as_deref() == Some(path.as_str())
            && (view.file_loading || view.file.is_some())
        {
            let load_content = view.content_mode == DiffContentMode::File;
            self.close_diff_files();
            if load_content {
                self.load_selected_diff_file_content();
            }
            return;
        }
        let blocked = view.composer.as_ref().is_some_and(|composer| {
            composer.target.path().is_some_and(|target| target != path)
                && (composer.posting || composer.has_draft())
        });
        if blocked {
            self.toast(
                "Finish or cancel the current comment before switching files.",
                true,
            );
            return;
        }
        let prefetch_pending = self.prefetch_pending_file(&view.key, &path);
        let selection_changed = view.selected.as_deref() != Some(path.as_str());
        let default_side = view
            .files
            .iter()
            .find(|change| change.path == path)
            .map(PrChange::default_file_side)
            .unwrap_or(FileSide::Source);

        let mut load_content = false;
        {
            let Some(view) = &mut self.diff_view else {
                return;
            };
            if let Some(composer) = view.composer.as_ref()
                && composer.target.path().is_some_and(|target| target != path)
            {
                view.composer = None;
            }
            if selection_changed {
                view.selected_line = None;
                view.show_all_inline_threads = false;
                view.find.reset();
                view.reset_file_content(default_side);
                load_content = view.content_mode == DiffContentMode::File;
            }
            view.selected = Some(path.clone());
            view.files_open = false;
            view.reveal_path(&path);
            view.file_error = None;
            if let Some(diff) = view.file_cache.get(&path).cloned() {
                view.file = Some(diff);
                view.file_loading = false;
            } else {
                view.file = None;
                view.file_loading = true;
                let change = view
                    .files
                    .iter()
                    .find(|change| change.path == path)
                    .cloned();
                let iteration = view.iteration.clone();
                let Some(change) = change else {
                    view.file_loading = false;
                    view.file_error =
                        Some("The selected file is no longer in this iteration.".into());
                    return;
                };
                let Some(iteration) = iteration else {
                    view.file_loading = false;
                    view.file_error = Some("The pull-request iteration is not loaded.".into());
                    return;
                };
                if !prefetch_pending {
                    let Some(backend) = self.backend.clone() else {
                        view.file_loading = false;
                        view.file_error = Some("No Azure DevOps provider is available.".into());
                        return;
                    };
                    let key = view.key.clone();
                    let pr = view.pr.clone();
                    let shared = Arc::clone(&self.shared);
                    let spawned = thread::Builder::new()
                        .name("devbridge-pr-diff-file".into())
                        .spawn(move || {
                            let result = backend
                                .diff_file(&pr.org_url, &pr.project, &pr.repo, &change, &iteration)
                                .map_err(|err| err.message());
                            shared.post(Msg::DiffFile { key, path, result });
                        });
                    if spawned.is_err() {
                        view.file_loading = false;
                        view.file_error = Some("Could not start the diff worker.".into());
                    }
                }
            }
        }
        if load_content
            || self
                .diff_view
                .as_ref()
                .is_some_and(|view| view.content_mode == DiffContentMode::File)
        {
            self.load_selected_diff_file_content();
        }
    }

    /// Persist a changed diff default from Settings. Only the preference that actually changed is
    /// written, so repeated clicks on the same segment do no SQLite work.
    fn remember_diff_defaults(&mut self, defaults: DiffDefaults) {
        if self.diff_defaults.content_mode != defaults.content_mode {
            let _ = self
                .db
                .set_pref(DIFF_CONTENT_MODE_PREF, defaults.content_mode.as_str());
        }
        if self.diff_defaults.layout != defaults.layout {
            let _ = self.db.set_pref(DIFF_LAYOUT_PREF, defaults.layout.as_str());
        }
        if self.diff_defaults.ignore_whitespace != defaults.ignore_whitespace {
            let _ = self.db.set_pref(
                DIFF_IGNORE_WHITESPACE_PREF,
                if defaults.ignore_whitespace { "1" } else { "0" },
            );
        }
        self.diff_defaults = defaults;
    }

    /// Settings edits the remembered default only. An already open diff keeps its current view;
    /// the next opened or reopened PR starts with this value.
    pub fn set_diff_default_content_mode(&mut self, mode: DiffContentMode) {
        self.remember_diff_defaults(DiffDefaults {
            content_mode: mode,
            ..self.diff_defaults
        });
    }

    pub fn set_diff_default_layout(&mut self, layout: DiffLayout) {
        self.remember_diff_defaults(DiffDefaults {
            layout,
            ..self.diff_defaults
        });
    }

    pub fn set_diff_default_ignore_whitespace(&mut self, enabled: bool) {
        self.remember_diff_defaults(DiffDefaults {
            ignore_whitespace: enabled,
            ..self.diff_defaults
        });
    }

    /// The toolbar controls are per-view. The first time any of them changes, point the user at
    /// Settings for the remembered default. The transient toast is non-blocking; the preference
    /// makes this a once-per-install notice.
    fn note_diff_defaults_hint(&mut self) {
        if self.diff_defaults_hint_seen {
            return;
        }
        self.diff_defaults_hint_seen = true;
        self.toast(
            "Diff view changed for this view only. Set the default in Settings → General.",
            false,
        );
        let _ = self.db.set_pref(DIFF_DEFAULTS_HINT_PREF, "1");
    }

    /// Switch the code layout. Entering Split while the whole file is showing starts the bounded
    /// read for the other side; rendering never does. This changes the open view only.
    pub fn set_diff_layout(&mut self, layout: DiffLayout) {
        let Some(view) = self.diff_view.as_mut() else {
            return;
        };
        if view.diff_layout == layout {
            return;
        }
        if view
            .selected_change()
            .is_some_and(|change| !change.split_available())
        {
            // A one-sided file always renders unified. Switching here would only discard the
            // Split choice for two-sided files without changing what is drawn.
            return;
        }
        view.diff_layout = layout;
        view.sync_find();
        let whole_file = view.content_mode == DiffContentMode::File;
        self.note_diff_defaults_hint();
        if whole_file {
            self.load_selected_diff_file_content();
        }
    }

    pub fn toggle_ignore_whitespace(&mut self) {
        let Some(view) = self.diff_view.as_mut() else {
            return;
        };
        view.ignore_whitespace = !view.ignore_whitespace;
        view.sync_find();
        self.note_diff_defaults_hint();
    }

    /// Show or hide inline comment cards in the diff workspace. Threads and drafts stay loaded.
    pub fn toggle_diff_comments(&mut self) {
        if let Some(view) = self.diff_view.as_mut() {
            view.comments_hidden = !view.comments_hidden;
        }
    }

    pub fn set_diff_update_select_open(&mut self, open: bool) {
        if let Some(view) = self.diff_view.as_mut() {
            view.update_select_open = open;
        }
    }

    pub fn toggle_diff_update_select_open(&mut self) {
        if let Some(view) = self.diff_view.as_mut() {
            view.update_select_open = !view.update_select_open;
        }
    }

    /// Collapse or expand one inline comment thread without changing its Azure DevOps status.
    pub fn toggle_diff_thread_collapsed(&mut self, thread_id: i64) {
        if let Some(view) = self.diff_view.as_mut()
            && !view.collapsed_threads.remove(&thread_id)
        {
            view.collapsed_threads.insert(thread_id);
        }
    }

    /// Switch the right pane between the unified diff and the whole file. Selecting "File" is the
    /// only path that starts a whole-file read; rendering never does. This changes the open view
    /// only; Settings owns the remembered default.
    pub fn set_diff_content_mode(&mut self, mode: DiffContentMode) {
        let Some(view) = self.diff_view.as_mut() else {
            return;
        };
        if view.content_mode == mode {
            return;
        }
        view.content_mode = mode;
        if mode == DiffContentMode::File {
            let default_side = view
                .selected_change()
                .map(PrChange::default_file_side)
                .unwrap_or(FileSide::Source);
            if !view
                .selected_change()
                .is_some_and(|change| change.side_available(view.file_side))
            {
                view.file_side = default_side;
            }
        }
        // A queued split read never starts once the reader leaves the whole-file view.
        if mode == DiffContentMode::Diff {
            view.file_content_queued = None;
        }
        view.sync_find();
        self.note_diff_defaults_hint();
        if mode == DiffContentMode::File {
            self.load_selected_diff_file_content();
        }
    }

    /// Switch the whole-file side. The UI only enables sides that exist for the change.
    pub fn set_diff_file_side(&mut self, side: FileSide) {
        let Some(view) = self.diff_view.as_mut() else {
            return;
        };
        if view.file_side == side {
            return;
        }
        if !view
            .selected_change()
            .is_some_and(|change| change.side_available(side))
        {
            self.toast("That side does not exist for this file.", true);
            return;
        }
        view.file_side = side;
        view.sync_find();
        self.load_selected_diff_file_content();
    }

    /// Explicit reload for the selected file: the diff or every visible whole-file side. Split
    /// whole-file reloads both columns; unified reloads the selected side.
    pub fn reload_diff_file(&mut self) {
        let Some(view) = &self.diff_view else {
            return;
        };
        let Some(path) = view.selected.clone() else {
            return;
        };
        match view.content_mode {
            DiffContentMode::File => {
                let sides = view.whole_file_sides();
                if let Some(view) = self.diff_view.as_mut() {
                    for side in sides {
                        view.file_contents.remove(&side);
                        if view.file_content_loading == Some(side) {
                            view.file_content_loading = None;
                        }
                        if view.file_content_queued == Some(side) {
                            view.file_content_queued = None;
                        }
                        if view
                            .file_content_error
                            .as_ref()
                            .is_some_and(|(failed, _)| *failed == side)
                        {
                            view.file_content_error = None;
                        }
                    }
                }
                self.load_selected_diff_file_content();
            }
            DiffContentMode::Diff => {
                let key = view.key.clone();
                if let Some(cached) = self.diff_prefetch_cache.get_mut(&key) {
                    cached.diffs.remove(&path);
                    cached.prefetch_plan.retain(|candidate| candidate != &path);
                }
                if let Some(view) = self.diff_view.as_mut() {
                    view.file_cache.remove(&path);
                    view.selected = None;
                }
                self.select_diff_file(path);
            }
        }
    }

    /// Explicit retry for one column's whole-file read. The other side stays cached.
    pub fn reload_diff_file_side(&mut self, side: FileSide) {
        let Some(view) = self.diff_view.as_mut() else {
            return;
        };
        view.file_contents.remove(&side);
        if view.file_content_loading == Some(side) {
            view.file_content_loading = None;
        }
        if view.file_content_queued == Some(side) {
            view.file_content_queued = None;
        }
        if view
            .file_content_error
            .as_ref()
            .is_some_and(|(failed, _)| *failed == side)
        {
            view.file_content_error = None;
        }
        self.load_selected_diff_file_content();
    }

    /// Start the bounded whole-file read for the selected changed file. Unified loads the visible
    /// side; split loads both, one at a time. A cached side, an in-flight read or a side that
    /// already failed is skipped, so repeated layout changes never duplicate a request.
    fn load_selected_diff_file_content(&mut self) {
        let Some(view) = &self.diff_view else {
            return;
        };
        if view.content_mode != DiffContentMode::File {
            return;
        }
        let Some(change) = view.selected_change().cloned() else {
            return;
        };
        let wanted = view.whole_file_sides();
        let cached = |side: FileSide| view.file_contents.contains_key(&side);
        let failed = |side: FileSide| {
            view.file_content_error
                .as_ref()
                .is_some_and(|(failed, _)| *failed == side)
        };
        let available = |side: FileSide| change.side_available(side);
        let start = view.file_content_loading.or_else(|| {
            wanted
                .iter()
                .copied()
                .find(|side| available(*side) && !cached(*side) && !failed(*side))
        });
        let queued = start.and_then(|active| {
            wanted.iter().copied().find(|side| {
                *side != active && available(*side) && !cached(*side) && !failed(*side)
            })
        });
        let start = if view.file_content_loading.is_some() {
            None
        } else {
            start
        };
        let iteration = view.iteration.clone();
        let key = view.key.clone();
        let pr = view.pr.clone();
        let backend = self.backend.clone();
        if let Some(view) = self.diff_view.as_mut() {
            view.file_content_queued = queued;
        }
        let Some(side) = start else {
            return;
        };
        let Some(iteration) = iteration else {
            if let Some(view) = self.diff_view.as_mut() {
                view.file_content_queued = None;
                view.file_content_error =
                    Some((side, "The pull-request iteration is not loaded.".into()));
            }
            return;
        };
        let Some(backend) = backend else {
            if let Some(view) = self.diff_view.as_mut() {
                view.file_content_queued = None;
                view.file_content_error =
                    Some((side, "No Azure DevOps provider is available.".into()));
            }
            return;
        };
        if let Some(view) = self.diff_view.as_mut() {
            view.file_content_loading = Some(side);
            view.file_content_queued = queued;
            if view
                .file_content_error
                .as_ref()
                .is_some_and(|(failed, _)| *failed == side)
            {
                view.file_content_error = None;
            }
        }
        let shared = Arc::clone(&self.shared);
        let msg_path = change.display_path().to_string();
        let spawned = thread::Builder::new()
            .name("devbridge-pr-file-content".into())
            .spawn(move || {
                let result = backend
                    .diff_file_content(
                        &pr.org_url,
                        &pr.project,
                        &pr.repo,
                        &change,
                        &iteration,
                        side,
                    )
                    .map_err(|err| err.message());
                shared.post(Msg::DiffFileContent {
                    key,
                    path: msg_path,
                    side,
                    result,
                });
            });
        if spawned.is_err()
            && let Some(view) = self.diff_view.as_mut()
        {
            view.file_content_loading = None;
            view.file_content_queued = None;
            view.file_content_error = Some((side, "Could not start the whole-file worker.".into()));
        }
    }

    /// Expand or collapse one changed-file folder. Rendering never changes the tree.
    pub fn toggle_diff_folder(&mut self, path: &str) {
        if let Some(view) = self.diff_view.as_mut() {
            view.toggle_folder(path);
        }
    }

    /// Switch the left pane between changed files and the repository at the PR source commit.
    /// Entering source mode starts exactly one root directory read; toggling back keeps the loaded
    /// tree so a quick switch does not refetch it.
    pub fn set_diff_list_mode(&mut self, mode: DiffListMode) {
        if mode == DiffListMode::Source {
            let Some(iteration) = self
                .diff_view
                .as_ref()
                .and_then(|view| view.iteration.clone())
            else {
                self.toast(
                    "The source browser opens once the pull-request iteration loads.",
                    true,
                );
                return;
            };
            let commit = iteration.source_commit.trim().to_string();
            if commit.is_empty() {
                self.toast("This pull request has no source commit to browse.", true);
                return;
            }
            let Some(view) = self.diff_view.as_mut() else {
                return;
            };
            if view.list_mode == mode && view.source.is_some() {
                return;
            }
            view.list_mode = mode;
            let reference = RepoRef::new(RepoRefKind::Commit, commit);
            let mut reset_auto = view.source.is_none();
            if let Some(source) = view.source.as_mut() {
                if source.reference.as_ref() != Some(&reference) {
                    source.set_reference(Some(reference));
                    reset_auto = true;
                }
            } else {
                view.source = Some(RepoExplorerState::new(Some(reference)));
            }
            if reset_auto {
                view.source_user_collapsed.clear();
                view.source_auto_expanded = 0;
                view.source_auto_stopped = false;
            }
            self.load_diff_source_dir("/");
            self.auto_expand_diff_source();
            return;
        }
        if let Some(view) = self.diff_view.as_mut() {
            view.list_mode = DiffListMode::Changed;
        }
    }

    /// Expand or collapse one source folder and request only that directory.
    pub fn toggle_diff_source_folder(&mut self, path: &str) {
        let path = normalize_item_path(path);
        let expanded = {
            let Some(view) = self.diff_view.as_mut() else {
                return;
            };
            let Some(source) = view.source.as_mut() else {
                return;
            };
            source.selected = Some(path.clone());
            source.toggle_expanded(&path)
        };
        if let Some(view) = self.diff_view.as_mut() {
            if expanded {
                view.source_user_collapsed.remove(&path);
            } else {
                view.source_user_collapsed.insert(path.clone());
            }
        }
        if expanded {
            self.load_diff_source_dir(&path);
        }
    }

    /// Select a source-browser file. Changed files also select their diff row so the right pane
    /// stays in sync; unchanged files show a bounded read-only source preview.
    pub fn select_diff_source_file(&mut self, path: &str) {
        let path = normalize_item_path(path);
        let load = {
            let Some(view) = self.diff_view.as_mut() else {
                return;
            };
            let Some(source) = view.source.as_mut() else {
                return;
            };
            source.selected = Some(path.clone());
            source.file_errors.remove(&path);
            source.content(&path).is_none() && !source.is_loading_file(&path)
        };
        let changed = self
            .diff_view
            .as_ref()
            .and_then(|view| view.change_for_source_path(&path))
            .map(|change| change.path.clone());
        if let Some(changed) = changed {
            self.select_diff_file(changed);
        }
        // Compact layouts show one pane; choosing a source file returns to its preview.
        if let Some(view) = self.diff_view.as_mut() {
            view.files_open = false;
        }
        if load {
            self.load_diff_source_file(&path);
        }
    }

    /// Progressively open Source-mode folders. The pass walks loaded directories breadth-first,
    /// expands folders at row depths 0 and 1, and stops at [`SOURCE_AUTO_EXPAND_DIRS`] automatic
    /// folders or [`SOURCE_AUTO_EXPAND_ENTRIES`] loaded entries. It only runs from state actions
    /// and `DiffSourceTree` replies; render never fetches a directory.
    fn auto_expand_diff_source(&mut self) {
        let Some(view) = self.diff_view.as_ref() else {
            return;
        };
        if view.list_mode != DiffListMode::Source || view.source_auto_stopped {
            return;
        }
        let Some(source) = view.source.as_ref() else {
            return;
        };
        let mut queue = VecDeque::from([("/".to_string(), 0usize)]);
        let mut visited = HashSet::new();
        let mut seen_candidates = HashSet::new();
        let mut candidates = Vec::new();
        while let Some((dir, depth)) = queue.pop_front() {
            if !visited.insert(dir.clone()) {
                continue;
            }
            let Some(state) = source.dirs.get(&dir) else {
                continue;
            };
            if !state.loaded {
                continue;
            }
            for entry in &state.entries {
                if !entry.is_folder {
                    continue;
                }
                if depth < SOURCE_AUTO_EXPAND_DEPTH
                    && !source.expanded.contains(&entry.path)
                    && !view.source_user_collapsed.contains(&entry.path)
                    && seen_candidates.insert(entry.path.clone())
                {
                    candidates.push(entry.path.clone());
                }
                if source.expanded.contains(&entry.path) {
                    queue.push_back((entry.path.clone(), depth + 1));
                }
            }
        }
        if candidates.is_empty() {
            return;
        }

        let mut to_load = Vec::new();
        {
            let Some(view) = self.diff_view.as_mut() else {
                return;
            };
            let Some(source) = view.source.as_mut() else {
                return;
            };
            for path in candidates {
                if view.source_auto_expanded >= SOURCE_AUTO_EXPAND_DIRS
                    || source.tree_entries >= SOURCE_AUTO_EXPAND_ENTRIES
                {
                    view.source_auto_stopped = true;
                    break;
                }
                if source.expanded.contains(&path) || view.source_user_collapsed.contains(&path) {
                    continue;
                }
                source.expanded.insert(path.clone());
                view.source_auto_expanded += 1;
                to_load.push(path);
            }
        }
        for path in to_load {
            self.load_diff_source_dir(&path);
        }
    }

    /// Explicitly reload the source tree at the PR source commit.
    pub fn refresh_diff_source(&mut self) {
        if let Some(view) = self.diff_view.as_mut() {
            if let Some(source) = view.source.as_mut() {
                source.refresh();
            }
            view.source_auto_expanded = 0;
            view.source_auto_stopped = false;
        }
        self.load_diff_source_dir("/");
    }

    /// Retry one source file read without changing the tree.
    pub fn reload_diff_source_file(&mut self) {
        let path = {
            let Some(view) = self.diff_view.as_ref() else {
                return;
            };
            let Some(source) = view.source.as_ref() else {
                return;
            };
            let Some(path) = source.selected.clone() else {
                return;
            };
            if source.entry(&path).is_none_or(|entry| entry.is_folder) {
                return;
            };
            path
        };
        if let Some(view) = self.diff_view.as_mut()
            && let Some(source) = view.source.as_mut()
        {
            source.files.remove(&path);
            source.file_errors.remove(&path);
            source.loading_files.remove(&path);
        }
        self.load_diff_source_file(&path);
    }

    fn diff_source_target(&self) -> Option<(String, String, String, String, String)> {
        let view = self.diff_view.as_ref()?;
        let iteration = view.iteration.as_ref()?;
        Some((
            view.key.clone(),
            view.pr.org_url.clone(),
            view.pr.project.clone(),
            view.pr.repo.clone(),
            iteration.source_commit.clone(),
        ))
    }

    fn load_diff_source_dir(&mut self, dir: &str) {
        let dir = normalize_item_path(dir);
        let Some((key, org_url, project, repository, commit)) = self.diff_source_target() else {
            return;
        };
        let backend = self.backend.clone();
        let shared = Arc::clone(&self.shared);
        let (generation, reference) = {
            let Some(view) = self.diff_view.as_mut() else {
                return;
            };
            let Some(source) = view.source.as_mut() else {
                return;
            };
            let reference = source
                .reference
                .clone()
                .unwrap_or_else(|| RepoRef::new(RepoRefKind::Commit, commit.clone()));
            let generation = source.generation;
            let entry = source.dirs.entry(dir.clone()).or_default();
            if entry.loading || entry.loaded || entry.error.is_some() {
                return;
            }
            entry.loading = true;
            (generation, reference)
        };
        let Some(backend) = backend else {
            if let Some(view) = self.diff_view.as_mut()
                && let Some(source) = view.source.as_mut()
            {
                source.apply_tree_error(&dir, "No Azure DevOps provider is available.".into());
            }
            return;
        };
        let msg_key = key.clone();
        let msg_dir = dir.clone();
        let worker_dir = dir.clone();
        let spawn = thread::Builder::new()
            .name("devbridge-diff-source-tree".into())
            .spawn(move || {
                let result = backend
                    .repo_tree(
                        &org_url,
                        &project,
                        &repository,
                        &worker_dir,
                        &reference.name,
                        reference.kind,
                    )
                    .map_err(|err| err.message());
                shared.post(Msg::DiffSourceTree {
                    key: msg_key,
                    generation,
                    dir: msg_dir,
                    result,
                });
            });
        if spawn.is_err()
            && let Some(view) = self.diff_view.as_mut()
            && let Some(source) = view.source.as_mut()
        {
            source.apply_tree_error(&dir, "Could not start the source-tree worker.".into());
        }
    }

    fn load_diff_source_file(&mut self, path: &str) {
        let path = normalize_item_path(path);
        let Some((key, org_url, project, repository, commit)) = self.diff_source_target() else {
            return;
        };
        let backend = self.backend.clone();
        let shared = Arc::clone(&self.shared);
        let generation = {
            let Some(view) = self.diff_view.as_mut() else {
                return;
            };
            let Some(source) = view.source.as_mut() else {
                return;
            };
            let generation = source.generation;
            if !source.loading_files.insert(path.clone()) {
                return;
            }
            generation
        };
        let Some(backend) = backend else {
            if let Some(view) = self.diff_view.as_mut()
                && let Some(source) = view.source.as_mut()
            {
                source
                    .apply_file_result(&path, Err("No Azure DevOps provider is available.".into()));
            }
            return;
        };
        let msg_key = key.clone();
        let msg_path = path.clone();
        let worker_path = path.clone();
        let spawn = thread::Builder::new()
            .name("devbridge-diff-source-file".into())
            .spawn(move || {
                let result = backend
                    .repo_file_content(
                        &org_url,
                        &project,
                        &repository,
                        &worker_path,
                        &commit,
                        RepoRefKind::Commit,
                    )
                    .map_err(|err| err.message());
                shared.post(Msg::DiffSourceFile {
                    key: msg_key,
                    generation,
                    path: msg_path,
                    result,
                });
            });
        if spawn.is_err()
            && let Some(view) = self.diff_view.as_mut()
            && let Some(source) = view.source.as_mut()
        {
            source.apply_file_result(&path, Err("Could not start the source-file worker.".into()));
        }
    }

    /// Select a diff line and open a line-scoped draft. This never posts; the composer waits for
    /// an explicit submit.
    /// Highlight a diff line without opening a composer.
    #[cfg(test)]
    pub fn select_diff_line(&mut self, side: CommentSide, line: u32) {
        if let Some(view) = self.diff_view.as_mut()
            && view.selected_change().is_some()
        {
            view.selected_line = Some(DiffLineSelection { side, line });
        }
    }

    /// Explicitly start a new line-comment draft from the diff gutter. The composer only posts
    /// after Submit; selecting or highlighting a line never does.
    pub fn start_diff_line_comment(&mut self, side: CommentSide, line: u32) -> bool {
        let Some(path) = self
            .diff_view
            .as_ref()
            .and_then(DiffView::selected_change)
            .map(|change| change.display_path().to_string())
        else {
            return false;
        };
        if self.open_diff_composer(ThreadTarget::Line { path, side, line }, None)
            && let Some(view) = self.diff_view.as_mut()
        {
            view.selected_line = Some(DiffLineSelection { side, line });
            return true;
        }
        false
    }

    /// Open a reply draft for an existing thread. The newest visible comment becomes the parent,
    /// so Azure DevOps appends the child after the latest activity. This only prepares a draft;
    /// nothing is sent until [`State::submit_diff_comment`] runs.
    pub fn start_diff_reply(&mut self, thread_id: i64) -> bool {
        let Some(thread) = self
            .diff_view
            .as_ref()
            .and_then(|view| view.thread(thread_id))
            .cloned()
        else {
            return false;
        };
        if thread.is_system() {
            self.toast("System activity threads cannot be replied to.", true);
            return false;
        }
        let Some(reply) = thread_reply(&thread) else {
            self.toast("This thread has no comment to reply to.", true);
            return false;
        };
        self.open_diff_composer(thread_reply_target(&thread), Some(reply))
    }

    /// Open or retarget the composer. A reply and a new thread are different destinations even
    /// when they share a line.
    fn open_diff_composer(&mut self, target: ThreadTarget, reply: Option<ThreadReply>) -> bool {
        let mut blocked = false;
        let mut accepted = false;
        if let Some(view) = self.diff_view.as_mut() {
            if let Some(composer) = view.composer.as_mut() {
                if composer.posting {
                    return false;
                }
                if composer.target == target && composer.reply == reply {
                    return true;
                }
                if composer.has_draft() {
                    blocked = true;
                } else {
                    composer.target = target;
                    composer.reply = reply;
                    composer.error = None;
                    accepted = true;
                }
            } else {
                let mut composer = CommentComposer::new(target);
                composer.reply = reply;
                view.composer = Some(composer);
                accepted = true;
            }
        }
        if blocked {
            self.toast("Finish or cancel the current comment first.", true);
        }
        accepted
    }

    /// Explicitly resolve, close or reopen one thread. Only the Resolve/Close/Reopen actions call
    /// this; refresh and selection paths never do. One mutation runs at a time and its failure
    /// stays attached to the thread card.
    pub fn set_diff_thread_status(&mut self, thread_id: i64, status: ThreadStatus) {
        let Some(view) = self.diff_view.as_ref() else {
            return;
        };
        if view.thread_busy.is_some() {
            return;
        }
        let Some(thread) = view.thread(thread_id) else {
            return;
        };
        if thread.is_system() {
            self.toast("System activity threads cannot be changed.", true);
            return;
        }
        if thread.status_is(status.as_str()) {
            return;
        }
        let Some(backend) = self.backend.clone() else {
            let error = "No Azure DevOps provider is available.".to_string();
            if let Some(view) = self.diff_view.as_mut() {
                view.thread_error = Some((thread_id, error.clone()));
            }
            self.toast(error, true);
            return;
        };
        let key = view.key.clone();
        let pr = view.pr.clone();
        if let Some(view) = self.diff_view.as_mut() {
            view.thread_busy = Some(thread_id);
            if view
                .thread_error
                .as_ref()
                .is_some_and(|(id, _)| *id == thread_id)
            {
                view.thread_error = None;
            }
        }
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-pr-thread-status".into())
            .spawn(move || {
                let result = backend
                    .set_pr_thread_status(&pr, thread_id, status)
                    .map_err(|err| err.message());
                shared.post(Msg::ThreadStatusUpdated {
                    key,
                    thread_id,
                    status,
                    result,
                });
            });
        if spawned.is_err()
            && let Some(view) = self.diff_view.as_mut()
        {
            view.thread_busy = None;
            view.thread_error = Some((
                thread_id,
                "Could not start the thread update worker.".into(),
            ));
        }
    }

    /// Open a pull-request-wide draft on the PR detail card.
    pub fn start_pr_comment(&mut self) -> bool {
        self.open_pr_composer(ThreadTarget::General, None)
    }

    /// Show or hide automatic system activity threads in the PR Overview.
    pub fn toggle_pr_comments_system(&mut self) {
        self.pr_comments_show_system = !self.pr_comments_show_system;
    }

    /// Open a reply draft from a detail-card thread.
    pub fn start_pr_reply(&mut self, thread_id: i64) -> bool {
        let Some(thread) = self
            .pr_comments
            .as_ref()
            .and_then(|comments| comments.threads.thread(thread_id))
            .cloned()
        else {
            return false;
        };
        if thread.is_system() {
            self.toast("System activity threads cannot be replied to.", true);
            return false;
        }
        let Some(reply) = thread_reply(&thread) else {
            self.toast("This thread has no comment to reply to.", true);
            return false;
        };
        self.open_pr_composer(thread_reply_target(&thread), Some(reply))
    }

    fn open_pr_composer(&mut self, target: ThreadTarget, reply: Option<ThreadReply>) -> bool {
        let mut blocked = false;
        let mut accepted = false;
        if let Some(comments) = self.pr_comments.as_mut() {
            if let Some(composer) = comments.composer.as_mut() {
                if composer.posting {
                    return false;
                }
                if composer.target == target && composer.reply == reply {
                    return true;
                }
                if composer.has_draft() {
                    blocked = true;
                } else {
                    composer.target = target;
                    composer.reply = reply;
                    composer.error = None;
                    accepted = true;
                }
            } else {
                let mut composer = CommentComposer::new(target);
                composer.reply = reply;
                comments.composer = Some(composer);
                accepted = true;
            }
        }
        if blocked {
            self.toast("Finish or cancel the current comment first.", true);
        }
        accepted
    }

    pub fn cancel_pr_comment(&mut self) -> bool {
        let Some(comments) = self.pr_comments.as_mut() else {
            return false;
        };
        if comments
            .composer
            .as_ref()
            .is_some_and(|composer| composer.posting)
        {
            return false;
        }
        comments.composer.take().is_some()
    }

    /// Explicitly post the detail-card draft. Nothing is sent until this runs.
    pub fn submit_pr_comment(&mut self) {
        let backend = self.backend.clone();
        let shared = Arc::clone(&self.shared);
        let Some(comments) = self.pr_comments.as_mut() else {
            return;
        };
        let Some(composer) = comments.composer.as_mut() else {
            return;
        };
        if composer.posting {
            return;
        }
        let content = composer.text.text.trim().to_string();
        if content.is_empty() {
            composer.error = Some(if composer.reply.is_some() {
                "Write a reply before posting.".into()
            } else {
                "Write a comment before posting.".into()
            });
            return;
        }
        let Some(backend) = backend else {
            composer.error = Some("No Azure DevOps provider is available.".into());
            return;
        };
        let target = composer.target.clone();
        let reply = composer.reply.clone();
        composer.posting = true;
        composer.error = None;
        let key = comments.key.clone();
        let pr = comments.pr.clone();
        let spawned = thread::Builder::new()
            .name("devbridge-pr-detail-comment".into())
            .spawn(move || {
                let result = match reply {
                    Some(reply) => backend
                        .reply_to_pr_thread(&pr, reply.thread_id, reply.parent_comment_id, &content)
                        .map_err(|err| err.message()),
                    None => backend
                        .post_pr_comment(
                            &pr.org_url,
                            &pr.project,
                            &pr.repo,
                            pr.id,
                            &content,
                            &target,
                        )
                        .map_err(|err| err.message()),
                };
                shared.post(Msg::CommentPosted { key, result });
            });
        if spawned.is_err()
            && let Some(comments) = self.pr_comments.as_mut()
            && let Some(composer) = comments.composer.as_mut()
        {
            composer.posting = false;
            composer.error = Some("Could not start the comment worker.".into());
        }
    }

    /// Explicit thread status action from the detail card.
    pub fn set_pr_thread_status(&mut self, thread_id: i64, status: ThreadStatus) {
        let Some(comments) = self.pr_comments.as_ref() else {
            return;
        };
        if comments.thread_busy.is_some() {
            return;
        }
        let Some(thread) = comments.threads.thread(thread_id) else {
            return;
        };
        if thread.is_system() {
            self.toast("System activity threads cannot be changed.", true);
            return;
        }
        if thread.status_is(status.as_str()) {
            return;
        }
        let Some(backend) = self.backend.clone() else {
            let error = "No Azure DevOps provider is available.".to_string();
            if let Some(comments) = self.pr_comments.as_mut() {
                comments.thread_error = Some((thread_id, error.clone()));
            }
            self.toast(error, true);
            return;
        };
        let key = comments.key.clone();
        let pr = comments.pr.clone();
        if let Some(comments) = self.pr_comments.as_mut() {
            comments.thread_busy = Some(thread_id);
            if comments
                .thread_error
                .as_ref()
                .is_some_and(|(id, _)| *id == thread_id)
            {
                comments.thread_error = None;
            }
        }
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-pr-detail-thread-status".into())
            .spawn(move || {
                let result = backend
                    .set_pr_thread_status(&pr, thread_id, status)
                    .map_err(|err| err.message());
                shared.post(Msg::ThreadStatusUpdated {
                    key,
                    thread_id,
                    status,
                    result,
                });
            });
        if spawned.is_err()
            && let Some(comments) = self.pr_comments.as_mut()
        {
            comments.thread_busy = None;
            comments.thread_error = Some((
                thread_id,
                "Could not start the thread update worker.".into(),
            ));
        }
    }

    /// Cancel the draft. Returns true when a composer or line selection was cleared, so Escape
    /// can close the viewer only on the second press.
    pub fn cancel_diff_comment(&mut self) -> bool {
        let Some(view) = self.diff_view.as_mut() else {
            return false;
        };
        if view
            .composer
            .as_ref()
            .is_some_and(|composer| composer.posting)
        {
            return false;
        }
        let had_composer = view.composer.take().is_some();
        let had_line = view.selected_line.take().is_some();
        had_composer || had_line
    }

    /// Send the current draft, as a new thread or a reply to an existing one. The guard on
    /// `posting` makes a double click and repeated Enter presses no-ops; the composer is cleared
    /// only after a successful response.
    pub fn submit_diff_comment(&mut self) {
        let backend = self.backend.clone();
        let shared = Arc::clone(&self.shared);
        let Some(view) = self.diff_view.as_mut() else {
            return;
        };
        let Some(composer) = view.composer.as_mut() else {
            return;
        };
        if composer.posting {
            return;
        }
        let content = composer.text.text.trim().to_string();
        if content.is_empty() {
            composer.error = Some(if composer.reply.is_some() {
                "Write a reply before posting.".into()
            } else {
                "Write a comment before posting.".into()
            });
            return;
        }
        let Some(backend) = backend else {
            composer.error = Some("No Azure DevOps provider is available.".into());
            return;
        };
        let target = composer.target.clone();
        let reply = composer.reply.clone();
        composer.posting = true;
        composer.error = None;
        let key = view.key.clone();
        let pr = view.pr.clone();
        let spawned = thread::Builder::new()
            .name("devbridge-pr-comment".into())
            .spawn(move || {
                let result = match reply {
                    Some(reply) => backend
                        .reply_to_pr_thread(&pr, reply.thread_id, reply.parent_comment_id, &content)
                        .map_err(|err| err.message()),
                    None => backend
                        .post_pr_comment(
                            &pr.org_url,
                            &pr.project,
                            &pr.repo,
                            pr.id,
                            &content,
                            &target,
                        )
                        .map_err(|err| err.message()),
                };
                shared.post(Msg::CommentPosted { key, result });
            });
        if spawned.is_err()
            && let Some(view) = self.diff_view.as_mut()
            && let Some(composer) = view.composer.as_mut()
        {
            composer.posting = false;
            composer.error = Some("Could not start the comment worker.".into());
        }
    }

    /// Toggle app-local viewed state for one file and persist it for this pull request.
    pub fn toggle_diff_viewed(&mut self, path: &str) {
        let Some(normalized) = normalize_path(path) else {
            return;
        };
        let mut changed = false;
        if let Some(view) = self.diff_view.as_mut()
            && view
                .files
                .iter()
                .any(|change| change.display_path() == normalized)
        {
            let viewed = !view.is_viewed(&normalized);
            view.set_viewed(&normalized, viewed);
            changed = true;
        }
        if changed {
            self.save_diff_viewed();
            self.remember_diff_progress();
        }
    }

    /// Toggle every changed file under a folder. The folder row is checked only when every
    /// descendant is viewed; the operation includes nested folders and persists the same viewed
    /// preference map as individual file toggles.
    pub fn toggle_diff_folder_viewed(&mut self, path: &str) {
        let Some(folder) = normalize_path(path) else {
            return;
        };
        let Some(view) = self.diff_view.as_ref() else {
            return;
        };
        let files: Vec<String> = view
            .files
            .iter()
            .filter(|change| {
                !change.is_folder
                    && crate::diff::folder_contains_path(&format!("/{folder}"), &change.path)
            })
            .map(|change| change.path.clone())
            .collect();
        if files.is_empty() {
            return;
        }
        let viewed = !files.iter().all(|path| view.is_viewed(path));
        if let Some(view) = self.diff_view.as_mut() {
            for file in &files {
                view.set_viewed(file, viewed);
            }
        }
        self.save_diff_viewed();
        self.remember_diff_progress();
    }

    pub fn mark_all_diff_viewed(&mut self) {
        if let Some(view) = self.diff_view.as_mut() {
            view.mark_all_viewed();
        }
        self.save_diff_viewed();
        self.remember_diff_progress();
    }

    pub fn reset_diff_viewed(&mut self) {
        if let Some(view) = self.diff_view.as_mut() {
            view.reset_viewed();
        }
        self.save_diff_viewed();
        self.remember_diff_progress();
    }

    fn remember_diff_progress(&mut self) {
        let Some(view) = &self.diff_view else {
            return;
        };
        self.diff_stats.insert(
            view.key.clone(),
            DiffStats {
                files: view.total_files(),
                viewed: view.viewed_count(),
                threads: view.comment_count(),
            },
        );
    }

    /// Review progress from a prefetched list without an open view. Viewed marks come from the
    /// local store and thread count from the already-cached thread read; no network request is
    /// made here, and none runs on render.
    fn remember_prefetch_progress(&mut self, key: &str) {
        let Some(cached) = self.diff_prefetch_cache.get(key) else {
            return;
        };
        let viewed = viewed_files_for(
            &self.db,
            &cached.pr,
            &cached.files.iteration,
            &cached.files.files,
        )
        .len();
        let threads = self
            .pr_threads_cache
            .get(key)
            .map(|threads| threads.threads.len())
            .or_else(|| self.diff_stats.get(key).map(|stats| stats.threads))
            .unwrap_or(0);
        let stats = DiffStats {
            files: cached.files.files.len(),
            viewed,
            threads,
        };
        self.diff_stats.insert(key.to_string(), stats);
    }

    /// Store a prefetch and bound the in-memory cache. Entries with a live worker are kept so
    /// their file responses still have somewhere to land.
    fn store_prefetch(&mut self, key: String, cached: CachedDiffPrefetch) {
        if !self.diff_prefetch_cache.contains_key(&key)
            && self.diff_prefetch_cache.len() >= DIFF_PREFETCH_CACHE_LIMIT
            && let Some(oldest) = self
                .diff_prefetch_cache
                .iter()
                .filter(|(candidate, _)| !self.diff_prefetch_in_flight.contains_key(*candidate))
                .min_by_key(|(_, entry)| entry.fetched_at)
                .map(|(candidate, _)| candidate.clone())
        {
            self.diff_prefetch_cache.remove(&oldest);
        }
        self.diff_prefetch_cache.insert(key, cached);
    }

    fn save_diff_viewed(&mut self) {
        let Some(view) = &self.diff_view else {
            return;
        };
        let Some(iteration) = &view.iteration else {
            return;
        };
        let Some(key) = viewed_pref_key(&view.pr) else {
            return;
        };
        // A partial update scope only knows its own files. Preserve marks from other scopes and
        // update/remove only the paths in the current file list.
        let mut files = load_viewed_files(&self.db, &view.pr, iteration);
        for change in &view.files {
            let Some(path) = normalize_path(&change.path) else {
                continue;
            };
            if view.viewed.contains(&path) {
                files.insert(path, change_identity(change));
            } else {
                files.remove(&path);
            }
        }
        let Ok(payload) = serde_json::to_string(&ViewedFiles {
            iteration_id: iteration.id,
            files,
        }) else {
            return;
        };
        let _ = self.db.set_pref(&key, &payload);
    }

    /// The signed-in user's current vote on this PR, when their reviewer row is known.
    pub fn current_user_vote(&self, pr: &PullRequest) -> Option<i32> {
        let me = self.env.user.as_ref()?;
        pr.reviewers.iter().find_map(|reviewer| {
            let same_unique = !me.unique_name.is_empty()
                && reviewer.unique_name.eq_ignore_ascii_case(&me.unique_name);
            let same_name =
                !me.display_name.is_empty() && reviewer.name.eq_ignore_ascii_case(&me.display_name);
            (same_unique || same_name).then_some(reviewer.vote)
        })
    }

    pub fn vote_busy(&self, pr: &PullRequest) -> bool {
        self.pr_vote_busy.as_deref() == Some(pr.key().as_str())
    }

    /// Cast one of Azure DevOps' explicit review votes (+10, +5, -5, -10 or a 0 reset). The
    /// request runs on a worker thread and concurrent votes are refused.
    pub fn vote_pr(&mut self, pr: &PullRequest, vote: i32) {
        if !matches!(vote, 10 | 5 | -5 | -10 | 0) {
            self.toast("That is not an Azure DevOps pull-request vote.", true);
            return;
        }
        if !pr.is_active() {
            self.toast("Only active pull requests can be voted on.", true);
            return;
        }
        if self.pr_vote_busy.is_some() {
            self.toast("A vote is already being sent.", true);
            return;
        }
        if self.current_user_vote(pr) == Some(vote) {
            self.toast("That vote is already set on this pull request.", false);
            return;
        }
        let Some(backend) = self.backend.clone() else {
            self.toast("No Azure DevOps provider is available.", true);
            return;
        };
        let key = pr.key();
        self.pr_vote_busy = Some(key.clone());
        self.confirm_reject = None;
        self.pr_action_menu = None;
        let pr = pr.clone();
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-pr-vote".into())
            .spawn(move || {
                let result = backend
                    .vote_pull_request(&pr.org_url, &pr.project, &pr.repo, pr.id, vote)
                    .map_err(|err| err.message());
                shared.post(Msg::Voted { key, vote, result });
            });
        if spawned.is_err() {
            self.pr_vote_busy = None;
            self.toast("Could not start the vote worker.", true);
        }
    }

    pub fn request_reject(&mut self, pr: &PullRequest) {
        if !pr.is_active() || self.pr_vote_busy.is_some() {
            return;
        }
        if self.current_user_vote(pr) == Some(-10) {
            self.toast("You already rejected this pull request.", false);
            return;
        }
        self.pr_action_menu = None;
        self.confirm_reject = Some(pr.clone());
        self.clear_pending_focus();
    }

    pub fn confirm_reject_vote(&mut self) {
        let Some(pr) = self.confirm_reject.take() else {
            return;
        };
        self.vote_pr(&pr, -10);
    }

    pub fn cancel_reject(&mut self) {
        self.confirm_reject = None;
    }

    /// Open the compact review-action menu. Only active PRs have votes to cast.
    pub fn open_pr_action_menu(&mut self, pr: &PullRequest) {
        if !pr.is_active() || self.pr_vote_busy.is_some() {
            return;
        }
        self.pr_action_menu = Some(pr.clone());
        self.clear_pending_focus();
    }

    pub fn close_pr_action_menu(&mut self) {
        self.pr_action_menu = None;
    }

    /// Apply a vote chosen from the review-action menu. Reject still takes the explicit
    /// confirmation path; nothing is sent until the menu item is pressed.
    pub fn vote_from_action_menu(&mut self, pr: &PullRequest, vote: i32) {
        self.pr_action_menu = None;
        if vote == -10 {
            self.request_reject(pr);
        } else {
            self.vote_pr(pr, vote);
        }
    }

    /// Whether this policy currently has a requeue request in flight.
    pub fn policy_rerun_busy(&self, policy: &Policy) -> bool {
        self.policy_rerun_busy.contains(&policy.evaluation_id)
    }

    /// The last requeue failure for this exact evaluation, if any.
    pub fn policy_rerun_error(&self, policy: &Policy) -> Option<&str> {
        self.policy_rerun_errors
            .get(&policy.evaluation_id)
            .map(String::as_str)
    }

    /// Requeue every failed evaluation on the open PR. Requests are independent and explicit;
    /// nothing runs until the header action is pressed.
    pub fn rerun_failed_policies(&mut self, pr: &PullRequest) {
        let Some(detail) = self
            .pr_detail
            .as_ref()
            .filter(|detail| detail.key == pr.key())
        else {
            return;
        };
        let policies = detail.policies.clone();
        self.requeue_failed_policies(pr, &policies);
    }

    /// Requeue the failed checks cached for an inbox row. The row menu only offers this when
    /// [`crate::ui::prs::RowActions::rerun_checks`] found a failed evaluation; no detail read is
    /// started and nothing is fetched to decide eligibility.
    pub fn rerun_cached_failed_policies(&mut self, pr: &PullRequest) {
        let policies = self.pr_checks.get(&pr.key()).cloned().unwrap_or_default();
        self.requeue_failed_policies(pr, &policies);
    }

    fn requeue_failed_policies(&mut self, pr: &PullRequest, policies: &[Policy]) {
        let failed: Vec<Policy> = policies
            .iter()
            .filter(|policy| policy.can_rerun())
            .cloned()
            .collect();
        if failed.is_empty() {
            self.toast("No failed policy evaluations to re-run.", true);
            return;
        }
        if self.backend.is_none() {
            let message = "No Azure DevOps provider is available.".to_string();
            for policy in &failed {
                self.policy_rerun_errors
                    .insert(policy.evaluation_id.clone(), message.clone());
            }
            self.toast(message, true);
            return;
        }
        for policy in failed {
            self.requeue_policy(pr, &policy);
        }
    }

    /// Requeue one failed policy evaluation on a worker thread. The bodyless PATCH is only sent
    /// from this explicit action; success refreshes the policy list, failure stays on the row.
    pub fn requeue_policy(&mut self, pr: &PullRequest, policy: &Policy) {
        if !policy.can_rerun() {
            self.toast("Only failed policy evaluations can be re-run.", true);
            return;
        }
        if !pr.is_active() {
            self.toast("Only policies on active pull requests can be re-run.", true);
            return;
        }
        let evaluation_id = policy.evaluation_id.trim().to_string();
        if self.policy_rerun_busy.contains(&evaluation_id) {
            return;
        }
        let key = pr.key();
        let Some(backend) = self.backend.clone() else {
            let message = "No Azure DevOps provider is available.".to_string();
            self.policy_rerun_errors
                .insert(evaluation_id, message.clone());
            self.toast(message, true);
            return;
        };
        self.policy_rerun_busy.insert(evaluation_id.clone());
        self.policy_rerun_errors.remove(&evaluation_id);
        let org_url = pr.org_url.clone();
        let project = pr.project.clone();
        let shared = Arc::clone(&self.shared);
        let worker_evaluation = evaluation_id.clone();
        let spawned = thread::Builder::new()
            .name("devbridge-policy-rerun".into())
            .spawn(move || {
                let result = backend
                    .requeue_policy_evaluation(&org_url, &project, &worker_evaluation)
                    .map_err(|err| err.message());
                shared.post(Msg::PolicyRerun {
                    key,
                    evaluation_id: worker_evaluation,
                    result,
                });
            });
        if spawned.is_err() {
            self.policy_rerun_busy.remove(&evaluation_id);
            let message = "Could not start the policy re-run worker.".to_string();
            self.policy_rerun_errors
                .insert(evaluation_id, message.clone());
            self.toast(message, true);
        }
    }

    /// Open a build-validation policy's run in the existing in-app Pipelines run detail.
    pub fn open_policy_run(&mut self, pr: &PullRequest, policy: &Policy) {
        let Some(build_id) = policy.build_id.filter(|id| *id > 0) else {
            self.toast("This policy does not report a build run.", true);
            return;
        };
        self.set_screen(Screen::Pipelines);
        self.open_run_id(pr.org_url.clone(), pr.project.clone(), build_id);
        self.request_focus(FocusTarget::RunDetail);
    }

    /// Whether the loaded policy evaluations allow completion. Unknown/loading policy data is
    /// treated as not ready so the primary header action becomes auto-complete instead of a
    /// disabled Complete button. Non-blocking policies never block completion.
    pub fn pr_policies_allow_completion(&self, pr: &PullRequest) -> bool {
        let Some(detail) = self
            .pr_detail
            .as_ref()
            .filter(|detail| detail.key == pr.key())
        else {
            return false;
        };
        if detail.loading && detail.policies.is_empty() {
            return false;
        }
        if detail.error.is_some() && detail.policies.is_empty() {
            return false;
        }
        !detail
            .policies
            .iter()
            .any(|policy| policy.blocking && !policy.passed())
    }

    /// The header's policy-aware completion gate. Merge readiness (draft, conflicts, missing
    /// commit) and blocking policy states must both allow completion.
    pub fn pr_can_complete_now(&self, pr: &PullRequest) -> bool {
        pr.can_complete() && self.pr_policies_allow_completion(pr)
    }

    /// Force completion is offered only when merge readiness is otherwise valid and a blocking
    /// policy is the sole obstacle. Drafts, conflicts and a missing source commit cannot be forced.
    pub fn pr_can_force_complete(&self, pr: &PullRequest) -> bool {
        if !pr.can_complete() {
            return false;
        }
        self.pr_detail
            .as_ref()
            .filter(|detail| detail.key == pr.key() && detail.error.is_none())
            .is_some_and(|detail| {
                detail
                    .policies
                    .iter()
                    .any(|policy| policy.blocking && !policy.passed())
            })
    }

    /// Open auto-complete with the current settings (or safe defaults). Used by both the
    /// primary header action and the action menu.
    pub fn open_pr_auto_complete(&mut self, pr: &PullRequest) {
        let (strategy, delete_source_branch) = pr
            .auto_complete
            .as_ref()
            .map(|auto| {
                (
                    MergeStrategy::from_api_value(&auto.merge_strategy)
                        .unwrap_or(MergeStrategy::NoFastForward),
                    auto.delete_source_branch,
                )
            })
            .unwrap_or((MergeStrategy::NoFastForward, false));
        self.open_pr_action(
            pr,
            PrActionKind::AutoComplete {
                strategy,
                delete_source_branch,
            },
        );
    }

    /// Open the repository's New pull request form. The target defaults to the repository's
    /// default branch and the branch picker reads through the existing cached branch path.
    /// Nothing is written until the user submits the form.
    pub fn open_pr_create_form(&mut self) -> bool {
        if self.pr_create.is_some() {
            return false;
        }
        let Some(repo) = self.selected_repo_ref().cloned() else {
            self.toast("Open a repository before creating a pull request.", true);
            return false;
        };
        self.pr_action_menu = None;
        self.repo_actions_menu = false;
        self.pr_action = None;
        self.pr_reviewers_form = None;
        self.merge_form = None;
        self.pr_create = Some(PrCreateForm {
            source: TextEdit::default(),
            target: TextEdit::new(repo.default_branch.clone()),
            source_picker: ComboboxState::default(),
            target_picker: ComboboxState::default(),
            source_manual: false,
            target_manual: false,
            title: TextEdit::default(),
            description: TextEdit::default(),
            reviewers: Vec::new(),
            reviewer_query: TextEdit::default(),
            reviewer_results: Vec::new(),
            reviewer_lookup_busy: false,
            reviewer_lookup_error: None,
            reviewer_lookup_request: 0,
            description_touched: false,
            template_hint: None,
            template_request: 0,
            draft: false,
            busy: false,
            error: None,
            request: 0,
            repo: repo.clone(),
        });
        self.load_repo_branches(&repo.org_url, &repo.project, &repo.name);
        self.load_pr_create_template(&repo);
        self.clear_pending_focus();
        true
    }

    /// One bounded background template read for the form that just opened. Only explicit opening
    /// starts it; the reply is applied by `Msg::PrCreateTemplate` when it arrives.
    fn load_pr_create_template(&mut self, repo: &Repo) {
        let Some(form) = self.pr_create.as_mut() else {
            return;
        };
        let reference = if repo.default_branch.trim().is_empty() {
            form.target.text.trim().to_string()
        } else {
            repo.default_branch.trim().to_string()
        };
        if reference.is_empty() {
            return;
        }
        self.pr_create_template_seq = self.pr_create_template_seq.wrapping_add(1).max(1);
        let request = self.pr_create_template_seq;
        form.template_request = request;
        let Some(backend) = self.backend.clone() else {
            // Headless fixtures and tests have no provider; creation still works without a
            // template and the form must not report this as an error.
            return;
        };
        let (org_url, project, repository) = (
            repo.org_url.clone(),
            repo.project.clone(),
            repo.name.clone(),
        );
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-pr-template".into())
            .spawn(move || {
                let (path, result) =
                    read_pr_create_template(&backend, &org_url, &project, &repository, &reference);
                shared.post(Msg::PrCreateTemplate {
                    request,
                    path,
                    result,
                });
            });
        if spawned.is_err()
            && let Some(form) = self.pr_create.as_mut()
        {
            // A failed worker is not an error the user needs to see: the form simply has no
            // template, exactly like a repository without one.
            form.template_request = 0;
        }
    }

    pub fn close_pr_create_form(&mut self) {
        if self.pr_create.as_ref().is_some_and(|form| form.busy) {
            return;
        }
        self.pr_create = None;
    }

    pub fn toggle_pr_create_draft(&mut self) {
        if let Some(form) = &mut self.pr_create
            && !form.busy
        {
            form.draft = !form.draft;
        }
    }

    /// Set one branch from the cached-branch combobox.
    pub fn set_pr_create_branch(&mut self, source: bool, branch: &str) {
        let Some(form) = self.pr_create.as_mut().filter(|form| !form.busy) else {
            return;
        };
        if source {
            form.source = TextEdit::new(branch);
            form.source_manual = false;
            form.source_picker.close();
        } else {
            form.target = TextEdit::new(branch);
            form.target_manual = false;
            form.target_picker.close();
        }
        form.error = None;
    }

    /// Exchange the source and target branch values. This is a form action only; nothing is sent.
    pub fn swap_pr_create_branches(&mut self) {
        let Some(form) = self.pr_create.as_mut().filter(|form| !form.busy) else {
            return;
        };
        std::mem::swap(&mut form.source, &mut form.target);
        std::mem::swap(&mut form.source_manual, &mut form.target_manual);
        form.source_picker.close();
        form.target_picker.close();
        form.error = None;
    }

    /// Reveal or hide the free-text fallback for one branch field. Cached branches remain the
    /// primary path; typing is only for a branch Azure DevOps has not returned yet.
    pub fn toggle_pr_create_manual_branch(&mut self, source: bool) {
        let Some(form) = self.pr_create.as_mut().filter(|form| !form.busy) else {
            return;
        };
        if source {
            form.source_manual = !form.source_manual;
            form.source_picker.close();
        } else {
            form.target_manual = !form.target_manual;
            form.target_picker.close();
        }
    }

    /// Typing in the reviewer search is an explicit user action: it starts one bounded identity
    /// lookup worker, and stale replies are dropped by request number. Render never searches.
    pub fn search_pr_create_reviewers(&mut self) {
        let Some(form) = self.pr_create.as_mut().filter(|form| !form.busy) else {
            return;
        };
        let query = form.reviewer_query.text.trim().to_string();
        // A single character matches most of an organization; two is the shortest useful prefix.
        if query.chars().count() < 2 {
            form.reviewer_lookup_busy = false;
            form.reviewer_lookup_error = None;
            form.reviewer_results.clear();
            form.reviewer_lookup_request = 0;
            return;
        }
        let Some(backend) = self.backend.clone() else {
            form.reviewer_lookup_busy = false;
            form.reviewer_results.clear();
            form.reviewer_lookup_error = Some("No Azure DevOps provider is available.".into());
            return;
        };
        let org_url = form.repo.org_url.clone();
        self.pr_create_reviewer_seq = self.pr_create_reviewer_seq.wrapping_add(1).max(1);
        let request = self.pr_create_reviewer_seq;
        if let Some(form) = self.pr_create.as_mut() {
            form.reviewer_lookup_busy = true;
            form.reviewer_lookup_error = None;
            form.reviewer_results.clear();
            form.reviewer_lookup_request = request;
        }
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-pr-create-reviewers".into())
            .spawn(move || {
                let result = backend
                    .search_identities(&org_url, &query)
                    .map_err(|err| err.message());
                shared.post(Msg::PrCreateReviewerLookup { request, result });
            });
        if spawned.is_err()
            && let Some(form) = self.pr_create.as_mut()
        {
            form.reviewer_lookup_busy = false;
            form.reviewer_lookup_error = Some("Could not start the reviewer search worker.".into());
        }
    }

    /// Clear the inline reviewer search without touching the selected reviewers.
    pub fn clear_pr_create_reviewer_search(&mut self) {
        let Some(form) = self.pr_create.as_mut() else {
            return;
        };
        form.reviewer_query = TextEdit::default();
        form.reviewer_results.clear();
        form.reviewer_lookup_busy = false;
        form.reviewer_lookup_error = None;
        form.reviewer_lookup_request = 0;
    }

    /// Select a reviewer from the inline results. This is form state only; nothing is written
    /// until the user submits the pull request.
    pub fn add_pr_create_reviewer(&mut self, identity: &IdentityRef) {
        let Some(form) = self.pr_create.as_mut().filter(|form| !form.busy) else {
            return;
        };
        if identity.id.trim().is_empty() {
            form.reviewer_lookup_error = Some(
                "That identity has no Azure DevOps id and cannot be added as a reviewer.".into(),
            );
            return;
        }
        let already = form.reviewers.iter().any(|reviewer| {
            reviewer.id == identity.id
                || (!reviewer.unique_name.is_empty()
                    && !identity.unique_name.is_empty()
                    && reviewer
                        .unique_name
                        .eq_ignore_ascii_case(&identity.unique_name))
        });
        if already {
            return;
        }
        if form.reviewers.len() >= crate::model::MAX_PR_REVIEWERS {
            form.reviewer_lookup_error = Some(format!(
                "A pull request can have at most {} reviewers.",
                crate::model::MAX_PR_REVIEWERS
            ));
            return;
        }
        form.reviewers.push(identity.clone());
        // The row leaves the results immediately so the same person is not offered twice.
        form.reviewer_results
            .retain(|result| result.id != identity.id);
        form.reviewer_lookup_error = None;
        form.error = None;
    }

    pub fn remove_pr_create_reviewer(&mut self, identity_id: &str) {
        let Some(form) = self.pr_create.as_mut().filter(|form| !form.busy) else {
            return;
        };
        form.reviewers.retain(|reviewer| reviewer.id != identity_id);
        form.error = None;
    }

    /// Send the explicit creation request on a worker. Validation errors stay in the form; no
    /// request is sent until this explicit submit.
    pub fn submit_pr_create(&mut self) {
        let Some(form) = self.pr_create.as_ref() else {
            return;
        };
        if form.busy {
            return;
        }
        let create = form.request();
        // Own the payload so it can move into the worker; the form keeps its selection on error.
        let source = create.source.to_string();
        let target = create.target.to_string();
        let title = create.title.to_string();
        let description = create.description.to_string();
        let draft = create.draft;
        let reviewers = create.reviewers;
        let repo = form.repo.clone();
        if let Err(error) = validate_pr_create(&source, &target, &title, &description) {
            if let Some(form) = self.pr_create.as_mut() {
                form.error = Some(error);
            }
            return;
        }
        let Some(backend) = self.backend.clone() else {
            if let Some(form) = self.pr_create.as_mut() {
                form.error = Some("No Azure DevOps provider is available.".into());
            }
            return;
        };
        self.pr_create_seq = self.pr_create_seq.wrapping_add(1).max(1);
        let request = self.pr_create_seq;
        if let Some(form) = self.pr_create.as_mut() {
            form.busy = true;
            form.error = None;
            form.request = request;
        }
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-pr-create".into())
            .spawn(move || {
                let result = backend
                    .create_pull_request(
                        &repo.org_url,
                        &repo.project,
                        &repo.name,
                        NewPullRequest {
                            source: &source,
                            target: &target,
                            title: &title,
                            description: &description,
                            draft,
                            reviewers,
                        },
                    )
                    .map_err(|err| err.message());
                shared.post(Msg::PrCreated { request, result });
            });
        if spawned.is_err()
            && let Some(form) = self.pr_create.as_mut()
        {
            form.busy = false;
            form.error = Some("Could not start the pull-request creation worker.".into());
        }
    }

    /// Open one explicit PR management confirmation or form. The menu is closed first so the
    /// header never grows and only one write surface is active.
    pub fn open_pr_action(&mut self, pr: &PullRequest, kind: PrActionKind) {
        if !pr.is_active() {
            self.toast("Only active pull requests can be changed.", true);
            return;
        }
        if matches!(kind, PrActionKind::AutoComplete { .. }) && pr.draft {
            self.toast("Publish the draft before setting auto-complete.", true);
            return;
        }
        self.pr_action_menu = None;
        self.pr_action = Some(PrActionState {
            pr: pr.clone(),
            kind,
            busy: false,
            error: None,
            request: 0,
        });
        self.clear_pending_focus();
    }

    pub fn cancel_pr_action(&mut self) {
        if self.pr_action.as_ref().is_some_and(|action| action.busy) {
            return;
        }
        self.pr_action = None;
    }

    pub fn set_auto_complete_strategy(&mut self, strategy: MergeStrategy) {
        if let Some(action) = &mut self.pr_action
            && !action.busy
            && let PrActionKind::AutoComplete {
                strategy: current, ..
            } = &mut action.kind
        {
            *current = strategy;
        }
    }

    pub fn toggle_auto_complete_delete_branch(&mut self) {
        if let Some(action) = &mut self.pr_action
            && !action.busy
            && let PrActionKind::AutoComplete {
                delete_source_branch,
                ..
            } = &mut action.kind
        {
            *delete_source_branch = !*delete_source_branch;
        }
    }

    /// Send the open management action on a worker. Validation errors stay in the dialog; no
    /// request is sent until this explicit submit.
    pub fn submit_pr_action(&mut self) {
        let Some(action) = self.pr_action.as_ref() else {
            return;
        };
        if action.busy {
            return;
        }
        let pr = action.pr.clone();
        let key = pr.key();
        let (request, outcome) = match &action.kind {
            PrActionKind::Abandon => (PrActionRequest::Abandon, PrActionOutcome::Abandoned),
            PrActionKind::AutoComplete {
                strategy,
                delete_source_branch,
            } => (
                PrActionRequest::AutoComplete {
                    strategy: *strategy,
                    delete_source_branch: *delete_source_branch,
                },
                PrActionOutcome::AutoCompleteSet,
            ),
            PrActionKind::CancelAutoComplete => (
                PrActionRequest::CancelAutoComplete,
                PrActionOutcome::AutoCompleteCancelled,
            ),
            PrActionKind::SetDraft { draft } => (
                PrActionRequest::SetDraft { draft: *draft },
                if *draft {
                    PrActionOutcome::DraftSet
                } else {
                    PrActionOutcome::Published
                },
            ),
            PrActionKind::Edit { title, description } => {
                let title = title.text.trim().to_string();
                if title.is_empty() {
                    if let Some(action) = self.pr_action.as_mut() {
                        action.error = Some("A pull-request title cannot be empty.".into());
                    }
                    return;
                }
                (
                    PrActionRequest::Edit {
                        title,
                        description: description.text.clone(),
                    },
                    PrActionOutcome::Edited,
                )
            }
        };
        let Some(backend) = self.backend.clone() else {
            if let Some(action) = self.pr_action.as_mut() {
                action.error = Some("No Azure DevOps provider is available.".into());
            }
            return;
        };
        self.pr_action_seq = self.pr_action_seq.wrapping_add(1).max(1);
        let request_id = self.pr_action_seq;
        if let Some(action) = self.pr_action.as_mut() {
            action.busy = true;
            action.error = None;
            action.request = request_id;
        }
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-pr-action".into())
            .spawn(move || {
                let result = match request {
                    PrActionRequest::Abandon => backend.abandon_pull_request(&pr),
                    PrActionRequest::AutoComplete {
                        strategy,
                        delete_source_branch,
                    } => backend.set_auto_complete(&pr, strategy, delete_source_branch),
                    PrActionRequest::CancelAutoComplete => backend.cancel_auto_complete(&pr),
                    PrActionRequest::SetDraft { draft } => {
                        backend.set_pull_request_draft(&pr, draft)
                    }
                    PrActionRequest::Edit { title, description } => {
                        backend.edit_pull_request(&pr, &title, &description)
                    }
                }
                .map_err(|err| err.message());
                shared.post(Msg::PrActionDone {
                    key,
                    request: request_id,
                    outcome,
                    result,
                });
            });
        if spawned.is_err()
            && let Some(action) = self.pr_action.as_mut()
        {
            action.busy = false;
            action.error = Some("Could not start the pull-request action worker.".into());
        }
    }

    /// Open the reviewer management dialog for an active PR.
    pub fn open_pr_reviewers(&mut self, pr: &PullRequest) {
        if !pr.is_active() {
            self.toast("Only active pull requests can change reviewers.", true);
            return;
        }
        self.pr_action_menu = None;
        self.pr_action = None;
        self.pr_reviewers_form = Some(ReviewerForm {
            pr: pr.clone(),
            ..ReviewerForm::default()
        });
        self.clear_pending_focus();
    }

    pub fn close_pr_reviewers(&mut self) {
        if self
            .pr_reviewers_form
            .as_ref()
            .is_some_and(|form| form.action_busy.is_some() || form.lookup_busy)
        {
            return;
        }
        self.pr_reviewers_form = None;
    }

    pub fn search_reviewer_identities(&mut self) {
        let Some(form) = self.pr_reviewers_form.as_mut() else {
            return;
        };
        if form.lookup_busy || form.action_busy.is_some() {
            return;
        }
        let query = form.query.text.trim().to_string();
        if query.is_empty() {
            form.lookup_error = Some("Enter an email or display name to search.".into());
            return;
        }
        let pr = form.pr.clone();
        let Some(backend) = self.backend.clone() else {
            form.lookup_error = Some("No Azure DevOps provider is available.".into());
            return;
        };
        self.pr_reviewer_lookup_seq = self.pr_reviewer_lookup_seq.wrapping_add(1).max(1);
        let request = self.pr_reviewer_lookup_seq;
        let key = pr.key();
        if let Some(form) = self.pr_reviewers_form.as_mut() {
            form.lookup_busy = true;
            form.lookup_error = None;
            form.results.clear();
            form.lookup_request = request;
        }
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-reviewer-search".into())
            .spawn(move || {
                let result = backend
                    .search_identities(&pr.org_url, &query)
                    .map_err(|err| err.message());
                shared.post(Msg::ReviewerLookup {
                    key,
                    request,
                    result,
                });
            });
        if spawned.is_err()
            && let Some(form) = self.pr_reviewers_form.as_mut()
        {
            form.lookup_busy = false;
            form.lookup_error = Some("Could not start the reviewer search worker.".into());
        }
    }

    pub fn add_pr_reviewer(&mut self, identity: &IdentityRef) {
        let Some(form) = self.pr_reviewers_form.as_mut() else {
            return;
        };
        if form.action_busy.is_some() || form.lookup_busy {
            return;
        }
        if form.pr.reviewers.iter().any(|reviewer| {
            reviewer.id == identity.id
                || (!reviewer.unique_name.is_empty()
                    && reviewer
                        .unique_name
                        .eq_ignore_ascii_case(&identity.unique_name))
        }) {
            form.action_error = Some(format!(
                "{} is already a reviewer on this pull request.",
                identity.label()
            ));
            return;
        }
        let pr = form.pr.clone();
        let identity = identity.clone();
        let Some(backend) = self.backend.clone() else {
            form.action_error = Some("No Azure DevOps provider is available.".into());
            return;
        };
        self.pr_reviewer_change_seq = self.pr_reviewer_change_seq.wrapping_add(1).max(1);
        let request = self.pr_reviewer_change_seq;
        let key = pr.key();
        if let Some(form) = self.pr_reviewers_form.as_mut() {
            form.action_busy = Some(identity.unique_name.clone());
            form.action_error = None;
            form.lookup_error = None;
            form.change_request = request;
        }
        let shared = Arc::clone(&self.shared);
        let change = ReviewerChange::Added(identity.clone());
        let spawned = thread::Builder::new()
            .name("devbridge-reviewer-add".into())
            .spawn(move || {
                let result = backend
                    .add_pull_request_reviewer(&pr, &identity.id)
                    .map_err(|err| err.message());
                shared.post(Msg::ReviewerChanged {
                    key,
                    request,
                    change,
                    result,
                });
            });
        if spawned.is_err()
            && let Some(form) = self.pr_reviewers_form.as_mut()
        {
            form.action_busy = None;
            form.action_error = Some("Could not start the reviewer worker.".into());
        }
    }

    pub fn request_remove_pr_reviewer(&mut self, reviewer: &Reviewer) {
        let Some(form) = self.pr_reviewers_form.as_mut() else {
            return;
        };
        if form.action_busy.is_some() {
            return;
        }
        form.pending_remove = Some(IdentityRef {
            id: reviewer.id.clone(),
            display_name: reviewer.name.clone(),
            unique_name: reviewer.unique_name.clone(),
        });
        form.action_error = None;
    }

    pub fn cancel_remove_pr_reviewer(&mut self) {
        if let Some(form) = self.pr_reviewers_form.as_mut() {
            form.pending_remove = None;
        }
    }

    pub fn confirm_remove_pr_reviewer(&mut self) {
        let Some(form) = self.pr_reviewers_form.as_mut() else {
            return;
        };
        if form.action_busy.is_some() {
            return;
        }
        let Some(remove) = form.pending_remove.take() else {
            return;
        };
        let pr = form.pr.clone();
        let reviewer = Reviewer {
            id: remove.id.clone(),
            name: remove.display_name.clone(),
            unique_name: remove.unique_name.clone(),
            vote: 0,
            required: false,
        };
        let Some(backend) = self.backend.clone() else {
            form.action_error = Some("No Azure DevOps provider is available.".into());
            return;
        };
        self.pr_reviewer_change_seq = self.pr_reviewer_change_seq.wrapping_add(1).max(1);
        let request = self.pr_reviewer_change_seq;
        let key = pr.key();
        let change = ReviewerChange::Removed {
            id: remove.id,
            unique_name: remove.unique_name.clone(),
        };
        form.action_busy = Some(remove.unique_name);
        form.action_error = None;
        form.change_request = request;
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-reviewer-remove".into())
            .spawn(move || {
                let result = backend
                    .remove_pull_request_reviewer(&pr, &reviewer)
                    .map_err(|err| err.message());
                shared.post(Msg::ReviewerChanged {
                    key,
                    request,
                    change,
                    result,
                });
            });
        if spawned.is_err()
            && let Some(form) = self.pr_reviewers_form.as_mut()
        {
            form.action_busy = None;
            form.action_error = Some("Could not start the reviewer worker.".into());
        }
    }

    fn store_updated_pr(&mut self, pr: PullRequest) {
        let link = AdoPrLink {
            org_name: pr.org_name.clone(),
            org_url: pr.org_url.clone(),
            project: pr.project.clone(),
            repository: pr.repo.clone(),
            id: pr.id,
            web_url: pr.web_url.clone(),
        };
        self.cache_linked_pr(&link, &pr);
        if let Some(form) = &mut self.pr_reviewers_form
            && form.pr.key() == pr.key()
        {
            form.pr = pr.clone();
        }
        if let Some(view) = &mut self.diff_view
            && view.key == pr.key()
        {
            view.pr = pr;
        }
    }

    /// Whether the complete confirmation for this PR is sending its request.
    pub fn merge_busy(&self, pr: &PullRequest) -> bool {
        self.merge_form
            .as_ref()
            .is_some_and(|form| form.busy && form.pr.key() == pr.key())
    }

    /// Open the explicit complete/merge confirmation. Nothing is sent until `confirm_merge`.
    pub fn request_merge(&mut self, pr: &PullRequest) {
        self.open_merge_form(pr, false);
    }

    /// Open the explicit force-complete confirmation. Only available when merge readiness is
    /// otherwise valid and blocking policies are the sole obstacle.
    pub fn request_force_merge(&mut self, pr: &PullRequest) {
        self.open_merge_form(pr, true);
    }

    fn open_merge_form(&mut self, pr: &PullRequest, bypass_policy: bool) {
        if self.merge_form.is_some() {
            return;
        }
        self.pr_action_menu = None;
        if let Some(reason) = pr.complete_block_reason() {
            self.toast(reason, true);
            return;
        }
        if bypass_policy && !self.pr_can_force_complete(pr) {
            self.toast(
                "Force complete is only available when blocking policies are the only obstacle.",
                true,
            );
            return;
        }
        self.merge_form = Some(MergeForm {
            pr: pr.clone(),
            strategy: MergeStrategy::NoFastForward,
            delete_source_branch: false,
            bypass_policy,
            bypass_reason: TextEdit::default(),
            busy: false,
            error: None,
        });
    }

    pub fn cancel_merge(&mut self) {
        if self.merge_form.as_ref().is_some_and(|form| form.busy) {
            return;
        }
        self.merge_form = None;
    }

    pub fn set_merge_strategy(&mut self, strategy: MergeStrategy) {
        if let Some(form) = &mut self.merge_form
            && !form.busy
        {
            form.strategy = strategy;
            form.error = None;
        }
    }

    pub fn toggle_merge_delete_branch(&mut self) {
        if let Some(form) = &mut self.merge_form
            && !form.busy
        {
            form.delete_source_branch = !form.delete_source_branch;
        }
    }

    /// Send the explicit completion request on a worker thread. The confirmation modal stays
    /// open on failure and closes when the PR is completed.
    pub fn confirm_merge(&mut self) {
        let Some(form) = &self.merge_form else {
            return;
        };
        if form.busy {
            return;
        }
        let pr = form.pr.clone();
        let strategy = form.strategy;
        let delete_source_branch = form.delete_source_branch;
        let bypass_policy = form.bypass_policy;
        let bypass_reason = form.bypass_reason.text.trim().to_string();
        if let Some(reason) = pr.complete_block_reason() {
            if let Some(form) = &mut self.merge_form {
                form.error = Some(reason.to_string());
            }
            return;
        }
        if bypass_policy && !self.pr_can_force_complete(&pr) {
            if let Some(form) = &mut self.merge_form {
                form.error = Some(
                    "Force complete is only available when blocking policies are the only obstacle."
                        .into(),
                );
            }
            return;
        }
        let Some(backend) = self.backend.clone() else {
            if let Some(form) = &mut self.merge_form {
                form.error = Some("No Azure DevOps provider is available.".into());
            }
            return;
        };

        if let Some(form) = &mut self.merge_form {
            form.busy = true;
            form.error = None;
        }
        let key = pr.key();
        let org_url = pr.org_url.clone();
        let project = pr.project.clone();
        let worker_pr = pr.clone();
        let bypass_reason = (!bypass_reason.is_empty()).then_some(bypass_reason);
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-pr-complete".into())
            .spawn(move || {
                let result = backend
                    .complete_pull_request(
                        &worker_pr,
                        strategy,
                        delete_source_branch,
                        bypass_policy,
                        bypass_reason.as_deref(),
                    )
                    .map_err(|err| err.message());
                shared.post(Msg::PrCompleted {
                    key,
                    org_url,
                    project,
                    result,
                });
            });
        if spawned.is_err()
            && let Some(form) = &mut self.merge_form
        {
            form.busy = false;
            form.error = Some("Could not start the completion worker. Try again.".into());
        }
    }

    /// Apply the signed-in user's new vote to every cached copy of the PR.
    fn record_my_vote(&mut self, key: &str, vote: i32) {
        let me = self.env.user.clone();
        for snapshot in self.snapshots.values_mut() {
            for pr in snapshot
                .prs_open
                .iter_mut()
                .chain(snapshot.prs_merged.iter_mut())
            {
                if pr.key() != key {
                    continue;
                }
                if let Some(me) = &me
                    && let Some(reviewer) = pr.reviewers.iter_mut().find(|reviewer| {
                        let same_unique = !me.unique_name.is_empty()
                            && reviewer.unique_name.eq_ignore_ascii_case(&me.unique_name);
                        let same_name = !me.display_name.is_empty()
                            && reviewer.name.eq_ignore_ascii_case(&me.display_name);
                        same_unique || same_name
                    })
                {
                    reviewer.vote = vote;
                } else if let Some(me) = &me {
                    pr.reviewers.push(crate::model::Reviewer {
                        id: String::new(),
                        name: me.display_name.clone(),
                        unique_name: me.unique_name.clone(),
                        vote,
                        required: false,
                    });
                }
                pr.reviewers
                    .sort_by(|a, b| b.vote.cmp(&a.vote).then_with(|| a.name.cmp(&b.name)));
            }
        }
        if let Some(view) = &mut self.diff_view
            && view.key == key
            && let Some(me) = &me
        {
            if let Some(reviewer) = view.pr.reviewers.iter_mut().find(|reviewer| {
                let same_unique = !me.unique_name.is_empty()
                    && reviewer.unique_name.eq_ignore_ascii_case(&me.unique_name);
                let same_name = !me.display_name.is_empty()
                    && reviewer.name.eq_ignore_ascii_case(&me.display_name);
                same_unique || same_name
            }) {
                reviewer.vote = vote;
            } else {
                view.pr.reviewers.push(crate::model::Reviewer {
                    id: String::new(),
                    name: me.display_name.clone(),
                    unique_name: me.unique_name.clone(),
                    vote,
                    required: false,
                });
            }
        }
    }

    /// Drop cached Azure DevOps responses and in-memory detail data, then reload selected
    /// projects. Favourites, organizations, projects and Jira credentials are untouched.
    pub fn clear_cached_data(&mut self) {
        let cleared = self.db.clear_cache().unwrap_or(0);
        self.snapshots.clear();
        self.repo_tags.clear();
        self.repo_branches.clear();
        self.repo_explorer.clear();
        self.repo_commits.clear();
        self.repo_branch_lists.clear();
        self.repo_overview.clear();
        self.expanded_projects.clear();
        self.jira_issues.clear();
        self.jira_loading.clear();
        self.jira_error = None;
        self.jira_project_metadata.clear();
        self.pr_detail = None;
        self.pr_checks.clear();
        self.pr_inbox_history = PrInboxHistory::default();
        self.pr_inbox_scrolled = false;
        self.pr_row_menu = None;
        self.pr_cursor = None;
        self.selected_pr = None;
        self.selected_repo = None;
        self.repo_mode = RepoMode::Overview;
        self.repo_actions_menu = false;
        self.selected_pipeline = None;
        self.selected_pipeline_run = None;
        self.run_view = None;
        self.next_run_refresh = None;
        self.trigger = None;
        self.confirm_cancel = None;
        self.diff_view = None;
        self.pr_comments = None;
        self.pr_tab = PrTab::Overview;
        self.pr_commits = None;
        self.pr_updates = None;
        self.pr_threads_cache.clear();
        self.diff_prefetch_cache.clear();
        self.diff_prefetch_in_flight.clear();
        self.pr_threads_in_flight.clear();
        self.confirm_reject = None;
        self.pr_action_menu = None;
        self.pr_action = None;
        self.pr_reviewers_form = None;
        self.reset_jira_interaction();
        self.releases = ReleaseListState::default();
        self.release_detail = None;
        self.next_release_refresh = None;
        self.toast(format!("Cleared {cleared} cached response(s)"), false);
        if self.screen == Screen::Releases {
            self.ensure_releases_loaded();
        }
        if self.ready() && !self.selected.is_empty() {
            self.next_auto_refresh = Some(0.0);
            self.refresh_all();
        }
        self.refresh_cache_stats();
    }

    pub fn set_jira_enabled(&mut self, enabled: bool) {
        self.jira.enabled = enabled;
        self.jira_token_checked = false;
        let _ = self
            .db
            .set_pref("jira_enabled", if enabled { "1" } else { "0" });
        if !enabled {
            if let Some(view) = &mut self.release_detail {
                view.gap.issues.clear();
                view.gap.loading = false;
                view.gap.checked = false;
            }
            return;
        }
        if self.jira_token.is_none() {
            self.load_jira_token();
        }
        self.load_jira_for_visible_prs();
        self.load_release_jira_gap();
    }

    pub fn load_jira_token(&mut self) {
        self.jira_token_checked = true;
        let email = self.jira.email.text.trim().to_string();
        if email.is_empty() {
            self.jira.status = Some((false, "Add the Jira account email first.".into()));
            return;
        }
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("devbridge-jira-token".into())
            .spawn(move || {
                let result = jira::read_token(&email).map_err(|err| err.message());
                shared.post(Msg::JiraToken(result));
            })
            .ok();
    }

    pub fn save_jira(&mut self) {
        let base_url = self.jira.base_url.text.trim().to_string();
        let email = self.jira.email.text.trim().to_string();
        let projects = self.jira.projects.text.trim().to_string();
        let new_token = self.jira.token.text.trim().to_string();
        let enabled = self.jira.enabled;
        let _ = self.db.set_pref("jira_url", &base_url);
        let _ = self.db.set_pref("jira_email", &email);
        let _ = self.db.set_pref("jira_projects", &projects);
        let _ = self
            .db
            .set_pref("jira_enabled", if enabled { "1" } else { "0" });

        if !enabled {
            self.jira.busy = false;
            self.jira.status = Some((true, "Jira integration is off.".into()));
            return;
        }
        if base_url.is_empty() || email.is_empty() {
            self.jira.status = Some((false, "Add the Jira site URL and account email.".into()));
            return;
        }
        if !jira_network_enabled() {
            self.jira.busy = false;
            self.jira.status = Some((
                true,
                "Jira settings saved. Network checks are disabled in tests.".into(),
            ));
            return;
        }
        self.jira.busy = true;
        self.jira.status = None;
        let existing = self.jira_token.clone();
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("devbridge-jira-save".into())
            .spawn(move || {
                let result = (|| -> Result<(String, String, JiraUser), String> {
                    let token = if !new_token.is_empty() {
                        jira::write_token(&email, &new_token).map_err(|err| err.message())?;
                        new_token.clone()
                    } else if let Some(token) = existing {
                        token
                    } else {
                        jira::read_token(&email)
                            .map_err(|err| err.message())?
                            .ok_or_else(|| {
                                "No Jira API token is stored. Paste one to continue.".to_string()
                            })?
                    };
                    let config = JiraConfig::new(base_url, email);
                    let client = JiraClient::new(&config, &token).map_err(|err| err.message())?;
                    let user = client.test_connection().map_err(|err| err.message())?;
                    Ok((
                        format!("Connected as {} ({})", user.display_name, user.email),
                        token,
                        user,
                    ))
                })();
                let (status, token, user) = match result {
                    Ok((message, token, user)) => (Ok(message), Some(token), Some(user)),
                    Err(error) => (Err(error), None, None),
                };
                shared.post(Msg::JiraSaved {
                    status,
                    token,
                    user,
                });
            })
            .ok();
    }

    /// Persist the release-scoped Jira Platform component filter. This setting lives with
    /// Releases, so it has its own explicit save and never rides along with Jira credentials.
    pub fn save_release_components(&mut self) {
        let components = self.jira.platform_components.text.trim().to_string();
        let _ = self.db.set_pref("jira_platform_components", &components);
        self.jira_components_status = Some((true, "Jira Platform components saved.".into()));
        if let Some(view) = &mut self.release_detail {
            view.gap = Default::default();
        }
        if self.jira.enabled && self.screen == Screen::Releases && self.release_detail.is_some() {
            self.load_release_jira_gap();
        }
    }

    pub fn clear_jira_token(&mut self) {
        self.jira_token = None;
        self.jira_token_checked = true;
        self.jira_user = None;
        self.jira.token = TextEdit::default();
        self.jira.busy = true;
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("devbridge-jira-forget".into())
            .spawn(move || {
                let result = jira::delete_token()
                    .map(|_| "Jira token removed from the credential store.".to_string())
                    .map_err(|err| err.message());
                shared.post(Msg::JiraSaved {
                    status: result,
                    token: None,
                    user: None,
                });
            })
            .ok();
    }

    fn jira_client(&self) -> Option<JiraClient> {
        let base_url = self.jira.base_url.text.trim();
        let email = self.jira.email.text.trim();
        let token = self.jira_token.as_deref()?;
        if base_url.is_empty() || email.is_empty() {
            return None;
        }
        JiraClient::new(&JiraConfig::new(base_url, email), token).ok()
    }

    /// Jira keys for a PR. An explicit local link list is authoritative once it exists; until
    /// then keys are detected from the title and source branch.
    pub fn linked_jira_keys(&self, pr: &PullRequest) -> Vec<String> {
        self.jira_links
            .get(&pr.key())
            .cloned()
            .unwrap_or_else(|| self.jira_keys(&pr.title, &pr.source))
    }

    fn jira_projects(&self) -> Vec<String> {
        self.jira
            .projects
            .text
            .split(',')
            .map(|project| project.trim().to_string())
            .filter(|project| !project.is_empty())
            .collect()
    }

    fn persist_jira_links(&mut self) {
        if let Ok(payload) = serde_json::to_string(&self.jira_links) {
            let _ = self.db.set_pref(JIRA_LINKS_PREF, &payload);
        }
    }

    fn jira_issue_types(
        &self,
        keys: &[String],
        extra: Option<&JiraIssue>,
    ) -> HashMap<String, String> {
        let mut types = HashMap::new();
        for key in keys {
            if let Some(issue) = self.jira_issues.get(key) {
                types.insert(key.clone(), issue.issue_type.clone());
            }
        }
        if let Some(issue) = extra {
            types.insert(issue.key.clone(), issue.issue_type.clone());
        }
        types
    }

    pub fn jira_keys(&self, title: &str, source_branch: &str) -> Vec<String> {
        let projects: Vec<String> = self
            .jira
            .projects
            .text
            .split(',')
            .map(|project| project.trim().to_string())
            .filter(|project| !project.is_empty())
            .collect();
        if projects.is_empty() {
            jira::pr_keys(title, source_branch)
        } else {
            jira::extract_keys_for(&format!("{title}\n{source_branch}"), &projects)
        }
    }

    fn load_jira_pr(&mut self, pr: &PullRequest, force: bool) {
        if !self.jira.enabled {
            return;
        }
        let keys = self.linked_jira_keys(pr);
        if keys.is_empty() {
            return;
        }
        if self.jira_token.is_none() {
            if !self.jira_token_checked {
                self.load_jira_token();
            }
            return;
        }
        let Some(client) = self.jira_client() else {
            return;
        };
        let base = self
            .jira
            .base_url
            .text
            .trim()
            .trim_end_matches('/')
            .to_string();
        let mut requests = Vec::new();
        for key in keys.into_iter().take(6) {
            if self.jira_loading.contains(&key) || (!force && self.jira_issues.contains_key(&key)) {
                continue;
            }
            let cache_key = format!("jira|{base}|{key}");
            let cached = self
                .db
                .cache_get(&cache_key)
                .ok()
                .flatten()
                .and_then(|payload| {
                    serde_json::from_str::<JiraCacheEntry>(&payload)
                        .ok()
                        .map(|entry| {
                            let fresh = age_secs(&entry.fetched_at).is_some_and(|age| age < 1_800);
                            (entry.issue, fresh)
                        })
                        .or_else(|| {
                            serde_json::from_str::<JiraIssue>(&payload)
                                .ok()
                                .map(|issue| (issue, false))
                        })
                });
            if let Some((issue, fresh)) = cached {
                // Show cached issue data straight away; refresh stale entries in the background.
                self.jira_issues.insert(key.clone(), issue);
                if fresh && !force {
                    continue;
                }
            }
            self.jira_loading.insert(key.clone());
            requests.push(key);
        }
        for key in requests {
            let client = client.clone();
            let shared = Arc::clone(&self.shared);
            thread::Builder::new()
                .name("devbridge-jira-issue".into())
                .spawn(move || {
                    let result = match client.issue(&key) {
                        Ok(issue) => Ok(Some(issue)),
                        Err(JiraError::NotFound(_)) => Ok(None),
                        Err(err) => Err(err.message()),
                    };
                    shared.post(Msg::JiraIssue { key, result });
                })
                .ok();
        }
    }

    fn load_jira_for_selected(&mut self) {
        let Some(key) = self.selected_pr.clone() else {
            return;
        };
        if let Some(pr) = self
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter().chain(snapshot.prs_merged.iter()))
            .find(|pr| pr.key() == key)
            .cloned()
        {
            self.load_jira_pr(&pr, false);
        }
    }

    /// Warm Jira data for the pull requests the overview can show. This only runs outside the
    /// render path and is skipped for fixture-only states with no REST backend.
    fn load_jira_for_visible_prs(&mut self) {
        if !self.jira.enabled || self.backend.is_none() {
            return;
        }
        let (open, merged) = self.all_prs();
        let screen = self.screen;
        let view = self.pr_view;
        let mut prs: Vec<PullRequest> = match screen {
            Screen::PullRequests => match view {
                PrView::Merged => merged.into_iter().cloned().collect(),
                PrView::Open | PrView::Review => open.into_iter().cloned().collect(),
                PrView::Mine | PrView::Updated => open.into_iter().chain(merged).cloned().collect(),
            },
            Screen::Repositories => open.into_iter().chain(merged).cloned().collect(),
            _ => return,
        };
        prs.truncate(20);
        for pr in &prs {
            self.load_jira_pr(pr, false);
        }
    }

    pub fn open_org_form(&mut self) {
        self.close_sidebar_popovers();
        self.org_form = OrgForm::reset();
        self.org_form.open = true;
        self.clear_pending_focus();
    }

    pub fn open_org_form_for(&mut self, org: &Org) {
        self.close_sidebar_popovers();
        self.org_form = OrgForm::reset();
        self.org_form.open = true;
        self.org_form.input = TextEdit::new(org.name.clone());
        self.fetch_org_projects();
    }

    pub fn close_org_form(&mut self) {
        self.org_form = OrgForm::reset();
    }

    pub fn use_default_org(&mut self) {
        if let Some(org) = self.env.default_org.clone() {
            self.org_form.input = TextEdit::new(org.clone());
            self.org_form.prefilled = Some(org);
            self.org_form.error = None;
        }
    }

    pub fn fetch_org_projects(&mut self) {
        let input = self.org_form.input.text.clone();
        let org = match normalize_org(&input) {
            Ok(org) => org,
            Err(err) => {
                self.org_form.error = Some(err);
                return;
            }
        };
        if let Some(backend) = &self.backend {
            self.org_form.loading = true;
            self.org_form.error = None;
            self.org_form.filter = TextEdit::default();
            self.org_form.org = Some(org.clone());
            self.org_form.projects.clear();
            let backend = backend.clone();
            let shared = Arc::clone(&self.shared);
            thread::Builder::new()
                .name("devbridge-projects".into())
                .spawn(move || {
                    let result = backend.projects(&org.url).map_err(|err| err.message());
                    shared.post(Msg::ProjectsForOrg { org, result });
                })
                .ok();
        } else {
            self.org_form.error = Some(
                "Azure DevOps is not reachable yet. Check the Azure CLI session, then try again."
                    .into(),
            );
        }
    }

    /// Persist the org form's organization and project choices without leaving onboarding.
    fn persist_org_form(&mut self) -> Option<(Org, Vec<Project>)> {
        let Some(org) = self.org_form.org.clone() else {
            self.org_form.error = Some("Fetch the organization first.".into());
            return None;
        };
        if self.org_form.chosen.is_empty() {
            self.org_form.error = Some("Choose at least one project to monitor.".into());
            return None;
        }
        let mut rows = self.org_form.projects.clone();
        for row in &mut rows {
            row.selected = self.org_form.chosen.contains(&row.name);
        }
        let chosen: Vec<Project> = rows.iter().filter(|p| p.selected).cloned().collect();

        if let Err(err) = self.db.save_org(&org) {
            self.org_form.error = Some(err.to_string());
            return None;
        }
        if let Err(err) = self.db.save_projects(&org, &rows) {
            self.org_form.error = Some(err.to_string());
            return None;
        }
        for project in &chosen {
            let _ = self.db.set_project_selected(&org.url, &project.name, true);
        }
        // Unchecking a project in the form deselects it.
        for project in &rows {
            if !project.selected {
                let _ = self.db.set_project_selected(&org.url, &project.name, false);
            }
        }

        if !self.orgs.iter().any(|o| o.url == org.url) {
            self.orgs.push(org.clone());
        }
        self.orgs.sort_by_key(|a| a.name.to_ascii_lowercase());
        self.projects.retain(|p| p.org_url != org.url);
        self.selected
            .retain(|key| !key.starts_with(&format!("{}|", org.url)));
        self.projects.extend(rows.clone());
        self.projects.sort_by(|a, b| {
            a.org_name
                .to_ascii_lowercase()
                .cmp(&b.org_name.to_ascii_lowercase())
                .then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
        });
        for project in &rows {
            let key = project.key();
            if project.selected {
                self.selected.insert(key);
            } else {
                self.selected.remove(&key);
            }
        }
        self.expanded_orgs.insert(org.url.clone());
        Some((org, chosen))
    }

    /// Persist the organization/project choice and leave setup immediately. Used by the
    /// Workspace add-organization modal; onboarding itself goes through the repository step.
    pub fn save_org(&mut self) {
        let Some((org, chosen)) = self.persist_org_form() else {
            return;
        };
        self.finish_onboarding_connection(&org, chosen.len());
    }

    fn finish_onboarding_connection(&mut self, org: &Org, project_count: usize) {
        self.begin_navigation(true);
        self.scope_org = Some(org.url.clone());
        self.scope_project = None;
        self.screen = Screen::Dashboard;
        self.org_form = OrgForm::reset();
        self.setup_step = SetupStep::SignIn;
        self.setup_repos.clear();
        self.setup_repos_loading = false;
        self.setup_repos_error = None;
        self.toast(
            format!("Monitoring {} project(s) in {}", project_count, org.name),
            false,
        );
        if self.auth_method == AuthMethod::Pat && self.env.user.is_none() {
            // A PAT saved before any organization existed could not identify the user. Now that
            // there is an organization, fill in the identity used by "My pull requests".
            self.probe_environment();
        }
        self.refresh_all();
    }

    pub fn setup_back(&mut self) {
        self.setup_step = match self.setup_step {
            SetupStep::SignIn => SetupStep::SignIn,
            SetupStep::Organization => SetupStep::SignIn,
            SetupStep::Repositories => SetupStep::Organization,
        };
        // A repository read still in flight belongs to the step being left.
        self.setup_repos_seq = self.setup_repos_seq.wrapping_add(1);
        self.setup_repos_loading = false;
        self.setup_repos_error = None;
        if self.setup_step == SetupStep::Organization {
            self.prefill_org_input();
        }
    }

    pub fn setup_continue(&mut self) {
        match self.setup_step {
            SetupStep::SignIn => {
                if self.ready() {
                    self.setup_step = SetupStep::Organization;
                    self.prefill_org_input();
                    self.setup_repos_error = None;
                }
            }
            SetupStep::Organization => {
                if self.org_form.projects.is_empty() {
                    self.fetch_org_projects();
                } else {
                    self.setup_fetch_repositories();
                }
            }
            SetupStep::Repositories => self.finish_setup(),
        }
    }

    /// The value the Organization step accepts from the selected credential source. Azure CLI
    /// sign-in uses the default organization discovered by the environment probe; a personal
    /// access token has no such default, so it starts from the portal root and the user appends
    /// the organization name.
    fn org_prefill_value(&self) -> Option<String> {
        match self.auth_method {
            AuthMethod::AzureCli => self
                .env
                .default_org
                .clone()
                .filter(|default| !default.trim().is_empty()),
            AuthMethod::Pat => Some(crate::az::DEVOPS_BASE_URL.to_string()),
        }
    }

    /// Fill the Organization input from the credential source. This is pure in-memory work: the
    /// CLI default organization was already read by the environment probe.
    ///
    /// Only an empty input, or the exact value this prefill wrote earlier, is replaced. That
    /// keeps an async probe landing, or a credential-source switch, from clobbering text the
    /// user typed.
    fn prefill_org_input(&mut self) {
        let current = self.org_form.input.text.trim().to_string();
        let untouched = current.is_empty()
            || self
                .org_form
                .prefilled
                .as_deref()
                .is_some_and(|previous| current.eq_ignore_ascii_case(previous.trim()));
        if !untouched {
            return;
        }
        match self.org_prefill_value() {
            Some(value) => {
                if self.org_form.input.text != value {
                    self.org_form.input = TextEdit::new(value.clone());
                }
                self.org_form.prefilled = Some(value);
            }
            None => {
                // The only value we may clear is an earlier prefill (for example PAT's portal
                // root after switching back to a CLI without a default organization).
                if !current.is_empty() {
                    self.org_form.input = TextEdit::default();
                }
                self.org_form.prefilled = None;
            }
        }
        self.org_form.error = None;
    }

    fn setup_fetch_repositories(&mut self) {
        let Some(org) = self.org_form.org.clone() else {
            self.org_form.error = Some("Fetch the organization first.".into());
            return;
        };
        let projects: Vec<String> = self
            .org_form
            .projects
            .iter()
            .filter(|project| self.org_form.chosen.contains(&project.name))
            .map(|project| project.name.clone())
            .collect();
        if projects.is_empty() {
            self.org_form.error = Some("Choose at least one project to monitor.".into());
            return;
        }
        self.setup_step = SetupStep::Repositories;
        self.setup_repos_error = None;
        self.setup_repos.clear();
        let Some(backend) = self.backend.clone() else {
            self.setup_repos_loading = false;
            self.setup_repos_error = Some(
                "Azure DevOps is not reachable yet. Check the Azure CLI session, then try again."
                    .into(),
            );
            return;
        };
        self.setup_repos_seq = self.setup_repos_seq.wrapping_add(1);
        let seq = self.setup_repos_seq;
        self.setup_repos_loading = true;
        let shared = Arc::clone(&self.shared);
        let org_url = org.url.clone();
        let spawned = thread::Builder::new()
            .name("devbridge-setup-repos".into())
            .spawn(move || {
                let mut groups = Vec::with_capacity(projects.len());
                for project in projects {
                    match backend.repos(&org_url, &project) {
                        Ok(repos) => groups.push((project, repos)),
                        Err(err) => {
                            shared.post(Msg::SetupRepos {
                                seq,
                                org,
                                result: Err(err.message()),
                            });
                            return;
                        }
                    }
                }
                shared.post(Msg::SetupRepos {
                    seq,
                    org,
                    result: Ok(groups),
                });
            });
        if spawned.is_err() {
            self.setup_repos_loading = false;
            self.setup_repos_error = Some(
                "Could not start loading repositories. Press Retry or go back and try again."
                    .into(),
            );
        }
    }

    pub fn setup_retry_repositories(&mut self) {
        self.setup_fetch_repositories();
    }

    pub fn setup_change_organization(&mut self) {
        self.org_form.projects.clear();
        self.org_form.chosen.clear();
        self.org_form.org = None;
        self.org_form.filter = TextEdit::default();
        self.org_form.error = None;
        self.setup_repos_seq = self.setup_repos_seq.wrapping_add(1);
        self.setup_repos_loading = false;
        self.setup_repos.clear();
        self.setup_repos_error = None;
    }

    pub fn toggle_setup_repo(&mut self, project: &str, repo_name: &str) {
        if let Some(group) = self
            .setup_repos
            .iter_mut()
            .find(|group| group.project == project)
            && !group.chosen.remove(repo_name)
        {
            group.chosen.insert(repo_name.to_string());
        }
        self.setup_repos_error = None;
    }

    pub fn set_setup_project_repos(&mut self, project: &str, all: bool) {
        if let Some(group) = self
            .setup_repos
            .iter_mut()
            .find(|group| group.project == project)
        {
            group.chosen = if all {
                group.repos.iter().map(|repo| repo.name.clone()).collect()
            } else {
                HashSet::new()
            };
        }
        self.setup_repos_error = None;
    }

    pub fn set_all_setup_repos(&mut self, all: bool) {
        for group in &mut self.setup_repos {
            group.chosen = if all {
                group.repos.iter().map(|repo| repo.name.clone()).collect()
            } else {
                HashSet::new()
            };
        }
        self.setup_repos_error = None;
    }

    pub fn finish_setup(&mut self) {
        if self.setup_repos_loading {
            return;
        }
        let total: usize = self
            .setup_repos
            .iter()
            .map(|group| group.chosen.len())
            .sum();
        if total == 0 {
            self.setup_repos_error = Some("Choose at least one repository to monitor.".into());
            return;
        }
        let Some((org, _)) = self.persist_org_form() else {
            self.setup_repos_error = self.org_form.error.clone();
            return;
        };
        let projects = self.setup_repos.len();
        let mut selection: HashMap<String, Vec<String>> = HashMap::new();
        for group in &self.setup_repos {
            let mut names: Vec<String> = group.chosen.iter().cloned().collect();
            names.sort_by_key(|name| name.to_ascii_lowercase());
            selection.insert(group.project.clone(), names);
        }
        self.repo_selection
            .entry(org.url.clone())
            .or_default()
            .extend(selection);
        self.save_repo_selection();
        self.finish_onboarding_connection(&org, projects);
        self.open_setup_welcome(projects, total);
    }

    fn open_setup_welcome(&mut self, projects: usize, repositories: usize) {
        if self.welcome_seen {
            return;
        }
        self.setup_welcome = WelcomeState {
            open: true,
            projects,
            repositories,
            ..WelcomeState::default()
        };
        // The example URL is a placeholder, not a saved connection. Leave the optional
        // ReleaseTracker field empty instead of pre-filling a value the user never chose.
        if self.release_tracker_url.text.trim() == DEFAULT_BASE_URL {
            self.release_tracker_url = TextEdit::default();
        }
        // Follow the existing convention: a shown welcome is one-time even if the modal is
        // closed with the window rather than the Skip button.
        self.welcome_seen = true;
        let _ = self.db.set_pref(WELCOME_SEEN_PREF, "1");
    }

    pub fn remove_org(&mut self, org_url: &str) {
        let _ = self.db.delete_org(org_url);
        self.orgs.retain(|o| o.url != org_url);
        let removed: Vec<String> = self
            .projects
            .iter()
            .filter(|p| p.org_url == org_url)
            .map(|p| p.key())
            .collect();
        self.projects.retain(|p| p.org_url != org_url);
        for key in removed {
            self.selected.remove(&key);
        }
        self.snapshots.retain(|_, s| s.org_url != org_url);
        self.repo_tags
            .retain(|key, _| !key.starts_with(&format!("{org_url}|")));
        self.repo_branches
            .retain(|key, _| !key.starts_with(&format!("{org_url}|")));
        self.repo_explorer
            .retain(|key, _| !key.starts_with(&format!("{org_url}|")));
        self.repo_overview
            .retain(|key, _| !key.starts_with(&format!("{org_url}|")));
        self.favorites.retain(|f| f.org_url != org_url);
        self.recents.retain(|r| r.org_url != org_url);
        self.pr_seen
            .retain(|key, _| !key.starts_with(&format!("{org_url}|")));
        self.selected_repo = None;
        self.repo_mode = RepoMode::Overview;
        self.repo_actions_menu = false;
        self.selected_pipeline = None;
        self.selected_pipeline_run = None;
        self.selected_pr = None;
        self.pr_detail = None;
        self.pr_comments = None;
        self.pr_tab = PrTab::Overview;
        self.pr_commits = None;
        self.pr_updates = None;
        self.clear_diff_context();
        self.run_view = None;
        if self.scope_org.as_deref() == Some(org_url) {
            self.scope_org = None;
            self.scope_project = None;
        }
        if self.selected.is_empty() {
            self.screen = Screen::Setup;
            self.clear_history();
        }
        self.confirm_remove_org = None;
        self.toast("Organization removed", false);
    }

    /// Refresh the screen the user is looking at. Azure DevOps data and ReleaseTracker have
    /// independent caches and refresh paths.
    pub fn refresh_current(&mut self) {
        if self.selected_pr.is_some() && self.pr_tab == PrTab::Commits {
            self.reload_pr_commits();
            return;
        }
        if self.selected_pr.is_some() && self.pr_tab == PrTab::Updates {
            self.reload_pr_updates();
            return;
        }
        if self.diff_view.is_some() {
            // The diff's data is already scoped to one PR: reload its threads and the visible
            // file instead of syncing every project. Both are reads; nothing is written.
            self.reload_diff_threads();
            if self
                .diff_view
                .as_ref()
                .is_some_and(|view| view.list_mode == DiffListMode::Source)
            {
                self.refresh_diff_source();
            } else {
                self.reload_diff_file();
            }
            return;
        }
        if self.screen == Screen::Releases {
            self.refresh_releases();
            self.reload_release_detail();
            self.refresh_release_jira_gap();
        } else {
            self.refresh_all();
            if self.screen == Screen::Repositories
                && self.repo_mode == RepoMode::Overview
                && self.selected_pr.is_none()
            {
                self.reload_repo_overview();
            }
        }
    }

    pub fn refresh_all(&mut self) {
        if self.sync.in_flight > 0 || !self.ready() {
            return;
        }
        let scoped: Vec<(Org, Project)> = self
            .scoped_projects()
            .into_iter()
            .filter_map(|p| {
                self.orgs
                    .iter()
                    .find(|o| o.url == p.org_url)
                    .map(|o| (o.clone(), p.clone()))
            })
            .collect();
        if scoped.is_empty() {
            return;
        }
        let Some(tx) = &self.refresh_tx else { return };
        let mut queued = 0;
        for (org, project) in scoped {
            if tx.send(RefreshJob { org, project }).is_ok() {
                queued += 1;
            }
        }
        if queued == 0 {
            self.sync.error = Some("The refresh worker is not running.".into());
            return;
        }
        self.sync.in_flight = queued;
        self.sync.started_at = Some(now_iso());
        self.sync.error = None;
        self.sync.ticks = self.sync.ticks.wrapping_add(1);
    }

    pub fn refresh_project(&mut self, org_url: &str, project: &str) {
        let Some(org) = self.orgs.iter().find(|o| o.url == org_url).cloned() else {
            return;
        };
        let Some(project) = self
            .projects
            .iter()
            .find(|p| p.org_url == org_url && p.name == project)
            .cloned()
        else {
            return;
        };
        if let Some(tx) = &self.refresh_tx
            && tx.send(RefreshJob { org, project }).is_ok()
        {
            self.sync.in_flight += 1;
            self.sync.started_at = Some(now_iso());
        }
    }

    fn repo_selection_key(org_url: &str, project: &str) -> String {
        format!("{org_url}|{project}")
    }

    #[cfg(test)]
    pub fn set_repo_selection_names(&mut self, org_url: &str, project: &str, names: Vec<String>) {
        self.repo_selection
            .entry(org_url.to_string())
            .or_default()
            .insert(project.to_string(), names);
    }

    /// Compare a `Repo::key()` without formatting a new key for every repository in the
    /// workspace. Selection, validation and polling all need this on each frame.
    pub(crate) fn repo_key_matches(key: &str, repo: &Repo) -> bool {
        let mut parts = key.splitn(3, '|');
        parts.next() == Some(repo.org_url.as_str())
            && parts.next() == Some(repo.project.as_str())
            && parts.next() == Some(repo.id.as_str())
    }

    pub fn is_repo_synced(&self, org_url: &str, project: &str, repo_name: &str) -> bool {
        // An untouched workspace keeps every repository. The nested org → project map keeps this
        // lookup allocation-free: it runs for every pull request and run on every frame.
        if self.repo_selection.is_empty() {
            return true;
        }
        self.repo_selection
            .get(org_url)
            .and_then(|projects| projects.get(project))
            .is_none_or(|names| names.iter().any(|name| name == repo_name))
    }

    pub fn repo_allowed(&self, org_url: &str, project: &str, repo_name: &str) -> bool {
        self.is_repo_synced(org_url, project, repo_name)
    }

    fn save_repo_selection(&mut self) {
        if let Ok(payload) = serde_json::to_string(&self.repo_selection) {
            let _ = self.db.set_pref("repo_selection", &payload);
        }
    }

    /// Repositories selected for sync in a project, ordered for the sidebar.
    pub fn sidebar_repos(&self, org_url: &str, project: &str) -> Vec<&Repo> {
        let Some(snapshot) = self.snapshot(org_url, project) else {
            return Vec::new();
        };
        let mut repos: Vec<&Repo> = snapshot
            .repos
            .iter()
            .filter(|repo| self.is_repo_synced(&repo.org_url, &repo.project, &repo.name))
            .collect();
        self.sort_sidebar_repos(&Self::repo_selection_key(org_url, project), &mut repos);
        repos
    }

    fn sort_sidebar_repos(&self, project_key: &str, repos: &mut [&Repo]) {
        let rank: HashMap<&str, usize> = self
            .sidebar_repo_order
            .get(project_key)
            .map(|order| {
                order
                    .iter()
                    .enumerate()
                    .map(|(index, name)| (name.as_str(), index))
                    .collect()
            })
            .unwrap_or_default();
        repos.sort_by_cached_key(|repo| {
            (
                rank.get(repo.name.as_str()).copied().unwrap_or(usize::MAX),
                repo.name.to_ascii_lowercase(),
            )
        });
    }

    /// Move a repository before or after another repository in the same project and persist the
    /// resulting order. Cross-project moves are not accepted: callers pass one project.
    pub fn move_repo(
        &mut self,
        org_url: &str,
        project: &str,
        from: &str,
        to: &str,
        after: bool,
    ) -> bool {
        if from == to {
            return false;
        }
        let Some(snapshot) = self.snapshot(org_url, project) else {
            return false;
        };
        let project_key = Self::repo_selection_key(org_url, project);
        let mut repos: Vec<&Repo> = snapshot.repos.iter().collect();
        self.sort_sidebar_repos(&project_key, &mut repos);
        let mut order: Vec<String> = repos.iter().map(|repo| repo.name.clone()).collect();
        let Some(from_index) = order.iter().position(|name| name == from) else {
            return false;
        };
        order.remove(from_index);
        let Some(mut to_index) = order.iter().position(|name| name == to) else {
            return false;
        };
        if after {
            to_index += 1;
        }
        order.insert(to_index.min(order.len()), from.to_string());
        self.sidebar_repo_order.insert(project_key, order);
        self.save_sidebar_repo_order();
        true
    }

    pub(crate) fn set_sidebar_project_rect(&mut self, key: &str, rect: [f32; 4]) {
        if self.sidebar_project_rects.get(key).copied() != Some(rect) {
            self.sidebar_project_rects.insert(key.to_string(), rect);
        }
    }

    pub(crate) fn set_sidebar_project_header_rect(&mut self, key: &str, rect: [f32; 4]) {
        if self.sidebar_project_header_rects.get(key).copied() != Some(rect) {
            self.sidebar_project_header_rects
                .insert(key.to_string(), rect);
        }
    }

    pub(crate) fn set_sidebar_repo_rect(
        &mut self,
        project_key: &str,
        repo_name: &str,
        rect: [f32; 4],
    ) {
        if let Some(rects) = self.sidebar_repo_rects.get_mut(project_key) {
            if rects.get(repo_name).copied() != Some(rect) {
                rects.insert(repo_name.to_string(), rect);
            }
        } else {
            self.sidebar_repo_rects.insert(
                project_key.to_string(),
                HashMap::from([(repo_name.to_string(), rect)]),
            );
        }
    }

    pub fn set_repo_synced(
        &mut self,
        org_url: &str,
        project: &str,
        repo_name: &str,
        synced: bool,
        all_repos: &[String],
    ) {
        let mut names = self
            .repo_selection
            .get(org_url)
            .and_then(|projects| projects.get(project))
            .cloned()
            .unwrap_or_else(|| all_repos.to_vec());
        if synced {
            if !names.iter().any(|name| name == repo_name) {
                names.push(repo_name.to_string());
            }
        } else {
            names.retain(|name| name != repo_name);
        }
        names.sort_by_key(|name| name.to_ascii_lowercase());
        names.dedup();
        self.repo_selection
            .entry(org_url.to_string())
            .or_default()
            .insert(project.to_string(), names);
        self.save_repo_selection();
        if !synced {
            let repo_key = self
                .snapshot_repo_id(org_url, project, repo_name)
                .map(|id| format!("{org_url}|{project}|{id}"));
            if let Some(repo_key) = &repo_key {
                self.repo_explorer.remove(repo_key);
                self.repo_overview.remove(repo_key);
            }
            if self.selected_repo.as_deref() == repo_key.as_deref() {
                self.selected_repo = None;
                self.repo_mode = RepoMode::Overview;
                self.repo_actions_menu = false;
                self.selected_pr = None;
                self.pr_detail = None;
            }
        }
    }

    pub fn set_all_repos_synced(
        &mut self,
        org_url: &str,
        project: &str,
        all_repos: &[String],
        synced: bool,
    ) {
        let mut names = if synced {
            all_repos.to_vec()
        } else {
            Vec::new()
        };
        names.sort_by_key(|name| name.to_ascii_lowercase());
        self.repo_selection
            .entry(org_url.to_string())
            .or_default()
            .insert(project.to_string(), names);
        self.save_repo_selection();
        if !synced {
            self.clear_project_selection(org_url, project);
        }
    }

    /// Drop only the selection that belongs to a project losing sync. Unsyncing one project must
    /// not close an open repository, pull request, pipeline or run in another project.
    fn clear_project_selection(&mut self, org_url: &str, project: &str) {
        let prefix = format!("{org_url}|{project}|");
        self.repo_explorer
            .retain(|key, _| !key.starts_with(&prefix));
        self.repo_overview
            .retain(|key, _| !key.starts_with(&prefix));
        if self
            .selected_repo
            .as_deref()
            .is_some_and(|key| key.starts_with(&prefix))
        {
            self.selected_repo = None;
            self.repo_mode = RepoMode::Overview;
            self.repo_actions_menu = false;
        }
        if self
            .selected_pr
            .as_deref()
            .is_some_and(|key| key.starts_with(&prefix))
        {
            self.selected_pr = None;
            self.pr_detail = None;
        }
        if self
            .selected_pipeline
            .as_deref()
            .is_some_and(|key| key.starts_with(&prefix))
        {
            self.selected_pipeline = None;
            self.selected_pipeline_run = None;
        }
        if self
            .run_view
            .as_ref()
            .is_some_and(|view| view.key.starts_with(&prefix))
        {
            self.run_view = None;
        }
    }

    pub fn set_project_synced(&mut self, project: &Project, synced: bool) {
        let key = project.key();
        if synced {
            self.selected.insert(key.clone());
            self.expanded_projects.insert(key);
            if let Some(row) = self
                .projects
                .iter_mut()
                .find(|row| row.key() == project.key())
            {
                row.selected = true;
            }
            let _ = self
                .db
                .set_project_selected(&project.org_url, &project.name, true);
            self.refresh_project(&project.org_url, &project.name);
        } else {
            self.selected.remove(&key);
            self.expanded_projects.remove(&key);
            if let Some(row) = self
                .projects
                .iter_mut()
                .find(|row| row.key() == project.key())
            {
                row.selected = false;
            }
            let _ = self
                .db
                .set_project_selected(&project.org_url, &project.name, false);
            if self.scope_org.as_deref() == Some(project.org_url.as_str())
                && self.scope_project.as_deref() == Some(project.name.as_str())
            {
                self.scope_project = None;
            }
            self.clear_project_selection(&project.org_url, &project.name);
        }
    }

    pub fn toggle_project_expanded(&mut self, project: &Project) {
        let key = project.key();
        if !self.expanded_projects.remove(&key) {
            self.expanded_projects.insert(key);
        }
    }

    pub fn toggle_org_expanded(&mut self, org_url: &str) {
        if !self.expanded_orgs.remove(org_url) {
            self.expanded_orgs.insert(org_url.to_string());
        }
    }

    fn snapshot_repo_id(&self, org_url: &str, project: &str, repo_name: &str) -> Option<String> {
        self.snapshot(org_url, project)?
            .repos
            .iter()
            .find(|repo| repo.name == repo_name)
            .map(|repo| repo.id.clone())
    }

    /// Resolve a cached repository by `Repo::key()` without touching the network.
    fn repo_for_repo_key(&self, key: &str) -> Option<Repo> {
        self.snapshots
            .values()
            .flat_map(|snapshot| snapshot.repos.iter())
            .find(|repo| repo.key() == key)
            .cloned()
    }

    /// Resolve a cached repository by the branch cache key (`org|project|name`).
    fn repo_for_branch_key(&self, key: &str) -> Option<Repo> {
        self.snapshots
            .values()
            .flat_map(|snapshot| snapshot.repos.iter())
            .find(|repo| Self::repo_branch_key(repo) == key)
            .cloned()
    }

    pub fn select_repo(&mut self, repo: &crate::model::Repo) {
        if !self.repo_allowed(&repo.org_url, &repo.project, &repo.name) {
            return;
        }
        let key = repo.key();
        if let Some(previous) = self
            .selected_repo
            .clone()
            .filter(|previous| previous != &key)
            && let Some(state) = self.repo_explorer.get_mut(&previous)
        {
            // Switching repositories cancels a background walk for the one left behind.
            state.cancel_search();
            state.find.reset();
        }
        self.repo_mode = RepoMode::Overview;
        self.repo_actions_menu = false;
        self.selected_pr = None;
        self.pr_detail = None;
        // Commit history and branch stats belong to the repository that was open. Dropping the
        // per-repository mode caches on a switch keeps the new workspace from showing stale rows.
        self.repo_commits.clear();
        self.repo_branch_lists.clear();
        self.begin_navigation(false);
        self.selected_repo = Some(key);
        self.touch_recent("repo", &repo.org_url, &repo.project, &repo.id, &repo.name);
        self.load_repo_explorer(repo);
        self.load_repo_overview(repo, false);
        self.request_focus(FocusTarget::RepositoryDetail);
    }

    /// Resolve a pull request's repository from the cached snapshot. Only repositories still
    /// selected for sync are returned, so navigation never opens a hidden repository.
    pub fn repo_for_pr(&self, pr: &PullRequest) -> Option<&Repo> {
        self.snapshot(&pr.org_url, &pr.project)?
            .repos
            .iter()
            .find(|repo| repo.name == pr.repo)
            .filter(|repo| self.repo_allowed(&repo.org_url, &repo.project, &repo.name))
    }

    /// Open a pull request in its repository workspace. Returns `false` without changing the
    /// current location when the repository is missing from the cache, so a stale Dashboard row
    /// can never fall back to the global pull-request inbox.
    pub fn open_pr_in_repository(&mut self, pr: &PullRequest) -> bool {
        let Some(repo) = self.repo_for_pr(pr).cloned() else {
            return false;
        };
        self.set_screen(Screen::Repositories);
        self.select_project(pr.org_url.clone(), pr.project.clone());
        self.select_repo(&repo);
        self.show_repo_pull_requests();
        if !self.repo_pr_filter.includes(false) {
            // The Dashboard lists open PRs. Widen a merged-only queue so the selected row stays
            // visible behind its detail.
            self.repo_pr_filter = RepoPrFilter::All;
        }
        self.open_repo_pr(pr);
        true
    }

    /// Switch the repository workspace's topbar mode. The mode owns the single content surface;
    /// there is no second repository tab row. Transient popovers close first.
    pub fn set_repo_mode(&mut self, mode: RepoMode) {
        self.repo_actions_menu = false;
        if self.repo_mode == mode {
            return;
        }
        // Mode switches are real locations: Back/Forward and the browser-style history must
        // restore the previous repository surface, not just the previous screen.
        self.begin_navigation(false);
        match mode {
            RepoMode::Files => self.show_repo_files(),
            RepoMode::PullRequests => self.show_repo_pull_requests(),
            RepoMode::Overview => self.show_repo_overview(),
            RepoMode::Commits => self.show_repo_commits(),
            RepoMode::Branches => self.show_repo_branches(),
        }
    }

    /// Open the repo-scoped pull-request workspace. This stays on the Repositories screen; the
    /// global Pull requests screen remains the cross-repository inbox.
    pub fn show_repo_pull_requests(&mut self) {
        self.repo_mode = RepoMode::PullRequests;
        self.repo_actions_menu = false;
        if let Some(repo_key) = self.selected_repo.clone()
            && let Some(state) = self.repo_explorer.get_mut(&repo_key)
        {
            // The file browser is hidden, so its walk has nothing to show; resume it when the
            // Browse files mode comes back.
            state.cancel_search();
        }
    }

    /// Show the repository file browser and resume any saved search against the loaded tree.
    pub fn show_repo_files(&mut self) {
        if let Some(key) = self.selected_repo.clone()
            && let Some(state) = self.repo_explorer.get_mut(&key)
        {
            // Returning to the file browser starts with a clean in-file find, matching a fresh
            // file selection. The tree filter itself is preserved.
            state.find.reset();
        }
        self.repo_mode = RepoMode::Files;
        self.repo_actions_menu = false;
        if let Some(repo) = self.selected_repo_ref().cloned() {
            self.update_repo_explorer_search(&repo);
        }
    }

    /// Open Files at the repository's default branch, ignoring whichever ref the explorer was
    /// browsing last. Used by the Overview's default-branch card so the link has a predictable
    /// destination.
    pub fn show_repo_default_branch_files(&mut self) {
        if let Some(repo) = self.selected_repo_ref().cloned()
            && !repo.default_branch.trim().is_empty()
        {
            self.select_repo_explorer_ref(&repo, RepoRefKind::Branch, repo.default_branch.trim());
        }
        self.set_repo_mode(RepoMode::Files);
    }

    /// Show the bounded README/recent-commit Overview. The load is a state action; render only
    /// reads the cached result (or its loading/empty/error state).
    pub fn show_repo_overview(&mut self) {
        self.repo_mode = RepoMode::Overview;
        self.repo_actions_menu = false;
        if let Some(repo_key) = self.selected_repo.clone()
            && let Some(state) = self.repo_explorer.get_mut(&repo_key)
        {
            state.cancel_search();
        }
        if let Some(repo) = self.selected_repo_ref().cloned() {
            self.load_repo_overview(&repo, false);
        }
    }

    /// Leave repository detail and return to the repository list.
    pub fn close_repo_detail(&mut self) {
        self.begin_navigation(false);
        if let Some(previous) = self.selected_repo.clone()
            && let Some(state) = self.repo_explorer.get_mut(&previous)
        {
            state.cancel_search();
        }
        self.selected_repo = None;
        self.selected_pr = None;
        self.pr_detail = None;
        self.repo_mode = RepoMode::Overview;
        self.repo_actions_menu = false;
    }

    /// Open a pull request inside the repository workspace rather than navigating globally.
    pub fn open_repo_pr(&mut self, pr: &PullRequest) {
        self.repo_mode = RepoMode::PullRequests;
        self.repo_actions_menu = false;
        if pr.is_merged() && !self.repo_pr_filter.includes(true) {
            // The open-only default would hide a merged PR the user explicitly opened from the
            // repository overview; widen the queue so the selected row stays visible.
            self.repo_pr_filter = RepoPrFilter::All;
        }
        self.select_pr(pr);
        self.request_focus(FocusTarget::RepoPrDetail);
    }

    /// Open a cached pipeline run from another screen (the repository Overview) in the Pipelines
    /// workspace. The run detail still loads through the normal worker path.
    pub fn open_pipeline_run(&mut self, run: &PipelineRun) {
        self.set_screen(Screen::Pipelines);
        self.select_run(run);
    }

    pub fn load_repo_tags(&mut self, repo: &crate::model::Repo) {
        let key = repo.key();
        if let Some(existing) = self.repo_tags.get(&key)
            && (existing.loading || existing.error.is_none())
        {
            return;
        }
        let cache_key = format!("repo-tags|{}|{}|{}", repo.org_url, repo.project, repo.id);
        let cached = self
            .db
            .cache_get(&cache_key)
            .ok()
            .flatten()
            .and_then(|payload| serde_json::from_str::<RepoTagCache>(&payload).ok());
        let fresh = cached
            .as_ref()
            .and_then(|cache| age_secs(&cache.fetched_at))
            .is_some_and(|age| age < 600);
        if let Some(cache) = cached {
            let mut tags = cache.tags;
            sort_tags_newest_first(&mut tags);
            if fresh {
                self.repo_tags.insert(
                    key,
                    RepoTagState {
                        tags,
                        ..RepoTagState::default()
                    },
                );
                return;
            }
            // Stale data is still useful: render it now, then revalidate in the background.
            self.repo_tags.insert(
                key.clone(),
                RepoTagState {
                    tags,
                    loading: true,
                    error: None,
                },
            );
        }
        let Some(backend) = self.backend.clone() else {
            let state = self.repo_tags.entry(key).or_default();
            state.loading = false;
            if state.tags.is_empty() {
                state.error = Some("No Azure DevOps provider is available.".into());
            }
            return;
        };
        self.repo_tags.entry(key.clone()).or_default().loading = true;
        let (org_url, project, repository) = (
            repo.org_url.clone(),
            repo.project.clone(),
            repo.name.clone(),
        );
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("devbridge-repo-tags".into())
            .spawn(move || {
                let result = backend
                    .tags(&org_url, &project, &repository)
                    .map_err(|err| err.message());
                shared.post(Msg::RepoTags { key, result });
            })
            .ok();
    }

    /// Fetch the branch list for a repository, reusing a fresh cache and revalidating stale data
    /// in the background. The UI reads suggestions from [`State::branch_suggestions`].
    pub fn load_repo_branches(&mut self, org_url: &str, project: &str, repository: &str) {
        let repository = repository.trim();
        if repository.is_empty() {
            return;
        }
        let key = branch_key(org_url, project, repository);
        if let Some(existing) = self.repo_branches.get(&key)
            && (existing.loading || existing.error.is_none())
        {
            return;
        }
        let cache_key = format!("branches|{key}");
        let cached = self
            .db
            .cache_get(&cache_key)
            .ok()
            .flatten()
            .and_then(|payload| serde_json::from_str::<BranchCache>(&payload).ok());
        let fresh = cached
            .as_ref()
            .and_then(|cache| age_secs(&cache.fetched_at))
            .is_some_and(|age| age < BRANCH_CACHE_TTL_SECS);
        if let Some(cache) = cached {
            let branches = cache.branches;
            if fresh {
                self.repo_branches.insert(
                    key,
                    BranchState {
                        branches,
                        ..BranchState::default()
                    },
                );
                return;
            }
            // Stale data is still useful: show it now, then revalidate in the background.
            self.repo_branches.insert(
                key.clone(),
                BranchState {
                    branches,
                    loading: true,
                    error: None,
                },
            );
        }
        let Some(backend) = self.backend.clone() else {
            let state = self.repo_branches.entry(key).or_default();
            state.loading = false;
            state.error = Some("No Azure DevOps provider is available.".into());
            return;
        };
        self.repo_branches.entry(key.clone()).or_default().loading = true;
        let (org_url, project, repository) = (
            org_url.to_string(),
            project.to_string(),
            repository.to_string(),
        );
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("devbridge-repo-branches".into())
            .spawn(move || {
                let result = backend
                    .branches(&org_url, &project, &repository)
                    .map_err(|err| err.message());
                shared.post(Msg::RepoBranches { key, result });
            })
            .ok();
    }

    /// The cached repository Overview, if it has been started. Rendering only reads this.
    pub fn repo_overview(&self, repo: &crate::model::Repo) -> Option<&RepoOverviewState> {
        self.repo_overview.get(&repo.key())
    }

    /// Load the repository Overview README variant from the default branch. Fresh data is reused;
    /// stale data stays visible while a background refresh runs. This is called from
    /// selection/mode actions and the poll fallback, never from render.
    pub fn load_repo_overview(&mut self, repo: &crate::model::Repo, force: bool) {
        let key = repo.key();
        if let Some(existing) = self.repo_overview.get(&key) {
            if existing.loading && !force {
                return;
            }
            if !force && existing.fresh(REPO_OVERVIEW_TTL) {
                return;
            }
        }
        let previous = self.repo_overview.get(&key).cloned().unwrap_or_default();
        let readme = previous.readme;
        let loaded_at = previous.loaded_at;
        self.repo_overview_seq = self.repo_overview_seq.wrapping_add(1).max(1);
        let request = self.repo_overview_seq;
        if self.repo_overview.len() >= REPO_OVERVIEW_CACHE && !self.repo_overview.contains_key(&key)
        {
            // Keep the map bounded across a long session. Evict the least recently loaded entry.
            let evict = self
                .repo_overview
                .iter()
                .min_by_key(|(_, state)| state.loaded_at)
                .map(|(key, _)| key.clone());
            if let Some(evict) = evict {
                self.repo_overview.remove(&evict);
            }
        }
        self.repo_overview.insert(
            key.clone(),
            RepoOverviewState {
                key: key.clone(),
                request,
                loading: true,
                readme,
                readme_error: None,
                loaded_at,
            },
        );
        let Some(backend) = self.backend.clone() else {
            let state = self.repo_overview.entry(key).or_default();
            state.loading = false;
            state.readme_error = Some("No Azure DevOps provider is available.".into());
            state.loaded_at = Some(Instant::now());
            return;
        };
        let (org_url, project, repository, default_branch) = (
            repo.org_url.clone(),
            repo.project.clone(),
            repo.name.clone(),
            repo.default_branch.clone(),
        );
        let shared = Arc::clone(&self.shared);
        let worker_key = key.clone();
        thread::Builder::new()
            .name("devbridge-repo-overview".into())
            .spawn(move || {
                let readme = backend
                    .repo_readme(&org_url, &project, &repository, &default_branch)
                    .map_err(|err| err.message());
                shared.post(Msg::RepoOverview {
                    key: worker_key,
                    request,
                    readme,
                });
            })
            .ok();
    }

    /// Explicit reload from the Overview card or the overflow menu.
    pub fn reload_repo_overview(&mut self) {
        if let Some(repo) = self.selected_repo_ref().cloned() {
            self.load_repo_overview(&repo, true);
        }
    }

    /// The read-only file explorer state for a repository, if its tree has been opened.
    pub fn repo_explorer(&self, repo: &crate::model::Repo) -> Option<&RepoExplorerState> {
        self.repo_explorer.get(&repo.key())
    }

    /// Create the explorer state with the repository's default branch when needed. Rendering
    /// never calls this; the repository selection and the poll fallback do.
    pub fn ensure_repo_explorer(&mut self, repo: &crate::model::Repo) -> &mut RepoExplorerState {
        let key = repo.key();
        let default_ref = (!repo.default_branch.trim().is_empty())
            .then(|| RepoRef::new(RepoRefKind::Branch, repo.default_branch.trim()));
        let state = self
            .repo_explorer
            .entry(key)
            .or_insert_with(|| RepoExplorerState::new(default_ref.clone()));
        if state.reference.is_none() {
            state.reference = default_ref;
        }
        state
    }

    /// Load the branch/tag lists and the root directory for a repository. Every request is
    /// one-level and guarded, so opening the same repository again does not refetch a loaded tree.
    pub fn load_repo_explorer(&mut self, repo: &crate::model::Repo) {
        self.load_repo_branches(&repo.org_url, &repo.project, &repo.name);
        self.load_repo_tags(repo);
        self.ensure_repo_explorer(repo);
        self.load_repo_explorer_dir(repo, "/");
        if self.repo_mode == RepoMode::Files {
            self.update_repo_explorer_search(repo);
        }
    }

    /// Fetch one directory at the current ref. A loaded, loading or failed directory is left
    /// alone until the user refreshes, so the render path can never start a request by accident.
    /// Returns whether a worker was started and a reply will land through the poll path.
    pub fn load_repo_explorer_dir(&mut self, repo: &crate::model::Repo, dir: &str) -> bool {
        let target = repo_search_target(repo);
        self.load_repo_explorer_dir_for(&target, dir)
    }

    fn load_repo_explorer_dir_for(&mut self, target: &RepoSearchTarget, dir: &str) -> bool {
        let dir = normalize_item_path(dir);
        let key = target.repo_key.clone();
        let backend = self.backend.clone();
        let shared = Arc::clone(&self.shared);
        let (reference, generation) = {
            let Some(state) = self.repo_explorer.get_mut(&key) else {
                return false;
            };
            let Some(reference) = state.reference.clone() else {
                return false;
            };
            let generation = state.generation;
            let entry = state.dirs.entry(dir.clone()).or_default();
            if entry.loading || entry.loaded || entry.error.is_some() {
                return false;
            }
            entry.loading = true;
            (reference, generation)
        };
        let Some(backend) = backend else {
            let state = self.repo_explorer.entry(key).or_default();
            state.apply_tree_error(&dir, "No Azure DevOps provider is available.".into());
            return false;
        };
        let (org_url, project, repository) = (
            target.org_url.clone(),
            target.project.clone(),
            target.repository.clone(),
        );
        let msg_key = key.clone();
        let msg_dir = dir.clone();
        let worker_dir = dir.clone();
        let spawn = thread::Builder::new()
            .name("devbridge-repo-tree".into())
            .spawn(move || {
                let result = backend
                    .repo_tree(
                        &org_url,
                        &project,
                        &repository,
                        &worker_dir,
                        &reference.name,
                        reference.kind,
                    )
                    .map_err(|err| err.message());
                shared.post(Msg::RepoExplorerTree {
                    repo_key: msg_key,
                    generation,
                    dir: msg_dir,
                    result,
                });
            });
        if spawn.is_err() {
            if let Some(state) = self.repo_explorer.get_mut(&key) {
                state.apply_tree_error(&dir, "Could not start the file-tree worker.".into());
            }
            return false;
        }
        true
    }

    /// Reload the current ref from the root. Used by the explicit refresh/retry action. An active
    /// search restarts against the new tree generation instead of keeping stale results.
    pub fn refresh_repo_explorer(&mut self, repo: &crate::model::Repo) {
        self.load_repo_branches(&repo.org_url, &repo.project, &repo.name);
        self.load_repo_tags(repo);
        self.ensure_repo_explorer(repo).refresh();
        self.load_repo_explorer_dir(repo, "/");
        self.update_repo_explorer_search(repo);
    }

    /// Start or continue the background walk for the explorer's current search text. Called from
    /// the search field's change handler and from the poll path after a directory reply; never
    /// from render. Changing the query restarts the walk, and an empty query cancels it.
    pub fn update_repo_explorer_search(&mut self, repo: &crate::model::Repo) {
        let key = repo.key();
        let Some(query) = self
            .repo_explorer
            .get(&key)
            .map(|state| state.search.text.trim().to_ascii_lowercase())
        else {
            return;
        };
        if query.is_empty() {
            if let Some(state) = self.repo_explorer.get_mut(&key) {
                state.cancel_search();
            }
            return;
        }
        let target = repo_search_target(repo);
        let Some(state) = self.repo_explorer.get_mut(&key) else {
            return;
        };
        state.begin_search(&query, target);
        self.advance_repo_explorer_search(&key);
    }

    /// Clear the search text and its walk while keeping the user's expansion state intact.
    pub fn clear_repo_explorer_search(&mut self, repo: &crate::model::Repo) {
        if let Some(state) = self.repo_explorer.get_mut(&repo.key()) {
            state.search = TextEdit::default();
            state.cancel_search();
        }
    }

    /// Issue the next bounded batch of search folder requests. Each directory reply re-enters
    /// here from [`Self::apply`], so the walk is progressive and never runs during render.
    fn advance_repo_explorer_search(&mut self, repo_key: &str) {
        loop {
            let Some(state) = self.repo_explorer.get_mut(repo_key) else {
                return;
            };
            if !state.search_is_searching() {
                return;
            }
            let query = state.search_plan.query.clone();
            if state.visible_rows_matching(&query).rows.len() >= MAX_VISIBLE_ROWS {
                state.stop_search(true);
                return;
            }
            let free = MAX_SEARCH_IN_FLIGHT.saturating_sub(state.search_plan.pending.len());
            let requests = state.take_search_requests(free);
            if requests.is_empty() {
                return;
            }
            let Some(target) = state.search_plan.target.clone() else {
                state.stop_search(false);
                return;
            };
            let mut failed = Vec::new();
            for dir in requests {
                if !self.load_repo_explorer_dir_for(&target, &dir) {
                    failed.push(dir);
                }
            }
            if failed.is_empty() {
                return;
            }
            if let Some(state) = self.repo_explorer.get_mut(repo_key) {
                for dir in failed {
                    state.fail_search_request(&dir);
                }
            }
        }
    }

    /// Open or close the inline branch/tag picker. Opening it is a user action, so it is also the
    /// point where missing branch and tag lists are fetched.
    pub fn toggle_repo_explorer_picker(&mut self, repo: &crate::model::Repo) -> bool {
        self.load_repo_branches(&repo.org_url, &repo.project, &repo.name);
        self.load_repo_tags(repo);
        let state = self.ensure_repo_explorer(repo);
        state.picker_open = !state.picker_open;
        state.picker_open
    }

    /// Close the branch/tag picker without changing the current ref.
    pub fn close_repo_explorer_picker(&mut self, repo: &crate::model::Repo) -> bool {
        let Some(state) = self.repo_explorer.get_mut(&repo.key()) else {
            return false;
        };
        if !state.picker_open {
            return false;
        }
        state.picker_open = false;
        true
    }

    /// Switch the explorer to a branch or tag. The old tree, expanded folders and selected file
    /// are cleared before the new root is requested.
    pub fn select_repo_explorer_ref(
        &mut self,
        repo: &crate::model::Repo,
        kind: RepoRefKind,
        name: &str,
    ) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        self.ensure_repo_explorer(repo)
            .set_reference(Some(RepoRef::new(kind, name)));
        self.load_repo_explorer_dir(repo, "/");
    }

    /// Expand or collapse a folder and select its row. Expanding loads only that directory.
    pub fn toggle_repo_explorer_folder(&mut self, repo: &crate::model::Repo, path: &str) {
        let path = normalize_item_path(path);
        let expanded = {
            let state = self.ensure_repo_explorer(repo);
            if state.selected.as_deref() != Some(path.as_str()) {
                state.find.reset();
            }
            state.selected = Some(path.clone());
            state.toggle_expanded(&path)
        };
        if expanded {
            self.load_repo_explorer_dir(repo, &path);
        }
    }

    /// Select a file and load its bounded preview on first use. Cached files are immediate.
    pub fn select_repo_explorer_file(&mut self, repo: &crate::model::Repo, path: &str) {
        let path = normalize_item_path(path);
        let load = {
            let state = self.ensure_repo_explorer(repo);
            if state.selected.as_deref() != Some(path.as_str()) {
                state.find.reset();
            }
            state.selected = Some(path.clone());
            state.file_errors.remove(&path);
            state.content(&path).is_none() && !state.is_loading_file(&path)
        };
        if load {
            self.load_repo_explorer_file(repo, &path);
        }
    }

    fn load_repo_explorer_file(&mut self, repo: &crate::model::Repo, path: &str) {
        let path = normalize_item_path(path);
        let key = repo.key();
        let backend = self.backend.clone();
        let shared = Arc::clone(&self.shared);
        let (reference, generation) = {
            let state = self.ensure_repo_explorer(repo);
            let Some(reference) = state.reference.clone() else {
                return;
            };
            let generation = state.generation;
            if !state.loading_files.insert(path.clone()) {
                return;
            }
            (reference, generation)
        };
        let Some(backend) = backend else {
            let state = self.repo_explorer.entry(key).or_default();
            state.apply_file_result(&path, Err("No Azure DevOps provider is available.".into()));
            return;
        };
        let (org_url, project, repository) = (
            repo.org_url.clone(),
            repo.project.clone(),
            repo.name.clone(),
        );
        let msg_key = key.clone();
        let msg_path = path.clone();
        let worker_path = path.clone();
        let spawn = thread::Builder::new()
            .name("devbridge-repo-file".into())
            .spawn(move || {
                let result = backend
                    .repo_file_content(
                        &org_url,
                        &project,
                        &repository,
                        &worker_path,
                        &reference.name,
                        reference.kind,
                    )
                    .map_err(|err| err.message());
                shared.post(Msg::RepoExplorerFile {
                    repo_key: msg_key,
                    generation,
                    path: msg_path,
                    result,
                });
            });
        if spawn.is_err()
            && let Some(state) = self.repo_explorer.get_mut(&key)
        {
            state.apply_file_result(&path, Err("Could not start the file worker.".into()));
        }
    }

    /// Move the tree cursor over selectable rows. Folders are selected but not toggled; files are
    /// loaded as soon as they become the cursor, which keeps keyboard use identical to a click.
    pub fn move_repo_explorer_selection(
        &mut self,
        repo: &crate::model::Repo,
        delta: isize,
    ) -> bool {
        let Some(state) = self.repo_explorer.get(&repo.key()) else {
            return false;
        };
        let query = state.search.text.trim().to_ascii_lowercase();
        let tree: VisibleTree = state.visible_rows_matching(&query);
        let rows: Vec<&crate::explorer::ExplorerRow> =
            tree.rows.iter().filter(|row| row.selectable()).collect();
        if rows.is_empty() {
            return false;
        }
        let current = state
            .selected
            .as_deref()
            .and_then(|selected| rows.iter().position(|row| row.path == selected));
        let index = match current {
            Some(index) => index.saturating_add_signed(delta).min(rows.len() - 1),
            None if delta < 0 => rows.len() - 1,
            None => 0,
        };
        let path = rows[index].path.clone();
        let is_folder = rows[index].is_folder;
        self.focus_repo_explorer_row(repo, &path, is_folder);
        true
    }

    fn focus_repo_explorer_row(&mut self, repo: &crate::model::Repo, path: &str, is_folder: bool) {
        if is_folder {
            self.ensure_repo_explorer(repo).selected = Some(path.to_string());
        } else {
            self.select_repo_explorer_file(repo, path);
        }
    }

    /// Enter on the selected row: toggle a folder or open a file.
    pub fn activate_repo_explorer_selection(&mut self, repo: &crate::model::Repo) -> bool {
        let Some(state) = self.repo_explorer.get(&repo.key()) else {
            return false;
        };
        let Some(path) = state.selected.clone() else {
            return false;
        };
        let Some(entry) = state.entry(&path) else {
            return false;
        };
        let is_folder = entry.is_folder;
        if is_folder {
            self.toggle_repo_explorer_folder(repo, &path);
        } else {
            self.select_repo_explorer_file(repo, &path);
        }
        true
    }

    /// Left/right arrow: collapse or expand the selected folder. Files are left alone so the
    /// tree only changes when a folder is clearly the target.
    pub fn set_repo_explorer_expanded(&mut self, repo: &crate::model::Repo, expand: bool) -> bool {
        let Some(state) = self.repo_explorer.get(&repo.key()) else {
            return false;
        };
        let Some(path) = state.selected.clone() else {
            return false;
        };
        let Some(entry) = state.entry(&path) else {
            return false;
        };
        if !entry.is_folder || state.is_expanded(&path) == expand {
            return false;
        }
        self.toggle_repo_explorer_folder(repo, &path);
        true
    }

    /// The read-only commit history state for a repository, if its mode has been opened.
    pub fn repo_commits(&self, repo: &crate::model::Repo) -> Option<&RepoCommitsState> {
        self.repo_commits.get(&repo.key())
    }

    fn repo_commits_reference(&self, repo: &crate::model::Repo) -> Option<RepoRef> {
        self.repo_explorer
            .get(&repo.key())
            .and_then(|explorer| explorer.reference.clone())
            .or_else(|| {
                (!repo.default_branch.trim().is_empty())
                    .then(|| RepoRef::new(RepoRefKind::Branch, repo.default_branch.trim()))
            })
    }

    /// Create the commits state for a repository. The starting ref follows the Files browser so
    /// switching between Files and Commits keeps the user on the same branch or tag.
    pub fn ensure_repo_commits(&mut self, repo: &crate::model::Repo) -> &mut RepoCommitsState {
        let key = repo.key();
        let reference = self.repo_commits_reference(repo);
        let state = self
            .repo_commits
            .entry(key)
            .or_insert_with(|| RepoCommitsState::new(reference.clone()));
        if state.reference.is_none() {
            state.reference = reference;
        }
        state
    }

    /// Show the repository's commit history. Entering the mode is the explicit trigger for the
    /// first bounded page; returning to an already loaded page does not refetch.
    pub fn show_repo_commits(&mut self) {
        self.repo_mode = RepoMode::Commits;
        self.repo_actions_menu = false;
        if let Some(key) = self.selected_repo.clone()
            && let Some(state) = self.repo_explorer.get_mut(&key)
        {
            // The hidden file search must not keep crawling unopened folders.
            state.cancel_search();
        }
        let Some(repo) = self.selected_repo_ref().cloned() else {
            return;
        };
        self.load_repo_branches(&repo.org_url, &repo.project, &repo.name);
        self.load_repo_tags(&repo);
        self.load_repo_commits(&repo, false);
    }

    /// Load the first page (or the next older page) of commits at the state's ref and optional
    /// path filter. Rendering never calls this; mode entry, refresh and the explicit footer do.
    pub fn load_repo_commits(&mut self, repo: &crate::model::Repo, append: bool) {
        let key = repo.key();
        let backend = self.backend.clone();
        let state = self.ensure_repo_commits(repo);
        if !append && (state.loading || state.loaded) {
            return;
        }
        let skip = if append { state.next_skip } else { 0 };
        let Some(request) = state.begin_load(skip) else {
            return;
        };
        let Some(reference) = state.reference.clone() else {
            state.loading = false;
            state.error = Some("Choose a branch or tag to browse commits.".into());
            return;
        };
        let path_filter = state.path_filter.clone();
        let Some(backend) = backend else {
            if let Some(state) = self.repo_commits.get_mut(&key) {
                state.apply_page(
                    request,
                    skip,
                    Err("No Azure DevOps provider is available.".into()),
                );
            }
            return;
        };
        let (org_url, project, repository) = (
            repo.org_url.clone(),
            repo.project.clone(),
            repo.name.clone(),
        );
        let shared = Arc::clone(&self.shared);
        let msg_key = key.clone();
        let spawn = thread::Builder::new()
            .name("devbridge-repo-commits".into())
            .spawn(move || {
                let result = backend
                    .repo_commits(crate::az_rest::RepoCommitsRequest {
                        org_url: &org_url,
                        project: &project,
                        repository: &repository,
                        reference: &reference.name,
                        kind: reference.kind,
                        path_filter: path_filter.as_deref(),
                        top: COMMITS_PAGE_SIZE as u32,
                        skip: skip as u32,
                    })
                    .map_err(|err| err.message());
                shared.post(Msg::RepoCommits {
                    repo_key: msg_key,
                    request,
                    skip,
                    result,
                });
            });
        if spawn.is_err()
            && let Some(state) = self.repo_commits.get_mut(&key)
        {
            state.apply_page(
                request,
                skip,
                Err("Could not start the commit-history worker.".into()),
            );
        }
    }

    /// Explicit refresh: drop the loaded rows and detail, then load the first page again.
    pub fn refresh_repo_commits(&mut self, repo: &crate::model::Repo) {
        self.ensure_repo_commits(repo).reset_results();
        self.load_repo_commits(repo, false);
    }

    /// Switch the commits ref. Unlike the Files browser this does not load the file tree; the
    /// history at the new ref is the only request.
    pub fn select_repo_commits_ref(
        &mut self,
        repo: &crate::model::Repo,
        kind: RepoRefKind,
        name: &str,
    ) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        self.ensure_repo_commits(repo)
            .set_reference(Some(RepoRef::new(kind, name)));
        self.load_repo_commits(repo, false);
    }

    /// Open or close the inline branch/tag picker in Commits mode. Opening it fetches the names
    /// through the same caches the Files picker uses.
    pub fn toggle_repo_commits_picker(&mut self, repo: &crate::model::Repo) -> bool {
        self.load_repo_branches(&repo.org_url, &repo.project, &repo.name);
        self.load_repo_tags(repo);
        let state = self.ensure_repo_commits(repo);
        state.picker_open = !state.picker_open;
        state.picker_open
    }

    pub fn close_repo_commits_picker(&mut self, repo: &crate::model::Repo) -> bool {
        let Some(state) = self.repo_commits.get_mut(&repo.key()) else {
            return false;
        };
        if !state.picker_open {
            return false;
        }
        state.picker_open = false;
        true
    }

    pub fn clear_repo_commits_filter(&mut self, repo: &crate::model::Repo) -> bool {
        let Some(state) = self.repo_commits.get_mut(&repo.key()) else {
            return false;
        };
        if state.filter.text.is_empty() {
            return false;
        }
        state.filter = TextEdit::default();
        true
    }

    pub fn clear_repo_branch_search(&mut self, repo: &crate::model::Repo) -> bool {
        let key = Self::repo_branch_key(repo);
        let Some(state) = self.repo_branch_lists.get_mut(&key) else {
            return false;
        };
        if state.search.text.is_empty() {
            return false;
        }
        state.search = TextEdit::default();
        true
    }

    /// Open one file's history: the explicit Files → Commits handoff. The commits mode keeps the
    /// current ref and narrows the list with `searchCriteria.itemPath`.
    pub fn show_repo_file_history(&mut self, repo: &crate::model::Repo, path: &str) {
        let reference = self.repo_commits_reference(repo);
        let state = self.ensure_repo_commits(repo);
        if state.reference != reference {
            state.set_reference(reference);
        }
        state.set_path_filter(Some(path));
        let already_open = self.repo_mode == RepoMode::Commits;
        self.set_repo_mode(RepoMode::Commits);
        if already_open {
            self.load_repo_commits(repo, false);
        }
    }

    /// Clear the file-history path and show the whole ref's history again.
    pub fn clear_repo_commits_path_filter(&mut self, repo: &crate::model::Repo) {
        let state = self.ensure_repo_commits(repo);
        state.path_filter = None;
        state.reset_results();
        self.load_repo_commits(repo, false);
    }

    /// Move the commit cursor. It never fetches; Enter (or a click) loads the detail.
    pub fn move_repo_commit_selection(&mut self, repo: &crate::model::Repo, delta: isize) -> bool {
        let Some(state) = self.repo_commits.get_mut(&repo.key()) else {
            return false;
        };
        state.move_selection(delta)
    }

    /// Enter on the commit list: select the focused commit and load its detail.
    pub fn activate_repo_commit_selection(&mut self, repo: &crate::model::Repo) -> bool {
        let Some(id) = self
            .repo_commits
            .get(&repo.key())
            .and_then(|state| state.selected.clone())
        else {
            return false;
        };
        self.select_repo_commit(repo, &id);
        true
    }

    /// Select one commit and load its bounded detail (message, parents, changed files).
    pub fn select_repo_commit(&mut self, repo: &crate::model::Repo, commit_id: &str) {
        let commit_id = commit_id.trim();
        if commit_id.is_empty() {
            return;
        }
        self.ensure_repo_commits(repo).select(commit_id);
        self.load_repo_commit_detail(repo, commit_id);
    }

    fn load_repo_commit_detail(&mut self, repo: &crate::model::Repo, commit_id: &str) {
        let key = repo.key();
        let backend = self.backend.clone();
        let Some(request) = self.ensure_repo_commits(repo).begin_detail(commit_id) else {
            return;
        };
        let Some(backend) = backend else {
            if let Some(state) = self.repo_commits.get_mut(&key) {
                state.apply_detail(
                    commit_id,
                    request,
                    Err("No Azure DevOps provider is available.".into()),
                );
            }
            return;
        };
        let (org_url, project, repository) = (
            repo.org_url.clone(),
            repo.project.clone(),
            repo.name.clone(),
        );
        let shared = Arc::clone(&self.shared);
        let msg_key = key.clone();
        let msg_id = commit_id.to_string();
        let worker_id = commit_id.to_string();
        let spawn = thread::Builder::new()
            .name("devbridge-repo-commit".into())
            .spawn(move || {
                let result = match backend.repo_commit(&org_url, &project, &repository, &worker_id)
                {
                    Ok(commit) => backend
                        .repo_commit_changes(&org_url, &project, &repository, &worker_id)
                        .map(|(changes, truncated)| (commit, changes, truncated))
                        .map_err(|err| err.message()),
                    Err(err) => Err(err.message()),
                };
                shared.post(Msg::RepoCommitDetail {
                    repo_key: msg_key,
                    commit_id: msg_id,
                    request,
                    result,
                });
            });
        if spawn.is_err()
            && let Some(state) = self.repo_commits.get_mut(&key)
        {
            state.apply_detail(
                commit_id,
                request,
                Err("Could not start the commit-detail worker.".into()),
            );
        }
    }

    /// Open a changed file's read-only preview inside the commit detail. The file is read at the
    /// commit id through the same bounded Git Items path as the explorer.
    pub fn select_repo_commit_file(&mut self, repo: &crate::model::Repo, path: &str) {
        let key = repo.key();
        let backend = self.backend.clone();
        let Some(commit_id) = self
            .repo_commits
            .get(&key)
            .and_then(|state| state.detail.as_ref().map(|detail| detail.id.clone()))
        else {
            return;
        };
        let Some(request) = self.ensure_repo_commits(repo).begin_file(&commit_id, path) else {
            return;
        };
        let path = normalize_item_path(path);
        let Some(backend) = backend else {
            if let Some(state) = self.repo_commits.get_mut(&key) {
                state.apply_file(
                    &commit_id,
                    request,
                    &path,
                    Err("No Azure DevOps provider is available.".into()),
                );
            }
            return;
        };
        let (org_url, project, repository) = (
            repo.org_url.clone(),
            repo.project.clone(),
            repo.name.clone(),
        );
        let shared = Arc::clone(&self.shared);
        let msg_key = key.clone();
        let msg_id = commit_id.clone();
        let msg_path = path.clone();
        let worker_id = commit_id.clone();
        let worker_path = path.clone();
        let spawn = thread::Builder::new()
            .name("devbridge-repo-commit-file".into())
            .spawn(move || {
                let result = backend
                    .repo_file_content(
                        &org_url,
                        &project,
                        &repository,
                        &worker_path,
                        &worker_id,
                        RepoRefKind::Commit,
                    )
                    .map_err(|err| err.message());
                shared.post(Msg::RepoCommitFile {
                    repo_key: msg_key,
                    commit_id: msg_id,
                    request,
                    path: msg_path,
                    result,
                });
            });
        if spawn.is_err()
            && let Some(state) = self.repo_commits.get_mut(&key)
        {
            state.apply_file(
                &commit_id,
                request,
                &path,
                Err("Could not start the commit file worker.".into()),
            );
        }
    }

    fn repo_branch_key(repo: &crate::model::Repo) -> String {
        branch_key(&repo.org_url, &repo.project, &repo.name)
    }

    /// The first-class Branches/Tags state for a repository, if it has been opened.
    pub fn repo_branch_list(&self, repo: &crate::model::Repo) -> Option<&RepoBranchesState> {
        self.repo_branch_lists.get(&Self::repo_branch_key(repo))
    }

    fn ensure_repo_branch_list(&mut self, repo: &crate::model::Repo) -> &mut RepoBranchesState {
        let key = Self::repo_branch_key(repo);
        self.repo_branch_lists.entry(key).or_default()
    }

    /// Show branches and tags. Entering the mode loads the names lazily and starts one bounded
    /// ahead/behind batch; it never walks the whole branch list.
    pub fn show_repo_branches(&mut self) {
        self.repo_mode = RepoMode::Branches;
        self.repo_actions_menu = false;
        if let Some(key) = self.selected_repo.clone()
            && let Some(state) = self.repo_explorer.get_mut(&key)
        {
            state.cancel_search();
        }
        let Some(repo) = self.selected_repo_ref().cloned() else {
            return;
        };
        self.enter_repo_branches(&repo);
    }

    fn enter_repo_branches(&mut self, repo: &crate::model::Repo) {
        self.load_repo_branches(&repo.org_url, &repo.project, &repo.name);
        self.load_repo_tags(repo);
        self.sync_repo_branch_list(repo);
        self.advance_repo_branch_stats(repo);
    }

    /// Mirror the canonical branch/tag caches into the mode state. The explorer picker and this
    /// list therefore always show the same names.
    fn sync_repo_branch_list(&mut self, repo: &crate::model::Repo) {
        let branch_key = Self::repo_branch_key(repo);
        let branches = self.repo_branches.get(&branch_key).cloned();
        let tags = self.repo_tags.get(&repo.key()).cloned();
        let state = self.repo_branch_lists.entry(branch_key).or_default();
        if let Some(cache) = branches {
            if cache.error.is_some() {
                state.apply_branch_error(cache.error.unwrap_or_default());
            } else {
                state.apply_branches(cache.branches);
            }
            state.loading = cache.loading;
        }
        if let Some(cache) = tags {
            if let Some(error) = cache.error {
                state.apply_tag_error(error);
            } else {
                state.apply_tags(cache.tags);
            }
            state.tags_loading = cache.loading;
        }
        if state.stats_target == 0 {
            state.stats_target = state.branches.len().min(BRANCH_STATS_BATCH);
        }
    }

    /// Explicit refresh: drop the ahead/behind cache and the in-memory name caches, then reload.
    pub fn refresh_repo_branches(&mut self, repo: &crate::model::Repo) {
        let key = Self::repo_branch_key(repo);
        if let Some(state) = self.repo_branch_lists.get_mut(&key) {
            state.reset();
        }
        self.repo_branches.remove(&key);
        self.repo_tags.remove(&repo.key());
        self.enter_repo_branches(repo);
    }

    /// Raise the ahead/behind target by one explicit batch and start the next requests.
    pub fn load_more_repo_branch_stats(&mut self, repo: &crate::model::Repo) {
        self.ensure_repo_branch_list(repo).request_more_stats();
        self.advance_repo_branch_stats(repo);
    }

    /// Start up to the bounded in-flight limit. Replies call back into here so the batch drains
    /// without ever requesting the whole branch list.
    fn advance_repo_branch_stats(&mut self, repo: &crate::model::Repo) {
        let key = Self::repo_branch_key(repo);
        let backend = self.backend.clone();
        let shared = Arc::clone(&self.shared);
        let (org_url, project, repository) = (
            repo.org_url.clone(),
            repo.project.clone(),
            repo.name.clone(),
        );
        let base = (!repo.default_branch.trim().is_empty())
            .then(|| repo.default_branch.trim().to_string());
        loop {
            let Some(state) = self.repo_branch_lists.get_mut(&key) else {
                return;
            };
            let free = MAX_BRANCH_STATS_IN_FLIGHT.saturating_sub(state.stats_in_flight.len());
            let requests = state.take_stats_requests(free);
            if requests.is_empty() {
                return;
            }
            let request = state.request;
            let Some(backend) = backend.clone() else {
                for branch in requests {
                    state.apply_stats(
                        &branch,
                        Err("No Azure DevOps provider is available.".into()),
                    );
                }
                continue;
            };
            for branch in requests {
                let shared = Arc::clone(&shared);
                let backend = backend.clone();
                let org_url = org_url.clone();
                let project = project.clone();
                let repository = repository.clone();
                let base = base.clone();
                let msg_key = key.clone();
                let worker_branch = branch.clone();
                let spawn = thread::Builder::new()
                    .name("devbridge-branch-stats".into())
                    .spawn(move || {
                        let result = backend
                            .branch_stats(
                                &org_url,
                                &project,
                                &repository,
                                &worker_branch,
                                base.as_deref(),
                            )
                            .map_err(|err| err.message());
                        shared.post(Msg::RepoBranchStats {
                            repo_key: msg_key,
                            request,
                            branch: worker_branch,
                            result,
                        });
                    });
                if spawn.is_err() {
                    state.apply_stats(&branch, Err("Could not start the stats worker.".into()));
                }
            }
            return;
        }
    }

    /// Choose the Branches or Tags list without touching the loads.
    pub fn select_repo_branch_tab(&mut self, repo: &crate::model::Repo, tab: RepoBranchesTab) {
        self.ensure_repo_branch_list(repo).set_tab(tab);
    }

    /// Browse the Files browser at a branch. This is the same path as the inline ref picker:
    /// set the reference (clearing tree caches) and load the root, then land in Files.
    pub fn browse_repo_branch(&mut self, repo: &crate::model::Repo, name: &str) {
        self.select_repo_explorer_ref(repo, RepoRefKind::Branch, name);
        self.set_repo_mode(RepoMode::Files);
    }

    /// Browse the Files browser at a tag, sharing the ref picker's path.
    pub fn browse_repo_tag(&mut self, repo: &crate::model::Repo, name: &str) {
        self.select_repo_explorer_ref(repo, RepoRefKind::Tag, name);
        self.set_repo_mode(RepoMode::Files);
    }

    pub fn select_pipeline(&mut self, pipeline: &Pipeline) {
        self.begin_navigation(false);
        self.selected_pipeline = Some(pipeline.key());
        self.selected_pipeline_run = None;
        self.run_view = None;
        self.pipeline_detail_open = true;
        self.touch_recent(
            "pipeline",
            &pipeline.org_url,
            &pipeline.project,
            &pipeline.id.to_string(),
            &pipeline.name,
        );
        self.request_focus(FocusTarget::PipelineDefinition);
    }

    /// Select a run from the middle list. The definition opens beside the run list and the run
    /// only becomes the full run detail after an explicit action.
    pub fn select_pipeline_run(&mut self, run: &PipelineRun) {
        self.begin_navigation(false);
        self.selected_pipeline = Some(format!(
            "{}|{}|{}",
            run.org_url, run.project, run.pipeline_id
        ));
        self.selected_pipeline_run = Some(run.key());
        self.run_view = None;
        self.pipeline_detail_open = true;
        self.touch_recent(
            "pipeline",
            &run.org_url,
            &run.project,
            &run.pipeline_id.to_string(),
            &run.pipeline_name,
        );
        self.request_focus(FocusTarget::PipelineDefinition);
    }

    /// Open a pipeline from a favourite. The definition opens beside the run list, which keeps
    /// the run-first screen oriented instead of jumping straight into a run.
    pub fn select_pipeline_from_favourite(&mut self, pipeline: &Pipeline) {
        self.select_pipeline(pipeline);
        self.reveal_pipeline_in_overview(pipeline);
        self.request_focus(FocusTarget::PipelineDefinition);
    }

    /// Clearing only the filters that exclude this pipeline keeps the rest of the overview's
    /// context intact, while guaranteeing the favourite's row is rendered for the focus handoff.
    fn reveal_pipeline_in_overview(&mut self, pipeline: &Pipeline) {
        if !self.pipeline_matches_query(pipeline) {
            self.pipeline_filter = TextEdit::default();
            self.search = TextEdit::default();
        }
        if !self.pipeline_matches_group_filters(pipeline) {
            self.pipeline_project = None;
            self.pipeline_folder = None;
        }
        if !self.pipeline_matches_facet_filters(pipeline) {
            // The pipeline is a favourite, so the favourites facet never hides it.
            self.pipeline_mine_only = false;
            self.pipeline_recent_only = false;
        }
        if !self.pipeline_matches_status_filter(pipeline) {
            self.set_pipeline_status_filter(PipelineStatusFilter::All);
        }
        let mut path = String::new();
        for segment in normalize_pipeline_folder(&pipeline.folder)
            .split('/')
            .filter(|segment| !segment.is_empty())
        {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(segment);
            // The middle overview merges folder paths across projects under a `global|` key.
            self.set_pipeline_folder_collapsed(&format!("global|{path}"), false);
        }
    }

    pub fn select_pr(&mut self, pr: &PullRequest) {
        self.begin_navigation(false);
        self.clear_diff_context();
        self.pr_action_menu = None;
        self.pr_action = None;
        self.pr_reviewers_form = None;
        self.pr_row_menu = None;
        self.pr_cursor = Some(pr.key());
        self.reset_jira_interaction();
        self.pr_tab = PrTab::Overview;
        self.pr_commits = None;
        self.pr_updates = None;
        // Opening the detail is the moment the user has actually seen this revision.
        self.mark_pr_seen(pr);
        self.open_pr_detail(pr);
    }

    /// Open a PR from an explicit row activation (click or Return). List stepping uses
    /// [`Self::select_pr`] instead so arrow navigation never steals focus from the page filter.
    pub fn activate_pr(&mut self, pr: &PullRequest) {
        self.select_pr(pr);
        self.request_focus(
            if self.screen == Screen::Repositories && self.selected_pr.is_some() {
                FocusTarget::RepoPrDetail
            } else {
                FocusTarget::PrDetail
            },
        );
    }

    /// Show a PR through the normal detail path (policy/Jira caches and loading) without
    /// creating a navigation entry, so history restores can reuse it.
    fn open_pr_detail(&mut self, pr: &PullRequest) {
        let key = pr.key();
        let already_loading = self
            .pr_detail
            .as_ref()
            .is_some_and(|detail| detail.key == key && detail.loading);
        self.selected_pr = Some(key);
        if already_loading {
            return;
        }
        self.pr_description_open = true;
        self.jira_detail_open = true;
        self.load_policies(pr, false);
        self.load_jira_pr(pr, false);
        self.load_pr_comments(pr, false);
        self.prefetch_diff(pr);
    }

    /// Explicit refresh from the pull-request card: bypasses cached policy and Jira data.
    pub fn reload_pr(&mut self, pr: &PullRequest) {
        self.selected_pr = Some(pr.key());
        self.mark_pr_seen(pr);
        self.jira_detail_open = true;
        self.load_policies(pr, true);
        self.load_jira_pr(pr, true);
        self.load_pr_comments(pr, true);
        self.prefetch_diff(pr);
        if let Some(backend) = self.backend.clone() {
            let key = pr.key();
            let (org_url, project, repository, id) = (
                pr.org_url.clone(),
                pr.project.clone(),
                pr.repo.clone(),
                pr.id,
            );
            let shared = Arc::clone(&self.shared);
            thread::Builder::new()
                .name("devbridge-pr-refresh".into())
                .spawn(move || {
                    let result = backend
                        .pull_request(&org_url, &project, &repository, id)
                        .map_err(|err| err.message());
                    shared.post(Msg::PrRefreshed { key, result });
                })
                .ok();
        }
    }

    pub fn close_pr(&mut self) {
        self.clear_diff_context();
        self.confirm_reject = None;
        self.pr_action_menu = None;
        self.pr_action = None;
        self.pr_reviewers_form = None;
        self.pr_row_menu = None;
        self.reset_jira_interaction();
        self.merge_form = None;
        // Keep the list cursor on the PR that was open so closing returns to its row.
        if let Some(key) = self.selected_pr.take() {
            self.pr_cursor = Some(key);
        }
        self.selected_pr = None;
        self.pr_detail = None;
        self.pr_comments = None;
        self.pr_tab = PrTab::Overview;
        self.pr_commits = None;
        self.pr_updates = None;
        if self.screen == Screen::Repositories {
            self.request_focus(FocusTarget::RepoPrQueue);
        } else if self.screen == Screen::PullRequests {
            self.request_focus(FocusTarget::PrList);
        }
    }

    fn policy_cache_key(pr: &PullRequest) -> String {
        format!("policies|{}|{}|{}", pr.org_url, pr.project, pr.id)
    }

    fn cached_policy_cache(&self, pr: &PullRequest) -> Option<PolicyCache> {
        let cache_key = Self::policy_cache_key(pr);
        self.db
            .cache_get(&cache_key)
            .ok()
            .flatten()
            .and_then(|payload| {
                serde_json::from_str::<PolicyCache>(&payload)
                    .ok()
                    .or_else(|| {
                        serde_json::from_str::<Vec<Policy>>(&payload)
                            .ok()
                            .map(|policies| PolicyCache {
                                fetched_at: String::new(),
                                policies,
                            })
                    })
            })
    }

    fn load_policies(&mut self, pr: &PullRequest, force: bool) {
        let key = pr.key();
        let cache_key = Self::policy_cache_key(pr);
        let cached = self.cached_policy_cache(pr);
        let fresh = !force
            && cached
                .as_ref()
                .and_then(|cache| age_secs(&cache.fetched_at))
                .is_some_and(|age| age < POLICY_CACHE_TTL_SECS);
        let policies = cached.map(|cache| cache.policies).unwrap_or_default();
        if !policies.is_empty() {
            self.pr_checks.insert(key.clone(), policies.clone());
        }
        self.pr_detail = Some(PrDetail {
            key: key.clone(),
            policies,
            loading: !fresh,
            error: None,
        });
        if fresh {
            return;
        }
        let Some(backend) = self.backend.clone() else {
            if let Some(detail) = &mut self.pr_detail {
                detail.loading = false;
                detail.error = Some("No Azure DevOps provider is available.".into());
            }
            return;
        };
        let project_id = self.project_id(&pr.org_url, &pr.project);
        let pr = pr.clone();
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("devbridge-policies".into())
            .spawn(move || {
                let result = backend
                    .policies(&pr.org_url, &pr.project, &project_id, pr.id)
                    .map_err(|err| err.message());
                shared.post(Msg::Policies {
                    key: pr.key(),
                    cache_key,
                    result,
                    quiet: false,
                });
            })
            .ok();
    }

    /// Hydrate build checks for the first page of Dashboard pull requests. Runs from `poll`, never
    /// from render, and only touches the top [`DASHBOARD_PR_LIMIT`] rows. Fresh cached policies
    /// avoid network work; stale or missing entries reuse the existing policy request and cache.
    fn hydrate_dashboard_checks(&mut self, now: f64) -> bool {
        if self.screen != Screen::Dashboard {
            return false;
        }
        let targets: Vec<PullRequest> = self
            .dashboard_my_pull_requests()
            .into_iter()
            .take(DASHBOARD_PR_LIMIT)
            .cloned()
            .collect();
        let target_keys: HashSet<String> = targets.iter().map(PullRequest::key).collect();
        let before_len = self.dashboard_checks.len();
        self.dashboard_checks
            .retain(|key, _| target_keys.contains(key));
        let mut changed = self.dashboard_checks.len() != before_len;

        for pr in targets {
            let key = pr.key();
            if let Some(existing) = self.dashboard_checks.get(&key) {
                if existing.loading {
                    continue;
                }
                match existing.refresh_at {
                    Some(at) if now < at => continue,
                    None => continue,
                    Some(_) => {}
                }
            }

            // A PR detail request already loading for this row will report through `Msg::Policies`
            // and update both surfaces, so do not start a duplicate request.
            if let Some(detail) = self
                .pr_detail
                .as_ref()
                .filter(|detail| detail.key == key && detail.loading)
            {
                self.dashboard_checks.insert(
                    key,
                    DashboardChecks {
                        policies: detail.policies.clone(),
                        loading: true,
                        error: None,
                        refresh_at: None,
                    },
                );
                changed = true;
                continue;
            }

            let cached = self.cached_policy_cache(&pr);
            let cached_age = cached
                .as_ref()
                .and_then(|cache| age_secs(&cache.fetched_at));
            let fresh = cached_age.is_some_and(|age| age < POLICY_CACHE_TTL_SECS);
            let policies = cached.map(|cache| cache.policies).unwrap_or_default();
            if fresh {
                let remaining = (POLICY_CACHE_TTL_SECS - cached_age.unwrap_or(0)).max(1);
                self.dashboard_checks.insert(
                    key,
                    DashboardChecks {
                        policies,
                        loading: false,
                        error: None,
                        refresh_at: Some(now + remaining as f64),
                    },
                );
                changed = true;
                continue;
            }

            self.dashboard_checks.insert(
                key.clone(),
                DashboardChecks {
                    policies,
                    loading: true,
                    error: None,
                    refresh_at: None,
                },
            );
            changed = true;

            let Some(backend) = self.backend.clone() else {
                if let Some(checks) = self.dashboard_checks.get_mut(&key) {
                    checks.loading = false;
                    checks.error = Some("No Azure DevOps provider is available.".into());
                    checks.refresh_at = Some(now + DASHBOARD_CHECKS_ERROR_RETRY_SECS);
                }
                continue;
            };
            let project_id = self.project_id(&pr.org_url, &pr.project);
            let cache_key = Self::policy_cache_key(&pr);
            let shared = Arc::clone(&self.shared);
            let spawned = thread::Builder::new()
                .name("devbridge-dashboard-checks".into())
                .spawn(move || {
                    let result = backend
                        .policies(&pr.org_url, &pr.project, &project_id, pr.id)
                        .map_err(|err| err.message());
                    shared.post(Msg::Policies {
                        key: pr.key(),
                        cache_key,
                        result,
                        quiet: false,
                    });
                })
                .is_ok();
            if !spawned && let Some(checks) = self.dashboard_checks.get_mut(&key) {
                checks.loading = false;
                checks.error = Some("Could not start the build-check request.".into());
                checks.refresh_at = Some(now + DASHBOARD_CHECKS_ERROR_RETRY_SECS);
            }
        }
        changed
    }

    pub fn select_run(&mut self, run: &PipelineRun) {
        self.selected_pipeline = Some(format!(
            "{}|{}|{}",
            run.org_url, run.project, run.pipeline_id
        ));
        self.selected_pipeline_run = Some(run.key());
        self.pipeline_detail_open = true;
        let key = run.key();
        let cached = self
            .db
            .cache_get(&format!("run|{key}"))
            .ok()
            .flatten()
            .and_then(|payload| serde_json::from_str::<RunDetail>(&payload).ok());
        self.run_view = Some(RunView {
            key: key.clone(),
            detail: cached,
            loading: true,
            error: None,
            log: None,
        });
        self.next_run_refresh = None;
        self.confirm_cancel = None;
        self.auto_select_log();
        self.load_run(&key, run.org_url.clone(), run.project.clone(), run.id);
        self.request_focus(FocusTarget::RunDetail);
    }

    /// Leave the run detail. Background polling stops with it.
    pub fn close_run(&mut self) {
        self.run_view = None;
        self.next_run_refresh = None;
        self.request_focus(FocusTarget::PipelineList);
    }

    pub fn reload_run(&mut self) {
        self.next_run_refresh = None;
        let Some(view) = &self.run_view else { return };
        let key = view.key.clone();
        if let Some(parts) = split_key(&key) {
            let (org_url, project, id) = parts;
            if let Ok(id) = id.parse::<i64>() {
                if let Some(view) = &mut self.run_view {
                    view.loading = true;
                    view.error = None;
                }
                self.load_run(&key, org_url, project, id);
            }
        }
    }

    fn load_run(&mut self, key: &str, org_url: String, project: String, id: i64) {
        let Some(backend) = self.backend.clone() else {
            if let Some(view) = &mut self.run_view {
                view.loading = false;
                view.error = Some("No Azure DevOps provider is available.".into());
            }
            return;
        };
        let key = key.to_string();
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("devbridge-run-detail".into())
            .spawn(move || {
                let result = backend
                    .run_detail(&org_url, &project, id)
                    .map_err(|err| err.message());
                shared.post(Msg::RunDetail { key, result });
            })
            .ok();
    }

    pub fn load_log(&mut self, record: &crate::model::TimelineRecord) {
        self.select_log(record, false);
    }

    /// Recompute the local log filter after the search field changed. This only scans the
    /// already loaded, bounded log; it never starts a request.
    pub fn apply_run_log_filter(&mut self) {
        if let Some(log) = self.run_view.as_mut().and_then(|view| view.log.as_mut()) {
            log.refilter();
        }
    }

    /// Clear the run-log search. Returns whether a non-empty query was cleared.
    pub fn clear_run_log_query(&mut self) -> bool {
        let Some(log) = self.run_view.as_mut().and_then(|view| view.log.as_mut()) else {
            return false;
        };
        if log.query.text.is_empty() {
            return false;
        }
        log.query = TextEdit::default();
        log.refilter();
        true
    }

    fn select_log(&mut self, record: &crate::model::TimelineRecord, auto_selected: bool) {
        let Some(log_id) = record.log_id else { return };
        let Some(view) = &self.run_view else { return };
        let Some(detail) = &view.detail else { return };
        if view
            .log
            .as_ref()
            .is_some_and(|log| log.record == record.id && log.loading)
        {
            // Clicking the log that is already loading takes ownership away from the automatic
            // selection without starting a duplicate request.
            if let Some(view) = &mut self.run_view
                && let Some(log) = &mut view.log
            {
                log.auto_selected = auto_selected;
            }
            return;
        }
        let (org_url, project, build_id) = (
            detail.run.org_url.clone(),
            detail.run.project.clone(),
            detail.run.id,
        );
        let cache_key = format!("runlog|{org_url}|{project}|{build_id}|{log_id}");
        let cached = self
            .db
            .cache_get(&cache_key)
            .ok()
            .flatten()
            .and_then(|payload| serde_json::from_str::<RunLogCache>(&payload).ok());
        let fresh = cached
            .as_ref()
            .and_then(|cache| age_secs(&cache.fetched_at))
            .is_some_and(|age| age < 600);
        if let Some(view) = &mut self.run_view {
            view.log = Some(RunLog::new(
                record.id.clone(),
                cached.map(|cache| cache.lines).unwrap_or_default(),
                !fresh,
                None,
                auto_selected,
            ));
        }
        if fresh {
            return;
        }
        let Some(backend) = self.backend.clone() else {
            return;
        };
        let shared = Arc::clone(&self.shared);
        let record_id = record.id.clone();
        let cache_key2 = cache_key.clone();
        thread::Builder::new()
            .name("devbridge-run-log".into())
            .spawn(move || {
                let result = backend
                    .run_log(&org_url, &project, build_id, log_id)
                    .map_err(|err| err.message());
                shared.post(Msg::RunLog {
                    record: record_id,
                    cache_key: cache_key2,
                    result,
                });
            })
            .ok();
    }

    /// Pick the failed record that best explains the run when the user has not chosen a log.
    fn auto_select_log(&mut self) {
        let Some(view) = &self.run_view else { return };
        if view.log.as_ref().is_some_and(|log| !log.auto_selected) {
            return;
        }
        let Some(detail) = &view.detail else { return };
        let Some(record) = choose_auto_log(detail) else {
            return;
        };
        if view.log.as_ref().is_some_and(|log| log.record == record.id) {
            return;
        }
        let record = record.clone();
        self.select_log(&record, true);
    }

    pub fn begin_trigger(&mut self, pipeline: &Pipeline) {
        self.open_trigger(pipeline, None);
    }

    /// Prepare the trigger dialog from an existing run. This only reads local state; the actual
    /// queue request still goes through [`State::submit_trigger`] when the user confirms.
    pub fn rerun_run(&mut self, run: &PipelineRun) {
        let pipeline = self
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.pipelines.iter())
            .find(|pipeline| {
                pipeline.id == run.pipeline_id
                    && pipeline.project == run.project
                    && pipeline.org_url == run.org_url
            })
            .cloned();
        let Some(pipeline) = pipeline else {
            self.toast(
                format!(
                    "Could not find pipeline “{}” in {} to run again.",
                    run.pipeline_name, run.project
                ),
                true,
            );
            return;
        };
        self.open_trigger(&pipeline, Some(run));
    }

    fn open_trigger(&mut self, pipeline: &Pipeline, run: Option<&PipelineRun>) {
        let (branch, repository) = {
            let snapshot = self.snapshot(&pipeline.org_url, &pipeline.project);
            let latest = snapshot.and_then(|s| s.latest_run_for_pipeline(pipeline.id));
            let repository = run
                .map(|run| run.repo.trim())
                .filter(|repo| !repo.is_empty())
                .or_else(|| {
                    latest
                        .map(|run| run.repo.trim())
                        .filter(|repo| !repo.is_empty())
                })
                .unwrap_or_default()
                .to_string();
            let branch = run
                .map(|run| run.source_branch.trim())
                .filter(|branch| !branch.is_empty())
                .or_else(|| {
                    latest
                        .map(|run| run.source_branch.trim())
                        .filter(|branch| !branch.is_empty())
                })
                .map(str::to_string)
                .or_else(|| {
                    snapshot
                        .and_then(|s| s.repos.iter().find(|repo| repo.name == repository))
                        .map(|repo| repo.default_branch.clone())
                        .filter(|branch| !branch.is_empty())
                })
                .unwrap_or_else(|| "main".into());
            (branch, repository)
        };
        self.trigger = Some(TriggerForm {
            org_url: pipeline.org_url.clone(),
            org_name: pipeline.org_name.clone(),
            project: pipeline.project.clone(),
            pipeline_id: pipeline.id,
            pipeline_name: pipeline.name.clone(),
            repo: repository.clone(),
            branch: TextEdit::new(branch),
            parameters: TextEdit::default(),
            parameter_fields: Vec::new(),
            parameters_loading: true,
            parameters_error: None,
            ..TriggerForm::default()
        });
        self.clear_pending_focus();
        self.load_pipeline_parameters(pipeline);
        if !repository.is_empty() {
            self.load_repo_branches(&pipeline.org_url, &pipeline.project, &repository);
        }
    }

    /// Fetch the pipeline YAML so the run dialog can show declared runtime parameters. The
    /// request is read-only and runs off the UI thread like every other REST read.
    fn load_pipeline_parameters(&mut self, pipeline: &Pipeline) {
        let Some(backend) = self.backend.clone() else {
            if let Some(form) = &mut self.trigger {
                form.parameters_loading = false;
                form.parameters_error = Some("No Azure DevOps provider is available.".into());
            }
            return;
        };
        let (org_url, project, pipeline_id) = (
            pipeline.org_url.clone(),
            pipeline.project.clone(),
            pipeline.id,
        );
        let shared = Arc::clone(&self.shared);
        let (msg_org, msg_project) = (org_url.clone(), project.clone());
        let spawn = thread::Builder::new()
            .name("devbridge-pipeline-parameters".into())
            .spawn(move || {
                let result = backend
                    .pipeline_yaml(&org_url, &project, pipeline_id)
                    .map_err(|err| err.message());
                shared.post(Msg::PipelineParameters {
                    org_url: msg_org,
                    project: msg_project,
                    pipeline_id,
                    result,
                });
            });
        if spawn.is_err()
            && let Some(form) = &mut self.trigger
        {
            form.parameters_loading = false;
            form.parameters_error = Some("Could not start the parameter reader.".into());
        }
    }

    /// The cached branch list for a repository, if it has been loaded yet.
    pub fn branch_state(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
    ) -> Option<&BranchState> {
        self.repo_branches
            .get(&branch_key(org_url, project, repository))
    }

    /// Cached branch suggestions for the pipeline branch picker. The branch already in the form
    /// is listed first when it matches, then the rest of the repository's cached branches.
    pub fn branch_suggestions(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        query: &str,
    ) -> Vec<String> {
        let current = self
            .trigger
            .as_ref()
            .map(|form| form.branch.text.as_str())
            .unwrap_or_default();
        self.branch_suggestions_for(org_url, project, repository, query, current)
    }

    /// Cached branch suggestions for any branch field. The branch being typed is listed first
    /// when it matches, then the repository's cached branches filtered by `query`.
    pub fn branch_suggestions_for(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        query: &str,
        current: &str,
    ) -> Vec<String> {
        const LIMIT: usize = 12;
        let Some(state) = self
            .repo_branches
            .get(&branch_key(org_url, project, repository))
        else {
            return Vec::new();
        };
        let query = query.trim().to_ascii_lowercase();
        let current = current.trim();
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for branch in std::iter::once(current)
            .filter(|branch| !branch.is_empty())
            .chain(state.branches.iter().map(String::as_str))
        {
            if out.len() >= LIMIT {
                break;
            }
            let lower = branch.to_ascii_lowercase();
            if !lower.contains(&query) || !seen.insert(lower) {
                continue;
            }
            out.push(branch.to_string());
        }
        out
    }

    pub fn submit_trigger(&mut self) {
        let Some(form) = &mut self.trigger else {
            return;
        };
        if form.running {
            return;
        }
        let mut params: Vec<(String, String)> = Vec::new();
        for field in &form.parameter_fields {
            let value = field.value.text.trim();
            if !value.is_empty() {
                params.push((field.definition.name.clone(), value.to_string()));
            }
        }
        for line in form.parameters.text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((name, value)) = line.split_once('=') else {
                form.error = Some(format!("Runtime parameters need name=value: `{line}`"));
                return;
            };
            let name = name.trim();
            if name.is_empty() {
                form.error = Some(format!("Runtime parameters need a name: `{line}`"));
                return;
            }
            if !params.iter().any(|(existing, _)| existing == name) {
                params.push((name.to_string(), value.trim().to_string()));
            }
        }
        let branch = form.branch.text.trim().to_string();
        if branch.is_empty() {
            form.error = Some("Choose a branch.".into());
            return;
        }
        let Some(backend) = self.backend.clone() else {
            form.error = Some("No Azure DevOps provider is available.".into());
            return;
        };
        form.running = true;
        form.error = None;
        let org_url = form.org_url.clone();
        let project = form.project.clone();
        let pipeline_id = form.pipeline_id;
        let parameters = params
            .into_iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join(" ");
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("devbridge-trigger".into())
            .spawn(move || {
                let result = backend
                    .trigger(&org_url, &project, pipeline_id, &branch, &parameters)
                    .map_err(|err| err.message());
                shared.post(Msg::RunQueued { result });
            })
            .ok();
    }

    pub fn close_trigger(&mut self) {
        self.trigger = None;
    }

    pub fn request_remove_org(&mut self, org: &Org) {
        self.confirm_remove_org = Some(org.clone());
    }

    pub fn confirm_remove_organization(&mut self) {
        if let Some(org) = self.confirm_remove_org.take() {
            self.remove_org(&org.url);
            self.close_org_form();
        }
    }

    pub fn request_cancel(&mut self, run: &PipelineRun) {
        self.confirm_cancel = Some(run.clone());
        self.clear_pending_focus();
    }

    pub fn confirm_cancel_run(&mut self) {
        let Some(run) = self.confirm_cancel.take() else {
            return;
        };
        let Some(backend) = self.backend.clone() else {
            self.toast("No Azure DevOps provider is available.", true);
            return;
        };
        let key = run.key();
        let (org_url, project, id) = (run.org_url, run.project, run.id);
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("devbridge-cancel".into())
            .spawn(move || {
                let result = backend
                    .cancel_run(&org_url, &project, id)
                    .map_err(|err| err.message());
                shared.post(Msg::Cancelled { key, result });
            })
            .ok();
        self.toast("Cancelling run…", false);
    }

    /// Returns true when the state changed.
    pub fn apply(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Environment { seq, method, env } => {
                if seq != self.env_probe_seq || method != self.auth_method {
                    // A stale CLI probe must not overwrite a PAT onboarding view (or vice versa).
                    return false;
                }
                self.env = env;
                self.env_loading = false;
                self.env_checked = true;
                self.env_checked_at = Some(now_iso());
                if self.sync.last_synced.is_none() {
                    self.sync.last_synced = self.db.pref("last_sync").ok().flatten();
                }
                self.pat_saved = crate::az_rest::AuthConfig::shared().has_pat();
                self.backend = Backend::detect();
                self.load_jira_for_visible_prs();
                if self.screen == Screen::Setup && self.setup_step == SetupStep::Organization {
                    self.prefill_org_input();
                }
                if self.screen != Screen::Setup
                    && self.ready()
                    && !self.selected.is_empty()
                    && self.next_auto_refresh.is_none()
                {
                    self.next_auto_refresh = Some(0.0);
                }
                true
            }
            Msg::PatSaved { status, user } => {
                self.pat_busy = false;
                self.pat_saved = crate::az_rest::AuthConfig::shared().has_pat();
                match status {
                    Ok(message) => {
                        self.pat = TextEdit::default();
                        self.pat_status = Some((true, message));
                        if let Some(user) = user {
                            self.env.user = Some(user);
                        } else if self.auth_method == AuthMethod::Pat {
                            self.env.user = None;
                        }
                        self.env.installed = true;
                        self.env.logged_in = true;
                        self.env.error = None;
                        self.recheck_environment();
                    }
                    Err(error) => {
                        self.pat_status = Some((false, error.clone()));
                        self.env.error = Some(error);
                        if self.auth_method == AuthMethod::Pat {
                            self.env.logged_in = false;
                        }
                    }
                }
                true
            }
            Msg::PatCleared(result) => {
                self.pat_busy = false;
                match result {
                    Ok(()) => {
                        self.pat_saved = false;
                        self.pat = TextEdit::default();
                        self.pat_status = Some((true, "Personal access token removed.".into()));
                        if self.auth_method == AuthMethod::Pat {
                            self.env.logged_in = false;
                            self.env.error = None;
                        }
                    }
                    Err(error) => self.pat_status = Some((false, error)),
                }
                true
            }
            Msg::ProjectsForOrg { org, result } => {
                self.org_form.loading = false;
                match result {
                    Ok(projects) => {
                        self.org_form.error = None;
                        self.org_form.chosen = self
                            .projects
                            .iter()
                            .filter(|p| p.org_url == org.url && p.selected)
                            .map(|p| p.name.clone())
                            .collect();
                        if self.org_form.chosen.is_empty()
                            && let Some(default) = &self.env.default_project
                            && projects.iter().any(|p| &p.name == default)
                        {
                            self.org_form.chosen.insert(default.clone());
                        }
                        self.org_form.filter = TextEdit::default();
                        self.org_form.projects = projects;
                        self.org_form.org = Some(org);
                    }
                    Err(err) => {
                        self.org_form.error = Some(err);
                        self.org_form.projects.clear();
                        self.org_form.org = None;
                    }
                }
                true
            }
            Msg::SetupRepos { seq, org, result } => {
                if seq != self.setup_repos_seq {
                    return false;
                }
                self.setup_repos_loading = false;
                if self
                    .org_form
                    .org
                    .as_ref()
                    .is_none_or(|form| form.url != org.url)
                {
                    return false;
                }
                match result {
                    Ok(groups) => {
                        self.setup_repos_error = None;
                        self.setup_repos = groups
                            .into_iter()
                            .map(|(project, repos)| {
                                let chosen = repos.iter().map(|repo| repo.name.clone()).collect();
                                SetupRepoGroup {
                                    project,
                                    repos,
                                    chosen,
                                }
                            })
                            .collect();
                    }
                    Err(error) => {
                        self.setup_repos_error = Some(error);
                        self.setup_repos.clear();
                    }
                }
                true
            }
            Msg::Snapshot(snapshot) => {
                let snapshot = *snapshot;
                let key = Snapshot::key(&snapshot.org_url, &snapshot.project);
                let mut snapshot = snapshot;
                if snapshot.errors.iter().any(|error| {
                    error.contains("not signed in")
                        || error.contains("az login")
                        || error.contains("AADSTS")
                        || error.contains("personal access token")
                }) {
                    self.env.logged_in = false;
                    self.env.error = snapshot.errors.first().cloned();
                }
                if let Some(old) = self.snapshots.get(&key) {
                    if snapshot.repos.is_empty()
                        && !old.repos.is_empty()
                        && !snapshot.errors.is_empty()
                    {
                        snapshot.repos = old.repos.clone();
                    }
                    if snapshot.prs_open.is_empty()
                        && !old.prs_open.is_empty()
                        && !snapshot.errors.is_empty()
                    {
                        snapshot.prs_open = old.prs_open.clone();
                    }
                    if snapshot.prs_merged.is_empty()
                        && !old.prs_merged.is_empty()
                        && !snapshot.errors.is_empty()
                    {
                        snapshot.prs_merged = old.prs_merged.clone();
                    }
                    if snapshot.pipelines.is_empty()
                        && !old.pipelines.is_empty()
                        && !snapshot.errors.is_empty()
                    {
                        snapshot.pipelines = old.pipelines.clone();
                    }
                    if snapshot.runs.is_empty()
                        && !old.runs.is_empty()
                        && !snapshot.errors.is_empty()
                    {
                        snapshot.runs = old.runs.clone();
                    }
                }
                let _ = self.db.save_snapshot(&snapshot);
                if let Some(first) = snapshot.errors.first() {
                    self.sync.error = Some(first.clone());
                }
                self.snapshots.insert(key, snapshot);
                self.sync.in_flight = self.sync.in_flight.saturating_sub(1);
                if self.sync.in_flight == 0 {
                    self.sync.last_synced = Some(now_iso());
                    let _ = self.db.set_pref("last_sync", &now_iso());
                    self.sync.started_at = None;
                    self.sync.error = self
                        .snapshots
                        .values()
                        .filter(|snapshot| {
                            self.selected
                                .contains(&format!("{}|{}", snapshot.org_url, snapshot.project))
                        })
                        .flat_map(|snapshot| snapshot.errors.first().cloned())
                        .next();
                    self.load_jira_for_visible_prs();
                }
                true
            }
            Msg::RunsRefreshed { key, result } => {
                self.running_runs_in_flight.remove(&key);
                if let Ok(mut runs) = result
                    && let Some(snapshot) = self.snapshots.get_mut(&key)
                {
                    runs.sort_by(|a, b| b.queue_time.cmp(&a.queue_time));
                    snapshot.runs = runs;
                    let _ = self.db.save_snapshot(snapshot);
                }
                true
            }
            Msg::RunQueued { result, .. } => {
                if self.trigger.is_none() {
                    return false;
                }
                let (pipeline_name, running) = {
                    let form = self.trigger.as_ref().expect("checked above");
                    (form.pipeline_name.clone(), form.running)
                };
                if !running {
                    return false;
                }
                match result {
                    Ok(run) => {
                        self.toast(
                            format!("#{} queued for {pipeline_name}", run.build_number),
                            false,
                        );
                        self.trigger = None;
                        let snap_key = Snapshot::key(&run.org_url, &run.project);
                        if let Some(snapshot) = self.snapshots.get_mut(&snap_key) {
                            snapshot.runs.retain(|r| r.id != run.id);
                            snapshot.runs.insert(0, run.clone());
                        }
                        self.select_run(&run);
                        self.refresh_project(&run.org_url, &run.project);
                    }
                    Err(err) => {
                        if let Some(form) = &mut self.trigger {
                            form.running = false;
                            form.error = Some(err);
                        }
                    }
                }
                true
            }
            Msg::PipelineParameters {
                org_url,
                project,
                pipeline_id,
                result,
            } => {
                let Some(form) = &mut self.trigger else {
                    return false;
                };
                if form.org_url != org_url
                    || form.project != project
                    || form.pipeline_id != pipeline_id
                {
                    return false;
                }
                form.parameters_loading = false;
                match result {
                    Ok(yaml) => {
                        form.parameter_fields = parse_pipeline_parameters(&yaml)
                            .into_iter()
                            .map(TriggerParameter::new)
                            .collect();
                        form.parameters_error = None;
                    }
                    Err(error) => form.parameters_error = Some(error),
                }
                true
            }
            Msg::Cancelled { key, result } => {
                match result {
                    Ok(()) => {
                        self.toast("Cancellation requested", false);
                        if let Some((org_url, project, id)) = split_key(&key)
                            && let Ok(id) = id.parse::<i64>()
                        {
                            for snapshot in self.snapshots.values_mut() {
                                if snapshot.org_url == org_url
                                    && snapshot.project == project
                                    && let Some(run) = snapshot.runs.iter_mut().find(|r| r.id == id)
                                {
                                    run.status = "cancelling".into();
                                }
                            }
                            self.refresh_project(&org_url, &project);
                        }
                        self.reload_run();
                    }
                    Err(err) => self.toast(err, true),
                }
                true
            }
            Msg::RunDetail { key, result } => {
                let current = self.run_view.as_ref().is_some_and(|v| v.key == key);
                match result {
                    Ok(detail) => {
                        let active = detail.run.running();
                        if let Ok(payload) = serde_json::to_string(&detail) {
                            let _ = self.db.cache_put(&format!("run|{key}"), &payload);
                        }
                        if current {
                            if let Some(view) = &mut self.run_view {
                                view.detail = Some(detail);
                                view.loading = false;
                                view.error = None;
                            }
                            // Only a successful reply arms the next poll; a completed run clears
                            // the deadline so the UI stops refreshing on its own.
                            self.next_run_refresh =
                                active.then_some(self.last_poll + RUN_REFRESH_SECS);
                            self.auto_select_log();
                        }
                    }
                    Err(err) => {
                        if current {
                            if let Some(view) = &mut self.run_view {
                                view.loading = false;
                                view.error = Some(err);
                            }
                            self.next_run_refresh = None;
                        }
                    }
                }
                true
            }
            Msg::RunLog {
                record,
                cache_key,
                result,
            } => {
                if let Ok(lines) = &result
                    && let Ok(payload) = serde_json::to_string(&RunLogCache {
                        fetched_at: now_iso(),
                        lines: lines.clone(),
                    })
                {
                    let _ = self.db.cache_put(&cache_key, &payload);
                }
                if let Some(view) = &mut self.run_view
                    && let Some(log) = &mut view.log
                    && log.record == record
                {
                    match result {
                        Ok(lines) => {
                            log.lines = lines;
                            log.loading = false;
                            log.error = None;
                            log.refilter();
                        }
                        Err(err) => {
                            log.loading = false;
                            log.error = Some(err);
                        }
                    }
                }
                true
            }
            Msg::Policies {
                key,
                cache_key,
                result,
                quiet,
            } => {
                self.running_checks_in_flight.remove(&key);
                if let Ok(policies) = &result
                    && let Ok(payload) = serde_json::to_string(&PolicyCache {
                        fetched_at: now_iso(),
                        policies: policies.clone(),
                    })
                {
                    let _ = self.db.cache_put(&cache_key, &payload);
                }
                if let Some(checks) = self.dashboard_checks.get_mut(&key) {
                    checks.loading = false;
                    match &result {
                        Ok(policies) => {
                            checks.policies = policies.clone();
                            checks.error = None;
                            checks.refresh_at = Some(self.last_poll + POLICY_CACHE_TTL_SECS as f64);
                        }
                        Err(err) => {
                            checks.error = Some(err.clone());
                            checks.refresh_at =
                                Some(self.last_poll + DASHBOARD_CHECKS_ERROR_RETRY_SECS);
                        }
                    }
                }
                if let Ok(policies) = &result {
                    self.pr_checks.insert(key.clone(), policies.clone());
                }
                if let Some(detail) = &mut self.pr_detail
                    && detail.key == key
                {
                    detail.loading = false;
                    match result {
                        Ok(policies) => {
                            detail.policies = policies;
                            detail.error = None;
                        }
                        Err(err) => {
                            if !quiet || detail.policies.is_empty() {
                                detail.error = Some(err);
                            }
                        }
                    }
                }
                true
            }
            Msg::PrInboxHistoryPage {
                scope,
                page,
                result,
            } => {
                if self.pr_inbox_history.scope != scope
                    || self.pr_inbox_history.page != page
                    || !self.pr_inbox_history.loading
                {
                    return false;
                }
                self.pr_inbox_history.loading = false;
                match result {
                    Ok(next) => {
                        self.pr_inbox_history.error = None;
                        self.pr_inbox_history.page = page + 1;
                        self.pr_inbox_history.capped = next.capped;
                        self.pr_inbox_history.exhausted = next.capped || !next.has_more;
                        for pr in next.rows {
                            if self.selected_project(&pr.org_url, &pr.project).is_none()
                                || !self.repo_allowed(&pr.org_url, &pr.project, &pr.repo)
                                || self.pr_is_cached(&pr)
                                || self
                                    .pr_inbox_history
                                    .rows
                                    .iter()
                                    .any(|row| row.key() == pr.key())
                            {
                                continue;
                            }
                            self.pr_inbox_history.rows.push(pr);
                        }
                    }
                    Err(error) => {
                        self.pr_inbox_history.error = Some(error);
                    }
                }
                true
            }
            Msg::PolicyRerun {
                key,
                evaluation_id,
                result,
            } => {
                self.policy_rerun_busy.remove(&evaluation_id);
                match result {
                    Ok(()) => {
                        self.policy_rerun_errors.remove(&evaluation_id);
                        self.policy_rerun_refresh_pending = true;
                        self.toast("Policy re-run requested", false);
                    }
                    Err(err) => {
                        self.policy_rerun_errors.insert(evaluation_id, err.clone());
                        self.toast(format!("Could not re-run policy: {err}"), true);
                    }
                }
                if self.policy_rerun_busy.is_empty() && self.policy_rerun_refresh_pending {
                    self.policy_rerun_refresh_pending = false;
                    if self
                        .pr_detail
                        .as_ref()
                        .is_some_and(|detail| detail.key == key)
                        && let Some(pr) = self.pr_by_key(&key)
                    {
                        self.load_policies(&pr, true);
                    }
                }
                true
            }
            Msg::DiffPrefetch {
                key,
                request,
                result,
            } => {
                let current = self
                    .diff_prefetch_in_flight
                    .get(&key)
                    .is_some_and(|(id, _)| *id == request);
                if !current {
                    return true;
                }
                match result {
                    Ok(files) => {
                        let Some(pr) = self
                            .diff_prefetch_in_flight
                            .get(&key)
                            .map(|(_, pr)| pr.clone())
                        else {
                            return true;
                        };
                        let viewed =
                            viewed_files_for(&self.db, &pr, &files.iteration, &files.files);
                        let plan = prefetch_candidates(&files.files, DIFF_PREFETCH_ATTEMPTS)
                            .into_iter()
                            .map(|change| change.path.clone())
                            .collect();
                        // A refresh for the same iteration keeps already converted diffs so the
                        // open viewer never blanks while the list round-trips.
                        let mut diffs = HashMap::new();
                        if let Some(old) = self.diff_prefetch_cache.get(&key)
                            && old.files.iteration.id == files.iteration.id
                        {
                            diffs = old.diffs.clone();
                        }
                        let cached = CachedDiffPrefetch {
                            pr,
                            fetched_at: Instant::now(),
                            files,
                            prefetch_plan: plan,
                            diffs,
                        };
                        let first = cached.first_readable();
                        if let Some(view) = self.diff_view.as_mut().filter(|view| view.key == key) {
                            view.iterations = cached.files.iterations.clone();
                            view.all_iteration = Some(cached.files.iteration.clone());
                            view.all_files = cached.files.files.clone();
                            if view.selected_update.is_none() {
                                let iteration_changed = view
                                    .iteration
                                    .as_ref()
                                    .is_some_and(|old| old.id != cached.files.iteration.id);
                                view.loading_files = false;
                                view.error = None;
                                view.iteration = Some(cached.files.iteration.clone());
                                view.files = cached.files.files.clone();
                                view.tree_revision = view.tree_revision.wrapping_add(1);
                                view.viewed = viewed;
                                let selection_missing =
                                    view.selected.as_deref().is_some_and(|selected| {
                                        !view.files.iter().any(|change| change.path == selected)
                                    });
                                if iteration_changed || selection_missing {
                                    view.selected = None;
                                    view.selected_line = None;
                                    view.file = None;
                                    view.file_error = None;
                                    view.file_loading = false;
                                    view.show_all_inline_threads = false;
                                    view.file_cache.clear();
                                    view.expanded_folders.clear();
                                    view.reset_file_content(FileSide::Source);
                                    view.source = None;
                                    view.list_mode = DiffListMode::Changed;
                                }
                                for (path, diff) in &cached.diffs {
                                    view.file_cache
                                        .entry(path.clone())
                                        .or_insert_with(|| diff.clone());
                                }
                                if view.selected.is_none() {
                                    if let Some((path, diff)) = first {
                                        view.reveal_path(&path);
                                        view.selected = Some(path);
                                        view.file = Some(diff);
                                        view.file_loading = false;
                                    }
                                } else if view.file.is_none()
                                    && !view.file_loading
                                    && let Some(diff) = view
                                        .selected
                                        .as_deref()
                                        .and_then(|path| cached.readable_diff(path))
                                {
                                    view.file = Some(diff);
                                }
                            }
                        }
                        self.store_prefetch(key.clone(), cached);
                        self.remember_prefetch_progress(&key);
                        self.apply_pending_diff_jump();
                        if self
                            .diff_view
                            .as_ref()
                            .is_some_and(|view| view.content_mode == DiffContentMode::File)
                        {
                            self.load_selected_diff_file_content();
                        }
                    }
                    Err(err) => {
                        if let Some(view) = self.diff_view.as_mut().filter(|view| view.key == key)
                            && view.loading_files
                        {
                            view.loading_files = false;
                            view.error = Some(err);
                        }
                    }
                }
                true
            }
            Msg::DiffPrefetchFile {
                key,
                request,
                path,
                result,
            } => {
                let current = self
                    .diff_prefetch_in_flight
                    .get(&key)
                    .is_some_and(|(id, _)| *id == request);
                if !current {
                    return true;
                }
                match result {
                    Ok(diff) => {
                        let diff = Arc::new(diff);
                        if let Some(cached) = self.diff_prefetch_cache.get_mut(&key) {
                            cached.diffs.insert(path.clone(), diff.clone());
                        }
                        let first = self
                            .diff_prefetch_cache
                            .get(&key)
                            .and_then(CachedDiffPrefetch::first_readable);
                        if let Some(view) = self.diff_view.as_mut().filter(|view| view.key == key) {
                            view.file_cache.insert(path.clone(), diff.clone());
                            if view.selected.as_deref() == Some(path.as_str()) {
                                view.file = Some(diff);
                                view.file_loading = false;
                                view.file_error = None;
                            } else if view.selected.is_none()
                                && let Some((first_path, first_diff)) = first
                                && first_path == path
                            {
                                view.reveal_path(&first_path);
                                view.selected = Some(first_path);
                                view.file = Some(first_diff);
                                view.file_loading = false;
                            }
                            view.sync_find();
                        }
                    }
                    Err(err) => {
                        if let Some(view) = self.diff_view.as_mut().filter(|view| view.key == key)
                            && view.selected.as_deref() == Some(path.as_str())
                            && view.file_loading
                        {
                            view.file_loading = false;
                            view.file_error = Some(err);
                            view.sync_find();
                        }
                    }
                }
                true
            }
            Msg::DiffUpdateFiles {
                key,
                request,
                update,
                result,
            } => {
                let Some((pr, iteration)) = self
                    .diff_view
                    .as_ref()
                    .filter(|view| {
                        view.key == key
                            && view.selected_update == Some(update)
                            && view.update_request == request
                    })
                    .map(|view| (view.pr.clone(), view.iteration.clone()))
                else {
                    return true;
                };
                let mut next_selection = None;
                match result {
                    Ok(files) => {
                        let viewed = iteration
                            .as_ref()
                            .map(|iteration| viewed_files_for(&self.db, &pr, iteration, &files))
                            .unwrap_or_default();
                        if let Some(view) = self.diff_view.as_mut().filter(|view| {
                            view.key == key
                                && view.selected_update == Some(update)
                                && view.update_request == request
                        }) {
                            view.files = files;
                            view.viewed = viewed;
                            view.loading_files = false;
                            view.update_loading = false;
                            view.update_error = None;
                            view.tree_revision = view.tree_revision.wrapping_add(1);
                            view.selected = None;
                            view.selected_line = None;
                            view.file = None;
                            view.file_loading = false;
                            view.file_error = None;
                            view.file_cache.clear();
                            view.file_contents.clear();
                            view.composer = None;
                            view.reset_file_content(FileSide::Source);
                            next_selection = view.files.first().map(|change| change.path.clone());
                        }
                    }
                    Err(error) => {
                        if let Some(view) = self.diff_view.as_mut().filter(|view| {
                            view.key == key
                                && view.selected_update == Some(update)
                                && view.update_request == request
                        }) {
                            view.files.clear();
                            view.viewed.clear();
                            view.loading_files = false;
                            view.update_loading = false;
                            view.update_error = Some(error);
                        }
                    }
                }
                if let Some(path) = next_selection {
                    self.select_diff_file(path);
                }
                true
            }
            Msg::DiffPrefetchDone { key, request } => {
                if !self
                    .diff_prefetch_in_flight
                    .get(&key)
                    .is_some_and(|(id, _)| *id == request)
                {
                    return true;
                }
                self.diff_prefetch_in_flight.remove(&key);
                // The worker stops after three readable diffs, so a file beyond that point can
                // still be waiting on a response that will never arrive. Fall back to the normal
                // lazy load for a selection that is still pending.
                let retry = self
                    .diff_view
                    .as_ref()
                    .filter(|view| view.key == key && view.file_loading)
                    .and_then(|view| view.selected.clone())
                    .filter(|path| {
                        self.diff_prefetch_cache.get(&key).is_some_and(|cached| {
                            cached
                                .prefetch_plan
                                .iter()
                                .any(|candidate| candidate == path)
                                && !cached.diffs.contains_key(path)
                        })
                    });
                if let Some(path) = retry {
                    if let Some(view) = self.diff_view.as_mut().filter(|view| view.key == key) {
                        view.file_loading = false;
                    }
                    self.select_diff_file(path);
                }
                true
            }
            Msg::DiffFile { key, path, result } => {
                if let Some(view) = &mut self.diff_view
                    && view.key == key
                {
                    match result {
                        Ok(diff) => {
                            let diff = Arc::new(diff);
                            view.file_cache.insert(path.clone(), diff.clone());
                            if view.selected.as_deref() == Some(path.as_str()) {
                                view.file_loading = false;
                                view.file = Some(diff);
                                view.file_error = None;
                                view.sync_find();
                            }
                        }
                        Err(err) => {
                            if view.selected.as_deref() == Some(path.as_str()) {
                                view.file_loading = false;
                                view.file = None;
                                view.file_error = Some(err);
                                view.sync_find();
                            }
                        }
                    }
                }
                true
            }
            Msg::DiffFileContent {
                key,
                path,
                side,
                result,
            } => {
                {
                    let Some(view) = self.diff_view.as_mut().filter(|view| view.key == key) else {
                        return false;
                    };
                    if view
                        .selected_change()
                        .is_none_or(|change| change.display_path() != path)
                    {
                        return false;
                    }
                    if view.file_content_loading == Some(side) {
                        view.file_content_loading = None;
                    }
                    if view.file_content_queued == Some(side) {
                        view.file_content_queued = None;
                    }
                    match result {
                        Ok(content) => {
                            view.file_contents.insert(side, Arc::new(content));
                            if view
                                .file_content_error
                                .as_ref()
                                .is_some_and(|(failed, _)| *failed == side)
                            {
                                view.file_content_error = None;
                            }
                        }
                        Err(err) => view.file_content_error = Some((side, err)),
                    }
                    view.sync_find();
                }
                // A split view queued its other side behind this bounded read.
                self.load_selected_diff_file_content();
                true
            }
            Msg::DiffSourceTree {
                key,
                generation,
                dir,
                result,
            } => {
                {
                    let Some(view) = self.diff_view.as_mut().filter(|view| view.key == key) else {
                        return false;
                    };
                    let Some(source) = view.source.as_mut() else {
                        return false;
                    };
                    if source.generation != generation {
                        return false;
                    }
                    match result {
                        Ok(page) => source.apply_tree_page(&dir, page),
                        Err(error) => source.apply_tree_error(&dir, error),
                    }
                }
                // A reply may have revealed the next folders in the progressive default view.
                self.auto_expand_diff_source();
                true
            }
            Msg::DiffSourceFile {
                key,
                generation,
                path,
                result,
            } => {
                let Some(view) = self.diff_view.as_mut().filter(|view| view.key == key) else {
                    return false;
                };
                let Some(source) = view.source.as_mut() else {
                    return false;
                };
                if source.generation != generation {
                    return false;
                }
                source.apply_file_result(&path, result);
                true
            }
            Msg::PrCommits {
                key,
                request,
                result,
            } => {
                let Some(state) = self
                    .pr_commits
                    .as_mut()
                    .filter(|state| state.key == key && state.request == request)
                else {
                    return true;
                };
                state.loading = false;
                match result {
                    Ok(commits) => {
                        state.commits = commits;
                        state.loaded = true;
                        state.error = None;
                    }
                    Err(error) => state.error = Some(error),
                }
                true
            }
            Msg::PrIterations {
                key,
                request,
                result,
            } => {
                let Some(state) = self
                    .pr_updates
                    .as_mut()
                    .filter(|state| state.key == key && state.request == request)
                else {
                    return true;
                };
                state.loading = false;
                match result {
                    Ok(mut iterations) => {
                        if iterations.len() > 200 {
                            iterations.drain(0..iterations.len() - 200);
                        }
                        state.iterations = iterations;
                        state.loaded = true;
                        state.error = None;
                    }
                    Err(error) => state.error = Some(error),
                }
                true
            }
            Msg::PrCreated { request, result } => {
                let Some(form) = self
                    .pr_create
                    .as_ref()
                    .filter(|form| form.request == request)
                else {
                    return true;
                };
                let repo = form.repo.clone();
                match result {
                    Ok(pr) => {
                        self.pr_create = None;
                        self.store_updated_pr(pr.clone());
                        self.screen = Screen::Repositories;
                        if self.selected_repo.as_deref() != Some(repo.key().as_str()) {
                            self.selected_repo = Some(repo.key());
                        }
                        self.show_repo_pull_requests();
                        if !self.repo_pr_filter.includes(false) {
                            self.repo_pr_filter = RepoPrFilter::All;
                        }
                        self.open_repo_pr(&pr);
                        self.toast(format!("Pull request #{} created", pr.id), false);
                    }
                    Err(error) => {
                        if let Some(form) = self.pr_create.as_mut() {
                            form.busy = false;
                            form.error = Some(error);
                        }
                    }
                }
                true
            }
            Msg::PrCreateReviewerLookup { request, result } => {
                let Some(form) = self
                    .pr_create
                    .as_mut()
                    .filter(|form| form.reviewer_lookup_request == request)
                else {
                    return true;
                };
                form.reviewer_lookup_busy = false;
                match result {
                    Ok(mut identities) => {
                        identities.truncate(PR_CREATE_REVIEWER_RESULT_LIMIT);
                        form.reviewer_results = identities;
                        form.reviewer_lookup_error = None;
                    }
                    Err(error) => {
                        form.reviewer_results.clear();
                        form.reviewer_lookup_error = Some(error);
                    }
                }
                true
            }
            Msg::PrCreateTemplate {
                request,
                path,
                result,
            } => {
                let Some(form) = self
                    .pr_create
                    .as_mut()
                    .filter(|form| form.template_request == request && !form.busy)
                else {
                    return true;
                };
                // A template never replaces typed text, and a failed read stays silent: creation
                // must work exactly as before on a repository without a template.
                if form.description_touched || !form.description.text.trim().is_empty() {
                    return true;
                }
                if let Ok(Some(text)) = result {
                    form.description = TextEdit::new(text);
                    form.template_hint = path;
                }
                true
            }
            Msg::PrActionDone {
                key,
                request,
                outcome,
                result,
            } => {
                let Some(action) = self
                    .pr_action
                    .as_ref()
                    .filter(|action| action.pr.key() == key && action.request == request)
                else {
                    return true;
                };
                let kind = action.kind.clone();
                match result {
                    Ok(mut pr) => {
                        self.pr_action = None;
                        match (&kind, outcome) {
                            (
                                PrActionKind::AutoComplete {
                                    strategy,
                                    delete_source_branch,
                                },
                                PrActionOutcome::AutoCompleteSet,
                            ) if pr.auto_complete.is_none() => {
                                pr.auto_complete = Some(PrAutoComplete {
                                    set_by: "You".into(),
                                    merge_strategy: strategy.api_value().into(),
                                    delete_source_branch: *delete_source_branch,
                                });
                            }
                            (_, PrActionOutcome::AutoCompleteCancelled) => {
                                pr.auto_complete = None;
                            }
                            _ => {}
                        }
                        self.store_updated_pr(pr.clone());
                        self.toast(outcome.toast(), false);
                        self.refresh_project(&pr.org_url, &pr.project);
                    }
                    Err(error) => {
                        if let Some(action) = self.pr_action.as_mut() {
                            action.busy = false;
                            action.error = Some(error);
                        }
                    }
                }
                true
            }
            Msg::ReviewerLookup {
                key,
                request,
                result,
            } => {
                let Some(form) = self
                    .pr_reviewers_form
                    .as_mut()
                    .filter(|form| form.pr.key() == key && form.lookup_request == request)
                else {
                    return true;
                };
                form.lookup_busy = false;
                match result {
                    Ok(identities) => {
                        form.results = identities;
                        form.lookup_error = None;
                    }
                    Err(error) => form.lookup_error = Some(error),
                }
                true
            }
            Msg::ReviewerChanged {
                key,
                request,
                change,
                result,
            } => {
                let Some(form) = self
                    .pr_reviewers_form
                    .as_mut()
                    .filter(|form| form.pr.key() == key && form.change_request == request)
                else {
                    return true;
                };
                form.action_busy = None;
                form.pending_remove = None;
                match result {
                    Ok(()) => {
                        let message = match change {
                            ReviewerChange::Added(identity) => {
                                let exists = form.pr.reviewers.iter().any(|reviewer| {
                                    reviewer.id == identity.id
                                        || (!reviewer.unique_name.is_empty()
                                            && reviewer
                                                .unique_name
                                                .eq_ignore_ascii_case(&identity.unique_name))
                                });
                                if !exists {
                                    form.pr.reviewers.push(Reviewer {
                                        id: identity.id,
                                        name: identity.display_name,
                                        unique_name: identity.unique_name,
                                        vote: 0,
                                        required: false,
                                    });
                                }
                                "Reviewer added"
                            }
                            ReviewerChange::Removed { id, unique_name } => {
                                form.pr.reviewers.retain(|reviewer| {
                                    reviewer.id != id
                                        && (unique_name.is_empty()
                                            || !reviewer
                                                .unique_name
                                                .eq_ignore_ascii_case(&unique_name))
                                });
                                "Reviewer removed"
                            }
                        };
                        form.pr
                            .reviewers
                            .sort_by(|a, b| b.vote.cmp(&a.vote).then_with(|| a.name.cmp(&b.name)));
                        form.action_error = None;
                        form.query = TextEdit::default();
                        form.results.clear();
                        let updated = form.pr.clone();
                        self.store_updated_pr(updated.clone());
                        self.toast(message, false);
                        self.refresh_project(&updated.org_url, &updated.project);
                    }
                    Err(error) => form.action_error = Some(error),
                }
                true
            }
            Msg::JiraLinkSearch {
                key,
                request,
                query,
                result,
            } => {
                if self.jira_link.pr_key != key
                    || self.jira_link.search_request != request
                    || self.jira_link.query.text.trim() != query
                {
                    return true;
                }
                self.jira_link.loading = false;
                match result {
                    Ok(mut issues) => {
                        issues.truncate(JIRA_LINK_RESULT_LIMIT);
                        self.jira_link.results = issues;
                        self.jira_link.error = None;
                    }
                    Err(error) => self.jira_link.error = Some(error),
                }
                true
            }
            Msg::JiraTitleSaved {
                key,
                request,
                action,
                result,
            } => {
                match *action {
                    JiraTitleAction::Linked { issue, keys } => {
                        if self.jira_link.pr_key != key || self.jira_link.title_request != request {
                            return true;
                        }
                        match *result {
                            Ok(pr) => {
                                let issue_key = issue.key.clone();
                                let updated_title = pr.title.clone();
                                self.jira_links.insert(key, keys);
                                self.persist_jira_links();
                                self.jira_issues.insert(issue_key.clone(), *issue);
                                // Keep the query and results so a second issue can be linked
                                // from the same search instead of repeating it.
                                self.jira_link.busy = false;
                                self.jira_link.busy_key = None;
                                self.jira_link.loading = false;
                                self.jira_link.error = None;
                                self.jira_link_search_due = None;
                                self.jira_issue_menu = None;
                                self.jira_unlink_error = None;
                                self.jira_link_notice =
                                    Some(format!("Linked {issue_key}. PR title: {updated_title}"));
                                self.store_updated_pr(pr);
                                self.toast(format!("Linked {issue_key}"), false);
                            }
                            Err(error) => {
                                self.jira_link.busy = false;
                                self.jira_link.busy_key = None;
                                self.jira_link.error = Some(error);
                            }
                        }
                    }
                    JiraTitleAction::Unlinked {
                        key: issue_key,
                        keys,
                    } => {
                        if self.jira_unlink_busy.as_deref() != Some(issue_key.as_str())
                            || self.jira_unlink_request != request
                        {
                            return true;
                        }
                        match *result {
                            Ok(pr) => {
                                let updated_title = pr.title.clone();
                                self.jira_links.insert(key, keys);
                                self.persist_jira_links();
                                self.jira_unlink_busy = None;
                                self.jira_unlink_error = None;
                                self.jira_issue_menu = None;
                                self.jira_link_notice = Some(format!(
                                    "Unlinked {issue_key}. PR title: {updated_title}"
                                ));
                                self.store_updated_pr(pr);
                                self.toast(format!("Unlinked {issue_key}"), false);
                            }
                            Err(error) => {
                                self.jira_unlink_busy = None;
                                self.jira_unlink_error = Some(error);
                            }
                        }
                    }
                }
                true
            }
            Msg::JiraCreated {
                key,
                request,
                issue,
                user,
                links,
                result,
            } => {
                let current = self
                    .jira_create
                    .as_ref()
                    .is_some_and(|form| form.pr_key == key && form.request == request);
                if !current {
                    return true;
                }
                match issue {
                    Some(issue) => {
                        let issue_key = issue.key.clone();
                        self.jira_links.insert(key, links);
                        self.persist_jira_links();
                        self.jira_issues.insert(issue_key.clone(), *issue);
                        if let Some(user) = user {
                            self.jira_user = Some(*user);
                        }
                        self.jira_link.query = TextEdit::default();
                        self.jira_link.results.clear();
                        self.jira_link.error = None;
                        self.jira_link.loading = false;
                        self.jira_issue_menu = None;
                        self.jira_create = None;
                        match *result {
                            Ok(pr) => {
                                self.jira_unlink_error = None;
                                self.jira_link_notice = Some(format!(
                                    "Created {issue_key} and updated the pull-request title."
                                ));
                                self.store_updated_pr(pr);
                                self.toast(format!("Created and linked {issue_key}"), false);
                            }
                            Err(error) => {
                                self.jira_unlink_error = Some(error);
                                self.jira_link_notice = Some(format!(
                                    "Created {issue_key} and saved the link. The pull-request title could not be updated."
                                ));
                                self.toast(format!("Created {issue_key}"), false);
                            }
                        }
                    }
                    None => {
                        let error = match *result {
                            Ok(_) => "Jira did not return the new issue.".to_string(),
                            Err(error) => error,
                        };
                        self.fail_jira_create(error);
                    }
                }
                true
            }
            Msg::JiraCreateMetadata {
                project,
                request,
                result,
            } => {
                let current = self.jira_create.as_ref().is_some_and(|form| {
                    form.project.eq_ignore_ascii_case(&project) && form.metadata_request == request
                });
                if !current {
                    return true;
                }
                match result {
                    Ok(metadata) => {
                        let cache_key = self.jira_project_metadata_key(&project);
                        if let Some(form) = self.jira_create.as_mut() {
                            form.components = metadata.components.clone();
                            form.fix_versions = metadata.fix_versions.clone();
                            form.epics = metadata.epics.clone();
                            form.selected_component =
                                form.selected_component.take().filter(|name| {
                                    metadata.components.iter().any(|known| known == name)
                                });
                            form.selected_fix_version =
                                form.selected_fix_version.take().filter(|name| {
                                    metadata.fix_versions.iter().any(|known| known == name)
                                });
                            form.selected_epic = form
                                .selected_epic
                                .take()
                                .filter(|key| metadata.epics.iter().any(|known| &known.key == key));
                            form.metadata_loading = false;
                            form.metadata_error = None;
                        }
                        self.jira_project_metadata.insert(
                            cache_key,
                            JiraProjectMetadataCache {
                                fetched_at: Instant::now(),
                                metadata,
                            },
                        );
                    }
                    Err(error) => {
                        if let Some(form) = self.jira_create.as_mut() {
                            form.metadata_loading = false;
                            form.metadata_error = Some(error);
                        }
                    }
                }
                true
            }
            Msg::Threads {
                key,
                request,
                result,
            } => {
                let current = self
                    .pr_threads_in_flight
                    .get(&key)
                    .is_some_and(|id| *id == request);
                if !current {
                    return true;
                }
                self.pr_threads_in_flight.remove(&key);
                match result {
                    Ok(threads) => {
                        self.pr_threads_cache.insert(
                            key.clone(),
                            CachedThreads {
                                fetched_at: Instant::now(),
                                threads: threads.clone(),
                            },
                        );
                        if let Some(view) = &mut self.diff_view
                            && view.key == key
                        {
                            view.threads = ThreadIndex::from_threads(threads.clone());
                            view.threads_loading = false;
                            view.threads_error = None;
                        }
                        if let Some(comments) = self
                            .pr_comments
                            .as_mut()
                            .filter(|comments| comments.key == key)
                        {
                            comments.threads = ThreadIndex::from_threads(threads);
                            comments.loading = false;
                            comments.error = None;
                        }
                        if self.diff_view.as_ref().is_some_and(|view| view.key == key) {
                            self.remember_diff_progress();
                        } else {
                            self.remember_prefetch_progress(&key);
                        }
                    }
                    Err(err) => {
                        if let Some(view) = &mut self.diff_view
                            && view.key == key
                        {
                            view.threads_loading = false;
                            view.threads_error = Some(err.clone());
                        }
                        if let Some(comments) = self
                            .pr_comments
                            .as_mut()
                            .filter(|comments| comments.key == key)
                        {
                            comments.loading = false;
                            comments.error = Some(err);
                        }
                    }
                }
                true
            }
            Msg::CommentPosted { key, result } => {
                let was_reply = self
                    .diff_view
                    .as_ref()
                    .filter(|view| view.key == key)
                    .and_then(|view| view.composer.as_ref())
                    .is_some_and(|composer| composer.reply.is_some())
                    || self
                        .pr_comments
                        .as_ref()
                        .filter(|comments| comments.key == key)
                        .and_then(|comments| comments.composer.as_ref())
                        .is_some_and(|composer| composer.reply.is_some());
                if let Some(view) = self.diff_view.as_mut()
                    && view.key == key
                {
                    if let Some(composer) = view.composer.as_mut() {
                        composer.posting = false;
                        if let Err(err) = &result {
                            composer.error = Some(err.clone());
                        }
                    }
                    if result.is_ok() {
                        view.composer = None;
                        view.selected_line = None;
                    }
                }
                if let Some(comments) = self
                    .pr_comments
                    .as_mut()
                    .filter(|comments| comments.key == key)
                {
                    if let Some(composer) = comments.composer.as_mut() {
                        composer.posting = false;
                        if let Err(err) = &result {
                            composer.error = Some(err.clone());
                        }
                    }
                    if result.is_ok() {
                        comments.composer = None;
                    }
                }
                match result {
                    Ok(()) => {
                        self.toast(
                            if was_reply {
                                "Reply added"
                            } else {
                                "Comment added"
                            },
                            false,
                        );
                        self.reload_comments_for_key(&key);
                    }
                    Err(err) => self.toast(err, true),
                }
                true
            }
            Msg::ThreadStatusUpdated {
                key,
                thread_id,
                status,
                result,
            } => {
                if let Some(view) = self.diff_view.as_mut()
                    && view.key == key
                {
                    if view.thread_busy == Some(thread_id) {
                        view.thread_busy = None;
                    }
                    match &result {
                        Ok(()) => {
                            if view
                                .thread_error
                                .as_ref()
                                .is_some_and(|(id, _)| *id == thread_id)
                            {
                                view.thread_error = None;
                            }
                        }
                        Err(err) => {
                            view.thread_error = Some((thread_id, err.clone()));
                        }
                    }
                }
                if let Some(comments) = self
                    .pr_comments
                    .as_mut()
                    .filter(|comments| comments.key == key)
                {
                    if comments.thread_busy == Some(thread_id) {
                        comments.thread_busy = None;
                    }
                    match &result {
                        Ok(()) => {
                            if comments
                                .thread_error
                                .as_ref()
                                .is_some_and(|(id, _)| *id == thread_id)
                            {
                                comments.thread_error = None;
                            }
                        }
                        Err(err) => {
                            comments.thread_error = Some((thread_id, err.clone()));
                        }
                    }
                }
                match result {
                    Ok(()) => {
                        self.toast(status.completion_label(), false);
                        self.reload_comments_for_key(&key);
                    }
                    Err(err) => self.toast(err, true),
                }
                true
            }
            Msg::Voted { key, vote, result } => {
                if self.pr_vote_busy.as_deref() == Some(key.as_str()) {
                    self.pr_vote_busy = None;
                }
                let (org_url, project) = split_key(&key)
                    .map(|(org_url, project, _)| (org_url, project))
                    .unwrap_or_default();
                match result {
                    Ok(()) => {
                        self.record_my_vote(&key, vote);
                        self.toast(
                            match vote {
                                10 => "Pull request approved",
                                5 => "Approval with suggestions recorded",
                                -5 => "Waiting for author recorded",
                                -10 => "Pull request rejected",
                                0 => "Pull request vote reset",
                                _ => "Pull request vote recorded",
                            },
                            false,
                        );
                        if !org_url.is_empty() {
                            self.refresh_project(&org_url, &project);
                        }
                    }
                    Err(err) => self.toast(err, true),
                }
                true
            }
            Msg::PrCompleted {
                key,
                org_url,
                project,
                result,
            } => {
                match result {
                    Ok(()) => {
                        if self
                            .merge_form
                            .as_ref()
                            .is_some_and(|form| form.pr.key() == key)
                        {
                            self.merge_form = None;
                        }
                        if self.selected_pr.as_deref() == Some(key.as_str()) {
                            self.close_pr();
                        }
                        self.toast("Pull request completed", false);
                        self.refresh_project(&org_url, &project);
                    }
                    Err(error) => {
                        if let Some(form) = &mut self.merge_form
                            && form.pr.key() == key
                        {
                            form.busy = false;
                            form.error = Some(error);
                        } else {
                            self.toast(error, true);
                        }
                    }
                }
                true
            }
            Msg::PrRefreshed { key, result } => {
                match result {
                    Ok(pr) => {
                        let link = AdoPrLink {
                            org_name: pr.org_name.clone(),
                            org_url: pr.org_url.clone(),
                            project: pr.project.clone(),
                            repository: pr.repo.clone(),
                            id: pr.id,
                            web_url: pr.web_url.clone(),
                        };
                        self.cache_linked_pr(&link, &pr);
                        if self.selected_pr.as_deref() == Some(key.as_str()) {
                            self.toast("Pull request refreshed", false);
                        }
                    }
                    Err(error) => self.toast(error, true),
                }
                true
            }
            Msg::JiraToken(result) => {
                match result {
                    Ok(Some(token)) => {
                        self.jira_token = Some(token);
                        self.jira_token_checked = true;
                        if self.jira.status.is_none() {
                            self.jira.status = Some((true, "Jira token loaded.".into()));
                        }
                        self.load_jira_for_selected();
                        self.load_jira_for_visible_prs();
                        self.load_release_jira_gap();
                    }
                    Ok(None) => {
                        self.jira_token = None;
                        self.jira_token_checked = true;
                        self.jira.status = Some((
                            false,
                            "No Jira API token is stored. Add one in Settings.".into(),
                        ));
                        if let Some(view) = &mut self.release_detail {
                            view.gap.loading = false;
                            view.gap.checked = true;
                        }
                    }
                    Err(err) => {
                        self.jira.status = Some((false, err.clone()));
                        if let Some(view) = &mut self.release_detail {
                            view.gap.loading = false;
                            view.gap.checked = true;
                            view.gap.error = Some(err);
                        }
                    }
                }
                true
            }
            Msg::JiraSaved {
                status,
                token,
                user,
            } => {
                self.jira.busy = false;
                if let Some(token) = token {
                    self.jira_token = Some(token);
                    self.jira_token_checked = true;
                    self.jira.token = TextEdit::default();
                }
                if let Some(user) = user {
                    self.jira_user = Some(user);
                }
                match status {
                    Ok(message) => {
                        self.jira.status = Some((true, message));
                        self.load_jira_for_selected();
                        self.load_jira_for_visible_prs();
                        self.load_release_jira_gap();
                    }
                    Err(error) => self.jira.status = Some((false, error)),
                }
                true
            }
            Msg::RepoTags { key, result } => {
                let state = self.repo_tags.entry(key.clone()).or_default();
                state.loading = false;
                match result {
                    Ok(mut tags) => {
                        sort_tags_newest_first(&mut tags);
                        state.tags = tags;
                        state.error = None;
                        if let Some((org_url, project, id)) = split_key(&key) {
                            let cached = RepoTagCache {
                                fetched_at: now_iso(),
                                tags: state.tags.clone(),
                            };
                            if let Ok(payload) = serde_json::to_string(&cached) {
                                let _ = self.db.cache_put(
                                    &format!("repo-tags|{org_url}|{project}|{id}"),
                                    &payload,
                                );
                            }
                        }
                    }
                    Err(error) => state.error = Some(error),
                }
                if let Some(repo) = self.repo_for_repo_key(&key) {
                    self.sync_repo_branch_list(&repo);
                }
                true
            }
            Msg::RepoBranches { key, result } => {
                let state = self.repo_branches.entry(key.clone()).or_default();
                state.loading = false;
                match result {
                    Ok(branches) => {
                        state.branches = branches;
                        state.error = None;
                        if let Ok(payload) = serde_json::to_string(&BranchCache {
                            fetched_at: now_iso(),
                            branches: state.branches.clone(),
                        }) {
                            let _ = self.db.cache_put(&format!("branches|{key}"), &payload);
                        }
                    }
                    Err(error) => state.error = Some(error),
                }
                if let Some(repo) = self.repo_for_branch_key(&key) {
                    self.sync_repo_branch_list(&repo);
                    if self.repo_mode == RepoMode::Branches
                        && self
                            .selected_repo_ref()
                            .is_some_and(|selected| Self::repo_branch_key(selected) == key)
                    {
                        // Names just arrived; start the first bounded ahead/behind batch.
                        self.advance_repo_branch_stats(&repo);
                    }
                }
                true
            }
            Msg::RepoOverview {
                key,
                request,
                readme,
            } => {
                let Some(state) = self
                    .repo_overview
                    .get_mut(&key)
                    .filter(|state| state.key == key && state.request == request)
                else {
                    return false;
                };
                state.loading = false;
                match readme {
                    Ok(readme) => {
                        state.readme = readme;
                        state.readme_error = None;
                    }
                    Err(error) => state.readme_error = Some(error),
                }
                state.loaded_at = Some(Instant::now());
                true
            }
            Msg::RepoExplorerTree {
                repo_key,
                generation,
                dir,
                result,
            } => {
                {
                    let Some(state) = self.repo_explorer.get_mut(&repo_key) else {
                        return false;
                    };
                    if state.generation != generation {
                        return false;
                    }
                    match result {
                        Ok(page) => state.apply_tree_page(&dir, page),
                        Err(error) => state.apply_tree_error(&dir, error),
                    }
                    // A reply is also the crawl's chance to queue the folder's children. This is
                    // the poll path, never render, so search loading stays off the frame.
                    state.finish_search_request(&dir);
                }
                self.advance_repo_explorer_search(&repo_key);
                true
            }
            Msg::RepoExplorerFile {
                repo_key,
                generation,
                path,
                result,
            } => {
                let Some(state) = self.repo_explorer.get_mut(&repo_key) else {
                    return false;
                };
                if state.generation != generation {
                    return false;
                }
                state.apply_file_result(&path, result);
                true
            }
            Msg::RepoCommits {
                repo_key,
                request,
                skip,
                result,
            } => {
                let Some(state) = self.repo_commits.get_mut(&repo_key) else {
                    return false;
                };
                state.apply_page(request, skip, result)
            }
            Msg::RepoCommitDetail {
                repo_key,
                commit_id,
                request,
                result,
            } => {
                let Some(state) = self.repo_commits.get_mut(&repo_key) else {
                    return false;
                };
                state.apply_detail(&commit_id, request, result)
            }
            Msg::RepoCommitFile {
                repo_key,
                commit_id,
                request,
                path,
                result,
            } => {
                let Some(state) = self.repo_commits.get_mut(&repo_key) else {
                    return false;
                };
                state.apply_file(&commit_id, request, &path, result)
            }
            Msg::RepoBranchStats {
                repo_key,
                request,
                branch,
                result,
            } => {
                let Some(state) = self.repo_branch_lists.get_mut(&repo_key) else {
                    return false;
                };
                if state.request != request {
                    return false;
                }
                let applied = state.apply_stats(&branch, result);
                if applied && let Some(repo) = self.repo_for_branch_key(&repo_key) {
                    // Drain the bounded batch from the poll path, never from render.
                    self.advance_repo_branch_stats(&repo);
                }
                applied
            }
            Msg::AdoLink { request, result } => {
                if !self.link_form.open || !self.link_form.busy || self.link_form.request != request
                {
                    return false;
                }
                let Some(target) = self.link_form.pending.clone() else {
                    return false;
                };
                match result {
                    Ok(pr) => {
                        self.cache_linked_pr(&target, &pr);
                        self.close_link_form();
                        let merged = pr.is_merged();
                        let resolved = ResolvedAdoLink {
                            org: Org::new(target.org_name.clone(), target.org_url.clone()),
                            project: Project {
                                org_url: target.org_url.clone(),
                                org_name: target.org_name.clone(),
                                name: target.project.clone(),
                                id: String::new(),
                                description: String::new(),
                                visibility: String::new(),
                                last_update: None,
                                selected: true,
                            },
                            repository: target.repository.clone(),
                            id: target.id,
                        };
                        self.show_linked_pr(&resolved, &pr, merged);
                    }
                    Err(error) => {
                        self.link_form.busy = false;
                        self.link_form.pending = None;
                        self.link_form.error = Some(format!(
                            "Could not open pull request #{} in {}. It may not exist, or you may not have access. {error}",
                            target.id, target.repository
                        ));
                    }
                }
                true
            }
            Msg::DeepLinkStatus(status) => {
                self.deep_links.checking = false;
                if self.deep_links.busy {
                    return false;
                }
                self.deep_links.status = Some(status);
                true
            }
            Msg::DeepLinkSetup(result) => {
                self.deep_links.busy = false;
                self.deep_links.checking = false;
                match result {
                    Ok(crate::deep_links::SetupOutcome::Ready {
                        status,
                        fallback_browser,
                    }) => {
                        self.deep_links.enabled = true;
                        self.deep_links.snippet = None;
                        self.deep_links.notice = Some((
                            true,
                            if cfg!(windows) {
                                if status.scheme_registered {
                                    "devbridge:// is registered. Next: add DevBridge in Browser Tamer with the command below, add the dev.azure.com rule, then make Browser Tamer the default browser in Windows Settings.".into()
                                } else {
                                    "Setup finished, but devbridge:// is not registered yet. Press Recheck or run setup again.".into()
                                }
                            } else if status.finicky_default {
                                "Finicky is configured and is the default browser.".into()
                            } else {
                                "Finicky is configured. Make it the default browser to start routing."
                                    .into()
                            },
                        ));
                        self.deep_links.status = Some(status);
                        self.deep_links.fallback_browser = fallback_browser.clone();
                        if cfg!(windows) {
                            // Guide the user straight into Browser Tamer after enabling.
                            self.open_browser_tamer();
                        }
                        let _ = self.db.set_pref("deep_links_enabled", "1");
                        if let Some(browser) = fallback_browser {
                            let _ = self.db.set_pref("deep_links_fallback_browser", &browser);
                        }
                    }
                    Ok(crate::deep_links::SetupOutcome::ManualConfig {
                        status, snippet, ..
                    }) => {
                        self.deep_links.enabled = false;
                        self.deep_links.status = Some(status);
                        self.deep_links.snippet = Some(snippet);
                        self.deep_links.notice = Some((
                            false,
                            "Finicky is installed, but its existing config was left untouched. Merge the DevBridge rules, then enable routing again."
                                .into(),
                        ));
                        let _ = self.db.set_pref("deep_links_enabled", "0");
                    }
                    Err(error) => {
                        self.deep_links.enabled = false;
                        self.deep_links.notice = Some((false, error));
                        let _ = self.db.set_pref("deep_links_enabled", "0");
                    }
                }
                true
            }
            Msg::DeepLinkDisabled(result) => {
                self.deep_links.busy = false;
                match result {
                    Ok(()) => {
                        let custom = self.deep_links.status.as_ref().is_some_and(|status| {
                            matches!(
                                status.config_state,
                                ConfigState::UserConfigured | ConfigState::UserOther
                            )
                        });
                        self.deep_links.notice = Some((
                            true,
                            if cfg!(windows) {
                                "Link routing is off and the devbridge:// scheme was removed."
                                    .into()
                            } else if custom {
                                "Link routing is off in DevBridge. Your custom Finicky config was left unchanged; remove the DevBridge rules there if links still open here."
                                    .into()
                            } else {
                                "Link routing is off. If Finicky is still the default browser, it now forwards every link to your browser."
                                    .into()
                            },
                        ));
                        self.deep_links.checking = false;
                        self.probe_deep_links();
                    }
                    Err(error) => self.deep_links.notice = Some((false, error)),
                }
                true
            }
            Msg::BrowserTamerInstall(result) => {
                self.deep_links.installing = false;
                match result {
                    Ok(()) => {
                        self.deep_links.status = Some(crate::deep_links::probe());
                        self.deep_links.notice = Some((
                            true,
                            "Browser Tamer is installed. Next: add DevBridge with the command below, add the dev.azure.com rule, then make Browser Tamer the default browser in Windows Settings.".into(),
                        ));
                        self.probe_deep_links();
                        self.open_browser_tamer();
                    }
                    Err(error) => self.deep_links.notice = Some((false, error)),
                }
                true
            }
            Msg::JiraIssue { key, result } => {
                self.jira_loading.remove(&key);
                match result {
                    Ok(Some(issue)) => {
                        if let Ok(payload) = serde_json::to_string(&JiraCacheEntry {
                            fetched_at: now_iso(),
                            issue: issue.clone(),
                        }) {
                            let base = self
                                .jira
                                .base_url
                                .text
                                .trim()
                                .trim_end_matches('/')
                                .to_string();
                            let _ = self.db.cache_put(&format!("jira|{base}|{key}"), &payload);
                        }
                        self.jira_issues.insert(key, issue);
                        self.jira_error = None;
                    }
                    Ok(None) => {}
                    Err(error) => self.jira_error = Some(error),
                }
                true
            }
            Msg::Releases(result) => {
                self.releases.loading = false;
                match result {
                    Ok(mut releases) => {
                        releases.retain(|release| {
                            crate::release_tracker::is_platform_version(&release.version)
                        });
                        releases.sort_by(|a, b| compare_versions(&b.version, &a.version));
                        self.releases.releases = releases;
                        let fetched_at = now_iso();
                        self.releases.fetched_at = Some(fetched_at.clone());
                        self.releases.error = None;
                        self.next_release_refresh =
                            Some(self.last_poll + RELEASE_LIST_TTL_SECS as f64);
                        if let Ok(payload) = serde_json::to_string(&ReleaseListCache {
                            fetched_at,
                            releases: self.releases.releases.clone(),
                        }) {
                            let _ = self.db.cache_put(&self.release_list_cache_key(), &payload);
                        }
                        self.load_release_jira_refs();
                    }
                    Err(error) => {
                        self.releases.error = Some(error);
                        self.next_release_refresh = Some(self.last_poll + 30.0);
                    }
                }
                true
            }
            Msg::ReleaseTrackerChecked(result) => {
                self.release_tracker_checking = false;
                match result {
                    Ok(count) => {
                        self.release_tracker_verified_at = Some(now_iso());
                        self.release_tracker_status = Some((
                            true,
                            format!(
                                "Connected · {} release{} found.",
                                count,
                                if count == 1 { "" } else { "s" }
                            ),
                        ));
                    }
                    Err(error) => {
                        self.release_tracker_verified_at = None;
                        self.release_tracker_status = Some((false, error));
                    }
                }
                true
            }
            Msg::ReleaseDetail { version, result } => {
                let current = self
                    .release_detail
                    .as_ref()
                    .is_some_and(|view| view.version == version);
                match result {
                    Ok(detail) => {
                        let fetched_at = now_iso();
                        if let Ok(payload) = serde_json::to_string(&ReleaseDetailCache {
                            fetched_at: fetched_at.clone(),
                            detail: detail.clone(),
                        }) {
                            let _ = self.db.cache_put(
                                &format!("release-detail|{}|{version}", self.release_tracker_base),
                                &payload,
                            );
                        }
                        if current && let Some(view) = &mut self.release_detail {
                            view.detail = Some(detail);
                            view.fetched_at = Some(fetched_at);
                            view.loading = false;
                            view.error = None;
                        }
                        if current {
                            self.load_release_jira_gap();
                        }
                    }
                    Err(error) => {
                        if current && let Some(view) = &mut self.release_detail {
                            view.loading = false;
                            view.error = Some(error);
                        }
                    }
                }
                true
            }
            Msg::ReleaseJiraRefs(result) => {
                self.releases.jira_refs_loading = false;
                match result {
                    Ok(references) => {
                        self.releases.jira_refs_error = None;
                        for reference in references {
                            if reference.version.trim().is_empty() {
                                continue;
                            }
                            let version = reference.version.clone();
                            if let Ok(payload) = serde_json::to_string(&ReleaseJiraRefCache {
                                fetched_at: now_iso(),
                                reference: reference.clone(),
                            }) {
                                let _ = self.db.cache_put(
                                    &format!(
                                        "release-jira-ref|{}|{version}",
                                        self.release_tracker_base
                                    ),
                                    &payload,
                                );
                            }
                            self.releases.jira_references.insert(version, reference);
                        }
                    }
                    Err(error) => self.releases.jira_refs_error = Some(error),
                }
                true
            }
            Msg::ReleaseJiraGap {
                version,
                fix_versions,
                components,
                result,
            } => {
                let current = self.release_detail.as_ref().is_some_and(|view| {
                    view.version == version
                        && view.gap.components == components
                        && view
                            .detail
                            .as_ref()
                            .is_some_and(|detail| detail.fix_versions() == fix_versions)
                });
                match result {
                    Ok(issues) => {
                        let fetched_at = now_iso();
                        let fix_key = fix_versions.join(",");
                        let component_key = components.join(",");
                        if let Ok(payload) = serde_json::to_string(&ReleaseJiraGapCache {
                            fetched_at: fetched_at.clone(),
                            issues: issues.clone(),
                        }) {
                            let _ = self.db.cache_put(
                                &format!(
                                    "release-jira-gap|{}|{version}|{fix_key}|{component_key}",
                                    self.release_tracker_base
                                ),
                                &payload,
                            );
                        }
                        if current && let Some(view) = &mut self.release_detail {
                            view.gap.issues = issues;
                            view.gap.fetched_at = Some(fetched_at);
                            view.gap.fix_versions = fix_versions;
                            view.gap.components = components;
                            view.gap.loading = false;
                            view.gap.error = None;
                            view.gap.checked = true;
                        }
                    }
                    Err(error) => {
                        if current && let Some(view) = &mut self.release_detail {
                            view.gap.loading = false;
                            view.gap.error = Some(error);
                            view.gap.checked = true;
                        }
                    }
                }
                true
            }
            Msg::UpdateChecked { manual, result } => {
                self.update.manual = manual;
                match result {
                    Ok(release) => match release.version() {
                        Ok(version) => {
                            let current = updater::Version::parse(env!("CARGO_PKG_VERSION"))
                                .expect("the package version is a valid semantic version");
                            if version > current {
                                let skipped = self
                                    .update
                                    .skipped_version
                                    .as_deref()
                                    .and_then(updater::Version::parse)
                                    .is_some_and(|skipped| skipped == version);
                                self.update.phase = UpdatePhase::Available;
                                self.update.release = Some(release);
                                self.update.error = None;
                                let can_prompt = manual
                                    || (!skipped
                                        && self.screen != Screen::Setup
                                        && !self.modal_overlay_open());
                                if can_prompt {
                                    self.update.modal_open = true;
                                }
                            } else {
                                self.update.phase = UpdatePhase::UpToDate;
                                self.update.release = Some(release);
                                self.update.error = None;
                                self.update.modal_open = false;
                            }
                        }
                        Err(error) => {
                            self.update.phase = UpdatePhase::Error;
                            self.update.release = Some(release);
                            self.update.error = Some(error);
                            self.update.modal_open = false;
                        }
                    },
                    Err(error) => {
                        self.update.phase = UpdatePhase::Error;
                        self.update.error = Some(error);
                        self.update.modal_open = false;
                    }
                }
                true
            }
            Msg::UpdateDownloaded(result) => {
                if self.update.phase != UpdatePhase::Downloading {
                    return false;
                }
                match result {
                    Ok(staged) => {
                        self.update.phase = UpdatePhase::Ready;
                        self.update.staged = Some(staged);
                        self.update.error = None;
                        self.update.modal_open = true;
                    }
                    Err(error) => {
                        self.update.phase = UpdatePhase::Error;
                        self.update.staged = None;
                        self.update.error = Some(error);
                        self.update.modal_open = true;
                    }
                }
                true
            }
        }
    }

    /// Whether the open run's background refresh is due. A settled or closed run clears the
    /// schedule so polling stops. The deadline is consumed before the request starts, which
    /// keeps a slow reply from overlapping the next poll.
    fn run_refresh_due(&mut self, now: f64) -> bool {
        if !self.run_view.as_ref().is_some_and(RunView::active) {
            self.next_run_refresh = None;
            return false;
        }
        match self.next_run_refresh {
            Some(at) if now >= at => {
                self.next_run_refresh = None;
                true
            }
            _ => false,
        }
    }

    /// Refresh the open run without touching `loading`, so background polls do not flash the
    /// detail cards. The reply re-arms the next deadline when the run is still active.
    fn refresh_open_run(&mut self) {
        let Some(view) = &self.run_view else { return };
        let key = view.key.clone();
        let Some((org_url, project, id)) = split_key(&key) else {
            return;
        };
        let Ok(id) = id.parse::<i64>() else { return };
        self.load_run(&key, org_url, project, id);
    }

    /// The open PR whose policy evaluations are still queued or running.
    fn selected_pr_running_checks(&self) -> Option<&PullRequest> {
        let pr = self.selected_pr_ref()?;
        let detail = self
            .pr_detail
            .as_ref()
            .filter(|detail| detail.key == pr.key() && !detail.loading)?;
        detail.policies.iter().any(Policy::running).then_some(pr)
    }

    /// Poll only the open PR's checks while at least one evaluation is queued/running. This keeps
    /// build validation from sitting on the 3-minute cache until it finishes.
    fn refresh_running_checks(&mut self) {
        if cfg!(test) || rune::is_headless() {
            return;
        }
        let Some(pr) = self.selected_pr_running_checks().cloned() else {
            return;
        };
        let key = pr.key();
        if !self.running_checks_in_flight.insert(key.clone()) {
            return;
        }
        let Some(backend) = self.backend.clone() else {
            self.running_checks_in_flight.remove(&key);
            return;
        };
        let cache_key = Self::policy_cache_key(&pr);
        let project_id = self.project_id(&pr.org_url, &pr.project);
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("devbridge-running-checks".into())
            .spawn(move || {
                let result = backend
                    .policies(&pr.org_url, &pr.project, &project_id, pr.id)
                    .map_err(|err| err.message());
                shared.post(Msg::Policies {
                    key: pr.key(),
                    cache_key,
                    result,
                    quiet: true,
                });
            });
        if spawned.is_err() {
            self.running_checks_in_flight.remove(&key);
        }
    }

    /// Poll only the run lists of scoped projects that still have queued/running pipelines. PRs,
    /// repositories and pipeline definitions keep their normal refresh cadence.
    fn refresh_running_runs(&mut self) {
        if cfg!(test) || rune::is_headless() {
            return;
        }
        let Some(backend) = self.backend.clone() else {
            return;
        };
        let targets: Vec<(String, String, String)> = self
            .scoped_snapshots()
            .iter()
            .filter(|snapshot| snapshot.running_runs().next().is_some())
            .map(|snapshot| {
                (
                    Snapshot::key(&snapshot.org_url, &snapshot.project),
                    snapshot.org_url.clone(),
                    snapshot.project.clone(),
                )
            })
            .collect();
        for (key, org_url, project) in targets {
            if !self.running_runs_in_flight.insert(key.clone()) {
                continue;
            }
            let backend = backend.clone();
            let shared = Arc::clone(&self.shared);
            let worker_key = key.clone();
            let spawned = thread::Builder::new()
                .name("devbridge-running-runs".into())
                .spawn(move || {
                    let result = backend
                        .runs(&org_url, &project, 120)
                        .map_err(|err| err.message());
                    shared.post(Msg::RunsRefreshed {
                        key: worker_key,
                        result,
                    });
                });
            if spawned.is_err() {
                self.running_runs_in_flight.remove(&key);
            }
        }
    }

    pub fn poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        self.last_poll = now;
        let mut changed = false;
        if self.pending_external_url.is_some() {
            self.flush_pending_external_url(tx);
            changed = true;
        }
        if self.refresh_tx.is_some() && !self.env_probe_started {
            self.probe_environment();
        }
        for msg in self.shared.drain() {
            changed |= self.apply(msg);
        }

        // The one-click update continues here, after the verified download was staged. Keeping the
        // install on `poll` means render never starts a process or quits the app.
        if self.update.phase == UpdatePhase::Ready && self.update.install_when_ready {
            self.install_update(tx);
            changed = true;
            if self.update.installer.is_some() {
                return true;
            }
        }

        changed |= self.update_check_due(now, tx);

        if let Some(due) = self.jira_link_search_due {
            if now >= due {
                self.jira_link_search_due = None;
                self.perform_jira_link_search();
                changed = true;
            } else {
                tx.wake_at(due);
            }
        }

        if !self.scheme_applied {
            tx.set_color_scheme(self.theme.scheme());
            self.scheme_applied = true;
        }

        if self.run_refresh_due(now) {
            self.refresh_open_run();
            changed = true;
        }
        if let Some(next) = self.next_run_refresh {
            tx.wake_at(next);
        }

        if self.selected_pr_running_checks().is_some() {
            let next = *self
                .next_running_checks_refresh
                .get_or_insert(now + RUNNING_CHECKS_REFRESH_SECS);
            if now >= next {
                self.next_running_checks_refresh = Some(now + RUNNING_CHECKS_REFRESH_SECS);
                self.refresh_running_checks();
                changed = true;
            }
            if let Some(next) = self.next_running_checks_refresh {
                tx.wake_at(next);
            }
        } else {
            self.next_running_checks_refresh = None;
        }

        if self
            .scoped_snapshots()
            .iter()
            .any(|snapshot| snapshot.running_runs().next().is_some())
        {
            let next = *self
                .next_running_runs_refresh
                .get_or_insert(now + RUNNING_RUNS_REFRESH_SECS);
            if now >= next {
                self.next_running_runs_refresh = Some(now + RUNNING_RUNS_REFRESH_SECS);
                self.refresh_running_runs();
                changed = true;
            }
            if let Some(next) = self.next_running_runs_refresh {
                tx.wake_at(next);
            }
        } else {
            self.next_running_runs_refresh = None;
        }

        if matches!(self.screen, Screen::Releases | Screen::Dashboard) {
            let next = *self.next_release_refresh.get_or_insert(now);
            if now >= next && !self.releases.loading {
                self.next_release_refresh = Some(now + RELEASE_LIST_TTL_SECS as f64);
                self.load_releases(false);
                changed = true;
            }
            if let Some(next) = self.next_release_refresh {
                tx.wake_at(next);
            }
        }

        if self.screen == Screen::Dashboard {
            changed |= self.hydrate_dashboard_checks(now);
            if let Some(next) = self
                .dashboard_checks
                .values()
                .filter_map(|checks| checks.refresh_at)
                .min_by(f64::total_cmp)
            {
                tx.wake_at(next);
            }
        }

        if let Some(key) = self.selected_repo.clone() {
            let repo = self
                .snapshots
                .values()
                .flat_map(|snapshot| snapshot.repos.iter())
                .find(|repo| {
                    Self::repo_key_matches(&key, repo)
                        && self.repo_allowed(&repo.org_url, &repo.project, &repo.name)
                })
                .cloned();
            if let Some(repo) = repo {
                let mut loaded = false;
                if !self.repo_tags.contains_key(&key) {
                    self.load_repo_tags(&repo);
                    loaded = true;
                }
                let branches = branch_key(&repo.org_url, &repo.project, &repo.name);
                if !self.repo_branches.contains_key(&branches) {
                    self.load_repo_branches(&repo.org_url, &repo.project, &repo.name);
                    loaded = true;
                }
                let needs_root = self.repo_explorer.get(&key).is_none_or(|explorer| {
                    explorer.reference.is_some() && !explorer.dirs.contains_key("/")
                });
                if needs_root {
                    self.load_repo_explorer(&repo);
                    loaded = true;
                }
                if self.repo_mode == RepoMode::Overview
                    && self.selected_pr.is_none()
                    && self.repo_overview.get(&key).is_none_or(|overview| {
                        !overview.loading && !overview.fresh(REPO_OVERVIEW_TTL)
                    })
                {
                    self.load_repo_overview(&repo, false);
                    loaded = true;
                }
                changed |= loaded;
            }
        }

        if let Some(toast) = &mut self.toast {
            if toast.until == 0.0 {
                toast.until = now + 4.0;
                tx.wake_at(toast.until);
            } else if now >= toast.until {
                self.toast = None;
                changed = true;
            } else {
                tx.wake_at(toast.until);
            }
        }

        if self.settings_open
            && matches!(
                self.settings_category,
                SettingsCategory::Storage | SettingsCategory::About
            )
        {
            if self
                .cache_stats_at
                .is_none_or(|at| now >= at + CACHE_STATS_REFRESH_SECS)
            {
                let stats = self.db.cache_stats().unwrap_or_default();
                self.cache_stats_at = Some(now);
                if stats != self.cache_stats {
                    self.cache_stats = stats;
                    changed = true;
                }
                tx.wake_at(now + CACHE_STATS_REFRESH_SECS);
            }
        } else {
            self.cache_stats_at = None;
        }

        if self.ready() && !self.selected.is_empty() && self.sync.in_flight == 0 {
            let next = *self.next_auto_refresh.get_or_insert(now);
            if now >= next {
                let running = self
                    .scoped_snapshots()
                    .iter()
                    .any(|s| s.running_runs().next().is_some());
                self.refresh_interval = if running { 30.0 } else { 120.0 };
                let before = self.sync.in_flight;
                self.refresh_all();
                changed |= self.sync.in_flight > before || self.sync.error.is_some();
                self.next_auto_refresh = Some(now + self.refresh_interval);
            }
            if let Some(next) = self.next_auto_refresh {
                tx.wake_at(next);
            }
        }

        self.commit_navigation();
        self.persist_session();
        changed
    }
}

/// Unit tests exercise rendering and classification without reaching ReleaseTracker or Jira.
/// The native app and headless fixture commands still use the real background clients.
fn release_network_enabled() -> bool {
    !cfg!(test)
}

/// Tests must never touch Jira or the OS credential store; the explicit Settings and welcome
/// saves remain available in the real app.
fn jira_network_enabled() -> bool {
    !cfg!(test)
}

/// Tests, headless fixture runs and explicit developer launches must never touch GitHub. The
/// manual Settings action intentionally remains available even when automatic checks are off.
fn automatic_update_checks_disabled() -> bool {
    cfg!(test)
        || rune::is_headless()
        || std::env::var("DEBRIDGE_DISABLE_UPDATE_CHECK").is_ok_and(|value| value == "1")
}

/// Automatic checks are throttled separately; explicit checks and downloads must also stay off
/// the network in the unit-test process so a UI test cannot reach GitHub by pressing a control.
fn update_network_enabled() -> bool {
    !cfg!(test)
}

fn validate_session(
    mut session: UiSession,
    orgs: &[Org],
    projects: &[Project],
    selected: &HashSet<String>,
    snapshots: &HashMap<String, Snapshot>,
) -> UiSession {
    let org_exists = |url: &str| orgs.iter().any(|org| org.url == url);

    // A scope is only meaningful while its organization and selected project still exist.
    if session
        .scope_org
        .as_deref()
        .is_some_and(|url| !org_exists(url))
    {
        session.scope_org = None;
        session.scope_project = None;
    }
    let scope_project_valid = session.scope_project.as_ref().is_some_and(|scope| {
        projects.iter().any(|project| {
            project.name == *scope
                && selected.contains(&project.key())
                && session
                    .scope_org
                    .as_deref()
                    .is_none_or(|url| project.org_url == url)
        })
    });
    if !scope_project_valid {
        session.scope_project = None;
    }

    // Detail selections must still be present in the cached snapshots.
    let repo_exists = |key: &str| {
        snapshots
            .values()
            .flat_map(|snapshot| snapshot.repos.iter())
            .any(|repo| State::repo_key_matches(key, repo))
    };
    if session
        .selected_repo
        .as_deref()
        .is_some_and(|key| !repo_exists(key))
    {
        session.selected_repo = None;
    }
    if session.selected_repo.is_none() {
        session.repo_mode = Some(RepoMode::Overview);
        session.repo_pr_list = None;
    }

    let pipeline_exists = |key: &str| {
        snapshots
            .values()
            .flat_map(|snapshot| snapshot.pipelines.iter())
            .any(|pipeline| pipeline.key() == key)
    };
    if session
        .selected_pipeline
        .as_deref()
        .is_some_and(|key| !pipeline_exists(key))
    {
        session.selected_pipeline = None;
    }

    let pr_exists = |key: &str| {
        snapshots.values().any(|snapshot| {
            snapshot
                .prs_open
                .iter()
                .chain(snapshot.prs_merged.iter())
                .any(|pr| pr.key() == key)
        })
    };
    if session
        .selected_pr
        .as_deref()
        .is_some_and(|key| !pr_exists(key))
    {
        session.selected_pr = None;
    }

    if let Some(expanded) = &mut session.expanded_orgs {
        expanded.retain(|url| org_exists(url));
        expanded.sort();
        expanded.dedup();
    }

    // Without a selected project the app belongs in setup, regardless of what was saved.
    session.screen = if selected.is_empty() {
        Some(Screen::Setup)
    } else {
        match session.screen {
            None | Some(Screen::Setup) => Some(Screen::Dashboard),
            screen => screen,
        }
    };

    session
}

/// Persisted review state is keyed by the PR and repository, not the iteration. Each mark also
/// stores the file's change identity, so an unchanged file keeps its viewed state across pushes
/// while a file whose content changed at the same path starts unviewed again.
fn viewed_pref_key(pr: &PullRequest) -> Option<String> {
    if pr.org_url.trim().is_empty() || pr.project.trim().is_empty() || pr.repo.trim().is_empty() {
        return None;
    }
    Some(format!(
        "{VIEWED_PREF_PREFIX}|{}|{}|{}|{}",
        pr.org_url.trim_end_matches('/'),
        pr.project,
        pr.repo,
        pr.id
    ))
}

/// The pre-identity-scoped key. Kept as a read fallback so marks written by an older build for
/// the current iteration survive the upgrade.
fn legacy_viewed_pref_key(pr: &PullRequest, iteration_id: i32) -> Option<String> {
    viewed_pref_key(pr).map(|key| format!("{key}|{iteration_id}"))
}

/// A changed file's identity. Azure's object id changes when the content at the path changes, so
/// a stale mark cannot leak onto a different file at the same path.
fn change_identity(change: &PrChange) -> String {
    change
        .object_id
        .as_deref()
        .map(str::trim)
        .filter(|object_id| !object_id.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}:{}", change.change_type, change.display_path()))
}

#[cfg(test)]
fn viewed_preferences(view: &DiffView) -> HashMap<String, String> {
    view.files
        .iter()
        .filter_map(|change| {
            let path = normalize_path(&change.path)?;
            view.viewed
                .contains(&path)
                .then(|| (path, change_identity(change)))
        })
        .collect()
}

/// Load every persisted mark for the PR, including paths that belong to another update scope.
fn load_viewed_files(
    store: &Store,
    pr: &PullRequest,
    iteration: &PrIteration,
) -> HashMap<String, String> {
    let Some(key) = viewed_pref_key(pr) else {
        return HashMap::new();
    };
    let payload = match store.pref(&key).ok().flatten() {
        Some(payload) => payload,
        None => {
            // Upgrade path: an older build stored the current iteration under a 5-part key.
            let Some(legacy) = legacy_viewed_pref_key(pr, iteration.id) else {
                return HashMap::new();
            };
            let Some(payload) = store.pref(&legacy).ok().flatten() else {
                return HashMap::new();
            };
            payload
        }
    };
    serde_json::from_str::<ViewedFiles>(&payload)
        .map(|pref| pref.files)
        .unwrap_or_default()
}

/// Restore only marks whose path still exists with the same change identity in this iteration.
/// Because the preference is keyed by PR rather than iteration, an unchanged file keeps its mark
/// when a later push changes other files. Partial update scopes share the same persisted map.
fn viewed_files_for(
    store: &Store,
    pr: &PullRequest,
    iteration: &PrIteration,
    files: &[PrChange],
) -> HashSet<String> {
    let pref = load_viewed_files(store, pr, iteration);
    files
        .iter()
        .filter_map(|change| {
            let path = normalize_path(&change.path)?;
            (pref.get(&path) == Some(&change_identity(change))).then_some(path)
        })
        .collect()
}

fn split_key(key: &str) -> Option<(String, String, String)> {
    let mut parts = key.splitn(3, '|');
    Some((
        parts.next()?.to_string(),
        parts.next()?.to_string(),
        parts.next()?.to_string(),
    ))
}

fn failed_record(record: &TimelineRecord) -> bool {
    matches!(
        record.result.to_ascii_lowercase().as_str(),
        "failed" | "partiallysucceeded"
    )
}

fn task_or_step(record: &TimelineRecord) -> bool {
    record.kind.eq_ignore_ascii_case("task") || record.kind.eq_ignore_ascii_case("step")
}

/// Pick the log that best explains a failure: the first failed task or step, otherwise the first
/// failed record. Records without a log id are skipped, and a run with no failures keeps the log
/// panel closed until the user picks a task.
fn choose_auto_log(detail: &RunDetail) -> Option<&TimelineRecord> {
    let mut fallback = None;
    for record in &detail.records {
        if record.log_id.is_none() || !failed_record(record) {
            continue;
        }
        if task_or_step(record) {
            return Some(record);
        }
        fallback.get_or_insert(record);
    }
    fallback
}

/// Key for the in-memory branch cache. The same key (prefixed with `branches|`) names the SQLite
/// cache row.
pub(crate) fn branch_key(org_url: &str, project: &str, repository: &str) -> String {
    format!("{org_url}|{project}|{repository}")
}

fn refresh_worker(
    rx: mpsc::Receiver<RefreshJob>,
    shared: Arc<Shared>,
    mut backend: Option<Backend>,
) {
    while let Ok(job) = rx.recv() {
        // Keep one REST client and token cache for the worker's lifetime. Rebuilding the
        // backend per project would re-run `az account get-access-token` for every refresh.
        if backend.is_none() {
            backend = Backend::detect();
        }
        let snapshot = match &backend {
            Some(backend) => backend.snapshot(&job.org, &job.project),
            None => {
                let mut snapshot = Snapshot {
                    org_url: job.org.url.clone(),
                    project: job.project.name.clone(),
                    fetched_at: now_iso(),
                    ..Snapshot::default()
                };
                snapshot
                    .errors
                    .push("Azure CLI (`az`) was not found.".into());
                snapshot
            }
        };
        shared.post(Msg::Snapshot(Box::new(snapshot)));
    }
}

/// Probe the saved PAT on a worker thread. The token is loaded from the credential store into
/// the shared auth cache; only non-secret status is returned in [`Environment`].
fn probe_pat_environment(org_url: Option<&str>) -> Environment {
    let (default_org, default_project) = crate::az::devops_defaults();
    let mut env = Environment {
        installed: true,
        version: Some("Personal access token".into()),
        default_org,
        default_project,
        checked_at: now_iso(),
        ..Environment::default()
    };
    match crate::pat::read() {
        Ok(Some(token)) => {
            crate::az_rest::AuthConfig::shared().set_pat(Some(token.clone()));
            env.logged_in = true;
            if let Some(org_url) = org_url {
                match crate::pat::check(org_url, &token) {
                    Ok(user) => env.user = user,
                    Err(crate::pat::PatError::Rejected(message)) => {
                        env.logged_in = false;
                        env.error = Some(message);
                    }
                    Err(err) => env.error = Some(err.message()),
                }
            }
        }
        Ok(None) => {
            crate::az_rest::AuthConfig::shared().set_pat(None);
        }
        Err(err) => {
            crate::az_rest::AuthConfig::shared().set_pat(None);
            env.error = Some(err.message());
        }
    }
    env
}

/// "Synced 3m ago" / "Syncing 2 projects" / "Offline · cached".
pub fn sync_label(state: &State) -> String {
    if state.sync.in_flight > 0 {
        if state.sync.in_flight == 1 {
            "Syncing…".into()
        } else {
            format!("Syncing {} projects…", state.sync.in_flight)
        }
    } else if state.sync.error.is_some() {
        if state.sync.last_synced.is_some() {
            "Offline · cached".into()
        } else {
            "Sync failed".into()
        }
    } else if let Some(last) = &state.sync.last_synced {
        format!("Synced {}", relative_time(last))
    } else if state.env_loading {
        "Checking sign-in…".into()
    } else if !state.ready() {
        state.env.summary()
    } else {
        "Ready to sync".into()
    }
}

/// Extract runtime parameter declarations from a YAML pipeline definition. Template-expanded
/// YAML can contain expressions, so parsing is best-effort: malformed documents simply leave the
/// manual parameter field in place.
pub(crate) fn parse_pipeline_parameters(yaml: &str) -> Vec<PipelineParameter> {
    let Ok(root) = serde_yaml::from_str::<serde_yaml::Value>(yaml) else {
        return Vec::new();
    };
    let Some(parameters) = root.get("parameters") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    match parameters {
        serde_yaml::Value::Sequence(items) => {
            for item in items {
                let Some(map) = item.as_mapping() else {
                    continue;
                };
                let Some(name) = map
                    .get(serde_yaml::Value::String("name".into()))
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                else {
                    continue;
                };
                let display_name = map
                    .get(serde_yaml::Value::String("displayName".into()))
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::to_string);
                let kind = map
                    .get(serde_yaml::Value::String("type".into()))
                    .and_then(serde_yaml::Value::as_str)
                    .unwrap_or("string")
                    .to_ascii_lowercase();
                let default = map
                    .get(serde_yaml::Value::String("default".into()))
                    .map(yaml_scalar);
                let values = map
                    .get(serde_yaml::Value::String("values".into()))
                    .and_then(serde_yaml::Value::as_sequence)
                    .map(|values| values.iter().map(yaml_scalar).collect())
                    .unwrap_or_default();
                let help = map
                    .get(serde_yaml::Value::String("help".into()))
                    .or_else(|| map.get(serde_yaml::Value::String("description".into())))
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::to_string);
                out.push(PipelineParameter {
                    name: name.to_string(),
                    display_name,
                    kind,
                    default,
                    values,
                    help,
                });
            }
        }
        serde_yaml::Value::Mapping(map) => {
            for (key, value) in map {
                let Some(name) = key.as_str().map(str::trim).filter(|name| !name.is_empty()) else {
                    continue;
                };
                let kind = match value {
                    serde_yaml::Value::Bool(_) => "boolean",
                    serde_yaml::Value::Number(_) => "number",
                    _ => "string",
                }
                .to_string();
                out.push(PipelineParameter {
                    name: name.to_string(),
                    display_name: None,
                    kind,
                    default: Some(yaml_scalar(value)),
                    values: Vec::new(),
                    help: None,
                });
            }
        }
        _ => {}
    }
    out
}

fn yaml_scalar(value: &serde_yaml::Value) -> String {
    match value {
        serde_yaml::Value::Null => String::new(),
        serde_yaml::Value::Bool(value) => value.to_string(),
        serde_yaml::Value::Number(value) => value.to_string(),
        serde_yaml::Value::String(value) => value.clone(),
        other => serde_yaml::to_string(other)
            .map(|value| value.trim().to_string())
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Org, Pipeline, PipelineRun, Project, PullRequest, Repo};

    /// Open the create form without touching Jira. The missing token also exercises the metadata
    /// error state, so tests never start a real project-metadata read.
    fn open_offline_jira_create(state: &mut State) {
        state.jira_token = None;
        state.jira_token_checked = true;
        state.open_jira_create_form();
        assert!(
            state.shared.drain().is_empty(),
            "opening an offline Jira create form never starts a request"
        );
    }

    #[test]
    fn stale_environment_probes_do_not_cross_auth_methods() {
        let mut state = State::init();
        state.auth_method = AuthMethod::Pat;
        state.env = Environment::default();
        state.env_probe_seq = 2;

        let stale_cli = Environment {
            installed: true,
            logged_in: true,
            ..Environment::default()
        };
        assert!(!state.apply(Msg::Environment {
            seq: 1,
            method: AuthMethod::AzureCli,
            env: stale_cli,
        }));
        assert!(!state.env.logged_in, "a PAT view must ignore a CLI probe");

        let current_pat = Environment {
            installed: true,
            logged_in: true,
            ..Environment::default()
        };
        assert!(state.apply(Msg::Environment {
            seq: 2,
            method: AuthMethod::Pat,
            env: current_pat,
        }));
        assert!(state.env.logged_in);
    }

    #[test]
    fn organization_step_prefills_the_cli_default_without_background_work() {
        let mut state = State::init();
        state.screen = Screen::Setup;
        state.setup_step = SetupStep::SignIn;
        state.auth_method = AuthMethod::AzureCli;
        state.env = Environment {
            installed: true,
            logged_in: true,
            default_org: Some("https://dev.azure.com/contoso".into()),
            ..Environment::default()
        };

        state.setup_continue();

        assert_eq!(state.setup_step, SetupStep::Organization);
        assert_eq!(state.org_form.input.text, "https://dev.azure.com/contoso");
        assert!(
            state.shared.drain().is_empty(),
            "prefilling is pure in-memory work"
        );
    }

    #[test]
    fn pat_organization_prefills_the_portal_root() {
        let mut state = State::init();
        state.screen = Screen::Setup;
        state.setup_step = SetupStep::SignIn;
        state.auth_method = AuthMethod::Pat;
        state.env = Environment {
            installed: true,
            logged_in: true,
            default_org: Some("https://dev.azure.com/ignored".into()),
            ..Environment::default()
        };

        state.setup_continue();

        assert_eq!(state.setup_step, SetupStep::Organization);
        assert_eq!(state.org_form.input.text, crate::az::DEVOPS_BASE_URL);
        assert!(state.shared.drain().is_empty());
    }

    #[test]
    fn organization_prefill_reconciles_only_untouched_values() {
        let mut state = State::init();
        state.screen = Screen::Setup;
        state.setup_step = SetupStep::Organization;
        state.auth_method = AuthMethod::AzureCli;
        state.env = Environment {
            default_org: Some("https://dev.azure.com/contoso".into()),
            ..Environment::default()
        };
        state.prefill_org_input();
        assert_eq!(state.org_form.input.text, "https://dev.azure.com/contoso");

        // Switching sources replaces a value this prefill wrote.
        state.auth_method = AuthMethod::Pat;
        state.prefill_org_input();
        assert_eq!(state.org_form.input.text, crate::az::DEVOPS_BASE_URL);
        state.auth_method = AuthMethod::AzureCli;
        state.prefill_org_input();
        assert_eq!(state.org_form.input.text, "https://dev.azure.com/contoso");

        // A user edit wins over both an auth switch and a later probe.
        state.org_form.input = TextEdit::new("my-team");
        state.auth_method = AuthMethod::Pat;
        state.prefill_org_input();
        assert_eq!(state.org_form.input.text, "my-team");
        state.auth_method = AuthMethod::AzureCli;
        state.env.default_org = Some("https://dev.azure.com/fabrikam".into());
        state.prefill_org_input();
        assert_eq!(state.org_form.input.text, "my-team");
    }

    #[test]
    fn bare_devops_base_url_reports_a_validation_error_without_a_fetch() {
        let mut state = State::init();
        state.screen = Screen::Setup;
        state.setup_step = SetupStep::Organization;
        state.org_form.input = TextEdit::new(crate::az::DEVOPS_BASE_URL);

        state.fetch_org_projects();

        let error = state
            .org_form
            .error
            .as_deref()
            .expect("the base URL is rejected before any request");
        assert!(
            error.contains("organization name"),
            "unexpected error: {error}"
        );
        assert!(!state.org_form.loading);
        assert!(state.org_form.org.is_none());
        assert!(state.org_form.projects.is_empty());
    }

    #[test]
    fn setup_repository_reply_populates_and_toggles_groups() {
        let mut state = State::init();
        state.screen = Screen::Setup;
        state.setup_step = SetupStep::Repositories;
        state.setup_repos_seq = 1;
        state.org_form.org = Some(org());
        let repo = Repo {
            org_url: org().url,
            org_name: org().name,
            project: "Platform".into(),
            id: "repo-1".into(),
            name: "Catalog".into(),
            default_branch: "main".into(),
            ..Repo::default()
        };
        assert!(state.apply(Msg::SetupRepos {
            seq: 1,
            org: org(),
            result: Ok(vec![("Platform".to_string(), vec![repo])]),
        }));
        assert_eq!(state.setup_repos.len(), 1);
        assert!(state.setup_repos[0].chosen.contains("Catalog"));

        state.toggle_setup_repo("Platform", "Catalog");
        assert!(state.setup_repos[0].chosen.is_empty());
        state.set_setup_project_repos("Platform", true);
        assert!(state.setup_repos[0].chosen.contains("Catalog"));
        state.set_all_setup_repos(false);
        assert!(state.setup_repos[0].chosen.is_empty());
    }

    fn org() -> Org {
        Org::new("contoso", "https://dev.azure.com/contoso")
    }

    fn project() -> Project {
        Project {
            org_url: org().url,
            org_name: org().name,
            name: "Platform".into(),
            id: "project-1".into(),
            description: String::new(),
            visibility: "private".into(),
            last_update: None,
            selected: true,
        }
    }

    fn snapshot() -> Snapshot {
        let org = org();
        Snapshot {
            org_url: org.url.clone(),
            project: "Platform".into(),
            repos: vec![Repo {
                org_url: org.url.clone(),
                org_name: org.name,
                project: "Platform".into(),
                id: "repo-1".into(),
                name: "GatewayApi".into(),
                ..Repo::default()
            }],
            pipelines: vec![Pipeline {
                org_url: org.url.clone(),
                project: "Platform".into(),
                id: 101,
                name: "Catalog CI".into(),
                ..Pipeline::default()
            }],
            prs_open: vec![PullRequest {
                org_url: org.url.clone(),
                project: "Platform".into(),
                id: 7,
                repo: "GatewayApi".into(),
                title: "Restore the workspace".into(),
                ..PullRequest::default()
            }],
            prs_merged: vec![PullRequest {
                org_url: org.url.clone(),
                project: "Platform".into(),
                id: 8,
                repo: "GatewayApi".into(),
                title: "Earlier work".into(),
                ..PullRequest::default()
            }],
            ..Snapshot::default()
        }
    }

    fn seed(state: &mut State) {
        state.backend = None;
        state.orgs = vec![org()];
        state.projects = vec![project()];
        state.selected = [project().key()].into_iter().collect();
        let snapshot = snapshot();
        state.snapshots.insert(
            Snapshot::key(&snapshot.org_url, &snapshot.project),
            snapshot,
        );
    }

    fn pipeline_run(pipeline_id: i64, branch: &str) -> PipelineRun {
        PipelineRun {
            org_url: org().url,
            org_name: org().name,
            project: "Platform".into(),
            pipeline_id,
            pipeline_name: "Catalog CI".into(),
            id: 9_001,
            build_number: "20261129.1".into(),
            source_branch: branch.into(),
            repo: "GatewayApi".into(),
            ..PipelineRun::default()
        }
    }

    fn detail_run(status: &str, result: &str, records: Vec<TimelineRecord>) -> RunDetail {
        let mut run = pipeline_run(101, "main");
        run.status = status.into();
        run.result = result.into();
        RunDetail {
            run,
            records,
            fetched_at: now_iso(),
            error: None,
        }
    }

    fn timeline_record(
        id: &str,
        kind: &str,
        name: &str,
        result: &str,
        log_id: Option<i64>,
    ) -> TimelineRecord {
        TimelineRecord {
            id: id.into(),
            kind: kind.into(),
            name: name.into(),
            result: result.into(),
            log_id,
            ..TimelineRecord::default()
        }
    }

    fn cache_run_log(state: &mut State, detail: &RunDetail, log_id: i64, lines: &[&str]) {
        let cache = RunLogCache {
            fetched_at: now_iso(),
            lines: lines.iter().map(|line| (*line).to_string()).collect(),
        };
        let key = format!(
            "runlog|{}|{}|{}|{log_id}",
            detail.run.org_url, detail.run.project, detail.run.id
        );
        state
            .db
            .cache_put(&key, &serde_json::to_string(&cache).unwrap())
            .unwrap();
    }

    fn explorer_repo() -> Repo {
        Repo {
            org_url: org().url,
            org_name: org().name,
            project: "Platform".into(),
            id: "repo-files".into(),
            name: "Catalog".into(),
            default_branch: "main".into(),
            ..Repo::default()
        }
    }

    fn explorer_entry(path: &str, is_folder: bool) -> crate::explorer::RepoTreeEntry {
        crate::explorer::RepoTreeEntry {
            path: path.into(),
            name: path.rsplit('/').next().unwrap_or(path).into(),
            is_folder,
            ..crate::explorer::RepoTreeEntry::default()
        }
    }

    #[test]
    fn repository_explorer_defaults_to_the_default_branch() {
        let mut state = State::init();
        state.backend = None;
        let repo = explorer_repo();
        let explorer = state.ensure_repo_explorer(&repo);
        assert_eq!(
            explorer.reference,
            Some(RepoRef::new(RepoRefKind::Branch, "main"))
        );
        assert!(explorer.dirs.is_empty());
    }

    #[test]
    fn repository_explorer_ref_switch_clears_selection_and_ignores_stale_replies() {
        let mut state = State::init();
        state.backend = None;
        let repo = explorer_repo();
        let key = repo.key();
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries: vec![explorer_entry("/README.md", false)],
                truncated: false,
            },
        );
        explorer.selected = Some("/README.md".into());
        explorer.apply_file_result("/README.md", Ok(FileContent::text("# Catalog")));
        explorer.search = TextEdit::new("readme");
        explorer.begin_search("readme", repo_search_target(&repo));
        let old_generation = explorer.generation;
        state.repo_explorer.insert(key.clone(), explorer);

        state.select_repo_explorer_ref(&repo, RepoRefKind::Tag, "v1.0.0");
        let explorer = state.repo_explorer(&repo).expect("explorer");
        assert_eq!(
            explorer.reference,
            Some(RepoRef::new(RepoRefKind::Tag, "v1.0.0"))
        );
        assert_eq!(explorer.generation, old_generation.wrapping_add(1));
        assert!(explorer.selected.is_none());
        assert!(explorer.files.is_empty());
        assert!(explorer.expanded.is_empty());
        assert!(
            !explorer.search_is_current(),
            "a ref switch cancels the query walk"
        );

        let stale = Msg::RepoExplorerTree {
            repo_key: key,
            generation: old_generation,
            dir: "/".into(),
            result: Ok(RepoTreePage {
                entries: vec![explorer_entry("/stale.rs", false)],
                truncated: false,
            }),
        };
        assert!(!state.apply(stale));
        let explorer = state.repo_explorer(&repo).expect("explorer");
        assert!(
            explorer
                .dirs
                .get("/")
                .is_none_or(|dir| dir.entries.is_empty())
        );
    }

    #[test]
    fn repository_explorer_applies_current_tree_and_file_replies() {
        let mut state = State::init();
        state.backend = None;
        let repo = explorer_repo();
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries: vec![explorer_entry("/src", true)],
                truncated: false,
            },
        );
        let generation = explorer.generation;
        explorer.expanded.insert("/src".into());
        explorer.dirs.insert(
            "/src".into(),
            crate::explorer::RepoTreeDir {
                loading: true,
                ..crate::explorer::RepoTreeDir::default()
            },
        );
        state.repo_explorer.insert(repo.key(), explorer);

        assert!(state.apply(Msg::RepoExplorerTree {
            repo_key: repo.key(),
            generation,
            dir: "/src".into(),
            result: Ok(RepoTreePage {
                entries: vec![explorer_entry("/src/main.rs", false)],
                truncated: false,
            }),
        }));
        assert!(state.apply(Msg::RepoExplorerFile {
            repo_key: repo.key(),
            generation,
            path: "/src/main.rs".into(),
            result: Ok(FileContent::text("fn main() {}\n")),
        }));

        let explorer = state.repo_explorer(&repo).expect("explorer");
        assert_eq!(
            explorer
                .dir("/src")
                .expect("src dir")
                .entries
                .first()
                .map(|entry| entry.path.as_str()),
            Some("/src/main.rs")
        );
        assert_eq!(
            explorer
                .content("/src/main.rs")
                .and_then(|content| content.text.as_deref()),
            Some("fn main() {}\n")
        );
        assert!(!explorer.is_loading_file("/src/main.rs"));
    }

    #[test]
    fn repository_explorer_search_replies_advance_the_walk_from_poll() {
        let mut state = State::init();
        state.backend = None;
        let repo = explorer_repo();
        let key = repo.key();
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries: vec![
                    explorer_entry("/src", true),
                    explorer_entry("/README.md", false),
                ],
                truncated: false,
            },
        );
        explorer.search = TextEdit::new("widget");
        explorer.begin_search(
            "widget",
            crate::explorer::RepoSearchTarget {
                repo_key: key.clone(),
                org_url: repo.org_url.clone(),
                project: repo.project.clone(),
                repository: repo.name.clone(),
            },
        );
        let generation = explorer.generation;
        let pending = explorer.take_search_requests(crate::explorer::MAX_SEARCH_IN_FLIGHT);
        assert_eq!(pending, ["/src"]);
        state.repo_explorer.insert(key.clone(), explorer);

        assert!(state.apply(Msg::RepoExplorerTree {
            repo_key: key,
            generation,
            dir: "/src".into(),
            result: Ok(RepoTreePage {
                entries: vec![explorer_entry("/src/widget.rs", false)],
                truncated: false,
            }),
        }));

        let explorer = state.repo_explorer(&repo).expect("explorer");
        assert!(explorer.search_plan.pending.is_empty());
        assert!(explorer.search_plan.done);
        assert!(!explorer.is_expanded("/src"));
        assert_eq!(
            explorer
                .visible_rows_matching("widget")
                .rows
                .iter()
                .map(|row| row.path.as_str())
                .collect::<Vec<_>>(),
            ["/src", "/src/widget.rs"]
        );
    }

    #[test]
    fn repository_explorer_search_stops_at_the_visible_row_cap() {
        let mut state = State::init();
        state.backend = None;
        let repo = explorer_repo();
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries: vec![explorer_entry("/a", true), explorer_entry("/b", true)],
                truncated: false,
            },
        );
        for dir in ["/a", "/b"] {
            let entries = (0..crate::explorer::MAX_TREE_ENTRIES_PER_DIR)
                .map(|index| explorer_entry(&format!("{dir}/match-{index}.rs"), false))
                .collect();
            explorer.apply_tree_page(
                dir,
                RepoTreePage {
                    entries,
                    truncated: false,
                },
            );
        }
        assert_eq!(
            explorer.visible_rows_matching("match").rows.len(),
            crate::explorer::MAX_VISIBLE_ROWS
        );
        explorer.search = TextEdit::new("match");
        state.repo_explorer.insert(repo.key(), explorer);

        state.update_repo_explorer_search(&repo);
        let explorer = state.repo_explorer(&repo).expect("explorer");
        assert!(explorer.search_capped());
        assert!(!explorer.search_is_searching());
        assert_eq!(explorer.search_requests(), 0);
    }

    #[test]
    fn repository_explorer_clear_search_cancels_the_walk_and_keeps_expansion() {
        let mut state = State::init();
        state.backend = None;
        let repo = explorer_repo();
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries: vec![explorer_entry("/src", true)],
                truncated: false,
            },
        );
        explorer.expanded.insert("/src".into());
        explorer.search = TextEdit::new("widget");
        explorer.begin_search(
            "widget",
            crate::explorer::RepoSearchTarget {
                repo_key: repo.key(),
                org_url: repo.org_url.clone(),
                project: repo.project.clone(),
                repository: repo.name.clone(),
            },
        );
        let pending = explorer.take_search_requests(crate::explorer::MAX_SEARCH_IN_FLIGHT);
        assert_eq!(pending, ["/src"]);
        state.repo_explorer.insert(repo.key(), explorer);

        state.clear_repo_explorer_search(&repo);
        let explorer = state.repo_explorer(&repo).expect("explorer");
        assert!(explorer.search.text.is_empty());
        assert!(!explorer.search_is_current());
        assert!(explorer.search_plan.pending.is_empty());
        assert!(explorer.is_expanded("/src"));
        assert_eq!(
            explorer
                .visible_rows()
                .rows
                .iter()
                .map(|row| row.path.as_str())
                .collect::<Vec<_>>(),
            ["/src"]
        );
    }

    #[test]
    fn repository_explorer_respects_repository_sync_selection() {
        let mut state = State::init();
        state.backend = None;
        seed(&mut state);
        let repo = state
            .snapshot(&org().url, "Platform")
            .expect("snapshot")
            .repos
            .first()
            .cloned()
            .expect("fixture repo");
        state.set_repo_synced(
            &repo.org_url,
            &repo.project,
            &repo.name,
            false,
            std::slice::from_ref(&repo.name),
        );
        assert!(!state.repo_allowed(&repo.org_url, &repo.project, &repo.name));
        state.select_repo(&repo);
        assert!(state.selected_repo.is_none());
        assert!(state.repo_explorer(&repo).is_none());
    }

    #[test]
    fn repository_explorer_switching_repository_cancels_the_search_walk() {
        let mut state = State::init();
        state.backend = None;
        seed(&mut state);
        let snapshot_key = Snapshot::key(&org().url, "Platform");
        let mut snapshot = state.snapshots.remove(&snapshot_key).expect("snapshot");
        snapshot.repos.push(Repo {
            org_url: org().url,
            org_name: org().name,
            project: "Platform".into(),
            id: "repo-files".into(),
            name: "Catalog".into(),
            default_branch: "main".into(),
            ..Repo::default()
        });
        state.snapshots.insert(snapshot_key, snapshot);
        let repos = state
            .snapshot(&org().url, "Platform")
            .expect("snapshot")
            .repos
            .clone();
        let first = repos[0].clone();
        let second = repos[1].clone();

        state.select_repo(&first);
        {
            let explorer = state.ensure_repo_explorer(&first);
            explorer.apply_tree_page(
                "/",
                RepoTreePage {
                    entries: vec![explorer_entry("/src", true)],
                    truncated: false,
                },
            );
            explorer.search = TextEdit::new("widget");
            explorer.begin_search("widget", repo_search_target(&first));
            assert_eq!(explorer.take_search_requests(1), ["/src"]);
            assert!(explorer.search_is_current());
        }

        state.select_repo(&second);
        let explorer = state.repo_explorer(&first).expect("first explorer");
        assert!(
            !explorer.search_is_current(),
            "switching repositories cancels the old repository's walk"
        );
        assert!(explorer.search_plan.pending.is_empty());
    }

    #[test]
    fn repository_explorer_tab_switch_cancels_and_resumes_the_search_walk() {
        let mut state = State::init();
        state.backend = None;
        seed(&mut state);
        let repo = state
            .snapshot(&org().url, "Platform")
            .expect("snapshot")
            .repos
            .first()
            .cloned()
            .expect("fixture repo");
        state.select_repo(&repo);
        state.show_repo_files();
        {
            let explorer = state.ensure_repo_explorer(&repo);
            explorer.apply_tree_page(
                "/",
                RepoTreePage {
                    entries: vec![explorer_entry("/src", true)],
                    truncated: false,
                },
            );
            explorer.search = TextEdit::new("widget");
            explorer.begin_search("widget", repo_search_target(&repo));
            assert_eq!(explorer.take_search_requests(1), ["/src"]);
        }

        state.show_repo_pull_requests();
        let explorer = state.repo_explorer(&repo).expect("explorer");
        assert!(
            !explorer.search_is_current(),
            "the file browser's hidden walk is cancelled"
        );

        state.show_repo_files();
        let explorer = state.repo_explorer(&repo).expect("explorer");
        assert!(
            explorer.search_is_current(),
            "returning to Browse files resumes the saved query"
        );
        assert!(explorer.search_requests() > 0);
    }

    #[test]
    fn repository_explorer_selection_loads_once_from_the_cache() {
        let mut state = State::init();
        state.backend = None;
        let repo = explorer_repo();
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries: vec![
                    explorer_entry("/src", true),
                    explorer_entry("/README.md", false),
                ],
                truncated: false,
            },
        );
        state.repo_explorer.insert(repo.key(), explorer);

        assert!(state.move_repo_explorer_selection(&repo, 1));
        assert_eq!(
            state
                .repo_explorer(&repo)
                .expect("explorer")
                .selected
                .as_deref(),
            Some("/src")
        );
        assert!(state.activate_repo_explorer_selection(&repo));
        assert!(
            state
                .repo_explorer(&repo)
                .expect("explorer")
                .is_expanded("/src")
        );

        state.select_repo_explorer_file(&repo, "/README.md");
        let explorer = state.repo_explorer(&repo).expect("explorer");
        assert_eq!(explorer.selected.as_deref(), Some("/README.md"));
        assert!(
            explorer
                .file_error("/README.md")
                .is_some_and(|error| error.contains("No Azure DevOps provider"))
        );

        // A second selection does not leave a second request pending after the provider error.
        state.select_repo_explorer_file(&repo, "/README.md");
        assert!(
            !state
                .repo_explorer(&repo)
                .expect("explorer")
                .is_loading_file("/README.md")
        );
    }

    #[test]
    fn unseen_prs_are_new_and_opening_them_marks_them_read() {
        let mut state = State::init();
        seed(&mut state);

        let activity = state.pr_activity();
        assert_eq!(activity.len(), 2);
        assert!(activity.iter().all(|row| row.kind == PrActivityKind::New));
        assert_eq!(state.new_pr_count(), 2);
        assert_eq!(state.updated_pr_count(), 0);
        assert_eq!(state.unread_pr_count(), 2);

        let opened = activity[0].pr.clone();
        state.select_pr(&opened);
        assert_eq!(state.unread_pr_count(), 1);
        assert!(
            state
                .pr_activity()
                .iter()
                .all(|row| row.pr.key() != opened.key())
        );

        let seen = state
            .db
            .load_pr_seen()
            .unwrap()
            .into_iter()
            .find(|row| row.key() == opened.key())
            .expect("opening a PR persists its seen state");
        assert_eq!(seen.fingerprint, opened.fingerprint());

        // Re-opening an unchanged PR does not create a new unread row.
        state.select_pr(&opened);
        assert_eq!(state.unread_pr_count(), 1);
    }

    #[test]
    fn a_meaningful_change_turns_a_read_pr_into_updated() {
        let mut state = State::init();
        seed(&mut state);
        let pr = state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter())
            .next()
            .cloned()
            .expect("seeded PR");
        // Start from an entirely read inbox so the only remaining row is the changed PR.
        let unread: Vec<PullRequest> = state
            .pr_activity()
            .into_iter()
            .map(|activity| activity.pr)
            .collect();
        for row in unread {
            state.mark_pr_seen(&row);
        }
        state.select_pr(&pr);
        assert!(state.pr_activity().is_empty());
        assert_eq!(state.updated_pr_count(), 0);

        let changed = PullRequest {
            title: "Restore the workspace after sign-in".into(),
            updated: "2026-11-30T09:00:00Z".into(),
            reviewers: vec![crate::model::Reviewer {
                id: "id-alex".into(),
                name: "Alex Morgan".into(),
                unique_name: "alex@contoso.com".into(),
                vote: 10,
                required: true,
            }],
            ..pr.clone()
        };
        for snapshot in state.snapshots.values_mut() {
            if let Some(row) = snapshot
                .prs_open
                .iter_mut()
                .find(|row| row.key() == pr.key())
            {
                *row = changed.clone();
            }
        }

        let activity = state.pr_activity();
        assert_eq!(activity.len(), 1);
        assert_eq!(activity[0].kind, PrActivityKind::Updated);
        assert_eq!(state.updated_pr_count(), 1);

        // Opening the updated revision makes it read again.
        state.select_pr(&changed);
        assert!(state.pr_activity().is_empty());
        assert_eq!(state.unread_pr_count(), 0);
    }

    #[test]
    fn pr_activity_ignores_repositories_excluded_from_sync() {
        let mut state = State::init();
        seed(&mut state);
        assert_eq!(state.unread_pr_count(), 2);

        state.set_repo_synced(
            &org().url,
            "Platform",
            "GatewayApi",
            false,
            &["GatewayApi".into()],
        );
        assert_eq!(state.unread_pr_count(), 0);
        assert!(state.pr_activity().is_empty());

        state.set_repo_synced(
            &org().url,
            "Platform",
            "GatewayApi",
            true,
            &["GatewayApi".into()],
        );
        assert_eq!(state.unread_pr_count(), 2);
    }

    #[test]
    fn dashboard_favourites_respect_selection_and_sync() {
        let mut state = State::init();
        crate::fixtures::dashboard(&mut state);
        state.favorites.push(Favorite {
            kind: "repo".into(),
            org_url: "https://dev.azure.com/removed".into(),
            project: "Gone".into(),
            item_id: "repo-gone".into(),
            name: "GoneRepo".into(),
        });
        state.favorites.push(Favorite {
            kind: "project".into(),
            org_url: "https://dev.azure.com/contoso".into(),
            project: "Platform".into(),
            item_id: "proj-platform".into(),
            name: "Platform".into(),
        });

        let favourites = state.dashboard_favourites();
        assert_eq!(
            favourites.len(),
            4,
            "removed projects and legacy project favourites are skipped"
        );
        assert!(
            favourites
                .iter()
                .all(|favorite| matches!(favorite.kind.as_str(), "repo" | "pipeline"))
        );

        let mobile = state
            .projects
            .iter()
            .find(|project| project.name == "Mobile")
            .map(Project::key)
            .expect("fixture Mobile");
        state.selected.remove(&mobile);
        assert!(
            state
                .dashboard_favourites()
                .iter()
                .all(|favorite| favorite.project != "Mobile"),
            "favourites from deselected projects are ignored"
        );

        let catalog = state
            .favorites
            .iter()
            .find(|favorite| favorite.kind == "repo" && favorite.name == "Catalog")
            .cloned()
            .expect("fixture Catalog favourite");
        assert!(
            state
                .dashboard_favourites()
                .iter()
                .any(|favorite| favorite.key() == catalog.key())
        );
        state.set_repo_synced(
            &catalog.org_url,
            &catalog.project,
            &catalog.name,
            false,
            &["Catalog".into(), "Catalog extra".into()],
        );
        assert!(
            state
                .dashboard_favourites()
                .iter()
                .all(|favorite| favorite.key() != catalog.key()),
            "a repository excluded from sync is never shown"
        );
        assert!(
            state
                .dashboard_favourites()
                .iter()
                .any(|favorite| favorite.kind == "pipeline" && favorite.name == "Catalog CI"),
            "pipeline favourites are independent of repository sync"
        );
    }

    #[test]
    fn dashboard_my_pull_requests_are_mine_open_sorted_and_synced() {
        let mut state = State::init();
        crate::fixtures::dashboard(&mut state);

        let mine = state.dashboard_my_pull_requests();
        assert!(!mine.is_empty(), "the fixture has a PR authored by Alex");
        assert!(
            mine.iter()
                .all(|pr| pr.is_active() && pr.is_mine(state.env.user.as_ref()))
        );
        assert!(
            mine.windows(2)
                .all(|pair| pair[0].updated >= pair[1].updated),
            "my pull requests are newest-updated first"
        );

        let mut newer = mine[0].clone();
        newer.id = 99_991;
        newer.title = "test: a newer update".into();
        newer.updated = crate::model::now_iso();
        state
            .snapshots
            .get_mut(&Snapshot::key(&newer.org_url, &newer.project))
            .expect("snapshot")
            .prs_open
            .push(newer.clone());
        let first = state.dashboard_my_pull_requests()[0].clone();
        assert_eq!(first.id, newer.id, "the newest update sorts first");

        state.set_repo_synced(
            &newer.org_url,
            &newer.project,
            &newer.repo,
            false,
            &[newer.repo.clone()],
        );
        assert!(
            state
                .dashboard_my_pull_requests()
                .iter()
                .all(|pr| pr.repo != newer.repo),
            "repositories excluded from sync contribute no pull requests"
        );

        state.env.user = None;
        assert!(
            state.dashboard_my_pull_requests().is_empty(),
            "without a current user there are no 'my' pull requests"
        );
    }

    #[test]
    fn dashboard_my_pr_navigates_to_its_cached_repository_and_back() {
        let mut state = State::init();
        crate::fixtures::dashboard(&mut state);
        let pr = state.dashboard_my_pull_requests()[0].clone();
        let repo = state
            .repo_for_pr(&pr)
            .cloned()
            .expect("cached repository for my PR");
        let repo_key = repo.key();
        let pr_key = pr.key();

        state.repo_pr_filter = RepoPrFilter::Merged;
        assert!(state.open_pr_in_repository(&pr));
        assert_eq!(state.screen, Screen::Repositories);
        assert_eq!(state.scope_org.as_deref(), Some(pr.org_url.as_str()));
        assert_eq!(state.scope_project.as_deref(), Some(pr.project.as_str()));
        assert_eq!(state.selected_repo.as_deref(), Some(repo_key.as_str()));
        assert_eq!(
            state.repo_mode,
            RepoMode::PullRequests,
            "the repository PR mode is active"
        );
        assert_eq!(state.selected_pr.as_deref(), Some(pr_key.as_str()));
        assert_eq!(
            state.repo_pr_filter,
            RepoPrFilter::All,
            "a merged-only queue is widened for the open PR"
        );

        state.go_back();
        assert_eq!(state.screen, Screen::Dashboard);
        assert!(state.selected_pr.is_none());
        assert_eq!(state.repo_mode, RepoMode::Overview);

        let mut missing = State::init();
        crate::fixtures::dashboard(&mut missing);
        let pr = missing.dashboard_my_pull_requests()[0].clone();
        let repo = missing
            .repo_for_pr(&pr)
            .cloned()
            .expect("cached repository for my PR");
        missing
            .snapshots
            .get_mut(&Snapshot::key(&pr.org_url, &pr.project))
            .expect("fixture snapshot")
            .repos
            .retain(|candidate| candidate.key() != repo.key());
        assert!(
            !missing.open_pr_in_repository(&pr),
            "a missing cached repository returns false"
        );
        assert_eq!(missing.screen, Screen::Dashboard);
        assert!(missing.selected_repo.is_none());
        assert!(missing.selected_pr.is_none());
    }

    #[test]
    fn dashboard_active_release_candidates_exclude_superseded_versions() {
        let mut state = State::init();
        crate::fixtures::releases(&mut state);
        let versions = |state: &State| -> Vec<String> {
            state
                .dashboard_active_releases()
                .into_iter()
                .map(|release| release.version.clone())
                .collect()
        };
        assert_eq!(versions(&state), ["2.10.0"]);

        state.releases.releases.insert(
            0,
            ReleaseManifest {
                version: "2.11.0".into(),
                platform_helm_version: "5.0.0".into(),
                ..ReleaseManifest::default()
            },
        );
        assert!(
            state.dashboard_active_releases().is_empty(),
            "a newer stable release supersedes the older candidate"
        );

        state.releases.releases.insert(
            0,
            ReleaseManifest {
                version: "2.12.0".into(),
                platform_helm_version: "5.1.0-rc.1".into(),
                ..ReleaseManifest::default()
            },
        );
        assert_eq!(versions(&state), ["2.12.0"]);

        state
            .releases
            .releases
            .retain(|release| !release.is_stable());
        assert_eq!(
            versions(&state),
            ["2.12.0", "2.10.0"],
            "without a stable release every candidate is still active"
        );
    }

    #[test]
    fn dashboard_poll_drives_release_list_loading() {
        let mut state = State::init();
        state.screen = Screen::Dashboard;
        state.releases.releases.clear();
        state.releases.loading = false;
        state.next_release_refresh = None;
        let mut tx = Tx::default();

        state.poll(10.0, &mut tx);

        assert!(
            state.next_release_refresh.is_some_and(|next| next > 10.0),
            "the poll path, not render, arms the shared release-list load"
        );
    }

    #[test]
    fn only_running_checks_and_runs_get_the_fast_poll() {
        let mut state = State::init();
        crate::fixtures::pull_requests(&mut state);
        let mut tx = Tx::default();

        // The fixture PR has a queued "Required reviewers" check.
        state.next_running_checks_refresh = Some(15.0);
        state.poll(15.0, &mut tx);
        assert_eq!(
            state.next_running_checks_refresh,
            Some(30.0),
            "queued checks arm the next fast check poll"
        );
        for policy in &mut state.pr_detail.as_mut().expect("detail").policies {
            policy.status = "approved".into();
        }
        state.poll(30.0, &mut tx);
        assert_eq!(
            state.next_running_checks_refresh, None,
            "settled checks stop the fast poll"
        );

        crate::fixtures::pipelines_overview(&mut state);
        assert!(
            state
                .scoped_snapshots()
                .iter()
                .any(|snapshot| snapshot.running_runs().next().is_some()),
            "the pipeline fixture has a running run"
        );
        state.next_running_runs_refresh = Some(15.0);
        state.poll(15.0, &mut tx);
        assert_eq!(
            state.next_running_runs_refresh,
            Some(30.0),
            "running pipeline runs arm the next fast run poll"
        );
        for snapshot in state.snapshots.values_mut() {
            for run in &mut snapshot.runs {
                if run.running() {
                    run.status = "completed".into();
                }
            }
        }
        state.poll(30.0, &mut tx);
        assert_eq!(
            state.next_running_runs_refresh, None,
            "settled pipelines stop the fast run poll"
        );
    }

    #[test]
    fn a_run_list_refresh_keeps_the_rest_of_the_snapshot() {
        let mut state = State::init();
        crate::fixtures::pipelines_overview(&mut state);
        let key = state
            .snapshots
            .values()
            .find(|snapshot| !snapshot.runs.is_empty())
            .map(|snapshot| Snapshot::key(&snapshot.org_url, &snapshot.project))
            .expect("fixture snapshot");
        let open_prs = state.snapshots[&key].prs_open.len();
        let repos = state.snapshots[&key].repos.len();
        state.running_runs_in_flight.insert(key.clone());

        assert!(state.apply(Msg::RunsRefreshed {
            key: key.clone(),
            result: Ok(vec![PipelineRun {
                id: 999,
                status: "completed".into(),
                ..PipelineRun::default()
            }]),
        }));

        let snapshot = &state.snapshots[&key];
        assert_eq!(snapshot.runs.len(), 1);
        assert_eq!(snapshot.prs_open.len(), open_prs);
        assert_eq!(snapshot.repos.len(), repos);
        assert!(!state.running_runs_in_flight.contains(&key));
    }

    #[test]
    fn quiet_running_check_failures_keep_the_last_good_policies() {
        let mut state = State::init();
        crate::fixtures::pull_requests(&mut state);
        let key = state.selected_pr.clone().expect("selected PR");
        let policies = state
            .pr_detail
            .as_ref()
            .map(|detail| detail.policies.len())
            .unwrap_or_default();
        state.running_checks_in_flight.insert(key.clone());

        assert!(state.apply(Msg::Policies {
            key: key.clone(),
            cache_key: "policies|test".into(),
            result: Err("offline".into()),
            quiet: true,
        }));

        let detail = state.pr_detail.as_ref().expect("detail");
        assert_eq!(detail.policies.len(), policies);
        assert!(
            detail.error.is_none(),
            "a background check failure keeps the rendered policies"
        );
        assert!(!state.running_checks_in_flight.contains(&key));
    }

    #[test]
    fn mark_all_read_and_unread_round_trip() {
        let mut state = State::init();
        crate::fixtures::pull_requests(&mut state);
        assert_eq!(state.unread_pr_count(), 9);
        assert!(!state.has_seen_prs());

        assert_eq!(state.mark_all_prs_read(), 9);
        assert_eq!(state.unread_pr_count(), 0);
        assert!(state.has_seen_prs());
        assert_eq!(state.db.load_pr_seen().expect("seen rows").len(), 9);

        assert_eq!(state.mark_all_prs_unread(), 9);
        assert_eq!(state.unread_pr_count(), 9);
        assert!(!state.has_seen_prs());
        assert!(state.db.load_pr_seen().expect("seen rows").is_empty());
        assert_eq!(state.mark_all_prs_unread(), 0);
    }

    #[test]
    fn pr_activity_counts_match_the_snapshot_fixture() {
        let mut state = State::init();
        crate::fixtures::pull_requests(&mut state);
        assert_eq!(state.new_pr_count(), 9);
        assert_eq!(state.updated_pr_count(), 0);
        assert_eq!(state.unread_pr_count(), 9);
        assert_eq!(
            state.new_pr_activity().len() + state.updated_pr_activity().len(),
            state.pr_activity().len(),
            "group lists partition the unread inbox"
        );
    }

    #[test]
    fn navigation_history_walks_back_and_forward_and_clears_on_new_navigation() {
        let mut state = State::init();
        seed(&mut state);
        state.set_screen(Screen::Dashboard);
        assert!(!state.can_go_back());
        assert!(!state.can_go_forward());

        state.set_screen(Screen::Repositories);
        let repo = state
            .snapshot(&org().url, "Platform")
            .expect("seeded snapshot")
            .repos[0]
            .clone();
        let repo_key = repo.key();
        assert_eq!(state.selected_repo.as_deref(), Some(repo_key.as_str()));

        let pr = state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter())
            .next()
            .cloned()
            .expect("seeded PR");
        let pr_key = pr.key();
        state.set_screen(Screen::PullRequests);
        state.select_project(org().url, "Platform".into());
        state.pr_view = PrView::Review;
        state.pr_repo = Some("GatewayApi".into());
        state.pr_author = Some("alex@contoso.com".into());
        state.select_pr(&pr);
        assert_eq!(state.screen, Screen::PullRequests);
        assert_eq!(state.selected_pr.as_deref(), Some(pr_key.as_str()));

        // Back to the repository, keeping the forward entry available.
        state.go_back();
        assert_eq!(state.screen, Screen::Repositories);
        assert_eq!(state.selected_repo.as_deref(), Some(repo_key.as_str()));
        assert!(state.selected_pr.is_none());
        assert!(state.pr_detail.is_none());
        assert_eq!(state.pr_view, PrView::Open);
        assert!(state.pr_repo.is_none());
        assert!(state.pr_author.is_none());
        assert!(state.can_go_back());
        assert!(state.can_go_forward());

        // Back to the starting dashboard.
        state.go_back();
        assert_eq!(state.screen, Screen::Dashboard);
        assert!(state.selected_repo.is_none());
        assert!(!state.can_go_back());

        // Forward replays both locations, reopening the PR detail through the normal path.
        state.go_forward();
        assert_eq!(state.screen, Screen::Repositories);
        assert_eq!(state.selected_repo.as_deref(), Some(repo_key.as_str()));
        state.go_forward();
        assert_eq!(state.screen, Screen::PullRequests);
        assert_eq!(state.selected_pr.as_deref(), Some(pr_key.as_str()));
        assert_eq!(state.pr_view, PrView::Review);
        assert_eq!(state.pr_repo.as_deref(), Some("GatewayApi"));
        assert_eq!(state.pr_author.as_deref(), Some("alex@contoso.com"));
        assert_eq!(
            state.pr_detail.as_ref().map(|detail| detail.key.as_str()),
            Some(pr_key.as_str())
        );
        assert!(!state.can_go_forward());

        // A new navigation after going back drops the old forward stack.
        state.go_back();
        state.go_back();
        state.go_forward();
        assert!(state.can_go_forward());
        state.set_screen(Screen::Pipelines);
        state.commit_navigation();
        assert_eq!(state.screen, Screen::Pipelines);
        assert!(!state.can_go_forward());
        assert!(state.can_go_back());
    }

    #[test]
    fn history_drops_missing_prs_and_never_restores_setup() {
        let mut state = State::init();
        seed(&mut state);
        state.set_screen(Screen::Dashboard);
        state.commit_navigation();
        state.set_screen(Screen::Repositories);
        state.commit_navigation();

        let pr = state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter())
            .next()
            .cloned()
            .expect("seeded PR");
        state.set_screen(Screen::PullRequests);
        state.select_pr(&pr);
        state.commit_navigation();

        // The PR disappears from the refreshed snapshots before Forward replays it.
        for snapshot in state.snapshots.values_mut() {
            snapshot.prs_open.retain(|row| row.key() != pr.key());
            snapshot.prs_merged.retain(|row| row.key() != pr.key());
        }
        state.go_back();
        assert_eq!(state.screen, Screen::Repositories);
        state.go_forward();
        assert_eq!(state.screen, Screen::PullRequests);
        assert!(state.selected_pr.is_none());
        assert!(state.pr_detail.is_none());

        // Setup is onboarding: it is never a recorded or restorable workspace.
        state.set_screen(Screen::Setup);
        state.commit_navigation();
        assert_eq!(state.screen, Screen::Setup);
        assert!(!state.can_go_back());
        assert!(!state.can_go_forward());
    }

    #[test]
    fn navigation_history_is_capped() {
        let mut state = State::init();
        seed(&mut state);
        state.set_screen(Screen::Dashboard);
        state.commit_navigation();
        for index in 0..HISTORY_LIMIT + 10 {
            state.set_screen(if index % 2 == 0 {
                Screen::Pipelines
            } else {
                Screen::Dashboard
            });
            state.commit_navigation();
        }
        assert_eq!(state.history.len(), HISTORY_LIMIT);
        assert_eq!(state.history_index, HISTORY_LIMIT - 1);
        assert!(state.can_go_back());
        assert!(!state.can_go_forward());
    }

    #[test]
    fn ui_session_json_round_trips_and_stays_compact() {
        let session = UiSession {
            screen: Some(Screen::PullRequests),
            scope_org: Some(org().url),
            scope_project: Some("Platform".into()),
            pr_view: Some(PrView::Review),
            pr_repo: Some("GatewayApi".into()),
            pr_author: Some("alex@contoso.com".into()),
            selected_repo: Some("https://dev.azure.com/contoso|Platform|repo-1".into()),
            selected_pipeline: Some("https://dev.azure.com/contoso|Platform|101".into()),
            selected_pr: Some("https://dev.azure.com/contoso|Platform|7".into()),
            selected_release: Some("2.9.0".into()),
            repo_pr_list: None,
            repo_mode: Some(RepoMode::PullRequests),
            expanded_orgs: Some(vec![org().url]),
        };
        let json = serde_json::to_string(&session).expect("session json");
        assert!(
            json.len() < 700,
            "session payload should stay small: {}",
            json.len()
        );
        assert!(json.contains("\"screen\":\"pull_requests\""));
        assert!(json.contains("\"pr_view\":\"review\""));
        assert!(!json.contains("search"));
        assert!(!json.contains("palette"));
        assert!(!json.contains("token"));
        assert!(!json.contains("history"));
        assert_eq!(serde_json::from_str::<UiSession>(&json).unwrap(), session);

        // Older payloads may be missing fields; unknown screens are rejected for a clean reset.
        let partial: UiSession =
            serde_json::from_str(r#"{"screen":"pipelines","pr_view":"merged"}"#).unwrap();
        assert_eq!(partial.screen, Some(Screen::Pipelines));
        assert_eq!(partial.pr_view, Some(PrView::Merged));
        assert_eq!(partial.selected_pr, None);
        assert!(serde_json::from_str::<UiSession>(r#"{"screen":"galaxy"}"#).is_err());
    }

    #[test]
    fn session_validation_keeps_current_selections_and_drops_stale_ones() {
        let org = org();
        let snapshot = snapshot();
        let snapshots = HashMap::from([(
            Snapshot::key(&snapshot.org_url, &snapshot.project),
            snapshot,
        )]);
        let orgs = vec![org.clone()];
        let projects = vec![project()];
        let selected: HashSet<String> = [project().key()].into_iter().collect();

        let repo_key = "https://dev.azure.com/contoso|Platform|repo-1";
        let pipeline_key = "https://dev.azure.com/contoso|Platform|101";
        let merged_key = "https://dev.azure.com/contoso|Platform|8";

        let valid = UiSession {
            screen: Some(Screen::Repositories),
            scope_org: Some(org.url.clone()),
            scope_project: Some("Platform".into()),
            pr_view: Some(PrView::Merged),
            pr_repo: Some("GatewayApi".into()),
            pr_author: Some("alex@contoso.com".into()),
            selected_repo: Some(repo_key.into()),
            selected_pipeline: Some(pipeline_key.into()),
            selected_pr: Some(merged_key.into()),
            selected_release: Some("2.9.0".into()),
            repo_pr_list: None,
            repo_mode: Some(RepoMode::PullRequests),
            expanded_orgs: Some(vec![org.url.clone(), "https://dev.azure.com/gone".into()]),
        };
        let kept = validate_session(valid, &orgs, &projects, &selected, &snapshots);
        assert_eq!(kept.screen, Some(Screen::Repositories));
        assert_eq!(kept.scope_org.as_deref(), Some(org.url.as_str()));
        assert_eq!(kept.scope_project.as_deref(), Some("Platform"));
        assert_eq!(kept.pr_view, Some(PrView::Merged));
        assert_eq!(kept.selected_repo.as_deref(), Some(repo_key));
        assert_eq!(kept.selected_pipeline.as_deref(), Some(pipeline_key));
        assert_eq!(kept.selected_pr.as_deref(), Some(merged_key));
        assert_eq!(kept.selected_release.as_deref(), Some("2.9.0"));
        assert_eq!(kept.expanded_orgs, Some(vec![org.url.clone()]));

        let stale = UiSession {
            screen: Some(Screen::Setup),
            scope_org: Some("https://dev.azure.com/gone".into()),
            scope_project: Some("Gone".into()),
            selected_repo: Some("https://dev.azure.com/gone|Gone|repo".into()),
            selected_pipeline: Some("https://dev.azure.com/gone|Gone|1".into()),
            selected_pr: Some("https://dev.azure.com/gone|Gone|7".into()),
            expanded_orgs: Some(vec!["https://dev.azure.com/gone".into()]),
            ..UiSession::default()
        };
        let dropped = validate_session(stale, &orgs, &projects, &selected, &snapshots);
        assert_eq!(dropped.screen, Some(Screen::Dashboard));
        assert_eq!(dropped.scope_org, None);
        assert_eq!(dropped.scope_project, None);
        assert_eq!(dropped.selected_repo, None);
        assert_eq!(dropped.selected_pipeline, None);
        assert_eq!(dropped.selected_pr, None);
        assert_eq!(dropped.expanded_orgs, Some(vec![]));

        // A saved scope that no longer belongs to a selected project is dropped on its own.
        let unselected = UiSession {
            screen: Some(Screen::Pipelines),
            scope_org: Some(org.url.clone()),
            scope_project: Some("Platform".into()),
            ..UiSession::default()
        };
        let dropped = validate_session(unselected, &orgs, &projects, &HashSet::new(), &snapshots);
        assert_eq!(dropped.screen, Some(Screen::Setup));
        assert_eq!(dropped.scope_org.as_deref(), Some(org.url.as_str()));
        assert_eq!(dropped.scope_project, None);
        assert_eq!(dropped.selected_pr, None);
        assert_eq!(dropped.selected_repo, None);
        assert_eq!(dropped.selected_pipeline, None);
    }

    #[test]
    fn session_changes_are_written_once_to_the_pref() {
        let mut state = State::init();
        state.screen = Screen::PullRequests;
        state.scope_org = Some(org().url);
        state.scope_project = Some("Platform".into());
        state.pr_view = PrView::Review;
        state.pr_repo = Some("GatewayApi".into());
        state.pr_author = Some("alex@contoso.com".into());
        state.selected_pr = Some("https://dev.azure.com/contoso|Platform|7".into());
        state.expanded_orgs = [org().url].into_iter().collect();

        state.persist_session();
        let payload = state.db.pref(SESSION_PREF).unwrap().expect("session pref");
        let saved: UiSession = serde_json::from_str(&payload).unwrap();
        assert_eq!(saved.screen, Some(Screen::PullRequests));
        assert_eq!(saved.pr_view, Some(PrView::Review));
        assert_eq!(saved.scope_org.as_deref(), Some(org().url.as_str()));
        assert_eq!(saved.pr_repo.as_deref(), Some("GatewayApi"));
        assert_eq!(
            saved.selected_pr.as_deref(),
            Some("https://dev.azure.com/contoso|Platform|7")
        );
        assert_eq!(saved.expanded_orgs, Some(vec![org().url]));

        // Unchanged state skips SQLite entirely, even if something else rewrote the pref.
        state.db.set_pref(SESSION_PREF, "sentinel").unwrap();
        state.persist_session();
        assert_eq!(
            state.db.pref(SESSION_PREF).unwrap().as_deref(),
            Some("sentinel")
        );

        state.pr_view = PrView::Merged;
        state.persist_session();
        let updated = state.db.pref(SESSION_PREF).unwrap().expect("updated pref");
        assert!(updated.contains("\"pr_view\":\"merged\""));

        // Setup is onboarding, never a saved workspace.
        state.screen = Screen::Setup;
        state.db.set_pref(SESSION_PREF, "sentinel").unwrap();
        state.persist_session();
        assert_eq!(
            state.db.pref(SESSION_PREF).unwrap().as_deref(),
            Some("sentinel")
        );
    }

    #[test]
    fn palette_state_opens_clean_and_closes_without_navigating() {
        let mut state = State::init();
        seed(&mut state);
        state.screen = Screen::Pipelines;
        state.palette = TextEdit::new("stale");
        state.palette_index = 4;

        state.open_palette();
        assert!(state.palette_open);
        assert!(state.palette.text.is_empty());
        assert_eq!(state.palette_index, 0);
        assert_eq!(state.screen, Screen::Pipelines);

        state.palette = TextEdit::new("catalog");
        state.palette_index = 3;
        state.close_palette();
        assert!(!state.palette_open);
        assert!(state.palette.text.is_empty());
        assert_eq!(state.palette_index, 0);
        assert_eq!(state.screen, Screen::Pipelines);
    }

    #[test]
    fn palette_actions_use_the_normal_selectors_and_history() {
        let mut state = State::init();
        seed(&mut state);
        state.set_screen(Screen::Dashboard);
        state.commit_navigation();
        let mut tx = Tx::default();

        let repo = state
            .snapshot(&org().url, "Platform")
            .expect("seeded snapshot")
            .repos[0]
            .clone();
        state.open_palette();
        state.execute_palette_item(&PaletteItem::Repository(Box::new(repo.clone())), &mut tx);
        assert_eq!(state.screen, Screen::Repositories);
        assert_eq!(state.selected_repo.as_deref(), Some(repo.key().as_str()));
        assert!(!state.palette_open);

        let pr = state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_merged.iter())
            .next()
            .cloned()
            .expect("seeded merged PR");
        state.open_palette();
        state.execute_palette_item(&PaletteItem::PullRequest(Box::new(pr.clone())), &mut tx);
        assert_eq!(state.screen, Screen::PullRequests);
        assert_eq!(state.pr_view, PrView::Merged);
        assert_eq!(state.selected_pr.as_deref(), Some(pr.key().as_str()));

        let pipeline = state
            .snapshot(&org().url, "Platform")
            .expect("seeded snapshot")
            .pipelines[0]
            .clone();
        state.open_palette();
        state.execute_palette_item(&PaletteItem::Pipeline(Box::new(pipeline.clone())), &mut tx);
        assert_eq!(state.screen, Screen::Pipelines);
        assert_eq!(
            state.selected_pipeline.as_deref(),
            Some(pipeline.key().as_str())
        );
        assert!(state.can_go_back());
    }

    #[test]
    fn restored_pr_selection_loads_detail_like_a_click() {
        let mut state = State::init();
        seed(&mut state);
        let key = "https://dev.azure.com/contoso|Platform|7";
        state.restore_session(UiSession {
            screen: Some(Screen::PullRequests),
            selected_pr: Some(key.into()),
            ..UiSession::default()
        });
        assert_eq!(state.screen, Screen::PullRequests);
        assert_eq!(state.selected_pr.as_deref(), Some(key));
        assert!(state.pr_detail.is_none());

        state.restore_pr_detail();
        let detail = state.pr_detail.as_ref().expect("restored PR detail");
        assert_eq!(detail.key, key);

        // A second setup pass must not reset the detail that is already showing.
        state.pr_detail.as_mut().unwrap().policies = vec![Policy {
            name: "Restored check".into(),
            kind: "Build".into(),
            status: "approved".into(),
            blocking: true,
            detail: String::new(),
            evaluation_id: String::new(),
            build_id: None,
        }];
        state.restore_pr_detail();
        let detail = state.pr_detail.as_ref().expect("detail still present");
        assert_eq!(detail.policies.len(), 1);
        assert_eq!(detail.policies[0].name, "Restored check");

        // A stale key is already filtered out before setup runs.
        state.restore_session(UiSession {
            screen: Some(Screen::PullRequests),
            selected_pr: Some("https://dev.azure.com/contoso|Platform|999".into()),
            ..UiSession::default()
        });
        assert_eq!(state.selected_pr, None);
        state.restore_pr_detail();
        assert!(state.pr_detail.is_none());
    }

    #[test]
    fn startup_preference_restores_the_last_screen_or_opens_dashboard() {
        let mut state = State::init();
        seed(&mut state);
        state.restore_session(UiSession {
            screen: Some(Screen::Pipelines),
            selected_pipeline: Some("https://dev.azure.com/contoso|Platform|101".into()),
            ..UiSession::default()
        });
        state.startup_screen = StartupScreen::Restore;
        state.apply_startup_screen();
        assert_eq!(state.screen, Screen::Pipelines);
        assert!(state.selected_pipeline.is_some());

        state.restore_session(UiSession {
            screen: Some(Screen::PullRequests),
            selected_pr: Some("https://dev.azure.com/contoso|Platform|7".into()),
            ..UiSession::default()
        });
        state.startup_screen = StartupScreen::Dashboard;
        state.apply_startup_screen();
        assert_eq!(state.screen, Screen::Dashboard);
        assert_eq!(state.selected_pr, None);
        assert!(state.pr_detail.is_none());
    }

    #[test]
    fn repository_overview_applies_matching_readme() {
        let mut state = State::init();
        let repo = snapshot().repos[0].clone();
        let key = repo.key();
        state.repo_overview.insert(
            key.clone(),
            RepoOverviewState {
                key: key.clone(),
                request: 7,
                loading: true,
                ..RepoOverviewState::default()
            },
        );
        assert!(state.apply(Msg::RepoOverview {
            key: key.clone(),
            request: 7,
            readme: Ok(Some(RepoReadme {
                path: "/README.md".into(),
                content: "# Gateway".into(),
                truncated: false,
            })),
        }));
        let overview = state.repo_overview.get(&key).expect("overview cache");
        assert!(!overview.loading);
        assert_eq!(
            overview.readme.as_ref().map(|readme| readme.path.as_str()),
            Some("/README.md")
        );
        assert!(overview.readme_error.is_none());
        assert!(overview.loaded_at.is_some());

        // A stale reply from the previous request cannot replace the fresh result.
        assert!(!state.apply(Msg::RepoOverview {
            key,
            request: 6,
            readme: Err("stale README failure".into()),
        }));
        let overview = state.repo_overview.values().next().expect("overview cache");
        assert!(overview.readme_error.is_none());
    }

    #[test]
    fn fresh_branch_cache_renders_without_a_backend() {
        let mut state = State::init();
        state.backend = None;
        let org_url = org().url;
        let cache = BranchCache {
            fetched_at: now_iso(),
            branches: vec!["main".into(), "feature/login".into()],
        };
        state
            .db
            .cache_put(
                &format!("branches|{org_url}|Platform|GatewayApi"),
                &serde_json::to_string(&cache).unwrap(),
            )
            .unwrap();

        state.load_repo_branches(&org_url, "Platform", "GatewayApi");

        let cached = state
            .repo_branches
            .get(&branch_key(&org_url, "Platform", "GatewayApi"))
            .expect("branch state");
        assert_eq!(
            cached.branches,
            vec!["main".to_string(), "feature/login".to_string()]
        );
        assert!(!cached.loading);
        assert!(cached.error.is_none());
    }

    #[test]
    fn stale_branch_cache_stays_visible_when_revalidation_cannot_run() {
        let mut state = State::init();
        state.backend = None;
        let org_url = org().url;
        let cache = BranchCache {
            fetched_at: "2000-01-01T00:00:00Z".into(),
            branches: vec!["main".into(), "release/1.0".into()],
        };
        state
            .db
            .cache_put(
                &format!("branches|{org_url}|Platform|GatewayApi"),
                &serde_json::to_string(&cache).unwrap(),
            )
            .unwrap();

        state.load_repo_branches(&org_url, "Platform", "GatewayApi");

        let cached = state
            .repo_branches
            .get(&branch_key(&org_url, "Platform", "GatewayApi"))
            .expect("branch state");
        assert_eq!(
            cached.branches,
            vec!["main".to_string(), "release/1.0".to_string()]
        );
        assert!(!cached.loading, "the loader must settle without a backend");
        assert!(
            cached
                .error
                .as_deref()
                .is_some_and(|error| error.contains("No Azure DevOps provider")),
            "expected a clear provider error: {:?}",
            cached.error
        );
    }

    #[test]
    fn branch_suggestions_filter_dedupe_and_prioritise_the_form_branch() {
        let mut state = State::init();
        let org_url = org().url;
        state.repo_branches.insert(
            branch_key(&org_url, "Platform", "GatewayApi"),
            BranchState {
                branches: vec![
                    "main".into(),
                    "Maintenance".into(),
                    "feature/Login".into(),
                    "feature/login".into(),
                    "release/1.0".into(),
                ],
                ..BranchState::default()
            },
        );
        state.trigger = Some(TriggerForm {
            branch: TextEdit::new("feature/login"),
            ..TriggerForm::default()
        });

        let filtered = state.branch_suggestions(&org_url, "Platform", "GatewayApi", "MAIN");
        assert_eq!(
            filtered,
            vec!["main".to_string(), "Maintenance".to_string()]
        );

        let current_first = state.branch_suggestions(&org_url, "Platform", "GatewayApi", "login");
        assert_eq!(current_first, vec!["feature/login".to_string()]);

        let all = state.branch_suggestions(&org_url, "Platform", "GatewayApi", "");
        assert_eq!(all.first().map(String::as_str), Some("feature/login"));
        assert_eq!(
            all.iter()
                .filter(|branch| branch.eq_ignore_ascii_case("feature/login"))
                .count(),
            1,
            "the form branch and cached branch must not repeat"
        );

        state.trigger.as_mut().unwrap().branch = TextEdit::new("main");
        state
            .repo_branches
            .get_mut(&branch_key(&org_url, "Platform", "GatewayApi"))
            .unwrap()
            .branches = (0..20).map(|index| format!("branch-{index:02}")).collect();
        let capped = state.branch_suggestions(&org_url, "Platform", "GatewayApi", "");
        assert_eq!(capped.len(), 12);
        assert_eq!(capped.first().map(String::as_str), Some("main"));
    }

    #[test]
    fn begin_trigger_uses_the_latest_runs_repository_and_branch() {
        let mut state = State::init();
        seed(&mut state);
        {
            let snapshot = state
                .snapshots
                .get_mut(&Snapshot::key(&org().url, "Platform"))
                .expect("seeded snapshot");
            snapshot.runs.push(pipeline_run(101, "release/7.2"));
        }
        let pipeline = state
            .snapshot(&org().url, "Platform")
            .expect("seeded snapshot")
            .pipelines[0]
            .clone();

        state.begin_trigger(&pipeline);

        let form = state.trigger.as_ref().expect("trigger form");
        assert_eq!(form.pipeline_id, 101);
        assert_eq!(form.branch.text, "release/7.2");
        assert_eq!(form.repo, "GatewayApi");
    }

    #[test]
    fn rerun_prepares_the_trigger_form_without_queuing() {
        let mut state = State::init();
        seed(&mut state);
        {
            let snapshot = state
                .snapshots
                .get_mut(&Snapshot::key(&org().url, "Platform"))
                .expect("seeded snapshot");
            snapshot.runs.push(pipeline_run(101, "release/7.2"));
        }

        state.rerun_run(&pipeline_run(101, "hotfix/urgent"));

        let form = state.trigger.as_ref().expect("trigger form");
        assert_eq!(form.pipeline_id, 101);
        assert_eq!(form.pipeline_name, "Catalog CI");
        assert_eq!(form.org_url, org().url);
        assert_eq!(form.project, "Platform");
        assert_eq!(form.branch.text, "hotfix/urgent");
        assert_eq!(form.repo, "GatewayApi");
        assert!(!form.running);
        assert!(form.error.is_none());

        state.close_trigger();
        state.rerun_run(&pipeline_run(999, "main"));
        assert!(state.trigger.is_none(), "a missing pipeline must not open");
        let toast = state.toast.as_ref().expect("missing pipeline toast");
        assert!(toast.error);
        assert!(toast.text.contains("Could not find pipeline"));
    }

    #[test]
    fn an_active_run_schedules_the_next_poll_and_a_completed_run_stops_it() {
        let mut state = State::init();
        state.backend = None;
        state.last_poll = 100.0;
        let detail = detail_run("inProgress", "none", Vec::new());
        let key = detail.run.key();
        state.run_view = Some(RunView {
            key: key.clone(),
            ..RunView::default()
        });

        assert!(state.apply(Msg::RunDetail {
            key: key.clone(),
            result: Ok(detail),
        }));
        assert_eq!(state.next_run_refresh, Some(110.0));
        assert!(state.run_view.as_ref().is_some_and(RunView::active));

        let completed = detail_run("completed", "failed", Vec::new());
        state.apply(Msg::RunDetail {
            key,
            result: Ok(completed),
        });
        assert_eq!(state.next_run_refresh, None);
        assert!(!state.run_view.as_ref().is_some_and(RunView::active));
    }

    #[test]
    fn the_run_refresh_deadline_is_consumed_once_and_closed_runs_stop_polling() {
        let mut state = State::init();
        state.backend = None;
        let detail = detail_run("inProgress", "none", Vec::new());
        state.run_view = Some(RunView {
            key: detail.run.key(),
            detail: Some(detail),
            ..RunView::default()
        });
        state.next_run_refresh = Some(10.0);

        assert!(!state.run_refresh_due(9.9));
        assert_eq!(state.next_run_refresh, Some(10.0));
        assert!(state.run_refresh_due(10.0));
        assert_eq!(state.next_run_refresh, None);
        assert!(
            !state.run_refresh_due(11.0),
            "an in-flight refresh must not overlap the next poll"
        );

        // A completed run stops even when a stale deadline was somehow left behind.
        state.next_run_refresh = Some(20.0);
        state
            .run_view
            .as_mut()
            .unwrap()
            .detail
            .as_mut()
            .unwrap()
            .run
            .status = "completed".into();
        assert!(!state.run_refresh_due(20.0));
        assert_eq!(state.next_run_refresh, None);

        // Closing the detail clears the schedule immediately.
        state.next_run_refresh = Some(30.0);
        state.close_run();
        assert_eq!(state.next_run_refresh, None);
        assert!(!state.run_refresh_due(30.0));
    }

    #[test]
    fn background_refresh_keeps_the_detail_visible_while_it_polls() {
        let mut state = State::init();
        state.backend = None;
        let detail = detail_run("inProgress", "none", Vec::new());
        state.run_view = Some(RunView {
            key: detail.run.key(),
            detail: Some(detail),
            loading: false,
            ..RunView::default()
        });
        state.next_run_refresh = Some(10.0);

        assert!(state.run_refresh_due(10.0));
        state.refresh_open_run();

        let view = state.run_view.as_ref().expect("run stays open");
        assert!(!view.loading, "a background poll must not flash the cards");
        assert!(
            view.detail.is_some(),
            "a background poll must not clear the timeline"
        );
        assert_eq!(
            state.next_run_refresh, None,
            "the reply, not the request, arms the next deadline"
        );
    }

    #[test]
    fn auto_log_prefers_failed_tasks_and_skips_records_without_logs() {
        let detail = detail_run(
            "inProgress",
            "none",
            vec![
                timeline_record("stage", "Stage", "Deploy", "failed", None),
                timeline_record("job", "Job", "Agent job", "failed", Some(1)),
                timeline_record("no-log", "Task", "Shell script", "failed", None),
                timeline_record("task", "Task", "Build solution", "failed", Some(2)),
                timeline_record("ok", "Task", "Checkout", "succeeded", Some(3)),
            ],
        );
        assert_eq!(
            choose_auto_log(&detail).map(|record| record.id.as_str()),
            Some("task")
        );

        let fallback = detail_run(
            "inProgress",
            "none",
            vec![
                timeline_record("stage", "Stage", "Deploy", "failed", None),
                timeline_record("job", "Job", "Agent job", "failed", Some(4)),
            ],
        );
        assert_eq!(
            choose_auto_log(&fallback).map(|record| record.id.as_str()),
            Some("job")
        );

        let clean = detail_run(
            "inProgress",
            "none",
            vec![timeline_record("ok", "Task", "Build", "succeeded", Some(5))],
        );
        assert!(choose_auto_log(&clean).is_none());
    }

    #[test]
    fn a_new_failure_selects_its_log_but_never_overrides_a_users_choice() {
        let mut state = State::init();
        state.backend = None;
        let mut records = vec![
            timeline_record("build", "Task", "Build solution", "failed", Some(11)),
            timeline_record("checkout", "Task", "Checkout", "succeeded", Some(12)),
        ];
        let detail = detail_run("inProgress", "none", records.clone());
        cache_run_log(&mut state, &detail, 11, &["error CS0246"]);
        cache_run_log(&mut state, &detail, 12, &["checked out main"]);
        let key = detail.run.key();
        state.run_view = Some(RunView {
            key: key.clone(),
            loading: true,
            ..RunView::default()
        });
        state.apply(Msg::RunDetail {
            key: key.clone(),
            result: Ok(detail),
        });

        let log = state
            .run_view
            .as_ref()
            .and_then(|view| view.log.as_ref())
            .expect("failed task log");
        assert_eq!(log.record, "build");
        assert!(log.auto_selected);
        assert!(!log.loading);
        assert_eq!(log.lines, vec!["error CS0246"]);

        // The user picks another record; a later poll with a new failure must not steal it.
        let checkout = records.remove(1);
        state.load_log(&checkout);
        let log = state
            .run_view
            .as_ref()
            .and_then(|view| view.log.as_ref())
            .expect("user log");
        assert_eq!(log.record, "checkout");
        assert!(!log.auto_selected);

        records.push(timeline_record(
            "deploy",
            "Task",
            "Deploy",
            "failed",
            Some(13),
        ));
        state.apply(Msg::RunDetail {
            key,
            result: Ok(detail_run("inProgress", "none", records)),
        });
        let log = state
            .run_view
            .as_ref()
            .and_then(|view| view.log.as_ref())
            .expect("user log survives");
        assert_eq!(log.record, "checkout");
        assert!(!log.auto_selected);
    }

    #[test]
    fn a_failure_that_appears_on_a_later_poll_loads_its_log_without_a_click() {
        let mut state = State::init();
        state.backend = None;
        let clean = detail_run(
            "inProgress",
            "none",
            vec![timeline_record(
                "build",
                "Task",
                "Build",
                "succeeded",
                Some(21),
            )],
        );
        let key = clean.run.key();
        state.run_view = Some(RunView {
            key: key.clone(),
            ..RunView::default()
        });
        state.apply(Msg::RunDetail {
            key: key.clone(),
            result: Ok(clean),
        });
        assert!(
            state
                .run_view
                .as_ref()
                .is_some_and(|view| view.log.is_none()),
            "a healthy run leaves the log unselected"
        );

        let failed = detail_run(
            "inProgress",
            "none",
            vec![
                timeline_record("build", "Task", "Build", "succeeded", Some(21)),
                timeline_record("test", "Task", "Test", "failed", Some(22)),
            ],
        );
        cache_run_log(&mut state, &failed, 22, &["test failed"]);
        state.apply(Msg::RunDetail {
            key,
            result: Ok(failed),
        });

        let log = state
            .run_view
            .as_ref()
            .and_then(|view| view.log.as_ref())
            .expect("failure log");
        assert_eq!(log.record, "test");
        assert!(log.auto_selected);
        assert_eq!(log.lines, vec!["test failed"]);
    }

    fn sidebar_project_names(state: &State) -> Vec<String> {
        state
            .sidebar_projects()
            .iter()
            .map(|project| project.name.clone())
            .collect()
    }

    fn extra_project(name: &str, id: &str) -> Project {
        Project {
            org_url: "https://dev.azure.com/contoso".into(),
            org_name: "contoso".into(),
            name: name.into(),
            id: id.into(),
            description: String::new(),
            visibility: "private".into(),
            last_update: None,
            selected: true,
        }
    }

    use crate::comments::{PrThreadAuthor, PrThreadComment, PrThreadContext};

    fn diff_pr() -> PullRequest {
        PullRequest {
            org_url: org().url,
            project: "Platform".into(),
            repo: "Catalog".into(),
            id: 77,
            title: "Comment on the diff".into(),
            ..PullRequest::default()
        }
    }

    fn diff_files() -> Vec<PrChange> {
        vec![
            PrChange {
                path: "/src/Foo.cs".into(),
                change_type: "edit".into(),
                object_id: Some("object-a".into()),
                ..PrChange::default()
            },
            PrChange {
                path: "/src/Bar.cs".into(),
                change_type: "add".into(),
                object_id: None,
                ..PrChange::default()
            },
        ]
    }

    fn diff_view(pr: &PullRequest) -> DiffView {
        DiffView {
            key: pr.key(),
            pr: pr.clone(),
            iteration: Some(PrIteration {
                id: 7,
                source_commit: "source".into(),
                target_commit: "target".into(),
                common_commit: "common".into(),
                created: now_iso(),
            }),
            files: diff_files(),
            selected: Some("/src/Foo.cs".into()),
            file: Some(Arc::new(FileDiff {
                path: "src/Foo.cs".into(),
                ..FileDiff::default()
            })),
            ..DiffView::default()
        }
    }

    /// Apply a prefetched list as the worker would, marking the request in flight so the state
    /// handler accepts it.
    fn apply_prefetch_list(
        state: &mut State,
        pr: &PullRequest,
        iteration: PrIteration,
        files: Vec<PrChange>,
    ) {
        let key = pr.key();
        state.diff_prefetch_seq += 1;
        let request = state.diff_prefetch_seq;
        state
            .diff_prefetch_in_flight
            .insert(key.clone(), (request, pr.clone()));
        state.apply(Msg::DiffPrefetch {
            key,
            request,
            result: Ok(PrDiffFiles {
                iteration,
                files,
                iterations: Vec::new(),
            }),
        });
    }

    fn test_thread(id: i64, path: Option<&str>, side: CommentSide, line: u32) -> PrThread {
        let context = path.map(|path| {
            let position = crate::comments::PrLinePosition {
                line: Some(line),
                offset: Some(1),
            };
            PrThreadContext {
                file_path: Some(path.into()),
                left_file_start: (side == CommentSide::Left).then_some(position),
                left_file_end: (side == CommentSide::Left).then_some(position),
                right_file_start: (side == CommentSide::Right).then_some(position),
                right_file_end: (side == CommentSide::Right).then_some(position),
            }
        });
        PrThread {
            id,
            status: Some("active".into()),
            published_date: Some(now_iso()),
            last_updated_date: Some(now_iso()),
            comments: vec![PrThreadComment {
                id,
                parent_comment_id: Some(0),
                author: Some(PrThreadAuthor {
                    display_name: Some("Priya Raman".into()),
                    unique_name: Some("priya@contoso.com".into()),
                }),
                content: Some("A comment".into()),
                published_date: Some(now_iso()),
                ..PrThreadComment::default()
            }],
            thread_context: context,
            ..PrThread::default()
        }
    }

    fn reply_thread(id: i64) -> PrThread {
        let mut thread = test_thread(id, Some("/src/Foo.cs"), CommentSide::Right, 12);
        thread.comments = vec![
            PrThreadComment {
                id: id * 10 + 1,
                parent_comment_id: Some(0),
                author: Some(PrThreadAuthor {
                    display_name: Some("Priya Raman".into()),
                    unique_name: Some("priya@contoso.com".into()),
                }),
                content: Some("Could this be guarded?".into()),
                ..PrThreadComment::default()
            },
            PrThreadComment {
                id: id * 10 + 2,
                parent_comment_id: Some(id * 10 + 1),
                author: Some(PrThreadAuthor {
                    display_name: Some("Alex Morgan".into()),
                    unique_name: Some("alex@contoso.com".into()),
                }),
                content: Some("The latest note on the thread.".into()),
                ..PrThreadComment::default()
            },
        ];
        thread
    }

    #[test]
    fn repository_pr_rows_respect_filter_search_and_sort() {
        let mut state = State::init();
        seed(&mut state);
        let repo = state
            .snapshot(&org().url, "Platform")
            .expect("seeded snapshot")
            .repos[0]
            .clone();

        assert_eq!(state.repo_pr_filter, RepoPrFilter::Open);
        assert_eq!(state.repo_pr_rows(&repo, false).len(), 1);
        assert!(state.repo_pr_rows(&repo, true).is_empty());

        state.repo_pr_filter = RepoPrFilter::All;
        assert_eq!(state.repo_pr_rows(&repo, false).len(), 1);
        assert_eq!(state.repo_pr_rows(&repo, true).len(), 1);

        state.repo_pr_filter = RepoPrFilter::Open;
        assert_eq!(state.repo_pr_rows(&repo, false).len(), 1);
        assert!(state.repo_pr_rows(&repo, true).is_empty());

        state.repo_pr_filter = RepoPrFilter::Merged;
        assert!(state.repo_pr_rows(&repo, false).is_empty());
        assert_eq!(state.repo_pr_rows(&repo, true).len(), 1);

        state.repo_pr_filter = RepoPrFilter::All;
        state.repo_pr_search = TextEdit::new("earlier work");
        assert!(state.repo_pr_rows(&repo, false).is_empty());
        assert_eq!(state.repo_pr_rows(&repo, true).len(), 1);

        state.repo_pr_search = TextEdit::new("restore");
        assert_eq!(state.repo_pr_rows(&repo, false).len(), 1);
        assert!(state.repo_pr_rows(&repo, true).is_empty());

        state.repo_pr_search = TextEdit::new("no such pull request");
        assert!(state.repo_pr_rows(&repo, false).is_empty());
        assert!(state.repo_pr_rows(&repo, true).is_empty());
    }

    #[test]
    fn repository_queue_ignores_the_hidden_page_filter_in_pr_detail() {
        let mut state = State::init();
        seed(&mut state);
        let repo = state
            .snapshot(&org().url, "Platform")
            .expect("seeded snapshot")
            .repos[0]
            .clone();
        state.repo_pr_filter = RepoPrFilter::All;
        state.search = TextEdit::new("earlier work");
        assert!(
            state.repo_pr_rows(&repo, false).is_empty(),
            "the visible page filter narrows the queue list"
        );
        assert_eq!(state.repo_pr_rows(&repo, true).len(), 1);

        let open_key = state
            .snapshot(&org().url, "Platform")
            .expect("seeded snapshot")
            .prs_open[0]
            .key();
        state.selected_pr = Some(open_key);
        assert_eq!(
            state.repo_pr_rows(&repo, false).len(),
            1,
            "the hidden page filter must not narrow the queue while detail is open"
        );
        assert_eq!(state.repo_pr_rows(&repo, true).len(), 1);

        state.repo_pr_search = TextEdit::new("no such pull request");
        assert!(state.repo_pr_rows(&repo, false).is_empty());
    }

    #[test]
    fn diff_prefetch_populates_cache_and_opens_instantly() {
        let mut state = State::init();
        state.backend = None;
        let mut pr = diff_pr();
        pr.status = "active".into();
        let key = pr.key();
        let iteration = PrIteration {
            id: 7,
            source_commit: "source".into(),
            target_commit: "target".into(),
            common_commit: "common".into(),
            created: now_iso(),
        };

        state.diff_prefetch_seq = 1;
        state
            .diff_prefetch_in_flight
            .insert(key.clone(), (1, pr.clone()));
        state.apply(Msg::DiffPrefetch {
            key: key.clone(),
            request: 1,
            result: Ok(PrDiffFiles {
                iteration: iteration.clone(),
                files: diff_files(),
                iterations: vec![iteration],
            }),
        });
        assert!(state.diff_prefetch_cache.contains_key(&key));
        assert_eq!(
            state.diff_stats_for(&pr).expect("prefetched stats").files,
            2
        );
        assert!(
            state.prefetch_pending_file(&key, "/src/Bar.cs"),
            "clicking a planned file waits for the prefetch instead of downloading twice"
        );

        state.apply(Msg::DiffPrefetchFile {
            key: key.clone(),
            request: 1,
            path: "/src/Foo.cs".into(),
            result: Ok(FileDiff {
                path: "src/Foo.cs".into(),
                additions: 1,
                ..FileDiff::default()
            }),
        });
        state.apply(Msg::DiffPrefetchDone {
            key: key.clone(),
            request: 1,
        });
        assert!(!state.diff_prefetch_in_flight.contains_key(&key));

        // A late response from the same request id after completion must not overwrite the cache.
        state.apply(Msg::DiffPrefetch {
            key: key.clone(),
            request: 1,
            result: Ok(PrDiffFiles {
                iteration: PrIteration {
                    id: 8,
                    ..PrIteration::default()
                },
                files: Vec::new(),
                iterations: Vec::new(),
            }),
        });
        assert_eq!(
            state.diff_prefetch_cache[&key].files.files.len(),
            2,
            "stale request ids are ignored"
        );

        state.open_diff_view(&pr);
        let view = state.diff_view.as_ref().expect("diff view");
        assert!(!view.loading_files);
        assert_eq!(view.files.len(), 2);
        assert_eq!(view.selected.as_deref(), Some("/src/Foo.cs"));
        assert_eq!(
            view.file.as_ref().map(|diff| diff.additions),
            Some(1),
            "the first readable prefetched diff is already selected"
        );
        assert!(
            state.shared.drain().is_empty(),
            "a fresh prefetch does not start a second request when the viewer opens"
        );
    }

    #[test]
    fn diff_prefetch_expires_and_never_selects_binary_or_oversized_diffs() {
        let pr = diff_pr();
        let stale = CachedDiffPrefetch {
            pr: pr.clone(),
            fetched_at: Instant::now()
                .checked_sub(DIFF_PREFETCH_TTL + Duration::from_secs(1))
                .expect("instant in range"),
            files: PrDiffFiles::default(),
            prefetch_plan: Vec::new(),
            diffs: HashMap::new(),
        };
        assert!(!stale.fresh(), "the freshness window is short");
        let fresh = CachedDiffPrefetch {
            fetched_at: Instant::now(),
            ..stale
        };
        assert!(fresh.fresh());

        let mut cached = CachedDiffPrefetch {
            pr,
            fetched_at: Instant::now(),
            files: PrDiffFiles::default(),
            prefetch_plan: vec!["binary.bin".into(), "big.txt".into(), "code.rs".into()],
            diffs: HashMap::new(),
        };
        cached.diffs.insert(
            "binary.bin".into(),
            Arc::new(FileDiff {
                binary: true,
                ..FileDiff::default()
            }),
        );
        cached.diffs.insert(
            "big.txt".into(),
            Arc::new(FileDiff {
                too_large: true,
                ..FileDiff::default()
            }),
        );
        cached.diffs.insert(
            "code.rs".into(),
            Arc::new(FileDiff {
                additions: 3,
                ..FileDiff::default()
            }),
        );
        let (path, diff) = cached.first_readable().expect("readable diff");
        assert_eq!(path, "code.rs");
        assert_eq!(diff.additions, 3);
        assert!(cached.readable_diff("binary.bin").is_none());
        assert!(cached.readable_diff("big.txt").is_none());
    }

    #[test]
    fn prefetch_done_falls_back_to_lazy_load_for_an_unfetched_selection() {
        let mut state = State::init();
        state.backend = None;
        let mut pr = diff_pr();
        pr.status = "active".into();
        let key = pr.key();
        let iteration = PrIteration {
            id: 7,
            source_commit: "source".into(),
            target_commit: "target".into(),
            common_commit: "common".into(),
            created: now_iso(),
        };
        apply_prefetch_list(&mut state, &pr, iteration, diff_files());
        state.open_diff_view(&pr);
        if let Some(view) = &mut state.diff_view {
            view.selected = Some("/src/Bar.cs".into());
            view.file = None;
            view.file_loading = true;
        }
        let request = state
            .diff_prefetch_in_flight
            .get(&key)
            .map(|(request, _)| *request)
            .expect("list request still in flight");
        state.apply(Msg::DiffPrefetchDone { key, request });
        let view = state.diff_view.as_ref().expect("diff view");
        assert!(!view.file_loading, "the view must not wait forever");
        assert_eq!(
            view.file_error.as_deref(),
            Some("No Azure DevOps provider is available."),
            "the normal lazy load owns the fallback"
        );
    }

    #[test]
    fn diff_prefetch_progress_uses_local_viewed_marks_and_cached_threads() {
        let mut state = State::init();
        state.backend = None;
        let pr = diff_pr();
        let key = pr.key();
        let iteration = PrIteration {
            id: 7,
            source_commit: "source".into(),
            target_commit: "target".into(),
            common_commit: "common".into(),
            created: now_iso(),
        };
        state.diff_view = Some(diff_view(&pr));
        state.toggle_diff_viewed("/src/Foo.cs");
        state.close_diff_view();

        apply_prefetch_list(&mut state, &pr, iteration, diff_files());
        state.pr_threads_cache.insert(
            key.clone(),
            CachedThreads {
                fetched_at: Instant::now(),
                threads: vec![test_thread(1, Some("/src/Foo.cs"), CommentSide::Right, 42)],
            },
        );
        state.remember_prefetch_progress(&key);
        let stats = state.diff_stats_for(&pr).expect("prefetch stats");
        assert_eq!(stats.files, 2);
        assert_eq!(stats.viewed, 1);
        assert_eq!(stats.threads, 1);
    }

    #[test]
    fn diff_progress_survives_closing_the_view() {
        let mut state = State::init();
        let pr = diff_pr();
        state.backend = None;
        state.diff_view = Some(diff_view(&pr));
        state.toggle_diff_viewed("/src/Foo.cs");

        let stats = state.diff_stats_for(&pr).expect("open stats");
        assert_eq!(stats.files, 2);
        assert_eq!(stats.viewed, 1);

        state.close_diff_view();
        let stats = state.diff_stats_for(&pr).expect("remembered stats");
        assert_eq!(stats.files, 2);
        assert_eq!(stats.viewed, 1);
    }

    #[test]
    fn selected_pr_diff_shortcut_is_always_available() {
        let mut state = State::init();
        seed(&mut state);
        let pr = state
            .snapshot(&org().url, "Platform")
            .expect("seeded snapshot")
            .prs_open[0]
            .clone();
        for snapshot in state.snapshots.values_mut() {
            if let Some(row) = snapshot
                .prs_open
                .iter_mut()
                .find(|row| row.key() == pr.key())
            {
                row.status = "active".into();
            }
        }
        state.screen = Screen::PullRequests;
        state.selected_pr = Some(pr.key());

        assert!(state.open_selected_diff());
        assert!(state.diff_view.is_some());
    }

    #[test]
    fn adjacent_file_navigation_respects_the_visible_filtered_list() {
        let mut state = State::init();
        let pr = diff_pr();
        state.backend = None;
        state.diff_view = Some(diff_view(&pr));

        state.select_adjacent_diff_file(1);
        assert_eq!(
            state.diff_view.as_ref().unwrap().selected.as_deref(),
            Some("/src/Bar.cs")
        );
        state.select_adjacent_diff_file(1);
        assert_eq!(
            state.diff_view.as_ref().unwrap().selected.as_deref(),
            Some("/src/Bar.cs"),
            "the last file clamps instead of wrapping"
        );
        state.select_adjacent_diff_file(-1);
        assert_eq!(
            state.diff_view.as_ref().unwrap().selected.as_deref(),
            Some("/src/Foo.cs")
        );

        if let Some(view) = &mut state.diff_view {
            view.filter = TextEdit::new("Bar");
        }
        state.select_adjacent_diff_file(1);
        assert_eq!(
            state.diff_view.as_ref().unwrap().selected.as_deref(),
            Some("/src/Bar.cs"),
            "navigation follows the filtered list"
        );
    }

    #[test]
    fn switching_diff_files_protects_an_open_composer() {
        let mut state = State::init();
        let pr = diff_pr();
        state.backend = None;
        state.diff_view = Some(diff_view(&pr));
        if let Some(view) = &mut state.diff_view {
            view.threads = ThreadIndex::from_threads(vec![reply_thread(55)]);
        }

        assert!(state.start_diff_reply(55));
        if let Some(view) = &mut state.diff_view {
            view.composer.as_mut().unwrap().text = TextEdit::new("Keep this draft");
        }
        state.select_diff_file("/src/Bar.cs".into());
        let view = state.diff_view.as_ref().expect("diff view");
        assert_eq!(view.selected.as_deref(), Some("/src/Foo.cs"));
        assert_eq!(
            view.composer
                .as_ref()
                .map(|composer| composer.text.text.as_str()),
            Some("Keep this draft")
        );
        assert!(
            state
                .toast
                .as_ref()
                .is_some_and(|toast| toast.error && toast.text.contains("switching files"))
        );

        if let Some(view) = &mut state.diff_view {
            view.composer.as_mut().unwrap().text = TextEdit::default();
        }
        state.select_diff_file("/src/Bar.cs".into());
        let view = state.diff_view.as_ref().expect("diff view");
        assert_eq!(view.selected.as_deref(), Some("/src/Bar.cs"));
        assert!(
            view.composer.is_none(),
            "an empty draft does not follow the file"
        );
        assert!(view.selected_line.is_none());
    }

    #[test]
    fn unsyncing_one_project_keeps_another_projects_selection() {
        let mut state = State::init();
        seed(&mut state);
        state.selected_repo = Some("https://dev.azure.com/contoso|Platform|repo-1".into());
        state.selected_pr = Some("https://dev.azure.com/contoso|Platform|GatewayApi|7".into());
        state.selected_pipeline = Some("https://dev.azure.com/contoso|Platform|101".into());
        state.pr_detail = Some(PrDetail::default());
        state.run_view = Some(RunView {
            key: "https://dev.azure.com/contoso|Platform|9001".into(),
            ..RunView::default()
        });

        let web = extra_project("Web", "project-2");
        state.set_project_synced(&web, false);
        assert_eq!(
            state.selected_repo.as_deref(),
            Some("https://dev.azure.com/contoso|Platform|repo-1")
        );
        assert_eq!(
            state.selected_pr.as_deref(),
            Some("https://dev.azure.com/contoso|Platform|GatewayApi|7")
        );
        assert!(state.pr_detail.is_some());
        assert!(state.selected_pipeline.is_some());
        assert!(state.run_view.is_some());

        state.set_all_repos_synced(&org().url, "Web", &["Storefront".into()], false);
        assert!(state.selected_repo.is_some());

        state.set_project_synced(&project(), false);
        assert!(state.selected_repo.is_none());
        assert!(state.selected_pr.is_none());
        assert!(state.pr_detail.is_none());
        assert!(state.selected_pipeline.is_none());
        assert!(state.run_view.is_none());
    }

    #[test]
    fn release_list_retries_after_an_empty_failed_first_load() {
        let mut state = State::init();
        state.screen = Screen::Releases;
        state.releases.releases.clear();
        state.releases.loading = false;
        state.releases.error = Some("offline".into());
        state.next_release_refresh = Some(0.0);
        let mut tx = Tx::default();

        state.poll(10.0, &mut tx);

        assert!(
            state.next_release_refresh.is_some_and(|next| next > 10.0),
            "an empty failed list must re-arm instead of waiting for a manual retry"
        );
    }

    #[test]
    fn sidebar_project_order_persists_and_new_projects_append_alphabetically() {
        let mut state = State::init();
        crate::fixtures::repositories(&mut state);
        assert_eq!(sidebar_project_names(&state), ["Platform", "Web", "Mobile"]);

        let platform = "https://dev.azure.com/contoso|Platform";
        let mobile = "https://dev.azure.com/fabrikam|Mobile";
        assert!(state.move_project(mobile, platform, true));
        assert_eq!(sidebar_project_names(&state), ["Platform", "Mobile", "Web"]);

        let payload = state
            .db
            .pref("sidebar_project_order")
            .expect("pref read")
            .expect("project order pref");
        let persisted: Vec<String> = serde_json::from_str(&payload).expect("project order JSON");
        assert_eq!(persisted, state.sidebar_project_order);
        assert_eq!(
            state.sidebar_project_order[..2],
            [platform.to_string(), mobile.to_string()]
        );

        // New projects are not in the explicit order yet, so they follow it alphabetically.
        state.projects.push(extra_project("Zebra", "project-zebra"));
        state.projects.push(extra_project("Alpha", "project-alpha"));
        for project in ["Zebra", "Alpha"] {
            state
                .selected
                .insert(extra_project(project, "unused").key());
        }
        assert_eq!(
            sidebar_project_names(&state),
            ["Platform", "Mobile", "Web", "Alpha", "Zebra"]
        );

        assert!(!state.move_project("missing|project", platform, false));
    }

    #[test]
    fn sidebar_repo_order_persists_and_new_repos_append_alphabetically() {
        let mut state = State::init();
        crate::fixtures::repositories(&mut state);
        let repos = |state: &State| -> Vec<String> {
            state
                .sidebar_repos("https://dev.azure.com/contoso", "Platform")
                .iter()
                .map(|repo| repo.name.clone())
                .collect()
        };
        assert_eq!(repos(&state), ["Catalog", "GatewayApi", "Shared"]);

        assert!(state.move_repo(
            "https://dev.azure.com/contoso",
            "Platform",
            "Shared",
            "Catalog",
            false
        ));
        assert_eq!(repos(&state), ["Shared", "Catalog", "GatewayApi"]);

        let project_key = "https://dev.azure.com/contoso|Platform";
        let payload = state
            .db
            .pref("sidebar_repo_order")
            .expect("pref read")
            .expect("repo order pref");
        let persisted: HashMap<String, Vec<String>> =
            serde_json::from_str(&payload).expect("repo order JSON");
        assert_eq!(
            persisted.get(project_key),
            Some(&vec![
                "Shared".to_string(),
                "Catalog".to_string(),
                "GatewayApi".to_string()
            ])
        );

        let snapshot = state
            .snapshots
            .get_mut(&Snapshot::key("https://dev.azure.com/contoso", "Platform"))
            .expect("Platform snapshot");
        for (id, name) in [("repo-zulu", "ZuluApi"), ("repo-alpha", "AlphaApi")] {
            snapshot.repos.push(Repo {
                org_url: "https://dev.azure.com/contoso".into(),
                org_name: "contoso".into(),
                project: "Platform".into(),
                id: id.into(),
                name: name.into(),
                default_branch: "main".into(),
                ..Repo::default()
            });
        }
        assert_eq!(
            repos(&state),
            ["Shared", "Catalog", "GatewayApi", "AlphaApi", "ZuluApi"]
        );

        assert!(!state.move_repo(
            "https://dev.azure.com/contoso",
            "Platform",
            "Shared",
            "not-a-repo",
            false
        ));
    }

    #[test]
    fn sidebar_collapse_toggles_and_persists() {
        let mut state = State::init();
        crate::fixtures::repositories(&mut state);
        let project_key = "https://dev.azure.com/contoso|Platform";
        assert!(!state.is_sidebar_project_collapsed(project_key));

        state.toggle_sidebar_project(project_key);
        assert!(state.is_sidebar_project_collapsed(project_key));
        let payload = state
            .db
            .pref("collapsed_sidebar_projects")
            .expect("pref read")
            .expect("collapsed pref");
        let collapsed: HashSet<String> = serde_json::from_str(&payload).expect("collapsed JSON");
        assert!(collapsed.contains(project_key));

        state.toggle_sidebar_project(project_key);
        assert!(!state.is_sidebar_project_collapsed(project_key));
        let payload = state
            .db
            .pref("collapsed_sidebar_projects")
            .expect("pref read")
            .expect("collapsed pref");
        let collapsed: HashSet<String> = serde_json::from_str(&payload).expect("collapsed JSON");
        assert!(!collapsed.contains(project_key));
    }

    #[test]
    fn pipeline_folder_collapse_toggles_and_persists() {
        let mut state = State::init();
        crate::fixtures::pipelines_overview(&mut state);
        assert!(!state.is_pipeline_folder_collapsed("Services/API"));

        state.toggle_pipeline_folder("\\Services\\API");
        assert!(state.is_pipeline_folder_collapsed("Services/API"));
        let payload = state
            .db
            .pref("collapsed_pipeline_folders")
            .expect("pref read")
            .expect("collapsed pref");
        let collapsed: HashSet<String> = serde_json::from_str(&payload).expect("collapsed JSON");
        assert!(collapsed.contains("Services/API"));

        state.toggle_pipeline_folder("Services/API");
        assert!(!state.is_pipeline_folder_collapsed("Services/API"));
        let payload = state
            .db
            .pref("collapsed_pipeline_folders")
            .expect("pref read")
            .expect("collapsed pref");
        let collapsed: HashSet<String> = serde_json::from_str(&payload).expect("collapsed JSON");
        assert!(!collapsed.contains("Services/API"));
    }

    #[test]
    fn pipeline_scope_can_span_all_selected_projects() {
        let mut state = State::init();
        crate::fixtures::pipelines_overview(&mut state);
        state.scope_org = Some("https://dev.azure.com/contoso".into());
        state.scope_project = Some("Platform".into());

        let scoped = state.pipelines_for_scope(false);
        assert!(!scoped.is_empty());
        assert!(
            scoped.iter().all(|pipeline| pipeline.project == "Platform"),
            "current scope must not leak other projects"
        );

        let all = state.pipelines_for_scope(true);
        assert!(all.len() > scoped.len());
        assert!(all.iter().any(|pipeline| pipeline.project == "Mobile"));
        assert!(all.iter().any(|pipeline| pipeline.project == "Web"));

        let scoped_runs = state.runs_for_scope(false);
        assert!(!scoped_runs.is_empty());
        assert!(
            scoped_runs.iter().all(|run| run.project == "Platform"),
            "current scope runs must follow the pipeline scope"
        );
        let all_runs = state.runs_for_scope(true);
        assert!(all_runs.len() > scoped_runs.len());
        assert!(all_runs.iter().any(|run| run.project == "Mobile"));
    }

    #[test]
    fn pipeline_yaml_parameters_are_parsed_as_typed_fields() {
        let yaml = r#"
parameters:
- name: deployEnvironment
  displayName: Deploy environment
  type: string
  default: staging
  values: [staging, production]
  help: Target environment
- name: runSmokeTests
  type: boolean
  default: true
- name: retries
  type: number
  default: 2
"#;
        let params = parse_pipeline_parameters(yaml);
        assert_eq!(params.len(), 3);
        assert_eq!(params[0].name, "deployEnvironment");
        assert_eq!(params[0].label(), "Deploy environment");
        assert_eq!(params[0].kind, "string");
        assert_eq!(params[0].default.as_deref(), Some("staging"));
        assert_eq!(params[0].values, ["staging", "production"]);
        assert_eq!(params[0].help.as_deref(), Some("Target environment"));
        assert_eq!(params[1].kind, "boolean");
        assert_eq!(params[1].default.as_deref(), Some("true"));
        assert_eq!(params[2].kind, "number");
        assert_eq!(params[2].default.as_deref(), Some("2"));

        let params = parse_pipeline_parameters(
            "parameters:\n  buildConfiguration: Release\n  clean: true\n",
        );
        assert_eq!(params.len(), 2);
        assert!(
            params
                .iter()
                .any(|param| param.name == "clean" && param.kind == "boolean")
        );
    }

    #[test]
    fn pipeline_filters_cover_status_facets_and_saved_problems() {
        let mut state = State::init();
        crate::fixtures::pipelines_overview(&mut state);

        let names = |state: &State| {
            state
                .all_pipelines()
                .into_iter()
                .filter(|pipeline| {
                    state.pipeline_matches_scope_filters(pipeline)
                        && state.pipeline_matches_status_filter(pipeline)
                })
                .map(|pipeline| pipeline.name.clone())
                .collect::<Vec<_>>()
        };

        state.pipeline_status = PipelineStatusFilter::Failed;
        let failed = names(&state);
        assert_eq!(failed.len(), 2, "{failed:?}");
        assert!(failed.contains(&"Gateway API".into()));
        assert!(failed.contains(&"MobileKit".into()));

        state.set_pipeline_status_filter(PipelineStatusFilter::Running);
        let running = names(&state);
        assert_eq!(running.len(), 2, "{running:?}");
        assert!(running.contains(&"Catalog CI".into()));
        assert!(running.contains(&"MobileApp CI".into()));

        state.set_pipeline_status_filter(PipelineStatusFilter::Disabled);
        assert_eq!(names(&state), ["Design tokens"]);

        state.clear_pipeline_filters();
        state.set_pipeline_problems_only(true);
        let problems = names(&state);
        assert_eq!(problems.len(), 4, "{problems:?}");
        assert!(problems.contains(&"Catalog CI".into()));
        assert!(problems.contains(&"Gateway API".into()));
        assert!(problems.contains(&"MobileApp CI".into()));
        assert!(problems.contains(&"MobileKit".into()));
        assert_eq!(
            state
                .db
                .pref(PIPELINE_ONLY_PROBLEMS_PREF)
                .unwrap()
                .as_deref(),
            Some("1"),
            "the saved view survives a restart"
        );

        state.set_pipeline_problems_only(false);
        state.pipeline_mine_only = true;
        assert_eq!(names(&state), ["Gateway API"]);

        state.pipeline_mine_only = false;
        state.pipeline_recent_only = true;
        let recent = names(&state);
        assert_eq!(recent.len(), 7, "{recent:?}");
    }

    #[test]
    fn pipeline_run_index_matches_repository_sync_selection() {
        let mut state = State::init();
        seed(&mut state);
        let key = Snapshot::key(&org().url, "Platform");
        let snapshot = state.snapshots.get_mut(&key).expect("snapshot");
        snapshot.pipelines.push(Pipeline {
            org_url: org().url,
            org_name: org().name,
            project: "Platform".into(),
            id: 102,
            name: "Gateway API".into(),
            ..Pipeline::default()
        });
        snapshot.pipelines.push(Pipeline {
            org_url: org().url,
            org_name: org().name,
            project: "Platform".into(),
            id: 103,
            name: "Never run".into(),
            ..Pipeline::default()
        });
        snapshot.runs = vec![
            PipelineRun {
                org_url: org().url,
                org_name: org().name,
                project: "Platform".into(),
                pipeline_id: 101,
                id: 1,
                repo: "Catalog".into(),
                queue_time: "2026-11-29T10:00:00Z".into(),
                ..PipelineRun::default()
            },
            PipelineRun {
                org_url: org().url,
                org_name: org().name,
                project: "Platform".into(),
                pipeline_id: 102,
                id: 2,
                repo: "GatewayApi".into(),
                queue_time: "2026-11-29T11:00:00Z".into(),
                ..PipelineRun::default()
            },
        ];
        state.set_repo_selection_names(&org().url, "Platform", vec!["Catalog".into()]);

        let ids: Vec<i64> = state
            .all_pipelines()
            .iter()
            .map(|pipeline| pipeline.id)
            .collect();
        assert_eq!(
            ids,
            vec![101, 103],
            "a definition with no cached runs stays visible; one whose only run belongs to an \
             unsynced repository is hidden"
        );
        let pipeline = |id| {
            state
                .snapshot(&org().url, "Platform")
                .expect("snapshot")
                .pipelines
                .iter()
                .find(|pipeline| pipeline.id == id)
                .cloned()
                .expect("pipeline")
        };
        let latest = state
            .pipeline_latest_run(&pipeline(101))
            .expect("allowed run");
        assert_eq!(latest.id, 1);
        assert!(state.pipeline_latest_run(&pipeline(102)).is_none());
    }

    #[test]
    fn cache_stats_refresh_when_the_settings_card_opens_and_clears() {
        let mut state = State::init();
        state.db.cache_put("test|a", "{}").unwrap();
        state.db.cache_put("test|b", "{\"value\":1}").unwrap();
        assert_eq!(state.cache_stats, CacheStats::default());

        state.open_settings_category(SettingsCategory::Storage);
        assert_eq!(state.cache_stats.entries, 2);
        assert!(state.cache_stats.bytes > 0);

        state.clear_cached_data();
        assert_eq!(state.cache_stats, CacheStats::default());
    }

    #[test]
    fn repository_keys_match_without_formatting_a_new_key() {
        let repo = Repo {
            org_url: "https://dev.azure.com/contoso".into(),
            project: "Platform".into(),
            id: "repo-1".into(),
            name: "Catalog".into(),
            ..Repo::default()
        };
        assert!(State::repo_key_matches(&repo.key(), &repo));
        assert!(!State::repo_key_matches(
            "https://dev.azure.com/contoso|Platform|repo-2",
            &repo
        ));
        assert!(!State::repo_key_matches(
            "https://dev.azure.com/contoso|Web|repo-1",
            &repo
        ));
    }

    #[test]
    fn sidebar_view_filters_auto_expands_and_pins() {
        let mut state = State::init();
        state.backend = None;
        seed(&mut state);
        let project_key = "https://dev.azure.com/contoso|Platform";
        state.collapsed_sidebar_projects.insert(project_key.into());

        state.sidebar_filter = TextEdit::new("gate");
        let views = state.sidebar_view();
        assert_eq!(views.len(), 1);
        assert!(!views[0].collapsed, "a filter expands matching projects");
        assert_eq!(
            views[0]
                .repos
                .iter()
                .map(|repo| repo.name.as_str())
                .collect::<Vec<_>>(),
            ["GatewayApi"]
        );
        assert_eq!(
            state.sidebar_nav_keys(),
            [
                "sidebar-project-toggle-project-1".to_string(),
                "repo-nav-repo-1".to_string()
            ]
        );

        state.sidebar_filter = TextEdit::new("");
        assert!(
            state.sidebar_view()[0].collapsed,
            "the persisted collapse state returns when the filter clears"
        );

        state.favorites.push(Favorite {
            kind: "repo".into(),
            org_url: org().url,
            project: "Platform".into(),
            item_id: "repo-1".into(),
            name: "GatewayApi".into(),
        });
        state.sidebar_pinned_only = true;
        let views = state.sidebar_view();
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].repos.len(), 1);
        assert_eq!(views[0].repos[0].name, "GatewayApi");

        state.favorites.clear();
        assert!(
            state.sidebar_view().is_empty(),
            "a project with no pinned repositories is hidden under the Pinned facet"
        );
    }

    #[test]
    fn favourites_match_their_fields() {
        let mut state = State::init();
        seed(&mut state);
        state.favorites = vec![Favorite {
            kind: "pipeline".into(),
            org_url: org().url,
            project: "Platform".into(),
            item_id: "101".into(),
            name: "Catalog CI".into(),
        }];
        assert!(state.is_favorite("pipeline", &org().url, "Platform", &101.to_string()));
        assert!(!state.is_favorite("pipeline", &org().url, "Web", "101"));
        assert!(!state.is_favorite("repo", &org().url, "Platform", "101"));
    }

    #[test]
    fn pipeline_folder_and_project_filters_keep_tree_context() {
        let mut state = State::init();
        crate::fixtures::pipelines_overview(&mut state);
        let platform_key = state
            .projects
            .iter()
            .find(|project| project.name == "Platform")
            .expect("Platform")
            .key();

        state.select_pipeline_group(Some(platform_key.clone()), Some("Services".into()));
        let filtered: Vec<&Pipeline> = state
            .all_pipelines()
            .into_iter()
            .filter(|pipeline| state.pipeline_matches_scope_filters(pipeline))
            .collect();
        assert_eq!(
            filtered.len(),
            3,
            "Services includes direct and nested pipelines"
        );
        assert!(filtered.iter().all(|pipeline| {
            pipeline.project == "Platform"
                && crate::model::normalize_pipeline_folder(&pipeline.folder).starts_with("Services")
        }));
        assert!(
            state
                .all_pipelines()
                .iter()
                .any(|pipeline| pipeline.project == "Mobile"
                    && state.pipeline_matches_tree_filters(pipeline)),
            "the tree keeps other projects for context"
        );

        state.select_pipeline_group(Some(platform_key), Some(String::new()));
        let root: Vec<&Pipeline> = state
            .all_pipelines()
            .into_iter()
            .filter(|pipeline| state.pipeline_matches_scope_filters(pipeline))
            .collect();
        assert_eq!(root.len(), 1);
        assert_eq!(root[0].name, "Catalog CI");
    }

    #[test]
    fn favourite_pipeline_is_revealed_before_its_row_takes_focus() {
        let mut state = State::init();
        crate::fixtures::pipelines_overview(&mut state);
        let shared = state
            .all_pipelines()
            .into_iter()
            .find(|pipeline| pipeline.id == 103)
            .cloned()
            .expect("Shared Build");

        state.pipeline_filter = TextEdit::new("catalog");
        state.pipeline_status = PipelineStatusFilter::Failed;
        state.pipeline_mine_only = true;
        state.set_pipeline_folder_collapsed("global|Libraries", true);
        assert!(
            !state.pipeline_matches_query(&shared)
                || !state.pipeline_matches_scope_filters(&shared),
            "the fixture starts with Shared Build filtered out"
        );

        state.select_pipeline_from_favourite(&shared);

        assert_eq!(
            state.take_pending_focus(),
            Some(FocusTarget::PipelineDefinition)
        );
        assert_eq!(
            state.selected_pipeline.as_deref(),
            Some(shared.key().as_str())
        );
        assert!(state.pipeline_detail_open);
        assert!(!state.is_pipeline_folder_collapsed("global|Libraries"));
        assert_eq!(state.pipeline_status, PipelineStatusFilter::All);
        assert!(!state.pipeline_mine_only);
        assert!(state.pipeline_filter.text.is_empty());
        assert!(
            state.pipeline_matches_query(&shared) && state.pipeline_matches_scope_filters(&shared),
            "the favourite's runs are available for the focus handoff"
        );
    }

    #[test]
    fn collapse_all_covers_projects_project_folders_and_global_folders() {
        let mut state = State::init();
        crate::fixtures::pipelines_overview(&mut state);
        let platform_key = state
            .projects
            .iter()
            .find(|project| project.name == "Platform")
            .expect("Platform")
            .key();

        state.set_all_pipeline_projects_collapsed(true);
        state.set_all_pipeline_folders_collapsed(true);
        assert!(state.is_pipeline_project_collapsed(&platform_key));
        assert!(state.is_pipeline_folder_collapsed(&format!("{platform_key}|Services")));
        assert!(state.is_pipeline_folder_collapsed("global|Services/API"));

        state.set_all_pipeline_projects_collapsed(false);
        state.set_all_pipeline_folders_collapsed(false);
        assert!(!state.is_pipeline_project_collapsed(&platform_key));
        assert!(!state.is_pipeline_folder_collapsed(&format!("{platform_key}|Services")));
    }

    #[test]
    fn diff_comments_load_into_the_view_and_short_cache() {
        let mut state = State::init();
        let pr = diff_pr();
        let key = pr.key();
        state.backend = None;
        state.diff_view = Some(diff_view(&pr));

        state.pr_threads_in_flight.insert(key.clone(), 1);
        state.apply(Msg::Threads {
            key: key.clone(),
            request: 1,
            result: Ok(vec![
                test_thread(1, Some("/src/Foo.cs"), CommentSide::Right, 42),
                test_thread(2, Some("/src/Foo.cs"), CommentSide::Left, 7),
                test_thread(3, None, CommentSide::Right, 0),
            ]),
        });
        let view = state.diff_view.as_ref().expect("diff view");
        assert!(!view.threads_loading);
        assert!(view.threads_error.is_none());
        assert_eq!(view.comment_count(), 3);
        assert_eq!(view.file_comment_count("/src/Foo.cs"), 2);
        assert_eq!(view.general_threads().len(), 1);
        assert!(state.pr_threads_cache.contains_key(&key));

        state.pr_threads_in_flight.insert(key.clone(), 2);
        state.apply(Msg::Threads {
            key,
            request: 2,
            result: Err("offline".into()),
        });
        let view = state.diff_view.as_ref().expect("diff view");
        assert_eq!(view.threads_error.as_deref(), Some("offline"));
        assert_eq!(
            view.comment_count(),
            3,
            "a failed reload keeps the stale threads visible"
        );
    }

    #[test]
    fn selecting_a_pr_loads_overview_comments_from_the_shared_cache() {
        let mut state = State::init();
        state.backend = None;
        let mut pr = diff_pr();
        pr.status = "active".into();
        let key = pr.key();
        state.pr_threads_cache.insert(
            key.clone(),
            CachedThreads {
                fetched_at: Instant::now(),
                threads: vec![reply_thread(55)],
            },
        );

        state.select_pr(&pr);

        let comments = state.pr_comments.as_ref().expect("overview comments");
        assert_eq!(comments.key, key);
        assert!(!comments.loading);
        assert!(comments.error.is_none());
        assert_eq!(comments.threads.total(), 1);
        assert!(
            state.pr_threads_in_flight.is_empty(),
            "opening Overview reused the cached comment read"
        );
    }

    #[test]
    fn jira_link_search_is_capped_at_five_results() {
        let mut state = State::init();
        crate::fixtures::jira_prs(&mut state);
        state.backend = None;
        let pr = state.selected_pr_ref().cloned().expect("fixture PR");
        let issue = state
            .jira_issues
            .get("PROJ-41053")
            .cloned()
            .expect("fixture issue");
        state.jira_link.pr_key = pr.key();
        state.jira_link.query = TextEdit::new("catalog");
        state.jira_link.search_request = 4;
        state.jira_link.loading = true;
        assert!(state.apply(Msg::JiraLinkSearch {
            key: pr.key(),
            request: 4,
            query: "catalog".into(),
            result: Ok(vec![issue; 8]),
        }));
        assert_eq!(state.jira_link.results.len(), JIRA_LINK_RESULT_LIMIT);
        assert_eq!(state.jira_link.results.len(), 5);
    }

    #[test]
    fn pr_detail_and_diff_share_thread_cache_and_in_flight_reads() {
        let mut state = State::init();
        state.backend = None;
        let mut pr = diff_pr();
        pr.status = "active".into();
        let key = pr.key();
        let threads = vec![reply_thread(55)];
        state.pr_threads_cache.insert(
            key.clone(),
            CachedThreads {
                fetched_at: Instant::now(),
                threads: threads.clone(),
            },
        );

        state.load_pr_comments(&pr, false);
        let comments = state.pr_comments.as_ref().expect("detail comments");
        assert!(!comments.loading);
        assert_eq!(comments.threads.total(), 1);
        assert!(state.pr_threads_in_flight.is_empty());

        state.open_diff_view(&pr);
        let view = state.diff_view.as_ref().expect("diff view");
        assert_eq!(view.comment_count(), 1);
        assert!(
            state.pr_threads_in_flight.is_empty(),
            "the diff reused the detail's cached thread read"
        );

        let mut state = State::init();
        state.backend = None;
        let mut pr = diff_pr();
        pr.status = "active".into();
        let key = pr.key();
        state.pr_threads_seq = 7;
        state.pr_threads_in_flight.insert(key.clone(), 7);
        state.load_pr_comments(&pr, false);
        assert!(state.pr_comments.as_ref().is_some_and(|c| c.loading));
        state.open_diff_view(&pr);
        assert_eq!(state.pr_threads_seq, 7);
        assert_eq!(state.pr_threads_in_flight.get(&key).copied(), Some(7));
        assert_eq!(
            state.pr_threads_in_flight.len(),
            1,
            "opening the diff joined the detail's in-flight read"
        );
    }

    #[test]
    fn pr_comment_jump_opens_the_diff_at_the_thread_file_and_line() {
        let mut state = State::init();
        state.backend = None;
        let mut pr = diff_pr();
        pr.status = "active".into();
        let key = pr.key();
        let iteration = diff_view(&pr).iteration.expect("iteration");
        let files = diff_files();
        state.diff_prefetch_cache.insert(
            key.clone(),
            CachedDiffPrefetch {
                pr: pr.clone(),
                fetched_at: Instant::now(),
                files: PrDiffFiles {
                    iteration,
                    files: files.clone(),
                    iterations: Vec::new(),
                },
                prefetch_plan: vec!["/src/Foo.cs".into()],
                diffs: HashMap::new(),
            },
        );
        state.pr_comments = Some(PrComments {
            key,
            pr: pr.clone(),
            threads: ThreadIndex::from_threads(vec![test_thread(
                55,
                Some("/src/Foo.cs"),
                CommentSide::Right,
                12,
            )]),
            loading: false,
            ..PrComments::default()
        });

        assert!(state.open_thread_in_diff(&pr, 55));
        let view = state.diff_view.as_ref().expect("diff view");
        assert_eq!(view.selected.as_deref(), Some("/src/Foo.cs"));
        assert_eq!(
            view.selected_line,
            Some(DiffLineSelection {
                side: CommentSide::Right,
                line: 12
            })
        );
        assert!(view.pending_jump.is_none());
    }

    #[test]
    fn pr_commits_and_updates_apply_matching_poll_replies_only() {
        let mut state = State::init();
        state.backend = None;
        let pr = diff_pr();
        let key = pr.key();
        state.load_pr_commits(&pr, false);
        let request = state.pr_commits.as_ref().expect("commits state").request;
        assert!(state.apply(Msg::PrCommits {
            key: key.clone(),
            request,
            result: Ok(vec![PrCommit {
                id: "abc".into(),
                message: "A commit".into(),
                ..PrCommit::default()
            }]),
        }));
        assert!(state.pr_commits.as_ref().is_some_and(|state| state.loaded));
        assert_eq!(
            state.pr_commits.as_ref().map(|state| state.commits.len()),
            Some(1)
        );
        assert!(state.apply(Msg::PrCommits {
            key: key.clone(),
            request: request.wrapping_sub(1),
            result: Ok(Vec::new()),
        }));
        assert_eq!(
            state.pr_commits.as_ref().map(|state| state.commits.len()),
            Some(1),
            "a stale commit reply is ignored"
        );

        state.load_pr_updates(&pr, false);
        let request = state.pr_updates.as_ref().expect("updates state").request;
        assert!(state.apply(Msg::PrIterations {
            key,
            request,
            result: Ok(vec![PrIteration {
                id: 7,
                source_commit: "source".into(),
                target_commit: "target".into(),
                ..PrIteration::default()
            }]),
        }));
        assert!(state.pr_updates.as_ref().is_some_and(|state| state.loaded));
        assert_eq!(
            state
                .pr_updates
                .as_ref()
                .map(|state| state.iterations.len()),
            Some(1)
        );
    }

    #[test]
    fn changed_file_tree_is_memoized_and_invalidates() {
        let pr = diff_pr();
        let mut view = diff_view(&pr);
        view.files = vec![
            PrChange {
                path: "/src/Foo.cs".into(),
                change_type: "edit".into(),
                ..PrChange::default()
            },
            PrChange {
                path: "/src/Bar/One.cs".into(),
                change_type: "add".into(),
                ..PrChange::default()
            },
            PrChange {
                path: "/docs/readme.md".into(),
                change_type: "edit".into(),
                ..PrChange::default()
            },
        ];
        assert_eq!(view.tree_build_count(), 0);
        {
            let tree = view.changed_tree();
            assert!(tree.rows.iter().any(|row| row.path == "/src"));
            assert!(tree.rows.iter().any(|row| row.path == "/docs"));
        }
        assert_eq!(view.tree_build_count(), 1);
        {
            let tree = view.changed_tree();
            assert!(tree.rows.iter().any(|row| row.path == "/src"));
        }
        assert_eq!(
            view.tree_build_count(),
            1,
            "an unchanged filter and expansion set reuse the cached tree"
        );

        view.filter = TextEdit::new("One");
        {
            let tree = view.changed_tree();
            assert!(tree.rows.iter().any(|row| row.path == "/src/Bar/One.cs"));
            assert!(!tree.rows.iter().any(|row| row.path == "/docs/readme.md"));
        }
        assert_eq!(view.tree_build_count(), 2);

        view.filter = TextEdit::new("");
        let _ = view.toggle_folder("/src");
        {
            let tree = view.changed_tree();
            assert!(tree.rows.iter().any(|row| row.path == "/src/Bar"));
        }
        assert_eq!(view.tree_build_count(), 3);

        view.files.push(PrChange {
            path: "/src/Baz.cs".into(),
            change_type: "add".into(),
            ..PrChange::default()
        });
        view.tree_revision = view.tree_revision.wrapping_add(1);
        {
            let tree = view.changed_tree();
            assert!(tree.rows.iter().any(|row| row.path == "/src/Baz.cs"));
        }
        assert_eq!(
            view.tree_build_count(),
            4,
            "a file-list revision invalidates the tree"
        );
    }

    #[test]
    fn selecting_a_diff_line_only_highlights_it() {
        let mut state = State::init();
        let pr = diff_pr();
        state.backend = None;
        state.diff_view = Some(diff_view(&pr));

        state.select_diff_line(CommentSide::Right, 86);
        let view = state.diff_view.as_ref().expect("diff view");
        assert_eq!(
            view.selected_line,
            Some(DiffLineSelection {
                side: CommentSide::Right,
                line: 86
            })
        );
        assert!(
            view.composer.is_none(),
            "new comments are composed on the PR detail, not in the diff"
        );
        assert!(
            state.shared.drain().is_empty(),
            "selecting a line must never post"
        );

        assert!(state.cancel_diff_comment());
        let view = state.diff_view.as_ref().expect("diff view");
        assert!(view.composer.is_none());
        assert!(view.selected_line.is_none());
        assert!(!state.cancel_diff_comment());
    }

    #[test]
    fn submitting_a_reply_without_a_backend_is_a_local_error() {
        let mut state = State::init();
        let pr = diff_pr();
        state.backend = None;
        state.diff_view = Some(diff_view(&pr));
        if let Some(view) = &mut state.diff_view {
            view.threads = ThreadIndex::from_threads(vec![reply_thread(55)]);
        }
        assert!(state.start_diff_reply(55));
        if let Some(view) = &mut state.diff_view {
            view.composer.as_mut().unwrap().text = TextEdit::new("Please keep the registration");
        }

        state.submit_diff_comment();
        let composer = state
            .diff_view
            .as_ref()
            .and_then(|view| view.composer.as_ref())
            .expect("composer stays open");
        assert!(!composer.posting);
        assert_eq!(
            composer.error.as_deref(),
            Some("No Azure DevOps provider is available.")
        );
        assert!(composer.text.text.contains("registration"));
        assert!(
            state.shared.drain().is_empty(),
            "no worker or request was started"
        );

        if let Some(view) = &mut state.diff_view {
            let composer = view.composer.as_mut().unwrap();
            composer.posting = true;
        }
        state.submit_diff_comment();
        assert!(
            state.shared.drain().is_empty(),
            "a composer already posting is not submitted twice"
        );
    }

    #[test]
    fn reply_success_clears_the_draft_and_failure_keeps_it() {
        let mut state = State::init();
        let pr = diff_pr();
        let key = pr.key();
        state.backend = None;
        state.diff_view = Some(diff_view(&pr));
        if let Some(view) = &mut state.diff_view {
            view.threads = ThreadIndex::from_threads(vec![reply_thread(55)]);
        }
        assert!(state.start_diff_reply(55));
        if let Some(view) = &mut state.diff_view {
            let composer = view.composer.as_mut().unwrap();
            composer.text = TextEdit::new("Draft");
            composer.posting = true;
        }
        state.pr_threads_cache.insert(
            key.clone(),
            CachedThreads {
                fetched_at: Instant::now(),
                threads: Vec::new(),
            },
        );

        state.apply(Msg::CommentPosted {
            key: key.clone(),
            result: Ok(()),
        });
        let view = state.diff_view.as_ref().expect("diff view");
        assert!(view.composer.is_none(), "success clears the draft");
        assert!(!state.pr_threads_cache.contains_key(&key));
        assert!(
            state
                .toast
                .as_ref()
                .is_some_and(|toast| !toast.error && toast.text == "Reply added")
        );

        assert!(state.start_diff_reply(55));
        if let Some(view) = &mut state.diff_view {
            let composer = view.composer.as_mut().unwrap();
            composer.text = TextEdit::new("Keep this draft");
            composer.posting = true;
        }
        state.apply(Msg::CommentPosted {
            key,
            result: Err("Azure DevOps said no".into()),
        });
        let composer = state
            .diff_view
            .as_ref()
            .and_then(|view| view.composer.as_ref())
            .expect("failed post keeps the composer");
        assert!(!composer.posting);
        assert_eq!(composer.error.as_deref(), Some("Azure DevOps said no"));
        assert_eq!(composer.text.text, "Keep this draft");
        assert!(state.toast.as_ref().is_some_and(|toast| toast.error));
    }

    #[test]
    fn a_reply_targets_the_latest_comment_and_never_posts_by_itself() {
        let mut state = State::init();
        let pr = diff_pr();
        state.backend = None;
        state.diff_view = Some(diff_view(&pr));
        if let Some(view) = &mut state.diff_view {
            view.threads = ThreadIndex::from_threads(vec![reply_thread(55)]);
        }

        assert!(state.start_diff_reply(55));
        let composer = state
            .diff_view
            .as_ref()
            .and_then(|view| view.composer.as_ref())
            .expect("reply composer");
        assert_eq!(
            composer.target,
            ThreadTarget::Line {
                path: "src/Foo.cs".into(),
                side: CommentSide::Right,
                line: 12
            }
        );
        let reply = composer.reply.as_ref().expect("reply context");
        assert_eq!(reply.thread_id, 55);
        assert_eq!(reply.parent_comment_id, 552);
        assert_eq!(reply.parent_author.as_deref(), Some("Alex Morgan"));
        assert!(
            reply
                .parent_body
                .as_deref()
                .is_some_and(|body| body.contains("latest note"))
        );
        assert!(composer.text.text.is_empty());
        assert_eq!(composer.scope_label(), "Reply · Line 12 · Foo.cs");
        assert_eq!(composer.placeholder(), "Reply to Alex Morgan");
        assert!(
            state.shared.drain().is_empty(),
            "opening a reply draft must not post"
        );

        if let Some(view) = &mut state.diff_view {
            view.composer.as_mut().unwrap().text = TextEdit::new("  Thanks, fixed.  ");
        }
        state.submit_diff_comment();
        let composer = state
            .diff_view
            .as_ref()
            .and_then(|view| view.composer.as_ref())
            .expect("safe local failure keeps the reply");
        assert_eq!(
            composer.error.as_deref(),
            Some("No Azure DevOps provider is available.")
        );
        assert_eq!(
            composer.reply.as_ref().map(|reply| reply.parent_comment_id),
            Some(552)
        );
        assert_eq!(composer.text.text, "  Thanks, fixed.  ");
        assert!(
            state.shared.drain().is_empty(),
            "a missing backend never starts the reply request"
        );
    }

    #[test]
    fn a_reply_is_not_silently_retargeted_by_another_draft() {
        let mut state = State::init();
        let pr = diff_pr();
        state.backend = None;
        state.diff_view = Some(diff_view(&pr));
        if let Some(view) = &mut state.diff_view {
            view.threads = ThreadIndex::from_threads(vec![reply_thread(55), reply_thread(56)]);
        }

        assert!(state.start_diff_reply(55));
        if let Some(view) = &mut state.diff_view {
            view.composer.as_mut().unwrap().text = TextEdit::new("Keep this reply");
        }
        assert!(
            !state.start_diff_reply(56),
            "a non-empty draft is not silently retargeted"
        );
        let view = state.diff_view.as_ref().expect("diff view");
        let composer = view.composer.as_ref().expect("reply draft stays open");
        assert_eq!(composer.text.text, "Keep this reply");
        assert_eq!(
            composer.reply.as_ref().map(|reply| reply.thread_id),
            Some(55)
        );
        assert!(state.toast.as_ref().is_some_and(|toast| toast.error));
        assert!(state.shared.drain().is_empty());
    }

    #[test]
    fn thread_status_actions_are_explicit_and_reject_invalid_targets() {
        let mut state = State::init();
        let pr = diff_pr();
        state.backend = None;
        state.diff_view = Some(diff_view(&pr));
        let mut closed = test_thread(56, Some("/src/Foo.cs"), CommentSide::Right, 14);
        closed.status = Some("closed".into());
        if let Some(view) = &mut state.diff_view {
            view.threads = ThreadIndex::from_threads(vec![reply_thread(55), closed]);
        }

        state.set_diff_thread_status(55, ThreadStatus::Fixed);
        let view = state.diff_view.as_ref().expect("diff view");
        assert_eq!(view.thread_busy, None);
        assert_eq!(
            view.thread_error.as_ref().map(|(thread_id, _)| *thread_id),
            Some(55)
        );
        assert_eq!(
            view.threads.thread(55).unwrap().status.as_deref(),
            Some("active")
        );
        assert!(state.toast.as_ref().is_some_and(|toast| toast.error));
        assert!(
            state.shared.drain().is_empty(),
            "a missing backend never starts the status request"
        );

        if let Some(view) = &mut state.diff_view {
            view.thread_busy = Some(55);
        }
        state.set_diff_thread_status(55, ThreadStatus::Closed);
        assert_eq!(
            state.diff_view.as_ref().unwrap().thread_busy,
            Some(55),
            "one in-flight status update blocks a second one"
        );
        assert!(state.shared.drain().is_empty());

        if let Some(view) = &mut state.diff_view {
            view.thread_busy = None;
            view.thread_error = None;
        }
        state.set_diff_thread_status(56, ThreadStatus::Closed);
        assert!(
            state.diff_view.as_ref().unwrap().thread_error.is_none(),
            "an already closed thread is not patched again"
        );
        assert!(state.shared.drain().is_empty());
    }

    #[test]
    fn thread_status_results_clear_busy_and_keep_failures_on_the_thread() {
        let mut state = State::init();
        let pr = diff_pr();
        let key = pr.key();
        state.backend = None;
        state.diff_view = Some(diff_view(&pr));
        if let Some(view) = &mut state.diff_view {
            view.threads = ThreadIndex::from_threads(vec![reply_thread(55)]);
            view.thread_busy = Some(55);
        }

        state.apply(Msg::ThreadStatusUpdated {
            key: key.clone(),
            thread_id: 55,
            status: ThreadStatus::Fixed,
            result: Err("Azure DevOps said no".into()),
        });
        let view = state.diff_view.as_ref().expect("diff view");
        assert_eq!(view.thread_busy, None);
        assert_eq!(view.thread_error, Some((55, "Azure DevOps said no".into())));
        assert!(
            view.threads.thread(55).is_some(),
            "a status failure keeps the thread visible"
        );
        assert!(state.toast.as_ref().is_some_and(|toast| toast.error));

        if let Some(view) = &mut state.diff_view {
            view.thread_busy = Some(55);
        }
        state.apply(Msg::ThreadStatusUpdated {
            key,
            thread_id: 55,
            status: ThreadStatus::Fixed,
            result: Ok(()),
        });
        let view = state.diff_view.as_ref().expect("diff view");
        assert_eq!(view.thread_busy, None);
        assert!(view.thread_error.is_none());
        assert!(
            state
                .toast
                .as_ref()
                .is_some_and(|toast| !toast.error && toast.text == "Thread resolved")
        );
        assert!(state.shared.drain().is_empty());
    }

    #[test]
    fn viewed_marks_carry_across_iterations_for_unchanged_files() {
        let mut state = State::init();
        let pr = diff_pr();
        let iteration = PrIteration {
            id: 7,
            source_commit: "source".into(),
            target_commit: "target".into(),
            common_commit: "common".into(),
            created: now_iso(),
        };
        state.diff_view = Some(diff_view(&pr));
        state.toggle_diff_viewed("/src/Foo.cs");
        assert!(state.diff_view.as_ref().unwrap().is_viewed("src/Foo.cs"));
        assert_eq!(state.diff_view.as_ref().unwrap().viewed_count(), 1);

        let files = diff_files();
        let restored = viewed_files_for(&state.db, &pr, &iteration, &files);
        assert_eq!(restored, ["src/Foo.cs".to_string()].into_iter().collect());

        let next_iteration = PrIteration {
            id: 8,
            ..iteration.clone()
        };
        assert_eq!(
            viewed_files_for(&state.db, &pr, &next_iteration, &files),
            ["src/Foo.cs".to_string()].into_iter().collect(),
            "an unchanged file keeps its viewed mark across a push"
        );

        let mut changed = files.clone();
        changed[0].object_id = Some("object-b".into());
        assert!(
            viewed_files_for(&state.db, &pr, &next_iteration, &changed).is_empty(),
            "a file changed by the push starts unviewed"
        );
    }

    #[test]
    fn diff_update_scope_uses_the_previous_push_as_base_and_restores_all() {
        let mut state = State::init();
        let pr = diff_pr();
        let iteration = |id, source: &str| PrIteration {
            id,
            source_commit: source.into(),
            target_commit: "target".into(),
            common_commit: "common".into(),
            created: now_iso(),
        };
        let first = iteration(7, "source-7");
        let selected = iteration(8, "source-8");
        let latest = iteration(9, "source-9");
        state.diff_view = Some(DiffView {
            key: pr.key(),
            pr: pr.clone(),
            iteration: Some(latest.clone()),
            files: diff_files(),
            iterations: vec![first.clone(), selected.clone(), latest.clone()],
            all_iteration: Some(latest.clone()),
            all_files: diff_files(),
            ..DiffView::default()
        });
        state.backend = None;

        state.select_diff_update(Some(8));
        let view = state.diff_view.as_ref().expect("diff view");
        assert_eq!(view.selected_update, Some(8));
        assert_eq!(view.iteration.as_ref().map(|it| it.id), Some(8));
        assert_eq!(
            view.iteration.as_ref().map(|it| it.source_commit.as_str()),
            Some("source-8")
        );
        assert_eq!(
            view.iteration.as_ref().map(|it| it.target_commit.as_str()),
            Some("source-7"),
            "a partial diff compares the previous push's source commit"
        );
        assert!(view.files.is_empty());
        assert!(
            view.update_error
                .as_deref()
                .is_some_and(|error| error.contains("No Azure DevOps provider"))
        );

        state.select_diff_update(None);
        let view = state.diff_view.as_ref().expect("diff view");
        assert_eq!(view.selected_update, None);
        assert_eq!(view.iteration.as_ref().map(|it| it.id), Some(9));
        assert_eq!(view.files.len(), 2);
        assert!(view.update_error.is_none());
    }

    #[test]
    fn diff_update_scope_applies_partial_files_and_ignores_stale_responses() {
        let mut state = State::init();
        let pr = diff_pr();
        let iteration = PrIteration {
            id: 8,
            source_commit: "source-8".into(),
            target_commit: "source-7".into(),
            common_commit: "common".into(),
            created: now_iso(),
        };
        state.diff_view = Some(DiffView {
            key: pr.key(),
            pr: pr.clone(),
            iteration: Some(iteration.clone()),
            selected_update: Some(8),
            update_request: 4,
            update_loading: true,
            ..DiffView::default()
        });
        state.backend = None;
        let partial = vec![PrChange {
            path: "/src/Foo.cs".into(),
            change_type: "edit".into(),
            object_id: Some("partial".into()),
            ..PrChange::default()
        }];
        assert!(state.apply(Msg::DiffUpdateFiles {
            key: pr.key(),
            request: 4,
            update: 8,
            result: Ok(partial.clone()),
        }));
        let view = state.diff_view.as_ref().expect("diff view");
        assert!(!view.update_loading);
        assert_eq!(view.files, partial);
        assert_eq!(view.selected.as_deref(), Some("/src/Foo.cs"));

        state.diff_view.as_mut().expect("diff view").update_request = 5;
        state.diff_view.as_mut().expect("diff view").update_loading = true;
        assert!(state.apply(Msg::DiffUpdateFiles {
            key: pr.key(),
            request: 4,
            update: 8,
            result: Err("old response".into()),
        }));
        assert!(
            state.diff_view.as_ref().expect("diff view").update_loading,
            "a stale response cannot clear the current update load"
        );
    }

    #[test]
    fn diff_files_restore_viewed_marks_and_reject_changed_identities() {
        let mut state = State::init();
        let pr = diff_pr();
        let key = pr.key();
        let iteration = PrIteration {
            id: 7,
            source_commit: "source".into(),
            target_commit: "target".into(),
            common_commit: "common".into(),
            created: now_iso(),
        };
        state.diff_view = Some(diff_view(&pr));
        state.toggle_diff_viewed("/src/Foo.cs");
        let files = diff_files();

        state.diff_view = Some(DiffView {
            key: key.clone(),
            pr: pr.clone(),
            ..DiffView::default()
        });
        apply_prefetch_list(&mut state, &pr, iteration.clone(), files.clone());
        let view = state.diff_view.as_ref().expect("diff view");
        assert_eq!(view.viewed_count(), 1);
        assert!(view.is_viewed("/src/Foo.cs"));
        assert!(!view.is_viewed("/src/Bar.cs"));

        let mut changed = files;
        changed[0].object_id = Some("object-b".into());
        state.diff_view = Some(DiffView {
            key,
            pr: pr.clone(),
            ..DiffView::default()
        });
        apply_prefetch_list(&mut state, &pr, iteration, changed);
        assert_eq!(
            state.diff_view.as_ref().expect("diff view").viewed_count(),
            0,
            "a changed object id starts unviewed"
        );
    }

    #[test]
    fn viewed_marks_from_other_diff_scopes_are_preserved() {
        let mut state = State::init();
        let pr = diff_pr();
        state.diff_view = Some(diff_view(&pr));
        state.toggle_diff_viewed("/src/Foo.cs");
        let iteration = state
            .diff_view
            .as_ref()
            .and_then(|view| view.iteration.clone())
            .expect("iteration");

        let bar = diff_files()
            .into_iter()
            .find(|change| change.path == "/src/Bar.cs")
            .expect("bar change");
        let view = state.diff_view.as_mut().expect("diff view");
        view.files = vec![bar];
        view.viewed.clear();
        state.toggle_diff_viewed("/src/Bar.cs");

        let saved = load_viewed_files(&state.db, &pr, &iteration);
        assert!(saved.contains_key("src/Foo.cs"), "other scope mark kept");
        assert!(saved.contains_key("src/Bar.cs"), "current scope mark saved");
    }

    #[test]
    fn viewed_marks_survive_a_push_and_clear_only_changed_files() {
        let mut state = State::init();
        let pr = diff_pr();
        let key = pr.key();
        let first = PrIteration {
            id: 7,
            source_commit: "source".into(),
            target_commit: "target".into(),
            common_commit: "common".into(),
            created: now_iso(),
        };
        state.diff_view = Some(DiffView {
            key: key.clone(),
            pr: pr.clone(),
            iteration: Some(first.clone()),
            files: diff_files(),
            ..DiffView::default()
        });
        state.toggle_diff_viewed("/src/Foo.cs");
        state.toggle_diff_viewed("/src/Bar.cs");

        let mut pushed = diff_files();
        pushed[0].object_id = Some("object-b".into());
        state.diff_view = Some(DiffView {
            key: key.clone(),
            pr: pr.clone(),
            ..DiffView::default()
        });
        apply_prefetch_list(&mut state, &pr, PrIteration { id: 8, ..first }, pushed);
        let view = state.diff_view.as_ref().expect("diff view");
        assert!(
            view.is_viewed("/src/Bar.cs"),
            "the untouched file stays viewed after a push"
        );
        assert!(
            !view.is_viewed("/src/Foo.cs"),
            "the file changed by the push starts unviewed"
        );
        assert_eq!(view.viewed_count(), 1);
    }

    #[test]
    fn viewed_bulk_actions_update_counts_and_prefs() {
        let mut state = State::init();
        let pr = diff_pr();
        state.diff_view = Some(diff_view(&pr));
        state.mark_all_diff_viewed();
        let view = state.diff_view.as_ref().unwrap();
        assert_eq!(view.viewed_count(), 2);
        assert_eq!(view.total_files(), 2);
        let files = diff_files();
        assert_eq!(
            viewed_files_for(&state.db, &pr, &view.iteration.clone().unwrap(), &files).len(),
            2
        );

        state.reset_diff_viewed();
        assert_eq!(state.diff_view.as_ref().unwrap().viewed_count(), 0);
        assert!(
            viewed_files_for(
                &state.db,
                &pr,
                &state.diff_view.as_ref().unwrap().iteration.clone().unwrap(),
                &files
            )
            .is_empty()
        );
    }

    fn source_entry(path: &str, is_folder: bool) -> crate::explorer::RepoTreeEntry {
        crate::explorer::RepoTreeEntry {
            path: path.into(),
            name: path.rsplit('/').next().unwrap_or(path).into(),
            is_folder,
            ..crate::explorer::RepoTreeEntry::default()
        }
    }

    fn source_page(entries: Vec<crate::explorer::RepoTreeEntry>) -> RepoTreePage {
        RepoTreePage {
            entries,
            truncated: false,
        }
    }

    fn source_state() -> (State, String, u64) {
        let mut state = State::init();
        state.backend = None;
        let pr = diff_pr();
        let mut view = diff_view(&pr);
        let commit = view
            .iteration
            .as_ref()
            .expect("iteration")
            .source_commit
            .clone();
        view.list_mode = DiffListMode::Source;
        view.source = Some(RepoExplorerState::new(Some(RepoRef::new(
            RepoRefKind::Commit,
            commit,
        ))));
        let key = view.key.clone();
        let generation = view.source.as_ref().expect("source").generation;
        state.diff_view = Some(view);
        (state, key, generation)
    }

    #[test]
    fn diff_source_opens_two_folder_levels_progressively() {
        let (mut state, key, generation) = source_state();
        assert!(state.apply(Msg::DiffSourceTree {
            key: key.clone(),
            generation,
            dir: "/".into(),
            result: Ok(source_page(vec![
                source_entry("/src", true),
                source_entry("/README.md", false),
            ])),
        }));
        let source = state
            .diff_view
            .as_ref()
            .and_then(|view| view.source.as_ref())
            .expect("source");
        assert!(source.is_expanded("/src"), "root folders open by default");
        assert!(
            source
                .dir("/src")
                .and_then(|dir| dir.error.as_deref())
                .is_some_and(|error| error.contains("No Azure DevOps provider")),
            "default expansion requests the directory through the lazy loader"
        );

        assert!(state.apply(Msg::DiffSourceTree {
            key: key.clone(),
            generation,
            dir: "/src".into(),
            result: Ok(source_page(vec![
                source_entry("/src/Api", true),
                source_entry("/src/main.rs", false),
            ])),
        }));
        assert!(state.apply(Msg::DiffSourceTree {
            key: key.clone(),
            generation,
            dir: "/src/Api".into(),
            result: Ok(source_page(vec![source_entry("/src/Api/Internal", true)])),
        }));

        let view = state.diff_view.as_ref().expect("diff");
        let source = view.source.as_ref().expect("source");
        assert!(source.is_expanded("/src/Api"), "second folder level opens");
        assert!(
            !source.is_expanded("/src/Api/Internal"),
            "folders below the two-level budget start collapsed"
        );
        assert_eq!(view.source_auto_expanded, 2);
        assert!(!view.source_auto_stopped);
    }

    #[test]
    fn diff_source_auto_expansion_stops_at_the_folder_budget() {
        let (mut state, key, generation) = source_state();
        let entries = (0..30)
            .map(|index| source_entry(&format!("/folder{index:02}"), true))
            .collect();
        assert!(state.apply(Msg::DiffSourceTree {
            key,
            generation,
            dir: "/".into(),
            result: Ok(source_page(entries)),
        }));

        let view = state.diff_view.as_ref().expect("diff");
        let source = view.source.as_ref().expect("source");
        assert_eq!(view.source_auto_expanded, SOURCE_AUTO_EXPAND_DIRS);
        assert!(view.source_auto_stopped, "the budget is reported");
        assert!(source.is_expanded("/folder00"));
        assert!(source.is_expanded("/folder19"));
        assert!(!source.is_expanded("/folder20"));
        assert!(!source.is_expanded("/folder29"));
    }

    #[test]
    fn diff_source_manual_collapse_survives_later_auto_expansion() {
        let (mut state, key, generation) = source_state();
        assert!(state.apply(Msg::DiffSourceTree {
            key,
            generation,
            dir: "/".into(),
            result: Ok(source_page(vec![
                source_entry("/src", true),
                source_entry("/docs", true),
            ])),
        }));
        state.toggle_diff_source_folder("/src");
        {
            let view = state.diff_view.as_ref().expect("diff");
            assert!(view.source_user_collapsed.contains("/src"));
            assert!(!view.source.as_ref().expect("source").is_expanded("/src"));
        }

        state.auto_expand_diff_source();
        state.set_diff_list_mode(DiffListMode::Changed);
        state.set_diff_list_mode(DiffListMode::Source);
        let view = state.diff_view.as_ref().expect("diff");
        assert!(
            !view.source.as_ref().expect("source").is_expanded("/src"),
            "manual collapse is not re-expanded by the automatic policy"
        );

        state.toggle_diff_source_folder("/src");
        let view = state.diff_view.as_ref().expect("diff");
        assert!(view.source.as_ref().expect("source").is_expanded("/src"));
        assert!(!view.source_user_collapsed.contains("/src"));
    }

    #[test]
    fn diff_source_replies_apply_and_stale_generations_are_ignored() {
        let mut state = State::init();
        let pr = diff_pr();
        let mut view = diff_view(&pr);
        let commit = view
            .iteration
            .as_ref()
            .expect("iteration")
            .source_commit
            .clone();
        view.source = Some(RepoExplorerState::new(Some(RepoRef::new(
            RepoRefKind::Commit,
            commit,
        ))));
        let key = view.key.clone();
        let generation = view.source.as_ref().expect("source").generation;
        state.diff_view = Some(view);

        assert!(state.apply(Msg::DiffSourceTree {
            key: key.clone(),
            generation,
            dir: "/".into(),
            result: Ok(RepoTreePage {
                entries: vec![crate::explorer::RepoTreeEntry {
                    path: "/src".into(),
                    name: "src".into(),
                    is_folder: true,
                    ..crate::explorer::RepoTreeEntry::default()
                }],
                truncated: false,
            }),
        }));
        assert!(state.apply(Msg::DiffSourceFile {
            key: key.clone(),
            generation,
            path: "/src/main.rs".into(),
            result: Ok(FileContent::text("fn main() {}\n")),
        }));
        let source = state
            .diff_view
            .as_ref()
            .and_then(|view| view.source.as_ref())
            .expect("source browser");
        assert_eq!(source.dir("/").expect("root").entries.len(), 1);
        assert_eq!(
            source
                .content("/src/main.rs")
                .and_then(|content| content.text.as_deref()),
            Some("fn main() {}\n")
        );

        assert!(
            !state.apply(Msg::DiffSourceTree {
                key: key.clone(),
                generation: generation.wrapping_sub(1),
                dir: "/".into(),
                result: Ok(RepoTreePage::default()),
            }),
            "a reply from an older tree generation is ignored"
        );
    }

    #[test]
    fn whole_file_replies_ignore_the_previous_selection() {
        let mut state = State::init();
        let pr = diff_pr();
        state.diff_view = Some(diff_view(&pr));
        let key = pr.key();
        assert!(
            !state.apply(Msg::DiffFileContent {
                key: key.clone(),
                path: "src/Bar.cs".into(),
                side: FileSide::Source,
                result: Ok(FileContent::text("bar\n")),
            }),
            "a late reply for another file is not inserted"
        );
        assert!(state.apply(Msg::DiffFileContent {
            key,
            path: "src/Foo.cs".into(),
            side: FileSide::Source,
            result: Ok(FileContent::text("foo\n")),
        }));
        let view = state.diff_view.as_ref().expect("diff open");
        assert_eq!(
            view.file_contents
                .get(&FileSide::Source)
                .and_then(|content| content.text.as_deref()),
            Some("foo\n")
        );
    }

    #[test]
    fn split_whole_file_queues_the_other_side_and_does_not_duplicate_the_read() {
        let mut state = State::init();
        let pr = diff_pr();
        let mut view = diff_view(&pr);
        view.content_mode = DiffContentMode::File;
        view.diff_layout = DiffLayout::Unified;
        view.file_side = FileSide::Source;
        view.file_contents.clear();
        // Simulate the normal case: the visible Source side is already in flight.
        view.file_content_loading = Some(FileSide::Source);
        state.diff_view = Some(view);
        state.backend = None;

        state.set_diff_layout(DiffLayout::SideBySide);
        let view = state.diff_view.as_ref().expect("diff open");
        assert_eq!(view.file_content_loading, Some(FileSide::Source));
        assert_eq!(view.file_content_queued, Some(FileSide::Base));
        assert_eq!(
            view.whole_file_sides(),
            vec![FileSide::Source, FileSide::Base]
        );
        assert!(
            state.shared.drain().is_empty(),
            "queueing the other side never starts a second concurrent read"
        );

        // The in-flight reply lets the queued Base side start through the same loader.
        assert!(state.apply(Msg::DiffFileContent {
            key: pr.key(),
            path: "src/Foo.cs".into(),
            side: FileSide::Source,
            result: Ok(FileContent::text("source\n")),
        }));
        let view = state.diff_view.as_ref().expect("diff open");
        assert_eq!(
            view.file_contents
                .get(&FileSide::Source)
                .and_then(|content| content.text.as_deref()),
            Some("source\n")
        );
        assert_eq!(view.file_content_loading, None);
        assert_eq!(view.file_content_queued, None);
        assert!(
            view.file_content_error
                .as_ref()
                .is_some_and(|(side, _)| *side == FileSide::Base),
            "the queued read ran; without a backend it reports a local error"
        );
    }

    #[test]
    fn selecting_a_deleted_file_resets_the_whole_file_side_to_base() {
        let mut state = State::init();
        let pr = diff_pr();
        let mut view = diff_view(&pr);
        view.content_mode = DiffContentMode::File;
        view.file_contents
            .insert(FileSide::Source, Arc::new(FileContent::text("old")));
        view.files.push(PrChange {
            path: "/src/Gone.cs".into(),
            change_type: "delete".into(),
            ..PrChange::default()
        });
        state.diff_view = Some(view);
        state.select_diff_file("/src/Gone.cs".into());
        let view = state.diff_view.as_ref().expect("diff open");
        assert_eq!(view.file_side, FileSide::Base);
        assert!(view.file_contents.is_empty());
        assert_eq!(
            view.selected.as_deref(),
            Some("/src/Gone.cs"),
            "the deleted file stays selected even without a backend"
        );
    }

    #[test]
    fn viewed_marks_survive_a_store_restart() {
        let pr = diff_pr();
        let iteration = PrIteration {
            id: 7,
            source_commit: "source".into(),
            target_commit: "target".into(),
            common_commit: "common".into(),
            created: now_iso(),
        };
        let files = diff_files();
        let path = std::env::temp_dir().join(format!(
            "devbridge-viewed-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let key = viewed_pref_key(&pr).expect("pref key");
        {
            let mut store = Store::open(&path).expect("open temp store");
            let mut view = DiffView {
                iteration: Some(iteration.clone()),
                files: files.clone(),
                ..DiffView::default()
            };
            view.set_viewed("/src/Foo.cs", true);
            let payload = serde_json::to_string(&ViewedFiles {
                iteration_id: iteration.id,
                files: viewed_preferences(&view),
            })
            .expect("serialize viewed");
            store.set_pref(&key, &payload).expect("persist viewed");
        }
        let store = Store::open(&path).expect("reopen temp store");
        let restored = viewed_files_for(&store, &pr, &iteration, &files);
        assert_eq!(restored, ["src/Foo.cs".to_string()].into_iter().collect());
        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn session_restore_never_contains_the_diff_or_composer() {
        let mut state = State::init();
        let pr = diff_pr();
        state.diff_view = Some(diff_view(&pr));
        if let Some(view) = &mut state.diff_view {
            view.threads = ThreadIndex::from_threads(vec![reply_thread(55)]);
        }
        assert!(state.start_diff_reply(55));
        if let Some(view) = &mut state.diff_view {
            view.composer.as_mut().unwrap().text = TextEdit::new("private draft");
            view.set_viewed("/src/Foo.cs", true);
        }
        let json = serde_json::to_string(&state.ui_session()).expect("session json");
        assert!(!json.contains("diff_view"));
        assert!(!json.contains("composer"));
        assert!(!json.contains("private draft"));
        assert!(!json.contains("viewed"));
    }

    fn live_drain_until(
        state: &mut State,
        timeout: std::time::Duration,
        done: impl Fn(&State) -> bool,
    ) {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            for msg in state.shared.drain() {
                state.apply(msg);
            }
            if done(state) {
                return;
            }
            if std::time::Instant::now() >= deadline {
                panic!("live REST diff verification timed out");
            }
            thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// Read-only verification against a real Azure DevOps PR. Opt in with:
    /// `DEBRIDGE_LIVE_TEST=1 DEBRIDGE_LIVE_ORG=https://dev.azure.com/contoso \
    ///  DEBRIDGE_LIVE_PROJECT=Platform DEBRIDGE_LIVE_PR_ID=31893 \
    ///  cargo test live_diff_viewer_large_pull_request -- --ignored --nocapture`
    ///
    /// This test never votes, posts a comment or writes to Azure DevOps.
    #[test]
    #[ignore = "live REST read-only PR diff verification"]
    fn live_diff_viewer_large_pull_request() {
        if std::env::var("DEBRIDGE_LIVE_TEST").as_deref() != Ok("1") {
            eprintln!("skipping live diff verification: set DEBRIDGE_LIVE_TEST=1");
            return;
        }
        let org_url = std::env::var("DEBRIDGE_LIVE_ORG")
            .unwrap_or_else(|_| "https://dev.azure.com/contoso".into());
        let project = std::env::var("DEBRIDGE_LIVE_PROJECT").unwrap_or_else(|_| "Platform".into());
        let pr_id: i64 = std::env::var("DEBRIDGE_LIVE_PR_ID")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(31_893);

        let mut state = State::init();
        let backend = state
            .backend
            .clone()
            .expect("Azure CLI and a signed-in session are required");
        let pr = ["active", "completed"]
            .iter()
            .find_map(|status| {
                backend
                    .pull_requests(&org_url, &project, status, 500)
                    .ok()
                    .and_then(|prs| prs.into_iter().find(|pr| pr.id == pr_id))
            })
            .expect("live pull request not found in active or completed PRs");

        state.open_diff_view(&pr);
        live_drain_until(&mut state, std::time::Duration::from_secs(120), |state| {
            state.diff_view.as_ref().is_some_and(|view| {
                !view.loading_files && (!view.threads_loading || view.threads_error.is_some())
            })
        });
        let view = state.diff_view.as_ref().expect("diff view open");
        assert!(
            view.files.len() >= 100,
            "PR #{pr_id} only listed {} changed files",
            view.files.len()
        );
        println!(
            "live PR #{pr_id} comment threads: {} ({} general, {} file)",
            view.comment_count(),
            view.general_threads().len(),
            view.comment_count() - view.general_threads().len()
        );
        let iteration = view.iteration.as_ref().expect("iteration");
        println!(
            "live PR #{pr_id} “{}” · {} changed files · iteration {} · {} → {}",
            pr.title,
            view.files.len(),
            iteration.id,
            iteration.target_commit.chars().take(8).collect::<String>(),
            iteration.source_commit.chars().take(8).collect::<String>()
        );

        let selected = view
            .files
            .iter()
            .find(|change| {
                let path = change.display_path().to_ascii_lowercase();
                !change.is_folder
                    && !change.is_binary.unwrap_or(false)
                    && !path.ends_with(".json")
                    && (path.ends_with(".cs")
                        || path.ends_with(".rs")
                        || path.ends_with(".md")
                        || path.ends_with(".yml")
                        || path.ends_with(".yaml"))
            })
            .or_else(|| view.files.first())
            .cloned()
            .expect("a changed file");
        let selected_path = selected.display_path().to_string();
        state.select_diff_file(selected.path.clone());
        live_drain_until(&mut state, std::time::Duration::from_secs(120), |state| {
            state.diff_view.as_ref().is_some_and(|view| {
                view.selected.as_deref() == Some(selected.path.as_str()) && !view.file_loading
            })
        });
        let view = state.diff_view.as_ref().expect("diff view open");
        let file = view.file.as_ref().expect("selected file diff");
        assert!(
            file.note.is_none() && !file.binary && !file.too_large,
            "selected file did not render a text diff: {:?}",
            file.note
        );
        assert!(
            !file.lines.is_empty(),
            "selected file diff had no rendered lines"
        );
        println!(
            "selected {} · {} diff rows · +{} −{} · {}",
            selected_path,
            file.lines.len(),
            file.additions,
            file.deletions,
            if file.truncated {
                "truncated"
            } else {
                "complete"
            }
        );

        // Read-only: close without voting or touching the pull request.
        state.close_diff_view();
        assert!(state.diff_view.is_none());
    }
    #[test]
    fn pr_management_actions_require_explicit_submit_and_report_errors() {
        let mut state = State::init();
        crate::fixtures::pull_requests(&mut state);
        state.backend = None;
        let pr = state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter())
            .find(|pr| pr.id == 31915)
            .cloned()
            .expect("fixture PR");

        let kinds = vec![
            PrActionKind::Abandon,
            PrActionKind::AutoComplete {
                strategy: MergeStrategy::NoFastForward,
                delete_source_branch: false,
            },
            PrActionKind::CancelAutoComplete,
            PrActionKind::SetDraft { draft: true },
            PrActionKind::SetDraft { draft: false },
            PrActionKind::Edit {
                title: Box::new(TextEdit::new("Updated title")),
                description: Box::new(TextEdit::new("Updated description")),
            },
        ];
        for kind in kinds {
            state.open_pr_action(&pr, kind);
            assert!(state.pr_action.is_some());
            state.submit_pr_action();
            let action = state.pr_action.as_ref().expect("action stays open");
            assert!(!action.busy);
            assert!(
                action
                    .error
                    .as_deref()
                    .is_some_and(|error| error.contains("No Azure DevOps provider")),
                "{:?}",
                action.error
            );
            if let Some(action) = state.pr_action.as_mut() {
                action.busy = true;
            }
            state.cancel_pr_action();
            assert!(
                state.pr_action.is_some(),
                "busy actions cannot be cancelled"
            );
            if let Some(action) = state.pr_action.as_mut() {
                action.busy = false;
            }
            state.cancel_pr_action();
            assert!(state.pr_action.is_none());
        }

        state.open_pr_action(
            &pr,
            PrActionKind::Edit {
                title: Box::new(TextEdit::new("  ")),
                description: Box::new(TextEdit::new("Body")),
            },
        );
        state.submit_pr_action();
        assert!(
            state
                .pr_action
                .as_ref()
                .and_then(|action| action.error.as_deref())
                .is_some_and(|error| error.contains("title cannot be empty"))
        );

        state.open_pr_action(
            &pr,
            PrActionKind::AutoComplete {
                strategy: MergeStrategy::NoFastForward,
                delete_source_branch: false,
            },
        );
        state.set_auto_complete_strategy(MergeStrategy::Rebase);
        state.toggle_auto_complete_delete_branch();
        assert!(matches!(
            state.pr_action.as_ref().map(|action| &action.kind),
            Some(PrActionKind::AutoComplete {
                strategy: MergeStrategy::Rebase,
                delete_source_branch: true,
            })
        ));
    }

    #[test]
    fn pr_management_success_closes_the_modal_and_refreshes_the_cached_row() {
        let mut state = State::init();
        crate::fixtures::pull_requests(&mut state);
        state.backend = None;
        let pr = state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter())
            .find(|pr| pr.id == 31915)
            .cloned()
            .expect("fixture PR");

        state.open_pr_action(&pr, PrActionKind::Abandon);
        if let Some(action) = state.pr_action.as_mut() {
            action.request = 7;
            action.busy = true;
        }
        let mut abandoned = pr.clone();
        abandoned.status = "abandoned".into();
        abandoned.closed = Some("2026-12-01T10:00:00Z".into());
        assert!(state.apply(Msg::PrActionDone {
            key: pr.key(),
            request: 7,
            outcome: PrActionOutcome::Abandoned,
            result: Ok(abandoned),
        }));
        assert!(state.pr_action.is_none());
        assert_eq!(
            state.selected_pr_ref().map(|pr| pr.status.as_str()),
            Some("abandoned")
        );
        assert!(
            state
                .toast
                .as_ref()
                .is_some_and(|toast| toast.text == "Pull request abandoned")
        );

        state.open_pr_action(
            &pr,
            PrActionKind::AutoComplete {
                strategy: MergeStrategy::Squash,
                delete_source_branch: true,
            },
        );
        if let Some(action) = state.pr_action.as_mut() {
            action.request = 8;
            action.busy = true;
        }
        let auto = pr.clone();
        assert!(state.apply(Msg::PrActionDone {
            key: pr.key(),
            request: 8,
            outcome: PrActionOutcome::AutoCompleteSet,
            result: Ok(auto),
        }));
        let auto = state
            .selected_pr_ref()
            .and_then(|pr| pr.auto_complete.as_ref())
            .expect("auto-complete cached");
        assert_eq!(auto.merge_strategy, "squash");
        assert!(auto.delete_source_branch);

        let mut cancelled = pr.clone();
        state.open_pr_action(&pr, PrActionKind::CancelAutoComplete);
        if let Some(action) = state.pr_action.as_mut() {
            action.request = 9;
            action.busy = true;
        }
        assert!(state.apply(Msg::PrActionDone {
            key: pr.key(),
            request: 9,
            outcome: PrActionOutcome::AutoCompleteCancelled,
            result: Ok(cancelled.clone()),
        }));
        assert!(
            state
                .selected_pr_ref()
                .is_some_and(|pr| pr.auto_complete.is_none())
        );

        cancelled.draft = true;
        state.open_pr_action(&pr, PrActionKind::SetDraft { draft: true });
        if let Some(action) = state.pr_action.as_mut() {
            action.request = 10;
            action.busy = true;
        }
        assert!(state.apply(Msg::PrActionDone {
            key: pr.key(),
            request: 10,
            outcome: PrActionOutcome::DraftSet,
            result: Ok(cancelled.clone()),
        }));
        assert!(state.selected_pr_ref().is_some_and(|pr| pr.draft));

        cancelled.draft = false;
        state.open_pr_action(&pr, PrActionKind::SetDraft { draft: false });
        if let Some(action) = state.pr_action.as_mut() {
            action.request = 11;
            action.busy = true;
        }
        assert!(state.apply(Msg::PrActionDone {
            key: pr.key(),
            request: 11,
            outcome: PrActionOutcome::Published,
            result: Ok(cancelled.clone()),
        }));
        assert!(state.selected_pr_ref().is_some_and(|pr| !pr.draft));

        cancelled.title = "Edited title".into();
        cancelled.description = "Edited description".into();
        state.open_pr_action(
            &pr,
            PrActionKind::Edit {
                title: Box::new(TextEdit::new("Edited title")),
                description: Box::new(TextEdit::new("Edited description")),
            },
        );
        if let Some(action) = state.pr_action.as_mut() {
            action.request = 12;
            action.busy = true;
        }
        assert!(state.apply(Msg::PrActionDone {
            key: pr.key(),
            request: 12,
            outcome: PrActionOutcome::Edited,
            result: Ok(cancelled),
        }));
        assert_eq!(
            state.selected_pr_ref().map(|pr| pr.title.as_str()),
            Some("Edited title")
        );
        assert_eq!(
            state.selected_pr_ref().map(|pr| pr.description.as_str()),
            Some("Edited description")
        );
    }

    #[test]
    fn pr_create_validates_branches_and_title_before_any_write() {
        let mut state = State::init();
        crate::fixtures::repositories(&mut state);
        state.backend = None;
        assert!(state.open_pr_create_form());
        let form = state.pr_create.as_ref().expect("create form");
        assert_eq!(form.repo.name, "Catalog");
        assert_eq!(form.target.text, "main");
        assert_eq!(form.source.text, "");
        assert!(!form.draft);
        assert!(state.shared.drain().is_empty());
        let key = branch_key(&form.repo.org_url, &form.repo.project, &form.repo.name);
        assert!(state.repo_branches.contains_key(&key));

        let error = |state: &State| state.pr_create.as_ref().and_then(|form| form.error.clone());

        state.submit_pr_create();
        assert_eq!(error(&state).as_deref(), Some("Choose a source branch."));
        assert!(state.shared.drain().is_empty());

        if let Some(form) = state.pr_create.as_mut() {
            form.source = TextEdit::new("main");
            form.title = TextEdit::new("Same branch");
        }
        state.submit_pr_create();
        assert_eq!(
            error(&state).as_deref(),
            Some("The source and target branches must be different.")
        );
        assert!(state.shared.drain().is_empty());

        if let Some(form) = state.pr_create.as_mut() {
            form.source = TextEdit::new("feature/proj-41851-catalog");
            form.title = TextEdit::new("  ");
        }
        state.submit_pr_create();
        assert_eq!(error(&state).as_deref(), Some("Add a pull-request title."));
        assert!(state.shared.drain().is_empty());

        if let Some(form) = state.pr_create.as_mut() {
            form.title = TextEdit::new("Warm the catalog page cache");
        }
        state.submit_pr_create();
        assert_eq!(
            error(&state).as_deref(),
            Some("No Azure DevOps provider is available.")
        );
        assert!(!state.pr_create.as_ref().expect("form stays open").busy);
        assert!(state.shared.drain().is_empty());

        if let Some(form) = state.pr_create.as_mut() {
            form.busy = true;
        }
        state.toggle_pr_create_draft();
        assert!(
            !state.pr_create.as_ref().expect("form stays open").draft,
            "busy forms do not toggle"
        );
        state.close_pr_create_form();
        assert!(state.pr_create.is_some(), "busy forms cannot be closed");
        if let Some(form) = state.pr_create.as_mut() {
            form.busy = false;
            form.request = 9;
            form.error = None;
        }
        assert!(state.apply(Msg::PrCreated {
            request: 9,
            result: Err("Azure DevOps rejected the pull request.".into()),
        }));
        let form = state.pr_create.as_ref().expect("error keeps the form open");
        assert!(!form.busy);
        assert_eq!(
            form.error.as_deref(),
            Some("Azure DevOps rejected the pull request.")
        );
        state.close_pr_create_form();
        assert!(state.pr_create.is_none());

        let current_first = state.branch_suggestions_for(
            "https://dev.azure.com/contoso",
            "Platform",
            "Catalog",
            "FEATURE",
            "feature/proj-41851-catalog",
        );
        assert_eq!(
            current_first.first().map(String::as_str),
            Some("feature/proj-41851-catalog")
        );
        assert!(
            current_first
                .iter()
                .all(|branch| branch.to_ascii_lowercase().contains("feature"))
        );
        assert!(
            state
                .branch_suggestions_for(
                    "https://dev.azure.com/contoso",
                    "Platform",
                    "Catalog",
                    "not-a-branch",
                    "",
                )
                .is_empty()
        );
    }

    #[test]
    fn pr_create_success_caches_the_pull_request_and_opens_repo_detail() {
        let mut state = State::init();
        crate::fixtures::repositories(&mut state);
        state.backend = None;
        assert!(state.open_pr_create_form());
        let repo = state.pr_create.as_ref().expect("create form").repo.clone();
        if let Some(form) = state.pr_create.as_mut() {
            form.source = TextEdit::new("feature/proj-41851-catalog");
            form.title = TextEdit::new("Warm the catalog page cache");
            form.description = TextEdit::new("Warms the catalog after deploys.");
            form.draft = true;
            form.request = 7;
            form.busy = true;
        }
        let pr = PullRequest {
            org_url: repo.org_url.clone(),
            org_name: repo.org_name.clone(),
            project: repo.project.clone(),
            project_id: "project-1".into(),
            repo: repo.name.clone(),
            id: 32001,
            title: "Warm the catalog page cache".into(),
            description: "Warms the catalog after deploys.".into(),
            author: "Alex Doe".into(),
            author_unique: "alex@contoso.com".into(),
            source: "feature/proj-41851-catalog".into(),
            target: "main".into(),
            created: "2026-12-01T10:00:00Z".into(),
            updated: "2026-12-01T10:00:00Z".into(),
            status: "active".into(),
            draft: true,
            ..PullRequest::default()
        };
        let key = pr.key();
        assert!(state.apply(Msg::PrCreated {
            request: 7,
            result: Ok(pr.clone()),
        }));

        assert!(state.pr_create.is_none());
        assert_eq!(state.screen, Screen::Repositories);
        assert_eq!(state.selected_repo.as_deref(), Some(repo.key().as_str()));
        assert_eq!(state.repo_mode, RepoMode::PullRequests);
        assert_eq!(state.selected_pr.as_deref(), Some(pr.key().as_str()));
        assert_eq!(
            state.selected_pr_ref().map(|cached| cached.title.as_str()),
            Some("Warm the catalog page cache")
        );
        let snapshot = state
            .snapshots
            .get(&Snapshot::key(&pr.org_url, &pr.project))
            .expect("snapshot");
        let cached = snapshot
            .prs_open
            .iter()
            .find(|row| row.key() == pr.key())
            .expect("new PR is cached");
        assert!(cached.draft);
        assert_eq!(cached.source, "feature/proj-41851-catalog");
        assert!(snapshot.prs_merged.iter().all(|row| row.key() != pr.key()));
        assert!(
            state
                .toast
                .as_ref()
                .is_some_and(|toast| toast.text == "Pull request #32001 created")
        );
        assert!(state.shared.drain().is_empty());

        // A late duplicate response has no form to update.
        assert!(state.apply(Msg::PrCreated {
            request: 7,
            result: Ok(pr),
        }));
        assert!(state.pr_create.is_none());
        assert_eq!(state.selected_pr.as_deref(), Some(key.as_str()));
    }

    #[test]
    fn pr_create_submits_the_selected_reviewers_and_keeps_them_on_failure() {
        let mut state = State::init();
        crate::fixtures::repositories(&mut state);
        state.backend = None;
        assert!(state.open_pr_create_form());
        let first = IdentityRef {
            id: "id-1".into(),
            display_name: "Alex Morgan".into(),
            unique_name: "alex@contoso.com".into(),
        };
        let second = IdentityRef {
            id: "id-2".into(),
            display_name: "Sam Lee".into(),
            unique_name: "sam@contoso.com".into(),
        };
        if let Some(form) = state.pr_create.as_mut() {
            form.source = TextEdit::new("feature/proj-41851-catalog");
            form.title = TextEdit::new("Warm the catalog page cache");
            form.reviewers = vec![first.clone(), second.clone()];
        }
        let payload = state.pr_create.as_ref().expect("form").request();
        assert_eq!(payload.source, "feature/proj-41851-catalog");
        assert_eq!(
            payload
                .reviewers
                .iter()
                .map(|reviewer| reviewer.id.as_str())
                .collect::<Vec<_>>(),
            vec!["id-1", "id-2"]
        );
        assert!(state.shared.drain().is_empty(), "form state sends nothing");

        state.submit_pr_create();
        let form = state.pr_create.as_ref().expect("form stays open");
        assert_eq!(
            form.error.as_deref(),
            Some("No Azure DevOps provider is available.")
        );
        assert_eq!(
            form.reviewers.len(),
            2,
            "a failed submit keeps the selection"
        );
        assert!(state.shared.drain().is_empty());
        if let Some(form) = state.pr_create.as_mut() {
            form.request = 11;
            form.busy = true;
        }
        assert!(state.apply(Msg::PrCreated {
            request: 11,
            result: Err("Azure DevOps rejected the pull request.".into()),
        }));
        let form = state.pr_create.as_ref().expect("form stays open");
        assert_eq!(
            form.reviewers
                .iter()
                .map(|reviewer| reviewer.id.as_str())
                .collect::<Vec<_>>(),
            vec!["id-1", "id-2"],
            "a rejected request keeps the reviewers selected for the retry"
        );
        assert!(state.shared.drain().is_empty());
    }

    #[test]
    fn pr_create_reviewer_lookup_is_bounded_and_drops_stale_replies() {
        let mut state = State::init();
        crate::fixtures::repositories(&mut state);
        state.backend = None;
        assert!(state.open_pr_create_form());

        // A one-character prefix is not a search, and nothing is posted without a provider.
        if let Some(form) = state.pr_create.as_mut() {
            form.reviewer_query = TextEdit::new("a");
        }
        state.search_pr_create_reviewers();
        let form = state.pr_create.as_ref().expect("form");
        assert_eq!(form.reviewer_lookup_request, 0);
        assert!(form.reviewer_lookup_error.is_none());
        assert!(state.shared.drain().is_empty());

        if let Some(form) = state.pr_create.as_mut() {
            form.reviewer_query = TextEdit::new("al");
        }
        state.search_pr_create_reviewers();
        let form = state.pr_create.as_ref().expect("form");
        assert!(
            form.reviewer_lookup_error
                .as_deref()
                .is_some_and(|error| error.contains("No Azure DevOps provider")),
            "the lookup reports a missing provider instead of reaching the network"
        );
        assert!(state.shared.drain().is_empty());

        let identities: Vec<IdentityRef> = (0..25)
            .map(|index| IdentityRef {
                id: format!("id-{index}"),
                display_name: format!("Reviewer {index}"),
                unique_name: format!("reviewer{index}@contoso.com"),
            })
            .collect();
        if let Some(form) = state.pr_create.as_mut() {
            form.reviewer_lookup_request = 6;
            form.reviewer_lookup_busy = true;
        }
        assert!(state.apply(Msg::PrCreateReviewerLookup {
            request: 5,
            result: Ok(identities.clone()),
        }));
        let form = state.pr_create.as_ref().expect("form");
        assert!(
            form.reviewer_lookup_busy && form.reviewer_results.is_empty(),
            "a reply for an older request never replaces the newest results"
        );

        assert!(state.apply(Msg::PrCreateReviewerLookup {
            request: 6,
            result: Ok(identities),
        }));
        let form = state.pr_create.as_ref().expect("form");
        assert!(!form.reviewer_lookup_busy);
        assert_eq!(form.reviewer_results.len(), 20, "the lookup is bounded");

        // Selecting a result is form state only and never offers the same person twice.
        let picked = state.pr_create.as_ref().expect("form").reviewer_results[0].clone();
        state.add_pr_create_reviewer(&picked);
        state.add_pr_create_reviewer(&picked);
        let form = state.pr_create.as_ref().expect("form");
        assert_eq!(form.reviewers.len(), 1);
        assert!(
            form.reviewer_results
                .iter()
                .all(|identity| identity.id != form.reviewers[0].id),
            "a selected identity leaves the result list"
        );
        let id = form.reviewers[0].id.clone();
        state.remove_pr_create_reviewer(&id);
        assert!(state.pr_create.as_ref().expect("form").reviewers.is_empty());
        assert!(state.shared.drain().is_empty());
    }

    #[test]
    fn pr_create_template_only_fills_an_empty_untouched_description() {
        let identity = |state: &State| {
            state
                .pr_create
                .as_ref()
                .and_then(|form| form.template_hint.clone())
        };
        let description = |state: &State| {
            state
                .pr_create
                .as_ref()
                .map(|form| form.description.text.clone())
                .unwrap_or_default()
        };
        let template = "# Pull request\n\n- [ ] Tests added\n";

        let mut state = State::init();
        crate::fixtures::repositories(&mut state);
        state.backend = None;
        assert!(state.open_pr_create_form());
        if let Some(form) = state.pr_create.as_mut() {
            form.template_request = 4;
        }
        assert!(state.apply(Msg::PrCreateTemplate {
            request: 4,
            path: Some(".azuredevops/pull_request_template.md".into()),
            result: Ok(Some(template.into())),
        }));
        assert_eq!(description(&state), template);
        assert_eq!(
            identity(&state).as_deref(),
            Some(".azuredevops/pull_request_template.md")
        );

        // A stale reply, a missing template and a failed read all leave the form untouched.
        let mut state = State::init();
        crate::fixtures::repositories(&mut state);
        state.backend = None;
        assert!(state.open_pr_create_form());
        if let Some(form) = state.pr_create.as_mut() {
            form.template_request = 5;
        }
        assert!(state.apply(Msg::PrCreateTemplate {
            request: 4,
            path: Some("pull_request_template.md".into()),
            result: Ok(Some(template.into())),
        }));
        assert_eq!(description(&state), "");
        assert!(identity(&state).is_none());
        assert!(state.apply(Msg::PrCreateTemplate {
            request: 5,
            path: None,
            result: Ok(None),
        }));
        assert_eq!(
            description(&state),
            "",
            "a missing template is not an error"
        );
        assert!(identity(&state).is_none());
        assert!(state.apply(Msg::PrCreateTemplate {
            request: 5,
            path: None,
            result: Err("Azure DevOps rejected the template read.".into()),
        }));
        assert_eq!(description(&state), "");
        state.close_pr_create_form();
        assert!(state.pr_create.is_none());
        assert!(state.apply(Msg::PrCreateTemplate {
            request: 5,
            path: Some("pull_request_template.md".into()),
            result: Ok(Some(template.into())),
        }));
        assert!(
            state.pr_create.is_none(),
            "a closed form ignores late replies"
        );

        // Typed text always wins, even when the reply is for the current request.
        let mut state = State::init();
        crate::fixtures::repositories(&mut state);
        state.backend = None;
        assert!(state.open_pr_create_form());
        if let Some(form) = state.pr_create.as_mut() {
            form.template_request = 7;
            form.description_touched = true;
            form.description = TextEdit::new("Typed before the template arrived.");
        }
        assert!(state.apply(Msg::PrCreateTemplate {
            request: 7,
            path: Some("pull_request_template.md".into()),
            result: Ok(Some(template.into())),
        }));
        assert_eq!(description(&state), "Typed before the template arrived.");
        assert!(identity(&state).is_none());

        // An untouched description that already has text (for example a restored draft) stays.
        if let Some(form) = state.pr_create.as_mut() {
            form.description_touched = false;
        }
        assert!(state.apply(Msg::PrCreateTemplate {
            request: 7,
            path: Some("pull_request_template.md".into()),
            result: Ok(Some(template.into())),
        }));
        assert_eq!(description(&state), "Typed before the template arrived.");
        assert!(state.shared.drain().is_empty());
    }

    #[test]
    fn reviewer_lookup_add_and_remove_preserve_existing_votes() {
        let mut state = State::init();
        crate::fixtures::pull_requests(&mut state);
        state.backend = None;
        let pr = state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter())
            .find(|pr| pr.id == 31915)
            .cloned()
            .expect("fixture PR");
        let votes_before: Vec<(String, i32)> = pr
            .reviewers
            .iter()
            .map(|reviewer| (reviewer.unique_name.clone(), reviewer.vote))
            .collect();
        state.open_pr_reviewers(&pr);
        let identity = IdentityRef {
            id: "identity-new".into(),
            display_name: "New Reviewer".into(),
            unique_name: "new@contoso.com".into(),
        };
        if let Some(form) = state.pr_reviewers_form.as_mut() {
            form.lookup_request = 3;
            form.lookup_busy = true;
        }
        assert!(state.apply(Msg::ReviewerLookup {
            key: pr.key(),
            request: 3,
            result: Ok(vec![identity.clone()]),
        }));
        let form = state.pr_reviewers_form.as_ref().expect("reviewers form");
        assert_eq!(form.results.len(), 1);
        assert!(!form.lookup_busy);

        state.add_pr_reviewer(&identity);
        assert!(
            state
                .pr_reviewers_form
                .as_ref()
                .and_then(|form| form.action_error.as_deref())
                .is_some_and(|error| error.contains("No Azure DevOps provider"))
        );
        if let Some(form) = state.pr_reviewers_form.as_mut() {
            form.action_error = None;
            form.action_busy = Some(identity.unique_name.clone());
            form.change_request = 4;
        }
        assert!(state.apply(Msg::ReviewerChanged {
            key: pr.key(),
            request: 4,
            change: ReviewerChange::Added(identity.clone()),
            result: Ok(()),
        }));
        let form = state.pr_reviewers_form.as_ref().expect("reviewers form");
        assert!(
            form.pr
                .reviewers
                .iter()
                .any(|reviewer| reviewer.unique_name == identity.unique_name)
        );
        for (unique, vote) in &votes_before {
            assert!(
                form.pr
                    .reviewers
                    .iter()
                    .any(|reviewer| &reviewer.unique_name == unique && reviewer.vote == *vote),
                "existing vote for {unique} was not preserved"
            );
        }
        assert!(state.selected_pr_ref().is_some_and(|pr| {
            pr.reviewers
                .iter()
                .any(|r| r.unique_name == identity.unique_name)
        }));

        let added = form
            .pr
            .reviewers
            .iter()
            .find(|reviewer| reviewer.unique_name == identity.unique_name)
            .cloned()
            .expect("added reviewer");
        state.request_remove_pr_reviewer(&added);
        assert!(
            state
                .pr_reviewers_form
                .as_ref()
                .is_some_and(|form| form.pending_remove.is_some())
        );
        state.cancel_remove_pr_reviewer();
        assert!(
            state
                .pr_reviewers_form
                .as_ref()
                .is_some_and(|form| form.pending_remove.is_none())
        );

        state.request_remove_pr_reviewer(&added);
        if let Some(form) = state.pr_reviewers_form.as_mut() {
            form.pending_remove = None;
            form.action_busy = Some(identity.unique_name.clone());
            form.change_request = 5;
        }
        assert!(state.apply(Msg::ReviewerChanged {
            key: pr.key(),
            request: 5,
            change: ReviewerChange::Removed {
                id: identity.id.clone(),
                unique_name: identity.unique_name.clone(),
            },
            result: Ok(()),
        }));
        let form = state.pr_reviewers_form.as_ref().expect("reviewers form");
        assert!(
            !form
                .pr
                .reviewers
                .iter()
                .any(|reviewer| reviewer.unique_name == identity.unique_name)
        );
        for (unique, vote) in &votes_before {
            assert!(
                form.pr
                    .reviewers
                    .iter()
                    .any(|reviewer| &reviewer.unique_name == unique && reviewer.vote == *vote),
                "removing a reviewer changed another vote for {unique}"
            );
        }

        if let Some(form) = state.pr_reviewers_form.as_mut() {
            form.action_busy = Some("new@contoso.com".into());
        }
        state.close_pr_reviewers();
        assert!(
            state.pr_reviewers_form.is_some(),
            "busy reviewer updates lock the dialog"
        );
        if let Some(form) = state.pr_reviewers_form.as_mut() {
            form.action_busy = None;
        }
        state.close_pr_reviewers();
        assert!(state.pr_reviewers_form.is_none());
    }
    #[test]
    fn inline_jira_link_search_is_debounced_stale_guarded_and_saves_the_title() {
        let mut state = State::init();
        crate::fixtures::jira_prs(&mut state);
        state.backend = None;
        let pr = state.selected_pr_ref().cloned().expect("fixture PR");
        let issue = state
            .jira_issues
            .get("PROJ-41053")
            .cloned()
            .expect("fixture issue");
        assert_eq!(
            state.jira_title_with_issue(&pr, &issue),
            "feat: PROJ-41851, PROJ-41053 expose catalog pagination in the public API",
            "the result preview shows the title linking would produce"
        );

        state.jira_link.query = TextEdit::new("gateway");
        state.jira_link_query_changed();
        assert!(
            state.jira_link_search_due.is_some(),
            "autocomplete is debounced"
        );
        state.jira_link_search_due = None;
        state.jira_link.query = TextEdit::new("x".repeat(121));
        state.search_jira_link_now();
        assert!(
            state
                .jira_link
                .error
                .as_deref()
                .is_some_and(|error| error.contains("120 characters"))
        );

        state.jira_link.pr_key = pr.key();
        state.jira_link.query = TextEdit::new("gateway");
        state.jira_link.loading = true;
        state.jira_link.search_request = 2;
        state.jira_link.error = None;
        assert!(state.apply(Msg::JiraLinkSearch {
            key: pr.key(),
            request: 1,
            query: "old".into(),
            result: Ok(vec![issue.clone()]),
        }));
        assert!(
            state.jira_link.results.is_empty() && state.jira_link.loading,
            "an older response cannot replace a newer search"
        );
        assert!(state.apply(Msg::JiraLinkSearch {
            key: pr.key(),
            request: 2,
            query: "gateway".into(),
            result: Ok(vec![issue.clone()]),
        }));
        assert_eq!(state.jira_link.results.len(), 1);

        state.jira_link.query = TextEdit::new("broken");
        state.jira_link.search_request = 3;
        state.jira_link.loading = true;
        assert!(state.apply(Msg::JiraLinkSearch {
            key: pr.key(),
            request: 3,
            query: "broken".into(),
            result: Err("Jira returned HTTP 500".into()),
        }));
        assert!(
            state
                .jira_link
                .error
                .as_deref()
                .is_some_and(|error| error.contains("HTTP 500"))
        );

        state.select_jira_link_result(&issue);
        assert!(
            state
                .jira_link
                .error
                .as_deref()
                .is_some_and(|error| error.contains("No Azure DevOps provider"))
        );
        let keys = vec!["PROJ-41851".to_string(), "PROJ-41053".to_string()];
        state.jira_link.busy = true;
        state.jira_link.title_request = 7;
        state.jira_link.error = None;
        state.jira_link.query = TextEdit::new("gateway");
        state.jira_link.results = vec![issue.clone()];
        let mut updated = pr.clone();
        updated.title = format!(
            "feat: {} Expose catalog pagination in the public API",
            keys.join(", ")
        );
        assert!(state.apply(Msg::JiraTitleSaved {
            key: pr.key(),
            request: 7,
            action: Box::new(JiraTitleAction::Linked {
                issue: Box::new(issue),
                keys: keys.clone(),
            }),
            result: Box::new(Ok(updated.clone())),
        }));
        assert!(!state.jira_link.busy);
        assert_eq!(
            state.jira_link.query.text, "gateway",
            "a successful link keeps the search query"
        );
        assert!(
            state
                .jira_link
                .results
                .iter()
                .any(|candidate| candidate.key == "PROJ-41053"),
            "a successful link keeps the results so another issue can be linked"
        );
        assert!(
            state
                .jira_link_notice
                .as_deref()
                .is_some_and(|notice| notice.contains("PROJ-41053") && notice.contains("PR title:"))
        );
        assert_eq!(state.linked_jira_keys(&updated), keys);
        assert_eq!(
            state.selected_pr_ref().map(|pr| pr.title.as_str()),
            Some(updated.title.as_str())
        );
        let persisted = state
            .db
            .pref(JIRA_LINKS_PREF)
            .unwrap()
            .expect("persisted links");
        assert!(persisted.contains("PROJ-41053"));
    }

    #[test]
    fn jira_create_defaults_to_the_linked_project_and_validates_required_fields() {
        let mut state = State::init();
        crate::fixtures::jira_prs(&mut state);
        state.backend = None;
        state.jira.projects = TextEdit::new("OTHER, PROJ");
        open_offline_jira_create(&mut state);
        let form = state.jira_create.as_ref().expect("create form");
        assert_eq!(form.project, "PROJ");
        assert_eq!(form.matched_project.as_deref(), Some("PROJ"));
        assert_eq!(form.projects, vec!["OTHER", "PROJ"]);
        assert_eq!(form.issue_type, JiraIssueType::Story);
        assert_eq!(form.summary.text, "CatalogApi: ");
        assert_eq!(form.summary.anchor, form.summary.text.len());
        assert!(
            form.project_hint()
                .contains("matches the linked issue project")
        );

        state.jira_create.as_mut().expect("create form").summary = TextEdit::default();
        state.submit_jira_create();
        assert!(
            state
                .jira_create
                .as_ref()
                .and_then(|form| form.error.as_deref())
                .is_some_and(|error| error.contains("summary"))
        );
        assert!(
            state.shared.drain().is_empty(),
            "validation never starts a Jira request"
        );

        let form = state.jira_create.as_mut().expect("create form");
        form.summary = TextEdit::new("Catalog cache warmup");
        form.project.clear();
        state.submit_jira_create();
        assert!(
            state
                .jira_create
                .as_ref()
                .and_then(|form| form.error.as_deref())
                .is_some_and(|error| error.contains("Choose a Jira project"))
        );

        state.set_jira_create_project("missing");
        assert_eq!(
            state.jira_create.as_ref().map(|form| form.project.as_str()),
            Some(""),
            "unknown projects are ignored by the selector"
        );
        state.set_jira_create_project("proj");
        assert_eq!(
            state.jira_create.as_ref().map(|form| form.project.as_str()),
            Some("PROJ"),
            "project choice is canonicalized to the configured key"
        );
        state.set_jira_create_type(JiraIssueType::Bug);
        assert_eq!(
            state.jira_create.as_ref().map(|form| form.issue_type),
            Some(JiraIssueType::Bug)
        );
        assert!(state.shared.drain().is_empty());
    }

    #[test]
    fn jira_create_prefills_the_summary_from_the_pull_requests_repository() {
        let mut state = State::init();
        crate::fixtures::jira_prs(&mut state);
        open_offline_jira_create(&mut state);
        let form = state.jira_create.as_ref().expect("create form");
        assert_eq!(form.summary.text, "CatalogApi: ");
        assert_eq!(
            form.summary.focus,
            form.summary.text.len(),
            "the caret starts at the end of the prefix so typing continues the summary"
        );

        state.jira_create.as_mut().expect("create form").summary =
            TextEdit::new("CatalogApi: Checkout timeout");
        state.set_jira_create_type(JiraIssueType::Bug);
        state.set_jira_create_project("PROJ");
        state.open_jira_create_form();
        assert_eq!(
            state
                .jira_create
                .as_ref()
                .map(|form| form.summary.text.as_str()),
            Some("CatalogApi: Checkout timeout"),
            "an already-open form keeps the user's summary"
        );

        let pr = state.selected_pr_ref().cloned().expect("fixture PR");
        let snapshot_key = Snapshot::key(&pr.org_url, &pr.project);
        state.close_jira_create_form();
        {
            let snapshot = state.snapshots.get_mut(&snapshot_key).expect("snapshot");
            for repo in &mut snapshot.repos {
                repo.name = "ids-sales".into();
            }
            for row in snapshot
                .prs_open
                .iter_mut()
                .chain(snapshot.prs_merged.iter_mut())
            {
                row.repo = "ids-sales".into();
            }
        }
        open_offline_jira_create(&mut state);
        assert_eq!(
            state
                .jira_create
                .as_ref()
                .map(|form| form.summary.text.clone()),
            Some("SalesApi: ".into())
        );

        state.close_jira_create_form();
        {
            let snapshot = state.snapshots.get_mut(&snapshot_key).expect("snapshot");
            for repo in &mut snapshot.repos {
                repo.name.clear();
            }
            for row in snapshot
                .prs_open
                .iter_mut()
                .chain(snapshot.prs_merged.iter_mut())
            {
                row.repo.clear();
            }
        }
        open_offline_jira_create(&mut state);
        assert!(
            state
                .jira_create
                .as_ref()
                .is_some_and(|form| form.summary.text.is_empty()),
            "an empty repository name leaves the summary empty"
        );

        state.close_jira_create_form();
        state
            .snapshots
            .get_mut(&snapshot_key)
            .expect("snapshot")
            .repos
            .clear();
        open_offline_jira_create(&mut state);
        assert!(
            state
                .jira_create
                .as_ref()
                .is_some_and(|form| form.summary.text.is_empty()),
            "a missing repository leaves the summary empty"
        );
    }

    #[test]
    fn jira_create_uses_the_first_configured_project_when_no_key_matches() {
        let mut state = State::init();
        crate::fixtures::jira_prs(&mut state);
        state.jira.projects = TextEdit::new("ABC, DEF");
        open_offline_jira_create(&mut state);
        let form = state.jira_create.as_ref().expect("create form");
        assert_eq!(form.project, "ABC");
        assert_eq!(form.matched_project, None);
        assert_eq!(form.projects.len(), 2);
        assert!(form.project_hint().contains("first configured project"));
    }

    #[test]
    fn jira_create_metadata_uses_cache_and_tracks_selections() {
        let mut state = State::init();
        crate::fixtures::jira_prs(&mut state);
        state.jira.projects = TextEdit::new("PROJ, ABC");
        open_offline_jira_create(&mut state);
        state.close_jira_create_form();
        state.cache_jira_project_metadata(
            "PROJ",
            JiraProjectMetadata {
                components: vec!["Platform".into(), "Checkout".into()],
                fix_versions: vec!["1.4.59".into(), "1.5.0".into()],
                epics: Vec::new(),
            },
        );
        state.cache_jira_project_metadata(
            "ABC",
            JiraProjectMetadata {
                components: vec!["Admin".into()],
                fix_versions: vec!["2.0.0".into()],
                epics: Vec::new(),
            },
        );
        state.open_jira_create_form();
        let form = state.jira_create.as_ref().expect("create form");
        assert_eq!(form.project, "PROJ");
        assert!(!form.metadata_loading);
        assert!(form.metadata_error.is_none());
        assert_eq!(
            form.components,
            vec!["Platform".to_string(), "Checkout".to_string()]
        );
        assert_eq!(
            form.fix_versions,
            vec!["1.4.59".to_string(), "1.5.0".to_string()]
        );
        assert!(state.shared.drain().is_empty());

        state.set_jira_create_component("Platform");
        state.set_jira_create_component("Checkout");
        state.set_jira_create_fix_version("1.5.0");
        state.set_jira_create_component("Missing");
        let form = state.jira_create.as_ref().expect("create form");
        assert_eq!(form.selected_component.as_deref(), Some("Checkout"));
        assert_eq!(form.selected_fix_version.as_deref(), Some("1.5.0"));
        state.clear_jira_create_component();
        state.clear_jira_create_fix_version();
        let form = state.jira_create.as_ref().expect("create form");
        assert!(form.selected_component.is_none());
        assert!(form.selected_fix_version.is_none());

        state.set_jira_create_component("Platform");
        state.set_jira_create_fix_version("1.4.59");
        state.set_jira_create_project("ABC");
        let form = state.jira_create.as_ref().expect("create form");
        assert_eq!(form.project, "ABC");
        assert_eq!(form.components, vec!["Admin"]);
        assert_eq!(form.fix_versions, vec!["2.0.0"]);
        assert!(form.selected_component.is_none());
        assert!(form.selected_fix_version.is_none());
        assert!(state.shared.drain().is_empty());
    }

    #[test]
    fn jira_create_metadata_messages_update_only_the_current_request() {
        let mut state = State::init();
        crate::fixtures::jira_prs(&mut state);
        open_offline_jira_create(&mut state);
        let form = state.jira_create.as_mut().expect("create form");
        form.project = "PROJ".into();
        form.metadata_request = 5;
        form.metadata_loading = true;
        form.metadata_error = None;
        assert!(state.apply(Msg::JiraCreateMetadata {
            project: "PROJ".into(),
            request: 4,
            result: Ok(JiraProjectMetadata::default()),
        }));
        assert!(
            state
                .jira_create
                .as_ref()
                .is_some_and(|form| form.metadata_loading),
            "stale metadata cannot replace the current request"
        );
        assert!(state.apply(Msg::JiraCreateMetadata {
            project: "PROJ".into(),
            request: 5,
            result: Ok(JiraProjectMetadata {
                components: vec!["Platform".into()],
                fix_versions: vec!["1.4.59".into()],
                epics: Vec::new(),
            }),
        }));
        let form = state.jira_create.as_ref().expect("create form");
        assert!(!form.metadata_loading);
        assert!(form.metadata_error.is_none());
        assert_eq!(form.components, vec!["Platform".to_string()]);
        assert_eq!(form.fix_versions, vec!["1.4.59".to_string()]);
        assert!(state.jira_project_metadata.values().any(|cache| {
            cache.metadata.components == vec!["Platform".to_string()]
                && cache.metadata.fix_versions == vec!["1.4.59".to_string()]
        }));

        let form = state.jira_create.as_mut().expect("create form");
        form.metadata_request = 6;
        form.metadata_loading = true;
        assert!(state.apply(Msg::JiraCreateMetadata {
            project: "PROJ".into(),
            request: 6,
            result: Err("Jira returned HTTP 500".into()),
        }));
        let form = state.jira_create.as_ref().expect("create form");
        assert!(!form.metadata_loading);
        assert!(
            form.metadata_error
                .as_deref()
                .is_some_and(|error| error.contains("HTTP 500"))
        );
    }

    #[test]
    fn jira_create_success_links_the_issue_and_updates_the_title() {
        let mut state = State::init();
        crate::fixtures::jira_prs(&mut state);
        state.backend = None;
        let pr = state.selected_pr_ref().cloned().expect("fixture PR");
        open_offline_jira_create(&mut state);
        state.jira_create.as_mut().expect("create form").request = 13;
        let created = JiraIssue {
            key: "PROJ-43100".into(),
            summary: "Catalog cache warmup".into(),
            issue_type: "Story".into(),
            assignee: Some("Alex Morgan".into()),
            updated: now_iso(),
            web_url: "https://contoso.atlassian.net/browse/PROJ-43100".into(),
            ..JiraIssue::default()
        };
        let keys = vec!["PROJ-41851".to_string(), "PROJ-43100".to_string()];
        let mut updated = pr.clone();
        updated.title =
            "feat: PROJ-41851, PROJ-43100 Expose catalog pagination in the public API".into();
        assert!(state.apply(Msg::JiraCreated {
            key: pr.key(),
            request: 13,
            issue: Some(Box::new(created.clone())),
            user: Some(Box::new(JiraUser {
                account_id: "5b10ac8d82e05b22cc7d4ef5".into(),
                display_name: "Alex Morgan".into(),
                email: "alex@contoso.com".into(),
                name: "alex".into(),
            })),
            links: keys.clone(),
            result: Box::new(Ok(updated.clone())),
        }));
        assert!(state.jira_create.is_none());
        assert_eq!(state.linked_jira_keys(&updated), keys);
        assert_eq!(
            state
                .jira_issues
                .get("PROJ-43100")
                .map(|issue| issue.summary.as_str()),
            Some("Catalog cache warmup")
        );
        assert_eq!(
            state.selected_pr_ref().map(|pr| pr.title.as_str()),
            Some(updated.title.as_str())
        );
        assert_eq!(
            state
                .jira_user
                .as_ref()
                .map(|user| user.display_name.as_str()),
            Some("Alex Morgan")
        );
        assert!(
            state
                .jira_link_notice
                .as_deref()
                .is_some_and(|notice| notice.contains("Created PROJ-43100"))
        );
        let persisted = state
            .db
            .pref(JIRA_LINKS_PREF)
            .unwrap()
            .expect("persisted links");
        assert!(persisted.contains("PROJ-43100"));
    }

    #[test]
    fn jira_create_title_failure_keeps_the_created_link_and_reports_the_error() {
        let mut state = State::init();
        crate::fixtures::jira_prs(&mut state);
        let pr = state.selected_pr_ref().cloned().expect("fixture PR");
        open_offline_jira_create(&mut state);
        state.jira_create.as_mut().expect("create form").request = 4;
        let created = JiraIssue {
            key: "PROJ-43101".into(),
            summary: "Gateway retry budget".into(),
            issue_type: "Bug".into(),
            ..JiraIssue::default()
        };
        let keys = vec!["PROJ-41851".to_string(), "PROJ-43101".to_string()];
        assert!(state.apply(Msg::JiraCreated {
            key: pr.key(),
            request: 4,
            issue: Some(Box::new(created)),
            user: None,
            links: keys.clone(),
            result: Box::new(Err("Azure DevOps rejected the title.".into())),
        }));
        assert!(state.jira_create.is_none());
        assert_eq!(state.linked_jira_keys(&pr), keys);
        assert!(
            state
                .jira_unlink_error
                .as_deref()
                .is_some_and(|error| error.contains("rejected the title"))
        );
        assert!(
            state
                .jira_link_notice
                .as_deref()
                .is_some_and(|notice| notice.contains("could not be updated"))
        );
    }

    #[test]
    fn jira_create_worker_failure_keeps_the_form_and_stale_results_are_ignored() {
        let mut state = State::init();
        crate::fixtures::jira_prs(&mut state);
        let pr = state.selected_pr_ref().cloned().expect("fixture PR");
        open_offline_jira_create(&mut state);
        state.jira_create.as_mut().expect("create form").request = 9;
        assert!(state.apply(Msg::JiraCreated {
            key: pr.key(),
            request: 8,
            issue: None,
            user: None,
            links: Vec::new(),
            result: Box::new(Err("stale".into())),
        }));
        assert!(
            state
                .jira_create
                .as_ref()
                .is_some_and(|form| form.error.is_none()),
            "a stale worker result cannot touch the current form"
        );
        assert!(state.apply(Msg::JiraCreated {
            key: pr.key(),
            request: 9,
            issue: None,
            user: None,
            links: Vec::new(),
            result: Box::new(Err("Jira rejected the request.".into())),
        }));
        let form = state.jira_create.as_ref().expect("form stays open");
        assert!(!form.busy);
        assert!(
            form.error
                .as_deref()
                .is_some_and(|error| error.contains("rejected the request"))
        );
    }

    #[test]
    fn jira_unlink_removes_branch_only_keys_and_persists_the_empty_list() {
        let mut state = State::init();
        crate::fixtures::jira_prs(&mut state);
        state.backend = None;
        let pr = state.selected_pr_ref().cloned().expect("fixture PR");
        assert!(pr.source.contains("PROJ-41851"));
        let mut updated = pr.clone();
        updated.title = "Expose catalog pagination in the public API".into();
        state.jira_unlink_busy = Some("PROJ-41851".into());
        state.jira_unlink_request = 9;
        assert!(state.apply(Msg::JiraTitleSaved {
            key: pr.key(),
            request: 9,
            action: Box::new(JiraTitleAction::Unlinked {
                key: "PROJ-41851".into(),
                keys: Vec::new(),
            }),
            result: Box::new(Ok(updated.clone())),
        }));
        assert!(
            state.linked_jira_keys(&updated).is_empty(),
            "an explicit empty list supersedes the branch-derived key"
        );
        let persisted = state
            .db
            .pref(JIRA_LINKS_PREF)
            .unwrap()
            .expect("persisted links");
        assert!(persisted.contains(&pr.key()));
        assert!(state.jira_unlink_busy.is_none());

        state.unlink_jira_issue(&updated, "PROJ-41851");
        assert!(state.jira_unlink_error.is_some());
    }
    #[test]
    fn policy_rerun_success_refreshes_once_and_keeps_failures_per_evaluation() {
        let mut state = State::init();
        crate::fixtures::pr_detail(&mut state);
        let pr = state.selected_pr_ref().cloned().expect("fixture PR");
        let failed = state
            .pr_detail
            .as_ref()
            .expect("fixture detail")
            .policies
            .iter()
            .find(|policy| policy.can_rerun())
            .cloned()
            .expect("failed fixture policy");
        let key = pr.key();
        let cache_key = State::policy_cache_key(&pr);
        let cached = Policy {
            name: "Cached refreshed policy".into(),
            kind: "Build".into(),
            status: "queued".into(),
            blocking: true,
            ..Policy::default()
        };
        let payload = serde_json::to_string(&PolicyCache {
            fetched_at: now_iso(),
            policies: vec![cached],
        })
        .expect("policy cache");
        state.db.cache_put(&cache_key, &payload).unwrap();

        state.policy_rerun_busy.insert(failed.evaluation_id.clone());
        state.policy_rerun_busy.insert("eval-other".into());
        state.apply(Msg::PolicyRerun {
            key: key.clone(),
            evaluation_id: failed.evaluation_id.clone(),
            result: Ok(()),
        });
        assert_eq!(state.policy_rerun_busy.len(), 1);
        assert!(state.policy_rerun_refresh_pending);
        assert_eq!(
            state.pr_detail.as_ref().expect("detail").policies.len(),
            3,
            "policies refresh only after every parallel requeue finishes"
        );

        state.apply(Msg::PolicyRerun {
            key: key.clone(),
            evaluation_id: "eval-other".into(),
            result: Ok(()),
        });
        assert!(state.policy_rerun_busy.is_empty());
        assert!(!state.policy_rerun_refresh_pending);
        let detail = state.pr_detail.as_ref().expect("detail");
        assert_eq!(detail.policies.len(), 1);
        assert_eq!(detail.policies[0].name, "Cached refreshed policy");
        assert!(detail.error.is_some(), "no backend leaves a local error");

        state.policy_rerun_busy.insert("eval-fail".into());
        state.apply(Msg::PolicyRerun {
            key,
            evaluation_id: "eval-fail".into(),
            result: Err("Azure DevOps said no".into()),
        });
        assert!(state.policy_rerun_busy.is_empty());
        assert_eq!(
            state
                .policy_rerun_errors
                .get("eval-fail")
                .map(String::as_str),
            Some("Azure DevOps said no")
        );
        assert!(
            state
                .toast
                .as_ref()
                .is_some_and(|toast| toast.error && toast.text.contains("Azure DevOps said no"))
        );
    }

    #[test]
    fn folder_viewed_toggle_persists_nested_marks() {
        let mut state = State::init();
        crate::fixtures::diff_viewer_files(&mut state);
        let (pr, src_paths) = {
            let view = state.diff_view.as_ref().expect("diff view");
            (
                view.pr.clone(),
                view.files
                    .iter()
                    .filter(|change| crate::diff::folder_contains_path("/src", &change.path))
                    .map(|change| normalize_path(&change.path).expect("path"))
                    .collect::<Vec<_>>(),
            )
        };
        assert!(src_paths.len() > 1);
        let pref_key = viewed_pref_key(&pr).expect("viewed pref key");

        state.toggle_diff_folder_viewed("/src");
        let payload = state.db.pref(&pref_key).unwrap().expect("persisted viewed");
        let saved: ViewedFiles = serde_json::from_str(&payload).expect("viewed JSON");
        for path in &src_paths {
            assert!(saved.files.contains_key(path), "missing {path}");
        }

        state.toggle_diff_folder_viewed("/src");
        let payload = state.db.pref(&pref_key).unwrap().expect("persisted viewed");
        let saved: ViewedFiles = serde_json::from_str(&payload).expect("viewed JSON");
        for path in &src_paths {
            assert!(!saved.files.contains_key(path), "still marked {path}");
        }
    }

    #[test]
    fn sidebar_width_and_collapse_prefs_restore_with_bounds() {
        let mut db = Store::open_in_memory().expect("in-memory store");
        assert_eq!(load_sidebar_width(&db), SIDEBAR_WIDTH_DEFAULT);
        assert!(!load_sidebar_collapsed(&db));

        db.set_pref(SIDEBAR_WIDTH_PREF, "321").unwrap();
        db.set_pref(SIDEBAR_COLLAPSED_PREF, "1").unwrap();
        assert_eq!(load_sidebar_width(&db), 321.0);
        assert!(load_sidebar_collapsed(&db));

        db.set_pref(SIDEBAR_WIDTH_PREF, "9999").unwrap();
        assert_eq!(load_sidebar_width(&db), SIDEBAR_WIDTH_MAX);
        db.set_pref(SIDEBAR_WIDTH_PREF, "12").unwrap();
        assert_eq!(load_sidebar_width(&db), SIDEBAR_WIDTH_MIN);
        for invalid in ["", "wide", "NaN", "inf"] {
            db.set_pref(SIDEBAR_WIDTH_PREF, invalid).unwrap();
            assert_eq!(
                load_sidebar_width(&db),
                SIDEBAR_WIDTH_DEFAULT,
                "invalid width {invalid:?} falls back to the default"
            );
        }
    }

    #[test]
    fn diff_defaults_without_preferences_are_diff_unified_and_show_whitespace() {
        let state = State::init();
        assert_eq!(
            state.diff_defaults,
            DiffDefaults {
                content_mode: DiffContentMode::Diff,
                layout: DiffLayout::Unified,
                ignore_whitespace: false,
            }
        );
        for pref in [
            DIFF_CONTENT_MODE_PREF,
            DIFF_LAYOUT_PREF,
            DIFF_IGNORE_WHITESPACE_PREF,
        ] {
            assert_eq!(state.db.pref(pref).unwrap(), None, "{pref} is unset");
        }
    }

    #[test]
    fn diff_toolbar_controls_are_per_view_and_show_one_hint() {
        let mut state = State::init();
        let pr = diff_pr();
        state.diff_view = Some(diff_view(&pr));
        assert!(!state.diff_defaults_hint_seen);

        state.set_diff_content_mode(DiffContentMode::File);
        assert_eq!(
            state.diff_view.as_ref().expect("diff open").content_mode,
            DiffContentMode::File
        );
        assert_eq!(
            state.diff_defaults,
            DiffDefaults::default(),
            "the toolbar changes only the open view"
        );
        for pref in [
            DIFF_CONTENT_MODE_PREF,
            DIFF_LAYOUT_PREF,
            DIFF_IGNORE_WHITESPACE_PREF,
        ] {
            assert_eq!(state.db.pref(pref).unwrap(), None, "{pref} stays unset");
        }
        assert!(
            state
                .toast
                .as_ref()
                .is_some_and(|toast| toast.text.contains("Settings → General")),
            "the first change explains where the default lives"
        );
        assert!(state.diff_defaults_hint_seen);
        assert_eq!(
            state.db.pref(DIFF_DEFAULTS_HINT_PREF).unwrap().as_deref(),
            Some("1")
        );

        state.toast = None;
        state.set_diff_layout(DiffLayout::SideBySide);
        assert_eq!(
            state.diff_view.as_ref().expect("diff open").diff_layout,
            DiffLayout::SideBySide
        );
        assert!(
            state.toast.is_none(),
            "the hint is shown at most once per install"
        );
        assert_eq!(state.diff_defaults, DiffDefaults::default());

        state.toggle_ignore_whitespace();
        assert!(
            state
                .diff_view
                .as_ref()
                .expect("diff open")
                .ignore_whitespace
        );
        assert!(!state.diff_defaults.ignore_whitespace);
        assert_eq!(
            state.db.pref(DIFF_IGNORE_WHITESPACE_PREF).unwrap(),
            None,
            "the whitespace control never writes the saved default"
        );
    }

    #[test]
    fn settings_diff_defaults_update_state_and_prefs_without_touching_the_view() {
        let mut state = State::init();
        let pr = diff_pr();
        state.diff_view = Some(diff_view(&pr));

        state.set_diff_default_content_mode(DiffContentMode::File);
        state.set_diff_default_layout(DiffLayout::SideBySide);
        state.set_diff_default_ignore_whitespace(true);

        assert_eq!(
            state.diff_defaults,
            DiffDefaults {
                content_mode: DiffContentMode::File,
                layout: DiffLayout::SideBySide,
                ignore_whitespace: true,
            }
        );
        assert_eq!(
            state.db.pref(DIFF_CONTENT_MODE_PREF).unwrap().as_deref(),
            Some("file")
        );
        assert_eq!(
            state.db.pref(DIFF_LAYOUT_PREF).unwrap().as_deref(),
            Some("split")
        );
        assert_eq!(
            state
                .db
                .pref(DIFF_IGNORE_WHITESPACE_PREF)
                .unwrap()
                .as_deref(),
            Some("1")
        );

        let view = state.diff_view.as_ref().expect("diff stays open");
        assert_eq!(view.content_mode, DiffContentMode::Diff);
        assert_eq!(view.diff_layout, DiffLayout::Unified);
        assert!(!view.ignore_whitespace);
        assert!(state.toast.is_none());
        assert_eq!(state.db.pref(DIFF_DEFAULTS_HINT_PREF).unwrap(), None);
    }

    #[test]
    fn reopening_a_diff_starts_from_the_remembered_defaults() {
        let mut state = State::init();
        state.set_diff_default_content_mode(DiffContentMode::File);
        state.set_diff_default_layout(DiffLayout::SideBySide);
        state.set_diff_default_ignore_whitespace(true);

        let pr = diff_pr();
        state.enter_diff_view(&pr);
        let view = state.diff_view.as_ref().expect("diff opened");
        assert_eq!(view.content_mode, DiffContentMode::File);
        assert_eq!(view.diff_layout, DiffLayout::SideBySide);
        assert!(view.ignore_whitespace);

        state.close_diff_view();
        state.enter_diff_view(&pr);
        let view = state.diff_view.as_ref().expect("diff reopened");
        assert_eq!(view.content_mode, DiffContentMode::File);
        assert_eq!(view.diff_layout, DiffLayout::SideBySide);
        assert!(view.ignore_whitespace);
    }

    #[test]
    fn diff_default_preferences_round_trip_through_a_store() {
        let path = std::env::temp_dir().join(format!(
            "devbridge-diff-defaults-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        {
            let mut store = Store::open(&path).expect("open temp store");
            store.set_pref(DIFF_CONTENT_MODE_PREF, "file").unwrap();
            store.set_pref(DIFF_LAYOUT_PREF, "split").unwrap();
            store.set_pref(DIFF_IGNORE_WHITESPACE_PREF, "1").unwrap();
        }
        let store = Store::open(&path).expect("reopen temp store");
        assert_eq!(
            load_diff_defaults(&store),
            DiffDefaults {
                content_mode: DiffContentMode::File,
                layout: DiffLayout::SideBySide,
                ignore_whitespace: true,
            }
        );
        assert_eq!(DiffContentMode::parse("unknown"), DiffContentMode::Diff);
        assert_eq!(DiffLayout::parse("unknown"), DiffLayout::Unified);
        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    fn update_release(tag: &str) -> Release {
        let version = tag.trim_start_matches(['v', 'V']);
        Release {
            tag_name: tag.into(),
            body: Some("Release notes".into()),
            html_url: format!("https://github.com/trojanmartin/DevBridge/releases/tag/{tag}"),
            published_at: Some("2026-12-01T10:00:00Z".into()),
            assets: vec![updater::ReleaseAsset {
                name: format!("DevBridge-{version}-macos-arm64.zip"),
                browser_download_url: format!(
                    "https://github.com/trojanmartin/DevBridge/releases/download/{tag}/DevBridge-{version}-macos-arm64.zip"
                ),
                size: 1024,
            }],
        }
    }

    #[test]
    fn update_checks_open_prompt_only_for_a_newer_release() {
        let mut state = State::init();
        assert_eq!(state.update.phase, UpdatePhase::Idle);
        assert!(state.update.auto_check);
        assert!(automatic_update_checks_disabled());
        state.screen = Screen::Dashboard;

        assert!(state.apply(Msg::UpdateChecked {
            manual: false,
            result: Ok(update_release("v9.0.0")),
        }));
        assert_eq!(state.update.phase, UpdatePhase::Available);
        assert!(state.update.modal_open);
        assert_eq!(
            state
                .update
                .release
                .as_ref()
                .and_then(|release| release.version().ok())
                .map(|version| version.to_string())
                .as_deref(),
            Some("9.0.0")
        );

        let mut up_to_date = State::init();
        assert!(up_to_date.apply(Msg::UpdateChecked {
            manual: true,
            result: Ok(update_release("v0.0.1")),
        }));
        assert_eq!(up_to_date.update.phase, UpdatePhase::UpToDate);
        assert!(!up_to_date.update.modal_open);
        assert!(up_to_date.update.error.is_none());

        let mut failed = State::init();
        assert!(failed.apply(Msg::UpdateChecked {
            manual: true,
            result: Err("offline".into()),
        }));
        assert_eq!(failed.update.phase, UpdatePhase::Error);
        assert_eq!(failed.update.error.as_deref(), Some("offline"));
        assert!(!failed.update.modal_open);
    }

    #[test]
    fn skipped_versions_suppress_automatic_prompts_but_not_manual_checks() {
        let mut state = State::init();
        state.screen = Screen::Dashboard;
        state.update.skipped_version = Some("9.0.0".into());
        assert!(state.apply(Msg::UpdateChecked {
            manual: false,
            result: Ok(update_release("v9.0.0")),
        }));
        assert_eq!(state.update.phase, UpdatePhase::Available);
        assert!(!state.update.modal_open, "automatic prompt is skipped");

        assert!(state.apply(Msg::UpdateChecked {
            manual: true,
            result: Ok(update_release("v9.0.0")),
        }));
        assert!(
            state.update.modal_open,
            "manual checks always show the prompt"
        );

        state.skip_update();
        assert!(!state.update.modal_open);
        assert_eq!(state.update.skipped_version.as_deref(), Some("9.0.0"));
        assert_eq!(
            state
                .db
                .pref(UPDATE_SKIPPED_VERSION_PREF)
                .unwrap()
                .as_deref(),
            Some("9.0.0")
        );
    }

    #[test]
    fn update_preferences_round_trip_and_auto_check_defaults_on() {
        let mut store = Store::open_in_memory().expect("in-memory store");
        let defaults = load_update_state(&store);
        assert!(defaults.auto_check);
        assert!(defaults.last_checked.is_none());
        assert!(defaults.skipped_version.is_none());

        store.set_pref(UPDATE_AUTO_CHECK_PREF, "0").unwrap();
        store
            .set_pref(UPDATE_LAST_CHECK_PREF, "2026-12-01T10:00:00Z")
            .unwrap();
        store
            .set_pref(UPDATE_SKIPPED_VERSION_PREF, "9.0.0")
            .unwrap();
        let loaded = load_update_state(&store);
        assert!(!loaded.auto_check);
        assert_eq!(loaded.last_checked.as_deref(), Some("2026-12-01T10:00:00Z"));
        assert_eq!(loaded.skipped_version.as_deref(), Some("9.0.0"));

        store
            .set_pref(UPDATE_LAST_CHECK_PREF, "not a time")
            .unwrap();
        assert!(load_update_state(&store).last_checked.is_none());
    }

    #[test]
    fn automatic_update_checks_wait_until_onboarding_finishes() {
        let mut state = State::init();
        assert_eq!(state.screen, Screen::Setup);
        assert!(state.update.auto_check);
        assert!(
            !state.automatic_update_check_allowed(),
            "automatic checks must not arm during first-run onboarding"
        );

        state.screen = Screen::Dashboard;
        assert!(state.automatic_update_check_allowed());

        state.update.phase = UpdatePhase::Checking;
        assert!(!state.automatic_update_check_allowed());
        state.update.phase = UpdatePhase::Idle;

        state.update.auto_check = false;
        assert!(!state.automatic_update_check_allowed());
    }

    #[test]
    fn automatic_prompts_wait_for_onboarding_and_modals_but_manual_checks_open() {
        let mut state = State::init();
        state.screen = Screen::Dashboard;
        state.settings_open = true;
        assert!(state.apply(Msg::UpdateChecked {
            manual: false,
            result: Ok(update_release("v9.0.0")),
        }));
        assert_eq!(state.update.phase, UpdatePhase::Available);
        assert!(
            !state.update.modal_open,
            "an automatic check must not steal focus from Settings"
        );

        assert!(state.apply(Msg::UpdateChecked {
            manual: true,
            result: Ok(update_release("v9.0.0")),
        }));
        assert!(
            state.update.modal_open,
            "a manual check still opens the update prompt over Settings"
        );

        let mut onboarding = State::init();
        assert_eq!(onboarding.screen, Screen::Setup);
        assert!(onboarding.apply(Msg::UpdateChecked {
            manual: false,
            result: Ok(update_release("v9.0.0")),
        }));
        assert_eq!(onboarding.update.phase, UpdatePhase::Available);
        assert!(
            !onboarding.update.modal_open,
            "an automatic result that arrives during onboarding stays in Settings-only state"
        );
        assert!(onboarding.apply(Msg::UpdateChecked {
            manual: true,
            result: Ok(update_release("v9.0.0")),
        }));
        assert!(onboarding.update.modal_open);
    }

    #[test]
    fn automatic_update_checks_stay_disabled_in_tests_and_schedule_nothing() {
        let mut state = State::init();
        let mut tx = Tx::default();
        state.poll(60.0, &mut tx);
        assert!(automatic_update_checks_disabled());
        assert!(state.update.next_auto_check.is_none());
        assert_eq!(state.update.phase, UpdatePhase::Idle);
        assert!(state.shared.drain().is_empty());
    }

    #[test]
    fn manual_update_actions_never_reach_network_or_spawn_a_test_installer() {
        let mut state = State::init();
        state.check_for_updates();
        assert_eq!(state.update.phase, UpdatePhase::Error);
        assert!(
            state
                .update
                .error
                .as_deref()
                .is_some_and(|error| error.contains("automated tests"))
        );
        assert!(state.shared.drain().is_empty());

        let mut state = State::init();
        state.update.phase = UpdatePhase::Available;
        state.update.release = Some(update_release("v9.0.0"));
        state.update.modal_open = true;
        state.update_and_restart();
        assert_eq!(state.update.phase, UpdatePhase::Error);
        assert!(state.update.modal_open);
        assert!(
            !state.update.install_when_ready,
            "a disabled test download must clear the one-click install intent"
        );
        assert!(state.update.installer.is_none());
        assert!(state.shared.drain().is_empty());

        let mut state = State::init();
        state.update.phase = UpdatePhase::Ready;
        state.update.staged = Some(StagedUpdate {
            version: updater::Version::parse("9.0.0").expect("version"),
            target: updater::Target::MacOsArm64,
            staged_path: std::path::PathBuf::from("/tmp/DevBridge.app"),
            temp_dir: std::path::PathBuf::from("/tmp/devbridge-update-test"),
        });
        let mut tx = Tx::default();
        state.install_update(&mut tx);
        assert_eq!(state.update.phase, UpdatePhase::Error);
        assert!(state.update.installer.is_none());
        assert!(state.shared.drain().is_empty());
    }

    #[test]
    fn one_click_update_installs_as_soon_as_the_verified_download_is_staged() {
        let mut state = State::init();
        state.update.phase = UpdatePhase::Downloading;
        state.update.install_when_ready = true;
        assert!(state.apply(Msg::UpdateDownloaded(Ok(StagedUpdate {
            version: updater::Version::parse("9.0.0").expect("version"),
            target: updater::Target::MacOsArm64,
            staged_path: std::path::PathBuf::from("/tmp/DevBridge.app"),
            temp_dir: std::path::PathBuf::from("/tmp/devbridge-update-test"),
        }))));
        assert_eq!(state.update.phase, UpdatePhase::Ready);

        let mut tx = Tx::default();
        state.poll(0.0, &mut tx);

        // Tests cannot spawn the real installer, so the disabled install path is the observable
        // proof that the click continued into installation without a second user action.
        assert_eq!(state.update.phase, UpdatePhase::Error);
        assert!(
            state
                .update
                .error
                .as_deref()
                .is_some_and(|error| error.contains("Installing updates is disabled"))
        );
        assert!(!state.update.install_when_ready);
        assert!(state.update.installer.is_none());
    }

    #[test]
    fn update_auto_toggle_persists_without_checking_immediately() {
        let mut state = State::init();
        assert!(state.update.auto_check);
        state.set_update_auto_check(false);
        assert!(!state.update.auto_check);
        assert_eq!(
            state.db.pref(UPDATE_AUTO_CHECK_PREF).unwrap().as_deref(),
            Some("0")
        );
        assert!(state.update.next_auto_check.is_none());
        assert_eq!(state.update.phase, UpdatePhase::Idle);

        state.set_update_auto_check(true);
        assert!(state.update.auto_check);
        assert_eq!(
            state.db.pref(UPDATE_AUTO_CHECK_PREF).unwrap().as_deref(),
            Some("1")
        );
    }

    #[test]
    fn saved_inbox_views_parse_tolerantly_and_stay_bounded() {
        assert!(parse_pr_filter_presets("not json").is_empty());
        assert!(parse_pr_filter_presets("{}").is_empty());

        let deduped = normalize_pr_filter_presets(vec![
            PrFilterPreset {
                name: "  My review queue  ".into(),
                ..PrFilterPreset::default()
            },
            PrFilterPreset {
                name: "my REVIEW queue".into(),
                ..PrFilterPreset::default()
            },
            PrFilterPreset {
                name: "   ".into(),
                ..PrFilterPreset::default()
            },
            PrFilterPreset {
                name: "x".repeat(100),
                ..PrFilterPreset::default()
            },
        ]);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].name, "My review queue");
        assert_eq!(deduped[1].name.chars().count(), PR_FILTER_PRESET_NAME_MAX);

        let many: Vec<PrFilterPreset> = (0..PR_FILTER_PRESET_LIMIT + 5)
            .map(|index| PrFilterPreset {
                name: format!("View {index}"),
                ..PrFilterPreset::default()
            })
            .collect();
        let payload = serde_json::to_string(&many).unwrap();
        let parsed = parse_pr_filter_presets(&payload);
        assert_eq!(parsed.len(), PR_FILTER_PRESET_LIMIT);
        assert_eq!(parsed[0].name, "View 0");
    }

    #[test]
    fn saved_inbox_views_save_apply_delete_and_persist_without_history_work() {
        let mut state = State::init();
        crate::fixtures::pull_requests_inbox(&mut state);
        state.pr_view = PrView::Merged;
        state.pr_project = Some("https://dev.azure.com/contoso|Platform".into());
        state.pr_repo = Some("Catalog".into());
        state.pr_author = Some("alex@contoso.com".into());
        state.pr_sort = PrSort::Title;
        state.pr_group = PrGroup::None;
        state.pr_preset_name = TextEdit::new("  Review queue  ");
        let in_flight = state.sync.in_flight;
        state.save_pr_preset();

        assert_eq!(state.pr_presets.len(), 1);
        assert_eq!(state.pr_presets[0].name, "Review queue");
        assert!(!state.pr_presets_open);
        assert!(state.pr_preset_name.text.is_empty());
        assert!(
            state
                .db
                .pref(PR_FILTER_PRESETS_PREF)
                .unwrap()
                .is_some_and(|payload| payload.contains("Review queue"))
        );

        state.pr_view = PrView::Open;
        state.pr_project = None;
        state.pr_repo = None;
        state.pr_author = None;
        state.pr_sort = PrSort::Updated;
        state.pr_group = PrGroup::Project;
        state.pr_cursor = Some("stale".into());
        state.open_pr_presets();
        state.apply_pr_preset(0);

        assert_eq!(state.pr_view, PrView::Merged);
        assert_eq!(
            state.pr_project.as_deref(),
            Some("https://dev.azure.com/contoso|Platform")
        );
        assert_eq!(state.pr_repo.as_deref(), Some("Catalog"));
        assert_eq!(state.pr_author.as_deref(), Some("alex@contoso.com"));
        assert_eq!(state.pr_sort, PrSort::Title);
        assert_eq!(state.pr_group, PrGroup::None);
        assert!(state.pr_cursor.is_none());
        assert!(!state.pr_presets_open);
        assert_eq!(state.sync.in_flight, in_flight);
        assert!(!state.pr_inbox_history.loading);

        state.pr_preset_name = TextEdit::new("review QUEUE");
        state.save_pr_preset();
        assert_eq!(state.pr_presets.len(), 1, "duplicate names are ignored");

        state.open_pr_presets();
        state.delete_pr_preset(0);
        assert!(state.pr_presets.is_empty());
        assert!(!state.pr_presets_open);
        assert_eq!(
            state.db.pref(PR_FILTER_PRESETS_PREF).unwrap().as_deref(),
            Some("[]")
        );
    }

    fn repo_commit(id: &str) -> RepoCommit {
        RepoCommit {
            id: id.into(),
            message: format!("Subject {id}\n\nBody"),
            author_name: "Mara".into(),
            authored: "2026-01-02T03:04:05Z".into(),
            ..RepoCommit::default()
        }
    }

    #[test]
    fn file_history_hands_the_path_and_ref_to_commits_mode() {
        let mut state = State::init();
        crate::fixtures::repositories(&mut state);
        state.backend = None;
        let repo = state.selected_repo_ref().expect("fixture repo").clone();
        state.repo_mode = RepoMode::Files;
        state.repo_explorer.insert(
            repo.key(),
            RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "release/2.4"))),
        );

        state.show_repo_file_history(&repo, "/src/main.rs");
        assert_eq!(state.repo_mode, RepoMode::Commits);
        let commits = state.repo_commits(&repo).expect("commits state");
        assert_eq!(
            commits.reference,
            Some(RepoRef::new(RepoRefKind::Branch, "release/2.4"))
        );
        assert_eq!(commits.path_filter.as_deref(), Some("/src/main.rs"));
        assert!(
            commits.error.is_some(),
            "no backend reports the failure without leaving the mode"
        );

        state.clear_repo_commits_path_filter(&repo);
        assert!(
            state
                .repo_commits(&repo)
                .is_some_and(|commits| commits.path_filter.is_none())
        );
    }

    #[test]
    fn browsing_a_branch_or_tag_sets_the_explorer_ref_and_lands_in_files() {
        let mut state = State::init();
        state.backend = None;
        let repo = explorer_repo();
        state.selected_repo = Some(repo.key());
        state.repo_mode = RepoMode::Branches;

        state.browse_repo_branch(&repo, "release/2.4");
        assert_eq!(state.repo_mode, RepoMode::Files);
        let explorer = state.repo_explorer(&repo).expect("explorer");
        assert_eq!(
            explorer.reference,
            Some(RepoRef::new(RepoRefKind::Branch, "release/2.4"))
        );
        assert!(
            explorer
                .root()
                .is_none_or(|root| root.loading || root.error.is_some()),
            "the root is (re)loaded through the same path as the ref picker"
        );

        state.repo_mode = RepoMode::Branches;
        state.browse_repo_tag(&repo, "v2.4.0");
        assert_eq!(state.repo_mode, RepoMode::Files);
        assert_eq!(
            state.repo_explorer(&repo).expect("explorer").reference,
            Some(RepoRef::new(RepoRefKind::Tag, "v2.4.0"))
        );
    }

    #[test]
    fn commit_page_replies_apply_by_generation_and_ignore_stale_offsets() {
        let mut state = State::init();
        state.backend = None;
        let repo = explorer_repo();
        let key = repo.key();
        let mut commits = RepoCommitsState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        let request = commits.begin_load(0).expect("page");
        state.repo_commits.insert(key.clone(), commits);

        assert!(state.apply(Msg::RepoCommits {
            repo_key: key.clone(),
            request,
            skip: 0,
            result: Ok(vec![repo_commit("aaa1"), repo_commit("bbb2")]),
        }));
        let commits = state.repo_commits(&repo).expect("commits");
        assert_eq!(commits.commits.len(), 2);
        assert_eq!(commits.next_skip, 2);
        assert!(commits.exhausted);

        // A late reply for a different skip never appends out of order.
        assert!(!state.apply(Msg::RepoCommits {
            repo_key: key.clone(),
            request,
            skip: 50,
            result: Ok(vec![repo_commit("ccc3")]),
        }));
        assert_eq!(state.repo_commits(&repo).expect("commits").commits.len(), 2);

        // Switching ref bumps the generation; the old reply is dropped.
        state.select_repo_commits_ref(&repo, RepoRefKind::Tag, "v2.4.0");
        assert!(!state.apply(Msg::RepoCommits {
            repo_key: key.clone(),
            request,
            skip: 0,
            result: Ok(vec![repo_commit("stale")]),
        }));
        assert!(
            state
                .repo_commits(&repo)
                .is_some_and(|commits| commits.commits.is_empty())
        );
    }

    #[test]
    fn branch_stats_replies_require_the_current_generation() {
        let mut state = State::init();
        state.backend = None;
        let repo = explorer_repo();
        let key = branch_key(&repo.org_url, &repo.project, &repo.name);
        let mut branches = RepoBranchesState::default();
        branches.apply_branches(vec!["main".into(), "release/2.4".into()]);
        branches.request = 7;
        let requests = branches.take_stats_requests(MAX_BRANCH_STATS_IN_FLIGHT);
        assert_eq!(requests, ["main", "release/2.4"]);
        state.repo_branch_lists.insert(key.clone(), branches);

        assert!(!state.apply(Msg::RepoBranchStats {
            repo_key: key.clone(),
            request: 6,
            branch: "main".into(),
            result: Err("stale".into()),
        }));
        assert!(state.apply(Msg::RepoBranchStats {
            repo_key: key.clone(),
            request: 7,
            branch: "main".into(),
            result: Ok(BranchStats {
                name: "main".into(),
                ahead: 0,
                behind: 0,
                is_base_version: true,
                ..BranchStats::default()
            }),
        }));
        let branches = state.repo_branch_list(&repo).expect("branch list");
        assert!(branches.stats.contains_key("main"));
        assert!(!branches.stats_in_flight.contains("main"));
    }
}
