//! Pull-request merge-conflict model and pure three-way merge engine.
//!
//! Everything in this module is pure: no network, no database and no filesystem. Azure DevOps
//! conflict JSON is parsed while keeping the complete raw object so an explicit resolution PATCH
//! can round-trip every field. Text conflicts are merged line by line from base/target/source;
//! resolution requests are validated here before any worker sends them.

use serde_json::{Map, Value, json};
use similar::{Algorithm, DiffOp, capture_diff_slices};

use crate::diff::{self, MAX_FILE_BYTES, MAX_FILE_LINES};

/// Safety caps for the visual merge engine. Files over these bounds fall back to whole-file
/// target/source choices instead of rendering thousands of per-line widgets.
pub const MAX_MERGE_LINES: usize = 3_000;
pub const MAX_MERGE_REGIONS: usize = 50;
pub const MAX_REGION_PREVIEW_LINES: usize = 60;
/// Preview lines are clipped to the same bound as diff source previews.
pub const MAX_LINE_CHARS: usize = 2_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictType {
    AddAdd,
    AddRename,
    DeleteEdit,
    DeleteRename,
    DirectoryFile,
    DirectoryChild,
    EditDelete,
    EditEdit,
    FileDirectory,
    Rename1to2,
    Rename2to1,
    RenameAdd,
    RenameDelete,
    RenameRename,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictKind {
    /// Three-way text merge with per-region choices or manual editing.
    TextMerge,
    /// Pick which side to keep (one side deleted/renamed/added the file, or rename variants
    /// that resolve as a whole-file target/source choice).
    PickOne,
    /// Directory/file path conflicts: resolve in Azure DevOps.
    Unsupported,
}

impl ConflictType {
    #[cfg(test)]
    pub const ALL: [ConflictType; 14] = [
        ConflictType::AddAdd,
        ConflictType::AddRename,
        ConflictType::DeleteEdit,
        ConflictType::DeleteRename,
        ConflictType::DirectoryFile,
        ConflictType::DirectoryChild,
        ConflictType::EditDelete,
        ConflictType::EditEdit,
        ConflictType::FileDirectory,
        ConflictType::Rename1to2,
        ConflictType::Rename2to1,
        ConflictType::RenameAdd,
        ConflictType::RenameDelete,
        ConflictType::RenameRename,
    ];

    pub fn from_api(value: i64) -> Option<ConflictType> {
        Some(match value {
            1 => ConflictType::AddAdd,
            2 => ConflictType::AddRename,
            3 => ConflictType::DeleteEdit,
            4 => ConflictType::DeleteRename,
            5 => ConflictType::DirectoryFile,
            6 => ConflictType::DirectoryChild,
            7 => ConflictType::EditDelete,
            8 => ConflictType::EditEdit,
            9 => ConflictType::FileDirectory,
            10 => ConflictType::Rename1to2,
            11 => ConflictType::Rename2to1,
            12 => ConflictType::RenameAdd,
            13 => ConflictType::RenameDelete,
            14 => ConflictType::RenameRename,
            _ => return None,
        })
    }

    /// Parse Azure DevOps' string enum names (`editEdit`, `addAdd`, …). Recent REST responses
    /// serialize conflict types as strings while older fixtures/caches may still use numbers.
    pub fn from_api_name(name: &str) -> Option<ConflictType> {
        let key: String = name
            .trim()
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric())
            .map(|ch| ch.to_ascii_lowercase())
            .collect();
        Some(match key.as_str() {
            "addadd" => ConflictType::AddAdd,
            "addrename" => ConflictType::AddRename,
            "deleteedit" => ConflictType::DeleteEdit,
            "deleterename" => ConflictType::DeleteRename,
            "directoryfile" => ConflictType::DirectoryFile,
            "directorychild" => ConflictType::DirectoryChild,
            "editdelete" => ConflictType::EditDelete,
            "editedit" => ConflictType::EditEdit,
            "filedirectory" => ConflictType::FileDirectory,
            "rename1to2" => ConflictType::Rename1to2,
            "rename2to1" => ConflictType::Rename2to1,
            "renameadd" => ConflictType::RenameAdd,
            "renamedelete" => ConflictType::RenameDelete,
            "renamerename" => ConflictType::RenameRename,
            _ => return None,
        })
    }

    #[allow(dead_code)]
    pub fn api_value(self) -> i64 {
        match self {
            ConflictType::AddAdd => 1,
            ConflictType::AddRename => 2,
            ConflictType::DeleteEdit => 3,
            ConflictType::DeleteRename => 4,
            ConflictType::DirectoryFile => 5,
            ConflictType::DirectoryChild => 6,
            ConflictType::EditDelete => 7,
            ConflictType::EditEdit => 8,
            ConflictType::FileDirectory => 9,
            ConflictType::Rename1to2 => 10,
            ConflictType::Rename2to1 => 11,
            ConflictType::RenameAdd => 12,
            ConflictType::RenameDelete => 13,
            ConflictType::RenameRename => 14,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ConflictType::AddAdd => "Added on both sides",
            ConflictType::AddRename => "Added / renamed",
            ConflictType::DeleteEdit => "Deleted / edited",
            ConflictType::DeleteRename => "Deleted / renamed",
            ConflictType::DirectoryFile => "Directory / file",
            ConflictType::DirectoryChild => "Directory child",
            ConflictType::EditDelete => "Edited / deleted",
            ConflictType::EditEdit => "Edited on both sides",
            ConflictType::FileDirectory => "File / directory",
            ConflictType::Rename1to2 => "Rename (1 → 2)",
            ConflictType::Rename2to1 => "Rename (2 → 1)",
            ConflictType::RenameAdd => "Renamed / added",
            ConflictType::RenameDelete => "Renamed / deleted",
            ConflictType::RenameRename => "Renamed on both sides",
        }
    }

    pub fn kind(self) -> ConflictKind {
        match self {
            ConflictType::AddAdd | ConflictType::EditEdit | ConflictType::RenameRename => {
                ConflictKind::TextMerge
            }
            ConflictType::AddRename
            | ConflictType::DeleteEdit
            | ConflictType::DeleteRename
            | ConflictType::EditDelete
            | ConflictType::Rename1to2
            | ConflictType::Rename2to1
            | ConflictType::RenameAdd
            | ConflictType::RenameDelete => ConflictKind::PickOne,
            ConflictType::DirectoryChild
            | ConflictType::DirectoryFile
            | ConflictType::FileDirectory => ConflictKind::Unsupported,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResolutionStatus {
    #[default]
    Unresolved,
    PartiallyResolved,
    Resolved,
}

impl ResolutionStatus {
    pub fn from_api(value: i64) -> ResolutionStatus {
        match value {
            1 => ResolutionStatus::PartiallyResolved,
            2 => ResolutionStatus::Resolved,
            _ => ResolutionStatus::Unresolved,
        }
    }

    pub fn from_api_name(name: &str) -> ResolutionStatus {
        let key: String = name
            .trim()
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric())
            .map(|ch| ch.to_ascii_lowercase())
            .collect();
        match key.as_str() {
            "partiallyresolved" => ResolutionStatus::PartiallyResolved,
            "resolved" => ResolutionStatus::Resolved,
            _ => ResolutionStatus::Unresolved,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ResolutionStatus::Unresolved => "Unresolved",
            ResolutionStatus::PartiallyResolved => "Partially resolved",
            ResolutionStatus::Resolved => "Resolved",
        }
    }

    pub fn resolved(self) -> bool {
        self == ResolutionStatus::Resolved
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlobRef {
    pub object_id: String,
    pub size: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConflictResolution {
    pub merge_type: Option<i64>,
    pub action: Option<i64>,
    pub user_merged_content: Option<Vec<u8>>,
    pub user_merged_blob: Option<String>,
    pub rename_path: Option<String>,
    pub author_id: Option<String>,
}

impl ConflictResolution {
    pub fn summary(&self) -> String {
        if self.merge_type == Some(4) {
            "User-merged content".to_string()
        } else if self.merge_type == Some(3) {
            "Auto-merged".to_string()
        } else if self.merge_type == Some(2) {
            "Target content".to_string()
        } else if self.merge_type == Some(1) {
            "Source content".to_string()
        } else if self.action == Some(2) {
            "Picked target side".to_string()
        } else if self.action == Some(1) {
            "Picked source side".to_string()
        } else {
            "Resolved".to_string()
        }
    }
}

#[derive(Clone, Debug)]
pub struct PrConflict {
    /// The full server object, preserved verbatim for PATCH round-trips.
    pub raw: Value,
    pub id: i64,
    /// `conflictPath` without a leading slash.
    pub path: String,
    pub conflict_type: Option<ConflictType>,
    pub raw_type: i64,
    pub status: ResolutionStatus,
    pub resolution: Option<ConflictResolution>,
    pub base_blob: Option<BlobRef>,
    pub target_blob: Option<BlobRef>,
    pub source_blob: Option<BlobRef>,
    pub merge_base_commit: Option<String>,
    pub merge_target_commit: Option<String>,
    pub merge_source_commit: Option<String>,
    pub resolution_error: Option<String>,
    pub resolved_by: Option<String>,
    pub resolved_date: Option<String>,
    #[allow(dead_code)]
    pub url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictSide {
    Base,
    Target,
    Source,
}

impl ConflictSide {
    pub fn label(self) -> &'static str {
        match self {
            ConflictSide::Base => "Base",
            ConflictSide::Target => "Target",
            ConflictSide::Source => "Source",
        }
    }
}

impl PrConflict {
    pub fn type_label(&self) -> String {
        self.conflict_type
            .map(|kind| kind.label().to_string())
            .unwrap_or_else(|| format!("Path conflict ({})", self.raw_type))
    }

    pub fn kind(&self) -> ConflictKind {
        self.conflict_type
            .map(ConflictType::kind)
            .unwrap_or(ConflictKind::Unsupported)
    }

    pub fn blob(&self, side: ConflictSide) -> Option<&BlobRef> {
        match side {
            ConflictSide::Base => self.base_blob.as_ref(),
            ConflictSide::Target => self.target_blob.as_ref(),
            ConflictSide::Source => self.source_blob.as_ref(),
        }
    }

    pub fn resolved(&self) -> bool {
        self.status.resolved()
    }

    /// Explanation shown for pick-one and unsupported conflicts.
    pub fn explanation(&self) -> String {
        match self.conflict_type {
            Some(ConflictType::DeleteEdit) => {
                "Target deleted this file while Source edited it. Choose which side to keep.".into()
            }
            Some(ConflictType::EditDelete) => {
                "Source deleted this file while Target edited it. Choose which side to keep.".into()
            }
            Some(ConflictType::DeleteRename) => {
                "Target deleted this file while Source renamed it. Choose which side to keep."
                    .into()
            }
            Some(ConflictType::RenameDelete) => {
                "Source deleted this file while Target renamed it. Choose which side to keep."
                    .into()
            }
            Some(ConflictType::AddRename) => {
                "Target added this file while Source renamed it. Choose which side to keep.".into()
            }
            Some(ConflictType::RenameAdd) => {
                "Target renamed this file while Source added it. Choose which side to keep.".into()
            }
            Some(ConflictType::Rename1to2) | Some(ConflictType::Rename2to1) => {
                "Target and Source renamed this file to different paths. Choose which side to keep."
                    .into()
            }
            Some(kind) if kind.kind() == ConflictKind::Unsupported => format!(
                "This {} path conflict can't be resolved in DevBridge. Resolve it in Azure DevOps.",
                kind.label().to_ascii_lowercase()
            ),
            _ => "Choose whether to keep the target content or the source content.".into(),
        }
    }

    /// Human-readable resolution line for an already resolved conflict.
    pub fn resolution_summary(&self) -> Option<String> {
        let resolution = self.resolution.as_ref()?;
        if !self.resolved() && self.status == ResolutionStatus::Unresolved {
            return None;
        }
        let mut summary = resolution.summary();
        if let Some(author) = self.resolved_by.as_deref().filter(|a| !a.trim().is_empty()) {
            summary.push_str(&format!(" by {author}"));
        } else if let Some(author) = resolution
            .author_id
            .as_deref()
            .filter(|a| !a.trim().is_empty())
        {
            summary.push_str(&format!(" by {author}"));
        }
        if let Some(date) = self
            .resolved_date
            .as_deref()
            .filter(|d| !d.trim().is_empty())
        {
            summary.push_str(&format!(" on {date}"));
        }
        Some(summary)
    }
}

fn value_s(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|value| !value.trim().is_empty())
}

fn value_i64(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn parse_conflict_type(value: Option<&Value>) -> Option<ConflictType> {
    match value? {
        Value::Number(number) => number.as_i64().and_then(ConflictType::from_api),
        Value::String(text) => text
            .trim()
            .parse::<i64>()
            .ok()
            .and_then(ConflictType::from_api)
            .or_else(|| ConflictType::from_api_name(text)),
        _ => None,
    }
}

fn parse_resolution_status(value: Option<&Value>) -> ResolutionStatus {
    match value {
        Some(Value::Number(number)) => number
            .as_i64()
            .map(ResolutionStatus::from_api)
            .unwrap_or_default(),
        Some(Value::String(text)) => text
            .trim()
            .parse::<i64>()
            .ok()
            .map(ResolutionStatus::from_api)
            .unwrap_or_else(|| ResolutionStatus::from_api_name(text)),
        _ => ResolutionStatus::Unresolved,
    }
}

fn parse_merge_type(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => {
            if let Ok(number) = text.trim().parse::<i64>() {
                return Some(number);
            }
            let key: String = text
                .trim()
                .chars()
                .filter(|ch| ch.is_ascii_alphanumeric())
                .map(|ch| ch.to_ascii_lowercase())
                .collect();
            match key.as_str() {
                "undecided" => Some(0),
                "takesourcecontent" => Some(1),
                "taketargetcontent" => Some(2),
                "automerged" => Some(3),
                "usermerged" => Some(4),
                _ => None,
            }
        }
        _ => None,
    }
}

fn parse_resolution_action(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => {
            if let Ok(number) = text.trim().parse::<i64>() {
                return Some(number);
            }
            let key: String = text
                .trim()
                .chars()
                .filter(|ch| ch.is_ascii_alphanumeric())
                .map(|ch| ch.to_ascii_lowercase())
                .collect();
            match key.as_str() {
                "undecided" => Some(0),
                "picksourceaction" | "keepsourcerenametarget" => Some(1),
                "picktargetaction" | "keepsourcedeletetarget" => Some(2),
                "keeptargetrenamesource" => Some(3),
                "keeptargetdeletesource" => Some(4),
                _ => None,
            }
        }
        _ => None,
    }
}

fn parse_blob(value: Option<&Value>) -> Option<BlobRef> {
    let value = value?;
    let object_id = value_s(value.get("objectId"))?;
    let size = match value.get("size") {
        Some(Value::Number(number)) => number.as_u64(),
        Some(Value::String(text)) => text.parse().ok(),
        _ => None,
    };
    Some(BlobRef { object_id, size })
}

fn parse_resolution(value: Option<&Value>) -> Option<ConflictResolution> {
    let value = value?.as_object()?;
    let bytes = value
        .get("userMergedContent")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_u64().and_then(|byte| u8::try_from(byte).ok()))
                .collect::<Vec<u8>>()
        });
    Some(ConflictResolution {
        merge_type: parse_merge_type(value.get("mergeType")),
        action: parse_resolution_action(value.get("action")),
        user_merged_content: bytes,
        user_merged_blob: value_s(value.get("userMergedBlob")),
        rename_path: value_s(value.get("renamePath")),
        author_id: value
            .get("author")
            .and_then(|author| value_s(author.get("id"))),
    })
}

