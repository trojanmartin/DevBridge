//! Pipeline run detail: stage summary, timeline, log reader, trigger and cancel actions. The
//! triage overview and inspector live in `pipeline_view.rs`; both share explicit `State` writes.

use std::rc::Rc;

use rune::{
    Color, Cursor, Drag, El, Phase, ScrollSpec, Span, TextHighlight, col, el, icon, row, text,
};
use rune_kit::{
    Button, ButtonVariant, ControlSize, CopyButton, IconButton, IconButtonVariant, Kit, ScrollBar,
    Spinner, TextInput,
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
use crate::state::{
    LOG_LINE_COMMAND, LOG_LINE_ERROR, LOG_LINE_ERROR_BOLD, LOG_LINE_SECTION, LOG_LINE_WARNING,
    RUN_TIMELINE_RATIO_DEFAULT, RUN_TIMELINE_SPLITTER_WIDTH, RunDetailTab, RunLog, RunView, State,
    choose_auto_log, clamp_run_timeline_ratio, first_error_line, run_timeline_ratio_bounds,
};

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

    let mut page = col()
        .key("screen-run")
        .w_full()
        .gap(if compact { 6.0 } else { 12.0 });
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
        RunDetailTab::Timeline => timeline_panel(s, k, view, compact),
        RunDetailTab::Evidence => evidence_panel(k, view, compact),
    };
    page.child(panel)
}

/// The Timeline tab body: an actionable failure summary, the stage summary and a resizable
/// two-column split that keeps the collapsible step list on the left and the selected step's log
/// reader on the right.
fn timeline_panel(s: &State, k: &Kit, view: &RunView, compact: bool) -> El {
    let now = chrono::Utc::now();
    let mut panel = col().w_full().gap(if compact { 4.0 } else { 8.0 });
    if !compact {
        panel = panel.grow(1.0).min_h(0.0);
    }
    if let Some(detail) = view.detail.as_ref() {
        if let Some(summary) = failure_summary(k, detail, view.log.as_ref()) {
            panel = panel.child(summary);
        }
        if let Some(stepper) = stage_stepper(k, detail, now) {
            panel = panel.child(stepper);
        }
    }
    panel.child(timeline_split(s, k, view, compact, now))
}

/// The actionable failed-step summary at the top of run detail: the failed task, the first error
/// excerpt when its log is already selected, and the single primary Jump to error action. The
/// existing explicit Run again action stays in the header beside it, avoiding duplicate primary
/// controls. Nothing is fetched or written from here; Jump to error only selects the failed log
/// or defers its keyed jump to `poll`.
enum FailureExcerpt {
    Line(String),
    Loading,
    Unavailable(String),
    SelectTask,
    NoLog,
    Empty,
}

impl FailureExcerpt {
    fn text(&self) -> &str {
        match self {
            FailureExcerpt::Line(line) => line,
            FailureExcerpt::Loading => "Loading log…",
            FailureExcerpt::Unavailable(error) => error,
            FailureExcerpt::SelectTask => "Select the failed step for its log.",
            FailureExcerpt::NoLog => "No task log.",
            FailureExcerpt::Empty => "No log output.",
        }
    }

    fn tone(&self, k: &Kit) -> Color {
        match self {
            FailureExcerpt::Line(_) => k.c.danger.fg,
            FailureExcerpt::Unavailable(_) => k.c.warning.fg,
            FailureExcerpt::Loading
            | FailureExcerpt::SelectTask
            | FailureExcerpt::NoLog
            | FailureExcerpt::Empty => k.c.text_muted,
        }
    }
}

