//! Pull-request diff workspace.
//!
//! The file list is prefetched with the PR detail and cached per PR; selecting a row lazily loads
//! just that file's two sides and renders a unified diff. Paired removed/added rows carry subtle
//! word-level highlights; long code lines wrap by default and can be unwrapped into a horizontal
//! viewport with fixed gutters. Whole file + Split renders Base and
//! Source side by side in one shared scroll; Unified keeps one selected side. Line-range threads
//! render inline under the rows they cover in both Diff and Whole file modes; general and
//! file-level comments live on the PR detail. The inline
//! reply composer is the only path that posts from the diff, and the thread actions are the only
//! path that changes a thread's status. Both wait for an explicit user action. Viewed marks are
//! app-local review state. The code scroll bar carries a bounded change map built from the loaded
//! rows, placed inside the track beside the thumb so the bar stays draggable.
//!
//! The workspace is a normal app location: the shell sidebar and the single topbar header stay.
//! Wide windows show the tree and the code side by side; compact windows are master-detail, with
//! the full-width file browser taking over until a file is chosen and the code taking it back.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use rune::{Color, El, ScrollSpec, SurfaceFit, TextHighlight, col, el, icon, rich, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, MediaViewer, Placement,
    ScrollBar, Select, SelectAppearance, Spinner, SplitPane, TextArea, TextInput, ViewerMode,
    headless, popover,
};

use super::components::*;
use super::find as find_ui;
use super::repos::compact_notice;
use crate::comments::{CommentSide, PrThread, ThreadStatus};
use crate::diff::{
    DiffChangeMarker, DiffLine, DiffLineKind, FileContent, FileDiff, FileSide, PrChange,
    change_map_markers, ignore_whitespace_lines,
};
use crate::explorer::{
    ExplorerRow, ExplorerRowStatus, MAX_PREVIEW_LINES, MAX_TREE_ENTRIES_PER_DIR, MAX_VISIBLE_ROWS,
    RepoExplorerState,
};
use crate::find::{FindAnchor, FindHit, FindHits};
use crate::icons;
use crate::model::relative_time;
use crate::state::{
    CommentSurface, DIFF_CODE_MIN_WIDTH, DIFF_FILES_WIDTH_MAX, DIFF_FILES_WIDTH_MIN,
    DiffColumnsDrag, DiffContentMode, DiffImagePreview, DiffImageSide, DiffImageSideState,
    DiffLayout, DiffLineSelection, DiffListMode, DiffView, MentionSurface, RepoMode, Screen, State,
};

/// Inline thread cards are capped per file; a heavily reviewed file offers "Show all" instead of
/// turning the diff into an unbounded wall of comments.
const INLINE_THREAD_CAP: usize = 24;
/// Padding under the code column so inline cards line up with the code, not the line-number gutter.
const INLINE_INDENT: f32 = 116.0;
/// The wide diff workspace splitter: 1 pt visible rule, 10 pt grab strip, and the first-frame
/// workspace estimate before the split has been measured once.
const DIFF_FILES_DIVIDER_WIDTH: f32 = 1.0;
const DIFF_FILES_SPLITTER_WIDTH: f32 = 10.0;
const DIFF_FILES_FALLBACK_SPAN: f32 = 1052.0;
/// Old/new split divider, grab strip, and first-frame code-width estimate. Wrapped layouts use
/// an overlay handle at the same divider position; unwrapped layouts use the kit `SplitPane`.
const DIFF_COLUMNS_DIVIDER_WIDTH: f32 = 1.0;
const DIFF_COLUMNS_HANDLE_SIZE: f32 = 10.0;
const DIFF_COLUMNS_FALLBACK_WIDTH: f32 = 650.0;
const DIFF_COLUMNS_SPLIT_STEP: f32 = 0.02;
const DIFF_COLUMNS_SPLIT_COARSE_STEP: f32 = 0.10;

/// The change map sits inside rune-kit's 14-point scroll-bar strip, beside the thumb rather than
/// over it. The map-bearing scroll bars draw a 4-point thumb (5 points under the pointer) 2 points
/// from the edge, leaving the inner 7 points free (right offsets 7..14); the thumb keeps its
/// colours, hover widening and 14-point drag target.
const CHANGE_MAP_RIGHT: f32 = 7.0;
const CHANGE_MAP_INSET: f32 = 2.0;
const CHANGE_MAP_WIDTH: f32 = 6.0;
const CHANGE_MAP_COLUMN_WIDTH: f32 = 2.5;
const CHANGE_MAP_GAP: f32 = 1.0;
/// A one-line change would otherwise round away on a long file. Cap the marker count separately
/// in [`crate::diff::MAX_CHANGE_MAP_MARKERS`] so these minima stay bounded.
const CHANGE_MAP_MIN_MARKER: f32 = 2.0;
/// The file header keeps one row on a wide code pane and splits into two rows below this width.
/// The queue-open repository diff and the compact window fall below it; the full-width PR diff
/// at 1360 stays single-row.
const NARROW_HEADER_WIDTH: f32 = 600.0;
/// Below this pane width the two-row header also uses icon-only content/layout segments so the
/// thread filter and every control fit without clipping.
const COMPACT_CONTROLS_WIDTH: f32 = 460.0;

/// The layout width of a scroll viewport from the previous frame. Rows that must keep the pane's
/// width while unwrapped code scrolls sideways (hunk headers, inline cards) use it; `None` on the
/// first frame simply falls back to the flow width.
fn pane_width(key: &str) -> Option<f32> {
    rune::memo::layout(key)
        .map(|rect| rect[2])
        .filter(|width| width.is_finite() && *width > 0.0)
}

/// The measured width of the wide diff workspace available to the changed-files and code panes.
/// The first frame before layout falls back to the nominal workspace width and settles on the
/// next frame from the split container itself.
fn diff_files_available() -> f32 {
    let span = pane_width("diff-files-split").unwrap_or(DIFF_FILES_FALLBACK_SPAN);
    (span - DIFF_FILES_DIVIDER_WIDTH).max(1.0)
}

/// One old/new split's drawn ratio, bounds and measured column widths. Wrapped rows, the
/// overlay handle, the header legend and the kit split all consume the same value so they clamp
/// to the same place and stay aligned when the files pane, repo queue or window resizes.
#[derive(Clone, Copy, Debug)]
struct DiffColumnsLayout {
    ratio: f32,
    lo: f32,
    hi: f32,
    available: f32,
    left_width: Option<f32>,
    right_width: Option<f32>,
}

fn diff_columns_layout(pref_ratio: f32, measured: Option<f32>) -> DiffColumnsLayout {
    let measured = measured.filter(|width| width.is_finite() && *width > 0.0);
    let measured_available = measured.map(|width| (width - DIFF_COLUMNS_DIVIDER_WIDTH).max(1.0));
    let available = measured_available
        .unwrap_or((DIFF_COLUMNS_FALLBACK_WIDTH - DIFF_COLUMNS_DIVIDER_WIDTH).max(1.0));
    let (lo, hi) = crate::state::diff_columns_bounds(available);
    let ratio = crate::state::clamp_diff_columns_ratio(pref_ratio, available);
    let left_width = measured_available.map(|available| available * ratio);
    let right_width = measured_available.map(|available| available * (1.0 - ratio));
    DiffColumnsLayout {
        ratio,
        lo,
        hi,
        available,
        left_width,
        right_width,
    }
}

/// The overlay divider for wrapped split layouts. It mirrors the kit split's drag, keyboard,
/// focus and separator semantics while the paired rows stay in one shared vertical scroll.
fn diff_columns_handle(k: &Kit, columns: DiffColumnsLayout) -> El {
    let available = columns.available;
    let total = available + DIFF_COLUMNS_DIVIDER_WIDTH;
    let boundary = columns.ratio * available + DIFF_COLUMNS_DIVIDER_WIDTH * 0.5;
    let handle_left = boundary - DIFF_COLUMNS_HANDLE_SIZE * 0.5;
    let left_frac = handle_left / total;
    el()
        .key("diff-columns-splitter")
        .role("separator")
        .orientation(rune::Orientation::Vertical)
        .label("Resize the old and new diff columns")
        .help(
            "Drag the divider, or focus it and use the arrow keys, to resize the old and new code columns",
        )
        .range_value(
            f64::from(columns.ratio),
            f64::from(columns.lo),
            f64::from(columns.hi),
        )
        .range_step(f64::from(DIFF_COLUMNS_SPLIT_STEP))
        .cursor(rune::Cursor::ResizeEw)
        .fill(rune::Color::TRANSPARENT)
        .pin_frac(Some(left_frac), Some(0.0), None, Some(0.0))
        .w(DIFF_COLUMNS_HANDLE_SIZE)
        .hit_slop_xy(hit_slop_to_min(DIFF_COLUMNS_HANDLE_SIZE), 0.0)
        .focusable(true)
        .focus_ring(2.0, -2.0, k.c.border_focus)
        .on_drag(move |s: &mut State, drag: &mut rune::Drag, tx: &mut rune::Tx| {
            match drag.phase {
                rune::Phase::Down => {
                    let start_ratio =
                        crate::state::clamp_diff_columns_ratio(s.diff_columns_ratio, available);
                    s.diff_columns_drag = Some(DiffColumnsDrag {
                        start_x: drag.window_point()[0],
                        start_ratio,
                        available,
                    });
                }
                rune::Phase::Move => {
                    if let Some(active) = s.diff_columns_drag {
                        let next = crate::state::clamp_diff_columns_ratio(
                            active.start_ratio
                                + (drag.window_point()[0] - active.start_x) / active.available,
                            active.available,
                        );
                        s.set_diff_columns_ratio(next);
                        s.save_diff_columns_ratio();
                        tx.instant();
                    } else {
                        tx.live_only();
                    }
                }
                rune::Phase::Up => {
                    if let Some(active) = s.diff_columns_drag.take() {
                        let next = crate::state::clamp_diff_columns_ratio(
                            active.start_ratio
                                + (drag.window_point()[0] - active.start_x) / active.available,
                            active.available,
                        );
                        s.set_diff_columns_ratio(next);
                        s.save_diff_columns_ratio();
                        tx.instant();
                    } else {
                        tx.live_only();
                    }
                }
            }
        })
        .on_key(move |s: &mut State, ev: &rune::KeyEvent, tx: &mut rune::Tx| {
            if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
                return false;
            }
            let (lo, hi) = crate::state::diff_columns_bounds(available);
            let current = crate::state::clamp_diff_columns_ratio(s.diff_columns_ratio, available);
            let step = if ev.mods.shift {
                DIFF_COLUMNS_SPLIT_COARSE_STEP
            } else {
                DIFF_COLUMNS_SPLIT_STEP
            };
            let next = match ev.key {
                rune::Key::Left => (current - step).clamp(lo, hi),
                rune::Key::Right => (current + step).clamp(lo, hi),
                rune::Key::Home => lo,
                rune::Key::End => hi,
                _ => return false,
            };
            if (next - current).abs() <= f32::EPSILON {
                tx.live_only();
                return true;
            }
            s.set_diff_columns_ratio(next);
            s.save_diff_columns_ratio();
            tx.instant();
            true
        })
        .on_set_value(move |s: &mut State, value: f64, tx: &mut rune::Tx| {
            if !value.is_finite() {
                tx.live_only();
                return;
            }
            let next = crate::state::clamp_diff_columns_ratio(value as f32, available);
            if (next - s.diff_columns_ratio).abs() > f32::EPSILON {
                s.set_diff_columns_ratio(next);
                s.save_diff_columns_ratio();
                tx.instant();
            } else {
                tx.live_only();
            }
        })
        .on_step(move |s: &mut State, steps: i32, tx: &mut rune::Tx| {
            let (lo, hi) = crate::state::diff_columns_bounds(available);
            let current = crate::state::clamp_diff_columns_ratio(s.diff_columns_ratio, available);
            let next = (current + steps as f32 * DIFF_COLUMNS_SPLIT_STEP).clamp(lo, hi);
            if (next - current).abs() > f32::EPSILON {
                s.set_diff_columns_ratio(next);
                s.save_diff_columns_ratio();
                tx.instant();
            } else {
                tx.live_only();
            }
        })
}

/// The pane width for the diff code viewport. Wrapping rows read the viewport only to keep full
/// width; unwrapped rows also need it so hunk headers and cards stop at the pane edge.
fn viewport_width(path: &str, wrap: bool) -> Option<f32> {
    (!wrap)
        .then(|| pane_width(&format!("diff-scroll-{path}")))
        .flatten()
}

/// Approximate advance of the kit's 12 pt mono face. Unwrapped content needs an explicit width: a
/// scroll viewport does not derive it from wrapped rows, and the widest line is capped at
/// [`crate::diff::MAX_LINE_CHARS`], so this stays bounded.
const MONO_ADVANCE: f32 = 7.4;
/// Unified gutter: two line numbers, the marker, the comment affordance and the row padding.
const UNIFIED_GUTTER: f32 = 130.0;

/// The widest line's character count, for the unwrapped content width.
fn widest_line_chars(lines: &[DiffLine]) -> usize {
    lines
        .iter()
        .map(|line| line.text.chars().count())
        .max()
        .unwrap_or(0)
}

/// The natural width of unwrapped code. Only computed while wrapping is off: a wrapped diff never
/// scrolls sideways and needs no explicit content width.
fn content_width(lines: &[DiffLine], wrap: bool) -> f32 {
    if wrap {
        return 0.0;
    }
    widest_line_chars(lines) as f32 * MONO_ADVANCE + UNIFIED_GUTTER
}

/// The natural width of one unwrapped plain-text side (the whole-file preview). The gutter is the
/// line number plus the changed-line glyph.
fn preview_content_width(text: &str) -> f32 {
    let widest = text
        .lines()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0) as f32;
    widest * MONO_ADVANCE + 70.0
}

/// Word highlights for the whole-file view, keyed by the line number that side displays. Only
/// added rows paint on the source side and only removed rows on the base side; a context line is
/// unchanged and has no intraline spans to begin with.
fn whole_file_intraline(
    k: &Kit,
    diff: Option<&FileDiff>,
    side: FileSide,
) -> Option<Rc<HashMap<u32, Vec<TextHighlight>>>> {
    let diff = diff.filter(|diff| !diff.binary && !diff.too_large && !diff.truncated)?;
    let mut map = HashMap::new();
    for line in &diff.lines {
        let number = match (side, line.kind) {
            (FileSide::Source, DiffLineKind::Added) => line.new_no,
            (FileSide::Base, DiffLineKind::Removed) => line.old_no,
            _ => None,
        };
        // The whole-file preview keeps tabs as typed while the diff row expands them. Their
        // byte offsets can differ, so a line with a tab keeps only the line-level tint.
        if line.text.contains('\t') {
            continue;
        }
        if let Some(number) = number
            && !line.intraline.is_empty()
        {
            map.insert(number, intraline_highlights(k, line));
        }
    }
    (!map.is_empty()).then(|| Rc::new(map))
}

/// Word-level changes drawn inside an added or removed line. The paint-only highlights leave the
/// line-level tint in place and never reshape the text, so cursors, find hits and selection copy
/// keep using the raw line.
fn intraline_highlights(k: &Kit, line: &DiffLine) -> Vec<TextHighlight> {
    let tone = match line.kind {
        DiffLineKind::Added => k.c.success.fg,
        DiffLineKind::Removed => k.c.danger.fg,
        _ => return Vec::new(),
    };
    let bg = k.alpha(tone, 0.20);
    line.intraline
        .iter()
        .filter(|span| span.start < span.end)
        .map(|span| {
            TextHighlight::new(span.start as usize..span.end as usize, bg)
                .pad(0.5)
                .vpad(0.0)
                .radius(2.0)
        })
        .collect()
}

/// Every paint-only highlight on one diff code line, in paint order: word changes first, then the
/// in-file find matches, so a match always wins over the subtle intraline tint.
fn line_highlights(
    k: &Kit,
    line: &DiffLine,
    find_hits: &[FindHit],
    find_active: Option<FindAnchor>,
) -> Vec<TextHighlight> {
    let mut highlights = intraline_highlights(k, line);
    highlights.extend(find_highlights(k, find_hits, find_active, "diff-find-hit"));
    highlights
}

/// A row in an app popover menu. The row keeps the diff toolbar's stable key and exposes a
/// menuitem/menuitemcheckbox role, with the check (or its empty slot) trailing the label.
#[allow(clippy::too_many_arguments)]
fn diff_menu_row(
    k: &Kit,
    key: impl Into<String>,
    label: impl Into<String>,
    mark: Option<bool>,
    radio: bool,
    disabled: bool,
    help: &'static str,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    let key = key.into();
    let label = label.into();
    let fg = if disabled {
        k.c.text_faint
    } else {
        k.c.text_base
    };
    let visual = row()
        .w_full()
        .h(28.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.sm)
        .opacity(if disabled { 0.48 } else { 1.0 })
        .child(
            text(label.clone())
                .font(k.ty.ui)
                .color(fg)
                .grow(1.0)
                .truncate(),
        )
        .child(if mark == Some(true) {
            icon_el(&icons::CHECK, 14.0, k.c.icon_accent)
        } else {
            el().size(14.0, 14.0)
        });
    let mut item = headless::MenuItem::new(key.clone(), label)
        .visual(visual)
        .disabled(disabled)
        .help(help);
    if let Some(on) = mark {
        item = if radio {
            item.radio(on)
        } else {
            item.checked(on)
        };
    }
    let row = item.build_menu_item(key, mark == Some(true));
    if disabled {
        return row;
    }
    let press = Rc::new(on_press);
    let pointer = press.clone();
    let keyboard = press;
    k.interactive(row)
        .on_press(move |s: &mut State| pointer(s))
        .on_key(
            move |s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
                if ev.key == rune::Key::Enter
                    || matches!(&ev.key, rune::Key::Text(text) if text == " ")
                {
                    keyboard(s);
                    true
                } else {
                    false
                }
            },
        )
}

/// The shared menu body. Up/Down/Home/End move focus between the keyed rows; Enter activates the
/// focused row, and Escape or an outside press closes the modal popover.
fn diff_menu_body(key: &str, label: &str, width: f32, rows: Vec<El>, order: Vec<String>) -> El {
    let order: Rc<Vec<String>> = Rc::new(order);
    let key = key.to_string();
    let label = label.to_string();
    col()
        .key(key)
        .w(width)
        .padding(4.0)
        .gap(1.0)
        .role("menu")
        .label(label)
        .children(rows)
        .on_key(
            move |_: &mut State, ev: &rune::KeyEvent, tx: &mut rune::Tx| {
                if ev.mods != rune::Mods::default() {
                    return false;
                }
                let focused = tx.focused();
                let current =
                    focused.and_then(|focused| order.iter().position(|key| key == focused));
                let target = match ev.key {
                    rune::Key::Down => match current {
                        Some(index) => order.get((index + 1) % order.len()),
                        None => order.first(),
                    },
                    rune::Key::Up => match current {
                        Some(index) => order.get((index + order.len() - 1) % order.len()),
                        None => order.last(),
                    },
                    rune::Key::Home => order.first(),
                    rune::Key::End => order.last(),
                    _ => None,
                };
                let Some(target) = target else {
                    return false;
                };
                tx.focus(target.clone(), true);
                true
            },
        )
}

/// Mount one open toolbar menu as an anchored modal popover in the shared layer list.
fn push_diff_menu(
    k: &Kit,
    anchor: &str,
    body: El,
    close: impl Fn(&mut State) + 'static,
    layers: &mut Vec<El>,
) {
    layers.push(popover::anchored(
        k,
        popover::raised(k, body, k.radius.md).modal(true, close),
        anchor,
        Placement::BottomEnd,
        6.0,
    ));
}

fn menu_separator(k: &Kit) -> El {
    el().w_full()
        .h(1.0)
        .my(3.0)
        .fill(k.c.border_muted)
        .a11y_hidden()
}

/// The diff workspace fills the remaining height of the PR shell. Its tree, code viewport and
/// file browser scroll independently; the parent bounds the card.
pub fn page(s: &State, k: &Kit, compact: bool, layers: &mut Vec<El>) -> El {
    let Some(view) = &s.diff_view else {
        return el();
    };
    let source_preview = source_preview_selected(view);
    let has_file = view.selected_change().is_some() || source_preview;
    // The repository diff workspace can open a pull-request queue beside the code. That leaves
    // far less width than the window suggests, so the file header uses its two-row layout there
    // even at the wide window size.
    let queue_open = s.screen == Screen::Repositories
        && s.repo_mode == RepoMode::PullRequests
        && !s.repo_pr_list_collapsed;
    // Compact layouts use two full-width panes: the file browser or the code, never two cramped
    // side-by-side columns. A chosen file brings the code back; Files brings the tree back.
    let list_primary = compact && (view.files_open || !has_file);
    let body = if compact {
        let mut body = row().w_full().grow(1.0).min_h(0.0);
        if list_primary {
            body = body.child(file_list(k, view, None, has_file, true));
        } else {
            body = body.child(file_panel(s, k, view, compact, queue_open, layers));
        }
        body
    } else {
        let available = diff_files_available();
        let ratio = (s.diff_files_width / available).clamp(0.0, 1.0);
        let min_second = (available - DIFF_FILES_WIDTH_MAX).max(DIFF_CODE_MIN_WIDTH);
        let panel = file_panel(s, k, view, compact, queue_open, layers);
        let split = SplitPane::horizontal(
            ratio,
            file_list(k, view, None, false, true),
            panel,
        )
        .key("diff-files-split")
        .handle_key("diff-files-splitter")
        .label("Resize the changed-files pane")
        .help("Drag the divider, or focus it and use the arrow keys, to resize the changed-files list")
        .min_sizes(DIFF_FILES_WIDTH_MIN, min_second)
        .divider_width(DIFF_FILES_DIVIDER_WIDTH)
        .divider_color(k.c.border_base)
        .active_color(k.c.border_focus)
        .handle_size(DIFF_FILES_SPLITTER_WIDTH)
        .handle_hit_slop(hit_slop_to_min(DIFF_FILES_SPLITTER_WIDTH))
        .tab_stop(true)
        .step(DIFF_COLUMNS_SPLIT_STEP, DIFF_COLUMNS_SPLIT_COARSE_STEP)
        .on_change(move |s: &mut State, ratio: f32| {
            s.set_diff_files_width(ratio * available);
            s.save_diff_files_width();
        })
        .build(k);
        row().w_full().grow(1.0).min_h(0.0).child(split)
    };

    let mut workspace = card(k)
        .key("diff-workspace")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(0.0);
    // The scope bar also hosts the review cluster, so it stays present for changed-file browsing
    // even before the iteration list arrives.
    workspace = workspace.child(update_scope_controls(s, k, view, layers));
    col()
        .key("diff-view")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .focusable(true)
        .no_focus_ring()
        .child(workspace.child(body))
}

/// The right-side file view controls: the permanent Diff / Whole file pair and one View menu for
/// the layout, wrapping and whitespace options. The file header repeats this cluster in a second
/// row so it stays legible and right-aligned at the 1040x680 minimum. `change` is `None` for
/// source previews, which have no diff sides.
fn view_controls(
    k: &Kit,
    view: &DiffView,
    change: Option<&PrChange>,
    icon_only: bool,
    layers: &mut Vec<El>,
) -> El {
    if change.is_some_and(|change| crate::diff::is_image_path(&change.path)) {
        return row()
            .key("diff-view-controls")
            .gap(8.0)
            .center_y()
            .child(
                text("Image")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted)
                    .key("diff-image-badge"),
            )
            .child(
                text("Before and after")
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            );
    }
    let split_available = change.is_none_or(PrChange::split_available);
    // One-sided files always render unified, so Unified reads as selected even when the view's
    // remembered layout is Split. The remembered value stays untouched for two-sided files.
    let split_selected = split_available && view.diff_layout == DiffLayout::SideBySide;
    let trigger = Button::new("View options")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .expanded(view.view_menu_open)
        .help("Choose layout, wrapping and whitespace options")
        .on_press(|s: &mut State, tx: &mut rune::Tx| {
            s.open_diff_view_menu();
            tx.focus_when_shown("diff-layout-unified", true);
        })
        .build(k)
        .key("diff-view-menu");
    if view.view_menu_open {
        let rows = vec![
            diff_menu_row(
                k,
                "diff-layout-unified",
                "Unified",
                Some(!split_selected),
                true,
                false,
                "Show old and new code in one column",
                |s: &mut State| {
                    s.set_diff_layout(DiffLayout::Unified);
                    s.close_diff_view_menu();
                },
            ),
            diff_menu_row(
                k,
                "diff-layout-split",
                "Split",
                Some(split_selected),
                true,
                !split_available,
                if split_available {
                    "Show old and new code side by side"
                } else {
                    "Split view is not available for added or deleted files"
                },
                |s: &mut State| {
                    s.set_diff_layout(DiffLayout::SideBySide);
                    s.close_diff_view_menu();
                },
            ),
            menu_separator(k),
            diff_menu_row(
                k,
                "diff-wrap-toggle",
                "Wrap long lines",
                Some(view.wraps()),
                false,
                false,
                "Wrap long code lines inside the pane",
                |s: &mut State| {
                    s.toggle_diff_wrap();
                    s.close_diff_view_menu();
                },
            ),
            diff_menu_row(
                k,
                "diff-ignore-whitespace",
                "Ignore whitespace",
                Some(view.ignore_whitespace),
                false,
                false,
                "Ignore whitespace-only changes",
                |s: &mut State| {
                    s.toggle_ignore_whitespace();
                    s.close_diff_view_menu();
                },
            ),
        ];
        let mut order = vec!["diff-layout-unified".to_string()];
        if split_available {
            order.push("diff-layout-split".to_string());
        }
        order.push("diff-wrap-toggle".to_string());
        order.push("diff-ignore-whitespace".to_string());
        let body = diff_menu_body("diff-view-menu-card", "View options", 210.0, rows, order);
        push_diff_menu(
            k,
            "diff-view-menu",
            body,
            |s: &mut State| s.close_diff_view_menu(),
            layers,
        );
    }
    row()
        .key("diff-view-controls")
        .gap(6.0)
        .center_y()
        .child(content_mode_controls(k, view, icon_only))
        .child(trigger)
}

/// The compact changed-file shortcut shown in the code header on small windows.
fn files_toggle(k: &Kit) -> El {
    IconButton::new(&icons::FOLDER)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Browse changed files")
        .help("Browse changed files")
        .on_press(|s: &mut State| s.toggle_diff_files())
        .build(k)
        .key("diff-files-toggle")
}

/// The visible in-file find affordance shared by the diff/whole-file header and source preview.
fn diff_find_button(k: &Kit) -> El {
    IconButton::new(&icons::SEARCH)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Find in this file")
        .help(format!(
            "Find in this file contents ({})",
            super::shortcut_label("mod+f")
        ))
        .on_press(|s: &mut State, tx: &mut rune::Tx| {
            find_ui::open(s, find_ui::Target::Diff, tx);
        })
        .build(k)
        .key("diff-find-open")
}

/// A read-only file at the source commit is previewed instead of a changed-file diff. Compact
/// layouts must show that preview, not fall back to the tree as the primary pane.
fn source_preview_selected(view: &DiffView) -> bool {
    view.list_mode == DiffListMode::Source
        && view
            .source
            .as_ref()
            .and_then(|source| source.selected.as_deref())
            .is_some_and(|path| view.change_for_source_path(path).is_none())
}

