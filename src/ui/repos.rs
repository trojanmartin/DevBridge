//! Unified repository explorer with favourites and a detail pane.

use std::sync::Arc;

use rune::{Color, Cursor, Drag, El, ScrollSpec, SurfaceFit, col, el, icon, row, text};
use rune_kit::syntax::lang_for_path;
use rune_kit::{
    Button, ButtonVariant, CodeEditor, CodeView, ControlSize, CopyButton, IconButton,
    IconButtonVariant, Kit, ScrollBar, Spinner, SplitPane, TextInput,
};

use super::components::*;
use super::find as find_ui;
use super::prs::activity_tone;
use super::ref_picker::ref_picker;
use crate::diff::{self, FileContent};
use crate::explorer::{
    CODE_SEARCH_MIN_QUERY_CHARS, CommitChangeKind, ExplorerRow, ExplorerRowStatus,
    MAX_CODE_SEARCH_RESULTS, MAX_PREVIEW_LINES, RepoBranchesState, RepoBranchesTab, RepoCodeMatch,
    RepoCodeSearchMode, RepoCodeSearchState, RepoCommit, RepoCommitChange, RepoCommitsState,
    RepoExplorerState, RepoRef, RepoRefKind,
};
use crate::icons;
use crate::model::{PullRequest, Repo, RepoTag, relative_time};
use crate::state::{
    DiffLayout, PrActivityKind, REPO_HISTORY_COMPACT_MIN_DETAIL, REPO_HISTORY_COMPACT_MIN_LIST,
    REPO_HISTORY_COMPACT_RATIO_DEFAULT, REPO_HISTORY_DETAIL_MIN_WIDTH, REPO_HISTORY_WIDTH_DEFAULT,
    REPO_HISTORY_WIDTH_MAX, REPO_HISTORY_WIDTH_MIN, REPO_PR_LIST_WIDTH_MAX, REPO_PR_LIST_WIDTH_MIN,
    REPO_PREVIEW_MIN_WIDTH, REPO_TREE_WIDTH_MIN, RepoCommitMenu, RepoFilesView, RepoMode,
    RepoPrFilter, RepoPrHistoryTrack, RepoPrStatus, RepoTab, RepoWriteKind, State,
};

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
        None if projects.is_empty() => page.child(padded_card(k).w_full().child(empty_state(
            k,
            &icons::REPO,
            "No repositories yet",
            "Connect an organization from the sidebar to load its repositories.",
            None,
        ))),
        None => page.child(padded_card(k).w_full().child(empty_state(
            k,
            &icons::REPO,
            "No repository selected",
            "Choose a repository in the sidebar to browse its files on any branch or tag.",
            None,
        ))),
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
        RepoMode::Files => repo_files_card(s, k, repo, compact, viewport_height),
        RepoMode::PullRequests => repo_pr_workspace(s, k, repo, compact, layers),
    };
    // The flat tab row is the repository workspace's one navigation surface. It stays measured
    // at the top of every tab, including while a repository PR is open.
    col()
        .w_full()
        .gap(8.0)
        .child(repo_workspace_tabs(s, k))
        .child(content)
}

/// The one flat repository workspace tab strip shared by Browse, History, Refs and Pull
/// requests. It also stays rendered above the full-height diff and conflicts workspaces.
pub(crate) fn repo_workspace_tabs(s: &State, k: &Kit) -> El {
    let current = s.repo_tab();
    let mut tabs = page_tab_strip(k)
        .key("repo-workspace-tabs")
        .role("tablist")
        .label("Repository workspace");
    for tab in RepoTab::ALL {
        tabs = tabs.child(
            page_tab(
                k,
                tab.label(),
                None,
                current == tab,
                tab.key(),
                move |s: &mut State| s.set_repo_tab(tab),
            )
            .help(format!(
                "{} ({})",
                tab.help(),
                super::shortcut_label(tab.shortcut())
            )),
        );
    }
    tabs
}

/// The Files workspace fills the window below the topbar. The extra points cover the Browse/
/// History/Refs switch, the toolbar, page padding and gaps; the card is omitted from the shell's
/// page scroller so its tree and preview can own the wheel.
fn repo_files_height(viewport_height: f32) -> f32 {
    const CHROME_ABOVE_AND_BELOW: f32 = 268.0;
    (viewport_height - CHROME_ABOVE_AND_BELOW).clamp(240.0, 760.0)
}

/// Shared divider geometry for the file-tree and commit-history splits.
const REPO_SPLITTER_WIDTH: f32 = 10.0;
const REPO_SPLIT_DIVIDER_WIDTH: f32 = 1.0;

/// Measured span of one repository split workspace. Memo layout is reactive, so the split
/// re-derives its point width from the persisted preference after the first layout pass.
fn repo_pane_span(key: &str) -> Option<f32> {
    rune::memo::layout(key)
        .map(|rect| rect[2])
        .filter(|width| width.is_finite() && *width > REPO_SPLIT_DIVIDER_WIDTH + 1.0)
}

fn repo_pane_available(span: Option<f32>, fallback: f32) -> f32 {
    (span.unwrap_or(fallback) - REPO_SPLIT_DIVIDER_WIDTH).max(1.0)
}

/// The slim left rail shown while the repository file tree is collapsed. Clicking it or
/// pressing Enter/Space reopens the tree at its persisted width.
fn repo_tree_rail(k: &Kit) -> El {
    k.interactive(
        col()
            .w(34.0)
            .h_full()
            .py(12.0)
            .gap(5.0)
            .items_center()
            .fill(k.c.layer_01)
            .border_sides([0.0, 0.0, 0.0, 1.0], k.c.border_muted)
            .child(icon(&icons::FOLDER, 14.0).color(k.c.icon_muted))
            .child(
                text("Tree")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted)
                    .single_line(),
            ),
    )
    .key("repo-explorer-tree-rail")
    .role("button")
    .label("Show file tree")
    .help("Show file tree")
    .focusable(true)
    .focus_fill(k.c.hover)
    .focus_ring(2.0, -2.0, k.c.border_focus)
    .on_press(|s: &mut State| s.toggle_repo_tree_collapsed())
    .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
        if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ") {
            s.toggle_repo_tree_collapsed();
            true
        } else {
            false
        }
    })
}

/// The Files workspace. One card routes to the existing Browse/History/Refs renderers. Each
/// sub-view keeps its own card key so the tree, commit list and ref table stay addressable.
fn repo_files_card(s: &State, k: &Kit, repo: &Repo, compact: bool, viewport_height: f32) -> El {
    let view = s.repo_files_view;
    let key = match view {
        RepoFilesView::Browse => "repo-explorer",
        RepoFilesView::History => "repo-commits",
        RepoFilesView::Refs => "repo-branches",
    };
    let body = match view {
        RepoFilesView::Browse => repo_files_browse(s, k, repo, compact, viewport_height),
        RepoFilesView::History => repo_history(s, k, repo, compact, viewport_height),
        RepoFilesView::Refs => repo_refs(s, k, repo, compact, viewport_height),
    };
    padded_card(k).w_full().gap(10.0).key(key).child(body)
}

/// The Browse body: the ref picker, the one search field, the file tree (or code results) and the
/// read-only preview. Everything below the toolbar is unchanged master-detail content.
fn repo_files_browse(s: &State, k: &Kit, repo: &Repo, compact: bool, viewport_height: f32) -> El {
    let explorer = s.repo_explorer(repo);
    let code_search = s.repo_code_search(repo);
    let mut body = col().w_full().gap(10.0);

    let Some(explorer) = explorer else {
        return body.child(loading_state(k, "Loading repository files…"));
    };

    body = body.child(repo_files_toolbar(
        s,
        k,
        repo,
        explorer,
        code_search,
        compact,
    ));
    if explorer.picker_open {
        let repo_key = repo.key();
        let choose_repo = repo.clone();
        body = body.child(ref_picker(
            s,
            k,
            repo,
            &explorer.picker_filter,
            explorer.reference.as_ref(),
            "repo-explorer",
            true,
            move |s: &mut State| {
                &mut s
                    .repo_explorer
                    .entry(repo_key.clone())
                    .or_default()
                    .picker_filter
            },
            move |s: &mut State, kind: RepoRefKind, name: &str| {
                s.select_repo_explorer_ref(&choose_repo, kind, name);
            },
        ));
    }

    let height = repo_files_height(viewport_height);
    let code_results = code_search.filter(|state| state.mode == RepoCodeSearchMode::Code);
    // Collapsing the tree only applies to the Names file tree. Code-search results own the left
    // pane and stay visible even when the tree was collapsed earlier.
    let tree_collapsed = s.repo_tree_collapsed && code_results.is_none();
    let preview = explorer_preview(s, k, repo, explorer, compact);
    let layout = if tree_collapsed {
        // Do not build the hidden tree/code pane at all while collapsed.
        row()
            .w_full()
            .h(height)
            .items_stretch()
            .child(repo_tree_rail(k))
            .child(preview.grow(1.0).min_w(0.0))
    } else {
        // The file tree keeps a responsive default or persisted point width, clamped so the
        // preview always retains a readable minimum (360 pt) at 1040x680.
        let fallback = if compact { 700.0 } else { 1040.0 };
        let available = repo_pane_available(repo_pane_span("repo-explorer-split"), fallback);
        let tree_width = s.repo_tree_effective_width(compact, available);
        let ratio = (tree_width / available).clamp(0.0, 1.0);
        let left = match code_results {
            Some(state) => explorer_code_results(k, repo, state),
            None => explorer_tree(s, k, repo, explorer),
        };
        let split = SplitPane::horizontal(ratio, left, preview)
            .key("repo-explorer-split")
            .handle_key("repo-explorer-splitter")
            .label("Resize the file tree")
            .help("Drag the divider, or focus it and use the arrow keys, to resize the file tree")
            .min_sizes(REPO_TREE_WIDTH_MIN, REPO_PREVIEW_MIN_WIDTH)
            .divider_width(REPO_SPLIT_DIVIDER_WIDTH)
            .divider_color(k.c.border_muted)
            .active_color(k.c.border_focus)
            .handle_size(REPO_SPLITTER_WIDTH)
            .tab_stop(true)
            .step(0.02, 0.1)
            .on_change(move |s: &mut State, ratio: f32| {
                s.set_repo_tree_width(ratio * available);
                s.save_repo_tree_width();
            })
            .on_double_press(|s: &mut State| s.reset_repo_tree_width())
            .build(k);
        row().w_full().h(height).items_stretch().child(split)
    };
    body.child(layout)
}

/// The Files-mode toolbar owns the branch/tag picker and the one search field. The search field
/// carries its own `Names`/`Code` scope, so there is no second segmented control beside it. The
/// refresh action lives on the sub-view row above, keeping this row to the ref and the search.
fn repo_files_toolbar(
    s: &State,
    k: &Kit,
    repo: &Repo,
    explorer: &RepoExplorerState,
    code_search: Option<&RepoCodeSearchState>,
    compact: bool,
) -> El {
    let code_mode = code_search.is_some_and(|state| state.mode == RepoCodeSearchMode::Code);
    let mut bar = row().w_full().gap(8.0).center_y().key("repo-files-toolbar");
    // One source bar owns the ref picker and the search field. The group takes the remaining
    // width and the search keeps a real minimum, so a long branch name truncates instead of
    // pushing the search, count or refresh past the card's inner edge.
    let mut group = repo_source_bar(k)
        .grow(1.0)
        .min_w(0.0)
        .key("repo-files-source-bar")
        .child(explorer_ref_trigger(s, k, repo, explorer, compact))
        .child(repo_source_divider(k));
    let scope = repo_search_scope_button(k, code_mode, compact, s.repo_search_scope_open);
    if let Some(code) = code_search.filter(|_| code_mode) {
        let edit_key = repo.key();
        let action_key = repo.key();
        let change_repo = repo.clone();
        let field = TextInput::new(&code.query)
            .label("Search code")
            .placeholder("Search code…")
            .clear_button()
            .width(None)
            .height(26.0)
            .plain()
            .on_edit(move |s: &mut State| {
                &mut s
                    .repo_code_search
                    .entry(edit_key.clone())
                    .or_default()
                    .query
            })
            .on_change(move |s: &mut State, _: &mut rune::Tx| {
                // Typing only arms the debounce; the worker starts from `poll`.
                s.update_repo_code_search(&change_repo);
            })
            .on_action(move |s: &mut State, _: &mut rune::Tx| {
                if let Some(state) = s.repo_code_search.get_mut(&action_key) {
                    state.clear_query();
                }
            })
            .build(k)
            .key("repo-code-search-input");
        group = group.child(repo_search_field(
            k,
            Some(scope),
            field,
            "repo-code-search-input",
            "Search file contents at the current ref. Switch to Names to search file names."
                .to_string(),
            true,
        ));
        bar = bar.child(group);
        if code.loading || code.due.is_some() {
            bar = bar.child(Spinner::new().size(11.0).build(k));
        }
    } else {
        let repo_key = repo.key();
        let search_repo = repo.clone();
        let field = TextInput::new(&explorer.search)
            .label("Search files")
            .placeholder("Search file names…")
            .clear_button()
            .width(None)
            .height(26.0)
            .plain()
            .on_edit(move |s: &mut State| {
                &mut s.repo_explorer.entry(repo_key.clone()).or_default().search
            })
            .on_change(move |s: &mut State, _: &mut rune::Tx| {
                // Typing is an explicit user action; the walk itself runs through worker
                // requests and the poll path, never during render.
                s.update_repo_explorer_search(&search_repo);
            })
            .on_action({
                let repo = repo.clone();
                move |s: &mut State, _: &mut rune::Tx| s.clear_repo_explorer_search(&repo)
            })
            .build(k)
            .key("repo-explorer-search");
        group = group.child(repo_search_field(
            k,
            Some(scope),
            field,
            "repo-explorer-search",
            "Filter the file tree by name. Switch to Code to search file contents.".to_string(),
            true,
        ));
        bar = bar.child(group);
        if explorer.root().is_some_and(|root| root.loading) || explorer.search_is_searching() {
            bar = bar.child(Spinner::new().size(11.0).build(k));
        }
    }
    bar
}

/// The one search field shared by Browse, History and Refs. The scope control (Browse only) sits
/// inside the leading edge after the search icon and a hairline divider, so the field reads as a
/// single control. `grouped` drops the outer border and fill because the caller already draws one
/// shared source-bar frame around the ref picker and the field.
fn repo_search_field(
    k: &Kit,
    scope: Option<El>,
    field: El,
    focus_key: &str,
    help: String,
    grouped: bool,
) -> El {
    let focus = focus_key.to_string();
    let mut frame = row()
        .grow(1.0)
        .min_w(if grouped { 150.0 } else { 110.0 })
        .h(26.0)
        .pl(8.0)
        .gap(6.0)
        .center_y();
    if !grouped {
        frame = frame
            .radius(k.radius.md)
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_base);
    }
    frame = frame
        .cursor(Cursor::Text)
        .help(help)
        .on_press(move |_: &mut State, tx: &mut rune::Tx| tx.focus(&focus, false))
        .child(icon(&icons::SEARCH, 13.0).color(k.c.icon_faint));
    if let Some(scope) = scope {
        frame = frame
            .child(scope)
            .child(el().w(1.0).h(15.0).fill(k.c.border_base));
    }
    // Wrap the field so its `w_full` resolves against the space left after the icon, scope and
    // divider instead of overflowing the frame.
    frame.child(el().grow(1.0).min_w(0.0).child(field))
}

/// One shared source-bar frame for the ref picker and search field. It keeps a single outer
/// border and radius so the two controls read as one row instead of two floating pills, and it
/// grows/shrinks as a unit so the search keeps a real minimum width at 1040x680.
fn repo_source_bar(k: &Kit) -> El {
    row()
        .h(28.0)
        .padding(1.0)
        .gap(0.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_base)
}

/// The hairline between the ref picker and the search field inside the shared source bar.
fn repo_source_divider(k: &Kit) -> El {
    el().w(1.0).h(16.0).fill(k.c.border_base)
}

