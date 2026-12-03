//! Pipelines screen: the project/folder tree, a run-first middle list and the selected
//! pipeline definition. Run detail (timeline/logs) stays in `pipelines.rs`.

use std::collections::HashMap;

use rune::{Color, El, Icon, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, TextInput};

use super::components::*;
use crate::icons;
use crate::model::{Pipeline, PipelineRun, Project, normalize_pipeline_folder, relative_time};
use crate::state::{PipelineStatusFilter, State};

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

/// Tree rows use one pass over the cached runs so the project/folder counts and worst status do
/// not rescan every project's run history for each pipeline.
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
    // Load the pipelines and runs once: the tree, the run list and the selected definition all
    // read the same two collections instead of re-walking every snapshot.
    let pipelines = s.all_pipelines();
    let runs = s.all_runs();
    let tree_rows = tree_rows(s, &pipelines, &runs);
    let scoped = run_rows(s, &pipelines, &runs);
    let visible: Vec<RunRow<'_>> = scoped
        .iter()
        .copied()
        .filter(|row| run_matches_status(s, row))
        .collect();
    let selected = if compact && !s.pipeline_detail_open {
        None
    } else {
        selected_row(s, &pipelines, &runs)
    };

    let mut page = col().key("screen-pipelines").gap(10.0);

    page = page.child(
        row().w_full().center_y().gap(8.0).child(
            TextInput::new(&s.pipeline_filter)
                .label("Filter runs or pipelines")
                .placeholder("Filter runs, pipelines or folders…")
                .width(None)
                .height(30.0)
                .leading_icon(&icons::SEARCH)
                .clear_button()
                .on_edit(|s: &mut State| &mut s.pipeline_filter)
                .build(k)
                .key("pipeline-filter")
                .grow(1.0),
        ),
    );

    page = page.child(filter_controls(s, k, &scoped));
    page = page.child(view_controls(s, k));

    if let Some(error) = &s.sync.error {
        page = page.child(offline_banner(k, error, |s: &mut State| s.refresh_all()));
    }

    let list = run_list_panel(s, k, &visible);
    if compact {
        if s.pipeline_detail_open {
            if let Some(selected) = &selected {
                page.child(definition_pane(s, k, selected, true))
            } else {
                page.child(list.w_full())
            }
        } else {
            page.child(
                row()
                    .w_full()
                    .gap(10.0)
                    .items_start()
                    .child(tree_panel(s, k, &tree_rows).w(190.0))
                    .child(list.grow(1.0).min_w(360.0)),
            )
        }
    } else {
        page.child(
            row()
                .w_full()
                .gap(10.0)
                .items_start()
                .child(tree_panel(s, k, &tree_rows).w(210.0))
                .child(list.grow(1.0).min_w(320.0))
                .child(definition_pane_placeholder(s, k, 360.0, selected.as_ref())),
        )
    }
}

