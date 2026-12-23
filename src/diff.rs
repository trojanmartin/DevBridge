//! Pull-request iteration, changed-file and unified-diff models.
//!
//! The Azure DevOps REST API is the only source of pull-request data. File contents are fetched
//! lazily, one side at a time, and diffed locally with [`similar`] so the viewer never depends on
//! an undocumented server-side diff endpoint. A small set of readable files is prefetched when the
//! PR detail opens; every other file stays lazy.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use similar::{ChangeTag, TextDiff};

/// Refuse to download or parse files larger than this. Large generated files are common in the
/// repositories DevBridge opens, and the diff viewer must stay responsive.
pub const MAX_FILE_BYTES: usize = 1_500_000;
/// Raster previews get their own hard cap, independent of the text cap. An image has to fit in
/// memory and decode comfortably, and the provider stops reading as soon as the cap is crossed.
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// Refuse files with more lines than this, even when their byte size is small.
pub const MAX_FILE_LINES: usize = 8_000;
/// Render at most this many unified-diff rows per file. Statistics still describe the full diff.
pub const MAX_DIFF_LINES: usize = 1_800;
/// Very long minified lines are clipped for display; the diff still compares the full line.
pub const MAX_LINE_CHARS: usize = 2_000;
/// Changed-file tree rows rendered at once. The tree can be collapsed, so this is a render cap
/// rather than a limit on how many changed files the PR may have.
pub const MAX_CHANGED_TREE_ROWS: usize = 800;
/// Coloured marker segments on a diff's scrollbar change map. Very large diffs bucket nearby
/// runs together so this stays a render cap, not another copy of the changed-line list.
pub const MAX_CHANGE_MAP_MARKERS: usize = 48;
/// Intraline emphasis runs stored per line. Paired lines merge adjacent changed tokens, so this
/// only bites on deliberately noisy lines; it keeps the cached diff bounded.
pub const MAX_INTRALINE_SPANS: usize = 48;

/// Which commit a whole-file preview reads. The source side is the new file at the PR source
/// commit; the base side is the old file at the target commit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FileSide {
    #[default]
    Source,
    Base,
}

impl FileSide {
    pub fn label(self) -> &'static str {
        match self {
            FileSide::Source => "Source",
            FileSide::Base => "Base",
        }
    }

    /// A stable key fragment for UI elements and tests.
    pub fn action_key(self) -> &'static str {
        match self {
            FileSide::Source => "source",
            FileSide::Base => "base",
        }
    }
}

/// One pull-request iteration, reduced to what the diff viewer needs.
///
/// Azure DevOps reports three commits per iteration: the source branch tip (`sourceRefCommit`),
/// the target branch tip at that push (`targetRefCommit`) and the merge base between the two
/// branches (`commonRefCommit`). A cumulative PR diff compares the source against the merge base,
/// not the target tip, so commits merged into the target after the PR branched off stay out of
/// the PR diff. The target tip is kept for metadata/labels only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrIteration {
    pub id: i32,
    pub source_commit: String,
    pub target_commit: String,
    pub common_commit: String,
    pub created: String,
}

/// One commit on a pull request. The commits tab is read-only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrCommit {
    pub id: String,
    pub message: String,
    pub author_name: String,
    pub author_email: String,
    pub authored: String,
}

/// A changed path in a pull-request iteration.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrChange {
    /// The path after the change. Deleted files keep their original path here so the list has a
    /// stable, clickable key.
    pub path: String,
    /// The path before a rename or delete, when Azure DevOps reports one.
    pub original_path: Option<String>,
    /// The raw Azure DevOps change type, for example `edit`, `add`, `delete` or `rename`.
    pub change_type: String,
    pub object_id: Option<String>,
    pub is_folder: bool,
    pub is_binary: Option<bool>,
}

impl PrChange {
    /// A path without the leading slash, suitable for display and keys.
    pub fn display_path(&self) -> &str {
        self.path.trim_start_matches('/')
    }

    pub fn old_path(&self) -> Option<&str> {
        self.original_path
            .as_deref()
            .map(|path| path.trim_start_matches('/'))
            .filter(|path| !path.is_empty() && Some(*path) != Some(self.display_path()))
    }

    /// Whether Azure DevOps reported one of the change kinds. The raw value is matched without
    /// allocating so file rows stay cheap to render.
    fn is_change(&self, kind: &str) -> bool {
        self.change_type
            .split(',')
            .any(|part| part.trim().eq_ignore_ascii_case(kind))
    }

    pub fn added(&self) -> bool {
        self.is_change("add")
    }

    pub fn deleted(&self) -> bool {
        self.is_change("delete")
    }

    pub fn renamed(&self) -> bool {
        self.is_change("rename") || self.old_path().is_some()
    }

    /// A one-letter badge: A, D, R or M.
    pub fn label(&self) -> &'static str {
        if self.added() {
            "A"
        } else if self.deleted() {
            "D"
        } else if self.renamed() {
            "R"
        } else {
            "M"
        }
    }

    pub fn change_label(&self) -> &'static str {
        if self.added() {
            "Added"
        } else if self.deleted() {
            "Deleted"
        } else if self.renamed() {
            "Renamed"
        } else {
            "Modified"
        }
    }

    /// Whether a lowercased filter matches this change. The query is normalized once by the
    /// caller so a 2,000-file list does not allocate for every row.
    pub fn matches_filter(&self, query: &str) -> bool {
        query.is_empty()
            || self.display_path().to_ascii_lowercase().contains(query)
            || self
                .old_path()
                .is_some_and(|path| path.to_ascii_lowercase().contains(query))
            || self.change_label().to_ascii_lowercase().contains(query)
    }

    /// The side a whole-file preview should open on. Deleted files have no source side, so they
    /// open on the base. Added and modified files open on the new/source side.
    pub fn default_file_side(&self) -> FileSide {
        if self.deleted() {
            FileSide::Base
        } else {
            FileSide::Source
        }
    }

    /// The path to request for one side. Added files have no base path and deleted files have no
    /// source path; renamed files use the old path for the base side.
    pub fn side_path(&self, side: FileSide) -> Option<&str> {
        if self.is_folder {
            return None;
        }
        let path = match side {
            FileSide::Source if self.deleted() => return None,
            FileSide::Source => self.path.as_str(),
            FileSide::Base if self.added() => return None,
            FileSide::Base => self
                .original_path
                .as_deref()
                .filter(|path| !path.trim().is_empty())
                .unwrap_or(self.path.as_str()),
        };
        (!path.trim().is_empty()).then_some(path)
    }

    pub fn side_available(&self, side: FileSide) -> bool {
        self.side_path(side).is_some()
    }

    /// Split needs an old and a new side. Added and deleted files (and folders) only have one
    /// side, so their diff and whole-file views stay unified.
    pub fn split_available(&self) -> bool {
        !self.is_folder
            && self.side_available(FileSide::Base)
            && self.side_available(FileSide::Source)
    }
}

impl PrIteration {
    /// The left/base commit of the diff scope. Azure DevOps' cumulative change entries use the
    /// iteration's merge base (`commonRefCommit`), so `targetRefCommit` must not be used: it can
    /// include unrelated target-branch commits made after the PR branched. Older data or
    /// minimal fixtures may omit the common commit; fall back to the target commit then.
    /// Partial update scopes set `common_commit` to the previous push's source commit.
    pub fn base_commit(&self) -> &str {
        if self.common_commit.trim().is_empty() {
            &self.target_commit
        } else {
            &self.common_commit
        }
    }

    pub fn commit_for(&self, side: FileSide) -> &str {
        match side {
            FileSide::Source => &self.source_commit,
            FileSide::Base => self.base_commit(),
        }
    }
}

/// The path and commit a whole-file read needs, or `None` when that side does not exist for the
/// change (an added file has no base, a deleted file has no source).
pub fn file_content_request<'a>(
    change: &'a PrChange,
    iteration: &'a PrIteration,
    side: FileSide,
) -> Option<(&'a str, &'a str)> {
    Some((change.side_path(side)?, iteration.commit_for(side)))
}

/// One row in the changed-file tree. Folder rows carry how many changed files live below them;
/// file rows index into the original changed-file list so the UI does not search by path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangedTreeRow {
    /// Normalized path with a leading slash. Folders and files share the same shape.
    pub path: String,
    pub name: String,
    pub depth: usize,
    pub is_folder: bool,
    pub expanded: bool,
    pub file_count: usize,
    pub file_index: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangedTree {
    pub rows: Vec<ChangedTreeRow>,
    pub truncated: bool,
}

#[derive(Default)]
struct ChangedFolder {
    name: String,
    path: String,
    folders: BTreeMap<String, ChangedFolder>,
    files: Vec<(String, String, usize)>,
    count: usize,
}

/// Group changed files into a bounded, collapsible tree. Folders sort before files, both
/// case-insensitively, and a non-empty query auto-expands the folders that contain a match while
/// showing only matching files. This is pure: the UI never fetches a directory to draw it.
/// Whether a changed-file path belongs to a folder row, including nested descendants.
pub fn folder_contains_path(folder: &str, path: &str) -> bool {
    let folder = folder.trim_end_matches('/');
    if folder.is_empty() {
        return true;
    }
    path == folder || path.starts_with(&format!("{folder}/"))
}

#[cfg(test)]
pub fn changed_file_tree(
    files: &[PrChange],
    expanded: &HashSet<String>,
    query: &str,
    max_rows: usize,
) -> ChangedTree {
    changed_file_tree_hiding(files, expanded, query, max_rows, |_| false)
}

/// Build the changed-file tree while omitting files for which `hidden` is true. A folder whose
/// descendants are all hidden is omitted too, because folders only exist while a visible file
/// needs them. Filtering and grouping still apply, and `file_index` keeps pointing at the
/// original list so a hidden file never shifts the rows the UI resolves.
pub fn changed_file_tree_hiding(
    files: &[PrChange],
    expanded: &HashSet<String>,
    query: &str,
    max_rows: usize,
    hidden: impl Fn(&PrChange) -> bool,
) -> ChangedTree {
    let query = query.trim().to_ascii_lowercase();
    let auto_expand = !query.is_empty();
    let mut root = ChangedFolder::default();
    for (index, change) in files.iter().enumerate() {
        if change.is_folder || !change.matches_filter(&query) || hidden(change) {
            continue;
        }
        let display = change.display_path();
        let segments: Vec<&str> = display.split('/').filter(|part| !part.is_empty()).collect();
        if segments.is_empty() {
            continue;
        }
        let mut node = &mut root;
        let mut path = String::new();
        for (position, segment) in segments.iter().enumerate() {
            path.push('/');
            path.push_str(segment);
            if position + 1 == segments.len() {
                node.files
                    .push(((*segment).to_string(), path.clone(), index));
            } else {
                node = node
                    .folders
                    .entry((*segment).to_string())
                    .or_insert_with(|| ChangedFolder {
                        name: (*segment).to_string(),
                        path: path.clone(),
                        ..ChangedFolder::default()
                    });
                node.count += 1;
            }
        }
    }

    let mut tree = ChangedTree::default();
    push_changed_rows(
        &root,
        0,
        expanded,
        auto_expand,
        max_rows,
        &mut tree.rows,
        &mut tree.truncated,
    );
    tree
}

