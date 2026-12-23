//! Rune view layer: the application shell, navigation, screens and overlays.

use std::sync::LazyLock;

mod components;
mod conflicts;
mod dashboard;
mod diff;
mod find;
mod focus;
mod link;
mod overlays;
mod palette;
mod pipeline_view;
mod pipelines;
pub(crate) mod prs;
mod releases;
mod repos;
mod settings;
mod setup;
mod sidebar;
mod welcome;

use rune::{Chord, Color, Cursor, Cx, El, KeyEvent, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, ScrollBar, Spinner,
};

use crate::icons;
use crate::model::Favorite;
use crate::state::{
    DiffView, FocusTarget, PrTab, RepoFilesView, RepoMode, Screen, State, sync_label,
};
use components::*;
#[cfg(test)]
pub(crate) use components::{LOOK_UP_MENU_ID, TRANSLATE_MENU_ID};

/// The app's topbar doubles as the drawn Windows titlebar; both must use the same height.
pub(crate) const TITLEBAR_HEIGHT: f32 = 56.0;

/// The minimum leading edge for a full-height brand row on macOS, clearing the three traffic
/// lights even when the reported inset is smaller.
const MACOS_BRAND_CLEARANCE: f32 = 80.0;
/// The gap between the traffic-light clearance and the 26 point brand icon.
const BRAND_GAP: f32 = 12.0;

/// Leading padding for the brand row. While the app draws under the macOS titlebar, keep the
/// traffic lights clear; in full screen, with a native titlebar, or on another platform the
/// inset is zero and a sensible window padding applies instead.
pub(crate) fn brand_leading(cx: &Cx<State>, fallback: f32) -> f32 {
    brand_leading_for(cx.titlebar_inset(), fallback)
}

fn brand_leading_for(inset: f32, fallback: f32) -> f32 {
    if inset > 0.0 {
        inset.max(MACOS_BRAND_CLEARANCE) + BRAND_GAP
    } else {
        fallback
    }
}

/// Calm fallback shown while Rune holds a caught render, poll or handler panic. The window stays
/// open; Reload resets transient UI, re-reads the SQLite cache and clears the recovery latch.
/// Nothing here fetches, starts a worker, or reads a credential.
pub fn panic_fallback(s: &State, report: &rune::PanicReport, cx: &mut Cx<State>) -> El {
    let k = theme_kit(s, cx);
    // Bound the diagnostic so a panicking virtual row with a huge context cannot make the
    // fallback itself expensive to lay out.
    let details: String = report.details().chars().take(400).collect();
    el().key("panic-fallback")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .center()
        .padding(24.0)
        .child(
            col()
                .w(560.0)
                .gap(12.0)
                .padding(24.0)
                .radius(k.radius.lg)
                .fill(k.c.bg_base)
                .border(1.0, k.c.border_base)
                .child(icon_tile(
                    40.0,
                    &icons::WARNING,
                    20.0,
                    k.c.warning.fg,
                    k.c.warning.fg.alpha(0.12),
                ))
                .child(text("This view needs a reload").font(ts(20.0, 600.0, 26.0)).color(k.c.text_base))
                .child(
                    text("DevBridge caught an error before it could close the window. Your cached pull requests, repositories and pipelines are safe.")
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .w_full()
                        .wrap(),
                )
                .child(selectable_text(
                    &k,
                    text(details.clone())
                        .font(k.ty.mono)
                        .color(k.c.text_faint)
                        .w_full()
                        .wrap_anywhere(),
                ))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            Button::new("Reload")
                                .variant(ButtonVariant::Submit)
                                .icon(&icons::REFRESH)
                                .on_press(|s: &mut State, tx: &mut Tx| {
                                    s.recover_after_panic();
                                    tx.recover_panic();
                                })
                                .build(&k)
                                .key("panic-reload"),
                        )
                        .child(
                            Button::new("Copy details")
                                .variant(ButtonVariant::Outline)
                                .on_press(move |s: &mut State, tx: &mut Tx| {
                                    s.copy_text(
                                        None,
                                        &details,
                                        Some("Error details copied".into()),
                                        tx,
                                    );
                                })
                                .build(&k)
                                .key("panic-copy-details"),
                        )
                        .child(el().grow(1.0)),
                ),
        )
}

