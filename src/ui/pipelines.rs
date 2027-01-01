//! Pipeline run detail: stage summary, timeline, log reader, trigger and cancel actions. The
//! triage overview and inspector live in `pipeline_view.rs`; both share explicit `State` writes.

use std::rc::Rc;

use rune::{Color, El, ScrollSpec, Span, TextHighlight, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, ScrollBar, Spinner,
    TextInput,
};

use super::components::*;
use super::pipeline_view::{
    approval_display_label, branch_label_el, run_status_marker, test_summary_line, timeline_status,
    unavailable_section_text,
};
use crate::icons;
use crate::model::{
    ApprovalDecision, BuildArtifact, PipelineApproval, PipelineRun, RunDetail, TimelineRecord,
    relative_time,
};
use crate::state::{RunDetailTab, RunLog, RunView, State, first_error_line};

fn timeline_loading(k: &Kit) -> El {
    let mut rows = col()
        .w_full()
        .gap(1.0)
        .label("Loading timeline…")
        .help("Loading timeline…");
    for (indent, name_grow, status_grow, duration_w) in [
        (8.0, 34.0, 22.0, 26.0),
        (22.0, 46.0, 28.0, 22.0),
        (22.0, 38.0, 24.0, 30.0),
        (36.0, 30.0, 18.0, 24.0),
        (22.0, 42.0, 20.0, 28.0),
    ] {
        rows = rows.child(
            row()
                .w_full()
                .padding(7.0)
                .pl(indent)
                .gap(8.0)
                .center_y()
                .child(el().size(11.0, 11.0).radius(5.5).fill(k.c.layer_02))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(5.0)
                        .child(loading_line(k, 9.0, name_grow))
                        .child(loading_line(k, 7.0, status_grow)),
                )
                .child(
                    el().h(8.0)
                        .w(duration_w)
                        .radius(k.radius.sm)
                        .fill(k.c.layer_02),
                ),
        );
    }
    rows
}

fn log_loading(k: &Kit) -> El {
    let mut lines = col()
        .w_full()
        .gap(7.0)
        .padding(12.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .label("Loading log…")
        .help("Loading log…");
    for grow in [46.0, 64.0, 32.0, 72.0, 54.0, 38.0] {
        lines = lines.child(loading_line(k, 8.0, grow));
    }
    lines
}

pub fn view(s: &State, k: &Kit, compact: bool) -> El {
    s.begin_pipeline_run_pr_visibility();
    if s.run_view.is_some() {
        run_detail(s, k, compact)
    } else {
        super::pipeline_view::overview(s, k, compact)
    }
}

fn run_detail(s: &State, k: &Kit, compact: bool) -> El {
    let view = s.run_view.as_ref().expect("checked by caller");
    let detail = view.detail.as_ref();
    let run = detail.map(|d| &d.run);

    let mut page = col().key("screen-run").w_full().gap(14.0);
    if !compact {
        page = page.grow(1.0).min_h(0.0);
    }

    let mut title_row = row()
        .key("run-title-row")
        .w_full()
        .gap(8.0)
        .center_y()
        .min_h(24.0);
    if let Some(run) = run {
        title_row = title_row
            .child(
                text(run.pipeline_name.clone())
                    .key("run-title")
                    .font(subpage(k))
                    .color(k.c.text_base)
                    .truncate()
                    .help(run.pipeline_name.clone()),
            )
            .child(
                text(format!("#{}", run.build_number))
                    .key("run-build-number")
                    .font(k.ty.ui_medium)
                    .color(k.c.text_muted)
                    .truncate()
                    .help(format!("Build #{}", run.build_number)),
            )
            .child(run_status_marker(k, run));
        if run.running() && view.error.is_none() {
            title_row = title_row.child(live_indicator(k));
        }
    } else {
        title_row = title_row.child(
            text("Run")
                .key("run-title")
                .font(subpage(k))
                .color(k.c.text_base),
        );
    }

    if let Some(run) = run {
        s.note_pipeline_run_pr_visible(run);
    }
    let context = run.map(|run| {
        format!(
            "{} / {} / {} / queued {}",
            run.org_name,
            run.project,
            s.pipeline_run_subject(run),
            relative_time(&run.queue_time)
        )
    });
    let mut heading = col()
        .key("run-header")
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(title_row);
    heading = heading.child(match context {
        Some(context) => text(context.clone())
            .key("run-context")
            .font(k.ty.small)
            .color(k.c.text_faint)
            .truncate()
            .help(context),
        None => text(if view.loading {
            "Loading run detail"
        } else {
            "Run detail unavailable"
        })
        .font(k.ty.small)
        .color(k.c.text_faint),
    });

    let mut actions = row().gap(8.0).center_y().flex_wrap();
    if view.loading {
        actions = actions.child(Spinner::new().size(14.0).build(k));
    }
    if let Some(run) = run {
        actions = actions.child(
            Button::new("Run again")
                .variant(ButtonVariant::Outline)
                .icon(&icons::PLAY)
                .control_size(ControlSize::Small)
                .on_press({
                    let run = run.clone();
                    move |s: &mut State| s.rerun_run(&run)
                })
                .build(k)
                .key("run-again"),
        );
        if let Some((pr_id, _)) = s.pipeline_run_pr_target(run) {
            let pr_run = run.clone();
            actions = actions.child(
                Button::new(format!("Pull request #{pr_id}"))
                    .variant(ButtonVariant::Outline)
                    .icon(&icons::PULL_REQUEST)
                    .control_size(ControlSize::Small)
                    .help(format!("Open pull request #{pr_id} in DevBridge"))
                    .on_press(move |s: &mut State| {
                        s.open_pipeline_run_pr(&pr_run);
                    })
                    .build(k)
                    .key("run-open-pr"),
            );
        }
        actions = actions.child(
            IconButton::new(&icons::EXTERNAL)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Open in Azure DevOps")
                .help("Open this run in Azure DevOps in the default browser")
                .on_press({
                    let url = run.web_url.clone();
                    move |_: &mut State, tx: &mut rune::Tx| {
                        open_external(tx, &url);
                    }
                })
                .build(k)
                .key("run-open-ado"),
        );
        if run.running() {
            let run = run.clone();
            actions = actions.child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Danger)
                    .icon(&icons::STOP)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut State| s.request_cancel(&run))
                    .build(k)
                    .key("run-cancel"),
            );
        }
    }
    page = page.child(
        row()
            .w_full()
            .gap(12.0)
            .items_start()
            .center_y()
            .child(heading)
            .child(actions),
    );

    if let Some(error) = &view.error {
        page = page.child(banner(
            k,
            Tone::Danger,
            "Could not load run",
            error,
            Some(
                Button::new("Retry")
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut State| s.reload_run())
                    .build(k),
            ),
        ));
    }
    if let Some(detail) = detail {
        if let Some(error) = &detail.error {
            page = page.child(banner(
                k,
                Tone::Warning,
                "Timeline unavailable",
                error,
                None,
            ));
        }
        page =
            page.child(meta_strip(s, k, s.show_system_run_parameters, &detail.run).key("run-meta"));
    }

    let (attention, attention_help) = evidence_attention(detail);
    let mut tabs = page_tab_strip(k)
        .key("run-detail-tabs")
        .role("tablist")
        .label("Run sections");
    for tab in RunDetailTab::ALL {
        let label = if tab == RunDetailTab::Evidence && attention > 0 {
            format!("{} ({attention})", tab.label())
        } else {
            tab.label().to_string()
        };
        tabs = tabs.child(
            page_tab(
                k,
                label,
                None,
                s.run_detail_tab == tab,
                format!("run-detail-tab-{}", tab.slug()),
                move |s: &mut State| s.set_run_detail_tab(tab),
            )
            .help(match tab {
                RunDetailTab::Timeline => "Show the run timeline and step logs",
                RunDetailTab::Evidence => attention_help
                    .as_deref()
                    .unwrap_or("Show approvals, tests and artifacts"),
            }),
        );
    }
    page = page.child(tabs);
    let panel = match s.run_detail_tab {
        RunDetailTab::Timeline => timeline_panel(k, view, compact),
        RunDetailTab::Evidence => evidence_panel(k, view, compact),
    };
    page.child(panel)
}