/// The in-field `Names`/`Code` scope button. The active scope is always readable; at the 1040
/// minimum it collapses to its glyph and keeps the menu and keys.
fn repo_search_scope_button(k: &Kit, code_mode: bool, compact: bool, open: bool) -> El {
    let glyph = if code_mode {
        &icons::CODE
    } else {
        &icons::FILE
    };
    let label = if code_mode { "Code" } else { "Names" };
    let detail = if code_mode {
        "search file contents"
    } else {
        "match file and folder names"
    };
    let mut button = row()
        .h(20.0)
        .px(3.0)
        .gap(3.0)
        .center()
        .radius(k.radius.sm)
        .fill(if open { k.c.hover } else { Color::TRANSPARENT })
        .child(icon(glyph, 11.0).color(k.c.icon_muted));
    if !compact {
        button = button.child(text(label).font(k.ty.small_medium).color(k.c.text_muted));
    }
    button = button.child(icon(&icons::CHEVRON_DOWN, 9.0).color(k.c.icon_faint));
    k.interactive(button)
        .key("repo-search-scope")
        .label(format!("Search scope: {label}"))
        .role("button")
        .expanded(open)
        .help(format!("Search scope: {label}. {detail}."))
        .focusable(true)
        .focus_fill(k.c.hover)
        .no_focus_ring()
        .on_press(|s: &mut State| s.toggle_repo_search_scope())
        .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ")
            {
                s.toggle_repo_search_scope();
                true
            } else {
                false
            }
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RefTriggerStyle {
    compact: bool,
    grouped: bool,
}

/// The inline branch/tag trigger shared by Browse and History. Only the open state and the
/// toggle action differ; both read the same branch/tag caches. `style.grouped` drops its own
/// frame so it can sit inside the shared [`repo_source_bar`] with the search field.
#[allow(clippy::too_many_arguments)]
fn repo_ref_trigger(
    s: &State,
    k: &Kit,
    repo: &Repo,
    reference: Option<&RepoRef>,
    picker_open: bool,
    is_protected: bool,
    style: RefTriggerStyle,
    key: &str,
    toggle: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    let RefTriggerStyle { compact, grouped } = style;
    let default_branch = repo.default_branch.as_str();
    let is_default = reference.is_some_and(|reference| {
        reference.kind == RepoRefKind::Branch && reference.name == default_branch
    });
    let help = reference.map_or_else(
        || "Choose a branch or tag".to_string(),
        |reference| {
            format!(
                "Currently {}. Choose another branch or tag.",
                reference.label()
            )
        },
    );
    // The outer trigger is a plain container so the activation button and the protected policy
    // badge are sibling hit regions instead of one interactive control nested in another.
    let mut outer = row()
        .h(26.0)
        .px(if grouped { 7.0 } else { 8.0 })
        .gap(4.0)
        .center();
    if grouped {
        outer = outer.shrink().min_w(0.0).fill(if picker_open {
            k.c.hover
        } else {
            Color::TRANSPARENT
        });
    } else {
        outer = outer
            .radius(k.radius.md)
            .border(
                1.0,
                if picker_open {
                    k.c.border_active
                } else {
                    k.c.border_base
                },
            )
            .fill(if picker_open { k.c.hover } else { k.c.layer_01 });
    }
    let mut main = row()
        .h(24.0)
        .gap(6.0)
        .center()
        .min_w(0.0)
        .radius(k.radius.sm);
    main = match reference {
        Some(reference) => main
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
                    .max_w(if grouped {
                        if compact { 96.0 } else { 180.0 }
                    } else if compact {
                        128.0
                    } else {
                        210.0
                    })
                    .truncate()
                    .help(reference.name.clone()),
            )
            .child(
                text(reference.kind.label())
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            )
            .child(if is_default {
                branch_default_label(k, is_protected)
            } else {
                el()
            }),
        None => main
            .child(icon(&icons::BRANCH, 12.0).color(k.c.icon_faint))
            .child(
                text("Choose a branch or tag")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted)
                    .truncate(),
            ),
    };
    main = k
        .interactive(main)
        .key(format!("{key}-button"))
        .label(help.clone())
        .role("button")
        .expanded(picker_open)
        .help(help)
        .focusable(true)
        .focus_fill(k.c.hover)
        .focus_ring(2.0, -2.0, k.c.border_focus)
        .press_on_return()
        .on_press(toggle);
    outer = outer.key(key).child(main);
    if is_protected && let Some(reference) = reference {
        outer = outer.child(branch_protected_badge(
            s,
            k,
            &repo.org_url,
            &repo.project,
            &repo.name,
            &reference.name,
            is_default,
            &format!("{key}-policy"),
        ));
    }
    outer.child(
        icon(
            if picker_open {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_RIGHT
            },
            11.0,
        )
        .color(k.c.icon_faint),
    )
}

fn explorer_ref_trigger(
    s: &State,
    k: &Kit,
    repo: &Repo,
    explorer: &RepoExplorerState,
    compact: bool,
) -> El {
    let is_protected = explorer
        .reference
        .as_ref()
        .filter(|reference| reference.kind == RepoRefKind::Branch)
        .is_some_and(|reference| {
            s.branch_is_protected(&repo.org_url, &repo.project, &repo.name, &reference.name)
        });
    let trigger_repo = repo.clone();
    let toggle_repo = repo.clone();
    repo_ref_trigger(
        s,
        k,
        &trigger_repo,
        explorer.reference.as_ref(),
        explorer.picker_open,
        is_protected,
        RefTriggerStyle {
            compact,
            grouped: true,
        },
        "repo-explorer-ref-toggle",
        move |s: &mut State, tx: &mut rune::Tx| {
            if s.toggle_repo_explorer_picker(&toggle_repo) {
                tx.focus("repo-explorer-ref-filter", false);
            } else {
                tx.blur();
            }
        },
    )
}

fn commits_ref_trigger(
    s: &State,
    k: &Kit,
    repo: &Repo,
    state: &RepoCommitsState,
    compact: bool,
) -> El {
    let is_protected = state
        .reference
        .as_ref()
        .filter(|reference| reference.kind == RepoRefKind::Branch)
        .is_some_and(|reference| {
            s.branch_is_protected(&repo.org_url, &repo.project, &repo.name, &reference.name)
        });
    let trigger_repo = repo.clone();
    let toggle_repo = repo.clone();
    repo_ref_trigger(
        s,
        k,
        &trigger_repo,
        state.reference.as_ref(),
        state.picker_open,
        is_protected,
        RefTriggerStyle {
            compact,
            grouped: true,
        },
        "repo-commits-ref-toggle",
        move |s: &mut State, tx: &mut rune::Tx| {
            if s.toggle_repo_commits_picker(&toggle_repo) {
                tx.focus("repo-commits-ref-filter", false);
            } else {
                tx.blur();
            }
        },
    )
}

fn explorer_tree(s: &State, k: &Kit, repo: &Repo, explorer: &RepoExplorerState) -> El {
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
                        text("Searching unopened folders…")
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
            "No branch or tag exists to browse yet.",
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
                "No files at the selected ref.",
            ))
    } else if !query.is_empty() && tree.rows.is_empty() && !explorer.search_is_searching() {
        let detail = if explorer.search_capped() {
            format!(
                "Searched {} folders before the limit. Some folders were not searched.",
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
    let controls = explorer_tree_controls(s, k, repo, explorer);
    col()
        .key("repo-explorer-tree")
        .w_full()
        .h_full()
        .min_h(0.0)
        .border_sides([0.0, 1.0, 0.0, 0.0], k.c.border_muted)
        .child(controls)
        .child(focus_list(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(search_status)
                .child(el().w_full().grow(1.0).min_h(0.0).child(body)),
            "Repository files",
        ))
}

/// The file tree's compact control row: collapse/expand all, clear the active selection, reset
/// the persisted pane width and collapse the tree to its rail. Every action is a local state
/// change; none fetches or walks the repository.
fn explorer_tree_controls(s: &State, k: &Kit, repo: &Repo, explorer: &RepoExplorerState) -> El {
    let can_collapse = !explorer.expanded.is_empty();
    let can_expand = !explorer.expandable_loaded_folders().is_empty();
    let has_selection = explorer.selected.is_some();
    let at_default = !s.repo_tree_width_explicit;
    let collapse_repo = repo.clone();
    let expand_repo = repo.clone();
    let clear_repo = repo.clone();
    let mut controls = row()
        .w_full()
        .h(30.0)
        .px(8.0)
        .gap(2.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .key("repo-explorer-tree-controls")
        .child(section_label(k, "Files"))
        .child(el().grow(1.0))
        .child(
            IconButton::new(&icons::COLLAPSE_ALL)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(!can_collapse)
                .label("Collapse all folders")
                .help("Collapse all folders in the tree")
                .on_press(move |s: &mut State| {
                    s.collapse_all_repo_explorer_folders(&collapse_repo);
                })
                .build(k)
                .key("repo-explorer-collapse-all"),
        )
        .child(
            IconButton::new(&icons::EXPAND_ALL)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(!can_expand)
                .label("Expand all loaded folders")
                .help("Expand every folder already loaded in the tree. Unopened folders stay lazy.")
                .on_press(move |s: &mut State| {
                    s.expand_all_loaded_repo_explorer_folders(&expand_repo);
                })
                .build(k)
                .key("repo-explorer-expand-all"),
        );
    if has_selection {
        controls = controls.child(
            IconButton::new(&icons::CLEAR_SELECTION)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Clear selection")
                .help("Clear the selected file or folder and show the README")
                .on_press(move |s: &mut State| {
                    s.clear_repo_explorer_selection(&clear_repo);
                })
                .build(k)
                .key("repo-explorer-clear-selection"),
        );
    }
    if !at_default {
        controls = controls.child(
            IconButton::new(&icons::RESET_WIDTH)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Reset file tree width")
                .help("Reset the file tree pane to its default width")
                .on_press(|s: &mut State| s.reset_repo_tree_width())
                .build(k)
                .key("repo-explorer-reset-width"),
        );
    }
    controls.child(
        IconButton::new(&icons::SIDEBAR)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label("Hide file tree")
            .help("Hide the file tree; reopen it from the Files rail")
            .on_press(|s: &mut State| s.toggle_repo_tree_collapsed())
            .build(k)
            .key("repo-explorer-tree-hide"),
    )
}

/// The Code mode's left pane: a bounded, scrollable result list with explicit loading, hint, empty,
/// unavailable and error states. Building it never fetches; a query's worker starts from `poll`
/// and its reply lands through the message drain.
fn explorer_code_results(k: &Kit, repo: &Repo, state: &RepoCodeSearchState) -> El {
    let ready = state.ready_query().is_some();
    let mut body = col().w_full().gap(0.0);
    if let Some(note) = &state.note {
        body = body.child(
            row()
                .w_full()
                .px(10.0)
                .py(5.0)
                .gap(7.0)
                .center_y()
                .fill(k.c.layer_01)
                .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
                .key("repo-code-note")
                .child(icon(&icons::INFO, 11.0).color(k.c.info.fg))
                .child(
                    text(note.clone())
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .grow(1.0)
                        .wrap(),
                ),
        );
    }
    let local_active = state.unavailable && state.local;
    if local_active {
        let retry_repo = repo.clone();
        let detail = state
            .unavailable_message
            .clone()
            .unwrap_or_else(|| "Azure DevOps code search is unavailable.".into());
        body = body.child(
            row()
                .w_full()
                .px(10.0)
                .py(5.0)
                .gap(7.0)
                .center_y()
                .fill(k.c.layer_01)
                .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
                .key("repo-code-local-notice")
                .child(icon(&icons::INFO, 11.0).color(k.c.info.fg))
                .child(
                    text("Local search is active")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted)
                        .grow(1.0)
                        .truncate()
                        .help(format!(
                            "{detail} Searching file contents at this ref instead."
                        )),
                )
                .child(
                    text_action(k, "Retry", k.c.text_accent, move |s: &mut State| {
                        s.retry_repo_code_search(&retry_repo)
                    })
                    .key("repo-code-retry")
                    .help("Retry Azure DevOps code search")
                    .focusable(true)
                    .press_on_return()
                    .focus_fill(k.c.hover)
                    .no_focus_ring(),
                ),
        );
    }
    let mut content = col().w_full();
    if !local_active
        && state
            .reference
            .as_ref()
            .is_some_and(|reference| reference.kind != RepoRefKind::Branch)
    {
        // The Search service indexes branch contents. A tag name is sent as the branch filter,
        // but the index usually has no tag refs, so say why the list may stay empty.
        body = body.child(
            row()
                .w_full()
                .px(10.0)
                .py(5.0)
                .gap(7.0)
                .center_y()
                .fill(k.c.layer_01)
                .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
                .key("repo-code-ref-note")
                .child(icon(&icons::INFO, 11.0).color(k.c.info.fg))
                .child(
                    text(
                        "Azure DevOps indexes branches for code search. This tag may return no matches.",
                    )
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .grow(1.0)
                    .wrap(),
                ),
        );
    }
    if state.unavailable && !state.local {
        let message = state
            .unavailable_message
            .clone()
            .unwrap_or_else(|| "Code search is unavailable for this organization.".into());
        let retry_repo = repo.clone();
        let files_repo = repo.clone();
        content = content.child(
            col()
                .w_full()
                .padding(12.0)
                .gap(8.0)
                .key("repo-code-unavailable")
                .child(banner(
                    k,
                    Tone::Info,
                    "Code search unavailable",
                    &message,
                    None,
                ))
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            Button::new("Retry")
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut State| {
                                    s.retry_repo_code_search(&retry_repo)
                                })
                                .build(k)
                                .key("repo-code-retry"),
                        )
                        .child(
                            text_action(
                                k,
                                "Browse files",
                                k.c.text_accent,
                                move |s: &mut State| {
                                    s.set_repo_files_mode(&files_repo, RepoCodeSearchMode::Files);
                                },
                            )
                            .key("repo-code-back-to-files")
                            .focusable(true)
                            .press_on_return()
                            .focus_fill(k.c.hover)
                            .no_focus_ring(),
                        ),
                ),
        );
    } else if let Some(error) = &state.error {
        let retry_repo = repo.clone();
        content = content.child(
            col()
                .w_full()
                .padding(12.0)
                .gap(8.0)
                .key("repo-code-error")
                .child(banner(k, Tone::Danger, "Code search failed", error, None))
                .child(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State| s.retry_repo_code_search(&retry_repo))
                        .build(k)
                        .key("repo-code-retry"),
                ),
        );
    } else if !ready {
        content = content.child(
            col().w_full().key("repo-code-hint").child(compact_notice(
                k,
                "Search code",
                &format!(
                    "Type at least {CODE_SEARCH_MIN_QUERY_CHARS} characters to search file contents at the selected branch or tag."
                ),
            )),
        );
    } else if (state.loading || state.due.is_some()) && state.results.is_empty() {
        content = content.child(
            row()
                .w_full()
                .padding(14.0)
                .gap(9.0)
                .center_y()
                .key("repo-code-loading")
                .child(Spinner::new().size(13.0).build(k))
                .child(
                    text("Searching code…")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                ),
        );
    } else if state.loaded && state.results.is_empty() {
        content = content.child(col().w_full().key("repo-code-empty").child(compact_notice(
            k,
            "No code matches",
            &format!(
                "No file at this ref matches “{}”. Try a shorter or different search.",
                state.active_query
            ),
        )));
    } else if !state.results.is_empty() {
        let mut rows = col().w_full().gap(0.0).py(4.0);
        for item in &state.results {
            rows = rows.child(explorer_code_result_row(k, repo, state, item));
        }
        if state.loading {
            rows = rows.child(
                row()
                    .w_full()
                    .px(10.0)
                    .py(6.0)
                    .gap(7.0)
                    .center_y()
                    .key("repo-code-loading-more")
                    .child(Spinner::new().size(11.0).build(k))
                    .child(
                        text("Loading more results…")
                            .font(k.ty.small)
                            .color(k.c.text_faint),
                    ),
            );
        } else if state.can_load_more() {
            let more_repo = repo.clone();
            rows = rows.child(
                row().w_full().px(8.0).py(6.0).child(
                    Button::new("Load more results")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State| s.load_more_repo_code_search(&more_repo))
                        .build(k)
                        .key("repo-code-load-more"),
                ),
            );
        } else if state.exhausted {
            let label = if state.local && state.results.len() >= MAX_CODE_SEARCH_RESULTS {
                format!(
                    "Showing the first {} matched files.",
                    MAX_CODE_SEARCH_RESULTS
                )
            } else if state.total > state.results.len() {
                format!(
                    "Showing {} of {} matched files.",
                    state.results.len(),
                    state.total
                )
            } else {
                "End of results.".to_string()
            };
            rows = rows.child(
                text(label)
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .padding(10.0)
                    .key("repo-code-end"),
            );
        }
        content = content.child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(10.0)
                .child(rows)
                .scroll_bar(k)
                .key("repo-code-results-scroll"),
        );
    }
    focus_list(
        col()
            .key("repo-code-results")
            .w_full()
            .h_full()
            .min_h(0.0)
            .border_sides([0.0, 1.0, 0.0, 0.0], k.c.border_muted)
            .child(body)
            .child(el().w_full().grow(1.0).min_h(0.0).child(content)),
        "Code search results",
    )
}

/// One matched file. It mirrors the tree row's height and selection tokens so switching modes does
/// not reshuffle the pane; the full path is the tooltip because the directory truncates.
fn explorer_code_result_row(
    k: &Kit,
    repo: &Repo,
    state: &RepoCodeSearchState,
    item: &RepoCodeMatch,
) -> El {
    let branch = if item.branch.trim().is_empty() {
        state
            .reference
            .as_ref()
            .map(|reference| reference.name.clone())
            .unwrap_or_default()
    } else {
        item.branch.clone()
    };
    let path = item.path.clone();
    let help = item.path.clone();
    let name = item.name.clone();
    let directory = item.directory();
    let count_label = if item.matches == 0 {
        None
    } else if item.matches == 1 {
        Some("1 match".to_string())
    } else {
        Some(format!("{} matches", item.matches))
    };
    let mut title = row().w_full().gap(6.0).center_y().child(
        text(name)
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .grow(1.0)
            .min_w(0.0)
            .truncate()
            .help(help.clone()),
    );
    if let Some(label) = count_label {
        title = title.child(text(label).font(k.ty.small).color(k.c.text_faint));
    }
    let row_el = row()
        .w_full()
        .min_h(42.0)
        .py(5.0)
        .pl(8.0)
        .pr(6.0)
        .gap(6.0)
        .center_y()
        .radius(k.radius.sm)
        .child(icon(&icons::FILE, 13.0).color(k.c.icon_faint))
        .child(
            col().grow(1.0).min_w(0.0).gap(1.0).child(title).child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(
                        text(directory)
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate()
                            .help(help.clone()),
                    )
                    .child(
                        text(branch)
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .max_w(96.0)
                            .truncate(),
                    ),
            ),
        );
    let press_repo = repo.clone();
    let press_path = path.clone();
    let focus_repo = repo.clone();
    let focus_path = path.clone();
    k.interactive(row_el)
        .key(format!("repo-code-match-{path}"))
        .help(format!("Open {path}"))
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            if s.open_repo_code_match(&press_repo, &press_path) {
                tx.focus("repo-find-input", false);
            }
        })
        .on_focus_change(move |s: &mut State, focused: bool, _: &mut rune::Tx| {
            // Arrow-key focus previews the hit exactly like the tree previews a focused file.
            if focused {
                s.select_repo_explorer_file(&focus_repo, &focus_path);
            }
        })
        .focusable(true)
        .focus_fill(k.c.hover)
        .no_focus_ring()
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
        line = line.child(icon(&icons::FILE, 13.0).color(k.c.icon_faint));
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
                s.focus_repo_explorer_row(&focus_repo, &focus_path, focus_is_folder);
            }
        })
        .focusable(true)
        .focus_selected(selected)
        .focus_fill(k.c.hover)
        .no_focus_ring()
}

