//! Unified repository explorer with favourites and a detail pane.

use rune::{Color, Cursor, Drag, El, Phase, ScrollSpec, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Markdown,
    MarkdownStyle, ScrollBar, Spinner, TextInput,
};

use super::components::*;
use super::find as find_ui;
use super::prs::activity_tone;
use crate::diff::{self, FileContent};
use crate::explorer::{
    ExplorerRow, ExplorerRowStatus, MAX_PREVIEW_LINES, RepoExplorerState, RepoRefKind,
};
use crate::icons;
use crate::model::{PullRequest, Repo, relative_time};
use crate::state::{PrActivityKind, RepoPrFilter, RepoPrSplitDrag, State};

pub fn view(s: &State, k: &Kit, compact: bool, viewport_height: f32, layers: &mut Vec<El>) -> El {
    let projects = s.scoped_projects();
    let repo_count: usize = projects
        .iter()
        .filter_map(|project| s.snapshot(&project.org_url, &project.name))
        .map(|snapshot| snapshot.repos.len())
        .sum();
    let selected = s.selected_repo_ref();
    let repo_open = selected.is_some();

    let mut page = col()
        .key("screen-repositories")
        .gap(if repo_open { 12.0 } else { 18.0 });

    if let Some(error) = &s.sync.error {
        page = page.child(offline_banner(k, error, |s: &mut State| s.refresh_all()));
    }

    match selected {
        Some(repo) => page.child(detail(s, k, repo, compact, viewport_height, layers)),
        None if repo_count == 0 && s.sync.in_flight > 0 => {
            page.child(loading_state(k, "Loading repositories from Azure DevOps…"))
        }
        None if projects.is_empty() => page.child(
            padded_card(k).w_full().child(empty_state(
                k,
                &icons::REPO,
                "No repositories yet",
                "Connect an organization from the sidebar to load repositories, pull requests and pipelines.",
                None,
            )),
        ),
        None => page.child(
            padded_card(k).w_full().child(empty_state(
                k,
                &icons::REPO,
                "No repository selected",
                "Repositories live in the left menu. Choose one to browse its files on any branch or tag.",
                None,
            )),
        ),
    }
}

fn detail(
    s: &State,
    k: &Kit,
    repo: &Repo,
    compact: bool,
    viewport_height: f32,
    layers: &mut Vec<El>,
) -> El {
    let content = match s.repo_mode {
        crate::state::RepoMode::Files => repo_files_card(s, k, repo, compact, viewport_height),
        crate::state::RepoMode::PullRequests => {
            let snapshot = s.snapshot(&repo.org_url, &repo.project);
            let open: Vec<&PullRequest> = snapshot
                .map(|snap| {
                    snap.prs_open
                        .iter()
                        .filter(|pr| pr.repo == repo.name)
                        .collect()
                })
                .unwrap_or_default();
            let merged: Vec<&PullRequest> = snapshot
                .map(|snap| {
                    snap.prs_merged
                        .iter()
                        .filter(|pr| pr.repo == repo.name)
                        .collect()
                })
                .unwrap_or_default();
            repo_pr_workspace(s, k, repo, &open, &merged, compact, layers)
        }
        crate::state::RepoMode::Overview => repo_overview(s, k, repo, compact),
    };
    // The topbar owns the repository identity, mode switch and actions. There is deliberately no
    // second repository header row here; an opened PR keeps its own persistent shell tabs.
    col().w_full().gap(12.0).child(content)
}

/// Keep the single Overview column at a readable width on wide windows. The window minimum is
/// narrower, so compact layouts still fill the available content width.
const OVERVIEW_MAX_WIDTH: f32 = 840.0;

/// The repository Overview: bounded README, cached open pull requests and the repository facts.
/// The content sections form one vertical column at every width, with the open pull requests
/// first and the README below. Every value here is a read of state; loading only starts from
/// selection/mode actions or the poll fallback.
fn repo_overview(s: &State, k: &Kit, repo: &Repo, compact: bool) -> El {
    col().w_full().items_center().child(
        col()
            .w_full()
            .max_w(OVERVIEW_MAX_WIDTH)
            .gap(12.0)
            .key("repo-overview")
            .child(repo_overview_stats(s, k, repo, compact))
            .child(repo_overview_prs(s, k, repo))
            .child(repo_overview_readme(s, k, repo)),
    )
}

