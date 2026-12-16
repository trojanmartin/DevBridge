//! The in-file find bar shared by the diff viewer and the repository Files preview.
//!
//! `Cmd/Ctrl+F` takes over only while a file viewer is actually showing. Everything else keeps
//! the existing page-search behaviour. The bar sits under the existing file header, focuses its
//! field on open, and drives the shared [`FindState`] in `state.rs` / `explorer.rs`. Matching and
//! scrolling never read files, the database or the network.

use std::collections::HashMap;

use rune::{El, Tx, el, row, text};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit, TextInput};

use crate::find::{FindHit, FindHits};
use crate::icons;
use crate::model::Repo;
use crate::state::{DiffView, RepoFilesView, RepoMode, Screen, State};

/// The repository preview's only scroll viewport.
pub(crate) const REPO_SCOPE: &str = "repo-explorer-preview-scroll";
const REPO_HIT_PREFIX: &str = "repo-find-hit";

/// Which file viewer owns `Cmd/Ctrl+F` right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Diff,
    Repo(String),
}

/// Resolve the active file viewer. The changed-file tree, whole-file view and the Source
/// browser's file preview all show bounded file content in the code pane; the compact
/// changed-file drawer keeps the page behaviour because no file content is showing.
pub(crate) fn target(s: &State) -> Option<Target> {
    if s.diff_view_open()
        && let Some(view) = s.diff_view.as_ref()
        && !view.files_open
    {
        let source_preview = view.source_preview_selected()
            && view
                .source
                .as_ref()
                .and_then(|source| source.selected.as_deref())
                .and_then(|path| view.source.as_ref().map(|source| source.entry(path)))
                .flatten()
                .is_none_or(|entry| !entry.is_folder);
        let shows_content = if view.source_preview_selected() {
            source_preview
        } else {
            view.selected_change().is_some()
        };
        if shows_content {
            return Some(Target::Diff);
        }
    }
    if s.screen == Screen::Repositories
        && s.repo_mode == RepoMode::Files
        && s.repo_files_view == RepoFilesView::Browse
        && let Some(repo) = s.selected_repo_ref()
        && let Some(explorer) = s.repo_explorer(repo)
        && let Some(selected) = explorer.selected.as_deref()
        && explorer
            .entry(selected)
            .is_none_or(|entry| !entry.is_folder)
    {
        return Some(Target::Repo(repo.key()));
    }
    None
}

/// Open the find bar (or refocus an already open one). Opening with a retained query picks the
/// match nearest the current viewport and scrolls the file pane to it.
pub(crate) fn open(s: &mut State, target: Target, tx: &mut Tx) {
    match target {
        Target::Diff => {
            let Some(view) = s.diff_view.as_mut() else {
                return;
            };
            view.cancel_first_diff_scroll();
            let was_open = view.find.open;
            view.find.open = true;
            let hits = view.find_hits();
            if !was_open {
                view.find.sync(&hits.hits, hits.rows);
                view.pending_find_scroll = false;
            }
            let active = (!was_open).then(|| view.find_scroll_target()).flatten();
            tx.focus("diff-find-input", false);
            if let Some((scope, key)) = active {
                tx.scroll_center_in(scope, key);
            }
        }
        Target::Repo(key) => {
            let Some(explorer) = s.repo_explorer.get_mut(&key) else {
                return;
            };
            let was_open = explorer.find.open;
            explorer.find.open = true;
            let hits = explorer.find_hits();
            if !was_open {
                explorer.find.sync(&hits.hits, hits.rows);
            }
            let active = (!was_open)
                .then(|| explorer.find.active_key(&hits.hits, REPO_HIT_PREFIX))
                .flatten();
            tx.focus("repo-find-input", false);
            if let Some(key) = active {
                tx.scroll_center_in(REPO_SCOPE, key);
            }
        }
    }
}