/// The Browse landing preview: the repository README at the default branch, rendered in the same
/// right-hand pane a selected file uses. Selecting a file or folder replaces it; the preview
/// header's `README` action clears the selection to return here. Loading starts from repository
/// and mode actions (or the poll fallback), never from render.
fn repo_readme_preview(s: &State, k: &Kit, repo: &Repo) -> El {
    let readme_state = s.repo_readme(repo);
    let loading = readme_state.is_some_and(|state| state.loading);
    let error = readme_state.and_then(|state| state.readme_error.as_deref());
    let readme = readme_state.and_then(|state| state.readme.as_ref());
    let found_none = readme_state.is_some_and(|state| {
        !state.loading && state.readme.is_none() && state.readme_error.is_none()
    });

    let branch = if repo.default_branch.trim().is_empty() {
        "No default branch"
    } else {
        repo.default_branch.trim()
    };
    let mut header = row()
        .w_full()
        .min_h(36.0)
        .px(12.0)
        .py(6.0)
        .gap(10.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .key("repo-readme")
        .child(section_label(k, "Readme").key("repo-readme-label"))
        .child(
            text(branch.to_string())
                .key("repo-readme-branch")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .max_w(140.0)
                .truncate()
                .help(branch.to_string()),
        );
    if let Some(readme) = readme {
        header = header.child(
            text(readme.path.clone())
                .key("repo-readme-path")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .max_w(180.0)
                .truncate()
                .help(readme.path.clone()),
        );
    }
    if loading {
        header = header.child(
            Spinner::new()
                .size(11.0)
                .build(k)
                .key("repo-readme-spinner"),
        );
    }
    header = header.child(el().key("repo-readme-spacer").grow(1.0));
    if s.repo_file_edit_readme_available(repo) {
        let edit_repo = repo.clone();
        header = header.child(
            text_action(k, "Edit file", k.c.text_accent, move |s: &mut State| {
                s.begin_repo_readme_edit(&edit_repo);
            })
            .key("repo-readme-edit")
            .help("Edit the readme source as Markdown")
            .focusable(true)
            .press_on_return()
            .focus_fill(k.c.hover)
            .no_focus_ring(),
        );
    }

    let body = if readme_state.is_none() || (loading && readme.is_none()) {
        row()
            .w_full()
            .key("repo-readme-loading")
            .gap(8.0)
            .center_y()
            .padding(16.0)
            .child(Spinner::new().size(13.0).build(k))
            .child(
                text("Loading the readme…")
                    .font(k.ty.ui)
                    .color(k.c.text_muted),
            )
    } else if let Some(error) = error {
        col().w_full().gap(8.0).padding(14.0).child(
            banner(
                k,
                Tone::Warning,
                "Could not load the readme",
                error,
                Some(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.reload_repo_readme())
                        .build(k)
                        .key("repo-readme-retry"),
                ),
            )
            .key("repo-readme-error"),
        )
    } else if let Some(readme) = readme {
        let mut content = col().w_full().gap(10.0).padding(18.0);
        if readme.truncated {
            content = content.child(
                banner(
                    k,
                    Tone::Info,
                    "Readme preview truncated",
                    "Only the first part of a very large readme is shown.",
                    None,
                )
                .key("repo-readme-truncated"),
            );
        }
        let links = s.prose_links_for_repo(repo);
        content
            .child(prose_selection(
                crate::prose::styled(k, readme.content.clone(), &links, "repo-readme-body")
                    .selectable(true)
                    .on_link_tx(|_: &mut State, url: &str, tx: &mut rune::Tx| {
                        open_external(tx, url);
                    })
                    .build(k)
                    .w_full()
                    .key("repo-readme-body"),
            ))
            .key("repo-readme-scroll")
    } else if found_none {
        compact_notice(
            k,
            "No readme found",
            "Add a README.md at the default branch to show it here.",
        )
        .key("repo-readme-empty")
    } else {
        compact_notice(
            k,
            "No readme loaded",
            "Reload to read the readme at the default branch.",
        )
        .key("repo-readme-empty")
    };

    col()
        .key("repo-explorer-preview")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(header)
        .child(
            col()
                .key("repo-readme-scroll-body")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(12.0)
                .child(body)
                .scroll_bar(k),
        )
}

fn explorer_preview(
    s: &State,
    k: &Kit,
    repo: &Repo,
    explorer: &RepoExplorerState,
    compact: bool,
) -> El {
    if let Some(edit) = s.repo_file_edit_for(repo) {
        return repo_file_editor_preview(k, edit);
    }
    let Some(selected) = explorer.selected.as_deref() else {
        return repo_readme_preview(s, k, repo);
    };

    let entry = explorer.entry(selected);
    let is_folder = explorer.selected_is_folder || entry.is_some_and(|entry| entry.is_folder);
    let is_image = !is_folder && diff::is_image_path(selected);
    let find_hits = explorer.find_hits();
    let content = explorer.content(selected);
    let size = entry.and_then(|entry| entry.size);
    let mut meta = row().key("repo-explorer-file-meta").gap(8.0).center_y();
    if is_image {
        if let Some(image) = explorer.image(selected) {
            if let Some([width, height]) = image.image.size() {
                meta = meta.child(
                    text(format!("{width}×{height}"))
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                );
            }
            meta = meta.child(
                text(diff::human_size(image.bytes))
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            );
        } else if let Some(size) = size {
            meta = meta.child(
                text(diff::human_size(size as usize))
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            );
        }
    } else if let Some(content) = content {
        meta = meta.child(explorer_file_meta(k, content, size));
    } else if let Some(size) = size {
        meta = meta.child(
            text(diff::human_size(size as usize))
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    let mut actions = row().gap(8.0).center_y().child(
        text_action(k, "Show readme", k.c.text_muted, |s: &mut State| {
            s.show_repo_readme_preview()
        })
        .key("repo-readme-open")
        .help("Show the repository readme at the default branch")
        .focusable(true)
        .press_on_return()
        .focus_fill(k.c.hover)
        .no_focus_ring(),
    );
    if !is_folder && s.repo_file_edit_selected_available(repo) {
        let repo = repo.clone();
        actions = actions.child(
            text_action(k, "Edit file", k.c.text_accent, move |s: &mut State| {
                s.begin_repo_file_edit(&repo);
            })
            .key("repo-file-edit-open")
            .help("Edit this text file on the selected branch")
            .focusable(true)
            .press_on_return()
            .focus_fill(k.c.hover)
            .no_focus_ring(),
        );
    }
    if !is_folder {
        actions = actions.child(
            text_action(k, "History", k.c.text_accent, {
                let repo = repo.clone();
                let path = selected.to_string();
                move |s: &mut State| s.show_repo_file_history(&repo, &path)
            })
            .key("repo-file-history")
            .help("Show the commits that touched this file at the selected ref")
            .focusable(true)
            .press_on_return()
            .focus_fill(k.c.hover)
            .focus_ring(2.0, -2.0, k.c.border_focus),
        );
    }
    // Keep this path plain: the preview below owns the file's selection group, and a second
    // selectable label in the header would make Cmd+A ambiguous. Compact previews put the path
    // and metadata on their own row so the path never truncates beside the action links.
    let path = text(selected.to_string())
        .key("repo-explorer-file-path")
        .font(k.ty.mono)
        .color(k.c.text_base)
        .grow(1.0)
        .min_w(0.0)
        .truncate()
        .help(selected.to_string());
    let header = if compact {
        col()
            .w_full()
            .px(12.0)
            .py(6.0)
            .gap(5.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
            .key("repo-explorer-file-header")
            .child(row().w_full().gap(8.0).center_y().child(path).child(meta))
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(el().grow(1.0))
                    .child(actions),
            )
    } else {
        row()
            .w_full()
            .min_h(36.0)
            .px(12.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
            .key("repo-explorer-file-header")
            .child(path)
            .child(meta)
            .child(actions)
    };

    let body = if is_folder {
        compact_notice(
            k,
            "Folder selected",
            "Choose a file in this folder to preview it.",
        )
    } else if is_image {
        if explorer.image_loading {
            loading_state(k, "Loading image…").key("repo-explorer-image-loading")
        } else if let Some(error) = &explorer.image_error {
            let missing = error.contains("not available at the selected ref");
            explorer_preview_error(
                k,
                repo,
                selected,
                if missing {
                    "Image not found on this branch"
                } else {
                    "Could not load this image"
                },
                error,
                if missing { Tone::Warning } else { Tone::Danger },
                "repo-explorer-image-error",
                "repo-explorer-image-retry",
                None,
            )
        } else if let Some(image) = explorer.image(selected) {
            explorer_image_body(k, selected, image, &s.repo_image_viewer)
        } else {
            compact_notice(
                k,
                "Image not loaded",
                "Select this file again to load the preview.",
            )
            .key("repo-explorer-image-empty")
        }
    } else if explorer.is_loading_file(selected) {
        loading_state(k, "Loading file…").key("repo-explorer-file-loading")
    } else if let Some(error) = explorer.file_error(selected) {
        explorer_preview_error(
            k,
            repo,
            selected,
            "Could not load this file",
            error,
            Tone::Danger,
            "repo-explorer-file-error",
            "repo-explorer-file-retry",
            None,
        )
    } else if let Some(content) = content {
        if content.missing {
            explorer_preview_error(
                k,
                repo,
                selected,
                "File not found on this branch",
                content
                    .note
                    .as_deref()
                    .unwrap_or("This file does not exist at the selected branch or tag."),
                Tone::Warning,
                "repo-explorer-file-error",
                "repo-explorer-file-retry",
                Some("repo-explorer-file-missing"),
            )
        } else {
            explorer_file_body(k, selected, content, &find_hits, &explorer.find)
        }
    } else {
        compact_notice(
            k,
            "File not loaded",
            "Select this file again to load the preview.",
        )
    };

    let header = if explorer.find.open {
        col()
            .key("repo-explorer-file-header-wrap")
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
        .child(header)
        .child(
            el().key("repo-explorer-preview-body")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(body),
        )
}

/// The in-place editor preview. The file tree and toolbar stay visible above/beside it; the
/// preview header keeps the path, a plain unsaved state, Cancel and the single filled Save
/// changes action. Cmd/Ctrl+S opens the same Commit changes sheet as Save changes.
fn repo_file_editor_preview(k: &Kit, edit: &crate::state::RepoFileEditor) -> El {
    let dirty = edit.dirty();
    let mut header = row()
        .w_full()
        .min_h(36.0)
        .px(12.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .key("repo-file-edit-header")
        .child(
            text(edit.path.clone())
                .key("repo-file-edit-path")
                .font(k.ty.mono)
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help(edit.path.clone()),
        );
    if dirty {
        header = header.child(
            text("Unsaved changes")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .key("repo-file-edit-dirty"),
        );
    }
    header = header
        .child(
            text_action(k, "Cancel", k.c.text_muted, |s: &mut State| {
                s.request_repo_file_edit_cancel();
            })
            .key("repo-file-edit-cancel")
            .help("Discard edits or return to the preview")
            .focusable(true)
            .press_on_return()
            .focus_fill(k.c.hover)
            .no_focus_ring(),
        )
        .child(
            Button::new("Save changes")
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Small)
                .disabled(!dirty)
                .help("Open the Commit changes sheet")
                .on_press(|s: &mut State| {
                    s.open_repo_file_commit_form();
                })
                .build(k)
                .key("repo-file-edit-save"),
        );
    let input = CodeEditor::new(&edit.text)
        .language_opt(lang_for_path(&edit.path).map(str::to_string))
        .label("File content")
        .description("Edit the file contents. Save changes or press the save shortcut to commit.")
        .gutter_width(REPO_PREVIEW_GUTTER)
        .wrap(true)
        .wrap_anywhere(true)
        .padding(4.0, 6.0)
        .plain()
        .internal_scroll(false)
        .on_edit(|s: &mut State| &mut s.repo_file_edit.as_mut().expect("repo file editor").text)
        .on_key(|s: &mut State, ev: &rune::KeyEvent, tx: &mut rune::Tx| {
            super::repo_editor_key(s, ev, tx)
        })
        .build(k)
        .key("repo-file-editor-input")
        .label("File content")
        .description("Edit the file contents. Save changes or press the save shortcut to commit.")
        .on_mount(|_: &mut State, tx: &mut rune::Tx| {
            tx.focus("repo-file-editor-input", false);
        });
    col()
        .key("repo-explorer-preview")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(header)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(14.0)
                .cursor(Cursor::Text)
                .on_press(|_: &mut State, tx: &mut rune::Tx| {
                    tx.focus("repo-file-editor-input", false);
                })
                .child(input.w_full().min_h(240.0))
                .key("repo-file-editor-scroll")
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

/// A file-level missing/error preview for the currently selected path. The header keeps the
/// path and ref context, and the actions either retry the bounded read at the current ref or
/// leave the selection for the README landing instead of silently showing another file.
#[allow(clippy::too_many_arguments)]
fn explorer_preview_error(
    k: &Kit,
    repo: &Repo,
    path: &str,
    title: &str,
    detail: &str,
    tone: Tone,
    key: &str,
    retry_key: &str,
    banner_key: Option<&str>,
) -> El {
    let retry_repo = repo.clone();
    let retry_path = path.to_string();
    let mut detail_el = banner(k, tone, title, detail, None);
    if let Some(banner_key) = banner_key {
        detail_el = detail_el.key(banner_key);
    }
    let actions = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            Button::new("Retry")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| {
                    s.reload_repo_explorer_file(&retry_repo, &retry_path);
                })
                .build(k)
                .key(retry_key),
        )
        .child(
            text_action(k, "Show readme", k.c.text_accent, |s: &mut State| {
                s.show_repo_readme_preview();
            })
            .key("repo-explorer-error-readme")
            .help("Leave the file selection and show the repository readme")
            .focusable(true)
            .press_on_return()
            .focus_fill(k.c.hover)
            .no_focus_ring(),
        );
    col()
        .w_full()
        .padding(14.0)
        .gap(8.0)
        .key(key)
        .child(detail_el)
        .child(actions)
}

/// The capped initial fit for a raster preview. A tiny logo fits at up to four times its
/// intrinsic size rather than stretching across the pane; a large image fits inside the pane.
/// `virtual` is the capped content plus the 24 pt stage padding per side, and `origin` centres
/// that capped stage in the full-pane zoom viewport.
fn repo_fit_geometry(viewport: [f32; 2], natural: [f32; 2]) -> (f32, [f32; 2], [f32; 2]) {
    let natural = [natural[0].max(1.0), natural[1].max(1.0)];
    let fit = ((viewport[0] - 48.0).max(1.0) / natural[0])
        .min((viewport[1] - 48.0).max(1.0) / natural[1])
        .clamp(f32::EPSILON, 4.0);
    let content = [natural[0] * fit, natural[1] * fit];
    let virtual_size = [content[0] + 48.0, content[1] + 48.0];
    let origin = [
        ((viewport[0] - virtual_size[0]) / 2.0).max(0.0),
        ((viewport[1] - virtual_size[1]) / 2.0).max(0.0),
    ];
    (fit, virtual_size, origin)
}

/// A centred, bounded raster preview driven by `StageZoom`. Fit is capped at 4× the intrinsic
/// size so a small logo is not blown across the pane; 100% and manual zoom are not capped. The
/// full-pane surface keeps wheel/pinch zoom, drag pan, click-to-100%/fit and Escape/Fit useful
/// while the initial content stays within `min(pane, natural × 4)`. Decoding stays on Rune's
/// worker: a pending handle shows a calm spinner and a failed handle shows the decode error.
fn explorer_image_body(
    k: &Kit,
    path: &str,
    image: &crate::explorer::RepoImage,
    viewer: &crate::state::RepoImageViewer,
) -> El {
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut frame = col()
        .key("repo-explorer-image-frame")
        .w_full()
        .max_w(880.0)
        .h_full()
        .max_h(620.0)
        .min_h(0.0)
        .gap(6.0)
        .padding(10.0);
    if let Some([width, height]) = image.image.size() {
        let natural = [width as f32, height as f32];
        let viewport = {
            let measured = viewer.viewport.get();
            if measured[0] > 1.0 && measured[1] > 1.0 {
                measured
            } else {
                // The layout callback replaces this on the next frame, before the first visible
                // frame in the app. Keep the fallback inside both supported window sizes.
                [520.0, 360.0]
            }
        };
        let (_fit, virtual_size, origin) = repo_fit_geometry(viewport, natural);
        let zoom = &viewer.zoom;
        let [x, y, draw_w, draw_h] = zoom.measure(virtual_size, natural, true);
        let cursor = match (zoom.zoomed(), zoom.panning()) {
            (true, true) => Cursor::Grabbing,
            (true, false) => Cursor::Grab,
            _ => Cursor::Default,
        };
        let description = format!(
            "{name}, {width} by {height} pixels, {}",
            diff::human_size(image.bytes)
        );
        let picture = el()
            .key("repo-explorer-image")
            .absolute(origin[0] + x, origin[1] + y)
            .size(draw_w, draw_h)
            .live_offset(zoom.pan_live())
            .cursor(cursor)
            .instant_changes()
            .pixels_fit(image.image.pixels(), SurfaceFit::Fit)
            .role("img")
            .label(name.to_string())
            .description(description)
            .on_drag(|s: &mut State, drag: &mut Drag, tx: &mut rune::Tx| {
                s.repo_image_viewer.zoom.drag(drag, tx);
            });
        let surface = el()
            .key("repo-explorer-image-viewport")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .fill(k.c.layer_01)
            .clip_soft(0.0)
            .on_layout_tx(|s: &mut State, rect: [f32; 4], tx: &mut rune::Tx| {
                s.repo_image_layout(rect, tx);
            })
            .on_wheel(
                move |s: &mut State, mut ev: rune::WheelEvent, tx: &mut rune::Tx| {
                    // `StageZoom` works in the virtual stage's coordinates; the stage is centred
                    // inside the full-pane surface.
                    ev.x -= origin[0];
                    ev.y -= origin[1];
                    s.repo_image_viewer.zoom.wheel(ev, tx)
                },
            )
            .on_magnify(
                move |s: &mut State, mut ev: rune::MagnifyEvent, tx: &mut rune::Tx| {
                    ev.x -= origin[0];
                    ev.y -= origin[1];
                    s.repo_image_viewer.zoom.magnify(ev, tx)
                },
            )
            .child(picture)
            .child(repo_image_controls(k));
        frame = frame
            .child(
                row()
                    .w_full()
                    .min_h(22.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(name.to_string())
                            .font(k.ty.small_medium)
                            .color(k.c.text_base)
                            .truncate()
                            .grow(1.0),
                    )
                    .child(
                        text(if (zoom.scale() - 1.0).abs() <= f32::EPSILON {
                            "Fit".to_string()
                        } else {
                            format!("{}%", zoom.level())
                        })
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .key("repo-explorer-image-zoom")
                        .help("Zoom level. Fit returns to the default fit."),
                    )
                    .key("repo-explorer-image-meta"),
            )
            .child(surface);
    } else if let Some(error) = image.image.error() {
        frame = frame.w(420.0).h(160.0).child(
            banner(
                k,
                Tone::Danger,
                "Could not decode this image",
                &error.to_string(),
                None,
            )
            .key("repo-explorer-image-decode-error"),
        );
    } else {
        frame = frame.w(420.0).h(160.0).child(
            row()
                .key("repo-explorer-image-decoding")
                .gap(8.0)
                .center_y()
                .child(Spinner::new().size(12.0).build(k))
                .child(
                    text("Decoding image…")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                ),
        );
    }
    col()
        .key("repo-explorer-image-preview")
        .w_full()
        .h_full()
        .max_w_full()
        .max_h_full()
        .min_h(0.0)
        .padding(16.0)
        .center()
        .child(frame)
}

/// The image preview's zoom bar: out, 100%, in, fit. `StageZoom::actual_size` and `reset` are
/// relative to the capped fit, so 100% is always intrinsic pixels and Fit returns to the cap.
fn repo_image_controls(k: &Kit) -> El {
    let divider = || {
        el().size(0.5, k.text_size(20.0))
            .mx(4.0)
            .fill(k.c.border_base)
            .a11y_hidden()
    };
    row()
        .key("repo-explorer-image-controls")
        .role("group")
        .label("Image zoom controls")
        .padding(4.0)
        .gap(2.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.bg_base)
        .border(1.0, k.c.border_base)
        .pin(None, None, Some(12.0), Some(12.0))
        .child(
            IconButton::new(&rune_kit::glyphs::MINUS)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Zoom out")
                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                    s.repo_image_viewer.zoom.zoom_out(tx);
                })
                .build(k)
                .key("repo-explorer-image-zoom-out"),
        )
        .child(divider())
        .child(
            Button::new("100%")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .help("Show the image at its intrinsic pixel size")
                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                    s.repo_image_viewer.zoom.actual_size(tx);
                })
                .build(k)
                .key("repo-explorer-image-actual"),
        )
        .child(divider())
        .child(
            IconButton::new(&rune_kit::glyphs::PLUS)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Zoom in")
                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                    s.repo_image_viewer.zoom.zoom_in(tx);
                })
                .build(k)
                .key("repo-explorer-image-zoom-in"),
        )
        .child(divider())
        .child(
            Button::new("Fit")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .help("Fit the image to the pane (Esc)")
                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                    s.repo_image_viewer.zoom.reset(tx);
                })
                .build(k)
                .key("repo-explorer-image-fit"),
        )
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
    let preview = preview_source(source);
    let highlights = find_highlights_in(
        k,
        &find_hits.hits,
        if find_state.open {
            find_state.active
        } else {
            None
        },
        Some(&preview.line_starts),
        "repo-find-hit",
    );
    let mut panel = col().w_full().h_full().min_h(0.0);
    if preview.truncated {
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
    let view = CodeView::new(&preview.text)
        .language_opt(lang_for_path(path).map(str::to_string))
        .line_numbers(true)
        .gutter_width(REPO_PREVIEW_GUTTER)
        .selectable(true)
        .wrap(true)
        .wrap_anywhere(true)
        .padding(4.0, 6.0)
        .plain()
        .internal_scroll(false)
        .by_line(true)
        .text_highlights(highlights)
        .build(k)
        .key("repo-explorer-preview-text");
    panel.child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(14.0)
            .selection_group(true)
            .on_scroll_offset(find_state.watch_scroll())
            .child(view)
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

/// The source gutter width shared by every repository preview, matching the per-line renderer the
/// diff still uses.
const REPO_PREVIEW_GUTTER: f32 = 42.0;

/// The bounded text one repository preview draws, with the same per-line clip the per-line source
/// renderer applies. `line_starts` holds each rendered line's byte offset inside `text`, so find
/// hits (which are line-relative) can become whole-text `TextHighlight` ranges.
struct RepoPreviewSource {
    text: String,
    line_starts: Vec<usize>,
    truncated: bool,
}

fn preview_source(source: &str) -> RepoPreviewSource {
    let (preview, truncated) = crate::explorer::preview_slice(source);
    let mut text = String::with_capacity(preview.len());
    let mut line_starts = Vec::new();
    for (index, raw) in preview.split_inclusive('\n').enumerate() {
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let (display, _) = crate::find::preview_line_text(line);
        if index > 0 {
            text.push('\n');
        }
        line_starts.push(text.len());
        text.push_str(&display);
    }
    RepoPreviewSource {
        text,
        line_starts,
        truncated,
    }
}

/// The History sub-view uses the Files pane height. Compact layouts stack the list above the
/// detail; wide layouts keep yesterday's list + detail split.
fn repo_history_height(viewport_height: f32) -> f32 {
    const CHROME_ABOVE_AND_BELOW: f32 = 268.0;
    (viewport_height - CHROME_ABOVE_AND_BELOW).clamp(260.0, 760.0)
}

fn repo_history(s: &State, k: &Kit, repo: &Repo, compact: bool, viewport_height: f32) -> El {
    let mut body = col().w_full().gap(10.0);
    let Some(state) = s.repo_commits(repo) else {
        return body.child(loading_state(k, "Loading commit history…"));
    };
    body = body.child(repo_commits_toolbar(s, k, repo, state, compact));
    if state.picker_open {
        let repo_key = repo.key();
        let choose_repo = repo.clone();
        body = body.child(ref_picker(
            s,
            k,
            repo,
            &state.picker_filter,
            state.reference.as_ref(),
            "repo-commits",
            true,
            move |s: &mut State| {
                &mut s
                    .repo_commits
                    .entry(repo_key.clone())
                    .or_default()
                    .picker_filter
            },
            move |s: &mut State, kind: RepoRefKind, name: &str| {
                s.select_repo_commits_ref(&choose_repo, kind, name);
            },
        ));
    }
    let height = repo_history_height(viewport_height);
    let list = repo_commits_list(s, k, repo, state);
    let detail = repo_commit_detail(s, k, repo, state);
    if s.repo_history_collapsed {
        if compact {
            body.child(
                col()
                    .w_full()
                    .h(height)
                    .child(repo_history_rail(k, state, true))
                    .child(detail.w_full().grow(1.0).min_h(0.0)),
            )
        } else {
            body.child(
                row()
                    .w_full()
                    .h(height)
                    .items_stretch()
                    .child(repo_history_rail(k, state, false))
                    .child(detail.grow(1.0).min_w(0.0)),
            )
        }
    } else if compact {
        // Compact layouts stack the list above the detail with a draggable, persisted vertical
        // splice. Both panes keep real minimum heights so neither clips at 1040x680.
        let ratio = s.repo_history_compact_ratio.clamp(0.2, 0.75);
        let split = SplitPane::vertical(ratio, list, detail)
            .key("repo-history-split")
            .handle_key("repo-history-splitter")
            .label("Resize the commit history panes")
            .help("Drag the divider, or focus it and use the up and down arrow keys, to resize the commit list")
            .min_sizes(REPO_HISTORY_COMPACT_MIN_LIST, REPO_HISTORY_COMPACT_MIN_DETAIL)
            .divider_width(REPO_SPLIT_DIVIDER_WIDTH)
            .divider_color(k.c.border_muted)
            .active_color(k.c.border_focus)
            .handle_size(REPO_SPLITTER_WIDTH)
            .tab_stop(true)
            .step(0.02, 0.1)
            .on_change(|s: &mut State, ratio: f32| {
                s.set_repo_history_compact_ratio(ratio);
                s.save_repo_history_compact_ratio();
            })
            .on_double_press(|s: &mut State| s.reset_repo_history_size())
            .build(k);
        body.child(row().w_full().h(height).child(split))
    } else {
        // Wide layouts keep the list beside the detail with a persisted point width and a
        // readable minimum for the commit detail/diff.
        let available = repo_pane_available(repo_pane_span("repo-history-split"), 1040.0);
        let ratio = (s.repo_history_width / available).clamp(0.0, 1.0);
        let split = SplitPane::horizontal(ratio, list, detail)
            .key("repo-history-split")
            .handle_key("repo-history-splitter")
            .label("Resize the commit history list")
            .help("Drag the divider, or focus it and use the arrow keys, to resize the commit history list")
            .min_sizes(
                REPO_HISTORY_WIDTH_MIN,
                (available - REPO_HISTORY_WIDTH_MAX).max(REPO_HISTORY_DETAIL_MIN_WIDTH),
            )
            .divider_width(REPO_SPLIT_DIVIDER_WIDTH)
            .divider_color(k.c.border_muted)
            .active_color(k.c.border_focus)
            .handle_size(REPO_SPLITTER_WIDTH)
            .tab_stop(true)
            .step(0.02, 0.1)
            .on_change(move |s: &mut State, ratio: f32| {
                s.set_repo_history_width(ratio * available);
                s.save_repo_history_width();
            })
            .on_double_press(|s: &mut State| s.reset_repo_history_size())
            .build(k);
        body.child(row().w_full().h(height).child(split))
    }
}

/// Slim handle shown while the commit history list is collapsed. In wide layouts it is a left
/// rail; in compact stacked layouts it is a horizontal bar above the detail.
fn repo_history_rail(k: &Kit, _state: &RepoCommitsState, compact: bool) -> El {
    let help = "Show commit history list".to_string();
    let rail = if compact {
        row()
            .w_full()
            .h(34.0)
            .px(10.0)
            .gap(6.0)
            .center_y()
            .fill(k.c.layer_01)
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
            .child(icon(&icons::CLOCK, 14.0).color(k.c.icon_muted))
            .child(
                text("History")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted),
            )
            .child(el().grow(1.0))
            .child(icon(&icons::CHEVRON_DOWN, 11.0).color(k.c.icon_faint))
    } else {
        col()
            .w(34.0)
            .h_full()
            .py(12.0)
            .items_center()
            .fill(k.c.layer_01)
            .border_sides([0.0, 0.0, 0.0, 1.0], k.c.border_muted)
            .child(icon(&icons::CLOCK, 14.0).color(k.c.icon_muted))
    };
    k.interactive(rail)
        .key("repo-history-rail")
        .role("button")
        .label(help.clone())
        .help(help)
        .focusable(true)
        .focus_fill(k.c.hover)
        .focus_ring(2.0, -2.0, k.c.border_focus)
        .on_press(|s: &mut State| s.toggle_repo_history_collapsed())
        .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ")
            {
                s.toggle_repo_history_collapsed();
                true
            } else {
                false
            }
        })
}