/// Normalize a conflict path for display and blob decoding: slashes only and no leading `/`.
pub fn normalize_path(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches('/').to_string()
}

/// Parse one conflict object. Returns `None` when the value is not an object or has no usable
/// `conflictId`.
pub fn parse_conflict(value: &Value) -> Option<PrConflict> {
    if !value.is_object() {
        return None;
    }
    let id = value_i64(value.get("conflictId"))?;
    let path = normalize_path(&value_s(value.get("conflictPath")).unwrap_or_default());
    let conflict_type = parse_conflict_type(value.get("conflictType"));
    let raw_type = conflict_type
        .map(ConflictType::api_value)
        .unwrap_or_else(|| value_i64(value.get("conflictType")).unwrap_or(0));
    let status = parse_resolution_status(value.get("resolutionStatus"));
    let resolution = parse_resolution(value.get("resolution"));
    let commit = |key: &str| {
        value
            .get(key)
            .and_then(|commit| value_s(commit.get("commitId")))
    };
    let resolved_by = value_s(value.get("resolvedBy")).or_else(|| {
        value
            .get("resolvedBy")
            .and_then(|by| value_s(by.get("displayName")).or_else(|| value_s(by.get("uniqueName"))))
    });
    Some(PrConflict {
        raw: value.clone(),
        id,
        path,
        conflict_type,
        raw_type,
        status,
        resolution,
        base_blob: parse_blob(value.get("baseBlob")),
        target_blob: parse_blob(value.get("targetBlob")),
        source_blob: parse_blob(value.get("sourceBlob")),
        merge_base_commit: commit("mergeBaseCommit"),
        merge_target_commit: commit("mergeTargetCommit"),
        merge_source_commit: commit("mergeSourceCommit"),
        resolution_error: value_s(value.get("resolutionError")),
        resolved_by,
        resolved_date: value_s(value.get("resolvedDate")),
        url: value_s(value.get("url")),
    })
}