fn filter_controls(s: &State, k: &Kit, scoped: &[RunRow<'_>]) -> El {
    let mut chips = row().gap(6.0).center_y();
    chips = chips.child(
        text("Status")
            .font(k.ty.small_medium)
            .color(k.c.text_faint)
            .pr(2.0),
    );
    for status in PipelineStatusFilter::ALL {
        let count = status_count(scoped, status);
        let label = if status == PipelineStatusFilter::All {
            format!("All ({count})")
        } else {
            format!("{} ({count})", status.label())
        };
        chips = chips.child(
            chip(
                k,
                label,
                s.pipeline_status == status && !s.pipeline_problems_only,
                move |s: &mut State| s.set_pipeline_status_filter(status),
            )
            .key(format!("pipeline-status-{}", status.slug()))
            .help(match status {
                PipelineStatusFilter::All => "Show every run in this scope".to_string(),
                PipelineStatusFilter::Disabled => {
                    "Runs from definitions paused or disabled in Azure DevOps".to_string()
                }
                _ => format!("Show {} runs", status.label().to_ascii_lowercase()),
            }),
        );
    }
    chips = chips.child(
        chip(
            k,
            "Only problems",
            s.pipeline_problems_only,
            |s: &mut State| s.set_pipeline_problems_only(!s.pipeline_problems_only),
        )
        .key("pipeline-only-problems")
        .help("Saved view: failed or currently running runs"),
    );
    chips = chips.child(
        chip(k, "My pipelines", s.pipeline_mine_only, |s: &mut State| {
            s.pipeline_mine_only = !s.pipeline_mine_only;
        })
        .key("pipeline-filter-mine")
        .help("Pipelines with a cached run requested by you"),
    );
    chips = chips.child(
        chip(
            k,
            "Has recent run",
            s.pipeline_recent_only,
            |s: &mut State| {
                s.pipeline_recent_only = !s.pipeline_recent_only;
            },
        )
        .key("pipeline-filter-recent")
        .help("Runs queued in the last 24 hours"),
    );

    if let Some(project) = pipeline_project_label(s) {
        chips = chips.child(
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
        chips = chips.child(
            chip(k, label, true, |s: &mut State| s.pipeline_folder = None)
                .key("pipeline-folder-filter-active")
                .help("Clear the folder filter"),
        );
    }
    if s.pipeline_filter_active() {
        chips = chips.child(
            text_action(k, "Reset", k.c.text_accent, |s: &mut State| {
                s.clear_pipeline_filters()
            })
            .key("pipeline-filters-clear")
            .help("Clear every pipeline filter"),
        );
    }
    el().w_full().scroll_x().child(chips)
}

fn view_controls(_s: &State, k: &Kit) -> El {
    let mut groups = row().gap(6.0).center_y();
    groups = groups.child(
        text("Newest first")
            .font(k.ty.small_medium)
            .color(k.c.text_muted)
            .help("Runs are always ordered by their most recent queue time"),
    );
    groups = groups.child(el().w(8.0));
    groups = groups.child(
        text_action(k, "Collapse all", k.c.text_muted, |s: &mut State| {
            s.set_all_pipeline_projects_collapsed(true);
            s.set_all_pipeline_folders_collapsed(true);
        })
        .key("pipeline-collapse-all")
        .help("Collapse every project and folder in the tree"),
    );
    groups = groups.child(
        text_action(k, "Expand all", k.c.text_muted, |s: &mut State| {
            s.set_all_pipeline_projects_collapsed(false);
            s.set_all_pipeline_folders_collapsed(false);
        })
        .key("pipeline-expand-all")
        .help("Expand every project and folder in the tree"),
    );
    el().w_full().scroll_x().child(groups)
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

// ---------------------------------------------------------------------------------------------
// Folder tree

/// A folder in the pipeline tree. `path` is canonical (`Services/API`); the root group is empty.
struct FolderNode {
    name: String,
    path: String,
    pipelines: Vec<usize>,
    children: Vec<FolderNode>,
    count: usize,
    active: usize,
    failed: usize,
    worst: Tone,
    direct_active: usize,
    direct_failed: usize,
    direct_worst: Tone,
}

impl Default for FolderNode {
    fn default() -> Self {
        FolderNode {
            name: String::new(),
            path: String::new(),
            pipelines: Vec::new(),
            children: Vec::new(),
            count: 0,
            active: 0,
            failed: 0,
            worst: Tone::Muted,
            direct_active: 0,
            direct_failed: 0,
            direct_worst: Tone::Muted,
        }
    }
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
        root.active += row.active;
        root.failed += usize::from(row.failed);
        root.worst = worse(root.worst, row_worst(row));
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
            node.active += row.active;
            node.failed += usize::from(row.failed);
            node.worst = worse(node.worst, row_worst(row));
        }
        node.pipelines.push(index);
        node.direct_active += row.active;
        node.direct_failed += usize::from(row.failed);
        node.direct_worst = worse(node.direct_worst, row_worst(row));
    }
    root.sort_by_name();
    root
}

fn row_worst(row: &PipelineRow<'_>) -> Tone {
    if row.failed {
        Tone::Danger
    } else if row.running() {
        Tone::Info
    } else if row.latest.is_some_and(PipelineRun::succeeded) {
        Tone::Success
    } else {
        Tone::Muted
    }
}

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

fn project_key(project: &Project) -> String {
    project.key()
}

// ---------------------------------------------------------------------------------------------
// Left tree: projects and folders. It narrows the run list without losing the count context.

fn tree_panel(s: &State, k: &Kit, scoped: &[PipelineRow<'_>]) -> El {
    let mut tree = focus_list(card(k), "Pipeline tree").key("pipeline-tree");
    tree = tree.child(
        row()
            .w_full()
            .h(34.0)
            .px(10.0)
            .gap(6.0)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
            .child(card_title(k, "Projects").grow(1.0))
            .child(badge(k, scoped.len().to_string(), Tone::Accent)),
    );

    let filtering = !s.search.text.trim().is_empty() || !s.pipeline_filter.text.trim().is_empty();
    let all_selected = s.pipeline_project.is_none() && s.pipeline_folder.is_none();
    let all_key = "pipeline-tree-all";
    tree = tree.child(
        k.interactive(
            row()
                .w_full()
                .h(30.0)
                .px(8.0)
                .gap(6.0)
                .center_y()
                .radius(k.radius.sm)
                .fill(if all_selected {
                    selection_fill(k)
                } else {
                    Color::TRANSPARENT
                })
                .child(icon(&icons::PIPELINE, 12.0).color(k.c.icon_faint))
                .child(
                    text("All projects")
                        .font(k.ty.small_medium)
                        .color(if all_selected {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .grow(1.0)
                        .truncate(),
                )
                .child(badge(k, scoped.len().to_string(), Tone::Muted)),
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
        let selected =
            s.pipeline_project.as_deref() == Some(key.as_str()) && s.pipeline_folder.is_none();
        tree = tree.child(tree_project_header(
            k, project, &key, &rows, collapsed, selected,
        ));
        if collapsed {
            continue;
        }
        let rows_owned: Vec<PipelineRow<'_>> = rows.iter().map(|row| (*row).clone()).collect();
        let root = folder_tree(&rows_owned);
        tree = tree_folder_groups(k, s, &root, 0, filtering, &key, tree);
    }
    highlight_filter_matches(
        tree,
        k,
        &[s.search.text.as_str(), s.pipeline_filter.text.as_str()],
        "filter-hit-pipeline-tree",
    )
}

fn tree_project_header(
    k: &Kit,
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
    let run_count: usize = rows.iter().map(|row| row.runs.len()).sum();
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
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(0.0)
                    .child(
                        text(project.name.clone())
                            .font(k.ty.small_medium)
                            .color(k.c.text_base)
                            .truncate()
                            .help(format!("{} / {}", project.org_name, project.name)),
                    )
                    .child({
                        let mut meta = format!(
                            "{count} pipeline{} · {run_count} run{}",
                            if count == 1 { "" } else { "s" },
                            if run_count == 1 { "" } else { "s" }
                        );
                        if active > 0 {
                            meta.push_str(&format!(" · {active} running"));
                        }
                        let meta_help = meta.clone();
                        text(meta)
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .truncate()
                            .help(meta_help)
                    }),
            )
            .child(
                badge(k, count.to_string(), Tone::Muted)
                    .key(format!("pipeline-project-count-{project_key}")),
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
    mut out: El,
) -> El {
    let is_root = node.path.is_empty();
    // The project header is the root: root-level pipelines are shown by selecting the project,
    // so there is no separate “Root” folder row.
    let show_header = !is_root;
    if show_header {
        let collapse_key = folder_collapse_key(project_key, &node.path);
        let collapsed = !filtering && s.is_pipeline_folder_collapsed(&collapse_key);
        let selected = s.pipeline_project.as_deref() == Some(project_key)
            && s.pipeline_folder
                .as_deref()
                .is_some_and(|folder| normalize_pipeline_folder(folder) == node.path);
        out = out.child(tree_folder_header(
            k,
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
    for child in &node.children {
        let child_depth = if is_root { 0 } else { depth + 1 };
        out = tree_folder_groups(k, s, child, child_depth, filtering, project_key, out);
    }
    out
}

fn tree_folder_header(
    k: &Kit,
    node: &FolderNode,
    depth: usize,
    collapsed: bool,
    selected: bool,
    collapse_key: &str,
) -> El {
    let is_root = node.path.is_empty();
    let short_name = if is_root {
        "Root".to_string()
    } else {
        node.name.clone()
    };
    let breadcrumb = (!is_root && node.path.contains('/')).then(|| node.path.replace('/', " / "));
    let key = collapse_key.to_string();
    let project = collapse_key
        .rsplit_once('|')
        .map(|(project, _)| project.to_string());
    let folder = node.path.clone();
    let toggle_key = collapse_key.to_string();
    let count = if is_root {
        node.pipelines.len()
    } else {
        node.count
    };
    let active = if is_root {
        node.direct_active
    } else {
        node.active
    };
    let mut label = col().gap(0.0).grow(1.0).min_w(0.0).child(
        text(short_name)
            .font(k.ty.small)
            .color(k.c.text_muted)
            .truncate()
            .help(if is_root {
                "Pipelines without a folder".to_string()
            } else {
                folder_label(&node.path)
            }),
    );
    if let Some(breadcrumb) = breadcrumb {
        label = label.child(
            text(breadcrumb)
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate(),
        );
    }
    let mut header = row()
        .w_full()
        .h(34.0)
        .pl(4.0 + depth as f32 * 10.0)
        .pr(6.0)
        .gap(3.0)
        .center_y()
        .fill(if selected {
            selection_fill(k)
        } else {
            k.c.layer_01
        })
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted);
    if !node.children.is_empty() {
        header = header.child(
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
        );
    }
    k.interactive(
        header
            .child(icon(&FOLDER_ICON, 11.0).color(k.c.icon_faint))
            .child(label)
            .child(
                text(format!("{count}"))
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .key(format!("pipeline-tree-folder-count-{collapse_key}")),
            )
            .child(if active > 0 {
                text(" · ").font(k.ty.small).color(k.c.text_faint)
            } else {
                el()
            })
            .child(if active > 0 {
                text(format!("{active} running"))
                    .font(k.ty.small)
                    .color(k.c.info.fg)
            } else {
                el()
            }),
    )
    .on_press(move |s: &mut State| s.select_pipeline_group(project.clone(), Some(folder.clone())))
    .key(format!("pipeline-tree-folder-{key}"))
    .focusable(true)
    .focus_selected(selected)
    .focus_fill(k.c.hover)
    .no_focus_ring()
    .help(format!(
        "{} · {count} pipeline{}{}",
        if is_root {
            "Root folder".to_string()
        } else {
            folder_label(&node.path)
        },
        if count == 1 { "" } else { "s" },
        if active > 0 {
            format!(" · {active} running")
        } else {
            String::new()
        }
    ))
}

// ---------------------------------------------------------------------------------------------
// Middle run list

fn run_list_panel(s: &State, k: &Kit, rows: &[RunRow<'_>]) -> El {
    // The tree is a base card; the run list uses the control-track layer as a recessed trough,
    // while each run keeps the raised base-card fill. That separates the two lists without
    // adding a second styling system.
    let mut list = focus_list(card(k).fill(k.c.layer_02), "Pipeline runs").key("pipeline-runs");
    list = list.child(
        row()
            .w_full()
            .h(36.0)
            .px(12.0)
            .gap(8.0)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_base)
            .child(card_title(k, "Runs").grow(1.0))
            .child(text("Newest first").font(k.ty.small).color(k.c.text_faint))
            .child(badge(k, rows.len().to_string(), Tone::Accent)),
    );

    if rows.is_empty() {
        let (title, description) = empty_copy(s);
        let loading = s.sync.in_flight > 0 && !s.pipeline_filter_active();
        return list.child(empty_state(
            k,
            &icons::PIPELINE,
            if loading { "Loading runs…" } else { &title },
            if loading {
                "Fetching cached runs for the selected projects."
            } else {
                &description
            },
            pipeline_clear_action(s, k),
        ));
    }

    for data in rows {
        list = list.child(run_list_row(s, k, data));
    }
    highlight_filter_matches(
        list,
        k,
        &[s.search.text.as_str(), s.pipeline_filter.text.as_str()],
        "filter-hit-pipeline-runs",
    )
}

fn run_list_row(s: &State, k: &Kit, data: &RunRow<'_>) -> El {
    let run = data.run;
    let tone = run_tone(run);
    let selected = s.selected_pipeline_run.as_deref() == Some(run.key().as_str());
    let age = run
        .finish_time
        .as_deref()
        .map(relative_time)
        .unwrap_or_else(|| relative_time(&run.queue_time));
    let cancel_run = run.running().then(|| run.clone());
    let select_run = run.clone();
    let mut content = row()
        .w_full()
        .h(56.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_base)
        .fill(if selected {
            k.c.bg_accent.alpha(0.16)
        } else {
            k.c.bg_base
        });
    if selected {
        content = content.child(el().size(0.0, 0.0).key("pipeline-run-selected"));
    }
    let mut content = content.child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(1.0)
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
                text(format!(
                    "{} / {} · {}",
                    run.project,
                    data.folder(),
                    run.source_branch
                ))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate()
                .help(format!("{} · {}", run.project, data.folder())),
            ),
    );
    if let Some(cancel_run) = cancel_run {
        content = content.child(
            text_action(k, "Cancel", k.c.danger.fg, move |s: &mut State| {
                s.request_cancel(&cancel_run)
            })
            .key(format!("pipeline-run-cancel-{}", run.id)),
        );
    }
    content = content
        .child(
            col()
                .gap(0.0)
                .items_end()
                .key(format!("pipeline-run-timing-{}", run.key()))
                .child(text(age).font(k.ty.small).color(k.c.text_faint))
                .child(text(run.duration()).font(k.ty.small).color(k.c.text_muted)),
        )
        .child(row().w(84.0).justify_end().center_y().child(
            badge(k, run_label(run), tone).key(format!("pipeline-run-status-{}", run.key())),
        ));
    content
        .hover(k.c.layer_02)
        .press(k.c.layer_03)
        .on_press(move |s: &mut State| s.select_pipeline_run(&select_run))
        .key(pipeline_run_key(data.run))
        .focusable(true)
        .focus_selected(selected)
        .focus_fill(k.c.layer_02)
        .help("Select this run's pipeline definition")
}

// ---------------------------------------------------------------------------------------------
// Right definition pane

fn definition_pane_placeholder(
    s: &State,
    k: &Kit,
    width: f32,
    selected: Option<&PipelineRow<'_>>,
) -> El {
    match selected {
        Some(data) => definition_pane(s, k, data, false).w(width),
        None => card(k)
            .w(width)
            .child(empty_state(
                k,
                &icons::PIPELINE,
                "Select a run",
                "Choose a run to see its pipeline definition, actions and five most recent runs.",
                None,
            ))
            .key("pipeline-detail-empty"),
    }
}

fn definition_pane(s: &State, k: &Kit, data: &PipelineRow<'_>, compact: bool) -> El {
    let pipeline = data.pipeline;
    let latest_tone = data.latest.map(run_tone).unwrap_or(Tone::Muted);
    let latest_label = data.latest.map(run_label).unwrap_or("No runs");
    let selected_run = s
        .selected_pipeline_run
        .as_deref()
        .and_then(|key| data.runs.iter().copied().find(|run| run.key() == key));
    let open_run = selected_run.or(data.latest);

    let mut header = row().w_full().gap(8.0).center_y();
    if compact {
        header = header.child(
            IconButton::new(&icons::CHEVRON_LEFT)
                .variant(IconButtonVariant::GhostMuted)
                .help("Back to pipeline runs")
                .on_press(|s: &mut State| s.close_pipeline_detail())
                .build(k)
                .key("pipeline-detail-back"),
        );
    }
    header = header.child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(1.0)
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(
                        text(pipeline.name.clone())
                            .font(subpage(k))
                            .color(k.c.text_base)
                            .truncate()
                            .help(pipeline.name.clone()),
                    )
                    .child(badge(k, latest_label, latest_tone))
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
                Button::new("Run")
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
                    Button::new("Open run")
                        .variant(ButtonVariant::Outline)
                        .icon(&icons::CLOCK)
                        .disabled(open_run.is_none())
                        .help("Open the selected run's timeline and logs")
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
                    Button::new("Open")
                        .variant(ButtonVariant::GhostMuted)
                        .icon(&icons::EXTERNAL)
                        .on_press_tx(move |_: &mut State, tx: &mut rune::Tx| {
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
                            "Pin this pipeline under the sidebar's Pinned facet"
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
        .child(detail_meta(k, "Project", Some(pipeline.project.clone())))
        .child(detail_meta(
            k,
            "Folder",
            Some(folder_label(&pipeline.folder)),
        ))
        .child(detail_meta(k, "Repository", repository));

    let mut card_el = padded_card(k)
        .key("pipeline-detail")
        .gap(10.0)
        .child(header)
        .child(actions)
        .child(meta);
    if data.latest.is_none() {
        card_el = card_el.child(empty_note(
            k,
            &icons::PLAY,
            "No runs yet",
            "Trigger this pipeline to create its first run.",
        ));
    }

    let mut runs_header = row().w_full().center_y().gap(6.0).pt(4.0);
    runs_header = runs_header
        .child(card_title(k, "Recent runs").grow(1.0))
        .child(badge(k, data.runs.len().to_string(), Tone::Muted));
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
    run_list = run_list.child(
        text("Select a run in the list, then Open run for its timeline and log.")
            .font(k.ty.small)
            .color(k.c.text_faint)
            .pt(4.0),
    );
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
    node.child(dot(k, tone, 5.0))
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
                        .child(badge(k, run_label(run), tone)),
                )
                .child(
                    text(format!("{} · {}", run.repo, run.requested_by))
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
        .key(definition_run_key(run))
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