fn repo_commits_toolbar(
    s: &State,
    k: &Kit,
    repo: &Repo,
    state: &RepoCommitsState,
    compact: bool,
) -> El {
    let repo_key = repo.key();
    let mut bar = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .key("repo-commits-toolbar");
    if let Some(path) = state.path_filter.clone() {
        let chip_row = row()
            .h(26.0)
            .px(8.0)
            .gap(5.0)
            .center()
            .radius(k.radius.md)
            .border(1.0, k.c.border_base)
            .fill(k.c.layer_01)
            .child(icon(&icons::FILE, 11.0).color(k.c.icon_faint))
            .child(
                text(crate::explorer::item_name(&path).to_string())
                    .font(k.ty.small_medium)
                    .color(k.c.text_base)
                    .max_w(if compact { 120.0 } else { 190.0 })
                    .truncate()
                    .help(path.clone()),
            )
            .child(
                IconButton::new(&icons::CLOSE)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help("Show the whole ref's history")
                    .on_press({
                        let repo = repo.clone();
                        move |s: &mut State| s.clear_repo_commits_path_filter(&repo)
                    })
                    .build(k)
                    .key("repo-commits-path-clear"),
            );
        bar = bar.child(chip_row.key("repo-commits-path-filter"));
    }
    let clear_repo = repo.clone();
    let mut group = repo_source_bar(k)
        .grow(1.0)
        .min_w(0.0)
        .child(commits_ref_trigger(s, k, repo, state, compact))
        .child(repo_source_divider(k))
        .child(repo_search_field(
            k,
            None,
            TextInput::new(&state.filter)
                .label("Filter commits")
                .placeholder("Filter commits…")
                .clear_button()
                .width(None)
                .height(26.0)
                .plain()
                .on_edit(move |s: &mut State| {
                    &mut s.repo_commits.entry(repo_key.clone()).or_default().filter
                })
                .on_action(move |s: &mut State, _: &mut rune::Tx| {
                    s.clear_repo_commits_filter(&clear_repo);
                })
                .build(k)
                .key("repo-commits-search"),
            "repo-commits-search",
            "Filter commits by message or author".to_string(),
            true,
        ));
    if state.loading {
        group = group.child(
            Spinner::new()
                .size(11.0)
                .build(k)
                .key("repo-commits-spinner"),
        );
    }
    bar = bar.child(group);
    bar
}

fn repo_commits_list(s: &State, k: &Kit, repo: &Repo, state: &RepoCommitsState) -> El {
    let rows = state.visible_commits();
    let mut pane = col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .border_sides([0.0, 1.0, 0.0, 0.0], k.c.border_muted)
        .child({
            let at_default = (s.repo_history_width - REPO_HISTORY_WIDTH_DEFAULT).abs() < 0.5
                && (s.repo_history_compact_ratio - REPO_HISTORY_COMPACT_RATIO_DEFAULT).abs()
                    < 0.005;
            row()
                .w_full()
                .min_h(34.0)
                .px(10.0)
                .py(5.0)
                .gap(3.0)
                .center_y()
                .key("repo-commits-count")
                .help(format!("{} commits loaded", state.commits.len()))
                .child(section_label(
                    k,
                    if state.path_filter.is_some() {
                        "Commits touching this file"
                    } else {
                        "History"
                    },
                ))
                .child(el().grow(1.0))
                .child(if at_default {
                    el()
                } else {
                    IconButton::new(&icons::RESET_WIDTH)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .label("Reset commit history size")
                        .help("Reset the commit history panes to their default size")
                        .on_press(|s: &mut State| s.reset_repo_history_size())
                        .build(k)
                        .key("repo-history-reset-size")
                })
                .child(
                    IconButton::new(&icons::SIDEBAR)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .label("Hide commit history list")
                        .help("Hide the commit history list; reopen it from the History rail")
                        .on_press(|s: &mut State| s.toggle_repo_history_collapsed())
                        .build(k)
                        .key("repo-history-list-hide"),
                )
        });
    let body = if state.commits.is_empty() {
        if let Some(error) = state.error.as_deref() {
            col()
                .w_full()
                .padding(10.0)
                .gap(8.0)
                .key("repo-commits-error")
                .child(banner(
                    k,
                    Tone::Danger,
                    "Could not load commits",
                    error,
                    None,
                ))
                .child(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press({
                            let repo = repo.clone();
                            move |s: &mut State| s.refresh_repo_commits(&repo)
                        })
                        .build(k)
                        .key("repo-commits-retry"),
                )
        } else if !state.loaded {
            loading_state(k, "Loading commits…").key("repo-commits-loading")
        } else {
            compact_notice(
                k,
                if state.path_filter.is_some() {
                    "No commits touched this file"
                } else {
                    "No commits"
                },
                "This ref has no commits. Try another branch or tag.",
            )
            .key("repo-commits-empty")
        }
    } else if rows.is_empty() {
        compact_notice(
            k,
            "No commits match this filter",
            "Clear the filter to see all commits.",
        )
        .key("repo-commits-filter-empty")
    } else {
        let mut list =
            focus_list(col().w_full().gap(0.0), "Commit history").key("repo-commits-list");
        for commit in &rows {
            list = list.child(commit_row(s, k, repo, commit, state.selected.as_deref()));
        }
        let mut footer = col().w_full().gap(6.0).padding(8.0);
        if let Some(error) = state.error.as_deref() {
            footer = footer.child(banner(
                k,
                Tone::Warning,
                "Could not load older commits",
                error,
                None,
            ));
        }
        if state.exhausted {
            footer = footer.child(
                text("End of history.")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .key("repo-commits-end"),
            );
        } else if state.commits.len() >= crate::explorer::MAX_COMMITS {
            footer = footer.child(
                text(format!(
                    "Showing the first {} commits. Narrow the ref or file to see more.",
                    crate::explorer::MAX_COMMITS
                ))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key("repo-commits-capped"),
            );
        } else if !state.loading {
            footer = footer.child(
                text_action(k, "Load older commits", k.c.text_accent, {
                    let repo = repo.clone();
                    move |s: &mut State| s.load_repo_commits(&repo, true)
                })
                .key("repo-commits-load-older")
                .help("Load more commits")
                .focusable(true)
                .press_on_return()
                .focus_fill(k.c.hover)
                .no_focus_ring(),
            );
        }
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(12.0)
            .child(list)
            .child(footer)
            .scroll_bar(k)
            .key("repo-commits-list-scroll")
    };
    pane = pane.child(el().w_full().grow(1.0).min_h(0.0).child(body));
    pane
}