fn repo_overview_stats(s: &State, k: &Kit, repo: &Repo, compact: bool) -> El {
    let snapshot = s.snapshot(&repo.org_url, &repo.project);
    let latest = snapshot.and_then(|snapshot| snapshot.latest_run_for_repo(&repo.name));
    let branch = if repo.default_branch.trim().is_empty() {
        "—".to_string()
    } else {
        repo.default_branch.clone()
    };
    let mut stats = row().w_full().gap(10.0).items_start();
    if repo.default_branch.trim().is_empty() {
        stats = stats.child(overview_stat(
            k,
            "Default branch",
            &branch,
            "No default branch cached",
            Tone::Muted,
            "repo-overview-default-branch",
        ));
    } else {
        let detail = format!("Browse files on {branch}");
        stats = stats.child(overview_stat_action(
            k,
            "Default branch",
            &branch,
            &detail,
            Tone::Muted,
            "repo-overview-default-branch",
            "Browse files at the default branch",
            |s: &mut State| s.show_repo_default_branch_files(),
        ));
    }
    if let Some(run) = latest {
        let (label, tone) = overview_run_state(run);
        let when = run
            .finish_time
            .as_deref()
            .or(run.start_time.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(run.queue_time.as_str());
        let detail = format!(
            "{} · #{} · {}",
            run.pipeline_name,
            run.build_number,
            relative_time(when)
        );
        let target = run.clone();
        stats = stats.child(overview_stat_action(
            k,
            "Latest pipeline",
            label,
            &detail,
            tone,
            "repo-overview-latest-run",
            "Open this run in Pipelines",
            move |s: &mut State| s.open_pipeline_run(&target),
        ));
    } else {
        stats = stats.child(overview_stat(
            k,
            "Latest pipeline",
            "No runs",
            "No recent run for this repository",
            Tone::Muted,
            "repo-overview-latest-run",
        ));
    }
    if compact { stats.flex_wrap() } else { stats }
}

fn overview_stat(k: &Kit, label: &str, value: &str, detail: &str, tone: Tone, key: &str) -> El {
    card(k)
        .key(key)
        .grow(1.0)
        .min_w(0.0)
        .padding(12.0)
        .gap(3.0)
        .child(section_label(k, label))
        .child(
            text(value.to_string())
                .key(format!("{key}-value"))
                .font(ts(16.0, 600.0, 21.0))
                .color(tone_fg(k, tone))
                .max_w(240.0)
                .truncate()
                .help(value.to_string()),
        )
        .child(
            text(detail.to_string())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate()
                .help(detail.to_string()),
        )
}

#[allow(clippy::too_many_arguments)]
fn overview_stat_action(
    k: &Kit,
    label: &str,
    value: &str,
    detail: &str,
    tone: Tone,
    key: &str,
    help: &str,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    k.interactive(
        overview_stat(k, label, value, detail, tone, key)
            .focusable(true)
            .focus_fill(k.c.hover)
            .no_focus_ring(),
    )
    .help(help)
    .on_press(on_press)
}

fn overview_run_state(run: &crate::model::PipelineRun) -> (&'static str, Tone) {
    if run.running() {
        ("Running", Tone::Info)
    } else if run.failed() {
        ("Failed", Tone::Danger)
    } else if run.succeeded() {
        ("Succeeded", Tone::Success)
    } else if run.result.trim().is_empty() {
        ("Queued", Tone::Muted)
    } else {
        ("Completed", Tone::Muted)
    }
}

fn repo_overview_readme(s: &State, k: &Kit, repo: &Repo) -> El {
    let overview = s.repo_overview(repo);
    let loading = overview.is_some_and(|overview| overview.loading);
    let error = overview.and_then(|overview| overview.readme_error.as_deref());
    let readme = overview.and_then(|overview| overview.readme.as_ref());
    let found_none =
        overview.is_some_and(|overview| !overview.loading && overview.readme.is_none());
    let mut card = padded_card(k)
        .w_full()
        .gap(10.0)
        .key("repo-overview-readme");
    let mut header = row()
        .w_full()
        .gap(7.0)
        .center_y()
        .child(section_label(k, "README"))
        .child(
            text(repo.default_branch.clone())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .max_w(160.0)
                .truncate(),
        );
    if let Some(readme) = readme {
        header = header.child(badge(k, readme.path.clone(), Tone::Muted));
    }
    if loading {
        header = header.child(Spinner::new().size(11.0).build(k));
    }
    header = header.child(el().grow(1.0)).child(
        IconButton::new(&icons::REFRESH)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .help("Reload the repository README")
            .on_press(|s: &mut State| s.reload_repo_overview())
            .build(k)
            .key("repo-overview-readme-refresh"),
    );
    card = card.child(header);

    if overview.is_none() || (loading && readme.is_none()) {
        return card.child(
            row()
                .key("repo-overview-readme-loading")
                .gap(8.0)
                .center_y()
                .padding(8.0)
                .child(Spinner::new().size(13.0).build(k))
                .child(
                    text("Finding the README at the default branch…")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                ),
        );
    }
    if let Some(error) = error {
        card = card.child(
            banner(
                k,
                Tone::Warning,
                "README could not be loaded",
                error,
                Some(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.reload_repo_overview())
                        .build(k)
                        .key("repo-overview-readme-retry"),
                ),
            )
            .key("repo-overview-readme-error"),
        );
    }
    let Some(readme) = readme else {
        if found_none && error.is_none() {
            card = card.child(
                compact_notice(
                    k,
                    "No README found",
                    "Add README.md (or a README variant) at the default branch to see it here.",
                )
                .key("repo-overview-readme-empty"),
            );
        }
        return card;
    };
    if readme.truncated {
        card = card.child(
            banner(
                k,
                Tone::Info,
                "README preview truncated",
                "Only the first part of a very large README is rendered.",
                None,
            )
            .key("repo-overview-readme-truncated"),
        );
    }
    let style = MarkdownStyle::from_kit(k).body_font(k.ty.text_small);
    card.child(
        Markdown::new(readme.content.clone())
            .style(style)
            .selectable(true)
            .on_link_tx(|_: &mut State, url: &str, tx: &mut rune::Tx| {
                open_external(tx, url);
            })
            .build(k)
            .w_full()
            .key("repo-overview-readme-body"),
    )
}

fn repo_overview_prs(s: &State, k: &Kit, repo: &Repo) -> El {
    let snapshot = s.snapshot(&repo.org_url, &repo.project);
    let loading = snapshot.is_none() && s.sync.in_flight > 0;
    let mut prs: Vec<&PullRequest> = snapshot
        .map(|snapshot| {
            snapshot
                .prs_open
                .iter()
                .filter(|pr| pr.repo == repo.name)
                .collect()
        })
        .unwrap_or_default();
    prs.sort_by(|a, b| {
        b.updated
            .cmp(&a.updated)
            .then_with(|| b.created.cmp(&a.created))
    });
    let mut card = padded_card(k).w_full().gap(8.0).key("repo-overview-prs");
    let mut header = row()
        .w_full()
        .gap(7.0)
        .center_y()
        .child(section_label(k, "Open pull requests"))
        .child(badge(k, prs.len().to_string(), Tone::Accent));
    if s.sync.in_flight > 0 {
        header = header.child(
            Spinner::new()
                .size(11.0)
                .build(k)
                .key("repo-overview-prs-syncing"),
        );
    }
    header = header.child(el().grow(1.0)).child(
        text_action(k, "View queue", k.c.text_accent, |s: &mut State| {
            s.set_repo_mode(crate::state::RepoMode::PullRequests)
        })
        .key("repo-overview-prs-queue"),
    );
    card = card.child(header);

    if loading {
        return card.child(
            row()
                .key("repo-overview-prs-loading")
                .gap(8.0)
                .center_y()
                .padding(8.0)
                .child(Spinner::new().size(13.0).build(k))
                .child(
                    text("Loading cached pull requests…")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                ),
        );
    }
    if prs.is_empty() {
        return card.child(
            row()
                .w_full()
                .padding(8.0)
                .gap(7.0)
                .center_y()
                .key("repo-overview-prs-empty")
                .child(icon(&icons::PULL_REQUEST, 13.0).color(k.c.icon_faint))
                .child(
                    text("No open pull requests")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                ),
        );
    }

    let mut list = col().w_full().gap(0.0);
    for pr in prs.iter().take(3) {
        let readiness = super::prs::pr_readiness(s, pr);
        let show_readiness = readiness.label != "Unknown";
        let updated = if pr.updated.trim().is_empty() {
            pr.created.as_str()
        } else {
            pr.updated.as_str()
        };
        let mut title_row = row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(icon(&icons::PULL_REQUEST, 13.0).color(tone_fg(k, readiness.tone)))
            .child(
                text(format!("#{}", pr.id))
                    .font(k.ty.mono)
                    .color(k.c.text_faint),
            )
            .child(text("·").font(k.ty.ui).color(k.c.text_faint))
            .child(
                text(pr.title.clone())
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .help(pr.title.clone()),
            );
        if show_readiness {
            title_row = title_row.child(
                badge(k, readiness.label.clone(), readiness.tone)
                    .key(format!("repo-overview-readiness-{}", pr.id))
                    .help(readiness.help.clone()),
            );
        }
        let row = col()
            .w_full()
            .gap(2.0)
            .py(7.0)
            .px(5.0)
            .radius(k.radius.sm)
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
            .child(title_row)
            .child(
                row()
                    .w_full()
                    .gap(5.0)
                    .center_y()
                    .child(
                        text(pr.author.clone())
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .max_w(150.0)
                            .truncate(),
                    )
                    .child(text("·").font(k.ty.small).color(k.c.text_faint))
                    .child(
                        text(format!("updated {}", relative_time(updated)))
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .help(updated.to_string()),
                    ),
            );
        let target = (*pr).clone();
        list = list.child(
            k.interactive(row)
                .key(format!("repo-overview-pr-{}", pr.id))
                .help("Open this pull request in the repository workspace")
                .on_press(move |s: &mut State| s.open_repo_pr(&target))
                .focusable(true)
                .focus_fill(k.c.hover)
                .no_focus_ring(),
        );
    }
    card = card.child(list);
    if prs.len() > 3 {
        card = card.child(
            text(format!(
                "Showing 3 of {} open pull requests. View the queue for all.",
                prs.len()
            ))
            .font(k.ty.small)
            .color(k.c.text_faint),
        );
    }
    card
}