fn failure_summary(k: &Kit, detail: &RunDetail, log: Option<&RunLog>) -> Option<El> {
    let record = choose_auto_log(detail).or_else(|| {
        detail
            .records
            .iter()
            .find(|record| !record.is_implicit_stage() && timeline_status(record).1 == Tone::Danger)
    })?;
    let excerpt = if record.log_id.is_none() {
        FailureExcerpt::NoLog
    } else {
        match log {
            Some(log) if log.record == record.id => {
                if let Some(error) = &log.error {
                    FailureExcerpt::Unavailable(error.clone())
                } else {
                    let line = first_error_line(&log.lines)
                        .and_then(|index| log.lines.get(index))
                        .map(|line| line.trim().to_string())
                        .filter(|line| !line.is_empty())
                        .or_else(|| {
                            log.lines
                                .iter()
                                .rev()
                                .map(|line| line.trim())
                                .find(|line| !line.is_empty())
                                .map(str::to_string)
                        });
                    match line {
                        Some(line) => FailureExcerpt::Line(line),
                        None if log.loading || log.syncing => FailureExcerpt::Loading,
                        None => FailureExcerpt::Empty,
                    }
                }
            }
            _ => FailureExcerpt::SelectTask,
        }
    };
    let dangerous = k.c.danger.fg;
    let title = record.name.clone();
    let excerpt_text = excerpt.text().to_string();
    let excerpt_color = excerpt.tone(k);
    let loading_excerpt = matches!(excerpt, FailureExcerpt::Loading);
    let can_jump = record.log_id.is_some()
        && !matches!(
            excerpt,
            FailureExcerpt::Unavailable(_) | FailureExcerpt::NoLog | FailureExcerpt::Empty
        );
    let mut summary_row = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(icon(&icons::ERROR, 13.0).color(dangerous))
        .child(
            text(title)
                .key("run-failure-summary-title")
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .truncate()
                .help(record.name.clone()),
        )
        .child(
            text(excerpt_text.clone())
                .key("run-failure-summary-excerpt")
                .font(k.ty.mono)
                .color(excerpt_color)
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .help(excerpt_text.clone()),
        );
    if loading_excerpt {
        summary_row = summary_row.child(Spinner::new().size(10.0).color(dangerous).build(k));
    }
    summary_row = summary_row.child(
        Button::new("Jump to error")
            .variant(ButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .disabled(!can_jump)
            .help("Select the failed step and jump to its first error")
            .on_press(|s: &mut State| s.jump_to_run_failure())
            .build(k)
            .key("run-failure-summary-jump"),
    );
    Some(
        padded_card(k)
            .key("run-failure-summary")
            .padding(4.0)
            .gap(0.0)
            .border(1.0, dangerous.alpha(0.28))
            .fill(dangerous.alpha(0.05))
            .child(summary_row),
    )
}

/// Compact run detail sits in the page scroller, so the split keeps a bounded height that fits
/// both columns together beside the page header instead of collapsing to their content.
const TIMELINE_SPLIT_COMPACT_HEIGHT: f32 = 360.0;
/// Pre-measurement split width fallback. Only the first frame uses it; layout settles it on the
/// next frame from the split container itself.
const TIMELINE_SPLIT_FALLBACK_WIDTH: f32 = 720.0;
/// Keyboard ratio step for the timeline split divider, and the coarser Shift step.
const TIMELINE_SPLIT_STEP: f32 = 0.02;
const TIMELINE_SPLIT_COARSE_STEP: f32 = 0.06;

fn timeline_split(
    s: &State,
    k: &Kit,
    view: &RunView,
    compact: bool,
    now: chrono::DateTime<chrono::Utc>,
) -> El {
    let mut split = row()
        .key("run-timeline-split")
        .w_full()
        .gap(0.0)
        .items_stretch();
    if compact {
        split = split.h(TIMELINE_SPLIT_COMPACT_HEIGHT);
    } else {
        split = split.grow(1.0).min_h(0.0);
    }
    if s.run_timeline_collapsed {
        return split.child(log_card(s, k, view, true));
    }
    let measured = rune::memo::layout("run-timeline-split")
        .map(|rect| rect[2])
        .filter(|width| width.is_finite() && *width > 0.0)
        .unwrap_or(TIMELINE_SPLIT_FALLBACK_WIDTH);
    let available = (measured - RUN_TIMELINE_SPLITTER_WIDTH).max(1.0);
    let ratio = clamp_run_timeline_ratio(s.run_timeline_ratio, available);
    let (lo, hi) = run_timeline_ratio_bounds(available);
    let log_grow = (1.0 - ratio).max(0.01);
    split
        .child(timeline_card(s, k, view, ratio, now))
        .child(run_timeline_splitter(k, available, ratio, lo, hi))
        .child(log_card(s, k, view, false).w(0.0).grow(log_grow))
}

fn run_timeline_splitter(k: &Kit, available: f32, ratio: f32, lo: f32, hi: f32) -> El {
    let handle = el()
        .w(RUN_TIMELINE_SPLITTER_WIDTH)
        .h_full()
        .center()
        .child(el().w(4.0).h(48.0).radius(2.0).fill(k.c.text_muted));
    k.interactive(handle)
        .key("run-timeline-splitter")
        .role("separator")
        .orientation(rune::Orientation::Vertical)
        .label("Resize the steps and log panes")
        .help("Drag the divider, double-click or press Enter to reset, or use the arrow keys to resize")
        .range_value(f64::from(ratio), f64::from(lo), f64::from(hi))
        .range_step(f64::from(TIMELINE_SPLIT_STEP))
        .cursor(Cursor::ResizeColumn)
        .fill(Color::TRANSPARENT)
        .hover_fill(k.c.hover)
        .focusable(true)
        .focus_ring(2.0, -2.0, k.c.border_focus)
        .on_drag(move |s: &mut State, drag: &mut Drag, tx: &mut rune::Tx| match drag.phase {
            Phase::Down => {
                let start_ratio = clamp_run_timeline_ratio(s.run_timeline_ratio, available);
                s.run_timeline_split_drag = Some(crate::state::RunTimelineSplitDrag {
                    start_x: drag.window_point()[0],
                    start_ratio,
                    available,
                });
            }
            Phase::Move => {
                if let Some(active) = s.run_timeline_split_drag {
                    let next = clamp_run_timeline_ratio(
                        active.start_ratio + (drag.window_point()[0] - active.start_x) / active.available,
                        active.available,
                    );
                    s.set_run_timeline_ratio(next);
                    s.save_run_timeline_ratio();
                    tx.instant();
                } else {
                    tx.live_only();
                }
            }
            Phase::Up => {
                if let Some(active) = s.run_timeline_split_drag.take() {
                    let next = clamp_run_timeline_ratio(
                        active.start_ratio + (drag.window_point()[0] - active.start_x) / active.available,
                        active.available,
                    );
                    s.set_run_timeline_ratio(next);
                    s.save_run_timeline_ratio();
                    tx.instant();
                } else {
                    tx.live_only();
                }
            }
        })
        .on_double_press(|s: &mut State| s.reset_run_timeline_ratio())
        .on_key(move |s: &mut State, ev: &rune::KeyEvent, tx: &mut rune::Tx| {
            if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
                return false;
            }
            let current = clamp_run_timeline_ratio(s.run_timeline_ratio, available);
            let step = if ev.mods.shift {
                TIMELINE_SPLIT_COARSE_STEP
            } else {
                TIMELINE_SPLIT_STEP
            };
            let next = match ev.key {
                rune::Key::Left => (current - step).clamp(lo, hi),
                rune::Key::Right => (current + step).clamp(lo, hi),
                rune::Key::Home => lo,
                rune::Key::End => hi,
                rune::Key::Enter => {
                    s.reset_run_timeline_ratio();
                    tx.instant();
                    return true;
                }
                rune::Key::Text(ref text) if text == " " => {
                    s.reset_run_timeline_ratio();
                    tx.instant();
                    return true;
                }
                _ => return false,
            };
            if (next - current).abs() <= f32::EPSILON {
                tx.live_only();
                return true;
            }
            s.set_run_timeline_ratio(next);
            s.save_run_timeline_ratio();
            tx.instant();
            true
        })
        .on_set_value(move |s: &mut State, value: f64, tx: &mut rune::Tx| {
            if !value.is_finite() {
                tx.live_only();
                return;
            }
            let next = clamp_run_timeline_ratio(value as f32, available);
            if (next - s.run_timeline_ratio).abs() > f32::EPSILON {
                s.set_run_timeline_ratio(next);
                s.save_run_timeline_ratio();
                tx.instant();
            } else {
                tx.live_only();
            }
        })
        .on_step(move |s: &mut State, steps: i32, tx: &mut rune::Tx| {
            let current = clamp_run_timeline_ratio(s.run_timeline_ratio, available);
            let next = (current + steps as f32 * TIMELINE_SPLIT_STEP).clamp(lo, hi);
            if (next - current).abs() > f32::EPSILON {
                s.set_run_timeline_ratio(next);
                s.save_run_timeline_ratio();
                tx.instant();
            } else {
                tx.live_only();
            }
        })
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
        .label("Live")
        .help("Run is active and refreshes automatically")
        .child(Spinner::new().size(10.0).color(k.c.info.fg).build(k))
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

/// A record's finished duration, or the elapsed time for a still-running record whose finish
/// time has not arrived yet. Receives the single frame timestamp captured by `timeline_panel`.
fn record_duration_label(record: &TimelineRecord, now: chrono::DateTime<chrono::Utc>) -> String {
    let duration = record.duration();
    if !duration.is_empty() {
        return duration;
    }
    let (label, _) = timeline_status(record);
    if label != "Running" {
        return String::new();
    }
    let Some(start) = record
        .start_time
        .as_deref()
        .and_then(crate::model::parse_time)
    else {
        return String::new();
    };
    let secs = (now - start).num_seconds().max(0) as u64;
    crate::model::format_duration(secs)
}

/// One compact stage summary at the top of run detail, derived from the timeline's stage
/// records: `Build ✓ 4s → Test ✗ 27s → Deploy skipped`.
fn stage_stepper(k: &Kit, detail: &RunDetail, now: chrono::DateTime<chrono::Utc>) -> Option<El> {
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
        let duration = record_duration_label(stage, now);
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

fn timeline_card(
    s: &State,
    k: &Kit,
    view: &RunView,
    ratio: f32,
    now: chrono::DateTime<chrono::Utc>,
) -> El {
    let mut card = focus_list(padded_card(k).key("run-timeline"), "Timeline");
    card = card.w(0.0).h_full().grow(ratio).min_w(0.0).min_h(0.0);
    let mut header = row()
        .w_full()
        .center_y()
        .gap(6.0)
        .child(card_title(k, "Timeline").grow(1.0));
    if view.loading {
        header = header.child(Spinner::new().size(12.0).build(k));
    }
    let resized = (s.run_timeline_ratio - RUN_TIMELINE_RATIO_DEFAULT).abs() > 0.005;
    header = header.child(
        IconButton::new(&icons::SWAP)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label("Reset split")
            .help("Reset the steps and log split to the default width")
            .disabled(!resized)
            .on_press(|s: &mut State| s.reset_run_timeline_ratio())
            .build(k)
            .key("run-timeline-split-reset"),
    );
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

    card = card.child(step_filter_bar(k, view));
    let filtered = view.steps_filtered();
    let visible = if filtered {
        visible_timeline_rows(&rows, &view.step_query.text, view.step_failed_only)
    } else {
        vec![true; rows.len()]
    };
    if filtered && !visible.iter().any(|flag| *flag) {
        return card.child(
            col()
                .key("run-step-no-match")
                .w_full()
                .gap(5.0)
                .padding(10.0)
                .child(
                    text("No steps match this filter.")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                )
                .child(
                    text_action(k, "Clear filter", k.c.text_accent, |s: &mut State| {
                        s.clear_run_step_filter();
                    })
                    .key("run-step-filter-clear"),
                ),
        );
    }
    let window = timeline_window(&detail.records, now);
    let selected_log = view.log.as_ref().map(|l| l.record.clone());
    let mut list = col().w_full().gap(1.0);
    let mut index = 0usize;
    while index < rows.len() {
        if !visible[index] {
            index += 1;
            continue;
        }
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
        let expanded = if filtered {
            true
        } else {
            view.stage_expanded(&record.id, compactable)
        };
        let selected_here = selected_log.as_deref() == Some(record.id.as_str());
        list = list.child(timeline_row(
            k,
            record,
            selected_here,
            is_stage && has_children,
            expanded,
            depth,
            window.as_ref(),
            now,
            filtered,
        ));
        if !filtered && is_stage && !expanded && has_children {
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

/// The steps pane's compact filter row: a local name/status search and a quick Failed toggle.
/// Filtering only reads the already loaded timeline and starts no request.
fn step_filter_bar(k: &Kit, view: &RunView) -> El {
    let failed_only = view.step_failed_only;
    let has_query = !view.step_query.text.is_empty();
    let mut bar = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .key("run-step-filter")
        .child(
            TextInput::new(&view.step_query)
                .label("Filter steps")
                .placeholder("Filter steps…")
                .leading_icon(&icons::SEARCH)
                .width(None)
                .height(26.0)
                .on_edit(|s: &mut State| {
                    &mut s.run_view.as_mut().expect("run timeline card").step_query
                })
                .build(k)
                .key("run-step-search")
                .grow(1.0),
        );
    if has_query {
        bar = bar.child(
            IconButton::new(&icons::CLOSE)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Clear step filter")
                .help("Clear the step filter text")
                .on_press(|s: &mut State| s.clear_run_step_query())
                .build(k)
                .key("run-step-search-clear"),
        );
    }
    bar.child(log_toggle_chip(
        k,
        "run-step-failed-only",
        failed_only,
        "Failed",
        "Show only failed steps",
        |s: &mut State| s.toggle_run_step_failed_only(),
    ))
}

fn is_checkpoint_record(record: &TimelineRecord) -> bool {
    record.kind.eq_ignore_ascii_case("checkpoint")
        || record.kind.eq_ignore_ascii_case("checkpoint.approval")
}

fn visible_timeline_rows(
    rows: &[TimelineDisplayRow<'_>],
    query: &str,
    failed_only: bool,
) -> Vec<bool> {
    let query = query.trim().to_ascii_lowercase();
    let mut visible = vec![false; rows.len()];
    let mut ancestors: Vec<(usize, usize)> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        while ancestors
            .last()
            .is_some_and(|(depth, _)| *depth >= row.depth)
        {
            ancestors.pop();
        }
        let record = row.record;
        if is_checkpoint_record(record) {
            ancestors.push((row.depth, index));
            continue;
        }
        let (status, tone) = timeline_status(record);
        let matches_status = !failed_only || tone == Tone::Danger;
        let matches_query = query.is_empty()
            || record.name.to_ascii_lowercase().contains(&query)
            || status.to_ascii_lowercase().contains(&query)
            || record.kind.to_ascii_lowercase().contains(&query);
        if matches_status && matches_query {
            visible[index] = true;
            for (_, ancestor) in &ancestors {
                visible[*ancestor] = true;
            }
        }
        ancestors.push((row.depth, index));
    }
    visible
}

#[derive(Clone, Copy)]
struct TimelineWindow {
    start: chrono::DateTime<chrono::Utc>,
    end: chrono::DateTime<chrono::Utc>,
}

fn timeline_window(
    records: &[TimelineRecord],
    now: chrono::DateTime<chrono::Utc>,
) -> Option<TimelineWindow> {
    let mut start: Option<chrono::DateTime<chrono::Utc>> = None;
    let mut end: Option<chrono::DateTime<chrono::Utc>> = None;
    for record in records {
        let Some(record_start) = record
            .start_time
            .as_deref()
            .and_then(crate::model::parse_time)
        else {
            continue;
        };
        let record_end = match record
            .finish_time
            .as_deref()
            .and_then(crate::model::parse_time)
        {
            Some(end) => end,
            None if timeline_status(record).0 == "Running" => now,
            None => continue,
        };
        start = Some(start.map_or(record_start, |current| current.min(record_start)));
        end = Some(end.map_or(record_end, |current| current.max(record_end)));
    }
    let (start, end) = (start?, end?);
    (end > start).then_some(TimelineWindow { start, end })
}

fn timeline_row_bar(
    k: &Kit,
    record: &TimelineRecord,
    window: Option<&TimelineWindow>,
    selected: bool,
    failed: bool,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<El> {
    let window = window?;
    let start = record
        .start_time
        .as_deref()
        .and_then(crate::model::parse_time)?;
    let end = match record
        .finish_time
        .as_deref()
        .and_then(crate::model::parse_time)
    {
        Some(end) => end,
        None if timeline_status(record).0 == "Running" => now,
        None => return None,
    };
    let total = (window.end - window.start).num_milliseconds().max(1) as f32;
    let offset = ((start - window.start).num_milliseconds() as f32 / total).clamp(0.0, 1.0);
    let span = ((end - start).num_milliseconds().max(0) as f32 / total).clamp(0.0, 1.0);
    const TRACK_WIDTH: f32 = 44.0;
    let bar_width = (TRACK_WIDTH * span).clamp(2.0, TRACK_WIDTH);
    let max_left = (TRACK_WIDTH - bar_width).max(0.0);
    let left = (offset * (TRACK_WIDTH - bar_width)).clamp(0.0, max_left);
    let right = (TRACK_WIDTH - bar_width - left).max(0.0);
    let (_, tone) = timeline_status(record);
    let color = if failed {
        k.c.danger.fg.alpha(0.78)
    } else if selected {
        k.c.text_accent
    } else {
        match tone {
            Tone::Success => k.c.success.fg.alpha(0.58),
            Tone::Info => k.c.info.fg.alpha(0.72),
            Tone::Danger => k.c.danger.fg.alpha(0.7),
            _ => k.c.text_faint.alpha(0.45),
        }
    };
    Some(
        row()
            .key(format!("run-timeline-track-{}", record.id))
            .w(TRACK_WIDTH)
            .h(6.0)
            .items_center()
            .radius(3.0)
            .fill(k.c.layer_02)
            .child(el().w(left))
            .child(
                el().key(format!("run-timeline-bar-{}", record.id))
                    .w(bar_width)
                    .h(4.0)
                    .radius(2.0)
                    .fill(color),
            )
            .child(el().w(right)),
    )
}

#[allow(clippy::too_many_arguments)]
fn timeline_row(
    k: &Kit,
    record: &TimelineRecord,
    selected: bool,
    is_stage: bool,
    stage_expanded: bool,
    depth: usize,
    window: Option<&TimelineWindow>,
    now: chrono::DateTime<chrono::Utc>,
    filtered: bool,
) -> El {
    let (label, tone) = timeline_status(record);
    let failed = tone == Tone::Danger;
    let is_stage = is_stage || record.kind.eq_ignore_ascii_case("stage");
    let indent = 8.0 + depth as f32 * 14.0;
    let mut node = row()
        .w_full()
        .padding(7.0)
        .pl(indent)
        .gap(7.0)
        .center_y()
        .radius(k.radius.sm)
        .fill(if selected {
            k.c.bg_accent.alpha(0.14)
        } else if failed {
            k.c.danger.fg.alpha(0.09)
        } else if is_stage {
            k.c.layer_01
        } else {
            Color::TRANSPARENT
        });
    if is_stage && record.kind.eq_ignore_ascii_case("stage") && !filtered {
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
                        .font(if is_stage || failed || selected {
                            k.ty.ui_medium
                        } else {
                            k.ty.ui
                        })
                        .color(if is_stage || failed || selected {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .truncate()
                        .help(record.name.clone()),
                )
                .child(text(label).font(k.ty.small).color(tone_fg(k, tone))),
        );
    if let Some(bar) = timeline_row_bar(k, record, window, selected, failed, now) {
        node = node.child(bar);
    }
    node = node.child(
        text(record_duration_label(record, now))
            .key(format!("run-record-duration-{}", record.id))
            .font(k.ty.mono)
            .color(k.c.text_faint)
            .truncate(),
    );

    if record.kind.eq_ignore_ascii_case("stage") {
        if filtered {
            node = node
                .key(format!("run-stage-static-{}", record.id))
                .help("Stage context for the active step filter");
        } else {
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
        }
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

/// A compact toggle used by the steps filter and log viewer tools. It is a real keyboard-focusable
/// pressed button with a clear selected surface, not decoration.
fn log_toggle_chip<S: 'static>(
    k: &Kit,
    key: &str,
    selected: bool,
    label: &str,
    help: &str,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let base = row()
        .h(24.0)
        .px(8.0)
        .center()
        .radius(k.radius.sm + 2.0)
        .border(
            1.0,
            if selected {
                k.c.border_active
            } else {
                k.c.border_base
            },
        )
        .fill(if selected {
            k.c.bg_accent.alpha(0.14)
        } else {
            Color::TRANSPARENT
        })
        .child(text(label).font(k.ty.small_medium).color(if selected {
            k.c.text_accent
        } else {
            k.c.text_muted
        }))
        .key(key)
        .label(label);
    let press = Rc::new(on_press);
    let pointer = Rc::clone(&press);
    let key_press = Rc::clone(&press);
    k.interactive(base)
        .role("button")
        .checked(selected)
        .focusable(true)
        .focus_ring(2.0, -2.0, k.c.border_focus)
        .help(help)
        .on_press(move |s: &mut S| pointer(s))
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, _: &mut rune::Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ")
            {
                key_press(s);
                true
            } else {
                false
            }
        })
}

fn steps_toggle_button(k: &Kit, collapsed: bool) -> El {
    if collapsed {
        Button::new("Show steps")
            .variant(ButtonVariant::Outline)
            .icon(&icons::SIDEBAR)
            .control_size(ControlSize::Small)
            .help("Show the steps pane")
            .on_press(|s: &mut State| s.toggle_run_timeline_collapsed())
            .build(k)
            .key("run-timeline-steps-toggle")
    } else {
        IconButton::new(&icons::SIDEBAR)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label("Hide steps")
            .help("Hide the steps pane")
            .on_press(|s: &mut State| s.toggle_run_timeline_collapsed())
            .build(k)
            .key("run-timeline-steps-toggle")
    }
}

fn log_live_pill(k: &Kit, view: &RunView, log: &RunLog) -> El {
    let paused = view.log_follow_paused;
    let syncing = log.syncing && !paused;
    let (label, fg) = if paused {
        ("Paused", k.c.warning.fg)
    } else if syncing {
        ("Syncing", k.c.info.fg)
    } else {
        ("Live", k.c.info.fg)
    };
    let mut live = row().key("run-log-live").h(24.0).gap(5.0).center_y();
    if syncing {
        live = live.child(Spinner::new().size(10.0).color(fg).build(k));
    }
    live.child(
        text(label)
            .key("run-log-live-label")
            .font(k.ty.small_medium)
            .color(fg),
    )
}

/// The right-hand Timeline pane: a persistent log reader for the selected step. It keeps the
/// failed-task callout, live follow controls, search, wrap/line-number/viewer tools and selection
/// state visible even when the selected step's stage is collapsed out of the left list.
fn log_card(s: &State, k: &Kit, view: &RunView, collapsed: bool) -> El {
    let log = view.log.as_ref();
    let record = log.and_then(|log| {
        view.detail
            .as_ref()
            .and_then(|detail| detail.records.iter().find(|record| record.id == log.record))
    });
    let mut card = padded_card(k).key("run-log").min_w(0.0).min_h(0.0).gap(8.0);
    card = if collapsed {
        card.w_full().h_full().grow(1.0)
    } else {
        card.w(0.0).h_full()
    };
    let mut header = row()
        .w_full()
        .center_y()
        .gap(8.0)
        .child(card_title(k, "Log"));
    if let (Some(log), Some(record)) = (log, record) {
        let (status, tone) = timeline_status(record);
        let log_spinner = log.loading || log.save.busy;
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
            });
    } else {
        header = header.child(el().w(0.0).grow(1.0));
    }
    header = header.child(steps_toggle_button(k, collapsed));
    card = card.child(header.key("run-log-header"));

    let Some(log) = log else {
        return card.child(
            col().w_full().grow(1.0).min_h(0.0).center().gap(4.0).child(
                text("Select a step to read its log")
                    .key("run-log-hint")
                    .font(k.ty.ui)
                    .color(k.c.text_muted),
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
    let can_use_log = !log.loading && log.error.is_none() && !log.lines.is_empty();
    let can_save = can_use_log && !log.save.busy && record.is_some_and(|r| r.log_id.is_some());
    let can_copy = can_use_log && !log.save.busy;
    let mut tools = col().w_full().gap(6.0).key("run-log-tools");
    if view.active() {
        let mut live_row = row()
            .w_full()
            .gap(6.0)
            .center_y()
            .key("run-log-live-row")
            .child(log_live_pill(k, view, log));
        if view.log_follow_paused {
            live_row = live_row.child(
                Button::new("Jump to latest")
                    .variant(ButtonVariant::GhostMuted)
                    .icon(&icons::ARROW_DOWN)
                    .control_size(ControlSize::Small)
                    .help("Resume following the newest log lines")
                    .on_press(|s: &mut State| s.jump_to_latest_run_log())
                    .build(k)
                    .key("run-log-jump-latest"),
            );
        }
        tools = tools.child(live_row);
    }
    let tool_row = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .key("run-log-tool-row")
        .child(log_toggle_chip(
            k,
            "run-log-wrap-toggle",
            s.run_log_wrap,
            "Wrap lines",
            if s.run_log_wrap {
                "Unwrap long lines and scroll horizontally"
            } else {
                "Wrap long lines to the pane width"
            },
            |state: &mut State| state.toggle_run_log_wrap(),
        ))
        .child(log_toggle_chip(
            k,
            "run-log-line-numbers-toggle",
            s.run_log_line_numbers,
            "Line numbers",
            if s.run_log_line_numbers {
                "Hide line numbers"
            } else {
                "Show line numbers"
            },
            |state: &mut State| state.toggle_run_log_line_numbers(),
        ))
        .child(
            CopyButton::on_press_tx(|state: &mut State, tx: &mut rune::Tx| {
                state.copy_run_log(tx);
            })
            .copied(s.copy_copied("run-log-copy"))
            .icon(&icons::COPY)
            .show_label(true)
            .label("Copy log")
            .copied_label("Copied")
            .variant(ButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .disabled(!can_copy)
            .help("Copy the complete selected log to the clipboard")
            .build(k)
            .key("run-log-copy"),
        )
        .child(
            Button::new(if log.save.busy {
                "Saving…"
            } else {
                "Save log"
            })
            .variant(ButtonVariant::Outline)
            .icon(&icons::DOWNLOAD)
            .control_size(ControlSize::Small)
            .disabled(!can_save)
            .help("Save the selected task log as a text file")
            .on_press(|state: &mut State| state.request_save_run_log())
            .build(k)
            .key("run-log-save"),
        );
    tools = tools.child(tool_row);
    card = card.child(tools.key("run-log-tools"));

    let failed = record.is_some_and(|record| timeline_status(record).1 == Tone::Danger);
    if failed {
        let error_line =
            first_error_line(&log.lines).and_then(|index| log.lines.get(index).cloned());
        let tone = tone_fg(k, Tone::Danger);
        let body = if error_line.is_none() && log.loading {
            row()
                .w_full()
                .key("run-failure-line")
                .label("Loading log…")
                .help("Loading log…")
                .child(loading_bar(k, 9.0, 54.0))
                .child(el().w(0.0).grow(46.0))
        } else {
            text(error_line.unwrap_or_else(|| "No log output.".into()))
                .font(k.ty.mono)
                .color(tone)
                .wrap_anywhere()
                .key("run-failure-line")
        };
        let callout = col()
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
                    .items_start()
                    .child(icon(&icons::ERROR, 13.0).color(tone))
                    .child(el().grow(1.0).min_w(0.0).child(body)),
            );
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
    card.child(log_body(
        k,
        view,
        log,
        s.run_log_wrap,
        s.run_log_line_numbers,
    ))
}

/// The scrollable log body: wrapping or horizontal unwrap, single text or line-numbered rows,
/// and live follow. On an active run the viewport follows the newest line while sticking to the
/// bottom; scrolling up reports far-from-bottom through `on_scroll_tail_gap_if` and pauses follow
/// so incoming output never fights the reader. Scrolling back to the bottom resumes it.
fn log_body(k: &Kit, view: &RunView, log: &RunLog, wrap: bool, line_numbers: bool) -> El {
    let active = view.active();
    let follow = view.log_following();
    let spec = if active && follow {
        ScrollSpec::stick_bottom()
    } else {
        ScrollSpec::default()
    };
    let mut viewport = col()
        .key("run-log-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(spec);
    if !wrap {
        viewport = viewport.scroll_xy();
    }
    if active {
        viewport = viewport
            .on_scroll_tail_gap_if(24.0, |s: &mut State, far| s.set_run_log_follow_paused(far));
    }
    let content = if line_numbers {
        numbered_log_content(k, log, wrap)
    } else {
        let visible = log.visible_text().to_string();
        let spans = log_line_spans(k, &visible);
        let highlights = log_highlights(k, log, &visible);
        let mut log_text = text(visible)
            .key("run-log-text")
            .font(k.ty.mono)
            .color(k.c.text_base)
            .selectable(true)
            .selection_color(k.selection())
            .spans(spans)
            .text_highlights(highlights);
        log_text = if wrap {
            log_text.wrap_anywhere()
        } else {
            log_text.nowrap()
        };
        col()
            .w_full()
            .padding(12.0)
            .radius(k.radius.md)
            .fill(k.c.layer_01)
            .selection_group(true)
            .child(log_text)
    };
    if wrap {
        viewport.child(content).scroll_bar(k)
    } else {
        viewport.child(content).scroll_bars_xy(k)
    }
}

/// Line-numbered log rows: a quiet right-aligned gutter beside each logical line, so wrapped
/// continuation lines keep their number on the first visual row. Search highlights, the error
/// jump ring and syntax-style colouring stay per line; wrapping and unwrapping both work.
fn numbered_log_content(k: &Kit, log: &RunLog, wrap: bool) -> El {
    if (log.searching() && log.matched_lines() == 0) || log.lines.is_empty() {
        return col().w_full().key("run-log-numbered-empty");
    }
    let digits = log.total_lines().max(1).to_string().len();
    let gutter_w = (digits as f32 * 7.0 + 8.0).max(24.0);
    let searching = log.searching();
    let active_line = log.active_line();
    let (tint, active_bg) = log_highlight_colors(k);
    let mut lines = col().w_full().gap(0.0);
    for (visible_index, (original, line)) in log.visible_lines().enumerate() {
        let mut highlights = Vec::new();
        if searching {
            let is_active = log.active_match == visible_index && active_line.is_some();
            for &(start, end) in log.visible_match_ranges(visible_index) {
                let range = start..end;
                if is_active {
                    highlights.push(
                        TextHighlight::new(range, active_bg)
                            .ring(k.c.warning.icon, 1.2)
                            .key("filter-hit-run-log"),
                    );
                } else {
                    highlights.push(TextHighlight::new(range, tint));
                }
            }
        } else if log.error_jump == Some(original) && !line.is_empty() {
            highlights.push(
                TextHighlight::new(0..line.len(), active_bg)
                    .ring(k.c.warning.icon, 1.2)
                    .key("run-log-error-jump-line"),
            );
        }
        let mut line_text = text(line.to_string())
            .key(format!("run-log-line-{visible_index}"))
            .font(k.ty.mono)
            .color(k.c.text_base)
            .selectable(true)
            .selection_color(k.selection())
            .spans(log_line_spans_from_flags(
                k,
                line.len(),
                log.line_flags_at(original),
            ))
            .text_highlights(highlights);
        line_text = if wrap {
            line_text.wrap_anywhere().grow(1.0).min_w(0.0)
        } else {
            line_text.nowrap()
        };
        lines = lines.child(
            row()
                .key(format!("run-log-row-{visible_index}"))
                .w_full()
                .items_start()
                .gap(10.0)
                .child(
                    text(format!("{}", original + 1))
                        .key(format!("run-log-number-{visible_index}"))
                        .font(k.ty.mono)
                        .color(k.c.text_faint)
                        .w(gutter_w)
                        .align(rune::Align::End),
                )
                .child(line_text),
        );
    }
    col()
        .w_full()
        .padding(12.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .selection_group(true)
        .child(lines)
}

fn log_line_spans_from_flags(k: &Kit, len: usize, flags: u8) -> Vec<Span> {
    if len == 0 {
        return Vec::new();
    }
    let mut spans = Vec::new();
    if flags & LOG_LINE_ERROR != 0 {
        spans.push(Span::new(0, len).color(k.c.danger.fg));
        if flags & LOG_LINE_ERROR_BOLD != 0 {
            spans.push(Span::new(0, len).bold());
        }
    } else if flags & LOG_LINE_WARNING != 0 {
        spans.push(Span::new(0, len).color(k.c.warning.fg));
    } else if flags & LOG_LINE_SECTION != 0 {
        spans.push(Span::new(0, len).bold().color(k.c.text_base));
    } else if flags & LOG_LINE_COMMAND != 0 {
        spans.push(Span::new(0, len).color(k.c.text_faint));
    }
    spans
}

fn log_highlight_colors(k: &Kit) -> (Color, Color) {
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
    (tint, active_bg)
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
    let mut controls = row().w_full().gap(6.0).center_y().key("run-log-search-row");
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