fn push_changed_rows(
    folder: &ChangedFolder,
    depth: usize,
    expanded: &HashSet<String>,
    auto_expand: bool,
    max_rows: usize,
    rows: &mut Vec<ChangedTreeRow>,
    truncated: &mut bool,
) {
    let mut folders: Vec<&ChangedFolder> = folder.folders.values().collect();
    folders.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    for child in folders {
        if rows.len() >= max_rows {
            *truncated = true;
            return;
        }
        let is_expanded = auto_expand || expanded.contains(&child.path);
        rows.push(ChangedTreeRow {
            path: child.path.clone(),
            name: child.name.clone(),
            depth,
            is_folder: true,
            expanded: is_expanded,
            file_count: child.count,
            file_index: None,
        });
        if is_expanded {
            push_changed_rows(
                child,
                depth + 1,
                expanded,
                auto_expand,
                max_rows,
                rows,
                truncated,
            );
            if *truncated {
                return;
            }
        }
    }

    let mut files: Vec<&(String, String, usize)> = folder.files.iter().collect();
    files.sort_by(|a, b| {
        a.0.to_ascii_lowercase()
            .cmp(&b.0.to_ascii_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });
    for (name, path, index) in files {
        if rows.len() >= max_rows {
            *truncated = true;
            return;
        }
        rows.push(ChangedTreeRow {
            path: path.clone(),
            name: name.clone(),
            depth,
            is_folder: false,
            expanded: false,
            file_count: 0,
            file_index: Some(*index),
        });
    }
}

/// The latest iteration and its changed files. The list is prefetched when the PR detail opens
/// and refreshed after a short window; file contents stay lazy except for a small readable set.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrDiffFiles {
    pub iteration: PrIteration,
    pub files: Vec<PrChange>,
    /// Iterations available for the diff scope selector, oldest first.
    #[serde(default)]
    pub iterations: Vec<PrIteration>,
}

/// One side of a file at a commit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileContent {
    pub text: Option<String>,
    pub binary: bool,
    pub too_large: bool,
    pub missing: bool,
    pub note: Option<String>,
}

impl FileContent {
    pub fn empty() -> FileContent {
        FileContent::default()
    }

    pub fn text(text: impl Into<String>) -> FileContent {
        FileContent {
            text: Some(text.into()),
            ..FileContent::default()
        }
    }

    pub fn missing() -> FileContent {
        FileContent {
            missing: true,
            ..FileContent::default()
        }
    }

    pub fn too_large(note: impl Into<String>) -> FileContent {
        FileContent {
            too_large: true,
            note: Some(note.into()),
            ..FileContent::default()
        }
    }

    pub fn binary() -> FileContent {
        FileContent {
            binary: true,
            ..FileContent::default()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffLineKind {
    #[default]
    Context,
    Added,
    Removed,
    Hunk,
}

/// One UTF-8 byte range of an added or removed line whose tokens differ from its paired line.
/// Ranges are offsets into [`DiffLine::text`] and always sit on character boundaries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffSpan {
    pub start: u32,
    pub end: u32,
}

/// One rendered unified-diff row. Hunk rows carry the `@@` header in `text` and no line numbers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
    pub text: String,
    /// Word-level changes against this line's paired line in the same removed/added block.
    /// Empty for context, hunk and unpaired rows, and for pure additions or deletions.
    #[serde(default)]
    pub intraline: Vec<DiffSpan>,
}

impl DiffLine {
    fn hunk(text: String) -> DiffLine {
        DiffLine {
            kind: DiffLineKind::Hunk,
            text,
            ..DiffLine::default()
        }
    }
}

/// The complete, capped result for one selected file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    pub path: String,
    pub old_path: Option<String>,
    pub change_type: String,
    pub lines: Vec<DiffLine>,
    pub additions: usize,
    pub deletions: usize,
    pub binary: bool,
    pub too_large: bool,
    pub truncated: bool,
    /// Full line counts of the two sides. `lines` is capped, so the change map needs these to
    /// place changes proportionally instead of spreading changed rows over the whole track.
    #[serde(default)]
    pub old_line_count: usize,
    #[serde(default)]
    pub new_line_count: usize,
    pub note: Option<String>,
}

impl FileDiff {
    pub fn has_changes(&self) -> bool {
        self.additions > 0 || self.deletions > 0
    }
}

/// The first changed line in whole-file coordinates for `side`.
///
/// Source uses the first added/new line; Base uses the first removed/old line. When the diff has
/// only changes on the opposite side (a pure deletion in Source or a pure addition in Base), the
/// nearest context line on the requested side at that change's location is used instead so the
/// reader still lands on the diff area. Binary, oversized, truncated, empty, hunk-only and
/// unchanged diffs return `None`: the caps make their line list an incomplete or non-text view.
pub fn first_changed_line(diff: &FileDiff, side: FileSide) -> Option<u32> {
    if diff.binary || diff.too_large || diff.truncated {
        return None;
    }
    let target = diff.lines.iter().find_map(|line| match (side, line.kind) {
        (FileSide::Source, DiffLineKind::Added) => line.new_no,
        (FileSide::Base, DiffLineKind::Removed) => line.old_no,
        _ => None,
    });
    if target.is_some() {
        return target;
    }
    let first_opposite = diff.lines.iter().position(|line| {
        matches!(
            (side, line.kind),
            (FileSide::Source, DiffLineKind::Removed) | (FileSide::Base, DiffLineKind::Added)
        )
    })?;
    nearest_context_line(&diff.lines, first_opposite, side)
}

/// Map an opposite-side change at `at` to the nearest context line on `side`: first forward within
/// the same hunk, then backward within it, and finally across the whole diff as a bounded fallback.
fn nearest_context_line(lines: &[DiffLine], at: usize, side: FileSide) -> Option<u32> {
    let number = |line: &DiffLine| match side {
        FileSide::Source => line.new_no,
        FileSide::Base => line.old_no,
    };
    let forward_in_hunk = lines
        .get(at + 1..)?
        .iter()
        .take_while(|line| line.kind != DiffLineKind::Hunk)
        .find(|line| line.kind == DiffLineKind::Context)
        .and_then(number);
    if forward_in_hunk.is_some() {
        return forward_in_hunk;
    }
    let backward_in_hunk = lines
        .get(..at)?
        .iter()
        .rev()
        .take_while(|line| line.kind != DiffLineKind::Hunk)
        .find(|line| line.kind == DiffLineKind::Context)
        .and_then(number);
    if backward_in_hunk.is_some() {
        return backward_in_hunk;
    }
    lines[at + 1..]
        .iter()
        .filter(|line| line.kind == DiffLineKind::Context)
        .find_map(number)
        .or_else(|| {
            lines[..at]
                .iter()
                .rev()
                .filter(|line| line.kind == DiffLineKind::Context)
                .find_map(number)
        })
}

/// Turn a trusted diff's absolute line numbers into paired whole-file rows. Context rows advance
/// both counters; unchanged regions between hunks are filled from the counters; a removed run is
/// paired by index with the added run that follows, matching the existing split diff. Returns
/// `None` when the diff does not describe the loaded text, so callers use line-number pairing.
pub fn diff_aligned_whole_file_rows(
    diff: &FileDiff,
    left_total: u32,
    right_total: u32,
) -> Option<Vec<(Option<u32>, Option<u32>)>> {
    if left_total == 0 || right_total == 0 {
        return None;
    }
    let mut rows = Vec::new();
    let (mut old, mut new) = (1u32, 1u32);
    let mut index = 0usize;
    while index < diff.lines.len() {
        if old > left_total && new > right_total {
            break;
        }
        match diff.lines[index].kind {
            DiffLineKind::Hunk => index += 1,
            DiffLineKind::Context => {
                let line = &diff.lines[index];
                let (o, n) = (line.old_no?, line.new_no?);
                if o < old || n < new {
                    return None;
                }
                while old < o || new < n {
                    if old > left_total && new > right_total {
                        return Some(rows);
                    }
                    let left = (old < o && old <= left_total).then_some(old);
                    let right = (new < n && new <= right_total).then_some(new);
                    if left.is_some() || right.is_some() {
                        rows.push((left, right));
                    }
                    if old < o {
                        old += 1;
                    }
                    if new < n {
                        new += 1;
                    }
                }
                if old > left_total && new > right_total {
                    break;
                }
                let left = (o <= left_total).then_some(o);
                let right = (n <= right_total).then_some(n);
                if left.is_some() || right.is_some() {
                    rows.push((left, right));
                }
                old = o + 1;
                new = n + 1;
                index += 1;
            }
            DiffLineKind::Removed | DiffLineKind::Added => {
                let mut removed = Vec::new();
                while index < diff.lines.len() && diff.lines[index].kind == DiffLineKind::Removed {
                    let number = diff.lines[index].old_no?;
                    removed.push(number);
                    index += 1;
                }
                let mut added = Vec::new();
                while index < diff.lines.len() && diff.lines[index].kind == DiffLineKind::Added {
                    let number = diff.lines[index].new_no?;
                    added.push(number);
                    index += 1;
                }
                if removed.is_empty() && added.is_empty() {
                    return None;
                }
                let first_old = removed.first().copied().unwrap_or(old);
                let first_new = added.first().copied().unwrap_or(new);
                if first_old < old || first_new < new {
                    return None;
                }
                for (offset, number) in removed.iter().enumerate() {
                    if *number != first_old.wrapping_add(offset as u32) {
                        return None;
                    }
                }
                for (offset, number) in added.iter().enumerate() {
                    if *number != first_new.wrapping_add(offset as u32) {
                        return None;
                    }
                }
                while old < first_old || new < first_new {
                    if old > left_total && new > right_total {
                        return Some(rows);
                    }
                    let left = (old < first_old && old <= left_total).then_some(old);
                    let right = (new < first_new && new <= right_total).then_some(new);
                    if left.is_some() || right.is_some() {
                        rows.push((left, right));
                    }
                    if old < first_old {
                        old += 1;
                    }
                    if new < first_new {
                        new += 1;
                    }
                }
                let pairs = removed.len().max(added.len());
                for pair in 0..pairs {
                    let left = removed
                        .get(pair)
                        .copied()
                        .filter(|number| *number <= left_total);
                    let right = added
                        .get(pair)
                        .copied()
                        .filter(|number| *number <= right_total);
                    if left.is_some() || right.is_some() {
                        rows.push((left, right));
                    }
                }
                old = removed.last().map_or(old, |number| number + 1);
                new = added.last().map_or(new, |number| number + 1);
            }
        }
    }
    while old <= left_total || new <= right_total {
        rows.push((
            (old <= left_total).then_some(old),
            (new <= right_total).then_some(new),
        ));
        old += 1;
        new += 1;
    }
    if rows.is_empty() { None } else { Some(rows) }
}