/// The push/update scope chooser. Chips keep the control inline and scrollable without another
/// popover layer; `All changes` restores the full PR diff and each `Update N` compares that
/// iteration with the previous push.
fn update_scope_controls(s: &State, k: &Kit, view: &DiffView, layers: &mut Vec<El>) -> El {
    let mut options = vec!["All changes".to_string()];
    let mut details = vec![Some("Every change in the pull request".to_string())];
    for iteration in view.iterations.iter().rev() {
        options.push(format!("Update {}", iteration.id));
        details.push(Some(format!(
            "source {}, {}",
            short_commit(&iteration.source_commit),
            relative_time(&iteration.created)
        )));
    }
    let current = view
        .selected_update
        .map(|update| format!("Update {update}"))
        .unwrap_or_else(|| "All changes".to_string());
    let mut row_el = row().w_full().gap(8.0).center_y().flex_wrap();
    if !view.iterations.is_empty() || view.selected_update.is_some() {
        row_el = row_el
            .child(
                text("Diff for")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .pr(2.0),
            )
            .child(
                Select::new("diff-update-scope", &options)
                    .appearance(SelectAppearance::Field)
                    .width(220.0)
                    .label("Diff scope")
                    .details(&details)
                    .current(Some(&current))
                    .open(view.update_select_open)
                    .on_toggle(|s: &mut State| s.toggle_diff_update_select_open())
                    .on_close(|s: &mut State| s.set_diff_update_select_open(false))
                    .on_choose(|s: &mut State, label: &str, _: &mut rune::Tx| {
                        let update = label
                            .strip_prefix("Update ")
                            .and_then(|id| id.trim().parse::<i32>().ok());
                        s.select_diff_update(update);
                    })
                    .build(k, layers),
            );
    }
    row_el = row_el.child(el().grow(1.0));
    // The comment filter is the same per-PR segmented control and Show system toggle as the
    // Overview, so counts and active state match across tabs and stay reachable in Source mode.
    let show_system = s.pr_comments_show_system;
    let counts = crate::comments::thread_filter_counts(
        view.threads.threads(),
        view.me_unique.as_deref().or(s.signed_in_unique_name()),
        show_system,
    );
    let system_count = view
        .threads
        .threads()
        .filter(|thread| thread.is_system())
        .count();
    row_el = row_el.child(super::prs::pr_thread_filter_control(
        k,
        counts,
        s.pr_thread_filter,
        "diff-thread-filter-",
        false,
        |s: &mut State, filter| {
            s.set_diff_thread_filter(filter);
            s.show_diff_comments();
        },
    ));
    if system_count > 0 {
        row_el = row_el.child(
            text_action(
                k,
                if show_system {
                    "Hide system"
                } else {
                    "Show system"
                },
                k.c.text_muted,
                |s: &mut State| s.toggle_pr_comments_system(),
            )
            .key("diff-comments-toggle-system")
            .help(if show_system {
                "Hide automatic Azure DevOps activity comments"
            } else {
                "Show automatic Azure DevOps activity comments"
            }),
        );
    }
    if view.update_loading {
        row_el = row_el.child(Spinner::new().size(11.0).build(k).key("diff-scope-loading"));
    }
    // Review-workspace chrome lives on the full-width scope bar so the changed-file tree header
    // stays a calm list header at 1360, where the pane is only ~340 points wide. It stays
    // reachable in Source mode and at compact widths.
    row_el = row_el.child(review_controls(k, view, view.unreviewed_count(), layers));
    let mut bar = col()
        .key("diff-scope-bar")
        .w_full()
        .gap(4.0)
        .px(12.0)
        .py(5.0)
        .child(row_el);
    if let Some(error) = &view.update_error {
        bar = bar.child(
            banner(k, Tone::Danger, "Could not load this update", error, None)
                .key("diff-scope-error"),
        );
    }
    bar
}

