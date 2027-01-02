//! Read-only repository file explorer models and pure tree rules.
//!
//! The explorer is deliberately separate from the pull-request diff viewer: it has no
//! iterations, review threads or write paths. Each directory is fetched with a one-level Git
//! Items request and expanded lazily; file content is fetched only when a file is selected. The
//! state layer owns the asynchronous cache and this module owns path normalization, caps, tree
//! flattening and bounded preview slicing.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rune::TextEdit;

use crate::diff::{self, FileContent, FileDiff, PrChange};
use crate::find::{FindHits, FindState};
use crate::model::RepoTag;
use crate::scroll_load::AutoLoadScroll;
use crate::state::DiffLayout;

/// One directory response is capped before it reaches the UI. Azure DevOps can return a very
/// large folder; the cap keeps the response bounded and the tree footer explains the truncation.
pub const MAX_TREE_ENTRIES_PER_DIR: usize = 1_000;
/// The whole expanded tree is capped so recursively opening folders cannot grow memory forever.
pub const MAX_TREE_ENTRIES: usize = 5_000;
/// Rows rendered and walked by the keyboard at once. Collapsing a folder narrows the tree again.
pub const MAX_VISIBLE_ROWS: usize = 1_500;
/// The preview is bounded independently of the 1.5 MB / 8,000-line file caps. This keeps a
/// generated 8,000-line file from turning one selection into an unbounded render.
pub const MAX_PREVIEW_LINES: usize = 2_000;
/// Browsing many files must not retain every preview forever. The current selection is never
/// evicted; older cached files are dropped first.
pub const MAX_CACHED_FILE_CONTENTS: usize = 24;
pub const MAX_CACHED_FILE_BYTES: usize = 8 * 1024 * 1024;
/// How many folder pages one search may request while walking a repository. A search must see
/// folders the user never expanded, but it must not turn a query into an unbounded crawl.
pub const MAX_SEARCH_REQUESTS: usize = 200;
/// How many folder pages a search keeps in flight at once. Replies continue the walk from the
/// poll path; the render path only reads the cached tree.
pub const MAX_SEARCH_IN_FLIGHT: usize = 4;

/// Which Azure DevOps version descriptor a selected ref uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RepoRefKind {
    #[default]
    Branch,
    Tag,
    /// A pull-request source commit or another fixed commit. Used by the diff viewer's
    /// read-only source browser; the repository ref picker never lists commits.
    Commit,
}

impl RepoRefKind {
    pub fn label(self) -> &'static str {
        match self {
            RepoRefKind::Branch => "Branch",
            RepoRefKind::Tag => "Tag",
            RepoRefKind::Commit => "Commit",
        }
    }

    pub fn version_type(self) -> &'static str {
        match self {
            RepoRefKind::Branch => "branch",
            RepoRefKind::Tag => "tag",
            RepoRefKind::Commit => "commit",
        }
    }
}

/// A branch or tag selected in the explorer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoRef {
    pub kind: RepoRefKind,
    pub name: String,
}

impl RepoRef {
    pub fn new(kind: RepoRefKind, name: impl Into<String>) -> RepoRef {
        RepoRef {
            kind,
            name: name.into(),
        }
    }

    pub fn label(&self) -> String {
        format!("{} {}", self.kind.label().to_ascii_lowercase(), self.name)
    }
}

/// One commit page. Azure DevOps caps a single page at [`COMMITS_PAGE_SIZE`]; the state layer
/// keeps at most [`MAX_COMMITS`] rows before stopping older-page loads.
pub const COMMITS_PAGE_SIZE: usize = 50;
pub const MAX_COMMITS: usize = 500;
/// A full commit message is rendered in the detail pane, but never unbounded.
pub const MAX_COMMIT_MESSAGE_CHARS: usize = 4_000;
/// One commit's changed-file list is bounded independently of the PR diff caps.
pub const MAX_COMMIT_CHANGES: usize = 1_000;
/// A commit detail keeps a few read-only file previews at most; the selection is never evicted.
pub const MAX_COMMIT_FILE_CACHE: usize = 4;
/// Branch rows in the first-class list. The list is client-side filtered, so it must stay small.
pub const MAX_BRANCHES: usize = 300;
/// Ahead/behind is fetched one branch at a time (the stats API is per branch). One explicit
/// "load more" action adds this many names and the state layer keeps the in-flight set small.
pub const BRANCH_STATS_BATCH: usize = 12;
pub const MAX_BRANCH_STATS_IN_FLIGHT: usize = 6;

/// One commit in the repository history.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoCommit {
    pub id: String,
    /// The full (bounded) message. [`RepoCommit::summary`] is the first line.
    pub message: String,
    pub author_name: String,
    pub author_email: String,
    pub authored: String,
    pub committed: String,
    pub parents: Vec<String>,
    pub remote_url: Option<String>,
}

impl RepoCommit {
    /// The short object id used in rows and badges.
    pub fn short_id(&self) -> &str {
        let end = self.id.len().min(8);
        &self.id[..end]
    }

    /// The first non-empty message line.
    pub fn summary(&self) -> &str {
        self.message
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("")
    }

    /// The message below the summary line, trimmed. Empty when the message is a single line.
    pub fn body(&self) -> &str {
        let Some((_, rest)) = self.message.split_once('\n') else {
            return "";
        };
        rest.trim()
    }
}

/// One changed file in a commit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoCommitChange {
    pub path: String,
    pub original_path: Option<String>,
    pub change_type: String,
    pub is_folder: bool,
}

impl RepoCommitChange {
    /// The badge label for the Azure DevOps change types.
    pub fn label(&self) -> &'static str {
        let kind = self.change_type.to_ascii_lowercase();
        if kind.contains("add") {
            "Added"
        } else if kind.contains("delete") {
            "Deleted"
        } else if kind.contains("rename") {
            "Renamed"
        } else if kind.contains("merge") {
            "Merged"
        } else if kind.contains("branch") {
            "Branched"
        } else if kind.contains("edit") {
            "Edited"
        } else {
            "Changed"
        }
    }

    /// The label shown in the commit diff header. A root commit compares against an empty base,
    /// so every file reads as added there.
    pub fn diff_label(&self, has_parent: bool) -> &'static str {
        if has_parent { self.label() } else { "Added" }
    }

    /// The pull-request diff shape used to build this commit file's before/after diff. Root
    /// commits have no base, so their entries become additions with no original path.
    pub fn diff_change(&self, has_parent: bool) -> PrChange {
        PrChange {
            path: self.path.clone(),
            original_path: if has_parent {
                self.original_path.clone()
            } else {
                None
            },
            change_type: if !has_parent {
                "add".into()
            } else if self.change_type.trim().is_empty() {
                "edit".into()
            } else {
                self.change_type.clone()
            },
            object_id: None,
            is_folder: self.is_folder,
            is_binary: None,
        }
    }
}

/// The grouped kind of one changed file in a commit, used for summary counts, filter chips
/// and the row's icon/tone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommitChangeKind {
    Added,
    Edited,
    Renamed,
    Deleted,
    Other,
}

impl CommitChangeKind {
    /// The summary/filter order: the four common kinds first, anything else last.
    pub const SUMMARY: [CommitChangeKind; 4] = [
        CommitChangeKind::Added,
        CommitChangeKind::Edited,
        CommitChangeKind::Renamed,
        CommitChangeKind::Deleted,
    ];

    pub fn key(self) -> &'static str {
        match self {
            CommitChangeKind::Added => "added",
            CommitChangeKind::Edited => "edited",
            CommitChangeKind::Renamed => "renamed",
            CommitChangeKind::Deleted => "deleted",
            CommitChangeKind::Other => "other",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            CommitChangeKind::Added => "Added",
            CommitChangeKind::Edited => "Edited",
            CommitChangeKind::Renamed => "Renamed",
            CommitChangeKind::Deleted => "Deleted",
            CommitChangeKind::Other => "Changed",
        }
    }

    fn from_label(label: &str) -> CommitChangeKind {
        match label {
            "Added" => CommitChangeKind::Added,
            "Edited" => CommitChangeKind::Edited,
            "Renamed" | "Branched" => CommitChangeKind::Renamed,
            "Deleted" => CommitChangeKind::Deleted,
            _ => CommitChangeKind::Other,
        }
    }
}

/// Counts of changed files in one commit by kind. Folder placeholders are ignored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommitChangeSummary {
    pub added: usize,
    pub edited: usize,
    pub renamed: usize,
    pub deleted: usize,
    pub other: usize,
}

impl CommitChangeSummary {
    pub fn from_changes(changes: &[RepoCommitChange]) -> CommitChangeSummary {
        let mut summary = CommitChangeSummary::default();
        for change in changes.iter().filter(|change| !change.is_folder) {
            match change.kind() {
                CommitChangeKind::Added => summary.added += 1,
                CommitChangeKind::Edited => summary.edited += 1,
                CommitChangeKind::Renamed => summary.renamed += 1,
                CommitChangeKind::Deleted => summary.deleted += 1,
                CommitChangeKind::Other => summary.other += 1,
            }
        }
        summary
    }

    pub fn count(&self, kind: CommitChangeKind) -> usize {
        match kind {
            CommitChangeKind::Added => self.added,
            CommitChangeKind::Edited => self.edited,
            CommitChangeKind::Renamed => self.renamed,
            CommitChangeKind::Deleted => self.deleted,
            CommitChangeKind::Other => self.other,
        }
    }

    pub fn total(&self) -> usize {
        self.added + self.edited + self.renamed + self.deleted + self.other
    }
}

impl RepoCommitChange {
    /// The grouped kind used by the detail summary and filter chips.
    pub fn kind(&self) -> CommitChangeKind {
        CommitChangeKind::from_label(self.label())
    }
}

/// The lazily loaded detail for one selected commit.
#[derive(Clone, Debug, Default)]
pub struct RepoCommitDetailState {
    pub id: String,
    /// Bumped whenever a different commit detail is requested; late replies are ignored.
    pub request: u64,
    pub commit: Option<RepoCommit>,
    pub changes: Vec<RepoCommitChange>,
    /// The changed-file list stopped at [`MAX_COMMIT_CHANGES`].
    pub truncated: bool,
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<String>,
    /// The changed file whose before/after diff is open inside the detail.
    pub selected_file: Option<String>,
    /// Built before/after diffs, keyed by normalized changed-file path.
    pub diffs: HashMap<String, Arc<FileDiff>>,
    /// In-flight diff request id per normalized changed-file path.
    pub loading_files: HashMap<String, u64>,
    pub file_errors: HashMap<String, String>,
    /// Monotonic per-file request id, so retries and reselects drop stale replies.
    pub file_seq: u64,
    /// Client-side filter for the changed-file list inside this commit.
    pub file_filter: TextEdit,
    /// Optional kind filter toggled by the summary badges.
    pub kind_filter: Option<CommitChangeKind>,
}

impl RepoCommitDetailState {
    /// Whether this commit has a parent to compare against. Merge commits compare with the
    /// first parent; a root commit compares with an empty base.
    pub fn has_parent(&self) -> bool {
        self.commit.as_ref().is_some_and(|commit| {
            commit
                .parents
                .first()
                .is_some_and(|parent| !parent.trim().is_empty())
        })
    }

    pub fn first_parent(&self) -> Option<&str> {
        self.commit
            .as_ref()
            .and_then(|commit| commit.parents.first())
            .map(String::as_str)
            .filter(|parent| !parent.trim().is_empty())
    }

    pub fn change(&self, path: &str) -> Option<&RepoCommitChange> {
        let path = normalize_item_path(path);
        self.changes
            .iter()
            .find(|change| !change.is_folder && change.path == path)
    }

    pub fn split_available(&self, path: &str) -> bool {
        self.change(path)
            .is_some_and(|change| change.diff_change(self.has_parent()).split_available())
    }

    pub fn diff(&self, path: &str) -> Option<&Arc<FileDiff>> {
        self.diffs.get(&normalize_item_path(path))
    }

    pub fn file_error(&self, path: &str) -> Option<&str> {
        self.file_errors
            .get(&normalize_item_path(path))
            .map(String::as_str)
    }

    pub fn is_loading_file(&self, path: &str) -> bool {
        self.loading_files.contains_key(&normalize_item_path(path))
    }

    /// Summary counts over every file change in this commit, unaffected by the list filter.
    pub fn summary(&self) -> CommitChangeSummary {
        CommitChangeSummary::from_changes(&self.changes)
    }

    /// File changes remaining after the text and kind filters, in commit order. Folder
    /// placeholders are always excluded. The text filter matches only the new and original
    /// paths (never status labels) with an allocation-free ASCII-insensitive substring check.
    pub fn visible_changes(&self) -> Vec<&RepoCommitChange> {
        let query = self.file_filter.text.trim();
        self.changes
            .iter()
            .filter(|change| !change.is_folder)
            .filter(|change| self.kind_filter.is_none_or(|kind| change.kind() == kind))
            .filter(|change| {
                query.is_empty()
                    || ascii_contains_ignore_case(&change.path, query)
                    || change
                        .original_path
                        .as_deref()
                        .is_some_and(|original| ascii_contains_ignore_case(original, query))
            })
            .collect()
    }

    /// Whether a text or kind filter is narrowing the changed-file list.
    pub fn has_file_filter(&self) -> bool {
        !self.file_filter.text.trim().is_empty() || self.kind_filter.is_some()
    }

    pub fn apply_diff_result(&mut self, path: &str, result: Result<FileDiff, String>) {
        let path = normalize_item_path(path);
        self.loading_files.remove(&path);
        match result {
            Ok(diff) => {
                self.file_errors.remove(&path);
                self.diffs.insert(path.clone(), Arc::new(diff));
                self.trim_file_cache(&path);
            }
            Err(error) => {
                self.file_errors.insert(path, error);
            }
        }
    }

    fn trim_file_cache(&mut self, selected: &str) {
        while self.diffs.len() > MAX_COMMIT_FILE_CACHE {
            let Some(evict) = self
                .diffs
                .keys()
                .find(|path| path.as_str() != selected)
                .cloned()
            else {
                break;
            };
            self.diffs.remove(&evict);
        }
    }
}

/// The repository commits mode: one ref and optional path, a bounded page list and one selected
/// commit detail. The state layer owns loading; this struct only stores and applies results.
#[derive(Clone, Debug, Default)]
pub struct RepoCommitsState {
    pub reference: Option<RepoRef>,
    /// File history filter, set when the user opens a file's history from Files.
    pub path_filter: Option<String>,
    pub commits: Vec<RepoCommit>,
    pub loading: bool,
    pub loaded: bool,
    /// The last page (or first page) error. Older pages keep the rows already loaded.
    pub error: Option<String>,
    /// Offset of the next page.
    pub next_skip: usize,
    /// Offset of the page currently in flight, so a mismatched reply is dropped.
    pub requested_skip: usize,
    pub exhausted: bool,
    /// Generation for ref/path/refresh changes. Every reply carries it back.
    pub request: u64,
    /// The row cursor. Up/Down moves it; Enter (or a click) loads the detail.
    pub selected: Option<String>,
    pub detail: Option<RepoCommitDetailState>,
    /// Monotonic detail generation. A refresh or a different commit always changes it.
    pub detail_seq: u64,
    /// Local text filter over the loaded rows.
    pub filter: TextEdit,
    /// Inline ref picker, borrowed from the explorer's branch/tag cache.
    pub picker_open: bool,
    pub picker_filter: TextEdit,
    /// Set by the Files → History handoff so the newest row takes the cursor once the first page
    /// arrives. It never loads a detail.
    pub select_first: bool,
    /// Commit-file diff layout. Local to the History workspace, like the PR view's presentation
    /// toggle but without rewriting the PR defaults.
    pub diff_layout: DiffLayout,
    /// Wrap long code lines in commit diffs. `None` means the default on state.
    pub diff_wrap: Option<bool>,
    /// Near-bottom scroll arming for automatic older-page loading.
    pub scroll: AutoLoadScroll,
}

impl RepoCommitsState {
    pub fn new(reference: Option<RepoRef>) -> RepoCommitsState {
        RepoCommitsState {
            reference,
            ..RepoCommitsState::default()
        }
    }

    pub fn wraps(&self) -> bool {
        self.diff_wrap.unwrap_or(true)
    }

    /// Switch the ref and drop every list/detail result that belonged to the old one. The file
    /// history path filter is kept because it still describes the file being inspected.
    pub fn set_reference(&mut self, reference: Option<RepoRef>) {
        self.reference = reference;
        self.picker_open = false;
        self.picker_filter = TextEdit::default();
        self.reset_results();
    }

    pub fn set_path_filter(&mut self, path: Option<&str>) {
        let path = path.map(normalize_item_path).filter(|path| path != "/");
        if self.path_filter == path {
            return;
        }
        self.path_filter = path;
        self.reset_results();
    }

