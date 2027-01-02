//! Pipelines screen: the project/folder tree, a run-first middle list and the selected
//! pipeline definition. Run detail (timeline/logs) stays in `pipelines.rs`.

use std::collections::HashMap;

use rune::{Color, El, Icon, ScrollSpec, Span, TextStyle, col, el, icon, rich, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, ScrollBar,
    SegmentedControl,
};

use super::components::*;
use crate::icons;
use crate::model::{
    ApprovalDecision, Pipeline, PipelineApproval, PipelineRun, Project, RunDetail, RunOutcome,
    RunParameter, TestSummary, TimelineRecord, normalize_pipeline_folder, relative_time,
};
use crate::state::{Density, PipelineStatusFilter, State, first_error_line};

/// The primary "what is this run building" label for a run row. PR builds show
/// `PR #123 Title` (or `PR #123` while the title loads) as a clickable link to the PR; ordinary
/// branch builds show a clickable branch link when the run's repository is cached, or the plain
/// branch name otherwise.
pub(super) fn run_subject_el(
    s: &State,
    k: &Kit,
    run: &PipelineRun,
    key: String,
    font: TextStyle,
    grow: bool,
    with_icon: bool,
) -> El {
    s.note_pipeline_run_pr_visible(run);
    if let Some(info) = s.pipeline_run_pr_info(run) {
        let prefix = format!("PR #{}", info.id);
        let label = match info
            .title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
        {
            Some(title) => format!("{prefix} {title}"),
            None => prefix.clone(),
        };
        let mut spans = vec![Span::new(0, prefix.len()).color(k.c.text_accent).bold()];
        if label.len() > prefix.len() {
            spans.push(Span::new(prefix.len(), label.len()).color(k.c.text_muted));
        }
        let mut text_el = rich(label.clone(), spans)
            .font(font)
            .color(k.c.text_muted)
            .truncate()
            .help(label);
        if grow {
            text_el = text_el.grow(1.0).min_w(0.0);
        }
        let target = s.pipeline_run_pr_target(run).is_some();
        let label_el = if target {
            let run_for_press = run.clone();
            let run_for_key = run.clone();
            k.interactive(text_el)
                .key(key)
                .role("link")
                .focusable(false)
                .help(format!("Open pull request #{} in DevBridge", info.id))
                .on_press(move |s: &mut State| {
                    s.open_pipeline_run_pr(&run_for_press);
                })
                .on_key(
                    move |s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
                        if ev.key == rune::Key::Enter
                            || matches!(&ev.key, rune::Key::Text(text) if text == " ")
                        {
                            s.open_pipeline_run_pr(&run_for_key);
                            true
                        } else {
                            false
                        }
                    },
                )
        } else {
            text_el.key(key)
        };
        if with_icon {
            let mut row_el = row()
                .gap(3.0)
                .center_y()
                .child(icon(&icons::PULL_REQUEST, 9.0).color(k.c.icon_accent))
                .child(label_el);
            if grow {
                row_el = row_el.grow(1.0).min_w(0.0);
            }
            row_el
        } else {
            label_el
        }
    } else {
        let clickable = s.repo_for_pipeline_run(run).is_some();
        let label_el = branch_label_el(k, run, key, font, k.c.text_muted, grow, clickable);
        if with_icon {
            let icon_color = if clickable {
                k.c.icon_accent
            } else {
                k.c.icon_faint
            };
            let mut row_el = row()
                .gap(3.0)
                .center_y()
                .child(icon(&icons::BRANCH, 9.0).color(icon_color))
                .child(label_el);
            if grow {
                row_el = row_el.grow(1.0).min_w(0.0);
            }
            row_el
        } else {
            label_el
        }
    }
}

/// A run's source branch label, shared by the runs list, inspector, recent-runs list and run
/// detail meta strip. Clickable accent link when the run's repository is cached and selected for
/// sync; plain text otherwise so missing repositories never render as dead links.
pub(super) fn branch_label_el(
    k: &Kit,
    run: &PipelineRun,
    key: String,
    font: TextStyle,
    plain_color: Color,
    grow: bool,
    clickable: bool,
) -> El {
    let branch = run.source_branch.clone();
    let help = if clickable {
        format!("Open branch {branch} in DevBridge")
    } else {
        branch.clone()
    };
    let mut text_el = text(branch)
        .font(font)
        .color(if clickable {
            k.c.text_accent
        } else {
            plain_color
        })
        .truncate()
        .help(help);
    if grow {
        text_el = text_el.grow(1.0).min_w(0.0);
    }
    if clickable {
        let run_for_press = run.clone();
        let run_for_key = run.clone();
        k.interactive(text_el)
            .key(key)
            .role("link")
            .focusable(true)
            .focus_fill(k.c.hover)
            .no_focus_ring()
            .on_press(move |s: &mut State| {
                s.open_pipeline_run_branch(&run_for_press);
            })
            .on_key(
                move |s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
                    if ev.key == rune::Key::Enter
                        || matches!(&ev.key, rune::Key::Text(text) if text == " ")
                    {
                        s.open_pipeline_run_branch(&run_for_key);
                        true
                    } else {
                        false
                    }
                },
            )
    } else {
        text_el.key(key)
    }
}

fn run_list_loading(s: &State, k: &Kit) -> El {
    let mut rows = col()
        .w_full()
        .key("pipeline-runs-empty")
        .role("status")
        .label("Loading runs…")
        .help("Fetching cached runs for the selected projects.");
    for name_grow in [42.0, 56.0, 34.0, 48.0] {
        rows = rows.child(
            row()
                .w_full()
                .min_h(s.density.interactive_row(58.0, 44.0))
                .py(s.density.pad(7.0, 4.0))
                .px(10.0)
                .gap(8.0)
                .center_y()
                .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_base)
                .child(el().w(12.0).center().child(skeleton_tile(k, 8.0, 4.0)))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(s.density.pad(6.0, 4.0))
                        .child(loading_line(k, 10.0, name_grow))
                        .child(loading_line(k, 8.0, name_grow * 0.66)),
                )
                .child(
                    col()
                        .w(84.0)
                        .gap(5.0)
                        .items_end()
                        .child(skeleton_bar(k, 34.0, 8.0))
                        .child(skeleton_bar(k, 26.0, 8.0)),
                )
                .child(skeleton_tile(k, 24.0, k.radius.sm)),
        );
    }
    if let Some(action) = pipeline_clear_action(s, k) {
        rows = rows.child(row().w_full().padding(12.0).justify_end().child(action));
    }
    rows
}

/// Plain status for the default completed state; badges are reserved for failures and active runs.
pub(super) fn run_status_marker(k: &Kit, run: &PipelineRun) -> El {
    let tone = run_tone(run);
    let label = run_label(run);
    if matches!(tone, Tone::Danger | Tone::Info) {
        badge(k, label, tone)
    } else {
        row()
            .gap(4.0)
            .center_y()
            .child(
                icon(
                    if tone == Tone::Success {
                        &icons::CHECK
                    } else {
                        &icons::STOP
                    },
                    10.0,
                )
                .color(tone_fg(k, tone)),
            )
            .child(
                text(label)
                    .font(k.ty.small)
                    .color(if tone == Tone::Success {
                        k.c.text_muted
                    } else {
                        k.c.text_faint
                    }),
            )
    }
}

/// Azure DevOps' folder glyph, kept local because `icons.rs` is outside this screen.
static FOLDER_ICON: Icon = Icon {
    name: "pipeline_folder",
    view: 24.0,
    body: r#"<path d="M10 4H4c-1.1 0-1.99.9-1.99 2L2 18c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V8c0-1.1-.9-2-2-2h-8l-2-2z"/>"#,
};

/// One pipeline definition plus the run summaries the tree needs. Borrowed so a frame never
/// clones the snapshot; folder grouping stores row indexes instead.
#[derive(Clone)]
struct PipelineRow<'a> {
    pipeline: &'a Pipeline,
    latest: Option<&'a PipelineRun>,
    runs: Vec<&'a PipelineRun>,
    active: usize,
    failed: bool,
}

impl PipelineRow<'_> {
    fn running(&self) -> bool {
        self.active > 0 || self.latest.is_some_and(PipelineRun::running)
    }
}

/// One cached run in the middle list, paired with the definition that owns it.
#[derive(Clone, Copy)]
struct RunRow<'a> {
    run: &'a PipelineRun,
    pipeline: Option<&'a Pipeline>,
}

impl RunRow<'_> {
    fn key(&self) -> String {
        pipeline_run_key(self.run)
    }

    fn name(&self) -> &str {
        self.pipeline
            .map_or(self.run.pipeline_name.as_str(), |pipeline| {
                pipeline.name.as_str()
            })
    }

    fn folder(&self) -> String {
        self.pipeline
            .map(|pipeline| folder_label(&pipeline.folder))
            .unwrap_or_else(|| "Root".into())
    }
}

pub(super) fn pipeline_run_key(run: &PipelineRun) -> String {
    format!("pipeline-run-{}", run.key())
}

pub(super) fn definition_run_key(run: &PipelineRun) -> String {
    format!("pipeline-definition-run-{}", run.key())
}

fn run_matches_query(s: &State, row: &RunRow<'_>) -> bool {
    let run = row.run;
    let local = s.pipeline_filter.text.trim();
    if !local.is_empty() {
        let matches_local = crate::model::contains_ignore_ascii_case(row.name(), local)
            || row.pipeline.is_some_and(|pipeline| {
                crate::model::contains_ignore_ascii_case(&pipeline.folder, local)
            })
            || crate::model::contains_ignore_ascii_case(&run.pipeline_name, local)
            || crate::model::contains_ignore_ascii_case(&run.project, local)
            || crate::model::contains_ignore_ascii_case(&run.org_name, local)
            || crate::model::contains_ignore_ascii_case(&run.source_branch, local)
            || crate::model::contains_ignore_ascii_case(&run.build_number, local)
            || crate::model::contains_ignore_ascii_case(&run.requested_by, local);
        if !matches_local {
            return false;
        }
    }
    let query = s.search.text.trim();
    if query.is_empty() {
        return true;
    }
    let pipeline_name = row.name();
    let folder = row.pipeline.map(|pipeline| pipeline.folder.as_str());
    [
        Some(pipeline_name),
        Some(run.pipeline_name.as_str()),
        Some(run.project.as_str()),
        Some(run.org_name.as_str()),
        Some(run.source_branch.as_str()),
        Some(run.build_number.as_str()),
        Some(run.requested_by.as_str()),
        Some(run.repo.as_str()),
        folder,
    ]
    .into_iter()
    .flatten()
    .any(|field| crate::model::contains_ignore_ascii_case(field, query))
}

fn run_matches_scope(s: &State, row: &RunRow<'_>) -> bool {
    let Some(pipeline) = row.pipeline else {
        return s.pipeline_project.is_none() && s.pipeline_folder.is_none();
    };
    s.pipeline_matches_scope_filters(pipeline)
}

fn run_matches_status_filter(row: &RunRow<'_>, status: PipelineStatusFilter) -> bool {
    let outcome = row.run.outcome();
    match status {
        PipelineStatusFilter::All => true,
        PipelineStatusFilter::Failed => outcome == RunOutcome::Failed,
        PipelineStatusFilter::Running => outcome.is_active(),
        PipelineStatusFilter::Succeeded => outcome == RunOutcome::Succeeded,
        PipelineStatusFilter::Canceled => outcome == RunOutcome::Canceled,
        PipelineStatusFilter::Completed => outcome == RunOutcome::Completed,
        PipelineStatusFilter::Disabled => row
            .pipeline
            .is_some_and(|pipeline| pipeline.disabled || pipeline.paused),
    }
}

fn run_matches_status(s: &State, row: &RunRow<'_>) -> bool {
    let run = row.run;
    if s.pipeline_problems_only {
        return run.failed() || run.running();
    }
    run_matches_status_filter(row, s.pipeline_status)
}

