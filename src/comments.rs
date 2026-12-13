//! Pull-request comment threads.
//!
//! Threads are read with `GET .../pullRequests/{id}/threads`. Posting a comment, replying or
//! changing a thread's status is a write and only happens when the user explicitly submits the
//! composer or presses a thread action: the request bodies are built here so they can be
//! unit-tested without a network. Deleted comments are discarded while parsing; empty threads and
//! deleted threads never reach the viewer.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Which side of the diff a thread belongs to. Azure DevOps calls the target side `right` and the
/// base side `left`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentSide {
    Left,
    Right,
}

/// A normalized location for a line thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadAnchor {
    /// Path without the leading slash, matching [`crate::diff::PrChange::display_path`].
    pub path: String,
    pub side: CommentSide,
    pub line: u32,
    /// The last line of a multi-line range; equals `line` for a single-line thread.
    pub end_line: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrThreadAuthor {
    pub display_name: Option<String>,
    pub unique_name: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrThreadComment {
    #[serde(default)]
    pub id: i64,
    pub parent_comment_id: Option<i64>,
    pub author: Option<PrThreadAuthor>,
    pub content: Option<String>,
    pub published_date: Option<String>,
    pub last_updated_date: Option<String>,
    #[serde(default)]
    pub is_deleted: bool,
}

impl PrThreadComment {
    pub fn author_name(&self) -> String {
        let author = self.author.as_ref();
        author
            .and_then(|author| {
                author
                    .display_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .or_else(|| {
                        author
                            .unique_name
                            .as_deref()
                            .map(str::trim)
                            .filter(|name| !name.is_empty())
                    })
            })
            .unwrap_or("Unknown")
            .to_string()
    }

    pub fn author_initials(&self) -> String {
        let name = self.author_name();
        let mut initials = name
            .split_whitespace()
            .filter_map(|part| part.chars().next())
            .take(2)
            .collect::<String>();
        if initials.is_empty() {
            initials = name.chars().take(2).collect();
        }
        initials.to_ascii_uppercase()
    }

    /// The comment body without surrounding whitespace.
    pub fn body(&self) -> &str {
        self.content.as_deref().unwrap_or_default().trim()
    }

    pub fn published_date(&self) -> Option<&str> {
        self.published_date
            .as_deref()
            .or(self.last_updated_date.as_deref())
            .filter(|value| !value.is_empty())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrLinePosition {
    pub line: Option<u32>,
    pub offset: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrThreadContext {
    pub file_path: Option<String>,
    pub left_file_start: Option<PrLinePosition>,
    pub left_file_end: Option<PrLinePosition>,
    pub right_file_start: Option<PrLinePosition>,
    pub right_file_end: Option<PrLinePosition>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrThread {
    #[serde(default)]
    pub id: i64,
    pub status: Option<String>,
    pub published_date: Option<String>,
    pub last_updated_date: Option<String>,
    #[serde(default)]
    pub is_deleted: bool,
    #[serde(default)]
    pub comments: Vec<PrThreadComment>,
    pub thread_context: Option<PrThreadContext>,
}

impl PrThread {
    /// The thread's file path without the leading slash, or `None` for a general PR thread.
    pub fn path(&self) -> Option<String> {
        normalize_path(self.thread_context.as_ref()?.file_path.as_deref()?)
    }

    /// Whether Azure DevOps reported this status, ignoring case and whitespace. A missing status
    /// is treated as `active`, matching [`Self::is_active`].
    pub fn status_is(&self, status: &str) -> bool {
        match self
            .status
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(value) => value.eq_ignore_ascii_case(status.trim()),
            None => status.trim().eq_ignore_ascii_case("active"),
        }
    }

    /// The comment a reply should attach to. Azure DevOps appends replies after the newest
    /// visible comment, so replying to the last comment keeps the thread ordered correctly.
    pub fn reply_parent(&self) -> Option<&PrThreadComment> {
        self.comments
            .iter()
            .rev()
            .find(|comment| comment.id > 0 && !comment.is_deleted)
    }

    /// The first line of the thread's diff anchor. The target (right) side wins when both sides
    /// are present, which matches how Azure DevOps renders context-line threads.
    pub fn anchor(&self) -> Option<ThreadAnchor> {
        let path = self.path()?;
        let (side, line, end_line) = self.anchor_range()?;
        Some(ThreadAnchor {
            path,
            side,
            line,
            end_line,
        })
    }

    /// The side and line range without allocating or normalizing the path. The viewer uses this
    /// while placing inline comments so a file's thread set is converted once per render.
    pub fn anchor_range(&self) -> Option<(CommentSide, u32, u32)> {
        let context = self.thread_context.as_ref()?;
        if let Some(start) = context
            .right_file_start
            .as_ref()
            .and_then(|position| position.line)
            .filter(|line| *line > 0)
        {
            let end = context
                .right_file_end
                .as_ref()
                .and_then(|position| position.line)
                .unwrap_or(start)
                .max(start);
            return Some((CommentSide::Right, start, end));
        }
        let start = context
            .left_file_start
            .as_ref()
            .and_then(|position| position.line)
            .filter(|line| *line > 0)?;
        let end = context
            .left_file_end
            .as_ref()
            .and_then(|position| position.line)
            .unwrap_or(start)
            .max(start);
        Some((CommentSide::Left, start, end))
    }

    /// A thread on a file without any line range.
    pub fn is_file_level(&self) -> bool {
        self.path().is_some() && self.anchor().is_none()
    }

    /// A thread without a `threadContext`, shown for the pull request as a whole.
    pub fn is_general(&self) -> bool {
        self.path().is_none()
    }

    pub fn status_label(&self) -> &str {
        let Some(status) = self
            .status
            .as_deref()
            .map(str::trim)
            .filter(|status| !status.is_empty())
        else {
            return if self.is_system() { "System" } else { "Active" };
        };
        match status.to_ascii_lowercase().as_str() {
            "active" => "Active",
            "resolved" => "Resolved",
            "fixed" => "Fixed",
            "wontfix" => "Won't fix",
            "closed" => "Closed",
            "pending" => "Pending",
            "bydesign" => "By design",
            _ => status,
        }
    }

    pub fn is_active(&self) -> bool {
        self.status
            .as_deref()
            .map(str::trim)
            .filter(|status| !status.is_empty())
            .is_none_or(|status| status.eq_ignore_ascii_case("active"))
            && !self.is_system()
    }

    /// Azure DevOps writes policy, ref and auto-complete notices as threads authored by this
    /// service identity. They are still shown, but labelled as system activity.
    pub fn is_system(&self) -> bool {
        self.comments.iter().any(|comment| {
            comment.author.as_ref().is_some_and(|author| {
                author.unique_name.as_deref().is_some_and(|name| {
                    name.eq_ignore_ascii_case("Microsoft.VisualStudio.Services.TFS")
                }) || author.display_name.as_deref().is_some_and(|name| {
                    name.eq_ignore_ascii_case("Microsoft.VisualStudio.Services.TFS")
                })
            })
        })
    }

    /// The newest timestamp Azure DevOps reported for the thread.
    pub fn activity_date(&self) -> Option<&str> {
        self.last_updated_date
            .as_deref()
            .filter(|value| !value.is_empty())
            .or_else(|| {
                self.published_date
                    .as_deref()
                    .filter(|value| !value.is_empty())
            })
            .or_else(|| {
                self.comments
                    .iter()
                    .filter_map(PrThreadComment::published_date)
                    .next_back()
            })
    }
}

/// Threads grouped by normalized file path, with general PR threads kept separately.
#[derive(Clone, Debug, Default)]
pub struct ThreadIndex {
    general: Vec<PrThread>,
    by_file: BTreeMap<String, Vec<PrThread>>,
}

impl ThreadIndex {
    pub fn from_threads(threads: Vec<PrThread>) -> ThreadIndex {
        let mut index = ThreadIndex::default();
        for thread in threads {
            if thread.is_general() {
                index.general.push(thread);
            } else if let Some(path) = thread.path() {
                index.by_file.entry(path).or_default().push(thread);
            }
        }
        index
    }

    pub fn total(&self) -> usize {
        self.general.len() + self.by_file.values().map(Vec::len).sum::<usize>()
    }

    pub fn general(&self) -> &[PrThread] {
        &self.general
    }

    /// Every thread, general and per-file, in stable path order.
    pub fn threads(&self) -> impl Iterator<Item = &PrThread> {
        self.general.iter().chain(self.by_file.values().flatten())
    }

    /// File groups in stable path order. General threads are kept separately.
    pub fn file_groups(&self) -> impl Iterator<Item = (&str, &[PrThread])> {
        self.by_file
            .iter()
            .map(|(path, threads)| (path.as_str(), threads.as_slice()))
    }

    /// Every thread attached to a file, including a file-level thread. Paths that are already
    /// normalized are looked up without allocating; leading slashes and stray whitespace still
    /// work for API callers.
    pub fn file_threads(&self, path: &str) -> &[PrThread] {
        if let Some(threads) = self.by_file.get(path) {
            return threads;
        }
        let trimmed = path.trim().trim_start_matches('/');
        if trimmed != path
            && let Some(threads) = self.by_file.get(trimmed)
        {
            return threads;
        }
        &[]
    }

    pub fn file_count(&self, path: &str) -> usize {
        self.file_threads(path).len()
    }

    /// Find a thread by its Azure DevOps id, across the general and per-file groups.
    pub fn thread(&self, thread_id: i64) -> Option<&PrThread> {
        self.general
            .iter()
            .chain(self.by_file.values().flatten())
            .find(|thread| thread.id == thread_id)
    }

    #[cfg(test)]
    pub fn file_level_threads(&self, path: &str) -> Vec<&PrThread> {
        self.file_threads(path)
            .iter()
            .filter(|thread| thread.is_file_level())
            .collect()
    }

    /// Threads anchored to a side and line, including multi-line ranges that cover the row.
    #[cfg(test)]
    pub fn line_threads(&self, path: &str, side: CommentSide, line: u32) -> Vec<&PrThread> {
        self.file_threads(path)
            .iter()
            .filter(|thread| {
                thread.anchor().is_some_and(|anchor| {
                    anchor.side == side && anchor.line <= line && line <= anchor.end_line
                })
            })
            .collect()
    }
}

/// Where a new comment will be attached.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ThreadTarget {
    /// No `threadContext`, a general pull-request comment.
    #[default]
    General,
    /// A `threadContext` with only `filePath`.
    File { path: String },
    /// A `threadContext` with a line range. A single-line target has `end_line == line` (a `0`
    /// end is treated as `line` so older callers keep working).
    Line {
        path: String,
        side: CommentSide,
        line: u32,
        end_line: u32,
    },
}

impl ThreadTarget {
    pub fn path(&self) -> Option<&str> {
        match self {
            ThreadTarget::General => None,
            ThreadTarget::File { path } | ThreadTarget::Line { path, .. } => Some(path),
        }
    }

    pub fn scope_label(&self) -> String {
        match self {
            ThreadTarget::General => "Pull request comment".into(),
            ThreadTarget::File { path } => format!("File · {}", file_label(path)),
            ThreadTarget::Line {
                path,
                side,
                line,
                end_line,
            } => {
                let end = if *end_line == 0 { *line } else { *end_line };
                let scope = match (side, end > *line) {
                    (CommentSide::Right, false) => format!("Line {line}"),
                    (CommentSide::Left, false) => format!("Old line {line}"),
                    (CommentSide::Right, true) => format!("Lines {line}–{end}"),
                    (CommentSide::Left, true) => format!("Old lines {line}–{end}"),
                };
                format!("{scope} · {}", file_label(path))
            }
        }
    }

    pub fn placeholder(&self) -> String {
        match self {
            ThreadTarget::General => "Comment on this pull request".into(),
            ThreadTarget::File { .. } => "Comment on file".into(),
            ThreadTarget::Line {
                side,
                line,
                end_line,
                ..
            } => {
                let end = if *end_line == 0 { *line } else { *end_line };
                let range = if end > *line {
                    format!("lines {line}–{end}")
                } else {
                    format!("line {line}")
                };
                match side {
                    CommentSide::Right => format!("Comment on {range}"),
                    CommentSide::Left => format!("Comment on {range} (old side)"),
                }
            }
        }
    }

    /// A compact scope label for a reply composer. General threads are already on the PR.
    pub fn reply_label(&self) -> String {
        match self {
            ThreadTarget::General => "Pull request thread".into(),
            _ => self.scope_label(),
        }
    }
}

/// The thread statuses DevBridge can set. Azure DevOps stores a resolved thread as `fixed` and a
/// closed thread as `closed`; reopening returns it to `active`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadStatus {
    Active,
    Fixed,
    Closed,
}

impl ThreadStatus {
    /// The value Azure DevOps expects in a thread `PATCH` body.
    pub fn as_str(self) -> &'static str {
        match self {
            ThreadStatus::Active => "active",
            ThreadStatus::Fixed => "fixed",
            ThreadStatus::Closed => "closed",
        }
    }

    /// The label on the explicit action that applies this status.
    pub fn action_label(self) -> &'static str {
        match self {
            ThreadStatus::Active => "Reopen",
            ThreadStatus::Fixed => "Resolve",
            ThreadStatus::Closed => "Close",
        }
    }

    /// A stable suffix for test keys, such as `resolve` or `reopen`.
    pub fn action_key(self) -> &'static str {
        match self {
            ThreadStatus::Active => "reopen",
            ThreadStatus::Fixed => "resolve",
            ThreadStatus::Closed => "close",
        }
    }

    /// Confirmation shown after Azure DevOps accepts the change.
    pub fn completion_label(self) -> &'static str {
        match self {
            ThreadStatus::Active => "Thread reopened",
            ThreadStatus::Fixed => "Thread resolved",
            ThreadStatus::Closed => "Thread closed",
        }
    }

    pub fn body(self) -> Value {
        json!({ "status": self.as_str() })
    }
}