/// The file browser fills the window below the topbar. The extra points cover the Files toolbar,
/// page padding, gaps and bottom padding; the card is omitted from the shell's page scroller so
/// its tree and preview can own the wheel.
fn repo_files_height(viewport_height: f32) -> f32 {
    const CHROME_ABOVE_AND_BELOW: f32 = 232.0;
    (viewport_height - CHROME_ABOVE_AND_BELOW).clamp(240.0, 760.0)
}

fn repo_files_card(s: &State, k: &Kit, repo: &Repo, compact: bool, viewport_height: f32) -> El {
    let explorer = s.repo_explorer(repo);
    let mut card = padded_card(k).w_full().gap(10.0).key("repo-explorer");

    let Some(explorer) = explorer else {
        return card.child(loading_state(k, "Loading repository files…"));
    };

    card = card.child(repo_files_toolbar(k, repo, explorer, compact));
    if explorer.picker_open {
        card = card.child(explorer_ref_picker(s, k, repo, explorer));
    }

    let height = repo_files_height(viewport_height);
    let tree_width = if compact { 260.0 } else { 340.0 };
    card.child(
        row()
            .w_full()
            .h(height)
            .items_stretch()
            .child(explorer_tree(k, repo, explorer).w(tree_width))
            .child(explorer_preview(k, repo, explorer).grow(1.0).min_w(0.0)),
    )
}

/// The Files-mode toolbar owns the branch/tag picker, file search, visible count and refresh
/// action. It replaces the old repository tab row; the tree and preview keep the master-detail
/// layout below it.
fn repo_files_toolbar(k: &Kit, repo: &Repo, explorer: &RepoExplorerState, compact: bool) -> El {
    let query = explorer.search.text.trim().to_ascii_lowercase();
    let tree = explorer.visible_rows_matching(&query);
    let count = tree.rows.iter().filter(|row| row.selectable()).count();
    let repo_key = repo.key();
    let search_repo = repo.clone();
    let mut bar = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .key("repo-files-toolbar")
        .child(section_label(k, "Files"))
        .child(explorer_ref_trigger(k, repo, explorer, compact))
        .child(
            el().grow(1.0).min_w(100.0).child(
                TextInput::new(&explorer.search)
                    .label("Search files")
                    .placeholder("Search files…")
                    .leading_icon(&icons::SEARCH)
                    .clear_button()
                    .width(None)
                    .height(28.0)
                    .on_edit(move |s: &mut State| {
                        &mut s.repo_explorer.entry(repo_key.clone()).or_default().search
                    })
                    .on_change(move |s: &mut State, _: &mut rune::Tx| {
                        // Typing is an explicit user action; the walk itself runs through worker
                        // requests and the poll path, never during render.
                        s.update_repo_explorer_search(&search_repo);
                    })
                    .build(k)
                    .key("repo-explorer-search"),
            ),
        )
        .child(
            text(format!(
                "{count} {}",
                if count == 1 { "item" } else { "items" }
            ))
            .font(k.ty.small)
            .color(k.c.text_faint)
            .max_w(90.0)
            .truncate()
            .key("repo-explorer-count"),
        );
    if explorer.root().is_some_and(|root| root.loading) || explorer.search_is_searching() {
        bar = bar.child(Spinner::new().size(11.0).build(k));
    }
    bar.child(
        IconButton::new(&icons::REFRESH)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .help("Reload the repository tree")
            .on_press({
                let repo = repo.clone();
                move |s: &mut State| s.refresh_repo_explorer(&repo)
            })
            .build(k)
            .key("repo-explorer-refresh"),
    )
}

fn explorer_ref_trigger(k: &Kit, repo: &Repo, explorer: &RepoExplorerState, compact: bool) -> El {
    let reference = explorer.reference.as_ref();
    let default_branch = repo.default_branch.as_str();
    let is_default = reference.is_some_and(|reference| {
        reference.kind == RepoRefKind::Branch && reference.name == default_branch
    });
    let repo = repo.clone();
    let mut trigger = row()
        .h(26.0)
        .px(8.0)
        .gap(6.0)
        .center()
        .radius(k.radius.md)
        .border(1.0, k.c.border_base)
        .fill(k.c.layer_01);
    trigger = match reference {
        Some(reference) => trigger
            .child(
                icon(
                    if reference.kind == RepoRefKind::Branch {
                        &icons::BRANCH
                    } else {
                        &icons::TAG
                    },
                    12.0,
                )
                .color(k.c.icon_faint),
            )
            .child(
                text(reference.name.clone())
                    .font(k.ty.small_medium)
                    .color(k.c.text_base)
                    .max_w(if compact { 128.0 } else { 210.0 })
                    .truncate(),
            )
            .child(
                text(reference.kind.label())
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            ),
        None => trigger
            .child(icon(&icons::BRANCH, 12.0).color(k.c.icon_faint))
            .child(
                text("Choose a branch or tag")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted),
            ),
    };
    if is_default {
        trigger = trigger.child(badge(k, "default", Tone::Muted));
    }
    trigger = trigger.child(
        icon(
            if explorer.picker_open {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_RIGHT
            },
            11.0,
        )
        .color(k.c.icon_faint),
    );
    let help = reference.map_or_else(
        || "Choose a branch or tag".to_string(),
        |reference| format!("{} · choose another branch or tag", reference.label()),
    );
    k.interactive(trigger)
        .key("repo-explorer-ref-toggle")
        .help(help)
        .on_press_tx(move |s: &mut State, tx: &mut rune::Tx| {
            if s.toggle_repo_explorer_picker(&repo) {
                tx.focus("repo-explorer-ref-filter", false);
            } else {
                tx.blur();
            }
        })
}

