//! The application sidebar: primary navigation, the filtered synced-repository tree, the
//! compact Workspace popover and the collapsed rail.
//!
//! The sidebar is read-only during render. Every interaction goes through a `State` action; the
//! filter and row popovers are transient UI state and never trigger network work.

use std::rc::Rc;

use rune::{Color, Cursor, Drag, El, Phase, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{
    ControlSize, IconButton, IconButtonVariant, Kit, Placement, ScrollBar, SortableHitPolicy,
    SortableItem, SortableKeyboardMode, SortableList, SortableMove, popover, watch_scroll_viewport,
};

use super::brand_leading;
use super::components::*;
use super::open_favorite;
use super::shortcut_label;
use crate::icons;
use crate::model::{Project, Repo};
use crate::state::{
    SIDEBAR_RAIL_WIDTH, SIDEBAR_SPLITTER_WIDTH, Screen, SidebarMenu, SidebarSplitDrag, State,
    sidebar_repo_list_key,
};

/// Sidebar row actions get a 24-point target; the shared 20-point inline target is a little
/// small for the three controls that share a repository row.
const SIDEBAR_ACTION_TARGET: f32 = 24.0;

/// The sidebar's scroll viewport. Both sortable lists report into it so edge auto-scroll keeps
/// working while a project block or one of its repositories is dragged.
const SIDEBAR_SCROLL_KEY: &str = "sidebar-repo-scroll";

/// The outer, project-block list. Repositories are a second list inside each project block, so a
/// repository can never be dragged into another project.
const SIDEBAR_PROJECTS_LIST: &str = "sidebar-projects";

/// The expanded sidebar.
pub(crate) fn view(s: &State, cx: &rune::Cx<State>, k: &Kit) -> El {
    let inset = brand_leading(cx, 14.0);
    col()
        .w(s.sidebar_width)
        .h_full()
        .fill(k.c.bg_base)
        .child(header(s, k, inset).key("sidebar-header"))
        .child(primary_nav(s, k).key("sidebar-primary-nav"))
        .child(tree(s, k))
        .child(workspace_summary(s, k))
        .child(footer(s, k).key("sidebar-footer"))
}

/// The filter field and the collapse control replace the old empty brand band.
fn header(s: &State, k: &Kit, inset: f32) -> El {
    row()
        .w_full()
        .h(48.0)
        .pl(inset)
        .pr(8.0)
        .gap(6.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .window_drag()
        .child(filter_field(s, k).grow(1.0))
        .child(
            IconButton::new(&icons::SIDEBAR)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help(format!("Collapse sidebar ({})", shortcut_label("mod+b")))
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.toggle_sidebar_collapsed();
                    tx.focus_when_shown("sidebar-rail-expand", true);
                })
                .build(k)
                .hit_slop(INLINE_HIT_SLOP)
                .key("sidebar-header-toggle"),
        )
}

/// One repository field shared by the expanded header and the rail jump list. Only one is
/// mounted at a time, so the stable key and focus target stay unique.
fn filter_field(s: &State, k: &Kit) -> El {
    let mut field = row()
        .shrink()
        .min_w(0.0)
        .h(30.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_base)
        .cursor(Cursor::Text)
        .help("Filter the repositories selected for sync without changing the Workspace scope. Press / to focus this field")
        .on_press(|_: &mut State, tx: &mut Tx| tx.focus("sidebar-repo-filter", false));
    // The traffic-light inset eats most of a 200-point sidebar; drop the glyph before the field
    // becomes too narrow to read.
    if s.sidebar_width >= 240.0 {
        field = field.child(icon(&icons::SEARCH, 14.0).color(k.c.icon_faint));
    }
    field.child(
        rune::text_input(&s.sidebar_filter, k.ty.ui)
            .key("sidebar-repo-filter")
            .hit_slop_xy(0.0, INLINE_HIT_SLOP)
            .label("Filter repositories")
            .single_line()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .color(k.c.text_base)
            .placeholder(
                if s.sidebar_width < 240.0 {
                    "Filter…"
                } else {
                    "Filter repos…"
                },
                k.c.text_faint,
            )
            .on_edit(|s: &mut State| &mut s.sidebar_filter),
    )
}

fn primary_nav(s: &State, k: &Kit) -> El {
    let mut nav = col().w_full().px(10.0).gap(1.0).pt(4.0).pb(4.0);
    for (screen, chord) in [
        (Screen::Dashboard, "mod+1"),
        (Screen::PullRequests, "mod+2"),
        (Screen::Pipelines, "mod+3"),
        (Screen::Releases, "mod+4"),
    ] {
        let glyph = match screen {
            Screen::Dashboard => &icons::DASHBOARD,
            Screen::PullRequests => &icons::PULL_REQUEST,
            Screen::Pipelines => &icons::PIPELINE,
            Screen::Releases => &icons::TAG,
            _ => &icons::PIPELINE,
        };
        nav = nav.child(nav_row(
            k,
            glyph,
            screen.title(),
            s.screen == screen,
            Some(chord),
            None,
            move |s: &mut State| s.set_screen(screen),
        ));
    }
    nav
}