/// The paired row index of the first change for diff-aligned split whole-file views. Uses the
/// same row pairing as rendering so both panes land together; `None` for an untrusted diff, no
/// changes or a first change outside the rendered line caps.
pub fn first_changed_split_row(
    diff: &FileDiff,
    left_total: u32,
    right_total: u32,
) -> Option<usize> {
    if diff.binary || diff.too_large || diff.truncated {
        return None;
    }
    let rows = diff_aligned_whole_file_rows(diff, left_total, right_total)?;
    let first_removed = diff.lines.iter().find_map(|line| match line.kind {
        DiffLineKind::Removed => line.old_no,
        _ => None,
    });
    let first_added = diff.lines.iter().find_map(|line| match line.kind {
        DiffLineKind::Added => line.new_no,
        _ => None,
    });
    if first_removed.is_none() && first_added.is_none() {
        return None;
    }
    rows.iter().position(|(left, right)| {
        left.is_some_and(|line| Some(line) == first_removed)
            || right.is_some_and(|line| Some(line) == first_added)
    })
}

/// One contiguous changed block in a rendered diff line list: a run of added/removed rows with
/// no context or hunk row between them. `start`/`end` are half-open indexes into the slice passed
/// to [`change_blocks`]; `old_line`/`new_line` are the first removed/added line numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiffChangeBlock {
    pub start: usize,
    pub end: usize,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
}

/// Group consecutive added/removed rows into change blocks for in-file navigation. Context and
/// hunk rows break a block, so a hunk with separated edits yields separate stops. Runs on already
/// loaded display lines, including an ignore-whitespace presentation, and never allocates more
/// than one entry per changed run.
pub fn change_blocks(lines: &[DiffLine]) -> Vec<DiffChangeBlock> {
    let mut blocks = Vec::new();
    let mut index = 0usize;
    while index < lines.len() {
        if !matches!(
            lines[index].kind,
            DiffLineKind::Added | DiffLineKind::Removed
        ) {
            index += 1;
            continue;
        }
        let start = index;
        let mut old_line = None;
        let mut new_line = None;
        while index < lines.len() {
            match lines[index].kind {
                DiffLineKind::Removed => {
                    if old_line.is_none() {
                        old_line = lines[index].old_no;
                    }
                    index += 1;
                }
                DiffLineKind::Added => {
                    if new_line.is_none() {
                        new_line = lines[index].new_no;
                    }
                    index += 1;
                }
                _ => break,
            }
        }
        blocks.push(DiffChangeBlock {
            start,
            end: index,
            old_line,
            new_line,
        });
    }
    blocks
}

/// The side-by-side row index that renders one diff-line index. Mirrors `split_rows` pairing
/// without borrowing UI elements, so navigation can target the paired row in both wrapped and
/// unwrapped split layouts.
pub fn split_row_index_for_line(lines: &[DiffLine], target: usize) -> Option<usize> {
    if target >= lines.len() {
        return None;
    }
    let mut row = 0usize;
    let mut index = 0usize;
    while index < lines.len() {
        match lines[index].kind {
            DiffLineKind::Hunk | DiffLineKind::Context => {
                if index == target {
                    return Some(row);
                }
                row += 1;
                index += 1;
            }
            DiffLineKind::Removed | DiffLineKind::Added => {
                let removed_start = index;
                while index < lines.len() && lines[index].kind == DiffLineKind::Removed {
                    index += 1;
                }
                let removed_count = index - removed_start;
                let added_start = index;
                while index < lines.len() && lines[index].kind == DiffLineKind::Added {
                    index += 1;
                }
                let added_count = index - added_start;
                let total = removed_count + added_count;
                if target >= removed_start && target < removed_start + total {
                    let offset = target - removed_start;
                    let pair = if offset < removed_count {
                        offset
                    } else {
                        offset - removed_count
                    };
                    return Some(row + pair);
                }
                row += removed_count.max(added_count);
            }
        }
    }
    None
}

fn diff_line_numbers_mappable(diff: &FileDiff) -> bool {
    !diff.binary && !diff.too_large && !diff.truncated
}

/// Resolve a change block to a rendered 1-based line on one side of the whole-file view.
/// Source uses the block's first added line and Base uses its first removed line; a block that
/// only changes the opposite side maps to the nearest context line, matching the first-diff
/// anchor. `max_line` caps targets to the bounded rendered preview.
pub fn change_block_line(
    diff: &FileDiff,
    block: &DiffChangeBlock,
    side: FileSide,
    max_line: u32,
) -> Option<u32> {
    if !diff_line_numbers_mappable(diff) {
        return None;
    }
    let line = match side {
        FileSide::Source => block
            .new_line
            .or_else(|| nearest_context_line(&diff.lines, block.start, side))?,
        FileSide::Base => block
            .old_line
            .or_else(|| nearest_context_line(&diff.lines, block.start, side))?,
    };
    (line > 0 && line <= max_line).then_some(line)
}

/// Resolve a change block to its paired whole-file split row. The aligned row list is built from
/// the same loaded diff and bounded side totals the split renderer uses; an untrusted diff, a
/// missing pair or a change outside the preview returns `None`.
pub fn change_block_split_row(
    diff: &FileDiff,
    block: &DiffChangeBlock,
    left_total: u32,
    right_total: u32,
) -> Option<usize> {
    if !diff_line_numbers_mappable(diff) {
        return None;
    }
    let rows = diff_aligned_whole_file_rows(diff, left_total, right_total)?;
    rows.iter()
        .position(|(left, right)| match (block.old_line, block.new_line) {
            (Some(old), Some(new)) => *left == Some(old) && *right == Some(new),
            (Some(old), None) => *left == Some(old),
            (None, Some(new)) => *right == Some(new),
            (None, None) => false,
        })
}

fn whitespace_equivalent(a: &str, b: &str) -> bool {
    a.split_whitespace().eq(b.split_whitespace())
}