/// The Timeline tab body: the stage summary above a two-column split that keeps the collapsible
/// step list on the left and the selected step's log reader on the right.
fn timeline_panel(k: &Kit, view: &RunView, compact: bool) -> El {
    let mut panel = col().w_full().gap(10.0);
    if !compact {
        panel = panel.grow(1.0).min_h(0.0);
    }
    if let Some(stepper) = view
        .detail
        .as_ref()
        .and_then(|detail| stage_stepper(k, detail))
    {
        panel = panel.child(stepper);
    }
    panel.child(timeline_split(k, view, compact))
}

/// The steps share of the Timeline split; the log reader takes the remaining width.
const TIMELINE_SPLIT_LEFT_GROW: f32 = 37.0;
/// The log reader share of the Timeline split.
const TIMELINE_SPLIT_RIGHT_GROW: f32 = 63.0;
/// Compact run detail sits in the page scroller, so the split keeps a bounded height that fits
/// both columns together beside the page header instead of collapsing to their content.
const TIMELINE_SPLIT_COMPACT_HEIGHT: f32 = 360.0;

fn timeline_split(k: &Kit, view: &RunView, compact: bool) -> El {
    let mut split = row()
        .key("run-timeline-split")
        .w_full()
        .gap(12.0)
        .items_stretch();
    if compact {
        split = split.h(TIMELINE_SPLIT_COMPACT_HEIGHT);
    } else {
        split = split.grow(1.0).min_h(0.0);
    }
    split.child(timeline_card(k, view)).child(log_card(k, view))
}

/// Pending approvals and failed tests are real exceptions worth surfacing on the Evidence tab
/// as a plain count; default runs keep a quiet label.
fn evidence_attention(detail: Option<&RunDetail>) -> (usize, Option<String>) {
    let Some(detail) = detail else {
        return (0, None);
    };
    let pending = detail.pending_approvals().count();
    let failed_tests = detail
        .tests
        .as_ref()
        .map_or(0, |summary| summary.failed.max(0) as usize);
    let count = pending + failed_tests;
    if count == 0 {
        return (0, None);
    }
    let mut parts = Vec::new();
    if pending > 0 {
        parts.push(format!(
            "{pending} pending approval{}",
            if pending == 1 { "" } else { "s" }
        ));
    }
    if failed_tests > 0 {
        parts.push(format!(
            "{failed_tests} failed test{}",
            if failed_tests == 1 { "" } else { "s" }
        ));
    }
    (count, Some(format!("Show evidence: {}", parts.join(", "))))
}

