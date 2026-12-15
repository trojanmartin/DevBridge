//! Pull-request merge-conflict resolver workspace.
//!
//! The left pane lists server conflicts with their resolution status. Selecting a file lazily
//! reads its bounded blobs through the state layer and shows either per-region three-way merge
//! cards (AddAdd / EditEdit / RenameRename text), a binary/oversized whole-file choice, a pick-one
//! explanation for delete/edit conflicts, or an "open in Azure DevOps" notice for unsupported
//! path conflicts. All region choices and manual result edits are local draft state; only the
//! explicit Apply / Use target / Use source actions start a PATCH worker. Render never writes or
//! fetches.

use rune::{El, ScrollSpec, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, ScrollBar, Spinner,
    TextArea,
};

use super::components::*;
use crate::conflicts::{
    self, ConflictBlob, ConflictKind, ConflictRegion, ConflictSide, MergeChoice, PrConflict,
    ResolutionStatus,
};
use crate::icons;
use crate::model::PullRequest;
use crate::state::{ConflictBlobState, ConflictDraft, PrConflictsState, State};

const FILE_PANE_WIDTH: f32 = 300.0;
const PREVIEW_LINES: usize = if conflicts::MAX_REGION_PREVIEW_LINES < 12 {
    conflicts::MAX_REGION_PREVIEW_LINES
} else {
    12
};
const PREVIEW_LINE_CHARS: usize = 320;
const PICK_PREVIEW_LINES: usize = 40;

fn status_tone(status: ResolutionStatus) -> Tone {
    match status {
        ResolutionStatus::Unresolved => Tone::Warning,
        ResolutionStatus::PartiallyResolved => Tone::Info,
        ResolutionStatus::Resolved => Tone::Success,
    }
}

fn side_slug(side: ConflictSide) -> &'static str {
    match side {
        ConflictSide::Base => "base",
        ConflictSide::Target => "target",
        ConflictSide::Source => "source",
    }
}

#[derive(Clone)]
enum BlobUi {
    Absent,
    Loading,
    Error(String),
    Text(String),
    Binary(String),
    TooLarge(String),
}

fn blob_ui(state: &PrConflictsState, conflict: &PrConflict, side: ConflictSide) -> BlobUi {
    let Some(blob) = conflict.blob(side) else {
        return BlobUi::Absent;
    };
    match state.blob_state(&blob.object_id) {
        None | Some(ConflictBlobState::Loading) => BlobUi::Loading,
        Some(ConflictBlobState::Error(error)) => BlobUi::Error(error.clone()),
        Some(ConflictBlobState::Ready(blob)) => match blob {
            ConflictBlob::Text(text) => BlobUi::Text(text.clone()),
            ConflictBlob::Binary { note } => BlobUi::Binary(note.clone()),
            ConflictBlob::TooLarge { note } => BlobUi::TooLarge(note.clone()),
        },
    }
}

fn open_ado_button(k: &Kit, pr: &PullRequest, key: &str) -> El {
    let url = pr.web_url.clone();
    let disabled = url.trim().is_empty();
    Button::new("Open in Azure DevOps")
        .variant(ButtonVariant::Outline)
        .icon(&icons::EXTERNAL)
        .control_size(ControlSize::Small)
        .disabled(disabled)
        .on_press(move |_: &mut State, tx: &mut rune::Tx| {
            open_external(tx, &url);
        })
        .build(k)
        .key(key)
        .help("Open this pull request in the browser to resolve complex conflicts")
}

fn toolbar(k: &Kit, state: &PrConflictsState, pr: &PullRequest, compact: bool) -> El {
    let summary = if state.loaded {
        format!(
            "{} unresolved · {} resolved",
            state.unresolved_count(),
            state.resolved_count()
        )
    } else if state.loading {
        "Loading conflicts…".to_string()
    } else if state.error.is_some() {
        "Conflicts unavailable".to_string()
    } else {
        "Conflicts".to_string()
    };
    let branch_max = if compact { 140.0 } else { 190.0 };
    let branch_el = |label: &str, branch: &str, key: &str| {
        if branch.trim().is_empty() {
            return el();
        }
        text(format!("{label} · {branch}"))
            .key(key)
            .font(k.ty.small)
            .color(k.c.text_muted)
            .max_w(branch_max)
            .truncate()
            .help(format!("{label} branch {branch}"))
    };
    let mut bar = row()
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .flex_wrap()
        .center_y()
        .fill(k.c.bg_base)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .child(section_label(k, "Merge conflicts"))
        .child(branch_el("Target", &pr.target, "conflicts-target-branch"))
        .child(branch_el("Source", &pr.source, "conflicts-source-branch"))
        .child(
            text(summary)
                .key("conflicts-summary")
                .font(k.ty.small_medium)
                .color(if state.unresolved_count() > 0 {
                    k.c.warning.fg
                } else if state.loaded {
                    k.c.success.fg
                } else {
                    k.c.text_muted
                })
                .help("Unresolved and resolved conflict counts for this pull request"),
        )
        .child(el().grow(1.0))
        .child(
            IconButton::new(&icons::REFRESH)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Reload merge conflicts")
                .disabled(state.loading)
                .on_press(|s: &mut State| s.reload_pr_conflicts())
                .build(k)
                .key("conflicts-refresh"),
        );
    if state.loading {
        bar = bar.child(Spinner::new().size(12.0).build(k));
    }
    if compact {
        let url = pr.web_url.clone();
        if !url.trim().is_empty() {
            bar = bar.child(
                IconButton::new(&icons::EXTERNAL)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .label("Open in Azure DevOps")
                    .help("Open this pull request in Azure DevOps")
                    .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                        open_external(tx, &url);
                    })
                    .build(k)
                    .key("conflicts-open-ado"),
            );
        }
    } else {
        bar = bar.child(open_ado_button(k, pr, "conflicts-open-ado"));
    }
    bar
}