/// Every run matching the current query, project/folder scope and facets, newest first. The
/// definition index is built once so a large run list never scans every pipeline per row.
fn run_rows<'a>(
    s: &State,
    pipelines: &[&'a Pipeline],
    runs: &[&'a PipelineRun],
) -> Vec<RunRow<'a>> {
    let index: HashMap<(&str, &str, i64), &Pipeline> = pipelines
        .iter()
        .map(|pipeline| {
            (
                (
                    pipeline.org_url.as_str(),
                    pipeline.project.as_str(),
                    pipeline.id,
                ),
                *pipeline,
            )
        })
        .collect();
    let mut rows: Vec<RunRow<'a>> = runs
        .iter()
        .copied()
        .filter_map(|run| {
            let pipeline = index
                .get(&(run.org_url.as_str(), run.project.as_str(), run.pipeline_id))
                .copied();
            let row = RunRow { run, pipeline };
            (run_matches_query(s, &row) && run_matches_scope(s, &row)).then_some(row)
        })
        .collect();
    rows.sort_by(|a, b| {
        b.run
            .queue_time
            .cmp(&a.run.queue_time)
            .then_with(|| b.run.id.cmp(&a.run.id))
    });
    rows
}

fn visible_run_rows(s: &State) -> Vec<RunRow<'_>> {
    let pipelines = s.all_pipelines();
    let runs = s.all_runs();
    run_rows(s, &pipelines, &runs)
        .into_iter()
        .filter(|row| run_matches_status(s, row))
        .collect()
}

pub(super) fn first_run_row_key(s: &State) -> Option<String> {
    visible_run_rows(s).first().map(RunRow::key)
}

pub(super) fn selected_run_row_key(s: &State) -> Option<String> {
    let key = s.selected_pipeline_run.as_deref()?;
    visible_run_rows(s)
        .iter()
        .find(|row| row.run.key() == key)
        .map(RunRow::key)
}

pub(super) fn adjacent_run_row_key(s: &State, current: &str, delta: isize) -> Option<String> {
    let rows = visible_run_rows(s);
    let index = rows.iter().position(|row| row.key() == current)?;
    let next = (index as isize + delta).clamp(0, rows.len() as isize - 1) as usize;
    (next != index).then(|| rows[next].key())
}

/// Tree rows use one pass over the cached runs so the project/folder counts and per-pipeline
/// activity do not rescan every project's run history for each pipeline.
fn tree_rows<'a>(
    s: &State,
    pipelines: &[&'a Pipeline],
    runs: &[&'a PipelineRun],
) -> Vec<PipelineRow<'a>> {
    let mut runs_by_pipeline: HashMap<(&str, &str, i64), Vec<&PipelineRun>> = HashMap::new();
    for run in runs {
        runs_by_pipeline
            .entry((run.org_url.as_str(), run.project.as_str(), run.pipeline_id))
            .or_default()
            .push(run);
    }
    pipelines
        .iter()
        .copied()
        .filter(|pipeline| s.pipeline_matches_tree_filters(pipeline))
        .map(|pipeline| {
            let mut runs = runs_by_pipeline
                .remove(&(
                    pipeline.org_url.as_str(),
                    pipeline.project.as_str(),
                    pipeline.id,
                ))
                .unwrap_or_default();
            runs.sort_by(|a, b| b.queue_time.cmp(&a.queue_time));
            let latest = runs.first().copied();
            PipelineRow {
                pipeline,
                latest,
                active: runs.iter().filter(|run| run.running()).count(),
                failed: latest.is_some_and(PipelineRun::failed),
                runs,
            }
        })
        .collect()
}

pub(super) fn overview(s: &State, k: &Kit, compact: bool) -> El {
    // Load the pipelines and runs once: the tree, the run list and the inspector all read the
    // same two collections instead of re-walking every snapshot.
    let pipelines = s.all_pipelines();
    let runs = s.all_runs();
    let detail_open = s.pipeline_detail_open && s.selected_pipeline.is_some();
    let tree_rows = tree_rows(s, &pipelines, &runs);
    let scoped = run_rows(s, &pipelines, &runs);
    if compact
        && !detail_open
        && s.pipeline_inspector_open
        && let Some(selected) = selected_run_row(s, &pipelines, &runs)
    {
        return inspector_surface(s, k, &pipelines, selected);
    }
    let visible: Vec<RunRow<'_>> = scoped
        .iter()
        .copied()
        .filter(|row| run_matches_status(s, row))
        .collect();

    let mut page = col()
        .key("screen-pipelines")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(10.0);
    page = page.child(toolbar(s, k, compact, &scoped));

    if let Some(error) = &s.sync.error {
        page = page.child(offline_banner(k, error, |s: &mut State| s.refresh_all()));
    }

    if compact {
        if detail_open {
            // Detail keeps the tree beside it so selection stays visible while inspecting.
            page = page.child(
                row()
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .gap(10.0)
                    .child(tree_panel(s, k, &tree_rows).w(200.0).h_full().min_h(0.0))
                    .child(
                        definition_surface(s, k, &pipelines, &runs)
                            .grow(1.0)
                            .min_w(0.0)
                            .min_h(0.0),
                    ),
            );
        } else {
            if s.pipeline_compact_tree_open {
                page = page.child(
                    col()
                        .w_full()
                        .h(280.0)
                        .min_h(0.0)
                        .child(tree_panel(s, k, &tree_rows).w_full().h_full()),
                );
            }
            page = page.child(
                run_list_panel(s, k, &visible, false, true)
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0),
            );
        }
    } else {
        let mut panes = row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .gap(10.0)
            .child(tree_panel(s, k, &tree_rows).w(216.0).h_full().min_h(0.0));
        if detail_open {
            panes = panes.child(
                definition_surface(s, k, &pipelines, &runs)
                    .grow(1.0)
                    .min_w(0.0)
                    .min_h(0.0),
            );
        } else {
            let selected = selected_run_row(s, &pipelines, &runs);
            panes = panes
                .child(
                    run_list_panel(s, k, &visible, true, false)
                        .grow(1.0)
                        .min_w(360.0)
                        .min_h(0.0),
                )
                .child(
                    run_inspector(s, k, &pipelines, selected)
                        .w(340.0)
                        .h_full()
                        .min_h(0.0),
                );
        }
        page = page.child(panes);
    }
    page
}

/// Compact layout's dedicated inspector surface, opened by activating a run row. The root
/// breadcrumb/title and topbar Back handle returning to the run list; the object header and
/// actions live inside the inspector card.
fn inspector_surface<'a>(_s: &State, k: &Kit, pipelines: &[&Pipeline], selected: RunRow<'a>) -> El {
    col()
        .key("screen-pipeline-inspector")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(
            card(k)
                .key("pipeline-inspector")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(inspector_run(_s, k, selected, pipelines).w_full()),
        )
}

const TOOLBAR_CONTROL_HEIGHT: f32 = 28.0;

fn toolbar(s: &State, k: &Kit, compact: bool, scoped: &[RunRow<'_>]) -> El {
    let mut bar = row().w_full().gap(8.0).center_y().wrap();
    let inline_detail = s.pipeline_detail_open && s.selected_pipeline.is_some();
    if compact && !inline_detail {
        let label = pipeline_scope_label(s);
        bar = bar.child(
            Button::new(label)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Large)
                .icon(&icons::PIPELINE)
                .help("Show or hide the Pipelines tree")
                .on_press(|s: &mut State| s.toggle_pipeline_compact_tree())
                .build(k)
                .key("pipeline-compact-tree-toggle"),
        );
    }
    let search_help = format!(
        "Filter runs, pipelines, projects and folders by name, branch, build number or requester. Press {} to focus this field. Press {} to open the command palette.",
        super::shortcut_label("mod+f"),
        super::shortcut_label("mod+k")
    );
    let search = super::page_search_field(
        s,
        k,
        240.0,
        "Filter runs, pipelines or folders…",
        search_help,
    )
    .h(TOOLBAR_CONTROL_HEIGHT);
    bar = bar.child(row().key("pipeline-filter").child(search));

    let statuses = [
        PipelineStatusFilter::All,
        PipelineStatusFilter::Failed,
        PipelineStatusFilter::Running,
        PipelineStatusFilter::Succeeded,
    ];
    let labels: Vec<String> = statuses
        .iter()
        .map(|status| format!("{} {}", status.label(), status_count(scoped, *status)))
        .collect();
    let selected = if s.pipeline_problems_only {
        None
    } else {
        statuses
            .iter()
            .position(|status| *status == s.pipeline_status)
    };
    let mut segments = SegmentedControl::new(&labels, selected)
        .key("pipeline-status-filter")
        .label("Run status")
        .as_tabs()
        .fit()
        .scrolls(false)
        .on_pick(move |s: &mut State, index, _| {
            if let Some(status) = statuses.get(index).copied() {
                s.set_pipeline_status_filter(status);
            }
        });
    for (index, status) in statuses.into_iter().enumerate() {
        let help = match status {
            PipelineStatusFilter::All => "Show every run in this scope".to_string(),
            PipelineStatusFilter::Running => "Show running, queued and cancelling runs".to_string(),
            _ => format!("Show {} runs", status.label().to_ascii_lowercase()),
        };
        segments = segments
            .segment_key(index, format!("pipeline-status-{}", status.slug()))
            .help(index, help);
    }
    bar = bar.child(toolbar_segmented(k, segments, &labels));

    let extra = extra_filter_count(s);
    let filter_label = if extra > 0 {
        format!("Filters ({extra})")
    } else {
        "Filters".to_string()
    };
    let filters_open = s.pipeline_filters_open;
    bar = bar.child(super::overlays::pipeline_filters_trigger(
        k,
        filters_open,
        Button::new(filter_label)
            .variant(if extra > 0 || filters_open {
                ButtonVariant::Outline
            } else {
                ButtonVariant::GhostMuted
            })
            .control_size(ControlSize::Large)
            .expanded(filters_open)
            .icon(&icons::DIFF)
            .help("Canceled, Completed, Disabled, Only problems, My pipelines and Has recent run")
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                if s.pipeline_filters_open {
                    s.close_pipeline_filters();
                    tx.focus("pipeline-filters-toggle", false);
                } else {
                    s.open_pipeline_filters();
                    tx.focus_when_shown("pipeline-only-problems", true);
                }
            })
            .build(k)
            .key("pipeline-filters-toggle"),
    ));
    if s.pipeline_filter_active() || !s.search.text.trim().is_empty() {
        bar = bar.child(
            text_action(k, "Reset", k.c.text_accent, |s: &mut State| {
                s.clear_pipeline_filters()
            })
            .h(TOOLBAR_CONTROL_HEIGHT)
            .key("pipeline-filters-clear")
            .help("Clear the page search and every pipeline filter"),
        );
    }

    let mut page = col().w_full().gap(6.0).child(bar);
    let chips = active_filter_chips(s, k);
    if !chips.is_empty() {
        let mut strip = row()
            .w_full()
            .gap(6.0)
            .center_y()
            .wrap()
            .key("pipeline-active-filters");
        for chip_el in chips {
            strip = strip.child(chip_el);
        }
        page = page.child(strip);
    }
    page
}

fn extra_filter_count(s: &State) -> usize {
    usize::from(
        matches!(
            s.pipeline_status,
            PipelineStatusFilter::Canceled
                | PipelineStatusFilter::Completed
                | PipelineStatusFilter::Disabled
        ) && !s.pipeline_problems_only,
    ) + usize::from(s.pipeline_problems_only)
        + usize::from(s.pipeline_mine_only)
        + usize::from(s.pipeline_recent_only)
}

fn pipeline_scope_label(s: &State) -> String {
    if let Some(folder) = &s.pipeline_folder {
        let folder = if folder.is_empty() {
            "Root".to_string()
        } else {
            folder.replace('/', " / ")
        };
        if let Some(project) = pipeline_project_label(s) {
            return format!("{project} / {folder}");
        }
        return folder;
    }
    pipeline_project_label(s).unwrap_or_else(|| "Pipelines".into())
}