fn file_list(k: &Kit, view: &DiffView, width: Option<f32>, show_back: bool, _primary: bool) -> El {
    let changed_mode = view.list_mode == DiffListMode::Changed;
    let visible = view.visible_files();
    let filtered = !view.filter.text.trim().is_empty();

    let mut title = row().w_full().center_y().gap(4.0);
    if changed_mode {
        title = title
            .child(section_label(k, "Changed files"))
            .child(list_mode_controls(k, view))
            .child(el().grow(1.0))
            .child(
                text(format!(
                    "{}/{} viewed",
                    view.viewed_count(),
                    view.total_files()
                ))
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .key("diff-files-viewed")
                .help(match view.selected_update {
                    Some(update) => format!("Viewed files in this update (Update {update})"),
                    None => "Viewed files in this pull request".to_string(),
                }),
            );
    } else {
        let commit = view.short_source_commit().unwrap_or("source");
        title = title
            .child(section_label(k, "Source files"))
            .child(
                text(format!("@ {commit}"))
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            )
            .child(list_mode_controls(k, view))
            .child(el().grow(1.0));
    }
    if show_back {
        title = title.child(
            Button::new("Back to file")
                .variant(ButtonVariant::GhostMuted)
                .icon(&icons::CHEVRON_LEFT)
                .control_size(ControlSize::Small)
                .help("Return to the selected file (Escape)")
                .on_press(|s: &mut State| s.close_diff_files())
                .build(k)
                .key("diff-files-close"),
        );
    }
    let mut header = col().w_full().padding(12.0).gap(8.0).child(title);
    if changed_mode {
        // This is the only editable binding for `DiffView.filter`. The topbar hides its
        // changed-file field while the diff is open so two inputs never edit the same TextEdit.
        header = header.child(
            TextInput::new(&view.filter)
                .label("Search changed files")
                .placeholder("Search files…")
                .leading_icon(&icons::SEARCH)
                .clear_button()
                .width(None)
                .height(30.0)
                .on_edit(|s: &mut State| &mut s.diff_view.as_mut().expect("diff view open").filter)
                .on_action(|s: &mut State, _: &mut rune::Tx| {
                    if let Some(view) = s.diff_view.as_mut() {
                        view.filter = rune::TextEdit::default();
                    }
                })
                .build(k)
                .key("diff-file-search"),
        );
        if filtered || view.hide_viewed || view.displayed_file_count() != view.total_files() {
            header = header.child(
                row().w_full().center_y().child(
                    text(format!("{} shown", view.displayed_file_count()))
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .key("diff-files-shown"),
                ),
            );
        }
        if view.selected_hidden() {
            header = header.child(selected_hidden_hint(k));
        }
    } else {
        // Source mode keeps an explicit file search in the browser header, just like the
        // changed-file tree, so switching to All files never removes the field. The source tree
        // filters and highlights from the same `source.search` binding.
        if let Some(source) = &view.source {
            header = header.child(
                TextInput::new(&source.search)
                    .label("Search source files")
                    .placeholder("Search loaded folders…")
                    .leading_icon(&icons::SEARCH)
                    .clear_button()
                    .width(None)
                    .height(30.0)
                    .on_edit(|s: &mut State| {
                        &mut s
                            .diff_view
                            .as_mut()
                            .expect("diff view open")
                            .source
                            .as_mut()
                            .expect("source browser open")
                            .search
                    })
                    .on_action(|s: &mut State, _: &mut rune::Tx| {
                        if let Some(source) =
                            s.diff_view.as_mut().and_then(|view| view.source.as_mut())
                        {
                            source.search = rune::TextEdit::default();
                        }
                    })
                    .build(k)
                    .key("diff-source-search"),
            );
            let query = source.search.text.trim();
            if !query.is_empty() {
                header = header.child(
                    row().w_full().center_y().child(
                        text(format!(
                            "{} shown",
                            source.visible_rows_matching(query).rows.len()
                        ))
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .key("diff-source-shown"),
                    ),
                );
            }
        }
    }

    let mut panel = col().key("diff-file-list").h_full().min_h(0.0);
    panel = match width {
        Some(width) => panel.w(width),
        None => panel.w_full(),
    };
    panel = panel.child(header);
    if changed_mode && let Some(error) = &view.error {
        panel = panel.child(
            banner(k, Tone::Danger, "Could not load changed files", error, None)
                .mx(12.0)
                .mt(8.0),
        );
    }
    let body = if changed_mode {
        highlight_filter_matches(
            changed_tree_body(k, view, &visible, filtered),
            k,
            &[view.filter.text.as_str()],
            "filter-hit-diff-files",
        )
    } else {
        highlight_filter_matches(
            source_tree_body(k, view),
            k,
            &[view
                .source
                .as_ref()
                .map(|source| source.search.text.as_str())
                .unwrap_or("")],
            "filter-hit-diff-source",
        )
    };
    panel.child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(12.0)
            .child(body)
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

/// The compact Review control on the full-width diff scope bar: a primary press jumps to the next
/// unreviewed file and an attached chevron opens the review options menu. The tree header stays a
/// calm list header; all review chrome lives here.
fn review_controls(k: &Kit, view: &DiffView, remaining: usize, layers: &mut Vec<El>) -> El {
    let next_label = if remaining == 0 {
        "All reviewed".to_string()
    } else {
        format!("Next unreviewed ({remaining})")
    };
    let trigger = IconButton::new(&icons::CHEVRON_DOWN)
        .variant(IconButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .expanded(view.review_menu_open)
        .help(if view.review_menu_open {
            "Hide review options"
        } else {
            "Review options"
        })
        .on_press(|s: &mut State, tx: &mut rune::Tx| {
            s.open_diff_review_menu();
            tx.focus_when_shown("diff-hide-viewed", true);
        })
        .build(k)
        .key("diff-review-menu");
    if view.review_menu_open {
        let rows = vec![
            diff_menu_row(
                k,
                "diff-hide-viewed",
                "Hide viewed",
                Some(view.hide_viewed),
                false,
                false,
                "Hide viewed files from the changed-file tree",
                |s: &mut State| {
                    s.toggle_diff_hide_viewed();
                    s.close_diff_review_menu();
                },
            ),
            diff_menu_row(
                k,
                "diff-auto-advance",
                "Auto-advance",
                Some(view.auto_advance),
                false,
                false,
                "Select the next unreviewed file after marking this one viewed",
                |s: &mut State| {
                    s.toggle_diff_auto_advance();
                    s.close_diff_review_menu();
                },
            ),
            menu_separator(k),
            diff_menu_row(
                k,
                "diff-mark-all-viewed",
                "Mark all PR files viewed",
                None,
                false,
                false,
                "Mark every changed file in this pull request as viewed, including files outside this update scope",
                |s: &mut State| {
                    s.mark_all_diff_viewed();
                    s.close_diff_review_menu();
                },
            ),
            diff_menu_row(
                k,
                "diff-reset-viewed",
                "Reset PR viewed marks",
                None,
                false,
                false,
                "Clear every viewed mark for this pull request, including files outside this update scope",
                |s: &mut State| {
                    s.reset_diff_viewed();
                    s.close_diff_review_menu();
                },
            ),
        ];
        let body = diff_menu_body(
            "diff-review-menu-card",
            "Review options",
            210.0,
            rows,
            vec![
                "diff-hide-viewed".to_string(),
                "diff-auto-advance".to_string(),
                "diff-mark-all-viewed".to_string(),
                "diff-reset-viewed".to_string(),
            ],
        );
        push_diff_menu(
            k,
            "diff-review-menu",
            body,
            |s: &mut State| s.close_diff_review_menu(),
            layers,
        );
    }
    row()
        .gap(2.0)
        .center_y()
        .child(
            Button::new(next_label)
                .variant(ButtonVariant::Ghost)
                .icon(&icons::ARROW_DOWN)
                .control_size(ControlSize::Small)
                .disabled(remaining == 0)
                .help(if remaining == 0 {
                    "Every changed file is marked viewed"
                } else {
                    "Jump to the next file that still needs review (N)"
                })
                .on_press(|s: &mut State| {
                    s.select_next_unreviewed_diff_file();
                })
                .build(k)
                .key("diff-next-unreviewed"),
        )
        .child(trigger)
}

/// The selected file is still open in the detail pane but hidden from the tree by the reviewed
/// filter. Keeping the detail avoids yanking code away; the hint offers an explicit way back.
fn selected_hidden_hint(k: &Kit) -> El {
    row()
        .w_full()
        .center_y()
        .gap(6.0)
        .child(
            text("Selected file is hidden")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .grow(1.0),
        )
        .child(
            text_action(k, "Show viewed", k.c.text_accent, |s: &mut State| {
                s.set_diff_hide_viewed(false)
            })
            .key("diff-selected-hidden-show")
            .help("Show viewed files again"),
        )
        .key("diff-selected-hidden-hint")
}

fn changed_tree_body(k: &Kit, view: &DiffView, visible: &[&PrChange], filtered: bool) -> El {
    let tree = view.changed_tree();
    let mut list = col().w_full().gap(1.0).py(4.0);
    if tree.rows.is_empty() {
        list = list.child(
            text(if view.loading_files {
                "Loading changed files…"
            } else if filtered {
                "No changed files match this filter."
            } else {
                "This pull request has no changed files."
            })
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .padding(16.0)
            .key(if filtered {
                "diff-files-no-match"
            } else {
                "diff-files-tree-empty"
            }),
        );
    } else {
        for row in &tree.rows {
            if row.is_folder {
                list = list.child(changed_folder_row(k, view, row));
            } else if let Some(index) = row.file_index
                && let Some(change) = view.files.get(index)
            {
                list = list.child(changed_file_row(k, view, change, row.depth));
            }
        }
        if tree.truncated {
            list = list.child(
                text(format!(
                    "Showing the first {} rows. Collapse folders or filter to narrow the tree.",
                    crate::diff::MAX_CHANGED_TREE_ROWS
                ))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .padding(12.0),
            );
        } else if visible.len() > tree.rows.iter().filter(|row| !row.is_folder).count() {
            list = list.child(
                text("Files inside collapsed folders are hidden.")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .padding(12.0),
            );
        }
    }
    list
}

fn changed_folder_row(k: &Kit, view: &DiffView, item: &crate::diff::ChangedTreeRow) -> El {
    let path = item.path.clone();
    let files: Vec<&PrChange> = view
        .files
        .iter()
        .filter(|change| {
            !change.is_folder && crate::diff::folder_contains_path(&item.path, &change.path)
        })
        .collect();
    let total = files.len();
    let viewed = total > 0 && files.iter().all(|change| view.is_viewed(&change.path));
    let help = if item.expanded {
        format!("Collapse {} ({} changed files)", item.path, item.file_count)
    } else {
        format!("Expand {} ({} changed files)", item.path, item.file_count)
    };
    let toggle_path = item.path.clone();
    let viewed_toggle = k
        .interactive(checkbox(k, viewed))
        .key(format!("diff-folder-viewed-{}", item.path))
        .help(if viewed {
            format!(
                "Mark all {} changed files under this folder unviewed",
                total
            )
        } else {
            format!("Mark all {} changed files under this folder viewed", total)
        })
        .focusable(false)
        .preserve_focus_on_press(true)
        .on_press(move |s: &mut State| s.toggle_diff_folder_viewed(&toggle_path));
    let line = row()
        .w_full()
        .min_h(28.0)
        .pl(6.0 + item.depth as f32 * 12.0)
        .pr(6.0)
        .gap(5.0)
        .center_y()
        .radius(k.radius.sm)
        .fill(if item.expanded {
            k.c.layer_02
        } else {
            Color::TRANSPARENT
        })
        .child(viewed_toggle)
        .child(
            icon(
                if item.expanded {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                9.0,
            )
            .color(k.c.icon_faint),
        )
        .child(icon(&icons::FOLDER, 13.0).color(k.c.icon_faint))
        .child(
            text(item.name.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_muted)
                .grow(1.0)
                .truncate()
                .help(item.path.clone()),
        )
        .child(
            text(item.file_count.to_string())
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    k.interactive(line)
        .key(format!("diff-folder-{}", item.path))
        .help(help)
        .on_press(move |s: &mut State| s.toggle_diff_folder(&path))
}

fn changed_file_row(k: &Kit, view: &DiffView, change: &PrChange, depth: usize) -> El {
    let selected = view.selected.as_deref() == Some(change.path.as_str());
    let viewed = view.is_viewed(&change.path);
    let tone = change_tone(change);
    let path = change.display_path();
    let mut stats_row = row().gap(5.0).center_y();
    let comment_count = view.file_comment_count(path);
    if comment_count > 0 {
        stats_row = stats_row.child(
            row()
                .gap(3.0)
                .center_y()
                .child(icon_el(&icons::COMMENT, 11.0, k.c.icon_accent))
                .child(
                    text(comment_count.to_string())
                        .font(k.ty.small_medium)
                        .color(k.c.icon_accent),
                ),
        );
    }
    if let Some(diff) = view
        .file_cache
        .get(&change.path)
        .filter(|diff| !diff.binary && !diff.too_large && diff.has_changes())
    {
        stats_row = stats_row
            .child(
                text(format!("+{}", diff.additions))
                    .font(k.ty.small)
                    .color(k.c.success.fg),
            )
            .child(
                text(format!("−{}", diff.deletions))
                    .font(k.ty.small)
                    .color(k.c.danger.fg),
            );
    } else {
        stats_row = stats_row.child(
            text(change.change_label())
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    let toggle_path = change.path.clone();
    let viewed_toggle = k
        .interactive(checkbox(k, viewed))
        .key(format!("diff-viewed-{}", change.path))
        .help(if viewed {
            format!("Mark this file unviewed ({})", super::shortcut_label("v"))
        } else {
            format!("Mark this file viewed ({})", super::shortcut_label("v"))
        })
        .on_press(move |s: &mut State| s.toggle_diff_viewed(&toggle_path));
    let fill = if selected {
        k.c.bg_accent.alpha(0.1)
    } else if viewed {
        k.c.layer_02
    } else {
        Color::TRANSPARENT
    };
    let line = row()
        .w_full()
        .min_h(30.0)
        .pl(6.0 + depth as f32 * 12.0)
        .pr(6.0)
        .gap(5.0)
        .center_y()
        .radius(k.radius.sm)
        .fill(fill)
        .child(viewed_toggle)
        .child(
            text(change.label())
                .font(k.ty.small_medium)
                .color(tone_fg(k, tone).alpha(if viewed { 0.55 } else { 1.0 }))
                .w(12.0)
                .center(),
        )
        .child(
            text(
                path.rsplit_once('/')
                    .map_or(path, |(_, name)| name)
                    .to_string(),
            )
            .font(k.ty.ui)
            .color(if selected {
                k.c.text_base
            } else if viewed {
                k.c.text_muted.alpha(0.82)
            } else {
                k.c.text_muted
            })
            .grow(1.0)
            .truncate(),
        )
        .child(stats_row);
    let help = change.old_path().map_or_else(
        || format!("{path} ({})", change.change_label()),
        |old| format!("{path} ({} from {old})", change.change_label()),
    );
    let path = change.path.clone();
    k.interactive(line)
        .key(format!("diff-file-{}", change.path))
        .help(help)
        .on_press(move |s: &mut State| s.select_diff_file(path.clone()))
}

fn source_tree_body(k: &Kit, view: &DiffView) -> El {
    let Some(source) = &view.source else {
        return compact_notice(
            k,
            "Source browser unavailable",
            "Switch to Source again once the pull request is loaded.",
        )
        .key("diff-source-unavailable");
    };
    let query = source.search.text.trim().to_ascii_lowercase();
    let tree = source.visible_rows_matching(&query);
    let root = source.root();
    if source.reference.is_none() {
        return compact_notice(
            k,
            "No source commit",
            "This pull request has no source commit to browse.",
        )
        .key("diff-source-no-commit");
    }
    if root.is_none() || root.is_some_and(|root| root.loading && root.entries.is_empty()) {
        return row()
            .w_full()
            .padding(14.0)
            .gap(9.0)
            .center_y()
            .key("diff-source-loading")
            .child(Spinner::new().size(13.0).build(k))
            .child(
                text("Loading source files…")
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            );
    }
    if let Some(error) = root.and_then(|root| root.error.as_deref())
        && root.is_some_and(|root| root.entries.is_empty())
    {
        return col()
            .w_full()
            .padding(10.0)
            .gap(8.0)
            .key("diff-source-error")
            .child(banner(
                k,
                Tone::Danger,
                "Could not load source files",
                error,
                None,
            ))
            .child(
                Button::new("Retry")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| s.refresh_diff_source())
                    .build(k)
                    .key("diff-source-retry"),
            );
    }
    if root.is_some_and(|root| root.loaded && root.entries.is_empty()) {
        return compact_notice(
            k,
            "This commit is empty",
            "There are no files at the source commit.",
        )
        .key("diff-source-empty");
    }
    if !query.is_empty() && tree.rows.is_empty() {
        return compact_notice(
            k,
            "No matching files",
            "Load more folders or try a different search.",
        )
        .key("diff-source-search-empty");
    }

    let mut rows = col().w_full().gap(0.0).py(4.0);
    for row in &tree.rows {
        rows = rows.child(source_tree_row(k, view, source, row));
    }
    if tree.truncated {
        rows = rows.child(
            text(format!("Showing the first {MAX_VISIBLE_ROWS} rows."))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .padding(10.0)
                .help("Collapse a folder or filter to narrow the tree."),
        );
    }
    if let Some(root) = root
        && root.truncated
    {
        rows = rows.child(
            text(format!(
                "This folder has more than {MAX_TREE_ENTRIES_PER_DIR} entries."
            ))
            .font(k.ty.small)
            .color(k.c.text_faint)
            .padding(10.0),
        );
    }
    if view.source_auto_stopped && query.is_empty() {
        rows = rows.child(
            col()
                .w_full()
                .padding(10.0)
                .key("diff-source-auto-expand-limit")
                .child(
                    text(format!(
                        "Expanded {} folders automatically. Deeper folders stay collapsed.",
                        view.source_auto_expanded
                    ))
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .w_full()
                    .wrap()
                    .help(format!(
                        "Limits: {} folders, {} entries, {} levels",
                        crate::state::SOURCE_AUTO_EXPAND_DIRS,
                        crate::state::SOURCE_AUTO_EXPAND_ENTRIES,
                        crate::state::SOURCE_AUTO_EXPAND_DEPTH
                    )),
                ),
        );
    }
    rows
}

fn source_tree_row(k: &Kit, view: &DiffView, source: &RepoExplorerState, item: &ExplorerRow) -> El {
    let selected = source.selected.as_deref() == Some(item.path.as_str());
    let change = view.change_for_source_path(&item.path);
    let change_color = change.map(|change| tone_fg(k, change_tone(change)));
    let mut line = row()
        .w_full()
        .min_h(27.0)
        .pl(6.0 + item.depth as f32 * 14.0)
        .pr(6.0)
        .gap(5.0)
        .center_y()
        .radius(k.radius.sm)
        .fill(if selected {
            selection_fill(k)
        } else if let Some(color) = change_color {
            color.alpha(0.06)
        } else {
            Color::TRANSPARENT
        });
    match &item.status {
        ExplorerRowStatus::Loading => {
            return line
                .key(format!("diff-source-loading-{}", item.path))
                .child(Spinner::new().size(11.0).build(k))
                .child(text("Loading…").font(k.ty.small).color(k.c.text_faint));
        }
        ExplorerRowStatus::Error(error) => {
            return line
                .key(format!("diff-source-error-{}", item.path))
                .child(icon(&icons::WARNING, 12.0).color(k.c.warning.fg))
                .child(
                    text("Could not load this folder")
                        .font(k.ty.small)
                        .color(k.c.warning.fg)
                        .grow(1.0)
                        .truncate()
                        .help(error.clone()),
                );
        }
        ExplorerRowStatus::Empty => {
            return line
                .key(format!("diff-source-empty-{}", item.path))
                .child(icon(&icons::FOLDER, 12.0).color(k.c.icon_faint))
                .child(text("Empty folder").font(k.ty.small).color(k.c.text_faint));
        }
        ExplorerRowStatus::Entry => {}
    }

    line = line
        .child(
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
        )
        .child(if item.is_folder {
            icon(&icons::FOLDER, 13.0).color(if selected {
                k.c.icon_accent
            } else {
                k.c.icon_faint
            })
        } else {
            icon(&icons::FILE, 13.0).color(if selected {
                k.c.icon_accent
            } else {
                k.c.icon_faint
            })
        })
        .child(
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
    if let Some(change) = change {
        line = line.child(
            text(change.label())
                .font(k.ty.small_medium)
                .color(tone_fg(k, change_tone(change)))
                .key(format!("diff-source-changed-{}", item.path))
                .help(format!(
                    "Changed in this pull request: {}",
                    change.change_label()
                )),
        );
    }

    let path = item.path.clone();
    let is_folder = item.is_folder;
    let key = format!(
        "diff-source-{}-{}",
        if is_folder { "folder" } else { "file" },
        item.path
    );
    let help = if is_folder {
        if item.expanded {
            format!("Collapse {}", item.path)
        } else {
            format!("Expand and load {}", item.path)
        }
    } else {
        format!("Preview {} at the source commit", item.path)
    };
    k.interactive(line)
        .key(key)
        .help(help)
        .on_press(move |s: &mut State| {
            if is_folder {
                s.toggle_diff_source_folder(&path);
            } else {
                s.select_diff_source_file(&path);
            }
        })
}

fn list_mode_controls(k: &Kit, view: &DiffView) -> El {
    segmented_compact(k)
        .key("diff-browser-mode")
        .child(
            segment_icon_button(
                k,
                &icons::FILE,
                "Changes",
                false,
                view.list_mode == DiffListMode::Changed,
                "diff-list-changes",
                |s: &mut State| s.set_diff_list_mode(DiffListMode::Changed),
            )
            .help("Browse changed files grouped by folder"),
        )
        .child(
            segment_icon_button(
                k,
                &icons::REPO,
                "Source",
                false,
                view.list_mode == DiffListMode::Source,
                "diff-list-source",
                |s: &mut State| s.set_diff_list_mode(DiffListMode::Source),
            )
            .help("Browse the repository at the source commit"),
        )
}

fn content_mode_controls(k: &Kit, view: &DiffView, icon_only: bool) -> El {
    let mut group = segmented_compact(k);
    if icon_only {
        return group
            .child(
                segment_icon_button(
                    k,
                    &icons::DIFF,
                    "Diff",
                    false,
                    view.content_mode == DiffContentMode::Diff,
                    "diff-content-diff",
                    |s: &mut State| s.set_diff_content_mode(DiffContentMode::Diff),
                )
                .help("Show the unified diff for this file"),
            )
            .child(
                segment_icon_button(
                    k,
                    &icons::FILE,
                    "Whole file",
                    false,
                    view.content_mode == DiffContentMode::File,
                    "diff-content-file",
                    |s: &mut State| s.set_diff_content_mode(DiffContentMode::File),
                )
                .help("Show the whole file at the source or base commit"),
            );
    }
    group = group
        .child(
            segment_button(
                k,
                "Diff",
                view.content_mode == DiffContentMode::Diff,
                "diff-content-diff",
                |s: &mut State| s.set_diff_content_mode(DiffContentMode::Diff),
            )
            .help("Show the unified diff for this file"),
        )
        .child(
            segment_button(
                k,
                "Whole file",
                view.content_mode == DiffContentMode::File,
                "diff-content-file",
                |s: &mut State| s.set_diff_content_mode(DiffContentMode::File),
            )
            .help("Show the whole file at the source or base commit"),
        );
    group
}

fn file_side_controls(k: &Kit, view: &DiffView, change: &PrChange) -> El {
    let mut group = segmented_compact(k);
    for side in [FileSide::Source, FileSide::Base] {
        let key = format!("diff-side-{}", side.action_key());
        if change.side_available(side) {
            group = group.child(
                chip_compact(
                    k,
                    side.label(),
                    view.file_side == side,
                    move |s: &mut State| s.set_diff_file_side(side),
                )
                .key(key)
                .help(format!(
                    "Show the whole {} side",
                    side.label().to_ascii_lowercase()
                )),
            );
        } else {
            group = group.child(
                row()
                    .h(24.0)
                    .px(8.0)
                    .center()
                    .radius(10.0)
                    .border(1.0, k.c.border_muted)
                    .child(
                        text(side.label())
                            .font(k.ty.small_medium)
                            .color(k.c.text_faint.alpha(0.55)),
                    )
                    .key(format!("{key}-unavailable"))
                    .help(format!(
                        "This file has no {} side",
                        side.label().to_ascii_lowercase()
                    )),
            );
        }
    }
    group
}

fn file_panel(
    s: &State,
    k: &Kit,
    view: &DiffView,
    compact: bool,
    queue_open: bool,
    layers: &mut Vec<El>,
) -> El {
    let mut panel = col().w_full().grow(1.0).min_w(0.0).h_full().min_h(0.0);
    if view.loading_files {
        return panel.child(
            loading_state(k, "Loading the pull-request changes…")
                .padding(18.0)
                .key("diff-loading"),
        );
    }
    if view.list_mode == DiffListMode::Source
        && let Some(source) = &view.source
        && let Some(selected) = source.selected.as_deref()
        && view.change_for_source_path(selected).is_none()
    {
        return source_panel(k, view, source, selected, compact, layers);
    }
    if view.update_loading {
        return panel
            .child(
                loading_state(k, "Loading files for this update…")
                    .padding(18.0)
                    .key("diff-update-loading"),
            )
            .child(el().grow(1.0));
    }
    if view.files.is_empty() {
        let (title, description) = match &view.error {
            Some(error) => ("Changed files unavailable", error.as_str()),
            None if view.selected_update.is_some() => (
                "No files in this update",
                "This push did not change any files.",
            ),
            None => (
                "No changed files",
                "This pull request has no files to review.",
            ),
        };
        return panel
            .child(
                empty_state(k, &icons::PULL_REQUEST, title, description, None)
                    .key("diff-files-empty"),
            )
            .child(el().grow(1.0));
    }
    let Some(change) = view.selected_change() else {
        return panel
            .child(empty_state(
                k,
                &icons::PULL_REQUEST,
                "Select a file",
                if compact {
                    "Open Files to browse changed files, or use Alt+↑/↓ to step through them."
                } else {
                    "Pick a changed file on the left to load its diff."
                },
                compact.then(|| {
                    Button::new("Browse files")
                        .variant(ButtonVariant::Outline)
                        .icon(&icons::FOLDER)
                        .control_size(ControlSize::Small)
                        .help("Browse changed files")
                        .on_press(|s: &mut State| s.toggle_diff_files())
                        .build(k)
                        .key("diff-empty-files")
                }),
            ))
            .key("diff-select-file")
            .child(el().grow(1.0));
    };
    let path = change.display_path().to_string();
    let find_hits = view.find_hits();

    panel = panel.child(file_header(
        k, view, change, compact, queue_open, &find_hits, layers,
    ));

    if crate::diff::is_image_path(&change.path) {
        return panel.child(image_diff_body(k, s, view, change, compact));
    }

    if view.content_mode == DiffContentMode::File {
        return panel.child(whole_file_body(
            s, k, view, change, &path, compact, &find_hits,
        ));
    }

    if view.file_loading {
        return panel
            .child(loading_state(k, "Loading file diff…").padding(18.0))
            .child(el().grow(1.0));
    }
    if let Some(error) = &view.file_error {
        return panel
            .child(banner(k, Tone::Danger, "Could not load this file", error, None).padding(18.0))
            .child(el().grow(1.0));
    }
    let Some(diff) = &view.file else {
        return panel
            .child(empty_state(
                k,
                &icons::PULL_REQUEST,
                "Select a file",
                "The file has not been loaded yet.",
                None,
            ))
            .child(el().grow(1.0));
    };
    if diff.binary {
        return panel.child(el().w_full().grow(1.0).min_h(0.0).child(empty_state(
            k,
            &icons::WARNING,
            "Binary file",
            diff.note.as_deref().unwrap_or("Preview is not available."),
            None,
        )));
    }
    if diff.too_large {
        return panel.child(el().w_full().grow(1.0).min_h(0.0).child(empty_state(
            k,
            &icons::WARNING,
            "File too large",
            diff.note.as_deref().unwrap_or("Preview is not available."),
            None,
        )));
    }

    let ignored = view
        .ignore_whitespace
        .then(|| ignore_whitespace_lines(&diff.lines));
    let display_lines: &[DiffLine] = ignored.as_deref().unwrap_or(diff.lines.as_slice());
    let threads: Vec<&PrThread> = if view.comments_hidden {
        Vec::new()
    } else {
        view.visible_file_threads(&path, s.pr_thread_filter, s.pr_comments_show_system)
    };
    let inline = inline_layout(&threads, display_lines);
    let mut body = col().w_full().grow(1.0).min_h(0.0).gap(0.0);
    if let Some(note) = &diff.note {
        body = body.child(
            banner(k, Tone::Info, "Partial preview", note, None)
                .mx(12.0)
                .my(8.0),
        );
    }
    if view.ignore_whitespace
        && !display_lines
            .iter()
            .any(|line| matches!(line.kind, DiffLineKind::Added | DiffLineKind::Removed))
    {
        body = body.child(
            banner(
                k,
                Tone::Info,
                "No non-whitespace changes",
                "This file differs only in whitespace.",
                None,
            )
            .mx(12.0)
            .my(8.0)
            .key("diff-no-whitespace-changes"),
        );
    }
    if display_lines.is_empty() {
        body = body.child(
            text(if diff.has_changes() {
                "This file has changes but no text lines to show."
            } else {
                "No lines to display."
            })
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .padding(18.0),
        );
    } else {
        let layout = view.effective_layout();
        let columns = diff_columns_layout(
            s.diff_columns_ratio,
            pane_width(&format!("diff-scroll-{path}")),
        );
        if layout == DiffLayout::Unified {
            body = body.child(diff_columns(k));
        } else {
            body = body.child(split_columns(k, columns.ratio));
        }
        if view.show_all_inline_threads && inline.total > INLINE_THREAD_CAP {
            body = body.child(
                row()
                    .key("diff-inline-expanded")
                    .w_full()
                    .px(12.0)
                    .py(4.0)
                    .gap(6.0)
                    .center_y()
                    .child(icon_el(&icons::COMMENT, 12.0, k.c.icon_accent))
                    .child(
                        text(format!("Showing all {} line comments", inline.total))
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .grow(1.0),
                    )
                    .child(
                        text_action(k, "Collapse", k.c.icon_accent, |s: &mut State| {
                            if let Some(view) = &mut s.diff_view {
                                view.show_all_inline_threads = false;
                            }
                        })
                        .key("diff-inline-collapse")
                        .help("Show fewer inline comments"),
                    ),
            );
        }
        let find_lines = find_ui::line_map(&find_hits.hits, 0);
        let map = change_map(k, diff, display_lines);
        let pane_mode = layout == DiffLayout::SideBySide && !view.wraps();
        let lines = if layout == DiffLayout::Unified {
            unified_lines(k, view, &path, compact, display_lines, &inline, &find_lines)
        } else {
            split_lines(
                k,
                view,
                &path,
                compact,
                display_lines,
                &inline,
                &find_lines,
                columns,
                if pane_mode { map.clone() } else { None },
            )
        };
        if pane_mode {
            // Each pane owns a two-axis viewport that fills the pane height, so the row of panes
            // takes the space the shared scroll would otherwise fill.
            body = body.child(lines);
        } else {
            let mut scroll = col()
                .key(format!("diff-scroll-{path}"))
                .w_full()
                .h_full()
                .scroll_edge_fade(16.0)
                .scroll_margin(16.0)
                .scroll_anchor()
                .on_scroll_offset(view.find.watch_scroll())
                .child(lines);
            let style = rune_kit::ScrollBarStyle::from_kit(k)
                .always_visible()
                .width(4.0)
                .hover_width(5.0)
                .thumb(k.c.border_strong)
                .thumb_hover(k.c.text_muted)
                .track(k.c.layer_02);
            scroll = if view.wraps() {
                scroll
                    .scroll(ScrollSpec::default())
                    .scroll_bar_styled(style)
            } else {
                // Unwrapped code keeps its natural width; the horizontal bar sits at the pane's
                // bottom edge while the vertical bar stays on the end edge.
                scroll
                    .scroll_xy()
                    .scroll_bars_xy_styled(style, style.horizontal())
            };
            if let Some(map) = map {
                scroll = scroll.child(map);
            }
            let mut viewport = col().w_full().grow(1.0).min_h(0.0).child(scroll);
            if layout == DiffLayout::SideBySide {
                viewport = viewport.child(diff_columns_handle(k, columns));
            }
            body = body.child(viewport);
        }
    }
    panel.child(body)
}

/// The intrinsic dimensions the comparison is measured against: the source side first, then the
/// base side, so both panes share one consistent cap.
fn diff_image_pair_natural(preview: &DiffImagePreview) -> Option<[f32; 2]> {
    for side in [&preview.source, &preview.base] {
        if let Some(image) = side.ready()
            && let Some([width, height]) = image.size()
        {
            return Some([width as f32, height as f32]);
        }
    }
    None
}

/// The A/B viewer host, capped so a comparison pane never grows past four times the image's
/// intrinsic size. Two-up budgets a capped pane per side; split-wipe shares one capped stage.
/// Larger images still fill the available pane and downscale as before.
fn capped_image_viewer_size(available: [f32; 2], natural: [f32; 2], mode: ViewerMode) -> [f32; 2] {
    let natural = [natural[0].max(1.0), natural[1].max(1.0)];
    let (cap_width, cap_height) = if mode == ViewerMode::TwoUp {
        (
            natural[0] * 8.0 + rune_kit::DEFAULT_TWO_UP_GAP,
            natural[1] * 4.0,
        )
    } else {
        (natural[0] * 4.0, natural[1] * 4.0)
    };
    [
        available[0].min(cap_width).max(1.0),
        available[1].min(cap_height).max(1.0),
    ]
}

/// The PR image comparison, built on Rune's aspect-locked `MediaViewer`. Slot A is the base
/// commit and slot B the source commit; both panes share one camera, so zooming or panning either
/// side keeps the before/after pair aligned. Two-up is the default and split-wipe compares the
/// same pair through an interactive divider. Added and deleted files keep the missing side
/// visible with a one-sided label instead of hiding the comparison.
fn image_diff_body(k: &Kit, s: &State, view: &DiffView, change: &PrChange, compact: bool) -> El {
    let path = change.display_path();
    if view.image_loading {
        return loading_state(k, "Loading image…")
            .padding(18.0)
            .key("diff-image-loading");
    }
    if let Some(error) = &view.image_error {
        return col()
            .key("diff-image-error-state")
            .w_full()
            .gap(10.0)
            .padding(18.0)
            .child(
                banner(k, Tone::Danger, "Could not load this image", error, None)
                    .key("diff-image-error"),
            )
            .child(
                Button::new("Retry")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| s.reload_diff_image())
                    .build(k)
                    .key("diff-image-retry"),
            );
    }
    let Some(preview) = view
        .image
        .as_ref()
        .filter(|preview| preview.path == change.path)
    else {
        return empty_state(
            k,
            &icons::WARNING,
            "Image not loaded",
            "Select this file again to reload the image.",
            None,
        )
        .key("diff-image-empty");
    };
    let primary = diff_image_media(k, change, FileSide::Base, &preview.base);
    let secondary = diff_image_media(k, change, FileSide::Source, &preview.source);
    let natural = diff_image_pair_natural(preview);
    // The viewer needs explicit point bounds. Measure the available pane from the previous frame
    // and cap the host so a tiny image never stretches across it; a large image still fills and
    // downscales. Clip the outer pane so a resize can never paint outside it.
    let fallback = if compact {
        [700.0, 300.0]
    } else {
        [880.0, 380.0]
    };
    let available = rune::memo::layout("diff-image-viewer-pane")
        .map(|rect| [rect[2].max(1.0), rect[3].max(1.0)])
        .unwrap_or(fallback);
    let viewport = natural
        .map(|natural| capped_image_viewer_size(available, natural, s.diff_image_mode()))
        .unwrap_or(available);
    let viewer = MediaViewer::new(|s: &mut State| &mut s.diff_image_viewer.viewer, primary)
        .secondary(secondary)
        .key("diff-image-viewer")
        .label(format!("Before and after comparison for {path}"))
        .read_only(true)
        .on_mode_change(|s: &mut State, mode, tx| {
            // The library's "1" key selects its single-slot view. A comparison must keep both
            // sides, so the app maps it back to two-up instead of hiding the after image.
            if mode == ViewerMode::Single {
                s.set_diff_image_mode(ViewerMode::TwoUp);
                tx.instant();
            }
        })
        .build(&s.diff_image_viewer.viewer, viewport, k);
    col()
        .key("diff-image-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(12.0)
        .gap(8.0)
        .child(image_diff_toolbar(k, s, natural))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_stretch()
                .child(diff_image_side_meta(
                    k,
                    view,
                    change,
                    FileSide::Base,
                    &preview.base,
                ))
                .child(diff_image_side_meta(
                    k,
                    view,
                    change,
                    FileSide::Source,
                    &preview.source,
                )),
        )
        .child(
            el().key("diff-image-viewer-pane")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .clip_soft(0.0)
                .child(
                    el().key("diff-image-viewer-host")
                        .w(viewport[0])
                        .h(viewport[1])
                        .instant_changes()
                        .child(viewer),
                ),
        )
        .description(format!("Image comparison for {path}"))
}

/// Two-up / split-wipe mode chips and an explicit camera bar. The viewer itself also handles
/// wheel/pinch, drag pan, keyboard zoom and the wipe handle; these controls keep the same actions
/// discoverable and keyboard reachable, and the row never wraps into a second permanent row.
fn image_diff_toolbar(k: &Kit, s: &State, natural: Option<[f32; 2]>) -> El {
    let mode = s.diff_image_mode();
    let camera = s.diff_image_viewer.viewer.camera();
    let level = natural
        .map(|natural| {
            (camera.zoom * s.diff_image_viewer.viewer.layout().primary.stage.width / natural[0]
                * 100.0)
                .round() as u32
        })
        .unwrap_or_else(|| (camera.zoom * 100.0).round() as u32);
    let level_label = if (camera.zoom - 1.0).abs() <= f32::EPSILON {
        "Fit".to_string()
    } else {
        format!("{level}%")
    };
    let mut modes = segmented_compact(k).key("diff-image-modes");
    for (label, key, option) in [
        ("Side by side", "diff-image-mode-two-up", ViewerMode::TwoUp),
        ("Split wipe", "diff-image-mode-split", ViewerMode::SplitWipe),
    ] {
        modes = modes.child(
            segment_button(k, label, mode == option, key, move |s: &mut State| {
                s.set_diff_image_mode(option);
            })
            .help(if option == ViewerMode::SplitWipe {
                "Compare before and after through one draggable divider"
            } else {
                "Show before and after side by side"
            }),
        );
    }
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(modes)
        .child(el().grow(1.0))
        .child(
            IconButton::new(&rune_kit::glyphs::MINUS)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Zoom out")
                .on_press(|s: &mut State| s.zoom_diff_image_by(1.0 / 1.25))
                .build(k)
                .key("diff-image-zoom-out"),
        )
        .child(
            text(level_label)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .min_w(42.0)
                .center()
                .key("diff-image-zoom-level")
                .help("Zoom level; both sides share one view"),
        )
        .child(
            IconButton::new(&rune_kit::glyphs::PLUS)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Zoom in")
                .on_press(|s: &mut State| s.zoom_diff_image_by(1.25))
                .build(k)
                .key("diff-image-zoom-in"),
        )
        .child(
            IconButton::new(&rune_kit::glyphs::FIT)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Fit the image to the pane (Esc)")
                .on_press(|s: &mut State| {
                    s.fit_diff_image_viewer();
                })
                .build(k)
                .key("diff-image-zoom-fit"),
        )
}

/// The per-side label, commit, dimensions and bytes above the viewer. This keeps the existing
/// `diff-image-base` / `diff-image-source` keys and puts the two sides on one bounded row.
fn diff_image_side_meta(
    k: &Kit,
    view: &DiffView,
    change: &PrChange,
    side: FileSide,
    preview: &DiffImageSide,
) -> El {
    let key = format!("diff-image-{}", side.action_key());
    let title = if side == FileSide::Base {
        "Before"
    } else {
        "After"
    };
    let one_sided = match side {
        FileSide::Base if change.added() => Some(("Added", Tone::Success)),
        FileSide::Source if change.deleted() => Some(("Deleted", Tone::Danger)),
        _ => None,
    };
    let commit = view
        .iteration
        .as_ref()
        .map(|iteration| iteration.commit_for(side))
        .unwrap_or_default();
    let short_commit = short_commit(commit);
    let mut heading = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .min_w(0.0)
        .child(text(title).font(k.ty.small_medium).color(k.c.text_base));
    if let Some((label, tone)) = one_sided {
        heading = heading.child(text(label).font(k.ty.small_medium).color(tone_fg(k, tone)));
    }
    if !short_commit.is_empty() {
        heading = heading.child(
            text(short_commit.to_string())
                .font(k.ty.mono)
                .color(k.c.text_faint)
                .truncate(),
        );
    }
    let detail = if let Some(image) = preview.ready() {
        match image.size() {
            Some([width, height]) => format!(
                "{width}×{height}, {}",
                preview
                    .bytes()
                    .map(crate::diff::human_size)
                    .unwrap_or_else(|| "image".to_string())
            ),
            None if image.error().is_some() => "Could not decode".to_string(),
            None => "Decoding…".to_string(),
        }
    } else {
        match &preview.state {
            DiffImageSideState::Absent => "Not in this change".to_string(),
            DiffImageSideState::Missing => "Not available at this commit".to_string(),
            DiffImageSideState::Unavailable(_) => "Could not load this side".to_string(),
            DiffImageSideState::Ready { .. } => String::new(),
        }
    };
    col()
        .key(key)
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .px(4.0)
        .py(4.0)
        .child(heading)
        .child(
            text(detail)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        )
}

/// One media slot's content. The viewer owns the pane geometry, so the image fills its slot at
/// the pair's locked aspect ratio; the existing `diff-image-*-frame` and `diff-image-*-image`
/// keys stay on the nested content for tests and assistive technology.
fn diff_image_media(k: &Kit, change: &PrChange, side: FileSide, preview: &DiffImageSide) -> El {
    let key = format!("diff-image-{}", side.action_key());
    let one_sided = match side {
        FileSide::Base if change.added() => Some("This file is new; there is no previous version."),
        FileSide::Source if change.deleted() => {
            Some("This file was removed; there is no new version.")
        }
        _ => None,
    };
    let content = match &preview.state {
        DiffImageSideState::Absent => col()
            .key(format!("{key}-absent"))
            .w_full()
            .h_full()
            .center()
            .child(
                text(
                    one_sided
                        .unwrap_or("This side does not exist for the change.")
                        .to_string(),
                )
                .font(k.ty.small)
                .color(k.c.text_muted),
            ),
        DiffImageSideState::Missing => col()
            .key(format!("{key}-missing"))
            .w_full()
            .h_full()
            .center()
            .child(
                text("Image not available at this commit".to_string())
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            ),
        DiffImageSideState::Unavailable(error) => {
            banner(k, Tone::Danger, "Could not load this side", error, None)
                .key(format!("{key}-error"))
        }
        DiffImageSideState::Ready { image, .. } => {
            let name = preview
                .path
                .as_deref()
                .unwrap_or_else(|| change.display_path())
                .rsplit('/')
                .next()
                .unwrap_or("image");
            if let Some([width, height]) = image.size() {
                let description = format!(
                    "{name}, {width}×{height}, {}",
                    preview
                        .bytes()
                        .map(crate::diff::human_size)
                        .unwrap_or_else(|| "image".to_string())
                );
                el().key(format!("{key}-image"))
                    .w_full()
                    .h_full()
                    .pixels_fit(image.pixels(), SurfaceFit::Fit)
                    .role("img")
                    .label(name.to_string())
                    .description(description)
            } else if let Some(error) = image.error() {
                banner(
                    k,
                    Tone::Danger,
                    "Could not decode this image",
                    &error.to_string(),
                    None,
                )
                .key(format!("{key}-decode-error"))
            } else {
                row()
                    .key(format!("{key}-decoding"))
                    .w_full()
                    .h_full()
                    .gap(8.0)
                    .center()
                    .child(Spinner::new().size(12.0).build(k))
                    .child(
                        text("Decoding image…")
                            .font(k.ty.small)
                            .color(k.c.text_muted),
                    )
            }
        }
    };
    el().w_full().h_full().child(
        el().key(format!("{key}-frame"))
            .w_full()
            .h_full()
            .child(content),
    )
}

/// The slim added/removed map drawn inside the code scroll bar's strip. Positions come from the
/// already loaded diff rows and the file's full line range, so this adds no fetch and no work
/// outside render. The rail is not a pointer target: presses and wheels fall through to the
/// scroll bar and viewport underneath, keeping the thumb draggable.
fn change_map(k: &Kit, diff: &FileDiff, lines: &[DiffLine]) -> Option<El> {
    let markers = change_map_markers(lines, diff.old_line_count, diff.new_line_count);
    if markers.is_empty() {
        return None;
    }
    let added: Vec<&DiffChangeMarker> = markers
        .iter()
        .filter(|marker| marker.kind == DiffLineKind::Added)
        .collect();
    let removed: Vec<&DiffChangeMarker> = markers
        .iter()
        .filter(|marker| marker.kind == DiffLineKind::Removed)
        .collect();
    Some(
        row()
            .key("diff-change-map")
            .pin(
                None,
                Some(CHANGE_MAP_INSET),
                Some(CHANGE_MAP_RIGHT),
                Some(CHANGE_MAP_INSET),
            )
            .w(CHANGE_MAP_WIDTH)
            .gap(CHANGE_MAP_GAP)
            .help("Added and removed lines in this file")
            .child(change_map_column(&added, "added", k.c.success.fg))
            .child(change_map_column(&removed, "removed", k.c.danger.fg)),
    )
}

fn change_map_column(markers: &[&DiffChangeMarker], tone: &str, color: Color) -> El {
    let mut column = col()
        .key(format!("diff-change-map-{tone}"))
        .w(CHANGE_MAP_COLUMN_WIDTH)
        .h_full();
    let mut cursor = 0.0f32;
    for (index, marker) in markers.iter().enumerate() {
        let start = marker.start.clamp(0.0, 1.0).max(cursor);
        if start > cursor {
            column = column.child(el().w_full().h_frac(start - cursor));
        }
        let end = marker.end.clamp(start, 1.0);
        let height = (end - start).max(f32::EPSILON);
        column = column.child(
            el().key(format!("diff-change-map-{tone}-{index}"))
                .w_full()
                .h_frac(height)
                .min_h(CHANGE_MAP_MIN_MARKER)
                .radius(CHANGE_MAP_COLUMN_WIDTH / 2.0)
                .fill(color)
                .description(format!(
                    "{} lines {}–{}",
                    if marker.kind == DiffLineKind::Added {
                        "Added"
                    } else {
                        "Removed"
                    },
                    marker.first_line,
                    marker.last_line
                )),
        );
        cursor = end;
    }
    if cursor < 1.0 {
        column = column.child(el().grow(1.0));
    }
    column
}

/// The primary inline-comments visibility toggle. The All / Unresolved / Mine filter and Show
/// system toggle live in the scope bar with the Overview's shared per-PR state.
fn comments_control(k: &Kit, view: &DiffView) -> El {
    IconButton::new(&icons::COMMENT)
        .variant(if view.comments_hidden {
            IconButtonVariant::Ghost
        } else {
            IconButtonVariant::GhostMuted
        })
        .control_size(ControlSize::Small)
        .help(if view.comments_hidden {
            "Show inline comments"
        } else {
            "Hide inline comments"
        })
        .on_press(|s: &mut State| s.toggle_diff_comments())
        .build(k)
        .key("diff-comments-toggle")
}

/// Visible per-file viewed control in the file header, so compact code view and Source mode can
/// still mark the current file viewed without opening the changed-files tree.
fn file_viewed_control(k: &Kit, view: &DiffView, change: &PrChange) -> El {
    let viewed = view.is_viewed(&change.path);
    let path = change.path.clone();
    let label = if viewed { "Viewed" } else { "Mark viewed" };
    let help = if viewed {
        format!("Mark this file unviewed ({})", super::shortcut_label("v"))
    } else {
        format!("Mark this file viewed ({})", super::shortcut_label("v"))
    };
    k.interactive(
        row().gap(4.0).center_y().child(checkbox(k, viewed)).child(
            text("Viewed")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .single_line()
                .shrink(),
        ),
    )
    .key("diff-file-viewed")
    .label(label)
    .help(help)
    .focusable(true)
    .role("checkbox")
    .checked(viewed)
    .on_press(move |s: &mut State| s.toggle_diff_viewed(&path))
}

/// The file header's one overflow menu. Reload stays an explicit user action; the row keeps no
/// permanent reload icon.
fn file_overflow_menu(k: &Kit, view: &DiffView, layers: &mut Vec<El>) -> El {
    let trigger = IconButton::new(&icons::MORE)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .expanded(view.file_menu_open)
        .help(if view.file_menu_open {
            "Hide file actions"
        } else {
            "File actions"
        })
        .on_press(|s: &mut State, tx: &mut rune::Tx| {
            s.open_diff_file_menu();
            tx.focus_when_shown("diff-file-reload", true);
        })
        .build(k)
        .key("diff-file-menu");
    if view.file_menu_open {
        let body = diff_menu_body(
            "diff-file-menu-card",
            "File actions",
            200.0,
            vec![diff_menu_row(
                k,
                "diff-file-reload",
                "Reload this file",
                None,
                false,
                false,
                "Reload this file",
                |s: &mut State| {
                    s.reload_diff_file();
                    s.close_diff_file_menu();
                },
            )],
            vec!["diff-file-reload".to_string()],
        );
        push_diff_menu(
            k,
            "diff-file-menu",
            body,
            |s: &mut State| s.close_diff_file_menu(),
            layers,
        );
    }
    trigger
}

/// The selected file's header. A wide pane keeps everything on one row; a narrow pane (the
/// compact window or a repository diff with the PR queue open) splits into two rows: identity,
/// navigation, comments and overflow on the first, the content pair and View menu on the second.
/// Both rows live inside the same bordered block, and the path keeps a readable minimum before it
/// truncates.
fn file_header(
    k: &Kit,
    view: &DiffView,
    change: &PrChange,
    compact: bool,
    queue_open: bool,
    find_hits: &FindHits,
    layers: &mut Vec<El>,
) -> El {
    let can_prev = view.diff_change_step_enabled(-1);
    let can_next = view.diff_change_step_enabled(1);
    let is_image = crate::diff::is_image_path(&change.path);
    let width = pane_width("diff-file-header");
    // Scaled text needs proportionally more room for the same identity/controls row; fall back
    // to the existing two-row narrow header rather than let the controls run past the pane edge.
    let narrow = !is_image
        && (compact
            || queue_open
            || k.text_scale() > 1.0
            || width.is_some_and(|width| width < NARROW_HEADER_WIDTH));
    let icon_controls = !is_image
        && (width.is_some_and(|width| width < COMPACT_CONTROLS_WIDTH)
            || (width.is_none() && queue_open));
    let gap = if icon_controls { 6.0 } else { 8.0 };

    let path = text(change.display_path())
        .font(k.ty.mono)
        .color(if view.is_viewed(&change.path) {
            k.c.text_muted
        } else {
            k.c.text_base
        })
        .grow(1.0)
        .min_w(if narrow { 96.0 } else { 0.0 })
        .truncate()
        .key("diff-file-path")
        .help(change.display_path());
    let change_status = if icon_controls {
        text(change.label())
            .font(k.ty.small_medium)
            .color(tone_fg(k, change_tone(change)))
            .help(change.change_label())
    } else {
        text(change.change_label())
            .font(k.ty.small_medium)
            .color(tone_fg(k, change_tone(change)))
    };
    let update_label = match view.selected_update {
        Some(update) => text(format!("Update {update}"))
            .font(k.ty.small)
            .color(k.c.text_muted),
        None => el(),
    };
    let stats = match view.file.as_ref() {
        Some(diff) if !diff.binary && !diff.too_large && diff.has_changes() => row()
            .gap(5.0)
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
        _ => el(),
    };
    let prev = IconButton::new(&icons::ARROW_UP)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .help(format!(
            "Previous diff in this file, or previous file at its first diff ({})",
            super::shortcut_label("alt+shift+up")
        ))
        .disabled(!can_prev)
        .on_press(|s: &mut State| {
            s.step_diff_change(-1);
        })
        .build(k)
        .key("diff-file-prev");
    let next = IconButton::new(&icons::ARROW_DOWN)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .help(format!(
            "Next diff in this file, or next file at its last diff ({})",
            super::shortcut_label("alt+shift+down")
        ))
        .disabled(!can_next)
        .on_press(|s: &mut State| {
            s.step_diff_change(1);
        })
        .build(k)
        .key("diff-file-next");
    let viewed = file_viewed_control(k, view, change);
    let comments = comments_control(k, view);
    let find = diff_find_button(k);
    let overflow = file_overflow_menu(k, view, layers);
    let controls = view_controls(k, view, Some(change), icon_controls, layers);

    let mut header = col()
        .key("diff-file-header")
        .w_full()
        .padding(if icon_controls { 10.0 } else { 12.0 })
        .gap(if narrow { 6.0 } else { 0.0 });
    if narrow {
        let mut identity = row().w_full().gap(gap).center_y();
        if compact {
            identity = identity.child(files_toggle(k));
        }
        identity = identity
            .child(path)
            .child(change_status)
            .child(update_label)
            .child(stats)
            .child(viewed)
            .child(prev)
            .child(next)
            .child(comments)
            .child(find)
            .child(overflow);
        let actions = row().w_full().gap(8.0).center_y();
        let actions = actions.child(el().grow(1.0)).child(controls);
        header = header.child(identity).child(actions);
    } else {
        let mut identity = row().w_full().gap(8.0).center_y();
        if compact {
            identity = identity.child(files_toggle(k));
        }
        identity = identity
            .child(path)
            .child(change_status)
            .child(update_label)
            .child(stats)
            .child(viewed)
            .child(prev)
            .child(next)
            .child(comments)
            .child(find)
            .child(overflow)
            .child(controls);
        header = header.child(identity);
    }
    if !view.find.open {
        return header;
    }
    col()
        .w_full()
        .child(header)
        .child(find_ui::diff_bar(k, view, find_hits))
}

/// The loaded diff's changed lines for one whole-file side. The cursor walks the diff in file
/// order as the source rows ask for line numbers, so marking costs no per-frame lookup table and
/// never allocates a filtered line list. A truncated, missing, binary, oversized or mismatched
/// diff is not trusted for marks at all.
struct WholeFileMarks<'a> {
    lines: &'a [DiffLine],
    side: FileSide,
    total: usize,
}

struct WholeFileCursor<'a> {
    lines: &'a [DiffLine],
    side: FileSide,
    index: usize,
}

impl WholeFileMarks<'_> {
    fn cursor(&self) -> WholeFileCursor<'_> {
        WholeFileCursor {
            lines: self.lines,
            side: self.side,
            index: 0,
        }
    }
}

impl WholeFileCursor<'_> {
    fn marker(&mut self, line_no: u32) -> Option<SourceLineMark> {
        while let Some(line) = self.lines.get(self.index) {
            let (number, mark) = match (self.side, line.kind) {
                (FileSide::Source, DiffLineKind::Added) => (line.new_no, SourceLineMark::Added),
                (FileSide::Base, DiffLineKind::Removed) => (line.old_no, SourceLineMark::Removed),
                _ => {
                    self.index += 1;
                    continue;
                }
            };
            let Some(number) = number else {
                self.index += 1;
                continue;
            };
            match number.cmp(&line_no) {
                std::cmp::Ordering::Less => self.index += 1,
                std::cmp::Ordering::Equal => {
                    self.index += 1;
                    return Some(mark);
                }
                std::cmp::Ordering::Greater => return None,
            }
        }
        None
    }
}