pub(crate) fn page(s: &State, k: &Kit, compact: bool) -> El {
    let Some(state) = &s.pr_conflicts else {
        return col()
            .key("conflicts-view")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .focusable(true)
            .no_focus_ring()
            .child(padded_card(k).key("conflicts-workspace").child(loading_row(
                k,
                "conflicts-loading",
                "Loading merge conflicts…",
            )));
    };
    let pr = &state.pr;
    let mut workspace = card(k)
        .key("conflicts-workspace")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(0.0)
        .child(toolbar(k, state, pr, compact));
    let body = if state.loading && !state.loaded && state.conflicts.is_empty() {
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(20.0)
            .child(loading_row(
                k,
                "conflicts-loading",
                "Loading merge conflicts…",
            ))
    } else if let Some(error) = &state.error
        && (!state.loaded || state.conflicts.is_empty())
    {
        col().w_full().grow(1.0).min_h(0.0).padding(16.0).child(
            banner(
                k,
                Tone::Danger,
                "Merge conflicts could not be loaded",
                error,
                Some(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.reload_pr_conflicts())
                        .build(k)
                        .key("conflicts-retry"),
                ),
            )
            .key("conflicts-error"),
        )
    } else if state.conflicts.is_empty() {
        col().w_full().grow(1.0).min_h(0.0).padding(20.0).child(
            empty_state(
                k,
                &icons::CHECK,
                "No merge conflicts",
                if pr.is_active() {
                    "Azure DevOps reports no unresolved merge conflicts for this pull request."
                } else {
                    "This pull request is no longer active, so it has no conflicts to resolve."
                },
                Some(open_ado_button(k, pr, "conflicts-empty-open-ado")),
            )
            .key("conflicts-empty"),
        )
    } else {
        let mut body = col().w_full().grow(1.0).min_h(0.0).gap(0.0);
        if let Some(error) = &state.error {
            body = body.child(
                row().w_full().padding(10.0).child(
                    banner(
                        k,
                        Tone::Warning,
                        "Could not refresh conflicts",
                        error,
                        Some(
                            Button::new("Retry")
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .on_press(|s: &mut State| s.reload_pr_conflicts())
                                .build(k)
                                .key("conflicts-retry"),
                        ),
                    )
                    .key("conflicts-refresh-error"),
                ),
            );
        }
        let content = if compact {
            col().w_full().grow(1.0).min_h(0.0).child(
                if state.show_detail && state.selected_conflict().is_some() {
                    detail_pane(s, k, state, true)
                } else {
                    list_pane(k, state, None)
                },
            )
        } else {
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(list_pane(k, state, Some(FILE_PANE_WIDTH)))
                .child(el().w(1.0).h_full().fill(k.c.border_muted))
                .child(detail_pane(s, k, state, false).grow(1.0).min_w(0.0))
        };
        body.child(content)
    };
    workspace = workspace.child(body);
    col()
        .key("conflicts-view")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .focusable(true)
        .no_focus_ring()
        .child(workspace)
}

fn loading_row(k: &Kit, key: &str, label: &str) -> El {
    row()
        .w_full()
        .padding(18.0)
        .gap(10.0)
        .center_y()
        .key(key)
        .child(Spinner::new().size(14.0).color(k.c.icon_accent).build(k))
        .child(
            text(label)
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .grow(1.0)
                .wrap(),
        )
}

