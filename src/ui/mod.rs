//! Rune view layer: the application shell, navigation, screens and overlays.

use std::sync::LazyLock;

mod attention;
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
mod ref_picker;
mod releases;
mod repos;
mod settings;
mod setup;
mod sidebar;
mod status;
mod welcome;

use rune::{Chord, Cursor, Cx, El, KeyEvent, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, ScrollBar};

use crate::icons;
use crate::model::Favorite;
use crate::state::{
    DiffView, PrTab, RepoFilesView, RepoMode, RepoTab, SIDEBAR_RAIL_WIDTH, SIDEBAR_SPLITTER_WIDTH,
    Screen, State,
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
    let compact_min_width = if s.screen == Screen::Pipelines {
        1340.0
    } else {
        1180.0
    };
    let compact = shell_rect.is_some_and(|rect| rect[2] < compact_min_width);
    let viewport_height = shell_rect.map_or(860.0, |rect| rect[3]);
    let mut overlays = Vec::new();
    let mut layers = Vec::new();
    let mut popover_layers = Vec::new();

    let attention_digest = crate::attention::digest(s);
    let base = if s.screen == Screen::Setup {
        setup::view(s, cx, &k)
    } else {
        shell(
            s,
            cx,
            &k,
            compact,
            viewport_height,
            &attention_digest,
            &mut layers,
        )
    };

    overlays::collect(
        s,
        &k,
        cx.window_height(),
        &attention_digest,
        &mut overlays,
        &mut popover_layers,
    );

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
    // Reduce Motion: spinners/skeletons already hold a calm pose and kit transitions fade, while
    // this root switch keeps every authored enter/exit transition instant as well.
    if cx.system_reduced_motion() {
        root = root.instant_changes();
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
                        if page_search_available(s) {
                            tx.focus("search", false);
                        } else {
                            tx.focus("sidebar-repo-filter", false);
                        }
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
                tx.focus("pipeline-filters-toggle", false);
                return true;
            }
            if s.pipeline_tree_menu {
                s.close_pipeline_tree_menu();
                tx.focus("pipeline-tree-menu", false);
                return true;
            }
            if let Some(run) = s.pipeline_run_menu.as_ref().map(|run| run.id) {
                s.close_pipeline_run_menu();
                tx.focus(format!("pipeline-run-more-{run}"), false);
                return true;
            }
        }
        // The saved-views popover is inline, not a modal overlay. Escape closes it even while its
        // name field owns focus; the list shortcuts stay available otherwise.
        if !pr_nav_blocked(s) && s.pr_presets_open && ev.key == rune::Key::Escape {
            s.close_pr_presets();
            tx.focus("pr-preset-trigger", false);
            return true;
        }
        // The chip management menu and its inline rename editor are modal to the keyboard. Escape
        // closes only the closest surface and returns focus to the chip's ⋯ button, and the
        // rename field keeps receiving ordinary typing while it owns focus.
        if ev.key == rune::Key::Escape && s.pr_preset_rename.is_some() {
            let index = s
                .pr_preset_rename
                .as_ref()
                .map(|rename| rename.index)
                .unwrap_or_default();
            s.cancel_pr_preset_rename();
            tx.focus(format!("pr-saved-view-more-{index}"), false);
            return true;
        }
        if ev.key == rune::Key::Escape
            && let Some(index) = s.pr_preset_menu
        {
            s.close_pr_preset_menu();
            tx.focus(format!("pr-saved-view-more-{index}"), false);
            return true;
        }
        // A thread header's `⋯` or a comment's own `⋯` is inline too. Escape dismisses it before
        // the diff workspace handles the key, so the first press never leaves the viewer.
        if !pr_nav_blocked(s) && ev.key == rune::Key::Escape && s.close_comment_menus() {
            tx.instant();
            return true;
        }
        // The branch-policy popover is anchored inside the repository workspace; Escape closes
        // it before the ref picker, filters or workspace tab handle the key.
        if !pr_nav_blocked(s) && ev.key == rune::Key::Escape && s.close_branch_policy_popover() {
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
        if !pr_nav_blocked(s) && repo_editor_key(s, ev, tx) {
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
        if !pr_nav_blocked(s) && s.screen == Screen::Repositories && s.selected_repo.is_some() {
            // ⌘⇧F/K/B open the repository workspace tabs; ⌘⇧P opens Pull requests. They route
            // through the same flat tab row and history as a pointer press.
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
        } else if !pr_nav_blocked(s) && page_search_available(s) && SEARCH.matches_tx(ev, tx) {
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
    attention_digest: &crate::attention::AttentionDigest,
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
            .child(topbar(s, cx, k, compact, attention_digest))
            .child(content(s, k, compact, viewport_height, layers)),
    )
}

fn content(s: &State, k: &Kit, compact: bool, viewport_height: f32, layers: &mut Vec<El>) -> El {
    // The diff workspace owns the full content height: its tree, code viewport and comments
    // scroll independently, so it must not sit inside the page scroller as well.
    if s.diff_view_open() && matches!(s.screen, Screen::PullRequests | Screen::Repositories) {
        let body = if s.screen == Screen::Repositories {
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .gap(12.0)
                .child(repos::repo_workspace_tabs(s, k))
                .child(
                    repos::diff_workspace(s, k, compact, layers)
                        .grow(1.0)
                        .min_h(0.0),
                )
        } else {
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(prs::diff_shell(s, k, compact, layers))
        };
        return col()
            .key("screen-diff")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(24.0)
            .child(body);
    }
    if s.conflicts_view_open() && matches!(s.screen, Screen::PullRequests | Screen::Repositories) {
        let body = if s.screen == Screen::Repositories {
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .gap(12.0)
                .child(repos::repo_workspace_tabs(s, k))
                .child(
                    repos::conflicts_workspace(s, k, compact)
                        .grow(1.0)
                        .min_h(0.0),
                )
        } else {
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(prs::conflicts_shell(s, k, compact))
        };
        return col()
            .key("screen-conflicts")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(24.0)
            .child(body);
    }
    // Pipelines overview and wide run detail own the full content height: their panes scroll
    // internally rather than sitting inside a page scroller. Compact run detail keeps the page
    // scroller so its Timeline split retains a comfortable height below the metadata.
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
    let pr_header_open = s.selected_pr.is_some()
        && matches!(s.screen, Screen::PullRequests | Screen::Repositories)
        && matches!(
            s.pr_tab,
            crate::state::PrTab::Overview
                | crate::state::PrTab::Commits
                | crate::state::PrTab::Updates
        );
    let mut scroller = col()
        .key("page-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .on_scroll_offset(
            s.pr_inbox_scroll
                .watch(crate::scroll_load::LOAD_MORE_MARGIN),
        )
        .on_scroll_tail_gap_if(
            crate::scroll_load::LOAD_MORE_MARGIN,
            |s: &mut State, far| s.pr_inbox_scroll_tail(far),
        )
        .on_at_bottom_if(|s: &mut State, at| at && s.pr_inbox_scroll_tail(false));
    if pr_header_open {
        // Leave room for the sticky PR header when page scroll reveals a keyed target (find,
        // review links, comment controls) so it never lands underneath the header.
        let clearance = rune::memo::layout("pr-shell-header")
            .map(|rect| rect[3] + 8.0)
            .filter(|height| height.is_finite() && *height > 40.0)
            .unwrap_or(PR_STICKY_HEADER_FALLBACK);
        scroller = scroller.scroll_margin(clearance);
    }
    scroller.child(body.w_full().padding(24.0)).scroll_bar(k)
}

/// First-frame clearance below the topbar for a revealed element in a PR overview before
/// `pr-shell-header` has measured its own height.
const PR_STICKY_HEADER_FALLBACK: f32 = 148.0;

/// The shell's stable page title: the section or open repository, never a detail object.
fn topbar_title(s: &State) -> String {
    match s.screen {
        Screen::Repositories => s
            .selected_repo_ref()
            .map(|repo| repo.name.clone())
            .unwrap_or_else(|| "Repositories".into()),
        Screen::PullRequests => "Pull requests".into(),
        Screen::Pipelines => "Pipelines".into(),
        Screen::Releases => "Platform releases".into(),
        Screen::Dashboard => "Dashboard".into(),
        Screen::Setup => s.screen.title().into(),
    }
}

/// Root destination for a clickable topbar title on a detail or sub-page.
#[derive(Clone, Debug)]
enum TitleAction {
    ClosePr,
    RepositoryBrowse(String),
    PipelinesOverview,
    CloseRelease,
}

fn topbar_title_action(s: &State) -> Option<(TitleAction, String)> {
    match s.screen {
        Screen::Repositories => {
            let repo = s.selected_repo_ref()?;
            let on_root = s.repo_mode == RepoMode::Files
                && s.repo_files_view == RepoFilesView::Browse
                && s.selected_pr.is_none();
            (!on_root).then(|| {
                (
                    TitleAction::RepositoryBrowse(repo.key()),
                    format!("Open {} Browse", repo.name),
                )
            })
        }
        Screen::PullRequests => s
            .selected_pr
            .is_some()
            .then(|| (TitleAction::ClosePr, "Open the pull requests inbox".into())),
        Screen::Pipelines => (s.run_view.is_some()
            || s.pipeline_detail_open
            || s.pipeline_inspector_open)
            .then(|| {
                (
                    TitleAction::PipelinesOverview,
                    "Open the pipelines overview".into(),
                )
            }),
        Screen::Releases => s.selected_release.is_some().then(|| {
            (
                TitleAction::CloseRelease,
                "Open the platform releases list".into(),
            )
        }),
        Screen::Dashboard | Screen::Setup => None,
    }
}

fn apply_title_action(s: &mut State, action: TitleAction) {
    match action {
        TitleAction::ClosePr => s.close_pr(),
        TitleAction::RepositoryBrowse(key) => {
            s.open_repository_workspace(&key, RepoTab::Browse);
        }
        TitleAction::PipelinesOverview => s.show_pipelines_overview(),
        TitleAction::CloseRelease => s.close_release(),
    }
}

#[derive(Clone, Debug)]
enum CrumbAction {
    RepositoriesRoot,
    RepositoriesProject { org_url: String, project: String },
    RepositoryBrowse { key: String },
    RepoPullRequests,
    CloseRelease,
    PipelineDefinition { key: String },
    PipelinesOverview,
}

struct Crumb {
    label: String,
    key: String,
    action: Option<CrumbAction>,
    help: String,
    selectable: bool,
}

impl Crumb {
    fn current(label: impl Into<String>, key: impl Into<String>) -> Self {
        let label = label.into();
        Self {
            help: label.clone(),
            label,
            key: key.into(),
            action: None,
            selectable: false,
        }
    }

    fn link(
        label: impl Into<String>,
        key: impl Into<String>,
        action: CrumbAction,
        help: impl Into<String>,
    ) -> Self {
        Self {
            label: label.into(),
            key: key.into(),
            action: Some(action),
            help: help.into(),
            selectable: false,
        }
    }
}

fn org_display_name(s: &State, org_url: &str) -> String {
    s.orgs
        .iter()
        .find(|org| org.url == org_url)
        .map(|org| org.name.clone())
        .unwrap_or_else(|| org_url.to_string())
}

fn cross_project_crumbs(scope_key: &str, leaf: Option<Crumb>) -> Vec<Crumb> {
    let mut crumbs = vec![Crumb::current("All projects", scope_key)];
    if let Some(leaf) = leaf {
        crumbs.push(leaf);
    }
    crumbs
}

fn topbar_crumbs(s: &State) -> Vec<Crumb> {
    match s.screen {
        Screen::Dashboard => cross_project_crumbs("crumb-dashboard", None),
        Screen::Repositories => {
            if let Some(repo) = s.selected_repo_ref() {
                let mut crumbs = vec![
                    Crumb::link(
                        "Repositories",
                        "crumb-repositories",
                        CrumbAction::RepositoriesRoot,
                        "Open all repositories",
                    ),
                    Crumb::link(
                        repo.project.clone(),
                        "crumb-project",
                        CrumbAction::RepositoriesProject {
                            org_url: repo.org_url.clone(),
                            project: repo.project.clone(),
                        },
                        format!("Open the {} project's repositories", repo.project),
                    ),
                ];
                if s.repo_mode == RepoMode::PullRequests {
                    if let Some(pr) = s.selected_pr_ref() {
                        crumbs.push(Crumb::link(
                            "Pull requests",
                            "crumb-repo-pull-requests",
                            CrumbAction::RepoPullRequests,
                            "Open the repository pull requests",
                        ));
                        let mut current = Crumb::current(format!("#{}", pr.id), "crumb-pr");
                        current.selectable = true;
                        crumbs.push(current);
                    } else {
                        crumbs.push(Crumb::current(
                            "Pull requests",
                            "crumb-repo-pull-requests-current",
                        ));
                    }
                } else {
                    crumbs.push(Crumb::current(repo.name.clone(), "crumb-repo"));
                }
                crumbs
            } else if let (Some(org_url), Some(project)) =
                (s.scope_org.as_deref(), s.scope_project.as_deref())
            {
                let org = org_display_name(s, org_url);
                let project_own = s
                    .projects
                    .iter()
                    .any(|candidate| candidate.org_url == org_url && candidate.name == project);
                let mut crumbs = vec![
                    Crumb::link(
                        "All repositories",
                        "crumb-repositories-index",
                        CrumbAction::RepositoriesRoot,
                        "Open every repository",
                    ),
                    Crumb::current(org, "crumb-org"),
                ];
                if project_own {
                    crumbs.push(Crumb::current(project, "crumb-project"));
                }
                crumbs
            } else if let Some(org_url) = s.scope_org.as_deref() {
                vec![
                    Crumb::link(
                        "All repositories",
                        "crumb-repositories-index",
                        CrumbAction::RepositoriesRoot,
                        "Open every repository",
                    ),
                    Crumb::current(org_display_name(s, org_url), "crumb-org"),
                ]
            } else {
                vec![Crumb::current(
                    "All repositories",
                    "crumb-repositories-index",
                )]
            }
        }
        Screen::PullRequests => {
            if let Some(pr) = s.selected_pr_ref() {
                let mut crumbs = Vec::new();
                if let Some(repo) = s.repo_for_pr(pr) {
                    crumbs.push(Crumb::link(
                        repo.name.clone(),
                        "crumb-repo",
                        CrumbAction::RepositoryBrowse { key: repo.key() },
                        format!("Open the {} repository", repo.name),
                    ));
                }
                crumbs.push(Crumb::link(
                    pr.project.clone(),
                    "crumb-project",
                    CrumbAction::RepositoriesProject {
                        org_url: pr.org_url.clone(),
                        project: pr.project.clone(),
                    },
                    format!("Open the {} project's repositories", pr.project),
                ));
                let mut current = Crumb::current(format!("#{}", pr.id), "crumb-pr");
                current.selectable = true;
                crumbs.push(current);
                crumbs
            } else {
                cross_project_crumbs(
                    "crumb-scope",
                    Some(Crumb::current("All pull requests", "crumb-pr-inbox")),
                )
            }
        }
        Screen::Pipelines => {
            if let Some(key) = s.run_view.as_ref().map(|view| view.key.as_str()) {
                let run = s
                    .run_view
                    .as_ref()
                    .and_then(|view| view.detail.as_ref())
                    .map(|detail| detail.run.clone())
                    .or_else(|| {
                        s.all_snapshots()
                            .into_iter()
                            .flat_map(|snapshot| snapshot.runs.iter())
                            .find(|run| run.key() == key)
                            .cloned()
                    });
                if let Some(run) = run {
                    return vec![
                        Crumb::link(
                            run.pipeline_name.clone(),
                            "crumb-pipeline",
                            CrumbAction::PipelineDefinition {
                                key: format!("{}|{}|{}", run.org_url, run.project, run.pipeline_id),
                            },
                            format!("Open the {} pipeline definition", run.pipeline_name),
                        ),
                        Crumb::current(format!("Build #{}", run.build_number), "crumb-run"),
                    ];
                }
                return vec![Crumb::current("Run", "crumb-run")];
            }
            if s.pipeline_inspector_open
                && let Some(key) = s.selected_pipeline_run.as_deref()
                && let Some(run) = s
                    .all_snapshots()
                    .into_iter()
                    .flat_map(|snapshot| snapshot.runs.iter())
                    .find(|run| run.key() == key)
            {
                return vec![
                    Crumb::link(
                        run.pipeline_name.clone(),
                        "crumb-pipeline",
                        CrumbAction::PipelineDefinition {
                            key: format!("{}|{}|{}", run.org_url, run.project, run.pipeline_id),
                        },
                        format!("Open the {} pipeline definition", run.pipeline_name),
                    ),
                    Crumb::current(format!("Build #{}", run.build_number), "crumb-run"),
                ];
            }
            if s.pipeline_detail_open
                && let Some(pipeline) = s.selected_pipeline.as_deref().and_then(|key| {
                    s.all_pipelines()
                        .into_iter()
                        .find(|pipeline| pipeline.key() == key)
                })
            {
                return vec![
                    Crumb::link(
                        "Pipelines",
                        "crumb-pipelines",
                        CrumbAction::PipelinesOverview,
                        "Open the pipelines overview",
                    ),
                    Crumb::current(pipeline.name.clone(), "crumb-pipeline"),
                ];
            }
            cross_project_crumbs("crumb-scope", None)
        }
        Screen::Releases => {
            if let Some(version) = s.selected_release.as_deref() {
                vec![
                    Crumb::link(
                        "ReleaseTracker",
                        "crumb-release-tracker",
                        CrumbAction::CloseRelease,
                        "Open the platform releases list",
                    ),
                    Crumb::current(format!("v{version}"), "crumb-release-version"),
                ]
            } else {
                vec![Crumb::current("ReleaseTracker", "crumb-release-tracker")]
            }
        }
        Screen::Setup => vec![Crumb::current(s.scoped_label(), "crumb-setup")],
    }
}

fn apply_crumb_action(s: &mut State, action: CrumbAction) {
    match action {
        CrumbAction::RepositoriesRoot => s.open_repositories_scoped(None, None),
        CrumbAction::RepositoriesProject { org_url, project } => {
            s.open_repositories_scoped(Some(org_url), Some(project));
        }
        CrumbAction::RepositoryBrowse { key } => {
            s.open_repository_workspace(&key, RepoTab::Browse);
        }
        CrumbAction::RepoPullRequests => s.open_repo_pr_queue(),
        CrumbAction::CloseRelease => s.close_release(),
        CrumbAction::PipelineDefinition { key } => s.open_pipeline_by_key(&key),
        CrumbAction::PipelinesOverview => s.show_pipelines_overview(),
    }
}

fn breadcrumb_link(k: &Kit, label: String, key: String, help: String, action: CrumbAction) -> El {
    let press_action = action.clone();
    let key_action = action;
    let wrap_key = format!("{key}-wrap");
    let label_wrap_key = format!("{key}-label-wrap");
    let underline_key = format!("{key}-underline");
    let link = k
        .interactive(
            text(label)
                .key(key)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .group_color(k.c.text_base),
        )
        .focusable(true)
        .role("link")
        .help(help)
        .on_press(move |s: &mut State| apply_crumb_action(s, press_action.clone()))
        .on_key(move |s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(t) if t == " ") {
                apply_crumb_action(s, key_action.clone());
                true
            } else {
                false
            }
        })
        .focus_fill(k.c.hover);
    let font = k.ty.small;
    let underline_bottom = ((font.line_height - font.size) * 0.5 - 1.0).max(0.0);
    row().key(wrap_key).hover_group().child(
        el().key(label_wrap_key).child(link).child(
            el().key(underline_key)
                .pin(Some(0.0), None, Some(0.0), Some(underline_bottom))
                .h(1.0)
                .fill(k.c.text_base)
                .group_opacity(0.0, 1.0)
                .a11y_hidden(),
        ),
    )
}