fn commit_row(s: &State, k: &Kit, repo: &Repo, commit: &RepoCommit, selected: Option<&str>) -> El {
    let is_selected = selected == Some(commit.id.as_str());
    let summary = {
        let summary = commit.summary();
        if summary.is_empty() {
            "(no message)"
        } else {
            summary
        }
    };
    let repo = repo.clone();
    let id = commit.id.clone();
    let focus_id = commit.id.clone();
    let focus_repo = repo.clone();
    let when = if commit.authored.trim().is_empty() {
        commit.committed.as_str()
    } else {
        commit.authored.as_str()
    };
    k.interactive(
        row()
            .w_full()
            .px(10.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .radius(k.radius.sm)
            .fill(if is_selected {
                selection_fill(k)
            } else {
                Color::TRANSPARENT
            })
            .child(
                text(commit.short_id().to_string())
                    .font(k.ty.mono)
                    .color(if is_selected {
                        k.c.text_accent
                    } else {
                        k.c.text_faint
                    }),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text(summary.to_string())
                            .font(k.ty.ui)
                            .color(k.c.text_base)
                            .truncate()
                            .help(commit.message.clone()),
                    )
                    .child(
                        row()
                            .w_full()
                            .gap(7.0)
                            .center_y()
                            .child(
                                text(if commit.author_name.is_empty() {
                                    "Unknown author".to_string()
                                } else {
                                    commit.author_name.clone()
                                })
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .max_w(150.0)
                                .truncate(),
                            )
                            .child(
                                text(relative_time(when))
                                    .font(k.ty.small)
                                    .color(k.c.text_faint)
                                    .help(when.to_string()),
                            ),
                    ),
            )
            .child({
                let menu_id = commit.id.clone();
                let menu_open = s
                    .repo_commit_menu
                    .as_ref()
                    .is_some_and(|menu| matches!(menu, RepoCommitMenu::Row(id) if id.as_str() == menu_id.as_str()));
                IconButton::new(&icons::MORE)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .expanded(menu_open)
                    .help("Commit actions")
                    .on_press(move |s: &mut State| {
                        s.toggle_repo_commit_menu(RepoCommitMenu::Row(menu_id.clone()));
                    })
                    .build(k)
                    .key(format!("repo-commit-more-{}", commit.id))
            }),
    )
    .key(format!("repo-commit-{}", commit.id))
    .help(format!("Open commit {}", commit.short_id()))
    .on_press(move |s: &mut State| s.select_repo_commit(&repo, &id))
    .on_focus_change(move |s: &mut State, focused: bool, _: &mut rune::Tx| {
        if focused {
            // Moving the cursor never fetches; the detail loads on Enter/click only.
            s.ensure_repo_commits(&focus_repo).select(&focus_id);
        }
    })
    .focusable(true)
    .focus_selected(is_selected)
    .focus_fill(k.c.hover)
    .no_focus_ring()
}

fn repo_commit_detail(s: &State, k: &Kit, repo: &Repo, state: &RepoCommitsState) -> El {
    let mut pane = col()
        .key("repo-commit-detail")
        .w_full()
        .grow(1.0)
        .min_h(0.0);
    let Some(detail) = state.detail.as_ref() else {
        return pane.child(
            empty_state(
                k,
                &icons::CLOCK,
                "Select a commit",
                "Choose a commit to read its full message, parents and changed files.",
                None,
            )
            .key("repo-commit-detail-empty"),
        );
    };
    let commit_url =
        crate::model::repo_commit_web_url(&repo.org_url, &repo.project, &repo.name, &detail.id);
    let short_id: String = detail.id.chars().take(8).collect();
    let mut header = row()
        .w_full()
        .px(12.0)
        .py(6.0)
        .gap(7.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .child(selectable_text(
            k,
            text(short_id)
                .font(k.ty.mono)
                .color(k.c.text_base)
                .key("repo-commit-detail-id")
                .help(detail.id.clone()),
        ))
        .child(el().grow(1.0));
    let can_newer = state.can_step_detail(-1);
    let can_older = state.can_step_detail(1);
    header = header
        .child(
            IconButton::new(&icons::ARROW_UP)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(!can_newer)
                .label("Newer commit")
                .help("Show the newer commit in the filtered history")
                .on_press({
                    let repo = repo.clone();
                    move |s: &mut State| {
                        s.step_repo_commit(&repo, -1);
                    }
                })
                .build(k)
                .key("repo-commit-newer"),
        )
        .child(
            IconButton::new(&icons::ARROW_DOWN)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(!can_older)
                .label("Older commit")
                .help("Show the older commit in the filtered history")
                .on_press({
                    let repo = repo.clone();
                    move |s: &mut State| {
                        s.step_repo_commit(&repo, 1);
                    }
                })
                .build(k)
                .key("repo-commit-older"),
        );
    let copy_id = detail.id.clone();
    let copy_key = "repo-commit-copy";
    header = header.child(
        CopyButton::on_press_tx(move |s: &mut State, tx: &mut rune::Tx| {
            s.copy_text(Some(copy_key), &copy_id, None, tx);
        })
        .copied(s.copy_copied(copy_key))
        .icon(&icons::COPY)
        .icon_variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .help("Copy the full commit id")
        .build(k)
        .key(copy_key),
    );
    let open_url = commit_url.clone();
    header = header.child(
        IconButton::new(&icons::EXTERNAL)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .help("Open this commit in Azure DevOps")
            .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                open_external(tx, &open_url);
            })
            .build(k)
            .key("repo-commit-open"),
    );
    header = header.child(
        IconButton::new(&icons::MORE)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .expanded(s.repo_commit_menu == Some(RepoCommitMenu::Detail))
            .help("Commit actions")
            .on_press(|s: &mut State| s.toggle_repo_commit_menu(RepoCommitMenu::Detail))
            .build(k)
            .key("repo-commit-detail-more"),
    );
    if detail.selected_file.is_some() {
        header = header.child(
            IconButton::new(&icons::CLOSE)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Back to the changed files")
                .on_press({
                    let repo = repo.clone();
                    move |s: &mut State| {
                        s.close_repo_commit_file(&repo);
                    }
                })
                .build(k)
                .key("repo-commit-file-close"),
        );
    }
    pane = pane.child(header);

    if detail.loading && detail.commit.is_none() {
        return pane.child(loading_state(k, "Loading commit…").key("repo-commit-detail-loading"));
    }
    if let Some(error) = detail.error.as_deref() {
        return pane.child(
            col()
                .w_full()
                .padding(12.0)
                .gap(8.0)
                .key("repo-commit-detail-error")
                .child(banner(
                    k,
                    Tone::Danger,
                    "Could not load this commit",
                    error,
                    None,
                ))
                .child(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press({
                            let repo = repo.clone();
                            let id = detail.id.clone();
                            move |s: &mut State| s.select_repo_commit(&repo, &id)
                        })
                        .build(k)
                        .key("repo-commit-detail-retry"),
                ),
        );
    }
    let Some(commit) = detail.commit.as_ref() else {
        return pane.child(
            compact_notice(
                k,
                "Commit unavailable",
                "Select a commit to load its details.",
            )
            .key("repo-commit-detail-empty"),
        );
    };

    if let Some(path) = detail.selected_file.clone() {
        pane = pane.child(commit_file_preview(s, k, repo, state, detail, &path));
        return pane;
    }

    let mut content = col().w_full().gap(10.0).padding(12.0);
    let subject = if commit.summary().is_empty() {
        "(no message)"
    } else {
        commit.summary()
    };
    content = content.child(
        text(subject.to_string())
            .font(k.text(ts(14.0, 600.0, 19.0)))
            .color(k.c.text_base)
            .wrap()
            .key("repo-commit-subject"),
    );
    if !commit.body().is_empty() {
        content = content.child(
            text(commit.body().to_string())
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap()
                .selectable(true)
                .key("repo-commit-message"),
        );
    }
    let authored = if commit.authored.trim().is_empty() {
        commit.committed.as_str()
    } else {
        commit.authored.as_str()
    };
    let author = if commit.author_email.trim().is_empty() {
        author_label(&commit.author_name)
    } else {
        format!(
            "{} <{}>",
            author_label(&commit.author_name),
            commit.author_email
        )
    };
    content = content.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .key("repo-commit-author")
            .child(
                text(author)
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .help(authored.to_string()),
            )
            .child(
                text(relative_time(authored))
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .help(authored.to_string()),
            ),
    );
    if !commit.parents.is_empty() {
        let mut parents = row().w_full().gap(6.0).center_y().flex_wrap();
        parents = parents.child(section_label(k, "Parents"));
        for (index, parent) in commit.parents.iter().take(2).enumerate() {
            let repo = repo.clone();
            let parent = parent.clone();
            let short: String = parent.chars().take(8).collect();
            parents = parents.child(
                k.interactive(
                    row()
                        .h(22.0)
                        .px(7.0)
                        .radius(k.radius.sm)
                        .center()
                        .child(text(short).font(k.ty.mono).color(k.c.text_muted)),
                )
                .key(format!("repo-commit-parent-{index}"))
                .help(format!("Open parent commit {parent}"))
                .on_press(move |s: &mut State| s.select_repo_commit(&repo, &parent))
                .focusable(true)
                .focus_fill(k.c.hover)
                .no_focus_ring(),
            );
        }
        content = content.child(parents.key("repo-commit-parents"));
    }
    content = content.child(divider(k));
    let summary = detail.summary();
    let total = summary.total();
    let visible = detail.visible_changes();
    let filtered = detail.has_file_filter();
    let count_label = if filtered {
        format!("{} of {}", visible.len(), total)
    } else {
        format!("{total}")
    };
    content = content.child(
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .key("repo-commit-changes-header")
            .child(section_label(k, "Changed files"))
            .child(
                text(count_label)
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .key("repo-commit-changes-count"),
            )
            .child(el().grow(1.0)),
    );
    if total == 0 {
        content = content.child(compact_notice(
            k,
            "No changed files",
            "This commit reports no file changes.",
        ));
    } else {
        // Summary badges count every file in the commit and double as kind filters. Zero-count
        // kinds are omitted so root commits never show an empty Edited/Renamed chip.
        let mut chips = row()
            .w_full()
            .gap(5.0)
            .flex_wrap()
            .key("repo-commit-change-summary");
        for kind in CommitChangeKind::SUMMARY
            .into_iter()
            .chain((summary.other > 0).then_some(CommitChangeKind::Other))
        {
            let count = summary.count(kind);
            if count == 0 {
                continue;
            }
            chips = chips.child(commit_summary_chip(k, repo, detail, kind, count));
        }
        content = content.child(chips);
        let edit_repo = repo.clone();
        let clear_repo = repo.clone();
        // One stable full-width field owns the only clear affordance; the X clears both the
        // text and the kind chip filter so the row never gains or loses a sibling control.
        content = content.child(
            TextInput::new(&detail.file_filter)
                .label("Filter changed files")
                .placeholder("Filter changed files…")
                .leading_icon(&icons::SEARCH)
                .clear_button()
                .clear_button_label("Clear changed-file filters")
                .width(None)
                .height(28.0)
                .on_edit(move |s: &mut State| s.repo_commit_detail_filter_mut(&edit_repo))
                .on_action(move |s: &mut State, _: &mut rune::Tx| {
                    s.clear_repo_commit_file_filters(&clear_repo);
                })
                .build(k)
                .key("repo-commit-file-filter"),
        );
        if visible.is_empty() {
            content = content.child(
                compact_notice(
                    k,
                    "No changed files match these filters",
                    "Clear the filter to see all changed files.",
                )
                .key("repo-commit-files-filter-empty"),
            );
        } else {
            let mut files = col().w_full().gap(1.0).key("repo-commit-files");
            for change in visible {
                files = files.child(commit_change_row(k, repo, change));
            }
            content = content.child(files);
            if detail.truncated {
                content = content.child(
                    text(format!(
                        "Showing the first {} changed files.",
                        crate::explorer::MAX_COMMIT_CHANGES
                    ))
                    .font(k.ty.small)
                    .color(k.c.text_faint),
                );
            }
        }
    }
    pane.child(
        el().w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(14.0)
            .child(content)
            .scroll_bar(k)
            .key("repo-commit-detail-scroll"),
    )
}

fn author_label(name: &str) -> String {
    if name.trim().is_empty() {
        "Unknown author".to_string()
    } else {
        name.to_string()
    }
}

fn change_tone(label: &str) -> Tone {
    match label {
        "Added" => Tone::Success,
        "Deleted" => Tone::Danger,
        "Renamed" | "Branched" => Tone::Info,
        _ => Tone::Muted,
    }
}

/// One summary/filter badge above the commit's changed-file list. It shows the kind's count
/// across the whole commit and toggles a kind filter without changing the list or fetching.
fn commit_summary_chip(
    k: &Kit,
    repo: &Repo,
    detail: &crate::explorer::RepoCommitDetailState,
    kind: CommitChangeKind,
    count: usize,
) -> El {
    let active = detail.kind_filter == Some(kind);
    let fg = tone_fg(k, change_tone(kind.label()));
    let press_repo = repo.clone();
    let key_repo = repo.clone();
    let label = kind.label();
    let press_label = label.to_ascii_lowercase();
    k.interactive(
        row()
            .h(22.0)
            .px(7.0)
            .gap(4.0)
            .center()
            .radius(k.radius.sm + 2.0)
            .fill(if active {
                fg.alpha(0.18)
            } else {
                Color::TRANSPARENT
            })
            .child(
                text(format!("{label} {count}"))
                    .font(k.ty.small_medium)
                    .color(fg),
            ),
    )
    .key(format!("repo-commit-kind-{}", kind.key()))
    .role("button")
    .checked(active)
    .label(format!("{label} files: {count}"))
    .help(if active {
        "Show every changed file".to_string()
    } else {
        format!("Show only {press_label} changed files")
    })
    .focusable(true)
    .focus_fill(k.c.hover)
    .focus_ring(2.0, -2.0, k.c.border_focus)
    .on_press(move |s: &mut State| s.toggle_repo_commit_kind_filter(&press_repo, kind))
    .on_key(
        move |s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ")
            {
                s.toggle_repo_commit_kind_filter(&key_repo, kind);
                true
            } else {
                false
            }
        },
    )
}

fn commit_change_row(k: &Kit, repo: &Repo, change: &RepoCommitChange) -> El {
    let label = change.label();
    let kind = change.kind();
    let (glyph, glyph_color) = match kind {
        CommitChangeKind::Added => (&icons::PLUS, k.c.success.fg),
        CommitChangeKind::Deleted => (&icons::DELETE, k.c.danger.fg),
        CommitChangeKind::Renamed => (&icons::SWAP, k.c.info.fg),
        _ => (&icons::FILE, k.c.icon_faint),
    };
    let mut body = col().grow(1.0).min_w(0.0).gap(1.0).child(
        text(change.path.clone())
            .font(k.ty.mono)
            .color(if kind == CommitChangeKind::Deleted {
                k.c.text_muted
            } else {
                k.c.text_base
            })
            .truncate()
            .help(change.path.clone()),
    );
    if let Some(original) = change.original_path.as_deref()
        && original != change.path
    {
        body = body.child(
            row()
                .w_full()
                .gap(4.0)
                .center_y()
                .child(icon(&icons::CHEVRON_RIGHT, 9.0).color(k.c.icon_faint))
                .child(
                    text(format!("from {original}"))
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .help(format!("Renamed from {original}")),
                ),
        );
    }
    let line = row()
        .w_full()
        .min_h(28.0)
        .px(6.0)
        .py(4.0)
        .gap(7.0)
        .center_y()
        .radius(k.radius.sm)
        .child(icon(glyph, 12.0).color(glyph_color))
        .child(body)
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(tone_fg(k, change_tone(label))),
        );
    let repo = repo.clone();
    let path = change.path.clone();
    k.interactive(line)
        .key(format!("repo-commit-file-{}", change.path))
        .help(format!("Preview {} ({label})", change.path))
        .on_press(move |s: &mut State| s.select_repo_commit_file(&repo, &path))
        .focusable(true)
        .focus_fill(k.c.hover)
        .no_focus_ring()
}