/// Parse a conflict list response (array, or `{value:[...]}`), sorting by path for a stable list.
pub fn parse_conflicts(value: &Value) -> Vec<PrConflict> {
    let items: &[Value] = if let Some(items) = value.as_array() {
        items
    } else if let Some(items) = value.get("value").and_then(Value::as_array) {
        items
    } else {
        return Vec::new();
    };
    let mut conflicts: Vec<PrConflict> = items.iter().filter_map(parse_conflict).collect();
    conflicts.sort_by(|a, b| {
        a.path
            .to_ascii_lowercase()
            .cmp(&b.path.to_ascii_lowercase())
            .then(a.id.cmp(&b.id))
    });
    conflicts
}

/// Which side's content a region choice uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeChoice {
    Target,
    Source,
    /// Target followed by Source.
    Both,
}

impl MergeChoice {
    pub fn label(self) -> &'static str {
        match self {
            MergeChoice::Target => "Use target",
            MergeChoice::Source => "Use source",
            MergeChoice::Both => "Keep both",
        }
    }

    pub fn help(self) -> &'static str {
        match self {
            MergeChoice::Target => "Replace this conflict with the target branch version",
            MergeChoice::Source => "Replace this conflict with the source branch version",
            MergeChoice::Both => "Keep the target version first, then the source version",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineRange {
    /// 1-based starting line in that side's file. Empty regions still carry the insertion point.
    pub start: usize,
    pub count: usize,
}

impl LineRange {
    pub fn end(&self) -> usize {
        if self.count == 0 {
            self.start
        } else {
            self.start + self.count - 1
        }
    }

    pub fn label(&self) -> String {
        if self.count == 0 {
            "no lines".to_string()
        } else if self.start == self.end() {
            format!("line {}", self.start)
        } else {
            format!("lines {}–{}", self.start, self.end())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictRegion {
    pub index: usize,
    pub base_range: LineRange,
    pub target_range: LineRange,
    pub source_range: LineRange,
    pub base_text: String,
    pub target_text: String,
    pub source_text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeSegment {
    Text(String),
    Conflict(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeResult {
    pub segments: Vec<MergeSegment>,
    pub regions: Vec<ConflictRegion>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeError {
    TooLarge(String),
    TooManyRegions(usize),
}

impl MergeError {
    pub fn message(&self) -> String {
        match self {
            MergeError::TooLarge(note) => note.clone(),
            MergeError::TooManyRegions(count) => format!(
                "This file has {count} conflicting regions, more than the visual resolver shows. Use a whole-file target or source choice."
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Target,
    Source,
}

#[derive(Clone, Debug)]
struct Hunk {
    side: Side,
    base_start: usize,
    base_end: usize,
    new_lines: Vec<String>,
}

fn split_lines(text: &str) -> Vec<String> {
    text.split_inclusive('\n').map(str::to_string).collect()
}

fn count_lines(text: &str) -> usize {
    text.split_inclusive('\n').count()
}

fn hunks_for(base: &[String], other: &[String], side: Side) -> Vec<Hunk> {
    let base_refs: Vec<&str> = base.iter().map(String::as_str).collect();
    let other_refs: Vec<&str> = other.iter().map(String::as_str).collect();
    let ops = capture_diff_slices(Algorithm::Myers, &base_refs, &other_refs);
    let mut hunks: Vec<Hunk> = Vec::new();
    for op in ops {
        let (old_range, new_range, replaced) = match op {
            DiffOp::Equal { .. } => continue,
            DiffOp::Delete {
                old_index, old_len, ..
            } => (old_index..old_index + old_len, 0..0, false),
            DiffOp::Insert {
                old_index,
                new_index,
                new_len,
            } => (old_index..old_index, new_index..new_index + new_len, false),
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => (
                old_index..old_index + old_len,
                new_index..new_index + new_len,
                false,
            ),
        };
        let _ = replaced;
        let new_lines: Vec<String> = other[new_range].to_vec();
        let hunk = Hunk {
            side,
            base_start: old_range.start,
            base_end: old_range.end,
            new_lines,
        };
        if let Some(last) = hunks.last_mut()
            && last.base_end == hunk.base_start
        {
            last.base_end = hunk.base_end;
            last.new_lines.extend(hunk.new_lines);
            continue;
        }
        hunks.push(hunk);
    }
    hunks
}

fn hunk_conflicts_range(hunk: &Hunk, cluster_start: usize, cluster_end: usize) -> bool {
    let hunk_insert = hunk.base_start == hunk.base_end;
    let cluster_insert = cluster_start == cluster_end;
    match (hunk_insert, cluster_insert) {
        (true, true) => hunk.base_start == cluster_start,
        (true, false) => cluster_start <= hunk.base_start && hunk.base_start < cluster_end,
        (false, true) => hunk.base_start <= cluster_start && cluster_start < hunk.base_end,
        (false, false) => hunk.base_start < cluster_end && hunk.base_end > cluster_start,
    }
}

fn transform_region(base: &[String], hunks: &[&Hunk], start: usize, end: usize) -> String {
    let mut out = String::new();
    let mut cursor = start;
    let mut ordered = hunks.to_vec();
    ordered.sort_by_key(|hunk| (hunk.base_start, hunk.base_end));
    for hunk in ordered {
        if hunk.base_start > cursor && hunk.base_start <= end {
            for line in &base[cursor..hunk.base_start] {
                out.push_str(line);
            }
            cursor = hunk.base_start;
        }
        for line in &hunk.new_lines {
            out.push_str(line);
        }
        if hunk.base_end > cursor {
            cursor = hunk.base_end;
        }
    }
    if cursor < end {
        for line in &base[cursor..end] {
            out.push_str(line);
        }
    }
    out
}

fn side_start_line(all_hunks: &[&Hunk], cluster: &[&Hunk], base_start: usize) -> usize {
    let mut line = base_start as isize;
    for hunk in all_hunks {
        if cluster.iter().any(|item| std::ptr::eq(*item, *hunk)) {
            continue;
        }
        if hunk.base_end <= base_start {
            line += hunk.new_lines.len() as isize - (hunk.base_end - hunk.base_start) as isize;
        }
    }
    line.max(0) as usize + 1
}

/// Three-way line merge over base, target and source. Non-overlapping changes auto-merge; edits
/// that touch the same base lines, or differently insert at the same point, become conflict
/// regions. Identical changes on both sides are merged once.
pub fn three_way_merge(base: &str, target: &str, source: &str) -> Result<MergeResult, MergeError> {
    for (name, text) in [("Base", base), ("Target", target), ("Source", source)] {
        let lines = count_lines(text);
        if lines > MAX_MERGE_LINES {
            return Err(MergeError::TooLarge(format!(
                "{name} has {lines} lines, more than the {MAX_MERGE_LINES}-line visual merge limit. Use a whole-file target or source choice."
            )));
        }
    }
    let base_lines = split_lines(base);
    let target_lines = split_lines(target);
    let source_lines = split_lines(source);
    let target_hunks = hunks_for(&base_lines, &target_lines, Side::Target);
    let source_hunks = hunks_for(&base_lines, &source_lines, Side::Source);

    let target_refs: Vec<&Hunk> = target_hunks.iter().collect();
    let source_refs: Vec<&Hunk> = source_hunks.iter().collect();
    let mut all: Vec<&Hunk> = Vec::with_capacity(target_refs.len() + source_refs.len());
    all.extend(target_refs.iter().copied());
    all.extend(source_refs.iter().copied());
    all.sort_by_key(|hunk| (hunk.base_start, hunk.base_end));

    let mut used = vec![false; all.len()];
    let mut clusters: Vec<Vec<usize>> = Vec::new();
    while let Some(seed) = (0..all.len()).find(|index| !used[*index]) {
        used[seed] = true;
        let mut members = vec![seed];
        let mut start = all[seed].base_start;
        let mut end = all[seed].base_end;
        loop {
            let mut added = false;
            for index in 0..all.len() {
                if used[index] {
                    continue;
                }
                if hunk_conflicts_range(all[index], start, end) {
                    used[index] = true;
                    members.push(index);
                    start = start.min(all[index].base_start);
                    end = end.max(all[index].base_end);
                    added = true;
                }
            }
            if !added {
                break;
            }
        }
        members.sort_by_key(|index| (all[*index].base_start, all[*index].base_end));
        clusters.push(members);
    }

    let mut segments: Vec<MergeSegment> = Vec::new();
    let mut regions: Vec<ConflictRegion> = Vec::new();
    let mut cursor = 0usize;
    for members in clusters {
        let start = members
            .iter()
            .map(|index| all[*index].base_start)
            .min()
            .unwrap_or(cursor);
        let end = members
            .iter()
            .map(|index| all[*index].base_end)
            .max()
            .unwrap_or(start);
        if start > cursor {
            let mut text = String::new();
            for line in &base_lines[cursor..start] {
                text.push_str(line);
            }
            if !text.is_empty() {
                segments.push(MergeSegment::Text(text));
            }
        }
        let cluster_hunks: Vec<&Hunk> = members.iter().map(|index| all[*index]).collect();
        let target_members: Vec<&Hunk> = cluster_hunks
            .iter()
            .copied()
            .filter(|hunk| hunk.side == Side::Target)
            .collect();
        let source_members: Vec<&Hunk> = cluster_hunks
            .iter()
            .copied()
            .filter(|hunk| hunk.side == Side::Source)
            .collect();
        let base_text: String = base_lines[start..end].concat();
        let target_text = transform_region(&base_lines, &target_members, start, end);
        let source_text = transform_region(&base_lines, &source_members, start, end);
        let both_sides = !target_members.is_empty() && !source_members.is_empty();
        if !both_sides || target_text == source_text {
            let merged = if target_members.is_empty() {
                source_text
            } else {
                target_text
            };
            if !merged.is_empty() {
                segments.push(MergeSegment::Text(merged));
            }
        } else {
            let index = regions.len();
            if index >= MAX_MERGE_REGIONS {
                return Err(MergeError::TooManyRegions(index + 1));
            }
            let target_start = side_start_line(&target_refs, &target_members, start);
            let source_start = side_start_line(&source_refs, &source_members, start);
            regions.push(ConflictRegion {
                index,
                base_range: LineRange {
                    start: start + 1,
                    count: end.saturating_sub(start),
                },
                target_range: LineRange {
                    start: target_start,
                    count: count_lines(&target_text),
                },
                source_range: LineRange {
                    start: source_start,
                    count: count_lines(&source_text),
                },
                base_text,
                target_text,
                source_text,
            });
            segments.push(MergeSegment::Conflict(index));
        }
        cursor = end;
    }
    if cursor < base_lines.len() {
        let mut text = String::new();
        for line in &base_lines[cursor..] {
            text.push_str(line);
        }
        if !text.is_empty() {
            segments.push(MergeSegment::Text(text));
        }
    }
    Ok(MergeResult { segments, regions })
}

fn push_marker_line(out: &mut String, marker: &str) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(marker);
    if !marker.ends_with('\n') {
        out.push('\n');
    }
}

fn push_block(out: &mut String, block: &str) {
    out.push_str(block);
}

fn append_separator(out: &mut String, next: &str) {
    if !out.is_empty() && !out.ends_with('\n') && !next.is_empty() {
        out.push('\n');
    }
}

impl MergeResult {
    /// Number of regions a draft must choose between.
    pub fn region_count(&self) -> usize {
        self.regions.len()
    }

    pub fn all_chosen(&self, choices: &[Option<MergeChoice>]) -> bool {
        (0..self.regions.len()).all(|index| choices.get(index).copied().flatten().is_some())
    }

    /// Build the merged text for the current region choices. Regions without a choice remain as
    /// readable `<<<<<<< Target` / `=======` / `>>>>>>> Source` markers.
    pub fn build_result(&self, choices: &[Option<MergeChoice>]) -> String {
        let mut out = String::new();
        for segment in &self.segments {
            match segment {
                MergeSegment::Text(text) => push_block(&mut out, text),
                MergeSegment::Conflict(index) => {
                    let Some(region) = self.regions.get(*index) else {
                        continue;
                    };
                    match choices.get(*index).copied().flatten() {
                        Some(MergeChoice::Target) => {
                            append_separator(&mut out, &region.target_text);
                            push_block(&mut out, &region.target_text);
                        }
                        Some(MergeChoice::Source) => {
                            append_separator(&mut out, &region.source_text);
                            push_block(&mut out, &region.source_text);
                        }
                        Some(MergeChoice::Both) => {
                            append_separator(&mut out, &region.target_text);
                            push_block(&mut out, &region.target_text);
                            append_separator(&mut out, &region.source_text);
                            push_block(&mut out, &region.source_text);
                        }
                        None => {
                            push_marker_line(&mut out, "<<<<<<< Target");
                            if !region.target_text.is_empty() {
                                push_block(&mut out, &region.target_text);
                                if !region.target_text.ends_with('\n') {
                                    out.push('\n');
                                }
                            }
                            push_marker_line(&mut out, "=======");
                            if !region.source_text.is_empty() {
                                push_block(&mut out, &region.source_text);
                                if !region.source_text.ends_with('\n') {
                                    out.push('\n');
                                }
                            }
                            push_marker_line(&mut out, ">>>>>>> Source");
                        }
                    }
                }
            }
        }
        out
    }
}

/// What an explicit resolution PATCH asks Azure DevOps to store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictResolutionInput {
    TakeTarget,
    TakeSource,
    /// Only valid for text conflicts; bytes are UTF-8 of this text.
    UserMerged(String),
}

/// Build the complete conflict object for a resolution PATCH. Every unknown field from the raw
/// server object is preserved; only `resolutionStatus` and `resolution` change.
pub fn resolution_body(
    conflict: &PrConflict,
    input: &ConflictResolutionInput,
    user_id: &str,
) -> Result<Value, String> {
    let user_id = user_id.trim();
    if user_id.is_empty() {
        return Err("Could not identify the signed-in Azure DevOps user.".into());
    }
    let kind = conflict.kind();
    let string_enums = conflict
        .raw
        .get("conflictType")
        .is_some_and(Value::is_string)
        || conflict
            .raw
            .get("resolutionStatus")
            .is_some_and(Value::is_string)
        || conflict
            .raw
            .get("resolution")
            .and_then(|resolution| resolution.get("mergeType"))
            .is_some_and(Value::is_string)
        || conflict
            .raw
            .get("resolution")
            .and_then(|resolution| resolution.get("action"))
            .is_some_and(Value::is_string);
    let merge_type = |code: i64| -> Value {
        match (string_enums, code) {
            (true, 0) => json!("undecided"),
            (true, 1) => json!("takeSourceContent"),
            (true, 2) => json!("takeTargetContent"),
            (true, 3) => json!("autoMerged"),
            (true, 4) => json!("userMerged"),
            _ => json!(code),
        }
    };
    let action = |code: i64| -> Value {
        match (string_enums, code) {
            (true, 0) => json!("undecided"),
            (true, 1) => json!("pickSourceAction"),
            (true, 2) => json!("pickTargetAction"),
            _ => json!(code),
        }
    };
    let resolution_status = if string_enums {
        json!("resolved")
    } else {
        json!(2)
    };
    let resolution = match kind {
        ConflictKind::Unsupported => {
            return Err(format!(
                "{} conflicts must be resolved in Azure DevOps.",
                conflict.type_label()
            ));
        }
        ConflictKind::PickOne => match input {
            ConflictResolutionInput::TakeTarget => json!({
                "action": action(2),
                "author": { "id": user_id }
            }),
            ConflictResolutionInput::TakeSource => json!({
                "action": action(1),
                "author": { "id": user_id }
            }),
            ConflictResolutionInput::UserMerged(_) => {
                return Err(
                    "This conflict only supports choosing the target or source side.".into(),
                );
            }
        },
        ConflictKind::TextMerge => {
            let (merge_type, content) = match input {
                ConflictResolutionInput::TakeTarget => (merge_type(2), Value::Null),
                ConflictResolutionInput::TakeSource => (merge_type(1), Value::Null),
                ConflictResolutionInput::UserMerged(text) => {
                    let bytes: Vec<Value> = text.bytes().map(Value::from).collect();
                    (merge_type(4), Value::Array(bytes))
                }
            };
            json!({
                "mergeType": merge_type,
                "userMergedBlob": Value::Null,
                "userMergedContent": content,
                "author": { "id": user_id }
            })
        }
    };
    let mut raw = match &conflict.raw {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    raw.insert("resolutionStatus".into(), resolution_status);
    raw.insert("resolution".into(), resolution);
    Ok(Value::Object(raw))
}

/// Raw bytes read from the conflict blob endpoint before decoding.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConflictBlobFetch {
    pub bytes: Vec<u8>,
    pub truncated: bool,
}

/// Decoded blob content used by the conflict viewer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictBlob {
    Text(String),
    Binary { note: String },
    TooLarge { note: String },
}

/// Decode conflict blob bytes as bounded UTF-8 text, preserving BOM/CRLF verbatim. Invalid UTF-8,
/// NUL/control data and binary file extensions are binary; oversized files or files over the diff
/// line cap fall back to whole-file choices.
pub fn decode_conflict_blob(path: &str, fetch: ConflictBlobFetch) -> ConflictBlob {
    if fetch.truncated || fetch.bytes.len() > MAX_FILE_BYTES {
        return ConflictBlob::TooLarge {
            note: format!(
                "File is larger than {} and can't be merged visually. Choose the target or source side.",
                diff::human_size(MAX_FILE_BYTES)
            ),
        };
    }
    if diff::is_binary_path(path) {
        return ConflictBlob::Binary {
            note: "Binary file. Choose the target or source side.".into(),
        };
    }
    let text = match std::str::from_utf8(&fetch.bytes) {
        Ok(text) => text,
        Err(_) => {
            return ConflictBlob::Binary {
                note: "File is not valid UTF-8 text. Choose the target or source side.".into(),
            };
        }
    };
    if text.contains('\0') || diff::looks_binary(text) {
        return ConflictBlob::Binary {
            note: "Binary file. Choose the target or source side.".into(),
        };
    }
    let lines = text.lines().count();
    if lines > MAX_FILE_LINES {
        return ConflictBlob::TooLarge {
            note: format!(
                "File has {lines} lines, more than the {} line preview limit. Choose the target or source side.",
                crate::diff::MAX_FILE_LINES
            ),
        };
    }
    ConflictBlob::Text(text.to_string())
}

/// Clip one code line for rendering without changing the underlying merge text.
pub fn clip_line(line: &str, max_chars: usize) -> String {
    if line.chars().count() <= max_chars {
        return line.to_string();
    }
    let mut clipped: String = line.chars().take(max_chars).collect();
    clipped.push('…');
    clipped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_conflict(kind: i64, id: i64) -> Value {
        json!({
            "conflictId": id,
            "conflictPath": "src/Catalog/Program.cs",
            "conflictType": kind,
            "resolutionStatus": 0,
            "mergeBaseCommit": { "commitId": "base-commit" },
            "mergeTargetCommit": { "commitId": "target-commit" },
            "mergeSourceCommit": { "commitId": "source-commit" },
            "baseBlob": { "objectId": "base-blob", "size": 12 },
            "targetBlob": { "objectId": "target-blob", "size": 14 },
            "sourceBlob": { "objectId": "source-blob", "size": 15 },
            "customField": { "kept": true },
            "_links": { "self": { "href": "https://example.test/conflict" } }
        })
    }

    #[test]
    fn parses_conflict_fields_and_preserves_raw_json() {
        let raw = raw_conflict(8, 41);
        let conflict = parse_conflict(&raw).expect("conflict");
        assert_eq!(conflict.id, 41);
        assert_eq!(conflict.path, "src/Catalog/Program.cs");
        assert_eq!(conflict.conflict_type, Some(ConflictType::EditEdit));
        assert_eq!(conflict.kind(), ConflictKind::TextMerge);
        assert_eq!(conflict.status, ResolutionStatus::Unresolved);
        assert_eq!(conflict.base_blob.as_ref().map(|b| b.size), Some(Some(12)));
        assert_eq!(
            conflict.merge_source_commit.as_deref(),
            Some("source-commit")
        );
        assert_eq!(conflict.raw, raw, "raw object is kept verbatim");

        let mut with_slash = raw_conflict(7, 42);
        with_slash["conflictPath"] = json!("/docs/a b.md");
        let parsed = parse_conflict(&with_slash).unwrap();
        assert_eq!(parsed.path, "docs/a b.md");
        assert_eq!(normalize_path("\\\\src\\Foo.cs"), "src/Foo.cs");

        let mut resolved = raw_conflict(8, 43);
        resolved["resolutionStatus"] = json!(2);
        resolved["resolution"] = json!({
            "mergeType": 4,
            "userMergedContent": [104, 105],
            "author": { "id": "user-1" }
        });
        resolved["resolvedBy"] = json!({ "displayName": "Alex Morgan" });
        let parsed = parse_conflict(&resolved).unwrap();
        assert_eq!(parsed.status, ResolutionStatus::Resolved);
        let resolution = parsed.resolution.as_ref().unwrap();
        assert_eq!(resolution.user_merged_content, Some(vec![b'h', b'i']));
        assert_eq!(resolution.author_id.as_deref(), Some("user-1"));
        assert!(parsed.resolution_summary().unwrap().contains("Alex Morgan"));

        let list = json!({ "value": [raw_conflict(8, 2), raw_conflict(7, 1), {}] });
        let conflicts = parse_conflicts(&list);
        assert_eq!(conflicts.len(), 2);
        assert!(parse_conflicts(&json!(null)).is_empty());
        assert!(parse_conflicts(&json!({ "unexpected": true })).is_empty());
        assert!(parse_conflict(&json!({ "conflictPath": "x" })).is_none());
    }

    #[test]
    fn parses_live_string_enum_conflicts_and_builds_string_enum_resolutions() {
        let raw = json!({
            "conflictId": 51,
            "conflictPath": "src/Catalog/Program.cs",
            "conflictType": "editEdit",
            "resolutionStatus": "unresolved",
            "baseBlob": { "objectId": "base", "size": 10 },
            "targetBlob": { "objectId": "target", "size": 11 },
            "sourceBlob": { "objectId": "source", "size": 12 }
        });
        let conflict = parse_conflict(&raw).expect("live conflict");
        assert_eq!(conflict.conflict_type, Some(ConflictType::EditEdit));
        assert_eq!(conflict.kind(), ConflictKind::TextMerge);
        assert_eq!(conflict.status, ResolutionStatus::Unresolved);
        assert!(conflict.base_blob.is_some());
        assert!(conflict.target_blob.is_some());
        assert!(conflict.source_blob.is_some());
        let body = resolution_body(&conflict, &ConflictResolutionInput::TakeTarget, "user-1")
            .expect("string enum patch");
        assert_eq!(body["resolutionStatus"], json!("resolved"));
        assert_eq!(body["resolution"]["mergeType"], json!("takeTargetContent"));

        let pick = parse_conflict(&json!({
            "conflictId": 52,
            "conflictPath": "src/Old.cs",
            "conflictType": "editDelete",
            "resolutionStatus": "partiallyResolved"
        }))
        .expect("pick conflict");
        assert_eq!(pick.kind(), ConflictKind::PickOne);
        assert_eq!(pick.status, ResolutionStatus::PartiallyResolved);
        let pick_body = resolution_body(&pick, &ConflictResolutionInput::TakeSource, "user-1")
            .expect("pick patch");
        assert_eq!(pick_body["resolution"]["action"], json!("pickSourceAction"));

        let resolved = parse_conflict(&json!({
            "conflictId": 53,
            "conflictPath": "src/File.cs",
            "conflictType": "addAdd",
            "resolutionStatus": "resolved",
            "resolution": { "mergeType": "userMerged" }
        }))
        .expect("resolved");
        assert_eq!(resolved.status, ResolutionStatus::Resolved);
        assert_eq!(
            resolved.resolution.as_ref().and_then(|r| r.merge_type),
            Some(4)
        );
        assert!(
            resolved
                .resolution_summary()
                .unwrap_or_default()
                .contains("User-merged content")
        );
    }

    #[test]
    fn every_conflict_type_has_label_and_kind() {
        for (index, kind) in ConflictType::ALL.iter().enumerate() {
            assert_eq!(kind.api_value(), index as i64 + 1);
            assert_eq!(ConflictType::from_api(kind.api_value()), Some(*kind));
            assert!(!kind.label().is_empty());
        }
        assert_eq!(ConflictType::from_api(0), None);
        assert_eq!(ConflictType::from_api(99), None);
        assert_eq!(ConflictType::AddAdd.kind(), ConflictKind::TextMerge);
        assert_eq!(ConflictType::EditEdit.kind(), ConflictKind::TextMerge);
        assert_eq!(ConflictType::RenameRename.kind(), ConflictKind::TextMerge);
        assert_eq!(ConflictType::EditDelete.kind(), ConflictKind::PickOne);
        assert_eq!(ConflictType::DeleteEdit.kind(), ConflictKind::PickOne);
        assert_eq!(ConflictType::RenameDelete.kind(), ConflictKind::PickOne);
        assert_eq!(ConflictType::DeleteRename.kind(), ConflictKind::PickOne);
        assert_eq!(ConflictType::AddRename.kind(), ConflictKind::PickOne);
        assert_eq!(ConflictType::Rename1to2.kind(), ConflictKind::PickOne);
        assert_eq!(ConflictType::Rename2to1.kind(), ConflictKind::PickOne);
        assert_eq!(ConflictType::RenameAdd.kind(), ConflictKind::PickOne);
        for kind in [
            ConflictType::DirectoryFile,
            ConflictType::DirectoryChild,
            ConflictType::FileDirectory,
        ] {
            assert_eq!(kind.kind(), ConflictKind::Unsupported);
        }
    }

    #[test]
    fn rename_and_add_conflict_types_are_safe_pick_one_choices() {
        for kind in [
            ConflictType::AddRename,
            ConflictType::Rename1to2,
            ConflictType::Rename2to1,
            ConflictType::RenameAdd,
        ] {
            let conflict = parse_conflict(&raw_conflict(kind.api_value(), 21)).unwrap();
            assert_eq!(conflict.kind(), ConflictKind::PickOne);
            let explanation = conflict.explanation();
            assert!(
                explanation.contains("Choose which side to keep"),
                "{explanation}"
            );
            assert!(!explanation.contains("Azure DevOps"), "{explanation}");
            let target = resolution_body(&conflict, &ConflictResolutionInput::TakeTarget, "user-1")
                .expect("take target");
            assert_eq!(target["resolution"]["action"], json!(2));
            let source = resolution_body(&conflict, &ConflictResolutionInput::TakeSource, "user-1")
                .expect("take source");
            assert_eq!(source["resolution"]["action"], json!(1));
            assert!(
                resolution_body(
                    &conflict,
                    &ConflictResolutionInput::UserMerged("x".into()),
                    "user-1"
                )
                .is_err(),
                "rename/add pick-one conflicts reject user-merged content"
            );
        }
    }

    fn region_text(result: &MergeResult, index: usize) -> (&str, &str, &str) {
        let region = &result.regions[index];
        (&region.base_text, &region.target_text, &region.source_text)
    }

    #[test]
    fn non_overlapping_and_identical_changes_auto_merge() {
        let base = "one\ntwo\nthree\nfour\n";
        let target = "ONE\ntwo\nthree\nfour\n";
        let source = "one\ntwo\nthree\nFOUR\n";
        let result = three_way_merge(base, target, source).unwrap();
        assert!(result.regions.is_empty());
        let merged = result.build_result(&[]);
        assert_eq!(merged, "ONE\ntwo\nthree\nFOUR\n");

        let identical =
            three_way_merge(base, "one\nTWO\nthree\nfour\n", "one\nTWO\nthree\nfour\n").unwrap();
        assert!(identical.regions.is_empty());
        assert_eq!(
            identical.build_result(&[]),
            "one\nTWO\nthree\nfour\n",
            "identical edits merge once"
        );

        let adjacent = three_way_merge("a\nb\nc\n", "A\nb\nc\n", "a\nb\nC\n").unwrap();
        assert!(adjacent.regions.is_empty());
        assert_eq!(adjacent.build_result(&[]), "A\nb\nC\n");
    }

    #[test]
    fn overlapping_edits_become_a_region_with_line_ranges() {
        let base = "a\nb\nc\nd\n";
        let target = "a\nB1\nc\nd\n";
        let source = "a\nB2\nc\nd\n";
        let result = three_way_merge(base, target, source).unwrap();
        assert_eq!(result.regions.len(), 1);
        let region = &result.regions[0];
        assert_eq!(region_text(&result, 0), ("b\n", "B1\n", "B2\n"));
        assert_eq!(region.base_range.label(), "line 2");
        assert_eq!(region.target_range.start, 2);
        assert_eq!(region.source_range.start, 2);
    }

    #[test]
    fn inserts_at_the_same_point_conflict_but_different_points_merge() {
        let base = "a\nb\n";
        let result = three_way_merge(base, "x\na\nb\n", "y\na\nb\n").unwrap();
        assert_eq!(result.regions.len(), 1);
        assert_eq!(region_text(&result, 0), ("", "x\n", "y\n"));
        assert_eq!(result.regions[0].base_range.count, 0);

        let same = three_way_merge(base, "x\na\nb\n", "x\na\nb\n").unwrap();
        assert!(same.regions.is_empty());
        assert_eq!(same.build_result(&[]), "x\na\nb\n");

        let apart = three_way_merge("a\nb\nc\n", "x\na\nb\nc\n", "a\nb\ny\nc\n").unwrap();
        assert!(apart.regions.is_empty());
        assert_eq!(apart.build_result(&[]), "x\na\nb\ny\nc\n");
    }

    #[test]
    fn delete_against_edit_conflicts_and_delete_against_delete_merges() {
        let base = "keep\nremove\nkeep2\n";
        let result = three_way_merge(base, "keep\nkeep2\n", "keep\nchanged\nkeep2\n").unwrap();
        assert_eq!(result.regions.len(), 1);
        let (base_text, target_text, source_text) = region_text(&result, 0);
        assert_eq!(base_text, "remove\n");
        assert_eq!(target_text, "");
        assert_eq!(source_text, "changed\n");
        assert_eq!(result.regions[0].target_range.count, 0);

        let both_delete = three_way_merge(base, "keep\nkeep2\n", "keep\nkeep2\n").unwrap();
        assert!(both_delete.regions.is_empty());
        assert_eq!(both_delete.build_result(&[]), "keep\nkeep2\n");
    }

    #[test]
    fn handles_crlf_no_trailing_newline_and_empty_files() {
        let base = "one\r\ntwo\r\n";
        let target = "ONE\r\ntwo\r\n";
        let source = "one\r\nTWO\r\n";
        let result = three_way_merge(base, target, source).unwrap();
        assert!(result.regions.is_empty());
        assert_eq!(result.build_result(&[]), "ONE\r\nTWO\r\n");

        let no_newline = three_way_merge("one\ntwo", "ONE\ntwo", "one\ntwo").unwrap();
        assert_eq!(no_newline.build_result(&[]), "ONE\ntwo");

        let empty_base = three_way_merge("", "added\n", "added\n").unwrap();
        assert!(empty_base.regions.is_empty());
        assert_eq!(empty_base.build_result(&[]), "added\n");

        let empty_conflict = three_way_merge("", "target\n", "source\n").unwrap();
        assert_eq!(empty_conflict.regions.len(), 1);
        assert_eq!(
            region_text(&empty_conflict, 0),
            ("", "target\n", "source\n")
        );
    }

    #[test]
    fn result_building_uses_choices_markers_and_manual_override() {
        let base = "a\nb\nc\nd\ne\n";
        let target = "a\nT1\nc\nT2\ne\n";
        let source = "a\nS1\nc\nS2\ne\n";
        let result = three_way_merge(base, target, source).unwrap();
        assert_eq!(result.regions.len(), 2);
        let unresolved = result.build_result(&[None, None]);
        assert!(unresolved.contains("<<<<<<< Target\nT1\n=======\nS1\n>>>>>>> Source"));
        assert!(unresolved.contains("<<<<<<< Target\nT2\n=======\nS2\n>>>>>>> Source"));
        assert!(!result.all_chosen(&[Some(MergeChoice::Target), None]));

        let chosen = result.build_result(&[Some(MergeChoice::Target), Some(MergeChoice::Source)]);
        assert_eq!(chosen, "a\nT1\nc\nS2\ne\n");
        assert!(result.all_chosen(&[Some(MergeChoice::Target), Some(MergeChoice::Both)]));

        let both = result.build_result(&[Some(MergeChoice::Both), Some(MergeChoice::Source)]);
        assert_eq!(
            both, "a\nT1\nS1\nc\nS2\ne\n",
            "Keep both keeps target then source"
        );
        assert_eq!(
            MergeChoice::Both.help(),
            "Keep the target version first, then the source version"
        );
    }

    #[test]
    fn caps_large_inputs_and_region_counts() {
        let too_many_lines = "line\n".repeat(MAX_MERGE_LINES + 1);
        assert!(matches!(
            three_way_merge(&too_many_lines, &too_many_lines, &too_many_lines),
            Err(MergeError::TooLarge(_))
        ));

        let mut base = String::new();
        let mut target = String::new();
        let mut source = String::new();
        for index in 0..(MAX_MERGE_REGIONS + 1) {
            base.push_str(&format!("same{index}\nvalue{index}\n"));
            target.push_str(&format!("same{index}\ntarget{index}\n"));
            source.push_str(&format!("same{index}\nsource{index}\n"));
        }
        assert!(matches!(
            three_way_merge(&base, &target, &source),
            Err(MergeError::TooManyRegions(_))
        ));
    }

    #[test]
    fn binary_and_oversized_blob_decoding() {
        let text = decode_conflict_blob(
            "src/a.cs",
            ConflictBlobFetch {
                bytes: b"\xef\xbb\xbfone\r\n".to_vec(),
                truncated: false,
            },
        );
        assert_eq!(text, ConflictBlob::Text("\u{feff}one\r\n".into()));

        assert!(matches!(
            decode_conflict_blob(
                "logo.png",
                ConflictBlobFetch {
                    bytes: b"not an image".to_vec(),
                    truncated: false
                }
            ),
            ConflictBlob::Binary { .. }
        ));
        assert!(matches!(
            decode_conflict_blob(
                "src/a.cs",
                ConflictBlobFetch {
                    bytes: vec![0xff, 0xfe, 0x00],
                    truncated: false
                }
            ),
            ConflictBlob::Binary { .. }
        ));
        assert!(matches!(
            decode_conflict_blob(
                "src/a.cs",
                ConflictBlobFetch {
                    bytes: b"hello".to_vec(),
                    truncated: true
                }
            ),
            ConflictBlob::TooLarge { .. }
        ));
        let many_lines = "x\n".repeat(MAX_FILE_LINES + 1);
        assert!(matches!(
            decode_conflict_blob(
                "src/a.cs",
                ConflictBlobFetch {
                    bytes: many_lines.into_bytes(),
                    truncated: false
                }
            ),
            ConflictBlob::TooLarge { .. }
        ));
    }

    #[test]
    fn resolution_bodies_preserve_raw_fields_and_set_author() {
        let conflict = parse_conflict(&raw_conflict(8, 41)).unwrap();
        let target = resolution_body(&conflict, &ConflictResolutionInput::TakeTarget, "user-1")
            .expect("target body");
        assert_eq!(target["resolutionStatus"], json!(2));
        assert_eq!(
            target["resolution"],
            json!({
                "mergeType": 2,
                "userMergedBlob": null,
                "userMergedContent": null,
                "author": { "id": "user-1" }
            })
        );
        assert_eq!(target["customField"], json!({ "kept": true }));
        assert_eq!(
            target["_links"]["self"]["href"],
            "https://example.test/conflict"
        );
        assert_eq!(target["conflictId"], json!(41));

        let source = resolution_body(&conflict, &ConflictResolutionInput::TakeSource, "user-1")
            .expect("source body");
        assert_eq!(source["resolution"]["mergeType"], json!(1));

        let merged = resolution_body(
            &conflict,
            &ConflictResolutionInput::UserMerged("hi\n".into()),
            "user-1",
        )
        .expect("merged body");
        assert_eq!(merged["resolution"]["mergeType"], json!(4));
        assert_eq!(
            merged["resolution"]["userMergedContent"],
            json!([104, 105, 10])
        );
        assert_eq!(merged["resolution"]["userMergedBlob"], Value::Null);
        assert_eq!(merged["resolution"]["author"]["id"], json!("user-1"));

        let pick = parse_conflict(&raw_conflict(7, 42)).unwrap();
        let pick_target = resolution_body(&pick, &ConflictResolutionInput::TakeTarget, "user-1")
            .expect("pick target");
        assert_eq!(
            pick_target["resolution"],
            json!({ "action": 2, "author": { "id": "user-1" } })
        );
        let pick_source = resolution_body(&pick, &ConflictResolutionInput::TakeSource, "user-1")
            .expect("pick source");
        assert_eq!(pick_source["resolution"]["action"], json!(1));
        assert!(
            resolution_body(
                &pick,
                &ConflictResolutionInput::UserMerged("x".into()),
                "user-1"
            )
            .is_err(),
            "pick-one conflicts reject user-merged content"
        );
        assert!(
            resolution_body(&conflict, &ConflictResolutionInput::TakeTarget, " ").is_err(),
            "author id is required"
        );
    }

    #[test]
    fn unsupported_conflict_types_reject_resolution() {
        for kind in [
            ConflictType::DirectoryFile,
            ConflictType::DirectoryChild,
            ConflictType::FileDirectory,
        ] {
            let conflict = parse_conflict(&raw_conflict(kind.api_value(), 5)).unwrap();
            assert_eq!(conflict.kind(), ConflictKind::Unsupported);
            assert!(
                resolution_body(&conflict, &ConflictResolutionInput::TakeTarget, "user-1").is_err()
            );
            assert!(conflict.explanation().contains("Azure DevOps"));
        }
    }
}