/// Build the app's [`Kit`] for the current window: the OS Increase Contrast setting lifts muted,
/// faint and border ink, [`Kit::legible_text`] holds every text token to its WCAG floor, and the
/// text scale follows the OS (clamped to the app's supported 125%) or the Settings choice.
pub(crate) fn theme_kit(s: &State, cx: &Cx<State>) -> Kit {
    let mut k = Kit::neutral(s.is_dark(cx));
    if cx.system_increased_contrast() {
        k = k.increased_contrast();
    }
    k.legible_text().with_text_scale(s.resolved_text_scale(cx))
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = theme_kit(s, cx);
    cx.caption_color(k.c.text_muted);
    let shell_rect = cx.layout("shell");
    let compact = shell_rect.is_some_and(|rect| rect[2] < 1180.0);
    let viewport_height = shell_rect.map_or(860.0, |rect| rect[3]);
    let mut overlays = Vec::new();
    let mut layers = Vec::new();
    let mut popover_layers = Vec::new();

    let base = if s.screen == Screen::Setup {
        setup::view(s, cx, &k)
    } else {
        shell(s, cx, &k, compact, viewport_height, &mut layers)
    };

    overlays::collect(s, &k, &mut overlays, &mut popover_layers);

    let mut root = el()
        .key("shell")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(base);
    for layer in layers {
        root = root.child(layer);
    }
    for overlay in overlays {
        root = root.child(overlay);
    }
    // Combobox popovers belong above the modal that owns their trigger.
    for layer in popover_layers {
        root = root.child(layer);
    }
    // A fresh key per focus request remounts this zero-size marker, whose on_mount hands focus to
    // the group recorded by the navigation action. Layout callbacks only run when the root's box
    // changes, so they cannot carry every in-place context change (a different PR, a loaded run).
    let root = root.child(
        el().key(format!("focus-sweep-{}", s.focus_epoch()))
            .size(0.0, 0.0)
            .on_mount(move |s: &mut State, tx: &mut Tx| {
                if pr_nav_blocked(s) {
                    s.clear_pending_focus();
                } else {
                    focus::apply(s, tx, compact);
                }
            }),
    );
    // j/k/v are alternate PR navigation and diff shortcuts. They run before focus-group arrows
    // and typing, but Rune keeps keys typed into a text field with the field. The window handler
    // below still covers the no-focus case; this path keeps the shortcuts alive while a list row
    // or action button owns focus.
    let root = root.on_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
        if pr_nav_blocked(s) || s.diff_view_open() || ev.mods != rune::Mods::default() {
            return false;
        }
        let focused = tx.focused().map(str::to_owned);
        // Sidebar rows own Enter, Space and type-to-filter; j/k/a/m must never fire from the
        // navigation column just because a repository row has focus.
        if let Some(key) = focused.as_deref() {
            let sidebar_row = key.starts_with("sidebar-project-toggle-")
                || key.starts_with("repo-nav-")
                || key.starts_with("sidebar-favourite-");
            if sidebar_row {
                // A printable key starts the repository filter instead of triggering a global
                // shortcut. This path is deliberate: text keys do not reliably reach the window
                // handler while a focusable tree row owns focus.
                if let rune::Key::Text(text) = &ev.key {
                    if text == "/" {
                        tx.focus("sidebar-repo-filter", false);
                        return true;
                    }
                    if !text.is_empty() {
                        s.sidebar_filter = rune::TextEdit::new(text.clone());
                        s.sidebar_pinned_only = false;
                        tx.focus("sidebar-repo-filter", false);
                        return true;
                    }
                }
                return false;
            }
            if key.starts_with("sidebar-") || key.starts_with("rail-") || key.starts_with("nav-") {
                return false;
            }
        }
        match &ev.key {
            rune::Key::Text(text) if text.eq_ignore_ascii_case("k") => prs::pr_prev(s),
            rune::Key::Text(text) if text.eq_ignore_ascii_case("j") => prs::pr_next(s),
            rune::Key::Text(text) if text.eq_ignore_ascii_case("a") => {
                prs::approve_focused_pr(s, focused.as_deref())
            }
            rune::Key::Text(text) if text.eq_ignore_ascii_case("m") => {
                prs::open_focused_row_menu(s, focused.as_deref(), tx)
            }
            rune::Key::Enter => prs::open_focused_pr(s, focused.as_deref()),
            rune::Key::Text(text) if text.eq_ignore_ascii_case("v") => s.open_selected_diff(),
            _ => false,
        }
    });
    // A focused text field normally consumes keys before the window handler. Capture the
    // palette and link chords on the root so ⌘K / ⌘L (Ctrl elsewhere) also work while the page
    // filter or a form field has focus; an active modal blocks this preview, as it should. PR
    // navigation also captures Alt+Up/Down here so it still works from the page filter, while
    // plain j/k stay ordinary typing.
    let root = root.on_key_preview(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
        // An open find bar owns Escape before the diff workspace's own Escape handling, so the
        // first press only closes find and never the diff.
        if !pr_nav_blocked(s) && ev.key == rune::Key::Escape && find::close_open(s, tx) {
            return true;
        }
        // Pipelines popovers are modal to the keyboard, but Escape closes the closest one even
        // while a focused menu item or the search field owns the key.
        if s.screen == Screen::Pipelines && ev.key == rune::Key::Escape {
            if s.pipeline_filters_open {
                s.close_pipeline_filters();
                return true;
            }
            if s.pipeline_tree_menu {
                s.close_pipeline_tree_menu();
                return true;
            }
            if s.pipeline_run_menu.is_some() {
                s.close_pipeline_run_menu();
                return true;
            }
        }
        // The saved-views popover is inline, not a modal overlay. Escape closes it even while its
        // name field owns focus; the list shortcuts stay available otherwise.
        if !pr_nav_blocked(s) && s.pr_presets_open && ev.key == rune::Key::Escape {
            s.close_pr_presets();
            tx.blur();
            return true;
        }
        // A thread header's `⋯` or a comment's own `⋯` is inline too. Escape dismisses it before
        // the diff workspace handles the key, so the first press never leaves the viewer.
        if !pr_nav_blocked(s) && ev.key == rune::Key::Escape && s.close_comment_menus() {
            tx.instant();
            return true;
        }
        // A zoomed repository image fits before the Files workspace, its pickers or the
        // repository itself own Escape. At fit the key falls through unchanged.
        if !pr_nav_blocked(s)
            && ev.key == rune::Key::Escape
            && s.screen == Screen::Repositories
            && s.repo_mode == RepoMode::Files
            && s.repo_files_view == RepoFilesView::Browse
            && s.repo_image_preview_selected()
            && s.fit_repo_image_viewer(tx)
        {
            return true;
        }
        // A zoomed PR image comparison fits before the diff workspace closes. The focused element
        // path (this preview) and the window fallback both keep this order.
        if s.diff_view_open()
            && !pr_nav_blocked(s)
            && ev.key == rune::Key::Escape
            && diff_image_selected(s)
            && !s.diff_image_interaction_active()
            && s.fit_diff_image_viewer()
        {
            return true;
        }
        // The diff workspace is not modal: global chords still work. File navigation owns
        // Alt+Up/Down even while the topbar filter or a comment field has focus, and Escape
        // must reach the workspace because the focused field would otherwise consume it.
        if s.diff_view_open()
            && !pr_nav_blocked(s)
            && ev.key == rune::Key::Escape
            && !s.diff_image_interaction_active()
            && leave_diff_on_escape(s, tx)
        {
            return true;
        }
        if s.conflicts_view_open() && !pr_nav_blocked(s) && ev.key == rune::Key::Escape {
            s.show_pr_overview_tab();
            return true;
        }
        if s.diff_view_open() && !pr_nav_blocked(s) {
            if DIFF_PREV_CHANGE.matches_tx(ev, tx) {
                s.step_diff_change(-1);
                return true;
            }
            if DIFF_NEXT_CHANGE.matches_tx(ev, tx) {
                s.step_diff_change(1);
                return true;
            }
            if ev.mods.alt && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.shift {
                match ev.key {
                    rune::Key::Up => {
                        s.select_adjacent_diff_file(-1);
                        return true;
                    }
                    rune::Key::Down => {
                        s.select_adjacent_diff_file(1);
                        return true;
                    }
                    _ => {}
                }
            }
        }
        if ev.key == rune::Key::Escape
            && !pr_nav_blocked(s)
            && s.screen == Screen::Repositories
            && s.repo_mode == RepoMode::Files
            && s.repo_files_view != RepoFilesView::Browse
            && let Some(repo) = s.selected_repo_ref().cloned()
        {
            // History/Refs dismiss their transient picker or filter first, then return to
            // Browse. The sub-view switch keeps the current ref and its data.
            match s.repo_files_view {
                RepoFilesView::History => s.escape_repo_history(&repo),
                RepoFilesView::Refs => s.escape_repo_refs(&repo),
                RepoFilesView::Browse => {}
            }
            tx.blur();
            return true;
        }
        if ev.key == rune::Key::Escape
            && !pr_nav_blocked(s)
            && s.screen == Screen::Repositories
            && s.repo_mode == RepoMode::Files
            && s.repo_files_view == RepoFilesView::Browse
            && let Some(repo) = s.selected_repo_ref().cloned()
            && s.close_repo_explorer_picker(&repo)
        {
            tx.blur();
            return true;
        }
        if ev.key == rune::Key::Escape
            && !pr_nav_blocked(s)
            && s.screen == Screen::Repositories
            && s.repo_mode == RepoMode::Files
            && s.repo_files_view == RepoFilesView::Browse
            && let Some(repo) = s.selected_repo_ref().cloned()
            && s.clear_repo_code_search(&repo)
        {
            // Clearing the query keeps the field focused so the next search is one keystroke
            // away; leaving Code mode drops focus because the field is gone.
            let still_code = s
                .repo_code_search(&repo)
                .is_some_and(|state| state.mode == crate::explorer::RepoCodeSearchMode::Code);
            if !still_code {
                tx.blur();
            }
            return true;
        }
        if ev.key == rune::Key::Escape
            && !pr_nav_blocked(s)
            && s.screen == Screen::Repositories
            && s.repo_mode == RepoMode::Files
            && s.repo_files_view == RepoFilesView::Browse
            && let Some(repo) = s.selected_repo_ref().cloned()
            && s.repo_explorer(&repo)
                .is_some_and(|explorer| !explorer.search.text.is_empty())
        {
            s.clear_repo_explorer_search(&repo);
            tx.blur();
            return true;
        }
        // The sidebar filter consumes Escape as text input; clear it first and blur only once it
        // is already empty, matching the page filter and run-log search.
        if ev.key == rune::Key::Escape
            && !pr_nav_blocked(s)
            && tx.focused() == Some("sidebar-repo-filter")
        {
            if !s.sidebar_filter.text.is_empty() {
                s.sidebar_filter = rune::TextEdit::default();
            } else if s.sidebar_rail_repos {
                s.close_rail_repos();
            } else {
                tx.blur();
            }
            return true;
        }
        // The run-log search field would otherwise consume Escape. Clear the query first, and
        // once it is empty let Escape leave the run even while the field still has focus.
        if ev.key == rune::Key::Escape
            && !pr_nav_blocked(s)
            && s.screen == Screen::Pipelines
            && s.run_view.is_some()
        {
            if s.clear_run_log_query() {
                tx.blur();
                return true;
            }
            if tx.focused() == Some("run-log-search") {
                s.close_run();
                tx.blur();
                return true;
            }
        }
        if !pr_nav_blocked(s) && NAV_BACK.matches_tx(ev, tx) {
            s.go_back();
            return true;
        }
        if !pr_nav_blocked(s) && NAV_FORWARD.matches_tx(ev, tx) {
            s.go_forward();
            return true;
        }
        if !pr_nav_blocked(s)
            && s.screen == Screen::Repositories
            && s.selected_repo.is_some()
            && s.selected_pr.is_none()
        {
            // ⌘⇧F/K/B open the Files sub-views; ⌘⇧O/P switch the topbar mode. The sub-view keys
            // never change the topbar mode on their own, so the sheet can name all three.
            for (chord, view) in [
                (&REPO_FILES, RepoFilesView::Browse),
                (&REPO_COMMITS, RepoFilesView::History),
                (&REPO_BRANCHES, RepoFilesView::Refs),
            ] {
                if chord.matches_tx(ev, tx) {
                    s.set_repo_files_view(view);
                    return true;
                }
            }
            if REPO_PULL_REQUESTS.matches_tx(ev, tx) {
                s.set_repo_mode(RepoMode::PullRequests);
                return true;
            }
        }
        if !pr_nav_blocked(s) && ADO_LINK.matches_tx(ev, tx) {
            s.open_link_form();
            tx.focus("ado-link-input", false);
            true
        } else if PALETTE.matches_tx(ev, tx) {
            s.open_palette();
            tx.focus("palette-input", false);
            true
        } else if !pr_nav_blocked(s) && SEARCH.matches_tx(ev, tx) && find::target(s).is_some() {
            let target = find::target(s).expect("find target checked above");
            find::open(s, target, tx);
            true
        } else if !pr_nav_blocked(s) && topbar_search_available(s) && SEARCH.matches_tx(ev, tx) {
            tx.focus("search", false);
            true
        } else if !pr_nav_blocked(s) && !s.diff_view_open() && PR_PREV.matches_tx(ev, tx) {
            prs::pr_prev(s)
        } else if !pr_nav_blocked(s) && !s.diff_view_open() && PR_NEXT.matches_tx(ev, tx) {
            prs::pr_next(s)
        } else {
            false
        }
    });
    root.on_button(|s: &mut State, button: rune::PointerButton, _: &mut Tx| {
        if pr_nav_blocked(s) {
            return false;
        }
        match button {
            rune::PointerButton::Back if s.can_go_back() => {
                s.go_back();
                true
            }
            rune::PointerButton::Forward if s.can_go_forward() => {
                s.go_forward();
                true
            }
            _ => false,
        }
    })
}