fn explorer_ref_picker(s: &State, k: &Kit, repo: &Repo, explorer: &RepoExplorerState) -> El {
    const REF_ROW_CAP: usize = 60;
    let query = explorer.picker_filter.text.trim().to_ascii_lowercase();
    let branches = s.repo_branches.get(&crate::state::branch_key(
        &repo.org_url,
        &repo.project,
        &repo.name,
    ));
    let tags = s.repo_tags.get(&repo.key());
    let active = explorer.reference.as_ref();
    let mut body = col().w_full().gap(2.0);
    let mut any = false;

    if branches.is_some_and(|state| state.loading && state.branches.is_empty()) {
        body = body.child(
            row()
                .w_full()
                .h(24.0)
                .px(6.0)
                .gap(6.0)
                .center_y()
                .child(Spinner::new().size(11.0).build(k))
                .child(
                    text("Loading branches…")
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        );
    } else if let Some(error) = branches.and_then(|state| state.error.as_deref()) {
        body = body.child(
            text(format!("Branches unavailable: {error}"))
                .font(k.ty.small)
                .color(k.c.warning.fg)
                .padding(6.0),
        );
    } else if let Some(branches) = branches {
        let mut matches = branches
            .branches
            .iter()
            .filter(|branch| query.is_empty() || branch.to_ascii_lowercase().contains(&query));
        let mut rows = Vec::new();
        for branch in matches.by_ref().take(REF_ROW_CAP) {
            rows.push(branch.clone());
        }
        let remaining = branches
            .branches
            .iter()
            .filter(|branch| query.is_empty() || branch.to_ascii_lowercase().contains(&query))
            .count()
            .saturating_sub(rows.len());
        if !rows.is_empty() {
            any = true;
            body = body.child(ref_group_header(k, "Branches", rows.len()));
            for branch in rows {
                let is_default = branch == repo.default_branch;
                body = body.child(explorer_ref_row(
                    k,
                    repo,
                    RepoRefKind::Branch,
                    &branch,
                    active,
                    is_default,
                ));
            }
            if remaining > 0 {
                body = body.child(
                    text(format!("{remaining} more · keep typing to narrow"))
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .padding(6.0),
                );
            }
        }
    }

    if tags.is_some_and(|state| state.loading && state.tags.is_empty()) {
        body = body.child(
            row()
                .w_full()
                .h(24.0)
                .px(6.0)
                .gap(6.0)
                .center_y()
                .child(Spinner::new().size(11.0).build(k))
                .child(text("Loading tags…").font(k.ty.small).color(k.c.text_faint)),
        );
    } else if let Some(error) = tags.and_then(|state| state.error.as_deref()) {
        body = body.child(
            text(format!("Tags unavailable: {error}"))
                .font(k.ty.small)
                .color(k.c.warning.fg)
                .padding(6.0),
        );
    } else if let Some(tags) = tags {
        let mut rows = Vec::new();
        for tag in tags
            .tags
            .iter()
            .filter(|tag| query.is_empty() || tag.name.to_ascii_lowercase().contains(&query))
            .take(REF_ROW_CAP)
        {
            rows.push(tag.name.clone());
        }
        let remaining = tags
            .tags
            .iter()
            .filter(|tag| query.is_empty() || tag.name.to_ascii_lowercase().contains(&query))
            .count()
            .saturating_sub(rows.len());
        if !rows.is_empty() {
            any = true;
            body = body.child(ref_group_header(k, "Tags", rows.len()));
            for tag in rows {
                body = body.child(explorer_ref_row(
                    k,
                    repo,
                    RepoRefKind::Tag,
                    &tag,
                    active,
                    false,
                ));
            }
            if remaining > 0 {
                body = body.child(
                    text(format!("{remaining} more · keep typing to narrow"))
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .padding(6.0),
                );
            }
        }
    }

    if !any
        && !branches.is_some_and(|state| state.loading)
        && !tags.is_some_and(|state| state.loading)
    {
        body = body.child(
            text(if query.is_empty() {
                "No branches or tags found."
            } else {
                "No branches or tags match this filter."
            })
            .font(k.ty.small)
            .color(k.c.text_muted)
            .padding(6.0),
        );
    }

    let body = highlight_filter_matches(
        body,
        k,
        &[explorer.picker_filter.text.as_str()],
        "filter-hit-repo-refs",
    );
    col()
        .key("repo-explorer-ref-picker")
        .w_full()
        .padding(10.0)
        .gap(8.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            TextInput::new(&explorer.picker_filter)
                .label("Find a branch or tag")
                .placeholder("Filter branches and tags…")
                .leading_icon(&icons::SEARCH)
                .clear_button()
                .width(None)
                .height(30.0)
                .on_edit({
                    let repo_key = repo.key();
                    move |s: &mut State| {
                        &mut s
                            .repo_explorer
                            .entry(repo_key.clone())
                            .or_default()
                            .picker_filter
                    }
                })
                .build(k)
                .key("repo-explorer-ref-filter"),
        )
        .child(
            col()
                .w_full()
                .max_h(214.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(10.0)
                .child(body)
                .scroll_bar(k),
        )
}

fn ref_group_header(k: &Kit, label: &str, count: usize) -> El {
    row()
        .w_full()
        .h(22.0)
        .px(6.0)
        .center_y()
        .child(section_label(k, label))
        .child(el().grow(1.0))
        .child(
            text(count.to_string())
                .font(k.ty.small)
                .color(k.c.text_faint),
        )
}

fn explorer_ref_row(
    k: &Kit,
    repo: &Repo,
    kind: RepoRefKind,
    name: &str,
    active: Option<&crate::explorer::RepoRef>,
    is_default: bool,
) -> El {
    let selected = active.is_some_and(|reference| reference.kind == kind && reference.name == name);
    let repo = repo.clone();
    let chosen = name.to_string();
    let key = format!(
        "repo-explorer-{}-{name}",
        if kind == RepoRefKind::Branch {
            "branch"
        } else {
            "tag"
        }
    );
    k.interactive(
        row()
            .w_full()
            .h(28.0)
            .px(7.0)
            .gap(7.0)
            .center_y()
            .radius(k.radius.sm)
            .fill(if selected {
                selection_fill(k)
            } else {
                Color::TRANSPARENT
            })
            .child(
                icon(
                    if kind == RepoRefKind::Branch {
                        &icons::BRANCH
                    } else {
                        &icons::TAG
                    },
                    12.0,
                )
                .color(if selected {
                    k.c.icon_accent
                } else {
                    k.c.icon_faint
                }),
            )
            .child(
                text(name.to_string())
                    .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                    .color(if selected {
                        k.c.text_base
                    } else {
                        k.c.text_muted
                    })
                    .grow(1.0)
                    .truncate(),
            )
            .child(if is_default {
                text("default").font(k.ty.small).color(k.c.text_faint)
            } else {
                el()
            }),
    )
    .key(key)
    .help(format!(
        "Browse {} {}",
        kind.label().to_ascii_lowercase(),
        name
    ))
    .on_press_tx(move |s: &mut State, tx: &mut rune::Tx| {
        s.select_repo_explorer_ref(&repo, kind, &chosen);
        tx.blur();
    })
}

fn explorer_tree(k: &Kit, repo: &Repo, explorer: &RepoExplorerState) -> El {
    let query = explorer.search.text.trim().to_ascii_lowercase();
    let tree = explorer.visible_rows_matching(&query);
    let root = explorer.root();
    let mut search_status = col().w_full();
    if !query.is_empty() {
        if explorer.search_is_searching() {
            search_status = search_status.child(
                row()
                    .w_full()
                    .px(10.0)
                    .py(5.0)
                    .gap(7.0)
                    .center_y()
                    .fill(k.c.layer_01)
                    .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
                    .key("repo-explorer-search-progress")
                    .child(Spinner::new().size(11.0).build(k))
                    .child(
                        text(format!(
                            "Searching unopened folders… {} requested",
                            explorer.search_requests()
                        ))
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .grow(1.0)
                        .truncate(),
                    ),
            );
        } else if explorer.search_capped() {
            search_status = search_status.child(
                row()
                    .w_full()
                    .px(10.0)
                    .py(5.0)
                    .gap(7.0)
                    .center_y()
                    .fill(k.c.layer_01)
                    .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
                    .key("repo-explorer-search-limit")
                    .child(icon(&icons::WARNING, 11.0).color(k.c.warning.fg))
                    .child(
                        text(format!(
                            "Search stopped after {} folders. Some folders were not searched.",
                            explorer.search_requests()
                        ))
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .grow(1.0)
                        .wrap(),
                    ),
            );
        }
    }

    let body = if explorer.reference.is_none() {
        compact_notice(
            k,
            "No branches or tags",
            "This repository has no branch or tag to browse yet.",
        )
    } else if root.is_none() || root.is_some_and(|root| root.loading && root.entries.is_empty()) {
        row()
            .w_full()
            .padding(14.0)
            .gap(9.0)
            .center_y()
            .key("repo-explorer-loading")
            .child(Spinner::new().size(13.0).build(k))
            .child(
                text("Loading files…")
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            )
    } else if let Some(error) = root.and_then(|root| root.error.as_deref())
        && root.is_some_and(|root| root.entries.is_empty())
    {
        col()
            .w_full()
            .padding(10.0)
            .gap(8.0)
            .key("repo-explorer-error")
            .child(banner(k, Tone::Danger, "Could not load files", error, None))
            .child(
                Button::new("Retry")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press({
                        let repo = repo.clone();
                        move |s: &mut State| s.refresh_repo_explorer(&repo)
                    })
                    .build(k)
                    .key("repo-explorer-retry"),
            )
    } else if root.is_some_and(|root| root.loaded && root.entries.is_empty()) {
        col()
            .w_full()
            .key("repo-explorer-empty")
            .child(compact_notice(
                k,
                "This folder is empty",
                "There are no files at the selected ref.",
            ))
    } else if !query.is_empty() && tree.rows.is_empty() && !explorer.search_is_searching() {
        let detail = if explorer.search_capped() {
            format!(
                "Searched {} folders before the budget was reached. Some folders were not searched.",
                explorer.search_requests()
            )
        } else if explorer.search_requests() > 0 {
            format!(
                "Searched {} folders at this ref. Try a different search.",
                explorer.search_requests()
            )
        } else {
            "Try a different search.".to_string()
        };
        col()
            .w_full()
            .key("repo-explorer-search-empty")
            .child(compact_notice(k, "No matching files", &detail))
    } else {
        let mut rows = col().w_full().gap(0.0).py(4.0);
        for row in &tree.rows {
            rows = rows.child(explorer_tree_row(
                k,
                repo,
                row,
                explorer.selected.as_deref() == Some(row.path.as_str()),
            ));
        }
        if tree.truncated {
            rows = rows.child(
                text(format!(
                    "Showing the first {} rows. Collapse a folder to narrow the tree.",
                    crate::explorer::MAX_VISIBLE_ROWS
                ))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .padding(10.0),
            );
        }
        if let Some(root) = root
            && root.truncated
        {
            rows = rows.child(
                text(format!(
                    "This folder has more than {} entries.",
                    crate::explorer::MAX_TREE_ENTRIES_PER_DIR
                ))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .padding(10.0),
            );
        }
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(10.0)
            .child(rows)
            .scroll_bar(k)
            .key("repo-explorer-tree-scroll")
    };
    let body = highlight_filter_matches(body, k, &[query.as_str()], "filter-hit-repo-explorer");
    focus_list(
        col()
            .key("repo-explorer-tree")
            .w_full()
            .h_full()
            .min_h(0.0)
            .border_sides([0.0, 1.0, 0.0, 0.0], k.c.border_muted)
            .child(search_status)
            .child(el().w_full().grow(1.0).min_h(0.0).child(body)),
        "Repository files",
    )
}

fn explorer_tree_row(k: &Kit, repo: &Repo, item: &ExplorerRow, selected: bool) -> El {
    let mut line = row()
        .w_full()
        .min_h(26.0)
        .pl(6.0 + item.depth as f32 * 14.0)
        .pr(6.0)
        .gap(5.0)
        .center_y()
        .radius(k.radius.sm)
        .fill(if selected {
            selection_fill(k)
        } else {
            Color::TRANSPARENT
        });
    match &item.status {
        ExplorerRowStatus::Loading => {
            line = line
                .key(format!("repo-explorer-loading-{}", item.path))
                .child(Spinner::new().size(11.0).build(k))
                .child(text("Loading…").font(k.ty.small).color(k.c.text_faint));
            return line;
        }
        ExplorerRowStatus::Error(error) => {
            line = line
                .key(format!("repo-explorer-error-{}", item.path))
                .child(icon(&icons::WARNING, 12.0).color(k.c.warning.fg))
                .child(
                    text("Could not load this folder")
                        .font(k.ty.small)
                        .color(k.c.warning.fg)
                        .grow(1.0)
                        .truncate()
                        .help(error.clone()),
                );
            return line;
        }
        ExplorerRowStatus::Empty => {
            line = line
                .key(format!("repo-explorer-empty-{}", item.path))
                .child(icon(&icons::FOLDER, 12.0).color(k.c.icon_faint))
                .child(text("Empty folder").font(k.ty.small).color(k.c.text_faint));
            return line;
        }
        ExplorerRowStatus::Entry => {}
    }

    line = line.child(
        icon(
            if item.is_folder {
                if item.expanded {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                }
            } else {
                &icons::CHEVRON_RIGHT
            },
            9.0,
        )
        .color(if item.is_folder {
            k.c.icon_faint
        } else {
            Color::TRANSPARENT
        }),
    );
    if item.is_folder {
        line = line.child(icon(&icons::FOLDER, 13.0).color(if selected {
            k.c.icon_accent
        } else {
            k.c.icon_faint
        }));
    } else {
        line = line.child(file_badge(k, &item.path));
    }
    line = line.child(
        text(item.name.clone())
            .font(k.ty.ui)
            .color(if selected {
                k.c.text_base
            } else {
                k.c.text_muted
            })
            .grow(1.0)
            .truncate()
            .help(item.path.clone()),
    );

    let key = format!(
        "repo-explorer-{}-{}",
        if item.is_folder { "folder" } else { "file" },
        item.path
    );
    let path = item.path.clone();
    let repo = repo.clone();
    let is_folder = item.is_folder;
    let help = if is_folder {
        if item.expanded {
            format!("Collapse {}", item.path)
        } else {
            format!("Expand {}", item.path)
        }
    } else {
        format!("Preview {}", item.path)
    };
    let focus_path = item.path.clone();
    let focus_repo = repo.clone();
    let focus_is_folder = is_folder;
    k.interactive(line)
        .key(key)
        .help(help)
        .on_press(move |s: &mut State| {
            if is_folder {
                s.toggle_repo_explorer_folder(&repo, &path);
            } else {
                s.select_repo_explorer_file(&repo, &path);
            }
        })
        .on_focus_change(move |s: &mut State, focused: bool, _: &mut rune::Tx| {
            // The focus group moves focus with the arrow keys without pressing the row. Make
            // the selection follow keyboard focus so stepping the tree updates the preview and
            // stays in sync with the highlighted row, without toggling a folder on every step.
            if focused {
                if focus_is_folder {
                    s.ensure_repo_explorer(&focus_repo).selected = Some(focus_path.clone());
                } else {
                    s.select_repo_explorer_file(&focus_repo, &focus_path);
                }
            }
        })
        .focusable(true)
        .focus_selected(selected)
        .focus_fill(k.c.hover)
        .no_focus_ring()
}

fn explorer_preview(k: &Kit, repo: &Repo, explorer: &RepoExplorerState) -> El {
    let Some(selected) = explorer.selected.as_deref() else {
        return col()
            .key("repo-explorer-preview")
            .w_full()
            .h_full()
            .min_h(0.0)
            .border_sides([0.0, 0.0, 0.0, 1.0], k.c.border_muted)
            .child(
                empty_state(
                    k,
                    &icons::FILE,
                    "Select a file",
                    "Folders expand a level at a time. File content is fetched only when you select it.",
                    None,
                )
                .key("repo-explorer-preview-empty"),
            );
    };

    let entry = explorer.entry(selected);
    let is_folder = entry.is_some_and(|entry| entry.is_folder);
    let find_hits = explorer.find_hits();
    let mut header = row()
        .w_full()
        .min_h(36.0)
        .px(12.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .child(
            text(selected.to_string())
                .font(k.ty.mono)
                .color(k.c.text_base)
                .grow(1.0)
                .truncate()
                .help(selected.to_string()),
        );
    if !is_folder {
        header = header.child(file_badge(k, selected));
    }
    let content = explorer.content(selected);
    let size = entry.and_then(|entry| entry.size);
    let mut meta = row().gap(8.0).center_y();
    if let Some(content) = content {
        meta = meta.child(explorer_file_meta(k, content, size));
    } else if let Some(size) = size {
        meta = meta.child(
            text(diff::human_size(size as usize))
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    header = header.child(meta);
    if !is_folder {
        header = header.child(
            IconButton::new(&icons::REFRESH)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Reload this file")
                .on_press({
                    let repo = repo.clone();
                    let path = selected.to_string();
                    move |s: &mut State| {
                        if let Some(explorer) = s.repo_explorer.get_mut(&repo.key()) {
                            explorer.files.remove(&path);
                            explorer.file_errors.remove(&path);
                            explorer.loading_files.remove(&path);
                        }
                        s.select_repo_explorer_file(&repo, &path);
                    }
                })
                .build(k)
                .key("repo-explorer-file-refresh"),
        );
    }

    let body = if is_folder {
        compact_notice(
            k,
            "Folder selected",
            "Choose a file below it to preview its contents.",
        )
    } else if explorer.is_loading_file(selected) {
        loading_state(k, "Loading file…").key("repo-explorer-file-loading")
    } else if let Some(error) = explorer.file_error(selected) {
        banner(k, Tone::Danger, "Could not load this file", error, None)
            .padding(14.0)
            .key("repo-explorer-file-error")
    } else if let Some(content) = content {
        explorer_file_body(k, selected, content, &find_hits, &explorer.find)
    } else {
        compact_notice(
            k,
            "File not loaded",
            "Select this file again to load its bounded preview.",
        )
    };

    let header = if explorer.find.open {
        col()
            .w_full()
            .child(header)
            .child(find_ui::repo_bar(k, repo, explorer, &find_hits))
    } else {
        header
    };
    col()
        .key("repo-explorer-preview")
        .w_full()
        .h_full()
        .min_h(0.0)
        .border_sides([0.0, 0.0, 0.0, 1.0], k.c.border_muted)
        .child(header)
        .child(el().w_full().grow(1.0).min_h(0.0).child(body))
}

fn explorer_file_meta(k: &Kit, content: &FileContent, size: Option<u64>) -> El {
    let label = if content.binary {
        "binary".to_string()
    } else if content.too_large {
        "too large".to_string()
    } else if content.missing {
        "unavailable".to_string()
    } else if let Some(text) = &content.text {
        let lines = text.lines().count();
        format!("{lines} line{}", if lines == 1 { "" } else { "s" })
    } else {
        "no preview".to_string()
    };
    let mut row = row()
        .gap(6.0)
        .center_y()
        .child(text(label).font(k.ty.small).color(k.c.text_faint));
    if let Some(size) = size {
        row = row.child(
            text(diff::human_size(size as usize))
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    row
}

fn explorer_file_body(
    k: &Kit,
    path: &str,
    content: &FileContent,
    find_hits: &crate::find::FindHits,
    find: &crate::find::FindState,
) -> El {
    if content.binary {
        return empty_state(
            k,
            &icons::WARNING,
            "Binary file",
            content
                .note
                .as_deref()
                .unwrap_or("This file is not text and has no preview."),
            None,
        );
    }
    if content.too_large {
        return empty_state(
            k,
            &icons::WARNING,
            "File too large",
            content
                .note
                .as_deref()
                .unwrap_or("This file is too large to preview."),
            None,
        );
    }
    if content.missing {
        return empty_state(
            k,
            &icons::WARNING,
            "File unavailable",
            content
                .note
                .as_deref()
                .unwrap_or("This file could not be read at the selected ref."),
            None,
        );
    }
    let Some(text) = content.text.as_deref() else {
        return compact_notice(k, "No preview", "This file has no text to display.");
    };
    if text.is_empty() {
        return compact_notice(k, "Empty file", "This file has no content.");
    }
    code_preview(k, path, text, find_hits, find)
}

fn code_preview(
    k: &Kit,
    path: &str,
    source: &str,
    find_hits: &crate::find::FindHits,
    find_state: &crate::find::FindState,
) -> El {
    let find_lines = find_ui::line_map(&find_hits.hits, 0);
    let find = SourceFind {
        hits: &find_lines,
        active: if find_state.open {
            find_state.active
        } else {
            None
        },
        key_prefix: "repo-find-hit",
    };
    let (lines, truncated) = source_text_lines_with_annotations(
        k,
        path,
        source,
        false,
        "",
        |_| None,
        |_| None,
        Some(&find),
    );
    let lines = lines.key("repo-explorer-preview-text");

    let mut panel = col().w_full().h_full().min_h(0.0);
    if truncated {
        panel = panel.child(
            banner(
                k,
                Tone::Info,
                "Preview truncated",
                &format!(
                    "Showing the first {} lines. The rest is not rendered.",
                    MAX_PREVIEW_LINES
                ),
                None,
            )
            .mx(10.0)
            .mt(8.0),
        );
    }
    panel.child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(14.0)
            .on_scroll_offset(find_state.watch_scroll())
            .child(lines)
            .key("repo-explorer-preview-scroll")
            .scroll_bar_styled(
                rune_kit::ScrollBarStyle::from_kit(k)
                    .always_visible()
                    .width(4.0)
                    .hover_width(6.0)
                    .thumb(k.c.border_strong)
                    .thumb_hover(k.c.text_muted),
            ),
    )
}

pub(super) fn compact_notice(k: &Kit, title: &str, body: &str) -> El {
    col()
        .w_full()
        .padding(18.0)
        .gap(4.0)
        .center()
        .child(text(title).font(k.ty.ui_medium).color(k.c.text_base))
        .child(
            text(body)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .max_w(360.0)
                .center()
                .wrap(),
        )
}

fn repo_pr_filter_chips(s: &State, k: &Kit, open_count: usize, merged_count: usize) -> El {
    let mut filters = row().gap(5.0).flex_wrap().center_y();
    for filter in RepoPrFilter::ALL {
        let count = match filter {
            RepoPrFilter::All => open_count + merged_count,
            RepoPrFilter::Open => open_count,
            RepoPrFilter::Merged => merged_count,
        };
        let key = match filter {
            RepoPrFilter::All => "repo-pr-filter-all",
            RepoPrFilter::Open => "repo-pr-filter-open",
            RepoPrFilter::Merged => "repo-pr-filter-merged",
        };
        filters = filters.child(
            chip(
                k,
                format!("{} {}", filter.label(), count),
                s.repo_pr_filter == filter,
                move |s: &mut State| s.repo_pr_filter = filter,
            )
            .key(key),
        );
    }
    filters
}

fn repo_pr_row(s: &State, k: &Kit, pr: &PullRequest, selected: bool, merged: bool) -> El {
    let activity = s.pr_activity_kind(pr);
    let icon = if merged {
        icon(&icons::CHECK, 12.0).color(k.c.success.fg)
    } else {
        icon(&icons::PULL_REQUEST, 12.0).color(tone_fg(k, pr_tone(pr)))
    };
    let meta = if merged {
        format!(
            "{} · merged {}",
            pr.author,
            relative_time(pr.activity_time())
        )
    } else {
        format!("{} · opened {}", pr.author, relative_time(&pr.created))
    };
    let mut title = row().w_full().gap(6.0).center_y().child(icon).child(
        text(pr.title.clone())
            .font(k.ty.ui)
            .color(k.c.text_base)
            .grow(1.0)
            .truncate(),
    );
    if let Some(kind) = activity {
        let label = if merged && kind == PrActivityKind::New {
            "Unread"
        } else {
            kind.label()
        };
        title = title.child(badge(k, label, activity_tone(kind)).key(kind.badge_key(pr)));
    }
    let mut content = col()
        .w_full()
        .padding(8.0)
        .gap(1.0)
        .radius(k.radius.sm)
        .border(
            1.0,
            if selected {
                k.c.border_active.alpha(0.45)
            } else {
                rune::Color::TRANSPARENT
            },
        )
        .fill(if selected {
            selection_fill(k)
        } else {
            rune::Color::TRANSPARENT
        })
        .child(title)
        .child(text(meta).font(k.ty.small).color(k.c.text_muted).truncate());
    if let Some(jira) = super::prs::jira_pr_details(s, k, pr) {
        content = content.child(jira);
    }
    let pr = pr.clone();
    k.interactive(content)
        .key(if merged {
            format!("repo-merged-pr-{}", pr.id)
        } else {
            format!("repo-open-pr-{}", pr.id)
        })
        .on_press(move |s: &mut State| s.open_repo_pr(&pr))
        .focusable(true)
        .focus_selected(selected)
        .focus_fill(k.c.hover)
        .no_focus_ring()
}

/// The wide repository diff workspace keeps the same queue column and splitter as PR detail.
/// Compact layouts keep the existing master-detail behaviour: the diff owns the content and the
/// queue is reached through the left-edge queue rail.
pub(crate) fn diff_workspace(s: &State, k: &Kit, compact: bool, layers: &mut Vec<El>) -> El {
    let detail = super::prs::diff_shell(s, k, compact, layers);
    let Some(repo) = s.selected_repo_ref() else {
        return col().w_full().grow(1.0).min_h(0.0).child(detail);
    };
    let snapshot = s.snapshot(&repo.org_url, &repo.project);
    let open: Vec<&PullRequest> = snapshot
        .map(|snap| {
            snap.prs_open
                .iter()
                .filter(|pr| pr.repo == repo.name)
                .collect()
        })
        .unwrap_or_default();
    let merged: Vec<&PullRequest> = snapshot
        .map(|snap| {
            snap.prs_merged
                .iter()
                .filter(|pr| pr.repo == repo.name)
                .collect()
        })
        .unwrap_or_default();
    if compact || s.repo_pr_list_collapsed {
        return row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .items_stretch()
            .child(repo_pr_queue_rail(s, k, compact))
            .child(detail.grow(1.0).min_w(0.0));
    }
    let list = repo_pr_list_card(s, k, repo, &open, &merged, compact);
    row()
        .key("repo-diff-workspace")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_stretch()
        .child(list.w(s.repo_pr_list_width))
        .child(repo_pr_splitter(k))
        .child(detail.grow(1.0).min_w(0.0))
}

/// The slim left-edge queue handle. It replaces the old topbar back-to-queue button and toggle:
/// the list's own × hides the pane, and this rail brings it back. At compact widths it returns
/// to the master list because there is no side-by-side pane to reopen.
fn repo_pr_queue_rail(s: &State, k: &Kit, compact: bool) -> El {
    let count = s
        .selected_repo_ref()
        .map(|repo| {
            s.snapshot(&repo.org_url, &repo.project)
                .map_or(0, |snapshot| snapshot.open_prs_for_repo(&repo.name))
        })
        .unwrap_or(0);
    k.interactive(
        col()
            .w(30.0)
            .h_full()
            .py(12.0)
            .gap(4.0)
            .items_center()
            .fill(k.c.layer_01)
            .border_sides([0.0, 0.0, 0.0, 1.0], k.c.border_muted)
            .child(icon(&icons::SIDEBAR, 13.0).color(k.c.icon_faint))
            .child(
                text(count.to_string())
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            ),
    )
    .key("repo-pr-queue-rail")
    .help(if compact {
        format!("Back to the repository pull-request queue ({count} open)")
    } else {
        format!("Show the pull-request queue ({count} open)")
    })
    .on_press(move |s: &mut State| {
        if compact {
            s.close_pr();
        } else {
            s.toggle_repo_pr_list();
        }
    })
    .focusable(true)
    .focus_fill(k.c.hover)
    .no_focus_ring()
}

fn repo_pr_workspace(
    s: &State,
    k: &Kit,
    repo: &Repo,
    open: &[&PullRequest],
    merged: &[&PullRequest],
    compact: bool,
    layers: &mut Vec<El>,
) -> El {
    let selected = s.selected_pr.as_ref().and_then(|key| {
        open.iter()
            .chain(merged.iter())
            .find(|pr| pr.key() == *key)
            .copied()
    });
    let detail = match selected {
        Some(pr) => {
            if compact {
                super::prs::detail(s, k, pr, layers)
            } else {
                super::prs::detail_wide(s, k, pr, layers)
            }
        }
        None => padded_card(k).w_full().child(empty_state(
            k,
            &icons::PULL_REQUEST,
            "Select a pull request",
            "Choose an open or merged pull request to see its branches, reviewers, checks and Jira context.",
            None,
        )),
    };
    let list = repo_pr_list_card(s, k, repo, open, merged, compact);
    let body = if compact {
        // Narrow windows use a master-detail pattern: the picker or the selected PR, not both.
        if selected.is_some() {
            row()
                .w_full()
                .items_stretch()
                .child(repo_pr_queue_rail(s, k, true))
                .child(detail.grow(1.0).min_w(0.0))
        } else {
            col().w_full().gap(16.0).child(list)
        }
    } else {
        let show_list = !s.repo_pr_list_collapsed || selected.is_none();
        if show_list {
            row()
                .w_full()
                .items_stretch()
                .child(list.w(s.repo_pr_list_width))
                .child(repo_pr_splitter(k))
                .child(detail.grow(1.0).min_w(0.0))
        } else {
            row()
                .w_full()
                .items_stretch()
                .child(repo_pr_queue_rail(s, k, false))
                .child(detail.grow(1.0).min_w(0.0))
        }
    };
    // The topbar owns the repository context; queue visibility lives on the PR workspace's left
    // edge so the topbar does not mix navigation with layout controls.
    col().w_full().child(body)
}

fn repo_pr_splitter(k: &Kit) -> El {
    k.interactive(el().w(10.0).h_full().center().cursor(Cursor::ResizeColumn))
        .key("repo-pr-splitter")
        .help("Drag to resize the pull-request list")
        .on_drag(
            |s: &mut State, drag: &mut Drag, _: &mut rune::Tx| match drag.phase {
                Phase::Down => {
                    s.repo_pr_split_drag = Some(RepoPrSplitDrag {
                        start_x: drag.window_point()[0],
                        start_width: s.repo_pr_list_width,
                    });
                }
                Phase::Move => {
                    if let Some(active) = s.repo_pr_split_drag {
                        s.set_repo_pr_list_width(
                            active.start_width + drag.window_point()[0] - active.start_x,
                        );
                    }
                }
                Phase::Up => {
                    if let Some(active) = s.repo_pr_split_drag.take() {
                        s.set_repo_pr_list_width(
                            active.start_width + drag.window_point()[0] - active.start_x,
                        );
                        s.save_repo_pr_list_width();
                    }
                }
            },
        )
        .child(el().w(1.0).h_full().fill(k.c.border_muted))
}

fn repo_pr_list_card(
    s: &State,
    k: &Kit,
    repo: &Repo,
    open: &[&PullRequest],
    merged: &[&PullRequest],
    compact: bool,
) -> El {
    let open_rows = s.repo_pr_rows(repo, false);
    let merged_rows = s.repo_pr_rows(repo, true);
    let mut card = padded_card(k).w_full().gap(8.0).key("repo-pr-list");
    let mut header = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(card_title(k, "Repository pull requests").grow(1.0))
        .child(badge(
            k,
            (open.len() + merged.len()).to_string(),
            Tone::Accent,
        ));
    if !compact && s.selected_pr.is_some() {
        // The topbar toggle stays the persistent control; this header button makes the queue
        // directly dismissible from its own pane in PR detail and the wide diff.
        header = header.child(
            IconButton::new(&icons::CLOSE)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Close the pull-request queue")
                .on_press(|s: &mut State| s.toggle_repo_pr_list())
                .build(k)
                .key("repo-pr-list-close"),
        );
    }
    card = card.child(header);

    card = card.child(
        TextInput::new(&s.repo_pr_search)
            .label("Filter pull requests")
            .placeholder("Filter pull requests…")
            .width(None)
            .height(30.0)
            .leading_icon(&icons::SEARCH)
            .clear_button()
            .on_edit(|s: &mut State| &mut s.repo_pr_search)
            .build(k)
            .key("repo-pr-search"),
    );

    let mut filters = row()
        .w_full()
        .gap(5.0)
        .flex_wrap()
        .center_y()
        .child(repo_pr_filter_chips(s, k, open.len(), merged.len()));
    filters = filters.child(el().grow(1.0)).child(
        chip(k, s.repo_pr_sort.label(), false, |s: &mut State| {
            s.repo_pr_sort = s.repo_pr_sort.toggle();
        })
        .key("repo-pr-sort")
        .help(format!(
            "Sorted by {} · click to sort by {}",
            s.repo_pr_sort.label(),
            s.repo_pr_sort.toggle().label()
        )),
    );
    card = card.child(filters);

    let open_visible = s.repo_pr_filter.includes(false) && !open_rows.is_empty();
    let merged_visible = s.repo_pr_filter.includes(true) && !merged_rows.is_empty();

    if open_visible || merged_visible {
        let mut list = focus_list(
            col().w_full().gap(8.0).key("repo-pr-queue"),
            "Repository pull requests",
        );
        if open_visible {
            list = list.child(pr_section(s, k, "Open", &open_rows, false));
        }
        if merged_visible {
            if open_visible {
                list = list.child(divider(k));
            }
            list = list.child(pr_section(s, k, "Recently merged", &merged_rows, true));
        }
        card = card.child(
            col()
                .w_full()
                .max_h(if compact { 560.0 } else { 720.0 })
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(18.0)
                .child(list)
                .scroll_bar(k),
        );
    } else {
        let filtered =
            !s.repo_pr_search.text.trim().is_empty() || s.repo_pr_filter != RepoPrFilter::default();
        let mut empty = col()
            .w_full()
            .padding(12.0)
            .gap(6.0)
            .radius(k.radius.md)
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_muted)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(icon(&icons::PULL_REQUEST, 14.0).color(k.c.icon_faint))
                    .child(
                        text(if filtered {
                            "No pull requests match this filter."
                        } else {
                            "No pull requests cached for this repository yet."
                        })
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .grow(1.0)
                        .wrap(),
                    ),
            );
        if filtered {
            empty = empty.child(
                text_action(k, "Clear filters", k.c.text_accent, |s: &mut State| {
                    s.repo_pr_search = rune::TextEdit::default();
                    s.repo_pr_filter = RepoPrFilter::default();
                })
                .key("repo-pr-clear-filters"),
            );
        }
        card = card.child(empty);
    }

    card = card.child(divider(k)).child(
        text("j/k or Alt+↑/↓ to move between pull requests")
            .font(k.ty.small)
            .color(k.c.text_faint)
            .key("repo-pr-list-hint"),
    );
    // The queue applies each page/local term independently across a row's fields, so highlight
    // the terms rather than only the full phrase (which may span two fields).
    let queries: Vec<&str> = [
        s.repo_pr_search.text.as_str(),
        if s.selected_pr.is_none() {
            s.search.text.as_str()
        } else {
            ""
        },
    ]
    .into_iter()
    .flat_map(|text| text.split_whitespace())
    .collect();
    highlight_filter_matches(card, k, &queries, "filter-hit-repo-pr-queue")
}

fn pr_section(s: &State, k: &Kit, label: &str, prs: &[&PullRequest], merged: bool) -> El {
    let mut section = col().w_full().gap(2.0);
    section = section.child(
        row()
            .w_full()
            .center_y()
            .child(section_label(k, label).grow(1.0))
            .child(
                text(prs.len().to_string())
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            ),
    );
    for pr in prs {
        let pr = (*pr).clone();
        let selected = s.selected_pr.as_deref() == Some(pr.key().as_str());
        section = section.child(repo_pr_row(s, k, &pr, selected, merged));
    }
    section
}