/// The Evidence tab body: pending approvals, tests and artifacts without duplicating the
/// overview inspector. An empty tab says what the run would show here.
fn evidence_panel(k: &Kit, view: &RunView, compact: bool) -> El {
    let detail = view.detail.as_ref();
    let mut body = col().w_full().gap(10.0);
    let has_approvals = detail
        .is_some_and(|detail| detail.has_pending_approvals() || detail.approvals_error.is_some());
    let has_evidence = detail.is_some_and(|detail| {
        detail
            .tests
            .as_ref()
            .is_some_and(|summary| !summary.is_empty())
            || detail.tests_error.is_some()
            || !detail.artifacts.is_empty()
            || detail.artifacts_error.is_some()
    });
    if detail.is_some() {
        if has_approvals && let Some(section) = run_approvals_card(k, view) {
            body = body.child(section);
        }
        if has_evidence && let Some(section) = run_evidence_card(k, view) {
            body = body.child(section);
        }
        if !has_approvals && !has_evidence {
            body = body.child(
                padded_card(k).key("run-evidence-empty").child(
                    text("No approvals, tests or artifacts for this run.")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                ),
            );
        }
    } else if view.loading {
        body = body.child(
            padded_card(k).key("run-evidence-loading").child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(Spinner::new().size(12.0).build(k))
                    .child(
                        text("Loading run evidence…")
                            .font(k.ty.ui)
                            .color(k.c.text_muted),
                    ),
            ),
        );
    } else {
        body = body.child(
            padded_card(k).key("run-evidence-empty").child(
                text("No approvals, tests or artifacts for this run.")
                    .font(k.ty.ui)
                    .color(k.c.text_muted),
            ),
        );
    }
    if compact {
        body
    } else {
        col()
            .key("run-evidence-panel")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(12.0)
            .child(body)
            .scroll_bar(k)
    }
}

/// A quiet marker in the run header while background polling is active.
fn live_indicator(k: &Kit) -> El {
    row()
        .key("run-live")
        .gap(5.0)
        .center_y()
        .child(Spinner::new().size(10.0).color(k.c.info.fg).build(k))
        .child(text("Auto-refreshing").font(k.ty.small).color(k.c.info.fg))
}

fn meta_strip(s: &State, k: &Kit, show_system: bool, run: &PipelineRun) -> El {
    s.note_pipeline_run_pr_visible(run);
    let pr_info = s.pipeline_run_pr_info(run);
    let subject = s.pipeline_run_subject(run);
    let subject_label = if pr_info.is_some() {
        "Pull request"
    } else {
        "Branch"
    };
    let item = |label: &str, value: El| {
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(section_label(k, label))
            .child(value)
    };
    let text_value = |label: &str, value: String| {
        text(value)
            .font(k.ty.ui)
            .color(k.c.text_base)
            .truncate()
            .help(label.to_string())
    };
    let subject_value = if pr_info.is_some() {
        text_value(subject_label, subject)
    } else {
        let clickable = s.repo_for_pipeline_run(run).is_some();
        branch_label_el(
            k,
            run,
            "run-meta-branch".to_string(),
            k.ty.ui,
            k.c.text_base,
            false,
            clickable,
        )
    };
    padded_card(k)
        .padding(12.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(14.0)
                .wrap()
                .child(item("Duration", text_value("Duration", run.duration())))
                .child(item(subject_label, subject_value))
                .child(item(
                    "Requested by",
                    text_value("Requested by", run.requested_by.clone()),
                ))
                .child(item(
                    "Queued",
                    text_value("Queued", relative_time(&run.queue_time)),
                ))
                .child(item("Run ID", text_value("Run ID", run.id.to_string()))),
        )
        .child(super::pipeline_view::run_parameters_block(
            k,
            &run.parameters,
            "run-parameters",
            "run-parameter",
            show_system,
            true,
        ))
}