fn shell(
    s: &State,
    cx: &mut Cx<State>,
    k: &Kit,
    compact: bool,
    viewport_height: f32,
    layers: &mut Vec<El>,
) -> El {
    let mut shell = row().w_full().h_full().fill(k.c.page);
    if s.sidebar_collapsed {
        // A compact rail keeps the primary destinations one click away while freeing the width
        // the full sidebar would occupy.
        shell = shell.child(sidebar::rail(s, k));
    } else {
        shell = shell
            .child(sidebar::view(s, cx, k))
            .child(sidebar::splitter(k));
    }
    shell.child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .child(topbar(s, cx, k, compact))
            .child(content(s, k, compact, viewport_height, layers)),
    )
}

fn content(s: &State, k: &Kit, compact: bool, viewport_height: f32, layers: &mut Vec<El>) -> El {
    // The diff workspace owns the full content height: its tree, code viewport and comments
    // scroll independently, so it must not sit inside the page scroller as well.
    if s.diff_view_open() && matches!(s.screen, Screen::PullRequests | Screen::Repositories) {
        return col()
            .key("screen-diff")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(24.0)
            .child(if s.screen == Screen::Repositories {
                repos::diff_workspace(s, k, compact, layers)
            } else {
                prs::diff_shell(s, k, compact, layers)
            });
    }
    if s.conflicts_view_open() && matches!(s.screen, Screen::PullRequests | Screen::Repositories) {
        return col()
            .key("screen-conflicts")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(24.0)
            .child(if s.screen == Screen::Repositories {
                repos::conflicts_workspace(s, k, compact)
            } else {
                prs::conflicts_shell(s, k, compact)
            });
    }
    // Pipelines overview and wide run detail own the full content height: their panes scroll
    // internally rather than sitting inside a page scroller. Compact run detail keeps the page
    // scroller so its Timeline/Log panel retains a comfortable height below the metadata.
    if s.screen == Screen::Pipelines && (s.run_view.is_none() || !compact) {
        return col()
            .key("screen-pipelines-shell")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(24.0)
            .child(pipelines::view(s, k, compact));
    }
    let body = match s.screen {
        Screen::Dashboard => dashboard::view(s, k, compact),
        Screen::Repositories => repos::view(s, k, compact, viewport_height, layers),
        Screen::PullRequests => prs::view(s, k, compact, layers),
        Screen::Pipelines => pipelines::view(s, k, compact),
        Screen::Releases => releases::view(s, k, compact),
        Screen::Setup => col(),
    };
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(body.w_full().padding(24.0))
        .scroll_bar(k)
}

/// The shell's single page-level header. Screens no longer repeat this block in their content;
/// they start with filters, tabs, actions or cards instead.
struct TopbarHeading {
    title: String,
    context: String,
}

fn topbar_heading(s: &State, compact: bool) -> TopbarHeading {
    match s.screen {
        Screen::Repositories => {
            if let Some(repo) = s.selected_repo_ref() {
                let mut context = format!("{} / {}", repo.org_name, repo.project);
                if let Some(pr) = s.selected_pr_ref() {
                    context.push_str(&format!(" · #{}", pr.id));
                }
                return TopbarHeading {
                    title: repo.name.clone(),
                    context,
                };
            }
            let projects = s.scoped_projects();
            let repos: usize = projects
                .iter()
                .filter_map(|project| s.snapshot(&project.org_url, &project.name))
                .map(|snapshot| snapshot.repos.len())
                .sum();
            let context = if projects.is_empty() {
                format!("no repositories yet · {}", s.scoped_label())
            } else {
                format!(
                    "{} repositor{} · {} project{} · {}",
                    repos,
                    if repos == 1 { "y" } else { "ies" },
                    projects.len(),
                    if projects.len() == 1 { "" } else { "s" },
                    s.scoped_label()
                )
            };
            TopbarHeading {
                title: "Repositories".into(),
                context,
            }
        }
        Screen::Pipelines => {
            if let Some(run) = s
                .run_view
                .as_ref()
                .and_then(|view| view.detail.as_ref())
                .map(|detail| &detail.run)
            {
                return TopbarHeading {
                    title: run.pipeline_name.clone(),
                    context: format!("{} / {} · #{}", run.org_name, run.project, run.build_number),
                };
            }
            if s.run_view.is_some() {
                return TopbarHeading {
                    title: "Run".into(),
                    context: "loading run detail".into(),
                };
            }
            let pipelines = s.all_pipelines();
            let projects: std::collections::HashSet<(&str, &str)> = pipelines
                .iter()
                .map(|pipeline| (pipeline.org_url.as_str(), pipeline.project.as_str()))
                .collect();
            let (running, failed) = pipeline_run_counts(s);
            TopbarHeading {
                title: "Pipelines".into(),
                context: format!(
                    "{} pipelines · {} project{} · {} running · {} failed",
                    pipelines.len(),
                    projects.len(),
                    if projects.len() == 1 { "" } else { "s" },
                    running,
                    failed
                ),
            }
        }
        Screen::PullRequests => {
            let (open, merged) = s.all_prs();
            let history_only = s.pr_inbox_history_rows_for_view();
            let me = s.env.user.as_ref();
            let projects: std::collections::HashSet<(&str, &str)> = open
                .iter()
                .chain(merged.iter())
                .chain(history_only.iter())
                .map(|pr| (pr.org_url.as_str(), pr.project.as_str()))
                .collect();
            let awaiting = open.iter().filter(|pr| pr.awaiting_my_review(me)).count();
            let selected = s.selected_pr_ref().map(|pr| {
                format!(
                    "#{} · {} · {} / {} · ",
                    pr.id, pr.repo, pr.org_name, pr.project
                )
            });
            TopbarHeading {
                title: "Pull requests".into(),
                context: format!(
                    "{}{} pull requests · {} project{} · {} awaiting review",
                    selected.unwrap_or_default(),
                    open.len() + merged.len() + history_only.len(),
                    projects.len(),
                    if projects.len() == 1 { "" } else { "s" },
                    awaiting
                ),
            }
        }
        Screen::Releases => {
            if let Some(version) = &s.selected_release {
                return TopbarHeading {
                    title: "Platform releases".into(),
                    context: format!("v{version} · ReleaseTracker evidence"),
                };
            }
            let releases = &s.releases.releases;
            let context = if releases.is_empty() {
                "release evidence from ReleaseTracker".to_string()
            } else {
                let stable = releases
                    .iter()
                    .filter(|release| release.is_stable())
                    .count();
                let candidates = releases.len() - stable;
                let warnings = releases
                    .iter()
                    .filter(|release| {
                        release
                            .warning
                            .as_deref()
                            .is_some_and(|warning| !releases::is_rc_warning(warning))
                    })
                    .count();
                if compact {
                    format!(
                        "{} releases · {stable} stable · {candidates} candidate · {warnings} warnings",
                        releases.len()
                    )
                } else {
                    let changed: usize = releases
                        .iter()
                        .map(|release| release.changed_services())
                        .sum();
                    format!(
                        "{} releases · {stable} stable · {candidates} candidate · {changed} changed service entries · {warnings} warnings",
                        releases.len()
                    )
                }
            };
            TopbarHeading {
                title: "Platform releases".into(),
                context,
            }
        }
        Screen::Dashboard => {
            let projects = s.sidebar_projects();
            let context = if projects.is_empty() {
                "no projects monitored".into()
            } else {
                "Active releases · favourites · my pull requests".into()
            };
            TopbarHeading {
                title: "Dashboard".into(),
                context,
            }
        }
        Screen::Setup => TopbarHeading {
            title: s.screen.title().into(),
            context: s.scoped_label().to_string(),
        },
    }
}

fn pipeline_run_counts(s: &State) -> (usize, usize) {
    let mut running = 0;
    let mut failed = 0;
    for run in s
        .all_snapshots()
        .into_iter()
        .flat_map(|snapshot| snapshot.runs.iter())
    {
        if !s.repo_allowed(&run.org_url, &run.project, &run.repo) {
            continue;
        }
        running += usize::from(run.running());
        failed += usize::from(run.failed());
    }
    (running, failed)
}