    /// Clear rows, paging and the selected detail, then invalidate replies from the old state.
    pub fn reset_results(&mut self) {
        self.request = self.request.wrapping_add(1);
        self.commits.clear();
        self.loading = false;
        self.loaded = false;
        self.error = None;
        self.next_skip = 0;
        self.requested_skip = 0;
        self.exhausted = false;
        self.selected = None;
        self.detail = None;
        self.detail_seq = self.detail_seq.wrapping_add(1);
        self.select_first = false;
        self.scroll.reset();
    }

    /// Reserve the page at `skip`. Returns the generation to carry in the worker message.
    pub fn begin_load(&mut self, skip: usize) -> Option<u64> {
        if self.loading || (skip > 0 && (self.exhausted || self.commits.len() >= MAX_COMMITS)) {
            return None;
        }
        self.loading = true;
        self.error = None;
        self.requested_skip = skip;
        Some(self.request)
    }

    /// Apply one page. A stale generation or an offset other than the one in flight is ignored.
    pub fn apply_page(
        &mut self,
        request: u64,
        skip: usize,
        result: Result<Vec<RepoCommit>, String>,
    ) -> bool {
        if request != self.request || skip != self.requested_skip {
            return false;
        }
        self.loading = false;
        match result {
            Ok(page) => {
                self.error = None;
                self.loaded = true;
                let returned = page.len();
                if skip == 0 {
                    self.commits.clear();
                }
                let mut seen: HashSet<String> = self.commits.iter().map(|c| c.id.clone()).collect();
                for commit in page {
                    if commit.id.is_empty() || !seen.insert(commit.id.clone()) {
                        continue;
                    }
                    self.commits.push(commit);
                    if self.commits.len() >= MAX_COMMITS {
                        break;
                    }
                }
                self.next_skip = skip.saturating_add(returned);
                self.exhausted = returned < COMMITS_PAGE_SIZE || self.commits.len() >= MAX_COMMITS;
                if skip == 0 && self.select_first {
                    self.select_first = false;
                    if let Some(id) = self.commits.first().map(|commit| commit.id.clone()) {
                        self.select(&id);
                    }
                }
            }
            Err(error) => {
                self.error = Some(error);
                if skip == 0 {
                    self.loaded = false;
                }
            }
        }
        true
    }

    /// Select a row. The cursor moves without a fetch; the detail is loaded by
    /// [`Self::begin_detail`] from the explicit click/Enter action.
    pub fn select(&mut self, id: &str) {
        if self.selected.as_deref() != Some(id) {
            self.selected = Some(id.to_string());
        }
    }

    /// Start (or reuse) the detail for `id` and return the generation to carry in the worker.
    pub fn begin_detail(&mut self, id: &str) -> Option<u64> {
        if let Some(detail) = self.detail.as_mut()
            && detail.id == id
            && (detail.loading || detail.loaded)
        {
            return None;
        }
        let previous = self
            .detail
            .as_ref()
            .map_or(1, |detail| detail.request.wrapping_add(1));
        self.detail_seq = self.detail_seq.wrapping_add(1).max(previous);
        let request = self.detail_seq;
        self.detail = Some(RepoCommitDetailState {
            id: id.to_string(),
            request,
            loading: true,
            ..RepoCommitDetailState::default()
        });
        Some(request)
    }

    pub fn apply_detail(
        &mut self,
        id: &str,
        request: u64,
        result: Result<(RepoCommit, Vec<RepoCommitChange>, bool), String>,
    ) -> bool {
        let Some(detail) = self.detail.as_mut() else {
            return false;
        };
        if detail.id != id || detail.request != request {
            return false;
        }
        detail.loading = false;
        match result {
            Ok((commit, mut changes, truncated)) => {
                changes.retain(|change| !change.is_folder);
                changes.truncate(MAX_COMMIT_CHANGES);
                detail.commit = Some(commit);
                detail.changes = changes;
                detail.truncated = truncated;
                detail.loaded = true;
                detail.error = None;
            }
            Err(error) => {
                detail.loaded = false;
                detail.error = Some(error);
            }
        }
        true
    }

    /// Open a changed file's before/after diff inside the current commit detail. Returns the
    /// detail and per-file generations when a worker should read both sides.
    pub fn begin_file_diff(&mut self, id: &str, path: &str) -> Option<(u64, u64)> {
        let path = normalize_item_path(path);
        let detail = self.detail.as_mut().filter(|detail| detail.id == id)?;
        detail.selected_file = Some(path.clone());
        detail.file_errors.remove(&path);
        if detail.diff(&path).is_some() || detail.loading_files.contains_key(&path) {
            return None;
        }
        detail.file_seq = detail.file_seq.wrapping_add(1).max(1);
        let file_request = detail.file_seq;
        detail.loading_files.insert(path, file_request);
        Some((detail.request, file_request))
    }

    pub fn apply_file_diff(
        &mut self,
        id: &str,
        request: u64,
        file_request: u64,
        path: &str,
        result: Result<FileDiff, String>,
    ) -> bool {
        let Some(detail) = self.detail.as_mut() else {
            return false;
        };
        if detail.id != id || detail.request != request {
            return false;
        }
        let path = normalize_item_path(path);
        if detail.loading_files.get(&path).copied() != Some(file_request) {
            return false;
        }
        if detail.selected_file.as_deref() != Some(path.as_str()) {
            // Selecting another file or closing the preview retires this read without caching
            // it; the next visit starts a fresh request instead of showing a stuck skeleton.
            detail.loading_files.remove(&path);
            return false;
        }
        detail.apply_diff_result(&path, result);
        true
    }

    /// Rows after the local filter, in history order.
    pub fn visible_commits(&self) -> Vec<&RepoCommit> {
        let query = self.filter.text.trim().to_ascii_lowercase();
        if query.is_empty() {
            return self.commits.iter().collect();
        }
        self.commits
            .iter()
            .filter(|commit| {
                commit.id.to_ascii_lowercase().contains(&query)
                    || commit.message.to_ascii_lowercase().contains(&query)
                    || commit.author_name.to_ascii_lowercase().contains(&query)
            })
            .collect()
    }

    /// Whether the visible commit list has another row one step newer (delta -1) or older
    /// (delta +1) than the open detail. Used to enable the detail's prev/next controls without
    /// performing any work during render.
    pub fn can_step_detail(&self, delta: isize) -> bool {
        let current = self
            .detail
            .as_ref()
            .map(|detail| detail.id.as_str())
            .or(self.selected.as_deref());
        let Some(current) = current else {
            return false;
        };
        let rows = self.visible_commits();
        let Some(index) = rows.iter().position(|commit| commit.id == current) else {
            return false;
        };
        index
            .checked_add_signed(delta)
            .is_some_and(|next| next < rows.len())
    }

    /// The id one row newer (delta -1) or older (delta +1) than the open detail, among the
    /// rows that survive the local history filter.
    pub fn adjacent_commit_id(&self, delta: isize) -> Option<String> {
        let current = self
            .detail
            .as_ref()
            .map(|detail| detail.id.as_str())
            .or(self.selected.as_deref())?;
        let rows = self.visible_commits();
        let index = rows.iter().position(|commit| commit.id == current)?;
        rows.get(index.checked_add_signed(delta)?)
            .map(|commit| commit.id.clone())
    }

    /// Move the row cursor without fetching anything. The detail only changes on Enter/click.
    pub fn move_selection(&mut self, delta: isize) -> bool {
        let rows: Vec<String> = self
            .visible_commits()
            .iter()
            .map(|commit| commit.id.clone())
            .collect();
        if rows.is_empty() {
            return false;
        }
        let current = self
            .selected
            .as_deref()
            .and_then(|selected| rows.iter().position(|id| id == selected));
        let index = match current {
            Some(index) => index.saturating_add_signed(delta).min(rows.len() - 1),
            None if delta < 0 => rows.len() - 1,
            None => 0,
        };
        self.selected = Some(rows[index].clone());
        true
    }
}

/// Which list the first-class branch mode is showing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RepoBranchesTab {
    #[default]
    Branches,
    Tags,
}

impl RepoBranchesTab {
    pub const ALL: [RepoBranchesTab; 2] = [RepoBranchesTab::Branches, RepoBranchesTab::Tags];

    pub fn label(self) -> &'static str {
        match self {
            RepoBranchesTab::Branches => "Branches",
            RepoBranchesTab::Tags => "Tags",
        }
    }
}

/// One branch's ahead/behind stats plus the commit metadata the stats endpoint returns.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BranchStats {
    pub name: String,
    pub commit: String,
    pub author: String,
    pub authored: String,
    pub comment: String,
    pub ahead: i64,
    pub behind: i64,
    pub is_base_version: bool,
}

/// Order branch names with policy-protected branches first, each group alphabetically and the
/// default branch leading the protected group. When protection is unknown the cached order is
/// kept untouched so no branch is guessed protected.
pub fn order_branches_protected_first(
    branches: &[String],
    protected: &HashSet<String>,
    protection_loaded: bool,
    default_branch: &str,
) -> Vec<String> {
    if !protection_loaded {
        return branches.to_vec();
    }
    let default_branch = default_branch.trim();
    let mut protected_rows = Vec::new();
    let mut rest = Vec::new();
    for branch in branches {
        if protected.contains(branch.trim()) {
            protected_rows.push(branch.clone());
        } else {
            rest.push(branch.clone());
        }
    }
    protected_rows.sort_by_key(|branch| branch.to_ascii_lowercase());
    rest.sort_by_key(|branch| branch.to_ascii_lowercase());
    if !default_branch.is_empty()
        && let Some(index) = protected_rows
            .iter()
            .position(|branch| branch.trim() == default_branch)
    {
        let default = protected_rows.remove(index);
        protected_rows.insert(0, default);
    }
    protected_rows.extend(rest);
    protected_rows
}

/// The first-class Branches/Tags mode for one repository. Names and tags are mirrored from the
/// explorer's canonical caches; only the tab, filter and bounded stats cache live here.
#[derive(Clone, Debug, Default)]
pub struct RepoBranchesState {
    pub tab: RepoBranchesTab,
    pub search: TextEdit,
    pub branches: Vec<String>,
    /// Branch names protected by enabled policies, mirrored from the repository branch cache.
    pub protected: HashSet<String>,
    pub protection_loaded: bool,
    pub tags: Vec<RepoTag>,
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<String>,
    pub tags_loading: bool,
    pub tags_loaded: bool,
    pub tags_error: Option<String>,
    /// Generation for repo switches/refresh; late stats replies are ignored.
    pub request: u64,
    pub stats: HashMap<String, BranchStats>,
    pub stats_failed: HashSet<String>,
    pub stats_in_flight: HashSet<String>,
    /// Number of sorted branch names whose stats have been requested/attempted.
    pub stats_cursor: usize,
    /// How many names the current explicit batch target covers.
    pub stats_target: usize,
    /// The endpoint is unavailable for this repository; rows still browse/copy/open.
    pub stats_unavailable: bool,
    /// Near-bottom scroll arming for automatic stats batches.
    pub scroll: AutoLoadScroll,
    /// The reader reached the bottom; continue batches as replies land until exhausted.
    pub auto_load_stats: bool,
}

impl RepoBranchesState {
    /// Switch tabs without touching the loaded names or the bounded stats cache.
    pub fn set_tab(&mut self, tab: RepoBranchesTab) {
        if self.tab != tab {
            self.tab = tab;
            self.scroll.disarm();
            self.auto_load_stats = false;
        }
    }

    /// Drop loaded names, stats and paging for a repo switch or explicit refresh.
    pub fn reset(&mut self) {
        self.request = self.request.wrapping_add(1);
        self.branches.clear();
        self.protected.clear();
        self.protection_loaded = false;
        self.tags.clear();
        self.loading = false;
        self.loaded = false;
        self.error = None;
        self.tags_loading = false;
        self.tags_loaded = false;
        self.tags_error = None;
        self.stats.clear();
        self.stats_failed.clear();
        self.stats_in_flight.clear();
        self.stats_cursor = 0;
        self.stats_target = 0;
        self.stats_unavailable = false;
        self.scroll.reset();
        self.auto_load_stats = false;
    }

    pub fn apply_branches(&mut self, mut branches: Vec<String>) {
        branches.truncate(MAX_BRANCHES);
        let keep: HashSet<String> = branches.iter().cloned().collect();
        self.stats.retain(|name, _| keep.contains(name));
        self.stats_cursor = self.stats_cursor.min(branches.len());
        self.stats_target = self.stats_target.min(branches.len());
        self.branches = branches;
        if self.stats_target == 0 {
            self.stats_target = self.branches.len().min(BRANCH_STATS_BATCH);
        }
        self.loading = false;
        self.loaded = true;
        self.error = None;
    }

    /// Mirror the loaded policy protection and keep the visible list in canonical picker order:
    /// protected branches first (default leading when protected), then the remaining branches,
    /// each group alphabetical. Unknown protection keeps the cached order. If protection arrives
    /// after stats paging started, reset the cursor so batches follow the reordered rows.
    pub fn apply_protection(
        &mut self,
        protected: HashSet<String>,
        protection_loaded: bool,
        default_branch: &str,
    ) {
        self.protected = protected;
        self.protection_loaded = protection_loaded;
        let ordered = order_branches_protected_first(
            &self.branches,
            &self.protected,
            self.protection_loaded,
            default_branch,
        );
        if ordered != self.branches {
            self.branches = ordered;
            self.stats_cursor = 0;
            if self.stats_target == 0 {
                self.stats_target = self.branches.len().min(BRANCH_STATS_BATCH);
            }
        }
    }

    /// Whether the branch is marked protected by the mirrored policy state.
    pub fn is_protected(&self, branch: &str) -> bool {
        self.protection_loaded && self.protected.contains(branch.trim())
    }

    pub fn apply_branch_error(&mut self, error: String) {
        self.loading = false;
        self.loaded = !self.branches.is_empty();
        self.error = Some(error);
    }

    pub fn apply_tags(&mut self, tags: Vec<RepoTag>) {
        self.tags = tags;
        self.tags_loading = false;
        self.tags_loaded = true;
        self.tags_error = None;
    }

    pub fn apply_tag_error(&mut self, error: String) {
        self.tags_loading = false;
        self.tags_loaded = !self.tags.is_empty();
        self.tags_error = Some(error);
    }

    /// Raise the explicit stats target by one batch, capped at the loaded branch count.
    pub fn request_more_stats(&mut self) {
        if self.branches.is_empty() {
            return;
        }
        self.stats_target = (self.stats_target + BRANCH_STATS_BATCH).min(self.branches.len());
    }

    /// The next sorted branch names whose stats should be requested. Names already loaded,
    /// failed or in flight are skipped. It only inspects state; the caller starts the workers.
    pub fn take_stats_requests(&mut self, limit: usize) -> Vec<String> {
        let mut requests = Vec::new();
        if self.stats_unavailable {
            return requests;
        }
        while requests.len() < limit && self.stats_cursor < self.stats_target {
            let Some(name) = self.branches.get(self.stats_cursor).cloned() else {
                self.stats_cursor = self.stats_target;
                break;
            };
            self.stats_cursor = self.stats_cursor.saturating_add(1);
            if self.stats.contains_key(&name)
                || self.stats_failed.contains(&name)
                || !self.stats_in_flight.insert(name.clone())
            {
                continue;
            }
            requests.push(name);
        }
        requests
    }

    pub fn apply_stats(&mut self, name: &str, result: Result<BranchStats, String>) -> bool {
        if !self.stats_in_flight.remove(name) {
            return false;
        }
        match result {
            Ok(stats) => {
                self.stats.insert(name.to_string(), stats);
                self.stats_failed.remove(name);
            }
            Err(_) => {
                self.stats_failed.insert(name.to_string());
                // Every attempted request failed; keep rows usable and explain the gap once.
                if self.stats.is_empty()
                    && self.stats_in_flight.is_empty()
                    && self.stats_failed.len() >= self.stats_target.min(BRANCH_STATS_BATCH)
                {
                    self.stats_unavailable = true;
                }
            }
        }
        true
    }

    pub fn filtered_branches(&self) -> Vec<&String> {
        let query = self.search.text.trim().to_ascii_lowercase();
        self.branches
            .iter()
            .filter(|name| query.is_empty() || name.to_ascii_lowercase().contains(&query))
            .collect()
    }

    pub fn filtered_tags(&self) -> Vec<&RepoTag> {
        let query = self.search.text.trim().to_ascii_lowercase();
        self.tags
            .iter()
            .filter(|tag| query.is_empty() || tag.name.to_ascii_lowercase().contains(&query))
            .collect()
    }

    /// True while the current tab still has names without an ahead/behind answer.
    pub fn stats_remaining(&self) -> usize {
        self.branches
            .len()
            .saturating_sub(self.stats.len())
            .saturating_sub(self.stats_failed.len())
            .saturating_sub(self.stats_in_flight.len())
    }
}