/// Collapse removed/added pairs that differ only in whitespace into context rows. This is a
/// presentation transform over the already loaded unified diff; it never fetches file contents.
/// The view and its in-file find both use it so their row indexes stay identical.
pub(crate) fn ignore_whitespace_lines(lines: &[DiffLine]) -> Vec<DiffLine> {
    let mut out = Vec::with_capacity(lines.len());
    let mut index = 0usize;
    while index < lines.len() {
        match lines[index].kind {
            DiffLineKind::Hunk | DiffLineKind::Context => {
                out.push(lines[index].clone());
                index += 1;
            }
            DiffLineKind::Removed | DiffLineKind::Added => {
                let mut removed = Vec::new();
                while index < lines.len() && lines[index].kind == DiffLineKind::Removed {
                    removed.push(&lines[index]);
                    index += 1;
                }
                let mut added = Vec::new();
                while index < lines.len() && lines[index].kind == DiffLineKind::Added {
                    added.push(&lines[index]);
                    index += 1;
                }
                let pairs = removed.len().max(added.len());
                for pair in 0..pairs {
                    match (removed.get(pair), added.get(pair)) {
                        (Some(old), Some(new)) if whitespace_equivalent(&old.text, &new.text) => {
                            out.push(DiffLine {
                                kind: DiffLineKind::Context,
                                old_no: old.old_no,
                                new_no: new.new_no,
                                text: new.text.clone(),
                                // Presentation-only collapse: the pair now reads as context.
                                intraline: Vec::new(),
                            });
                        }
                        _ => {
                            if let Some(old) = removed.get(pair) {
                                out.push((*old).clone());
                            }
                            if let Some(new) = added.get(pair) {
                                out.push((*new).clone());
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

/// One coloured run on a diff's scrollbar change map. Added runs use new-file line numbers and
/// removed runs use old-file line numbers; both are placed in `0.0..=1.0` of the file line range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiffChangeMarker {
    pub kind: DiffLineKind,
    pub first_line: u32,
    pub last_line: u32,
    pub start: f32,
    pub end: f32,
}

/// Build bounded change-map segments from the already loaded diff rows. The positions are
/// proportional to the file's line range, not to the number of changed rows, so a change near the
/// top of a large file stays near the top of the scrollbar. Consecutive added (or removed) lines
/// merge into one run; past [`MAX_CHANGE_MAP_MARKERS`] nearby runs collapse into file slices.
pub fn change_map_markers(
    lines: &[DiffLine],
    old_line_count: usize,
    new_line_count: usize,
) -> Vec<DiffChangeMarker> {
    let observed = lines
        .iter()
        .flat_map(|line| line.old_no.into_iter().chain(line.new_no))
        .max()
        .unwrap_or(0) as usize;
    let range = old_line_count.max(new_line_count).max(observed).max(1);

    let mut runs: Vec<(DiffLineKind, u32, u32)> = Vec::new();
    let mut previous: Option<(DiffLineKind, u32)> = None;
    for line in lines {
        let (kind, number) = match line.kind {
            DiffLineKind::Added => (DiffLineKind::Added, line.new_no),
            DiffLineKind::Removed => (DiffLineKind::Removed, line.old_no),
            _ => {
                previous = None;
                continue;
            }
        };
        let Some(number) = number else {
            previous = None;
            continue;
        };
        if let Some((last_kind, last_line)) = previous
            && last_kind == kind
            && number == last_line.saturating_add(1)
        {
            if let Some(run) = runs.last_mut() {
                run.2 = number;
            }
        } else {
            runs.push((kind, number, number));
        }
        previous = Some((kind, number));
    }

    if runs.len() > MAX_CHANGE_MAP_MARKERS {
        runs = bucket_change_runs(&runs, range);
    }

    let range = range as f32;
    runs.into_iter()
        .map(|(kind, first_line, last_line)| DiffChangeMarker {
            kind,
            first_line,
            last_line,
            start: (first_line.saturating_sub(1) as f32 / range).clamp(0.0, 1.0),
            end: (last_line as f32 / range).clamp(0.0, 1.0),
        })
        .collect()
}

/// Collapse many runs into at most two segments per file slice: one removed, one added. Each
/// tone stays in file order and is exact for the common case below the cap.
fn bucket_change_runs(
    runs: &[(DiffLineKind, u32, u32)],
    range: usize,
) -> Vec<(DiffLineKind, u32, u32)> {
    let buckets = (MAX_CHANGE_MAP_MARKERS / 2).max(1);
    let mut removed: Vec<Option<(u32, u32)>> = vec![None; buckets];
    let mut added: Vec<Option<(u32, u32)>> = vec![None; buckets];
    for &(kind, first, last) in runs {
        let position = (first.saturating_sub(1) as f32 / range as f32).clamp(0.0, 1.0);
        let bucket = ((position * buckets as f32).floor() as usize).min(buckets - 1);
        let slot = match kind {
            DiffLineKind::Added => &mut added[bucket],
            _ => &mut removed[bucket],
        };
        *slot = Some(match *slot {
            Some((start, end)) => (start.min(first), end.max(last)),
            None => (first, last),
        });
    }

    let mut out = Vec::with_capacity(MAX_CHANGE_MAP_MARKERS);
    for bucket in 0..buckets {
        if let Some((first, last)) = removed[bucket] {
            out.push((DiffLineKind::Removed, first, last));
        }
        if let Some((first, last)) = added[bucket] {
            out.push((DiffLineKind::Added, first, last));
        }
    }
    out
}

/// Extensions that are always presented as binary, even when a small placeholder text exists.
pub fn is_binary_path(path: &str) -> bool {
    let extension = path
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        extension.as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "bmp"
            | "ico"
            | "webp"
            | "tif"
            | "tiff"
            | "pdf"
            | "zip"
            | "gz"
            | "tgz"
            | "7z"
            | "rar"
            | "tar"
            | "bz2"
            | "xz"
            | "dll"
            | "exe"
            | "pdb"
            | "so"
            | "dylib"
            | "a"
            | "lib"
            | "class"
            | "jar"
            | "war"
            | "nupkg"
            | "snupkg"
            | "woff"
            | "woff2"
            | "ttf"
            | "otf"
            | "eot"
            | "mp3"
            | "mp4"
            | "mov"
            | "avi"
            | "webm"
            | "mkv"
            | "wav"
            | "flac"
            | "doc"
            | "docx"
            | "xls"
            | "xlsx"
            | "ppt"
            | "pptx"
            | "bin"
            | "dat"
            | "db"
            | "sqlite"
    )
}

/// Raster formats the repository preview and the PR image viewer can decode. SVG is deliberately
/// excluded: it is text, may reference external resources, and already has a text preview.
pub fn is_image_path(path: &str) -> bool {
    let extension = path
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"
    )
}

/// The short format badge for an image path, for example `PNG` or `WebP`.
pub fn image_format_label(path: &str) -> Option<&'static str> {
    let extension = path
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    Some(match extension.as_str() {
        "png" => "PNG",
        "jpg" | "jpeg" => "JPEG",
        "gif" => "GIF",
        "webp" => "WebP",
        "bmp" => "BMP",
        _ => return None,
    })
}

/// A cheap magic-byte check for the raster formats Rune decodes. It rejects an HTML sign-in page,
/// a JSON error body or a text file that happened to arrive under a `.png` path before the bytes
/// reach the image cache.
pub fn looks_like_image(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || (bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP")
        || bytes.starts_with(b"BM")
}

/// Bounded raster bytes read from Azure DevOps for one image side.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImageBytes {
    pub bytes: Vec<u8>,
    /// The response content type when the body was served raw; `None` for a JSON wrapper.
    pub content_type: Option<String>,
}

/// One image read: bytes for an existing file, or a missing file at that version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageFetch {
    Bytes(ImageBytes),
    Missing,
}

/// The two sides the PR image viewer may read. `None` means the side does not exist for this
/// change (an added file has no base, a deleted file has no source). A failed side keeps its
/// message so the other side can still render.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrImageSides {
    pub base: Option<Result<ImageFetch, String>>,
    pub source: Option<Result<ImageFetch, String>>,
}

/// Content that is not valid, printable text should not enter the diff engine.
pub fn looks_binary(text: &str) -> bool {
    if text.contains('\0') {
        return true;
    }
    let mut total = 0usize;
    let mut control = 0usize;
    for ch in text.chars().take(16_384) {
        total += 1;
        if ch.is_control() && !matches!(ch, '\n' | '\r' | '\t') {
            control += 1;
        }
    }
    total > 0 && control * 50 > total
}

/// Fetchable content at a commit, capped before it becomes a diff.
pub fn content_from_text(path: &str, text: String) -> FileContent {
    if is_binary_path(path) || looks_binary(&text) {
        return FileContent::binary();
    }
    if text.len() > MAX_FILE_BYTES {
        return FileContent::too_large(format!(
            "File is larger than {} and was not loaded.",
            human_size(MAX_FILE_BYTES)
        ));
    }
    if text.lines().count() > MAX_FILE_LINES {
        return FileContent::too_large(format!(
            "File has more than {} lines and was not loaded.",
            thousands(MAX_FILE_LINES)
        ));
    }
    FileContent::text(text)
}

/// Changed files worth prefetching when a PR detail opens. Folders, binary paths and files Azure
/// DevOps already marked binary are skipped; callers fetch contents lazily for the rest and stop
/// after a small, bounded number of readable diffs.
pub fn prefetch_candidates(files: &[PrChange], limit: usize) -> Vec<&PrChange> {
    files
        .iter()
        .filter(|change| {
            !change.is_folder
                && !change.path.trim().is_empty()
                && change.is_binary != Some(true)
                && !is_binary_path(&change.path)
        })
        .take(limit)
        .collect()
}

pub fn human_size(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let bytes = bytes as f64;
    if bytes >= MB {
        format!("{:.1} MB", bytes / MB)
    } else if bytes >= KB {
        format!("{:.0} KB", bytes / KB)
    } else {
        format!("{bytes} B")
    }
}

fn thousands(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Build a unified diff from the two sides. The caller decides which commits and paths to read.
pub fn build_file_diff(change: &PrChange, old: FileContent, new: FileContent) -> FileDiff {
    let mut diff = FileDiff {
        path: change.display_path().to_string(),
        old_path: change.old_path().map(str::to_string),
        change_type: change.change_type.clone(),
        ..FileDiff::default()
    };

    if change.is_folder
        || change.is_binary == Some(true)
        || old.binary
        || new.binary
        || is_binary_path(&change.path)
    {
        diff.binary = true;
        diff.note = Some("Binary file. Preview is not available.".into());
        return diff;
    }
    if old.too_large || new.too_large {
        diff.too_large = true;
        diff.note = Some(
            old.note
                .or(new.note)
                .unwrap_or_else(|| "File is too large to preview.".into()),
        );
        return diff;
    }
    if old.missing || new.missing {
        diff.note = Some(
            old.note
                .or(new.note)
                .unwrap_or_else(|| "File content is unavailable at this commit.".into()),
        );
        return diff;
    }
    let old_missing = old.text.is_none();
    let new_missing = new.text.is_none();
    if old_missing && new_missing {
        diff.note = Some("File content is unavailable at both commits.".into());
        return diff;
    }

    let old_text = old.text.unwrap_or_default();
    let new_text = new.text.unwrap_or_default();
    diff.old_line_count = old_text.lines().count();
    diff.new_line_count = new_text.lines().count();
    if old_text == new_text {
        diff.note = Some("No textual differences.".into());
        return diff;
    }

    let text_diff = TextDiff::from_lines(&old_text, &new_text);
    let mut visible = 0usize;
    for group in text_diff.grouped_ops(3) {
        if group.is_empty() {
            continue;
        }
        let old_start = group
            .iter()
            .map(|op| op.old_range().start)
            .min()
            .unwrap_or(0);
        let old_end = group
            .iter()
            .map(|op| op.old_range().end)
            .max()
            .unwrap_or(old_start);
        let new_start = group
            .iter()
            .map(|op| op.new_range().start)
            .min()
            .unwrap_or(0);
        let new_end = group
            .iter()
            .map(|op| op.new_range().end)
            .max()
            .unwrap_or(new_start);
        let old_count = old_end.saturating_sub(old_start);
        let new_count = new_end.saturating_sub(new_start);
        let old_display = if old_count == 0 {
            old_start
        } else {
            old_start + 1
        };
        let new_display = if new_count == 0 {
            new_start
        } else {
            new_start + 1
        };
        if visible < MAX_DIFF_LINES {
            diff.lines.push(DiffLine::hunk(format!(
                "@@ -{old_display},{old_count} +{new_display},{new_count} @@"
            )));
            visible += 1;
        }

        for op in group {
            for change in text_diff.iter_changes(&op) {
                let kind = match change.tag() {
                    ChangeTag::Equal => DiffLineKind::Context,
                    ChangeTag::Insert => {
                        diff.additions += 1;
                        DiffLineKind::Added
                    }
                    ChangeTag::Delete => {
                        diff.deletions += 1;
                        DiffLineKind::Removed
                    }
                };
                if visible >= MAX_DIFF_LINES {
                    diff.truncated = true;
                    continue;
                }
                let text = clip_line(change.value().trim_end_matches(['\r', '\n']));
                diff.lines.push(DiffLine {
                    kind,
                    old_no: change.old_index().map(|index| index as u32 + 1),
                    new_no: change.new_index().map(|index| index as u32 + 1),
                    text,
                    intraline: Vec::new(),
                });
                visible += 1;
            }
        }
    }

    if diff.lines.is_empty() {
        diff.note = Some("No textual differences.".into());
    } else if diff.truncated {
        diff.note = Some(format!(
            "Showing the first {} diff lines. Open the file in Azure DevOps for the rest.",
            thousands(MAX_DIFF_LINES)
        ));
    }
    apply_intraline_spans(&mut diff.lines);
    diff
}

fn clip_line(line: &str) -> String {
    let expanded = line.replace('\t', "    ");
    if expanded.chars().count() <= MAX_LINE_CHARS {
        return expanded;
    }
    let mut out: String = expanded.chars().take(MAX_LINE_CHARS).collect();
    out.push('…');
    out
}

/// Word-level changed ranges for one paired removed/added line, as `(old, new)` byte spans.
/// Tokens come from [`TextDiff::from_words`], so whitespace runs keep their place and a changed
/// word is emphasised whole instead of character by character. Ranges never include a
/// whitespace-only token: highlighting blank space paints nothing useful.
pub fn intraline_spans(old: &str, new: &str) -> (Vec<DiffSpan>, Vec<DiffSpan>) {
    let diff = TextDiff::from_words(old, new);
    let mut old_spans = Vec::new();
    let mut new_spans = Vec::new();
    let (mut old_at, mut new_at) = (0usize, 0usize);
    for change in diff.iter_all_changes() {
        let value = change.value();
        match change.tag() {
            ChangeTag::Equal => {
                old_at += value.len();
                new_at += value.len();
            }
            ChangeTag::Delete => {
                let end = old_at + value.len();
                push_intraline_span(&mut old_spans, old_at, end, old);
                old_at = end;
            }
            ChangeTag::Insert => {
                let end = new_at + value.len();
                push_intraline_span(&mut new_spans, new_at, end, new);
                new_at = end;
            }
        }
    }
    (old_spans, new_spans)
}

fn push_intraline_span(spans: &mut Vec<DiffSpan>, start: usize, end: usize, text: &str) {
    if start >= end {
        return;
    }
    let Some(token) = text.get(start..end) else {
        return;
    };
    if token.trim().is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.end as usize >= start
    {
        last.end = last.end.max(end as u32);
        return;
    }
    if spans.len() < MAX_INTRALINE_SPANS {
        spans.push(DiffSpan {
            start: start as u32,
            end: end as u32,
        });
    }
}

/// Pair removed and added rows inside every contiguous change block by index, up to the shorter
/// side, and store the word-level changed ranges on both rows. Extra lines on the longer side keep
/// only the line-level tint: pairing a 2-line rewrite with a 40-line paste would invent changes.
/// Pure removals and pure additions therefore never get intraline spans. This runs once when the
/// [`FileDiff`] is built, over the already clipped rows, so render never diffs text.
pub fn apply_intraline_spans(lines: &mut [DiffLine]) {
    let mut index = 0usize;
    while index < lines.len() {
        if lines[index].kind != DiffLineKind::Removed {
            index += 1;
            continue;
        }
        let removed_start = index;
        while index < lines.len() && lines[index].kind == DiffLineKind::Removed {
            index += 1;
        }
        let removed_end = index;
        let added_start = index;
        while index < lines.len() && lines[index].kind == DiffLineKind::Added {
            index += 1;
        }
        let added_end = index;
        let pairs = (removed_end - removed_start).min(added_end - added_start);
        if pairs == 0 {
            continue;
        }
        let (removed, rest) = lines[removed_start..].split_at_mut(removed_end - removed_start);
        for pair in 0..pairs {
            let (old_spans, new_spans) = intraline_spans(&removed[pair].text, &rest[pair].text);
            removed[pair].intraline = old_spans;
            rest[pair].intraline = new_spans;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(path: &str, change_type: &str, original: Option<&str>) -> PrChange {
        PrChange {
            path: path.into(),
            original_path: original.map(str::to_string),
            change_type: change_type.into(),
            ..PrChange::default()
        }
    }

    #[test]
    fn diff_numbers_added_removed_and_context_lines() {
        let diff = build_file_diff(
            &change("/src/app.rs", "edit", None),
            FileContent::text("one\ntwo\nthree\n"),
            FileContent::text("one\nTWO\nthree\nfour\n"),
        );
        assert_eq!(diff.additions, 2);
        assert_eq!(diff.deletions, 1);
        assert!(!diff.truncated);
        let hunk = diff.lines.first().expect("hunk header should be present");
        assert_eq!(hunk.kind, DiffLineKind::Hunk);
        assert!(hunk.text.starts_with("@@ -1,3 +1,4 @@"));

        let removed = diff
            .lines
            .iter()
            .find(|line| line.text == "two")
            .expect("removed line");
        assert_eq!(removed.kind, DiffLineKind::Removed);
        assert_eq!(removed.old_no, Some(2));
        assert_eq!(removed.new_no, None);

        let added = diff
            .lines
            .iter()
            .find(|line| line.text == "TWO")
            .expect("added line");
        assert_eq!(added.kind, DiffLineKind::Added);
        assert_eq!(added.old_no, None);
        assert_eq!(added.new_no, Some(2));

        let context = diff
            .lines
            .iter()
            .find(|line| line.text == "three")
            .expect("context line");
        assert_eq!(context.kind, DiffLineKind::Context);
        assert_eq!(context.old_no, Some(3));
        assert_eq!(context.new_no, Some(3));
        assert_eq!(diff.old_line_count, 3);
        assert_eq!(diff.new_line_count, 4);
    }

    #[test]
    fn intraline_pairs_changed_words_inside_an_edit_block() {
        let diff = build_file_diff(
            &change("/src/app.rs", "edit", None),
            FileContent::text("let total = old_count + 1;\n"),
            FileContent::text("let total = new_count + 1;\n"),
        );
        let removed = diff
            .lines
            .iter()
            .find(|line| line.kind == DiffLineKind::Removed)
            .expect("removed line");
        let added = diff
            .lines
            .iter()
            .find(|line| line.kind == DiffLineKind::Added)
            .expect("added line");
        assert_eq!(removed.intraline.len(), 1);
        assert_eq!(added.intraline.len(), 1);
        let old_span = removed.intraline[0];
        let new_span = added.intraline[0];
        assert_eq!(
            &removed.text[old_span.start as usize..old_span.end as usize],
            "old_count"
        );
        assert_eq!(
            &added.text[new_span.start as usize..new_span.end as usize],
            "new_count"
        );
        assert_eq!(removed.text, "let total = old_count + 1;");
        assert!(
            diff.lines
                .iter()
                .filter(|line| line.kind == DiffLineKind::Context)
                .all(|line| line.intraline.is_empty()),
            "unchanged context rows never carry word spans"
        );
    }

    #[test]
    fn intraline_pairs_multiline_blocks_by_index() {
        let diff = build_file_diff(
            &change("/src/app.rs", "edit", None),
            FileContent::text("alpha one\nbeta two\n"),
            FileContent::text("alpha ONE\nbeta TWO\n"),
        );
        let removed: Vec<&DiffLine> = diff
            .lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Removed)
            .collect();
        let added: Vec<&DiffLine> = diff
            .lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Added)
            .collect();
        assert_eq!(removed.len(), 2);
        assert_eq!(added.len(), 2);
        for (old, new) in removed.iter().zip(added.iter()) {
            assert_eq!(old.intraline.len(), 1, "{}", old.text);
            assert_eq!(new.intraline.len(), 1, "{}", new.text);
            assert_eq!(
                &old.text[old.intraline[0].start as usize..old.intraline[0].end as usize],
                old.text.split_once(' ').expect("old word").1
            );
            assert_eq!(
                &new.text[new.intraline[0].start as usize..new.intraline[0].end as usize],
                new.text.split_once(' ').expect("new word").1
            );
        }
    }

    #[test]
    fn intraline_leaves_extra_lines_on_the_longer_side_plain() {
        let diff = build_file_diff(
            &change("/src/app.rs", "edit", None),
            FileContent::text("keep old\n"),
            FileContent::text("keep new\nextra one\nextra two\n"),
        );
        let removed: Vec<&DiffLine> = diff
            .lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Removed)
            .collect();
        let added: Vec<&DiffLine> = diff
            .lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Added)
            .collect();
        assert_eq!(removed.len(), 1);
        assert_eq!(added.len(), 3);
        assert_eq!(removed[0].intraline.len(), 1);
        assert_eq!(added[0].intraline.len(), 1, "first pair is emphasised");
        assert!(
            added[1].intraline.is_empty() && added[2].intraline.is_empty(),
            "extra added lines keep only the line-level tint"
        );
    }

    #[test]
    fn intraline_is_absent_for_pure_additions_and_deletions() {
        let added = build_file_diff(
            &change("/new.txt", "add", None),
            FileContent::empty(),
            FileContent::text("alpha\nbeta\n"),
        );
        assert!(added.lines.iter().all(|line| line.intraline.is_empty()));

        let deleted = build_file_diff(
            &change("/old.txt", "delete", Some("/old.txt")),
            FileContent::text("alpha\nbeta\n"),
            FileContent::empty(),
        );
        assert!(deleted.lines.iter().all(|line| line.intraline.is_empty()));
    }

    #[test]
    fn intraline_spans_stay_on_utf8_boundaries() {
        let diff = build_file_diff(
            &change("/src/i18n.rs", "edit", None),
            FileContent::text("const GRÜSSE = \"héllo wörld 你好\";\n"),
            FileContent::text("const GRÜSSE = \"héllo wérld 您好\";\n"),
        );
        let changed: Vec<&DiffLine> = diff
            .lines
            .iter()
            .filter(|line| !line.intraline.is_empty())
            .collect();
        assert_eq!(changed.len(), 2, "both paired sides carry spans");
        for line in changed {
            for span in &line.intraline {
                assert!(
                    line.text.is_char_boundary(span.start as usize)
                        && line.text.is_char_boundary(span.end as usize),
                    "{}: {span:?}",
                    line.text
                );
                assert!(
                    !line.text[span.start as usize..span.end as usize]
                        .trim()
                        .is_empty()
                );
            }
        }
    }

    #[test]
    fn intraline_is_absent_when_only_whitespace_changes() {
        let diff = build_file_diff(
            &change("/src/app.rs", "edit", None),
            FileContent::text("let  value = 1;\n"),
            FileContent::text("let value = 1;\n"),
        );
        assert!(diff.lines.iter().all(|line| line.intraline.is_empty()));
    }

    #[test]
    fn ignoring_whitespace_keeps_spans_on_the_remaining_pairs() {
        let lines = vec![
            DiffLine {
                kind: DiffLineKind::Removed,
                old_no: Some(1),
                text: "let a = 1;".into(),
                intraline: vec![DiffSpan { start: 8, end: 9 }],
                ..DiffLine::default()
            },
            DiffLine {
                kind: DiffLineKind::Added,
                new_no: Some(1),
                text: "let a = 2;".into(),
                intraline: vec![DiffSpan { start: 8, end: 9 }],
                ..DiffLine::default()
            },
            DiffLine {
                kind: DiffLineKind::Removed,
                old_no: Some(2),
                text: "let b = 1;".into(),
                intraline: vec![DiffSpan { start: 8, end: 9 }],
                ..DiffLine::default()
            },
            DiffLine {
                kind: DiffLineKind::Added,
                new_no: Some(2),
                text: "let  b = 1;".into(),
                intraline: vec![DiffSpan { start: 9, end: 10 }],
                ..DiffLine::default()
            },
        ];
        let ignored = ignore_whitespace_lines(&lines);
        assert_eq!(
            ignored.len(),
            3,
            "only the whitespace-only pair becomes context"
        );
        assert_eq!(ignored[0].kind, DiffLineKind::Removed);
        assert_eq!(ignored[0].intraline.len(), 1);
        assert_eq!(ignored[1].kind, DiffLineKind::Added);
        assert_eq!(ignored[1].intraline.len(), 1);
        assert_eq!(ignored[2].kind, DiffLineKind::Context);
        assert!(ignored[2].intraline.is_empty());
    }

    #[test]
    fn change_map_merges_consecutive_runs_and_uses_file_line_range() {
        let lines = vec![
            DiffLine {
                kind: DiffLineKind::Hunk,
                ..DiffLine::default()
            },
            DiffLine {
                kind: DiffLineKind::Removed,
                old_no: Some(10),
                ..DiffLine::default()
            },
            DiffLine {
                kind: DiffLineKind::Removed,
                old_no: Some(11),
                ..DiffLine::default()
            },
            DiffLine {
                kind: DiffLineKind::Added,
                new_no: Some(50),
                ..DiffLine::default()
            },
            DiffLine {
                kind: DiffLineKind::Added,
                new_no: Some(51),
                ..DiffLine::default()
            },
            DiffLine {
                kind: DiffLineKind::Added,
                new_no: Some(52),
                ..DiffLine::default()
            },
            DiffLine {
                kind: DiffLineKind::Added,
                new_no: Some(90),
                ..DiffLine::default()
            },
        ];
        let markers = change_map_markers(&lines, 100, 120);
        assert_eq!(markers.len(), 3);
        assert_eq!(
            (markers[0].kind, markers[0].first_line, markers[0].last_line),
            (DiffLineKind::Removed, 10, 11)
        );
        assert!((markers[0].start - 9.0 / 120.0).abs() < 1e-5);
        assert!((markers[0].end - 11.0 / 120.0).abs() < 1e-5);

        let added = &markers[1];
        assert_eq!(
            (added.kind, added.first_line, added.last_line),
            (DiffLineKind::Added, 50, 52)
        );
        assert!(added.start > markers[0].start);
        assert!((added.start - 49.0 / 120.0).abs() < 1e-5);
        assert!((added.end - 52.0 / 120.0).abs() < 1e-5);
        assert!(
            markers[2].start > added.start,
            "positions increase with line number"
        );
    }

    #[test]
    fn change_map_falls_back_to_observed_line_numbers() {
        let lines = vec![DiffLine {
            kind: DiffLineKind::Added,
            new_no: Some(40),
            ..DiffLine::default()
        }];
        let markers = change_map_markers(&lines, 0, 0);
        assert_eq!(markers.len(), 1);
        assert!((markers[0].start - 39.0 / 40.0).abs() < 1e-5);
        assert!((markers[0].end - 1.0).abs() < 1e-5);
    }

    #[test]
    fn change_map_is_bounded_for_large_diffs() {
        let mut lines = Vec::new();
        for index in 0..400u32 {
            lines.push(DiffLine {
                kind: DiffLineKind::Removed,
                old_no: Some(index * 3 + 1),
                ..DiffLine::default()
            });
            lines.push(DiffLine {
                kind: DiffLineKind::Added,
                new_no: Some(index * 3 + 2),
                ..DiffLine::default()
            });
        }
        let markers = change_map_markers(&lines, 1_200, 1_200);
        assert!(
            markers.len() <= MAX_CHANGE_MAP_MARKERS,
            "{} markers",
            markers.len()
        );
        assert!(markers.iter().all(|marker| {
            marker.start <= marker.end
                && (0.0..=1.0).contains(&marker.start)
                && (0.0..=1.0).contains(&marker.end)
        }));
        for kind in [DiffLineKind::Added, DiffLineKind::Removed] {
            let starts: Vec<f32> = markers
                .iter()
                .filter(|marker| marker.kind == kind)
                .map(|marker| marker.start)
                .collect();
            assert!(
                starts.windows(2).all(|pair| pair[0] <= pair[1]),
                "bucketed {kind:?} markers keep file order"
            );
        }
    }

    #[test]
    fn added_files_have_no_old_side_and_deleted_files_have_no_new_side() {
        let added = build_file_diff(
            &change("/new.txt", "add", None),
            FileContent::empty(),
            FileContent::text("hello\n"),
        );
        assert_eq!(added.additions, 1);
        assert_eq!(added.deletions, 0);
        assert_eq!(added.lines[0].text, "@@ -0,0 +1,1 @@");

        let deleted = build_file_diff(
            &change("/old.txt", "delete", Some("/old.txt")),
            FileContent::text("bye\n"),
            FileContent::empty(),
        );
        assert_eq!(deleted.additions, 0);
        assert_eq!(deleted.deletions, 1);
        assert_eq!(deleted.old_path, None, "same-path delete is not a rename");
    }

    #[test]
    fn rename_keeps_the_old_path_and_binary_files_are_not_diffed() {
        let renamed = change("/src/new.rs", "rename", Some("/src/old.rs"));
        assert!(renamed.renamed());
        assert_eq!(renamed.label(), "R");
        assert_eq!(renamed.old_path(), Some("src/old.rs"));
        let diff = build_file_diff(
            &renamed,
            FileContent::text("same\n"),
            FileContent::text("same\n"),
        );
        assert_eq!(diff.old_path.as_deref(), Some("src/old.rs"));
        assert_eq!(diff.additions, 0);

        let binary = build_file_diff(
            &change("/assets/logo.png", "edit", None),
            FileContent::empty(),
            FileContent::empty(),
        );
        assert!(binary.binary);
        assert!(binary.note.is_some());
    }

    #[test]
    fn missing_content_is_not_mistaken_for_an_added_file() {
        let diff = build_file_diff(
            &change("/src/app.rs", "edit", None),
            FileContent::missing(),
            FileContent::text("new\n"),
        );
        assert!(diff.lines.is_empty());
        assert_eq!(diff.additions, 0);
        assert!(diff.note.unwrap().contains("unavailable"));
    }

    #[test]
    fn oversized_content_is_reported_and_never_diffed() {
        let too_long = "line\n".repeat(MAX_FILE_LINES + 10);
        let content = content_from_text("/big.txt", too_long);
        assert!(content.too_large);
        assert!(content.text.is_none());
        let diff = build_file_diff(
            &change("/big.txt", "edit", None),
            content,
            FileContent::empty(),
        );
        assert!(diff.too_large);
        assert!(diff.note.unwrap().contains("more than"));
    }

    #[test]
    fn binary_detection_handles_nul_and_common_extensions() {
        assert!(looks_binary("hello\0world"));
        assert!(!looks_binary("hello\nworld\n"));
        assert!(is_binary_path("image.PNG"));
        assert!(is_binary_path("archive.tar.gz"));
        assert!(!is_binary_path("src/main.rs"));
    }

    #[test]
    fn raster_extensions_are_previewable_and_svg_is_not() {
        for path in [
            "logo.png",
            "/assets/Cover.JPG",
            "photo.jpeg",
            "anim.gif",
            "shot.webp",
            "old.bmp",
        ] {
            assert!(is_image_path(path), "{path}");
        }
        for path in [
            "icon.svg",
            "icon.SVGZ",
            "photo.ico",
            "notes.txt",
            "Makefile",
            "",
        ] {
            assert!(!is_image_path(path), "{path}");
        }
        assert_eq!(image_format_label("logo.PNG"), Some("PNG"));
        assert_eq!(image_format_label("photo.jpeg"), Some("JPEG"));
        assert_eq!(image_format_label("shot.webp"), Some("WebP"));
        assert_eq!(image_format_label("icon.svg"), None);
    }

    #[test]
    fn image_magic_rejects_text_and_accepts_common_raster_headers() {
        assert!(looks_like_image(&[
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00
        ]));
        assert!(looks_like_image(&[0xFF, 0xD8, 0xFF, 0xE0]));
        assert!(looks_like_image(b"GIF89a...."));
        assert!(looks_like_image(b"RIFF\x00\x00\x00\x00WEBPVP8 "));
        assert!(looks_like_image(b"BM\x00\x00"));
        assert!(!looks_like_image(b"<!doctype html>"));
        assert!(!looks_like_image(b"{\"message\":\"denied\"}"));
        assert!(!looks_like_image(b""));
    }

    #[test]
    fn image_previews_are_not_text_prefetched() {
        let image = change("/assets/logo.png", "edit", None);
        assert!(is_image_path(&image.path));
        assert!(prefetch_candidates(std::slice::from_ref(&image), 8).is_empty());
    }

    #[test]
    fn prefetch_candidates_skip_folders_and_binary_paths_and_stay_bounded() {
        let mut files = vec![
            PrChange {
                path: "/src/Foo.cs".into(),
                change_type: "edit".into(),
                ..PrChange::default()
            },
            PrChange {
                path: "/assets".into(),
                change_type: "edit".into(),
                is_folder: true,
                ..PrChange::default()
            },
            PrChange {
                path: "/assets/logo.png".into(),
                change_type: "edit".into(),
                ..PrChange::default()
            },
            PrChange {
                path: "/src/Bar.cs".into(),
                change_type: "add".into(),
                is_binary: Some(true),
                ..PrChange::default()
            },
            PrChange {
                path: "/src/Baz.cs".into(),
                change_type: "edit".into(),
                ..PrChange::default()
            },
            PrChange {
                path: "/src/Qux.cs".into(),
                change_type: "delete".into(),
                ..PrChange::default()
            },
        ];
        let candidates = prefetch_candidates(&files, 8);
        assert_eq!(
            candidates
                .iter()
                .map(|change| change.display_path())
                .collect::<Vec<_>>(),
            vec!["src/Foo.cs", "src/Baz.cs", "src/Qux.cs"]
        );
        assert_eq!(prefetch_candidates(&files, 2).len(), 2);

        files[0].is_binary = Some(true);
        assert!(
            prefetch_candidates(&files, 8)
                .iter()
                .all(|change| change.display_path() != "src/Foo.cs")
        );
    }

    #[test]
    fn rendering_is_capped_but_statistics_stay_complete() {
        let old = (0..MAX_DIFF_LINES + 400)
            .map(|i| format!("old {i}\n"))
            .collect::<String>();
        let new = (0..MAX_DIFF_LINES + 400)
            .map(|i| format!("new {i}\n"))
            .collect::<String>();
        let diff = build_file_diff(
            &change("/large.txt", "edit", None),
            FileContent::text(old),
            FileContent::text(new),
        );
        assert_eq!(diff.additions, MAX_DIFF_LINES + 400);
        assert_eq!(diff.deletions, MAX_DIFF_LINES + 400);
        assert!(diff.truncated);
        assert!(diff.lines.len() <= MAX_DIFF_LINES + 1);
    }

    #[test]
    fn changed_tree_groups_folders_first_and_respects_collapse() {
        let files = vec![
            change("/README.md", "edit", None),
            change("/src/b/Two.cs", "edit", None),
            change("/src/a/One.cs", "edit", None),
            change("/src/Catalog.Api/Program.cs", "edit", None),
        ];
        let expanded = HashSet::new();
        let tree = changed_file_tree(&files, &expanded, "", MAX_CHANGED_TREE_ROWS);
        let rows: Vec<(&str, usize, bool)> = tree
            .rows
            .iter()
            .map(|row| (row.path.as_str(), row.depth, row.is_folder))
            .collect();
        assert_eq!(
            rows,
            vec![("/src", 0, true), ("/README.md", 0, false),],
            "folders come before root files and stay collapsed by default"
        );
        let src = &tree.rows[0];
        assert_eq!(src.file_count, 3);
        assert!(!src.expanded);

        let mut expanded = HashSet::new();
        expanded.insert("/src".into());
        expanded.insert("/src/a".into());
        let tree = changed_file_tree(&files, &expanded, "", MAX_CHANGED_TREE_ROWS);
        let rows: Vec<(&str, usize)> = tree
            .rows
            .iter()
            .map(|row| (row.path.as_str(), row.depth))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("/src", 0),
                ("/src/a", 1),
                ("/src/a/One.cs", 2),
                ("/src/b", 1),
                ("/src/Catalog.Api", 1),
                ("/README.md", 0),
            ],
            "expanded folders interleave folders first and files last"
        );
        assert_eq!(tree.rows[2].file_index, Some(2));
    }

    #[test]
    fn changed_tree_filter_expands_matches_and_drops_other_files() {
        let files = vec![
            change("/src/Catalog.Api/Program.cs", "edit", None),
            change("/src/Catalog.Modules/Gastro/GastroModule.cs", "add", None),
            change("/docs/readme.md", "edit", None),
        ];
        let tree = changed_file_tree(
            &files,
            &HashSet::new(),
            "gastromodule",
            MAX_CHANGED_TREE_ROWS,
        );
        let rows: Vec<(&str, bool)> = tree
            .rows
            .iter()
            .map(|row| (row.path.as_str(), row.is_folder))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("/src", true),
                ("/src/Catalog.Modules", true),
                ("/src/Catalog.Modules/Gastro", true),
                ("/src/Catalog.Modules/Gastro/GastroModule.cs", false),
            ],
            "matched files keep their folder chain expanded"
        );
        assert!(
            tree.rows
                .iter()
                .filter(|row| row.is_folder)
                .all(|row| row.expanded)
        );
        assert_eq!(tree.rows[0].file_count, 1);

        let tree = changed_file_tree(&files, &HashSet::new(), "deleted", MAX_CHANGED_TREE_ROWS);
        assert!(tree.rows.is_empty(), "a filter can match no files");
    }

    #[test]
    fn changed_tree_caps_rows_without_losing_the_file_count() {
        let files: Vec<PrChange> = (0..20)
            .map(|index| {
                change(
                    &format!("/src/group{}/file{index}.rs", index % 4),
                    "edit",
                    None,
                )
            })
            .collect();
        let mut expanded = HashSet::new();
        expanded.insert("/src".into());
        for group in 0..4 {
            expanded.insert(format!("/src/group{group}"));
        }
        let tree = changed_file_tree(&files, &expanded, "", 9);
        assert_eq!(tree.rows.len(), 9);
        assert!(tree.truncated);
    }

    #[test]
    fn whole_file_side_defaults_and_paths_handle_add_delete_and_rename() {
        let modified = change("/src/app.rs", "edit", None);
        assert_eq!(modified.default_file_side(), FileSide::Source);
        assert_eq!(modified.side_path(FileSide::Source), Some("/src/app.rs"));
        assert_eq!(modified.side_path(FileSide::Base), Some("/src/app.rs"));

        let added = change("/src/new.rs", "add", None);
        assert_eq!(added.default_file_side(), FileSide::Source);
        assert_eq!(added.side_path(FileSide::Source), Some("/src/new.rs"));
        assert_eq!(added.side_path(FileSide::Base), None);

        let deleted = change("/src/gone.rs", "delete", Some("/src/gone.rs"));
        assert_eq!(deleted.default_file_side(), FileSide::Base);
        assert_eq!(deleted.side_path(FileSide::Source), None);
        assert_eq!(deleted.side_path(FileSide::Base), Some("/src/gone.rs"));

        let renamed = change("/src/new.rs", "rename", Some("/src/old.rs"));
        assert_eq!(renamed.default_file_side(), FileSide::Source);
        assert_eq!(renamed.side_path(FileSide::Source), Some("/src/new.rs"));
        assert_eq!(renamed.side_path(FileSide::Base), Some("/src/old.rs"));

        let folder = PrChange {
            path: "/src".into(),
            is_folder: true,
            ..PrChange::default()
        };
        assert_eq!(folder.side_path(FileSide::Source), None);
    }

    #[test]
    fn split_is_available_only_when_both_sides_exist() {
        assert!(change("/src/app.rs", "edit", None).split_available());
        assert!(change("/src/new.rs", "rename", Some("/src/old.rs")).split_available());
        assert!(!change("/src/new.rs", "add", None).split_available());
        assert!(!change("/src/gone.rs", "delete", Some("/src/gone.rs")).split_available());
        assert!(
            !change("", "edit", None).split_available(),
            "an empty path has no readable side"
        );

        let folder = PrChange {
            path: "/src".into(),
            change_type: "edit".into(),
            is_folder: true,
            ..PrChange::default()
        };
        assert!(!folder.split_available());
    }

    fn diff_row(kind: DiffLineKind, old_no: Option<u32>, new_no: Option<u32>) -> DiffLine {
        DiffLine {
            kind,
            old_no,
            new_no,
            ..DiffLine::default()
        }
    }

    fn first_diff_fixture(lines: Vec<DiffLine>) -> FileDiff {
        let additions = lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Added)
            .count();
        let deletions = lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Removed)
            .count();
        FileDiff {
            path: "src/app.rs".into(),
            lines,
            additions,
            deletions,
            old_line_count: 120,
            new_line_count: 120,
            ..FileDiff::default()
        }
    }

    #[test]
    fn first_changed_line_picks_each_sides_changed_line_and_maps_pure_changes() {
        let mixed = first_diff_fixture(vec![
            diff_row(DiffLineKind::Hunk, None, None),
            diff_row(DiffLineKind::Context, Some(84), Some(84)),
            diff_row(DiffLineKind::Removed, Some(85), None),
            diff_row(DiffLineKind::Added, None, Some(84)),
            diff_row(DiffLineKind::Context, Some(86), Some(85)),
        ]);
        assert_eq!(first_changed_line(&mixed, FileSide::Source), Some(84));
        assert_eq!(first_changed_line(&mixed, FileSide::Base), Some(85));

        let pure_deletion = first_diff_fixture(vec![
            diff_row(DiffLineKind::Hunk, None, None),
            diff_row(DiffLineKind::Context, Some(84), Some(84)),
            diff_row(DiffLineKind::Removed, Some(85), None),
            diff_row(DiffLineKind::Removed, Some(86), None),
            diff_row(DiffLineKind::Context, Some(87), Some(85)),
        ]);
        assert_eq!(first_changed_line(&pure_deletion, FileSide::Base), Some(85));
        assert_eq!(
            first_changed_line(&pure_deletion, FileSide::Source),
            Some(85),
            "a pure deletion in Source maps to the next source context line at that location"
        );

        let pure_addition = first_diff_fixture(vec![
            diff_row(DiffLineKind::Hunk, None, None),
            diff_row(DiffLineKind::Context, Some(84), Some(84)),
            diff_row(DiffLineKind::Added, None, Some(85)),
            diff_row(DiffLineKind::Added, None, Some(86)),
            diff_row(DiffLineKind::Context, Some(85), Some(87)),
        ]);
        assert_eq!(
            first_changed_line(&pure_addition, FileSide::Source),
            Some(85)
        );
        assert_eq!(
            first_changed_line(&pure_addition, FileSide::Base),
            Some(85),
            "a pure addition in Base maps to the next base context line at that location"
        );

        let deletion_at_end = first_diff_fixture(vec![
            diff_row(DiffLineKind::Hunk, None, None),
            diff_row(DiffLineKind::Context, Some(84), Some(84)),
            diff_row(DiffLineKind::Removed, Some(85), None),
        ]);
        assert_eq!(
            first_changed_line(&deletion_at_end, FileSide::Source),
            Some(84),
            "with no following context, the previous source line is the nearest position"
        );
    }

    #[test]
    fn first_changed_line_is_safe_for_untrusted_and_empty_diffs() {
        let context_only = first_diff_fixture(vec![
            diff_row(DiffLineKind::Hunk, None, None),
            diff_row(DiffLineKind::Context, Some(1), Some(1)),
        ]);
        assert_eq!(first_changed_line(&context_only, FileSide::Source), None);
        assert_eq!(first_changed_line(&context_only, FileSide::Base), None);

        let hunk_only = first_diff_fixture(vec![diff_row(DiffLineKind::Hunk, None, None)]);
        assert_eq!(first_changed_line(&hunk_only, FileSide::Source), None);

        let empty = FileDiff::default();
        assert_eq!(first_changed_line(&empty, FileSide::Source), None);
        assert_eq!(first_changed_line(&empty, FileSide::Base), None);

        let line = diff_row(DiffLineKind::Added, None, Some(42));
        for flag in ["binary", "too_large", "truncated"] {
            let mut diff = first_diff_fixture(vec![line.clone()]);
            match flag {
                "binary" => diff.binary = true,
                "too_large" => diff.too_large = true,
                _ => diff.truncated = true,
            }
            assert_eq!(
                first_changed_line(&diff, FileSide::Source),
                None,
                "{flag} diffs have no trustworthy target"
            );
            assert_eq!(
                first_changed_split_row(&diff, 120, 120),
                None,
                "{flag} split diff has no target row"
            );
        }

        let missing_number = first_diff_fixture(vec![
            diff_row(DiffLineKind::Removed, None, None),
            diff_row(DiffLineKind::Added, None, None),
        ]);
        assert_eq!(first_changed_line(&missing_number, FileSide::Source), None);
        assert_eq!(first_changed_line(&missing_number, FileSide::Base), None);
        assert_eq!(first_changed_split_row(&missing_number, 120, 120), None);
    }

    #[test]
    fn first_changed_split_row_uses_diff_alignment_and_respects_the_preview_cap() {
        let replacement = first_diff_fixture(vec![
            diff_row(DiffLineKind::Hunk, None, None),
            diff_row(DiffLineKind::Context, Some(1), Some(1)),
            diff_row(DiffLineKind::Context, Some(2), Some(2)),
            diff_row(DiffLineKind::Removed, Some(3), None),
            diff_row(DiffLineKind::Removed, Some(4), None),
            diff_row(DiffLineKind::Added, None, Some(3)),
            diff_row(DiffLineKind::Added, None, Some(4)),
            diff_row(DiffLineKind::Added, None, Some(5)),
            diff_row(DiffLineKind::Context, Some(5), Some(6)),
        ]);
        assert_eq!(first_changed_split_row(&replacement, 120, 120), Some(2));
        assert_eq!(
            first_changed_split_row(&replacement, 2, 120),
            Some(2),
            "a Source-only row still anchors when the Base preview ends first"
        );
        assert_eq!(
            first_changed_split_row(&replacement, 2, 2),
            None,
            "a first change beyond both rendered previews is not targeted"
        );

        let pure_deletion = first_diff_fixture(vec![
            diff_row(DiffLineKind::Hunk, None, None),
            diff_row(DiffLineKind::Context, Some(1), Some(1)),
            diff_row(DiffLineKind::Removed, Some(2), None),
            diff_row(DiffLineKind::Context, Some(3), Some(2)),
        ]);
        assert_eq!(first_changed_split_row(&pure_deletion, 3, 2), Some(1));
        assert_eq!(
            first_changed_split_row(&pure_deletion, 1, 2),
            None,
            "a deleted Base line past the preview cap is not targeted"
        );
    }

    #[test]
    fn change_blocks_group_contiguous_edits_and_split_rows_pair_them() {
        let lines = vec![
            diff_row(DiffLineKind::Hunk, None, None),
            diff_row(DiffLineKind::Context, Some(1), Some(1)),
            diff_row(DiffLineKind::Removed, Some(2), None),
            diff_row(DiffLineKind::Removed, Some(3), None),
            diff_row(DiffLineKind::Added, None, Some(2)),
            diff_row(DiffLineKind::Context, Some(4), Some(3)),
            diff_row(DiffLineKind::Added, None, Some(4)),
            diff_row(DiffLineKind::Context, Some(5), Some(5)),
            diff_row(DiffLineKind::Hunk, None, None),
            diff_row(DiffLineKind::Removed, Some(9), None),
            diff_row(DiffLineKind::Added, None, Some(9)),
        ];
        let blocks = change_blocks(&lines);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].start, 2);
        assert_eq!(blocks[0].end, 5);
        assert_eq!(blocks[0].old_line, Some(2));
        assert_eq!(blocks[0].new_line, Some(2));
        assert_eq!(blocks[1].start, 6);
        assert_eq!(blocks[1].end, 7);
        assert_eq!(blocks[1].old_line, None);
        assert_eq!(blocks[1].new_line, Some(4));
        assert_eq!(blocks[2].old_line, Some(9));
        assert_eq!(blocks[2].new_line, Some(9));
        assert!(change_blocks(&lines[..2]).is_empty());

        assert_eq!(split_row_index_for_line(&lines, 2), Some(2));
        assert_eq!(
            split_row_index_for_line(&lines, 3),
            Some(3),
            "the second removed line pairs in the next split row"
        );
        assert_eq!(split_row_index_for_line(&lines, 6), Some(5));
        assert_eq!(split_row_index_for_line(&lines, 9), Some(8));
        assert_eq!(split_row_index_for_line(&lines, 99), None);
    }

    #[test]
    fn change_block_targets_map_to_whole_file_lines_and_split_rows() {
        let diff = first_diff_fixture(vec![
            diff_row(DiffLineKind::Hunk, None, None),
            diff_row(DiffLineKind::Context, Some(1), Some(1)),
            diff_row(DiffLineKind::Context, Some(2), Some(2)),
            diff_row(DiffLineKind::Removed, Some(3), None),
            diff_row(DiffLineKind::Removed, Some(4), None),
            diff_row(DiffLineKind::Added, None, Some(3)),
            diff_row(DiffLineKind::Context, Some(5), Some(4)),
            diff_row(DiffLineKind::Added, None, Some(5)),
            diff_row(DiffLineKind::Context, Some(6), Some(6)),
        ]);
        let blocks = change_blocks(&diff.lines);
        assert_eq!(blocks.len(), 2);
        assert_eq!(
            change_block_line(&diff, &blocks[0], FileSide::Source, 20),
            Some(3)
        );
        assert_eq!(
            change_block_line(&diff, &blocks[0], FileSide::Base, 20),
            Some(3)
        );
        assert_eq!(
            change_block_line(&diff, &blocks[0], FileSide::Source, 2),
            None,
            "a target past the rendered preview is skipped"
        );
        assert_eq!(
            change_block_line(&diff, &blocks[1], FileSide::Base, 20),
            Some(6),
            "Base maps a pure Source addition to the nearest Base context"
        );
        assert_eq!(change_block_split_row(&diff, &blocks[0], 10, 10), Some(2));
        assert_eq!(
            change_block_split_row(&diff, &blocks[1], 10, 10),
            Some(5),
            "a pure addition targets its paired Source split row"
        );

        let pure_deletion = first_diff_fixture(vec![
            diff_row(DiffLineKind::Hunk, None, None),
            diff_row(DiffLineKind::Context, Some(1), Some(1)),
            diff_row(DiffLineKind::Removed, Some(2), None),
            diff_row(DiffLineKind::Context, Some(3), Some(2)),
        ]);
        let deletion = change_blocks(&pure_deletion.lines)[0];
        assert_eq!(
            change_block_line(&pure_deletion, &deletion, FileSide::Source, 20),
            Some(2),
            "Source maps a removed-only block to the nearest Source context"
        );

        let mut binary = diff;
        binary.binary = true;
        assert_eq!(
            change_block_line(&binary, &blocks[0], FileSide::Source, 20),
            None
        );
        assert_eq!(change_block_split_row(&binary, &blocks[0], 10, 10), None);
    }

    #[test]
    fn file_content_request_reads_the_selected_side_commit() {
        let iteration = PrIteration {
            id: 3,
            source_commit: "source123".into(),
            target_commit: "target456".into(),
            ..PrIteration::default()
        };
        let renamed = change("/src/new.rs", "rename", Some("/src/old.rs"));
        assert_eq!(
            file_content_request(&renamed, &iteration, FileSide::Source),
            Some(("/src/new.rs", "source123"))
        );
        assert_eq!(
            file_content_request(&renamed, &iteration, FileSide::Base),
            Some(("/src/old.rs", "target456")),
            "without a common commit the target commit is the legacy fallback"
        );

        let added = change("/src/new.rs", "add", None);
        assert_eq!(
            file_content_request(&added, &iteration, FileSide::Base),
            None
        );
        let deleted = change("/src/gone.rs", "delete", Some("/src/gone.rs"));
        assert_eq!(
            file_content_request(&deleted, &iteration, FileSide::Source),
            None
        );
        assert_eq!(
            file_content_request(&deleted, &iteration, FileSide::Base),
            Some(("/src/gone.rs", "target456"))
        );
    }

    #[test]
    fn cumulative_file_request_prefers_merge_base_over_target_tip() {
        let iteration = PrIteration {
            id: 3,
            source_commit: "source".into(),
            target_commit: "target-tip".into(),
            common_commit: "merge-base".into(),
            ..PrIteration::default()
        };
        let edited = change("/src/DeploymentJob.cs", "edit", None);
        assert_eq!(
            file_content_request(&edited, &iteration, FileSide::Source),
            Some(("/src/DeploymentJob.cs", "source"))
        );
        assert_eq!(
            file_content_request(&edited, &iteration, FileSide::Base),
            Some(("/src/DeploymentJob.cs", "merge-base")),
            "Azure's cumulative diff compares against the merge base, not the target tip"
        );

        let partial_scope = PrIteration {
            common_commit: "previous-source".into(),
            ..iteration
        };
        assert_eq!(
            file_content_request(&edited, &partial_scope, FileSide::Base),
            Some(("/src/DeploymentJob.cs", "previous-source")),
            "a partial update scope compares against the previous push's source"
        );
    }

    #[test]
    fn merge_base_diff_excludes_target_branch_only_changes() {
        let iteration = PrIteration {
            id: 3,
            source_commit: "source".into(),
            target_commit: "target-tip".into(),
            common_commit: "merge-base".into(),
            created: String::new(),
        };
        let merge_base = "line 1\nline 2\nline 3\n.AddStep<Old>(1310);\n}\n";
        let target_tip = "line 1\ntarget branch edit\nline 3\n.AddStep<Old>(1310);\n}\n";
        let source = "line 1\nline 2\nline 3\n.AddStep<Old>(1310)\n.AddStep<New>(1320);\n}\n";
        let edited = change("/src/DeploymentJob.cs", "edit", None);

        let (base_path, base_commit) =
            file_content_request(&edited, &iteration, FileSide::Base).expect("base request");
        let old = match base_commit {
            "merge-base" => FileContent::text(merge_base),
            "target-tip" => FileContent::text(target_tip),
            other => panic!("unexpected base commit {other}"),
        };
        assert_eq!(base_path, "/src/DeploymentJob.cs");
        let diff = build_file_diff(&edited, old, FileContent::text(source));
        assert_eq!(diff.additions, 2);
        assert_eq!(diff.deletions, 1);
        assert!(
            diff.lines
                .iter()
                .all(|line| !line.text.contains("target branch edit")),
            "target-branch-only edits must not leak into the PR diff"
        );
    }
}