fn run_approvals_card(k: &Kit, view: &RunView) -> Option<El> {
    let detail = view.detail.as_ref()?;
    let pending: Vec<&PipelineApproval> = detail.pending_approvals().collect();
    if pending.is_empty() && detail.approvals_error.is_none() {
        return None;
    }
    let run = detail.run.clone();
    let mut card = padded_card(k).padding(12.0).gap(8.0).key("run-approvals");
    let mut header = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(card_title(k, "Approvals").grow(1.0));
    if !pending.is_empty() {
        header = header.child(badge(
            k,
            format!("{} pending", pending.len()),
            Tone::Warning,
        ));
    }
    card = card.child(header);
    if let Some(error) = &detail.approvals_error {
        card = card.child(unavailable_section_text(
            k,
            "Approvals unavailable",
            error,
            "run-approvals-unavailable".into(),
        ));
    }
    for approval in pending {
        let label = approval_display_label(detail, approval);
        let approvers = approval.approver_names();
        let approve = approval.clone();
        let reject = approval.clone();
        let approve_run = run.clone();
        let reject_run = run.clone();
        let item = row()
            .w_full()
            .gap(10.0)
            .center_y()
            .key(format!("run-approval-{}", approval.id))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(label)
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base)
                            .truncate(),
                    )
                    .child({
                        let mut meta = col().w_full().gap(2.0);
                        if !approval.instructions.trim().is_empty() {
                            meta = meta.child(
                                text(approval.instructions.trim().to_string())
                                    .font(k.ty.small)
                                    .color(k.c.text_muted)
                                    .wrap(),
                            );
                        }
                        if !approvers.is_empty() {
                            meta = meta.child(
                                text(format!("Assigned to {}", approvers.join(", ")))
                                    .font(k.ty.small)
                                    .color(k.c.text_faint)
                                    .wrap(),
                            );
                        }
                        meta
                    }),
            )
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        Button::new(ApprovalDecision::Approve.row_label())
                            .variant(ButtonVariant::Outline)
                            .icon(&icons::CHECK)
                            .control_size(ControlSize::Small)
                            .on_press(move |s: &mut State| {
                                s.request_run_approval(
                                    &approve,
                                    ApprovalDecision::Approve,
                                    &approve_run,
                                )
                            })
                            .build(k)
                            .key(format!("run-approval-approve-{}", approval.id)),
                    )
                    .child(
                        Button::new(ApprovalDecision::Reject.row_label())
                            .variant(ButtonVariant::Danger)
                            .icon(&icons::CLOSE)
                            .control_size(ControlSize::Small)
                            .on_press(move |s: &mut State| {
                                s.request_run_approval(
                                    &reject,
                                    ApprovalDecision::Reject,
                                    &reject_run,
                                )
                            })
                            .build(k)
                            .key(format!("run-approval-reject-{}", approval.id)),
                    ),
            );
        card = card.child(item);
    }
    Some(card)
}

const VISIBLE_ARTIFACTS: usize = 5;

fn artifact_row(k: &Kit, index: usize, artifact: &BuildArtifact) -> El {
    let mut meta = row().w_full().gap(8.0).center_y();
    if !artifact.artifact_type.trim().is_empty() {
        meta = meta.child(
            text(artifact.artifact_type.trim().to_string())
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    if !artifact.source.trim().is_empty() {
        meta = meta.child(
            text(artifact.source.trim().to_string())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate()
                .help(format!("Produced by {}", artifact.source.trim())),
        );
    }
    let name = if artifact.name.trim().is_empty() {
        "Artifact".to_string()
    } else {
        artifact.name.trim().to_string()
    };
    let mut row_el = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .key(format!("run-artifact-{index}"))
        .child(icon(&icons::FILE, 12.0).color(k.c.icon_faint))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(name.clone())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .truncate()
                        .help(name),
                )
                .child(meta),
        );
    let mut actions = row().gap(6.0).center_y();
    if !artifact.open_url.trim().is_empty() {
        let url = artifact.open_url.clone();
        actions = actions.child(
            Button::new("Open artifact")
                .variant(ButtonVariant::GhostMuted)
                .icon(&icons::EXTERNAL)
                .control_size(ControlSize::Small)
                .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                    open_external(tx, &url);
                })
                .build(k)
                .key(format!("run-artifact-open-{index}")),
        );
    }
    if !artifact.download_url.trim().is_empty() && artifact.download_url != artifact.open_url {
        let url = artifact.download_url.clone();
        actions = actions.child(
            Button::new("Download artifact")
                .variant(ButtonVariant::GhostMuted)
                .icon(&icons::DOWNLOAD)
                .control_size(ControlSize::Small)
                .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                    open_external(tx, &url);
                })
                .build(k)
                .key(format!("run-artifact-download-{index}")),
        );
    }
    row_el = row_el.child(actions);
    row_el
}

fn run_evidence_card(k: &Kit, view: &RunView) -> Option<El> {
    let detail = view.detail.as_ref()?;
    let has_tests = detail
        .tests
        .as_ref()
        .is_some_and(|summary| !summary.is_empty())
        || detail.tests_error.is_some();
    let has_artifacts = !detail.artifacts.is_empty() || detail.artifacts_error.is_some();
    if !has_tests && !has_artifacts {
        return None;
    }
    let mut card = padded_card(k).padding(12.0).gap(10.0).key("run-evidence");
    if has_tests {
        let mut block = col()
            .w_full()
            .gap(4.0)
            .key("run-tests")
            .child(section_label(k, "Tests"));
        if let Some(summary) = &detail.tests
            && !summary.is_empty()
        {
            block = block.child(test_summary_line(k, summary, "run-tests"));
        }
        if let Some(error) = &detail.tests_error {
            block = block.child(unavailable_section_text(
                k,
                "Test results unavailable",
                error,
                "run-tests-unavailable".into(),
            ));
        }
        card = card.child(block);
    }
    if has_artifacts {
        let count = detail.artifacts.len();
        let mut block = col()
            .w_full()
            .gap(6.0)
            .key("run-artifacts")
            .child(section_label(k, "Artifacts"));
        if let Some(error) = &detail.artifacts_error {
            block = block.child(unavailable_section_text(
                k,
                "Artifacts unavailable",
                error,
                "run-artifacts-unavailable".into(),
            ));
        }
        let visible = if view.artifacts_expanded {
            count
        } else {
            count.min(VISIBLE_ARTIFACTS)
        };
        for (index, artifact) in detail.artifacts.iter().take(visible).enumerate() {
            block = block.child(artifact_row(k, index, artifact));
        }
        if count > VISIBLE_ARTIFACTS {
            block = block.child(
                text_action(
                    k,
                    if view.artifacts_expanded {
                        "Show fewer artifacts"
                    } else {
                        "Show all artifacts"
                    },
                    k.c.text_accent,
                    |s: &mut State| s.toggle_run_artifacts(),
                )
                .key("run-artifacts-toggle"),
            );
        }
        card = card.child(block);
    }
    Some(card)
}