fn topbar_breadcrumb(s: &State, k: &Kit, selectable_pr: bool) -> El {
    let mut row = row()
        .key("topbar-breadcrumb")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .center_y();
    let crumbs = topbar_crumbs(s);
    let count = crumbs.len();
    for (index, crumb) in crumbs.into_iter().enumerate() {
        if index > 0 {
            row = row.child(
                icon(&icons::CHEVRON_RIGHT, 9.0)
                    .key(format!("crumb-separator-{index}"))
                    .color(k.c.icon_faint.alpha(0.75)),
            );
        }
        let item = if let Some(action) = crumb.action {
            breadcrumb_link(k, crumb.label, crumb.key, crumb.help, action)
        } else {
            let current = index + 1 == count;
            let label = text(crumb.label)
                .key(crumb.key)
                .font(if current {
                    k.ty.small_medium
                } else {
                    k.ty.small
                })
                .color(if current {
                    k.c.text_base
                } else {
                    k.c.text_muted
                })
                .help(crumb.help);
            if selectable_pr && crumb.selectable {
                selectable_text(k, label)
            } else {
                label
            }
        };
        row = row.child(item);
    }
    row
}

fn topbar(
    s: &State,
    cx: &rune::Cx<State>,
    k: &Kit,
    _compact: bool,
    attention_digest: &crate::attention::AttentionDigest,
) -> El {
    let trailing_inset = cx.chrome_insets().trailing;
    let refresh_disabled = if s.selected_pr.is_some() {
        s.backend.is_none()
    } else if s.screen == Screen::Releases {
        s.releases.loading
    } else {
        s.sync.in_flight > 0 || !s.ready()
    };
    let repo = (s.screen == Screen::Repositories)
        .then(|| s.selected_repo_ref().cloned())
        .flatten();

    let mut rights = row().gap(4.0).center_y();
    rights = rights
        .child(attention::button(s, k, attention_digest))
        .child(status::chip(s, k));
    let refresh_help = if s.sync.in_flight > 0 {
        format!("Refreshing… ({})", shortcut_label("mod+r"))
    } else if s.diff_view_open() {
        format!(
            "Reload comments and the selected file ({})",
            shortcut_label("mod+r")
        )
    } else {
        format!("Refresh the current view ({})", shortcut_label("mod+r"))
    };
    rights = rights.child(
        IconButton::new(&icons::REFRESH)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .disabled(refresh_disabled)
            .help(refresh_help)
            .on_press(|s: &mut State| s.refresh_current())
            .build(k)
            .hit_slop(INLINE_HIT_SLOP)
            .key("topbar-refresh"),
    );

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
                .hit_slop(INLINE_HIT_SLOP)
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
                .hit_slop(INLINE_HIT_SLOP)
                .key("nav-forward"),
        );

    // The breadcrumb names the open pull request, so it joins the copyable detail text. Keep the
    // diff workspace out of it: the source/code panes already own Cmd+A there, and a second
    // selectable group would make select-all without a prior click ambiguous.
    let copyable_pr_context = s.selected_pr_ref().is_some() && s.pr_tab != PrTab::Diff;
    let heading = topbar_title(s);
    let mut title_el = text(heading.clone())
        .key("topbar-title")
        .font(k.text(ts(15.0, 600.0, 20.0)))
        .color(k.c.text_base)
        .truncate();
    if copyable_pr_context {
        title_el = selectable_text(k, title_el);
    }
    if let Some((action, help)) = topbar_title_action(s) {
        let press_action = action.clone();
        title_el = k
            .interactive(title_el)
            .focusable(true)
            .role("link")
            .label(heading)
            .help(help)
            .on_press(move |s: &mut State| apply_title_action(s, press_action.clone()))
            .on_key(move |s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| {
                if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(t) if t == " ") {
                    apply_title_action(s, action.clone());
                    true
                } else {
                    false
                }
            })
            .focus_fill(k.c.hover)
            .no_focus_ring();
    }
    let mut title_block = col().gap(0.0).grow(1.0).min_w(0.0);
    if copyable_pr_context {
        title_block = title_block.selection_group(true);
    }
    let heading_icon = (s.screen == Screen::Releases).then_some(&icons::RELEASE_TRACKER);
    let title_row = match heading_icon {
        Some(brand) => row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(icon(brand, 14.0).color(k.c.icon_faint)),
        None => row().w_full().gap(9.0).center_y(),
    };
    let title_block = title_block
        .child(title_row.child(title_el))
        .child(topbar_breadcrumb(s, k, copyable_pr_context));

    let mut repository_actions = row().gap(6.0).center_y();
    let create_pr_target = s.pr_create_target();
    if create_pr_target.is_some() {
        // While a pull request is open its own Complete/Set auto-complete/Publish action is the
        // view's single filled primary, so New pull request stays a quiet outline action.
        let variant = if s.selected_pr.is_some() {
            ButtonVariant::Outline
        } else {
            ButtonVariant::Submit
        };
        repository_actions = repository_actions.child(
            Button::new("New pull request")
                .variant(variant)
                .icon(&icons::PLUS)
                .control_size(ControlSize::Small)
                .help("Create a pull request in this repository")
                .on_press(|s: &mut State, tx: &mut Tx| {
                    if s.open_pr_create_form() {
                        tx.focus("pr-create-title", false);
                    }
                })
                .build(k)
                .hit_slop_xy(0.0, INLINE_HIT_SLOP)
                .key("repo-new-pr"),
        );
    }
    if repo.is_some() {
        repository_actions = repository_actions.child(
            IconButton::new(&icons::MORE)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .expanded(s.repo_actions_menu)
                .help("Repository actions: pin and Azure DevOps")
                .on_press(|s: &mut State| s.toggle_repo_actions_menu())
                .build(k)
                .hit_slop(INLINE_HIT_SLOP)
                .key("repo-actions-menu-toggle"),
        );
    }

    row()
        .key("topbar")
        .w_full()
        .h(TITLEBAR_HEIGHT)
        .pl(24.0)
        // Leave the Windows caption buttons their trailing band; zero on other platforms.
        .pr(24.0 + trailing_inset)
        .gap(10.0)
        .center_y()
        .window_drag()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .child(history)
        .child(topbar_jump(s, cx, k))
        .child(title_block)
        .child(rights)
        .child(repository_actions)
}