fn list_pane(k: &Kit, state: &PrConflictsState, width: Option<f32>) -> El {
    let mut pane = col()
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .gap(0.0)
        .key("conflicts-list");
    pane = match width {
        Some(width) => pane.w(width).min_w(width),
        None => pane.w_full().grow(1.0),
    };
    pane = pane.child(
        row()
            .w_full()
            .px(12.0)
            .py(8.0)
            .gap(6.0)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
            .child(section_label(k, "Files"))
            .child(badge(k, state.conflicts.len().to_string(), Tone::Accent))
            .child(el().grow(1.0)),
    );
    let mut rows = col().w_full().gap(0.0).py(2.0).key("conflicts-list-rows");
    for conflict in &state.conflicts {
        rows = rows.child(conflict_row(k, state, conflict));
    }
    pane.child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .key("conflicts-list-scroll")
            .child(rows)
            .scroll_bar(k),
    )
}

fn conflict_row(k: &Kit, state: &PrConflictsState, conflict: &PrConflict) -> El {
    let selected = state.selected == Some(conflict.id);
    let status = conflict.status;
    let tone = status_tone(status);
    let type_label = conflict.type_label();
    let body = col()
        .w_full()
        .gap(3.0)
        .px(10.0)
        .py(7.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .fill(if selected {
            selection_fill(k)
        } else {
            rune::Color::TRANSPARENT
        })
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(file_badge(k, &conflict.path))
                .child(
                    text(conflict.path.clone())
                        .font(k.ty.ui)
                        .color(if selected {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .help(conflict.path.clone()),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    text(type_label.clone())
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .help(type_label),
                )
                .child(
                    badge(k, status.label(), tone)
                        .key(format!("conflict-file-status-{}", conflict.id)),
                ),
        );
    let id = conflict.id;
    let path = conflict.path.clone();
    k.interactive(body)
        .key(format!("conflict-file-{id}"))
        .help(format!("{} · {}", conflict.path, conflict.type_label()))
        .label(format!("{} · {}", path, status.label()))
        .on_press(move |s: &mut State| s.select_conflict(id))
        .focusable(true)
        .focus_selected(selected)
        .focus_fill(k.c.hover)
        .no_focus_ring()
}

fn detail_pane(s: &State, k: &Kit, state: &PrConflictsState, compact: bool) -> El {
    let Some(conflict) = state.selected_conflict() else {
        return col()
            .w_full()
            .h_full()
            .min_h(0.0)
            .center()
            .padding(24.0)
            .key("conflicts-no-selection")
            .child(empty_state(
                k,
                &icons::PULL_REQUEST,
                "Select a conflict",
                "Choose a conflicted file to inspect and resolve its merge regions.",
                None,
            ));
    };
    let saving = state.saving_conflict(conflict.id);
    let header = detail_header(k, state, conflict, compact, saving);
    let body = col()
        .w_full()
        .min_h(0.0)
        .padding(12.0)
        .gap(10.0)
        .key("conflict-detail-body")
        .child(detail_body(s, k, state, conflict, saving));
    let _ = s;
    let mut pane = col()
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .gap(0.0)
        .key("conflict-detail");
    pane = pane.child(header).child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .key("conflict-detail-scroll")
            .child(body)
            .scroll_bar(k),
    );
    if let Some(footer) = detail_footer(k, state, conflict, saving) {
        pane = pane.child(footer);
    }
    pane
}

fn detail_header(
    k: &Kit,
    state: &PrConflictsState,
    conflict: &PrConflict,
    compact: bool,
    saving: bool,
) -> El {
    let pr = &state.pr;
    let mut top = row()
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .center_y()
        .fill(k.c.bg_base)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted);
    if compact {
        top = top.child(
            IconButton::new(&icons::CHEVRON_LEFT)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Back to conflict files")
                .help("Back to conflict files")
                .on_press(|s: &mut State| s.close_conflict_detail())
                .build(k)
                .key("conflict-detail-back"),
        );
    }
    top = top
        .child(file_badge(k, &conflict.path))
        .child(
            text(conflict.path.clone())
                .key("conflict-detail-path")
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help(conflict.path.clone()),
        )
        .child(badge(k, conflict.type_label(), Tone::Info).key("conflict-detail-type"))
        .child(
            badge(k, conflict.status.label(), status_tone(conflict.status))
                .key("conflict-detail-status"),
        );
    if saving || conflict_blobs_loading(state, conflict) {
        top = top.child(Spinner::new().size(12.0).build(k));
    }
    let branch_chip = |label: &str, branch: &str, tone: Tone, key: &str| {
        if branch.trim().is_empty() {
            return el();
        }
        let fg = tone_fg(k, tone);
        row()
            .px(7.0)
            .py(2.0)
            .radius(k.radius.sm + 2.0)
            .fill(fg.alpha(0.10))
            .key(key)
            .help(format!("{label} branch {branch}"))
            .child(
                text(format!("{label} · {branch}"))
                    .font(k.ty.small)
                    .color(fg)
                    .max_w(230.0)
                    .truncate(),
            )
    };
    let mut branches = row()
        .w_full()
        .px(12.0)
        .py(7.0)
        .gap(6.0)
        .flex_wrap()
        .center_y()
        .fill(k.c.bg_base)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .child(branch_chip(
            "Target",
            &pr.target,
            Tone::Info,
            "conflict-target-branch",
        ))
        .child(branch_chip(
            "Source",
            &pr.source,
            Tone::Accent,
            "conflict-source-branch",
        ));
    if let Some(commit) = conflict
        .merge_base_commit
        .as_deref()
        .filter(|commit| !commit.trim().is_empty())
    {
        branches = branches.child(
            text(format!("Base {}", &commit[..commit.len().min(8)]))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key("conflict-base-commit")
                .truncate()
                .help(format!("Merge base commit {commit}")),
        );
    }
    let parent = conflict
        .merge_target_commit
        .as_deref()
        .filter(|commit| !commit.trim().is_empty());
    let source = conflict
        .merge_source_commit
        .as_deref()
        .filter(|commit| !commit.trim().is_empty());
    if let (Some(parent), Some(source)) = (parent, source) {
        branches = branches.help(format!(
            "Target branch {} at {} · source branch {} at {}",
            pr.target,
            &parent[..parent.len().min(8)],
            pr.source,
            &source[..source.len().min(8)]
        ));
    }
    let branches = branches.child(el().grow(1.0));
    col()
        .w_full()
        .gap(0.0)
        .child(top)
        .child(branches)
        .key("conflict-detail-header")
}