fn stage_records(detail: &RunDetail) -> Vec<&TimelineRecord> {
    detail
        .records
        .iter()
        .filter(|record| record.is_defined_stage())
        .collect()
}

/// One compact stage summary at the top of run detail, derived from the timeline's stage
/// records: `Build ✓ 4s → Test ✗ 27s → Deploy skipped`.
fn stage_stepper(k: &Kit, detail: &RunDetail) -> Option<El> {
    let stages = stage_records(detail);
    if stages.is_empty() {
        return None;
    }
    let mut steps = row().w_full().gap(6.0).center_y().wrap();
    for (index, stage) in stages.into_iter().enumerate() {
        if index > 0 {
            steps = steps.child(icon(&icons::CHEVRON_RIGHT, 11.0).color(k.c.icon_faint));
        }
        let (label, tone) = timeline_status(stage);
        let detail_text = match label {
            "Succeeded" | "Failed" => None,
            _ => Some(label),
        };
        let mut chip = row()
            .h(26.0)
            .gap(5.0)
            .center_y()
            .child(
                icon(
                    match tone {
                        Tone::Danger => &icons::ERROR,
                        Tone::Success => &icons::CHECK,
                        Tone::Info => &icons::CLOCK,
                        _ => &icons::STOP,
                    },
                    12.0,
                )
                .color(tone_fg(k, tone)),
            )
            .child(
                text(stage.name.clone())
                    .font(k.ty.small_medium)
                    .color(k.c.text_base),
            );
        if let Some(detail_text) = detail_text {
            chip = chip.child(
                text(detail_text.to_string())
                    .font(k.ty.small_medium)
                    .color(tone_fg(k, tone)),
            );
        }
        let duration = stage.duration();
        if !duration.is_empty() {
            chip = chip.child(text(duration).font(k.ty.small).color(k.c.text_faint));
        }
        steps = steps.child(chip.key(format!("run-stage-{}", index)));
    }
    Some(
        padded_card(k)
            .padding(10.0)
            .gap(0.0)
            .key("run-stage-stepper")
            .child(steps),
    )
}

/// A timeline row after unwrapping Azure DevOps' synthetic `__default` stage (pipelines with no
/// explicit stages). `depth` is relative to the visible roots so unwrapped children start at the
/// top level instead of keeping the hidden stage's indentation.
#[derive(Clone, Copy)]
struct TimelineDisplayRow<'a> {
    record: &'a TimelineRecord,
    depth: usize,
}

fn timeline_display_rows(detail: &RunDetail) -> Vec<TimelineDisplayRow<'_>> {
    let mut rows = Vec::with_capacity(detail.records.len());
    let mut hidden_depths: Vec<usize> = Vec::new();
    for record in &detail.records {
        while hidden_depths
            .last()
            .is_some_and(|&hidden| record.depth <= hidden)
        {
            hidden_depths.pop();
        }
        if record.is_implicit_stage() {
            hidden_depths.push(record.depth);
            continue;
        }
        rows.push(TimelineDisplayRow {
            record,
            depth: record.depth.saturating_sub(hidden_depths.len()),
        });
    }
    rows
}