/// The repository Files search field's two scopes. `Names` filters the loaded tree by name and
/// keeps the existing behaviour; `Code` asks Azure DevOps Search for file contents and replaces
/// the tree pane with the result list. The scope never duplicates the topbar `Files` mode name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RepoCodeSearchMode {
    #[default]
    Files,
    Code,
}

impl RepoCodeSearchMode {
    pub fn label(self) -> &'static str {
        match self {
            RepoCodeSearchMode::Files => "Names",
            RepoCodeSearchMode::Code => "Code",
        }
    }
}

/// A code query must be at least this long before it reaches the Search service. One character
/// would match most of the repository and is not a useful request.
pub const CODE_SEARCH_MIN_QUERY_CHARS: usize = 2;
/// One Search page. The service trims `$top` when it is larger, so keep the page modest.
pub const CODE_SEARCH_PAGE_SIZE: usize = 50;
/// The result list stops here even when the service has more matches; nothing trails the list.
pub const MAX_CODE_SEARCH_RESULTS: usize = 200;
/// Debounce for a typed code query. The timer is armed by `poll`, never by render.
pub const CODE_SEARCH_DEBOUNCE_SECS: f64 = 0.25;

/// Bounds for the local content-search fallback. These are deliberately separate from Azure
/// DevOps' Search service limits because the local walk reads Git Items directly and must never
/// turn one query into an unbounded crawl of the repository.
pub const LOCAL_CODE_SEARCH_MAX_FOLDERS: usize = 80;
pub const LOCAL_CODE_SEARCH_MAX_FILES: usize = 800;
pub const LOCAL_CODE_SEARCH_MAX_FILE_BYTES: usize = 256 * 1024;
pub const LOCAL_CODE_SEARCH_MAX_FILE_LINES: usize = 4_000;
pub const LOCAL_CODE_SEARCH_MAX_TOTAL_BYTES: usize = 4 * 1024 * 1024;

/// Count non-overlapping case-insensitive literal occurrences in `text` at the already-normalized
/// lowercase `query`. A blank query never matches.
pub fn local_code_match_count(text: &str, query: &str) -> usize {
    let query = query.trim().to_lowercase();
    if query.is_empty() || text.is_empty() {
        return 0;
    }
    let haystack = text.to_lowercase();
    let mut count = 0usize;
    let mut offset = 0usize;
    while let Some(index) = haystack[offset..].find(&query) {
        count = count.saturating_add(1);
        offset += index + query.len();
        if offset >= haystack.len() {
            break;
        }
    }
    count
}

/// Count content hits in one bounded text file, or `None` when the file must be skipped:
/// missing, binary by path or bytes, too large, over the line cap, or not text at all.
pub fn local_code_file_hits(path: &str, content: &FileContent, query: &str) -> Option<usize> {
    if content.missing || content.binary || content.too_large || diff::is_binary_path(path) {
        return None;
    }
    let text = content.text.as_deref()?;
    if diff::looks_binary(text)
        || text.len() > LOCAL_CODE_SEARCH_MAX_FILE_BYTES
        || text.lines().count() > LOCAL_CODE_SEARCH_MAX_FILE_LINES
    {
        return None;
    }
    let hits = local_code_match_count(text, query);
    (hits > 0).then_some(hits)
}

/// The project/repository/branch metadata stamped on each local match so it matches the same
/// [`RepoCodeMatch`] shape the Search service parser returns.
#[derive(Clone, Copy, Debug)]
pub struct LocalCodeSearchScope<'a> {
    pub project: &'a str,
    pub repository: &'a str,
    pub branch: &'a str,
}

/// The bounded local content search. `tree` fetches one directory page and `read` reads one file
/// at the selected ref; both return plain error strings so the walk is exercised with deterministic
/// fixtures in tests. It walks folders breadth-first with hard folder, file, per-file and total
/// byte limits, skips binary and oversized paths before reading, and returns one page in the same
/// [`RepoCodeSearchPage`] shape as the Search service.
#[allow(clippy::too_many_arguments)]
pub fn local_code_search<F, G>(
    scope: LocalCodeSearchScope<'_>,
    query: &str,
    skip: usize,
    cancelled: impl Fn() -> bool,
    mut tree: F,
    mut read: G,
) -> Result<RepoCodeSearchPage, String>
where
    F: FnMut(&str) -> Result<RepoTreePage, String>,
    G: FnMut(&str) -> Result<FileContent, String>,
{
    let query = query.trim();
    if query.is_empty() {
        return Ok(RepoCodeSearchPage {
            local: true,
            ..RepoCodeSearchPage::default()
        });
    }
    let mut queue: VecDeque<String> = VecDeque::from(["/".to_string()]);
    let mut queued: HashSet<String> = HashSet::from(["/".to_string()]);
    let mut folders = 0usize;
    let mut files = 0usize;
    let mut total_bytes = 0usize;
    let mut read_errors = 0usize;
    let mut capped = false;
    let mut matches: Vec<RepoCodeMatch> = Vec::new();
    'walk: while let Some(dir) = queue.pop_front() {
        if cancelled() {
            return Err("Search cancelled.".into());
        }
        if folders >= LOCAL_CODE_SEARCH_MAX_FOLDERS {
            capped = true;
            break;
        }
        folders += 1;
        let page = match tree(&dir) {
            Ok(page) => page,
            Err(error) => {
                if dir == "/" {
                    return Err(error);
                }
                read_errors += 1;
                continue;
            }
        };
        if page.truncated {
            capped = true;
        }
        for entry in page.entries {
            if cancelled() {
                return Err("Search cancelled.".into());
            }
            if entry.is_folder {
                if entry.path.is_empty() || queued.contains(&entry.path) {
                    continue;
                }
                if queued.len() >= LOCAL_CODE_SEARCH_MAX_FOLDERS {
                    capped = true;
                    continue;
                }
                queued.insert(entry.path.clone());
                queue.push_back(entry.path);
                continue;
            }
            if files >= LOCAL_CODE_SEARCH_MAX_FILES {
                capped = true;
                break 'walk;
            }
            if diff::is_binary_path(&entry.path) {
                continue;
            }
            if entry
                .size
                .is_some_and(|size| size > LOCAL_CODE_SEARCH_MAX_FILE_BYTES as u64)
            {
                continue;
            }
            if total_bytes >= LOCAL_CODE_SEARCH_MAX_TOTAL_BYTES
                || entry.size.is_some_and(|size| {
                    total_bytes.saturating_add(size as usize) > LOCAL_CODE_SEARCH_MAX_TOTAL_BYTES
                })
            {
                capped = true;
                break 'walk;
            }
            files += 1;
            let content = match read(&entry.path) {
                Ok(content) => content,
                Err(_) => {
                    read_errors += 1;
                    continue;
                }
            };
            let Some(text) = content.text.as_deref() else {
                continue;
            };
            if content.missing || content.binary || content.too_large {
                continue;
            }
            if text.len() > LOCAL_CODE_SEARCH_MAX_FILE_BYTES
                || text.lines().count() > LOCAL_CODE_SEARCH_MAX_FILE_LINES
            {
                continue;
            }
            if total_bytes.saturating_add(text.len()) > LOCAL_CODE_SEARCH_MAX_TOTAL_BYTES {
                capped = true;
                break 'walk;
            }
            total_bytes = total_bytes.saturating_add(text.len());
            let Some(hits) = local_code_file_hits(&entry.path, &content, query) else {
                continue;
            };
            if matches.len() >= MAX_CODE_SEARCH_RESULTS {
                capped = true;
                break 'walk;
            }
            let name = if entry.name.is_empty() {
                item_name(&entry.path).to_string()
            } else {
                entry.name.clone()
            };
            matches.push(RepoCodeMatch {
                path: entry.path,
                name,
                project: scope.project.to_string(),
                repository: scope.repository.to_string(),
                branch: scope.branch.to_string(),
                matches: hits,
            });
        }
    }
    let total = matches.len();
    if total >= MAX_CODE_SEARCH_RESULTS {
        capped = true;
    }
    let info = if capped {
        Some(format!(
            "Local search stopped after checking {} files.",
            files
        ))
    } else if read_errors > 0 {
        Some("Some files or folders could not be read.".into())
    } else {
        None
    };
    let matches = matches
        .into_iter()
        .skip(skip)
        .take(CODE_SEARCH_PAGE_SIZE)
        .collect();
    Ok(RepoCodeSearchPage {
        matches,
        total,
        info,
        local: true,
        unavailable_message: None,
    })
}

/// One matched file from the Search service. Only the fields the result row renders are kept; the
/// snippet, facets and content ids are dropped before they reach the UI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoCodeMatch {
    /// Normalized path with a leading slash, for example `/src/main.rs`.
    pub path: String,
    pub name: String,
    pub project: String,
    pub repository: String,
    /// The first branch the result was found on. Empty when the service omitted it.
    pub branch: String,
    /// Number of content hits in this file.
    pub matches: usize,
}

impl RepoCodeMatch {
    /// The directory portion of the path, without the file name. Root files return `/`.
    pub fn directory(&self) -> String {
        let path = self.path.trim_end_matches('/');
        match path.rsplit_once('/') {
            Some(("", _)) | None => "/".to_string(),
            Some((parent, _)) => parent.to_string(),
        }
    }
}

/// One parsed Search response, before it is placed in the state cache.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoCodeSearchPage {
    pub matches: Vec<RepoCodeMatch>,
    /// Total matched files the service reported, bounded for display.
    pub total: usize,
    /// A non-zero `infoCode` explained for the reader, for example while an index is rebuilt.
    pub info: Option<String>,
    /// True when the page came from the bounded local tree walk because the Search service is
    /// unavailable for this organization.
    pub local: bool,
    /// The Search service's unavailable reason, kept for the local-search tooltip.
    pub unavailable_message: Option<String>,
}

/// Why a code search did not return results. Unavailable is a session capability answer (the
/// endpoint is off, unindexed or forbidden) and gets a muted, actionable message; Error is a
/// transient failure the reader can retry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepoCodeSearchFailure {
    #[allow(dead_code)]
    Unavailable(String),
    Error(String),
}

/// The Code mode for one repository: a debounced query, a bounded result list and paging. The
/// state layer owns the workers; this struct only stores and applies results. Every reply carries
/// the generation it was requested under, so a late answer for an older query or ref is dropped.
#[derive(Clone, Debug, Default)]
pub struct RepoCodeSearchState {
    pub mode: RepoCodeSearchMode,
    pub query: TextEdit,
    /// The ref the query and results belong to. A ref switch clears the list.
    pub reference: Option<RepoRef>,
    pub results: Vec<RepoCodeMatch>,
    pub loading: bool,
    /// At least one page has landed for the current query.
    pub loaded: bool,
    pub error: Option<String>,
    /// The service refused the endpoint; retry resets it once the reader asks again.
    pub unavailable: bool,
    pub unavailable_message: Option<String>,
    /// Local tree walk is answering queries while the Search service is unavailable.
    pub local: bool,
    /// Cancellation flag for the in-flight worker; query, ref and scope changes set it so a
    /// stale walk stops between requests instead of doing doomed work.
    pub cancel: Arc<AtomicBool>,
    /// A muted note for a non-zero `infoCode` or a local-search bound.
    pub note: Option<String>,
    /// Total matched files reported by the service for the current query.
    pub total: usize,
    /// The trimmed query the current results or in-flight request belong to.
    pub active_query: String,
    /// Debounce deadline; armed by the change action, consumed by `poll`.
    pub due: Option<f64>,
    /// Generation for query/ref changes. Every reply carries it back.
    pub request: u64,
    /// Offset of the next page.
    pub next_skip: usize,
    /// Offset of the page currently in flight, so a mismatched reply is dropped.
    pub requested_skip: usize,
    pub exhausted: bool,
    /// Near-bottom scroll arming for automatic next-page loading.
    pub scroll: AutoLoadScroll,
}

impl RepoCodeSearchState {
    pub fn new(reference: Option<RepoRef>) -> RepoCodeSearchState {
        RepoCodeSearchState {
            reference,
            ..RepoCodeSearchState::default()
        }
    }

    pub fn set_mode(&mut self, mode: RepoCodeSearchMode) {
        self.mode = mode;
    }

    /// The trimmed query, when it is long enough to search.
    pub fn ready_query(&self) -> Option<String> {
        let query = self.query.text.trim();
        (query.chars().count() >= CODE_SEARCH_MIN_QUERY_CHARS).then(|| query.to_string())
    }

    /// Arm the debounce for a changed query. The previous results are dropped immediately and the
    /// generation is bumped, so an in-flight reply for the old text cannot land.
    pub fn query_changed(&mut self, now: f64) {
        self.stop_worker();
        self.request = self.request.wrapping_add(1);
        self.results.clear();
        self.loading = false;
        self.loaded = false;
        self.error = None;
        self.note = None;
        self.total = 0;
        self.next_skip = 0;
        self.requested_skip = 0;
        self.exhausted = false;
        self.active_query.clear();
        self.due = self.ready_query().map(|_| now + CODE_SEARCH_DEBOUNCE_SECS);
        self.scroll.reset();
    }

    /// Drop the armed debounce without touching the loaded results.
    pub fn cancel_pending(&mut self) {
        self.due = None;
    }

    /// Clear the typed query and every result. The cached capability answer is kept.
    pub fn clear_query(&mut self) {
        self.query = TextEdit::default();
        self.stop_worker();
        self.request = self.request.wrapping_add(1);
        self.results.clear();
        self.loading = false;
        self.loaded = false;
        self.error = None;
        self.note = None;
        self.total = 0;
        self.next_skip = 0;
        self.requested_skip = 0;
        self.exhausted = false;
        self.active_query.clear();
        self.due = None;
        self.scroll.reset();
    }

    /// Switch the ref. Results belong to one ref, so they are dropped and a reply for the old ref
    /// is ignored. The query text is kept: the caller can re-run it against the new ref.
    pub fn set_reference(&mut self, reference: Option<RepoRef>) {
        if self.reference == reference {
            return;
        }
        self.reference = reference;
        self.stop_worker();
        self.request = self.request.wrapping_add(1);
        self.results.clear();
        self.loading = false;
        self.loaded = false;
        self.error = None;
        self.note = None;
        self.total = 0;
        self.next_skip = 0;
        self.requested_skip = 0;
        self.exhausted = false;
        self.active_query.clear();
        self.due = None;
        self.scroll.reset();
    }

    /// Reserve the page at `skip`. Returns the generation to carry in the worker message.
    pub fn begin_load(&mut self, skip: usize) -> Option<u64> {
        if self.loading
            || (skip > 0
                && (self.exhausted
                    || self.results.len() >= MAX_CODE_SEARCH_RESULTS
                    || self.due.is_some()))
        {
            return None;
        }
        let query = self.ready_query()?;
        self.stop_worker();
        self.loading = true;
        self.error = None;
        self.due = None;
        self.requested_skip = skip;
        self.active_query = query;
        Some(self.request)
    }

    /// Mark the current worker's cancellation flag and replace it for the next request.
    fn stop_worker(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.cancel = Arc::new(AtomicBool::new(false));
    }

    /// Stop an in-flight page without discarding loaded results. Used when Code mode yields to
    /// Files, so a late reply cannot repaint a hidden pane.
    pub fn cancel_in_flight(&mut self) {
        self.stop_worker();
        if self.loading {
            self.request = self.request.wrapping_add(1);
            self.loading = false;
            self.requested_skip = 0;
        }
        self.due = None;
    }

    pub fn cancellation_token(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    /// Apply one page. A stale generation or an offset other than the one in flight is ignored.
    pub fn apply_page(&mut self, request: u64, skip: usize, page: RepoCodeSearchPage) -> bool {
        if request != self.request || skip != self.requested_skip {
            return false;
        }
        self.loading = false;
        self.error = None;
        self.local = page.local;
        if page.local {
            self.unavailable = true;
            if page.unavailable_message.is_some() {
                self.unavailable_message = page.unavailable_message;
            }
        } else {
            self.unavailable = false;
            self.unavailable_message = None;
        }
        self.loaded = true;
        let returned = page.matches.len();
        if skip == 0 {
            self.results.clear();
        }
        let mut seen: HashSet<String> = self.results.iter().map(|m| m.path.clone()).collect();
        for item in page.matches {
            if item.path.is_empty() || !seen.insert(item.path.clone()) {
                continue;
            }
            self.results.push(item);
            if self.results.len() >= MAX_CODE_SEARCH_RESULTS {
                break;
            }
        }
        self.total = page.total.max(self.results.len());
        self.note = page.info;
        self.next_skip = skip.saturating_add(returned);
        self.exhausted =
            returned < CODE_SEARCH_PAGE_SIZE || self.results.len() >= MAX_CODE_SEARCH_RESULTS;
        true
    }

    pub fn apply_failure(&mut self, request: u64, failure: RepoCodeSearchFailure) -> bool {
        if request != self.request {
            return false;
        }
        self.loading = false;
        match failure {
            RepoCodeSearchFailure::Unavailable(message) => {
                self.unavailable = true;
                self.local = false;
                self.unavailable_message = Some(message);
                self.error = None;
            }
            RepoCodeSearchFailure::Error(message) => {
                self.error = Some(message);
            }
        }
        true
    }

    /// Drop the remembered failure so an explicit retry can ask again. Loaded results are kept.
    pub fn clear_failure(&mut self) {
        self.stop_worker();
        self.request = self.request.wrapping_add(1);
        self.unavailable = false;
        self.unavailable_message = None;
        self.local = false;
        self.error = None;
        self.loading = false;
        self.scroll.reset();
    }

    /// Whether the stopped list can load another page.
    pub fn can_load_more(&self) -> bool {
        !self.loading
            && self.loaded
            && !self.unavailable
            && !self.exhausted
            && self.results.len() < MAX_CODE_SEARCH_RESULTS
    }
}

/// One file or folder in a repository tree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoTreeEntry {
    /// Normalized path with a leading slash, for example `/src/main.rs`.
    pub path: String,
    pub name: String,
    pub is_folder: bool,
    pub object_id: Option<String>,
    pub size: Option<u64>,
}