/// Whether the sidebar is unfiltered and has no synced repositories to list. Loading is not
/// treated as empty so the first sync keeps its existing countless loading state.
fn unfiltered_repo_empty(s: &State, views: &[crate::state::SidebarProjectView<'_>]) -> bool {
    let loading = s.sync.in_flight > 0 && s.all_snapshots().is_empty();
    !loading && !s.sidebar_filter_active() && views.iter().all(|view| view.repos.is_empty())
}

fn tree(s: &State, k: &Kit) -> El {
    let views = s.sidebar_view();
    let empty_scope = unfiltered_repo_empty(s, &views);
    let pinned = s.sidebar_pinned_pipelines();
    let mut body = col().w_full().px(10.0).pt(6.0).pb(8.0).gap(2.0);
    if !pinned.is_empty() {
        body = body.child(pinned_pipelines(k, &pinned, "sidebar-favourite", false));
    }
    body = body.child(repositories_header(s, k, &views, empty_scope));
    if views.is_empty() || empty_scope {
        body = body.child(repositories_empty(s, k));
    } else {
        body = body.child(project_list(s, k, &views));
    }
    let body = highlight_filter_matches(
        body,
        k,
        &[s.sidebar_filter.text.as_str()],
        "filter-hit-sidebar",
    );
    let mut scroll = col()
        .key(SIDEBAR_SCROLL_KEY)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(
            focus_list(body, "Repositories")
                .key("sidebar-repo-list")
                .role("tree"),
        );
    // Both sortable lists live inside this app-owned viewport: wire it once per list so a drag
    // near the edge scrolls the tree it belongs to.
    scroll = watch_scroll_viewport(scroll, SIDEBAR_PROJECTS_LIST);
    for view in &views {
        scroll = watch_scroll_viewport(scroll, &sidebar_repo_list_key(&view.project.key()));
    }
    scroll.scroll_bar(k)
}

/// The project blocks as one sortable list: dragging a block by its grip reorders projects and
/// carries every repository with it. A tall block's midpoint decides before/after, so an edge
/// band keeps reordering past a block with several repositories forgiving.
fn project_list(s: &State, k: &Kit, views: &[crate::state::SidebarProjectView<'_>]) -> El {
    let state = s
        .sidebar_project_sort
        .clone()
        .hit_policy(SortableHitPolicy::EdgeBand(20.0));
    let kit = Rc::new(k.clone());
    let items: Vec<SortableItem> = views
        .iter()
        .map(|view| project_item(s, k, &kit, view))
        .collect();
    // Keyboard reordering stays with the sidebar's roving-focus tree (`ui::on_key` owns the
    // arrows, Home/End and Space, and Alt+Up/Down calls `sidebar_reorder_focused`). A focusable
    // sortable handle would become an extra stop inside that group and break its arrow walk, so
    // the list contributes pointer drags, auto-scroll and its drop announcements only.
    SortableList::new(SIDEBAR_PROJECTS_LIST)
        .label("Repositories by project")
        .tree(true)
        .gap(6.0)
        .scroll_viewport_key(SIDEBAR_SCROLL_KEY)
        .keyboard_mode(SortableKeyboardMode::Disabled)
        .state(&state, |s: &mut State| &mut s.sidebar_project_sort)
        .on_move(|s: &mut State, mv: SortableMove| {
            s.move_sidebar_project_to(&mv.item_id, mv.to_index);
        })
        .items(items)
        .build(k)
}

fn repositories_header(
    s: &State,
    k: &Kit,
    views: &[crate::state::SidebarProjectView<'_>],
    empty_scope: bool,
) -> El {
    let visible: usize = views.iter().map(|view| view.repos.len()).sum();
    let help = if !s.sidebar_filter.text.trim().is_empty() {
        format!("{visible} matching repositories")
    } else if s.sidebar_pinned_only {
        format!("{visible} pinned repositories")
    } else {
        format!("{visible} repositories selected for sync")
    };
    let mut row = row()
        .w_full()
        .h(32.0)
        .px(8.0)
        .pt(6.0)
        .center_y()
        .sticky_top(0.0)
        .fill(k.c.bg_base)
        .child(
            section_label(k, "Repositories")
                .key("sidebar-repositories-label")
                .grow(1.0),
        );
    if !empty_scope {
        if s.sidebar_width >= 232.0 && !(s.sync.in_flight > 0 && s.all_snapshots().is_empty()) {
            row = row.child(
                text(visible.to_string())
                    .key("sidebar-repo-count")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .help(help)
                    .mr(4.0),
            );
        }
        row = row.child(
            segmented_compact(k)
                .key("sidebar-repo-facets")
                .child(segment_button(
                    k,
                    "All",
                    !s.sidebar_pinned_only,
                    "sidebar-filter-all",
                    |s: &mut State| s.sidebar_pinned_only = false,
                ))
                .child(segment_button(
                    k,
                    "Pinned",
                    s.sidebar_pinned_only,
                    "sidebar-filter-pinned",
                    |s: &mut State| s.sidebar_pinned_only = true,
                )),
        );
    }
    row
}

fn repositories_empty(s: &State, k: &Kit) -> El {
    let query = s.sidebar_filter.text.trim();
    let total: usize = s
        .sidebar_projects()
        .iter()
        .map(|project| s.sidebar_repos(&project.org_url, &project.name).len())
        .sum();
    let (message, action): (String, Option<El>) = if !query.is_empty() {
        (
            format!("No repositories match “{query}”."),
            Some(
                text_action(k, "Clear filter", k.c.text_accent, |s: &mut State| {
                    s.sidebar_filter = rune::TextEdit::default();
                })
                .key("sidebar-empty-clear"),
            ),
        )
    } else if s.sidebar_pinned_only {
        (
            "No pinned repositories yet. Pin a repository to see it here.".into(),
            Some(
                text_action(k, "Show all", k.c.text_accent, |s: &mut State| {
                    s.sidebar_pinned_only = false;
                })
                .key("sidebar-empty-all"),
            ),
        )
    } else if s.sidebar_projects().is_empty() {
        (
            "No synced projects yet. Choose projects in Workspace.".into(),
            Some(
                text_action(k, "Open Workspace", k.c.text_accent, |s: &mut State| {
                    s.open_workspace_menu()
                })
                .key("sidebar-empty-workspace"),
            ),
        )
    } else if total == 0 {
        (
            "No repositories selected for sync. Choose some in Workspace.".into(),
            Some(
                text_action(k, "Open Workspace", k.c.text_accent, |s: &mut State| {
                    s.open_workspace_menu()
                })
                .key("sidebar-empty-workspace"),
            ),
        )
    } else {
        return el();
    };
    col()
        .key("sidebar-repositories-empty")
        .w_full()
        .gap(5.0)
        .px(8.0)
        .py(6.0)
        .child(
            text(message)
                .key("sidebar-repositories-empty-message")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap(),
        )
        .child(if let Some(action) = action {
            action
        } else {
            el()
        })
}

/// The drag (and keyboard reorder) handle shared by both sortable lists. `SortableHandle::bind`
/// preserves this key and attaches pointer capture and reordering actions to the grip alone, so
/// pressing a row still opens it.
fn drag_grip(k: &Kit, key: String, help: &str) -> El {
    el().size(INLINE_TARGET, INLINE_TARGET)
        .hit_slop(INLINE_HIT_SLOP)
        .center()
        .radius(k.radius.sm)
        .key(key)
        .group_opacity(0.0, 1.0)
        .cursor(Cursor::Grab)
        .help(help)
        .child(icon(&icons::GRIP, 12.0).color(k.c.icon_faint))
}

/// Everything one project header needs after `State` was read, so the sortable handle closure can
/// own it while the repository list (built eagerly) stays outside the drag wrapper.
struct ProjectBlock {
    id: String,
    key: String,
    name: String,
    org_url: String,
    project_name: String,
    collapsed: bool,
    filter_active: bool,
    error: Option<String>,
    help: String,
    repo_count: usize,
}

struct RepoRow {
    id: String,
    name: String,
    org_url: String,
    project: String,
    selected: bool,
    open_prs: usize,
    favourite: bool,
    help: String,
    pr_help: String,
}

fn project_item(
    s: &State,
    k: &Kit,
    kit: &Rc<Kit>,
    view: &crate::state::SidebarProjectView<'_>,
) -> SortableItem {
    let project = view.project;
    let key = project.key();
    let collapsed = view.collapsed;
    let snapshot = s.snapshot(&project.org_url, &project.name);
    let project_help = match (snapshot, snapshot.and_then(|snap| snap.errors.first())) {
        (Some(_), Some(error)) => format!("Sync failed: {error}"),
        (Some(_), None) => String::new(),
        (None, _) => "Not synced yet".into(),
    };
    let mut help = format!("{} / {} project", project.org_name, project.name);
    if !project_help.is_empty() {
        help.push_str(". ");
        help.push_str(&project_help);
    }
    help.push_str(&format!(
        ". {} repositor{} selected",
        view.repos.len(),
        if view.repos.len() == 1 { "y" } else { "ies" }
    ));
    let block = ProjectBlock {
        help,
        id: project.id.clone(),
        key: key.clone(),
        name: project.name.clone(),
        org_url: project.org_url.clone(),
        project_name: project.name.clone(),
        collapsed,
        filter_active: s.sidebar_filter_active(),
        error: snapshot.and_then(|snap| snap.errors.first().cloned()),
        repo_count: view.repos.len(),
    };

    let body = if collapsed {
        None
    } else if view.repos.is_empty() {
        snapshot.map(|_| empty_repos(k))
    } else {
        let list_key = sidebar_repo_list_key(&key);
        let repos = s
            .sidebar_repo_sort
            .get(&list_key)
            .cloned()
            .unwrap_or_default();
        let access_key = list_key.clone();
        let move_key = key.clone();
        let items: Vec<SortableItem> = view
            .repos
            .iter()
            .map(|repo| repo_item(s, kit, repo))
            .collect();
        Some(
            col().w_full().min_w(0.0).ml(16.0).child(
                // One list per project is what keeps a repository drag inside its project,
                // matching the persisted per-project order. The row keyboard path is the
                // sidebar's own walk (see `project_list`).
                SortableList::new(list_key)
                    .gap(0.0)
                    .scroll_viewport_key(SIDEBAR_SCROLL_KEY)
                    .keyboard_mode(SortableKeyboardMode::Disabled)
                    .state(&repos, move |s: &mut State| {
                        s.sidebar_repo_sort.entry(access_key.clone()).or_default()
                    })
                    .on_move(move |s: &mut State, mv: SortableMove| {
                        s.move_sidebar_repo_to(&move_key, &mv.item_id, mv.to_index);
                    })
                    .items(items)
                    .build(k),
            ),
        )
    };

    let kit = Rc::clone(kit);
    SortableItem::with_handle(key, format!("{} project", block.name), move |handle| {
        let grip = handle.bind(drag_grip(
            &kit,
            format!("sidebar-project-grip-{}", block.id),
            "Drag to reorder project",
        ));
        project_block(&kit, &block, grip, body)
    })
}

fn empty_repos(k: &Kit) -> El {
    row().w_full().pl(24.0).pr(8.0).py(3.0).child(
        text("No repositories selected")
            .font(k.ty.small)
            .color(k.c.text_faint)
            .grow(1.0)
            .wrap(),
    )
}

fn project_block(k: &Kit, block: &ProjectBlock, grip: El, body: Option<El>) -> El {
    let mut header = row()
        .w_full()
        .h(30.0)
        .pl(8.0)
        .pr(6.0)
        .gap(4.0)
        .center_y()
        .radius(k.radius.sm)
        .hover_group_focus()
        .fill(Color::TRANSPARENT)
        .child(grip)
        .child(
            icon(
                if block.collapsed {
                    &icons::CHEVRON_RIGHT
                } else {
                    &icons::CHEVRON_DOWN
                },
                12.0,
            )
            .color(k.c.icon_faint),
        )
        .child(icon(&icons::REPO, 13.0).color(k.c.icon_faint))
        .child(
            text(block.name.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .grow(1.0)
                .truncate()
                .help(block.help.clone()),
        );
    if block.collapsed {
        header = header.child(
            text(block.repo_count.to_string())
                .key(format!("sidebar-project-count-{}", block.id))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .help(format!(
                    "{} repositories selected for sync",
                    block.repo_count
                )),
        );
    }
    if let Some(error) = &block.error {
        header = header.child(dot(k, Tone::Danger, 6.0).help(error.clone()));
    }
    let refresh_org = block.org_url.clone();
    let refresh_project = block.project_name.clone();
    let menu_project_id = block.id.clone();
    header = header
        .child(
            action_icon(
                k,
                SIDEBAR_ACTION_TARGET,
                &icons::REFRESH,
                12.0,
                k.c.icon_faint,
                "Refresh this project",
                move |s: &mut State| s.refresh_project(&refresh_org, &refresh_project),
            )
            .key(format!("sidebar-project-refresh-{}", block.id))
            .group_opacity(0.0, 1.0),
        )
        .child(
            action_icon_tx(
                k,
                SIDEBAR_ACTION_TARGET,
                &icons::MORE,
                14.0,
                k.c.icon_faint,
                "Project actions: sync, refresh and links",
                move |s: &mut State, tx: &mut Tx| {
                    if let Some(project) = s.sidebar_project_for_id(&menu_project_id).cloned() {
                        s.open_sidebar_menu(SidebarMenu::Project(project));
                        tx.focus_when_shown("sidebar-menu-close", false);
                    }
                },
            )
            .key(format!("sidebar-project-more-{}", block.id))
            .group_opacity(0.0, 1.0),
        );

    let mut interactive = k.interactive(header);
    if !block.filter_active {
        let toggle_key = block.key.clone();
        interactive = interactive.on_press(move |s: &mut State| {
            s.toggle_sidebar_project(&toggle_key);
        });
    }
    let header = interactive
        .key(format!("sidebar-project-toggle-{}", block.id))
        .role("treeitem")
        .label(format!("{} project", block.name))
        .focusable(true)
        .focus_fill(k.c.hover)
        .no_focus_ring();
    let mut el = col().w_full().child(header);
    if let Some(body) = body {
        el = el.child(body);
    }
    el
}

fn repo_item(s: &State, kit: &Rc<Kit>, repo: &Repo) -> SortableItem {
    let snapshot = s.snapshot(&repo.org_url, &repo.project);
    let open_prs = s.sidebar_open_pr_count(repo);
    let latest = snapshot.and_then(|snapshot| snapshot.latest_run_for_repo(&repo.name));
    let help = match latest {
        Some(run) => format!("{}, latest run {}", run.pipeline_name, run_label(run)),
        None => format!("{}, branch {}, no runs", repo.project, repo.default_branch),
    };
    let selected = s.screen == Screen::Repositories
        && s.selected_repo
            .as_deref()
            .is_some_and(|key| State::repo_key_matches(key, repo));
    let row = RepoRow {
        id: repo.id.clone(),
        name: repo.name.clone(),
        org_url: repo.org_url.clone(),
        project: repo.project.clone(),
        selected,
        open_prs,
        favourite: s.is_favorite("repo", &repo.org_url, &repo.project, &repo.id),
        help,
        pr_help: format!(
            "{open_prs} open pull request{}",
            if open_prs == 1 { "" } else { "s" }
        ),
    };
    let kit = Rc::clone(kit);
    SortableItem::with_handle(
        row.name.clone(),
        format!("{} repository", row.name),
        move |handle| {
            let grip = handle.bind(drag_grip(
                &kit,
                format!("sidebar-repo-grip-{}", row.id),
                "Drag to reorder repository",
            ));
            repo_row_el(&kit, &row, grip)
        },
    )
}

fn repo_row_el(k: &Kit, data: &RepoRow, grip: El) -> El {
    let mut body = row()
        .w_full()
        .h(26.0)
        .pl(8.0)
        .pr(6.0)
        .gap(4.0)
        .center_y()
        .radius(k.radius.sm)
        .hover_group_focus()
        .fill(if data.selected {
            selection_fill(k)
        } else {
            Color::TRANSPARENT
        })
        .child(grip)
        .child(icon(&icons::REPO, 13.0).color(if data.selected {
            k.c.icon_accent
        } else {
            k.c.icon_faint
        }))
        .child(
            text(data.name.clone())
                .font(k.ty.ui)
                .color(if data.selected {
                    k.c.text_base
                } else {
                    k.c.text_muted
                })
                .grow(1.0)
                .truncate(),
        )
        .child(if data.open_prs > 0 {
            let open_id = data.id.clone();
            let count = data.open_prs;
            k.interactive(
                row()
                    .h(18.0)
                    .px(4.0)
                    .gap(3.0)
                    .center_y()
                    .radius(k.radius.sm)
                    .hover_fill(k.c.hover)
                    .child(icon(&icons::PULL_REQUEST, 10.0).color(k.c.icon_muted))
                    .child(
                        text(count.to_string())
                            .font(k.ty.small)
                            .color(k.c.text_muted),
                    ),
            )
            .hit_slop_xy(0.0, hit_slop_to_min(18.0))
            .key(format!("sidebar-repo-prs-{}", data.id))
            .label(format!(
                "Open {count} pull request{} for {}",
                if count == 1 { "" } else { "s" },
                data.name
            ))
            .help(data.pr_help.clone())
            .role("button")
            .focusable(true)
            .focus_fill(k.c.hover)
            .no_focus_ring()
            .on_press(move |s: &mut State| {
                if let Some(repo) = s.sidebar_repo_for_id(&open_id).cloned() {
                    s.open_sidebar_repo_pull_requests(&repo);
                }
            })
        } else {
            el()
        });

    let favourite = data.favourite;
    let favourite_org = data.org_url.clone();
    let favourite_project = data.project.clone();
    let favourite_id = data.id.clone();
    let favourite_name = data.name.clone();
    let menu_id = data.id.clone();
    let open_id = data.id.clone();
    body = body
        .child(
            action_icon(
                k,
                SIDEBAR_ACTION_TARGET,
                &icons::STAR,
                12.0,
                if favourite {
                    k.c.icon_accent
                } else {
                    k.c.icon_faint
                },
                if favourite {
                    "Unpin this repository"
                } else {
                    "Pin this repository"
                },
                move |s: &mut State| {
                    s.toggle_favorite(
                        "repo",
                        &favourite_org,
                        &favourite_project,
                        &favourite_id,
                        &favourite_name,
                    );
                },
            )
            .key(format!("sidebar-repo-favourite-{}", data.id))
            .group_opacity(if favourite { 1.0 } else { 0.0 }, 1.0),
        )
        .child(
            action_icon_tx(
                k,
                SIDEBAR_ACTION_TARGET,
                &icons::MORE,
                14.0,
                k.c.icon_faint,
                "Repository actions: open, pin, link and sync",
                move |s: &mut State, tx: &mut Tx| {
                    if let Some(repo) = s.sidebar_repo_for_id(&menu_id).cloned() {
                        s.open_sidebar_menu(SidebarMenu::Repo(repo));
                        tx.focus_when_shown("sidebar-menu-close", false);
                    }
                },
            )
            .key(format!("sidebar-repo-more-{}", data.id))
            .group_opacity(0.0, 1.0),
        );

    // Keep the hit target on the whole row while the nested actions stop at their own handlers.
    let body = body.key(format!("repo-nav-{}", data.id));
    k.interactive(body)
        .role("treeitem")
        .label(format!("{} repository", data.name))
        .focusable(true)
        .focus_fill(k.c.hover)
        .no_focus_ring()
        .help(data.help.clone())
        .on_press(move |s: &mut State| {
            if let Some(repo) = s.sidebar_repo_for_id(&open_id).cloned() {
                s.open_sidebar_repo(&repo);
            }
        })
}

/// Dedicated pinned pipelines section shared by the expanded sidebar and the collapsed rail's
/// jump popover. It is independent of the repository-only All | Pinned facet.
fn pinned_pipelines(
    k: &Kit,
    favourites: &[&crate::model::Favorite],
    key_prefix: &str,
    close_rail: bool,
) -> El {
    let section_key = if close_rail {
        "rail-pinned-pipelines"
    } else {
        "sidebar-pinned-pipelines"
    };
    let mut section = col().w_full().gap(2.0).pt(8.0).key(section_key);
    section = section.child(
        row()
            .w_full()
            .h(28.0)
            .px(8.0)
            .center_y()
            .child(section_label(k, "Pinned pipelines").grow(1.0))
            .child(
                text(favourites.len().to_string())
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            ),
    );
    for favourite in favourites {
        let favourite = (*favourite).clone();
        let label = favourite.name.clone();
        let project = favourite.project.clone();
        section = section.child(
            k.interactive(
                row()
                    .w_full()
                    .h(26.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(k.radius.sm)
                    .child(icon_el(&icons::PIPELINE, 13.0, k.c.icon_muted))
                    .child(
                        text(label.clone())
                            .font(k.ty.ui)
                            .color(k.c.text_muted)
                            .grow(1.0)
                            .truncate()
                            .help(label),
                    )
                    .child(text(project).font(k.ty.small).color(k.c.text_faint)),
            )
            .key(format!("{key_prefix}-{}", favourite.key()))
            .role("treeitem")
            .label("Pinned pipeline")
            .focusable(true)
            .focus_fill(k.c.hover)
            .no_focus_ring()
            .help("Open the pinned pipeline")
            .on_press(move |s: &mut State| {
                open_favorite(s, &favourite);
                if close_rail {
                    s.close_rail_repos();
                }
            }),
        );
    }
    section
}

/// The always-visible compact scope row that replaces the old Workspace tree.
fn workspace_summary(s: &State, k: &Kit) -> El {
    row()
        .w_full()
        .h(32.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted)
        .help("Workspace: choose organizations, projects and repositories to sync")
        .child(icon(&icons::GLOBE, 14.0).color(k.c.icon_muted))
        .child(text("Workspace").font(k.ty.ui_medium).color(k.c.text_base))
        .child(
            text(s.scoped_label())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .grow(1.0)
                .truncate(),
        )
        .child(
            icon(
                if s.workspace_menu {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                12.0,
            )
            .color(k.c.icon_faint),
        )
        .key("sidebar-workspace-toggle")
        .role("button")
        .expanded(s.workspace_menu)
        .focusable(true)
        .focus_fill(k.c.hover)
        .no_focus_ring()
        .on_press(|s: &mut State, tx: &mut Tx| {
            if s.workspace_menu {
                s.close_workspace_menu();
            } else {
                s.open_workspace_menu();
                tx.focus_when_shown("workspace-menu-close", false);
            }
        })
        .on_key(|s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ")
            {
                if s.workspace_menu {
                    s.close_workspace_menu();
                } else {
                    s.open_workspace_menu();
                    tx.focus_when_shown("workspace-menu-close", false);
                }
                true
            } else {
                false
            }
        })
}

fn footer(s: &State, k: &Kit) -> El {
    let theme_icon = if k.dark { &icons::MOON } else { &icons::SUN };
    let mut footer = col()
        .w_full()
        .pt(4.0)
        .pb(6.0)
        .gap(4.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .child(
            row()
                .w_full()
                .h(28.0)
                .px(8.0)
                .gap(3.0)
                .center_y()
                .child(
                    IconButton::new(&icons::SETTINGS)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help("Settings")
                        .on_press(|s: &mut State| s.open_settings())
                        .build(k)
                        .hit_slop(INLINE_HIT_SLOP),
                )
                .child(
                    IconButton::new(theme_icon)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help(format!("Theme: {}", s.theme.label()))
                        .on_press(|s: &mut State, tx: &mut Tx| s.cycle_theme(tx))
                        .build(k)
                        .hit_slop(INLINE_HIT_SLOP),
                )
                .child(
                    IconButton::new(&icons::KEYBOARD)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help("Keyboard shortcuts (?)")
                        .on_press(|s: &mut State| s.shortcuts_open = true)
                        .build(k)
                        .hit_slop(INLINE_HIT_SLOP)
                        .key("sidebar-shortcuts"),
                )
                .child(el().grow(1.0)),
        );
    if !s.ready() && s.env_checked {
        footer = footer.child(
            row()
                .w_full()
                .px(8.0)
                .h(26.0)
                .gap(6.0)
                .center_y()
                .child(
                    text("Setup needed")
                        .font(k.ty.small_medium)
                        .color(k.c.warning.fg)
                        .grow(1.0),
                )
                .child(text_action(
                    k,
                    "Open setup",
                    k.c.text_accent,
                    |s: &mut State| s.set_screen(Screen::Setup),
                )),
        );
    }
    footer
}

/// The draggable strip on the sidebar's right edge. The wider hit target is intentionally
/// invisible until the pointer is over it; only the 1 point rule reads as chrome.
pub(crate) fn splitter(k: &Kit) -> El {
    k.interactive(
        el().w(SIDEBAR_SPLITTER_WIDTH)
            .h_full()
            .center()
            .cursor(Cursor::ResizeColumn),
    )
    .key("sidebar-splitter")
    .help("Drag to resize the sidebar")
    .on_drag(
        |s: &mut State, drag: &mut Drag, _: &mut rune::Tx| match drag.phase {
            Phase::Down => {
                s.sidebar_split_drag = Some(SidebarSplitDrag {
                    start_x: drag.window_point()[0],
                    start_width: s.sidebar_width,
                });
            }
            Phase::Move => {
                if let Some(active) = s.sidebar_split_drag {
                    s.set_sidebar_width(
                        active.start_width + drag.window_point()[0] - active.start_x,
                    );
                }
            }
            Phase::Up => {
                if let Some(active) = s.sidebar_split_drag.take() {
                    s.set_sidebar_width(
                        active.start_width + drag.window_point()[0] - active.start_x,
                    );
                    s.save_sidebar_width();
                }
            }
        },
    )
    .child(el().w(1.0).h_full().fill(k.c.border_base))
}

/// The collapsed rail: destinations stay one click away and repositories get a searchable jump
/// list instead of forcing the whole sidebar open.
pub(crate) fn rail(s: &State, k: &Kit) -> El {
    let mut rail = col()
        .w(SIDEBAR_RAIL_WIDTH)
        .h_full()
        .fill(k.c.bg_base)
        .border_sides([0.0, 1.0, 0.0, 0.0], k.c.border_base)
        .items_center();

    // Keep the macOS traffic lights clear without repeating the brand in the sidebar.
    rail = rail.child(col().w_full().h(48.0).window_drag().items_center());

    rail = rail.child(
        IconButton::new(&icons::SIDEBAR)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .help(format!("Expand sidebar ({})", shortcut_label("mod+b")))
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.toggle_sidebar_collapsed();
                tx.focus_when_shown("sidebar-header-toggle", true);
            })
            .build(k)
            .hit_slop(INLINE_HIT_SLOP)
            .key("sidebar-rail-expand"),
    );

    let mut nav = col().w_full().px(9.0).gap(3.0).items_center();
    for (slug, screen, glyph, chord) in [
        ("dashboard", Screen::Dashboard, &icons::DASHBOARD, "mod+1"),
        (
            "pull-requests",
            Screen::PullRequests,
            &icons::PULL_REQUEST,
            "mod+2",
        ),
        ("pipelines", Screen::Pipelines, &icons::PIPELINE, "mod+3"),
        ("releases", Screen::Releases, &icons::TAG, "mod+4"),
    ] {
        nav = nav.child(rail_nav(
            k,
            slug,
            screen.title(),
            glyph,
            chord,
            s.screen == screen,
            move |s: &mut State| s.set_screen(screen),
        ));
    }
    nav = nav.child(
        action_icon_tx(
            k,
            38.0,
            &icons::REPO,
            17.0,
            if s.screen == Screen::Repositories || s.sidebar_rail_repos {
                k.c.icon_accent
            } else {
                k.c.icon_muted
            },
            "Jump to a synced repository",
            |s: &mut State, tx: &mut Tx| {
                if s.sidebar_rail_repos {
                    s.close_rail_repos();
                } else {
                    s.open_rail_repos();
                    tx.focus_when_shown("sidebar-repo-filter", false);
                }
            },
        )
        .key("rail-nav-repositories")
        .label("Repositories")
        .expanded(s.sidebar_rail_repos)
        .radius(k.radius.md)
        .fill(
            if s.screen == Screen::Repositories || s.sidebar_rail_repos {
                k.c.layer_02
            } else {
                Color::TRANSPARENT
            },
        ),
    );
    rail = rail.child(nav.pt(8.0));

    rail = rail.child(el().grow(1.0));

    let theme_icon = if k.dark { &icons::MOON } else { &icons::SUN };
    rail.child(
        col()
            .w_full()
            .px(9.0)
            .pb(10.0)
            .gap(3.0)
            .items_center()
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
            .child(
                IconButton::new(&icons::SETTINGS)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help("Settings")
                    .on_press(|s: &mut State| s.open_settings())
                    .build(k)
                    .hit_slop(INLINE_HIT_SLOP)
                    .key("sidebar-rail-settings"),
            )
            .child(
                IconButton::new(theme_icon)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help(format!("Theme: {}", s.theme.label()))
                    .on_press(|s: &mut State, tx: &mut Tx| s.cycle_theme(tx))
                    .build(k)
                    .hit_slop(INLINE_HIT_SLOP)
                    .key("sidebar-rail-theme"),
            )
            .child(
                IconButton::new(&icons::KEYBOARD)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help("Keyboard shortcuts (?)")
                    .on_press(|s: &mut State| s.shortcuts_open = true)
                    .build(k)
                    .hit_slop(INLINE_HIT_SLOP)
                    .key("sidebar-rail-shortcuts"),
            )
            .child(
                IconButton::new(&icons::GLOBE)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help("Workspace: choose what syncs")
                    .on_press(|s: &mut State, tx: &mut Tx| {
                        if s.workspace_menu {
                            s.close_workspace_menu();
                        } else {
                            s.open_workspace_menu();
                            tx.focus_when_shown("workspace-menu-close", false);
                        }
                    })
                    .build(k)
                    .hit_slop(INLINE_HIT_SLOP)
                    .key("sidebar-rail-workspace"),
            ),
    )
}

fn rail_nav(
    k: &Kit,
    slug: &str,
    label: &str,
    glyph: &'static rune::Icon,
    chord: &str,
    selected: bool,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    action_icon(
        k,
        38.0,
        glyph,
        17.0,
        if selected {
            k.c.icon_accent
        } else {
            k.c.icon_muted
        },
        &format!("{} ({})", label, shortcut_label(chord)),
        on_press,
    )
    .key(format!("rail-nav-{slug}"))
    .label(label)
    .radius(k.radius.md)
    .fill(if selected {
        k.c.layer_02
    } else {
        Color::TRANSPARENT
    })
}

/// The Workspace popover. It reuses the old Workspace tree's stable keys and actions, but now
/// lives behind one compact row instead of permanently occupying the navigation column.
pub(crate) fn workspace_popover(s: &State, k: &Kit) -> El {
    let anchor = if s.sidebar_collapsed {
        "sidebar-rail-workspace"
    } else {
        "sidebar-workspace-toggle"
    };
    let body = col()
        .key("workspace-menu-card")
        .w(360.0)
        .h(workspace_popover_height(s))
        .padding(6.0)
        .gap(4.0)
        .role("dialog")
        .label("Workspace")
        .child(
            row()
                .w_full()
                .padding(6.0)
                .pb(2.0)
                .gap(8.0)
                .center_y()
                .child(
                    text("Workspace")
                        .font(subpage(k))
                        .color(k.c.text_base)
                        .grow(1.0)
                        .help("Choose what syncs and the Repositories scope"),
                )
                .child(
                    IconButton::new(&icons::PLUS)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help("Add an organization")
                        .on_press(|s: &mut State| s.open_org_form())
                        .build(k)
                        .hit_slop(INLINE_HIT_SLOP)
                        .key("workspace-add-org"),
                )
                .child(
                    IconButton::new(&icons::CLOSE)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help("Close Workspace")
                        .on_press(|s: &mut State| s.close_workspace_menu())
                        .build(k)
                        .hit_slop(INLINE_HIT_SLOP)
                        .key("workspace-menu-close"),
                ),
        )
        .child(popover::fit_scroll(workspace_tree(s, k)).grow(1.0));
    popover::anchored(
        k,
        popover::raised(k, body, k.radius.md).modal(true, |s: &mut State| s.close_workspace_menu()),
        anchor,
        if s.sidebar_collapsed {
            Placement::RightStart
        } else {
            Placement::TopStart
        },
        6.0,
    )
}

fn workspace_popover_height(s: &State) -> f32 {
    let mut rows = 1; // All organizations.
    for org in &s.orgs {
        rows += 1;
        if !s.expanded_orgs.contains(&org.url) {
            continue;
        }
        for project in s
            .projects
            .iter()
            .filter(|project| project.org_url == org.url)
        {
            rows += 1;
            if s.selected.contains(&project.key()) && s.expanded_projects.contains(&project.key()) {
                rows += 1;
                rows += s
                    .snapshot(&project.org_url, &project.name)
                    .map_or(0, |snapshot| snapshot.repos.len());
            }
        }
    }
    (84.0 + rows as f32 * 30.0).clamp(240.0, 540.0)
}

fn workspace_tree(s: &State, k: &Kit) -> El {
    let mut tree = col().w_full().padding(2.0).gap(2.0);
    tree = tree.child(
        k.interactive(
            row()
                .w_full()
                .h(28.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(k.radius.sm)
                .fill(if s.scope_org.is_none() {
                    k.c.layer_02
                } else {
                    Color::TRANSPARENT
                })
                .child(icon_el(&icons::GLOBE, 14.0, k.c.icon_muted))
                .child(
                    text("All organizations")
                        .font(k.ty.ui_medium)
                        .color(if s.scope_org.is_none() {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .grow(1.0),
                ),
        )
        .key("workspace-scope-all")
        .focusable(true)
        .focus_fill(k.c.hover)
        .no_focus_ring()
        .on_press(|s: &mut State| s.select_org(None)),
    );

    for org in &s.orgs {
        let expanded = s.expanded_orgs.contains(&org.url);
        let org_selected =
            s.scope_org.as_deref() == Some(org.url.as_str()) && s.scope_project.is_none();
        let url = org.url.clone();
        let projects: Vec<&Project> = s
            .projects
            .iter()
            .filter(|project| project.org_url == org.url)
            .collect();
        let project_count = projects
            .iter()
            .filter(|project| s.selected.contains(&project.key()))
            .count();
        let org_row = k
            .interactive(
                row()
                    .w_full()
                    .h(28.0)
                    .px(8.0)
                    .gap(6.0)
                    .center_y()
                    .radius(k.radius.sm)
                    .fill(if org_selected {
                        k.c.layer_02
                    } else {
                        Color::TRANSPARENT
                    })
                    .child(
                        icon(
                            if expanded {
                                &icons::CHEVRON_DOWN
                            } else {
                                &icons::CHEVRON_RIGHT
                            },
                            12.0,
                        )
                        .color(k.c.icon_faint)
                        .help(if expanded {
                            "Collapse projects"
                        } else {
                            "Show projects"
                        }),
                    )
                    .child(icon_el(&icons::GLOBE, 14.0, k.c.icon_faint))
                    .child(
                        text(org.name.clone())
                            .font(k.ty.ui_medium)
                            .color(if org_selected {
                                k.c.text_base
                            } else {
                                k.c.text_muted
                            })
                            .grow(1.0)
                            .truncate()
                            .help(org.name.clone()),
                    )
                    .child(
                        text(format!("{project_count}/{}", projects.len()))
                            .font(k.ty.small)
                            .color(k.c.text_faint),
                    )
                    .child(icon_action(
                        k,
                        &icons::PLUS,
                        12.0,
                        k.c.icon_faint,
                        "Choose projects",
                        {
                            let org = org.clone();
                            move |s: &mut State| s.open_org_form_for(&org)
                        },
                    ))
                    .child(icon_action(
                        k,
                        &icons::DELETE,
                        11.0,
                        k.c.icon_faint,
                        "Remove organization",
                        {
                            let org = org.clone();
                            move |s: &mut State| s.request_remove_org(&org)
                        },
                    )),
            )
            .key(format!("workspace-org-{}", org.url))
            .role("button")
            .focus_fill(k.c.hover)
            .no_focus_ring();
        tree = tree.child(activatable(org_row, move |s: &mut State| {
            s.toggle_org_expanded(&url)
        }));

        if !expanded {
            continue;
        }

        for project in projects {
            let synced = s.selected.contains(&project.key());
            let project_open = s.expanded_projects.contains(&project.key());
            let snapshot = s.snapshot(&project.org_url, &project.name);
            let all_repos: Vec<Repo> = snapshot
                .map(|snapshot| snapshot.repos.clone())
                .unwrap_or_default();
            let selected_repo_count = all_repos
                .iter()
                .filter(|repo| s.is_repo_synced(&repo.org_url, &repo.project, &repo.name))
                .count();
            let sync_project = project.to_owned();
            let open_project = project.to_owned();
            let row_project = project.to_owned();
            let sync_box = activatable(
                k.interactive(el().size(INLINE_TARGET, INLINE_TARGET).center())
                    .hit_slop(INLINE_HIT_SLOP)
                    .child(checkbox(k, synced))
                    .key(format!("workspace-project-sync-{}", project.id))
                    .role("checkbox")
                    .focus_fill(k.c.hover)
                    .no_focus_ring()
                    .help(if synced {
                        "Stop syncing this project"
                    } else {
                        "Sync this project"
                    }),
                move |s: &mut State| s.set_project_synced(&sync_project, !synced),
            );
            let project_row = k
                .interactive(
                    row()
                        .w_full()
                        .h(26.0)
                        .pl(24.0)
                        .pr(8.0)
                        .gap(6.0)
                        .center_y()
                        .radius(k.radius.sm)
                        .child(sync_box)
                        .child(
                            text(project.name.clone())
                                .font(k.ty.small)
                                .color(if synced {
                                    k.c.text_muted
                                } else {
                                    k.c.text_faint
                                })
                                .grow(1.0)
                                .truncate()
                                .help(format!("{} / {}", project.org_name, project.name)),
                        )
                        .child(
                            text(if synced {
                                format!("{selected_repo_count}/{}", all_repos.len())
                            } else {
                                format!("{} repos", all_repos.len())
                            })
                            .font(k.ty.small)
                            .color(k.c.text_faint),
                        )
                        .child(if synced {
                            action_icon(
                                k,
                                INLINE_TARGET,
                                if project_open {
                                    &icons::CHEVRON_DOWN
                                } else {
                                    &icons::CHEVRON_RIGHT
                                },
                                11.0,
                                k.c.icon_faint,
                                if project_open {
                                    "Hide repositories"
                                } else {
                                    "Choose repositories"
                                },
                                move |s: &mut State| s.toggle_project_expanded(&open_project),
                            )
                            .key(format!("workspace-project-repos-{}", project.id))
                        } else {
                            el()
                        }),
                )
                .key(format!("workspace-project-row-{}", project.id))
                .role("button")
                .focus_fill(k.c.hover)
                .no_focus_ring();
            tree = tree.child(activatable(project_row, move |s: &mut State| {
                if synced {
                    s.toggle_project_expanded(&row_project);
                }
            }));

            if !synced || !project_open {
                continue;
            }

            if all_repos.is_empty() {
                tree = tree.child(
                    row().w_full().pl(44.0).pr(8.0).py(3.0).child(
                        text(if snapshot.is_some() {
                            "No repositories in this project."
                        } else {
                            "Loading repositories…"
                        })
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                    ),
                );
                continue;
            }

            let all_names: Vec<String> = all_repos.iter().map(|repo| repo.name.clone()).collect();
            tree = tree.child(
                row()
                    .w_full()
                    .pl(44.0)
                    .pr(8.0)
                    .h(24.0)
                    .gap(6.0)
                    .center_y()
                    .child(
                        text("Synced repositories")
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .grow(1.0),
                    )
                    .child(
                        text_action(k, "All", k.c.text_accent, {
                            let org_url = project.org_url.clone();
                            let project_name = project.name.clone();
                            let names = all_names.clone();
                            move |s: &mut State| {
                                s.set_all_repos_synced(&org_url, &project_name, &names, true)
                            }
                        })
                        .key(format!("workspace-repos-all-{}", project.id)),
                    )
                    .child(
                        text_action(k, "None", k.c.text_faint, {
                            let org_url = project.org_url.clone();
                            let project_name = project.name.clone();
                            let names = all_names.clone();
                            move |s: &mut State| {
                                s.set_all_repos_synced(&org_url, &project_name, &names, false)
                            }
                        })
                        .key(format!("workspace-repos-none-{}", project.id)),
                    ),
            );

            for repo in &all_repos {
                let allowed = s.is_repo_synced(&repo.org_url, &repo.project, &repo.name);
                let toggle_repo = repo.clone();
                let names = all_names.clone();
                tree = tree.child({
                    let repo_row = k
                        .interactive(
                            row()
                                .w_full()
                                .h(26.0)
                                .pl(44.0)
                                .pr(8.0)
                                .gap(6.0)
                                .center_y()
                                .radius(k.radius.sm)
                                .child(checkbox(k, allowed))
                                .child(
                                    text(repo.name.clone())
                                        .font(k.ty.small)
                                        .color(if allowed {
                                            k.c.text_muted
                                        } else {
                                            k.c.text_faint
                                        })
                                        .grow(1.0)
                                        .truncate(),
                                ),
                        )
                        .key(format!("workspace-repo-{}", repo.id))
                        .role("checkbox")
                        .label(format!("Sync {}", repo.name))
                        .focus_fill(k.c.hover)
                        .no_focus_ring();
                    activatable(repo_row, move |s: &mut State| {
                        let next = !s.is_repo_synced(
                            &toggle_repo.org_url,
                            &toggle_repo.project,
                            &toggle_repo.name,
                        );
                        s.set_repo_synced(
                            &toggle_repo.org_url,
                            &toggle_repo.project,
                            &toggle_repo.name,
                            next,
                            &names,
                        );
                    })
                });
            }
        }
    }
    if s.orgs.is_empty() {
        tree = tree.child(
            row().w_full().padding(10.0).child(
                text("No organizations yet. Use + to connect one.")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .w_full()
                    .wrap(),
            ),
        );
    }
    tree
}

/// The collapsed rail's repository jump list. It shares the sidebar filter and Pinned facet, so
/// switching repositories never requires expanding the whole sidebar.
pub(crate) fn rail_repos_popover(s: &State, k: &Kit) -> El {
    let views = s.sidebar_view();
    let pinned = s.sidebar_pinned_pipelines();
    let empty_scope = unfiltered_repo_empty(s, &views);
    let visible: usize = views.iter().map(|view| view.repos.len()).sum();
    let pinned_rows = if pinned.is_empty() {
        0
    } else {
        pinned.len() + 1
    };
    let rows = views.iter().map(|view| 1 + view.repos.len()).sum::<usize>() + pinned_rows + 2;
    let height = (110.0 + rows as f32 * 30.0).clamp(180.0, 420.0);
    let mut list = col().w_full().gap(2.0);
    if views.is_empty() || empty_scope {
        list = list.child(repositories_empty(s, k));
    }
    for view in views.iter().filter(|_| !empty_scope) {
        list = list.child(
            row()
                .w_full()
                .h(24.0)
                .px(8.0)
                .gap(6.0)
                .center_y()
                .child(section_label(k, &view.project.name).grow(1.0))
                .child(
                    text(view.repos.len().to_string())
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        );
        for repo in &view.repos {
            let selected = s
                .selected_repo
                .as_deref()
                .is_some_and(|key| State::repo_key_matches(key, repo));
            let repo = (*repo).clone();
            list = list.child(
                k.interactive(
                    row()
                        .w_full()
                        .h(30.0)
                        .px(8.0)
                        .gap(8.0)
                        .center_y()
                        .radius(k.radius.sm)
                        .fill(if selected {
                            selection_fill(k)
                        } else {
                            Color::TRANSPARENT
                        })
                        .child(icon_el(
                            &icons::REPO,
                            13.0,
                            if selected {
                                k.c.icon_accent
                            } else {
                                k.c.icon_faint
                            },
                        ))
                        .child(
                            text(repo.name.clone())
                                .font(k.ty.ui)
                                .color(if selected {
                                    k.c.text_base
                                } else {
                                    k.c.text_muted
                                })
                                .grow(1.0)
                                .truncate(),
                        )
                        .child(
                            text(repo.project.clone())
                                .font(k.ty.small)
                                .color(k.c.text_faint)
                                .truncate(),
                        ),
                )
                .key(format!("rail-repo-nav-{}", repo.id))
                .role("treeitem")
                .label(repo.name.clone())
                .focusable(true)
                .focus_fill(k.c.hover)
                .no_focus_ring()
                .on_press(move |s: &mut State| {
                    s.open_sidebar_repo(&repo);
                    s.close_rail_repos();
                }),
            );
        }
    }
    let mut body_col = col()
        .key("rail-repos-card")
        .w(320.0)
        .h(height)
        .padding(6.0)
        .gap(4.0)
        .role("dialog")
        .label("Repositories")
        .child(filter_field(s, k).w_full());
    if !pinned.is_empty() {
        body_col = body_col.child(pinned_pipelines(k, &pinned, "rail-favourite", true));
    }
    let body = body_col
        .child({
            let header = row()
                .w_full()
                .h(28.0)
                .px(6.0)
                .center_y()
                .child(section_label(k, "Repositories").grow(1.0));
            if empty_scope {
                header
            } else {
                header
                    .child(
                        text(visible.to_string())
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .mr(4.0),
                    )
                    .child(
                        segmented_compact(k)
                            .child(segment_button(
                                k,
                                "All",
                                !s.sidebar_pinned_only,
                                "sidebar-filter-all",
                                |s: &mut State| s.sidebar_pinned_only = false,
                            ))
                            .child(segment_button(
                                k,
                                "Pinned",
                                s.sidebar_pinned_only,
                                "sidebar-filter-pinned",
                                |s: &mut State| s.sidebar_pinned_only = true,
                            )),
                    )
            }
        })
        .child(popover::fit_scroll(list).grow(1.0));
    popover::anchored(
        k,
        popover::raised(k, body, k.radius.md).modal(true, |s: &mut State| s.close_rail_repos()),
        "rail-nav-repositories",
        Placement::RightStart,
        8.0,
    )
}

// ---------------------------------------------------------------------------------------------
// Small icon controls. A plain `k.interactive` element only handles the pointer; these add a
// focus target and Enter/Space activation so every row action is reachable without a mouse.

fn activatable<S: 'static>(el: El, on_activate: impl Fn(&mut S) + 'static) -> El {
    let activate = Rc::new(on_activate);
    let pointer = activate.clone();
    let keyboard = activate.clone();
    el.focusable(true)
        .on_press(move |s: &mut S| pointer(s))
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, _: &mut rune::Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ")
            {
                keyboard(s);
                true
            } else {
                false
            }
        })
}

fn action_icon<S: 'static>(
    k: &Kit,
    size: f32,
    glyph: &'static rune::Icon,
    glyph_size: f32,
    color: Color,
    help: &str,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    action_icon_tx(k, size, glyph, glyph_size, color, help, move |s, _| {
        on_press(s)
    })
}

fn action_icon_tx<S: 'static>(
    k: &Kit,
    size: f32,
    glyph: &'static rune::Icon,
    glyph_size: f32,
    color: Color,
    help: &str,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let press = Rc::new(on_press);
    let pointer = press.clone();
    let key_press = press.clone();
    k.interactive(
        el().size(size, size)
            .center()
            .radius(k.radius.sm)
            .child(icon(glyph, glyph_size).color(color)),
    )
    .hit_slop(hit_slop_to_min(size))
    .help(help.to_string())
    .label(help.to_string())
    .focusable(true)
    .role("button")
    .on_press(move |s: &mut S, tx: &mut Tx| pointer(s, tx))
    .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
        if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ") {
            key_press(s, tx);
            true
        } else {
            false
        }
    })
}