fn conflict_blobs_loading(state: &PrConflictsState, conflict: &PrConflict) -> bool {
    let sides: &[ConflictSide] = match conflict.kind() {
        ConflictKind::TextMerge => &[
            ConflictSide::Base,
            ConflictSide::Target,
            ConflictSide::Source,
        ],
        ConflictKind::PickOne => &[ConflictSide::Target, ConflictSide::Source],
        ConflictKind::Unsupported => &[],
    };
    sides
        .iter()
        .any(|side| matches!(blob_ui(state, conflict, *side), BlobUi::Loading))
}

fn feedback_row(k: &Kit, state: &PrConflictsState, conflict_id: i64) -> Option<El> {
    if let Some(error) = &state.apply_error {
        return Some(
            banner(k, Tone::Danger, "Resolution was not saved", error, None)
                .key("conflict-apply-error"),
        );
    }
    if let Some(notice) = &state.notice {
        let _ = conflict_id;
        return Some(
            banner(k, Tone::Success, "Resolution saved", notice, None).key("conflict-apply-notice"),
        );
    }
    None
}

fn resolved_summary(k: &Kit, conflict: &PrConflict) -> Option<El> {
    let summary = conflict.resolution_summary()?;
    let fg = k.c.success.fg;
    Some(
        row()
            .w_full()
            .padding(10.0)
            .gap(8.0)
            .center_y()
            .radius(k.radius.md)
            .fill(fg.alpha(0.09))
            .border(1.0, fg.alpha(0.22))
            .key("conflict-resolved-summary")
            .child(icon_el(&icons::CHECK, 14.0, fg))
            .child(
                text(format!("Resolved · {summary}"))
                    .font(k.ty.small_medium)
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            ),
    )
}