/// A parsed directory response, before it is placed in the state cache.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoTreePage {
    pub entries: Vec<RepoTreeEntry>,
    pub truncated: bool,
}

/// One lazily loaded directory.
#[derive(Clone, Debug, Default)]
pub struct RepoTreeDir {
    pub entries: Vec<RepoTreeEntry>,
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<String>,
    pub truncated: bool,
}

/// What a background search must ask the backend for. The target travels with the plan so a
/// reply can continue the walk from `poll` even when the screen has moved on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoSearchTarget {
    pub repo_key: String,
    pub org_url: String,
    pub project: String,
    pub repository: String,
}
/// A decoded raster preview for one selected repository file. The image is shared and only
/// decodes once; `bytes` is the encoded size Azure DevOps returned, used for the meta line.
#[derive(Clone, Debug)]
pub struct RepoImage {
    pub path: String,
    pub image: rune::Image,
    pub bytes: usize,
}

/// The outcome of one bounded image read, applied on the poll path.
#[derive(Clone, Debug)]
pub enum RepoImageOutcome {
    Ready { image: rune::Image, bytes: usize },
    Missing,
    Error(String),
}

/// A bounded breadth-first walk that loads unopened folders for one search query. The plan is
/// pure tree state: starting it and taking requests never performs I/O. The state layer turns
/// [`RepoExplorerState::take_search_requests`] into worker requests and calls
/// [`RepoExplorerState::finish_search_request`] when a reply lands.
#[derive(Clone, Debug, Default)]
pub struct RepoSearchPlan {
    /// Lowercased, trimmed query this walk belongs to. Empty when no search is active.
    pub query: String,
    /// Tree generation the walk belongs to; ref switches make it stale.
    pub generation: u64,
    pub target: Option<RepoSearchTarget>,
    /// Folders waiting to be visited.
    pub queue: VecDeque<String>,
    /// Folders requested from the backend and waiting for a reply.
    pub pending: HashSet<String>,
    /// Folders already queued or visited by this walk.
    pub seen: HashSet<String>,
    /// Folder requests issued so far.
    pub requests: usize,
    /// The walk stopped at a cap (requests, tree entries or visible rows).
    pub capped: bool,
    /// The walk has no queued or pending folder left.
    pub done: bool,
}

/// The in-memory read cache for one repository. Everything here is scoped to the repository and
/// the selected ref; switching refs clears the tree and every content entry.
#[derive(Clone, Debug, Default)]
pub struct RepoExplorerState {
    pub reference: Option<RepoRef>,
    /// Incremented on every ref switch/refresh. Late replies from an older tree are ignored.
    pub generation: u64,
    /// Directories keyed by normalized path (`/` is the repository root).
    pub dirs: HashMap<String, RepoTreeDir>,
    /// Expanded folders keyed by normalized path.
    pub expanded: HashSet<String>,
    /// The selected row, which may be a folder or a file.
    pub selected: Option<String>,
    /// Whether [`Self::selected`] is a folder. Kept explicitly so the selected path survives a
    /// ref switch before the new branch's directory pages have loaded and can still show the
    /// folder/loading context instead of guessing from a missing tree entry.
    pub selected_is_folder: bool,
    /// File content keyed by normalized path. `Arc` keeps selection changes cheap.
    pub files: HashMap<String, Arc<FileContent>>,
    /// Insertion order for the bounded file cache; oldest files are evicted first.
    pub file_order: VecDeque<String>,
    pub file_bytes: usize,
    /// File loads currently in flight.
    pub loading_files: HashSet<String>,
    pub file_errors: HashMap<String, String>,
    /// The decoded raster preview for the selected image path, when one has been read. Text and
    /// folders keep this empty, so switching between a text file and an image only keeps one.
    pub image: Option<RepoImage>,
    pub image_loading: bool,
    pub image_error: Option<String>,
    /// Bumped on every image request and every text selection, so late image replies are dropped.
    pub image_request: u64,
    /// The path whose image read is in flight, so a repeated selection of the same path does not
    /// start a second worker.
    pub image_requested_path: Option<String>,
    /// The inline ref picker is transient; it is not persisted.
    pub picker_open: bool,
    pub picker_filter: TextEdit,
    /// Filter for loaded files and folders. An empty query keeps the expanded tree.
    pub search: TextEdit,
    /// In-file find for the selected preview. It is reset whenever the selection or ref changes.
    pub find: FindState,
    /// The bounded background walk that loads unopened folders for the current query. Expansion
    /// state is deliberately separate: a search result tree can show a folder's matching subtree
    /// without expanding it in the normal tree.
    pub search_plan: RepoSearchPlan,
    /// Number of entries currently held across every loaded directory.
    pub tree_entries: usize,
}

impl RepoExplorerState {
    pub fn new(reference: Option<RepoRef>) -> RepoExplorerState {
        RepoExplorerState {
            reference,
            ..RepoExplorerState::default()
        }
    }

    /// Select a branch or tag and drop every tree/file result that belonged to the old ref.
    pub fn set_reference(&mut self, reference: Option<RepoRef>) {
        self.reference = reference;
        self.generation = self.generation.wrapping_add(1);
        self.dirs.clear();
        self.expanded.clear();
        self.selected = None;
        self.selected_is_folder = false;
        self.files.clear();
        self.file_order.clear();
        self.file_bytes = 0;
        self.loading_files.clear();
        self.file_errors.clear();
        self.tree_entries = 0;
        self.picker_open = false;
        self.picker_filter = TextEdit::default();
        self.search = TextEdit::default();
        self.search_plan = RepoSearchPlan::default();
        self.clear_image();
        self.find.reset();
    }

    /// Switch to a branch or tag while keeping the selected path, its folder/file kind and the
    /// expanded folders as browse context. Every cached tree/file/image result from the old ref
    /// is dropped and the generation is bumped so late replies cannot paint under the new ref;
    /// the caller reloads the root, expanded folders and the selected file at the new reference.
    pub fn switch_reference(&mut self, reference: Option<RepoRef>) {
        self.reference = reference;
        self.generation = self.generation.wrapping_add(1);
        self.dirs.clear();
        self.files.clear();
        self.file_order.clear();
        self.file_bytes = 0;
        self.loading_files.clear();
        self.file_errors.clear();
        self.tree_entries = 0;
        self.picker_open = false;
        self.picker_filter = TextEdit::default();
        self.search = TextEdit::default();
        self.search_plan = RepoSearchPlan::default();
        self.clear_image();
        self.find.reset();
    }

    /// Re-fetch the current ref without changing the user's branch or tag.
    pub fn refresh(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.dirs.clear();
        self.expanded.clear();
        self.selected = None;
        self.selected_is_folder = false;
        self.files.clear();
        self.file_order.clear();
        self.file_bytes = 0;
        self.loading_files.clear();
        self.file_errors.clear();
        self.tree_entries = 0;
        self.search_plan = RepoSearchPlan::default();
        self.clear_image();
        self.find.reset();
    }

    /// Matches for the currently previewed file. It searches exactly the bounded source rows the
    /// renderer draws, never the full file or the tree. Folders and unloaded/binary content have
    /// no searchable rows.
    pub fn find_hits(&self) -> FindHits {
        if !self.find.open || !self.find.has_query() {
            return FindHits::default();
        }
        let Some(path) = self.selected.as_deref() else {
            return FindHits::default();
        };
        if self.selected_is_folder || self.entry(path).is_some_and(|entry| entry.is_folder) {
            return FindHits::default();
        }
        let Some(text) = self
            .content(path)
            .and_then(|content| content.text.as_deref())
        else {
            return FindHits::default();
        };
        crate::find::find_in_text(text, self.find.query.text.as_str())
    }

    /// Re-select the active match after the preview content changes under an open find bar.
    pub fn sync_find(&mut self) {
        if !self.find.open {
            return;
        }
        let hits = self.find_hits();
        self.find.sync(&hits.hits, hits.rows);
    }

    pub fn root(&self) -> Option<&RepoTreeDir> {
        self.dirs.get("/")
    }

    pub fn dir(&self, path: &str) -> Option<&RepoTreeDir> {
        self.dirs.get(&normalize_item_path(path))
    }

    pub fn entry(&self, path: &str) -> Option<&RepoTreeEntry> {
        let path = normalize_item_path(path);
        let parent = parent_path(&path);
        self.dir(&parent)?
            .entries
            .iter()
            .find(|entry| entry.path == path)
    }

    pub fn content(&self, path: &str) -> Option<&Arc<FileContent>> {
        self.files.get(&normalize_item_path(path))
    }

    pub fn file_error(&self, path: &str) -> Option<&str> {
        self.file_errors
            .get(&normalize_item_path(path))
            .map(String::as_str)
    }

    pub fn is_loading_file(&self, path: &str) -> bool {
        self.loading_files.contains(&normalize_item_path(path))
    }

    /// The decoded image for `path`, if the current preview belongs to it.
    pub fn image(&self, path: &str) -> Option<&RepoImage> {
        self.image
            .as_ref()
            .filter(|image| image.path == normalize_item_path(path))
    }

    /// Start (or reuse) the raster preview for `path`. The returned generation travels with the
    /// worker reply; a cached image and a request already in flight start no new read.
    pub fn begin_image(&mut self, path: &str) -> Option<u64> {
        let path = normalize_item_path(path);
        if self.image.as_ref().is_some_and(|image| image.path == path) {
            self.image_loading = false;
            self.image_requested_path = None;
            self.image_error = None;
            return None;
        }
        if self.image_loading && self.image_requested_path.as_deref() == Some(path.as_str()) {
            return None;
        }
        self.image_request = self.image_request.wrapping_add(1);
        self.image = None;
        self.image_error = None;
        self.image_loading = true;
        self.image_requested_path = Some(path);
        Some(self.image_request)
    }

    /// Drop the image preview and invalidate in-flight reads. Selecting a text file or changing
    /// the ref calls this so the explorer never shows a stale image next to another file.
    pub fn clear_image(&mut self) {
        self.image = None;
        self.image_loading = false;
        self.image_error = None;
        self.image_requested_path = None;
        self.image_request = self.image_request.wrapping_add(1);
    }

    /// Apply a decoded image result. A stale generation, a different selected path or a reply for
    /// another image is dropped without touching the current preview.
    pub fn apply_image(&mut self, path: &str, request: u64, outcome: RepoImageOutcome) -> bool {
        let path = normalize_item_path(path);
        if request != self.image_request || self.selected.as_deref() != Some(path.as_str()) {
            return false;
        }
        self.image_loading = false;
        self.image_requested_path = None;
        match outcome {
            RepoImageOutcome::Ready { image, bytes } => {
                self.image = Some(RepoImage { path, image, bytes });
                self.image_error = None;
            }
            RepoImageOutcome::Missing => {
                self.image = None;
                self.image_error = Some("This image is not available at the selected ref.".into());
            }
            RepoImageOutcome::Error(error) => {
                self.image = None;
                self.image_error = Some(error);
            }
        }
        true
    }

    /// Toggle a folder and return whether it is now expanded.
    pub fn toggle_expanded(&mut self, path: &str) -> bool {
        let path = normalize_item_path(path);
        if self.expanded.remove(&path) {
            false
        } else {
            self.expanded.insert(path);
            true
        }
    }

    pub fn is_expanded(&self, path: &str) -> bool {
        self.expanded.contains(&normalize_item_path(path))
    }

    /// Collapse every expanded folder while keeping cached directories and the selection.
    /// Returns whether anything changed.
    pub fn collapse_all(&mut self) -> bool {
        if self.expanded.is_empty() {
            return false;
        }
        self.expanded.clear();
        true
    }

    /// Folders already fetched that are not expanded yet. Expanding these never starts a
    /// request, so the repository stays lazy regardless of tree size.
    pub fn expandable_loaded_folders(&self) -> Vec<String> {
        let mut paths: Vec<String> = self
            .dirs
            .iter()
            .filter(|(path, dir)| path.as_str() != "/" && dir.loaded && dir.error.is_none())
            .map(|(path, _)| path.clone())
            .filter(|path| !self.expanded.contains(path))
            .collect();
        paths.sort();
        paths
    }

    /// Expand every folder whose contents are already loaded. Never fetches anything and never
    /// expands unopened folders, preserving bounded lazy loading. Returns whether anything
    /// changed.
    pub fn expand_all_loaded(&mut self) -> bool {
        let paths = self.expandable_loaded_folders();
        if paths.is_empty() {
            return false;
        }
        for path in paths {
            self.expanded.insert(path);
        }
        true
    }

    /// Insert a directory reply, respecting the per-directory and whole-tree caps.
    pub fn apply_tree_page(&mut self, dir: &str, page: RepoTreePage) {
        let dir = normalize_item_path(dir);
        let old = self.dirs.get(&dir).map_or(0, |state| state.entries.len());
        let available = MAX_TREE_ENTRIES
            .saturating_sub(self.tree_entries.saturating_sub(old))
            .min(MAX_TREE_ENTRIES_PER_DIR);
        let mut entries = page.entries;
        let truncated = page.truncated || entries.len() > available;
        entries.truncate(available);
        self.tree_entries = self.tree_entries.saturating_sub(old) + entries.len();
        let state = self.dirs.entry(dir).or_default();
        state.entries = entries;
        state.loading = false;
        state.loaded = true;
        state.error = None;
        state.truncated = truncated;
    }

    pub fn apply_tree_error(&mut self, dir: &str, error: String) {
        let state = self.dirs.entry(normalize_item_path(dir)).or_default();
        state.loading = false;
        state.loaded = false;
        state.error = Some(error);
    }

    pub fn apply_file_result(&mut self, path: &str, result: Result<FileContent, String>) {
        let path = normalize_item_path(path);
        let selected = self.selected.as_deref() == Some(path.as_str());
        self.loading_files.remove(&path);
        match result {
            Ok(content) => {
                self.file_errors.remove(&path);
                if let Some(previous) = self.files.remove(&path) {
                    self.file_bytes = self
                        .file_bytes
                        .saturating_sub(file_content_bytes(&previous));
                }
                self.file_order.retain(|cached| cached != &path);
                self.file_bytes = self.file_bytes.saturating_add(file_content_bytes(&content));
                self.files.insert(path.clone(), Arc::new(content));
                self.file_order.push_back(path);
                self.trim_file_cache();
            }
            Err(error) => {
                self.file_errors.insert(path, error);
            }
        }
        if selected {
            self.sync_find();
        }
    }

    fn trim_file_cache(&mut self) {
        while self.files.len() > MAX_CACHED_FILE_CONTENTS || self.file_bytes > MAX_CACHED_FILE_BYTES
        {
            let Some(index) = self
                .file_order
                .iter()
                .position(|cached| Some(cached.as_str()) != self.selected.as_deref())
            else {
                break;
            };
            let Some(path) = self.file_order.remove(index) else {
                break;
            };
            if let Some(content) = self.files.remove(&path) {
                self.file_bytes = self.file_bytes.saturating_sub(file_content_bytes(&content));
            }
        }
    }

    /// Start a bounded walk for `query`, or keep the current one when it already targets the same
    /// repository, ref and query. The walk never expands folders; it only fills the directory
    /// cache so [`Self::visible_rows_matching`] can find files below collapsed folders.
    pub fn begin_search(&mut self, query: &str, target: RepoSearchTarget) -> bool {
        let query = query.trim().to_ascii_lowercase();
        if query.is_empty() {
            self.cancel_search();
            return false;
        }
        if self.search_is_current()
            && self.search_plan.query == query
            && self.search_plan.target.as_ref() == Some(&target)
        {
            return false;
        }
        let mut plan = RepoSearchPlan {
            query,
            generation: self.generation,
            target: Some(target),
            ..RepoSearchPlan::default()
        };
        plan.seen.insert("/".to_string());
        plan.queue.push_back("/".to_string());
        self.search_plan = plan;
        true
    }