/// Escape path for both viewers. Closing keeps the last query for reopening and blurs only when
/// focus actually sits inside that bar, so Escape never steals focus from unrelated controls.
pub(crate) fn close_open(s: &mut State, tx: &mut Tx) -> bool {
    if let Some(view) = s.diff_view.as_mut().filter(|view| view.find.open) {
        view.find.close();
        view.pending_find_scroll = false;
        if tx.focused().is_some_and(|key| key.starts_with("diff-find")) {
            tx.blur();
        }
        return true;
    }
    if s.screen == Screen::Repositories
        && s.repo_mode == RepoMode::Files
        && s.repo_files_view == RepoFilesView::Browse
        && let Some(key) = s.selected_repo_ref().map(|repo| repo.key())
        && let Some(explorer) = s.repo_explorer.get_mut(&key)
        && explorer.find.open
    {
        explorer.find.close();
        if tx.focused().is_some_and(|key| key.starts_with("repo-find")) {
            tx.blur();
        }
        return true;
    }
    false
}

/// Group matches by rendered line for one column (`0` = diff rows / single preview, `1` = split
/// Source). Cloning the bounded hit list keeps the render helpers independent of the store.
pub(crate) fn line_map(hits: &[FindHit], part: u8) -> HashMap<usize, Vec<FindHit>> {
    let mut map: HashMap<usize, Vec<FindHit>> = HashMap::new();
    for hit in hits.iter().filter(|hit| hit.part == part) {
        map.entry(hit.line).or_default().push(*hit);
    }
    map
}

pub(crate) fn diff_bar(k: &Kit, view: &DiffView, hits: &FindHits) -> El {
    let field = TextInput::new(&view.find.query)
        .label("Find in this file")
        .placeholder("Find in file…")
        .leading_icon(&icons::SEARCH)
        .clear_button()
        .width(None)
        .height(28.0)
        .on_edit(|s: &mut State| {
            &mut s
                .diff_view
                .as_mut()
                .expect("find bar lives in the diff view")
                .find
                .query
        })
        .on_change(diff_query_changed)
        .on_action(|s: &mut State, tx: &mut Tx| {
            if let Some(view) = s.diff_view.as_mut() {
                view.find.query = rune::TextEdit::default();
            }
            diff_query_changed(s, tx);
        })
        .on_key(|s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
            // A single-line field does not submit Shift+Enter, so route it here before the
            // field's own handling. Plain Enter still uses `on_submit`.
            if ev.key == rune::Key::Enter && ev.mods.shift {
                diff_step(s, false, tx);
                return true;
            }
            false
        })
        .on_submit(|s: &mut State, tx: &mut Tx| {
            let forward = !tx.mods().shift;
            diff_step(s, forward, tx);
        })
        .build(k)
        .key("diff-find-input");
    bar(
        k,
        "diff-find",
        field,
        view.find.status(&hits.hits),
        !hits.hits.is_empty(),
        |s: &mut State, tx: &mut Tx| diff_step(s, false, tx),
        |s: &mut State, tx: &mut Tx| diff_step(s, true, tx),
        |s: &mut State, tx: &mut Tx| {
            if let Some(view) = s.diff_view.as_mut() {
                view.find.close();
                view.pending_find_scroll = false;
            }
            tx.blur();
        },
    )
}