fn active_filter_chips(s: &State, k: &Kit) -> Vec<El> {
    let mut chips = Vec::new();
    if let Some(project) = pipeline_project_label(s) {
        chips.push(
            chip(k, format!("Project: {project}"), true, |s: &mut State| {
                s.pipeline_project = None;
                s.pipeline_folder = None;
            })
            .key("pipeline-project-filter-active")
            .help("Clear the project filter"),
        );
    }
    if let Some(folder) = &s.pipeline_folder {
        let label = if folder.is_empty() {
            "Folder: Root".to_string()
        } else {
            format!("Folder: {}", folder.replace('/', " / "))
        };
        chips.push(
            chip(k, label, true, |s: &mut State| s.pipeline_folder = None)
                .key("pipeline-folder-filter-active")
                .help("Clear the folder filter"),
        );
    }
    if !s.pipeline_problems_only
        && matches!(
            s.pipeline_status,
            PipelineStatusFilter::Canceled
                | PipelineStatusFilter::Completed
                | PipelineStatusFilter::Disabled
        )
    {
        let status = s.pipeline_status;
        chips.push(
            chip(k, status.label(), true, |s: &mut State| {
                s.set_pipeline_status_filter(PipelineStatusFilter::All)
            })
            .key(format!("pipeline-filter-chip-{}", status.slug()))
            .help(format!("Clear {}", status.label())),
        );
    }
    if s.pipeline_problems_only {
        chips.push(
            chip(k, "Only problems", true, |s: &mut State| {
                s.set_pipeline_problems_only(false)
            })
            .key("pipeline-filter-chip-problems")
            .help("Clear Only problems"),
        );
    }
    if s.pipeline_mine_only {
        chips.push(
            chip(k, "My pipelines", true, |s: &mut State| {
                s.pipeline_mine_only = false
            })
            .key("pipeline-filter-chip-mine")
            .help("Clear My pipelines"),
        );
    }
    if s.pipeline_recent_only {
        chips.push(
            chip(k, "Has recent run", true, |s: &mut State| {
                s.pipeline_recent_only = false
            })
            .key("pipeline-filter-chip-recent")
            .help("Clear Has recent run"),
        );
    }
    chips
}

fn status_count(rows: &[RunRow<'_>], status: PipelineStatusFilter) -> usize {
    rows.iter()
        .filter(|row| run_matches_status_filter(row, status))
        .count()
}

pub(super) fn status_facet_count(s: &State, status: PipelineStatusFilter) -> usize {
    let pipelines = s.all_pipelines();
    let runs = s.all_runs();
    status_count(&run_rows(s, &pipelines, &runs), status)
}

fn empty_copy(s: &State) -> (String, String) {
    let local = s.pipeline_filter.text.trim();
    if !local.is_empty() {
        (
            "No runs match".to_string(),
            format!("Nothing matches “{local}”. Clear the run filter to see every run again."),
        )
    } else if s.pipeline_problems_only {
        (
            "No problem runs right now".to_string(),
            "No failed or running runs in this scope. Switch off Only problems to see all."
                .to_string(),
        )
    } else if s.pipeline_status != PipelineStatusFilter::All {
        (
            format!("No {} runs", s.pipeline_status.label().to_ascii_lowercase()),
            "Choose another status filter or reset the filters.".to_string(),
        )
    } else if s.pipeline_mine_only || s.pipeline_recent_only {
        (
            "No matching runs".to_string(),
            "Clear My runs or Has recent run to widen the list.".to_string(),
        )
    } else if !s.search.text.trim().is_empty() {
        (
            "No runs match".to_string(),
            "Clear the page filter to show every run again.".to_string(),
        )
    } else if s.pipeline_project.is_some() || s.pipeline_folder.is_some() {
        (
            "No runs in this group".to_string(),
            "Choose another project or folder, or show all projects.".to_string(),
        )
    } else {
        (
            "No runs found".to_string(),
            "Refresh, or check the selected projects in the sidebar.".to_string(),
        )
    }
}

fn pipeline_clear_action(s: &State, k: &Kit) -> Option<El> {
    if !s.pipeline_filter.text.trim().is_empty() || !s.search.text.trim().is_empty() {
        Some(
            Button::new("Clear filter")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut State| s.clear_pipeline_filter_text())
                .build(k)
                .key("pipeline-filter-clear"),
        )
    } else if s.pipeline_filter_active() {
        Some(
            Button::new("Reset filters")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut State| s.clear_pipeline_filters())
                .build(k)
                .key("pipeline-filters-clear"),
        )
    } else {
        None
    }
}

fn pipeline_project_label(s: &State) -> Option<String> {
    let key = s.pipeline_project.as_deref()?;
    s.sidebar_projects()
        .iter()
        .find(|project| project.key() == key)
        .map(|project| project.name.clone())
        .or_else(|| key.split('|').next_back().map(str::to_string))
}

fn selected_row<'a>(
    s: &State,
    pipelines: &[&'a Pipeline],
    runs: &[&'a PipelineRun],
) -> Option<PipelineRow<'a>> {
    let key = s.selected_pipeline.as_deref()?;
    let pipeline = pipelines
        .iter()
        .copied()
        .find(|pipeline| pipeline.key() == key)?;
    build_pipeline_row(pipeline, runs)
}

fn build_pipeline_row<'a>(
    pipeline: &'a Pipeline,
    runs: &[&'a PipelineRun],
) -> Option<PipelineRow<'a>> {
    let mut pipeline_runs: Vec<&PipelineRun> = runs
        .iter()
        .copied()
        .filter(|run| {
            run.org_url == pipeline.org_url
                && run.project == pipeline.project
                && run.pipeline_id == pipeline.id
        })
        .collect();
    pipeline_runs.sort_by(|a, b| b.queue_time.cmp(&a.queue_time));
    let latest = pipeline_runs.first().copied();
    Some(PipelineRow {
        pipeline,
        latest,
        active: pipeline_runs.iter().filter(|run| run.running()).count(),
        failed: latest.is_some_and(PipelineRun::failed),
        runs: pipeline_runs,
    })
}

fn selected_run_row<'a>(
    s: &State,
    pipelines: &[&'a Pipeline],
    runs: &[&'a PipelineRun],
) -> Option<RunRow<'a>> {
    let key = s.selected_pipeline_run.as_deref()?;
    runs.iter().copied().find_map(|run| {
        if run.key() != key {
            return None;
        }
        let pipeline = pipelines.iter().copied().find(|pipeline| {
            pipeline.org_url == run.org_url
                && pipeline.project == run.project
                && pipeline.id == run.pipeline_id
        });
        Some(RunRow { run, pipeline })
    })
}

// ---------------------------------------------------------------------------------------------
// Run summaries shared by rows and the inspector

fn failed_record(detail: &RunDetail) -> Option<&TimelineRecord> {
    let mut fallback = None;
    for record in &detail.records {
        if record.is_implicit_stage() {
            continue;
        }
        if record.log_id.is_none()
            || !matches!(
                record.result.to_ascii_lowercase().as_str(),
                "failed" | "partiallysucceeded"
            )
        {
            continue;
        }
        if record.kind.eq_ignore_ascii_case("task") || record.kind.eq_ignore_ascii_case("step") {
            return Some(record);
        }
        fallback.get_or_insert(record);
    }
    fallback
}

fn failure_hint(s: &State, run_key: &str) -> Option<(String, Option<String>)> {
    let detail = s.run_detail_for_key(run_key)?;
    let task = failed_record(detail)
        .map(|record| record.name.clone())
        .or_else(|| {
            detail
                .records
                .iter()
                .find(|record| {
                    !record.is_implicit_stage()
                        && matches!(
                            record.result.to_ascii_lowercase().as_str(),
                            "failed" | "partiallysucceeded"
                        )
                })
                .map(|record| record.name.clone())
        })?;
    let log = s.run_log_for_key(run_key);
    let error = log.and_then(|log| {
        let line = first_error_line(&log.lines).and_then(|index| log.lines.get(index).cloned());
        line.map(|line| short_hint(&line))
    });
    Some((task, error))
}

fn short_hint(line: &str) -> String {
    let trimmed = line.trim().trim_start_matches("##[error]").trim();
    if trimmed.chars().count() > 96 {
        let mut out: String = trimmed.chars().take(93).collect();
        out.push('…');
        out
    } else {
        trimmed.to_string()
    }
}

fn running_progress(s: &State, run_key: &str) -> Option<String> {
    let detail = s.run_detail_for_key(run_key)?;
    let total = detail
        .records
        .iter()
        .filter(|record| {
            record.kind.eq_ignore_ascii_case("task") || record.kind.eq_ignore_ascii_case("step")
        })
        .count();
    let done = detail
        .records
        .iter()
        .filter(|record| {
            (record.kind.eq_ignore_ascii_case("task") || record.kind.eq_ignore_ascii_case("step"))
                && record.result.eq_ignore_ascii_case("succeeded")
        })
        .count();
    let current = detail
        .records
        .iter()
        .filter(|record| !record.is_implicit_stage())
        .find(|record| {
            matches!(
                record.state.to_ascii_lowercase().as_str(),
                "inprogress" | "queued" | "notstarted"
            )
        })
        .or_else(|| {
            detail
                .records
                .iter()
                .find(|record| record.is_defined_stage() && record.result.is_empty())
        });
    let name = current.map(|record| record.name.clone());
    match (name, total) {
        (Some(name), total) if total > 0 => Some(format!("{name}: {done}/{total} tasks")),
        (Some(name), _) => Some(format!("{name} running")),
        (None, total) if total > 0 => Some(format!("{done} of {total} tasks")),
        _ => None,
    }
}

fn pinned_pipelines<'a>(s: &State, pipelines: &'a [&'a Pipeline]) -> Vec<&'a Pipeline> {
    let mut out = Vec::new();
    for fav in &s.favorites {
        if fav.kind != "pipeline" {
            continue;
        }
        if let Some(pipeline) = pipelines.iter().copied().find(|pipeline| {
            pipeline.org_url == fav.org_url
                && pipeline.project == fav.project
                && pipeline.id.to_string() == fav.item_id
        }) && !out
            .iter()
            .any(|existing: &&Pipeline| existing.key() == pipeline.key())
        {
            out.push(pipeline);
        }
    }
    out
}

/// The one pipeline pin toggle shared by the definition header and inspector footer. Pinned
/// pipelines show an accent star on a tinted active surface; unpinned ones stay neutral.
fn pipeline_pin_button(k: &Kit, pipeline: &Pipeline, favourite: bool, key: &str) -> El {
    let pin_pipeline = pipeline.clone();
    let accent = k.c.icon_accent;
    let active_fill = k.c.bg_accent.alpha(0.14);
    IconButton::new(&icons::STAR)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .pressed(favourite)
        .skin_with(move |mut skin| {
            if favourite {
                skin.icon = accent;
                skin.fill = active_fill;
            }
            skin
        })
        .help(if favourite {
            "Unpin this pipeline"
        } else {
            "Pin this pipeline in the tree and sidebar"
        })
        .on_press(move |s: &mut State| {
            s.toggle_favorite(
                "pipeline",
                &pin_pipeline.org_url,
                &pin_pipeline.project,
                &pin_pipeline.id.to_string(),
                &pin_pipeline.name,
            );
        })
        .build(k)
        .key(key)
}

// ---------------------------------------------------------------------------------------------
// Folder tree

/// A folder in the pipeline tree. `path` is canonical (`Services/API`); the root group is empty.
#[derive(Default)]
struct FolderNode {
    name: String,
    path: String,
    pipelines: Vec<usize>,
    children: Vec<FolderNode>,
    count: usize,
    active: usize,
    failed: usize,
}

impl FolderNode {
    fn child(&mut self, name: &str, path: &str) -> &mut FolderNode {
        let index = match self.children.iter().position(|child| child.name == name) {
            Some(index) => index,
            None => {
                self.children.push(FolderNode {
                    name: name.to_string(),
                    path: path.to_string(),
                    ..FolderNode::default()
                });
                self.children.len() - 1
            }
        };
        &mut self.children[index]
    }

    fn sort_by_name(&mut self) {
        self.children.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.path.cmp(&b.path))
        });
        for child in &mut self.children {
            child.sort_by_name();
        }
    }
}