fn detail_body(
    s: &State,
    k: &Kit,
    state: &PrConflictsState,
    conflict: &PrConflict,
    saving: bool,
) -> El {
    let mut body = col().w_full().min_w(0.0).gap(10.0);
    if let Some(feedback) = feedback_row(k, state, conflict.id) {
        body = body.child(feedback);
    }
    if let Some(resolved) = resolved_summary(k, conflict) {
        body = body.child(resolved);
    }
    if let Some(error) = conflict
        .resolution_error
        .as_deref()
        .filter(|error| !error.trim().is_empty())
    {
        body = body.child(
            banner(
                k,
                Tone::Warning,
                "Azure DevOps reported a resolution issue",
                error,
                None,
            )
            .key("conflict-resolution-error"),
        );
    }
    if conflict.kind() == ConflictKind::Unsupported {
        let pr = &state.pr;
        return body.child(
            col()
                .w_full()
                .padding(14.0)
                .gap(8.0)
                .key(format!("conflict-unsupported-{}", conflict.id))
                .child(
                    text(conflict.explanation())
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .w_full()
                        .wrap(),
                )
                .child(open_ado_button(
                    k,
                    pr,
                    &format!("conflict-open-ado-{}", conflict.id),
                )),
        );
    }
    if conflict.kind() == ConflictKind::PickOne {
        body = body
            .child(
                text(conflict.explanation())
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .w_full()
                    .wrap(),
            )
            .child(pick_one_sides(k, state, conflict));
        if let Some(errors) = side_errors(k, state, conflict) {
            body = body.child(errors);
        }
        return body;
    }
    // Text merge (may fall back to whole-file choices for binary/oversized/over-cap files).
    let draft = state
        .draft
        .as_ref()
        .filter(|draft| draft.conflict_id == conflict.id);
    let errors = side_errors(k, state, conflict);
    let loading = conflict_blobs_loading(state, conflict);
    if loading {
        return body
            .child(loading_row(
                k,
                "conflict-blobs-loading",
                "Loading file contents…",
            ))
            .child(whole_file_row(s, k, conflict, saving, "Use"));
    }
    if let Some(errors) = errors {
        return body
            .child(errors)
            .child(whole_file_row(s, k, conflict, saving, "Use"));
    }
    let Some(draft) = draft else {
        // Blobs may still be resolving or a non-text side has no content; whole-file choices are
        // always a safe fallback.
        return body
            .child(
                banner(
                    k,
                    Tone::Info,
                    "Whole-file resolution",
                    "Per-region merging is not available for this file right now. Choose the target or source side.",
                    None,
                )
                .key("conflict-fallback"),
            )
            .child(whole_file_row(s, k, conflict, saving, "Use"));
    };
    if let Some(note) = &draft.fallback_note {
        return body
            .child(
                banner(k, Tone::Info, "Whole-file resolution", note, None).key("conflict-fallback"),
            )
            .child(whole_file_row(s, k, conflict, saving, "Use"));
    }
    let Some(merge) = &draft.merge else {
        return body.child(whole_file_row(s, k, conflict, saving, "Use"));
    };
    body = body.child(whole_file_row(s, k, conflict, saving, "Use"));
    if merge.regions.is_empty() {
        body = body.child(
            banner(
                k,
                Tone::Info,
                "No overlapping regions",
                "The target and source changes merge cleanly. Review the result below and apply it, or choose a whole-file side above.",
                None,
            )
            .key("conflict-no-regions"),
        );
    }
    for region in &merge.regions {
        body = body.child(region_card(s, k, conflict, region, draft, saving));
    }
    body.child(result_pane(k, conflict, draft, saving))
}

fn side_errors(k: &Kit, state: &PrConflictsState, conflict: &PrConflict) -> Option<El> {
    let sides: Vec<ConflictSide> = match conflict.kind() {
        ConflictKind::TextMerge => vec![
            ConflictSide::Base,
            ConflictSide::Target,
            ConflictSide::Source,
        ],
        ConflictKind::PickOne => vec![ConflictSide::Target, ConflictSide::Source],
        ConflictKind::Unsupported => Vec::new(),
    };
    let mut has_error = false;
    let mut col_el = col().w_full().gap(6.0);
    for side in sides {
        if let BlobUi::Error(error) = blob_ui(state, conflict, side) {
            has_error = true;
            let key = format!("conflict-blob-error-{}", side_slug(side));
            let retry_key = format!("conflict-blob-retry-{}", side_slug(side));
            col_el = col_el.child(
                banner(
                    k,
                    Tone::Danger,
                    &format!("Could not load {} content", side.label().to_lowercase()),
                    &error,
                    Some(
                        Button::new("Retry")
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(move |s: &mut State| s.retry_conflict_blob(side))
                            .build(k)
                            .key(retry_key),
                    ),
                )
                .key(key),
            );
        }
    }
    has_error.then_some(col_el)
}

fn whole_file_row(s: &State, k: &Kit, conflict: &PrConflict, saving: bool, verb: &str) -> El {
    let _ = s;
    let id = conflict.id;
    let target_label = format!("{verb} target");
    let source_label = format!("{verb} source");
    row()
        .w_full()
        .gap(6.0)
        .flex_wrap()
        .center_y()
        .key(format!("conflict-whole-file-{}", conflict.id))
        .child(text("Whole file").font(k.ty.small).color(k.c.text_faint))
        .child(
            Button::new(target_label)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(saving)
                .help("Resolve the whole file with the target branch content")
                .on_press(move |s: &mut State| {
                    s.apply_conflict_whole(id, ConflictSide::Target);
                })
                .build(k)
                .key(format!("conflict-use-target-{id}")),
        )
        .child(
            Button::new(source_label)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(saving)
                .help("Resolve the whole file with the source branch content")
                .on_press(move |s: &mut State| {
                    s.apply_conflict_whole(id, ConflictSide::Source);
                })
                .build(k)
                .key(format!("conflict-use-source-{id}")),
        )
}