pub(crate) fn repo_bar(
    k: &Kit,
    repo: &Repo,
    explorer: &crate::explorer::RepoExplorerState,
    hits: &FindHits,
) -> El {
    let edit_key = repo.key();
    let change_key = edit_key.clone();
    let prev_key = edit_key.clone();
    let next_key = edit_key.clone();
    let submit_key = edit_key.clone();
    let shift_key = edit_key.clone();
    let action_key = edit_key.clone();
    let close_key = edit_key.clone();
    let field = TextInput::new(&explorer.find.query)
        .label("Find in this file")
        .placeholder("Find in file…")
        .leading_icon(&icons::SEARCH)
        .clear_button()
        .width(None)
        .height(28.0)
        .on_edit(move |s: &mut State| {
            &mut s
                .repo_explorer
                .entry(edit_key.clone())
                .or_default()
                .find
                .query
        })
        .on_change(move |s: &mut State, tx: &mut Tx| repo_query_changed(s, &change_key, tx))
        .on_action(move |s: &mut State, tx: &mut Tx| {
            if let Some(explorer) = s.repo_explorer.get_mut(&action_key) {
                explorer.find.query = rune::TextEdit::default();
            }
            repo_query_changed(s, &action_key, tx);
        })
        .on_key(move |s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.key == rune::Key::Enter && ev.mods.shift {
                repo_step(s, &shift_key, false, tx);
                return true;
            }
            false
        })
        .on_submit(move |s: &mut State, tx: &mut Tx| {
            let forward = !tx.mods().shift;
            repo_step(s, &submit_key, forward, tx);
        })
        .build(k)
        .key("repo-find-input");
    bar(
        k,
        "repo-find",
        field,
        explorer.find.status(&hits.hits),
        !hits.hits.is_empty(),
        move |s: &mut State, tx: &mut Tx| repo_step(s, &prev_key, false, tx),
        move |s: &mut State, tx: &mut Tx| repo_step(s, &next_key, true, tx),
        move |s: &mut State, tx: &mut Tx| {
            if let Some(explorer) = s.repo_explorer.get_mut(&close_key) {
                explorer.find.close();
            }
            tx.blur();
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn bar(
    k: &Kit,
    prefix: &str,
    field: El,
    count: String,
    enabled: bool,
    on_prev: impl Fn(&mut State, &mut Tx) + 'static,
    on_next: impl Fn(&mut State, &mut Tx) + 'static,
    on_close: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    row()
        .key(prefix)
        .w_full()
        .px(12.0)
        .py(5.0)
        .gap(6.0)
        .center_y()
        .fill(k.c.layer_02)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .child(el().grow(1.0).min_w(110.0).max_w(280.0).child(field))
        .child(
            text(count)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w(78.0)
                .truncate()
                .key(format!("{prefix}-count")),
        )
        .child(el().grow(1.0))
        .child(
            IconButton::new(&icons::ARROW_UP)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Previous match (Shift+Enter)")
                .disabled(!enabled)
                .on_press(on_prev)
                .build(k)
                .key(format!("{prefix}-prev")),
        )
        .child(
            IconButton::new(&icons::ARROW_DOWN)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Next match (Enter)")
                .disabled(!enabled)
                .on_press(on_next)
                .build(k)
                .key(format!("{prefix}-next")),
        )
        .child(
            IconButton::new(&icons::CLOSE)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Close find (Escape)")
                .on_press(on_close)
                .build(k)
                .key(format!("{prefix}-close")),
        )
}

fn diff_query_changed(s: &mut State, tx: &mut Tx) {
    let Some(view) = s.diff_view.as_ref() else {
        return;
    };
    if !view.find.open {
        return;
    }
    let hits = view.find_hits();
    let Some(view) = s.diff_view.as_mut() else {
        return;
    };
    view.cancel_first_diff_scroll();
    view.pending_find_scroll = false;
    view.find.sync(&hits.hits, hits.rows);
    let target = view.find_scroll_target();
    if let Some((scope, key)) = target {
        tx.scroll_center_in(scope, key);
    }
}

fn diff_step(s: &mut State, forward: bool, tx: &mut Tx) {
    let Some(view) = s.diff_view.as_ref() else {
        return;
    };
    if !view.find.open {
        return;
    }
    let hits = view.find_hits();
    let Some(view) = s.diff_view.as_mut() else {
        return;
    };
    view.cancel_first_diff_scroll();
    view.pending_find_scroll = false;
    view.find.step(&hits.hits, forward);
    let target = view.find_scroll_target();
    if let Some((scope, key)) = target {
        tx.scroll_center_in(scope, key);
    }
}

fn repo_query_changed(s: &mut State, key: &str, tx: &mut Tx) {
    let Some(explorer) = s.repo_explorer.get(key) else {
        return;
    };
    if !explorer.find.open {
        return;
    }
    let hits = explorer.find_hits();
    let Some(explorer) = s.repo_explorer.get_mut(key) else {
        return;
    };
    explorer.find.sync(&hits.hits, hits.rows);
    if let Some(active) = explorer.find.active_key(&hits.hits, REPO_HIT_PREFIX) {
        tx.scroll_center_in(REPO_SCOPE, active);
    }
}

fn repo_step(s: &mut State, key: &str, forward: bool, tx: &mut Tx) {
    let Some(explorer) = s.repo_explorer.get(key) else {
        return;
    };
    if !explorer.find.open {
        return;
    }
    let hits = explorer.find_hits();
    let Some(explorer) = s.repo_explorer.get_mut(key) else {
        return;
    };
    explorer.find.step(&hits.hits, forward);
    if let Some(active) = explorer.find.active_key(&hits.hits, REPO_HIT_PREFIX) {
        tx.scroll_center_in(REPO_SCOPE, active);
    }
}