fn folder_tree(rows: &[PipelineRow<'_>]) -> FolderNode {
    let mut root = FolderNode {
        name: "Root".into(),
        ..FolderNode::default()
    };
    for (index, row) in rows.iter().enumerate() {
        root.count += 1;
        root.active += usize::from(row.running());
        root.failed += usize::from(row.failed);
        let normalized = normalize_pipeline_folder(&row.pipeline.folder);
        let mut node = &mut root;
        let mut path = String::new();
        for segment in normalized.split('/').filter(|segment| !segment.is_empty()) {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(segment);
            node = node.child(segment, &path);
            node.count += 1;
            node.active += usize::from(row.running());
            node.failed += usize::from(row.failed);
        }
        node.pipelines.push(index);
    }
    root.sort_by_name();
    root
}

fn folder_label(folder: &str) -> String {
    let normalized = normalize_pipeline_folder(folder);
    if normalized.is_empty() {
        "Root".into()
    } else {
        normalized.replace('/', " / ")
    }
}

fn folder_collapse_key(project_key: &str, path: &str) -> String {
    let path = if path.is_empty() { "root" } else { path };
    format!("{project_key}|{path}")
}

fn project_key(project: &Project) -> String {
    project.key()
}

fn group_summary(count: usize, failed: usize, running: usize) -> String {
    let mut summary = format!("{count} pipeline{}", if count == 1 { "" } else { "s" });
    if failed > 0 {
        summary.push_str(&format!(", {failed} failed"));
    } else if running > 0 {
        summary.push_str(&format!(", {running} running"));
    }
    summary
}

fn pipeline_tree_leaf_key(pipeline: &Pipeline) -> String {
    format!("pipeline-tree-pipeline-{}", pipeline.key())
}

// ---------------------------------------------------------------------------------------------
// Left tree: Pinned pipelines, project groups, folders and definition leaves.

fn tree_panel(s: &State, k: &Kit, scoped: &[PipelineRow<'_>]) -> El {
    let mut tree = focus_list(card(k).h_full(), "Pipeline tree").key("pipeline-tree");
    tree = tree.child(
        row()
            .w_full()
            .h(34.0)
            .px(10.0)
            .gap(6.0)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
            .child(
                card_title(k, "Pipelines")
                    .key("pipeline-tree-title")
                    .grow(1.0),
            )
            .child(
                IconButton::new(&icons::MORE)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .expanded(s.pipeline_tree_menu)
                    .help("Collapse or expand every project and folder")
                    .on_press(|s: &mut State| s.toggle_pipeline_tree_menu())
                    .build(k)
                    .key("pipeline-tree-menu"),
            ),
    );
    if s.pipeline_tree_menu {
        tree = tree.child(
            col()
                .w_full()
                .key("pipeline-tree-menu-panel")
                .gap(2.0)
                .padding(6.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
                .child(
                    text_action(k, "Collapse all", k.c.text_muted, |s: &mut State| {
                        s.set_all_pipeline_projects_collapsed(true);
                        s.set_all_pipeline_folders_collapsed(true);
                        s.close_pipeline_tree_menu();
                    })
                    .key("pipeline-collapse-all")
                    .help("Collapse every project and folder in the tree"),
                )
                .child(
                    text_action(k, "Expand all", k.c.text_muted, |s: &mut State| {
                        s.set_all_pipeline_projects_collapsed(false);
                        s.set_all_pipeline_folders_collapsed(false);
                        s.close_pipeline_tree_menu();
                    })
                    .key("pipeline-expand-all")
                    .help("Expand every project and folder in the tree"),
                ),
        );
    }

    let mut body = col().w_full().gap(0.0).py(4.0);
    let all_pipelines: Vec<&Pipeline> = s.all_pipelines();
    let pinned = pinned_pipelines(s, &all_pipelines);
    if !pinned.is_empty() {
        let mut section = col().w_full().gap(0.0).key("pipeline-tree-pinned-section");
        section = section.child(
            row()
                .w_full()
                .h(26.0)
                .px(10.0)
                .gap(5.0)
                .center_y()
                .child(icon(&icons::STAR, 11.0).color(k.c.icon_muted))
                .child(
                    text("Pinned pipelines")
                        .font(k.ty.small_medium)
                        .color(k.c.text_faint),
                ),
        );
        for pipeline in pinned {
            let select = pipeline.clone();
            let selected = s.selected_pipeline.as_deref() == Some(pipeline.key().as_str());
            section = section.child(
                k.interactive(
                    tree_row(0, s.density)
                        .fill(if selected {
                            selection_fill(k)
                        } else {
                            Color::TRANSPARENT
                        })
                        .hover(k.c.layer_02)
                        .focus_selected(selected)
                        .child(tree_chevron_slot(None))
                        .child(tree_icon_slot(None))
                        .child(
                            text(pipeline.name.clone())
                                .key(format!("pipeline-tree-pinned-label-{}", pipeline.id))
                                .font(if selected {
                                    k.ty.small_medium
                                } else {
                                    k.ty.small
                                })
                                .color(if selected {
                                    k.c.text_base
                                } else {
                                    k.c.text_muted
                                })
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate(),
                        ),
                )
                .on_press(move |s: &mut State| s.select_pipeline(&select))
                .key(format!("pipeline-tree-pinned-{}", pipeline.id))
                .focusable(true)
                .focus_fill(k.c.hover)
                .no_focus_ring()
                .help("Open this pinned pipeline's definition and actions"),
            );
        }
        body = body.child(section);
    }

    let filtering = !s.search.text.trim().is_empty() || !s.pipeline_filter.text.trim().is_empty();
    let detail_selected = s.pipeline_detail_open && s.selected_pipeline.is_some();
    let all_selected =
        !detail_selected && s.pipeline_project.is_none() && s.pipeline_folder.is_none();
    let all_key = "pipeline-tree-all";
    body = body.child(
        k.interactive(
            tree_row(0, s.density)
                .radius(k.radius.sm)
                .fill(if all_selected {
                    selection_fill(k)
                } else {
                    Color::TRANSPARENT
                })
                .child(tree_chevron_slot(Some(
                    icon(&icons::PIPELINE, 10.0).color(k.c.icon_faint),
                )))
                .child(tree_icon_slot(None))
                .child(
                    text("All projects")
                        .key("pipeline-tree-all-label")
                        .font(k.ty.small_medium)
                        .color(if all_selected {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        )
        .on_press(|s: &mut State| s.select_pipeline_group(None, None))
        .key(all_key)
        .focusable(true)
        .focus_selected(all_selected)
        .focus_fill(k.c.hover)
        .no_focus_ring()
        .help("Show runs from every project"),
    );

    for project in s.sidebar_projects() {
        let rows: Vec<&PipelineRow<'_>> = scoped
            .iter()
            .filter(|row| {
                row.pipeline.org_url == project.org_url && row.pipeline.project == project.name
            })
            .collect();
        if rows.is_empty() {
            continue;
        }
        let key = project_key(project);
        let collapsed = !filtering && s.is_pipeline_project_collapsed(&key);
        let selected = !detail_selected
            && s.pipeline_project.as_deref() == Some(key.as_str())
            && s.pipeline_folder.is_none();
        body = body.child(tree_project_header(
            k, s.density, project, &key, &rows, collapsed, selected,
        ));
        if collapsed {
            continue;
        }
        let rows_owned: Vec<PipelineRow<'_>> = rows.iter().map(|row| (*row).clone()).collect();
        let root = folder_tree(&rows_owned);
        body = tree_folder_groups(k, s, &root, 0, filtering, &key, &rows_owned, body);
    }

    let body = highlight_filter_matches(
        body,
        k,
        &[s.search.text.as_str(), s.pipeline_filter.text.as_str()],
        "filter-hit-pipeline-tree",
    );
    tree.child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(body)
            .scroll_bar(k),
    )
}

const TREE_ROW_HEIGHT: f32 = 32.0;

fn tree_row_height(density: Density) -> f32 {
    density.interactive_row(TREE_ROW_HEIGHT, 30.0)
}
const TREE_ROW_PAD_RIGHT: f32 = 8.0;
const TREE_INDENT_STEP: f32 = 8.0;
const TREE_BASE_INSET: f32 = 5.0;
const TREE_CHEVRON_SLOT: f32 = 10.0;
const TREE_ICON_SLOT: f32 = 10.0;
const TREE_GUTTER_GAP: f32 = 1.0;

/// One leading-gutter template shared by every tree row: a compact `base + depth` inset, a
/// fixed chevron slot (empty for leaves and pinned rows), a fixed folder/icon slot, then the
/// label. The compact slots keep the label close to the row edge while preserving one grid for
/// project, folder, leaf and pinned rows so hierarchy stays legible.
fn tree_row_inset(depth: usize) -> f32 {
    TREE_BASE_INSET + depth as f32 * TREE_INDENT_STEP
}

/// Shared row shell: every tree row has the same height, right padding, gutter gap and
/// vertical centring so only the depth inset changes from one row to the next.
fn tree_row(depth: usize, density: Density) -> El {
    row()
        .w_full()
        .min_h(tree_row_height(density))
        .pl(tree_row_inset(depth))
        .pr(TREE_ROW_PAD_RIGHT)
        .gap(TREE_GUTTER_GAP)
        .center_y()
}

fn tree_chevron_slot(chevron: Option<El>) -> El {
    let slot = row()
        .w(TREE_CHEVRON_SLOT)
        .shrink()
        .center_y()
        .justify_center();
    match chevron {
        Some(chevron) => slot.child(chevron),
        None => slot,
    }
}

fn tree_icon_slot(marker: Option<El>) -> El {
    let slot = row().w(TREE_ICON_SLOT).shrink().center_y().justify_center();
    match marker {
        Some(marker) => slot.child(marker),
        None => slot,
    }
}

fn tree_project_header(
    k: &Kit,
    density: Density,
    project: &Project,
    project_key: &str,
    rows: &[&PipelineRow<'_>],
    collapsed: bool,
    selected: bool,
) -> El {
    let key = project_key.to_string();
    let toggle_key = key.clone();
    let row_key = format!("pipeline-tree-project-{project_key}");
    let count = rows.len();
    let active = rows.iter().filter(|row| row.running()).count();
    let failed = rows.iter().filter(|row| row.failed).count();
    let summary = group_summary(count, failed, active);
    let summary_help = summary.clone();
    k.interactive(
        tree_row(0, density)
            .fill(if selected {
                selection_fill(k)
            } else {
                k.c.layer_02
            })
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
            .sticky_top(0.0)
            .child(tree_chevron_slot(Some(
                icon_action(
                    k,
                    if collapsed {
                        &icons::CHEVRON_RIGHT
                    } else {
                        &icons::CHEVRON_DOWN
                    },
                    10.0,
                    k.c.icon_faint,
                    if collapsed {
                        "Expand this project"
                    } else {
                        "Collapse this project"
                    },
                    move |s: &mut State| s.toggle_pipeline_project(&toggle_key),
                )
                .key(format!("pipeline-project-toggle-{project_key}")),
            )))
            .child(tree_icon_slot(None))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(0.0)
                    .child(
                        text(project.name.clone())
                            .key(format!("pipeline-tree-project-label-{project_key}"))
                            .font(k.ty.small_medium)
                            .color(k.c.text_base)
                            .truncate()
                            .help(format!("{} / {}", project.org_name, project.name)),
                    )
                    .child(
                        text(summary)
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .truncate()
                            .help(summary_help)
                            .key(format!("pipeline-project-count-{project_key}")),
                    ),
            ),
    )
    .on_press({
        let project_key = key.clone();
        move |s: &mut State| {
            // Selecting a project narrows the run list; the chevron is the only collapse control
            // so choosing a project never hides its sibling trees.
            s.select_pipeline_group(Some(project_key.clone()), None);
        }
    })
    .key(row_key)
    .focusable(true)
    .focus_selected(selected)
    .focus_fill(k.c.hover)
    .no_focus_ring()
    .help("Show this project's runs")
}

#[allow(clippy::too_many_arguments)]
fn tree_folder_groups(
    k: &Kit,
    s: &State,
    node: &FolderNode,
    depth: usize,
    filtering: bool,
    project_key: &str,
    rows: &[PipelineRow<'_>],
    mut out: El,
) -> El {
    let is_root = node.path.is_empty();
    // The project header is the root: root-level pipelines are listed as leaves under it.
    let show_header = !is_root;
    if show_header {
        let collapse_key = folder_collapse_key(project_key, &node.path);
        let collapsed = !filtering && s.is_pipeline_folder_collapsed(&collapse_key);
        let detail_selected = s.pipeline_detail_open && s.selected_pipeline.is_some();
        let selected = !detail_selected
            && s.pipeline_project.as_deref() == Some(project_key)
            && s.pipeline_folder
                .as_deref()
                .is_some_and(|folder| normalize_pipeline_folder(folder) == node.path);
        out = out.child(tree_folder_header(
            k,
            s.density,
            node,
            depth,
            collapsed,
            selected,
            &collapse_key,
        ));
        if collapsed {
            return out;
        }
    }
    let leaf_depth = if is_root { depth + 1 } else { depth };
    for index in &node.pipelines {
        if let Some(data) = rows.get(*index) {
            out = out.child(tree_pipeline_leaf(k, s, data, leaf_depth));
        }
    }
    for child in &node.children {
        out = tree_folder_groups(k, s, child, depth + 1, filtering, project_key, rows, out);
    }
    out
}

fn tree_pipeline_leaf(k: &Kit, s: &State, data: &PipelineRow<'_>, depth: usize) -> El {
    let pipeline = data.pipeline;
    let select = pipeline.clone();
    let paused = pipeline.paused;
    let disabled = pipeline.disabled || paused;
    let selected = s.selected_pipeline.as_deref() == Some(pipeline.key().as_str());
    k.interactive(
        tree_row(depth, s.density)
            .fill(if selected {
                selection_fill(k)
            } else {
                Color::TRANSPARENT
            })
            .hover(k.c.layer_02)
            .focus_selected(selected)
            .child(tree_chevron_slot(None))
            .child(tree_icon_slot(None))
            .child(
                text(pipeline.name.clone())
                    .key(format!("pipeline-tree-leaf-label-{}", pipeline.key()))
                    .font(if selected {
                        k.ty.small_medium
                    } else {
                        k.ty.small
                    })
                    .color(if selected {
                        k.c.text_base
                    } else if disabled {
                        k.c.text_faint
                    } else {
                        k.c.text_muted
                    })
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .help(pipeline.name.clone()),
            )
            .child(if paused {
                text("Paused")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .ml(2.0)
            } else if disabled {
                text("Disabled")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .ml(2.0)
            } else {
                el()
            }),
    )
    .on_press(move |s: &mut State| s.select_pipeline(&select))
    .key(pipeline_tree_leaf_key(pipeline))
    .focusable(true)
    .focus_fill(k.c.hover)
    .no_focus_ring()
    .help("Open this pipeline's definition, actions and recent runs")
}

fn tree_folder_header(
    k: &Kit,
    density: Density,
    node: &FolderNode,
    depth: usize,
    collapsed: bool,
    selected: bool,
    collapse_key: &str,
) -> El {
    let short_name = node.name.clone();
    let key = collapse_key.to_string();
    let project = collapse_key
        .rsplit_once('|')
        .map(|(project, _)| project.to_string());
    let folder = node.path.clone();
    let toggle_key = collapse_key.to_string();
    let count = node.count;
    let active = node.active;
    let failed = node.failed;
    let summary = group_summary(count, failed, active);
    let summary_help = summary.clone();
    let toggle = (!node.children.is_empty()).then(|| {
        icon_action(
            k,
            if collapsed {
                &icons::CHEVRON_RIGHT
            } else {
                &icons::CHEVRON_DOWN
            },
            10.0,
            k.c.icon_faint,
            if collapsed {
                "Expand folder"
            } else {
                "Collapse folder"
            },
            move |s: &mut State| s.toggle_pipeline_folder(&toggle_key),
        )
        .key(format!("pipeline-tree-folder-toggle-{collapse_key}"))
    });
    let header = tree_row(depth, density)
        .fill(if selected {
            selection_fill(k)
        } else {
            k.c.layer_01
        })
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .child(tree_chevron_slot(toggle))
        .child(tree_icon_slot(Some(
            icon(&FOLDER_ICON, 10.0).color(k.c.icon_faint),
        )));
    k.interactive(
        header.child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(0.0)
                .child(
                    text(short_name)
                        .key(format!("pipeline-tree-folder-label-{collapse_key}"))
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate()
                        .help(folder_label(&node.path)),
                )
                .child(
                    text(summary)
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .truncate()
                        .help(summary_help)
                        .key(format!("pipeline-tree-folder-count-{collapse_key}")),
                ),
        ),
    )
    .on_press(move |s: &mut State| s.select_pipeline_group(project.clone(), Some(folder.clone())))
    .key(format!("pipeline-tree-folder-{key}"))
    .focusable(true)
    .focus_selected(selected)
    .focus_fill(k.c.hover)
    .no_focus_ring()
    .help(format!(
        "{}, {count} pipeline{}{}",
        folder_label(&node.path),
        if count == 1 { "" } else { "s" },
        if failed > 0 {
            format!(", {failed} failed")
        } else if active > 0 {
            format!(", {active} running")
        } else {
            String::new()
        }
    ))
}

// ---------------------------------------------------------------------------------------------
// Middle run list

fn run_list_panel(s: &State, k: &Kit, rows: &[RunRow<'_>], stretch: bool, compact: bool) -> El {
    // Every pane uses the base card surface; hover, keyboard focus and the previewed run carry
    // their own cues on the row rather than recessing the list around them.
    let mut list = focus_list(card(k), "Pipeline runs").key("pipeline-runs");
    if stretch {
        list = list.h_full().min_h(0.0);
    }
    list = list.child(
        row()
            .w_full()
            .h(s.density.row_h(36.0, 30.0))
            .px(s.density.pad(12.0, 10.0))
            .gap(8.0)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_base)
            .child(card_title(k, "Runs").grow(1.0)),
    );

    if rows.is_empty() {
        let loading = s.sync.in_flight > 0 && !s.pipeline_filter_active();
        if loading {
            return list.child(run_list_loading(s, k));
        }
        let (title, description) = empty_copy(s);
        return list.child(
            empty_state(
                k,
                &icons::PIPELINE,
                &title,
                &description,
                pipeline_clear_action(s, k),
            )
            .key("pipeline-runs-empty"),
        );
    }

    let mut body = col().w_full().gap(0.0);
    for data in rows {
        body = body.child(run_list_row(s, k, data, compact));
    }
    let body = highlight_filter_matches(
        body,
        k,
        &[s.search.text.as_str(), s.pipeline_filter.text.as_str()],
        "filter-hit-pipeline-runs",
    );
    list.child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(body)
            .scroll_bar(k),
    )
}

const RUN_ROW_CANCEL_SLOT: f32 = 50.0;
const RUN_ROW_MORE_SLOT: f32 = 20.0;
const RUN_ROW_TIMING_SLOT: f32 = 44.0;
const RUN_ROW_STATUS_SLOT: f32 = 72.0;
const RUN_ROW_CHEVRON_SLOT: f32 = 12.0;

fn run_list_row(s: &State, k: &Kit, data: &RunRow<'_>, compact: bool) -> El {
    let run = data.run;
    let ui_scale = k.text_scale().max(1.0);
    let cancel_slot_w = RUN_ROW_CANCEL_SLOT * ui_scale;
    let more_slot_w = RUN_ROW_MORE_SLOT * ui_scale;
    let timing_slot_w = RUN_ROW_TIMING_SLOT * ui_scale;
    let status_slot_w = RUN_ROW_STATUS_SLOT * ui_scale;
    let tone = run_tone(run);
    let selected = s.selected_pipeline_run.as_deref() == Some(run.key().as_str());
    let age = run
        .finish_time
        .as_deref()
        .map(relative_time)
        .unwrap_or_else(|| relative_time(&run.queue_time));
    let failed = run.failed();
    let running = run.running();
    let failed_hint: Option<(String, String)> = if failed {
        Some(
            failure_hint(s, &run.key())
                .map(|(task, error)| {
                    (
                        task,
                        error.unwrap_or_else(|| "Select the run to inspect the failure".into()),
                    )
                })
                .unwrap_or_else(|| {
                    (
                        "Run failed".to_string(),
                        "Select the run to inspect the failure".to_string(),
                    )
                }),
        )
    } else {
        None
    };
    let running_hint: Option<String> = running.then(|| {
        running_progress(s, &run.key())
            .unwrap_or_else(|| "Select the run for live progress".to_string())
    });
    let mut content = row()
        .w_full()
        .min_h(s.density.interactive_row(58.0, 46.0))
        .py(s.density.pad(7.0, 4.0))
        .px(6.0)
        .gap(5.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_base)
        .fill(if selected {
            selection_fill(k)
        } else {
            k.c.bg_base
        });
    content = content.child(
        el().w(8.0)
            .center()
            .child(dot(k, tone, 8.0))
            .help(run_label(run)),
    );
    let mut info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    text(data.name())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    text(format!("#{}", run.build_number))
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(run_subject_el(
                    s,
                    k,
                    run,
                    format!("pipeline-list-subject-{}", run.id),
                    k.ty.small,
                    true,
                    true,
                ))
                .child(
                    text(format!("{} / {}", run.project, data.folder()))
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0)
                        .help(format!("Project {} in {}", run.project, data.folder())),
                ),
        );
    if let Some((task, error)) = &failed_hint {
        let label = format!("{task}: {error}");
        info = info.child(
            row()
                .w_full()
                .gap(4.0)
                .center_y()
                .child(icon(&icons::ERROR, 10.0).color(k.c.danger.fg))
                .child(
                    text(label.clone())
                        .font(k.ty.small)
                        .color(k.c.danger.fg)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0)
                        .help(label),
                ),
        );
    } else if let Some(hint) = &running_hint {
        info = info.child(
            row()
                .w_full()
                .gap(4.0)
                .center_y()
                .child(icon(&icons::CLOCK, 10.0).color(k.c.info.fg))
                .child(
                    text(hint.clone())
                        .font(k.ty.small)
                        .color(k.c.info.fg)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0)
                        .help(hint.clone()),
                ),
        );
    }
    content = content.child(info);
    let mut cancel_slot = row().w(cancel_slot_w).justify_end().center_y();
    if running {
        let cancel_run = run.clone();
        let danger = k.c.danger.fg;
        cancel_slot = cancel_slot.child(
            text_action(k, "Cancel", danger, move |s: &mut State| {
                s.request_cancel(&cancel_run)
            })
            .help("Cancel this running run")
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, -1.0, k.c.border_focus)
            .key(format!("pipeline-run-cancel-{}", run.id)),
        );
    }
    content = content.child(cancel_slot);
    let run_for_menu = run.clone();
    let first_menu_key = format!("pipeline-run-menu-open-{}", run.id);
    let run_menu_open = s
        .pipeline_run_menu
        .as_ref()
        .is_some_and(|menu| menu.id == run.id);
    content = content.child(
        row()
            .w(more_slot_w)
            .justify_end()
            .center_y()
            .child(super::overlays::pipeline_run_trigger(
                k,
                run.id,
                run_menu_open,
                IconButton::new(&icons::MORE)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .expanded(run_menu_open)
                    .help("Run actions: open, run again, Azure DevOps, pipeline details or cancel")
                    .label("Run actions")
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        s.open_pipeline_run_menu(&run_for_menu);
                        tx.focus_when_shown(&first_menu_key, true);
                    })
                    .build(k)
                    .focusable(false)
                    .preserve_focus_on_press(true)
                    .key(format!("pipeline-run-more-{}", run.id)),
            )),
    );
    content =
        content
            .child(
                row().w(timing_slot_w).justify_end().center_y().child(
                    col()
                        .gap(0.0)
                        .items_end()
                        .key(format!("pipeline-run-timing-{}", run.key()))
                        .child(text(age).font(k.ty.small).color(k.c.text_faint))
                        .child(text(run.duration()).font(k.ty.small).color(k.c.text_muted)),
                ),
            )
            .child(
                row().w(status_slot_w).justify_end().center_y().child(
                    run_status_marker(k, run).key(format!("pipeline-run-status-{}", run.key())),
                ),
            )
            .child(
                row()
                    .w(RUN_ROW_CHEVRON_SLOT)
                    .justify_end()
                    .center_y()
                    .child(
                        icon(&icons::CHEVRON_RIGHT, 12.0)
                            .color(k.c.icon_faint)
                            .key(format!("pipeline-run-chevron-{}", run.id)),
                    ),
            );
    let run_for_press = run.clone();
    let run_for_focus = run.clone();
    content = content
        .hover(k.c.layer_02)
        .press(k.c.layer_03)
        .on_press(move |s: &mut State| s.open_pipeline_inspector(&run_for_press, compact))
        .key(pipeline_run_key(data.run))
        .label(format!(
            "{} run #{}, {}",
            data.name(),
            run.build_number,
            run_label(run)
        ))
        .focusable(true)
        .focus_selected(selected)
        .on_focus_change(move |s: &mut State, focused: bool, _: &mut rune::Tx| {
            if focused
                && s.screen == crate::state::Screen::Pipelines
                && s.run_view.is_none()
                && !s.pipeline_detail_open
            {
                s.preview_pipeline_run(&run_for_focus);
            }
        })
        .focus_fill(k.c.layer_02)
        .focus_ring(2.0, -2.0, k.c.border_focus)
        .help("Show this run in the inspector");
    if selected {
        content = content.outline(1.0, -1.0, k.c.text_accent.alpha(0.45));
    }
    content
}