fn side_metadata(conflict: &PrConflict, side: ConflictSide) -> String {
    match conflict.blob(side) {
        Some(blob) => match blob.size {
            Some(size) => format!(
                "{} · {}",
                side.label(),
                crate::diff::human_size(size as usize)
            ),
            None => side.label().to_string(),
        },
        None => format!("{} · deleted", side.label()),
    }
}

fn pick_one_sides(k: &Kit, state: &PrConflictsState, conflict: &PrConflict) -> El {
    let mut row_el = row().w_full().gap(8.0).items_start();
    for (side, tone) in [
        (ConflictSide::Target, Tone::Info),
        (ConflictSide::Source, Tone::Accent),
    ] {
        let mut pane = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(0.0)
            .radius(k.radius.md)
            .border(1.0, k.c.border_muted)
            .key(format!("conflict-pick-{}", side_slug(side)))
            .child(
                row()
                    .w_full()
                    .px(8.0)
                    .py(5.0)
                    .gap(6.0)
                    .center_y()
                    .fill(tone_fg(k, tone).alpha(0.12))
                    .child(
                        text(side.label())
                            .font(k.ty.small_medium)
                            .color(tone_fg(k, tone)),
                    )
                    .child(el().grow(1.0))
                    .child(
                        text(side_metadata(conflict, side))
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .truncate(),
                    ),
            );
        let content = match blob_ui(state, conflict, side) {
            BlobUi::Absent => col().w_full().padding(10.0).child(
                text("No file on this side. Choosing it deletes the file.")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .w_full()
                    .wrap(),
            ),
            BlobUi::Loading => loading_row(
                k,
                &format!("conflict-pick-loading-{}", side_slug(side)),
                "Loading content…",
            ),
            BlobUi::Error(error) => {
                banner(k, Tone::Danger, "Could not load this side", &error, None)
            }
            BlobUi::Binary(note) | BlobUi::TooLarge(note) => col().w_full().padding(10.0).child(
                text(note)
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .w_full()
                    .wrap(),
            ),
            BlobUi::Text(value) => code_preview(
                k,
                &value,
                1,
                &format!("conflict-pick-code-{}", side_slug(side)),
                PICK_PREVIEW_LINES,
            ),
        };
        pane = pane.child(content);
        row_el = row_el.child(pane);
    }
    row_el
}