/// Marks are only valid when the loaded diff describes this exact selected file and was not cut
/// off for rendering. Line numbers inside a complete diff are absolute, so the hunks do not need
/// to cover unchanged regions.
fn trusted_whole_file_diff<'a>(view: &'a DiffView, change: &PrChange) -> Option<&'a FileDiff> {
    let diff = view.file.as_deref()?;
    if diff.binary
        || diff.too_large
        || diff.truncated
        || diff.lines.is_empty()
        || diff.path != change.display_path()
    {
        return None;
    }
    Some(diff)
}

fn whole_file_marks_for<'a>(
    view: &'a DiffView,
    change: &PrChange,
    side: FileSide,
) -> Option<WholeFileMarks<'a>> {
    let diff = trusted_whole_file_diff(view, change)?;
    let total = diff
        .lines
        .iter()
        .filter(|line| match (side, line.kind) {
            (FileSide::Source, DiffLineKind::Added) => line.new_no.is_some(),
            (FileSide::Base, DiffLineKind::Removed) => line.old_no.is_some(),
            _ => false,
        })
        .count();
    Some(WholeFileMarks {
        lines: &diff.lines,
        side,
        total,
    })
}

fn whole_file_marks<'a>(view: &'a DiffView, change: &PrChange) -> Option<WholeFileMarks<'a>> {
    whole_file_marks_for(view, change, view.file_side)
}

/// The whole-file pane. Split shows Base and Source together; Unified keeps one selected side.
fn whole_file_body(
    s: &State,
    k: &Kit,
    view: &DiffView,
    change: &PrChange,
    path: &str,
    compact: bool,
    find_hits: &FindHits,
) -> El {
    if view.whole_file_split() {
        // Align the split with the scroll viewport the user actually drags across: wrapped
        // whole-file rows sit inside the shared scroll, while unwrapped panes own the row.
        let measured = if view.wraps() {
            pane_width(&format!("diff-whole-file-scroll-{path}"))
        } else {
            pane_width("diff-whole-file-split-lines")
        };
        let columns = diff_columns_layout(s.diff_columns_ratio, measured);
        whole_file_split_body(s, k, change, path, compact, find_hits, columns)
    } else {
        whole_file_unified_body(s, k, change, path, compact, find_hits)
    }
}

/// The whole-file view for a changed file. It renders the selected side at the PR commit using
/// the same bounded, syntax-highlighted rows as the repository source browser. Existing line
/// threads for the selected side render under their rows, and the loaded diff supplies the same
/// scrollbar change map as the unified view.
fn whole_file_unified_body(
    s: &State,
    k: &Kit,
    change: &PrChange,
    path: &str,
    compact: bool,
    find_hits: &FindHits,
) -> El {
    let Some(view) = s.diff_view.as_ref() else {
        return el();
    };
    let filter = s.pr_thread_filter;
    let show_system = s.pr_comments_show_system;
    let side = view.file_side;
    let find_lines = find_ui::line_map(&find_hits.hits, 0);
    let marks = whole_file_marks(view, change);
    let comment_side = match side {
        FileSide::Source => CommentSide::Right,
        FileSide::Base => CommentSide::Left,
    };
    let mut threads_by_line: BTreeMap<u32, Vec<&PrThread>> = BTreeMap::new();
    let mut thread_ranges: Vec<(u32, u32)> = Vec::new();
    let mut inline_total = 0usize;
    if !view.comments_hidden {
        for thread in view.visible_file_threads(path, filter, show_system) {
            if let Some((thread_side, start, end)) = thread.anchor_range()
                && thread_side == comment_side
            {
                threads_by_line.entry(start).or_default().push(thread);
                thread_ranges.push((start, end.max(start)));
                inline_total += 1;
            }
        }
    }
    let change_markers = view
        .file
        .as_deref()
        .filter(|diff| !diff.binary && !diff.too_large && !diff.truncated)
        .and_then(|diff| change_map(k, diff, &diff.lines));
    let commit = view
        .iteration
        .as_ref()
        .map(|iteration| short_commit(iteration.commit_for(side)))
        .unwrap_or_default();
    let mut body = col().w_full().grow(1.0).min_h(0.0).gap(0.0);

    let whole_file_label = if commit.is_empty() {
        format!("{} whole file", side.label())
    } else {
        format!("{} whole file at {commit}", side.label())
    };
    let mut meta = row()
        .w_full()
        .px(12.0)
        .py(5.0)
        .gap(8.0)
        .center_y()
        .fill(k.c.layer_02)
        .key("diff-whole-file-meta")
        .child(
            text(whole_file_label)
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        )
        .child(el().grow(1.0));
    meta = meta.child(file_side_controls(k, view, change));
    if let Some(content) = view.content()
        && let Some(file_text) = &content.text
    {
        let lines = file_text.lines().count();
        meta = meta.child(
            text(format!("{lines} line{}", if lines == 1 { "" } else { "s" }))
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
        if let Some(marks) = &marks
            && marks.total > 0
        {
            meta = meta.child(
                text(format!(
                    "{} changed line{}",
                    marks.total,
                    if marks.total == 1 { "" } else { "s" }
                ))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .help("Changed lines in this pull request")
                .key("diff-whole-file-changes"),
            );
        }
    }
    body = body.child(meta);

    if !change.side_available(side) {
        body = body.child(empty_state(
            k,
            &icons::WARNING,
            "Side not available",
            &format!(
                "This {} file has no {} side.",
                change.change_label().to_ascii_lowercase(),
                side.label().to_ascii_lowercase()
            ),
            None,
        ));
    } else if view.is_file_content_loading(side) {
        body = body.child(
            loading_state(
                k,
                &format!("Loading the {} side…", side.label().to_ascii_lowercase()),
            )
            .padding(18.0)
            .key("diff-whole-file-loading"),
        );
    } else if let Some(error) = view.file_content_error(side) {
        body = body.child(
            col()
                .w_full()
                .padding(18.0)
                .gap(8.0)
                .child(banner(
                    k,
                    Tone::Danger,
                    "Could not load this file",
                    error,
                    None,
                ))
                .child(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.reload_diff_file())
                        .build(k)
                        .key("diff-whole-file-retry"),
                ),
        );
    } else if let Some(content) = view.content() {
        if content.binary {
            body = body.child(
                empty_state(
                    k,
                    &icons::WARNING,
                    "Binary file",
                    content
                        .note
                        .as_deref()
                        .unwrap_or("This file is not text and has no preview."),
                    None,
                )
                .key("diff-whole-file-binary"),
            );
        } else if content.too_large {
            body = body.child(
                empty_state(
                    k,
                    &icons::WARNING,
                    "File too large",
                    content
                        .note
                        .as_deref()
                        .unwrap_or("This file is too large to preview."),
                    None,
                )
                .key("diff-whole-file-too-large"),
            );
        } else if content.missing {
            body = body.child(
                empty_state(
                    k,
                    &icons::WARNING,
                    "File unavailable",
                    content
                        .note
                        .as_deref()
                        .unwrap_or("This file could not be read at the pull-request commit."),
                    None,
                )
                .key("diff-whole-file-missing"),
            );
        } else if let Some(file_text) = content.text.as_deref() {
            if file_text.is_empty() {
                body = body.child(
                    text("This file is empty.")
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .padding(18.0)
                        .key("diff-whole-file-empty"),
                );
            } else {
                let mut cursor = marks.as_ref().map(WholeFileMarks::cursor);
                let cap = if view.show_all_inline_threads {
                    usize::MAX
                } else {
                    INLINE_THREAD_CAP
                };
                let mut shown_threads = 0usize;
                let mut show_all_added = false;
                let mut annotation = |line_no: u32| -> Option<El> {
                    let mut block = col()
                        .w_full()
                        .gap(4.0)
                        .py(2.0)
                        .key(format!("diff-whole-file-inline-row-{line_no}"));
                    let mut has_content = false;
                    if !view.comments_hidden
                        && let Some(composer) = new_line_composer(view, path, comment_side, line_no)
                    {
                        block = block.child(inline_composer_block(k, composer, compact));
                        has_content = true;
                    }
                    if let Some(threads) = threads_by_line.get(&line_no) {
                        for thread in threads {
                            if shown_threads < cap {
                                block = block.child(inline_thread_card(k, view, thread, compact));
                                shown_threads += 1;
                            } else if !show_all_added {
                                block =
                                    block.child(inline_show_all(k, inline_total - shown_threads));
                                show_all_added = true;
                            }
                        }
                        has_content = true;
                    }
                    has_content.then_some(block)
                };
                let find = SourceFind {
                    hits: &find_lines,
                    active: view.find.active,
                    key_prefix: "diff-find-hit",
                };
                let wrap = view.wraps();
                let layout = SourceRowLayout {
                    wrap,
                    viewport: (!wrap)
                        .then(|| pane_width(&format!("diff-whole-file-scroll-{path}")))
                        .flatten(),
                    content: preview_content_width(file_text),
                    highlights: whole_file_intraline(k, view.file.as_deref(), side),
                    comments: Some(SourceCommentRows::new(
                        comment_side,
                        thread_ranges.iter().copied(),
                        view.draft_line_range(),
                        view.selected_line.map(|line| (line.side, line.line)),
                        !view.comments_hidden,
                    )),
                };
                let (lines, truncated) = source_text_lines_with_layout(
                    k,
                    path,
                    file_text,
                    marks.is_some(),
                    "diff-whole-file-changed-",
                    |line| cursor.as_mut().and_then(|cursor| cursor.marker(line)),
                    &mut annotation,
                    Some(&find),
                    layout,
                );
                if truncated {
                    body = body.child(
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
                        .mx(12.0)
                        .my(8.0),
                    );
                }
                let mut scroll = col()
                    .key(format!("diff-whole-file-scroll-{path}"))
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .scroll_edge_fade(16.0)
                    .scroll_margin(16.0)
                    .on_scroll_offset(view.find.watch_scroll())
                    .child(lines.key("diff-whole-file-text"));
                let style = rune_kit::ScrollBarStyle::from_kit(k)
                    .always_visible()
                    .width(4.0)
                    .hover_width(5.0)
                    .thumb(k.c.border_strong)
                    .thumb_hover(k.c.text_muted)
                    .track(k.c.layer_02);
                scroll = if wrap {
                    scroll
                        .scroll(ScrollSpec::default())
                        .scroll_bar_styled(style)
                } else {
                    scroll
                        .scroll_xy()
                        .scroll_bars_xy_styled(style, style.horizontal())
                };
                if let Some(map) = change_markers {
                    scroll = scroll.child(map);
                }
                body = body.child(scroll);
            }
        } else {
            body = body.child(
                text("This file has no text to display.")
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .padding(18.0),
            );
        }
    } else {
        body = body.child(
            col()
                .w_full()
                .padding(18.0)
                .gap(8.0)
                .child(
                    text("The whole file has not been loaded yet.")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                )
                .child(
                    Button::new("Load file")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.reload_diff_file())
                        .build(k)
                        .key("diff-whole-file-load"),
                ),
        );
    }

    body
}

/// What the viewer knows about one whole-file side. Constructing this never starts a read.
enum WholeFileSideState<'a> {
    Unavailable,
    Loading,
    Error(&'a str),
    Binary(&'a FileContent),
    TooLarge(&'a FileContent),
    Missing(&'a FileContent),
    Empty,
    NoText,
    NotLoaded,
    Text(&'a str),
}

impl<'a> WholeFileSideState<'a> {
    fn text(&self) -> Option<&'a str> {
        match self {
            WholeFileSideState::Text(text) => Some(*text),
            _ => None,
        }
    }
}

/// One column of the split whole file: cached state, changed-line cursor, its own line threads and
/// the gutter state that paints the draft range and thread counts.
struct WholeFileSplitSide<'a> {
    side: FileSide,
    marks: Option<WholeFileMarks<'a>>,
    threads: BTreeMap<u32, Vec<&'a PrThread>>,
    threads_total: usize,
    comments: SourceCommentRows,
    state: WholeFileSideState<'a>,
}

fn whole_file_comment_side(side: FileSide) -> CommentSide {
    match side {
        FileSide::Source => CommentSide::Right,
        FileSide::Base => CommentSide::Left,
    }
}

fn whole_file_side_state<'a>(
    view: &'a DiffView,
    change: &PrChange,
    side: FileSide,
) -> WholeFileSideState<'a> {
    if !change.side_available(side) {
        return WholeFileSideState::Unavailable;
    }
    if view.is_file_content_loading(side) {
        return WholeFileSideState::Loading;
    }
    if let Some(error) = view.file_content_error(side) {
        return WholeFileSideState::Error(error);
    }
    let Some(content) = view.content_for(side) else {
        return WholeFileSideState::NotLoaded;
    };
    if content.binary {
        return WholeFileSideState::Binary(content);
    }
    if content.too_large {
        return WholeFileSideState::TooLarge(content);
    }
    if content.missing {
        return WholeFileSideState::Missing(content);
    }
    match content.text.as_deref() {
        Some("") => WholeFileSideState::Empty,
        Some(text) => WholeFileSideState::Text(text),
        None => WholeFileSideState::NoText,
    }
}

fn whole_file_split_side<'a>(
    view: &'a DiffView,
    change: &PrChange,
    path: &str,
    side: FileSide,
    filter: crate::comments::PrThreadFilter,
    show_system: bool,
) -> WholeFileSplitSide<'a> {
    let comment_side = whole_file_comment_side(side);
    let mut threads: BTreeMap<u32, Vec<&PrThread>> = BTreeMap::new();
    let mut thread_ranges: Vec<(u32, u32)> = Vec::new();
    let mut threads_total = 0usize;
    if !view.comments_hidden {
        for thread in view.visible_file_threads(path, filter, show_system) {
            if let Some((thread_side, start, end)) = thread.anchor_range()
                && thread_side == comment_side
            {
                threads.entry(start).or_default().push(thread);
                thread_ranges.push((start, end.max(start)));
                threads_total += 1;
            }
        }
    }
    let comments = SourceCommentRows::new(
        comment_side,
        thread_ranges,
        view.draft_line_range(),
        view.selected_line.map(|line| (line.side, line.line)),
        !view.comments_hidden,
    );
    WholeFileSplitSide {
        side,
        marks: whole_file_marks_for(view, change, side),
        threads,
        threads_total,
        comments,
        state: whole_file_side_state(view, change, side),
    }
}

/// Two whole-file columns sharing one scroll area. Both sides load through the normal cached /
/// worker path before this runs; rendering only reads them. Lines are paired by the loaded diff
/// when it is complete, so removed Base rows sit beside their Source replacements and unchanged
/// rows keep their real line numbers. Without a trusted diff the columns pair equal line numbers.
/// The minimum window keeps two columns, matching the side-by-side diff: the compact layout shows
/// the code pane full width, so each side still has a readable half.
fn whole_file_split_body(
    s: &State,
    k: &Kit,
    change: &PrChange,
    path: &str,
    compact: bool,
    find_hits: &FindHits,
    columns: DiffColumnsLayout,
) -> El {
    let Some(view) = s.diff_view.as_ref() else {
        return el();
    };
    let filter = s.pr_thread_filter;
    let show_system = s.pr_comments_show_system;
    let base = whole_file_split_side(view, change, path, FileSide::Base, filter, show_system);
    let source = whole_file_split_side(view, change, path, FileSide::Source, filter, show_system);
    let base_find = find_ui::line_map(&find_hits.hits, 0);
    let source_find = find_ui::line_map(&find_hits.hits, 1);
    let change_markers = view
        .file
        .as_deref()
        .filter(|diff| !diff.binary && !diff.too_large && !diff.truncated)
        .and_then(|diff| change_map(k, diff, &diff.lines));
    let mut body = col().w_full().grow(1.0).min_h(0.0).gap(0.0);
    body = body.child(whole_file_split_header(
        k,
        view,
        &base,
        &source,
        columns.ratio,
    ));

    let both_text = matches!(
        (base.state.text(), source.state.text()),
        (Some(left), Some(right)) if !left.is_empty() && !right.is_empty()
    );
    if !view.wraps() && both_text {
        let left = base.state.text().expect("both sides have text");
        let right = source.state.text().expect("both sides have text");
        let rows = whole_file_split_rows(trusted_whole_file_diff(view, change), left, right);
        let (panes, truncated) = whole_file_split_panes(
            k,
            view,
            path,
            compact,
            left,
            right,
            &rows,
            &base,
            &source,
            &base_find,
            &source_find,
            change_markers,
            columns,
        );
        if truncated {
            body = body.child(
                banner(
                    k,
                    Tone::Info,
                    "Preview truncated",
                    &format!(
                        "Showing up to the first {} lines of each side. The rest is not rendered.",
                        MAX_PREVIEW_LINES
                    ),
                    None,
                )
                .mx(12.0)
                .my(8.0),
            );
        }
        return body.child(panes);
    }

    let (content, truncated) = match (base.state.text(), source.state.text()) {
        (Some(left), Some(right)) if !left.is_empty() && !right.is_empty() => {
            let rows = whole_file_split_rows(trusted_whole_file_diff(view, change), left, right);
            whole_file_split_lines(
                k,
                view,
                path,
                compact,
                left,
                right,
                &rows,
                &base,
                &source,
                &base_find,
                &source_find,
                columns,
            )
        }
        _ => {
            let (base_body, base_truncated) = whole_file_split_column(
                k,
                view,
                change,
                path,
                compact,
                &base,
                &base_find,
                columns.ratio,
            );
            let (source_body, source_truncated) = whole_file_split_column(
                k,
                view,
                change,
                path,
                compact,
                &source,
                &source_find,
                1.0 - columns.ratio,
            );
            (
                row()
                    .w_full()
                    .items_start()
                    .child(base_body)
                    .child(el().w(1.0).h_full().fill(k.c.border_muted))
                    .child(source_body),
                base_truncated || source_truncated,
            )
        }
    };
    if truncated {
        body = body.child(
            banner(
                k,
                Tone::Info,
                "Preview truncated",
                &format!(
                    "Showing up to the first {} lines of each side. The rest is not rendered.",
                    MAX_PREVIEW_LINES
                ),
                None,
            )
            .mx(12.0)
            .my(8.0),
        );
    }

    let mut scroll = col()
        .key(format!("diff-whole-file-scroll-{path}"))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll_edge_fade(16.0)
        .scroll_margin(16.0)
        .on_scroll_offset(view.find.watch_scroll())
        .child(content);
    let style = rune_kit::ScrollBarStyle::from_kit(k)
        .always_visible()
        .width(4.0)
        .hover_width(5.0)
        .thumb(k.c.border_strong)
        .thumb_hover(k.c.text_muted)
        .track(k.c.layer_02);
    scroll = if view.wraps() {
        scroll
            .scroll(ScrollSpec::default())
            .scroll_bar_styled(style)
    } else {
        scroll
            .scroll_xy()
            .scroll_bars_xy_styled(style, style.horizontal())
    };
    if let Some(map) = change_markers {
        scroll = scroll.child(map);
    }
    let mut viewport = col().w_full().grow(1.0).min_h(0.0).child(scroll);
    viewport = viewport.child(diff_columns_handle(k, columns));
    body.child(viewport)
}

/// The fixed Base/Source row above the shared scroll. Split has no single-side selector because
/// both sides are visible; each label carries its own commit, line count and changed-line count.
fn whole_file_split_header(
    k: &Kit,
    view: &DiffView,
    base: &WholeFileSplitSide<'_>,
    source: &WholeFileSplitSide<'_>,
    ratio: f32,
) -> El {
    row()
        .key("diff-whole-file-split-header")
        .w_full()
        .py(5.0)
        .center_y()
        .fill(k.c.layer_02)
        .child(whole_file_split_label(k, view, base, ratio))
        .child(
            el().w(DIFF_COLUMNS_DIVIDER_WIDTH)
                .h(18.0)
                .fill(k.c.border_muted),
        )
        .child(whole_file_split_label(k, view, source, 1.0 - ratio))
}