fn commit_file_preview(
    s: &State,
    k: &Kit,
    repo: &Repo,
    state: &RepoCommitsState,
    detail: &crate::explorer::RepoCommitDetailState,
    path: &str,
) -> El {
    let url = crate::model::repo_item_web_url(
        &repo.org_url,
        &repo.project,
        &repo.name,
        path,
        "GC",
        &detail.id,
    );
    let has_parent = detail.has_parent();
    let change = detail.change(path);
    let label = change.map_or("Changed", |change| change.diff_label(has_parent));
    let original = change
        .and_then(|change| change.original_path.as_deref())
        .filter(|original| has_parent && *original != path && !original.trim().is_empty());
    let diff = detail.diff(path).map(Arc::as_ref);
    let split_available = detail.split_available(path);
    let layout = if state.diff_layout == DiffLayout::SideBySide && split_available {
        DiffLayout::SideBySide
    } else {
        DiffLayout::Unified
    };
    let wraps = state.wraps();
    let copy_path = path.to_string();
    let file_url = url.clone();
    let mut header = row()
        .w_full()
        .px(12.0)
        .py(6.0)
        .gap(7.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .child(selectable_text(
            k,
            text(path.to_string())
                .font(k.ty.mono)
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help(path.to_string()),
        ))
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(tone_fg(k, change_tone(label)))
                .key("repo-commit-file-status"),
        );
    if let Some(diff) = diff
        && !diff.binary
        && !diff.too_large
        && diff.has_changes()
    {
        header = header.child(
            row()
                .gap(5.0)
                .center_y()
                .key("repo-commit-file-stats")
                .child(
                    text(format!("+{}", diff.additions))
                        .font(k.ty.small_medium)
                        .color(k.c.success.fg),
                )
                .child(
                    text(format!("−{}", diff.deletions))
                        .font(k.ty.small_medium)
                        .color(k.c.danger.fg),
                ),
        );
    }
    header = header.child(
        text_action(k, "History", k.c.text_accent, {
            let history_repo = repo.clone();
            let history_path = path.to_string();
            move |s: &mut State| s.show_repo_file_history(&history_repo, &history_path)
        })
        .key("repo-commit-file-history")
        .help("Show the commits that touched this file at the selected ref")
        .focusable(true)
        .press_on_return()
        .focus_fill(k.c.hover)
        .focus_ring(2.0, -2.0, k.c.border_focus),
    );
    header = header
        .child(
            CopyButton::on_press_tx(move |s: &mut State, tx: &mut rune::Tx| {
                s.copy_text(Some("repo-commit-file-copy"), &copy_path, None, tx);
            })
            .copied(s.copy_copied("repo-commit-file-copy"))
            .icon(&icons::COPY)
            .icon_variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .help("Copy this file path")
            .build(k)
            .key("repo-commit-file-copy"),
        )
        .child(
            IconButton::new(&icons::EXTERNAL)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Open this file at the commit in Azure DevOps")
                .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                    open_external(tx, &file_url);
                })
                .build(k)
                .key("repo-commit-file-open"),
        )
        .key("repo-commit-file-header");
    let (context_label, context_help) = match detail.first_parent() {
        None => (
            "Root commit".to_string(),
            "Compared with an empty base".to_string(),
        ),
        Some(parent)
            if detail
                .commit
                .as_ref()
                .is_some_and(|commit| commit.parents.len() > 1) =>
        {
            let short: String = parent.chars().take(8).collect();
            (
                format!("Compared with first parent {short}"),
                format!("Merge commit compared with its first parent {parent}"),
            )
        }
        Some(parent) => {
            let short: String = parent.chars().take(8).collect();
            (
                format!("Compared with parent {short}"),
                format!("Compared with parent {parent}"),
            )
        }
    };
    let mut toggle = segmented_compact(k).key("repo-commit-diff-layout");
    toggle = toggle.child(
        segment_button(
            k,
            "Unified",
            layout == DiffLayout::Unified,
            "repo-commit-diff-unified",
            {
                let repo = repo.clone();
                move |s: &mut State| s.set_repo_commit_diff_layout(&repo, DiffLayout::Unified)
            },
        )
        .help("Show old and new code in one column"),
    );
    if split_available {
        toggle = toggle.child(
            segment_button(
                k,
                "Split",
                layout == DiffLayout::SideBySide,
                "repo-commit-diff-split",
                {
                    let repo = repo.clone();
                    move |s: &mut State| {
                        s.set_repo_commit_diff_layout(&repo, DiffLayout::SideBySide)
                    }
                },
            )
            .help("Show old and new code side by side"),
        );
    } else {
        toggle = toggle.child(
            row()
                .h(24.0)
                .px(8.0)
                .center()
                .radius(k.radius.sm + 2.0)
                .child(
                    text("Split")
                        .font(k.ty.small_medium)
                        .color(k.c.text_faint.alpha(0.55)),
                )
                .key("repo-commit-diff-split")
                .help("Split view is not available for added or deleted files"),
        );
    }
    let mut wrap_toggle = segmented_compact(k).key("repo-commit-diff-wrap-toggle");
    wrap_toggle = wrap_toggle.child(
        segment_button(k, "Wrap", wraps, "repo-commit-diff-wrap", {
            let repo = repo.clone();
            move |s: &mut State| s.toggle_repo_commit_diff_wrap(&repo)
        })
        .help(if wraps {
            "Wrap long code lines inside the pane"
        } else {
            "Unwrap long code lines and scroll horizontally"
        }),
    );
    let mut context_info = row().grow(1.0).min_w(0.0).gap(6.0).center_y().child(
        text(context_label)
            .font(k.ty.small)
            .color(k.c.text_faint)
            .truncate()
            .help(context_help),
    );
    if let Some(original) = original {
        context_info = context_info.child(
            text(format!("from {original}"))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help(format!("Renamed from {original}")),
        );
    }
    let context = row()
        .w_full()
        .px(12.0)
        .py(5.0)
        .gap(8.0)
        .center_y()
        .key("repo-commit-diff-context")
        .child(context_info)
        .child(toggle)
        .child(wrap_toggle);
    let body = if detail.is_loading_file(path) {
        super::diff::commit_diff_loading(k, layout == DiffLayout::SideBySide)
    } else if let Some(error) = detail.file_error(path) {
        let retry_repo = repo.clone();
        let retry_path = path.to_string();
        el().w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .w_full()
                    .padding(12.0)
                    .gap(8.0)
                    .key("repo-commit-file-error")
                    .child(banner(
                        k,
                        Tone::Danger,
                        "Could not load this diff",
                        error,
                        None,
                    ))
                    .child(
                        Button::new("Retry")
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(move |s: &mut State| {
                                s.select_repo_commit_file(&retry_repo, &retry_path)
                            })
                            .build(k)
                            .key("repo-commit-file-retry"),
                    ),
            )
    } else if let Some(diff) = diff {
        if diff.binary {
            let (title, body) = if diff::is_image_path(path) {
                (
                    "Image file",
                    "Image changes are not previewed here. Open this file in Azure DevOps to compare it."
                        .to_string(),
                )
            } else {
                (
                    "Binary file",
                    diff.note
                        .clone()
                        .unwrap_or_else(|| "Binary files are not previewed here.".into()),
                )
            };
            commit_diff_fallback(k, &url, title, &body)
        } else if diff.too_large {
            commit_diff_fallback(
                k,
                &url,
                "File too large",
                diff.note
                    .as_deref()
                    .unwrap_or("This file is too large to preview."),
            )
        } else if diff.lines.is_empty() {
            if diff.note.as_deref() == Some("No textual differences.") {
                el().w_full().grow(1.0).min_h(0.0).child(
                    compact_notice(
                        k,
                        "No textual changes",
                        if label == "Renamed" {
                            "This file was renamed without content changes."
                        } else {
                            "This file is identical before and after this commit."
                        },
                    )
                    .key("repo-commit-file-no-changes"),
                )
            } else {
                commit_diff_fallback(
                    k,
                    &url,
                    "Diff unavailable",
                    diff.note
                        .as_deref()
                        .unwrap_or("The diff could not be loaded for this file."),
                )
            }
        } else {
            super::diff::commit_diff_body(k, path, diff, layout, wraps)
        }
    } else {
        el().w_full().grow(1.0).min_h(0.0).child(
            compact_notice(
                k,
                "Diff not loaded",
                "Select this file again to load its diff.",
            )
            .key("repo-commit-file-empty"),
        )
    };
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(header)
        .child(context)
        .child(el().w_full().grow(1.0).min_h(0.0).child(body))
}

fn commit_diff_fallback(k: &Kit, url: &str, title: &str, body: &str) -> El {
    let open_url = url.to_string();
    let action = IconButton::new(&icons::EXTERNAL)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Open in Azure DevOps")
        .help("Open this file in Azure DevOps in the default browser")
        .on_press(move |_: &mut State, tx: &mut rune::Tx| {
            open_external(tx, &open_url);
        })
        .build(k)
        .key("repo-commit-file-fallback-open");
    el().w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(12.0)
        .child(
            col()
                .w_full()
                .padding(18.0)
                .gap(6.0)
                .center()
                .key("repo-commit-file-fallback")
                .child(icon_tile(
                    36.0,
                    &icons::WARNING,
                    18.0,
                    k.c.icon_muted,
                    k.c.layer_02,
                ))
                .child(text(title).font(k.ty.ui_medium).color(k.c.text_base))
                .child(
                    text(body)
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .max_w(420.0)
                        .center()
                        .wrap(),
                )
                .child(action.pt(4.0)),
        )
}

/// The Refs sub-view: the existing branches/tags table, full width, with the tabs, filter and
/// actions in one toolbar. The ref picker is deliberately absent here because it would repeat
/// the rows below it.
fn repo_refs(s: &State, k: &Kit, repo: &Repo, compact: bool, viewport_height: f32) -> El {
    let mut body = col().w_full().gap(10.0);
    let Some(state) = s.repo_branch_list(repo) else {
        return body.child(loading_state(k, "Loading branches and tags…"));
    };
    body = body.child(repo_branches_toolbar(s, k, repo, state, compact));
    let height = repo_history_height(viewport_height);
    body.child(
        col()
            .w_full()
            .h(height)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(14.0)
            .child(branches_body(s, k, repo, state))
            .scroll_bar(k)
            .key("repo-branches-scroll"),
    )
}

fn repo_branches_toolbar(
    s: &State,
    k: &Kit,
    repo: &Repo,
    state: &RepoBranchesState,
    compact: bool,
) -> El {
    let mut toggle = segmented_compact(k).key("repo-branches-tabs");
    for tab in RepoBranchesTab::ALL {
        let count = match tab {
            RepoBranchesTab::Branches => state.branches.len(),
            RepoBranchesTab::Tags => state.tags.len(),
        };
        let label = if compact {
            tab.label().to_string()
        } else {
            format!("{} {count}", tab.label())
        };
        toggle = toggle.child(segment_button(
            k,
            label,
            state.tab == tab,
            format!("repo-branches-tab-{}", tab.label().to_ascii_lowercase()),
            {
                let repo = repo.clone();
                move |s: &mut State| s.select_repo_branch_tab(&repo, tab)
            },
        ));
    }
    let loading = state.loading || state.tags_loading;
    let edit_repo = repo.clone();
    let clear_repo = repo.clone();
    let mut group = repo_source_bar(k)
        .grow(1.0)
        .min_w(0.0)
        .key("repo-branches-source-bar")
        .child(toggle)
        .child(repo_source_divider(k))
        .child(repo_search_field(
            k,
            None,
            TextInput::new(&state.search)
                .label("Filter branches and tags")
                .placeholder(if state.tab == RepoBranchesTab::Tags {
                    "Filter tags…"
                } else {
                    "Filter branches…"
                })
                .clear_button()
                .width(None)
                .height(26.0)
                .plain()
                .on_edit(move |s: &mut State| {
                    &mut s
                        .repo_branch_lists
                        .entry(crate::state::branch_key(
                            &edit_repo.org_url,
                            &edit_repo.project,
                            &edit_repo.name,
                        ))
                        .or_default()
                        .search
                })
                .on_action(move |s: &mut State, _: &mut rune::Tx| {
                    s.clear_repo_branch_search(&clear_repo);
                })
                .build(k)
                .key("repo-branches-search"),
            "repo-branches-search",
            "Filter branches and tags by name".to_string(),
            true,
        ));
    if loading {
        group = group.child(
            Spinner::new()
                .size(11.0)
                .build(k)
                .key("repo-branches-spinner"),
        );
    }
    row()
        .w_full()
        .h(28.0)
        .gap(8.0)
        .center_y()
        .key("repo-branches-toolbar")
        .child(group)
        .child(
            Button::new("More actions")
                .variant(ButtonVariant::Outline)
                .icon(&icons::MORE)
                .control_size(ControlSize::Small)
                .expanded(s.repo_refs_menu)
                .help("Create a branch or tag, or refresh refs")
                .on_press(|s: &mut State| s.toggle_repo_refs_menu())
                .build(k)
                .key("repo-refs-more"),
        )
}

fn branches_stats_notice(k: &Kit, repo: &Repo, state: &RepoBranchesState) -> Option<El> {
    if state.tab != RepoBranchesTab::Branches || state.branches.is_empty() {
        return None;
    }
    let mut footer = row().w_full().gap(8.0).center_y().flex_wrap();
    if state.stats_unavailable {
        footer = footer.child(
            row()
                .gap(6.0)
                .center_y()
                .child(icon(&icons::INFO, 11.0).color(k.c.text_faint))
                .child(
                    text("Ahead/behind unavailable for this repository.")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .wrap(),
                )
                .help("Branches still browse, copy and open.")
                .key("repo-branches-stats-unavailable"),
        );
    } else if state.stats_remaining() > 0 && !state.loading {
        footer = footer.child(
            text_action(k, "Load more branch stats", k.c.text_accent, {
                let repo = repo.clone();
                move |s: &mut State| s.load_more_repo_branch_stats(&repo)
            })
            .key("repo-branches-load-more")
            .help("Load ahead/behind for more branches")
            .focusable(true)
            .press_on_return()
            .focus_fill(k.c.hover)
            .no_focus_ring(),
        );
    } else {
        return None;
    }
    Some(footer.key("repo-branches-stats-footer"))
}

fn branches_body(s: &State, k: &Kit, repo: &Repo, state: &RepoBranchesState) -> El {
    match state.tab {
        RepoBranchesTab::Branches => {
            if let Some(error) = state.error.as_deref()
                && state.branches.is_empty()
            {
                return col()
                    .w_full()
                    .padding(10.0)
                    .gap(8.0)
                    .key("repo-branches-error")
                    .child(banner(
                        k,
                        Tone::Danger,
                        "Could not load branches",
                        error,
                        None,
                    ))
                    .child(branch_retry(k, repo))
                    .key("repo-branches-error");
            }
            if state.branches.is_empty() {
                return if state.loading || !state.loaded {
                    loading_state(k, "Loading branches…").key("repo-branches-loading")
                } else {
                    compact_notice(
                        k,
                        "No branches",
                        "This repository has no branches to browse yet.",
                    )
                    .key("repo-branches-empty")
                };
            }
            let rows = state.filtered_branches();
            if rows.is_empty() {
                return compact_notice(
                    k,
                    "No branches match this filter",
                    "Clear the filter to see every branch.",
                )
                .key("repo-branches-filter-empty");
            }
            let entries = s.branch_picker_entries(&repo.org_url, &repo.project, &repo.name);
            let by_name: std::collections::HashMap<&str, &crate::state::BranchEntry> = entries
                .iter()
                .map(|entry| (entry.name.trim(), entry))
                .collect();
            let mut list = focus_list(col().w_full().gap(1.0), "Branches");
            for name in rows {
                list = list.child(branch_row(
                    s,
                    k,
                    repo,
                    state,
                    name,
                    by_name.get(name.trim()).copied(),
                ));
            }
            let mut body = col()
                .w_full()
                .gap(4.0)
                .child(list.key("repo-branches-list"));
            if let Some(footer) = branches_stats_notice(k, repo, state) {
                body = body.child(footer);
            }
            body
        }
        RepoBranchesTab::Tags => {
            if let Some(error) = state.tags_error.as_deref()
                && state.tags.is_empty()
            {
                return col()
                    .w_full()
                    .padding(10.0)
                    .gap(8.0)
                    .child(banner(k, Tone::Danger, "Could not load tags", error, None))
                    .child(branch_retry(k, repo))
                    .key("repo-tags-error");
            }
            if state.tags.is_empty() {
                return if state.tags_loading || !state.tags_loaded {
                    loading_state(k, "Loading tags…").key("repo-tags-loading")
                } else {
                    compact_notice(k, "No tags", "This repository has no tags yet.")
                        .key("repo-tags-empty")
                };
            }
            let rows = state.filtered_tags();
            if rows.is_empty() {
                return compact_notice(
                    k,
                    "No tags match this filter",
                    "Clear the filter to see every tag.",
                )
                .key("repo-tags-filter-empty");
            }
            let mut list = focus_list(col().w_full().gap(1.0), "Tags");
            for tag in rows {
                list = list.child(tag_row(s, k, repo, tag, state));
            }
            list.key("repo-tags-list")
        }
    }
}

fn branch_retry(k: &Kit, repo: &Repo) -> El {
    let repo = repo.clone();
    Button::new("Retry")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut State| s.refresh_repo_branches(&repo))
        .build(k)
        .key("repo-branches-retry")
}