/// Strip whitespace and the leading slash Azure DevOps puts on repository paths. Empty paths
/// become `None`.
pub fn normalize_path(path: &str) -> Option<String> {
    let path = path.trim().trim_start_matches('/');
    (!path.is_empty()).then(|| path.to_string())
}

/// The last segment of a repository path, for compact labels.
pub fn file_label(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

/// Parse the `value` array of a threads response. Deleted and malformed comments are ignored;
/// threads left without a visible comment (or marked deleted) are dropped.
pub fn parse_threads(value: &Value) -> Vec<PrThread> {
    let items = match value {
        Value::Array(items) => items.as_slice(),
        _ => value
            .get("value")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]),
    };
    let mut threads = Vec::new();
    for item in items {
        let Ok(mut thread) = serde_json::from_value::<PrThread>(item.clone()) else {
            continue;
        };
        if thread.is_deleted || thread.id <= 0 {
            continue;
        }
        thread.comments.retain(|comment| !comment.is_deleted);
        if thread.comments.is_empty() {
            continue;
        }
        threads.push(thread);
    }
    threads
}

/// Build the JSON body for `POST .../pullRequests/{id}/threads`.
///
/// The body always starts an active thread with one text comment. A line comment carries a
/// one-line `rightFileStart`/`rightFileEnd` (or the left pair for an old line); a file comment
/// carries only `filePath`; a general comment omits `threadContext`.
pub fn new_thread_body(content: &str, target: &ThreadTarget) -> Result<Value, String> {
    let content = content.trim();
    if content.is_empty() {
        return Err("Write a comment before posting.".into());
    }
    let mut body = Map::new();
    body.insert(
        "comments".into(),
        json!([{
            "parentCommentId": 0,
            "content": content,
            "commentType": 1,
        }]),
    );
    body.insert("status".into(), json!("active"));

    if let Some(path) = target.path() {
        let path =
            normalize_path(path).ok_or_else(|| "Choose a file before commenting.".to_string())?;
        let mut context = Map::new();
        context.insert("filePath".into(), json!(format!("/{path}")));
        if let ThreadTarget::Line {
            side,
            line,
            end_line,
            ..
        } = target
        {
            if *line == 0 {
                return Err("A line comment needs a line number.".into());
            }
            let range_end = if *end_line == 0 { *line } else { *end_line };
            if range_end < *line {
                return Err("A comment range cannot end before it starts.".into());
            }
            let (start_key, end_key) = match side {
                CommentSide::Left => ("leftFileStart", "leftFileEnd"),
                CommentSide::Right => ("rightFileStart", "rightFileEnd"),
            };
            context.insert(start_key.into(), json!({ "line": line, "offset": 1 }));
            context.insert(
                end_key.into(),
                if range_end > *line {
                    json!({ "line": range_end, "offset": 1 })
                } else {
                    json!({ "line": line, "offset": 1 })
                },
            );
        }
        body.insert("threadContext".into(), Value::Object(context));
    }

    Ok(Value::Object(body))
}