fn topbar(s: &State, cx: &rune::Cx<State>, k: &Kit, compact: bool) -> El {
    let trailing_inset = cx.chrome_insets().trailing;
    let sync_text = sync_label(s);
    // The topbar is the only page-level header: its title names the page or persistent detail
    // context, while the breadcrumb carries the section and compact summary counts.
    let heading = topbar_heading(s, compact);
    let refresh_disabled = if s.screen == Screen::Releases {
        s.releases.loading
    } else {
        s.sync.in_flight > 0 || !s.ready()
    };
    let repo = (s.screen == Screen::Repositories)
        .then(|| s.selected_repo_ref().cloned())
        .flatten();
    let repository_view = repo.is_some();
    let centered_mode_switch = repo.is_some() && s.selected_pr.is_none();

    let mut rights = row().gap(6.0).center_y();
    if s.sync.in_flight > 0 {
        rights = rights.child(Spinner::new().size(12.0).color(k.c.icon_accent).build(k));
    }
    if !repository_view {
        rights = rights.child(
            text(sync_text.clone())
                .font(k.ty.small)
                .color(if s.sync.error.is_some() {
                    k.c.danger.fg
                } else {
                    k.c.text_faint
                })
                .max_w(300.0)
                .truncate()
                .help(sync_text),
        );
    }
    if !repository_view {
        rights = rights.child(
            IconButton::new(&icons::REFRESH)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(refresh_disabled)
                .help(if s.diff_view_open() {
                    "Reload comments and the selected file (⌘R)"
                } else {
                    "Refresh data (⌘R)"
                })
                .on_press(|s: &mut State| s.refresh_current())
                .build(k)
                .key("topbar-refresh"),
        );
    }

    let search_width = if compact { 210.0 } else { 250.0 };
    let search = topbar_search(s, k, search_width);
    let crumb = screen_crumb(s.screen);

    let history = row()
        .gap(2.0)
        .center_y()
        .child(
            IconButton::new(&icons::BACK)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(!s.can_go_back())
                .help("Back")
                .on_press(|s: &mut State| s.go_back())
                .build(k)
                .key("nav-back"),
        )
        .child(
            IconButton::new(&icons::FORWARD)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(!s.can_go_forward())
                .help("Forward")
                .on_press(|s: &mut State| s.go_forward())
                .build(k)
                .key("nav-forward"),
        );

    // While a pull request is open the topbar keeps only navigation history and repository
    // context. Queue visibility and back-to-queue live on the PR workspace's left edge instead.

    // The breadcrumb names the open pull request, so it joins the copyable detail text. Keep the
    // diff workspace out of it: the source/code panes already own Cmd+A there, and a second
    // selectable group would make select-all without a prior click ambiguous.
    let copyable_pr_context = s.selected_pr_ref().is_some() && s.pr_tab.normalized() != PrTab::Diff;
    let copy_text = |el: El| {
        if copyable_pr_context {
            selectable_text(k, el)
        } else {
            el
        }
    };
    let mut title_block = col().gap(0.0).grow(1.0).min_w(0.0);
    if copyable_pr_context {
        title_block = title_block.selection_group(true);
    }
    let title_block = title_block
        .child(
            row().w_full().gap(10.0).center_y().child(copy_text(
                text(heading.title)
                    .key("topbar-title")
                    .font(k.text(ts(15.0, 600.0, 20.0)))
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(copy_text(
                    text(crumb).font(k.ty.small).color(k.c.text_faint),
                ))
                .child(copy_text(text("·").font(k.ty.small).color(k.c.text_faint)))
                .child(copy_text(
                    text(heading.context.clone())
                        .key("topbar-context")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .help(heading.context),
                )),
        );

    let mut repository_actions = row().gap(6.0).center_y();
    if repo.is_some() {
        repository_actions = repository_actions
            .child(
                Button::new("New PR")
                    .variant(ButtonVariant::Submit)
                    .icon(&icons::PLUS)
                    .control_size(ControlSize::Small)
                    .help("Create a pull request in this repository")
                    .on_press(|s: &mut State, tx: &mut Tx| {
                        if s.open_pr_create_form() {
                            tx.focus("pr-create-title", false);
                        }
                    })
                    .build(k)
                    .key("repo-new-pr"),
            )
            .child(
                IconButton::new(&icons::MORE)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help("Repository actions: favourite, Azure DevOps and refresh")
                    .on_press(|s: &mut State| s.toggle_repo_actions_menu())
                    .build(k)
                    .key("repo-actions-menu-toggle"),
            );
    }

    let bar = row()
        .key("topbar")
        .w_full()
        .h(TITLEBAR_HEIGHT)
        .pl(24.0)
        // Leave the Windows caption buttons their trailing band; zero on other platforms.
        .pr(24.0 + trailing_inset)
        .gap(10.0)
        .center_y()
        .window_drag()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted);
    if centered_mode_switch {
        // Equal-width side columns keep the switch exactly centred while the title block and the
        // search/actions keep their usable space. Both sides shrink rather than overlap the switch.
        let left = row()
            .w(0.0)
            .grow(1.0)
            .min_w(0.0)
            .gap(10.0)
            .center_y()
            .child(history)
            .child(title_block);
        let mut right = row()
            .w(0.0)
            .grow(1.0)
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(el().grow(1.0));
        if topbar_search_available(s) {
            right = right.child(
                el().w(0.0)
                    .grow(10.0)
                    .min_w(110.0)
                    .max_w(search_width)
                    .child(search),
            );
        }
        let right = right.child(rights).child(repository_actions);
        bar.child(left)
            .child(repo_mode_switch(s, k, compact))
            .child(right)
    } else {
        let mut bar = bar.child(history).child(title_block);
        if topbar_search_available(s) {
            bar = bar.child(el().w(search_width).child(search));
        }
        bar.child(rights).child(repository_actions)
    }
}

fn repo_mode_icon(mode: RepoMode) -> &'static rune::Icon {
    match mode {
        RepoMode::Files => &icons::FOLDER,
        RepoMode::PullRequests => &icons::PULL_REQUEST,
    }
}

/// The compact segmented Files / Pull requests switch. At the minimum window size it collapses
/// to icon-only segments so the repository name and actions keep their room.
fn repo_mode_switch(s: &State, k: &Kit, compact: bool) -> El {
    let mut group = segmented_compact(k).key("repo-mode-switch");
    for mode in RepoMode::ALL {
        let selected = s.repo_mode == mode;
        let mut segment = row()
            .h(24.0)
            .px(if compact { 6.0 } else { 9.0 })
            .gap(5.0)
            .center()
            .radius(k.radius.sm + 2.0)
            .fill(if selected {
                k.c.bg_base
            } else {
                Color::TRANSPARENT
            })
            .border(
                1.0,
                if selected {
                    k.c.border_base
                } else {
                    Color::TRANSPARENT
                },
            )
            .child(icon(repo_mode_icon(mode), 13.0).color(if selected {
                k.c.icon_accent
            } else {
                k.c.icon_faint
            }));
        if !compact {
            segment = segment.child(text(mode.label()).font(k.ty.small_medium).color(
                if selected {
                    k.c.text_base
                } else {
                    k.c.text_muted
                },
            ));
        }
        group = group.child(
            k.interactive(segment)
                .key(mode.key())
                .label(mode.label())
                .help(format!(
                    "{} ({})",
                    mode.help(),
                    shortcut_label(mode.shortcut())
                ))
                .on_press(move |s: &mut State| s.set_repo_mode(mode))
                .focusable(true)
                .focus_fill(k.c.hover)
                .no_focus_ring(),
        );
    }
    group
}

/// Whether the topbar currently renders a search field. The repository Files browser and the
/// diff workspace own their own file/tree filters and in-file find, so they hide the shared
/// field, as do an open pull request, an open pipeline run (its own log search) and Settings.
fn topbar_search_available(s: &State) -> bool {
    if s.screen == Screen::Setup || s.settings_open || s.diff_view.is_some() {
        return false;
    }
    if s.selected_pr.is_some() {
        return false;
    }
    if s.screen == Screen::Repositories
        && (s.selected_repo.is_none() || s.repo_mode == RepoMode::Files)
    {
        return false;
    }
    if s.screen == Screen::Pipelines && s.run_view.is_some() {
        return false;
    }
    true
}

/// The shared page filter. While a diff is open neither this field nor the shared `search`
/// binding is mounted: the diff browser owns `diff-file-search` / `diff-source-search`, so one
/// `TextEdit` always has exactly one editable input.
fn topbar_search(s: &State, k: &Kit, width: f32) -> El {
    if s.diff_view.is_some() {
        return el();
    }
    let pull_requests = s.screen == Screen::PullRequests;
    let placeholder = if pull_requests {
        if width < 240.0 {
            "Filter loaded PRs…"
        } else {
            "Filter loaded PRs · #number, author…"
        }
    } else if width < 240.0 {
        "Filter…"
    } else {
        "Filter this page…"
    };
    let help = if pull_requests {
        format!(
            "Filters the pull requests already loaded on this page by title, author, repository, project, source branch, target branch or a PR number like #123 · {} focuses this field · {} opens the command palette",
            shortcut_label("mod+f"),
            shortcut_label("mod+k")
        )
    } else {
        format!(
            "Filter this page · {} focuses this field · {} opens the command palette",
            shortcut_label("mod+f"),
            shortcut_label("mod+k")
        )
    };
    search_frame(
        k,
        width,
        help,
        rune::text_input(&s.search, k.ty.ui)
            .key("search")
            .label("Filter this page")
            .single_line()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .color(k.c.text_base)
            .placeholder(placeholder, k.c.text_faint)
            .on_focus_change(|s: &mut State, focused, _: &mut rune::Tx| {
                if focused {
                    s.disarm_pr_inbox_auto_load();
                }
            })
            .on_edit(|s: &mut State| {
                s.disarm_pr_inbox_auto_load();
                &mut s.search
            }),
    )
}

fn search_frame(k: &Kit, width: f32, help: String, field: El) -> El {
    row()
        .w_full()
        .max_w(width)
        .h(30.0)
        .px(9.0)
        .gap(6.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_base)
        .cursor(Cursor::Text)
        .help(help)
        .on_press(|_: &mut State, tx: &mut Tx| tx.focus("search", false))
        .child(icon(&icons::SEARCH, 14.0).color(k.c.icon_faint))
        .child(field)
}
fn activate_sidebar_row(s: &mut State, key: &str) -> bool {
    if let Some(id) = key.strip_prefix("sidebar-project-toggle-") {
        if s.sidebar_filter_active() {
            return false;
        }
        let Some(project_key) = s.sidebar_project_for_id(id).map(|project| project.key()) else {
            return false;
        };
        s.toggle_sidebar_project(&project_key);
        return true;
    }
    if let Some(id) = key.strip_prefix("repo-nav-") {
        let Some(repo) = s.sidebar_repo_for_id(id).cloned() else {
            return false;
        };
        s.open_sidebar_repo(&repo);
        return true;
    }
    if let Some(favorite_key) = key.strip_prefix("sidebar-favourite-") {
        let Some(favorite) = s.sidebar_favourite_for_key(favorite_key).cloned() else {
            return false;
        };
        open_favorite(s, &favorite);
        return true;
    }
    false
}