fn region_base_strip(k: &Kit, conflict_id: i64, region: &ConflictRegion) -> El {
    let compact_base = conflicts::clip_line(
        &region
            .base_text
            .replace(['\r', '\n'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        140,
    );
    let base_text = if region.base_text.is_empty() {
        "no base lines".to_string()
    } else if compact_base.trim().is_empty() {
        "blank lines".to_string()
    } else {
        compact_base
    };
    row()
        .w_full()
        .px(10.0)
        .py(5.0)
        .gap(6.0)
        .center_y()
        .fill(k.c.layer_01)
        .key(format!(
            "conflict-region-{conflict_id}-{}-base",
            region.index
        ))
        .child(text("Base").font(k.ty.small_medium).color(k.c.text_faint))
        .child(
            text(region.base_range.label())
                .font(k.ty.small)
                .color(k.c.text_faint),
        )
        .child(el().grow(1.0))
        .child(
            text(base_text)
                .font(k.ty.mono)
                .color(k.c.text_muted)
                .min_w(0.0)
                .truncate()
                .help(region.base_text.clone()),
        )
}

fn code_preview(k: &Kit, value: &str, start_line: usize, key: &str, max_lines: usize) -> El {
    let mut lines = col().w_full().min_w(0.0).gap(0.0).py(4.0).key(key);
    let mut shown = 0usize;
    let mut total = 0usize;
    for (index, raw) in value.split_inclusive('\n').enumerate() {
        total += 1;
        if index >= max_lines {
            continue;
        }
        shown += 1;
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let display = conflicts::clip_line(line, PREVIEW_LINE_CHARS.min(conflicts::MAX_LINE_CHARS));
        let display = if display.is_empty() {
            " ".to_string()
        } else {
            display
        };
        lines = lines.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_start()
                .px(6.0)
                .child(
                    text((start_line + index).to_string())
                        .font(k.ty.mono)
                        .color(k.c.text_faint)
                        .w(34.0)
                        .pr(6.0)
                        .truncate(),
                )
                .child(
                    text(display)
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap_anywhere(),
                ),
        );
    }
    if total == 0 {
        lines = lines.child(
            row().w_full().px(8.0).py(6.0).child(
                text("No lines on this side")
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            ),
        );
    } else if total > shown {
        lines = lines.child(
            row().w_full().px(8.0).py(4.0).child(
                text(format!("… {} more lines", total - shown))
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            ),
        );
    }
    lines
}

fn region_card(
    s: &State,
    k: &Kit,
    conflict: &PrConflict,
    region: &ConflictRegion,
    draft: &ConflictDraft,
    saving: bool,
) -> El {
    let _ = s;
    let id = conflict.id;
    let index = region.index;
    let total = draft
        .merge
        .as_ref()
        .map(|merge| merge.regions.len())
        .unwrap_or(0);
    let chosen = draft.choices.get(index).copied().flatten();
    let meta = format!(
        "Base {} · Target {} · Source {}",
        region.base_range.label(),
        region.target_range.label(),
        region.source_range.label()
    );
    let choice_button = |label: &str, choice: MergeChoice, selected: bool, key_suffix: &str| {
        Button::new(label)
            .variant(if selected {
                ButtonVariant::Submit
            } else {
                ButtonVariant::Outline
            })
            .control_size(ControlSize::Small)
            .disabled(saving)
            .help(choice.help())
            .on_press(move |s: &mut State| {
                s.set_conflict_region_choice(id, index, choice);
            })
            .build(k)
            .key(format!("conflict-region-{id}-{index}-{key_suffix}"))
    };
    col()
        .w_full()
        .min_w(0.0)
        .gap(0.0)
        .radius(k.radius.md)
        .border(1.0, k.c.border_base)
        .fill(k.c.layer_01)
        .key(format!("conflict-region-{id}-{index}"))
        .child(
            row()
                .w_full()
                .px(10.0)
                .py(7.0)
                .gap(6.0)
                .flex_wrap()
                .center_y()
                .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
                .child(
                    text(format!("Region {} of {}", index + 1, total))
                        .font(k.ty.small_medium)
                        .color(k.c.text_base),
                )
                .child(
                    text(meta.clone())
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .truncate()
                        .help(meta),
                )
                .child(el().grow(1.0)),
        )
        .child(region_base_strip(k, id, region))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .items_start()
                .padding(8.0)
                .child(region_side_pane(
                    k,
                    "Target",
                    Tone::Info,
                    &region.target_text,
                    region.target_range.start,
                    &format!("conflict-region-{id}-{index}-target-pane"),
                ))
                .child(region_side_pane(
                    k,
                    "Source",
                    Tone::Accent,
                    &region.source_text,
                    region.source_range.start,
                    &format!("conflict-region-{id}-{index}-source-pane"),
                )),
        )
        .child(
            row()
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(6.0)
                .flex_wrap()
                .center_y()
                .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted)
                .child(choice_button(
                    MergeChoice::Target.label(),
                    MergeChoice::Target,
                    chosen == Some(MergeChoice::Target),
                    "target",
                ))
                .child(choice_button(
                    MergeChoice::Source.label(),
                    MergeChoice::Source,
                    chosen == Some(MergeChoice::Source),
                    "source",
                ))
                .child(choice_button(
                    "Keep both (target, then source)",
                    MergeChoice::Both,
                    chosen == Some(MergeChoice::Both),
                    "both",
                ))
                .child(el().grow(1.0)),
        )
}

fn region_side_pane(
    k: &Kit,
    label: &str,
    tone: Tone,
    value: &str,
    start_line: usize,
    key: &str,
) -> El {
    let fg = tone_fg(k, tone);
    let line_count = value.split_inclusive('\n').count();
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(0.0)
        .radius(k.radius.sm + 2.0)
        .border(1.0, k.c.border_muted)
        .fill(k.c.bg_base)
        .key(key)
        .child(
            row()
                .w_full()
                .px(8.0)
                .py(5.0)
                .gap(6.0)
                .center_y()
                .fill(fg.alpha(0.12))
                .child(text(label).font(k.ty.small_medium).color(fg))
                .child(el().grow(1.0))
                .child(
                    text(if line_count == 0 {
                        "no lines".to_string()
                    } else if line_count == 1 {
                        format!("line {start_line}")
                    } else {
                        format!("lines {start_line}–{}", start_line + line_count - 1)
                    })
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .truncate(),
                ),
        )
        .child(code_preview(
            k,
            value,
            start_line,
            &format!("{key}-code"),
            PREVIEW_LINES,
        ))
}