fn timeline_card(k: &Kit, view: &RunView) -> El {
    let mut card = focus_list(padded_card(k).key("run-timeline"), "Timeline");
    card = card
        .w(0.0)
        .grow(TIMELINE_SPLIT_LEFT_GROW)
        .min_w(0.0)
        .min_h(0.0);
    let mut header = row()
        .w_full()
        .center_y()
        .gap(8.0)
        .child(card_title(k, "Timeline").grow(1.0));
    if view.loading {
        header = header.child(Spinner::new().size(12.0).build(k));
    }
    card = card.child(header);
    let Some(detail) = &view.detail else {
        if view.loading {
            return card.child(timeline_loading(k));
        }
        return card.child(
            text("No timeline available.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .padding(12.0),
        );
    };
    let rows = timeline_display_rows(detail);
    if rows.is_empty() {
        return card.child(
            text("This run has no timeline records.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .padding(12.0),
        );
    }

    let selected_log = view.log.as_ref().map(|l| l.record.clone());
    let mut list = col().w_full().gap(1.0);
    let mut index = 0usize;
    while index < rows.len() {
        let row = rows[index];
        let record = row.record;
        let depth = row.depth;
        if record.kind.eq_ignore_ascii_case("checkpoint")
            || record.kind.eq_ignore_ascii_case("checkpoint.approval")
        {
            index += 1;
            continue;
        }
        let is_stage = record.kind.eq_ignore_ascii_case("stage");
        let (label, _) = timeline_status(record);
        let compactable = is_stage && matches!(label, "Succeeded" | "Skipped");
        let has_children = rows.get(index + 1).is_some_and(|next| next.depth > depth);
        let expanded = view.stage_expanded(&record.id, compactable);
        let selected_here = selected_log.as_deref() == Some(record.id.as_str());
        list = list.child(timeline_row(
            k,
            record,
            selected_here,
            is_stage && has_children,
            expanded,
            depth,
        ));
        if is_stage && !expanded && has_children {
            index += 1;
            while index < rows.len() && rows[index].depth > depth {
                index += 1;
            }
            continue;
        }
        index += 1;
    }

    card.child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(list)
            .scroll_bar(k),
    )
}

fn timeline_row(
    k: &Kit,
    record: &TimelineRecord,
    selected: bool,
    is_stage: bool,
    stage_expanded: bool,
    depth: usize,
) -> El {
    let (label, tone) = timeline_status(record);
    let failed = tone == Tone::Danger;
    let is_stage = is_stage || record.kind.eq_ignore_ascii_case("stage");
    let indent = 8.0 + depth as f32 * 14.0;
    let mut node = row()
        .w_full()
        .padding(7.0)
        .pl(indent)
        .gap(8.0)
        .center_y()
        .radius(k.radius.sm)
        .fill(if selected {
            selection_fill(k)
        } else if failed {
            k.c.danger.fg.alpha(0.09)
        } else if is_stage {
            k.c.layer_01
        } else {
            Color::TRANSPARENT
        });
    if is_stage && record.kind.eq_ignore_ascii_case("stage") {
        node = node.child(
            icon(
                if stage_expanded {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                11.0,
            )
            .color(k.c.icon_faint),
        );
    }
    let icon_el = match tone {
        Tone::Danger => &icons::ERROR,
        Tone::Success => &icons::CHECK,
        Tone::Info => &icons::CLOCK,
        Tone::Muted => &icons::STOP,
        _ => &icons::CLOCK,
    };
    node = node
        .child(icon(icon_el, 13.0).color(tone_fg(k, tone)))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(record.name.clone())
                        .font(if is_stage || failed {
                            k.ty.ui_medium
                        } else {
                            k.ty.ui
                        })
                        .color(if is_stage || failed {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .truncate(),
                )
                .child(text(label).font(k.ty.small).color(tone_fg(k, tone))),
        )
        .child(
            text(record.duration())
                .font(k.ty.mono)
                .color(k.c.text_faint),
        );

    if record.kind.eq_ignore_ascii_case("stage") {
        let stage_id = record.id.clone();
        let (label, _) = timeline_status(record);
        let compactable = matches!(label, "Succeeded" | "Skipped");
        let press = Rc::new(move |s: &mut State| {
            s.toggle_run_stage(&stage_id, !compactable);
        });
        let pointer = Rc::clone(&press);
        let key_press = Rc::clone(&press);
        node = k
            .interactive(node)
            .on_press(move |s: &mut State| pointer(s))
            .on_key(
                move |s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
                    if ev.key == rune::Key::Enter
                        || matches!(&ev.key, rune::Key::Text(text) if text == " ")
                    {
                        key_press(s);
                        true
                    } else {
                        false
                    }
                },
            )
            .help(if stage_expanded {
                "Collapse this stage"
            } else {
                "Expand this stage"
            })
            .key(format!("run-stage-toggle-{}", record.id))
            .focusable(true)
            .focus_fill(k.c.hover)
            .no_focus_ring();
    } else if record.log_id.is_some() {
        let record = record.clone();
        let record_key = format!("run-record-{}", record.id);
        let press = Rc::new(move |s: &mut State| s.load_log(&record));
        let pointer = Rc::clone(&press);
        let key_press = Rc::clone(&press);
        node = k
            .interactive(node)
            .on_press(move |s: &mut State| pointer(s))
            .on_key(
                move |s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
                    if ev.key == rune::Key::Enter
                        || matches!(&ev.key, rune::Key::Text(text) if text == " ")
                    {
                        key_press(s);
                        true
                    } else {
                        false
                    }
                },
            )
            .help(if failed {
                "Show the failed task log"
            } else {
                "Show log"
            })
            .key(record_key)
            .focusable(true)
            .focus_selected(selected)
            .focus_fill(k.c.hover)
            .no_focus_ring();
    } else {
        node = node
            .key(format!("run-record-{}", record.id))
            .help("This timeline step has no log");
    }
    node
}