/// Build the JSON body for `POST .../pullRequests/{id}/threads/{threadId}/comments`.
///
/// A reply is an active child comment: Azure DevOps expects the parent comment id, not the thread
/// id, in the body. The caller supplies a parent from the same thread; the thread id belongs in
/// the URL.
pub fn reply_body(content: &str, parent_comment_id: i64) -> Result<Value, String> {
    let content = content.trim();
    if content.is_empty() {
        return Err("Write a reply before posting.".into());
    }
    if parent_comment_id <= 0 {
        return Err("Choose a comment to reply to.".into());
    }
    Ok(json!({
        "content": content,
        "parentCommentId": parent_comment_id,
        "commentType": 1,
    }))
}

/// Build the JSON body for `PATCH .../threads/{threadId}/comments/{commentId}`.
///
/// Only the signed-in author's own comment can be edited; the caller validates ownership before
/// building this body. The content uses the same non-empty rule as posting.
pub fn edit_comment_body(content: &str) -> Result<Value, String> {
    let content = content.trim();
    if content.is_empty() {
        return Err("Write a comment before saving.".into());
    }
    Ok(json!({ "content": content }))
}

/// The filter applied to rendered comment threads. `Unresolved` keeps active threads; `Mine`
/// keeps threads where the signed-in user authored a visible comment. Automatic system activity
/// stays behind the independent show-system toggle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrThreadFilter {
    #[default]
    All,
    Unresolved,
    Mine,
}