pub(crate) fn open_favorite(s: &mut State, fav: &Favorite) {
    if fav.kind == "pipeline" {
        s.set_screen(Screen::Pipelines);
        s.select_project(fav.org_url.clone(), fav.project.clone());
        if let Ok(id) = fav.item_id.parse::<i64>()
            && let Some(pipeline) = s
                .snapshot(&fav.org_url, &fav.project)
                .and_then(|snap| snap.pipelines.iter().find(|p| p.id == id))
                .cloned()
        {
            s.select_pipeline_from_favourite(&pipeline);
        } else {
            // A stale favourite has no row to land on, but it must still hand focus out of the
            // sidebar. The overview focuses its first row, or its filter when there are none.
            s.request_focus(FocusTarget::PipelineList);
        }
    } else {
        s.set_screen(Screen::Repositories);
        s.select_project(fav.org_url.clone(), fav.project.clone());
        s.selected_repo = Some(format!("{}|{}|{}", fav.org_url, fav.project, fav.item_id));
        s.touch_recent("repo", &fav.org_url, &fav.project, &fav.item_id, &fav.name);
    }
}

/// One titled section of the shortcut sheet.
pub struct ShortcutGroup {
    pub title: &'static str,
    pub shortcuts: &'static [(&'static str, &'static str)],
}

/// The keyboard shortcuts advertised in the shortcuts sheet, grouped in the order the modal
/// presents them.
pub static SHORTCUT_GROUPS: &[ShortcutGroup] = &[
    ShortcutGroup {
        title: "Navigate",
        shortcuts: &[
            ("mod+1", "Dashboard"),
            ("mod+2", "Pull requests"),
            ("mod+3", "Pipelines"),
            ("mod+4", "Platform releases"),
            ("mod+shift+f", "Repository files (Browse)"),
            ("mod+shift+k", "Repository file history"),
            ("mod+shift+b", "Repository branches and tags (Refs)"),
            ("mod+shift+p", "Repository pull requests"),
            ("mod+[", "Back"),
            ("mod+]", "Forward"),
            ("mod+k", "Command palette"),
            ("mod+l", "Open Azure DevOps link"),
            ("mod+,", "Settings"),
        ],
    },
    ShortcutGroup {
        title: "Search & general",
        shortcuts: &[
            (
                "mod+f",
                "Find in the open file, or focus the page search when no file viewer is showing",
            ),
            ("/", "Focus the sidebar repository filter"),
            ("mod+r", "Refresh"),
            ("mod+b", "Collapse or expand the sidebar"),
            ("mod+shift+l", "Cycle theme"),
            ("mod+shift+n", "Add organization"),
            ("mod+shift+/", "Keyboard shortcuts"),
            (
                "escape",
                "Close file find, fit a zoomed image, leave pipeline detail, close the diff file drawer, or clear search",
            ),
        ],
    },
    ShortcutGroup {
        title: "Pull requests & lists",
        shortcuts: &[
            (
                "alt+up",
                "Previous pull request, diff file, or reorder the focused sidebar row up",
            ),
            (
                "alt+down",
                "Next pull request, diff file, or reorder the focused sidebar row down",
            ),
            ("up", "Previous repository file, pipeline, or sidebar row"),
            ("down", "Next repository file, pipeline, or sidebar row"),
            (
                "left",
                "Collapse the selected repository folder or pipeline section, or leave a sidebar repository for its project",
            ),
            (
                "right",
                "Expand or open the selected repository folder or pipeline section, or reveal a sidebar project's repositories",
            ),
            (
                "Enter",
                "Open the focused pull request, repository file/folder, or sidebar row (no field)",
            ),
            ("k", "Previous pull request (no field)"),
            ("j", "Next pull request (no field)"),
            ("a", "Approve the focused pull request (no field)"),
            ("m", "More actions for the focused pull request (no field)"),
            (
                "v",
                "View selected pull request changes, or mark the selected changed file viewed in the diff viewer (no field)",
            ),
            (
                "alt+shift+up",
                "Previous diff change in this file, or previous file at its first change",
            ),
            (
                "alt+shift+down",
                "Next diff change in this file, or next file at its last change",
            ),
            ("n", "Next unreviewed diff file (no field)"),
        ],
    },
    ShortcutGroup {
        title: "Image comparison",
        shortcuts: &[
            ("1", "PR image comparison: side by side"),
            ("2", "PR image comparison: side by side"),
            ("3", "PR image comparison: split wipe"),
            ("=", "PR image comparison: zoom in"),
            ("-", "PR image comparison: zoom out"),
            ("0", "PR image comparison: fit"),
        ],
    },
];

/// A flat view over [`SHORTCUT_GROUPS`] for validation and shortcut lookups in tests.
#[cfg(test)]
pub static SHORTCUTS: LazyLock<Vec<(&'static str, &'static str)>> = LazyLock::new(|| {
    SHORTCUT_GROUPS
        .iter()
        .flat_map(|group| group.shortcuts.iter().copied())
        .collect()
});

static PALETTE: LazyLock<Chord> = LazyLock::new(|| Chord::parse("mod+k").expect("valid chord"));
static SEARCH: LazyLock<Chord> = LazyLock::new(|| Chord::parse("mod+f").expect("valid chord"));
static SIDEBAR_FILTER: LazyLock<Chord> = LazyLock::new(|| Chord::parse("/").expect("valid chord"));
static ADO_LINK: LazyLock<Chord> = LazyLock::new(|| Chord::parse("mod+l").expect("valid chord"));
static SIDEBAR_TOGGLE: LazyLock<Chord> =
    LazyLock::new(|| Chord::parse("mod+b").expect("valid chord"));
static NAV_BACK: LazyLock<Chord> = LazyLock::new(|| Chord::parse("mod+[").expect("valid chord"));
static NAV_FORWARD: LazyLock<Chord> = LazyLock::new(|| Chord::parse("mod+]").expect("valid chord"));
static REPO_FILES: LazyLock<Chord> =
    LazyLock::new(|| Chord::parse("mod+shift+f").expect("valid chord"));
static REPO_COMMITS: LazyLock<Chord> =
    LazyLock::new(|| Chord::parse("mod+shift+k").expect("valid chord"));
static REPO_BRANCHES: LazyLock<Chord> =
    LazyLock::new(|| Chord::parse("mod+shift+b").expect("valid chord"));
static REPO_PULL_REQUESTS: LazyLock<Chord> =
    LazyLock::new(|| Chord::parse("mod+shift+p").expect("valid chord"));
static PR_PREV: LazyLock<Chord> = LazyLock::new(|| Chord::parse("alt+up").expect("valid chord"));
static PR_NEXT: LazyLock<Chord> = LazyLock::new(|| Chord::parse("alt+down").expect("valid chord"));
static DIFF_PREV_CHANGE: LazyLock<Chord> =
    LazyLock::new(|| Chord::parse("alt+shift+up").expect("valid chord"));
static DIFF_NEXT_CHANGE: LazyLock<Chord> =
    LazyLock::new(|| Chord::parse("alt+shift+down").expect("valid chord"));

/// Toggle the sidebar from a global chord. The chord needs the platform's command modifier, so
/// a plain `b` typed into a focused field is never consumed; when the call came from a field,
/// the window toggle remains the visible control and takes focus after the rail replaces it.
fn toggle_sidebar_from_shortcut(s: &mut State, tx: &mut Tx) {
    s.toggle_sidebar_collapsed();
    let target = if s.sidebar_collapsed {
        "sidebar-rail-expand"
    } else {
        "sidebar-header-toggle"
    };
    tx.focus_when_shown(target, true);
}

/// The project key behind a focused Pipelines project row. Count/toggle/filter suffixes are
/// separate controls and must not be mistaken for the row itself.
fn pipeline_project_key(key: &str) -> Option<String> {
    let rest = key
        .strip_prefix("pipeline-tree-project-")
        .or_else(|| key.strip_prefix("pipeline-project-"))?;
    if rest.starts_with("filter-")
        || rest.starts_with("count-")
        || rest.starts_with("toggle-")
        || rest.starts_with("active")
    {
        return None;
    }
    Some(rest.to_string())
}

/// The collapse key behind a focused folder row in either the tree or the middle list.
fn pipeline_folder_key(key: &str) -> Option<String> {
    for prefix in ["pipeline-tree-folder-", "pipeline-folder-"] {
        let Some(rest) = key.strip_prefix(prefix) else {
            continue;
        };
        if rest.starts_with("toggle-")
            || rest.starts_with("count-")
            || rest.starts_with("label-")
            || rest.starts_with("filter-")
        {
            return None;
        }
        return Some(rest.to_string());
    }
    None
}