/// The right-hand Timeline pane: a persistent log reader for the selected step. It keeps the
/// failed-task callout, search, save and selection state visible even when the selected step's
/// stage is collapsed out of the left list.
fn log_card(k: &Kit, view: &RunView) -> El {
    let log = view.log.as_ref();
    let record = log.and_then(|log| {
        view.detail
            .as_ref()
            .and_then(|detail| detail.records.iter().find(|record| record.id == log.record))
    });
    let mut card = padded_card(k)
        .key("run-log")
        .w(0.0)
        .grow(TIMELINE_SPLIT_RIGHT_GROW)
        .min_w(0.0)
        .min_h(0.0)
        .gap(8.0);
    let mut header = row()
        .w_full()
        .center_y()
        .gap(8.0)
        .child(card_title(k, "Log"));
    if let (Some(log), Some(record)) = (log, record) {
        let (status, tone) = timeline_status(record);
        let can_save = !log.loading
            && log.error.is_none()
            && !log.lines.is_empty()
            && !log.save.busy
            && record.log_id.is_some();
        let save_busy = log.save.busy;
        let log_spinner = log.loading || save_busy;
        header = header
            .child(
                text(record.name.clone())
                    .key("run-log-record-name")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0)
                    .help(format!("Log for {}", record.name)),
            )
            .child(
                text(status)
                    .key("run-log-status")
                    .font(k.ty.small)
                    .color(tone_fg(k, tone))
                    .truncate(),
            )
            .child(if log_spinner {
                Spinner::new().size(12.0).build(k)
            } else {
                el()
            })
            .child(
                Button::new(if save_busy { "Saving…" } else { "Save log" })
                    .variant(ButtonVariant::Outline)
                    .icon(&icons::DOWNLOAD)
                    .control_size(ControlSize::Small)
                    .disabled(!can_save)
                    .help("Save the selected task log as a text file")
                    .on_press(|s: &mut State| s.request_save_run_log())
                    .build(k)
                    .key("run-log-save"),
            );
    }
    card = card.child(header);

    let Some(log) = log else {
        return card.child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .gap(4.0)
                .child(
                    text("Select a step to read its log")
                        .key("run-log-hint")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                )
                .child(
                    text("Choose a step with a log in the timeline.")
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        );
    };

    if let Some(error) = &log.save.error {
        card = card.child(
            text(error.clone())
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .wrap_anywhere()
                .key("run-log-save-error"),
        );
    }
    if let Some(saved) = &log.save.saved_path {
        let file_name = std::path::Path::new(saved)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(saved.as_str());
        card = card.child(
            text(format!("Saved {file_name}"))
                .font(k.ty.small)
                .color(tone_fg(k, Tone::Success))
                .truncate()
                .help(saved.clone())
                .key("run-log-save-saved"),
        );
    }
    let failed = record.is_some_and(|record| timeline_status(record).1 == Tone::Danger);
    if failed && let Some(record) = record {
        let error_line =
            first_error_line(&log.lines).and_then(|index| log.lines.get(index).cloned());
        let tone = tone_fg(k, Tone::Danger);
        let can_jump = error_line.is_some();
        let callout =
            col()
                .w_full()
                .key("run-failure-callout")
                .padding(9.0)
                .gap(2.0)
                .radius(k.radius.md)
                .fill(tone.alpha(0.09))
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(icon(&icons::ERROR, 13.0).color(tone))
                        .child(
                            text(format!("Failed task: {}", record.name))
                                .font(k.ty.small_medium)
                                .color(k.c.text_base)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .child(
                            Button::new("Jump to error")
                                .variant(ButtonVariant::GhostMuted)
                                .control_size(ControlSize::Small)
                                .disabled(!can_jump)
                                .on_press(|s: &mut State| s.jump_run_log_to_error())
                                .build(k)
                                .key("run-log-jump-error"),
                        ),
                )
                .child(if error_line.is_none() && log.loading {
                    row()
                        .w_full()
                        .key("run-failure-line")
                        .label("Loading the failed task log…")
                        .help("Loading the failed task log…")
                        .child(loading_bar(k, 9.0, 54.0))
                        .child(el().w(0.0).grow(46.0))
                } else {
                    text(error_line.unwrap_or_else(|| {
                        "Open the failed task log to read the first error.".into()
                    }))
                    .font(k.ty.mono)
                    .color(tone)
                    .wrap_anywhere()
                    .key("run-failure-line")
                });
        card = card.child(callout);
    }
    if let Some(error) = &log.error {
        return card.child(banner(k, Tone::Warning, "Log unavailable", error, None));
    }
    if !log.lines.is_empty() {
        card = card.child(log_search(k, log));
    }
    if log.lines.is_empty() && log.loading {
        return card.child(log_loading(k));
    }
    if log.searching() && log.matched_lines() == 0 {
        return card.child(
            col()
                .key("run-log-no-matches")
                .w_full()
                .gap(5.0)
                .padding(12.0)
                .child(
                    text("No log lines match.")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                )
                .child(
                    text(format!("“{}”", log.query.text.trim()))
                        .font(k.ty.mono)
                        .color(k.c.text_faint)
                        .truncate(),
                )
                .child(
                    text_action(k, "Clear search", k.c.text_accent, |s: &mut State| {
                        s.clear_run_log_query();
                    })
                    .key("run-log-search-clear"),
                ),
        );
    }
    if log.lines.is_empty() {
        return card.child(
            col()
                .key("run-log-empty-lines")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .child(
                    text("This step has no log output.")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                ),
        );
    }
    let visible = log.visible_text().to_string();
    let spans = log_line_spans(k, &visible);
    let highlights = log_highlights(k, log, &visible);
    let log_text = text(visible)
        .key("run-log-text")
        .font(k.ty.mono)
        .color(k.c.text_base)
        .wrap_anywhere()
        .selectable(true)
        .selection_color(k.selection())
        .spans(spans)
        .text_highlights(highlights);
    card.child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .w_full()
                    .padding(12.0)
                    .radius(k.radius.md)
                    .fill(k.c.layer_01)
                    .selection_group(true)
                    .child(log_text),
            )
            .scroll_bar(k),
    )
}