fn branch_row(
    s: &State,
    k: &Kit,
    repo: &Repo,
    state: &RepoBranchesState,
    name: &String,
    entry: Option<&crate::state::BranchEntry>,
) -> El {
    let stats = state.stats.get(name);
    let failed = state.stats_failed.contains(name);
    let is_default =
        name == &repo.default_branch || stats.is_some_and(|stats| stats.is_base_version);
    let is_protected = entry.is_some_and(|entry| entry.is_protected);
    let author = stats
        .map(|stats| stats.author.clone())
        .filter(|author| !author.trim().is_empty());
    let authored = stats
        .map(|stats| stats.authored.clone())
        .filter(|authored| !authored.trim().is_empty());
    let commit = stats.map(|stats| stats.commit.clone()).unwrap_or_default();
    let mut meta = row().w_full().gap(8.0).center_y();
    if let Some(stats) = stats {
        meta = meta
            .child(
                text(format!("{} ahead", stats.ahead))
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .key(format!("repo-branch-stats-{name}")),
            )
            .child(
                text(format!("{} behind", stats.behind))
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            );
    } else if failed {
        meta = meta.child(
            text("ahead/behind unavailable")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .key(format!("repo-branch-stats-{name}")),
        );
    } else {
        meta = meta
            .child(
                text("— ahead")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .key(format!("repo-branch-stats-{name}")),
            )
            .child(text("— behind").font(k.ty.small).color(k.c.text_faint));
    }
    if !commit.is_empty() {
        meta = meta.child(text(commit).font(k.ty.mono).color(k.c.text_faint));
    }
    if let Some(author) = author {
        meta = meta.child(
            text(author)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .max_w(140.0)
                .truncate(),
        );
    }
    if let Some(authored) = authored {
        meta = meta.child(
            text(relative_time(&authored))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .help(authored),
        );
    }
    let mut title = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(icon(&icons::BRANCH, 12.0).color(k.c.icon_faint))
        .child(selectable_text(
            k,
            text(name.clone())
                .font(k.ty.ui)
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help(name.clone()),
        ));
    if is_default {
        title = title.child(branch_default_label(k, is_protected));
    }
    let browse_repo = repo.clone();
    let browse_name = name.clone();
    // Sibling controls: the branch activation button, the policy badge (when protected) and the
    // row actions each own a separate hit region, so no interactive control nests inside another.
    let main = k
        .interactive(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .pt(2.0)
                .pb(2.0)
                .radius(k.radius.sm)
                .child(title)
                .child(meta),
        )
        .key(format!("repo-branch-activate-{name}"))
        .label(format!("Browse files at branch {name}"))
        .role("button")
        .help(format!("Browse files at branch {name}"))
        .focusable(true)
        .focus_fill(k.c.hover)
        .focus_ring(2.0, -2.0, k.c.border_focus)
        .press_on_return()
        .on_press(move |s: &mut State| s.browse_repo_branch(&browse_repo, &browse_name));
    let mut content = row()
        .w_full()
        .px(8.0)
        .py(4.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.sm)
        .key(format!("repo-branch-{name}"))
        .child(main);
    if is_protected {
        content = content.child(branch_protected_badge(
            s,
            k,
            &repo.org_url,
            &repo.project,
            &repo.name,
            name,
            is_default,
            &format!("repo-branch-policy-{name}"),
        ));
    }
    content.child(row_actions(s, k, repo, name, RepoRefKind::Branch))
}

fn tag_row(s: &State, k: &Kit, repo: &Repo, tag: &RepoTag, state: &RepoBranchesState) -> El {
    let is_default = state
        .stats
        .get(&tag.name)
        .is_some_and(|stats| stats.is_base_version);
    let content = row()
        .w_full()
        .px(8.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.sm)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(icon(&icons::TAG, 12.0).color(k.c.icon_faint))
                        .child(selectable_text(
                            k,
                            text(tag.name.clone())
                                .font(k.ty.ui)
                                .color(k.c.text_base)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate()
                                .help(tag.name.clone()),
                        ))
                        .child(if is_default {
                            text("default")
                                .font(k.ty.small)
                                .color(k.c.text_faint)
                                .help("Default branch")
                        } else {
                            el()
                        }),
                )
                .child(
                    row().w_full().gap(5.0).center_y().child(
                        text(if tag.commit.is_empty() {
                            "commit unavailable".to_string()
                        } else {
                            format!("commit {}", tag.commit)
                        })
                        .font(k.ty.mono)
                        .color(k.c.text_faint),
                    ),
                ),
        )
        .child(row_actions(s, k, repo, &tag.name, RepoRefKind::Tag));
    let browse_repo = repo.clone();
    let browse_tag = tag.name.clone();
    k.interactive(content)
        .key(format!("repo-tag-{}", tag.name))
        .help(format!("Browse files at tag {}", tag.name))
        .focusable(true)
        .focus_fill(k.c.hover)
        .no_focus_ring()
        .on_press(move |s: &mut State| s.browse_repo_tag(&browse_repo, &browse_tag))
}

/// Per-row actions shared by branches and tags: browse files at the ref, copy the name and open
/// it in Azure DevOps. Icon buttons keep long names readable at the 1040px minimum.
fn row_actions(s: &State, k: &Kit, repo: &Repo, name: &str, kind: RepoRefKind) -> El {
    let browse_repo = repo.clone();
    let browse = name.to_string();
    let copy_name = name.to_string();
    let url = {
        let prefix = if kind == RepoRefKind::Tag { "GT" } else { "GB" };
        crate::model::repo_item_web_url(&repo.org_url, &repo.project, &repo.name, "/", prefix, name)
    };
    let open_url = url;
    let help_prefix = if kind == RepoRefKind::Tag {
        "tag"
    } else {
        "branch"
    };
    let copy_key = format!("repo-{help_prefix}-copy-{name}");
    row()
        .gap(2.0)
        .center_y()
        .child(
            IconButton::new(&icons::FOLDER)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help(format!("Browse files at this {help_prefix}"))
                .on_press(move |s: &mut State| match kind {
                    RepoRefKind::Tag => s.browse_repo_tag(&browse_repo, &browse),
                    _ => s.browse_repo_branch(&browse_repo, &browse),
                })
                .build(k)
                .key(format!("repo-{help_prefix}-browse-{name}")),
        )
        .child({
            let state_key = copy_key.clone();
            CopyButton::on_press_tx(move |s: &mut State, tx: &mut rune::Tx| {
                s.copy_text(Some(&state_key), &copy_name, None, tx);
            })
            .copied(s.copy_copied(&copy_key))
            .icon(&icons::COPY)
            .icon_variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .help(format!("Copy this {help_prefix} name"))
            .build(k)
            .key(copy_key)
        })
        .child(
            IconButton::new(&icons::EXTERNAL)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help(format!("Open this {help_prefix} in Azure DevOps"))
                .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                    open_external(tx, &open_url);
                })
                .build(k)
                .key(format!("repo-{help_prefix}-open-{name}")),
        )
        .child({
            let menu_name = name.to_string();
            let write_kind = if kind == RepoRefKind::Tag {
                RepoWriteKind::Tag
            } else {
                RepoWriteKind::Branch
            };
            let menu_open = s
                .repo_ref_menu
                .as_ref()
                .is_some_and(|menu| menu.kind == write_kind && menu.name == *name);
            IconButton::new(&icons::MORE)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .expanded(menu_open)
                .help(format!("Actions for this {help_prefix}"))
                .on_press(move |s: &mut State| {
                    s.toggle_repo_ref_menu(write_kind, &menu_name);
                })
                .build(k)
                .key(format!("repo-{help_prefix}-more-{name}"))
        })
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

fn repo_pr_filter_chips(s: &State, k: &Kit, repo: &Repo) -> El {
    // The chips share the row with the sort controls, so constrain them to the remaining
    // width; otherwise their max-content row clips at the pane edge instead of wrapping.
    let mut filters = row().gap(5.0).flex_wrap().center_y().min_w(0.0).grow(1.0);
    for filter in RepoPrFilter::ALL {
        let info = s.repo_pr_filter_count(repo, filter);
        // Closed history counts stay hidden until the first page lands, and carry a trailing `+`
        // while more pages may still exist. An unloaded chip is just its label.
        let label = if !info.known {
            filter.label().to_string()
        } else if info.complete {
            format!("{} {}", filter.label(), info.count)
        } else {
            format!("{} {}+", filter.label(), info.count)
        };
        let key = match filter {
            RepoPrFilter::All => "repo-pr-filter-all",
            RepoPrFilter::Open => "repo-pr-filter-open",
            RepoPrFilter::Merged => "repo-pr-filter-merged",
            RepoPrFilter::Abandoned => "repo-pr-filter-abandoned",
        };
        filters = filters.child(
            chip(
                k,
                label,
                s.repo_pr_filter == filter,
                move |s: &mut State| s.set_repo_pr_filter(filter),
            )
            .key(key),
        );
    }
    filters
}

fn repo_pr_row(s: &State, k: &Kit, pr: &PullRequest, selected: bool, status: RepoPrStatus) -> El {
    let activity = (status != RepoPrStatus::Abandoned)
        .then(|| s.pr_activity_kind(pr))
        .flatten();
    let status_icon = match status {
        RepoPrStatus::Merged => icon(&icons::CHECK, 12.0).color(k.c.success.fg),
        RepoPrStatus::Abandoned => icon(&icons::CLOSE, 11.0).color(k.c.text_faint),
        RepoPrStatus::Open => icon(&icons::PULL_REQUEST, 12.0).color(tone_fg(k, pr_tone(pr))),
    };
    let meta = match status {
        RepoPrStatus::Merged => format!(
            "Merged {} by {}",
            relative_time(pr.activity_time()),
            pr.author
        ),
        RepoPrStatus::Abandoned => format!(
            "Abandoned {} by {}",
            relative_time(pr.activity_time()),
            pr.author
        ),
        RepoPrStatus::Open => format!("Opened {} by {}", relative_time(&pr.created), pr.author),
    };
    let mut title = row().w_full().gap(6.0).center_y().child(status_icon).child(
        text(pr.title.clone())
            .font(k.ty.ui)
            .color(k.c.text_base)
            .grow(1.0)
            .truncate(),
    );
    if let Some(kind) = activity {
        let label = if status == RepoPrStatus::Merged && kind == PrActivityKind::New {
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
        .fill(if selected {
            selection_fill(k)
        } else {
            rune::Color::TRANSPARENT
        })
        .child(title)
        .child(text(meta).font(k.ty.small).color(k.c.text_muted).truncate());
    let branch_line = format!("{} → {}", pr.source, pr.target);
    content = content.child(
        row()
            .w_full()
            .key(format!("repo-pr-branches-{}-{}", status.slug(), pr.id))
            .gap(5.0)
            .center_y()
            .child(icon(&icons::BRANCH, 11.0).color(k.c.icon_faint))
            .child(
                text(branch_line.clone())
                    .font(k.ty.mono)
                    .color(k.c.text_faint)
                    .help_when_truncated(branch_line)
                    .truncate(),
            ),
    );
    if let Some(jira) = super::prs::jira_pr_details(s, k, pr) {
        content = content.child(jira);
    }
    let pr = pr.clone();
    k.interactive(content)
        .key(format!("repo-{}-pr-{}", status.slug(), pr.id))
        .on_press(move |s: &mut State| s.open_repo_pr(&pr))
        .focusable(true)
        .focus_selected(selected)
        .focus_fill(k.c.hover)
        .no_focus_ring()
}

/// The wide repository diff workspace keeps the same queue column and splitter as PR detail.
/// Compact layouts keep the existing master-detail behaviour: the diff owns the content and the
/// queue is reached through the left-edge queue rail.
/// The wide repository Conflicts workspace keeps the same queue column and splitter as PR detail.
pub(crate) fn conflicts_workspace(s: &State, k: &Kit, compact: bool) -> El {
    let detail = super::prs::conflicts_shell(s, k, compact);
    let Some(repo) = s.selected_repo_ref() else {
        return col().w_full().grow(1.0).min_h(0.0).child(detail);
    };
    if compact || s.repo_pr_list_collapsed {
        return row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .items_stretch()
            .child(repo_pr_queue_rail(s, k, compact))
            .child(detail.grow(1.0).min_w(0.0));
    }
    let list = repo_pr_list_card(s, k, repo, compact);
    repo_pr_split(s, k, "repo-conflicts-workspace", list, detail)
}

pub(crate) fn diff_workspace(s: &State, k: &Kit, compact: bool, layers: &mut Vec<El>) -> El {
    let detail = super::prs::diff_shell(s, k, compact, layers);
    let Some(repo) = s.selected_repo_ref() else {
        return col().w_full().grow(1.0).min_h(0.0).child(detail);
    };
    if compact || s.repo_pr_list_collapsed {
        return row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .items_stretch()
            .child(repo_pr_queue_rail(s, k, compact))
            .child(detail.grow(1.0).min_w(0.0));
    }
    let list = repo_pr_list_card(s, k, repo, compact);
    repo_pr_split(s, k, "repo-diff-workspace", list, detail)
}

/// The slim left-edge queue handle. It replaces the old topbar back-to-queue button and toggle:
/// the list's own × hides the pane, and this rail brings it back. At compact widths it returns
/// to the master list because there is no side-by-side pane to reopen.
fn repo_pr_queue_rail(s: &State, k: &Kit, compact: bool) -> El {
    let count = s
        .selected_repo_ref()
        .map(|repo| s.repo_pr_filter_count(repo, s.repo_pr_filter).count)
        .unwrap_or(0);
    let press = move |s: &mut State| {
        if compact {
            s.close_pr();
        } else {
            s.toggle_repo_pr_list();
        }
    };
    k.interactive(
        col()
            .w(34.0)
            .h_full()
            .py(12.0)
            .gap(5.0)
            .items_center()
            .fill(k.c.layer_01)
            .border_sides([0.0, 0.0, 0.0, 1.0], k.c.border_muted)
            .child(icon(&icons::SIDEBAR, 15.0).color(k.c.icon_muted))
            .child(
                text(format!("{count} PR"))
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted)
                    .single_line(),
            ),
    )
    .key("repo-pr-queue-rail")
    .label(format!("Show pull request queue ({count} shown)"))
    .help(format!("Show pull request queue ({count} shown)"))
    .role("button")
    .on_press(press)
    .focusable(true)
    .focus_fill(k.c.hover)
    .no_focus_ring()
    .on_key(
        move |s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ")
            {
                if compact {
                    s.close_pr();
                } else {
                    s.toggle_repo_pr_list();
                }
                true
            } else {
                false
            }
        },
    )
}

/// First-frame estimate of the repository PR detail pane width. Once layout settles, the PR
/// detail reads the card's measured width directly so the Comments header tracks queue resizes.
fn repo_pr_detail_pane_width(s: &State, compact: bool) -> Option<f32> {
    if compact {
        return repo_pr_workspace_span("screen-repositories").map(|span| (span - 34.0).max(0.0));
    }
    let span = repo_pr_workspace_span("repo-pr-workspace").unwrap_or(REPO_PR_WORKSPACE_FALLBACK);
    let width = if s.repo_pr_list_collapsed {
        (span - 34.0).max(0.0)
    } else {
        let available = repo_pr_available(Some(span));
        let list = s
            .repo_pr_list_width
            .clamp(REPO_PR_LIST_WIDTH_MIN, REPO_PR_LIST_WIDTH_MAX);
        (available - list).max(0.0)
    };
    Some(width)
}