fn whole_file_split_label(
    k: &Kit,
    view: &DiffView,
    column: &WholeFileSplitSide<'_>,
    weight: f32,
) -> El {
    let side = column.side;
    let commit = view
        .iteration
        .as_ref()
        .map(|iteration| short_commit(iteration.commit_for(side)))
        .unwrap_or_default();
    let mut label = row()
        .key(format!("diff-whole-file-split-{}-label", side.action_key()))
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .child(
            text(side.label())
                .font(k.ty.small_medium)
                .color(k.c.text_base),
        );
    if !commit.is_empty() {
        label = label.child(
            text(format!("@ {commit}"))
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    let label = label.child(el().grow(1.0)).child(
        text(whole_file_side_summary(column))
            .font(k.ty.small)
            .color(k.c.text_faint)
            .key(format!(
                "diff-whole-file-split-{}-summary",
                side.action_key()
            )),
    );
    // Keep the proportional width on an unpadded outer cell so the padding cannot bias the
    // split boundary away from the handle and the paired rows.
    row().grow(weight).min_w(0.0).child(label)
}

fn whole_file_side_summary(column: &WholeFileSplitSide<'_>) -> String {
    match &column.state {
        WholeFileSideState::Text(text) => {
            let lines = text.lines().count();
            let mut summary = format!("{lines} line{}", if lines == 1 { "" } else { "s" });
            if let Some(marks) = &column.marks
                && marks.total > 0
            {
                summary.push_str(&format!(
                    ", {} {}",
                    marks.total,
                    if column.side == FileSide::Base {
                        "removed"
                    } else {
                        "added"
                    }
                ));
            }
            summary
        }
        WholeFileSideState::Unavailable => "Not available".into(),
        WholeFileSideState::Loading => "Loading…".into(),
        WholeFileSideState::Error(_) => "Unavailable".into(),
        WholeFileSideState::Binary(_) => "Binary".into(),
        WholeFileSideState::TooLarge(_) => "Too large".into(),
        WholeFileSideState::Missing(_) => "Missing".into(),
        WholeFileSideState::Empty => "Empty".into(),
        WholeFileSideState::NoText => "No text".into(),
        WholeFileSideState::NotLoaded => "Not loaded".into(),
    }
}

/// One column's non-paired state or, when the other side is still loading, its own source rows.
/// The shared scroll owns the viewport so both columns move together.
#[allow(clippy::too_many_arguments)]
fn whole_file_split_column(
    k: &Kit,
    view: &DiffView,
    change: &PrChange,
    path: &str,
    compact: bool,
    column: &WholeFileSplitSide<'_>,
    find_lines: &std::collections::HashMap<usize, Vec<FindHit>>,
    weight: f32,
) -> (El, bool) {
    let side = column.side;
    let key_prefix = format!("diff-whole-file-split-{}-", side.action_key());
    let mut body = col().w_full().grow(weight).min_w(0.0);
    match &column.state {
        WholeFileSideState::Text(text) if !text.is_empty() => {
            let (lines, truncated) = whole_file_text_lines(
                k,
                view,
                path,
                compact,
                side,
                text,
                column.marks.as_ref(),
                &column.threads,
                column.threads_total,
                &column.comments,
                &format!("{key_prefix}changed-"),
                &format!("{key_prefix}inline-row-"),
                find_lines,
            );
            body =
                body.child(lines.key(format!("diff-whole-file-split-{}-text", side.action_key())));
            (body, truncated)
        }
        WholeFileSideState::Text(_) | WholeFileSideState::Empty => (
            body.child(
                text("This file is empty.")
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .padding(18.0)
                    .key(format!("{key_prefix}empty")),
            ),
            false,
        ),
        WholeFileSideState::Unavailable => (
            body.child(
                empty_state(
                    k,
                    &icons::WARNING,
                    "Side not available",
                    &format!(
                        "This {} file has no {} side.",
                        change.change_label().to_ascii_lowercase(),
                        side.label().to_ascii_lowercase()
                    ),
                    None,
                )
                .key(format!("{key_prefix}unavailable")),
            ),
            false,
        ),
        WholeFileSideState::Loading => (
            body.child(
                loading_state(
                    k,
                    &format!("Loading the {} side…", side.label().to_ascii_lowercase()),
                )
                .padding(18.0)
                .key(format!("{key_prefix}loading")),
            ),
            false,
        ),
        WholeFileSideState::Error(error) => (
            body.child(
                col()
                    .w_full()
                    .padding(18.0)
                    .gap(8.0)
                    .child(banner(
                        k,
                        Tone::Danger,
                        "Could not load this file",
                        error,
                        None,
                    ))
                    .child(
                        Button::new("Retry")
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(move |s: &mut State| s.reload_diff_file_side(side))
                            .build(k)
                            .key(format!("{key_prefix}retry")),
                    ),
            ),
            false,
        ),
        WholeFileSideState::Binary(content) => (
            body.child(
                empty_state(
                    k,
                    &icons::WARNING,
                    "Binary file",
                    content
                        .note
                        .as_deref()
                        .unwrap_or("This file is not text and has no preview."),
                    None,
                )
                .key(format!("{key_prefix}binary")),
            ),
            false,
        ),
        WholeFileSideState::TooLarge(content) => (
            body.child(
                empty_state(
                    k,
                    &icons::WARNING,
                    "File too large",
                    content
                        .note
                        .as_deref()
                        .unwrap_or("This file is too large to preview."),
                    None,
                )
                .key(format!("{key_prefix}too-large")),
            ),
            false,
        ),
        WholeFileSideState::Missing(content) => (
            body.child(
                empty_state(
                    k,
                    &icons::WARNING,
                    "File unavailable",
                    content
                        .note
                        .as_deref()
                        .unwrap_or("This file could not be read at the pull-request commit."),
                    None,
                )
                .key(format!("{key_prefix}missing")),
            ),
            false,
        ),
        WholeFileSideState::NoText => (
            body.child(
                text("This file has no text to display.")
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .padding(18.0)
                    .key(format!("{key_prefix}no-text")),
            ),
            false,
        ),
        WholeFileSideState::NotLoaded => (
            body.child(
                col()
                    .w_full()
                    .padding(18.0)
                    .gap(8.0)
                    .child(
                        text(format!(
                            "The {} version has not been loaded yet.",
                            side.label().to_ascii_lowercase()
                        ))
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                    )
                    .child(
                        Button::new("Load file")
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(move |s: &mut State| s.reload_diff_file_side(side))
                            .build(k)
                            .key(format!("{key_prefix}load")),
                    ),
            ),
            false,
        ),
    }
}

/// Pair every rendered Base/Source line into one row. A complete diff gives real diff alignment;
/// an incomplete or missing diff falls back to equal line numbers. Pure and bounded by the source
/// preview cap, so it adds no fetch, no worker and no per-frame lookup table.
fn whole_file_split_rows(
    diff: Option<&FileDiff>,
    left: &str,
    right: &str,
) -> Vec<(Option<u32>, Option<u32>)> {
    let left_total = whole_file_preview_lines(left);
    let right_total = whole_file_preview_lines(right);
    if let Some(rows) = diff
        .and_then(|diff| crate::diff::diff_aligned_whole_file_rows(diff, left_total, right_total))
    {
        return rows;
    }
    (1..=left_total.max(right_total))
        .map(|line| {
            (
                (line <= left_total).then_some(line),
                (line <= right_total).then_some(line),
            )
        })
        .collect()
}

fn whole_file_preview_lines(text: &str) -> u32 {
    u32::try_from(text.lines().count().min(MAX_PREVIEW_LINES)).unwrap_or(u32::MAX)
}

#[allow(clippy::too_many_arguments)]
fn whole_file_split_lines(
    k: &Kit,
    view: &DiffView,
    path: &str,
    compact: bool,
    left_text: &str,
    right_text: &str,
    rows: &[(Option<u32>, Option<u32>)],
    base: &WholeFileSplitSide<'_>,
    source: &WholeFileSplitSide<'_>,
    base_find: &std::collections::HashMap<usize, Vec<FindHit>>,
    source_find: &std::collections::HashMap<usize, Vec<FindHit>>,
    columns: DiffColumnsLayout,
) -> (El, bool) {
    let mut left_preview = SourcePreview::new(k, path, left_text);
    let mut right_preview = SourcePreview::new(k, path, right_text);
    let truncated = left_preview.truncated() || right_preview.truncated();
    let mut left_cursor = base.marks.as_ref().map(WholeFileMarks::cursor);
    let mut right_cursor = source.marks.as_ref().map(WholeFileMarks::cursor);
    let cap = if view.show_all_inline_threads {
        usize::MAX
    } else {
        INLINE_THREAD_CAP
    };
    let wrap = view.wraps();
    // The two whole-file columns share one vertical scroll and one row grid, so unwrapped code is
    // clipped at the pane edge instead of scrolling each side separately. Whole-file unified owns
    // a single code pane and scrolls sideways normally.
    let content = if wrap {
        0.0
    } else {
        pane_width(&format!("diff-whole-file-scroll-{path}")).unwrap_or(0.0)
    };
    // Annotation cards stay within their own column so a narrow side remains readable under wide
    // code. Wrapped rows let the cell itself constrain its cards.
    let (left_card_width, right_card_width) = if wrap {
        (None, None)
    } else {
        (columns.left_width, columns.right_width)
    };
    let base_highlights = whole_file_intraline(k, view.file.as_deref(), FileSide::Base);
    let source_highlights = whole_file_intraline(k, view.file.as_deref(), FileSide::Source);
    let mut shown_threads = 0usize;
    let mut show_all_added = false;
    let preferred_side = view.split_copy_side;
    let mut rendered = col()
        .gap(0.0)
        .py(6.0)
        .selection_group(true)
        .selection_copy(move |selection| split_selection_copy(selection, preferred_side))
        .on_selection_change(note_diff_selection)
        .key("diff-whole-file-split-lines");
    rendered = if wrap {
        rendered.w_full()
    } else {
        rendered.min_w(content)
    };
    for (index, (left, right)) in rows.iter().copied().enumerate() {
        let left_mark =
            left.and_then(|line| left_cursor.as_mut().and_then(|cursor| cursor.marker(line)));
        let right_mark =
            right.and_then(|line| right_cursor.as_mut().and_then(|cursor| cursor.marker(line)));
        let left_annotation = left.and_then(|line| {
            whole_file_split_annotation(
                k,
                view,
                compact,
                &base.threads,
                base.threads_total,
                FileSide::Base,
                line,
                cap,
                left_card_width,
                &mut shown_threads,
                &mut show_all_added,
            )
        });
        let right_annotation = right.and_then(|line| {
            whole_file_split_annotation(
                k,
                view,
                compact,
                &source.threads,
                source.threads_total,
                FileSide::Source,
                line,
                cap,
                right_card_width,
                &mut shown_threads,
                &mut show_all_added,
            )
        });
        let left_hits = left
            .and_then(|line| base_find.get(&(line as usize - 1)))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let right_hits = right
            .and_then(|line| source_find.get(&(line as usize - 1)))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let left_composer = (!view.comments_hidden)
            .then(|| {
                left.and_then(|line| {
                    new_line_composer(view, path, whole_file_comment_side(FileSide::Base), line)
                })
            })
            .flatten()
            .map(|composer| inline_composer_block(k, composer, compact));
        let right_composer = (!view.comments_hidden)
            .then(|| {
                right.and_then(|line| {
                    new_line_composer(view, path, whole_file_comment_side(FileSide::Source), line)
                })
            })
            .flatten()
            .map(|composer| inline_composer_block(k, composer, compact));
        let mut row = row()
            .key(format!("diff-whole-file-split-row-{index}"))
            .items_start()
            .child(whole_file_split_cell(
                k,
                FileSide::Base,
                &mut left_preview,
                left,
                left_mark,
                left_annotation,
                left_composer,
                &base.comments,
                left_hits,
                view.find.active,
                wrap,
                base_highlights.as_deref(),
                None,
                columns.ratio,
            ))
            .child(
                el().w(DIFF_COLUMNS_DIVIDER_WIDTH)
                    .h_full()
                    .fill(k.c.border_muted),
            )
            .child(whole_file_split_cell(
                k,
                FileSide::Source,
                &mut right_preview,
                right,
                right_mark,
                right_annotation,
                right_composer,
                &source.comments,
                right_hits,
                view.find.active,
                wrap,
                source_highlights.as_deref(),
                None,
                1.0 - columns.ratio,
            ));
        row = if wrap { row.w_full() } else { row.w(content) };
        rendered = rendered.child(row);
    }
    (rendered, truncated)
}

#[allow(clippy::too_many_arguments)]
fn whole_file_split_annotation(
    k: &Kit,
    view: &DiffView,
    compact: bool,
    threads: &BTreeMap<u32, Vec<&PrThread>>,
    threads_total: usize,
    side: FileSide,
    line_no: u32,
    cap: usize,
    card_width: Option<f32>,
    shown_threads: &mut usize,
    show_all_added: &mut bool,
) -> Option<El> {
    let threads = threads.get(&line_no)?;
    let mut block = col().w_full().gap(4.0).py(2.0).key(format!(
        "diff-whole-file-split-inline-{}-{line_no}",
        side.action_key()
    ));
    if let Some(width) = card_width {
        block = block.w(width).sticky_left(0.0);
    }
    for thread in threads {
        if *shown_threads < cap {
            block = block.child(inline_thread_card(k, view, thread, compact));
            *shown_threads += 1;
        } else if !*show_all_added {
            block = block.child(inline_show_all(k, threads_total - *shown_threads));
            *show_all_added = true;
        }
    }
    Some(block)
}

#[allow(clippy::too_many_arguments)]
fn whole_file_split_cell(
    k: &Kit,
    side: FileSide,
    preview: &mut SourcePreview,
    line_no: Option<u32>,
    mark: Option<SourceLineMark>,
    annotation: Option<El>,
    composer: Option<El>,
    comments: &SourceCommentRows,
    find_hits: &[FindHit],
    active: Option<FindAnchor>,
    wrap: bool,
    highlights: Option<&HashMap<u32, Vec<TextHighlight>>>,
    pane: Option<f32>,
    weight: f32,
) -> El {
    let mut cell = if pane.is_some() {
        col().min_w(0.0)
    } else {
        col().grow(weight).min_w(0.0)
    };
    let Some(line_no) = line_no else {
        return cell.child(row().w_full().min_h(18.0));
    };
    let Some(line) = preview.line(line_no) else {
        return cell.child(row().w_full().min_h(18.0));
    };
    let display = line.display.clone();
    let spans = preview.spans_for(line_no);
    let (glyph, color) = match mark {
        Some(SourceLineMark::Added) => ("+", k.c.success.fg),
        Some(SourceLineMark::Removed) => ("−", k.c.danger.fg),
        None => ("", k.c.text_faint),
    };
    let mut row_fill = if mark.is_some() {
        color.alpha(0.09)
    } else {
        Color::TRANSPARENT
    };
    if let Some(fill) = comments.line_fill(k, line_no) {
        row_fill = fill;
    }
    let mut gutter = row()
        .min_h(18.0)
        .items_start()
        .child(
            text(line_no.to_string())
                .font(k.ty.mono)
                .color(k.c.text_faint)
                .w(34.0)
                .pr(6.0),
        )
        .child(text(glyph).font(k.ty.mono).color(color).w(12.0));
    gutter = comments.augment_gutter(k, gutter, line_no);
    if pane.is_some() {
        // Each unwrapped pane scrolls horizontally under its own fixed gutter. The wrapper keeps
        // the stable `diff-whole-file-gutter-*` test key without hiding the line-comment key on
        // the inner gutter row.
        gutter = el()
            .key(format!(
                "diff-whole-file-gutter-{}-{line_no}",
                match side {
                    FileSide::Base => "base",
                    FileSide::Source => "source",
                }
            ))
            .fill(opaque_over(k.c.bg_base, row_fill))
            .sticky_left(0.0)
            .child(gutter);
    } else if row_fill.a > 0.0 {
        gutter = gutter.fill(row_fill);
    }
    let mut line_row = row()
        .w_full()
        .min_h(18.0)
        .items_start()
        .px(4.0)
        .child(gutter);
    if row_fill.a > 0.0 {
        line_row = line_row.fill(row_fill);
    }
    if mark.is_some() {
        line_row = line_row.key(format!(
            "diff-whole-file-split-{}-changed-{line_no}",
            side.action_key()
        ));
    }
    if comments.is_enabled() {
        line_row = line_row.hover_group();
    }
    let comment_side = whole_file_comment_side(side);
    let copy_side = match side {
        FileSide::Base => "left",
        FileSide::Source => "right",
    };
    let mut code = rich(display, spans)
        .font(k.ty.mono)
        .color(k.c.text_base)
        .selectable(true)
        .selection_color(k.selection());
    code = if wrap {
        code.wrap_anywhere().grow(1.0)
    } else {
        code.nowrap()
    };
    if let Some(highlights) = highlights.and_then(|highlights| highlights.get(&line_no)) {
        code = code.text_highlights(highlights.iter().cloned());
    }
    if !find_hits.is_empty() {
        // Painted after the paired word highlights, so a find match wins.
        code = code.text_highlights(find_highlights(k, find_hits, active, "diff-find-hit"));
    }
    let code = code
        .key(format!("diff-whole-file-code-{copy_side}-{line_no}"))
        .on_press(move |s: &mut State, _: &mut rune::Tx| {
            if let Some(view) = s.diff_view.as_mut()
                && view.split_copy_side != Some(comment_side)
            {
                view.split_copy_side = Some(comment_side);
            }
        });
    cell = cell.child(line_row.child(code));
    if let Some(composer) = composer {
        cell = cell.child(composer);
    }
    if let Some(extra) = annotation {
        cell = cell.child(extra);
    }
    cell
}

/// Unwrapped whole-file split: one two-axis viewport per side. Both sides keep their own fixed
/// gutter and can scroll sideways independently; a shared vertical offset (mirrored through
/// `poll`) and a measured spacer when only one side has a comment keep the paired rows level.
#[allow(clippy::too_many_arguments)]
fn whole_file_split_panes(
    k: &Kit,
    view: &DiffView,
    path: &str,
    compact: bool,
    left_text: &str,
    right_text: &str,
    rows: &[(Option<u32>, Option<u32>)],
    base: &WholeFileSplitSide<'_>,
    source: &WholeFileSplitSide<'_>,
    base_find: &std::collections::HashMap<usize, Vec<FindHit>>,
    source_find: &std::collections::HashMap<usize, Vec<FindHit>>,
    change_map: Option<El>,
    columns: DiffColumnsLayout,
) -> (El, bool) {
    let mut left_preview = SourcePreview::new(k, path, left_text);
    let mut right_preview = SourcePreview::new(k, path, right_text);
    let truncated = left_preview.truncated() || right_preview.truncated();
    let mut left_cursor = base.marks.as_ref().map(WholeFileMarks::cursor);
    let mut right_cursor = source.marks.as_ref().map(WholeFileMarks::cursor);
    let cap = if view.show_all_inline_threads {
        usize::MAX
    } else {
        INLINE_THREAD_CAP
    };
    let pane_left = columns.left_width;
    let pane_right = columns.right_width;
    let base_highlights = whole_file_intraline(k, view.file.as_deref(), FileSide::Base);
    let source_highlights = whole_file_intraline(k, view.file.as_deref(), FileSide::Source);
    let mut shown_threads = 0usize;
    let mut show_all_added = false;
    let mut left_col = col().min_w(0.0);
    let mut right_col = col().min_w(0.0);
    for (index, (left, right)) in rows.iter().copied().enumerate() {
        let left_mark =
            left.and_then(|line| left_cursor.as_mut().and_then(|cursor| cursor.marker(line)));
        let right_mark =
            right.and_then(|line| right_cursor.as_mut().and_then(|cursor| cursor.marker(line)));
        let left_annotation = left.and_then(|line| {
            whole_file_split_annotation(
                k,
                view,
                compact,
                &base.threads,
                base.threads_total,
                FileSide::Base,
                line,
                cap,
                pane_left,
                &mut shown_threads,
                &mut show_all_added,
            )
        });
        let right_annotation = right.and_then(|line| {
            whole_file_split_annotation(
                k,
                view,
                compact,
                &source.threads,
                source.threads_total,
                FileSide::Source,
                line,
                cap,
                pane_right,
                &mut shown_threads,
                &mut show_all_added,
            )
        });
        let left_hits = left
            .and_then(|line| base_find.get(&(line as usize - 1)))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let right_hits = right
            .and_then(|line| source_find.get(&(line as usize - 1)))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let left_composer = (!view.comments_hidden)
            .then(|| {
                left.and_then(|line| {
                    new_line_composer(view, path, whole_file_comment_side(FileSide::Base), line)
                })
            })
            .flatten()
            .map(|composer| {
                constrain_pane_width(inline_composer_block(k, composer, compact), pane_left)
            });
        let right_composer = (!view.comments_hidden)
            .then(|| {
                right.and_then(|line| {
                    new_line_composer(view, path, whole_file_comment_side(FileSide::Source), line)
                })
            })
            .flatten()
            .map(|composer| {
                constrain_pane_width(inline_composer_block(k, composer, compact), pane_right)
            });
        let left_key = format!("diff-whole-file-split-unit-{index}-base");
        let right_key = format!("diff-whole-file-split-unit-{index}-source");
        let left_height = pane_unit_height(&left_key);
        let right_height = pane_unit_height(&right_key);
        left_col = left_col.child(
            whole_file_split_cell(
                k,
                FileSide::Base,
                &mut left_preview,
                left,
                left_mark,
                left_annotation,
                left_composer,
                &base.comments,
                left_hits,
                view.find.active,
                false,
                base_highlights.as_deref(),
                pane_left,
                1.0,
            )
            .key(left_key),
        );
        right_col = right_col.child(
            whole_file_split_cell(
                k,
                FileSide::Source,
                &mut right_preview,
                right,
                right_mark,
                right_annotation,
                right_composer,
                &source.comments,
                right_hits,
                view.find.active,
                false,
                source_highlights.as_deref(),
                pane_right,
                1.0,
            )
            .key(right_key),
        );
        if left_height > right_height + 0.5 {
            right_col = right_col.child(el().h(left_height - right_height));
        } else if right_height > left_height + 0.5 {
            left_col = left_col.child(el().h(right_height - left_height));
        }
    }

    let style = rune_kit::ScrollBarStyle::from_kit(k)
        .always_visible()
        .width(4.0)
        .hover_width(5.0)
        .thumb(k.c.border_strong)
        .thumb_hover(k.c.text_muted)
        .track(k.c.layer_02);
    let sync_left = Rc::clone(&view.split_scroll);
    let sync_right = Rc::clone(&view.split_scroll);
    let left_pane = col()
        .key(format!("diff-whole-file-pane-scroll-{path}-base"))
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .scroll_xy()
        .scroll_anchor()
        .scroll_edge_fade(16.0)
        .on_scroll_offset(view.find.watch_scroll())
        .on_scroll_offset(move |pos: rune::ScrollPos| {
            record_split_scroll(&sync_left, 0, pos);
        })
        .child(left_col)
        .scroll_bars_xy_styled(style, style.horizontal());
    let mut right_pane = col()
        .key(format!("diff-whole-file-pane-scroll-{path}-source"))
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .scroll_xy()
        .scroll_anchor()
        .scroll_edge_fade(16.0)
        .on_scroll_offset(view.find.watch_scroll())
        .on_scroll_offset(move |pos: rune::ScrollPos| {
            record_split_scroll(&sync_right, 1, pos);
        })
        .child(right_col)
        .scroll_bars_xy_styled(style, style.horizontal());
    if let Some(map) = change_map {
        right_pane = right_pane.child(map);
    }
    let preferred_side = view.split_copy_side;
    let min_pane = crate::state::diff_columns_min_size(columns.available);
    let split = SplitPane::horizontal(columns.ratio, left_pane, right_pane)
        .key("diff-whole-file-columns-split")
        .handle_key("diff-columns-splitter")
        .label("Resize the old and new diff columns")
        .help(
            "Drag the divider, or focus it and use the arrow keys, to resize the old and new code columns",
        )
        .min_sizes(min_pane, min_pane)
        .divider_width(DIFF_COLUMNS_DIVIDER_WIDTH)
        .divider_color(k.c.border_muted)
        .active_color(k.c.border_focus)
        .handle_size(DIFF_COLUMNS_HANDLE_SIZE)
        .handle_hit_slop(hit_slop_to_min(DIFF_COLUMNS_HANDLE_SIZE))
        .tab_stop(true)
        .step(DIFF_COLUMNS_SPLIT_STEP, DIFF_COLUMNS_SPLIT_COARSE_STEP)
        .on_change(|s: &mut State, ratio: f32| {
            s.set_diff_columns_ratio(ratio);
            s.save_diff_columns_ratio();
        })
        .build(k);
    (
        row()
            .key("diff-whole-file-split-lines")
            .w_full()
            .h_full()
            .min_h(0.0)
            .items_start()
            .selection_group(true)
            .selection_copy(move |selection| split_selection_copy(selection, preferred_side))
            .on_selection_change(note_diff_selection)
            .child(split),
        truncated,
    )
}

/// Rows for one whole-file side while the other side is still loading or unavailable. The shared
/// split scroll owns the viewport; this only builds the bounded, syntax-highlighted text.
#[allow(clippy::too_many_arguments)]
fn whole_file_text_lines(
    k: &Kit,
    view: &DiffView,
    path: &str,
    compact: bool,
    side: FileSide,
    file_text: &str,
    marks: Option<&WholeFileMarks<'_>>,
    threads: &BTreeMap<u32, Vec<&PrThread>>,
    threads_total: usize,
    comments: &SourceCommentRows,
    key_prefix: &str,
    inline_key_prefix: &str,
    find_lines: &std::collections::HashMap<usize, Vec<FindHit>>,
) -> (El, bool) {
    let mut cursor = marks.map(WholeFileMarks::cursor);
    let cap = if view.show_all_inline_threads {
        usize::MAX
    } else {
        INLINE_THREAD_CAP
    };
    let comment_side = whole_file_comment_side(side);
    let mut shown_threads = 0usize;
    let mut show_all_added = false;
    let mut annotation = |line_no: u32| -> Option<El> {
        let mut block = col()
            .w_full()
            .gap(4.0)
            .py(2.0)
            .key(format!("{inline_key_prefix}{line_no}"));
        let mut has_content = false;
        if !view.comments_hidden
            && let Some(composer) = new_line_composer(view, path, comment_side, line_no)
        {
            block = block.child(inline_composer_block(k, composer, compact));
            has_content = true;
        }
        if let Some(threads) = threads.get(&line_no) {
            for thread in threads {
                if shown_threads < cap {
                    block = block.child(inline_thread_card(k, view, thread, compact));
                    shown_threads += 1;
                } else if !show_all_added {
                    block = block.child(inline_show_all(k, threads_total - shown_threads));
                    show_all_added = true;
                }
            }
            has_content = true;
        }
        has_content.then_some(block)
    };
    let find = SourceFind {
        hits: find_lines,
        active: view.find.active,
        key_prefix: "diff-find-hit",
    };
    // The loading/unavailable fallback shares one scroll and has no paired grid to protect, so
    // it wraps even when the loaded split is in no-wrap mode.
    let wrap = true;
    let layout = SourceRowLayout {
        wrap,
        viewport: None,
        content: preview_content_width(file_text),
        highlights: whole_file_intraline(k, view.file.as_deref(), side),
        comments: Some(comments.clone()),
    };
    source_text_lines_with_layout(
        k,
        path,
        file_text,
        marks.is_some(),
        key_prefix,
        |line| cursor.as_mut().and_then(|cursor| cursor.marker(line)),
        &mut annotation,
        Some(&find),
        layout,
    )
}

/// A read-only file at the PR source commit selected in the source browser but unchanged by the
/// pull request. Changed files keep the normal diff pane instead of this preview.
fn source_panel(
    k: &Kit,
    view: &DiffView,
    source: &RepoExplorerState,
    selected: &str,
    compact: bool,
    layers: &mut Vec<El>,
) -> El {
    let entry = source.entry(selected);
    let is_folder = entry.is_some_and(|entry| entry.is_folder);
    let commit = view.short_source_commit().unwrap_or("source");
    let find_hits = view.find_hits();
    let find_lines = find_ui::line_map(&find_hits.hits, 0);

    let mut header = row()
        .key("diff-source-preview-header")
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .center_y();
    if compact {
        header = header.child(files_toggle(k));
    }
    header = header
        .child(
            text(selected.to_string())
                .font(k.ty.mono)
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help(selected.to_string()),
        )
        .child(text("Source").font(k.ty.small_medium).color(k.c.text_muted))
        .child(
            text(format!("@ {commit}"))
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    if !is_folder {
        header = header.child(diff_find_button(k));
    }
    let header = header.child(view_controls(k, view, None, false, layers));

    let mut body = col().w_full().grow(1.0).min_h(0.0).gap(0.0);
    if is_folder {
        body = body.child(
            col()
                .w_full()
                .padding(18.0)
                .gap(4.0)
                .key("diff-source-folder")
                .child(
                    text("Folder selected")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base),
                )
                .child(
                    text("Choose a file in this folder to preview it.")
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .wrap(),
                ),
        );
    } else if source.is_loading_file(selected) {
        body = body.child(
            loading_state(k, "Loading source file…")
                .padding(18.0)
                .key("diff-source-preview-loading"),
        );
    } else if let Some(error) = source.file_error(selected) {
        body = body.child(
            col()
                .w_full()
                .padding(18.0)
                .gap(8.0)
                .child(
                    banner(k, Tone::Danger, "Could not load this file", error, None)
                        .key("diff-source-preview-error"),
                )
                .child(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.reload_diff_source_file())
                        .build(k)
                        .key("diff-source-preview-retry"),
                ),
        );
    } else if let Some(content) = source.content(selected) {
        if content.binary {
            body = body.child(
                empty_state(
                    k,
                    &icons::WARNING,
                    "Binary file",
                    content
                        .note
                        .as_deref()
                        .unwrap_or("This file is not text and has no preview."),
                    None,
                )
                .key("diff-source-preview-binary"),
            );
        } else if content.too_large {
            body = body.child(
                empty_state(
                    k,
                    &icons::WARNING,
                    "File too large",
                    content
                        .note
                        .as_deref()
                        .unwrap_or("This file is too large to preview."),
                    None,
                )
                .key("diff-source-preview-too-large"),
            );
        } else if content.missing {
            body = body.child(
                empty_state(
                    k,
                    &icons::WARNING,
                    "File unavailable",
                    content
                        .note
                        .as_deref()
                        .unwrap_or("This file could not be read at the pull-request commit."),
                    None,
                )
                .key("diff-source-preview-missing"),
            );
        } else if let Some(source_text) = content.text.as_deref() {
            let (lines, truncated) = if view.find.open {
                let find = SourceFind {
                    hits: &find_lines,
                    active: view.find.active,
                    key_prefix: "diff-find-hit",
                };
                source_text_lines_with_layout(
                    k,
                    selected,
                    source_text,
                    false,
                    "",
                    |_| None,
                    |_| None,
                    Some(&find),
                    SourceRowLayout {
                        wrap: true,
                        viewport: None,
                        content: preview_content_width(source_text),
                        highlights: None,
                        comments: None,
                    },
                )
            } else {
                source_text_lines(k, selected, source_text)
            };
            if truncated {
                body = body.child(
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
                    .mx(12.0)
                    .my(8.0),
                );
            }
            body = body.child(
                col()
                    .key("diff-source-preview-scroll")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .scroll(ScrollSpec::default())
                    .scroll_edge_fade(16.0)
                    .scroll_margin(16.0)
                    .on_scroll_offset(view.find.watch_scroll())
                    .child(lines.key("diff-source-preview-text"))
                    .scroll_bar_styled(
                        rune_kit::ScrollBarStyle::from_kit(k)
                            .always_visible()
                            .width(4.0)
                            .hover_width(5.0)
                            .thumb(k.c.border_strong)
                            .thumb_hover(k.c.text_muted)
                            .track(k.c.layer_02),
                    ),
            );
        } else {
            body = body.child(
                text("This file has no text to display.")
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .padding(18.0),
            );
        }
    } else {
        body = body.child(
            col()
                .w_full()
                .padding(18.0)
                .gap(8.0)
                .key("diff-source-preview")
                .child(
                    text("The source file has not been loaded yet.")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                )
                .child(
                    Button::new("Load file")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.reload_diff_source_file())
                        .build(k)
                        .key("diff-source-preview-load"),
                ),
        );
    }

    let mut panel = col()
        .key("diff-source-preview-panel")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(header);
    if view.find.open {
        panel = panel.child(find_ui::diff_bar(k, view, &find_hits));
    }
    panel.child(body)
}

fn short_commit(commit: &str) -> &str {
    let commit = commit.trim();
    &commit[..commit.len().min(8)]
}

/// A small fixed column legend above the scroll viewport, so old/new line numbers stay
/// identifiable while the file header and code scroll independently.
fn diff_columns(k: &Kit) -> El {
    row()
        .w_full()
        .px(4.0)
        .py(3.0)
        .center_y()
        .fill(k.c.layer_02)
        .child(
            text("Old")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w(38.0)
                .pr(6.0),
        )
        .child(
            text("New")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w(38.0)
                .pr(6.0),
        )
        .child(el().w(14.0))
        .child(el().w(26.0))
        .child(
            text("Code")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .grow(1.0),
        )
}

