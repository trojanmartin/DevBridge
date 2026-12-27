//! Pipelines screen: the project/folder tree, a run-first middle list and the selected
//! pipeline definition. Run detail (timeline/logs) stays in `pipelines.rs`.

use std::collections::HashMap;

use rune::{Color, El, Icon, ScrollSpec, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, ScrollBar, TextInput,
};

use super::components::*;
use crate::icons;
use crate::model::{
    ApprovalDecision, Pipeline, PipelineApproval, PipelineRun, RunDetail, RunParameter,
    TestSummary, TimelineRecord, normalize_pipeline_folder, relative_time,
};
use crate::state::{PipelineStatusFilter, State, first_error_line};

fn section_label(k: &Kit, label: &str) -> El {
    text(label).font(section(k)).color(k.c.text_faint)
}

fn loading_bar(k: &Kit, height: f32, grow: f32) -> El {
    el().h(height)
        .w(0.0)
        .grow(grow)
        .radius(k.radius.sm)
        .fill(k.c.layer_02)
}

fn loading_line(k: &Kit, height: f32, grow: f32) -> El {
    row()
        .w_full()
        .child(loading_bar(k, height, grow))
        .child(el().w(0.0).grow(100.0 - grow))
}

fn run_list_loading(s: &State, k: &Kit) -> El {
    let mut rows = col()
        .w_full()
        .key("pipeline-runs-empty")
        .label("Loading runs…")
        .help("Fetching cached runs for the selected projects.");
    for name_grow in [42.0, 56.0, 34.0, 48.0] {
        rows = rows.child(
            row()
                .w_full()
                .min_h(58.0)
                .py(7.0)
                .px(10.0)
                .gap(8.0)
                .center_y()
                .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_base)
                .child(
                    el().w(12.0)
                        .center()
                        .child(el().size(8.0, 8.0).radius(4.0).fill(k.c.layer_02)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(6.0)
                        .child(loading_line(k, 10.0, name_grow))
                        .child(loading_line(k, 8.0, name_grow * 0.66)),
                )
                .child(
                    col()
                        .w(84.0)
                        .gap(5.0)
                        .items_end()
                        .child(el().h(8.0).w(34.0).radius(k.radius.sm).fill(k.c.layer_02))
                        .child(el().h(8.0).w(26.0).radius(k.radius.sm).fill(k.c.layer_02)),
                )
                .child(el().size(24.0, 24.0).radius(k.radius.sm).fill(k.c.layer_02)),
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

fn run_matches_status(s: &State, row: &RunRow<'_>) -> bool {
    let run = row.run;
    if s.pipeline_problems_only {
        return run.failed() || run.running();
    }
    match s.pipeline_status {
        PipelineStatusFilter::All => true,
        PipelineStatusFilter::Failed => run.failed(),
        PipelineStatusFilter::Running => run.running(),
        PipelineStatusFilter::Succeeded => run.succeeded(),
        PipelineStatusFilter::Disabled => row.pipeline.is_some_and(|pipeline| pipeline.disabled),
    }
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

fn text_filtering(s: &State) -> bool {
    !s.search.text.trim().is_empty() || !s.pipeline_filter.text.trim().is_empty()
}

fn project_group_key(org_url: &str, project: &str) -> String {
    format!("{org_url}|{project}")
}

fn run_folder_path(row: &RunRow<'_>) -> String {
    row.pipeline
        .map(|pipeline| normalize_pipeline_folder(&pipeline.folder))
        .unwrap_or_default()
}

/// Whether a run is inside a collapsed project or ancestor folder. Text filters force every
/// matching group open so a search hit never stays hidden behind a persisted collapse.
fn run_inside_collapsed_group(s: &State, row: &RunRow<'_>, filtering: bool) -> bool {
    if filtering {
        return false;
    }
    let project = project_group_key(&row.run.org_url, &row.run.project);
    if s.is_pipeline_project_collapsed(&project) {
        return true;
    }
    let mut path = String::new();
    for segment in run_folder_path(row)
        .split('/')
        .filter(|segment| !segment.is_empty())
    {
        if !path.is_empty() {
            path.push('/');
        }
        path.push_str(segment);
        if s.is_pipeline_folder_collapsed(&folder_collapse_key(&project, &path)) {
            return true;
        }
    }
    false
}

fn visible_run_rows(s: &State) -> Vec<RunRow<'_>> {
    let pipelines = s.all_pipelines();
    let runs = s.all_runs();
    let filtering = text_filtering(s);
    run_rows(s, &pipelines, &runs)
        .into_iter()
        .filter(|row| run_matches_status(s, row) && !run_inside_collapsed_group(s, row, filtering))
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

pub(super) fn overview(s: &State, k: &Kit, _compact: bool) -> El {
    let pipelines = s.all_pipelines();
    let runs = s.all_runs();
    if s.pipeline_detail_open && s.selected_pipeline.is_some() {
        return definition_surface(s, k, &pipelines, &runs);
    }
    let scoped = run_rows(s, &pipelines, &runs);
    let filtering = text_filtering(s);

    let mut page = col()
        .key("screen-pipelines")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(10.0);
    page = page.child(toolbar(s, k, &scoped));

    if let Some(error) = &s.sync.error {
        page = page.child(offline_banner(k, error, |s: &mut State| s.refresh_all()));
    }

    page.child(
        run_list_panel(s, k, &pipelines, &runs, filtering)
            .w_full()
            .grow(1.0)
            .min_h(0.0),
    )
}

fn toolbar(s: &State, k: &Kit, scoped: &[RunRow<'_>]) -> El {
    let mut bar = row().w_full().gap(8.0).center_y().wrap();
    bar = bar.child(
        TextInput::new(&s.pipeline_filter)
            .label("Filter runs or pipelines")
            .placeholder("Filter runs or pipelines…")
            .width(Some(220.0))
            .height(30.0)
            .leading_icon(&icons::SEARCH)
            .clear_button()
            .on_edit(|s: &mut State| &mut s.pipeline_filter)
            .build(k)
            .key("pipeline-filter"),
    );

    let mut segments = segmented_compact(k).key("pipeline-status-filter");
    for status in [
        PipelineStatusFilter::All,
        PipelineStatusFilter::Failed,
        PipelineStatusFilter::Running,
        PipelineStatusFilter::Succeeded,
    ] {
        let count = status_count(scoped, status);
        let label = format!("{} {count}", status.label());
        let selected = s.pipeline_status == status && !s.pipeline_problems_only;
        segments = segments.child(
            segment_button(
                k,
                label,
                selected,
                format!("pipeline-status-{}", status.slug()),
                move |s: &mut State| {
                    s.set_pipeline_status_filter(status);
                },
            )
            .help(match status {
                PipelineStatusFilter::All => "Show every run in this scope".to_string(),
                _ => format!("Show {} runs", status.label().to_ascii_lowercase()),
            }),
        );
    }
    bar = bar.child(segments);

    let extra = extra_filter_count(s);
    let filter_label = if extra > 0 {
        format!("Filters ({extra})")
    } else {
        "Filters".to_string()
    };
    let filters_open = s.pipeline_filters_open;
    bar = bar.child(
        Button::new(filter_label)
            .variant(if extra > 0 || filters_open {
                ButtonVariant::Outline
            } else {
                ButtonVariant::GhostMuted
            })
            .control_size(ControlSize::Small)
            .icon(&icons::DIFF)
            .help("Disabled, Only problems, My pipelines and Has recent run")
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                if s.pipeline_filters_open {
                    s.close_pipeline_filters();
                } else {
                    s.open_pipeline_filters();
                    tx.focus_when_shown("pipeline-only-problems", true);
                }
            })
            .build(k)
            .key("pipeline-filters-toggle"),
    );
    if s.pipeline_filter_active() {
        bar = bar.child(
            text_action(k, "Reset", k.c.text_accent, |s: &mut State| {
                s.clear_pipeline_filters()
            })
            .key("pipeline-filters-clear")
            .help("Clear every pipeline filter"),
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
    usize::from(s.pipeline_status == PipelineStatusFilter::Disabled && !s.pipeline_problems_only)
        + usize::from(s.pipeline_problems_only)
        + usize::from(s.pipeline_mine_only)
        + usize::from(s.pipeline_recent_only)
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
    if s.pipeline_status == PipelineStatusFilter::Disabled && !s.pipeline_problems_only {
        chips.push(
            chip(k, "Disabled", true, |s: &mut State| {
                s.set_pipeline_status_filter(PipelineStatusFilter::All)
            })
            .key("pipeline-filter-chip-disabled")
            .help("Clear Disabled"),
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
        .filter(|row| match status {
            PipelineStatusFilter::All => true,
            PipelineStatusFilter::Failed => row.run.failed(),
            PipelineStatusFilter::Running => row.run.running(),
            PipelineStatusFilter::Succeeded => row.run.succeeded(),
            PipelineStatusFilter::Disabled => {
                row.pipeline.is_some_and(|pipeline| pipeline.disabled)
            }
        })
        .count()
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
    if !s.pipeline_filter.text.trim().is_empty() {
        Some(
            Button::new("Clear run filter")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut State| s.pipeline_filter = rune::TextEdit::default())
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
    } else if !s.search.text.trim().is_empty() {
        Some(
            Button::new("Clear page filter")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut State| s.search = rune::TextEdit::default())
                .build(k)
                .key("pipeline-clear-page-filter"),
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
        runs: pipeline_runs,
    })
}

// ---------------------------------------------------------------------------------------------
// Run summaries shared by rows and inline details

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

// ---------------------------------------------------------------------------------------------
// Grouped runs: projects, folder hierarchy, pinned pipelines and no-run definitions

/// Order tones from calm to needing attention so a parent folder can show its worst child.
fn worse(current: Tone, next: Tone) -> Tone {
    let rank = |tone: Tone| match tone {
        Tone::Danger => 0,
        Tone::Warning => 1,
        Tone::Info => 2,
        Tone::Success => 3,
        Tone::Accent => 4,
        Tone::Muted => 5,
    };
    if rank(next) < rank(current) {
        next
    } else {
        current
    }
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

fn group_summary(runs: usize, pipelines: usize, failed: usize, running: usize) -> String {
    let mut summary = if runs > 0 {
        format!("{runs} run{}", if runs == 1 { "" } else { "s" })
    } else {
        format!(
            "{pipelines} pipeline{}",
            if pipelines == 1 { "" } else { "s" }
        )
    };
    if failed > 0 {
        summary.push_str(&format!(", {failed} failed"));
    } else if running > 0 {
        summary.push_str(&format!(", {running} running"));
    }
    summary
}

/// One folder node in the grouped run list. `runs` and `pipelines` index the owning project's
/// visible run rows and no-run pipeline definitions.
struct GroupFolder {
    name: String,
    path: String,
    runs: Vec<usize>,
    pipelines: Vec<usize>,
    children: Vec<GroupFolder>,
    run_count: usize,
    pipeline_count: usize,
    failed: usize,
    running: usize,
    worst: Tone,
}

impl GroupFolder {
    fn new(name: &str, path: &str) -> Self {
        GroupFolder {
            name: name.into(),
            path: path.into(),
            runs: Vec::new(),
            pipelines: Vec::new(),
            children: Vec::new(),
            run_count: 0,
            pipeline_count: 0,
            failed: 0,
            running: 0,
            worst: Tone::Muted,
        }
    }

    fn child(&mut self, name: &str, path: &str) -> &mut GroupFolder {
        let index = match self.children.iter().position(|child| child.name == name) {
            Some(index) => index,
            None => {
                self.children.push(GroupFolder::new(name, path));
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

fn group_folder(rows: &[RunRow<'_>], pipelines: &[&Pipeline]) -> GroupFolder {
    let mut root = GroupFolder::new("Root", "");
    for (index, row) in rows.iter().enumerate() {
        let path = run_folder_path(row);
        let failed = row.run.failed();
        let running = row.run.running();
        let tone = run_tone(row.run);
        root.run_count += 1;
        root.failed += usize::from(failed);
        root.running += usize::from(running);
        root.worst = worse(root.worst, tone);
        let mut node = &mut root;
        let mut current = String::new();
        for segment in path.split('/').filter(|segment| !segment.is_empty()) {
            if !current.is_empty() {
                current.push('/');
            }
            current.push_str(segment);
            node = node.child(segment, &current);
            node.run_count += 1;
            node.failed += usize::from(failed);
            node.running += usize::from(running);
            node.worst = worse(node.worst, tone);
        }
        node.runs.push(index);
    }
    for (index, pipeline) in pipelines.iter().enumerate() {
        let path = normalize_pipeline_folder(&pipeline.folder);
        root.pipeline_count += 1;
        let mut node = &mut root;
        let mut current = String::new();
        for segment in path.split('/').filter(|segment| !segment.is_empty()) {
            if !current.is_empty() {
                current.push('/');
            }
            current.push_str(segment);
            node = node.child(segment, &current);
            node.pipeline_count += 1;
        }
        node.pipelines.push(index);
    }
    root.sort_by_name();
    root
}

struct ProjectGroup<'a> {
    key: String,
    name: String,
    org_name: String,
    rows: Vec<RunRow<'a>>,
    pipelines: Vec<&'a Pipeline>,
    folder: GroupFolder,
}

fn ensure_project_group<'a>(
    groups: &mut Vec<ProjectGroup<'a>>,
    key: String,
    name: String,
    org_name: String,
) -> usize {
    if let Some(index) = groups.iter().position(|group| group.key == key) {
        return index;
    }
    groups.push(ProjectGroup {
        key,
        name,
        org_name,
        rows: Vec::new(),
        pipelines: Vec::new(),
        folder: GroupFolder::new("Root", ""),
    });
    groups.len() - 1
}

fn grouped_projects<'a>(
    s: &State,
    pipelines: &[&'a Pipeline],
    runs: &[&'a PipelineRun],
) -> Vec<ProjectGroup<'a>> {
    let rows: Vec<RunRow<'a>> = run_rows(s, pipelines, runs)
        .into_iter()
        .filter(|row| run_matches_status(s, row))
        .collect();
    let no_run: Vec<&'a Pipeline> = pipelines
        .iter()
        .copied()
        .filter(|pipeline| {
            s.pipeline_runs(pipeline).is_empty()
                && s.pipeline_matches_query(pipeline)
                && s.pipeline_matches_scope_filters(pipeline)
                && s.pipeline_matches_status_filter(pipeline)
        })
        .collect();

    let mut groups: Vec<ProjectGroup<'a>> = Vec::new();
    for project in s.sidebar_projects() {
        let key = project.key();
        let has_runs = rows
            .iter()
            .any(|row| row.run.org_url == project.org_url && row.run.project == project.name);
        let has_pipelines = no_run.iter().any(|pipeline| {
            pipeline.org_url == project.org_url && pipeline.project == project.name
        });
        if has_runs || has_pipelines {
            ensure_project_group(
                &mut groups,
                key,
                project.name.clone(),
                project.org_name.clone(),
            );
        }
    }
    for row in &rows {
        let key = project_group_key(&row.run.org_url, &row.run.project);
        ensure_project_group(
            &mut groups,
            key,
            row.run.project.clone(),
            row.run.org_name.clone(),
        );
    }
    for pipeline in &no_run {
        let key = project_group_key(&pipeline.org_url, &pipeline.project);
        ensure_project_group(
            &mut groups,
            key,
            pipeline.project.clone(),
            pipeline.org_name.clone(),
        );
    }
    for row in rows {
        let key = project_group_key(&row.run.org_url, &row.run.project);
        if let Some(group) = groups.iter_mut().find(|group| group.key == key) {
            group.rows.push(row);
        }
    }
    for pipeline in no_run {
        let key = project_group_key(&pipeline.org_url, &pipeline.project);
        if let Some(group) = groups.iter_mut().find(|group| group.key == key) {
            group.pipelines.push(pipeline);
        }
    }
    groups.retain(|group| !group.rows.is_empty() || !group.pipelines.is_empty());
    for group in &mut groups {
        group.folder = group_folder(&group.rows, &group.pipelines);
    }
    groups
}

fn all_projects_row(s: &State, k: &Kit) -> El {
    let selected = s.pipeline_project.is_none() && s.pipeline_folder.is_none();
    k.interactive(
        row()
            .w_full()
            .h(30.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(k.radius.sm)
            .fill(if selected {
                selection_fill(k)
            } else {
                Color::TRANSPARENT
            })
            .child(icon(&icons::PIPELINE, 12.0).color(k.c.icon_faint))
            .child(
                text("All projects")
                    .font(k.ty.small_medium)
                    .color(if selected {
                        k.c.text_base
                    } else {
                        k.c.text_muted
                    })
                    .grow(1.0)
                    .truncate(),
            ),
    )
    .on_press(|s: &mut State| s.select_pipeline_group(None, None))
    .key("pipeline-tree-all")
    .focusable(true)
    .focus_selected(selected)
    .focus_fill(k.c.hover)
    .no_focus_ring()
    .help("Show runs from every project")
}

fn project_group_header(k: &Kit, group: &ProjectGroup<'_>, collapsed: bool, selected: bool) -> El {
    let project_key = group.key.clone();
    let toggle_key = project_key.clone();
    let summary = group_summary(
        group.folder.run_count,
        group.folder.pipeline_count,
        group.folder.failed,
        group.folder.running,
    );
    let summary_help = summary.clone();
    k.interactive(
        row()
            .w_full()
            .h(38.0)
            .pl(6.0)
            .pr(8.0)
            .gap(5.0)
            .center_y()
            .fill(if selected {
                selection_fill(k)
            } else {
                k.c.layer_02
            })
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
            .sticky_top(0.0)
            .child(
                icon_action(
                    k,
                    if collapsed {
                        &icons::CHEVRON_RIGHT
                    } else {
                        &icons::CHEVRON_DOWN
                    },
                    12.0,
                    k.c.icon_faint,
                    if collapsed {
                        "Expand this project"
                    } else {
                        "Collapse this project"
                    },
                    move |s: &mut State| s.toggle_pipeline_project(&toggle_key),
                )
                .key(format!("pipeline-project-toggle-{project_key}")),
            )
            .child(dot(k, group.folder.worst, 6.0))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(0.0)
                    .child(
                        text(group.name.clone())
                            .font(k.ty.small_medium)
                            .color(k.c.text_base)
                            .truncate()
                            .help(format!("{} / {}", group.org_name, group.name)),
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
        let project_key = project_key.clone();
        move |s: &mut State| s.select_pipeline_group(Some(project_key.clone()), None)
    })
    .key(format!("pipeline-tree-project-{project_key}"))
    .focusable(true)
    .focus_selected(selected)
    .focus_fill(k.c.hover)
    .no_focus_ring()
    .help("Show this project's runs")
}

fn folder_group_header(
    k: &Kit,
    node: &GroupFolder,
    depth: usize,
    collapsed: bool,
    selected: bool,
    collapse_key: &str,
    group_key: &str,
) -> El {
    let key = collapse_key.to_string();
    let project = group_key.to_string();
    let folder = node.path.clone();
    let toggle_key = collapse_key.to_string();
    let summary = group_summary(
        node.run_count,
        node.pipeline_count,
        node.failed,
        node.running,
    );
    let summary_help = summary.clone();
    k.interactive(
        row()
            .w_full()
            .h(34.0)
            .pl(4.0 + depth as f32 * 12.0)
            .pr(8.0)
            .gap(3.0)
            .center_y()
            .fill(if selected {
                selection_fill(k)
            } else {
                k.c.layer_01
            })
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
            .child(
                icon_action(
                    k,
                    if collapsed {
                        &icons::CHEVRON_RIGHT
                    } else {
                        &icons::CHEVRON_DOWN
                    },
                    11.0,
                    k.c.icon_faint,
                    if collapsed {
                        "Expand folder"
                    } else {
                        "Collapse folder"
                    },
                    move |s: &mut State| s.toggle_pipeline_folder(&toggle_key),
                )
                .key(format!("pipeline-tree-folder-toggle-{collapse_key}")),
            )
            .child(icon(&FOLDER_ICON, 11.0).color(k.c.icon_faint))
            .child(dot(k, node.worst, 5.0))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(0.0)
                    .child(
                        text(node.name.clone())
                            .font(k.ty.small_medium)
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
    .on_press(move |s: &mut State| {
        s.select_pipeline_group(Some(project.clone()), Some(folder.clone()))
    })
    .key(format!("pipeline-tree-folder-{key}"))
    .focusable(true)
    .focus_selected(selected)
    .focus_fill(k.c.hover)
    .no_focus_ring()
    .help(format!(
        "{}, {}{}{}",
        folder_label(&node.path),
        if node.run_count > 0 {
            format!(
                "{} run{}",
                node.run_count,
                if node.run_count == 1 { "" } else { "s" }
            )
        } else {
            format!(
                "{} pipeline{}",
                node.pipeline_count,
                if node.pipeline_count == 1 { "" } else { "s" }
            )
        },
        if node.failed > 0 {
            format!(", {} failed", node.failed)
        } else if node.running > 0 {
            format!(", {} running", node.running)
        } else {
            String::new()
        },
        ", click to filter"
    ))
}

fn no_run_pipeline_row(k: &Kit, pipeline: &Pipeline, depth: usize) -> El {
    let select = pipeline.clone();
    let disabled = pipeline.disabled;
    k.interactive(
        row()
            .w_full()
            .h(28.0)
            .pl(10.0 + depth as f32 * 10.0)
            .pr(8.0)
            .gap(6.0)
            .center_y()
            .hover(k.c.layer_02)
            .child(dot(k, Tone::Muted, 5.0))
            .child(
                text(pipeline.name.clone())
                    .font(k.ty.small)
                    .color(if disabled {
                        k.c.text_faint
                    } else {
                        k.c.text_muted
                    })
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .help(pipeline.name.clone()),
            )
            .child(text("No runs").font(k.ty.small).color(k.c.text_faint)),
    )
    .on_press(move |s: &mut State| s.select_pipeline(&select))
    .key(format!("pipeline-tree-pipeline-{}", pipeline.key()))
    .focusable(true)
    .focus_fill(k.c.hover)
    .no_focus_ring()
    .help("Open this pipeline's definition, actions and recent runs")
}

#[allow(clippy::too_many_arguments)]
fn group_folder_els<'a>(
    s: &State,
    k: &Kit,
    group: &ProjectGroup<'a>,
    node: &GroupFolder,
    depth: usize,
    is_root: bool,
    filtering: bool,
    mut out: El,
) -> El {
    if !is_root {
        let collapse_key = folder_collapse_key(&group.key, &node.path);
        let collapsed = !filtering && s.is_pipeline_folder_collapsed(&collapse_key);
        let selected = s.pipeline_project.as_deref() == Some(group.key.as_str())
            && s.pipeline_folder
                .as_deref()
                .is_some_and(|folder| normalize_pipeline_folder(folder) == node.path);
        out = out.child(folder_group_header(
            k,
            node,
            depth,
            collapsed,
            selected,
            &collapse_key,
            &group.key,
        ));
        if collapsed {
            return out;
        }
    }
    let entry_depth = if is_root { 0 } else { depth + 1 };
    for &index in &node.runs {
        if let Some(row) = group.rows.get(index) {
            out = out.child(run_list_row(s, k, row, entry_depth));
            if s.selected_pipeline_run.as_deref() == Some(row.run.key().as_str()) {
                out = out.child(run_inline_details(s, k, row));
            }
        }
    }
    for &index in &node.pipelines {
        if let Some(pipeline) = group.pipelines.get(index) {
            out = out.child(no_run_pipeline_row(k, pipeline, entry_depth));
        }
    }
    for child in &node.children {
        let child_depth = if is_root { 0 } else { depth + 1 };
        out = group_folder_els(s, k, group, child, child_depth, false, filtering, out);
    }
    out
}

fn grouped_body(s: &State, k: &Kit, groups: &[ProjectGroup<'_>], filtering: bool) -> El {
    let mut body = col().w_full().gap(0.0).child(all_projects_row(s, k));
    for group in groups {
        let collapsed = !filtering && s.is_pipeline_project_collapsed(&group.key);
        let selected = s.pipeline_project.as_deref() == Some(group.key.as_str())
            && s.pipeline_folder.is_none();
        body = body.child(project_group_header(k, group, collapsed, selected));
        if collapsed {
            continue;
        }
        body = group_folder_els(s, k, group, &group.folder, 0, true, filtering, body);
    }
    body
}

fn pinned_group(s: &State, k: &Kit, pipelines: &[&Pipeline]) -> Option<El> {
    let pinned = pinned_pipelines(s, pipelines);
    if pinned.is_empty() {
        return None;
    }
    let collapsed = s.pipeline_pinned_collapsed;
    let mut section = col().w_full().gap(0.0).key("pipeline-tree-pinned-section");
    section = section.child(
        k.interactive(
            row()
                .w_full()
                .h(30.0)
                .px(10.0)
                .gap(6.0)
                .center_y()
                .hover(k.c.layer_02)
                .child(
                    icon(
                        if collapsed {
                            &icons::CHEVRON_RIGHT
                        } else {
                            &icons::CHEVRON_DOWN
                        },
                        11.0,
                    )
                    .color(k.c.icon_faint),
                )
                .child(icon(&icons::STAR, 11.0).color(k.c.icon_muted))
                .child(
                    text("Pinned pipelines")
                        .font(k.ty.small_medium)
                        .color(k.c.text_faint)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        )
        .on_press(|s: &mut State| s.toggle_pipeline_pinned())
        .key("pipeline-pinned-toggle")
        .focusable(true)
        .focus_fill(k.c.hover)
        .no_focus_ring()
        .help(if collapsed {
            "Expand pinned pipelines"
        } else {
            "Collapse pinned pipelines"
        }),
    );
    if !collapsed {
        for pipeline in pinned {
            let latest = s.pipeline_latest_run(pipeline);
            let tone = latest.map(run_tone).unwrap_or(Tone::Muted);
            let select = pipeline.clone();
            let folder = folder_label(&pipeline.folder);
            section = section.child(
                k.interactive(
                    row()
                        .w_full()
                        .h(30.0)
                        .pl(18.0)
                        .pr(8.0)
                        .gap(6.0)
                        .center_y()
                        .hover(k.c.layer_02)
                        .child(dot(k, tone, 6.0))
                        .child(
                            text(pipeline.name.clone())
                                .font(k.ty.small_medium)
                                .color(k.c.text_muted)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .child(
                            text(pipeline.project.clone())
                                .font(k.ty.small)
                                .color(k.c.text_faint),
                        ),
                )
                .on_press(move |s: &mut State| s.select_pipeline(&select))
                .key(format!("pipeline-tree-pinned-{}", pipeline.id))
                .focusable(true)
                .focus_fill(k.c.hover)
                .no_focus_ring()
                .help(format!(
                    "Pinned pipeline in {} / {} — open its definition and actions",
                    pipeline.project, folder
                )),
            );
        }
    }
    Some(section.border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted))
}

// ---------------------------------------------------------------------------------------------
// Main grouped run list and inline run details

fn run_list_panel(
    s: &State,
    k: &Kit,
    pipelines: &[&Pipeline],
    runs: &[&PipelineRun],
    filtering: bool,
) -> El {
    let mut list = card(k)
        .role("list")
        .label("Pipeline runs")
        .directional_focus()
        .key("pipeline-runs")
        .h_full()
        .min_h(0.0)
        .on_key_preview(|s: &mut State, ev: &rune::KeyEvent, tx: &mut rune::Tx| {
            if ev.mods != rune::Mods::default()
                || s.screen != crate::state::Screen::Pipelines
                || s.run_view.is_some()
                || s.pipeline_detail_open
            {
                return false;
            }
            let focused = tx.focused().map(str::to_owned);
            let current = focused.as_deref().and_then(|key| {
                if key.starts_with("pipeline-run-") && key.matches('|').count() >= 2 {
                    Some(key.to_string())
                } else if key == "pipeline-open-run"
                    || key == "pipeline-run"
                    || key.starts_with("pipeline-run-")
                {
                    selected_run_row_key(s)
                } else {
                    None
                }
            });
            let delta = match &ev.key {
                rune::Key::Down => Some(1isize),
                rune::Key::Up => Some(-1isize),
                rune::Key::Text(text) if text.eq_ignore_ascii_case("j") => Some(1isize),
                rune::Key::Text(text) if text.eq_ignore_ascii_case("k") => Some(-1isize),
                _ => None,
            };
            let Some(delta) = delta else {
                return false;
            };
            let Some(current) = current else {
                return false;
            };
            if let Some(next) = adjacent_run_row_key(s, &current, delta) {
                tx.focus(&next, false);
                tx.scroll_into_view(&next);
            }
            true
        });
    list = list.child(
        row()
            .w_full()
            .h(36.0)
            .px(12.0)
            .gap(8.0)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_base)
            .child(card_title(k, "Runs").grow(1.0))
            .child(
                IconButton::new(&icons::MORE)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help("Collapse or expand every project and folder")
                    .on_press(|s: &mut State| s.toggle_pipeline_tree_menu())
                    .build(k)
                    .key("pipeline-tree-menu"),
            ),
    );
    let groups = grouped_projects(s, pipelines, runs);
    let mut body = col().w_full().gap(0.0);
    if let Some(pinned) = pinned_group(s, k, pipelines) {
        body = body.child(pinned);
    }
    if groups.is_empty() {
        let loading = s.sync.in_flight > 0 && !s.pipeline_filter_active();
        if loading {
            body = body.child(run_list_loading(s, k));
        } else {
            let (title, description) = empty_copy(s);
            body = body.child(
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
    } else {
        body = body.child(grouped_body(s, k, &groups, filtering));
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

fn run_list_row(s: &State, k: &Kit, data: &RunRow<'_>, depth: usize) -> El {
    let run = data.run;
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
                        error.unwrap_or_else(|| "Open the run to inspect the failure".into()),
                    )
                })
                .unwrap_or_else(|| {
                    (
                        "Run failed".to_string(),
                        "Open the run to inspect the failure".to_string(),
                    )
                }),
        )
    } else {
        None
    };
    let running_hint: Option<String> = running.then(|| {
        running_progress(s, &run.key())
            .unwrap_or_else(|| "Open the run for live progress".to_string())
    });
    let mut content = row()
        .w_full()
        .min_h(58.0)
        .py(7.0)
        .pl(10.0 + depth as f32 * 12.0)
        .pr(10.0)
        .gap(8.0)
        .center_y()
        .border_sides(
            [0.0, 0.0, if selected { 0.0 } else { 1.0 }, 0.0],
            k.c.border_base,
        )
        .fill(if selected {
            selection_fill(k)
        } else {
            k.c.bg_base
        });
    if selected {
        content = content.child(el().size(0.0, 0.0).key("pipeline-run-selected"));
    }
    content = content
        .child(
            icon(
                if selected {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                11.0,
            )
            .color(k.c.icon_faint),
        )
        .child(
            el().w(12.0)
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
                .child(
                    row()
                        .gap(3.0)
                        .center_y()
                        .child(icon(&icons::BRANCH, 9.0).color(k.c.icon_faint))
                        .child(
                            text(run.source_branch.clone())
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .truncate(),
                        )
                        .help(run.source_branch.clone()),
                )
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
    if running {
        let cancel_run = run.clone();
        content = content.child(
            IconButton::new(&icons::STOP)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Cancel this running run")
                .label("Cancel run")
                .on_press(move |s: &mut State| s.request_cancel(&cancel_run))
                .build(k)
                .key(format!("pipeline-run-cancel-{}", run.id)),
        );
    }
    let run_for_menu = run.clone();
    let first_menu_key = format!("pipeline-run-menu-open-{}", run.id);
    content = content.child(
        IconButton::new(&icons::MORE)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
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
    );
    content =
        content
            .child(
                col()
                    .gap(0.0)
                    .items_end()
                    .key(format!("pipeline-run-timing-{}", run.key()))
                    .child(text(age).font(k.ty.small).color(k.c.text_faint))
                    .child(text(run.duration()).font(k.ty.small).color(k.c.text_muted)),
            )
            .child(row().w(84.0).justify_end().center_y().child(
                run_status_marker(k, run).key(format!("pipeline-run-status-{}", run.key())),
            ));
    let run_for_press = run.clone();
    let run_for_focus = run.clone();
    content
        .hover(k.c.layer_02)
        .press(k.c.layer_03)
        .on_press(move |s: &mut State| s.open_pipeline_inline(&run_for_press))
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
        .no_focus_ring()
        .help("Show this run's details inline")
}

fn run_inline_details(s: &State, k: &Kit, data: &RunRow<'_>) -> El {
    let run = data.run;
    let key = run.key();
    let detail = s.run_detail_for_key(&key);
    let preview = s
        .pipeline_preview
        .as_ref()
        .filter(|preview| preview.key == key);
    let preview_error = preview.and_then(|preview| preview.error.as_deref());
    let pipeline = data.pipeline.cloned();
    let parameters: &[RunParameter] = if !run.parameters.is_empty() {
        &run.parameters
    } else {
        detail
            .map(|detail| detail.run.parameters.as_slice())
            .unwrap_or(&[])
    };

    let mut body = col()
        .w_full()
        .key("pipeline-run-inline")
        .pl(34.0)
        .pr(14.0)
        .py(10.0)
        .gap(10.0)
        .fill(k.c.layer_01)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_base);

    let open_run = run.clone();
    let mut primary = row().w_full().gap(6.0).center_y().wrap().child(
        Button::new("Open run details")
            .variant(ButtonVariant::Submit)
            .icon(&icons::CLOCK)
            .control_size(ControlSize::Small)
            .help("Open this run's full timeline and logs")
            .on_press(move |s: &mut State| s.select_run(&open_run))
            .build(k)
            .key("pipeline-open-run"),
    );
    if let Some((pr_id, _)) = s.pipeline_run_pr_target(run) {
        let pr_run = run.clone();
        primary = primary.child(
            Button::new(format!("Pull request #{pr_id}"))
                .variant(ButtonVariant::Outline)
                .icon(&icons::PULL_REQUEST)
                .control_size(ControlSize::Small)
                .help(format!("Open pull request #{pr_id} in DevBridge"))
                .on_press(move |s: &mut State| {
                    s.open_pipeline_run_pr(&pr_run);
                })
                .build(k)
                .key("pipeline-run-open-pr"),
        );
    }
    let rerun = run.clone();
    let mut secondary = row().w_full().gap(6.0).center_y().wrap().child(
        Button::new("Run again")
            .variant(ButtonVariant::Outline)
            .icon(&icons::PLAY)
            .control_size(ControlSize::Small)
            .help("Open the trigger form prefilled from this run")
            .on_press(move |s: &mut State| s.rerun_run(&rerun))
            .build(k)
            .key("pipeline-run-rerun"),
    );
    if run.running() {
        let cancel_run = run.clone();
        secondary = secondary.child(
            Button::new("Cancel")
                .variant(ButtonVariant::Danger)
                .icon(&icons::STOP)
                .control_size(ControlSize::Small)
                .help("Cancel this running run")
                .on_press(move |s: &mut State| s.request_cancel(&cancel_run))
                .build(k)
                .key("pipeline-run-inline-cancel"),
        );
    }
    let open_url = run.web_url.clone();
    secondary = secondary.child(
        Button::new("Open in Azure DevOps")
            .variant(ButtonVariant::GhostMuted)
            .icon(&icons::EXTERNAL)
            .control_size(ControlSize::Small)
            .help("Open this run in Azure DevOps in the default browser")
            .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                open_external(tx, &open_url);
            })
            .build(k)
            .key("pipeline-run-open-ado"),
    );
    if let Some(pipeline) = &pipeline {
        let view_pipeline = pipeline.clone();
        secondary = secondary.child(
            Button::new("Pipeline details")
                .variant(ButtonVariant::GhostMuted)
                .icon(&icons::INFO)
                .control_size(ControlSize::Small)
                .help("Open this pipeline's definition and recent runs")
                .on_press(move |s: &mut State| s.select_pipeline(&view_pipeline))
                .build(k)
                .key("pipeline-run-pipeline"),
        );
    }
    body = body.child(
        col()
            .w_full()
            .gap(6.0)
            .key("pipeline-run-inline-actions")
            .child(primary)
            .child(secondary),
    );

    if let Some(detail) = detail {
        if let Some(error) = &detail.error {
            body = body.child(unavailable_section_text(
                k,
                "Timeline unavailable",
                error,
                "pipeline-run-timeline-unavailable".into(),
            ));
        }
        let stages: Vec<&TimelineRecord> = detail
            .records
            .iter()
            .filter(|record| record.is_defined_stage())
            .collect();
        if !stages.is_empty() {
            let mut stage_row = row().w_full().gap(8.0).center_y().wrap();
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
                        .h(24.0)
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
            body = body.child(
                col()
                    .w_full()
                    .gap(4.0)
                    .key("pipeline-run-stages")
                    .child(section_label(k, "Stages"))
                    .child(stage_row),
            );
        }
        if let Some(evidence) = inline_evidence(k, run, detail) {
            body = body.child(evidence);
        }
        let queued = relative_time(&run.queue_time);
        body = body.child(
            col().w_full().key("pipeline-run-facts").gap(8.0).child(
                row()
                    .w_full()
                    .gap(10.0)
                    .wrap()
                    .child(detail_meta(
                        k,
                        "Requested by",
                        Some(run.requested_by.clone()),
                    ))
                    .child(detail_meta(k, "Queued", Some(queued)))
                    .child(detail_meta(k, "Run ID", Some(run.id.to_string()))),
            ),
        );
    } else if let Some(error) = preview_error {
        body = body.child(unavailable_section_text(
            k,
            "Run details unavailable",
            error,
            "pipeline-run-detail-error".into(),
        ));
    } else {
        let mut skeleton = col()
            .w_full()
            .gap(6.0)
            .key("pipeline-run-inline-loading")
            .label("Loading run details…")
            .help("Loading run details…")
            .child(loading_line(k, 9.0, 40.0))
            .child(loading_line(k, 9.0, 68.0));
        skeleton = skeleton.child(loading_line(k, 9.0, 54.0));
        body = body.child(skeleton);
    }

    if let Some(pipeline) = pipeline {
        let favourite = s.is_favorite(
            "pipeline",
            &pipeline.org_url,
            &pipeline.project,
            &pipeline.id.to_string(),
        );
        let favourite_tone = if favourite {
            k.c.icon_accent
        } else {
            k.c.icon_muted
        };
        let run_pipeline = pipeline.clone();
        let pin_pipeline = pipeline.clone();
        body = body.child(
            col()
                .w_full()
                .gap(6.0)
                .key("pipeline-run-pipeline")
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(section_label(k, "Pipeline").grow(1.0))
                        .child(
                            IconButton::new(&icons::STAR)
                                .variant(IconButtonVariant::GhostMuted)
                                .control_size(ControlSize::Small)
                                .help(if favourite {
                                    "Unpin this pipeline"
                                } else {
                                    "Pin this pipeline in the pinned section and sidebar"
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
                                .key("pipeline-run-pin"),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(icon_el(&icons::PIPELINE, 12.0, favourite_tone))
                        .child(
                            text(pipeline.name.clone())
                                .font(k.ty.small_medium)
                                .color(k.c.text_base)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate()
                                .help(pipeline.name.clone()),
                        )
                        .child(if pipeline.disabled {
                            text("Disabled").font(k.ty.small).color(k.c.text_faint)
                        } else {
                            el()
                        }),
                )
                .child(
                    row().w_full().gap(6.0).center_y().wrap().child(
                        Button::new("Run pipeline")
                            .variant(ButtonVariant::Outline)
                            .icon(&icons::PLAY)
                            .control_size(ControlSize::Small)
                            .disabled(!s.ready() || pipeline.disabled)
                            .on_press(move |s: &mut State| s.begin_trigger(&run_pipeline))
                            .build(k)
                            .key("pipeline-run"),
                    ),
                ),
        );
    }
    if !parameters.is_empty() {
        body = body.child(run_parameters_block(
            k,
            parameters,
            "pipeline-run-parameters",
            "pipeline-run-parameter",
            s.show_system_run_parameters,
        ));
    }
    body
}

fn inline_evidence(k: &Kit, run: &PipelineRun, detail: &RunDetail) -> Option<El> {
    let pending: Vec<&PipelineApproval> = detail.pending_approvals().collect();
    let has_approvals = !pending.is_empty() || detail.approvals_error.is_some();
    let has_tests = detail
        .tests
        .as_ref()
        .is_some_and(|summary| !summary.is_empty())
        || detail.tests_error.is_some();
    let has_artifacts = !detail.artifacts.is_empty() || detail.artifacts_error.is_some();
    if !has_approvals && !has_tests && !has_artifacts {
        return None;
    }
    let open_run = run.clone();
    let mut block = col().w_full().gap(8.0).key("pipeline-run-evidence").child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(section_label(k, "Evidence").grow(1.0))
            .child(
                text_action(k, "Open evidence", k.c.text_accent, move |s: &mut State| {
                    s.open_pipeline_run_evidence(&open_run)
                })
                .key("pipeline-run-open-evidence")
                .help("Open approvals, tests and artifacts in run details"),
            ),
    );
    if has_approvals {
        let mut approvals = col().w_full().gap(6.0).key("pipeline-run-approvals");
        for approval in &pending {
            let label = approval_display_label(detail, approval);
            let approve = (*approval).clone();
            let reject = (*approval).clone();
            let approve_run = detail.run.clone();
            let reject_run = detail.run.clone();
            approvals = approvals.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .wrap()
                    .key(format!("pipeline-run-approval-{}", approval.id))
                    .child(
                        text(label.clone())
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base)
                            .grow(1.0)
                            .min_w(140.0)
                            .truncate()
                            .help(label),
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
                                    .key(format!("pipeline-run-approve-{}", approval.id)),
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
                                    .key(format!("pipeline-run-reject-{}", approval.id)),
                            ),
                    ),
            );
        }
        if let Some(error) = &detail.approvals_error {
            approvals = approvals.child(unavailable_section_text(
                k,
                "Approvals unavailable",
                error,
                "pipeline-run-approvals-unavailable".into(),
            ));
        }
        block = block.child(approvals);
    }
    if has_tests {
        let open_run = run.clone();
        let mut inner = col().w_full().gap(3.0).child(section_label(k, "Tests"));
        if let Some(summary) = &detail.tests
            && !summary.is_empty()
        {
            inner = inner.child(test_summary_line(k, summary, "pipeline-run-tests"));
        }
        if let Some(error) = &detail.tests_error {
            inner = inner.child(unavailable_section_text(
                k,
                "Test results unavailable",
                error,
                "pipeline-run-tests-unavailable".into(),
            ));
        }
        block = block.child(
            k.interactive(inner.w_full().radius(k.radius.sm).hover(k.c.layer_02))
                .on_press(move |s: &mut State| s.open_pipeline_run_evidence(&open_run))
                .key("pipeline-run-tests")
                .focusable(true)
                .focus_fill(k.c.hover)
                .no_focus_ring()
                .help("Open test results in run details"),
        );
    }
    if has_artifacts {
        let open_run = run.clone();
        let count = detail.artifacts.len();
        let mut inner = col().w_full().gap(3.0).child(section_label(k, "Artifacts"));
        if count > 0 {
            inner = inner.child(
                text(format!(
                    "{count} artifact{}",
                    if count == 1 { "" } else { "s" }
                ))
                .font(k.ty.small)
                .color(k.c.text_base)
                .key("pipeline-run-artifacts-count"),
            );
        }
        if let Some(error) = &detail.artifacts_error {
            inner = inner.child(unavailable_section_text(
                k,
                "Artifacts unavailable",
                error,
                "pipeline-run-artifacts-unavailable".into(),
            ));
        }
        block = block.child(
            k.interactive(inner.w_full().radius(k.radius.sm).hover(k.c.layer_02))
                .on_press(move |s: &mut State| s.open_pipeline_run_evidence(&open_run))
                .key("pipeline-run-artifacts")
                .focusable(true)
                .focus_fill(k.c.hover)
                .no_focus_ring()
                .help("Open artifacts in run details"),
        );
    }
    Some(block)
}

/// The timeline record name attached to an approval, or a plain fallback when the record has no
/// name. Shared by the run detail and the inline overview details.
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

/// The parameters recorded on a run, as a labelled key/value list shared by the inline
/// details and the full run detail. Empty runs still show a quiet "No runtime parameters" line
/// in detail; callers can omit the block where space is tight.
pub(super) fn run_parameters_block(
    k: &Kit,
    parameters: &[RunParameter],
    container_key: &str,
    row_prefix: &str,
    show_system: bool,
) -> El {
    let system_count = parameters
        .iter()
        .filter(|parameter| parameter.is_system())
        .count();
    let visible: Vec<&RunParameter> = parameters
        .iter()
        .filter(|parameter| show_system || !parameter.is_system())
        .collect();
    let mut header = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(section_label(k, "Parameters"))
        .child(el().grow(1.0));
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
    let block = col().w_full().gap(4.0).key(container_key).child(header);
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
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            IconButton::new(&icons::CHEVRON_LEFT)
                                .variant(IconButtonVariant::GhostMuted)
                                .help("Back to pipeline runs")
                                .on_press(|s: &mut State| s.close_pipeline_detail())
                                .build(k)
                                .key("pipeline-detail-back"),
                        )
                        .child(
                            text("This pipeline definition is no longer available.")
                                .font(k.ty.ui)
                                .color(k.c.text_muted),
                        ),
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

    let header = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            IconButton::new(&icons::CHEVRON_LEFT)
                .variant(IconButtonVariant::GhostMuted)
                .help("Back to pipeline runs")
                .on_press(|s: &mut State| s.close_pipeline_detail())
                .build(k)
                .key("pipeline-detail-back"),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .wrap()
                        .child(
                            text(pipeline.name.clone())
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
                        .child(if pipeline.disabled {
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
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .truncate(),
                ),
        );

    let pipeline_for_run = pipeline.clone();
    let pipeline_for_favourite = pipeline.clone();
    let open_url = pipeline.web_url.clone();
    let favourite = s.is_favorite(
        "pipeline",
        &pipeline.org_url,
        &pipeline.project,
        &pipeline.id.to_string(),
    );
    let actions = col()
        .w_full()
        .gap(6.0)
        .child(
            row().w_full().gap(6.0).center_y().wrap().child(
                Button::new("Run pipeline")
                    .variant(ButtonVariant::Submit)
                    .icon(&icons::PLAY)
                    .disabled(!s.ready() || pipeline.disabled)
                    .on_press(move |s: &mut State| s.begin_trigger(&pipeline_for_run))
                    .build(k)
                    .key("pipeline-run"),
            ),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .wrap()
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
                .child(
                    Button::new("Open in Azure DevOps")
                        .variant(ButtonVariant::GhostMuted)
                        .icon(&icons::EXTERNAL)
                        .help("Open this pipeline in Azure DevOps")
                        .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                            let _ = tx.open_url(&open_url);
                        })
                        .build(k)
                        .key("pipeline-detail-open"),
                )
                .child(
                    IconButton::new(&icons::STAR)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help(if favourite {
                            "Unpin this pipeline"
                        } else {
                            "Pin this pipeline in the tree and sidebar"
                        })
                        .on_press(move |s: &mut State| {
                            s.toggle_favorite(
                                "pipeline",
                                &pipeline_for_favourite.org_url,
                                &pipeline_for_favourite.project,
                                &pipeline_for_favourite.id.to_string(),
                                &pipeline_for_favourite.name,
                            );
                        })
                        .build(k)
                        .key("pipeline-detail-favourite"),
                ),
        );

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
        .child(header)
        .child(actions)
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
        .radius(k.radius.sm)
        .fill(if selected {
            selection_fill(k)
        } else {
            Color::TRANSPARENT
        });
    if selected {
        node = node.child(el().size(0.0, 0.0).key("pipeline-definition-selected-run"));
    }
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
                            text(format!("#{}  {}", run.build_number, run.source_branch))
                                .font(k.ty.small_medium)
                                .color(k.c.text_muted)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        )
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
    fn group_folder_nests_run_paths_and_counts_each_subtree() {
        let pipelines = [
            pipeline("Root CI", "", 1),
            pipeline("Billing worker", "Services", 2),
            pipeline("Gateway API", "Services/API", 3),
            pipeline("Orders API", "\\Services\\API\\", 4),
            pipeline("Identity API", "Services/Identity", 5),
        ];
        let runs = [
            PipelineRun {
                id: 1,
                pipeline_id: 3,
                ..PipelineRun::default()
            },
            PipelineRun {
                id: 2,
                pipeline_id: 4,
                ..PipelineRun::default()
            },
            PipelineRun {
                id: 3,
                pipeline_id: 1,
                ..PipelineRun::default()
            },
        ];
        let rows = [
            RunRow {
                run: &runs[0],
                pipeline: Some(&pipelines[2]),
            },
            RunRow {
                run: &runs[1],
                pipeline: Some(&pipelines[3]),
            },
            RunRow {
                run: &runs[2],
                pipeline: Some(&pipelines[0]),
            },
        ];
        let no_run = [&pipelines[1], &pipelines[4]];
        let root = group_folder(&rows, &no_run);
        assert_eq!(root.runs.len(), 1, "root runs are their own group");
        assert_eq!(root.run_count, 3);
        assert_eq!(root.pipeline_count, 2);
        assert_eq!(
            root.children
                .iter()
                .map(|child| child.name.as_str())
                .collect::<Vec<_>>(),
            ["Services"]
        );

        let services = &root.children[0];
        assert_eq!(services.path, "Services");
        assert_eq!(services.run_count, 2, "counts include nested runs");
        assert_eq!(services.pipeline_count, 2);
        assert_eq!(
            services.pipelines.len(),
            1,
            "direct services no-run pipeline"
        );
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
        assert_eq!(api.run_count, 2);
        assert_eq!(api.runs.len(), 2);
        let identity = &services.children[1];
        assert_eq!(identity.path, "Services/Identity");
        assert_eq!(identity.pipelines.len(), 1);
    }

    #[test]
    fn folder_labels_normalize_both_separators_and_root() {
        assert_eq!(folder_label(""), "Root");
        assert_eq!(folder_label("\\"), "Root");
        assert_eq!(folder_label("\\Services\\API\\"), "Services / API");
        assert_eq!(folder_label("/Services/API/"), "Services / API");
    }

    #[test]
    fn worst_status_prefers_failures_then_running() {
        assert_eq!(worse(Tone::Muted, Tone::Success), Tone::Success);
        assert_eq!(worse(Tone::Success, Tone::Info), Tone::Info);
        assert_eq!(worse(Tone::Info, Tone::Danger), Tone::Danger);
        assert_eq!(worse(Tone::Danger, Tone::Muted), Tone::Danger);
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