fn log_line_spans(k: &Kit, visible: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut offset = 0usize;
    for line in visible.split('\n') {
        let start = offset;
        offset += line.len() + 1;
        let end = start + line.len();
        if end <= start {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.contains("error") || lower.contains("failed") || lower.starts_with("##[error]") {
            spans.push(Span::new(start, end).color(k.c.danger.fg));
            if lower.starts_with("##[error]") || lower.contains("build failed") {
                spans.push(Span::new(start, end).bold());
            }
        } else if lower.contains("warning") || lower.starts_with("##[warning]") {
            spans.push(Span::new(start, end).color(k.c.warning.fg));
        } else if lower.starts_with("##[section]") {
            spans.push(Span::new(start, end).bold().color(k.c.text_base));
        } else if lower.starts_with("##[command]") {
            spans.push(Span::new(start, end).color(k.c.text_faint));
        }
    }
    spans
}

fn log_highlights(k: &Kit, log: &RunLog, visible: &str) -> Vec<TextHighlight> {
    let tint = if k.dark {
        k.alpha(k.c.warning.icon, 0.28)
    } else {
        k.alpha(k.c.warning.icon, 0.34)
    };
    let active_bg = if k.dark {
        k.alpha(k.c.warning.icon, 0.48)
    } else {
        k.alpha(k.c.warning.icon, 0.56)
    };
    let mut out = Vec::new();
    let query = log.query.text.trim().to_lowercase();
    let active_line = log.active_line();
    let mut offset = 0usize;
    if !query.is_empty() {
        let mut match_line_index = 0usize;
        for line in visible.split('\n') {
            let start_line = offset;
            offset += line.len() + 1;
            let lower = line.to_lowercase();
            if lower.len() != line.len() || !lower.contains(&query) {
                continue;
            }
            let is_active_line = log.active_match == match_line_index && active_line.is_some();
            for (start, _) in lower.match_indices(&query) {
                let range = start_line + start..start_line + start + query.len();
                if is_active_line {
                    out.push(
                        TextHighlight::new(range, active_bg)
                            .ring(k.c.warning.icon, 1.2)
                            .key("filter-hit-run-log"),
                    );
                } else {
                    out.push(TextHighlight::new(range, tint));
                }
            }
            match_line_index += 1;
        }
    } else if let Some(index) = log.error_jump {
        let mut line_start = 0usize;
        for (line_index, line) in visible.split('\n').enumerate() {
            let end = line_start + line.len();
            if line_index == index && end > line_start {
                out.push(
                    TextHighlight::new(line_start..end, active_bg)
                        .ring(k.c.warning.icon, 1.2)
                        .key("run-log-error-jump-line"),
                );
                break;
            }
            line_start = end + 1;
        }
    }
    out
}

fn log_search(k: &Kit, log: &RunLog) -> El {
    let count = if log.searching() {
        format!("{} of {} lines", log.matched_lines(), log.total_lines())
    } else if log.total_lines() == 1 {
        "1 line".to_string()
    } else {
        format!("{} lines", log.total_lines())
    };
    let searching = log.searching();
    let has_matches = log.matched_lines() > 0;
    let mut controls = row().w_full().gap(6.0).center_y();
    controls = controls.child(
        TextInput::new(&log.query)
            .label("Search log")
            .placeholder("Search log…")
            .leading_icon(&icons::SEARCH)
            .clear_button()
            .width(None)
            .height(28.0)
            .on_edit(|s: &mut State| {
                &mut s
                    .run_view
                    .as_mut()
                    .and_then(|view| view.log.as_mut())
                    .expect("run log card")
                    .query
            })
            .on_change(|s: &mut State, _: &mut rune::Tx| s.apply_run_log_filter())
            .on_action(|s: &mut State, _: &mut rune::Tx| {
                s.clear_run_log_query();
            })
            .build(k)
            .key("run-log-search")
            .grow(1.0),
    );
    if searching {
        controls = controls
            .child(
                text(format!(
                    "{} / {}",
                    log.active_match_number(),
                    log.matched_lines()
                ))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key("run-log-match-position"),
            )
            .child(
                IconButton::new(&icons::ARROW_UP)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Large)
                    .help("Previous match")
                    .disabled(!has_matches)
                    .on_press(|s: &mut State| s.move_run_log_match(-1))
                    .build(k)
                    .key("run-log-search-prev"),
            )
            .child(
                IconButton::new(&icons::ARROW_DOWN)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Large)
                    .help("Next match")
                    .disabled(!has_matches)
                    .on_press(|s: &mut State| s.move_run_log_match(1))
                    .build(k)
                    .key("run-log-search-next"),
            );
    }
    controls.child(
        text(count)
            .font(k.ty.small)
            .color(k.c.text_faint)
            .key("run-log-count"),
    )
}