fn thread_card(k: &Kit, view: &DiffView, thread: &PrThread, compact: bool) -> El {
    let tone = thread_status_tone(thread);
    let thread_id = thread.id;
    let collapsed = view.collapsed_threads.contains(&thread_id);
    let menu_open = view.menu.is_some_and(|menu| menu.is_thread(thread_id));
    let busy = view.thread_busy == Some(thread_id);
    let mut card = col()
        .w_full()
        .min_w(0.0)
        .padding(6.0)
        .gap(5.0)
        .key(format!("diff-thread-{}", thread.id))
        .child({
            let mut header = row().w_full().min_w(0.0).gap(6.0).center_y();
            if let Some(marker) = super::prs::thread_status_marker(k, thread) {
                header = header.child(marker);
            }
            if thread.is_system() {
                header = header.child(
                    selectable_text(k, text("System").font(k.ty.small).color(k.c.text_faint))
                        .key(format!("diff-thread-system-{}", thread.id)),
                );
            } else if let Some(range) = thread_range_label(thread) {
                header = header.child(selectable_text(
                    k,
                    text(range).font(k.ty.small).color(k.c.text_faint),
                ));
            }
            header = header.child(el().grow(1.0));
            if busy {
                header = header
                    .key(format!("diff-thread-busy-{}", thread.id))
                    .child(Spinner::new().size(11.0).build(k))
                    .child(text("Updating…").font(k.ty.small).color(k.c.text_faint));
            } else if !thread.is_system() {
                header = header.child(diff_thread_menu_trigger(k, thread_id, menu_open));
            }
            header = header.child(
                IconButton::new(if collapsed {
                    &icons::CHEVRON_RIGHT
                } else {
                    &icons::CHEVRON_DOWN
                })
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help(if collapsed {
                    "Expand this comment"
                } else {
                    "Collapse this comment"
                })
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    s.toggle_diff_thread_collapsed(thread_id);
                    tx.instant();
                })
                .build(k)
                .key(format!("diff-thread-collapse-{}", thread.id)),
            );
            header
        });
    if menu_open {
        card = card.child(diff_thread_overflow_menu(k, view, thread));
    }
    if collapsed {
        // Lazy collapse: the body rows and their controls are never constructed.
        return card.child(super::prs::thread_collapsed_summary(
            k,
            thread,
            compact,
            format!("diff-thread-collapsed-{}", thread.id),
        ));
    }
    let editor = view.comment_edit.as_ref();
    let mut replies: Vec<El> = Vec::new();
    for (index, comment) in thread.comments.iter().enumerate() {
        let body = comment.body();
        let own = !thread.is_system()
            && !comment.is_deleted
            && comment.authored_by(view.me_unique.as_deref());
        let active_editor = editor.filter(|editor| editor.comment_id == comment.id);
        let comment_menu_open = view
            .menu
            .is_some_and(|menu| menu.is_comment(thread.id, comment.id));
        let mut meta = super::prs::comment_meta_row(
            k,
            comment,
            if index == 0 { 20.0 } else { 18.0 },
            if thread.is_system() {
                Tone::Muted
            } else {
                tone
            },
        );
        if own && editor.is_none() {
            meta = meta.child(diff_comment_menu_trigger(
                k,
                thread.id,
                comment.id,
                comment_menu_open,
            ));
        }
        let mut block = col().w_full().min_w(0.0).gap(2.0).child(meta);
        if comment_menu_open {
            block = block.child(diff_comment_overflow_menu(k, thread.id, comment.id));
        }
        if let Some(editor) = active_editor {
            if editor.delete {
                let busy = editor.busy;
                let mut confirm = row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .key(format!(
                        "diff-comment-delete-confirm-{}-{}",
                        thread.id, comment.id
                    ))
                    .child(
                        text("Delete this comment?")
                            .font(k.ty.small_medium)
                            .color(k.c.text_base)
                            .grow(1.0),
                    )
                    .child(
                        Button::new(if busy { "Deleting…" } else { "Delete" })
                            .variant(ButtonVariant::Danger)
                            .control_size(ControlSize::Small)
                            .disabled(busy)
                            .on_press(|s: &mut State| s.submit_comment_edit(CommentSurface::Diff))
                            .build(k)
                            .key(format!(
                                "diff-comment-delete-confirm-submit-{}-{}",
                                thread.id, comment.id
                            )),
                    )
                    .child(
                        Button::new("Cancel")
                            .variant(ButtonVariant::GhostMuted)
                            .control_size(ControlSize::Small)
                            .disabled(busy)
                            .on_press(|s: &mut State| {
                                s.cancel_comment_edit(CommentSurface::Diff);
                            })
                            .build(k)
                            .key(format!("diff-comment-cancel-{}-{}", thread.id, comment.id)),
                    );
                if let Some(error) = &editor.error {
                    confirm = confirm.child(
                        text(error.clone())
                            .font(k.ty.small)
                            .color(k.c.danger.fg)
                            .key(format!(
                                "diff-comment-edit-error-{}-{}",
                                thread.id, comment.id
                            )),
                    );
                }
                block = block.child(confirm);
            } else {
                let busy = editor.busy;
                let thread_id = thread.id;
                let comment_id = comment.id;
                let mut edit = col().w_full().min_w(0.0).gap(4.0);
                edit = edit.child(
                    TextArea::new(&editor.text)
                        .label(format!("Edit comment {}", comment.id))
                        .placeholder("Edit your comment")
                        .rows(3)
                        .max_height(160.0)
                        .width(None)
                        .animate_edit_layout()
                        .reveal_caret_on_focus(true)
                        .disabled(busy)
                        .on_edit(|s: &mut State| {
                            &mut s
                                .diff_view
                                .as_mut()
                                .expect("diff view")
                                .comment_edit
                                .as_mut()
                                .expect("comment editor")
                                .text
                        })
                        .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
                            if ev.key == rune::Key::Escape {
                                s.cancel_comment_edit(CommentSurface::Diff);
                                true
                            } else {
                                false
                            }
                        })
                        .build(k)
                        .key(format!(
                            "diff-comment-edit-input-{}-{}",
                            thread.id, comment.id
                        ))
                        .on_mount(move |_: &mut State, tx: &mut rune::Tx| {
                            tx.focus(
                                format!("diff-comment-edit-input-{}-{}", thread_id, comment_id),
                                false,
                            );
                        }),
                );
                let controls = row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(
                        Button::new(if busy { "Saving…" } else { "Save" })
                            .variant(ButtonVariant::Submit)
                            .control_size(ControlSize::Small)
                            .disabled(busy)
                            .on_press(|s: &mut State| s.submit_comment_edit(CommentSurface::Diff))
                            .build(k)
                            .key(format!("diff-comment-save-{}-{}", thread.id, comment.id)),
                    )
                    .child(
                        Button::new("Cancel")
                            .variant(ButtonVariant::GhostMuted)
                            .control_size(ControlSize::Small)
                            .disabled(busy)
                            .on_press(|s: &mut State| {
                                s.cancel_comment_edit(CommentSurface::Diff);
                            })
                            .build(k)
                            .key(format!("diff-comment-cancel-{}-{}", thread.id, comment.id)),
                    );
                edit = edit.child(controls);
                if let Some(error) = &editor.error {
                    edit = edit.child(
                        text(error.clone())
                            .font(k.ty.small)
                            .color(k.c.danger.fg)
                            .w_full()
                            .wrap_anywhere()
                            .key(format!(
                                "diff-comment-edit-error-{}-{}",
                                thread.id, comment.id
                            )),
                    );
                }
                block = block.child(edit);
            }
        } else {
            block = block.child(super::prs::comment_markdown(
                k,
                body,
                format!("diff-comment-body-{}-{}", thread.id, comment.id),
                &view.prose,
            ));
        }
        if index == 0 {
            card = card.child(block);
        } else {
            replies.push(block);
        }
    }
    if !replies.is_empty() {
        let mut column = col().w_full().min_w(0.0).gap(8.0).pt(1.0);
        for reply in replies {
            column = column.child(reply);
        }
        card = card.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_stretch()
                .child(el().w(1.0).fill(k.c.border_muted.alpha(0.7)))
                .child(col().grow(1.0).min_w(0.0).pl(8.0).child(column)),
        );
    }
    if !thread.is_system() {
        let composing = view.composer.as_ref().is_some_and(|composer| {
            composer
                .reply
                .as_ref()
                .is_some_and(|reply| reply.thread_id == thread.id)
        });
        if composing && let Some(composer) = &view.composer {
            card = card.child(comment_composer(k, composer, compact));
        }
        if let Some((thread_id, error)) = &view.thread_error
            && *thread_id == thread.id
        {
            card = card.child(
                text(error.clone())
                    .font(k.ty.small)
                    .color(k.c.danger.fg)
                    .w_full()
                    .wrap_anywhere()
                    .key(format!("diff-thread-error-{}", thread.id)),
            );
        }
    }
    card
}

/// A multi-line anchor is the one piece of scope the inline card still needs; a single line is
/// implied by where the card sits.
fn thread_range_label(thread: &PrThread) -> Option<String> {
    let anchor = thread.anchor()?;
    (anchor.end_line > anchor.line).then(|| format!("Lines {}–{}", anchor.line, anchor.end_line))
}

/// The inline card's one overflow trigger. Reply lives in this menu too, so the card keeps no
/// permanent action row.
fn diff_thread_menu_trigger(k: &Kit, thread_id: i64, open: bool) -> El {
    IconButton::new(&icons::MORE)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .expanded(open)
        .help(if open {
            "Hide thread actions"
        } else {
            "Thread actions"
        })
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            s.toggle_diff_thread_menu(thread_id);
            tx.instant();
        })
        .build(k)
        .key(format!("diff-thread-menu-{thread_id}"))
}

fn diff_thread_overflow_menu(k: &Kit, view: &DiffView, thread: &PrThread) -> El {
    let mut menu = row()
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .center_y()
        .key(format!("diff-thread-menu-panel-{}", thread.id))
        .child(el().grow(1.0));
    if view.thread_busy == Some(thread.id) {
        return menu;
    }
    if thread.reply_parent().is_some() {
        let thread_id = thread.id;
        menu = menu.child(
            text_action_tx(
                k,
                "Reply",
                k.c.text_accent,
                move |s: &mut State, tx: &mut rune::Tx| {
                    s.start_diff_reply(thread_id);
                    tx.instant();
                },
            )
            .key(format!("diff-thread-menu-reply-{}", thread.id))
            .help("Reply to this comment thread"),
        );
    }
    if thread.is_active() {
        menu = menu
            .child(diff_thread_status_menu_action(
                k,
                thread.id,
                ThreadStatus::Fixed,
            ))
            .child(diff_thread_status_menu_action(
                k,
                thread.id,
                ThreadStatus::Closed,
            ));
    } else if thread.status_is("closed") {
        menu = menu.child(diff_thread_status_menu_action(
            k,
            thread.id,
            ThreadStatus::Active,
        ));
    } else {
        menu = menu
            .child(diff_thread_status_menu_action(
                k,
                thread.id,
                ThreadStatus::Active,
            ))
            .child(diff_thread_status_menu_action(
                k,
                thread.id,
                ThreadStatus::Closed,
            ));
    }
    menu
}

fn diff_thread_status_menu_action(k: &Kit, thread_id: i64, status: ThreadStatus) -> El {
    let color = match status {
        ThreadStatus::Fixed => k.c.success.fg,
        ThreadStatus::Active => k.c.text_accent,
        ThreadStatus::Closed => k.c.text_muted,
    };
    text_action_tx(
        k,
        status.action_label(),
        color,
        move |s: &mut State, tx: &mut rune::Tx| {
            s.set_diff_thread_status(thread_id, status);
            tx.instant();
        },
    )
    .key(format!(
        "diff-thread-menu-{}-{thread_id}",
        status.action_key()
    ))
    .help(format!(
        "{} this comment thread on Azure DevOps (status: {})",
        status.action_label(),
        status.as_str()
    ))
}

fn diff_comment_menu_trigger(k: &Kit, thread_id: i64, comment_id: i64, open: bool) -> El {
    IconButton::new(&icons::MORE)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .expanded(open)
        .help(if open {
            "Hide comment actions"
        } else {
            "Comment actions"
        })
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            s.toggle_diff_comment_menu(thread_id, comment_id);
            tx.instant();
        })
        .build(k)
        .key(format!("diff-comment-menu-{thread_id}-{comment_id}"))
}

fn diff_comment_overflow_menu(k: &Kit, thread_id: i64, comment_id: i64) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .center_y()
        .key(format!("diff-comment-menu-panel-{thread_id}-{comment_id}"))
        .child(el().grow(1.0))
        .child(
            text_action_tx(
                k,
                "Edit",
                k.c.text_muted,
                move |s: &mut State, tx: &mut rune::Tx| {
                    s.begin_comment_edit(CommentSurface::Diff, thread_id, comment_id, false);
                    tx.instant();
                },
            )
            .key(format!("diff-comment-menu-edit-{thread_id}-{comment_id}"))
            .help("Edit your comment"),
        )
        .child(
            text_action_tx(
                k,
                "Delete",
                k.c.danger.fg,
                move |s: &mut State, tx: &mut rune::Tx| {
                    s.begin_comment_edit(CommentSurface::Diff, thread_id, comment_id, true);
                    tx.instant();
                },
            )
            .key(format!("diff-comment-menu-delete-{thread_id}-{comment_id}"))
            .help("Delete your comment"),
        )
}

pub(super) fn thread_status_tone(thread: &PrThread) -> Tone {
    match thread.status_label().to_ascii_lowercase().as_str() {
        "active" => Tone::Accent,
        "resolved" => Tone::Success,
        "fixed" | "bydesign" => Tone::Info,
        "pending" => Tone::Warning,
        _ => Tone::Muted,
    }
}

fn comment_composer(k: &Kit, composer: &crate::state::CommentComposer, compact: bool) -> El {
    let scope_copy = composer.scope_label();
    let placeholder = composer.placeholder();
    let mut body = col()
        .key("diff-comment-composer")
        .w_full()
        .min_h(0.0)
        .padding(if compact { 6.0 } else { 10.0 })
        .gap(if compact { 4.0 } else { 6.0 });
    // The composer keeps its scope label at every width: it is the one line that says what the
    // draft will attach to. Only the quoted parent collapses in the compact diff.
    body = body.child(
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(
                text(scope_copy.clone())
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted)
                    .truncate()
                    .help(scope_copy),
            )
            .child(el().grow(1.0)),
    );
    if !compact && let Some(reply) = &composer.reply {
        let mut context = col().w_full().min_w(0.0).gap(1.0);
        if let Some(author) = &reply.parent_author {
            context = context.child(
                text(format!("Replying to {author}"))
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted)
                    .truncate(),
            );
        }
        if let Some(parent_body) = &reply.parent_body {
            context = context.child(
                text(format!("“{parent_body}”"))
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .w_full()
                    .wrap(),
            );
        }
        body = body.child(context);
    }
    body = body.child(
        TextArea::new(&composer.text)
            .label(placeholder.clone())
            .placeholder(placeholder)
            .rows(2)
            .max_height(if compact { 56.0 } else { 92.0 })
            .width(None)
            .reveal_caret_on_focus(true)
            .disabled(composer.posting)
            .on_edit(|s: &mut State| {
                &mut s
                    .diff_view
                    .as_mut()
                    .expect("diff open")
                    .composer
                    .as_mut()
                    .expect("composer open")
                    .text
            })
            .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
                mention_input_key(s, ev, MentionSurface::Diff)
            })
            .on_submit(|s: &mut State, _: &mut rune::Tx| s.submit_diff_comment())
            .build(k)
            .key("diff-comment-input")
            .on_mount(|_: &mut State, tx: &mut rune::Tx| {
                tx.focus("diff-comment-input", false);
                tx.scroll_center("diff-comment-input");
            }),
    );
    if composer.mention.open {
        body = body.child(mention_results(k, &composer.mention, MentionSurface::Diff));
    }
    if let Some(error) = &composer.error {
        body = body.child(
            text(error.clone())
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .w_full()
                .wrap_anywhere(),
        );
    }
    let mut actions = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            Button::new(if composer.posting {
                "Posting…"
            } else if composer.reply.is_some() {
                "Reply"
            } else {
                "Comment"
            })
            .variant(ButtonVariant::Submit)
            .icon(&icons::COMMENT)
            .control_size(ControlSize::Small)
            .disabled(composer.posting)
            .help(if composer.reply.is_some() {
                "Post reply (⌘↵)"
            } else {
                "Post comment (⌘↵)"
            })
            .on_press(|s: &mut State| s.submit_diff_comment())
            .build(k)
            .key("diff-comment-submit"),
        )
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(composer.posting)
                .on_press(|s: &mut State| {
                    s.cancel_diff_comment();
                })
                .build(k)
                .key("diff-comment-cancel"),
        )
        .child(el().grow(1.0));
    if composer.posting {
        actions = actions.child(Spinner::new().size(12.0).build(k)).child(
            text("Posting to Azure DevOps…")
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    body.child(actions)
}

fn new_line_composer<'a>(
    view: &'a DiffView,
    path: &str,
    side: CommentSide,
    line: u32,
) -> Option<&'a crate::state::CommentComposer> {
    let composer = view.composer.as_ref()?;
    if composer.reply.is_some() {
        return None;
    }
    match &composer.target {
        crate::comments::ThreadTarget::Line {
            path: target_path,
            side: target_side,
            line: target_line,
            ..
        } if *target_side == side
            && *target_line == line
            && target_path.trim_start_matches('/') == path.trim_start_matches('/') =>
        {
            Some(composer)
        }
        _ => None,
    }
}

fn inline_composer_block(k: &Kit, composer: &crate::state::CommentComposer, compact: bool) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .items_start()
        .child(el().w(INLINE_INDENT).shrink())
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .pr(4.0)
                .pb(4.0)
                .child(comment_composer(k, composer, compact)),
        )
}

fn unified_lines(
    k: &Kit,
    view: &DiffView,
    path: &str,
    compact: bool,
    lines: &[DiffLine],
    inline: &InlineLayout<'_>,
    find_lines: &std::collections::HashMap<usize, Vec<FindHit>>,
) -> El {
    let wrap = view.wraps();
    let width = viewport_width(path, wrap);
    let content = content_width(lines, wrap);
    let mut rendered = col()
        .gap(0.0)
        .py(6.0)
        .selection_group(true)
        .selection_copy(|selection| copy_with_blank_lines(selection.text()))
        .on_selection_change(note_diff_selection)
        .key("diff-lines");
    // Wrapped rows fill the pane. Unwrapped rows keep the code's natural width so the viewport
    // scrolls sideways; hunk headers and cards are capped to the pane instead.
    rendered = if wrap {
        rendered.w_full()
    } else {
        rendered.min_w(content)
    };
    let sticky_hunks = inline.total == 0;
    let cap = if view.show_all_inline_threads {
        usize::MAX
    } else {
        INLINE_THREAD_CAP
    };
    let plans = thread_plans(
        (0..lines.len()).map(|index| inline.rows[index].len()),
        inline.total,
        cap,
    );
    for (index, plan) in plans.iter().enumerate().take(lines.len()) {
        rendered = rendered.child(unified_row(
            k,
            view,
            path,
            compact,
            lines,
            inline,
            find_lines,
            index,
            sticky_hunks,
            wrap,
            width,
            content,
            *plan,
        ));
    }
    rendered
}

/// How many inline cards a row may show, and whether it carries the single "show all" affordance.
/// The plan is computed once per file so the row builder stays a pure function of its row index
/// and the file-wide cap keeps a heavily reviewed diff from becoming an unbounded wall.
#[derive(Clone, Copy, Default)]
struct ThreadPlan {
    shown: usize,
    show_all_remaining: Option<usize>,
}

fn thread_plans(counts: impl Iterator<Item = usize>, total: usize, cap: usize) -> Vec<ThreadPlan> {
    let mut plans = Vec::new();
    let mut shown = 0usize;
    let mut show_all_added = false;
    for count in counts {
        let cards = count.min(cap.saturating_sub(shown));
        shown += cards;
        let show_all_remaining = if cards < count && !show_all_added {
            show_all_added = true;
            Some(total.saturating_sub(shown))
        } else {
            None
        };
        plans.push(ThreadPlan {
            shown: cards,
            show_all_remaining,
        });
    }
    plans
}

/// One unified-diff row: the code line plus, underneath it, the open composer and the line
/// threads it anchors. The row is index-addressed and pure, so the follow-up virtualization
/// phase can build only the visible rows with `El::virtual_rows`; hunk rows are sticky headers.
#[allow(clippy::too_many_arguments)]
fn unified_row(
    k: &Kit,
    view: &DiffView,
    path: &str,
    compact: bool,
    lines: &[DiffLine],
    inline: &InlineLayout<'_>,
    find_lines: &std::collections::HashMap<usize, Vec<FindHit>>,
    index: usize,
    sticky_hunks: bool,
    wrap: bool,
    width: Option<f32>,
    content: f32,
    plan: ThreadPlan,
) -> El {
    let line = &lines[index];
    let range_covered = view.draft_line_range().is_some_and(|(side, start, end)| {
        line_anchor(line).is_some_and(|(line_side, line_no)| {
            line_side == side && start <= line_no && line_no <= end
        })
    });
    let line_el = diff_line(
        k,
        line,
        view.selected_line,
        inline.counts[index],
        sticky_hunks,
        !view.comments_hidden,
        find_lines.get(&index).map(Vec::as_slice).unwrap_or(&[]),
        view.find.active,
        range_covered,
        wrap,
        width,
        content,
        None,
    )
    .key(format!("diff-nav-row-{index}"));
    let composer = (!view.comments_hidden)
        .then(|| line_anchor(line))
        .flatten()
        .and_then(|(side, line_no)| new_line_composer(view, path, side, line_no))
        .map(|composer| inline_composer_block(k, composer, compact));
    let threads = inline.rows.get(index).filter(|threads| !threads.is_empty());
    if composer.is_none() && threads.is_none() {
        return line_el;
    }
    let mut row = col().gap(0.0).min_w(0.0).child(line_el);
    if wrap {
        row = row.w_full();
    }
    if let Some(composer) = composer {
        row = row.child(constrain_pane_width(composer, width));
    }
    if let Some(threads) = threads {
        let mut block = col()
            .gap(4.0)
            .py(2.0)
            .key(format!("diff-inline-row-{index}"));
        block = if wrap {
            block.w_full()
        } else {
            block.min_w(0.0)
        };
        for thread in threads.iter().take(plan.shown) {
            block = block.child(inline_thread_card(k, view, thread, compact));
        }
        if let Some(remaining) = plan.show_all_remaining {
            block = block.child(inline_show_all(k, remaining));
        }
        row = row.child(constrain_pane_width(block, width));
    }
    row
}

/// Keep a full-width part of an unwrapped row (a hunk header, an inline card) at the pane's width
/// and pinned to its left edge, instead of stretching to the wide code. `sticky_left` means it
/// stays readable while the code under it scrolls sideways.
fn constrain_pane_width(el: El, width: Option<f32>) -> El {
    match width {
        Some(width) => el.w(width).sticky_left(0.0),
        None => el,
    }
}

struct SplitRow<'a> {
    left: Option<&'a DiffLine>,
    right: Option<&'a DiffLine>,
    hunk: Option<&'a DiffLine>,
    left_index: Option<usize>,
    right_index: Option<usize>,
    indices: Vec<usize>,
}

fn split_rows(lines: &[DiffLine]) -> Vec<SplitRow<'_>> {
    let mut rows = Vec::new();
    let mut index = 0usize;
    while index < lines.len() {
        match lines[index].kind {
            DiffLineKind::Hunk => {
                rows.push(SplitRow {
                    left: None,
                    right: None,
                    hunk: Some(&lines[index]),
                    left_index: None,
                    right_index: None,
                    indices: vec![index],
                });
                index += 1;
            }
            DiffLineKind::Context => {
                rows.push(SplitRow {
                    left: Some(&lines[index]),
                    right: Some(&lines[index]),
                    hunk: None,
                    left_index: Some(index),
                    right_index: Some(index),
                    indices: vec![index],
                });
                index += 1;
            }
            DiffLineKind::Removed | DiffLineKind::Added => {
                let mut removed = Vec::new();
                while index < lines.len() && lines[index].kind == DiffLineKind::Removed {
                    removed.push((index, &lines[index]));
                    index += 1;
                }
                let mut added = Vec::new();
                while index < lines.len() && lines[index].kind == DiffLineKind::Added {
                    added.push((index, &lines[index]));
                    index += 1;
                }
                let pairs = removed.len().max(added.len());
                for pair in 0..pairs {
                    let left = removed.get(pair).copied();
                    let right = added.get(pair).copied();
                    let mut indices = Vec::with_capacity(2);
                    if let Some((row_index, _)) = left {
                        indices.push(row_index);
                    }
                    if let Some((row_index, _)) = right {
                        indices.push(row_index);
                    }
                    rows.push(SplitRow {
                        left: left.map(|(_, line)| line),
                        right: right.map(|(_, line)| line),
                        hunk: None,
                        left_index: left.map(|(row_index, _)| row_index),
                        right_index: right.map(|(row_index, _)| row_index),
                        indices,
                    });
                }
                if removed.is_empty() && added.is_empty() {
                    index += 1;
                }
            }
        }
    }
    rows
}

fn split_columns(k: &Kit, ratio: f32) -> El {
    let side = |label: &str, weight: f32| -> El {
        row().grow(weight).min_w(0.0).child(
            row()
                .w_full()
                .min_w(0.0)
                .py(3.0)
                .pl(4.0)
                .center_y()
                .child(el().w(38.0).pr(6.0))
                .child(el().w(14.0))
                .child(el().w(20.0))
                .child(text(label).font(k.ty.small).color(k.c.text_faint).grow(1.0)),
        )
    };
    row()
        .w_full()
        .center_y()
        .fill(k.c.layer_02)
        .child(side("Old", ratio))
        .child(
            el().w(DIFF_COLUMNS_DIVIDER_WIDTH)
                .h(18.0)
                .fill(k.c.border_muted),
        )
        .child(side("New", 1.0 - ratio))
}

#[allow(clippy::too_many_arguments)]
fn split_side_row(
    k: &Kit,
    path: &str,
    line: Option<&DiffLine>,
    selected_line: Option<DiffLineSelection>,
    thread_count: usize,
    new_side: bool,
    comments_visible: bool,
    find_hits: &[FindHit],
    find_active: Option<FindAnchor>,
    range: Option<(CommentSide, u32, u32)>,
    wrap: bool,
    pane: Option<f32>,
    weight: Option<f32>,
    syntax: Option<&[rune::Span]>,
) -> El {
    let kind = line.map_or(DiffLineKind::Context, |line| line.kind);
    let anchor = line.and_then(|line| split_line_anchor(line, new_side));
    let selected = anchor.is_some_and(|(side, line_no)| {
        selected_line
            == Some(DiffLineSelection {
                side,
                line: line_no,
            })
    });
    let range_covered = anchor.is_some_and(|(side, line_no)| {
        range.is_some_and(|(range_side, start, end)| {
            range_side == side && start <= line_no && line_no <= end
        })
    });
    let (fill, fg, marker) = match kind {
        DiffLineKind::Added => (k.c.success.fg.alpha(0.09), k.c.text_base, "+"),
        DiffLineKind::Removed => (k.c.danger.fg.alpha(0.09), k.c.text_base, "−"),
        _ => (Color::TRANSPARENT, k.c.text_muted, " "),
    };
    let indicator = if !comments_visible {
        el().w(20.0)
    } else if thread_count > 0 {
        row()
            .w(20.0)
            .gap(2.0)
            .center_y()
            .child(icon_el(&icons::COMMENT, 11.0, k.c.icon_accent))
            .child(if thread_count > 1 {
                text(thread_count.to_string())
                    .font(k.ty.small)
                    .color(k.c.icon_accent)
            } else {
                el()
            })
    } else if let Some((side, line_no)) = anchor {
        el().w(20.0)
            .center()
            .group_opacity(0.0, 1.0)
            .child(icon(&icons::COMMENT, 10.0).color(k.c.icon_faint.alpha(0.55)))
            .key(format!(
                "diff-line-comment-{}-{line_no}",
                match side {
                    CommentSide::Left => "left",
                    CommentSide::Right => "right",
                }
            ))
            .help(format!("Comment on line {line_no}"))
    } else {
        el().w(20.0)
    };
    // Mirror unified mode: the gutter owns line comments, and the code column selects text.
    let mut gutter = row()
        .items_start()
        .child(
            text(
                split_line_number(line, new_side)
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
            )
            .font(k.ty.mono)
            .color(k.c.text_faint)
            .w(38.0)
            .pr(6.0),
        )
        .child(
            text(marker)
                .font(k.ty.mono)
                .color(match kind {
                    DiffLineKind::Added => k.c.success.fg,
                    DiffLineKind::Removed => k.c.danger.fg,
                    _ => k.c.text_faint,
                })
                .w(14.0),
        )
        .child(indicator);
    if comments_visible && let Some((side, line_no)) = anchor {
        // The row is the hover group; keep the gutter free of nearer hover paint so hovering the
        // code also reveals this gutter's affordance.
        gutter = gutter
            .press_on_down()
            .key(format!(
                "diff-line-{}-{line_no}",
                match side {
                    CommentSide::Left => "left",
                    CommentSide::Right => "right",
                }
            ))
            .help(format!(
                "Comment on line {line_no}. Shift-click another line to extend."
            ))
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                if let Some(view) = s.diff_view.as_mut()
                    && view.split_copy_side != Some(side)
                {
                    view.split_copy_side = Some(side);
                }
                s.comment_on_diff_gutter(side, line_no, tx.mods().shift);
            });
    }
    let row_fill = if selected {
        k.c.bg_accent.alpha(0.16)
    } else if range_covered {
        k.c.bg_accent.alpha(0.09)
    } else {
        fill
    };
    let mut gutter = gutter;
    if pane.is_some() {
        gutter = gutter
            .fill(opaque_over(k.c.bg_base, row_fill))
            .sticky_left(0.0);
    }
    let mut row = row().min_w(0.0).items_start().fill(row_fill);
    if let Some(weight) = weight {
        row = row.grow(weight).min_w(0.0);
    } else if pane.is_none() {
        row = row.w_full().grow(1.0);
    }
    if comments_visible {
        row = row.hover_group();
    }
    row.child(gutter)
        .child({
            let code_text = line
                .map(|line| selectable_line_text(&line.text))
                .unwrap_or_default();
            let mut code = match syntax {
                Some(spans) if !spans.is_empty() => rich(code_text, spans.to_vec()),
                _ => text(code_text),
            };
            code = code
                .font(k.ty.mono)
                .color(fg)
                .selectable(true)
                .selection_color(k.selection());
            code = if wrap {
                code.wrap_anywhere().grow(1.0)
            } else {
                code.nowrap()
            };
            if let Some((side, line_no)) = anchor {
                code = code
                    .key(format!(
                        "diff-code-{}-{line_no}",
                        match side {
                            CommentSide::Left => "left",
                            CommentSide::Right => "right",
                        }
                    ))
                    // Track a caret-only click too, so Cmd/Ctrl+A after clicking a pane copies
                    // that pane rather than the flow's last text (which is on the new side).
                    .on_press(move |s: &mut State, _: &mut rune::Tx| {
                        if let Some(view) = s.diff_view.as_mut()
                            && view.split_copy_side != Some(side)
                        {
                            view.split_copy_side = Some(side);
                        }
                    });
            }
            if let Some(line) = line {
                let highlights = line_highlights(k, line, find_hits, find_active);
                if !highlights.is_empty() {
                    code = code.text_highlights(highlights);
                }
            }
            code
        })
        .key(format!(
            "diff-split-{}-{}-{row_marker}",
            line.and_then(|line| line.old_no).unwrap_or(0),
            line.and_then(|line| line.new_no).unwrap_or(0),
            row_marker = if new_side { "new" } else { "old" }
        ))
        .help(path.to_string())
}