// ---------------------------------------------------------------------------------------------
// Right inspector: the selected/previewed run briefing, or a quiet empty state.

fn run_inspector(s: &State, k: &Kit, pipelines: &[&Pipeline], selected: Option<RunRow<'_>>) -> El {
    let card = card(k).h_full().key("pipeline-inspector");
    match selected {
        Some(row) => card.child(
            inspector_run(s, k, row, pipelines)
                .w_full()
                .grow(1.0)
                .min_h(0.0),
        ),
        None => card.child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(inspector_default(k).w_full())
                .scroll_bar(k),
        ),
    }
}

fn inspector_default(k: &Kit) -> El {
    col()
        .w_full()
        .key("pipeline-inspector-default")
        .padding(14.0)
        .gap(4.0)
        .child(
            text("Select a run")
                .font(k.ty.ui_medium)
                .color(k.c.text_base),
        )
        .child(
            text("See its status, actions and stages here.")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap(),
        )
}

/// One quiet skeleton matching the stage summary and collapsed disclosures of the briefing.
fn inspector_loading_skeleton(k: &Kit) -> El {
    col()
        .w_full()
        .gap(10.0)
        .key("pipeline-inspector-loading")
        .label("Loading run summary…")
        .help("Loading run summary…")
        .child(
            col()
                .w_full()
                .gap(7.0)
                .child(skeleton_bar(k, 38.0, 7.0))
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .center_y()
                        .child(skeleton_bar(k, 58.0, 8.0))
                        .child(skeleton_bar(k, 48.0, 8.0))
                        .child(skeleton_bar(k, 62.0, 8.0)),
                ),
        )
        .child(
            col()
                .w_full()
                .gap(0.0)
                .child(
                    row()
                        .w_full()
                        .h(34.0)
                        .center_y()
                        .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted)
                        .child(skeleton_bar(k, 58.0, 8.0)),
                )
                .child(
                    row()
                        .w_full()
                        .h(34.0)
                        .center_y()
                        .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted)
                        .child(skeleton_bar(k, 70.0, 8.0)),
                ),
        )
}