    /// Drop the walk without touching expansion state or cached directories. Replies that are
    /// already in flight still land in the cache, but nothing continues the old query.
    pub fn cancel_search(&mut self) {
        self.search_plan = RepoSearchPlan::default();
    }

    /// Whether the plan belongs to the tree's current generation and a non-empty query.
    pub fn search_is_current(&self) -> bool {
        !self.search_plan.query.is_empty() && self.search_plan.generation == self.generation
    }

    /// Whether the background walk still has folders to visit.
    pub fn search_is_searching(&self) -> bool {
        self.search_is_current() && !self.search_plan.done
    }

    /// Whether the walk stopped at a request, entry or row cap.
    pub fn search_capped(&self) -> bool {
        self.search_is_current() && self.search_plan.capped
    }

    /// Folders requested so far, for the progress line.
    pub fn search_requests(&self) -> usize {
        self.search_plan.requests
    }

    /// Take up to `limit` folder paths that need a backend request for the current query. Folders
    /// that are already loaded are walked immediately and their child folders queued; directories
    /// already loading are skipped; failed directories are retried within the budget. The caller
    /// converts every returned path into one worker request and later calls
    /// [`Self::finish_search_request`] or [`Self::fail_search_request`].
    pub fn take_search_requests(&mut self, limit: usize) -> Vec<String> {
        let mut requests = Vec::new();
        if !self.search_is_current() || self.search_plan.done || limit == 0 {
            return requests;
        }
        while requests.len() < limit {
            let Some(dir) = self.search_plan.queue.pop_front() else {
                break;
            };
            let (loaded, failed, loading) =
                self.dirs.get(&dir).map_or((false, false, false), |state| {
                    (state.loaded, state.error.is_some(), state.loading)
                });
            if loaded {
                self.enqueue_search_children(&dir);
                continue;
            }
            if loading {
                continue;
            }
            if self.search_plan.requests >= MAX_SEARCH_REQUESTS
                || self.tree_entries >= MAX_TREE_ENTRIES
            {
                self.search_plan.capped = true;
                self.search_plan.queue.clear();
                break;
            }
            if failed {
                // A search failure (or an earlier expansion failure) must not hide the folder
                // from a later query. Drop the failed placeholder and retry within the budget.
                if let Some(removed) = self.dirs.remove(&dir) {
                    self.tree_entries = self.tree_entries.saturating_sub(removed.entries.len());
                }
            }
            self.search_plan.requests = self.search_plan.requests.saturating_add(1);
            self.search_plan.pending.insert(dir.clone());
            requests.push(dir);
        }
        self.settle_search();
        requests
    }

    /// Record a directory reply so the walk can queue its child folders and continue.
    pub fn finish_search_request(&mut self, dir: &str) {
        if !self.search_is_current() {
            return;
        }
        let dir = normalize_item_path(dir);
        self.search_plan.pending.remove(&dir);
        if !self.search_plan.capped {
            self.enqueue_search_children(&dir);
        }
        self.settle_search();
    }

    /// Record a directory request that never reached a worker (or failed synchronously) so the
    /// walk does not wait for a reply that cannot arrive.
    pub fn fail_search_request(&mut self, dir: &str) {
        if !self.search_is_current() {
            return;
        }
        self.search_plan.pending.remove(&normalize_item_path(dir));
        self.settle_search();
    }

    /// Stop the walk. `capped` marks a budget stop so the UI can explain why some folders were
    /// never searched; otherwise the query was cancelled or has nothing left to do.
    pub fn stop_search(&mut self, capped: bool) {
        if !self.search_is_current() {
            return;
        }
        self.search_plan.capped |= capped;
        self.search_plan.done = true;
        self.search_plan.queue.clear();
        self.search_plan.pending.clear();
    }

    fn enqueue_search_children(&mut self, dir: &str) {
        let children: Vec<String> = match self.dirs.get(dir) {
            Some(state) => state
                .entries
                .iter()
                .filter(|entry| entry.is_folder)
                .map(|entry| entry.path.clone())
                .collect(),
            None => return,
        };
        for child in children {
            if self.search_plan.seen.insert(child.clone()) {
                self.search_plan.queue.push_back(child);
            }
        }
    }

    fn settle_search(&mut self) {
        if self.search_plan.queue.is_empty() && self.search_plan.pending.is_empty() {
            self.search_plan.done = true;
        }
    }

    /// The flattened tree the UI renders and the keyboard walks. Status rows for a loading or
    /// failed child directory are included so an expanded folder never looks silently empty.
    pub fn visible_rows(&self) -> VisibleTree {
        let mut tree = VisibleTree::default();
        self.push_dir("/", 0, &mut tree);
        tree
    }

    /// Like [`Self::visible_rows`], but when `query` is non-empty only matching loaded entries
    /// and the folders that contain them are shown. Building rows never fetches directories:
    /// the state layer's bounded search walk fills the cache in the background so matches below
    /// collapsed folders appear as their pages arrive.
    pub fn visible_rows_matching(&self, query: &str) -> VisibleTree {
        let query = query.trim().to_ascii_lowercase();
        if query.is_empty() {
            return self.visible_rows();
        }
        let mut tree = VisibleTree::default();
        self.push_matches("/", 0, &query, &mut tree);
        tree
    }

    fn push_matches(&self, dir: &str, depth: usize, query: &str, tree: &mut VisibleTree) {
        let Some(state) = self.dirs.get(dir) else {
            return;
        };
        for entry in &state.entries {
            if tree.rows.len() >= MAX_VISIBLE_ROWS {
                tree.truncated = true;
                return;
            }
            let own_match = entry.name.to_ascii_lowercase().contains(query)
                || entry.path.to_ascii_lowercase().contains(query);
            let child_match = entry.is_folder && self.dir_matches(&entry.path, query);
            if own_match || child_match {
                tree.rows.push(ExplorerRow {
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    depth,
                    is_folder: entry.is_folder,
                    expanded: entry.is_folder && child_match,
                    status: ExplorerRowStatus::Entry,
                });
                if entry.is_folder {
                    self.push_matches(&entry.path, depth + 1, query, tree);
                }
            }
        }
    }

    fn dir_matches(&self, dir: &str, query: &str) -> bool {
        let Some(state) = self.dirs.get(dir) else {
            return false;
        };
        state.entries.iter().any(|entry| {
            entry.name.to_ascii_lowercase().contains(query)
                || entry.path.to_ascii_lowercase().contains(query)
                || (entry.is_folder && self.dir_matches(&entry.path, query))
        })
    }