/// Split a folder collapse key (`org|project|Path` or `global|Path`) into the project filter and
/// the canonical folder path. The empty path is the root group.
fn pipeline_folder_scope(collapse_key: &str) -> (Option<String>, String) {
    let Some((scope, path)) = collapse_key.rsplit_once('|') else {
        return (None, collapse_key.to_string());
    };
    let project = (scope != "global").then(|| scope.to_string());
    let path = if path == "root" {
        String::new()
    } else {
        path.to_string()
    };
    (project, path)
}

/// Whether a modal or transient overlay owns the keyboard, so PR navigation must not fire.
fn pr_nav_blocked(s: &State) -> bool {
    s.modal_overlay_open() || s.update.modal_open
}

/// Whether the selected diff file is a raster image, so image-specific keys can own Escape and
/// the zoom shortcuts before the diff workspace closes.
fn diff_image_selected(s: &State) -> bool {
    s.diff_view.as_ref().is_some_and(|view| {
        view.selected_change()
            .is_some_and(|change| crate::diff::is_image_path(&change.path))
    })
}

/// Escape inside the diff workspace: cancel a draft, clear the focused filter, close the compact
/// drawer, then leave for the pull-request detail. Returns whether it consumed the key.
fn leave_diff_on_escape(s: &mut State, _tx: &mut Tx) -> bool {
    if s.cancel_diff_comment() {
        return true;
    }
    if let Some(view) = s.diff_view.as_mut() {
        if view.list_mode == crate::state::DiffListMode::Source {
            if let Some(source) = view.source.as_mut()
                && !source.search.text.is_empty()
            {
                source.search = rune::TextEdit::default();
                return true;
            }
        } else if !view.filter.text.is_empty() {
            view.filter = rune::TextEdit::default();
            return true;
        }
    }
    if s.diff_view.as_ref().is_some_and(|view| view.files_open) {
        s.close_diff_files();
        return true;
    }
    s.close_diff_view();
    true
}

pub fn shortcut_label(chord: &str) -> String {
    Chord::parse(chord)
        .map(|c| c.label())
        .unwrap_or_else(|_| chord.to_string())
}