/// The timeline record name attached to an approval, or a plain fallback when the record has no
/// name. Shared by the run detail and the overview inspector.
pub(super) fn approval_display_label(detail: &RunDetail, approval: &PipelineApproval) -> String {
    detail
        .records
        .iter()
        .find(|record| record.id.eq_ignore_ascii_case(approval.id.trim()))
        .map(|record| record.name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Checkpoint approval".into())
}

/// One concise test summary line: failures stand out as a danger badge; everything else is
/// plain muted text with no duplicate totals.
pub(super) fn test_summary_line(k: &Kit, summary: &TestSummary, key_prefix: &str) -> El {
    let mut line = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .wrap()
        .key(format!("{key_prefix}-summary"));
    if summary.has_failures() {
        line = line.child(
            badge(k, format!("{} failed", summary.failed), Tone::Danger)
                .key(format!("{key_prefix}-failed")),
        );
    }
    line = line.child(
        text(format!("{} tests", summary.total))
            .font(k.ty.small)
            .color(k.c.text_base),
    );
    if summary.passed > 0 {
        line = line.child(
            text(format!("{} passed", summary.passed))
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    if summary.skipped > 0 {
        line = line.child(
            text(format!("{} skipped", summary.skipped))
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    if summary.other > 0 {
        line = line.child(
            text(format!("{} other", summary.other))
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    line
}

pub(super) fn unavailable_section_text(k: &Kit, label: &str, error: &str, key: String) -> El {
    text(label)
        .font(k.ty.small)
        .color(k.c.text_muted)
        .help(error.to_string())
        .key(key)
}

fn inspector_run(s: &State, k: &Kit, data: RunRow<'_>, pipelines: &[&Pipeline]) -> El {
    let run = data.run;
    let key = run.key();
    let tone = run_tone(run);
    let pipeline = data.pipeline.cloned().or_else(|| {
        pipelines
            .iter()
            .copied()
            .find(|pipeline| {
                pipeline.org_url == run.org_url
                    && pipeline.project == run.project
                    && pipeline.id == run.pipeline_id
            })
            .cloned()
    });
    let queued = relative_time(&run.queue_time);
    let detail = s.run_detail_for_key(&key);
    let parameters = if run.parameters.is_empty() {
        detail
            .map(|detail| detail.run.parameters.as_slice())
            .unwrap_or(&[])
    } else {
        run.parameters.as_slice()
    };
    let preview_loading = s
        .pipeline_preview
        .as_ref()
        .is_some_and(|preview| preview.key == key && preview.loading && preview.detail.is_none());

    let pipeline_path = format!("{} / {} / {}", run.project, data.folder(), run.repo);
    let mut root = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .key("pipeline-inspector-run");

    let header = col()
        .w_full()
        .px(14.0)
        .pt(12.0)
        .pb(10.0)
        .gap(6.0)
        .key("pipeline-inspector-header")
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_start()
                .child(dot(k, tone, 8.0))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(
                            text(data.name().to_string())
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base)
                                .truncate()
                                .help(data.name().to_string()),
                        )
                        .child(
                            row()
                                .w_full()
                                .gap(6.0)
                                .center_y()
                                .flex_wrap()
                                .child(run_status_marker(k, run))
                                .child(
                                    text(format!("#{}", run.build_number))
                                        .font(k.ty.small)
                                        .color(k.c.text_muted),
                                )
                                .child(
                                    run_subject_el(
                                        s,
                                        k,
                                        run,
                                        format!("pipeline-inspector-subject-{}", run.id),
                                        k.ty.small,
                                        false,
                                        true,
                                    )
                                    .max_w(260.0),
                                ),
                        ),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(5.0)
                .center_y()
                .child(icon(&icons::PIPELINE, 10.0).color(k.c.icon_faint))
                .child(
                    text(pipeline_path.clone())
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0)
                        .help(pipeline_path),
                ),
        );
    root = root.child(header);

    let mut content = col().w_full().gap(10.0);

    let mut attention = col().w_full().gap(8.0).key("pipeline-inspector-attention");
    let mut has_attention = false;
    if run.failed() {
        has_attention = true;
        let hint = failure_hint(s, &key);
        let (title, error) = match hint {
            Some((task, error)) => (
                if task.to_ascii_lowercase().ends_with("failed") {
                    task
                } else {
                    format!("{task} failed")
                },
                error,
            ),
            None => ("Run failed".to_string(), None),
        };
        let inspect_run = run.clone();
        let mut text_col = col().grow(1.0).min_w(0.0).gap(2.0).child(
            text(title)
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .wrap_anywhere(),
        );
        if let Some(error) = error {
            text_col = text_col.child(
                text(error)
                    .font(k.ty.small)
                    .color(k.c.danger.fg)
                    .wrap_anywhere(),
            );
        }
        attention = attention.child(
            col()
                .w_full()
                .gap(6.0)
                .padding(10.0)
                .radius(k.radius.md)
                .fill(k.c.danger.fg.alpha(0.08))
                .key("pipeline-inspector-failure")
                .child(
                    row().w_full().gap(8.0).center_y().child(text_col).child(
                        Button::new("Inspect failure")
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .help("Open this run's detail at the failed step log")
                            .on_press(move |s: &mut State| {
                                s.open_pipeline_run_log(&inspect_run);
                            })
                            .build(k)
                            .key("pipeline-inspector-inspect-failure"),
                    ),
                ),
        );
    } else if run.running() {
        has_attention = true;
        let progress = running_progress(s, &key)
            .unwrap_or_else(|| "Open the run for the live timeline".into());
        attention = attention.child(
            col()
                .w_full()
                .key("pipeline-inspector-progress")
                .padding(9.0)
                .gap(3.0)
                .radius(k.radius.md)
                .fill(k.c.info.fg.alpha(0.07))
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(icon(&icons::CLOCK, 12.0).color(k.c.info.fg))
                        .child(
                            text("In progress")
                                .font(k.ty.small_medium)
                                .color(k.c.text_base),
                        ),
                )
                .child(text(progress).font(k.ty.small).color(k.c.info.fg).wrap()),
        );
    }
    if let Some(detail) = detail {
        let pending: Vec<&PipelineApproval> = detail.pending_approvals().collect();
        if !pending.is_empty() {
            has_attention = true;
            let count = pending.len();
            let title = format!(
                "{count} pending approval{}",
                if count == 1 { "" } else { "s" }
            );
            let evidence_run = run.clone();
            let mut block = col()
                .w_full()
                .gap(6.0)
                .padding(10.0)
                .radius(k.radius.md)
                .fill(k.c.warning.fg.alpha(0.08))
                .key("pipeline-inspector-approval")
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(title)
                                .font(k.ty.small_medium)
                                .color(k.c.text_base)
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(
                            text_action(
                                k,
                                "View evidence",
                                k.c.text_accent,
                                move |s: &mut State| {
                                    s.open_pipeline_run_evidence(&evidence_run);
                                },
                            )
                            .key("pipeline-inspector-pending-approvals")
                            .help("Open the run detail to review pending approvals"),
                        ),
                );
            for approval in pending {
                let label = approval_display_label(detail, approval);
                let approve = approval.clone();
                let reject = approval.clone();
                let approve_run = run.clone();
                let reject_run = run.clone();
                let approve_key = format!("pipeline-inspector-approve-{}", approval.id);
                let reject_key = format!("pipeline-inspector-reject-{}", approval.id);
                block = block.child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(label.clone())
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate()
                                .help(label),
                        )
                        .child(
                            Button::new(ApprovalDecision::Approve.row_label())
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut State| {
                                    s.request_run_approval(
                                        &approve,
                                        ApprovalDecision::Approve,
                                        &approve_run,
                                    );
                                })
                                .build(k)
                                .key(approve_key),
                        )
                        .child(
                            Button::new(ApprovalDecision::Reject.row_label())
                                .variant(ButtonVariant::Danger)
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut State| {
                                    s.request_run_approval(
                                        &reject,
                                        ApprovalDecision::Reject,
                                        &reject_run,
                                    );
                                })
                                .build(k)
                                .key(reject_key),
                        ),
                );
            }
            attention = attention.child(block);
        }
    }
    if has_attention {
        content = content.child(attention);
    }

    let mut primary_actions = row().w_full().gap(6.0).center_y().flex_wrap();
    let open_run = run.clone();
    primary_actions = primary_actions.child(
        Button::new("Open run details")
            .variant(ButtonVariant::Submit)
            .icon(&icons::CLOCK)
            .control_size(ControlSize::Small)
            .help("Open this run's full timeline and logs")
            .on_press(move |s: &mut State| s.select_run(&open_run))
            .build(k)
            .key("pipeline-open-run"),
    );
    let rerun = run.clone();
    primary_actions = primary_actions.child(
        Button::new("Run again")
            .variant(ButtonVariant::Outline)
            .icon(&icons::PLAY)
            .control_size(ControlSize::Small)
            .help("Open the trigger form prefilled from this run")
            .on_press(move |s: &mut State| s.rerun_run(&rerun))
            .build(k)
            .key("pipeline-inspector-rerun"),
    );
    if run.running() {
        let cancel_run = run.clone();
        primary_actions = primary_actions.child(
            Button::new("Cancel")
                .variant(ButtonVariant::Danger)
                .icon(&icons::STOP)
                .control_size(ControlSize::Small)
                .help("Cancel this running run")
                .on_press(move |s: &mut State| s.request_cancel(&cancel_run))
                .build(k)
                .key("pipeline-inspector-cancel"),
        );
    }
    let mut secondary_actions = row().w_full().gap(6.0).center_y().flex_wrap();
    let open_url = run.web_url.clone();
    secondary_actions = secondary_actions.child(
        IconButton::new(&icons::EXTERNAL)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label("Open in Azure DevOps")
            .help("Open this run in Azure DevOps in the default browser")
            .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                open_external(tx, &open_url);
            })
            .build(k)
            .key("pipeline-inspector-open-ado"),
    );
    if let Some((pr_id, _)) = s.pipeline_run_pr_target(run) {
        let pr_run = run.clone();
        secondary_actions = secondary_actions.child(
            Button::new(format!("Pull request #{pr_id}"))
                .variant(ButtonVariant::GhostMuted)
                .icon(&icons::PULL_REQUEST)
                .control_size(ControlSize::Small)
                .help(format!("Open pull request #{pr_id} in DevBridge"))
                .on_press(move |s: &mut State| {
                    s.open_pipeline_run_pr(&pr_run);
                })
                .build(k)
                .key("pipeline-inspector-open-pr"),
        );
    }
    content = content.child(
        col()
            .w_full()
            .gap(6.0)
            .key("pipeline-inspector-actions")
            .child(primary_actions)
            .child(secondary_actions),
    );

    if preview_loading {
        content = content.child(inspector_loading_skeleton(k));
    } else {
        if let Some(detail) = detail {
            let stages: Vec<&TimelineRecord> = detail
                .records
                .iter()
                .filter(|record| record.is_defined_stage())
                .collect();
            if !stages.is_empty() {
                let mut stage_row = row().w_full().gap(8.0).center_y().flex_wrap();
                for stage in stages {
                    let (label, tone) = timeline_status(stage);
                    let fg = tone_fg(k, tone);
                    let stage_icon = match tone {
                        Tone::Danger => &icons::ERROR,
                        Tone::Success => &icons::CHECK,
                        Tone::Info => &icons::CLOCK,
                        _ => &icons::STOP,
                    };
                    stage_row = stage_row.child(
                        row()
                            .h(22.0)
                            .gap(4.0)
                            .center_y()
                            .child(icon(stage_icon, 10.0).color(fg))
                            .child(
                                text(stage.name.clone())
                                    .font(k.ty.small)
                                    .color(k.c.text_base),
                            )
                            .child(text(label).font(k.ty.small_medium).color(fg)),
                    );
                }
                content = content.child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .key("pipeline-inspector-stages")
                        .child(section_label(k, "Stages"))
                        .child(stage_row),
                );
            }
        }
        let details_open = s.pipeline_inspector_details_open;
        let parameters_open = s.pipeline_inspector_parameters_open;
        let mut disclosures = col()
            .w_full()
            .gap(0.0)
            .key("pipeline-inspector-disclosures");
        disclosures = disclosures.child(
            disclosure_header(
                k,
                "pipeline-inspector-run-details-toggle",
                "Run details",
                details_open,
                "Hide Run details",
                "Show Run details",
                row().gap(6.0).center_y().child(
                    text("Run details")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                ),
                |s: &mut State| s.toggle_pipeline_inspector_details(),
            )
            .h(34.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted),
        );
        if details_open {
            disclosures = disclosures.child(
                col()
                    .w_full()
                    .key("pipeline-inspector-facts")
                    .gap(8.0)
                    .pt(2.0)
                    .pb(10.0)
                    .child(
                        row()
                            .w_full()
                            .gap(10.0)
                            .child(detail_meta(
                                k,
                                "Requested by",
                                Some(run.requested_by.clone()),
                            ))
                            .child(detail_meta(k, "Duration", Some(run.duration()))),
                    )
                    .child(
                        row()
                            .w_full()
                            .gap(10.0)
                            .child(detail_meta(k, "Queued", Some(queued)))
                            .child(detail_meta(k, "Run ID", Some(run.id.to_string()))),
                    ),
            );
        }
        if !parameters.is_empty() {
            disclosures = disclosures.child(
                disclosure_header(
                    k,
                    "pipeline-inspector-parameters-toggle",
                    "Parameters",
                    parameters_open,
                    "Hide Parameters",
                    "Show Parameters",
                    row().gap(6.0).center_y().child(
                        text("Parameters")
                            .font(k.ty.small_medium)
                            .color(k.c.text_muted),
                    ),
                    |s: &mut State| s.toggle_pipeline_inspector_parameters(),
                )
                .h(34.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted),
            );
            if parameters_open {
                disclosures =
                    disclosures.child(col().w_full().pt(2.0).pb(10.0).child(run_parameters_block(
                        k,
                        parameters,
                        "pipeline-inspector-parameters",
                        "pipeline-inspector-parameter",
                        s.show_system_run_parameters,
                        false,
                    )));
            }
        }
        content = content.child(disclosures);
    }

    root = root.child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .key("pipeline-inspector-body")
            .scroll(ScrollSpec::default())
            .child(content.px(14.0).pb(12.0))
            .scroll_bar(k),
    );

    if let Some(pipeline) = pipeline {
        let favourite = s.is_favorite(
            "pipeline",
            &pipeline.org_url,
            &pipeline.project,
            &pipeline.id.to_string(),
        );
        let run_pipeline = pipeline.clone();
        let view_pipeline = pipeline.clone();
        let mut footer = row()
            .w_full()
            .px(14.0)
            .py(8.0)
            .gap(6.0)
            .center_y()
            .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted)
            .key("pipeline-inspector-pipeline")
            .child(icon_el(
                &icons::PIPELINE,
                12.0,
                if pipeline.disabled || pipeline.paused {
                    k.c.icon_faint
                } else {
                    k.c.icon_muted
                },
            ))
            .child(
                text(pipeline.name.clone())
                    .font(k.ty.small_medium)
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .help(pipeline.name.clone()),
            );
        if pipeline.paused {
            footer = footer.child(text("Paused").font(k.ty.small).color(k.c.text_faint));
        } else if pipeline.disabled {
            footer = footer.child(text("Disabled").font(k.ty.small).color(k.c.text_faint));
        }
        footer = footer.child(pipeline_pin_button(
            k,
            &pipeline,
            favourite,
            "pipeline-inspector-pin",
        ));
        footer = footer.child(
            Button::new("Run pipeline")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(!s.ready() || pipeline.disabled || pipeline.paused)
                .on_press(move |s: &mut State| s.begin_trigger(&run_pipeline))
                .build(k)
                .key("pipeline-run"),
        );
        footer = footer.child(
            Button::new("Pipeline details")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Open this pipeline's definition and recent runs")
                .on_press(move |s: &mut State| s.select_pipeline(&view_pipeline))
                .build(k)
                .key("pipeline-inspector-view-pipeline"),
        );
        root = root.child(footer);
    }
    root
}