/// The visible command-palette trigger in the topbar. It stays text-full whenever the content
/// column has room, compacts on narrow/widest-sidebar layouts, and never duplicates the
/// sidebar's repository filter.
fn topbar_jump(s: &State, cx: &rune::Cx<State>, k: &Kit) -> El {
    let sidebar = if s.sidebar_collapsed {
        SIDEBAR_RAIL_WIDTH
    } else {
        s.sidebar_width + SIDEBAR_SPLITTER_WIDTH
    };
    let available = cx.window_width() - sidebar - 48.0;
    let (label, width, show_hint) = if available >= 720.0 {
        ("Search or jump…", 188.0, true)
    } else if available >= 590.0 {
        ("Jump…", 112.0, true)
    } else {
        ("Search or jump…", 32.0, false)
    };
    let full_label = "Search or jump…";
    let help = format!(
        "Search or jump to repositories, pull requests, branches, runs and commands ({})",
        shortcut_label("mod+k")
    );
    let mut content = row()
        .w(width)
        .min_h(k.text_size(28.0))
        .px(8.0)
        .py(3.0)
        .gap(6.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_base)
        .cursor(rune::Cursor::Text)
        .child(icon(&icons::SEARCH, 14.0).color(k.c.icon_faint));
    if width > 40.0 {
        content = content.child(
            text(label)
                .font(k.ty.ui)
                .color(k.c.text_faint)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help(full_label),
        );
    }
    if show_hint {
        content = content.child(
            row()
                .min_h(k.text_size(20.0))
                .px(5.0)
                .py(2.0)
                .center()
                .radius(k.radius.sm)
                .fill(k.c.bg_base)
                .border(1.0, k.c.border_muted)
                .child(
                    text(shortcut_label("mod+k"))
                        .key("topbar-jump-hint")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                ),
        );
    }
    k.interactive(content)
        .key("topbar-jump")
        .role("button")
        .label(full_label)
        .help(help)
        .focusable(true)
        .focus_fill(k.c.hover)
        .no_focus_ring()
        .on_press(|s: &mut State, tx: &mut Tx| {
            s.open_palette();
            tx.focus("palette-input", false);
        })
        .on_key(|s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ")
            {
                s.open_palette();
                tx.focus("palette-input", false);
                true
            } else {
                false
            }
        })
}