impl PrThreadFilter {
    pub const ALL: [PrThreadFilter; 3] = [
        PrThreadFilter::All,
        PrThreadFilter::Unresolved,
        PrThreadFilter::Mine,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PrThreadFilter::All => "All",
            PrThreadFilter::Unresolved => "Unresolved",
            PrThreadFilter::Mine => "Mine",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            PrThreadFilter::All => "all",
            PrThreadFilter::Unresolved => "unresolved",
            PrThreadFilter::Mine => "mine",
        }
    }
}

impl PrThreadComment {
    /// Whether this comment was written by `unique_name`, ignoring case. A missing identity never
    /// matches, so no edit or delete action appears for an unknown signed-in user.
    pub fn authored_by(&self, unique_name: Option<&str>) -> bool {
        let Some(unique_name) = unique_name.map(str::trim).filter(|name| !name.is_empty()) else {
            return false;
        };
        self.author
            .as_ref()
            .and_then(|author| author.unique_name.as_deref())
            .is_some_and(|author| author.eq_ignore_ascii_case(unique_name))
    }
}

impl PrThread {
    /// Whether any visible comment in this thread was authored by `unique_name`.
    pub fn authored_by(&self, unique_name: Option<&str>) -> bool {
        self.comments
            .iter()
            .any(|comment| !comment.is_deleted && comment.authored_by(unique_name))
    }
}

/// Whether a thread passes the active filter and the independent show-system toggle.
pub fn thread_matches_filter(
    thread: &PrThread,
    filter: PrThreadFilter,
    me: Option<&str>,
    show_system: bool,
) -> bool {
    if thread.is_system() && !show_system {
        return false;
    }
    match filter {
        PrThreadFilter::All => true,
        PrThreadFilter::Unresolved => thread.status_is("active"),
        PrThreadFilter::Mine => thread.authored_by(me),
    }
}

/// Visible thread counts for `All`, `Unresolved` and `Mine`, in that order. System threads are
/// excluded unless `show_system` is set, matching [`thread_matches_filter`].
pub fn thread_filter_counts<'a>(
    threads: impl Iterator<Item = &'a PrThread>,
    me: Option<&str>,
    show_system: bool,
) -> [usize; 3] {
    let mut counts = [0usize; 3];
    for thread in threads {
        for (index, filter) in PrThreadFilter::ALL.into_iter().enumerate() {
            if thread_matches_filter(thread, filter, me, show_system) {
                counts[index] += 1;
            }
        }
    }
    counts
}

/// The active `@mention` token at `caret` (a byte index into `text`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionToken {
    /// Byte offset of the `@`.
    pub start: usize,
    /// Byte offset just after the token, where the caret sits.
    pub end: usize,
    /// The text after `@`, 1–30 characters.
    pub query: String,
}