/// The parameters recorded on a run, as a labelled key/value list shared by the inspector and
/// the full run detail. Empty runs still show a quiet "No runtime parameters" line in detail;
/// callers can omit the block where space is tight.
pub(super) fn run_parameters_block(
    k: &Kit,
    parameters: &[RunParameter],
    container_key: &str,
    row_prefix: &str,
    show_system: bool,
    show_heading: bool,
) -> El {
    let system_count = parameters
        .iter()
        .filter(|parameter| parameter.is_system())
        .count();
    let visible: Vec<&RunParameter> = parameters
        .iter()
        .filter(|parameter| show_system || !parameter.is_system())
        .collect();
    let mut block = col().w_full().gap(4.0).key(container_key);
    if show_heading || system_count > 0 {
        let mut header = row().w_full().gap(6.0).center_y();
        if show_heading {
            header = header.child(section_label(k, "Parameters"));
        }
        header = header.child(el().grow(1.0));
        if system_count > 0 {
            header = header.child(
                Button::new(if show_system {
                    format!("Hide system ({system_count})")
                } else {
                    format!("Show system ({system_count})")
                })
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State| s.toggle_system_run_parameters())
                .build(k)
                .key(format!("{container_key}-system-toggle"))
                .help(if show_system {
                    "Hide Azure DevOps system parameters from run parameter lists"
                } else {
                    "Include Azure DevOps system parameters in run parameter lists"
                }),
            );
        }
        block = block.child(header);
    }
    if parameters.is_empty() {
        return block.child(
            text("No runtime parameters")
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    if visible.is_empty() {
        return block.child(
            text("No user parameters. System parameters are hidden.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key(format!("{row_prefix}-system-hidden")),
        );
    }
    let mut list = col()
        .w_full()
        .gap(4.0)
        .padding(8.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01);
    for (index, parameter) in visible.iter().enumerate() {
        let value = if parameter.value.is_empty() {
            "—".to_string()
        } else {
            parameter.value.clone()
        };
        let mut name = text(parameter.name.clone())
            .font(k.ty.mono)
            .color(k.c.text_muted)
            .max_w(140.0)
            .truncate()
            .help(parameter.name.clone());
        if parameter.is_system() {
            name = name.color(k.c.text_faint);
        }
        list = list.child(
            row()
                .w_full()
                .gap(6.0)
                .items_start()
                .key(format!("{row_prefix}-{index}"))
                .child(name)
                .child(text("=").font(k.ty.mono).color(k.c.text_faint))
                .child(
                    text(value.clone())
                        .font(k.ty.small)
                        .color(k.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap_anywhere()
                        .help(value),
                ),
        );
    }
    block.child(list)
}

fn detail_meta(k: &Kit, label: &str, value: Option<String>) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(1.0)
        .child(section_label(k, label))
        .child(
            text(value.unwrap_or_else(|| "—".into()))
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .truncate(),
        )
}

pub(super) fn timeline_status(record: &TimelineRecord) -> (&'static str, Tone) {
    let result = record.result.to_ascii_lowercase();
    let state = record.state.to_ascii_lowercase();
    if matches!(result.as_str(), "failed" | "partiallysucceeded") {
        ("Failed", Tone::Danger)
    } else if matches!(result.as_str(), "succeeded" | "succeededwithissues") {
        ("Succeeded", Tone::Success)
    } else if matches!(result.as_str(), "abandoned" | "skipped" | "canceled") {
        ("Skipped", Tone::Muted)
    } else if matches!(
        state.as_str(),
        "inprogress" | "queued" | "notstarted" | "postponed"
    ) {
        if state == "queued" || state == "notstarted" {
            ("Queued", Tone::Info)
        } else {
            ("Running", Tone::Info)
        }
    } else if result.is_empty() || result == "none" {
        ("Pending", Tone::Muted)
    } else {
        ("Completed", Tone::Muted)
    }
}

// ---------------------------------------------------------------------------------------------
// Explicit pipeline definition surface

fn definition_surface(s: &State, k: &Kit, pipelines: &[&Pipeline], runs: &[&PipelineRun]) -> El {
    let mut content = col().w_full().gap(10.0);
    match selected_row(s, pipelines, runs) {
        Some(data) => {
            content = content.child(definition_pane(s, k, &data, true));
        }
        None => {
            content = content.child(
                padded_card(k).key("pipeline-detail").child(
                    text("This pipeline definition is no longer available.")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                ),
            );
        }
    }
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .key("screen-pipeline-definition")
        .child(content)
        .scroll_bar(k)
}

fn definition_pane(s: &State, k: &Kit, data: &PipelineRow<'_>, _compact: bool) -> El {
    let pipeline = data.pipeline;
    let selected_run = s
        .selected_pipeline_run
        .as_deref()
        .and_then(|key| data.runs.iter().copied().find(|run| run.key() == key));
    let open_run = selected_run.or(data.latest);

    let header = col()
        .grow(1.0)
        .min_w(200.0)
        .gap(2.0)
        .key("pipeline-detail-header")
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .wrap()
                .child(
                    text(pipeline.name.clone())
                        .key("pipeline-detail-title")
                        .font(subpage(k))
                        .color(k.c.text_base)
                        .truncate()
                        .help(pipeline.name.clone()),
                )
                .child(if let Some(run) = data.latest {
                    run_status_marker(k, run)
                } else {
                    text("No runs").font(k.ty.small).color(k.c.text_muted)
                })
                .child(if pipeline.paused {
                    badge(k, "Paused", Tone::Warning)
                } else if pipeline.disabled {
                    badge(k, "Disabled", Tone::Muted)
                } else {
                    el()
                }),
        )
        .child(
            text(format!(
                "{} / {} / {}",
                pipeline.org_name,
                pipeline.project,
                folder_label(&pipeline.folder)
            ))
            .key("pipeline-detail-context")
            .font(k.ty.small)
            .color(k.c.text_faint)
            .truncate(),
        );

    let pipeline_for_run = pipeline.clone();
    let open_url = pipeline.web_url.clone();
    let favourite = s.is_favorite(
        "pipeline",
        &pipeline.org_url,
        &pipeline.project,
        &pipeline.id.to_string(),
    );
    let actions = row()
        .gap(6.0)
        .center_y()
        .wrap()
        .key("pipeline-detail-actions")
        .child(
            Button::new("Run pipeline")
                .variant(ButtonVariant::Submit)
                .icon(&icons::PLAY)
                .disabled(!s.ready() || pipeline.disabled || pipeline.paused)
                .on_press(move |s: &mut State| s.begin_trigger(&pipeline_for_run))
                .build(k)
                .key("pipeline-run"),
        )
        .child(
            Button::new("Open run details")
                .variant(ButtonVariant::Outline)
                .icon(&icons::CLOCK)
                .disabled(open_run.is_none())
                .help("Open the selected or latest run's timeline and logs")
                .on_press({
                    let run = open_run.cloned();
                    move |s: &mut State| {
                        if let Some(run) = &run {
                            s.select_run(run);
                        }
                    }
                })
                .build(k)
                .key("pipeline-open-run"),
        )
        .child({
            let menu_pipeline = pipeline.clone();
            let first_menu_key = if pipeline.paused {
                "pipeline-detail-resume"
            } else {
                "pipeline-detail-toggle"
            }
            .to_string();
            let menu_open = s
                .pipeline_detail_menu
                .as_ref()
                .is_some_and(|menu| menu.key() == pipeline.key());
            super::overlays::pipeline_detail_trigger(
                k,
                menu_open,
                IconButton::new(&icons::MORE)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .expanded(menu_open)
                    .help("Disable, enable, pause or resume this pipeline")
                    .label("Pipeline actions")
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        s.open_pipeline_detail_menu(&menu_pipeline);
                        tx.focus_when_shown(&first_menu_key, true);
                    })
                    .build(k)
                    .key("pipeline-detail-more"),
            )
        })
        .child(
            IconButton::new(&icons::EXTERNAL)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Open in Azure DevOps")
                .help("Open this pipeline in Azure DevOps")
                .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                    let _ = tx.open_url(&open_url);
                })
                .build(k)
                .key("pipeline-detail-open"),
        )
        .child(pipeline_pin_button(
            k,
            pipeline,
            favourite,
            "pipeline-detail-favourite",
        ));

    let repository = open_run
        .map(|run| run.repo.clone())
        .or_else(|| data.latest.map(|run| run.repo.clone()));
    let meta = row()
        .w_full()
        .gap(10.0)
        .wrap()
        .child(detail_meta(k, "Project", Some(pipeline.project.clone())))
        .child(detail_meta(
            k,
            "Folder",
            Some(folder_label(&pipeline.folder)),
        ))
        .child(detail_meta(k, "Repository", repository));

    let card_el = padded_card(k)
        .key("pipeline-detail")
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .flex_wrap()
                .child(header)
                .child(actions),
        )
        .child(meta);

    let mut runs_header = row().w_full().center_y().gap(6.0).pt(4.0);
    runs_header = runs_header.child(card_title(k, "Recent runs").grow(1.0));
    if data.active > 0 {
        runs_header = runs_header.child(badge(k, format!("{} running", data.active), Tone::Info));
    }
    let failed = data.runs.iter().filter(|run| run.failed()).count();
    if failed > 0 {
        runs_header = runs_header.child(badge(k, format!("{failed} failed"), Tone::Danger));
    }

    let mut run_list =
        focus_list(col().w_full().gap(1.0), "Recent runs").key("pipeline-recent-runs");
    run_list = run_list.child(runs_header);
    if data.runs.is_empty() {
        run_list = run_list.child(empty_note(
            k,
            &icons::PLAY,
            "No runs yet",
            "Queue this pipeline, or refresh to load its history.",
        ));
    } else {
        for run in data.runs.iter().take(5) {
            run_list = run_list.child(definition_run_row(s, k, run));
        }
    }
    card_el.child(run_list)
}