/// Whether the current content surface mounts the shared page filter. Filters live inside each
/// screen's toolbar now, so a modal, diff workspace, detail page, or repository workspace with
/// its own file/PR filters never mounts a second field. The pipeline definition renders inline
/// in the overview beside the tree and keeps that page toolbar.
pub(crate) fn page_search_available(s: &State) -> bool {
    if s.screen == Screen::Setup || s.settings_open || s.diff_view.is_some() {
        return false;
    }
    match s.screen {
        Screen::Dashboard => true,
        Screen::PullRequests => s.selected_pr.is_none(),
        Screen::Pipelines => s.run_view.is_none() && !s.pipeline_inspector_open,
        Screen::Releases => {
            s.selected_release.is_none()
                || (s
                    .release_detail
                    .as_ref()
                    .and_then(|detail| detail.detail.as_ref())
                    .is_some()
                    && (s.release_detail_tab == crate::state::ReleaseDetailTab::Services
                        || s.jira_token.is_some()))
        }
        Screen::Repositories | Screen::Setup => false,
    }
}

/// The one shared in-content page filter used by Dashboard, the PR inbox, Pipelines overview
/// and Releases. It keeps the `search` key, edit state and `mod+f`/`/` focus behavior from the old
/// topbar field while sitting in the content toolbar it filters.
pub(crate) fn page_search_field(
    s: &State,
    k: &Kit,
    width: f32,
    placeholder: &str,
    help: String,
) -> El {
    let has_query = !s.page_search().text.is_empty();
    let field = rune::text_input(s.page_search(), k.ty.ui)
        .key("search")
        .hit_slop_xy(0.0, INLINE_HIT_SLOP)
        .label("Filter this page")
        .single_line()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .color(k.c.text_base)
        .placeholder(placeholder, k.c.text_faint)
        .on_focus_change(|s: &mut State, focused, _: &mut rune::Tx| {
            s.pr_search_focus_changed(focused);
        })
        .on_edit(|s: &mut State| {
            s.disarm_pr_inbox_auto_load();
            s.page_search_mut()
        });
    let clear = k
        .interactive(
            row().size(28.0, 28.0).center().radius(k.radius.md).child(
                icon(k.glyph.clear, k.text_size(16.0))
                    .color(k.c.icon_muted)
                    .a11y_hidden(),
            ),
        )
        .key("search-clear")
        .role("button")
        .label("Clear page filter")
        .help("Clear page filter")
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, -2.0, k.c.border_focus)
        .on_press(|s: &mut State| s.clear_page_search());
    let mut field_row = row()
        .w(width)
        .max_w(width)
        .h(30.0)
        .pl(8.0)
        .pr(1.0)
        .gap(6.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.bg_base)
        .hover(k.c.hover)
        .cursor(Cursor::Text)
        .help(help)
        .on_press(|_: &mut State, tx: &mut Tx| tx.focus("search", false))
        .child(icon(&icons::SEARCH, 14.0).color(k.c.icon_muted))
        .child(field);
    if has_query {
        field_row = field_row.child(clear);
    }
    k.elevate(field_row, k.elevation.input())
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
    s.open_favorite(fav);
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
        title: "Global",
        shortcuts: &[
            ("mod+k", "Command palette: search or jump to anything"),
            ("mod+f", "Find in the open file, or focus the page filter"),
            (
                "/",
                "Focus the page filter, or the sidebar repository filter when the page has none",
            ),
            ("mod+r", "Refresh the current view"),
            ("mod+,", "Settings"),
            ("mod+b", "Collapse or expand the sidebar"),
            ("mod+l", "Open Azure DevOps link"),
            ("mod+shift+n", "Add organization"),
            ("mod+shift+l", "Cycle theme"),
            ("?", "Keyboard shortcuts"),
            ("mod+shift+/", "Keyboard shortcuts (alternate)"),
            (
                "escape",
                "Dismiss the topmost overlay, clear search, or leave a detail",
            ),
        ],
    },
    ShortcutGroup {
        title: "Navigate",
        shortcuts: &[
            ("mod+1", "Dashboard"),
            ("mod+2", "Pull requests"),
            ("mod+3", "Pipelines"),
            ("mod+4", "Platform releases"),
            ("mod+[", "Back"),
            ("mod+]", "Forward"),
        ],
    },
    ShortcutGroup {
        title: "Pull requests & inbox",
        shortcuts: &[
            (
                "alt+up",
                "Previous pull request or diff file, or reorder the focused sidebar row up",
            ),
            (
                "alt+down",
                "Next pull request or diff file, or reorder the focused sidebar row down",
            ),
            ("j", "Next pull request or pipeline run (no field)"),
            ("k", "Previous pull request or pipeline run (no field)"),
            (
                "Enter",
                "Open the focused pull request, file, pipeline or sidebar row (no field)",
            ),
            ("a", "Approve the focused pull request (no field)"),
            ("m", "More actions for the focused pull request (no field)"),
            (
                "v",
                "View selected pull request changes, or mark the selected changed file viewed",
            ),
        ],
    },
    ShortcutGroup {
        title: "Pipelines",
        shortcuts: &[
            ("up", "Previous pipeline run, repository or sidebar row"),
            ("down", "Next pipeline run, repository or sidebar row"),
            (
                "left",
                "Collapse a pipeline project or folder, or step back from a run",
            ),
            (
                "right",
                "Expand a pipeline project or folder, or open its runs",
            ),
        ],
    },
    ShortcutGroup {
        title: "Diff & images",
        shortcuts: &[
            (
                "alt+shift+up",
                "Previous diff change in this file, or previous file at its first change",
            ),
            (
                "alt+shift+down",
                "Next diff change in this file, or next file at its last change",
            ),
            ("n", "Next unreviewed diff file (no field)"),
            ("1", "Image comparison: side by side"),
            ("3", "Image comparison: split wipe"),
            ("=", "Image comparison: zoom in"),
            ("-", "Image comparison: zoom out"),
            ("0", "Image comparison: fit"),
        ],
    },
    ShortcutGroup {
        title: "Repositories & files",
        shortcuts: &[
            ("mod+shift+f", "Repository files (Browse)"),
            ("mod+shift+k", "Repository file history"),
            ("mod+shift+b", "Repository branches and tags (Refs)"),
            ("mod+shift+p", "Repository pull requests"),
            (
                "mod+s",
                "Save the in-place file edit and open Commit changes",
            ),
            (
                "Home",
                "First row in the sidebar tree (sidebar tree focused)",
            ),
            ("End", "Last row in the sidebar tree (sidebar tree focused)"),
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
static REPO_EDIT_SAVE: LazyLock<Chord> =
    LazyLock::new(|| Chord::parse("mod+s").expect("valid chord"));

/// Keys owned by the in-place repository file editor: Cmd/Ctrl+S opens the commit sheet and
/// Escape asks before leaving dirty edits (or exits a clean editor). Other keys stay with the
/// text input.
pub(crate) fn repo_editor_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.repo_file_commit.is_some() || s.repo_edit_discard.is_some() {
        return false;
    }
    if s.repo_file_edit.is_none() {
        return false;
    }
    if REPO_EDIT_SAVE.matches_tx(ev, tx) {
        s.open_repo_file_commit_form();
        return true;
    }
    if ev.key == rune::Key::Escape {
        return s.request_repo_file_edit_escape();
    }
    false
}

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

/// Whether a key event is a typed question mark. Real keyboards report Shift as still pressed for
/// shifted punctuation on `Key::Text("?")`, so Shift is allowed while Command/Ctrl/Alt are not.
fn is_question_mark_key(ev: &KeyEvent) -> bool {
    matches!(&ev.key, rune::Key::Text(text) if text == "?")
        && !ev.mods.cmd
        && !ev.mods.ctrl
        && !ev.mods.alt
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
            rune::Key::Escape => palette::dismiss(s, tx),
            rune::Key::Up => palette::move_selection(s, -1, tx),
            rune::Key::Down => palette::move_selection(s, 1, tx),
            rune::Key::Enter => palette::execute_selected(s, tx),
            _ if PALETTE.matches_tx(ev, tx) => palette::dismiss(s, tx),
            _ => {}
        }
        return true;
    }

    // The Attention popover is modal to the keyboard: Escape closes it and focus returns to the
    // bell, while other workspace shortcuts wait until it is dismissed.
    if s.attention_open {
        if ev.key == rune::Key::Escape {
            s.close_attention();
            tx.focus("attention-button", false);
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
            tx.focus("repo-actions-menu-toggle", false);
        }
        return true;
    }

    // The Files search-scope menu is a small modal popover: it owns Escape and swallows other
    // keys until it closes, like the repository overflow.
    if s.repo_search_scope_open {
        if ev.key == rune::Key::Escape {
            s.close_repo_search_scope();
            tx.focus("repo-search-scope", false);
        }
        return true;
    }

    if s.repo_refs_menu {
        if ev.key == rune::Key::Escape {
            s.close_repo_refs_menu();
            tx.focus("repo-refs-more", false);
        }
        return true;
    }

    if s.repo_commit_menu.is_some() {
        if ev.key == rune::Key::Escape {
            s.close_repo_commit_menu();
        }
        return true;
    }

    if s.repo_ref_menu.is_some() {
        if ev.key == rune::Key::Escape {
            s.close_repo_ref_menu();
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
        tx.focus("pr-preset-trigger", false);
        return true;
    }

    if ev.key == rune::Key::Escape && s.pr_preset_rename.is_some() {
        let index = s
            .pr_preset_rename
            .as_ref()
            .map(|rename| rename.index)
            .unwrap_or_default();
        s.cancel_pr_preset_rename();
        tx.focus(format!("pr-saved-view-more-{index}"), false);
        return true;
    }

    if ev.key == rune::Key::Escape
        && let Some(index) = s.pr_preset_menu
    {
        s.close_pr_preset_menu();
        tx.focus(format!("pr-saved-view-more-{index}"), false);
        return true;
    }

    if ev.key == rune::Key::Escape && !pr_nav_blocked(s) && s.close_comment_menus() {
        tx.instant();
        return true;
    }

    if s.pipeline_filters_open {
        if ev.key == rune::Key::Escape {
            s.close_pipeline_filters();
            tx.focus("pipeline-filters-toggle", false);
        }
        return true;
    }

    if s.pipeline_tree_menu {
        if ev.key == rune::Key::Escape {
            s.close_pipeline_tree_menu();
            tx.focus("pipeline-tree-menu", false);
        }
        return true;
    }

    if let Some(run) = s.pipeline_run_menu.as_ref().map(|run| run.id) {
        if ev.key == rune::Key::Escape {
            s.close_pipeline_run_menu();
            tx.focus(format!("pipeline-run-more-{run}"), false);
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

    if s.pr_review_sheet.is_some() {
        if ev.key == rune::Key::Escape {
            s.close_pr_review_sheet();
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

    if s.repo_file_commit.is_some() {
        if ev.key == rune::Key::Escape {
            s.close_repo_file_commit_form();
            return true;
        }
        return false;
    }

    if s.repo_edit_discard.is_some() {
        if ev.key == rune::Key::Escape {
            s.keep_repo_editing();
            return true;
        }
        return false;
    }

    if !pr_nav_blocked(s) && repo_editor_key(s, ev, tx) {
        return true;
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
    if !pr_nav_blocked(s) && HELP.matches_tx(ev, tx) {
        s.shortcuts_open = true;
        tx.focus_when_shown("shortcuts-close", false);
        return true;
    }
    if !pr_nav_blocked(s) && !tx.text_focused() && is_question_mark_key(ev) {
        s.shortcuts_open = true;
        tx.focus_when_shown("shortcuts-close", false);
        return true;
    }
    if !pr_nav_blocked(s) && SETTINGS.matches_tx(ev, tx) {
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
        if ev.key == rune::Key::Escape || is_question_mark_key(ev) || HELP.matches_tx(ev, tx) {
            s.shortcuts_open = false;
            tx.focus_when_shown("topbar-jump", false);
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

    if s.trigger.is_some()
        || s.confirm_cancel.is_some()
        || s.pipeline_queue_confirm.is_some()
        || s.org_form.open
    {
        if ev.key == rune::Key::Escape {
            s.close_trigger();
            s.confirm_cancel = None;
            s.cancel_pipeline_queue_status();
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

    if !pr_nav_blocked(s) && page_search_available(s) && SEARCH.matches_tx(ev, tx) {
        tx.focus("search", false);
        return true;
    }

    if !pr_nav_blocked(s) && ev.mods == rune::Mods::default() && SIDEBAR_FILTER.matches_tx(ev, tx) {
        if page_search_available(s) {
            tx.focus("search", false);
            return true;
        }
        if !s.sidebar_collapsed {
            tx.focus("sidebar-repo-filter", false);
            return true;
        }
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

    if s.screen == Screen::Repositories && s.selected_repo.is_some() {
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
        if page_search_available(s) && !s.page_search().text.is_empty() {
            s.clear_page_search();
            s.sync_current_history_search();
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