fn result_pane(k: &Kit, conflict: &PrConflict, draft: &ConflictDraft, saving: bool) -> El {
    let id = conflict.id;
    let regions = draft
        .merge
        .as_ref()
        .map(|merge| merge.region_count())
        .unwrap_or(0);
    let chosen = draft
        .choices
        .iter()
        .filter(|choice| choice.is_some())
        .count();
    let status = if draft.manual_dirty {
        "Manual edit ready to apply".to_string()
    } else if chosen >= regions {
        "Ready to apply".to_string()
    } else {
        format!(
            "{chosen} of {regions} region{} chosen",
            if regions == 1 { "" } else { "s" }
        )
    };
    let mut header = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(section_label(k, "Result"))
        .child(el().grow(1.0));
    if draft.manual_dirty {
        header =
            header.child(badge(k, "Edited manually", Tone::Warning).key("conflict-result-dirty"));
    }
    header = header.child(
        text(status)
            .key("conflict-result-status")
            .font(k.ty.small)
            .color(if draft.complete() {
                k.c.success.fg
            } else {
                k.c.text_faint
            })
            .truncate(),
    );
    let mut editor = TextArea::new(&draft.editor)
        .label("Merged result")
        .placeholder("Merged file contents")
        .rows(7)
        .max_height(200.0)
        .width(None)
        .return_inserts_newline(true)
        .reveal_caret_on_focus(true)
        .disabled(saving);
    editor = editor
        .on_edit(|s: &mut State| {
            &mut s
                .pr_conflicts
                .as_mut()
                .expect("conflicts open")
                .draft
                .as_mut()
                .expect("conflict draft")
                .editor
        })
        .on_change(|s: &mut State, _: &mut rune::Tx| s.sync_conflict_result_edit());
    col()
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .key(format!("conflict-result-{id}"))
        .child(header)
        .child(
            editor
                .build(k)
                .key(format!("conflict-result-editor-{id}")),
        )
        .child(
            text("Unresolved regions show <<<<<<< Target / ======= / >>>>>>> Source markers. Manual edits apply as user-merged content.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap(),
        )
}

fn detail_footer(
    k: &Kit,
    state: &PrConflictsState,
    conflict: &PrConflict,
    saving: bool,
) -> Option<El> {
    let id = conflict.id;
    let draft = state.draft.as_ref().filter(|draft| draft.conflict_id == id);
    let any_saving = state.saving.is_some();
    let mut footer = row()
        .w_full()
        .px(12.0)
        .py(9.0)
        .gap(8.0)
        .flex_wrap()
        .center_y()
        .fill(k.c.bg_base)
        .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted)
        .key("conflict-detail-footer");
    match conflict.kind() {
        ConflictKind::Unsupported => None,
        ConflictKind::PickOne => {
            let target_deleted = conflict.target_blob.is_none();
            let source_deleted = conflict.source_blob.is_none();
            footer = footer
                .child(
                    text(if saving {
                        "Saving resolution…"
                    } else {
                        "Choose which side to keep"
                    })
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .key("conflict-footer-hint"),
                )
                .child(el().grow(1.0))
                .child(
                    Button::new(if target_deleted {
                        "Choose target (delete)"
                    } else {
                        "Choose target"
                    })
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .disabled(any_saving)
                    .on_press(move |s: &mut State| {
                        s.apply_conflict_whole(id, ConflictSide::Target);
                    })
                    .build(k)
                    .key(format!("conflict-use-target-{id}")),
                )
                .child(
                    Button::new(if source_deleted {
                        "Choose source (delete)"
                    } else {
                        "Choose source"
                    })
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .disabled(any_saving)
                    .on_press(move |s: &mut State| {
                        s.apply_conflict_whole(id, ConflictSide::Source);
                    })
                    .build(k)
                    .key(format!("conflict-use-source-{id}")),
                );
            if saving {
                footer = footer.child(Spinner::new().size(12.0).build(k));
            }
            Some(footer)
        }
        ConflictKind::TextMerge => {
            let draft = draft.filter(|draft| draft.merge.is_some())?;
            let complete = draft.complete() && !any_saving;
            footer = footer
                .child(
                    Button::new("Reset to choices")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .disabled(!draft.manual_dirty || any_saving)
                        .help("Discard manual edits and rebuild the result from the region choices")
                        .on_press(|s: &mut State| s.reset_conflict_draft())
                        .build(k)
                        .key(format!("conflict-reset-{id}")),
                )
                .child(el().grow(1.0))
                .child(
                    Button::new(if saving {
                        "Saving…"
                    } else {
                        "Apply resolution"
                    })
                    .variant(ButtonVariant::Submit)
                    .icon(&icons::CHECK)
                    .control_size(ControlSize::Small)
                    .disabled(!complete)
                    .help(if saving {
                        "Saving the conflict resolution"
                    } else if draft.complete() {
                        "Send this resolution to Azure DevOps"
                    } else {
                        "Choose a resolution for every region or edit the result first"
                    })
                    .on_press(move |s: &mut State| s.apply_conflict_resolution(id))
                    .build(k)
                    .key(format!("conflict-apply-{id}")),
                );
            if saving {
                footer = footer.child(Spinner::new().size(12.0).build(k));
            }
            Some(footer)
        }
    }
}