    fn push_dir(&self, dir: &str, depth: usize, tree: &mut VisibleTree) {
        let Some(state) = self.dirs.get(dir) else {
            return;
        };
        if state.loading && state.entries.is_empty() {
            tree.rows.push(status_row(
                dir,
                depth,
                ExplorerRowStatus::Loading,
                "Loading…",
            ));
        }
        if let Some(error) = &state.error {
            tree.rows.push(status_row(
                dir,
                depth,
                ExplorerRowStatus::Error(error.clone()),
                "Could not load this folder.",
            ));
        }
        if state.loaded && !state.loading && state.error.is_none() && state.entries.is_empty() {
            tree.rows.push(status_row(
                dir,
                depth,
                ExplorerRowStatus::Empty,
                "Empty folder",
            ));
        }
        for entry in &state.entries {
            if tree.rows.len() >= MAX_VISIBLE_ROWS {
                tree.truncated = true;
                return;
            }
            let expanded = entry.is_folder && self.expanded.contains(&entry.path);
            tree.rows.push(ExplorerRow {
                path: entry.path.clone(),
                name: entry.name.clone(),
                depth,
                is_folder: entry.is_folder,
                expanded,
                status: ExplorerRowStatus::Entry,
            });
            if expanded {
                self.push_dir(&entry.path, depth + 1, tree);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExplorerRowStatus {
    Entry,
    Loading,
    Empty,
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExplorerRow {
    pub path: String,
    pub name: String,
    pub depth: usize,
    pub is_folder: bool,
    pub expanded: bool,
    pub status: ExplorerRowStatus,
}

impl ExplorerRow {
    pub fn selectable(&self) -> bool {
        matches!(self.status, ExplorerRowStatus::Entry)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VisibleTree {
    pub rows: Vec<ExplorerRow>,
    pub truncated: bool,
}

/// Case-insensitive ASCII substring search without allocating a lowercase copy of the path on
/// every keystroke. Non-ASCII bytes still compare exactly.
fn ascii_contains_ignore_case(haystack: &str, needle: &str) -> bool {
    let needle = needle.as_bytes();
    if needle.is_empty() {
        return true;
    }
    let haystack = haystack.as_bytes();
    haystack.len() >= needle.len()
        && haystack
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

fn file_content_bytes(content: &FileContent) -> usize {
    content.text.as_ref().map_or(0, String::len) + content.note.as_ref().map_or(0, String::len)
}

fn status_row(dir: &str, depth: usize, status: ExplorerRowStatus, name: &str) -> ExplorerRow {
    ExplorerRow {
        path: format!("{dir}::status"),
        name: name.to_string(),
        depth,
        is_folder: false,
        expanded: false,
        status,
    }
}

/// Normalize a Git path for the API and for map keys: a leading slash, no trailing slash.
/// The repository root is `/`.
pub fn normalize_item_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return "/".to_string();
    }
    let mut out = String::with_capacity(trimmed.len() + 1);
    if !trimmed.starts_with('/') {
        out.push('/');
    }
    out.push_str(trimmed.trim_end_matches('/'));
    out
}

/// The directory that contains `path`; root children return `/`.
pub fn parent_path(path: &str) -> String {
    let path = normalize_item_path(path);
    let Some((parent, _)) = path.rsplit_once('/') else {
        return "/".to_string();
    };
    if parent.is_empty() {
        "/".to_string()
    } else {
        normalize_item_path(parent)
    }
}

/// The final path segment, never empty for a normalized non-root path.
pub fn item_name(path: &str) -> &str {
    let path = path.trim_end_matches('/');
    path.rsplit('/').next().unwrap_or("")
}

/// The first `MAX_PREVIEW_LINES` lines of a file. The returned flag says more text was omitted.
pub fn preview_slice(text: &str) -> (&str, bool) {
    let mut lines = 0usize;
    for (index, ch) in text.char_indices() {
        if ch == '\n' {
            lines += 1;
            if lines >= MAX_PREVIEW_LINES {
                return (&text[..index + 1], index + 1 < text.len());
            }
        }
    }
    (text, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, is_folder: bool) -> RepoTreeEntry {
        RepoTreeEntry {
            path: path.to_string(),
            name: item_name(path).to_string(),
            is_folder,
            ..RepoTreeEntry::default()
        }
    }

    #[test]
    fn commit_refs_use_the_commit_version_descriptor() {
        assert_eq!(RepoRefKind::Commit.label(), "Commit");
        assert_eq!(RepoRefKind::Commit.version_type(), "commit");
        assert_eq!(RepoRefKind::Branch.version_type(), "branch");
        assert_eq!(RepoRefKind::Tag.version_type(), "tag");
    }

    #[test]
    fn image_state_reuses_a_cached_preview_and_drops_stale_replies() {
        let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
        let bytes = crate::fixtures::fixture_image_bytes(crate::fixtures::FIXTURE_IMAGE_TINY_B64);
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.selected = Some("/assets/logo.png".into());
        let request = explorer.begin_image("/assets/logo.png").expect("request");
        assert!(explorer.image_loading);

        let image = cache.load(bytes);
        assert_eq!(image.wait(), Ok([2, 2]));
        assert!(explorer.apply_image(
            "/assets/logo.png",
            request,
            RepoImageOutcome::Ready { image, bytes: 78 },
        ));
        assert!(!explorer.image_loading);
        assert_eq!(
            explorer.image("/assets/logo.png").map(|image| image.bytes),
            Some(78)
        );
        assert!(
            explorer.begin_image("/assets/logo.png").is_none(),
            "a cached image starts no new read"
        );

        explorer.selected = Some("/assets/other.png".into());
        let next = explorer
            .begin_image("/assets/other.png")
            .expect("next request");
        assert_ne!(next, request);
        assert!(
            !explorer.apply_image(
                "/assets/logo.png",
                request,
                RepoImageOutcome::Ready {
                    image: cache.load(crate::fixtures::fixture_image_bytes(
                        crate::fixtures::FIXTURE_IMAGE_TINY_B64
                    )),
                    bytes: 78,
                },
            ),
            "a reply for the previous selection is dropped"
        );
        assert!(explorer.image.is_none());
        assert!(explorer.image_loading);
    }

    #[test]
    fn image_state_clears_on_refresh_and_text_selection() {
        let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.selected = Some("/assets/logo.png".into());
        let request = explorer.begin_image("/assets/logo.png").expect("request");
        explorer.apply_image(
            "/assets/logo.png",
            request,
            RepoImageOutcome::Ready {
                image: cache.load(crate::fixtures::fixture_image_bytes(
                    crate::fixtures::FIXTURE_IMAGE_TINY_B64,
                )),
                bytes: 78,
            },
        );
        assert!(explorer.image.is_some());
        explorer.clear_image();
        assert!(explorer.image.is_none());
        assert!(explorer.image_error.is_none());
        assert!(
            explorer.begin_image("/assets/logo.png").is_some(),
            "clearing invalidates the cached image"
        );

        explorer.refresh();
        assert!(explorer.image.is_none());
        assert!(!explorer.image_loading);
        assert!(explorer.image_requested_path.is_none());
    }

    #[test]
    fn normalizes_paths_and_parents() {
        assert_eq!(normalize_item_path(""), "/");
        assert_eq!(normalize_item_path("/"), "/");
        assert_eq!(normalize_item_path("src/main.rs"), "/src/main.rs");
        assert_eq!(normalize_item_path("/src/main.rs/"), "/src/main.rs");
        assert_eq!(parent_path("/src/main.rs"), "/src");
        assert_eq!(parent_path("/main.rs"), "/");
        assert_eq!(parent_path("/"), "/");
        assert_eq!(item_name("/src/main.rs"), "main.rs");
    }

    #[test]
    fn visible_tree_follows_expansion_and_order() {
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries: vec![
                    entry("/src", true),
                    entry("/README.md", false),
                    entry("/docs", true),
                ],
                truncated: false,
            },
        );
        explorer.apply_tree_page(
            "/src",
            RepoTreePage {
                entries: vec![entry("/src/main.rs", false)],
                truncated: false,
            },
        );
        explorer.expanded.insert("/src".into());

        let tree = explorer.visible_rows();
        let paths: Vec<&str> = tree.rows.iter().map(|row| row.path.as_str()).collect();
        assert_eq!(paths, ["/src", "/src/main.rs", "/README.md", "/docs"]);
        assert!(tree.rows.iter().all(ExplorerRow::selectable));
    }

    #[test]
    fn visible_tree_search_filters_and_keeps_parents() {
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries: vec![
                    entry("/src", true),
                    entry("/README.md", false),
                    entry("/docs", true),
                ],
                truncated: false,
            },
        );
        explorer.apply_tree_page(
            "/src",
            RepoTreePage {
                entries: vec![entry("/src/main.rs", false), entry("/src/lib.rs", false)],
                truncated: false,
            },
        );
        explorer.apply_tree_page(
            "/docs",
            RepoTreePage {
                entries: vec![entry("/docs/guide.md", false)],
                truncated: false,
            },
        );

        let tree = explorer.visible_rows_matching("main");
        let paths: Vec<&str> = tree.rows.iter().map(|row| row.path.as_str()).collect();
        assert_eq!(paths, ["/src", "/src/main.rs"]);
        assert!(tree.rows[0].expanded);

        let tree = explorer.visible_rows_matching("guide");
        let paths: Vec<&str> = tree.rows.iter().map(|row| row.path.as_str()).collect();
        assert_eq!(paths, ["/docs", "/docs/guide.md"]);

        assert!(explorer.visible_rows_matching("missing").rows.is_empty());
    }

    #[test]
    fn visible_tree_shows_a_loading_child_and_caps_rows() {
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries: vec![entry("/src", true)],
                truncated: false,
            },
        );
        explorer.expanded.insert("/src".into());
        explorer.dirs.insert(
            "/src".into(),
            RepoTreeDir {
                loading: true,
                ..RepoTreeDir::default()
            },
        );
        let tree = explorer.visible_rows();
        assert_eq!(tree.rows.len(), 2);
        assert_eq!(tree.rows[1].status, ExplorerRowStatus::Loading);
        assert!(!tree.rows[1].selectable());

        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries: vec![entry("/a", true), entry("/b", true)],
                truncated: false,
            },
        );
        explorer.expanded = ["/a", "/b"].into_iter().map(str::to_string).collect();
        for dir in ["/a", "/b"] {
            let entries: Vec<RepoTreeEntry> = (0..MAX_TREE_ENTRIES_PER_DIR)
                .map(|i| entry(&format!("{dir}/file-{i}.rs"), false))
                .collect();
            explorer.apply_tree_page(
                dir,
                RepoTreePage {
                    entries,
                    truncated: false,
                },
            );
        }
        let tree = explorer.visible_rows();
        assert_eq!(tree.rows.len(), MAX_VISIBLE_ROWS);
        assert!(tree.truncated);
    }

    #[test]
    fn tree_and_file_caps_are_enforced() {
        let mut explorer = RepoExplorerState::new(None);
        let entries: Vec<RepoTreeEntry> = (0..MAX_TREE_ENTRIES_PER_DIR + 10)
            .map(|i| entry(&format!("/file-{i}.rs"), false))
            .collect();
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries,
                truncated: false,
            },
        );
        assert_eq!(
            explorer.dirs.get("/").expect("root").entries.len(),
            MAX_TREE_ENTRIES_PER_DIR.min(MAX_TREE_ENTRIES)
        );
        assert!(explorer.dirs.get("/").expect("root").truncated);

        explorer.apply_file_result("/src/main.rs", Ok(FileContent::binary()));
        assert!(
            explorer
                .content("/src/main.rs")
                .is_some_and(|file| file.binary)
        );
        assert!(!explorer.is_loading_file("/src/main.rs"));
    }

    #[test]
    fn file_cache_is_bounded_and_keeps_the_selected_file() {
        let mut explorer = RepoExplorerState::new(None);
        explorer.selected = Some("/keep.rs".into());
        explorer.apply_file_result("/keep.rs", Ok(FileContent::text("keep me")));
        for index in 0..MAX_CACHED_FILE_CONTENTS + 10 {
            let path = format!("/file-{index}.rs");
            explorer.apply_file_result(&path, Ok(FileContent::text(format!("file {index}"))));
            assert!(explorer.files.len() <= MAX_CACHED_FILE_CONTENTS);
        }
        assert!(explorer.content("/keep.rs").is_some());
    }

    #[test]
    fn set_reference_clears_selection_and_cached_content() {
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.selected = Some("/src/main.rs".into());
        explorer.expanded.insert("/src".into());
        explorer.apply_file_result("/src/main.rs", Ok(FileContent::text("fn main() {}")));
        let generation = explorer.generation;

        explorer.set_reference(Some(RepoRef::new(RepoRefKind::Tag, "v1.0.0")));
        assert_eq!(explorer.generation, generation.wrapping_add(1));
        assert_eq!(
            explorer.reference,
            Some(RepoRef::new(RepoRefKind::Tag, "v1.0.0"))
        );
        assert!(explorer.selected.is_none());
        assert!(explorer.expanded.is_empty());
        assert!(explorer.files.is_empty());
    }

    #[test]
    fn switch_reference_keeps_selection_and_expansion_but_drops_stale_caches() {
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries: vec![entry("/src", true), entry("/README.md", false)],
                truncated: false,
            },
        );
        explorer.apply_tree_page(
            "/src",
            RepoTreePage {
                entries: vec![entry("/src/main.rs", false)],
                truncated: false,
            },
        );
        explorer.expanded.insert("/src".into());
        explorer.selected = Some("/src/main.rs".into());
        explorer.selected_is_folder = false;
        explorer.apply_file_result("/src/main.rs", Ok(FileContent::text("fn main() {}")));
        explorer.find.open = true;
        explorer.find.query = TextEdit::new("main");
        explorer.search = TextEdit::new("main");
        explorer.begin_search("main", search_target());
        let generation = explorer.generation;
        let image_request = explorer.image_request;

        explorer.switch_reference(Some(RepoRef::new(RepoRefKind::Tag, "v2.0.0")));
        assert_eq!(explorer.generation, generation.wrapping_add(1));
        assert_eq!(
            explorer.reference,
            Some(RepoRef::new(RepoRefKind::Tag, "v2.0.0"))
        );
        assert_eq!(explorer.selected.as_deref(), Some("/src/main.rs"));
        assert!(!explorer.selected_is_folder);
        assert!(explorer.expanded.contains("/src"));
        assert!(explorer.dirs.is_empty());
        assert!(explorer.files.is_empty());
        assert!(explorer.file_order.is_empty());
        assert!(explorer.file_errors.is_empty());
        assert!(explorer.search.text.is_empty());
        assert!(!explorer.search_is_current());
        assert!(!explorer.find.open);
        assert!(explorer.image_request > image_request);

        explorer.selected = Some("/src".into());
        explorer.selected_is_folder = true;
        explorer.switch_reference(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        assert_eq!(explorer.selected.as_deref(), Some("/src"));
        assert!(explorer.selected_is_folder);
    }

    #[test]
    fn preview_slice_stops_at_the_line_cap() {
        let text = "a\n".repeat(MAX_PREVIEW_LINES + 3);
        let (preview, truncated) = preview_slice(&text);
        assert!(truncated);
        assert_eq!(preview.lines().count(), MAX_PREVIEW_LINES);

        let small = "a\nb\n";
        assert_eq!(preview_slice(small), (small, false));
    }

    fn search_target() -> RepoSearchTarget {
        RepoSearchTarget {
            repo_key: "org|project|repo".into(),
            org_url: "https://dev.azure.com/org".into(),
            project: "Platform".into(),
            repository: "Catalog".into(),
        }
    }

    #[test]
    fn search_finds_files_in_collapsed_folders_without_expanding_them() {
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries: vec![entry("/src", true), entry("/README.md", false)],
                truncated: false,
            },
        );
        explorer.apply_tree_page(
            "/src",
            RepoTreePage {
                entries: vec![entry("/src/main.rs", false)],
                truncated: false,
            },
        );
        assert!(!explorer.is_expanded("/src"));

        let tree = explorer.visible_rows_matching("main");
        let paths: Vec<&str> = tree.rows.iter().map(|row| row.path.as_str()).collect();
        assert_eq!(paths, ["/src", "/src/main.rs"]);
        assert!(
            tree.rows[0].expanded,
            "the result tree shows the path under its folder"
        );
        assert!(
            !explorer.is_expanded("/src"),
            "search results must not force-expand the normal tree"
        );

        let normal = explorer.visible_rows();
        let paths: Vec<&str> = normal.rows.iter().map(|row| row.path.as_str()).collect();
        assert_eq!(paths, ["/src", "/README.md"]);
    }

    #[test]
    fn search_walk_requests_unopened_folders_progressively() {
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries: vec![
                    entry("/a", true),
                    entry("/b", true),
                    entry("/README.md", false),
                ],
                truncated: false,
            },
        );
        explorer.apply_tree_page(
            "/a",
            RepoTreePage {
                entries: vec![entry("/a/file.rs", false)],
                truncated: false,
            },
        );

        assert!(explorer.begin_search("widget", search_target()));
        assert!(explorer.search_is_searching());
        let first = explorer.take_search_requests(MAX_SEARCH_IN_FLIGHT);
        assert_eq!(first, ["/b"], "only the unopened folder is requested");
        assert_eq!(explorer.search_requests(), 1);
        assert!(explorer.search_plan.pending.contains("/b"));
        assert!(explorer.visible_rows_matching("widget").rows.is_empty());

        explorer.apply_tree_page(
            "/b",
            RepoTreePage {
                entries: vec![entry("/b/widget.rs", false)],
                truncated: false,
            },
        );
        explorer.finish_search_request("/b");
        assert!(
            !explorer.search_is_searching(),
            "the walk finishes when the queue and pending set are empty"
        );
        assert!(!explorer.search_plan.capped);

        let tree = explorer.visible_rows_matching("widget");
        let paths: Vec<&str> = tree.rows.iter().map(|row| row.path.as_str()).collect();
        assert_eq!(paths, ["/b", "/b/widget.rs"]);
        assert!(!explorer.is_expanded("/b"));
    }

    #[test]
    fn changing_the_query_discards_the_old_walk() {
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries: vec![entry("/b", true)],
                truncated: false,
            },
        );
        assert!(explorer.begin_search("one", search_target()));
        let first = explorer.take_search_requests(MAX_SEARCH_IN_FLIGHT);
        assert_eq!(first, ["/b"]);
        assert_eq!(explorer.search_plan.pending.len(), 1);

        assert!(explorer.begin_search("two", search_target()));
        assert_eq!(explorer.search_plan.query, "two");
        assert_eq!(explorer.search_requests(), 0);
        assert!(explorer.search_plan.pending.is_empty());

        // A late reply for the old query still fills the cache, but it cannot resume the old
        // plan; the new query walks what is now loaded.
        explorer.apply_tree_page(
            "/b",
            RepoTreePage {
                entries: vec![entry("/b/sub", true), entry("/b/two.rs", false)],
                truncated: false,
            },
        );
        explorer.finish_search_request("/b");
        let next = explorer.take_search_requests(MAX_SEARCH_IN_FLIGHT);
        assert_eq!(next, ["/b/sub"]);
        assert_eq!(explorer.search_requests(), 1);
    }

    #[test]
    fn search_request_budget_caps_the_walk() {
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        let entries: Vec<RepoTreeEntry> = (0..MAX_SEARCH_REQUESTS + 5)
            .map(|index| entry(&format!("/folder-{index:03}"), true))
            .collect();
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries,
                truncated: false,
            },
        );
        explorer.begin_search("needle", search_target());

        let mut guard = 0;
        while explorer.search_is_searching() {
            guard += 1;
            assert!(guard < 10_000, "the walk must terminate");
            let requests = explorer.take_search_requests(MAX_SEARCH_IN_FLIGHT);
            for dir in requests {
                explorer.apply_tree_page(
                    &dir,
                    RepoTreePage {
                        entries: vec![],
                        truncated: false,
                    },
                );
                explorer.finish_search_request(&dir);
            }
        }
        assert!(explorer.search_capped());
        assert_eq!(explorer.search_requests(), MAX_SEARCH_REQUESTS);
        assert!(explorer.search_plan.done);
        assert!(
            explorer.search_plan.seen.len() > MAX_SEARCH_REQUESTS,
            "queued folders may remain unvisited when the budget stops the walk"
        );
    }

    #[test]
    fn search_stops_when_the_tree_entry_budget_is_reached() {
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.tree_entries = MAX_TREE_ENTRIES;
        explorer.begin_search("needle", search_target());
        assert!(
            explorer
                .take_search_requests(MAX_SEARCH_IN_FLIGHT)
                .is_empty()
        );
        assert!(explorer.search_capped());
        assert!(explorer.search_plan.done);
    }

    #[test]
    fn row_building_never_starts_or_changes_the_search_walk() {
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries: vec![entry("/src", true), entry("/README.md", false)],
                truncated: false,
            },
        );
        explorer.apply_tree_page(
            "/src",
            RepoTreePage {
                entries: vec![entry("/src/main.rs", false)],
                truncated: false,
            },
        );
        let expanded = explorer.expanded.clone();
        let dirs = explorer.dirs.len();

        for _ in 0..3 {
            let tree = explorer.visible_rows_matching("main");
            assert_eq!(tree.rows.len(), 2);
            let _ = explorer.visible_rows();
        }
        assert_eq!(explorer.dirs.len(), dirs);
        assert_eq!(explorer.expanded, expanded);
        assert_eq!(explorer.search_plan.requests, 0);
        assert!(explorer.search_plan.queue.is_empty());
        assert!(explorer.search_plan.pending.is_empty());
        assert!(!explorer.search_is_current());
    }
    fn commit(id: &str) -> RepoCommit {
        RepoCommit {
            id: id.into(),
            message: format!("Commit {id}\n\nBody of {id}"),
            author_name: "Mara".into(),
            authored: "2026-01-02T03:04:05Z".into(),
            ..RepoCommit::default()
        }
    }

    #[test]
    fn commit_pages_dedupe_and_cap() {
        let mut state = RepoCommitsState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        let request = state.begin_load(0).expect("first page");
        let page: Vec<RepoCommit> = (0..COMMITS_PAGE_SIZE)
            .map(|index| commit(&format!("c{index:03}")))
            .collect();
        assert!(state.apply_page(request, 0, Ok(page)));
        assert_eq!(state.commits.len(), COMMITS_PAGE_SIZE);
        assert_eq!(state.next_skip, COMMITS_PAGE_SIZE);
        assert!(!state.exhausted);
        assert!(state.loaded);

        let request = state.begin_load(COMMITS_PAGE_SIZE).expect("second page");
        let page = vec![commit("c000"), commit("c050"), commit("c051")];
        assert!(state.apply_page(request, COMMITS_PAGE_SIZE, Ok(page)));
        assert_eq!(
            state.commits.len(),
            COMMITS_PAGE_SIZE + 2,
            "duplicates are dropped"
        );
        assert_eq!(state.next_skip, COMMITS_PAGE_SIZE + 3);
        assert!(state.exhausted, "a short page ends the history");
    }

    #[test]
    fn commit_replies_from_stale_generations_or_offsets_are_ignored() {
        let mut state = RepoCommitsState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        let request = state.begin_load(0).expect("page");
        assert!(!state.apply_page(request, COMMITS_PAGE_SIZE, Ok(vec![commit("x")])));
        assert!(state.commits.is_empty());
        assert!(!state.apply_page(request.wrapping_add(1), 0, Ok(vec![commit("y")])));
        assert!(state.commits.is_empty(), "stale generations never land");

        state.apply_page(request, 0, Ok(vec![commit("a")]));
        let old = state.request;
        state.set_reference(Some(RepoRef::new(RepoRefKind::Tag, "v1.0.0")));
        assert!(state.commits.is_empty());
        assert!(state.detail.is_none());
        assert!(!state.apply_page(old, 0, Ok(vec![commit("stale")])));
        assert!(state.commits.is_empty());
    }

    #[test]
    fn commit_state_switch_ref_clears_list_and_detail_but_keeps_path() {
        let mut state = RepoCommitsState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        state.set_path_filter(Some("/src/main.rs"));
        let request = state.begin_load(0).expect("page");
        state.apply_page(request, 0, Ok(vec![commit("a")]));
        state.select("a");
        state.begin_detail("a");
        state.set_reference(Some(RepoRef::new(RepoRefKind::Tag, "v2")));
        assert_eq!(state.path_filter.as_deref(), Some("/src/main.rs"));
        assert!(state.commits.is_empty());
        assert!(state.selected.is_none());
        assert!(state.detail.is_none());
        assert!(!state.picker_open);

        state.set_path_filter(None);
        assert!(state.path_filter.is_none());
    }

    #[test]
    fn commit_detail_and_file_replies_stay_with_their_generation() {
        let mut state = RepoCommitsState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        let request = state.begin_detail("abc").expect("detail");
        assert!(state.apply_detail("abc", request, Ok((commit("abc"), vec![], false))));
        assert!(state.detail.as_ref().is_some_and(|detail| detail.loaded));
        assert!(!state.apply_detail("other", request, Ok((commit("other"), vec![], false))));
        assert!(
            state.begin_detail("abc").is_none(),
            "a loaded detail is reused"
        );

        let (detail_request, file_request) = state
            .begin_file_diff("abc", "/src/main.rs")
            .expect("file diff");
        let stale_detail = detail_request.wrapping_add(1);
        let stale_file = file_request.wrapping_add(1);
        let diff = crate::diff::FileDiff {
            path: "src/main.rs".into(),
            change_type: "edit".into(),
            ..Default::default()
        };
        assert!(!state.apply_file_diff(
            "abc",
            stale_detail,
            file_request,
            "/src/main.rs",
            Ok(diff.clone())
        ));
        assert!(!state.apply_file_diff(
            "abc",
            detail_request,
            stale_file,
            "/src/main.rs",
            Ok(diff.clone())
        ));
        assert!(state.apply_file_diff(
            "abc",
            detail_request,
            file_request,
            "/src/main.rs",
            Ok(diff)
        ));
        assert_eq!(
            state
                .detail
                .as_ref()
                .and_then(|detail| detail.diff("/src/main.rs"))
                .map(|diff| diff.path.as_str()),
            Some("src/main.rs")
        );
        assert!(
            state.begin_file_diff("abc", "/src/main.rs").is_none(),
            "a cached diff is reused"
        );
    }

    #[test]
    fn commit_detail_omits_folder_changes() {
        let mut state = RepoCommitsState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        let request = state.begin_detail("abc").expect("detail");
        assert!(state.apply_detail(
            "abc",
            request,
            Ok((
                commit("abc"),
                vec![
                    RepoCommitChange {
                        path: "/src".into(),
                        change_type: "edit".into(),
                        is_folder: true,
                        ..RepoCommitChange::default()
                    },
                    RepoCommitChange {
                        path: "/src/nested".into(),
                        change_type: "rename".into(),
                        original_path: Some("/src/old/nested".into()),
                        is_folder: true,
                    },
                    RepoCommitChange {
                        path: "/src/nested/lib.rs".into(),
                        change_type: "rename".into(),
                        original_path: Some("/src/lib.rs".into()),
                        is_folder: false,
                    },
                ],
                false,
            )),
        ));
        let detail = state.detail.as_ref().expect("detail");
        assert_eq!(detail.changes.len(), 1);
        assert_eq!(detail.changes[0].path, "/src/nested/lib.rs");
        assert!(!detail.changes[0].is_folder);
        assert!(detail.change("/src").is_none());
        assert!(detail.change("/src/nested").is_none());
        assert!(detail.change("/src/nested/lib.rs").is_some());
    }

    #[test]
    fn commit_file_diff_retries_ignore_stale_replies_and_selection_changes() {
        let mut state = RepoCommitsState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        let request = state.begin_detail("abc").expect("detail");
        state.apply_detail(
            "abc",
            request,
            Ok((
                commit("abc"),
                vec![
                    RepoCommitChange {
                        path: "/src/a.rs".into(),
                        change_type: "edit".into(),
                        ..RepoCommitChange::default()
                    },
                    RepoCommitChange {
                        path: "/src/b.rs".into(),
                        change_type: "edit".into(),
                        ..RepoCommitChange::default()
                    },
                ],
                false,
            )),
        );

        let (detail_request, first) = state.begin_file_diff("abc", "/src/a.rs").expect("a");
        assert_eq!(
            state.begin_file_diff("abc", "/src/a.rs"),
            None,
            "the same in-flight file is not requested twice"
        );
        // Select another file before the first reply arrives.
        let (_, second) = state.begin_file_diff("abc", "/src/b.rs").expect("b");
        assert_eq!(first, 1);
        assert_eq!(second, 2);
        let diff = |path: &str| crate::diff::FileDiff {
            path: path.into(),
            change_type: "edit".into(),
            ..Default::default()
        };
        assert!(
            !state.apply_file_diff(
                "abc",
                detail_request,
                first,
                "/src/a.rs",
                Ok(diff("src/a.rs"))
            ),
            "a reply for a file that is no longer selected is dropped"
        );
        assert!(state.detail.as_ref().is_some_and(
            |detail| detail.diff("/src/a.rs").is_none() && !detail.is_loading_file("/src/a.rs")
        ));
        assert!(state.apply_file_diff(
            "abc",
            detail_request,
            second,
            "/src/b.rs",
            Err("Azure DevOps returned 503".into())
        ));
        assert!(state.detail.as_ref().is_some_and(
            |detail| detail.file_error("/src/b.rs") == Some("Azure DevOps returned 503")
        ));
        // A failed retry gets a fresh id; the failed attempt's late reply cannot overwrite it.
        let (_, retried) = state.begin_file_diff("abc", "/src/b.rs").expect("retry");
        assert!(retried > second);
        assert!(!state.apply_file_diff(
            "abc",
            detail_request,
            second,
            "/src/b.rs",
            Err("stale failure".into())
        ));
        assert!(
            state
                .detail
                .as_ref()
                .is_some_and(|detail| detail.file_error("/src/b.rs").is_none()
                    && detail.is_loading_file("/src/b.rs"))
        );
        assert!(state.apply_file_diff(
            "abc",
            detail_request,
            retried,
            "/src/b.rs",
            Ok(diff("src/b.rs"))
        ));
        assert!(
            state
                .detail
                .as_ref()
                .is_some_and(|detail| detail.file_error("/src/b.rs").is_none()
                    && detail.diff("/src/b.rs").is_some())
        );
    }

    #[test]
    fn root_and_rename_commit_changes_use_the_expected_diff_shape() {
        let rename = RepoCommitChange {
            path: "/src/new.rs".into(),
            original_path: Some("/src/old.rs".into()),
            change_type: "rename".into(),
            is_folder: false,
        };
        let diff = rename.diff_change(true);
        assert_eq!(diff.old_path(), Some("src/old.rs"));
        assert_eq!(diff.change_label(), "Renamed");
        assert!(diff.split_available());

        let root = RepoCommitChange {
            path: "/src/new.rs".into(),
            original_path: Some("/src/old.rs".into()),
            change_type: "edit".into(),
            is_folder: false,
        };
        let diff = root.diff_change(false);
        assert_eq!(diff.change_label(), "Added");
        assert_eq!(diff.old_path(), None);
        assert!(!diff.split_available());
        assert_eq!(root.diff_label(false), "Added");
        assert_eq!(root.diff_label(true), "Edited");
    }

    #[test]
    fn commit_file_diff_cache_keeps_the_selected_diff_and_bounds_others() {
        let mut detail = RepoCommitDetailState::default();
        let path = |index: usize| format!("/src/{index}.rs");
        let diff = |index: usize| crate::diff::FileDiff {
            path: format!("src/{index}.rs"),
            change_type: "edit".into(),
            ..Default::default()
        };
        for index in 0..MAX_COMMIT_FILE_CACHE + 2 {
            detail.apply_diff_result(&path(index), Ok(diff(index)));
        }
        assert_eq!(detail.diffs.len(), MAX_COMMIT_FILE_CACHE);
        assert!(detail.diff(&path(MAX_COMMIT_FILE_CACHE + 1)).is_some());
    }

    #[test]
    fn commit_filter_and_cursor_are_local() {
        let mut state = RepoCommitsState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        let request = state.begin_load(0).expect("page");
        state.apply_page(
            request,
            0,
            Ok(vec![commit("aaa1"), commit("bbb2"), commit("ccc3")]),
        );
        assert!(state.move_selection(1));
        assert_eq!(state.selected.as_deref(), Some("aaa1"));
        assert!(state.move_selection(1));
        assert_eq!(state.selected.as_deref(), Some("bbb2"));
        assert!(state.move_selection(5));
        assert_eq!(state.selected.as_deref(), Some("ccc3"));
        assert!(state.move_selection(-5));
        assert_eq!(state.selected.as_deref(), Some("aaa1"));

        state.filter = TextEdit::new("Commit bbb2");
        let visible: Vec<&str> = state
            .visible_commits()
            .iter()
            .map(|commit| commit.id.as_str())
            .collect();
        assert_eq!(visible, ["bbb2"]);
    }

    #[test]
    fn branch_stats_requests_are_batched_bounded_and_failure_tolerant() {
        let mut state = RepoBranchesState::default();
        state.apply_branches((0..30).map(|index| format!("branch-{index:02}")).collect());
        assert_eq!(state.stats_target, BRANCH_STATS_BATCH);

        let first = state.take_stats_requests(MAX_BRANCH_STATS_IN_FLIGHT);
        assert_eq!(first.len(), MAX_BRANCH_STATS_IN_FLIGHT);
        let more = state.take_stats_requests(100);
        assert_eq!(more.len(), BRANCH_STATS_BATCH - MAX_BRANCH_STATS_IN_FLIGHT);
        assert!(state.take_stats_requests(100).is_empty());
        assert_eq!(state.stats_cursor, BRANCH_STATS_BATCH);

        state.request_more_stats();
        assert_eq!(state.stats_target, BRANCH_STATS_BATCH * 2);
        assert_eq!(
            state.take_stats_requests(MAX_BRANCH_STATS_IN_FLIGHT).len(),
            MAX_BRANCH_STATS_IN_FLIGHT
        );

        for name in first {
            assert!(state.apply_stats(
                &name,
                Ok(BranchStats {
                    name: name.clone(),
                    ahead: 2,
                    behind: 1,
                    is_base_version: name == "branch-00",
                    ..BranchStats::default()
                })
            ));
        }
        assert_eq!(state.stats.len(), MAX_BRANCH_STATS_IN_FLIGHT);
        assert_eq!(state.filtered_branches().len(), 30);

        // One failing branch still browses, copies and opens.
        let failed = "branch-29";
        state.stats_target = state.branches.len();
        while state.stats_cursor < state.branches.len() {
            for name in state.take_stats_requests(MAX_BRANCH_STATS_IN_FLIGHT) {
                if name == failed {
                    assert!(state.apply_stats(&name, Err("HTTP 404".into())));
                } else if !state.stats.contains_key(&name) {
                    assert!(state.apply_stats(
                        &name,
                        Ok(BranchStats {
                            name: name.clone(),
                            ..BranchStats::default()
                        })
                    ));
                }
            }
        }
        assert!(state.stats_failed.contains(failed));
        assert!(!state.stats_unavailable);
        assert_eq!(state.filtered_branches().len(), 30);
    }

    #[test]
    fn branch_list_orders_protected_first_with_filters_and_stats_aligned() {
        let raw: Vec<String> = ["alpha", "release/1.0", "main", "zeta", "feature/x"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let protected: HashSet<String> = ["main", "release/1.0"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let mut state = RepoBranchesState::default();
        state.apply_branches(raw.clone());
        state.apply_protection(protected.clone(), true, "main");
        let ordered: Vec<&str> = state
            .filtered_branches()
            .into_iter()
            .map(String::as_str)
            .collect();
        assert_eq!(
            ordered,
            ["main", "release/1.0", "alpha", "feature/x", "zeta"],
            "protected branches lead, default first, each group alphabetical"
        );
        assert!(state.is_protected("main"));
        assert!(state.is_protected(" release/1.0 "));
        assert!(!state.is_protected("alpha"));

        state.search = TextEdit::new("e");
        let filtered: Vec<&str> = state
            .filtered_branches()
            .into_iter()
            .map(String::as_str)
            .collect();
        assert_eq!(
            filtered,
            ["release/1.0", "feature/x", "zeta"],
            "search keeps the protected-first order"
        );
        state.search = TextEdit::new("release");
        assert_eq!(state.filtered_branches(), ["release/1.0"]);
        state.search = TextEdit::default();

        let requests = state.take_stats_requests(2);
        assert_eq!(
            requests,
            ["main", "release/1.0"],
            "the first stats batch follows the visible protected-first order"
        );

        let mut unknown = RepoBranchesState::default();
        unknown.apply_branches(raw.clone());
        unknown.apply_protection(protected.clone(), false, "main");
        let kept: Vec<&str> = unknown
            .filtered_branches()
            .into_iter()
            .map(String::as_str)
            .collect();
        assert_eq!(
            kept,
            ["alpha", "release/1.0", "main", "zeta", "feature/x"],
            "unknown protection keeps the cached order"
        );
        assert!(!unknown.is_protected("main"));

        let mut late = RepoBranchesState::default();
        late.apply_branches(raw);
        assert_eq!(late.take_stats_requests(1), ["alpha"]);
        late.apply_protection(protected, true, "main");
        assert_eq!(late.stats_cursor, 0, "reordering restarts the stats cursor");
        assert_eq!(late.take_stats_requests(1), ["main"]);
        assert!(!late.filtered_branches().is_empty());
    }

    #[test]
    fn a_fully_failed_stats_batch_marks_ahead_behind_unavailable() {
        let mut state = RepoBranchesState::default();
        state.apply_branches(vec!["main".into(), "release/2.4".into()]);
        let requests = state.take_stats_requests(MAX_BRANCH_STATS_IN_FLIGHT);
        assert_eq!(requests, ["main", "release/2.4"]);
        for name in requests {
            assert!(state.apply_stats(&name, Err("HTTP 404".into())));
        }
        assert!(state.stats_unavailable);
        assert!(
            state
                .take_stats_requests(MAX_BRANCH_STATS_IN_FLIGHT)
                .is_empty()
        );
        assert_eq!(state.filtered_branches().len(), 2);

        state.reset();
        assert!(!state.stats_unavailable);
        assert!(state.stats.is_empty());
        assert!(state.stats_failed.is_empty());
        assert_eq!(state.stats_cursor, 0);
    }

    fn code_match(path: &str, matches: usize) -> RepoCodeMatch {
        RepoCodeMatch {
            path: path.into(),
            name: item_name(path).to_string(),
            project: "Platform".into(),
            repository: "Catalog".into(),
            branch: "main".into(),
            matches,
        }
    }

    fn code_page(matches: Vec<RepoCodeMatch>, total: usize) -> RepoCodeSearchPage {
        RepoCodeSearchPage {
            matches,
            total,
            info: None,
            local: false,
            unavailable_message: None,
        }
    }

    #[test]
    fn code_search_mode_arms_a_debounce_only_for_a_usable_query() {
        let mut state = RepoCodeSearchState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        assert_eq!(state.mode, RepoCodeSearchMode::Files);

        state.query = TextEdit::new("a");
        state.query_changed(10.0);
        assert!(state.due.is_none());
        assert!(state.ready_query().is_none());
        assert!(
            state.begin_load(0).is_none(),
            "one character never reaches the service"
        );

        state.query = TextEdit::new("  he ");
        state.query_changed(20.0);
        assert_eq!(state.due, Some(20.0 + CODE_SEARCH_DEBOUNCE_SECS));
        assert_eq!(state.ready_query().as_deref(), Some("he"));

        state.set_mode(RepoCodeSearchMode::Code);
        assert_eq!(state.mode, RepoCodeSearchMode::Code);
        state.cancel_pending();
        assert!(state.due.is_none());
    }

    #[test]
    fn code_search_pages_dedupe_and_cap() {
        let mut state = RepoCodeSearchState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        state.query = TextEdit::new("health");
        state.query_changed(0.0);

        let request = state.begin_load(0).expect("first page");
        assert_eq!(state.active_query, "health");
        assert!(state.loading);
        let first: Vec<RepoCodeMatch> = (0..CODE_SEARCH_PAGE_SIZE)
            .map(|index| code_match(&format!("/src/file-{index:03}.rs"), 1))
            .collect();
        assert!(state.apply_page(request, 0, code_page(first, 120)));
        assert_eq!(state.results.len(), CODE_SEARCH_PAGE_SIZE);
        assert_eq!(state.next_skip, CODE_SEARCH_PAGE_SIZE);
        assert_eq!(state.total, 120);
        assert!(!state.exhausted);
        assert!(state.loaded);
        assert!(!state.loading);

        let request = state
            .begin_load(CODE_SEARCH_PAGE_SIZE)
            .expect("second page");
        assert!(state.apply_page(
            request,
            CODE_SEARCH_PAGE_SIZE,
            code_page(
                vec![
                    code_match("/src/file-000.rs", 9),
                    code_match("/src/new.rs", 2),
                ],
                120
            )
        ));
        assert_eq!(
            state.results.len(),
            CODE_SEARCH_PAGE_SIZE + 1,
            "a path already in the list is not added twice"
        );
        assert_eq!(
            state.next_skip,
            CODE_SEARCH_PAGE_SIZE + 2,
            "the service offset advances by the returned rows"
        );
        assert!(state.exhausted, "a short page ends the list");

        // Pages continue until the hard cap, then the list stops loading more.
        let mut state = RepoCodeSearchState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        state.query = TextEdit::new("health");
        state.query_changed(0.0);
        let mut offset = 0;
        while let Some(request) = state.begin_load(offset) {
            let page: Vec<RepoCodeMatch> = (0..CODE_SEARCH_PAGE_SIZE)
                .map(|index| code_match(&format!("/src/{offset}-{index:03}.rs"), 1))
                .collect();
            assert!(state.apply_page(request, offset, code_page(page, 1_000)));
            offset += CODE_SEARCH_PAGE_SIZE;
            if offset > 10_000 {
                panic!("the page loop must stop at the result cap");
            }
        }
        assert_eq!(state.results.len(), MAX_CODE_SEARCH_RESULTS);
        assert!(state.exhausted);
        assert!(!state.can_load_more());
    }

    #[test]
    fn stale_code_search_replies_are_ignored() {
        let mut state = RepoCodeSearchState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        state.query = TextEdit::new("health");
        state.query_changed(0.0);
        let request = state.begin_load(0).expect("page");
        assert!(
            !state.apply_page(
                request,
                CODE_SEARCH_PAGE_SIZE,
                code_page(vec![code_match("/src/skip.rs", 1)], 1)
            ),
            "a reply for another offset is dropped"
        );
        assert!(state.results.is_empty());

        state.query = TextEdit::new("healthy");
        state.query_changed(1.0);
        assert!(
            !state.apply_page(request, 0, code_page(vec![code_match("/src/old.rs", 1)], 1)),
            "a reply for the previous query is dropped"
        );
        assert!(state.results.is_empty());

        state.query = TextEdit::new("health");
        state.query_changed(2.0);
        let request = state.begin_load(0).expect("page");
        state.set_reference(Some(RepoRef::new(RepoRefKind::Tag, "v2.0.0")));
        assert_eq!(
            state.reference,
            Some(RepoRef::new(RepoRefKind::Tag, "v2.0.0"))
        );
        assert!(
            !state.apply_page(request, 0, code_page(vec![code_match("/src/old.rs", 1)], 1)),
            "a reply for the previous ref is dropped"
        );
        assert_eq!(
            state.query.text, "health",
            "the query survives a ref switch so it can be re-run"
        );
    }

    #[test]
    fn code_search_unavailable_and_error_states_stay_actionable() {
        let mut state = RepoCodeSearchState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        state.query = TextEdit::new("health");
        state.query_changed(0.0);
        let request = state.begin_load(0).expect("page");
        assert!(state.apply_failure(
            request,
            RepoCodeSearchFailure::Unavailable("Search is off for this organization.".into())
        ));
        assert!(state.unavailable);
        assert!(state.error.is_none());
        assert!(!state.loading);

        state.clear_failure();
        assert!(!state.unavailable);
        assert!(state.unavailable_message.is_none());

        let request = state.begin_load(0).expect("retry page");
        assert!(state.apply_failure(
            request,
            RepoCodeSearchFailure::Error("Could not reach Azure DevOps.".into())
        ));
        assert!(!state.unavailable);
        assert_eq!(
            state.error.as_deref(),
            Some("Could not reach Azure DevOps.")
        );
        assert!(!state.can_load_more());

        state.query = TextEdit::new("");
        state.clear_query();
        assert!(state.results.is_empty());
        assert!(state.error.is_none());
    }

    #[test]
    fn code_match_directory_is_the_path_without_the_file_name() {
        assert_eq!(code_match("/src/api/Startup.cs", 2).directory(), "/src/api");
        assert_eq!(code_match("/README.md", 0).directory(), "/");
    }

    fn local_tree_page(entries: Vec<RepoTreeEntry>) -> RepoTreePage {
        RepoTreePage {
            entries,
            truncated: false,
        }
    }

    fn local_entry(path: &str, is_folder: bool, size: Option<u64>) -> RepoTreeEntry {
        RepoTreeEntry {
            path: path.into(),
            name: item_name(path).to_string(),
            is_folder,
            object_id: None,
            size,
        }
    }

    #[test]
    fn local_code_matching_is_case_insensitive_bounded_and_skips_binary_files() {
        assert_eq!(
            local_code_match_count("Health health HEALTH", " health "),
            3
        );
        assert_eq!(local_code_match_count("aaaa", "aa"), 2);
        assert_eq!(local_code_match_count("", "health"), 0);
        assert_eq!(local_code_match_count("health", ""), 0);

        let text =
            FileContent::text("services.AddHealthChecks();\napp.MapHealthChecks(\"/health\");\n");
        assert_eq!(
            local_code_file_hits("/src/Startup.cs", &text, "health"),
            Some(3)
        );
        assert_eq!(
            local_code_file_hits("/assets/logo.png", &text, "health"),
            None,
            "binary paths are skipped before content is inspected"
        );
        assert_eq!(
            local_code_file_hits("/src/Startup.cs", &FileContent::binary(), "health"),
            None
        );
        assert_eq!(
            local_code_file_hits("/src/Startup.cs", &FileContent::missing(), "health"),
            None
        );
        assert_eq!(
            local_code_file_hits(
                "/src/big.txt",
                &FileContent::text("x".repeat(LOCAL_CODE_SEARCH_MAX_FILE_BYTES + 1)),
                "x"
            ),
            None
        );
        let too_many_lines = "x\n".repeat(LOCAL_CODE_SEARCH_MAX_FILE_LINES + 1);
        assert_eq!(
            local_code_file_hits("/src/lines.txt", &FileContent::text(too_many_lines), "x"),
            None
        );
        assert_eq!(
            local_code_file_hits(
                "/src/binary.txt",
                &FileContent::text("a\0b health"),
                "health"
            ),
            None,
            "content bytes that look binary are skipped"
        );
    }

    #[test]
    fn local_code_search_walks_folders_and_skips_binary_missing_and_oversized_files() {
        let files = HashMap::from([
            (
                "/src/main.rs".to_string(),
                FileContent::text("fn main() {\n    health();\n}\n"),
            ),
            ("/src/missing.rs".to_string(), FileContent::missing()),
            (
                "/assets/notes.txt".to_string(),
                FileContent::text("No matches here.\n"),
            ),
            (
                "/README.md".to_string(),
                FileContent::text("# Health service\n"),
            ),
        ]);
        let mut read_paths = Vec::new();
        let page = local_code_search(
            LocalCodeSearchScope {
                project: "Platform",
                repository: "Catalog",
                branch: "main",
            },
            "health",
            0,
            || false,
            |scope| {
                Ok(match scope {
                    "/" => local_tree_page(vec![
                        local_entry("/src", true, None),
                        local_entry("/assets", true, None),
                        local_entry("/README.md", false, Some(100)),
                        local_entry("/assets/logo.png", false, Some(20)),
                        local_entry(
                            "/big.txt",
                            false,
                            Some(LOCAL_CODE_SEARCH_MAX_FILE_BYTES as u64 + 1),
                        ),
                    ]),
                    "/src" => local_tree_page(vec![
                        local_entry("/src/main.rs", false, Some(40)),
                        local_entry("/src/missing.rs", false, Some(20)),
                    ]),
                    "/assets" => {
                        local_tree_page(vec![local_entry("/assets/notes.txt", false, Some(10))])
                    }
                    other => panic!("unexpected folder {other}"),
                })
            },
            |path| {
                read_paths.push(path.to_string());
                files
                    .get(path)
                    .cloned()
                    .ok_or_else(|| "missing fixture".to_string())
            },
        )
        .expect("local page");
        assert!(page.local);
        assert_eq!(page.matches.len(), 2);
        assert_eq!(page.total, 2);
        assert_eq!(page.matches[0].path, "/README.md");
        assert_eq!(page.matches[0].matches, 1);
        assert_eq!(page.matches[0].branch, "main");
        assert_eq!(page.matches[1].path, "/src/main.rs");
        assert_eq!(page.matches[1].matches, 1);
        assert!(!read_paths.iter().any(|path| path.contains("logo.png")));
        assert!(!read_paths.iter().any(|path| path.contains("big.txt")));
        assert!(read_paths.iter().any(|path| path == "/src/missing.rs"));
        assert!(page.info.is_none());
    }

    #[test]
    fn local_code_search_caps_results_and_pages() {
        let mut read_calls = 0usize;
        let page = local_code_search(
            LocalCodeSearchScope {
                project: "Platform",
                repository: "Catalog",
                branch: "main",
            },
            "needle",
            0,
            || false,
            |scope| {
                if scope == "/" {
                    Ok(local_tree_page(
                        (0..MAX_CODE_SEARCH_RESULTS + 10)
                            .map(|index| {
                                local_entry(&format!("/f-{index:03}.txt"), false, Some(20))
                            })
                            .collect(),
                    ))
                } else {
                    panic!("only the root has files")
                }
            },
            |_path| {
                read_calls += 1;
                Ok(FileContent::text("needle here\n"))
            },
        )
        .expect("capped page");
        assert_eq!(page.total, MAX_CODE_SEARCH_RESULTS);
        assert_eq!(page.matches.len(), CODE_SEARCH_PAGE_SIZE);
        assert!(page.local);
        assert!(
            page.info
                .as_deref()
                .is_some_and(|info| info.contains("stopped")),
            "the local cap is explained once: {:?}",
            page.info
        );
        assert!(read_calls <= MAX_CODE_SEARCH_RESULTS + 1);

        let second = local_code_search(
            LocalCodeSearchScope {
                project: "Platform",
                repository: "Catalog",
                branch: "main",
            },
            "needle",
            CODE_SEARCH_PAGE_SIZE,
            || false,
            |_| {
                Ok(local_tree_page(
                    (0..MAX_CODE_SEARCH_RESULTS)
                        .map(|index| local_entry(&format!("/f-{index:03}.txt"), false, Some(20)))
                        .collect(),
                ))
            },
            |_| Ok(FileContent::text("needle here\n")),
        )
        .expect("second page");
        assert_eq!(second.matches.len(), CODE_SEARCH_PAGE_SIZE);
        assert_eq!(second.matches[0].path, "/f-050.txt");
        assert_eq!(second.total, MAX_CODE_SEARCH_RESULTS);
    }

    #[test]
    fn local_code_search_caps_folders_and_stops_when_cancelled() {
        let mut tree_calls = 0usize;
        let page = local_code_search(
            LocalCodeSearchScope {
                project: "Platform",
                repository: "Catalog",
                branch: "main",
            },
            "health",
            0,
            || false,
            |scope| {
                tree_calls += 1;
                if scope == "/" {
                    Ok(local_tree_page(
                        (0..LOCAL_CODE_SEARCH_MAX_FOLDERS + 20)
                            .map(|index| local_entry(&format!("/dir-{index:03}"), true, None))
                            .collect(),
                    ))
                } else {
                    Ok(local_tree_page(Vec::new()))
                }
            },
            |_| panic!("no files are read"),
        )
        .expect("folder capped page");
        assert!(tree_calls <= LOCAL_CODE_SEARCH_MAX_FOLDERS + 1);
        assert!(page.matches.is_empty());
        assert!(
            page.info
                .as_deref()
                .is_some_and(|info| info.contains("stopped"))
        );

        let calls = std::cell::Cell::new(0usize);
        let result = local_code_search(
            LocalCodeSearchScope {
                project: "Platform",
                repository: "Catalog",
                branch: "main",
            },
            "health",
            0,
            || calls.get() >= 2,
            |scope| {
                calls.set(calls.get() + 1);
                Ok(match scope {
                    "/" => local_tree_page(vec![
                        local_entry("/a", true, None),
                        local_entry("/b", true, None),
                    ]),
                    _ => local_tree_page(Vec::new()),
                })
            },
            |_| Ok(FileContent::text("health")),
        );
        assert!(result.unwrap_err().contains("cancelled"));
        assert_eq!(
            calls.get(),
            2,
            "the cancel flag stops the next folder before it is fetched"
        );
    }

    #[test]
    fn local_code_search_caps_checked_files_and_total_bytes() {
        let mut read_calls = 0usize;
        let page = local_code_search(
            LocalCodeSearchScope {
                project: "Platform",
                repository: "Catalog",
                branch: "main",
            },
            "health",
            0,
            || false,
            |_| {
                Ok(local_tree_page(
                    (0..LOCAL_CODE_SEARCH_MAX_FILES + 10)
                        .map(|index| local_entry(&format!("/n-{index:03}.txt"), false, Some(10)))
                        .collect(),
                ))
            },
            |_| {
                read_calls += 1;
                Ok(FileContent::text("nothing here"))
            },
        )
        .expect("file capped page");
        assert_eq!(read_calls, LOCAL_CODE_SEARCH_MAX_FILES);
        assert!(page.matches.is_empty());
        assert!(
            page.info
                .as_deref()
                .is_some_and(|info| info.contains("stopped")),
            "the file cap is explained once"
        );

        let mut byte_reads = 0usize;
        let page = local_code_search(
            LocalCodeSearchScope {
                project: "Platform",
                repository: "Catalog",
                branch: "main",
            },
            "health",
            0,
            || false,
            |_| {
                Ok(local_tree_page(
                    (0..40)
                        .map(|index| {
                            local_entry(&format!("/b-{index:02}.txt"), false, Some(250_000))
                        })
                        .collect(),
                ))
            },
            |_| {
                byte_reads += 1;
                Ok(FileContent::text("x".repeat(250_000)))
            },
        )
        .expect("byte capped page");
        assert!(
            byte_reads * 250_000 <= LOCAL_CODE_SEARCH_MAX_TOTAL_BYTES,
            "reads stop before the total byte cap is exceeded: {byte_reads}"
        );
        assert!(byte_reads < 40);
        assert!(
            page.info
                .as_deref()
                .is_some_and(|info| info.contains("stopped")),
            "the total byte cap is explained once"
        );
    }

    #[test]
    fn local_code_search_surfaces_root_failures_and_keeps_partial_child_failures() {
        let root_error = local_code_search(
            LocalCodeSearchScope {
                project: "Platform",
                repository: "Catalog",
                branch: "main",
            },
            "health",
            0,
            || false,
            |_| Err("root is offline".into()),
            |_| Ok(FileContent::text("health")),
        );
        assert_eq!(root_error.unwrap_err(), "root is offline");

        let page = local_code_search(
            LocalCodeSearchScope {
                project: "Platform",
                repository: "Catalog",
                branch: "main",
            },
            "health",
            0,
            || false,
            |scope| match scope {
                "/" => Ok(local_tree_page(vec![
                    local_entry("/broken", true, None),
                    local_entry("/main.rs", false, Some(10)),
                ])),
                "/broken" => Err("folder failed".into()),
                _ => Ok(local_tree_page(Vec::new())),
            },
            |_| Ok(FileContent::text("health()")),
        )
        .expect("partial page");
        assert_eq!(page.matches.len(), 1);
        assert_eq!(
            page.info.as_deref(),
            Some("Some files or folders could not be read.")
        );
    }

    #[test]
    fn tree_collapse_all_and_expand_loaded_never_expand_unloaded_folders() {
        let mut explorer = RepoExplorerState::new(Some(RepoRef::new(RepoRefKind::Branch, "main")));
        explorer.apply_tree_page(
            "/",
            RepoTreePage {
                entries: vec![
                    entry("/src", true),
                    entry("/docs", true),
                    entry("/README.md", false),
                ],
                truncated: false,
            },
        );
        explorer.apply_tree_page(
            "/src",
            RepoTreePage {
                entries: vec![entry("/src/Core", true), entry("/src/main.rs", false)],
                truncated: false,
            },
        );
        explorer.expanded.insert("/src".into());
        assert_eq!(explorer.visible_rows().rows.len(), 5);

        assert!(explorer.collapse_all());
        assert!(
            !explorer.collapse_all(),
            "a collapsed tree is already collapsed"
        );
        assert!(explorer.expanded.is_empty());
        assert_eq!(
            explorer.visible_rows().rows.len(),
            3,
            "collapsing hides loaded children but keeps the root rows"
        );
        assert!(
            explorer.dirs.contains_key("/src"),
            "collapse keeps loaded dirs"
        );

        assert_eq!(
            explorer.expandable_loaded_folders(),
            vec!["/src".to_string()]
        );
        assert!(explorer.expand_all_loaded());
        assert_eq!(
            explorer.expanded,
            ["/src".to_string()].into_iter().collect(),
            "only the already-loaded folder expands; unopened /docs and /src/Core stay lazy"
        );
        assert!(!explorer.expand_all_loaded());
        assert!(!explorer.expanded.contains("/docs"));
        assert!(!explorer.expanded.contains("/src/Core"));
        assert_eq!(explorer.visible_rows().rows.len(), 5);
    }

    #[test]
    fn commit_detail_summary_and_filters_ignore_folder_placeholders() {
        let change = |path: &str, change_type: &str, is_folder: bool, original: Option<&str>| {
            RepoCommitChange {
                path: path.into(),
                original_path: original.map(str::to_string),
                change_type: change_type.into(),
                is_folder,
            }
        };
        let mut detail = RepoCommitDetailState {
            changes: vec![
                change("/src", "edit", true, None),
                change("/src/Add.cs", "add", false, None),
                change("/src/Edit.cs", "edit", false, None),
                change("/src/NewName.cs", "rename", false, Some("/src/OldName.cs")),
                change("/src/Delete.cs", "delete", false, None),
                change("/src/Branch.cs", "branch", false, None),
            ],
            ..RepoCommitDetailState::default()
        };
        let summary = detail.summary();
        assert_eq!(summary.added, 1);
        assert_eq!(summary.edited, 1);
        assert_eq!(summary.renamed, 2, "Branched groups with Renamed");
        assert_eq!(summary.deleted, 1);
        assert_eq!(summary.total(), 5);
        assert_eq!(detail.visible_changes().len(), 5);

        detail.file_filter = TextEdit::new("OLDNAME");
        let visible = detail.visible_changes();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].path, "/src/NewName.cs");
        assert!(detail.has_file_filter());
        // Status labels are not searchable: a query like "added" or "deleted" must not match
        // every row with that change kind.
        for label in ["added", "deleted", "edited", "renamed"] {
            detail.file_filter = TextEdit::new(label);
            assert!(
                detail.visible_changes().is_empty(),
                "{label:?} must not match change labels, only paths"
            );
        }

        detail.file_filter = TextEdit::default();
        detail.kind_filter = Some(CommitChangeKind::Added);
        let visible = detail.visible_changes();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].path, "/src/Add.cs");

        detail.kind_filter = Some(CommitChangeKind::Deleted);
        detail.file_filter = TextEdit::new("add.cs");
        assert!(
            detail.visible_changes().is_empty(),
            "text and kind filters combine"
        );
        assert_eq!(
            detail.summary(),
            summary,
            "summary counts stay over the whole commit while filtering"
        );
    }
}
