//! Read-only repository file explorer models and pure tree rules.
//!
//! The explorer is deliberately separate from the pull-request diff viewer: it has no
//! iterations, review threads or write paths. Each directory is fetched with a one-level Git
//! Items request and expanded lazily; file content is fetched only when a file is selected. The
//! state layer owns the asynchronous cache and this module owns path normalization, caps, tree
//! flattening and bounded preview slicing.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use rune::TextEdit;

use crate::diff::FileContent;
use crate::find::{FindHits, FindState};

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
        format!("{} · {}", self.kind.label(), self.name)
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
    /// File content keyed by normalized path. `Arc` keeps selection changes cheap.
    pub files: HashMap<String, Arc<FileContent>>,
    /// Insertion order for the bounded file cache; oldest files are evicted first.
    pub file_order: VecDeque<String>,
    pub file_bytes: usize,
    /// File loads currently in flight.
    pub loading_files: HashSet<String>,
    pub file_errors: HashMap<String, String>,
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
        self.find.reset();
    }

    /// Re-fetch the current ref without changing the user's branch or tag.
    pub fn refresh(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.dirs.clear();
        self.expanded.clear();
        self.selected = None;
        self.files.clear();
        self.file_order.clear();
        self.file_bytes = 0;
        self.loading_files.clear();
        self.file_errors.clear();
        self.tree_entries = 0;
        self.search_plan = RepoSearchPlan::default();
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
        if self.entry(path).is_some_and(|entry| entry.is_folder) {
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
}