pub fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    static NAV: [LazyLock<Chord>; 4] = [
        LazyLock::new(|| Chord::parse("mod+1").expect("valid chord")),
        LazyLock::new(|| Chord::parse("mod+2").expect("valid chord")),
        LazyLock::new(|| Chord::parse("mod+3").expect("valid chord")),
        LazyLock::new(|| Chord::parse("mod+4").expect("valid chord")),
    ];
    static REFRESH: LazyLock<Chord> = LazyLock::new(|| Chord::parse("mod+r").expect("valid chord"));
    static THEME: LazyLock<Chord> =
        LazyLock::new(|| Chord::parse("mod+shift+l").expect("valid chord"));
    static ADD_ORG: LazyLock<Chord> =
        LazyLock::new(|| Chord::parse("mod+shift+n").expect("valid chord"));
    static HELP: LazyLock<Chord> =
        LazyLock::new(|| Chord::parse("mod+shift+/").expect("valid chord"));
    static SETTINGS: LazyLock<Chord> =
        LazyLock::new(|| Chord::parse("mod+,").expect("valid chord"));

    // The palette owns the keyboard while it is open: no navigation shortcut or search focus
    // leaks past it. The focused search field also previews these keys; this path covers the
    // case where focus was lost or a key bubbled through.
    if s.palette_open {
        match ev.key {
            rune::Key::Escape => s.close_palette(),
            rune::Key::Up => palette::move_selection(s, -1, tx),
            rune::Key::Down => palette::move_selection(s, 1, tx),
            rune::Key::Enter => palette::execute_selected(s, tx),
            _ if PALETTE.matches_tx(ev, tx) => s.close_palette(),
            _ => {}
        }
        return true;
    }

    // The update prompt owns the keyboard. Escape dismisses an available or failed update but
    // never a download in flight; installation itself quits immediately.
    if s.update.modal_open {
        if ev.key == rune::Key::Escape {
            s.dismiss_update();
        }
        return true;
    }

    // The one-time post-update release notes own the keyboard until dismissed. Escape and Enter
    // close them locally; nothing underneath runs and no work starts.
    if s.whats_new.open {
        if ev.key == rune::Key::Escape || ev.key == rune::Key::Enter {
            s.dismiss_whats_new();
        }
        return true;
    }

    // The one-time welcome owns the keyboard until it is saved or skipped. Escape is the same
    // explicit skip action as the button and the backdrop, so it never writes or fetches.
    if s.setup_welcome.open {
        if ev.key == rune::Key::Escape {
            s.skip_setup_welcome();
        }
        return true;
    }

    // The read-only onboarding tips own the keyboard until dismissed. Escape and Enter both
    // close them; nothing else runs underneath.
    if s.show_setup_tips {
        if ev.key == rune::Key::Escape || ev.key == rune::Key::Enter {
            s.dismiss_setup_tips();
        }
        return true;
    }

    // The link form owns the keyboard while open. Escape closes it (even during a fetch);
    // Return submits, with the text field's own on_submit as the primary path.
    if s.link_form.open {
        match ev.key {
            rune::Key::Escape => s.close_link_form(),
            rune::Key::Enter if !s.link_form.busy => {
                s.submit_link_form();
                s.flush_pending_external_url(tx);
            }
            _ => {}
        }
        return true;
    }

    if s.merge_form.is_some() {
        if ev.key == rune::Key::Escape {
            s.cancel_merge();
        }
        return true;
    }

    if s.confirm_reject.is_some() {
        if ev.key == rune::Key::Escape {
            s.cancel_reject();
            return true;
        }
        return false;
    }

    if s.repo_actions_menu {
        if ev.key == rune::Key::Escape {
            s.close_repo_actions_menu();
        }
        return true;
    }

    // The Files search-scope menu is a small modal popover: it owns Escape and swallows other
    // keys until it closes, like the repository overflow.
    if s.repo_search_scope_open {
        if ev.key == rune::Key::Escape {
            s.close_repo_search_scope();
        }
        return true;
    }

    // The diff toolbar's Review/View/Comments/file menus are modal popovers too. Their focused
    // rows consume Up/Down/Home/End/Enter before this window handler; everything else stops here
    // so screen shortcuts, refresh and find never fire behind an open menu.
    if s.diff_view.as_ref().is_some_and(DiffView::menu_open) {
        if ev.key == rune::Key::Escape {
            s.close_diff_menus();
        }
        return true;
    }

    if s.sidebar_menu.is_some() {
        if ev.key == rune::Key::Escape {
            s.close_sidebar_menu();
        }
        return true;
    }

    if s.workspace_menu {
        if ev.key == rune::Key::Escape {
            s.close_workspace_menu();
        }
        return true;
    }

    if s.sidebar_rail_repos {
        if ev.key == rune::Key::Escape {
            s.close_rail_repos();
        }
        return true;
    }

    if s.pr_presets_open && ev.key == rune::Key::Escape {
        s.close_pr_presets();
        return true;
    }

    if ev.key == rune::Key::Escape && !pr_nav_blocked(s) && s.close_comment_menus() {
        tx.instant();
        return true;
    }

    if s.pipeline_filters_open {
        if ev.key == rune::Key::Escape {
            s.close_pipeline_filters();
        }
        return true;
    }

    if s.pipeline_tree_menu {
        if ev.key == rune::Key::Escape {
            s.close_pipeline_tree_menu();
        }
        return true;
    }

    if s.pipeline_run_menu.is_some() {
        if ev.key == rune::Key::Escape {
            s.close_pipeline_run_menu();
        }
        return true;
    }

    if s.pr_copy_link_menu.is_some() {
        if ev.key == rune::Key::Escape {
            s.close_pr_copy_link_menu();
        }
        return true;
    }

    if s.pr_action_menu.is_some() {
        if ev.key == rune::Key::Escape {
            s.close_pr_action_menu();
            return true;
        }
        return false;
    }

    if s.pr_action.is_some() {
        if ev.key == rune::Key::Escape {
            s.cancel_pr_action();
            return true;
        }
        return false;
    }

    if s.pr_create.is_some() {
        if ev.key == rune::Key::Escape {
            s.close_pr_create_form();
            return true;
        }
        return false;
    }

    if s.jira_create.is_some() {
        if ev.key == rune::Key::Escape {
            s.close_jira_create_form();
            return true;
        }
        return false;
    }

    if s.pr_reviewers_form.is_some() {
        if ev.key == rune::Key::Escape {
            s.close_pr_reviewers();
            return true;
        }
        return false;
    }

    // Find owns Escape before any screen or diff Escape handling. Closing it never leaves the
    // viewer, matching the bar's close button.
    if ev.key == rune::Key::Escape && !pr_nav_blocked(s) && find::close_open(s, tx) {
        return true;
    }

    // A zoomed Files image preview fits on Escape before the Files sub-view or the repository
    // leaves. At fit the key falls through, so Escape still navigates as before.
    if ev.key == rune::Key::Escape
        && !pr_nav_blocked(s)
        && s.screen == Screen::Repositories
        && s.repo_mode == RepoMode::Files
        && s.repo_files_view == RepoFilesView::Browse
        && s.repo_image_preview_selected()
        && s.fit_repo_image_viewer(tx)
    {
        return true;
    }

    // History and Refs dismiss their transient picker or filter first, then return to Browse.
    // The sub-view switch is a location, so Back restores the deeper view.
    if ev.key == rune::Key::Escape
        && !pr_nav_blocked(s)
        && s.screen == Screen::Repositories
        && s.repo_mode == RepoMode::Files
        && s.repo_files_view != RepoFilesView::Browse
        && let Some(repo) = s.selected_repo_ref().cloned()
    {
        match s.repo_files_view {
            RepoFilesView::History => s.escape_repo_history(&repo),
            RepoFilesView::Refs => s.escape_repo_refs(&repo),
            RepoFilesView::Browse => {}
        }
        tx.blur();
        return true;
    }

    // With no element focused, the element preview chain never runs, so Code mode claims Escape
    // here too: clear the query, then leave Code on the next press.
    if ev.key == rune::Key::Escape
        && !pr_nav_blocked(s)
        && s.screen == Screen::Repositories
        && s.repo_mode == RepoMode::Files
        && s.repo_files_view == RepoFilesView::Browse
        && let Some(repo) = s.selected_repo_ref().cloned()
        && s.clear_repo_code_search(&repo)
    {
        return true;
    }

    if s.conflicts_view_open() && !pr_nav_blocked(s) && ev.key == rune::Key::Escape {
        s.show_pr_overview_tab();
        return true;
    }

    // The diff workspace is an ordinary location, not a modal. It only claims the keys that
    // mean something inside it; palette, settings, links and screen shortcuts still work.
    if s.diff_view_open() && !pr_nav_blocked(s) {
        if DIFF_PREV_CHANGE.matches_tx(ev, tx) {
            s.step_diff_change(-1);
            return true;
        }
        if DIFF_NEXT_CHANGE.matches_tx(ev, tx) {
            s.step_diff_change(1);
            return true;
        }
        if ev.mods.alt && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.shift {
            match ev.key {
                rune::Key::Up => {
                    s.select_adjacent_diff_file(-1);
                    return true;
                }
                rune::Key::Down => {
                    s.select_adjacent_diff_file(1);
                    return true;
                }
                _ => {}
            }
        }
        let image_selected = diff_image_selected(s);
        if image_selected
            && ev.mods == rune::Mods::default()
            && let rune::Key::Text(text) = &ev.key
        {
            match text.as_str() {
                "1" | "2" => {
                    s.set_diff_image_mode(rune_kit::ViewerMode::TwoUp);
                    return true;
                }
                "3" => {
                    s.set_diff_image_mode(rune_kit::ViewerMode::SplitWipe);
                    return true;
                }
                "+" | "=" => {
                    s.zoom_diff_image_by(1.25);
                    return true;
                }
                "-" | "_" => {
                    s.zoom_diff_image_by(1.0 / 1.25);
                    return true;
                }
                "0" if s.fit_diff_image_viewer() => {
                    return true;
                }
                _ => {}
            }
        }
        if ev.key == rune::Key::Escape {
            if image_selected && !s.diff_image_interaction_active() && s.fit_diff_image_viewer() {
                return true;
            }
            if !s.diff_image_interaction_active() {
                leave_diff_on_escape(s, tx);
                return true;
            }
            return false;
        }
        if !tx.text_focused()
            && ev.mods == rune::Mods::default()
            && let rune::Key::Text(text) = &ev.key
            && text.eq_ignore_ascii_case("v")
            && s.toggle_selected_diff_viewed()
        {
            return true;
        }
        if !tx.text_focused()
            && ev.mods == rune::Mods::default()
            && let rune::Key::Text(text) = &ev.key
            && text.eq_ignore_ascii_case("n")
        {
            s.select_next_unreviewed_diff_file();
            return true;
        }
    }

    if !pr_nav_blocked(s) && ADO_LINK.matches_tx(ev, tx) {
        s.open_link_form();
        tx.focus("ado-link-input", false);
        return true;
    }

    if !pr_nav_blocked(s) && ev.key == rune::Key::BrowserBack {
        if s.can_go_back() {
            s.go_back();
        }
        return true;
    }
    if !pr_nav_blocked(s) && ev.key == rune::Key::BrowserForward {
        if s.can_go_forward() {
            s.go_forward();
        }
        return true;
    }
    if !pr_nav_blocked(s) && SIDEBAR_TOGGLE.matches_tx(ev, tx) {
        toggle_sidebar_from_shortcut(s, tx);
        return true;
    }
    if HELP.matches_tx(ev, tx) {
        s.shortcuts_open = !s.shortcuts_open;
        return true;
    }
    if SETTINGS.matches_tx(ev, tx) {
        s.open_settings();
        return true;
    }
    if s.settings_open {
        if ev.key == rune::Key::Escape {
            s.settings_open = false;
            return true;
        }
        return false;
    }

    if s.shortcuts_open {
        if ev.key == rune::Key::Escape {
            s.shortcuts_open = false;
            return true;
        }
        return false;
    }

    if s.confirm_remove_org.is_some() {
        if ev.key == rune::Key::Escape {
            s.confirm_remove_org = None;
            return true;
        }
        return false;
    }

    if s.trigger.is_some() || s.confirm_cancel.is_some() || s.org_form.open {
        if ev.key == rune::Key::Escape {
            s.close_trigger();
            s.confirm_cancel = None;
            s.close_org_form();
            return true;
        }
        return false;
    }

    if tx.focused() == Some("sidebar-repo-filter") && ev.key == rune::Key::Escape {
        if !s.sidebar_filter.text.is_empty() {
            s.sidebar_filter = rune::TextEdit::default();
        } else {
            tx.blur();
        }
        return true;
    }

    if !pr_nav_blocked(s) && SEARCH.matches_tx(ev, tx) && find::target(s).is_some() {
        let target = find::target(s).expect("find target checked above");
        find::open(s, target, tx);
        return true;
    }

    if !pr_nav_blocked(s) && topbar_search_available(s) && SEARCH.matches_tx(ev, tx) {
        tx.focus("search", false);
        return true;
    }

    if !pr_nav_blocked(s)
        && !s.sidebar_collapsed
        && ev.mods == rune::Mods::default()
        && SIDEBAR_FILTER.matches_tx(ev, tx)
    {
        tx.focus("sidebar-repo-filter", false);
        return true;
    }

    if s.screen == Screen::Pipelines && ev.mods == rune::Mods::default() {
        if s.run_view.is_some() {
            if ev.key == rune::Key::Escape {
                if s.clear_run_log_query() {
                    return true;
                }
                s.close_run();
                return true;
            }
        } else {
            let focused = tx.focused().map(str::to_owned);
            let jk_delta = match &ev.key {
                rune::Key::Text(text) if text.eq_ignore_ascii_case("j") => Some(1isize),
                rune::Key::Text(text) if text.eq_ignore_ascii_case("k") => Some(-1isize),
                _ => None,
            };
            if let Some(delta) = jk_delta {
                let current = match focused.as_deref() {
                    Some(key) if key.starts_with("pipeline-run-") => Some(key.to_string()),
                    None => pipeline_view::selected_run_row_key(s)
                        .or_else(|| pipeline_view::first_run_row_key(s)),
                    _ => None,
                };
                if let Some(current) = current
                    && let Some(next) = pipeline_view::adjacent_run_row_key(s, &current, delta)
                {
                    tx.focus(&next, false);
                    return true;
                }
            }
            match ev.key {
                rune::Key::Escape => {
                    if s.pipeline_detail_open {
                        s.close_pipeline_detail();
                        return true;
                    }
                    if s.pipeline_inspector_open {
                        s.close_pipeline_inspector();
                        return true;
                    }
                    if s.selected_pipeline_run.is_some() || s.selected_pipeline.is_some() {
                        s.clear_pipeline_selection();
                        return true;
                    }
                }
                rune::Key::Up | rune::Key::Down => {
                    let current = focused
                        .as_deref()
                        .filter(|key| key.starts_with("pipeline-run-"));
                    if let Some(current) = current {
                        let delta = if ev.key == rune::Key::Down { 1 } else { -1 };
                        if let Some(next) = pipeline_view::adjacent_run_row_key(s, current, delta) {
                            tx.focus(&next, false);
                            return true;
                        }
                    }
                }
                rune::Key::Left => {
                    if let Some(project) = focused.as_deref().and_then(pipeline_project_key) {
                        s.set_pipeline_project_collapsed(&project, true);
                        return true;
                    }
                    if let Some(collapse) = focused.as_deref().and_then(pipeline_folder_key) {
                        s.set_pipeline_folder_collapsed(&collapse, true);
                        return true;
                    }
                    if focused
                        .as_deref()
                        .is_some_and(|key| key.starts_with("pipeline-run-"))
                    {
                        tx.focus("pipeline-tree-all", false);
                        return true;
                    }
                }
                rune::Key::Right => {
                    if let Some(project) = focused.as_deref().and_then(pipeline_project_key) {
                        if s.is_pipeline_project_collapsed(&project) {
                            s.set_pipeline_project_collapsed(&project, false);
                        } else {
                            s.select_pipeline_group(Some(project), None);
                            if let Some(key) = pipeline_view::first_run_row_key(s) {
                                tx.focus(&key, false);
                            }
                        }
                        return true;
                    }
                    if let Some(collapse) = focused.as_deref().and_then(pipeline_folder_key) {
                        if s.is_pipeline_folder_collapsed(&collapse) {
                            s.set_pipeline_folder_collapsed(&collapse, false);
                        } else {
                            let (project, path) = pipeline_folder_scope(&collapse);
                            s.select_pipeline_group(project, Some(path));
                            if let Some(key) = pipeline_view::first_run_row_key(s) {
                                tx.focus(&key, false);
                            }
                        }
                        return true;
                    }
                }
                _ => {}
            }
        }
    }

    let tree_row_focused = tx.focused().is_some_and(|key| {
        key.starts_with("repo-explorer-file-") || key.starts_with("repo-explorer-folder-")
    });
    let files_code_mode = s
        .selected_repo_ref()
        .and_then(|repo| s.repo_code_search(repo))
        .is_some_and(|state| state.mode == crate::explorer::RepoCodeSearchMode::Code);
    if s.screen == Screen::Repositories
        && s.repo_mode == RepoMode::Files
        && s.repo_files_view == RepoFilesView::Browse
        && !files_code_mode
        && (tx.focused().is_none() || tree_row_focused)
        && ev.mods == rune::Mods::default()
        && let Some(repo) = s.selected_repo_ref().cloned()
    {
        let handled = match ev.key {
            rune::Key::Up => s.move_repo_explorer_selection(&repo, -1),
            rune::Key::Down => s.move_repo_explorer_selection(&repo, 1),
            rune::Key::Left => s.set_repo_explorer_expanded(&repo, false),
            rune::Key::Right => s.set_repo_explorer_expanded(&repo, true),
            rune::Key::Enter => s.activate_repo_explorer_selection(&repo),
            rune::Key::Escape => s.close_repo_explorer_picker(&repo),
            _ => false,
        };
        if handled {
            return true;
        }
    }

    // Commit rows own Up/Down/Enter while the list (or nothing) has focus. Moving the cursor is
    // free; Enter loads the selected commit's detail.
    let commit_row_focused = tx.focused().is_some_and(|key| {
        key.starts_with("repo-commit-")
            && !key.starts_with("repo-commit-detail")
            && !key.starts_with("repo-commit-file-")
            && !key.starts_with("repo-commit-parent-")
            && key != "repo-commit-copy"
            && key != "repo-commit-open"
    });
    if s.screen == Screen::Repositories
        && s.repo_mode == RepoMode::Files
        && s.repo_files_view == RepoFilesView::History
        && s.selected_pr.is_none()
        && (tx.focused().is_none() || commit_row_focused)
        && ev.mods == rune::Mods::default()
        && let Some(repo) = s.selected_repo_ref().cloned()
    {
        let handled = match ev.key {
            rune::Key::Up => s.move_repo_commit_selection(&repo, -1),
            rune::Key::Down => s.move_repo_commit_selection(&repo, 1),
            rune::Key::Enter => s.activate_repo_commit_selection(&repo),
            _ => false,
        };
        if handled {
            return true;
        }
    }

    // The sidebar tree owns arrows, Enter/Space and type-to-filter while one of its rows has
    // focus. Alt+Up/Down reorders the focused project or repository through the same state
    // helpers the pointer drags use.
    let sidebar_focused = tx.focused().is_some_and(|key| {
        key.starts_with("sidebar-project-toggle-")
            || key.starts_with("repo-nav-")
            || key.starts_with("sidebar-favourite-")
    });
    if sidebar_focused {
        let focused = tx.focused().unwrap_or_default();
        if ev.mods.alt && !ev.mods.cmd && !ev.mods.ctrl {
            let delta = match ev.key {
                rune::Key::Up => -1,
                rune::Key::Down => 1,
                _ => 0,
            };
            if delta != 0 && s.sidebar_reorder_focused(focused, delta) {
                return true;
            }
        }
        if ev.mods == rune::Mods::default() {
            match &ev.key {
                rune::Key::Up | rune::Key::Down => {
                    let delta = if ev.key == rune::Key::Up { -1 } else { 1 };
                    if let Some(next) = s.sidebar_move_focus(focused, delta) {
                        tx.focus(&next, false);
                        return true;
                    }
                }
                rune::Key::Home => {
                    if let Some(next) = s.sidebar_first_key() {
                        tx.focus(&next, false);
                        return true;
                    }
                }
                rune::Key::End => {
                    if let Some(next) = s.sidebar_last_key() {
                        tx.focus(&next, false);
                        return true;
                    }
                }
                rune::Key::Left => {
                    if focused.starts_with("repo-nav-") {
                        if let Some(parent) = s.sidebar_parent_key(focused) {
                            tx.focus(&parent, false);
                            return true;
                        }
                    } else if let Some(id) = focused.strip_prefix("sidebar-project-toggle-")
                        && let Some(project_key) = s
                            .sidebar_project_for_id(id)
                            .map(|project| project.key())
                            .filter(|_| !s.sidebar_filter_active())
                        && !s.is_sidebar_project_collapsed(&project_key)
                    {
                        s.toggle_sidebar_project(&project_key);
                        return true;
                    }
                }
                rune::Key::Right => {
                    if let Some(id) = focused.strip_prefix("sidebar-project-toggle-") {
                        if let Some(project_key) = s
                            .sidebar_project_for_id(id)
                            .map(|project| project.key())
                            .filter(|_| !s.sidebar_filter_active())
                            && s.is_sidebar_project_collapsed(&project_key)
                        {
                            s.toggle_sidebar_project(&project_key);
                            return true;
                        }
                        if let Some(first) = s.sidebar_first_repo_key(id) {
                            tx.focus(&first, false);
                            return true;
                        }
                    }
                }
                rune::Key::Enter => {
                    if activate_sidebar_row(s, focused) {
                        return true;
                    }
                }
                rune::Key::Text(text) if text == " " => {
                    if activate_sidebar_row(s, focused) {
                        return true;
                    }
                }
                rune::Key::Text(text) if !text.is_empty() => {
                    if text == "/" {
                        tx.focus("sidebar-repo-filter", false);
                    } else {
                        s.sidebar_filter = rune::TextEdit::new(text.clone());
                        s.sidebar_pinned_only = false;
                        tx.focus("sidebar-repo-filter", false);
                    }
                    return true;
                }
                _ => {}
            }
        }
    }

    if PALETTE.matches_tx(ev, tx) {
        s.open_palette();
        tx.focus("palette-input", false);
        return true;
    }

    // Alt+Up/Down use the preview path above while a text field has focus; this path covers
    // keys that arrive with nothing focused. Plain j/k only run when no control has focus, so
    // they can never swallow typing in the page filter or a form.
    if !s.diff_view_open() && PR_PREV.matches_tx(ev, tx) && prs::pr_prev(s) {
        return true;
    }
    if !s.diff_view_open() && PR_NEXT.matches_tx(ev, tx) && prs::pr_next(s) {
        return true;
    }
    if tx.focused().is_none() && ev.mods == rune::Mods::default() {
        match &ev.key {
            rune::Key::Text(text) if text.eq_ignore_ascii_case("k") => return prs::pr_prev(s),
            rune::Key::Text(text) if text.eq_ignore_ascii_case("j") => return prs::pr_next(s),
            rune::Key::Text(text) if text.eq_ignore_ascii_case("v") => {
                return s.open_selected_diff();
            }
            _ => {}
        }
    }

    if s.screen == Screen::Repositories && s.selected_repo.is_some() && s.selected_pr.is_none() {
        for (chord, view) in [
            (&REPO_FILES, RepoFilesView::Browse),
            (&REPO_COMMITS, RepoFilesView::History),
            (&REPO_BRANCHES, RepoFilesView::Refs),
        ] {
            if chord.matches_tx(ev, tx) {
                s.set_repo_files_view(view);
                return true;
            }
        }
        if REPO_PULL_REQUESTS.matches_tx(ev, tx) {
            s.set_repo_mode(RepoMode::PullRequests);
            return true;
        }
    }
    for (i, chord) in NAV.iter().enumerate() {
        if chord.matches_tx(ev, tx) {
            s.set_screen(Screen::from_index(i));
            return true;
        }
    }
    if NAV_BACK.matches_tx(ev, tx) {
        s.go_back();
        return true;
    }
    if NAV_FORWARD.matches_tx(ev, tx) {
        s.go_forward();
        return true;
    }
    if REFRESH.matches_tx(ev, tx) {
        s.refresh_current();
        return true;
    }
    if THEME.matches_tx(ev, tx) {
        s.cycle_theme(tx);
        return true;
    }
    if ADD_ORG.matches_tx(ev, tx) {
        s.open_org_form();
        return true;
    }
    if ev.key == rune::Key::Escape {
        if !s.search.text.is_empty() {
            s.search = rune::TextEdit::default();
            return true;
        }
        if s.selected_pr.is_some() {
            s.close_pr();
            return true;
        }
        if s.run_view.is_some() {
            if s.clear_run_log_query() {
                return true;
            }
            s.run_view = None;
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brand_leading_clears_macos_traffic_lights() {
        assert_eq!(brand_leading_for(67.0, 14.0), 92.0);
        assert_eq!(brand_leading_for(100.0, 14.0), 112.0);
        assert_eq!(brand_leading_for(0.0, 14.0), 14.0);
        assert_eq!(brand_leading_for(0.0, 18.0), 18.0);
    }
}