/// Find the `@mention` token immediately before `caret`.
///
/// The token starts at an `@` with a word boundary before it and runs to the caret over 1–30
/// non-whitespace characters. An email-like `a@b` has no boundary before `@`, so it never opens
/// the mention list.
pub fn mention_token(text: &str, caret: usize) -> Option<MentionToken> {
    let mut caret = caret.min(text.len());
    while caret > 0 && !text.is_char_boundary(caret) {
        caret -= 1;
    }
    if caret == 0 {
        return None;
    }
    let before = &text[..caret];
    let run_start = before
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map_or(0, |(index, ch)| index + ch.len_utf8());
    let run = &before[run_start..];
    let at = run.rfind('@')?;
    let at_index = run_start + at;
    if at_index > 0 {
        let previous = text[..at_index].chars().next_back()?;
        if previous.is_alphanumeric() || previous == '_' {
            return None;
        }
    }
    let query = &text[at_index + 1..caret];
    let length = query.chars().count();
    if !(1..=30).contains(&length) {
        return None;
    }
    Some(MentionToken {
        start: at_index,
        end: caret,
        query: query.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn thread(id: i64, status: &str, context: Value, comments: Value) -> Value {
        json!({
            "id": id,
            "status": status,
            "publishedDate": "2026-05-01T10:00:00Z",
            "lastUpdatedDate": "2026-05-02T11:30:00Z",
            "threadContext": context,
            "comments": comments,
        })
    }

    fn comment(id: i64, author: &str, content: &str, deleted: bool) -> Value {
        json!({
            "id": id,
            "parentCommentId": 0,
            "author": {
                "displayName": author,
                "uniqueName": format!("{}@contoso.com", author.to_ascii_lowercase().replace(' ', ".")),
            },
            "content": content,
            "publishedDate": "2026-05-01T10:00:00Z",
            "isDeleted": deleted,
        })
    }

    #[test]
    fn parses_line_file_and_general_threads_and_ignores_deleted_comments() {
        let value = json!({
            "count": 5,
            "value": [
                thread(
                    1,
                    "active",
                    json!({
                        "filePath": "/src/Catalog.Api/Program.cs",
                        "rightFileStart": { "line": 86, "offset": 1 },
                        "rightFileEnd": { "line": 86, "offset": 1 }
                    }),
                    json!([
                        comment(11, "Priya Raman", "This replaces both registrations.", false),
                        comment(12, "Alex Morgan", "Old reply", true),
                    ]),
                ),
                thread(
                    2,
                    "wontFix",
                    json!({ "filePath": "/src/Catalog.Api/Program.cs" }),
                    json!([comment(21, "Sam Lee", "Keep the legacy path for now.", false)]),
                ),
                thread(3, "closed", Value::Null, json!([comment(31, "Alex Morgan", "Looks good.", false)])),
                thread(
                    4,
                    "active",
                    json!({ "filePath": "/src/Foo.cs" }),
                    json!([comment(41, "Alex Morgan", "deleted", true)]),
                ),
                {
                    "id": 5,
                    "status": "active",
                    "isDeleted": true,
                    "comments": [comment(51, "Alex Morgan", "deleted thread", false)]
                },
            ]
        });

        let threads = parse_threads(&value);
        assert_eq!(threads.len(), 3);
        assert_eq!(threads[0].id, 1);
        assert_eq!(threads[0].comments.len(), 1);
        assert_eq!(
            threads[0].comments[0].body(),
            "This replaces both registrations."
        );
        assert!(threads[0].comments[0].author_name() == "Priya Raman");
        assert_eq!(threads[0].status_label(), "Active");
        assert_eq!(threads[1].status_label(), "Won't fix");
        assert!(threads[1].is_file_level());
        assert!(threads[2].is_general());
        assert_eq!(threads[2].status_label(), "Closed");
        assert!(
            threads
                .iter()
                .all(|thread| thread.id != 4 && thread.id != 5),
            "threads without visible comments and deleted threads are dropped"
        );
    }

    #[test]
    fn malformed_threads_and_unknown_statuses_are_tolerated() {
        let value = json!({
            "value": [
                { "id": 1, "comments": "not-an-array" },
                { "id": 2, "status": "inReview", "comments": [comment(21, "Priya", "ok", false)] },
                { "id": 0, "comments": [comment(31, "Priya", "zero id", false)] },
            ]
        });
        let threads = parse_threads(&value);
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].status_label(), "inReview");
        assert_eq!(threads[0].comments[0].author_initials(), "P");
    }

    #[test]
    fn anchor_prefers_the_right_side_and_normalizes_paths() {
        let right = PrThread {
            thread_context: Some(PrThreadContext {
                file_path: Some("/src/Catalog.Api/Program.cs".into()),
                left_file_start: Some(PrLinePosition {
                    line: Some(12),
                    offset: Some(1),
                }),
                right_file_start: Some(PrLinePosition {
                    line: Some(86),
                    offset: Some(1),
                }),
                right_file_end: Some(PrLinePosition {
                    line: Some(88),
                    offset: Some(1),
                }),
                ..PrThreadContext::default()
            }),
            ..PrThread::default()
        };
        let anchor = right.anchor().expect("right anchor");
        assert_eq!(anchor.path, "src/Catalog.Api/Program.cs");
        assert_eq!(anchor.side, CommentSide::Right);
        assert_eq!(anchor.line, 86);
        assert_eq!(anchor.end_line, 88);
        assert_eq!(
            right.anchor_range(),
            Some((CommentSide::Right, 86, 88)),
            "inline placement can read the range without the path"
        );
        assert_eq!(right.path().as_deref(), Some("src/Catalog.Api/Program.cs"));

        let left = PrThread {
            thread_context: Some(PrThreadContext {
                file_path: Some("src/Foo.cs".into()),
                left_file_start: Some(PrLinePosition {
                    line: Some(42),
                    offset: Some(1),
                }),
                ..PrThreadContext::default()
            }),
            ..PrThread::default()
        };
        let anchor = left.anchor().expect("left anchor");
        assert_eq!(anchor.path, "src/Foo.cs");
        assert_eq!(anchor.side, CommentSide::Left);
        assert_eq!(anchor.line, 42);
        assert_eq!(anchor.end_line, 42);

        let file = PrThread {
            thread_context: Some(PrThreadContext {
                file_path: Some("/src/Foo.cs".into()),
                ..PrThreadContext::default()
            }),
            ..PrThread::default()
        };
        assert!(file.anchor().is_none());
        assert!(file.is_file_level());
        assert!(!file.is_general());

        let general = PrThread::default();
        assert!(general.is_general());
        assert!(general.anchor().is_none());
    }

    #[test]
    fn thread_index_groups_by_normalized_path_and_line() {
        let threads = vec![
            PrThread {
                id: 1,
                thread_context: Some(PrThreadContext {
                    file_path: Some("/src/Foo.cs".into()),
                    right_file_start: Some(PrLinePosition {
                        line: Some(42),
                        offset: Some(1),
                    }),
                    ..PrThreadContext::default()
                }),
                ..PrThread::default()
            },
            PrThread {
                id: 2,
                thread_context: Some(PrThreadContext {
                    file_path: Some("src/Foo.cs".into()),
                    ..PrThreadContext::default()
                }),
                ..PrThread::default()
            },
            PrThread {
                id: 3,
                thread_context: Some(PrThreadContext {
                    file_path: Some("src/Bar.cs".into()),
                    left_file_start: Some(PrLinePosition {
                        line: Some(7),
                        offset: Some(1),
                    }),
                    ..PrThreadContext::default()
                }),
                ..PrThread::default()
            },
            PrThread {
                id: 4,
                comments: vec![PrThreadComment::default()],
                ..PrThread::default()
            },
        ];
        let index = ThreadIndex::from_threads(threads);
        assert_eq!(index.total(), 4);
        assert_eq!(index.file_count("/src/Foo.cs"), 2);
        assert_eq!(index.file_count("src/Foo.cs"), 2);
        assert_eq!(index.file_level_threads("src/Foo.cs").len(), 1);
        assert_eq!(
            index
                .line_threads("src/Foo.cs", CommentSide::Right, 42)
                .len(),
            1
        );
        assert_eq!(
            index
                .line_threads("src/Foo.cs", CommentSide::Left, 42)
                .len(),
            0
        );
        assert_eq!(
            index.line_threads("src/Bar.cs", CommentSide::Left, 7).len(),
            1
        );
        assert_eq!(index.general().len(), 1);

        let ranged = ThreadIndex::from_threads(vec![PrThread {
            id: 5,
            thread_context: Some(PrThreadContext {
                file_path: Some("/src/Foo.cs".into()),
                right_file_start: Some(PrLinePosition {
                    line: Some(10),
                    offset: Some(1),
                }),
                right_file_end: Some(PrLinePosition {
                    line: Some(12),
                    offset: Some(1),
                }),
                ..PrThreadContext::default()
            }),
            ..PrThread::default()
        }]);
        for line in 10..=12 {
            assert_eq!(
                ranged
                    .line_threads("src/Foo.cs", CommentSide::Right, line)
                    .len(),
                1,
                "multi-line threads mark every covered row"
            );
        }
        assert_eq!(
            ranged
                .line_threads("src/Foo.cs", CommentSide::Right, 13)
                .len(),
            0
        );
    }

    #[test]
    fn path_normalization_and_file_labels() {
        assert_eq!(normalize_path("/src/Foo.cs").as_deref(), Some("src/Foo.cs"));
        assert_eq!(
            normalize_path("  src/Foo.cs  ").as_deref(),
            Some("src/Foo.cs")
        );
        assert_eq!(
            normalize_path("///src/Foo.cs").as_deref(),
            Some("src/Foo.cs")
        );
        assert_eq!(normalize_path("/"), None);
        assert_eq!(normalize_path("   "), None);
        assert_eq!(file_label("src/Catalog.Api/Program.cs"), "Program.cs");
        assert_eq!(file_label("/src"), "src");
    }

    #[test]
    fn line_post_body_matches_the_azure_payload() {
        let body = new_thread_body(
            "  Please keep the health check registration.  ",
            &ThreadTarget::Line {
                path: "/src/Catalog.Api/Program.cs".into(),
                side: CommentSide::Right,
                line: 42,
                end_line: 42,
            },
        )
        .expect("valid body");
        assert_eq!(body["status"], "active");
        assert_eq!(body["comments"][0]["parentCommentId"], 0);
        assert_eq!(
            body["comments"][0]["content"],
            "Please keep the health check registration."
        );
        assert_eq!(body["comments"][0]["commentType"], 1);
        assert_eq!(
            body["threadContext"]["filePath"],
            "/src/Catalog.Api/Program.cs"
        );
        assert_eq!(body["threadContext"]["rightFileStart"]["line"], 42);
        assert_eq!(body["threadContext"]["rightFileStart"]["offset"], 1);
        assert_eq!(body["threadContext"]["rightFileEnd"]["line"], 42);
        assert!(body["threadContext"].get("leftFileStart").is_none());

        let left = new_thread_body(
            "Old side",
            &ThreadTarget::Line {
                path: "src/Foo.cs".into(),
                side: CommentSide::Left,
                line: 7,
                end_line: 7,
            },
        )
        .expect("valid left body");
        assert_eq!(left["threadContext"]["filePath"], "/src/Foo.cs");
        assert_eq!(left["threadContext"]["leftFileStart"]["line"], 7);
        assert!(left["threadContext"].get("rightFileStart").is_none());
    }

    #[test]
    fn file_and_general_post_bodies_omit_line_ranges() {
        let file = new_thread_body(
            "File note",
            &ThreadTarget::File {
                path: "src/Foo.cs".into(),
            },
        )
        .expect("valid file body");
        assert_eq!(file["threadContext"], json!({ "filePath": "/src/Foo.cs" }));

        let general = new_thread_body("PR note", &ThreadTarget::General).expect("valid general");
        assert_eq!(general["threadContext"], Value::Null);
        assert!(general.get("threadContext").is_none());
    }

    #[test]
    fn invalid_targets_are_refused_before_any_request() {
        assert!(
            new_thread_body(
                "   ",
                &ThreadTarget::File {
                    path: "src/Foo.cs".into()
                }
            )
            .is_err()
        );
        assert!(
            new_thread_body(
                "Note",
                &ThreadTarget::Line {
                    path: "   ".into(),
                    side: CommentSide::Right,
                    line: 1,
                    end_line: 1
                }
            )
            .is_err()
        );
        assert!(
            new_thread_body(
                "Note",
                &ThreadTarget::Line {
                    path: "src/Foo.cs".into(),
                    side: CommentSide::Right,
                    line: 0,
                    end_line: 0
                }
            )
            .is_err()
        );
    }

    #[test]
    fn system_threads_without_status_are_labelled_system() {
        let value = json!({
            "value": [{
                "id": 7,
                "comments": [{
                    "id": 71,
                    "author": {
                        "displayName": "Microsoft.VisualStudio.Services.TFS",
                        "uniqueName": "Microsoft.VisualStudio.Services.TFS"
                    },
                    "content": "Policy status has been updated"
                }]
            }]
        });
        let threads = parse_threads(&value);
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].status_label(), "System");
        assert!(threads[0].is_system());
        assert!(!threads[0].is_active());
    }

    #[test]
    fn reply_body_posts_a_child_comment() {
        let body = reply_body("  Thanks, fixed in the next commit.  ", 42).expect("valid reply");
        assert_eq!(
            body,
            json!({
                "content": "Thanks, fixed in the next commit.",
                "parentCommentId": 42,
                "commentType": 1,
            })
        );
        assert!(
            reply_body("   ", 42).is_err(),
            "an empty reply never leaves the process"
        );
        assert!(
            reply_body("Reply", 0).is_err(),
            "a reply needs a parent comment"
        );
        assert!(reply_body("Reply", -1).is_err());
    }

    #[test]
    fn thread_status_bodies_use_azure_devops_values() {
        assert_eq!(ThreadStatus::Fixed.as_str(), "fixed");
        assert_eq!(ThreadStatus::Closed.as_str(), "closed");
        assert_eq!(ThreadStatus::Active.as_str(), "active");
        assert_eq!(ThreadStatus::Fixed.body(), json!({ "status": "fixed" }));
        assert_eq!(ThreadStatus::Closed.body(), json!({ "status": "closed" }));
        assert_eq!(ThreadStatus::Active.body(), json!({ "status": "active" }));
        assert_eq!(ThreadStatus::Fixed.action_label(), "Resolve");
        assert_eq!(ThreadStatus::Fixed.action_key(), "resolve");
        assert_eq!(ThreadStatus::Fixed.completion_label(), "Thread resolved");
    }

    #[test]
    fn thread_lookup_and_reply_parent_use_visible_comments() {
        let index = ThreadIndex::from_threads(vec![
            PrThread {
                id: 10,
                thread_context: Some(PrThreadContext {
                    file_path: Some("/src/Foo.cs".into()),
                    ..PrThreadContext::default()
                }),
                comments: vec![
                    PrThreadComment {
                        id: 101,
                        content: Some("root".into()),
                        ..PrThreadComment::default()
                    },
                    PrThreadComment {
                        id: 102,
                        content: Some("latest".into()),
                        ..PrThreadComment::default()
                    },
                    PrThreadComment {
                        id: 103,
                        is_deleted: true,
                        ..PrThreadComment::default()
                    },
                ],
                ..PrThread::default()
            },
            PrThread {
                id: 20,
                comments: vec![PrThreadComment {
                    id: 201,
                    content: Some("general".into()),
                    ..PrThreadComment::default()
                }],
                ..PrThread::default()
            },
        ]);
        let thread = index.thread(10).expect("file thread");
        assert_eq!(
            thread.reply_parent().map(|comment| comment.id),
            Some(102),
            "replies attach to the newest visible comment"
        );
        assert!(thread.status_is("active"), "a missing status is active");
        assert_eq!(
            index.thread(20).and_then(PrThread::path),
            None,
            "general threads are found too"
        );
        assert!(index.thread(999).is_none());
    }

    #[test]
    fn scope_labels_and_placeholders_describe_the_target() {
        assert_eq!(
            ThreadTarget::Line {
                path: "src/Catalog.Api/Program.cs".into(),
                side: CommentSide::Right,
                line: 42,
                end_line: 42
            }
            .placeholder(),
            "Comment on line 42"
        );
        assert_eq!(
            ThreadTarget::File {
                path: "src/Catalog.Api/Program.cs".into()
            }
            .placeholder(),
            "Comment on file"
        );
        assert_eq!(
            ThreadTarget::Line {
                path: "src/Foo.cs".into(),
                side: CommentSide::Left,
                line: 7,
                end_line: 7
            }
            .scope_label(),
            "Old line 7 · Foo.cs"
        );
        assert_eq!(ThreadTarget::General.scope_label(), "Pull request comment");
    }

    #[test]
    fn line_ranges_serialize_both_sides_and_reject_inverted_ranges() {
        let right = new_thread_body(
            "Range",
            &ThreadTarget::Line {
                path: "src/Foo.cs".into(),
                side: CommentSide::Right,
                line: 42,
                end_line: 47,
            },
        )
        .expect("valid right range");
        assert_eq!(right["threadContext"]["rightFileStart"]["line"], 42);
        assert_eq!(right["threadContext"]["rightFileEnd"]["line"], 47);
        assert!(right["threadContext"].get("leftFileStart").is_none());

        let left = new_thread_body(
            "Range",
            &ThreadTarget::Line {
                path: "src/Foo.cs".into(),
                side: CommentSide::Left,
                line: 10,
                end_line: 12,
            },
        )
        .expect("valid left range");
        assert_eq!(left["threadContext"]["leftFileStart"]["line"], 10);
        assert_eq!(left["threadContext"]["leftFileEnd"]["line"], 12);

        let single = new_thread_body(
            "Single",
            &ThreadTarget::Line {
                path: "src/Foo.cs".into(),
                side: CommentSide::Right,
                line: 5,
                end_line: 0,
            },
        )
        .expect("a zero end defaults to the start line");
        assert_eq!(single["threadContext"]["rightFileEnd"]["line"], 5);

        assert!(
            new_thread_body(
                "Backwards",
                &ThreadTarget::Line {
                    path: "src/Foo.cs".into(),
                    side: CommentSide::Right,
                    line: 47,
                    end_line: 42,
                }
            )
            .is_err(),
            "an inverted range never becomes a request"
        );
    }

    #[test]
    fn range_labels_describe_ranges_and_single_lines() {
        let range = ThreadTarget::Line {
            path: "src/Catalog.Api/Program.cs".into(),
            side: CommentSide::Right,
            line: 42,
            end_line: 47,
        };
        assert_eq!(range.scope_label(), "Lines 42–47 · Program.cs");
        assert_eq!(range.reply_label(), "Lines 42–47 · Program.cs");
        assert_eq!(range.placeholder(), "Comment on lines 42–47");
        assert_eq!(
            ThreadTarget::Line {
                path: "src/Foo.cs".into(),
                side: CommentSide::Left,
                line: 7,
                end_line: 9,
            }
            .scope_label(),
            "Old lines 7–9 · Foo.cs"
        );
        assert_eq!(
            ThreadTarget::Line {
                path: "src/Foo.cs".into(),
                side: CommentSide::Right,
                line: 7,
                end_line: 7,
            }
            .scope_label(),
            "Line 7 · Foo.cs"
        );
    }

    #[test]
    fn edit_body_requires_content_and_trims_it() {
        assert_eq!(
            edit_comment_body("  Revised text  ").expect("valid edit"),
            json!({ "content": "Revised text" })
        );
        assert!(edit_comment_body("   ").is_err());
    }

    fn authored_comment(id: i64, unique_name: &str) -> PrThreadComment {
        PrThreadComment {
            id,
            author: Some(PrThreadAuthor {
                display_name: Some("Alex Morgan".into()),
                unique_name: Some(unique_name.into()),
            }),
            content: Some("note".into()),
            ..PrThreadComment::default()
        }
    }

    #[test]
    fn own_comment_detection_is_case_insensitive_and_tolerates_missing_users() {
        let comment = authored_comment(1, "Alex@Contoso.com");
        assert!(comment.authored_by(Some("alex@contoso.com")));
        assert!(!comment.authored_by(Some("priya@contoso.com")));
        assert!(!comment.authored_by(None));
        assert!(!comment.authored_by(Some("  ")));
    }

    #[test]
    fn thread_filters_respect_status_ownership_and_system_visibility() {
        let mut active = PrThread {
            id: 1,
            status: Some("active".into()),
            comments: vec![authored_comment(11, "alex@contoso.com")],
            ..PrThread::default()
        };
        let resolved = PrThread {
            id: 2,
            status: Some("fixed".into()),
            comments: vec![authored_comment(21, "priya@contoso.com")],
            ..PrThread::default()
        };
        let system = PrThread {
            id: 3,
            status: Some("active".into()),
            comments: vec![authored_comment(31, "Microsoft.VisualStudio.Services.TFS")],
            ..PrThread::default()
        };
        let threads = [active.clone(), resolved.clone(), system.clone()];
        let me = Some("alex@contoso.com");

        assert!(thread_matches_filter(
            &active,
            PrThreadFilter::All,
            me,
            false
        ));
        assert!(thread_matches_filter(
            &active,
            PrThreadFilter::Unresolved,
            me,
            false
        ));
        assert!(thread_matches_filter(
            &active,
            PrThreadFilter::Mine,
            me,
            false
        ));
        assert!(!thread_matches_filter(
            &resolved,
            PrThreadFilter::Unresolved,
            me,
            false
        ));
        assert!(!thread_matches_filter(
            &resolved,
            PrThreadFilter::Mine,
            me,
            false
        ));
        assert!(
            !thread_matches_filter(&system, PrThreadFilter::All, me, false),
            "system activity stays hidden under every filter"
        );
        assert!(thread_matches_filter(
            &system,
            PrThreadFilter::All,
            me,
            true
        ));

        assert_eq!(thread_filter_counts(threads.iter(), me, false), [2, 1, 1]);
        assert_eq!(thread_filter_counts(threads.iter(), me, true), [3, 2, 1]);
        assert_eq!(
            thread_filter_counts(threads.iter(), None, false),
            [2, 1, 0],
            "a missing signed-in user has no Mine threads"
        );

        active.status = Some("closed".into());
        assert!(!thread_matches_filter(
            &active,
            PrThreadFilter::Unresolved,
            me,
            false
        ));
    }

    #[test]
    fn mention_tokens_require_a_word_boundary_and_one_to_thirty_chars() {
        let token = mention_token("Hi @pri", 7).expect("token at the end");
        assert_eq!(token.start, 3);
        assert_eq!(token.end, 7);
        assert_eq!(token.query, "pri");

        let token = mention_token("@alex", 5).expect("token at the start");
        assert_eq!(token.start, 0);
        assert_eq!(token.query, "alex");

        let token = mention_token("Thanks (@sam", 12).expect("token after a bracket");
        assert_eq!(token.query, "sam");

        assert!(
            mention_token("mail a@b", 8).is_none(),
            "an email is not a mention"
        );

        let token = mention_token("hello @ali world", 10).expect("caret in the middle");
        assert_eq!(token.query, "ali");
        assert_eq!(token.end, 10);

        assert!(mention_token("hello @", 7).is_none(), "empty query");
        assert!(mention_token("hello world", 11).is_none());
        let long = format!("@{}", "a".repeat(31));
        assert!(mention_token(&long, long.len()).is_none());
        let max = format!("@{}", "a".repeat(30));
        assert!(mention_token(&max, max.len()).is_some());
    }
}