fn repo_pr_workspace(s: &State, k: &Kit, repo: &Repo, compact: bool, layers: &mut Vec<El>) -> El {
    let selected = s.selected_pr_ref().filter(|pr| {
        pr.org_url == repo.org_url && pr.project == repo.project && pr.repo == repo.name
    });
    let pane_width = repo_pr_detail_pane_width(s, compact);
    let detail = match selected {
        Some(pr) => super::prs::detail_in_pane(s, k, pr, !compact, pane_width, layers),
        None => padded_card(k).w_full().child(empty_state(
            k,
            &icons::PULL_REQUEST,
            "Select a pull request",
            "Choose a pull request to see its branches, reviewers, checks and Jira issues.",
            None,
        )),
    };
    let list = repo_pr_list_card(s, k, repo, compact);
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
            repo_pr_split(s, k, "repo-pr-workspace", list, detail)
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

/// The kit divider's hit strip and visible line, plus the first-frame workspace estimate used
/// before the split has been measured once.
const REPO_PR_SPLITTER_WIDTH: f32 = 10.0;
const REPO_PR_DIVIDER_WIDTH: f32 = 1.0;
const REPO_PR_WORKSPACE_FALLBACK: f32 = 1040.0;

/// The measured width of a wide PR workspace from the previous layout. The kit split takes a
/// `0.0..=1.0` ratio while the preference is a point width, so the width is divided by the span
/// instead of redefining what `repo_pr_list_width` means. `None` only on the first build, before
/// the workspace has been laid out once.
fn repo_pr_workspace_span(key: &str) -> Option<f32> {
    rune::memo::layout(key)
        .map(|rect| rect[2])
        .filter(|width| width.is_finite() && *width > REPO_PR_DIVIDER_WIDTH + 1.0)
}

/// The width available to the two panes for a workspace of `span` points, with a nominal
/// fallback so the first frame still draws a queue near the persisted width.
fn repo_pr_available(span: Option<f32>) -> f32 {
    (span.unwrap_or(REPO_PR_WORKSPACE_FALLBACK) - REPO_PR_DIVIDER_WIDTH).max(1.0)
}

/// The shared wide queue split. Both the PR workspace and the diff workspace mount it, so they
/// use one divider and one persisted width. The queue width stays a point preference: the ratio is
/// derived from the measured span, and the split's per-side minimums express the 220–400 pt
/// clamp, which also stops a drag past the limit from overshooting.
fn repo_pr_split(s: &State, k: &Kit, workspace_key: &'static str, list: El, detail: El) -> El {
    let available = repo_pr_available(repo_pr_workspace_span(workspace_key));
    let ratio = (s.repo_pr_list_width / available).clamp(0.0, 1.0);
    SplitPane::horizontal(ratio, list, detail)
        .key(workspace_key)
        .handle_key("repo-pr-splitter")
        .label("Resize the pull-request queue")
        .help(
            "Drag the divider, or focus it and use the arrow keys, to resize the pull-request list",
        )
        .min_sizes(
            REPO_PR_LIST_WIDTH_MIN,
            (available - REPO_PR_LIST_WIDTH_MAX).max(0.0),
        )
        .divider_width(REPO_PR_DIVIDER_WIDTH)
        .divider_color(k.c.border_muted)
        .active_color(k.c.border_focus)
        .handle_size(REPO_PR_SPLITTER_WIDTH)
        .tab_stop(true)
        .step(0.02, 0.1)
        .on_change(move |s: &mut State, ratio: f32| {
            s.set_repo_pr_list_width(ratio * available);
            s.save_repo_pr_list_width();
        })
        .build(k)
}

fn repo_pr_list_card(s: &State, k: &Kit, repo: &Repo, compact: bool) -> El {
    let statuses = s.repo_pr_filter.statuses();
    let sections: Vec<(RepoPrStatus, Vec<&PullRequest>)> = statuses
        .iter()
        .map(|status| (*status, s.repo_pr_rows_for_view(repo, *status)))
        .collect();
    let visible = sections.iter().any(|(_, rows)| !rows.is_empty());
    let mut card = padded_card(k)
        .padding(12.0)
        .w_full()
        .gap(7.0)
        .key("repo-pr-list");
    let mut header = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(card_title(k, "Repository pull requests").grow(1.0));
    if !compact && s.selected_pr.is_some() {
        // The topbar toggle stays the persistent control; this header button makes the queue
        // directly dismissible from its own pane in PR detail and the wide diff.
        header = header.child(
            IconButton::new(&icons::SIDEBAR)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Large)
                .help("Hide pull request queue")
                .label("Hide pull request queue")
                .on_press(|s: &mut State| s.toggle_repo_pr_list())
                .build(k)
                .key("repo-pr-list-hide"),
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
        .child(repo_pr_filter_chips(s, k, repo));
    filters = filters.child(
        chip(k, s.repo_pr_sort.label(), false, |s: &mut State| {
            s.set_repo_pr_sort(s.repo_pr_sort.toggle());
        })
        .key("repo-pr-sort")
        .help(format!(
            "Sorted by {}. Click to sort by {}.",
            s.repo_pr_sort.label(),
            s.repo_pr_sort.toggle().label()
        )),
    );
    filters = filters.child(
        IconButton::new(if s.repo_pr_sort_direction.is_desc() {
            &icons::ARROW_DOWN
        } else {
            &icons::ARROW_UP
        })
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(format!(
            "Sort direction: {}",
            s.repo_pr_sort_direction.label()
        ))
        .help(format!(
            "{} order. Click to sort {}.",
            s.repo_pr_sort_direction.label(),
            if s.repo_pr_sort_direction.is_desc() {
                "ascending"
            } else {
                "descending"
            }
        ))
        .on_press(|s: &mut State| s.toggle_repo_pr_sort_direction())
        .build(k)
        .key("repo-pr-sort-direction"),
    );
    card = card.child(filters);

    let first_page_loading = s.repo_pr_filter.history_statuses().iter().any(|status| {
        s.repo_pr_history
            .track(*status)
            .is_some_and(|track| track.loading && !track.loaded)
    });
    let open_loading = s.repo_pr_filter.includes(RepoPrStatus::Open)
        && s.repo_pr_history.scope == repo.key()
        && s.repo_pr_history.open.loading;
    let open_error = (s.repo_pr_history.scope == repo.key())
        .then_some(s.repo_pr_history.open.error.as_deref())
        .flatten();
    let history_error = s
        .repo_pr_filter
        .history_statuses()
        .iter()
        .find_map(|status| {
            s.repo_pr_history
                .track(*status)
                .and_then(|track| track.error.as_deref())
        })
        .or(open_error);

    let content = if visible || first_page_loading || open_loading {
        let mut list = focus_list(
            col().w_full().gap(8.0).key("repo-pr-queue"),
            "Repository pull requests",
        );
        let mut first = true;
        for (status, rows) in &sections {
            let open_footer = (*status == RepoPrStatus::Open)
                .then(|| repo_pr_open_footer(s, k, repo))
                .flatten();
            if rows.is_empty() && open_footer.is_none() {
                continue;
            }
            if !first {
                list = list.child(divider(k));
            }
            first = false;
            if !rows.is_empty() {
                list = list.child(pr_section(s, k, *status, rows));
            }
            if let Some(footer) = open_footer {
                list = list.child(footer);
            }
        }
        if first_page_loading {
            list = list
                .child(divider(k))
                .child(repo_pr_history_loading_row(s, k));
        }
        if let Some(footer) = repo_pr_history_footer(s, k, repo) {
            list = list.child(footer);
        }
        col()
            .w_full()
            .max_h(if compact { 560.0 } else { 720.0 })
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(18.0)
            .child(list)
            .scroll_bar(k)
    } else {
        let filtered = !s.repo_pr_search.text.trim().is_empty();
        let mut empty = col().w_full().padding(4.0).gap(6.0).child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(icon(&icons::PULL_REQUEST, 14.0).color(k.c.icon_faint))
                .child(
                    text(if filtered {
                        "No pull requests match this filter.".to_string()
                    } else {
                        repo_pr_empty_text(s, repo)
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
                    s.set_repo_pr_filter(RepoPrFilter::default());
                })
                .key("repo-pr-clear-filters"),
            );
        } else if let Some(error) = history_error {
            empty = empty
                .child(
                    text(format!("Couldn't load the pull-request history. {error}"))
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .wrap(),
                )
                .child(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.retry_repo_pr_history())
                        .build(k)
                        .key("repo-pr-history-retry"),
                );
        } else if let Some(action) = repo_pr_open_load_action(s, k, repo) {
            empty = empty.child(action);
        } else if repo_pr_history_can_load(s) {
            empty = empty.child(repo_pr_history_load_action(s, k));
        } else if s.repo_pr_filter != RepoPrFilter::default() {
            empty = empty.child(
                text_action(
                    k,
                    "Show open pull requests",
                    k.c.text_accent,
                    |s: &mut State| {
                        s.set_repo_pr_filter(RepoPrFilter::default());
                    },
                )
                .key("repo-pr-clear-filters"),
            );
        }
        empty
    };

    card = card.child(
        col()
            .w_full()
            .key("repo-pr-list-hint")
            .help("Use j/k or Alt+↑/↓ to move between pull requests")
            .child(content),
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

/// Calm empty-state copy for the active filter. Closed states distinguish "nothing loaded yet"
/// from "nothing left to load" instead of claiming the queue has no pull requests.
fn repo_pr_empty_text(s: &State, repo: &Repo) -> String {
    match s.repo_pr_filter {
        RepoPrFilter::Open => {
            if repo_pr_open_exhausted(s, repo) {
                "No open pull requests for this repository yet.".into()
            } else {
                "Open pull requests have not been fully loaded yet.".into()
            }
        }
        RepoPrFilter::Merged => {
            if repo_pr_history_exhausted(s) {
                "No merged pull requests for this repository.".into()
            } else {
                "Merged history has not been loaded yet.".into()
            }
        }
        RepoPrFilter::Abandoned => {
            if repo_pr_history_exhausted(s) {
                "No abandoned pull requests for this repository.".into()
            } else {
                "Abandoned history has not been loaded yet.".into()
            }
        }
        RepoPrFilter::All => {
            if repo_pr_history_exhausted(s) && repo_pr_open_exhausted(s, repo) {
                "No pull requests for this repository.".into()
            } else {
                "No pull requests loaded yet. Use the load actions below to see more.".into()
            }
        }
    }
}

/// Whether the repository-scoped open track has reached its real end.
fn repo_pr_open_exhausted(s: &State, repo: &Repo) -> bool {
    s.repo_pr_history.scope == repo.key() && s.repo_pr_history.open.exhausted
}

fn repo_pr_open_can_load(s: &State, repo: &Repo) -> bool {
    if !s.repo_pr_filter.includes(RepoPrStatus::Open) {
        return false;
    }
    if s.repo_pr_history.scope != repo.key() {
        return true;
    }
    let track = &s.repo_pr_history.open;
    !track.loading && !track.exhausted && track.error.is_none()
}

fn repo_pr_history_exhausted(s: &State) -> bool {
    let statuses = s.repo_pr_filter.history_statuses();
    !statuses.is_empty()
        && statuses.iter().all(|status| {
            s.repo_pr_history
                .track(*status)
                .is_some_and(|track| track.exhausted)
        })
}

fn repo_pr_history_can_load(s: &State) -> bool {
    s.repo_pr_filter.history_statuses().iter().any(|status| {
        s.repo_pr_history.track(*status).is_some_and(|track| {
            !track.loading && !track.exhausted && !track.loaded && track.error.is_none()
        })
    })
}

fn repo_pr_history_label(s: &State) -> &'static str {
    match s.repo_pr_filter {
        RepoPrFilter::Merged => "merged",
        RepoPrFilter::Abandoned => "abandoned",
        _ => "closed",
    }
}

fn repo_pr_history_loading_row(s: &State, k: &Kit) -> El {
    row()
        .key("repo-pr-history-loading")
        .w_full()
        .h(34.0)
        .gap(8.0)
        .center_y()
        .child(Spinner::new().size(12.0).build(k))
        .child(
            text(format!(
                "Loading {} pull requests…",
                repo_pr_history_label(s)
            ))
            .font(k.ty.small)
            .color(k.c.text_muted),
        )
}

fn repo_pr_history_load_action(s: &State, k: &Kit) -> El {
    Button::new(format!("Load {} pull requests", repo_pr_history_label(s)))
        .variant(ButtonVariant::Outline)
        .icon(&icons::CLOCK)
        .control_size(ControlSize::Small)
        .help("Load more pull requests from this repository's history")
        .on_press(|s: &mut State| s.load_older_repo_prs())
        .build(k)
        .key("repo-pr-history-load")
}

fn repo_pr_open_load_action(s: &State, k: &Kit, repo: &Repo) -> Option<El> {
    if !repo_pr_open_can_load(s, repo) {
        return None;
    }
    Some(
        Button::new("Load open pull requests")
            .variant(ButtonVariant::Outline)
            .icon(&icons::CLOCK)
            .control_size(ControlSize::Small)
            .help("Load more open pull requests for this repository")
            .on_press(|s: &mut State| s.load_more_repo_open_prs())
            .build(k)
            .key("repo-pr-open-load"),
    )
}

/// Footer under the loaded closed-state history. It reports a first page that has not started,
/// progress, an end state or a retry, and only loads from an explicit press. The end message is
/// withheld while any visible track, including the open queue above, still has pages to load.
fn repo_pr_history_footer(s: &State, k: &Kit, repo: &Repo) -> Option<El> {
    let statuses = s.repo_pr_filter.history_statuses();
    if statuses.is_empty() {
        return None;
    }
    let tracks: Vec<&RepoPrHistoryTrack> = statuses
        .iter()
        .filter_map(|status| s.repo_pr_history.track(*status))
        .collect();
    if tracks.is_empty() {
        return None;
    }
    let loading = tracks.iter().any(|track| track.loading);
    let error = tracks.iter().find_map(|track| track.error.as_deref());
    let exhausted = tracks.iter().all(|track| track.exhausted);
    let mut footer = row()
        .key("repo-pr-history-footer")
        .w_full()
        .h(38.0)
        .gap(8.0)
        .center_y();
    if loading {
        footer = footer.child(Spinner::new().size(12.0).build(k)).child(
            text(format!(
                "Loading {} pull requests…",
                repo_pr_history_label(s)
            ))
            .font(k.ty.small)
            .color(k.c.text_muted)
            .key("repo-pr-history-loading"),
        );
    } else if let Some(error) = error {
        footer = footer
            .child(icon(&icons::WARNING, 12.0).color(k.c.warning.fg))
            .child(
                text("Couldn't load the pull-request history.")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .key("repo-pr-history-error")
                    .help(error.to_string()),
            )
            .child(
                Button::new("Retry")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| s.retry_repo_pr_history())
                    .build(k)
                    .key("repo-pr-history-retry"),
            );
    } else if exhausted {
        if s.repo_pr_filter.includes(RepoPrStatus::Open) && !repo_pr_open_exhausted(s, repo) {
            return None;
        }
        footer = footer.child(
            text("End of repository history")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key("repo-pr-history-end"),
        );
    } else if repo_pr_history_can_load(s) {
        footer = footer.child(repo_pr_history_load_action(s, k));
    } else {
        footer = footer.child(
            Button::new("Load older pull requests")
                .variant(ButtonVariant::GhostMuted)
                .icon(&icons::CLOCK)
                .control_size(ControlSize::Small)
                .help("Load more pull requests from this repository's history")
                .on_press(|s: &mut State| s.load_older_repo_prs())
                .build(k)
                .key("repo-pr-history-load"),
        );
    }
    Some(footer)
}

/// Footer for the repository's paged open queue. The snapshot first page is already shown; this
/// pages the repository-scoped active endpoint so a busy project's 200-row project snapshot cannot
/// hide this repository's rows.
fn repo_pr_open_footer(s: &State, k: &Kit, repo: &Repo) -> Option<El> {
    if !s.repo_pr_filter.includes(RepoPrStatus::Open) {
        return None;
    }
    let scoped = s.repo_pr_history.scope == repo.key();
    let track = scoped.then_some(&s.repo_pr_history.open);
    let loading = track.is_some_and(|track| track.loading);
    let error = track.and_then(|track| track.error.as_deref());
    let exhausted = track.is_some_and(|track| track.exhausted);
    let mut footer = row()
        .key("repo-pr-open-footer")
        .w_full()
        .h(38.0)
        .gap(8.0)
        .center_y();
    if loading {
        footer = footer.child(Spinner::new().size(12.0).build(k)).child(
            text("Loading more open pull requests…")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .key("repo-pr-open-loading"),
        );
    } else if let Some(error) = error {
        footer = footer
            .child(icon(&icons::WARNING, 12.0).color(k.c.warning.fg))
            .child(
                text("Couldn't load more open pull requests.")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .key("repo-pr-open-error")
                    .help(error.to_string()),
            )
            .child(
                Button::new("Retry")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| s.retry_repo_pr_history())
                    .build(k)
                    .key("repo-pr-open-retry"),
            );
    } else if exhausted {
        footer = footer.child(
            text("End of open pull requests")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key("repo-pr-open-end"),
        );
    } else {
        footer = footer.child(
            Button::new("Load more open pull requests")
                .variant(ButtonVariant::GhostMuted)
                .icon(&icons::CLOCK)
                .control_size(ControlSize::Small)
                .help("Load more open pull requests for this repository")
                .on_press(|s: &mut State| s.load_more_repo_open_prs())
                .build(k)
                .key("repo-pr-open-load"),
        );
    }
    Some(footer)
}

fn pr_section(s: &State, k: &Kit, status: RepoPrStatus, prs: &[&PullRequest]) -> El {
    let mut section = col().w_full().gap(2.0);
    section = section.child(
        row()
            .w_full()
            .center_y()
            .child(section_label(k, repo_pr_section_label(status)).grow(1.0)),
    );
    for pr in prs {
        let pr = (*pr).clone();
        let selected = s.selected_pr.as_deref() == Some(pr.key().as_str());
        section = section.child(repo_pr_row(s, k, &pr, selected, status));
    }
    section
}

fn repo_pr_section_label(status: RepoPrStatus) -> &'static str {
    match status {
        RepoPrStatus::Open => "Open",
        RepoPrStatus::Merged => "Recently merged",
        RepoPrStatus::Abandoned => "Abandoned",
    }
}

#[cfg(test)]
mod image_fit_tests {
    use super::*;

    #[test]
    fn tiny_previews_fit_at_four_times_and_large_ones_fill_the_pane() {
        for viewport in [[760.0, 540.0], [500.0, 360.0]] {
            let (fit, virtual_size, origin) = repo_fit_geometry(viewport, [64.0, 40.0]);
            assert!(
                (fit - 4.0).abs() < 0.001,
                "tiny fit is capped: {viewport:?}"
            );
            assert!(
                (virtual_size[0] - 304.0).abs() < 0.5 && (virtual_size[1] - 208.0).abs() < 0.5,
                "tiny content stays 256×160: {viewport:?} {virtual_size:?}"
            );
            assert!(
                origin[0] >= 0.0 && origin[1] >= 0.0,
                "the capped stage is centred inside the pane: {origin:?}"
            );

            let (fit, virtual_size, _) = repo_fit_geometry(viewport, [1600.0, 1200.0]);
            assert!(fit < 1.0, "large images downscale: {viewport:?}");
            assert!(
                virtual_size[0] <= viewport[0] + 0.5 && virtual_size[1] <= viewport[1] + 0.5,
                "large images stay inside the pane: {viewport:?} {virtual_size:?}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::find::{FindAnchor, FindHit};

    #[test]
    fn preview_source_keeps_line_offsets_for_whole_text_highlights() {
        let source = "alpha\r\nbeta\ngamma\n";
        let preview = preview_source(source);
        assert_eq!(preview.text, "alpha\nbeta\ngamma");
        assert_eq!(preview.line_starts, vec![0, 6, 11]);
        assert!(!preview.truncated);

        let hit = FindHit {
            part: 0,
            line: 2,
            start: 1,
            end: 4,
        };
        let highlights = find_highlights_in(
            &Kit::neutral(true),
            &[hit],
            Some(FindAnchor {
                part: 0,
                line: 2,
                start: 1,
            }),
            Some(&preview.line_starts),
            "repo-find-hit",
        );
        let highlight = highlights.first().expect("one highlight");
        assert_eq!(
            (highlight.start, highlight.end),
            (12, 15),
            "a line-relative hit moves to its byte range in the whole preview text"
        );
        assert_eq!(
            highlight.key.as_deref(),
            Some(hit.key("repo-find-hit").as_str()),
            "the active match keeps the find bar's scroll key"
        );
    }

    #[test]
    fn preview_source_caps_lines_and_clips_long_ones() {
        let mut source = String::new();
        for line in 0..(MAX_PREVIEW_LINES + 5) {
            source.push_str(&format!("line {line}\n"));
        }
        let preview = preview_source(&source);
        assert!(preview.truncated);
        assert_eq!(preview.text.lines().count(), MAX_PREVIEW_LINES);
        assert_eq!(preview.line_starts.len(), MAX_PREVIEW_LINES);

        let long = format!("{}\ntail", "x".repeat(crate::diff::MAX_LINE_CHARS + 40));
        let clipped = preview_source(&long);
        assert!(!clipped.truncated);
        let first = clipped.text.lines().next().expect("first line");
        assert_eq!(
            first.chars().count(),
            crate::diff::MAX_LINE_CHARS + 1,
            "a long line keeps the per-line clip and its ellipsis"
        );
        assert!(first.ends_with('…'));
    }
}