/// The pane a selected line belongs to in the side-by-side layout. Code rows carry an explicit
/// side in their key; an empty opposite-pane cell has no key, so its split-row wrapper says
/// which pane it is in.
fn split_text_side(text: &rune::SelectedText) -> Option<&'static str> {
    if let Some(key) = text.key() {
        if key.starts_with("diff-code-left-") || key.starts_with("diff-whole-file-code-left-") {
            return Some("left");
        }
        if key.starts_with("diff-code-right-") || key.starts_with("diff-whole-file-code-right-") {
            return Some("right");
        }
    }
    let wrapper = text
        .path()
        .split('/')
        .rev()
        .find(|part| part.starts_with("diff-split-"))?;
    if wrapper.ends_with("-old") {
        Some("left")
    } else if wrapper.ends_with("-new") {
        Some("right")
    } else {
        None
    }
}

fn split_side_name(side: CommentSide) -> &'static str {
    match side {
        CommentSide::Left => "left",
        CommentSide::Right => "right",
    }
}

fn split_comment_side(name: &str) -> Option<CommentSide> {
    match name {
        "left" => Some(CommentSide::Left),
        "right" => Some(CommentSide::Right),
        _ => None,
    }
}

/// Parse one diff/whole-file code key into its side and 1-based line number. The required prefix
/// keeps selections that belong to another content mode or file group out of the range model.
fn parse_diff_code_key(key: &str, prefix: &str) -> Option<(CommentSide, u32)> {
    let rest = key.strip_prefix(prefix)?;
    let (side, line) = rest.split_once('-')?;
    let side = split_comment_side(side)?;
    let line = line.parse().ok()?;
    Some((side, line))
}

/// Remember the pane a drag, Shift-click or plain line click is working in, and track the current
/// code text selection as a same-file, same-side line span for gutter comment ranges. Cmd/Ctrl+A
/// later selects the whole flow (both panes stay in tree order), but copying stays in this pane.
/// A cross-side or cleared selection clears the range so the gutter falls back to one line.
/// Updating this only records selection; it never opens a composer or starts network work.
pub(super) fn note_diff_selection(s: &mut State, change: &rune::SelectionChange, _: &mut rune::Tx) {
    let Some(view) = s.diff_view.as_mut() else {
        return;
    };
    let Some(selection) = change.selection() else {
        view.selected_line_range = None;
        return;
    };
    // An explicit code selection wins over any first-diff reveal still waiting for content.
    view.cancel_first_diff_scroll();
    let mut sides = selection
        .texts()
        .iter()
        .filter(|text| text.is_selected())
        .filter_map(split_text_side);
    if let Some(first) = sides.next()
        && sides.all(|side| side == first)
        && let Some(side) = split_comment_side(first)
        && view.split_copy_side != Some(side)
    {
        view.split_copy_side = Some(side);
    }
    if view.comments_hidden {
        view.selected_line_range = None;
        return;
    }
    let prefix = match view.content_mode {
        DiffContentMode::Diff => "diff-code-",
        DiffContentMode::File => "diff-whole-file-code-",
    };
    let split = view.effective_layout() == DiffLayout::SideBySide;
    let mut lines: Vec<(CommentSide, u32)> = Vec::new();
    for text in selection.texts().iter().filter(|text| text.is_selected()) {
        let Some(key) = text.key() else {
            continue;
        };
        if let Some(parsed) = parse_diff_code_key(key, prefix) {
            lines.push(parsed);
        }
    }
    let next = if lines.is_empty() {
        None
    } else if split {
        // Side-by-side rows place both panes in tree order, so a vertical drag inside one pane
        // necessarily spans the opposite pane's texts between its rows. The selection's first and
        // last code texts name the active pane; crossing panes changes that side and is ignored.
        let first = lines.first().map(|(side, _)| *side);
        let last = lines.last().map(|(side, _)| *side);
        if first.is_some() && first == last {
            first.and_then(|side| {
                let mut start = u32::MAX;
                let mut end = 0u32;
                for &(line_side, line) in &lines {
                    if line_side != side {
                        continue;
                    }
                    start = start.min(line);
                    end = end.max(line);
                }
                (start <= end).then_some(crate::state::DiffLineRange { side, start, end })
            })
        } else {
            None
        }
    } else {
        // Unified rows are not interleaved by pane: any cross-side selection is mixed.
        match lines.first().map(|(side, _)| *side) {
            Some(side) if lines.iter().all(|(line_side, _)| *line_side == side) => {
                let start = lines.iter().map(|(_, line)| *line).min().unwrap_or(0);
                let end = lines.iter().map(|(_, line)| *line).max().unwrap_or(0);
                Some(crate::state::DiffLineRange { side, start, end })
            }
            _ => None,
        }
    };
    if view.selected_line_range != next {
        view.selected_line_range = next;
    }
}

/// Copy the selected pane of a side-by-side diff, not both panes. A one-pane selection names its
/// side; Cmd/Ctrl+A spans both, so the pane last clicked or selected (`preferred`) wins. Blank
/// lines keep their sentinel until the copy is flattened.
fn split_selection_copy(
    selection: &rune::TextSelection,
    preferred: Option<CommentSide>,
) -> Option<String> {
    let selected: Vec<&rune::SelectedText> = selection
        .texts()
        .iter()
        .filter(|text| text.is_selected())
        .collect();
    if selected.is_empty() {
        return None;
    }
    let sides: Vec<&'static str> = selected
        .iter()
        .filter_map(|text| split_text_side(text))
        .collect();
    let side = if sides
        .first()
        .is_some_and(|first| sides.iter().all(|side| side == first))
    {
        *sides.first()?
    } else if let Some(preferred) = preferred {
        split_side_name(preferred)
    } else {
        let focus = if selection.backward() {
            selected.first()
        } else {
            selected.last()
        };
        focus.and_then(|text| split_text_side(text))?
    };
    let mut out = String::new();
    let mut first = true;
    for text in selected {
        if split_text_side(text) != Some(side) {
            continue;
        }
        if !first {
            out.push('\n');
        }
        first = false;
        let value = text.text();
        out.push_str(if value == EMPTY_SOURCE_LINE {
            ""
        } else {
            value
        });
    }
    Some(out)
}

#[allow(clippy::too_many_arguments)]
fn split_lines(
    k: &Kit,
    view: &DiffView,
    path: &str,
    compact: bool,
    lines: &[DiffLine],
    inline: &InlineLayout<'_>,
    find_lines: &std::collections::HashMap<usize, Vec<FindHit>>,
    columns: DiffColumnsLayout,
    change_map: Option<El>,
) -> El {
    let wrap = view.wraps();
    if !wrap {
        return split_panes(
            k, view, path, compact, lines, inline, find_lines, change_map, columns,
        );
    }
    let preferred_side = view.split_copy_side;
    let mut rendered = col()
        .gap(0.0)
        .py(6.0)
        .selection_group(true)
        .selection_copy(move |selection| split_selection_copy(selection, preferred_side))
        .on_selection_change(note_diff_selection)
        .key("diff-lines");
    rendered = rendered.w_full();
    let rows = split_rows(lines);
    let row_threads: Vec<Vec<&PrThread>> = rows
        .iter()
        .map(|row| {
            let mut threads: Vec<&PrThread> = Vec::new();
            for index in &row.indices {
                for thread in &inline.rows[*index] {
                    if !threads.iter().any(|existing| existing.id == thread.id) {
                        threads.push(thread);
                    }
                }
            }
            threads
        })
        .collect();
    let cap = if view.show_all_inline_threads {
        usize::MAX
    } else {
        INLINE_THREAD_CAP
    };
    let plans = thread_plans(row_threads.iter().map(Vec::len), inline.total, cap);
    let draft_range = view.draft_line_range();
    for (row_index, split_row) in rows.iter().enumerate() {
        rendered = rendered.child(split_row_el(
            k,
            view,
            path,
            compact,
            inline,
            find_lines,
            row_index,
            split_row,
            &row_threads[row_index],
            plans[row_index],
            draft_range,
            columns.ratio,
            wrap,
            None,
        ));
    }
    rendered
}

fn pane_unit_height(key: &str) -> f32 {
    rune::memo::layout(key)
        .map(|rect| rect[3])
        .filter(|height| height.is_finite() && *height > 0.0)
        .unwrap_or(0.0)
}

fn pane_hunk(k: &Kit, hunk: &DiffLine, key: Option<String>, pane: Option<f32>) -> El {
    let mut row = row().px(12.0).py(3.0).fill(k.c.layer_02);
    if let Some(width) = pane {
        row = row.w(width).sticky_left(0.0);
    }
    row = row.sticky_top(0.0);
    if let Some(key) = key {
        row = row.key(key);
    }
    row.child(
        text(hunk.text.clone())
            .font(k.ty.mono)
            .color(k.c.text_faint)
            .wrap_anywhere(),
    )
}

/// Unwrapped split: one horizontal viewport per pane, each with its own fixed gutter. The panes
/// share a vertical offset through [`crate::state::SplitPaneScroll`] and a small spacer keeps the
/// paired rows level when a card or composer makes one side taller. Full-width inline cards keep
/// the existing look without making either pane as wide as the widest line.
#[allow(clippy::too_many_arguments)]
fn split_panes(
    k: &Kit,
    view: &DiffView,
    path: &str,
    compact: bool,
    lines: &[DiffLine],
    inline: &InlineLayout<'_>,
    find_lines: &std::collections::HashMap<usize, Vec<FindHit>>,
    change_map: Option<El>,
    columns: DiffColumnsLayout,
) -> El {
    let key = format!("diff-scroll-{path}");
    let pane_left = columns.left_width;
    let pane_right = columns.right_width;
    let rows = split_rows(lines);
    let mut side_threads: Vec<[Vec<&PrThread>; 2]> = Vec::with_capacity(rows.len());
    for row in &rows {
        let mut sides: [Vec<&PrThread>; 2] = [Vec::new(), Vec::new()];
        for index in &row.indices {
            for thread in &inline.rows[*index] {
                let side = thread
                    .anchor_range()
                    .map_or(CommentSide::Right, |(side, _, _)| side);
                let bucket = match side {
                    CommentSide::Left => &mut sides[0],
                    CommentSide::Right => &mut sides[1],
                };
                if !bucket.iter().any(|existing| existing.id == thread.id) {
                    bucket.push(thread);
                }
            }
        }
        side_threads.push(sides);
    }
    let cap = if view.show_all_inline_threads {
        usize::MAX
    } else {
        INLINE_THREAD_CAP
    };
    let plans = thread_plans(
        side_threads
            .iter()
            .flat_map(|sides| sides.iter().map(Vec::len)),
        inline.total,
        cap,
    );
    let draft_range = view.draft_line_range();
    let preferred_side = view.split_copy_side;
    let mut left_col = col().min_w(0.0);
    let mut right_col = col().min_w(0.0);
    for (row_index, split_row) in rows.iter().enumerate() {
        if let Some(hunk) = split_row.hunk {
            left_col = left_col.child(pane_hunk(
                k,
                hunk,
                Some(format!("diff-split-hunk-{row_index}")),
                pane_left,
            ));
            right_col = right_col.child(pane_hunk(k, hunk, None, pane_right));
            continue;
        }
        let left_count = split_row
            .left_index
            .map_or(0, |index| inline.left_counts[index]);
        let right_count = split_row
            .right_index
            .map_or(0, |index| inline.right_counts[index]);
        let active = view.find.active.filter(|active| active.part == 0);
        let left_hits = split_row
            .left_index
            .and_then(|index| find_lines.get(&index))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let right_hits = split_row
            .right_index
            .and_then(|index| find_lines.get(&index))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let left_active = active.filter(|active| split_row.left_index == Some(active.line));
        let right_active = active.filter(|active| {
            split_row.right_index == Some(active.line)
                && split_row.left_index != split_row.right_index
        });
        let mut left_unit = col().min_w(0.0).child(split_side_row(
            k,
            path,
            split_row.left,
            view.selected_line,
            left_count,
            false,
            !view.comments_hidden,
            left_hits,
            left_active,
            draft_range,
            false,
            pane_left,
            None,
            None,
        ));
        let mut right_unit = col().min_w(0.0).child(split_side_row(
            k,
            path,
            split_row.right,
            view.selected_line,
            right_count,
            true,
            !view.comments_hidden,
            right_hits,
            right_active,
            draft_range,
            false,
            pane_right,
            None,
            None,
        ));
        if !view.comments_hidden
            && let Some((side, line_no)) = split_row
                .left
                .and_then(|line| split_line_anchor(line, false))
                .or_else(|| {
                    split_row
                        .right
                        .and_then(|line| split_line_anchor(line, true))
                })
            && let Some(composer) = new_line_composer(view, path, side, line_no)
        {
            let block = constrain_pane_width(
                inline_composer_block(k, composer, compact),
                match side {
                    CommentSide::Left => pane_left,
                    CommentSide::Right => pane_right,
                },
            );
            match side {
                CommentSide::Left => left_unit = left_unit.child(block),
                CommentSide::Right => right_unit = right_unit.child(block),
            }
        }
        for (side_index, side) in [CommentSide::Left, CommentSide::Right]
            .into_iter()
            .enumerate()
        {
            let threads = &side_threads[row_index][side_index];
            if threads.is_empty() {
                continue;
            }
            let plan = plans[row_index * 2 + side_index];
            let mut block = col().gap(4.0).py(2.0).key(format!(
                "diff-inline-row-{row_index}-{}",
                if side == CommentSide::Left {
                    "old"
                } else {
                    "new"
                }
            ));
            block = constrain_pane_width(
                block,
                match side {
                    CommentSide::Left => pane_left,
                    CommentSide::Right => pane_right,
                },
            );
            for thread in threads.iter().take(plan.shown) {
                block = block.child(inline_thread_card(k, view, thread, compact));
            }
            if let Some(remaining) = plan.show_all_remaining {
                block = block.child(inline_show_all(k, remaining));
            }
            match side {
                CommentSide::Left => left_unit = left_unit.child(block),
                CommentSide::Right => right_unit = right_unit.child(block),
            }
        }
        let left_key = format!("diff-split-row-{row_index}");
        let right_key = format!("diff-split-unit-{row_index}-new");
        let left_height = pane_unit_height(&left_key);
        let right_height = pane_unit_height(&right_key);
        left_col = left_col.child(left_unit.key(left_key));
        right_col = right_col.child(right_unit.key(right_key));
        // A card or composer only grows one pane. Match its measured height on the other side so
        // the next paired row and hunk header still line up; a new card settles one frame later.
        if left_height > right_height + 0.5 {
            right_col = right_col.child(el().h(left_height - right_height));
        } else if right_height > left_height + 0.5 {
            left_col = left_col.child(el().h(right_height - left_height));
        }
    }

    let style = rune_kit::ScrollBarStyle::from_kit(k)
        .always_visible()
        .width(4.0)
        .hover_width(5.0)
        .thumb(k.c.border_strong)
        .thumb_hover(k.c.text_muted)
        .track(k.c.layer_02);
    let sync_left = Rc::clone(&view.split_scroll);
    let sync_right = Rc::clone(&view.split_scroll);
    let left_pane = col()
        .key(format!("diff-pane-scroll-{path}-old"))
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .scroll_xy()
        .scroll_anchor()
        .scroll_edge_fade(16.0)
        .on_scroll_offset(view.find.watch_scroll())
        .on_scroll_offset(move |pos: rune::ScrollPos| {
            record_split_scroll(&sync_left, 0, pos);
        })
        .child(left_col)
        .scroll_bars_xy_styled(style, style.horizontal());
    let mut right_pane = col()
        .key(format!("diff-pane-scroll-{path}-new"))
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .scroll_xy()
        .scroll_anchor()
        .scroll_edge_fade(16.0)
        .on_scroll_offset(view.find.watch_scroll())
        .on_scroll_offset(move |pos: rune::ScrollPos| {
            record_split_scroll(&sync_right, 1, pos);
        })
        .child(right_col)
        .scroll_bars_xy_styled(style, style.horizontal());
    if let Some(map) = change_map {
        right_pane = right_pane.child(map);
    }
    let min_pane = crate::state::diff_columns_min_size(columns.available);
    let split = SplitPane::horizontal(columns.ratio, left_pane, right_pane)
        .key("diff-columns-split")
        .handle_key("diff-columns-splitter")
        .label("Resize the old and new diff columns")
        .help(
            "Drag the divider, or focus it and use the arrow keys, to resize the old and new code columns",
        )
        .min_sizes(min_pane, min_pane)
        .divider_width(DIFF_COLUMNS_DIVIDER_WIDTH)
        .divider_color(k.c.border_muted)
        .active_color(k.c.border_focus)
        .handle_size(DIFF_COLUMNS_HANDLE_SIZE)
        .handle_hit_slop(hit_slop_to_min(DIFF_COLUMNS_HANDLE_SIZE))
        .tab_stop(true)
        .step(DIFF_COLUMNS_SPLIT_STEP, DIFF_COLUMNS_SPLIT_COARSE_STEP)
        .on_change(|s: &mut State, ratio: f32| {
            s.set_diff_columns_ratio(ratio);
            s.save_diff_columns_ratio();
        })
        .build(k);
    row()
        .key(key)
        .w_full()
        .h_full()
        .min_h(0.0)
        .items_start()
        .selection_group(true)
        .selection_copy(move |selection| split_selection_copy(selection, preferred_side))
        .on_selection_change(note_diff_selection)
        .child(split)
}

/// Record one pane's scroll for [`State::sync_split_pane_scroll`](crate::state::State). A
/// programmatic mirror only updates the stored offset; it never becomes the leader, so the two
/// panes cannot chase each other.
fn record_split_scroll(
    sync: &Rc<std::cell::Cell<crate::state::SplitPaneScroll>>,
    side: usize,
    pos: rune::ScrollPos,
) {
    let mut state = sync.get();
    state.y[side] = pos.offset[1];
    // A hand scroll always leads. A programmatic move also leads when it lands somewhere the
    // other pane isn't (an initial reveal, a rebuild); a mirrored request that already matches
    // the other pane is ignored, so the two panes cannot chase each other.
    let differs = (state.y[side] - state.y[1 - side]).abs() > 0.5;
    if pos.source != rune::ScrollSource::Programmatic || differs {
        state.leader = Some(side);
        state.seq = state.seq.wrapping_add(1);
    }
    sync.set(state);
}

/// One side-by-side row: a hunk header, or the paired old/new line cells plus the composer and
/// thread cards that belong under them. Index-addressed and free of file-wide counters, so a
/// later virtualization pass can build one visible row at a time.
#[allow(clippy::too_many_arguments)]
fn split_row_el(
    k: &Kit,
    view: &DiffView,
    path: &str,
    compact: bool,
    inline: &InlineLayout<'_>,
    find_lines: &std::collections::HashMap<usize, Vec<FindHit>>,
    row_index: usize,
    split_row: &SplitRow<'_>,
    threads: &[&PrThread],
    plan: ThreadPlan,
    draft_range: Option<(CommentSide, u32, u32)>,
    columns_ratio: f32,
    wrap: bool,
    width: Option<f32>,
) -> El {
    if let Some(hunk) = split_row.hunk {
        let mut hunk_row = row()
            .key(format!("diff-split-hunk-{row_index}"))
            .px(12.0)
            .py(3.0)
            .fill(k.c.layer_02);
        hunk_row = if wrap {
            hunk_row.w_full()
        } else {
            constrain_pane_width(hunk_row, width)
        };
        return hunk_row.child(
            text(hunk.text.clone())
                .font(k.ty.mono)
                .color(k.c.text_faint)
                .wrap_anywhere(),
        );
    }
    let left_count = split_row
        .left_index
        .map_or(0, |index| inline.left_counts[index]);
    let right_count = split_row
        .right_index
        .map_or(0, |index| inline.right_counts[index]);
    let active = view.find.active.filter(|active| active.part == 0);
    let left_hits = split_row
        .left_index
        .and_then(|index| find_lines.get(&index))
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let right_hits = split_row
        .right_index
        .and_then(|index| find_lines.get(&index))
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    // A context row renders the same diff line in both panes. Key the active highlight on the
    // left pane only, so `scroll_center_in` has exactly one target; the ring still marks it.
    let left_active = active.filter(|active| split_row.left_index == Some(active.line));
    let right_active = active.filter(|active| {
        split_row.right_index == Some(active.line) && split_row.left_index != split_row.right_index
    });
    let mut line_row = row()
        .key(format!("diff-split-row-{row_index}"))
        .items_start()
        .child(split_side_row(
            k,
            path,
            split_row.left,
            view.selected_line,
            left_count,
            false,
            !view.comments_hidden,
            left_hits,
            left_active,
            draft_range,
            wrap,
            None,
            Some(columns_ratio),
            None,
        ))
        .child(
            el().w(DIFF_COLUMNS_DIVIDER_WIDTH)
                .h_full()
                .fill(k.c.border_muted),
        )
        .child(split_side_row(
            k,
            path,
            split_row.right,
            view.selected_line,
            right_count,
            true,
            !view.comments_hidden,
            right_hits,
            right_active,
            draft_range,
            wrap,
            None,
            Some(1.0 - columns_ratio),
            None,
        ));
    line_row = line_row.w_full();
    let composer = (!view.comments_hidden)
        .then(|| {
            split_row
                .left
                .and_then(|line| split_line_anchor(line, false))
                .or_else(|| {
                    split_row
                        .right
                        .and_then(|line| split_line_anchor(line, true))
                })
        })
        .flatten()
        .and_then(|(side, line_no)| new_line_composer(view, path, side, line_no))
        .map(|composer| inline_composer_block(k, composer, compact));
    if composer.is_none() && threads.is_empty() {
        return line_row;
    }
    let mut row = col().gap(0.0).min_w(0.0).child(line_row);
    if wrap {
        row = row.w_full();
    }
    if let Some(composer) = composer {
        row = row.child(constrain_pane_width(composer, width));
    }
    if !threads.is_empty() {
        let mut block = col()
            .gap(4.0)
            .py(2.0)
            .key(format!("diff-inline-row-{row_index}"));
        block = if wrap {
            block.w_full()
        } else {
            block.min_w(0.0)
        };
        for thread in threads.iter().take(plan.shown) {
            block = block.child(inline_thread_card(k, view, thread, compact));
        }
        if let Some(remaining) = plan.show_all_remaining {
            block = block.child(inline_show_all(k, remaining));
        }
        row = row.child(constrain_pane_width(block, width));
    }
    row
}

/// Syntax spans for each diff row on the old and new sides. Context rows belong to both sides;
/// hunk rows carry no code. The row order matches `lines`, so callers index by row position.
fn diff_row_syntax(
    k: &Kit,
    path: &str,
    lines: &[DiffLine],
) -> (Vec<Vec<rune::Span>>, Vec<Vec<rune::Span>>) {
    let old_indices: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| matches!(line.kind, DiffLineKind::Context | DiffLineKind::Removed))
        .map(|(index, _)| index)
        .collect();
    let new_indices: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| matches!(line.kind, DiffLineKind::Context | DiffLineKind::Added))
        .map(|(index, _)| index)
        .collect();
    let old_lines: Vec<&str> = old_indices
        .iter()
        .map(|index| lines[*index].text.as_str())
        .collect();
    let new_lines: Vec<&str> = new_indices
        .iter()
        .map(|index| lines[*index].text.as_str())
        .collect();
    let old_spans = syntax_highlight_lines(k, path, &old_lines);
    let new_spans = syntax_highlight_lines(k, path, &new_lines);
    let mut old = vec![Vec::new(); lines.len()];
    let mut new = vec![Vec::new(); lines.len()];
    for (index, spans) in old_indices.into_iter().zip(old_spans) {
        old[index] = spans;
    }
    for (index, spans) in new_indices.into_iter().zip(new_spans) {
        new[index] = spans;
    }
    (old, new)
}

/// Loading skeleton for a commit file diff. It draws the same unified or split header and code
/// rows the loaded diff will occupy, so opening a file never flashes a different layout.
pub(crate) fn commit_diff_loading(k: &Kit, split: bool) -> El {
    let body = col().w_full().h_full().min_h(0.0).child(
        if split {
            split_columns(k, 0.5)
        } else {
            diff_columns(k)
        }
        .key("repo-commit-diff-columns"),
    );
    let mut rows = col()
        .w_full()
        .gap(0.0)
        .py(6.0)
        .key("repo-commit-file-loading");
    let widths = [64.0, 42.0, 78.0, 54.0, 70.0, 36.0, 58.0, 46.0];
    let skeleton_gutter = |k: &Kit, split: bool| -> El {
        let mut gutter = row().items_start().gap(0.0);
        let block = |width: f32| el().w(width).h(8.0).radius(k.radius.sm).fill(k.c.layer_02);
        gutter = gutter.child(block(if split { 28.0 } else { 32.0 }));
        if !split {
            gutter = gutter.child(block(32.0));
        }
        gutter.child(block(14.0))
    };
    for (index, grow) in widths.into_iter().enumerate() {
        let grow = grow + (index % 3) as f32 * 6.0;
        if split {
            let side = |k: &Kit, grow: f32| {
                row()
                    .grow(1.0)
                    .min_w(0.0)
                    .items_start()
                    .px(4.0)
                    .child(skeleton_gutter(k, true))
                    .child(el().grow(1.0).min_w(0.0).child(loading_line(
                        k,
                        8.0,
                        grow.clamp(20.0, 80.0),
                    )))
            };
            rows = rows.child(
                row()
                    .w_full()
                    .min_h(22.0)
                    .items_start()
                    .child(side(k, grow))
                    .child(
                        el().w(DIFF_COLUMNS_DIVIDER_WIDTH)
                            .h(22.0)
                            .fill(k.c.border_muted),
                    )
                    .child(side(k, grow * 0.8)),
            );
        } else {
            rows = rows.child(
                row()
                    .w_full()
                    .min_h(22.0)
                    .items_start()
                    .px(4.0)
                    .child(skeleton_gutter(k, false))
                    .child(el().grow(1.0).min_w(0.0).child(loading_line(
                        k,
                        8.0,
                        grow.clamp(20.0, 80.0),
                    ))),
            );
        }
    }
    body.child(el().w_full().grow(1.0).min_h(0.0).child(rows))
}