fn definition_run_row(s: &State, k: &Kit, run: &PipelineRun) -> El {
    let tone = run_tone(run);
    let selected = s.selected_pipeline_run.as_deref() == Some(run.key().as_str());
    let age = run
        .finish_time
        .as_deref()
        .map(relative_time)
        .unwrap_or_else(|| relative_time(&run.queue_time));
    let mut node = row()
        .w_full()
        .h(40.0)
        .px(8.0)
        .gap(7.0)
        .center_y()
        .radius(k.radius.sm);
    node = node
        .child(dot(k, tone, 5.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(0.0)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(
                            text(format!("#{}", run.build_number))
                                .font(k.ty.small_medium)
                                .color(k.c.text_muted),
                        )
                        .child(run_subject_el(
                            s,
                            k,
                            run,
                            format!("pipeline-definition-subject-{}", run.id),
                            k.ty.small_medium,
                            true,
                            false,
                        ))
                        .child(run_status_marker(k, run)),
                )
                .child(
                    text(format!("{} by {}", run.repo, run.requested_by))
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .truncate(),
                ),
        )
        .child(
            col()
                .gap(0.0)
                .items_end()
                .child(text(age).font(k.ty.small).color(k.c.text_faint))
                .child(text(run.duration()).font(k.ty.small).color(k.c.text_muted)),
        )
        .key(definition_run_key(run));
    let open_run = run.clone();
    k.interactive(node)
        .on_press(move |s: &mut State| s.select_run(&open_run))
        .focusable(true)
        .focus_selected(selected)
        .focus_fill(k.c.hover)
        .no_focus_ring()
        .help("Open this run's timeline and logs")
}

fn empty_note(k: &Kit, i: &'static Icon, title: &str, detail: &str) -> El {
    row()
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .center_y()
        .child(icon_tile(26.0, i, 13.0, k.c.icon_muted, k.c.layer_02))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(title)
                        .font(k.ty.small_medium)
                        .color(k.c.text_base)
                        .truncate(),
                )
                .child(
                    text(detail)
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate(),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipeline(name: &str, folder: &str, id: i64) -> Pipeline {
        Pipeline {
            name: name.into(),
            folder: folder.into(),
            id,
            ..Pipeline::default()
        }
    }

    #[test]
    fn folder_tree_nests_paths_and_counts_each_subtree() {
        let pipelines = [
            pipeline("Root CI", "", 1),
            pipeline("Billing worker", "Services", 2),
            pipeline("Gateway API", "Services/API", 3),
            pipeline("Orders API", "\\Services\\API\\", 4),
            pipeline("Identity API", "Services/Identity", 5),
        ];
        let rows: Vec<PipelineRow<'_>> = pipelines
            .iter()
            .map(|pipeline| PipelineRow {
                pipeline,
                latest: None,
                runs: Vec::new(),
                active: 0,
                failed: false,
            })
            .collect();

        let root = folder_tree(&rows);
        assert_eq!(
            root.pipelines.len(),
            1,
            "root pipelines are their own group"
        );
        assert_eq!(root.count, 5);
        assert_eq!(
            root.children
                .iter()
                .map(|child| child.name.as_str())
                .collect::<Vec<_>>(),
            ["Services"]
        );

        let services = &root.children[0];
        assert_eq!(services.path, "Services");
        assert_eq!(services.count, 4, "counts include nested pipelines");
        assert_eq!(services.pipelines.len(), 1, "direct services pipeline");
        assert_eq!(
            services
                .children
                .iter()
                .map(|child| child.name.as_str())
                .collect::<Vec<_>>(),
            ["API", "Identity"]
        );

        let api = &services.children[0];
        assert_eq!(api.path, "Services/API");
        assert_eq!(api.count, 2);
        assert_eq!(api.pipelines.len(), 2);
    }

    #[test]
    fn folder_labels_normalize_both_separators_and_root() {
        assert_eq!(folder_label(""), "Root");
        assert_eq!(folder_label("\\"), "Root");
        assert_eq!(folder_label("\\Services\\API\\"), "Services / API");
        assert_eq!(folder_label("/Services/API/"), "Services / API");
    }

    #[test]
    fn run_list_is_recent_first_and_failed_filter_isolates_failed_runs() {
        let mut state = State::init();
        crate::fixtures::pipelines_overview(&mut state);

        let runs = visible_run_rows(&state);
        assert!(
            runs.windows(2)
                .all(|pair| pair[0].run.queue_time >= pair[1].run.queue_time),
            "the run list is newest first"
        );
        let failure_position = runs
            .iter()
            .position(|row| row.run.failed())
            .expect("failed fixture run");
        assert!(
            runs[..failure_position].iter().any(|row| !row.run.failed()),
            "a failed run is ordered by recency, not placed first"
        );

        state.pipeline_status = PipelineStatusFilter::Failed;
        let failed = visible_run_rows(&state);
        assert!(!failed.is_empty());
        assert!(failed.iter().all(|row| row.run.failed()));
    }

    #[test]
    fn run_list_scope_filters_by_project_and_folder() {
        let mut state = State::init();
        crate::fixtures::pipelines_overview(&mut state);
        let platform = state
            .projects
            .iter()
            .find(|project| project.name == "Platform")
            .expect("Platform")
            .key();

        state.select_pipeline_group(Some(platform.clone()), Some("Services".into()));
        let services = visible_run_rows(&state);
        assert!(!services.is_empty());
        assert!(services.iter().all(|row| {
            row.run.project == "Platform"
                && row.pipeline.is_some_and(|pipeline| {
                    let folder = normalize_pipeline_folder(&pipeline.folder);
                    folder == "Services" || folder.starts_with("Services/")
                })
        }));

        state.select_pipeline_group(Some(platform), Some(String::new()));
        let root = visible_run_rows(&state);
        assert!(!root.is_empty());
        assert!(root.iter().all(|row| {
            row.pipeline
                .is_some_and(|pipeline| normalize_pipeline_folder(&pipeline.folder).is_empty())
        }));
    }
}