/// Unified or split before/after diff for one changed commit file. Reuses the PR diff rows,
/// intraline highlights, syntax highlighting and wrap/unwrap viewport behavior without comments,
/// viewed state or any PR-only action.
pub(crate) fn commit_diff_body(
    k: &Kit,
    path: &str,
    diff: &FileDiff,
    layout: DiffLayout,
    wrap: bool,
) -> El {
    let split = layout == DiffLayout::SideBySide;
    let scroll_key = format!("repo-commit-diff-scroll-{path}");
    let width = (!wrap).then(|| pane_width(&scroll_key)).flatten();
    let content = content_width(&diff.lines, wrap);
    let (old_syntax, new_syntax) = diff_row_syntax(k, path, &diff.lines);
    let mut body = col().w_full().h_full().min_h(0.0);
    if let Some(note) = &diff.note {
        body = body.child(
            banner(k, Tone::Info, "Partial preview", note, None)
                .mx(12.0)
                .my(8.0)
                .key("repo-commit-diff-note"),
        );
    }
    body = body.child(
        if split {
            split_columns(k, 0.5)
        } else {
            diff_columns(k)
        }
        .key("repo-commit-diff-columns"),
    );
    let mut lines_el = col()
        .gap(0.0)
        .py(6.0)
        .selection_group(true)
        .selection_copy(|selection| copy_with_blank_lines(selection.text()))
        .key("repo-commit-diff-lines");
    if split {
        let rows = split_rows(&diff.lines);
        if wrap {
            lines_el = lines_el.w_full();
            for (row_index, split_row) in rows.iter().enumerate() {
                if let Some(hunk) = split_row.hunk {
                    lines_el = lines_el.child(
                        diff_line(
                            k,
                            hunk,
                            None,
                            0,
                            false,
                            false,
                            &[],
                            None,
                            false,
                            true,
                            width,
                            0.0,
                            None,
                        )
                        .key(format!("repo-commit-diff-row-{row_index}")),
                    );
                    continue;
                }
                let left_spans = split_row
                    .left_index
                    .and_then(|index| old_syntax.get(index))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let right_spans = split_row
                    .right_index
                    .and_then(|index| new_syntax.get(index))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                lines_el = lines_el.child(
                    row()
                        .w_full()
                        .items_start()
                        .key(format!("repo-commit-diff-split-row-{row_index}"))
                        .child(split_side_row(
                            k,
                            path,
                            split_row.left,
                            None,
                            0,
                            false,
                            false,
                            &[],
                            None,
                            None,
                            true,
                            None,
                            Some(0.5),
                            Some(left_spans),
                        ))
                        .child(
                            el().w(DIFF_COLUMNS_DIVIDER_WIDTH)
                                .h_full()
                                .fill(k.c.border_muted),
                        )
                        .child(split_side_row(
                            k,
                            path,
                            split_row.right,
                            None,
                            0,
                            true,
                            false,
                            &[],
                            None,
                            None,
                            true,
                            None,
                            Some(0.5),
                            Some(right_spans),
                        )),
                );
            }
        } else {
            let widest = |wanted: fn(DiffLineKind) -> bool| -> usize {
                diff.lines
                    .iter()
                    .filter(|line| wanted(line.kind))
                    .map(|line| line.text.chars().count())
                    .max()
                    .unwrap_or(0)
            };
            let left_chars =
                widest(|kind| matches!(kind, DiffLineKind::Context | DiffLineKind::Removed));
            let right_chars =
                widest(|kind| matches!(kind, DiffLineKind::Context | DiffLineKind::Added));
            let left_w = (left_chars as f32 * MONO_ADVANCE + 82.0).max(180.0);
            let right_w = (right_chars as f32 * MONO_ADVANCE + 82.0).max(180.0);
            let total_w = left_w + DIFF_COLUMNS_DIVIDER_WIDTH + right_w;
            lines_el = lines_el.min_w(total_w);
            for (row_index, split_row) in rows.iter().enumerate() {
                if let Some(hunk) = split_row.hunk {
                    lines_el = lines_el.child(
                        diff_line(
                            k,
                            hunk,
                            None,
                            0,
                            false,
                            false,
                            &[],
                            None,
                            false,
                            false,
                            Some(total_w),
                            total_w,
                            None,
                        )
                        .key(format!("repo-commit-diff-row-{row_index}")),
                    );
                    continue;
                }
                let left_spans = split_row
                    .left_index
                    .and_then(|index| old_syntax.get(index))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let right_spans = split_row
                    .right_index
                    .and_then(|index| new_syntax.get(index))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                lines_el = lines_el.child(
                    row()
                        .w(total_w)
                        .items_start()
                        .key(format!("repo-commit-diff-split-row-{row_index}"))
                        .child(el().w(left_w).min_w(0.0).child(split_side_row(
                            k,
                            path,
                            split_row.left,
                            None,
                            0,
                            false,
                            false,
                            &[],
                            None,
                            None,
                            false,
                            Some(left_w),
                            None,
                            Some(left_spans),
                        )))
                        .child(
                            el().w(DIFF_COLUMNS_DIVIDER_WIDTH)
                                .h_full()
                                .fill(k.c.border_muted),
                        )
                        .child(el().w(right_w).min_w(0.0).child(split_side_row(
                            k,
                            path,
                            split_row.right,
                            None,
                            0,
                            true,
                            false,
                            &[],
                            None,
                            None,
                            false,
                            Some(right_w),
                            None,
                            Some(right_spans),
                        ))),
                );
            }
        }
    } else {
        if wrap {
            lines_el = lines_el.w_full();
        } else {
            lines_el = lines_el.min_w(content);
        }
        for (index, line) in diff.lines.iter().enumerate() {
            let spans = match line.kind {
                DiffLineKind::Removed => old_syntax.get(index),
                DiffLineKind::Hunk => None,
                DiffLineKind::Context | DiffLineKind::Added => new_syntax.get(index),
            }
            .map(Vec::as_slice)
            .unwrap_or(&[]);
            lines_el = lines_el.child(
                diff_line(
                    k,
                    line,
                    None,
                    0,
                    false,
                    false,
                    &[],
                    None,
                    false,
                    wrap,
                    width,
                    content,
                    Some(spans),
                )
                .key(format!("repo-commit-diff-row-{index}")),
            );
        }
    }
    let style = rune_kit::ScrollBarStyle::from_kit(k)
        .always_visible()
        .width(4.0)
        .hover_width(5.0)
        .thumb(k.c.border_strong)
        .thumb_hover(k.c.text_muted)
        .track(k.c.layer_02);
    let mut scroll = col()
        .key(scroll_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll_edge_fade(16.0)
        .scroll_margin(16.0)
        .scroll_anchor()
        .child(lines_el);
    scroll = if wrap {
        scroll
            .scroll(ScrollSpec::default())
            .scroll_bar_styled(style)
    } else {
        scroll
            .scroll_xy()
            .scroll_bars_xy_styled(style, style.horizontal())
    };
    body.child(scroll)
}

#[allow(clippy::too_many_arguments)]
fn diff_line(
    k: &Kit,
    line: &DiffLine,
    selected_line: Option<DiffLineSelection>,
    thread_count: usize,
    sticky_hunks: bool,
    comments_visible: bool,
    find_hits: &[FindHit],
    find_active: Option<FindAnchor>,
    range_covered: bool,
    wrap: bool,
    width: Option<f32>,
    content: f32,
    syntax: Option<&[rune::Span]>,
) -> El {
    if line.kind == DiffLineKind::Hunk {
        let mut hunk = row().px(12.0).py(3.0).fill(k.c.layer_02);
        hunk = if wrap {
            hunk.w_full()
        } else {
            constrain_pane_width(hunk, width)
        };
        if sticky_hunks {
            hunk = hunk.sticky_top(0.0);
        }
        return hunk.child(
            text(line.text.clone())
                .font(k.ty.mono)
                .color(k.c.text_faint)
                .wrap_anywhere(),
        );
    }
    let anchor = line_anchor(line);
    let selected =
        anchor.is_some_and(|(side, line)| selected_line == Some(DiffLineSelection { side, line }));
    let (fill, fg, marker) = match line.kind {
        DiffLineKind::Added => (k.c.success.fg.alpha(0.09), k.c.text_base, "+"),
        DiffLineKind::Removed => (k.c.danger.fg.alpha(0.09), k.c.text_base, "−"),
        _ => (Color::TRANSPARENT, k.c.text_muted, " "),
    };
    let row_fill = if selected {
        k.c.bg_accent.alpha(0.16)
    } else if range_covered {
        k.c.bg_accent.alpha(0.09)
    } else {
        fill
    };
    let indicator = if !comments_visible {
        el().w(26.0)
    } else if thread_count > 0 {
        row()
            .w(26.0)
            .gap(2.0)
            .center_y()
            .child(icon_el(&icons::COMMENT, 11.0, k.c.icon_accent))
            .child(if thread_count > 1 {
                text(thread_count.to_string())
                    .font(k.ty.small)
                    .color(k.c.icon_accent)
            } else {
                el()
            })
    } else if let Some((side, line_no)) = anchor {
        el().w(26.0)
            .center_y()
            .group_opacity(0.0, 1.0)
            .child(icon_el(
                &icons::COMMENT,
                11.0,
                if selected {
                    k.c.icon_accent.alpha(0.8)
                } else {
                    k.c.icon_faint.alpha(0.55)
                },
            ))
            .key(format!(
                "diff-line-comment-{}-{line_no}",
                match side {
                    CommentSide::Left => "left",
                    CommentSide::Right => "right",
                }
            ))
            .help(format!("Comment on line {line_no}"))
    } else {
        el().w(26.0)
    };
    // The gutter owns the line-comment action. The code column stays free of a press handler so
    // a click places the text caret, Shift-click extends, and Cmd/Ctrl+A can take the document.
    // The `diff-line-*` key stays on the gutter, so a line click still opens the composer.
    let mut gutter = row()
        .items_start()
        .child(
            text(line.old_no.map(|n| n.to_string()).unwrap_or_default())
                .font(k.ty.mono)
                .color(k.c.text_faint)
                .w(38.0)
                .pr(6.0),
        )
        .child(
            text(line.new_no.map(|n| n.to_string()).unwrap_or_default())
                .font(k.ty.mono)
                .color(k.c.text_faint)
                .w(38.0)
                .pr(6.0),
        )
        .child(
            text(marker)
                .font(k.ty.mono)
                .color(match line.kind {
                    DiffLineKind::Added => k.c.success.fg,
                    DiffLineKind::Removed => k.c.danger.fg,
                    _ => k.c.text_faint,
                })
                .w(14.0),
        )
        .child(indicator);
    if comments_visible && let Some((side, line_no)) = anchor {
        // The row is the hover group; keep the gutter free of nearer hover paint so hovering the
        // code also reveals this gutter's affordance.
        gutter = gutter
            .press_on_down()
            .key(format!(
                "diff-line-{}-{line_no}",
                match side {
                    CommentSide::Left => "left",
                    CommentSide::Right => "right",
                }
            ))
            .help(format!(
                "Comment on line {line_no}. Shift-click another line to extend."
            ))
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                // Shift-click extends the open line draft on the same file and side; otherwise
                // a selected code range on this side wins over the clicked line.
                s.comment_on_diff_gutter(side, line_no, tx.mods().shift);
            });
    }
    if !wrap {
        // Unwrapped code scrolls under an opaque gutter that holds to the pane's left edge, so
        // the line numbers and the comment affordance stay in sight.
        gutter = gutter
            .fill(opaque_over(k.c.bg_base, row_fill))
            .sticky_left(0.0);
    }
    let mut line_row = row().items_start().px(4.0).fill(row_fill);
    line_row = if wrap {
        line_row.w_full()
    } else {
        line_row.w(content)
    };
    if comments_visible {
        line_row = line_row.hover_group();
    }
    line_row.child(gutter).child({
        let code_text = selectable_line_text(&line.text);
        let mut code = match syntax {
            Some(spans) if !spans.is_empty() => rich(code_text, spans.to_vec()),
            _ => text(code_text),
        };
        code = code
            .font(k.ty.mono)
            .color(fg)
            .selectable(true)
            .selection_color(k.selection());
        code = if wrap {
            code.wrap_anywhere().grow(1.0)
        } else {
            code.nowrap()
        };
        if let Some((side, line_no)) = anchor {
            code = code.key(format!(
                "diff-code-{}-{line_no}",
                match side {
                    CommentSide::Left => "left",
                    CommentSide::Right => "right",
                }
            ));
        }
        let highlights = line_highlights(k, line, find_hits, find_active);
        if !highlights.is_empty() {
            code = code.text_highlights(highlights);
        }
        code
    })
}

/// The row an added, removed or context line can receive a click on.
fn line_anchor(line: &DiffLine) -> Option<(CommentSide, u32)> {
    match line.kind {
        DiffLineKind::Added => line.new_no.map(|line| (CommentSide::Right, line)),
        DiffLineKind::Removed => line.old_no.map(|line| (CommentSide::Left, line)),
        DiffLineKind::Context => line
            .new_no
            .map(|line| (CommentSide::Right, line))
            .or_else(|| line.old_no.map(|line| (CommentSide::Left, line))),
        DiffLineKind::Hunk => None,
    }
}

/// The number shown in one pane: the old column uses old numbers, the new column new numbers.
fn split_line_number(line: Option<&DiffLine>, new_side: bool) -> Option<u32> {
    line.and_then(|line| if new_side { line.new_no } else { line.old_no })
}

/// The anchor for one pane of the side-by-side layout: the old column comments on left lines,
/// the new column on right lines, so a context row never targets the wrong side.
fn split_line_anchor(line: &DiffLine, new_side: bool) -> Option<(CommentSide, u32)> {
    if new_side {
        match line.kind {
            DiffLineKind::Added | DiffLineKind::Context => {
                line.new_no.map(|line| (CommentSide::Right, line))
            }
            DiffLineKind::Removed | DiffLineKind::Hunk => None,
        }
    } else {
        match line.kind {
            DiffLineKind::Removed | DiffLineKind::Context => {
                line.old_no.map(|line| (CommentSide::Left, line))
            }
            DiffLineKind::Added | DiffLineKind::Hunk => None,
        }
    }
}

/// Line threads laid out once per render. `rows` holds only the card placement (under the last
/// visible row of a range), while `counts` marks every row a thread covers so the gutter indicator
/// stays faithful to multi-line ranges.
pub(super) struct InlineLayout<'a> {
    pub(super) rows: Vec<Vec<&'a PrThread>>,
    counts: Vec<usize>,
    left_counts: Vec<usize>,
    right_counts: Vec<usize>,
    orphans: Vec<&'a PrThread>,
    total: usize,
}

/// Place a file's line threads against the rendered rows. The end of a multi-line range wins when
/// it is on screen; otherwise the start, then the first visible covered row. Threads whose range
/// is entirely outside the capped/truncated preview are returned as orphans for the panel.
pub(super) fn inline_layout<'a>(threads: &[&'a PrThread], lines: &[DiffLine]) -> InlineLayout<'a> {
    let row_anchors: Vec<Vec<(CommentSide, u32)>> = lines
        .iter()
        .map(|line| {
            let mut anchors = Vec::with_capacity(2);
            match line.kind {
                DiffLineKind::Added => {
                    if let Some(number) = line.new_no {
                        anchors.push((CommentSide::Right, number));
                    }
                }
                DiffLineKind::Removed => {
                    if let Some(number) = line.old_no {
                        anchors.push((CommentSide::Left, number));
                    }
                }
                DiffLineKind::Context => {
                    if let Some(number) = line.new_no {
                        anchors.push((CommentSide::Right, number));
                    }
                    if let Some(number) = line.old_no {
                        anchors.push((CommentSide::Left, number));
                    }
                }
                DiffLineKind::Hunk => {}
            }
            anchors
        })
        .collect();

    let mut layout = InlineLayout {
        rows: vec![Vec::new(); lines.len()],
        counts: vec![0; lines.len()],
        left_counts: vec![0; lines.len()],
        right_counts: vec![0; lines.len()],
        orphans: Vec::new(),
        total: 0,
    };

    for &thread in threads {
        let Some((side, start, end)) = thread.anchor_range() else {
            continue;
        };
        let mut first_covered = None;
        let mut start_row = None;
        for (index, anchors) in row_anchors.iter().enumerate() {
            for (row_side, row_line) in anchors {
                if *row_side == side && start <= *row_line && *row_line <= end {
                    layout.counts[index] += 1;
                    match side {
                        CommentSide::Left => layout.left_counts[index] += 1,
                        CommentSide::Right => layout.right_counts[index] += 1,
                    }
                    first_covered.get_or_insert(index);
                    if *row_line == start {
                        start_row = Some(index);
                    }
                }
            }
        }
        let Some(first) = first_covered else {
            layout.orphans.push(thread);
            continue;
        };
        // A range thread is placed at its start line. Only when the start is outside the capped or
        // truncated preview does it fall back to the first covered row.
        let target = start_row.unwrap_or(first);
        layout.rows[target].push(thread);
        layout.total += 1;
    }

    layout
}

/// A line thread under the code column. The spacer keeps the card clear of the old/new line
/// numbers so the gutter stays aligned with the code above and below it.
fn inline_thread_card(k: &Kit, view: &DiffView, thread: &PrThread, compact: bool) -> El {
    row()
        .key(format!("diff-inline-{}", thread.id))
        .w_full()
        .min_w(0.0)
        .items_start()
        .child(el().w(INLINE_INDENT).shrink())
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .pr(4.0)
                .pb(4.0)
                .child(thread_card(k, view, thread, compact)),
        )
}

fn inline_show_all(k: &Kit, remaining: usize) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .items_start()
        .child(el().w(INLINE_INDENT).shrink())
        .child(
            text_action(
                k,
                &format!(
                    "Show all {remaining} more line comment{}",
                    if remaining == 1 { "" } else { "s" }
                ),
                k.c.icon_accent,
                |s: &mut State| {
                    if let Some(view) = &mut s.diff_view {
                        view.show_all_inline_threads = true;
                    }
                },
            )
            .key("diff-inline-show-all")
            .help("Expand every inline comment on this file"),
        )
}

fn change_tone(change: &PrChange) -> Tone {
    if change.added() {
        Tone::Success
    } else if change.deleted() {
        Tone::Danger
    } else if change.renamed() {
        Tone::Warning
    } else {
        Tone::Accent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::comments::{PrLinePosition, PrThreadContext};

    fn line(kind: DiffLineKind, old: Option<u32>, new: Option<u32>) -> DiffLine {
        DiffLine {
            kind,
            old_no: old,
            new_no: new,
            text: String::new(),
            intraline: Vec::new(),
        }
    }

    #[test]
    fn image_comparison_host_caps_tiny_panes_and_fills_large_ones() {
        for available in [[880.0, 380.0], [700.0, 300.0]] {
            let two_up = capped_image_viewer_size(available, [64.0, 40.0], ViewerMode::TwoUp);
            assert!((two_up[0] - 520.0).abs() < 0.5, "{available:?} {two_up:?}");
            assert!((two_up[1] - 160.0).abs() < 0.5, "{available:?} {two_up:?}");
            let split = capped_image_viewer_size(available, [64.0, 40.0], ViewerMode::SplitWipe);
            assert_eq!(split, [256.0, 160.0], "{available:?}");

            let large = capped_image_viewer_size(available, [1600.0, 1200.0], ViewerMode::TwoUp);
            assert_eq!(large, available, "large images fill and downscale");
        }
    }

    #[test]
    fn line_highlights_paint_word_changes_under_find_matches() {
        let k = Kit::neutral(false);
        let mut changed = line(DiffLineKind::Added, None, Some(1));
        changed.text = "let value = new;".into();
        changed.intraline = vec![crate::diff::DiffSpan { start: 12, end: 15 }];
        let hits = [FindHit {
            part: 0,
            line: 0,
            start: 4,
            end: 9,
        }];
        let highlights = line_highlights(&k, &changed, &hits, None);
        assert_eq!(highlights.len(), 2);
        assert_eq!(highlights[0].range(), 12..15, "word change first");
        assert_eq!(highlights[1].range(), 4..9, "find match paints over it");

        // A context line has no word changes, so only the find match remains.
        let context = line(DiffLineKind::Context, Some(1), Some(1));
        let highlights = line_highlights(&k, &context, &hits, None);
        assert_eq!(highlights.len(), 1);
        assert_eq!(highlights[0].range(), 4..9);
    }

    #[test]
    fn intraline_highlights_use_success_and_danger_only_on_changes() {
        let k = Kit::neutral(false);
        let mut removed = line(DiffLineKind::Removed, Some(1), None);
        removed.text = "old".into();
        removed.intraline = vec![crate::diff::DiffSpan { start: 0, end: 3 }];
        let mut added = removed.clone();
        added.kind = DiffLineKind::Added;
        let removed_highlights = intraline_highlights(&k, &removed);
        let added_highlights = intraline_highlights(&k, &added);
        assert_eq!(removed_highlights.len(), 1);
        assert_eq!(added_highlights.len(), 1);
        assert_ne!(removed_highlights[0].range(), 0..0);
        assert_ne!(
            removed_highlights[0].bg, added_highlights[0].bg,
            "removed and added runs keep the danger and success tones"
        );
        assert!(
            intraline_highlights(&k, &line(DiffLineKind::Context, Some(1), Some(1))).is_empty()
        );
    }

    #[test]
    fn whole_file_intraline_maps_each_side_to_its_own_lines() {
        let k = Kit::neutral(false);
        let mut diff = FileDiff {
            path: "src/app.rs".into(),
            ..FileDiff::default()
        };
        let mut removed = line(DiffLineKind::Removed, Some(2), None);
        removed.text = "old value".into();
        removed.intraline = vec![crate::diff::DiffSpan { start: 0, end: 3 }];
        let mut added = line(DiffLineKind::Added, None, Some(3));
        added.text = "new value".into();
        added.intraline = vec![crate::diff::DiffSpan { start: 0, end: 3 }];
        diff.lines = vec![removed, added];

        let base = whole_file_intraline(&k, Some(&diff), FileSide::Base).expect("base spans");
        assert!(base.contains_key(&2));
        assert!(!base.contains_key(&3), "an added line never paints on Base");
        let source = whole_file_intraline(&k, Some(&diff), FileSide::Source).expect("source spans");
        assert!(source.contains_key(&3));
        assert!(
            !source.contains_key(&2),
            "a removed line never paints on Source"
        );

        let truncated = FileDiff {
            truncated: true,
            ..diff.clone()
        };
        assert!(
            whole_file_intraline(&k, Some(&truncated), FileSide::Base).is_none(),
            "a partial diff is not trusted for line numbers"
        );
    }

    #[test]
    fn thread_plans_keep_one_file_wide_cap_and_one_show_all() {
        let plans = thread_plans([10usize, 10, 10].into_iter(), 30, 24);
        assert_eq!(plans[0].shown, 10);
        assert_eq!(plans[0].show_all_remaining, None);
        assert_eq!(plans[1].shown, 10);
        assert_eq!(plans[1].show_all_remaining, None);
        assert_eq!(plans[2].shown, 4);
        assert_eq!(plans[2].show_all_remaining, Some(6));
        assert_eq!(plans.iter().map(|plan| plan.shown).sum::<usize>(), 24);

        let expanded = thread_plans([10usize, 10, 10].into_iter(), 30, usize::MAX);
        assert!(
            expanded
                .iter()
                .all(|plan| plan.show_all_remaining.is_none())
        );
        assert_eq!(expanded.iter().map(|plan| plan.shown).sum::<usize>(), 30);
    }

    fn thread(id: i64, path: Option<&str>, side: CommentSide, start: u32, end: u32) -> PrThread {
        let position = |line| {
            Some(PrLinePosition {
                line: Some(line),
                offset: Some(1),
            })
        };
        let context = path.map(|path| PrThreadContext {
            file_path: Some(path.into()),
            left_file_start: (side == CommentSide::Left)
                .then(|| position(start))
                .flatten(),
            left_file_end: (side == CommentSide::Left).then(|| position(end)).flatten(),
            right_file_start: (side == CommentSide::Right)
                .then(|| position(start))
                .flatten(),
            right_file_end: (side == CommentSide::Right)
                .then(|| position(end))
                .flatten(),
        });
        PrThread {
            id,
            thread_context: context,
            ..PrThread::default()
        }
    }

    #[test]
    fn inline_layout_places_ranges_under_their_last_visible_row() {
        let lines = vec![
            line(DiffLineKind::Hunk, None, None),
            line(DiffLineKind::Context, Some(10), Some(20)),
            line(DiffLineKind::Context, Some(11), Some(21)),
            line(DiffLineKind::Added, None, Some(22)),
            line(DiffLineKind::Removed, Some(12), None),
            line(DiffLineKind::Context, Some(13), Some(23)),
        ];
        let threads = [
            thread(1, Some("/src/Foo.cs"), CommentSide::Right, 20, 21),
            thread(2, Some("/src/Foo.cs"), CommentSide::Left, 12, 12),
            thread(3, Some("/src/Foo.cs"), CommentSide::Right, 23, 23),
            thread(4, Some("/src/Foo.cs"), CommentSide::Right, 900, 901),
            thread(5, Some("/src/Foo.cs"), CommentSide::Right, 0, 0),
            PrThread {
                id: 6,
                ..PrThread::default()
            },
        ];
        let refs: Vec<&PrThread> = threads.iter().collect();
        let layout = inline_layout(&refs, &lines);
        assert_eq!(layout.total, 3);
        assert_eq!(layout.orphans.len(), 1);
        assert_eq!(layout.orphans[0].id, 4);
        assert!(layout.rows[0].is_empty());
        assert_eq!(
            layout.rows[1]
                .iter()
                .map(|thread| thread.id)
                .collect::<Vec<_>>(),
            vec![1],
            "a multi-line right thread lands under its start line"
        );
        assert!(
            layout.rows[2].is_empty(),
            "the covered end row only gets the gutter count"
        );
        assert_eq!(layout.counts[1], 1);
        assert_eq!(layout.counts[2], 1);
        assert_eq!(
            layout.rows[4].len(),
            1,
            "left-side threads use removed rows"
        );
        assert_eq!(layout.rows[4][0].id, 2);
        assert_eq!(layout.rows[5][0].id, 3);
        assert_eq!(layout.counts[5], 1);
        assert_eq!(layout.left_counts[4], 1);
        assert_eq!(
            layout.right_counts[4], 0,
            "a left thread must not mark the new pane in split mode"
        );
        assert_eq!(layout.right_counts[5], 1);
        assert_eq!(layout.left_counts[2], 0);
        assert_eq!(
            layout.counts[3], 0,
            "right threads do not mark added rows above"
        );
    }

    #[test]
    fn inline_layout_falls_back_to_the_start_when_the_end_is_not_rendered() {
        let lines = vec![
            line(DiffLineKind::Context, Some(10), Some(20)),
            line(DiffLineKind::Context, Some(11), Some(21)),
        ];
        let threads = [thread(1, Some("/src/Foo.cs"), CommentSide::Right, 20, 22)];
        let refs: Vec<&PrThread> = threads.iter().collect();
        let layout = inline_layout(&refs, &lines);
        assert_eq!(layout.total, 1);
        assert_eq!(layout.rows[0][0].id, 1);
        assert_eq!(layout.counts, vec![1, 1]);
    }

    #[test]
    fn whole_file_split_rows_align_by_diff_and_fall_back_to_line_numbers() {
        let diff = FileDiff {
            lines: vec![
                line(DiffLineKind::Hunk, None, None),
                line(DiffLineKind::Context, Some(1), Some(1)),
                line(DiffLineKind::Removed, Some(2), None),
                line(DiffLineKind::Added, None, Some(2)),
                line(DiffLineKind::Added, None, Some(3)),
                line(DiffLineKind::Context, Some(3), Some(4)),
                line(DiffLineKind::Context, Some(4), Some(5)),
            ],
            ..FileDiff::default()
        };
        let rows = whole_file_split_rows(Some(&diff), "a\nb\nc\nd\n", "a\nb\nc\nd\ne\n");
        assert_eq!(
            rows,
            vec![
                (Some(1), Some(1)),
                (Some(2), Some(2)),
                (None, Some(3)),
                (Some(3), Some(4)),
                (Some(4), Some(5)),
            ],
            "a removed line pairs with its added replacement and extra additions get blank Base cells"
        );

        assert_eq!(
            whole_file_split_rows(None, "a\nb\n", "a\nb\nc\n"),
            vec![(Some(1), Some(1)), (Some(2), Some(2)), (None, Some(3)),],
            "without a trusted diff the columns pair equal line numbers"
        );
    }

    #[test]
    fn inline_layout_maps_left_threads_on_context_rows() {
        let lines = vec![line(DiffLineKind::Context, Some(10), Some(20))];
        let threads = [thread(1, Some("/src/Foo.cs"), CommentSide::Left, 10, 10)];
        let refs: Vec<&PrThread> = threads.iter().collect();
        let layout = inline_layout(&refs, &lines);
        assert_eq!(layout.total, 1);
        assert_eq!(layout.counts[0], 1);
        assert_eq!(layout.left_counts[0], 1);
        assert_eq!(layout.right_counts[0], 0);
        assert_eq!(layout.rows[0][0].id, 1);
    }

    #[test]
    fn split_line_anchor_keeps_each_pane_on_its_own_side() {
        let context = line(DiffLineKind::Context, Some(10), Some(20));
        assert_eq!(
            split_line_anchor(&context, false),
            Some((CommentSide::Left, 10))
        );
        assert_eq!(
            split_line_anchor(&context, true),
            Some((CommentSide::Right, 20))
        );

        assert_eq!(split_line_number(Some(&context), false), Some(10));
        assert_eq!(split_line_number(Some(&context), true), Some(20));

        let added = line(DiffLineKind::Added, None, Some(21));
        assert_eq!(split_line_anchor(&added, false), None);
        assert_eq!(
            split_line_anchor(&added, true),
            Some((CommentSide::Right, 21))
        );
        assert_eq!(split_line_number(Some(&added), false), None);
        assert_eq!(
            split_line_number(Some(&added), true),
            Some(21),
            "the new pane shows the added line's new number"
        );

        let removed = line(DiffLineKind::Removed, Some(11), None);
        assert_eq!(
            split_line_anchor(&removed, false),
            Some((CommentSide::Left, 11))
        );
        assert_eq!(split_line_anchor(&removed, true), None);
        assert_eq!(
            split_line_number(Some(&removed), false),
            Some(11),
            "the old pane shows the removed line's old number"
        );
        assert_eq!(split_line_number(Some(&removed), true), None);
    }
}
