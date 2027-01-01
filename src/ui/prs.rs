//! Unified pull-request inbox with Open, Merged and Abandoned views.

use std::collections::BTreeMap;
use std::rc::Rc;

use rune::{Color, El, ScrollSpec, Shadow, SurfaceFit, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, Combobox, ComboboxOption, ComboboxState, ControlSize, CopyButton,
    IconButton, IconButtonVariant, Kit, Placement, ScrollBar, Spinner, TextArea, TextInput,
    popover,
};

use super::components::*;
use crate::comments::{PrThread, PrThreadComment, PrThreadFilter, ThreadStatus};
use crate::icons;
use crate::jira::{JiraIssue, JiraIssueType};
use crate::model::{
    MergeStrategy, Policy, PullRequest, Reviewer, canonical_web_url, encode_component, join_names,
    relative_time,
};
use crate::state::{
    CommentComposer, Density, MentionSurface, PrActionKind, PrActivityKind, PrGroup, PrTab, PrView,
    Screen, State,
};

/// Option id for a filter combobox's "all" row. Filter values never use it.
const PR_FILTER_ALL: &str = "__all__";

/// Column geometry shared by the wide inbox header, rows and their sticky offset.
const PR_TABLE_HEADER_H: f32 = 30.0;
const PR_SELECT_COLUMN_W: f32 = 22.0;
const PR_REVIEW_COLUMN_W: f32 = 104.0;
const PR_READINESS_COLUMN_W: f32 = 164.0;
const PR_ROW_ACTIONS_W: f32 = 188.0;
const PR_ROW_ACTIONS_ICON_W: f32 = 112.0;
const PR_ROW_ACTIONS_COMPACT_W: f32 = 212.0;
const PR_ROW_PRIMARY_SLOT_W: f32 = 100.0;
const PR_ROW_ACTION_SLOT_W: f32 = 24.0;
const PR_UPDATED_COLUMN_W: f32 = 70.0;
/// Opening more than this many selected PRs in the browser asks for an explicit count
/// confirmation instead of launching a large batch of tabs on the first press.
const PR_BULK_OPEN_CONFIRM_THRESHOLD: usize = 3;
/// First-frame height estimate for the sticky bulk bar before its layout is measured, used as
/// the sticky offset for group headers under it.
const PR_BULK_BAR_FALLBACK_H: f32 = 44.0;

/// Below this PR detail card width the Overview comments header switches to compact, count-free
/// filter labels and splits its controls across rows so the Comment action stays inside the card.
/// The repository-scoped PR workspace with its queue open sits below it; global PR detail and a
/// full-width compact card stay above it.
pub(crate) const PR_DETAIL_NARROW_WIDTH: f32 = 620.0;
/// Width reserved beside the Overview card for the review rail and the gap between them.
const PR_DETAIL_RAIL_WIDTH: f32 = 330.0;
const PR_DETAIL_RAIL_GAP: f32 = 16.0;

fn pr_detail_card_narrow(pane_width_hint: Option<f32>, wide: bool) -> bool {
    let hinted_card = pane_width_hint.map(|pane| {
        if wide {
            (pane - PR_DETAIL_RAIL_WIDTH - PR_DETAIL_RAIL_GAP).max(0.0)
        } else {
            pane
        }
    });
    rune::memo::layout("pr-detail")
        .map(|rect| rect[2])
        .filter(|width| width.is_finite() && *width > 0.0)
        .or(hinted_card)
        .is_some_and(|width| width < PR_DETAIL_NARROW_WIDTH)
}

/// Above this text scale the wide action strip collapses to icons. Labels grow faster than the
/// row can afford and would crush the title; the tooltip and label stay on every control, and
/// Approve keeps its visible label at compact widths.
fn pr_row_actions_icon_only(k: &Kit, compact: bool) -> bool {
    compact || k.text_scale() > 1.05
}

/// Approve stays labelled in compact rows; only the wide strip at a large text scale falls back
/// to the icon alone so it never crushes the title.
fn pr_row_approve_icon_only(k: &Kit, compact: bool) -> bool {
    !compact && k.text_scale() > 1.05
}

/// The action column grows with the system text scale: every visible action, its label and the
/// icon targets scale, so a fixed width would let the cluster spill into the status column. The
/// width is reserved even when a row offers fewer actions, so hovering or changing state never
/// shifts the title or the columns.
fn pr_row_actions_w(k: &Kit, compact: bool) -> f32 {
    let scale = k.text_scale();
    if compact {
        PR_ROW_ACTIONS_COMPACT_W * scale
    } else if pr_row_actions_icon_only(k, compact) {
        (PR_ROW_ACTIONS_ICON_W * scale).max(PR_ROW_ACTIONS_ICON_W)
    } else {
        PR_ROW_ACTIONS_W * scale
    }
}

/// The pull requests in the order the current screen shows them, used by next/previous
/// navigation so it can never drift from the list. The ordering itself lives on [`State`] so the
/// poll-driven policy hydrator targets exactly the rows render draws.
pub(crate) fn visible_prs(s: &State) -> Vec<&PullRequest> {
    s.visible_prs()
}

/// The stable key of one inbox row. Tests and keyboard focus share this format.
pub(crate) fn pr_row_key(pr: &PullRequest) -> String {
    format!("pr-{}-{}-{}", pr.org_url, pr.project, pr.id)
}

/// The stable key of one inbox row's bulk-selection checkbox, scoped by org, project and PR id.
pub(crate) fn pr_row_select_key(pr: &PullRequest) -> String {
    format!("pr-row-select-{}-{}-{}", pr.org_url, pr.project, pr.id)
}

/// Select the previous pull request in the visible list, clamping at the top. With no
/// cursor this starts at the bottom. Returns whether a PR list was on screen.
pub(crate) fn pr_prev(s: &mut State) -> bool {
    step(s, -1)
}

/// Select the next pull request in the visible list, clamping at the bottom. With no
/// cursor this starts at the top. Returns whether a PR list was on screen.
pub(crate) fn pr_next(s: &mut State) -> bool {
    step(s, 1)
}

/// Move the list cursor without opening detail. When a PR detail already owns the page, J/K and
/// Alt+↑/↓ keep their established meaning and switch the open PR instead.
fn step(s: &mut State, delta: isize) -> bool {
    let prs = visible_prs(s);
    if prs.is_empty() {
        return false;
    }
    let current = if s.screen == Screen::Repositories || s.selected_pr.is_some() {
        s.selected_pr
            .as_ref()
            .and_then(|key| prs.iter().position(|pr| &pr.key() == key))
    } else {
        s.pr_cursor
            .as_ref()
            .and_then(|key| prs.iter().position(|pr| &pr.key() == key))
    };
    let index = match current {
        Some(index) => index.saturating_add_signed(delta).min(prs.len() - 1),
        None if delta < 0 => prs.len() - 1,
        None => 0,
    };
    let target = (*prs[index]).clone();
    if s.screen == Screen::Repositories || s.selected_pr.is_some() {
        if s.selected_pr.as_deref() != Some(target.key().as_str()) {
            s.select_pr(&target);
        }
        return true;
    }
    s.set_pr_cursor(target.key());
    if !s.pr_navigation_field_focused() {
        s.request_key_focus(pr_row_key(&target));
    }
    true
}

/// The row Enter should open or A should approve: the keyed row that owns focus when it is one
/// of the visible inbox rows, otherwise the list cursor.
fn focused_pr(s: &State, focused: Option<&str>) -> Option<PullRequest> {
    let rows = visible_prs(s);
    if let Some(focused) = focused
        && focused != "pr-inbox-list"
    {
        if let Some(pr) = rows
            .iter()
            .find(|pr| pr_row_key(pr) == focused)
            .map(|pr| (*pr).clone())
        {
            return Some(pr);
        }
        // A row's own checkbox is a focusable control inside the row, not a row key. Keep the
        // cursor row as the J/K/A target while the checkbox owns focus.
        if !focused.starts_with("pr-row-select-") {
            return None;
        }
    }
    s.pr_cursor
        .as_ref()
        .and_then(|key| rows.iter().find(|pr| &pr.key() == key))
        .map(|pr| (*pr).clone())
}

/// Enter on a focused or cursor row. Row activation itself also handles Enter; this fallback
/// covers a cursor whose row lost focus after a filter change. Returns whether it opened one.
pub(crate) fn open_focused_pr(s: &mut State, focused: Option<&str>) -> bool {
    if s.screen != Screen::PullRequests || s.selected_pr.is_some() {
        return false;
    }
    let Some(pr) = focused_pr(s, focused) else {
        return false;
    };
    s.activate_pr(&pr);
    true
}

/// A approves the focused or cursor PR when the row has an Approve action. Inapplicable rows
/// (draft, merged, already approved) are left alone, matching the row action's visibility.
pub(crate) fn approve_focused_pr(s: &mut State, focused: Option<&str>) -> bool {
    if s.screen != Screen::PullRequests || s.selected_pr.is_some() {
        return false;
    }
    let Some(pr) = focused_pr(s, focused) else {
        return false;
    };
    if !pr.is_active()
        || pr.draft
        || (s.current_user_vote(&pr).is_some_and(|vote| vote >= 5)
            && !s.current_user_reapprove(&pr))
    {
        return false;
    }
    s.vote_pr(&pr, 10);
    true
}

/// M opens the row-level `⋯` menu for the focused or cursor PR.
pub(crate) fn open_focused_row_menu(
    s: &mut State,
    focused: Option<&str>,
    tx: &mut rune::Tx,
) -> bool {
    if s.screen != Screen::PullRequests || s.selected_pr.is_some() {
        return false;
    }
    let Some(pr) = focused_pr(s, focused) else {
        return false;
    };
    if !row_menu_available(&pr) {
        return false;
    }
    let first = row_menu_focus_key(s, &pr);
    s.open_pr_row_menu(&pr);
    tx.focus_when_shown(&first, true);
    true
}

fn pr_project_filter_state(s: &mut State) -> &mut ComboboxState {
    &mut s.pr_project_filter
}

fn pr_repo_filter_state(s: &mut State) -> &mut ComboboxState {
    &mut s.pr_repo_filter
}

fn pr_author_filter_state(s: &mut State) -> &mut ComboboxState {
    &mut s.pr_author_filter
}

fn pr_source_branch_filter_state(s: &mut State) -> &mut ComboboxState {
    &mut s.pr_source_branch_filter
}

fn pr_target_branch_filter_state(s: &mut State) -> &mut ComboboxState {
    &mut s.pr_target_branch_filter
}

fn pr_group_filter_state(s: &mut State) -> &mut ComboboxState {
    &mut s.pr_group_filter
}

fn pr_group_options() -> Vec<ComboboxOption> {
    PrGroup::ALL
        .into_iter()
        .map(|group| ComboboxOption {
            id: group.id().to_string(),
            label: group.label().to_string(),
            detail: group.detail().to_string(),
            disabled: false,
        })
        .collect()
}

fn pr_group_trigger(s: &State, k: &Kit, key: &str, width: f32) -> El {
    let open = s.pr_group_filter.is_open();
    let label = format!("Group by: {}", s.pr_group.label());
    let chevron: &'static rune::Icon = if open {
        k.glyph.chevron_up
    } else {
        k.glyph.chevron_down
    };
    let field = row()
        .key(format!("{key}-value-trigger"))
        .w(width)
        .h(k.text_size(28.0))
        .pl(8.0)
        .pr(6.0)
        .gap(5.0)
        .center_y()
        .radius(k.radius.sm)
        .fill(k.c.bg_base)
        .border(1.0, k.c.border_base)
        .hover(k.c.hover)
        .role("combobox")
        .label(label.clone())
        .has_popup(rune::HasPopup::Listbox)
        .expanded(open)
        .focusable(true)
        .help(label.clone());
    let field = k.elevate(field, k.elevation.input());
    field
        .focus_within_ring(1.0, -1.0, k.c.border_focus)
        .focus_within_flat()
        .child(icon(&icons::FOLDER, 13.0).color(k.c.icon_muted))
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .key(format!("{key}-value-label")),
        )
        .child(icon(chevron, 11.0).color(k.c.icon_faint))
}

/// One compact grouping control in the inbox toolbar. Ordering stays fixed to creation date
/// descending, so the toolbar no longer offers a sort field or direction toggle.
fn pr_group_select(s: &State, k: &Kit, width: f32, layers: &mut Vec<El>) -> El {
    let key = "pr-group-select";
    let options = pr_group_options();
    let current = s.pr_group.id();
    let trigger = pr_group_trigger(s, k, key, width);
    Combobox::new(key, &s.pr_group_filter, &options, pr_group_filter_state)
        .label("Group by")
        .current(Some(current))
        .placeholder("Group by")
        .search_placeholder("Search grouping…")
        .empty_message("No matching groupings")
        .width(width)
        .max_height(240.0)
        .trigger(trigger)
        .on_choose(|s: &mut State, id: &str, _| {
            if let Some(group) = PrGroup::from_id(id) {
                s.pr_group = group;
            }
        })
        .build(k, layers)
}

/// A status label without a filled badge, so color carries the state and selection/copy still
/// works where the surrounding text is selectable.
fn status_text(k: &Kit, label: &str, tone: Tone, copyable: bool) -> El {
    let el = text(label.to_string())
        .font(k.ty.small_medium)
        .color(tone_fg(k, tone));
    if copyable { selectable_text(k, el) } else { el }
}

fn pr_count_label(count: usize) -> String {
    if count == 1 {
        "1 pull request".into()
    } else {
        format!("{count} pull requests")
    }
}

/// Receives the complete next selection for one multi-select inbox filter.
type PrFilterChange = Rc<dyn Fn(&mut State, Vec<String>)>;
/// Receives the next branch substring for one branch filter.
type PrBranchFilterChange = Rc<dyn Fn(&mut State, &str)>;

struct PrFilterSelectOptions<'a> {
    key: &'a str,
    label: &'a str,
    all_label: &'a str,
    all_detail: String,
    search_placeholder: &'a str,
    empty_message: &'a str,
    options: Vec<ComboboxOption>,
    selected: &'a [String],
    /// Display labels aligned with `selected`, used for trigger chips even when the loaded option
    /// list no longer contains a chosen id.
    selected_labels: Vec<String>,
    width: f32,
}

/// A callback that clears one structured filter dimension.
type PrFilterClear = Rc<dyn Fn(&mut State)>;

/// The compact filter trigger: the dimension name and its current value live in one 28pt control
/// instead of a separate label row. Active dimensions are highlighted and get an inline clear ×.
#[allow(clippy::too_many_arguments)]
fn pr_filter_trigger(
    k: &Kit,
    key: &str,
    label: &str,
    value: &str,
    active: bool,
    open: bool,
    width: f32,
    clear_key: &str,
    clear: Option<PrFilterClear>,
) -> El {
    let chevron: &'static rune::Icon = if open {
        k.glyph.chevron_up
    } else {
        k.glyph.chevron_down
    };
    let mut trigger = row()
        .key(format!("{key}-value-trigger"))
        .w(width)
        .h(k.text_size(28.0))
        .pl(8.0)
        .pr(6.0)
        .gap(5.0)
        .center_y()
        .radius(k.radius.sm)
        .fill(if active {
            k.c.bg_accent.alpha(0.12)
        } else {
            k.c.bg_base
        })
        .border(
            1.0,
            if active {
                k.c.border_active
            } else {
                k.c.border_base
            },
        )
        .hover(k.c.hover)
        .role("combobox")
        .label(format!("{label}: {value}"))
        .has_popup(rune::HasPopup::Listbox)
        .expanded(open)
        .focusable(true)
        .child(
            text(label.to_string())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key(format!("{key}-label")),
        )
        .child(
            text(value.to_string())
                .font(k.ty.small_medium)
                .color(if active {
                    k.c.text_accent
                } else {
                    k.c.text_muted
                })
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    let has_clear = clear.is_some();
    if let Some(clear) = clear {
        let clear_up = clear.clone();
        trigger = trigger.child(
            k.interactive(
                row()
                    .size(20.0, 20.0)
                    .center()
                    .radius(5.0)
                    .hover(k.c.hover)
                    .child(icon(&icons::CLOSE, 11.0).color(k.c.icon_muted)),
            )
            .key(clear_key)
            .role("button")
            .label(format!("Clear {label} filter"))
            .help(format!("Clear the {label} filter"))
            .focusable(true)
            .focus_fill(k.c.hover)
            .focus_ring(2.0, -1.0, k.c.border_focus)
            .on_press(move |s: &mut State| clear(s))
            .on_key(
                move |s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
                    if ev.key == rune::Key::Enter
                        || matches!(&ev.key, rune::Key::Text(text) if text == " ")
                    {
                        clear_up(s);
                        true
                    } else {
                        false
                    }
                },
            ),
        );
    }
    trigger = trigger.child(icon(chevron, 11.0).color(k.c.icon_faint));
    let field = k.elevate(trigger, k.elevation.input());
    if has_clear {
        field
            .focus_within_ring(1.0, -1.0, k.c.border_focus)
            .focus_within_ring_except(clear_key)
            .focus_within_flat()
    } else {
        field
            .focus_within_ring(1.0, -1.0, k.c.border_focus)
            .focus_within_flat()
    }
}

/// A multi-select filter combobox. Choosing a row toggles that value while the popover stays
/// open; the **All** row clears the whole dimension. The compact trigger shows the dimension
/// name, a compact value summary, active styling and an inline clear ×. This only changes local
/// filter state — it never fetches.
fn pr_filter_select(
    k: &Kit,
    select: PrFilterSelectOptions<'_>,
    state: &ComboboxState,
    access: impl for<'a> Fn(&'a mut State) -> &'a mut ComboboxState + 'static,
    on_change: impl Fn(&mut State, Vec<String>) + 'static,
    layers: &mut Vec<El>,
) -> El {
    let PrFilterSelectOptions {
        key,
        label,
        all_label,
        all_detail,
        search_placeholder,
        empty_message,
        mut options,
        selected,
        selected_labels,
        width,
    } = select;
    let on_change: PrFilterChange = Rc::new(on_change);
    let choose_change = on_change.clone();
    let remove_change = on_change.clone();
    let clear_change = on_change.clone();
    let selected_ids: Vec<String> = selected.to_vec();
    let toggle_ids = selected_ids.clone();
    let remove_ids = selected_ids.clone();
    let display_value = selected_ids.first().map(|id| {
        selected
            .iter()
            .position(|value| value == id)
            .and_then(|index| selected_labels.get(index))
            .filter(|label| !label.is_empty())
            .cloned()
            .unwrap_or_else(|| id.clone())
    });
    let value = match (display_value, selected_ids.len()) {
        (Some(first), 1) => first,
        (Some(first), count) if count > 1 => format!("{first} +{}", count - 1),
        _ => all_label.to_string(),
    };
    let clear: Option<PrFilterClear> = (!selected_ids.is_empty()).then(|| {
        let change = clear_change.clone();
        Rc::new(move |s: &mut State| change(s, Vec::new())) as PrFilterClear
    });
    let trigger = pr_filter_trigger(
        k,
        key,
        label,
        &value,
        !selected_ids.is_empty(),
        state.is_open(),
        width,
        &format!("{key}-clear"),
        clear,
    );
    let mut choices = Vec::with_capacity(options.len() + selected.len() + 1);
    choices.push(ComboboxOption {
        id: PR_FILTER_ALL.into(),
        label: all_label.into(),
        detail: all_detail,
        disabled: false,
    });
    for (index, value) in selected.iter().enumerate() {
        if options.iter().any(|option| &option.id == value) {
            continue;
        }
        let display = selected_labels
            .get(index)
            .filter(|label| !label.is_empty())
            .cloned()
            .unwrap_or_else(|| value.clone());
        options.push(ComboboxOption::new(value.clone(), display));
    }
    choices.extend(options);
    Combobox::new(key, state, &choices, access)
        .label(label)
        .placeholder(all_label)
        .search_placeholder(search_placeholder)
        .empty_message(empty_message)
        .selected_labels(selected_labels.iter().cloned())
        .multiple(true)
        .selected(selected_ids.iter().cloned())
        .width(width)
        .max_height(260.0)
        .trigger(trigger)
        .on_choose(move |s: &mut State, id: &str, _| {
            let mut next = toggle_ids.clone();
            if id == PR_FILTER_ALL {
                next.clear();
            } else if let Some(index) = next.iter().position(|value| value == id) {
                next.remove(index);
            } else {
                next.push(id.to_string());
            }
            choose_change(s, next);
        })
        .on_remove(move |s: &mut State, id: &str, _| {
            let mut next = remove_ids.clone();
            next.retain(|value| value != id);
            remove_change(s, next);
        })
        .build(k, layers)
}

/// A single-select branch filter combobox. Branch values are suggestions from loaded rows; the
/// state stores one branch substring and the first row clears it.
#[allow(clippy::too_many_arguments)]
fn pr_branch_filter_select(
    k: &Kit,
    key: &str,
    label: &str,
    all_label: &str,
    width: f32,
    options: Vec<ComboboxOption>,
    selected: &str,
    state: &ComboboxState,
    access: impl for<'a> Fn(&'a mut State) -> &'a mut ComboboxState + 'static,
    on_change: impl Fn(&mut State, &str) + 'static,
    layers: &mut Vec<El>,
) -> El {
    let on_change: PrBranchFilterChange = Rc::new(on_change);
    let choose_change = on_change.clone();
    let clear_change = on_change.clone();
    let value = if selected.is_empty() {
        all_label.to_string()
    } else {
        selected.to_string()
    };
    let clear: Option<PrFilterClear> = (!selected.is_empty()).then(|| {
        let change = clear_change.clone();
        Rc::new(move |s: &mut State| change(s, "")) as PrFilterClear
    });
    let trigger = pr_filter_trigger(
        k,
        key,
        label,
        &value,
        !selected.is_empty(),
        state.is_open(),
        width,
        &format!("{key}-clear"),
        clear,
    );
    let mut choices = Vec::with_capacity(options.len() + 1);
    choices.push(ComboboxOption {
        id: PR_FILTER_ALL.into(),
        label: all_label.into(),
        detail: String::new(),
        disabled: false,
    });
    if !selected.is_empty() && !options.iter().any(|option| option.id == selected) {
        choices.push(ComboboxOption::new(selected, selected));
    }
    choices.extend(options);
    let current = if selected.is_empty() {
        PR_FILTER_ALL
    } else {
        selected
    };
    Combobox::new(key, state, &choices, access)
        .label(label)
        .current(Some(current))
        .placeholder(all_label)
        .search_placeholder(format!("Search {label}…"))
        .empty_message("No matching branches")
        .width(width)
        .max_height(260.0)
        .trigger(trigger)
        .on_choose(move |s: &mut State, id: &str, _| {
            let next = if id == PR_FILTER_ALL { "" } else { id };
            choose_change(s, next);
        })
        .build(k, layers)
}

/// The human name of a selected project key (`org|name`); a key without a separator is already
/// the name.
fn project_filter_display(key: &str) -> String {
    key.rsplit_once('|')
        .map_or_else(|| key.to_string(), |(_, name)| name.to_string())
}

fn project_filter_options(
    s: &State,
    open: &[&PullRequest],
    merged: &[&PullRequest],
    history: &[&PullRequest],
) -> Vec<ComboboxOption> {
    let mut options = Vec::new();
    for project in s.sidebar_projects() {
        let count = open
            .iter()
            .chain(merged.iter())
            .chain(history.iter())
            .filter(|pr| pr.org_url == project.org_url && pr.project == project.name)
            .count();
        if count == 0 {
            continue;
        }
        options.push(ComboboxOption {
            id: project.key(),
            label: format!("{} ({count})", project.name),
            detail: project.org_name.clone(),
            disabled: false,
        });
    }
    options
}

fn repo_filter_options(
    open: &[&PullRequest],
    merged: &[&PullRequest],
    history: &[&PullRequest],
) -> Vec<ComboboxOption> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for pr in open.iter().chain(merged.iter()).chain(history.iter()) {
        *counts.entry(pr.repo.clone()).or_default() += 1;
    }
    counts
        .into_iter()
        .map(|(repo, count)| ComboboxOption {
            id: repo.clone(),
            label: format!("{repo} ({count})"),
            detail: String::new(),
            disabled: false,
        })
        .collect()
}

fn branch_filter_options(
    open: &[&PullRequest],
    merged: &[&PullRequest],
    history: &[&PullRequest],
    branch: impl Fn(&PullRequest) -> &str,
) -> Vec<ComboboxOption> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for pr in open.iter().chain(merged.iter()).chain(history.iter()) {
        let value = branch(pr);
        if value.is_empty() {
            continue;
        }
        *counts.entry(value.to_string()).or_default() += 1;
    }
    counts
        .into_iter()
        .map(|(branch, count)| ComboboxOption {
            id: branch.clone(),
            label: format!("{branch} ({count})"),
            detail: String::new(),
            disabled: false,
        })
        .collect()
}

fn author_filter_options(
    s: &State,
    open: &[&PullRequest],
    merged: &[&PullRequest],
    history: &[&PullRequest],
) -> Vec<ComboboxOption> {
    let mut authors: Vec<(String, String, usize)> = Vec::new();
    for pr in open.iter().chain(merged.iter()).chain(history.iter()) {
        if pr.author_unique.is_empty() {
            continue;
        }
        if let Some((_, _, count)) = authors
            .iter_mut()
            .find(|(unique, _, _)| unique == &pr.author_unique)
        {
            *count += 1;
        } else {
            authors.push((pr.author_unique.clone(), pr.author.clone(), 1));
        }
    }
    authors
        .into_iter()
        .map(|(unique, name, count)| {
            let me = s.env.user.as_ref().is_some_and(|me| {
                me.unique_name.eq_ignore_ascii_case(&unique)
                    || me.display_name.eq_ignore_ascii_case(&name)
            });
            let (label, detail) = if me {
                (
                    "Me".to_string(),
                    format!("{name}, {}", pr_count_label(count)),
                )
            } else if name.eq_ignore_ascii_case(&unique) {
                (name, pr_count_label(count))
            } else {
                (name, format!("{}, {unique}", pr_count_label(count)))
            };
            ComboboxOption {
                id: unique,
                label,
                detail,
                disabled: false,
            }
        })
        .collect()
}

/// The compact Following toggle in the always-visible filter strip.
fn pr_following_filter_toggle(s: &State, k: &Kit) -> El {
    let active = s.pr_followed_only;
    k.interactive(
        row()
            .h(k.text_size(28.0))
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(k.radius.sm)
            .border(
                1.0,
                if active {
                    k.c.border_active
                } else {
                    k.c.border_base
                },
            )
            .fill(if active {
                k.c.bg_accent.alpha(0.12)
            } else {
                k.c.bg_base
            })
            .hover(k.c.hover)
            .child(icon(&icons::BELL, 12.0).color(if active {
                k.c.text_accent
            } else {
                k.c.icon_muted
            }))
            .child(
                text("Following")
                    .font(k.ty.small_medium)
                    .color(if active {
                        k.c.text_accent
                    } else {
                        k.c.text_muted
                    })
                    .key("pr-following-filter-label"),
            )
            .child(if active {
                icon(&icons::CHECK, 11.0).color(k.c.text_accent)
            } else {
                el()
            }),
    )
    .key("pr-following-filter")
    .label(if active { "Following, on" } else { "Following" })
    .role("checkbox")
    .checked(active)
    .help(if active {
        "Show every pull request again"
    } else {
        "Show only pull requests you follow"
    })
    .focusable(true)
    .focus_fill(k.c.hover)
    .focus_ring(2.0, -1.0, k.c.border_focus)
    .on_press(|s: &mut State| s.toggle_pr_followed_filter())
    .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
        if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ") {
            s.toggle_pr_followed_filter();
            true
        } else {
            false
        }
    })
}

/// The **Views** trigger. It shows the active saved-view name when one matches and opens the
/// presets panel; the old always-visible preset chip strip is gone.
fn pr_views_trigger(s: &State, k: &Kit) -> El {
    let open = s.pr_presets_open;
    let matched = s
        .pr_presets
        .iter()
        .find(|preset| s.pr_preset_matches(preset));
    let label = matched.map_or_else(
        || "Views".to_string(),
        |preset| format!("Views: {}", preset.name),
    );
    let highlighted = open || matched.is_some();
    let fg = if highlighted {
        k.c.text_accent
    } else {
        k.c.text_muted
    };
    k.interactive(
        row()
            .h(k.text_size(28.0))
            .px(9.0)
            .gap(6.0)
            .center()
            .radius(k.radius.sm)
            .border(
                1.0,
                if highlighted {
                    k.c.border_active
                } else {
                    k.c.border_base
                },
            )
            .fill(if highlighted {
                k.c.bg_accent.alpha(0.14)
            } else {
                Color::TRANSPARENT
            })
            .hover(k.c.hover)
            .child(
                icon(
                    if matched.is_some() {
                        &icons::CHECK
                    } else {
                        &icons::STAR
                    },
                    11.0,
                )
                .color(fg),
            )
            .child(
                text(label.clone())
                    .font(k.ty.small_medium)
                    .color(fg)
                    .truncate()
                    .max_w(170.0)
                    .key("pr-preset-trigger-label")
                    .help_when_truncated(label.clone()),
            )
            .child(icon(k.glyph.chevron_down, 11.0).color(fg)),
    )
    .key("pr-preset-trigger")
    .label(matched.map_or_else(
        || "Saved views".to_string(),
        |preset| format!("Saved views: {}", preset.name),
    ))
    .role("button")
    .expanded(open)
    .help("Save the current filters and grouping, or apply a saved view")
    .focusable(true)
    .focus_fill(k.c.hover)
    .focus_ring(2.0, -1.0, k.c.border_focus)
    .on_press(|s: &mut State| s.toggle_pr_presets())
    .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
        if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ") {
            s.toggle_pr_presets();
            true
        } else {
            false
        }
    })
}

/// One saved-view chip. The star/check glyph marks the preset that exactly matches the current
/// inbox; one press on the chip body applies that view in place. The nested `⋯` button (or a
/// secondary click anywhere on the chip) opens the management menu without applying it, so a
/// saved view can be renamed, refreshed from the current filters, reordered or deleted right
/// where it lives while the Views panel keeps saving and deleting.
fn pr_saved_view_chip(
    s: &State,
    k: &Kit,
    index: usize,
    preset: &crate::state::PrFilterPreset,
) -> El {
    let active = s.pr_preset_matches(preset);
    let renaming = s.pr_preset_renaming(index);
    let name = preset.name.clone();
    let summary = pr_preset_summary(preset);
    let fg = if active {
        k.c.text_accent
    } else {
        k.c.text_muted
    };
    let manage_help = if renaming {
        "Finish or cancel renaming this saved view"
    } else {
        "Rename, update with the current filters, reorder or delete this saved view"
    };
    let more_key = format!("pr-saved-view-more-{index}");
    let more = k
        .interactive(
            row()
                .size(22.0, 22.0)
                .center()
                .radius(11.0)
                .hover(k.c.hover)
                .child(icon(&icons::MORE, 12.0).color(fg)),
        )
        .key(more_key)
        .role("button")
        .label(format!("Manage saved view {name}"))
        .help(manage_help)
        .focusable(true)
        .focus_fill(k.c.hover)
        .focus_ring(2.0, -1.0, k.c.border_focus)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            s.open_pr_preset_menu(index);
            tx.focus_when_shown("pr-saved-view-menu-rename", true);
        })
        .on_key(
            move |s: &mut State, ev: &rune::KeyEvent, tx: &mut rune::Tx| {
                if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(t) if t == " ") {
                    s.open_pr_preset_menu(index);
                    tx.focus_when_shown("pr-saved-view-menu-rename", true);
                    true
                } else {
                    false
                }
            },
        );
    let apply = k
        .interactive(
            row()
                .h(26.0)
                .px(9.0)
                .gap(5.0)
                .center()
                .radius(13.0)
                .border(
                    1.0,
                    if renaming {
                        k.c.border_focus
                    } else if active {
                        k.c.border_active
                    } else {
                        k.c.border_base
                    },
                )
                .fill(if active {
                    k.c.bg_accent.alpha(0.16)
                } else {
                    Color::TRANSPARENT
                })
                .hover(k.c.hover)
                .child(icon(if active { &icons::CHECK } else { &icons::STAR }, 11.0).color(fg))
                .child(
                    text(name.clone())
                        .font(k.ty.small_medium)
                        .color(fg)
                        .truncate()
                        .max_w(170.0)
                        .key(format!("pr-saved-view-{index}-label"))
                        .help_when_truncated(name.clone()),
                ),
        )
        .key(format!("pr-saved-view-{index}"))
        .role("button")
        .label(format!("Apply saved view {name}"))
        .help(summary)
        .focusable(true)
        .press_on_return()
        .on_press(move |s: &mut State| s.apply_pr_preset(index))
        .on_secondary_press(move |s: &mut State, _press, tx: &mut rune::Tx| {
            if s.pr_preset_menuing(index) {
                s.close_pr_preset_menu();
                return;
            }
            s.open_pr_preset_menu(index);
            tx.focus_when_shown("pr-saved-view-menu-rename", true);
        });
    // Apply and manage are sibling controls inside a non-focusable container rather than one
    // button nested inside another, so each has a clear focus target and accessible name.
    row()
        .key(format!("pr-saved-view-chip-{index}"))
        .gap(2.0)
        .center_y()
        .child(apply)
        .child(more)
}

/// One-click saved-view shortcuts below the inbox toolbar. The chips scroll in one row so even
/// the full preset limit never pushes the list down. It only exists while a view is saved; the
/// toolbar's **Views** trigger keeps saving and deleting.
fn pr_saved_views_strip(s: &State, k: &Kit) -> El {
    let mut chips = row().gap(6.0).center_y();
    for (index, preset) in s.pr_presets.iter().enumerate() {
        chips = chips.child(pr_saved_view_chip(s, k, index, preset));
    }
    row()
        .key("pr-saved-views")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            el().key("pr-saved-view-strip")
                .min_w(0.0)
                .grow(1.0)
                .scroll_x()
                .scroll_edge_fade(16.0)
                .child(chips),
        )
}

pub(crate) fn pr_preset_summary(preset: &crate::state::PrFilterPreset) -> String {
    let mut parts = Vec::new();
    if let Some(projects) = summary_values(
        preset
            .projects
            .iter()
            .filter_map(|key| key.rsplit_once('|').map(|(_, name)| name.to_string())),
    ) {
        parts.push(format!("project {projects}"));
    }
    if let Some(repos) = summary_values(preset.repos.iter().cloned()) {
        parts.push(format!("repository {repos}"));
    }
    if let Some(authors) = summary_values(preset.authors.iter().cloned()) {
        parts.push(format!("author {authors}"));
    }
    if preset.followed_only {
        parts.push("following only".into());
    }
    if !preset.source_branch.trim().is_empty() {
        parts.push(format!("source branch {}", preset.source_branch.trim()));
    }
    if !preset.target_branch.trim().is_empty() {
        parts.push(format!("target branch {}", preset.target_branch.trim()));
    }
    if !preset.search.trim().is_empty() {
        parts.push(format!("search “{}”", preset.search.trim()));
    }
    let grouping = match preset.group {
        crate::state::PrGroup::None => "no grouping".to_string(),
        group => format!("grouped by {}", group.label().to_lowercase()),
    };
    parts.push(grouping);
    format!("{} view, {}", preset.view.short(), parts.join(", "))
}

/// Summarise a multi-value filter compactly: the first value, then `+N` for the rest.
fn summary_values(values: impl Iterator<Item = String>) -> Option<String> {
    let values: Vec<String> = values.collect();
    let first = values.first()?;
    Some(if values.len() == 1 {
        first.clone()
    } else {
        format!("{first} +{}", values.len() - 1)
    })
}

fn pr_presets_panel(s: &State, k: &Kit) -> El {
    let name_empty = s.pr_preset_name.text.trim().is_empty();
    let mut rows = col().w_full().gap(2.0);
    if s.pr_presets.is_empty() {
        rows = rows.child(
            text("No saved views yet.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap()
                .key("pr-preset-empty"),
        );
    }
    for (index, preset) in s.pr_presets.iter().enumerate() {
        let active = s.pr_preset_matches(preset);
        let name = preset.name.clone();
        let summary = pr_preset_summary(preset);
        let apply = k
            .interactive(
                row()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(7.0)
                    .center_y()
                    .padding(4.0)
                    .radius(k.radius.sm)
                    .child(icon(
                        if active { &icons::CHECK } else { &icons::STAR },
                        12.0,
                    ))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(1.0)
                            .child(
                                text(name.clone())
                                    .font(k.ty.ui)
                                    .color(if active {
                                        k.c.text_accent
                                    } else {
                                        k.c.text_base
                                    })
                                    .truncate()
                                    .key(format!("pr-preset-name-{index}")),
                            )
                            .child(
                                text(summary)
                                    .font(k.ty.small)
                                    .color(k.c.text_faint)
                                    .truncate(),
                            ),
                    ),
            )
            .key(format!("pr-preset-{index}"))
            .label(format!("Apply saved view {name}"))
            .help("Apply this saved view")
            .focusable(true)
            .press_on_return()
            .on_press(move |s: &mut State| s.apply_pr_preset(index));
        let delete = IconButton::new(&icons::DELETE)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .help("Delete this saved view")
            .on_press(move |s: &mut State| s.delete_pr_preset(index))
            .build(k)
            .key(format!("pr-preset-delete-{index}"));
        rows = rows.child(
            row()
                .w_full()
                .gap(4.0)
                .center_y()
                .child(apply)
                .child(delete),
        );
    }

    let mut body = col()
        .key("pr-presets-panel")
        .w(300.0)
        .padding(8.0)
        .gap(6.0)
        .role("menu")
        .label("Saved inbox views")
        .child(
            row().w_full().gap(6.0).center_y().child(
                text("Saved views")
                    .font(k.ty.small_medium)
                    .color(k.c.text_faint)
                    .grow(1.0),
            ),
        )
        .child(
            TextInput::new(&s.pr_preset_name)
                .label("View name")
                .placeholder("Name this view…")
                .width(None)
                .on_edit(|s: &mut State| &mut s.pr_preset_name)
                .on_submit(|s: &mut State, _| s.save_pr_preset())
                .build(k)
                .key("pr-preset-name"),
        )
        .child(
            Button::new("Save current view")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .help("Save the current view, filters and grouping")
                .disabled(name_empty)
                .on_press(|s: &mut State| s.save_pr_preset())
                .build(k)
                .key("pr-preset-save"),
        )
        .child(divider(k).my(2.0))
        .child(
            rows.max_h(320.0)
                .scroll(ScrollSpec::default())
                .scroll_bar(k),
        );
    if s.pr_presets.len() >= crate::state::PR_FILTER_PRESET_LIMIT {
        body = body.child(
            text(format!(
                "The limit of {} saved views is reached.",
                crate::state::PR_FILTER_PRESET_LIMIT
            ))
            .font(k.ty.small)
            .color(k.c.text_faint)
            .key("pr-preset-limit"),
        );
    }
    popover::anchored(
        k,
        popover::raised(k, body, k.radius.md).modal(true, |s: &mut State| s.close_pr_presets()),
        "pr-preset-trigger",
        Placement::BottomEnd,
        6.0,
    )
}

/// The inbox's page-level view tabs. The strip spans the content grid, the active tab is marked
/// by a bottom rule, and the full labels stay the stable keys at every window size.
fn pr_view_tabs(s: &State, k: &Kit, compact: bool, counts: &[usize; 3], summary: Option<El>) -> El {
    let mut tabs = page_tab_strip(k)
        .key("pr-view-tabs")
        .role("tablist")
        .label("Pull request views")
        .on_visible(|s: &mut State, on, _| s.pr_inbox_scrolled = !on);
    for view in PrView::ALL {
        let label = if compact { view.short() } else { view.label() };
        let count = counts[view.index()];
        tabs = tabs.child(
            page_tab(
                k,
                label,
                Some(count),
                s.pr_view == view,
                format!("tab-{}", view.label()),
                move |s: &mut State| s.set_pr_view(view),
            )
            .label(format!("{}, {count}", view.label())),
        );
    }
    if let Some(summary) = summary {
        tabs = tabs.child(el().grow(1.0)).child(summary);
    }
    tabs
}

/// The lazy history footer under the merged inbox. It shows progress, an end state or a retry,
/// and its visible callback loads the next page only after the inbox has been scrolled.
fn pr_inbox_history_footer(s: &State, k: &Kit) -> El {
    let history = &s.pr_inbox_history;
    let mut footer = row()
        .key("pr-inbox-history-footer")
        .w_full()
        .h(40.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .on_visible(|s: &mut State, on, _| {
            if on {
                s.maybe_load_older_inbox_prs();
            }
        });
    if history.loading {
        footer = footer.child(Spinner::new().size(12.0).build(k)).child(
            text("Loading older pull requests…")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .key("pr-inbox-history-loading"),
        );
    } else if let Some(error) = &history.error {
        footer = footer
            .child(icon(&icons::WARNING, 12.0).color(k.c.warning.fg))
            .child(
                text("Couldn't load older pull requests.")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .key("pr-inbox-history-error")
                    .help(error.clone()),
            )
            .child(
                Button::new("Retry")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| s.retry_inbox_history())
                    .build(k)
                    .key("pr-inbox-history-retry"),
            );
    } else if history.exhausted {
        footer = footer.child(
            text("End of merged history")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key("pr-inbox-history-end"),
        );
    } else {
        footer = footer.child(
            Button::new("Load older pull requests")
                .variant(ButtonVariant::GhostMuted)
                .icon(&icons::CLOCK)
                .control_size(ControlSize::Small)
                .help("Load the next page of older completed pull requests")
                .on_press(|s: &mut State| s.load_older_inbox_prs())
                .build(k)
                .key("pr-inbox-history-load"),
        );
    }
    footer
}

/// The lazy active-PR footer under the Open view. Like merged history, its visible callback only
/// loads after the inbox has been scrolled; the explicit button works at any time.
fn pr_inbox_open_footer(s: &State, k: &Kit) -> El {
    let open = &s.pr_inbox_open;
    let mut footer = row()
        .key("pr-inbox-open-footer")
        .w_full()
        .h(40.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .on_visible(|s: &mut State, on, _| {
            if on {
                s.maybe_load_older_inbox_open_prs();
            }
        });
    if open.loading {
        footer = footer.child(Spinner::new().size(12.0).build(k)).child(
            text("Loading more open pull requests…")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .key("pr-inbox-open-loading"),
        );
    } else if let Some(error) = &open.error {
        footer = footer
            .child(icon(&icons::WARNING, 12.0).color(k.c.warning.fg))
            .child(
                text("Couldn't load more open pull requests.")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .key("pr-inbox-open-error")
                    .help(error.clone()),
            )
            .child(
                Button::new("Retry")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| s.retry_inbox_open())
                    .build(k)
                    .key("pr-inbox-open-retry"),
            );
    } else if open.exhausted {
        footer = footer.child(
            text("End of open pull requests")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key("pr-inbox-open-end"),
        );
    } else {
        footer = footer.child(
            Button::new("Load more open pull requests")
                .variant(ButtonVariant::GhostMuted)
                .icon(&icons::CLOCK)
                .control_size(ControlSize::Small)
                .help("Page the rest of the project's active pull requests")
                .on_press(|s: &mut State| s.load_older_inbox_open_prs())
                .build(k)
                .key("pr-inbox-open-load"),
        );
    }
    footer
}

/// The lazy abandoned-PR footer under the Abandoned view. Like merged history, its visible
/// callback only loads after the inbox has been scrolled; the explicit button works at any time.
fn pr_inbox_abandoned_footer(s: &State, k: &Kit) -> El {
    let abandoned = &s.pr_inbox_abandoned;
    let mut footer = row()
        .key("pr-inbox-abandoned-footer")
        .w_full()
        .h(40.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .on_visible(|s: &mut State, on, _| {
            if on {
                s.maybe_load_older_inbox_abandoned_prs();
            }
        });
    if abandoned.loading {
        footer = footer.child(Spinner::new().size(12.0).build(k)).child(
            text("Loading more abandoned pull requests…")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .key("pr-inbox-abandoned-loading"),
        );
    } else if let Some(error) = &abandoned.error {
        footer = footer
            .child(icon(&icons::WARNING, 12.0).color(k.c.warning.fg))
            .child(
                text("Couldn't load more abandoned pull requests.")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .key("pr-inbox-abandoned-error")
                    .help(error.clone()),
            )
            .child(
                Button::new("Retry")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| s.retry_inbox_abandoned())
                    .build(k)
                    .key("pr-inbox-abandoned-retry"),
            );
    } else if abandoned.exhausted {
        footer = footer.child(
            text("End of abandoned history")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key("pr-inbox-abandoned-end"),
        );
    } else {
        footer = footer.child(
            Button::new("Load more abandoned pull requests")
                .variant(ButtonVariant::GhostMuted)
                .icon(&icons::CLOCK)
                .control_size(ControlSize::Small)
                .help("Load the next page of abandoned pull requests")
                .on_press(|s: &mut State| s.load_older_inbox_abandoned_prs())
                .build(k)
                .key("pr-inbox-abandoned-load"),
        );
    }
    footer
}

/// Compact filter value summary for the active-filter line: first value, then `+N` like the
/// trigger chips, so long multi-selects never flood the inbox above the list.
fn active_filter_values(labels: &[String]) -> String {
    match labels {
        [] => String::new(),
        [only] => only.clone(),
        [first, rest @ ..] => format!("{first} +{}", rest.len()),
    }
}

/// A plain-text summary of the always-visible filter strip's active state. It names the matching
/// saved view when the current view exactly matches one, then lays out each active filter and
/// page search as separate gapped spans, and shows how many pull requests are visible. When the
/// result is empty the empty-state card owns the single Clear action, so this line omits its own.
/// This is a line of text, not a chip tray or a popover: the filter controls stay in the strip.
fn pr_active_filter_summary(
    s: &State,
    k: &Kit,
    query: &str,
    project_labels: &[String],
    repo_labels: &[String],
    author_labels: &[String],
    visible_count: usize,
) -> Option<El> {
    let active_count = s.pr_inbox_active_filter_count();
    if active_count == 0 && query.is_empty() {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    if !project_labels.is_empty() {
        parts.push(format!("Project: {}", active_filter_values(project_labels)));
    }
    if !repo_labels.is_empty() {
        parts.push(format!("Repository: {}", active_filter_values(repo_labels)));
    }
    if !author_labels.is_empty() {
        parts.push(format!("Author: {}", active_filter_values(author_labels)));
    }
    if !s.pr_source_branch.trim().is_empty() {
        parts.push(format!("Source: {}", s.pr_source_branch.trim()));
    }
    if !s.pr_target_branch.trim().is_empty() {
        parts.push(format!("Target: {}", s.pr_target_branch.trim()));
    }
    if s.pr_followed_only {
        parts.push("Following".into());
    }
    if !query.is_empty() {
        parts.push(format!("Search: “{query}”"));
    }
    let matched = s
        .pr_presets
        .iter()
        .find(|preset| s.pr_preset_matches(preset));
    let mut facts = row()
        .key("pr-filter-summary-facts")
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .center_y()
        .flex_wrap();
    if let Some(preset) = matched {
        let label = format!("Saved view “{}”", preset.name);
        facts = facts.child(
            text(label.clone())
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .truncate()
                .help(label)
                .key("pr-filter-summary-view"),
        );
    }
    for (index, part) in parts.iter().enumerate() {
        facts = facts.child(
            text(part.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate()
                .help(part.clone())
                .key(format!("pr-filter-summary-part-{index}")),
        );
    }
    let line = row()
        .key("pr-filter-summary")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(facts)
        .child(
            text(pr_count_label(visible_count))
                .font(k.ty.small_medium)
                .color(k.c.text_faint)
                .key("pr-filter-summary-count"),
        );
    if visible_count == 0 {
        return Some(line);
    }
    let clear = k
        .interactive(
            row()
                .h(22.0)
                .px(6.0)
                .center()
                .radius(k.radius.sm)
                .hover(k.c.hover)
                .child(
                    text("Clear all")
                        .font(k.ty.small_medium)
                        .color(k.c.text_accent),
                ),
        )
        .key("pr-filter-clear-all")
        .role("button")
        .label("Clear all pull request filters")
        .help("Clear every pull request filter and the page search")
        .focusable(true)
        .focus_fill(k.c.hover)
        .focus_ring(2.0, -1.0, k.c.border_focus)
        .on_press(|s: &mut State| {
            s.clear_page_search();
            s.clear_pr_inbox_filters();
        })
        .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(t) if t == " ") {
                s.clear_page_search();
                s.clear_pr_inbox_filters();
                true
            } else {
                false
            }
        });
    Some(line.child(clear))
}

pub fn view(s: &State, k: &Kit, compact: bool, layers: &mut Vec<El>) -> El {
    let query = s.search.text.trim();
    let (open, merged) = s.all_prs();
    let open_history = s.pr_inbox_open_rows_for_view();
    let history_only = s.pr_inbox_history_rows_for_view();
    let abandoned = s.pr_inbox_abandoned_rows_for_view();
    let loaded_rows: Vec<&PullRequest> = open_history
        .iter()
        .chain(history_only.iter())
        .chain(abandoned.iter())
        .copied()
        .collect();

    let counts = [
        open.len() + open_history.len(),
        merged.len() + history_only.len(),
        abandoned.len(),
    ];

    let prs = s.visible_prs();
    let selected = s
        .selected_pr
        .as_ref()
        .and_then(|key| prs.iter().find(|pr| &pr.key() == key))
        .copied();
    let selected_rows: Vec<&PullRequest> = prs
        .iter()
        .copied()
        .filter(|pr| s.pr_row_selected(pr))
        .collect();
    let selected_visible = selected_rows.len();
    let (unread_new, unread_updated) = s.pr_activity_counts();

    let total =
        open.len() + merged.len() + history_only.len() + open_history.len() + abandoned.len();
    // Building the filter options scans every PR. Do it only when a filter is applied or its
    // combobox is open; the trigger itself only needs the "All" row.
    let project_options = if !s.pr_projects.is_empty() || s.pr_project_filter.is_open() {
        project_filter_options(s, &open, &merged, &loaded_rows)
    } else {
        Vec::new()
    };
    let repo_options = if !s.pr_repos.is_empty() || s.pr_repo_filter.is_open() {
        repo_filter_options(&open, &merged, &loaded_rows)
    } else {
        Vec::new()
    };
    let author_options = if !s.pr_authors.is_empty() || s.pr_author_filter.is_open() {
        author_filter_options(s, &open, &merged, &loaded_rows)
    } else {
        Vec::new()
    };
    let source_branch_options =
        if !s.pr_source_branch.is_empty() || s.pr_source_branch_filter.is_open() {
            branch_filter_options(&open, &merged, &loaded_rows, |pr| pr.source.as_str())
        } else {
            Vec::new()
        };
    let target_branch_options =
        if !s.pr_target_branch.is_empty() || s.pr_target_branch_filter.is_open() {
            branch_filter_options(&open, &merged, &loaded_rows, |pr| pr.target.as_str())
        } else {
            Vec::new()
        };

    if s.pr_presets_open {
        layers.push(pr_presets_panel(s, k));
    }

    let mut page = col().key("screen-prs").gaps(8.0, 14.0);

    let summary = if s.show_unread_markers {
        let mut summary = row()
            .key("pr-unread-summary")
            .h(30.0)
            .gap(6.0)
            .center_y()
            .child(text("Unread").font(k.ty.small_medium).color(k.c.text_faint));
        if unread_new > 0 {
            summary = summary.child(badge(k, format!("{unread_new} new"), Tone::Info));
        }
        if unread_updated > 0 {
            summary = summary.child(badge(k, format!("{unread_updated} updated"), Tone::Warning));
        }
        if unread_new == 0 && unread_updated == 0 {
            summary = summary
                .child(status_text(k, "All read", Tone::Muted, false).key("pr-unread-all-read"));
        }
        if unread_new > 0 || unread_updated > 0 {
            summary = summary.child(
                text_action(k, "Mark all read", k.c.text_accent, |s: &mut State| {
                    s.mark_all_prs_read();
                })
                .key("pr-mark-all-read")
                .help("Mark every unread pull request as read"),
            );
        }
        if s.has_seen_prs() {
            summary = summary.child(
                text_action(k, "Mark all unread", k.c.text_muted, |s: &mut State| {
                    s.mark_all_prs_unread();
                })
                .key("pr-mark-all-unread")
                .help("Forget the seen state and mark every pull request unread"),
            );
        }
        Some(summary)
    } else {
        None
    };

    // The opened PR owns the page. Tabs, unread summary and list controls belong to the inbox
    // surface and must not sit above the detail shell.
    if selected.is_none() {
        let search_width = if compact { 210.0 } else { 260.0 };
        let search_help = format!(
            "Filters the pull requests already loaded on this page by title, author, repository, project, source branch, target branch or a number like #123. Press {} to focus this field. Press {} to open the command palette.",
            super::shortcut_label("mod+f"),
            super::shortcut_label("mod+k")
        );
        let group_width = if compact { 156.0 } else { 184.0 };
        let toolbar = row()
            .key("pr-inbox-toolbar")
            .w_full()
            .gap(if compact { 8.0 } else { 10.0 })
            .center_y()
            .flex_wrap()
            .child(super::page_search_field(
                s,
                k,
                search_width,
                "Filter pull requests…",
                search_help,
            ))
            .child(pr_views_trigger(s, k))
            .child(pr_group_select(s, k, group_width, layers));
        let header = col()
            .key("pr-inbox-header")
            .w_full()
            .gaps(6.0, 8.0)
            .child(pr_view_tabs(s, k, compact, &counts, summary))
            .child(toolbar);
        page = page.child(header);
        if !s.pr_presets.is_empty() {
            page = page.child(pr_saved_views_strip(s, k));
        }
    }

    if let Some(error) = &s.sync.error {
        page = page.child(
            offline_banner(k, error, |s: &mut State| s.refresh_all()).key("pr-offline-banner"),
        );
    }

    if selected.is_none() {
        let scale = k.text_scale().max(1.0);
        let selected_project_labels: Vec<String> = s
            .pr_projects
            .iter()
            .map(|key| project_filter_display(key))
            .collect();
        let selected_repo_labels: Vec<String> = s.pr_repos.clone();
        let selected_author_labels: Vec<String> = s
            .pr_authors
            .iter()
            .map(|unique| {
                author_options
                    .iter()
                    .find(|option| &option.id == unique)
                    .map_or_else(|| unique.clone(), |option| option.label.clone())
            })
            .collect();

        let mut filters = row()
            .key("pr-filters")
            .w_full()
            .gap(6.0)
            .center_y()
            .flex_wrap();
        filters = filters.child(pr_filter_select(
            k,
            PrFilterSelectOptions {
                key: "pr-project-filter",
                label: "Project",
                all_label: "All projects",
                all_detail: pr_count_label(total),
                search_placeholder: "Search projects…",
                empty_message: "No matching projects",
                options: project_options,
                selected: &s.pr_projects,
                selected_labels: selected_project_labels.clone(),
                width: 162.0 * scale,
            },
            &s.pr_project_filter,
            pr_project_filter_state,
            |s: &mut State, values| {
                if values.is_empty() {
                    s.clear_pr_project_filter();
                } else {
                    s.set_pr_project_selection(values);
                }
            },
            layers,
        ));
        filters = filters.child(pr_filter_select(
            k,
            PrFilterSelectOptions {
                key: "pr-repo-filter",
                label: "Repository",
                all_label: "All repositories",
                all_detail: pr_count_label(total),
                search_placeholder: "Search repositories…",
                empty_message: "No matching repositories",
                options: repo_options,
                selected: &s.pr_repos,
                selected_labels: selected_repo_labels.clone(),
                width: 174.0 * scale,
            },
            &s.pr_repo_filter,
            pr_repo_filter_state,
            |s: &mut State, values| {
                if values.is_empty() {
                    s.clear_pr_repo_filter();
                } else {
                    s.set_pr_repo_selection(values);
                }
            },
            layers,
        ));
        filters = filters.child(pr_filter_select(
            k,
            PrFilterSelectOptions {
                key: "pr-author-filter",
                label: "Author",
                all_label: "Anyone",
                all_detail: pr_count_label(total),
                search_placeholder: "Search authors…",
                empty_message: "No matching authors",
                options: author_options,
                selected: &s.pr_authors,
                selected_labels: selected_author_labels.clone(),
                width: 152.0 * scale,
            },
            &s.pr_author_filter,
            pr_author_filter_state,
            |s: &mut State, values| {
                if values.is_empty() {
                    s.clear_pr_author_filter();
                } else {
                    s.set_pr_author_selection(values);
                }
            },
            layers,
        ));
        filters = filters.child(pr_branch_filter_select(
            k,
            "pr-source-branch-filter",
            "Source",
            "Any branch",
            146.0 * scale,
            source_branch_options,
            s.pr_source_branch.trim(),
            &s.pr_source_branch_filter,
            pr_source_branch_filter_state,
            |s: &mut State, branch| {
                if branch.is_empty() {
                    s.clear_pr_source_branch_filter();
                } else {
                    s.set_pr_source_branch_filter(branch);
                }
            },
            layers,
        ));
        filters = filters.child(pr_branch_filter_select(
            k,
            "pr-target-branch-filter",
            "Target",
            "Any branch",
            146.0 * scale,
            target_branch_options,
            s.pr_target_branch.trim(),
            &s.pr_target_branch_filter,
            pr_target_branch_filter_state,
            |s: &mut State, branch| {
                if branch.is_empty() {
                    s.clear_pr_target_branch_filter();
                } else {
                    s.set_pr_target_branch_filter(branch);
                }
            },
            layers,
        ));
        filters = filters.child(pr_following_filter_toggle(s, k));
        page = page.child(filters);
        if let Some(summary) = pr_active_filter_summary(
            s,
            k,
            query,
            &selected_project_labels,
            &selected_repo_labels,
            &selected_author_labels,
            prs.len(),
        ) {
            page = page.child(summary);
        }
    }

    if prs.is_empty()
        && s.sync.in_flight > 0
        && query.is_empty()
        && !s.pr_followed_only
        && s.pr_authors.is_empty()
        && s.pr_repos.is_empty()
        && s.pr_projects.is_empty()
        && s.pr_source_branch.trim().is_empty()
        && s.pr_target_branch.trim().is_empty()
    {
        page = page.child(
            loading_list_state(k, "Loading pull requests from Azure DevOps…", 5, s.density)
                .key("pr-inbox-loading"),
        );
        return page;
    }

    if prs.is_empty() {
        let active_filters = s.pr_inbox_active_filter_count();
        let has_query = !query.is_empty();
        if s.pr_followed_only && active_filters <= 1 && !has_query {
            page = page.child(
                padded_card(k).child(empty_state(
                    k,
                    &icons::BELL,
                    "No followed pull requests",
                    "Follow a pull request to keep it here.",
                    Some(
                        Button::new("Show all pull requests")
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(|s: &mut State| s.toggle_pr_followed_filter())
                            .build(k)
                            .key("pr-followed-empty-clear"),
                    ),
                )),
            );
        } else if active_filters > 0 || has_query {
            let (title, action_label) = if active_filters > 0 {
                ("No pull requests match your filters", "Clear filters")
            } else {
                ("No pull requests match your search", "Clear search")
            };
            let clear_key = if s.pr_followed_only {
                "pr-followed-empty-clear"
            } else {
                "pr-empty-clear-filters"
            };
            page = page.child(
                padded_card(k).child(empty_state(
                    k,
                    &icons::PULL_REQUEST,
                    title,
                    "",
                    Some(
                        Button::new(action_label)
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(|s: &mut State| {
                                s.clear_page_search();
                                s.clear_pr_inbox_filters();
                            })
                            .build(k)
                            .key(clear_key),
                    ),
                )),
            );
        } else {
            let (title, description) = match s.pr_view {
                PrView::Open => (
                    "No open pull requests",
                    "Pull requests in synced repositories appear here.",
                ),
                PrView::Merged => (
                    "No merged pull requests",
                    "Merged pull requests appear here.",
                ),
                PrView::Abandoned => (
                    "No abandoned pull requests",
                    "Abandoned pull requests appear here.",
                ),
            };
            page = page.child(padded_card(k).child(empty_state(
                k,
                &icons::PULL_REQUEST,
                title,
                description,
                None,
            )));
        }
        return page;
    }

    let all_visible_selected = !prs.is_empty() && selected_visible == prs.len();
    let some_visible_selected = selected_visible > 0 && !all_visible_selected;
    let select_all = pr_select_checkbox(
        k,
        all_visible_selected,
        some_visible_selected,
        "pr-select-all",
        if all_visible_selected {
            "Clear selection for visible pull requests"
        } else {
            "Select all visible pull requests"
        },
        if prs.is_empty() {
            "No visible pull requests to select"
        } else if all_visible_selected {
            "Clear the selection for every visible pull request"
        } else {
            "Select every visible pull request"
        },
        |s: &mut State| s.toggle_pr_select_all_visible(),
    );
    let header_h = s.density.row_h(PR_TABLE_HEADER_H, 26.0);
    let mut header = row()
        .key("pr-table-header")
        .w_full()
        .h(header_h)
        .px(s.density.pad(12.0, 10.0))
        .gap(s.density.pad(10.0, 8.0))
        .center_y()
        .sticky_top(0.0)
        .fill(k.c.bg_base)
        .child(row().w(PR_SELECT_COLUMN_W).center().child(select_all))
        .child(
            text("Pull request")
                .font(k.ty.small_medium)
                .color(k.c.text_faint)
                .grow(1.0),
        );
    if !compact {
        header = header
            .child(
                text("Review")
                    .font(k.ty.small_medium)
                    .color(k.c.text_faint)
                    .w(PR_REVIEW_COLUMN_W),
            )
            .child(
                text("Status")
                    .font(k.ty.small_medium)
                    .color(k.c.text_faint)
                    .w(PR_READINESS_COLUMN_W),
            )
            .child(el().w(pr_row_actions_w(k, false)))
            .child(
                text("Updated")
                    .font(k.ty.small_medium)
                    .color(k.c.text_faint)
                    .w(PR_UPDATED_COLUMN_W),
            )
            .child(el().w(13.0).h(13.0));
    }

    let bulk_bar =
        (selected.is_none() && selected_visible > 0).then(|| pr_bulk_bar(s, k, &selected_rows));
    let bulk_offset = if bulk_bar.is_some() {
        let measured = rune::memo::layout("pr-bulk-bar")
            .map(|rect| rect[3])
            .filter(|height| height.is_finite() && *height > 0.0)
            .unwrap_or(PR_BULK_BAR_FALLBACK_H);
        header_h + measured
    } else {
        header_h
    };
    // The header select-all is outside the roving list focus group, so initial focus and Up/Down
    // still land on the first PR row while the checkbox remains a normal Tab stop.
    let mut rows = focus_list(col().w_full().min_w(0.0), "Pull requests").key("pr-inbox-list");
    let group_key = |pr: &PullRequest| match s.pr_group {
        PrGroup::Project => format!("{}|{}", pr.org_url, pr.project),
        PrGroup::Repository => format!("{}|{}|{}", pr.org_url, pr.project, pr.repo),
        PrGroup::None => String::new(),
    };
    let mut current_group: Option<String> = None;
    for pr in &prs {
        let key = group_key(pr);
        if s.pr_group != PrGroup::None && current_group.as_deref() != Some(key.as_str()) {
            rows = rows.child(pr_group_header(
                k,
                s.density,
                pr,
                s.pr_group,
                &key,
                compact,
                bulk_offset,
            ));
            current_group = Some(key);
        }
        rows = rows.child(pr_row(
            s,
            k,
            pr,
            selected.is_some_and(|sel| sel.key() == pr.key()),
            compact,
        ));
    }
    if selected.is_none() && s.pr_view == PrView::Merged {
        rows = rows.child(pr_inbox_history_footer(s, k));
    }
    if selected.is_none() && s.pr_view == PrView::Open {
        rows = rows.child(pr_inbox_open_footer(s, k));
    }
    if selected.is_none() && s.pr_view == PrView::Abandoned {
        rows = rows.child(pr_inbox_abandoned_footer(s, k));
    }
    let mut list_card = card(k).key("pr-inbox-list-card").w_full().child(header);
    if let Some(bulk_bar) = bulk_bar {
        list_card = list_card.child(bulk_bar);
    }
    let list = list_card.child(rows);
    let list = highlight_filter_matches(list, k, &[s.search.text.as_str()], "filter-hit-pr-inbox");

    // An opened PR owns the full page at every width. That keeps the shared header the same
    // width (and therefore the same height) on every tab, and gives Overview, Commits, Updates
    // and Comments the same room Azure DevOps gives them.
    if let Some(pr) = selected {
        let detail = if compact {
            detail(s, k, pr, layers)
        } else {
            detail_wide(s, k, pr, layers)
        };
        page.child(detail)
    } else {
        page.child(list).child(
            row()
                .key("pr-keyboard-hint")
                .w_full()
                .gap(14.0)
                .center_y()
                .child(icon(&icons::KEYBOARD, 12.0).color(k.c.text_faint))
                .child(text("J/K move").font(k.ty.small).color(k.c.text_faint))
                .child(text("Enter open").font(k.ty.small).color(k.c.text_faint))
                .child(text("A approve").font(k.ty.small).color(k.c.text_faint)),
        )
    }
}

/// A 22pt hit target around the inbox's 17pt checkbox. Supports checked, mixed (header
/// select-all with a partial selection) and unchecked states with checkbox accessibility,
/// keyboard activation and a visible focus ring.
fn pr_select_checkbox(
    k: &Kit,
    checked: bool,
    mixed: bool,
    key: impl Into<String>,
    label: impl Into<String>,
    help: impl Into<String>,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    let key = key.into();
    let box_el = if mixed {
        el().size(17.0, 17.0)
            .radius(5.0)
            .center()
            .border(1.0, k.c.border_active)
            .fill(k.c.bg_accent)
            .child(el().w(9.0).h(2.0).radius(1.0).fill(k.c.text_contrast))
    } else {
        checkbox(k, checked)
    };
    let action: Rc<dyn Fn(&mut State)> = Rc::new(on_press);
    let press_action = action.clone();
    let mut target = k
        .interactive(
            row()
                .size(22.0, 22.0)
                .center()
                .radius(5.0)
                .hover(k.c.hover)
                .child(box_el),
        )
        .key(key)
        .role("checkbox")
        .label(label)
        .help(help)
        .focusable(true)
        .focus_fill(k.c.hover)
        .focus_ring(2.0, -1.0, k.c.border_focus)
        .on_press(move |s: &mut State| press_action(s));
    target = if mixed {
        target.checked_mixed()
    } else {
        target.checked(checked)
    };
    target.on_key(
        move |s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(t) if t == " ") {
                action(s);
                true
            } else {
                false
            }
        },
    )
}

/// The contextual bulk action bar above the inbox list. It appears only while at least one
/// visible row is selected, shows the accurate selected count, and offers only safe app-local or
/// explicit browser actions: Clear, Mark read/unread, Copy links and Open in browser. No remote
/// write is started without its own confirmation flow.
fn pr_bulk_bar(s: &State, k: &Kit, selected: &[&PullRequest]) -> El {
    let count = selected.len();
    let models = s.selected_pr_models();
    let (any_unread, any_seen) = s.pr_selection_readiness(&models);
    let link_count = selected
        .iter()
        .filter(|pr| !pr.web_url.trim().is_empty())
        .count();
    let busy = s.pr_bulk_copy_busy;
    let actions_disabled = busy;

    let clear = {
        let mut action = k.interactive(
            row()
                .h(24.0)
                .px(6.0)
                .center()
                .radius(k.radius.sm)
                .hover(k.c.hover)
                .child(text("Clear").font(k.ty.small_medium).color(k.c.text_muted)),
        );
        action = action
            .key("pr-bulk-clear")
            .role("button")
            .label("Clear bulk selection")
            .help("Clear the selected pull requests")
            .focusable(true)
            .focus_fill(k.c.hover)
            .focus_ring(2.0, -1.0, k.c.border_focus)
            .on_press(|s: &mut State| s.clear_pr_selection())
            .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
                if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(t) if t == " ") {
                    s.clear_pr_selection();
                    true
                } else {
                    false
                }
            });
        action
    };
    let mark_read = Button::new("Mark read")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .icon(&icons::CHECK)
        .help("Mark the selected pull requests read")
        .disabled(actions_disabled || !any_unread)
        .on_press(|s: &mut State| {
            let prs = s.selected_pr_models();
            s.mark_prs_read(&prs);
            s.pr_selection_changed();
        })
        .build(k)
        .key("pr-bulk-mark-read");
    let mark_unread = Button::new("Mark unread")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .icon(&icons::BELL)
        .help("Mark the selected pull requests unread")
        .disabled(actions_disabled || !any_seen)
        .on_press(|s: &mut State| {
            let prs = s.selected_pr_models();
            s.mark_prs_unread(&prs);
            s.pr_selection_changed();
        })
        .build(k)
        .key("pr-bulk-mark-unread");
    let copy_links = Button::new(if busy { "Copying…" } else { "Copy links" })
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .icon(&icons::LINK)
        .help(if link_count == 1 {
            "Copy the selected pull request's Azure DevOps link"
        } else {
            "Copy the selected pull requests' Azure DevOps links"
        })
        .disabled(actions_disabled || link_count == 0)
        .on_press(|s: &mut State, tx: &mut rune::Tx| {
            let prs = s.selected_pr_models();
            s.copy_pr_bulk_links(&prs, tx);
        })
        .build(k)
        .key("pr-bulk-copy-links");
    let open_browser = Button::new("Open in browser")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .icon(&icons::EXTERNAL)
        .help(if link_count == 1 {
            "Open the selected pull request in Azure DevOps in the default browser".to_string()
        } else if link_count > PR_BULK_OPEN_CONFIRM_THRESHOLD {
            format!(
                "Open the {} selected pull requests in Azure DevOps after confirming the count",
                link_count
            )
        } else {
            "Open the selected pull requests in Azure DevOps in the default browser".to_string()
        })
        .disabled(actions_disabled || link_count == 0)
        .on_press(|s: &mut State, tx: &mut rune::Tx| {
            let urls = pr_bulk_browser_urls(s);
            if urls.is_empty() {
                return;
            }
            if urls.len() > PR_BULK_OPEN_CONFIRM_THRESHOLD
                && s.pr_bulk_open_confirm != Some(urls.len())
            {
                s.pr_bulk_error = None;
                s.pr_bulk_open_confirm = Some(urls.len());
                return;
            }
            perform_pr_bulk_open(s, tx);
        })
        .build(k)
        .key("pr-bulk-open-browser");

    let mut header = row().w_full().min_w(0.0).gap(8.0).center_y().flex_wrap();
    if busy {
        header = header.child(
            Spinner::new()
                .size(12.0)
                .build(k)
                .key("pr-bulk-busy")
                .label("Copying selected pull request links"),
        );
    }
    header = header
        .child(
            text(format!("{count} selected"))
                .font(k.ty.small_medium)
                .color(k.c.text_accent)
                .key("pr-bulk-count"),
        )
        .child(clear)
        .child(el().grow(1.0))
        .child(mark_read)
        .child(mark_unread)
        .child(copy_links)
        .child(open_browser);

    let mut bar = col()
        .key("pr-bulk-bar")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .px(10.0)
        .py(7.0)
        .sticky_top(s.density.row_h(PR_TABLE_HEADER_H, 26.0))
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.bg_accent.alpha(0.45))
        // Opaque tint so scrolling rows and group headers never show through the stuck bar.
        .fill(opaque_over(k.c.bg_base, k.c.bg_accent.alpha(0.12)))
        .stuck_shadow(Shadow {
            y: 1.0,
            blur: 8.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if k.dark { 0.28 } else { 0.10 }),
            ..Shadow::default()
        })
        .child(header);
    if let Some(confirm_count) = s.pr_bulk_open_confirm {
        bar = bar.child(
            row()
                .key("pr-bulk-open-confirm")
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .child(icon(&icons::EXTERNAL, 12.0).color(k.c.text_accent))
                .child(
                    text(format!(
                        "Open {confirm_count} pull requests in Azure DevOps? This opens {confirm_count} browser tabs."
                    ))
                    .font(k.ty.small)
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap()
                    .key("pr-bulk-open-confirm-text"),
                )
                .child(
                    Button::new(format!("Open {confirm_count} tabs"))
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .help(format!(
                            "Open all {confirm_count} selected pull requests in the default browser"
                        ))
                        .disabled(busy || link_count == 0)
                        .on_press(|s: &mut State, tx: &mut rune::Tx| perform_pr_bulk_open(s, tx))
                        .build(k)
                        .key("pr-bulk-open-confirm-yes"),
                )
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help("Keep the selected pull requests and open no browser tabs")
                        .on_press(|s: &mut State| s.pr_bulk_open_confirm = None)
                        .build(k)
                        .key("pr-bulk-open-cancel"),
                ),
        );
    }
    if let Some(error) = &s.pr_bulk_error {
        bar = bar.child(
            row()
                .key("pr-bulk-error-row")
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(icon(&icons::WARNING, 12.0).color(k.c.danger.fg))
                .child(
                    text(error.clone())
                        .font(k.ty.small)
                        .color(k.c.danger.fg)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap()
                        .key("pr-bulk-error")
                        .help(error.clone()),
                )
                .child(
                    Button::new("Dismiss")
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help("Dismiss this bulk-action error")
                        .on_press(|s: &mut State| s.pr_bulk_error = None)
                        .build(k)
                        .key("pr-bulk-error-dismiss"),
                ),
        );
    }
    bar
}

fn pr_bulk_browser_urls(s: &State) -> Vec<String> {
    s.selected_pr_models()
        .into_iter()
        .map(|pr| pr.web_url.trim().to_string())
        .filter(|url| !url.is_empty())
        .collect()
}

/// Open the selected PRs in the browser only after the caller has either stayed within the
/// confirmation threshold or confirmed the explicit count shown in the bulk bar.
fn perform_pr_bulk_open(s: &mut State, tx: &mut rune::Tx) {
    let urls = pr_bulk_browser_urls(s);
    if urls.is_empty() {
        s.pr_bulk_open_confirm = None;
        return;
    }
    s.pr_bulk_open_confirm = None;
    s.pr_bulk_error = None;
    for url in &urls {
        open_external(tx, url);
    }
    let message = if urls.len() == 1 {
        "Opened pull request in Azure DevOps".to_string()
    } else {
        format!("Opened {} pull requests in Azure DevOps", urls.len())
    };
    s.toast(message, false);
}

pub(crate) fn activity_tone(kind: PrActivityKind) -> Tone {
    match kind {
        PrActivityKind::New => Tone::Info,
        PrActivityKind::Updated => Tone::Warning,
    }
}

fn pr_group_header(
    k: &Kit,
    density: Density,
    pr: &PullRequest,
    mode: PrGroup,
    group_key: &str,
    compact: bool,
    sticky_top: f32,
) -> El {
    let (title, subtitle, title_key) = match mode {
        PrGroup::Repository => (
            pr.repo.as_str(),
            format!("{} in {}", pr.project, pr.org_name),
            format!("pr-repo-group-{group_key}"),
        ),
        PrGroup::Project | PrGroup::None => (
            pr.project.as_str(),
            pr.org_name.clone(),
            format!("pr-project-{group_key}"),
        ),
    };
    let mut header = row()
        .key(format!("pr-group-{group_key}"))
        .w_full()
        .h(density.row_h(36.0, 30.0))
        .px(density.pad(12.0, 10.0))
        .gap(density.pad(8.0, 6.0))
        .center_y()
        .fill(k.c.layer_01)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .sticky_top(sticky_top)
        .child(icon(&icons::REPO, 13.0).color(k.c.icon_muted))
        .child(
            text(title.to_string())
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .help(subtitle.clone())
                .key(title_key),
        );
    if !compact {
        header = header.child(
            text(subtitle)
                .font(k.ty.small)
                .color(k.c.text_faint)
                .max_w(260.0)
                .truncate(),
        );
    }
    header
}

struct ReviewProgress {
    label: String,
    tone: Tone,
    help: String,
}

fn review_summary_tone(summary: &crate::model::ReviewSummary<'_>) -> Tone {
    if !summary.rejected.is_empty() {
        Tone::Danger
    } else if !summary.required_pending.is_empty() || !summary.reapproval.is_empty() {
        Tone::Warning
    } else if summary.total > 0 && summary.approved == summary.total {
        Tone::Success
    } else {
        Tone::Muted
    }
}

fn review_progress(pr: &PullRequest) -> ReviewProgress {
    let summary = pr.review_summary();
    ReviewProgress {
        label: summary.label(),
        tone: review_summary_tone(&summary),
        help: summary.help(),
    }
}

pub(super) struct Readiness {
    /// The full structured summary, e.g. `Mergeable, 3/3 checks`, `Checks failed, 1/3` or
    /// `Running 2 checks`. The Updated column never repeats the state this already names.
    pub(super) label: String,
    pub(super) tone: Tone,
    pub(super) help: String,
    /// At least one failed evaluation can be requeued. Decided only from cached policies, so the
    /// row action never starts a detail read.
    pub(super) retry: bool,
    /// A blocking evaluation is queued or running; the row shows a running marker.
    pub(super) running: bool,
}

fn readiness(
    label: impl Into<String>,
    tone: Tone,
    help: impl Into<String>,
    retry: bool,
    running: bool,
) -> Readiness {
    Readiness {
        label: label.into(),
        tone,
        help: help.into(),
        retry,
        running,
    }
}

/// Whether a policy is Azure DevOps's reviewer gate. Those evaluations mirror the reviewer rows
/// in the same summary, so they are de-duplicated while reviewer blockers are shown.
fn policy_is_reviewer_gate(policy: &Policy) -> bool {
    let kind = policy.kind.to_ascii_lowercase();
    let name = policy.name.to_ascii_lowercase();
    kind.contains("reviewer") || name.contains("reviewer")
}

fn policy_name_list<'a>(policies: impl Iterator<Item = &'a Policy>, limit: usize) -> String {
    let names: Vec<&str> = policies
        .take(limit)
        .map(|policy| policy.name.as_str())
        .collect();
    let mut text = names.join(", ");
    if text.is_empty() {
        text = "unnamed policy".into();
    }
    text
}

/// The policy list a row may read: the open detail when it belongs to this row, otherwise the
/// checks cache the hydrator fills. Rendering only reads; it never fetches.
fn row_policies<'a>(s: &'a State, pr: &PullRequest) -> Option<&'a [Policy]> {
    if let Some(detail) = s.pr_detail.as_ref().filter(|detail| detail.key == pr.key())
        && !detail.policies.is_empty()
    {
        return Some(&detail.policies);
    }
    s.pr_checks
        .get(&pr.key())
        .map(Vec::as_slice)
        .filter(|policies| !policies.is_empty())
}

/// Consolidated merge readiness from cached PR fields plus any policy list already loaded for
/// this row. It never fetches: an uncached policy list simply falls back to the PR merge status,
/// and counts are only printed when the cached evaluations actually support them.
pub(super) fn pr_readiness(s: &State, pr: &PullRequest) -> Readiness {
    let policies = row_policies(s, pr);
    let retry = policies.is_some_and(|policies| policies.iter().any(Policy::can_rerun));
    if pr.is_merged() {
        return readiness(
            "Merged",
            Tone::Muted,
            "This pull request is merged.",
            false,
            false,
        );
    }
    if !pr.is_active() {
        return readiness(
            "Closed",
            Tone::Muted,
            "This pull request is not active.",
            false,
            false,
        );
    }
    if pr.draft {
        return readiness(
            "Draft",
            Tone::Info,
            "Draft: publish it before it can merge.",
            retry,
            false,
        );
    }
    if pr.has_conflicts() {
        return readiness(
            "Conflicts",
            Tone::Warning,
            "Resolve the merge conflicts before completing this pull request.",
            retry,
            false,
        );
    }

    if let Some(policies) = policies {
        let total = policies.len();
        let passed = policies.iter().filter(|policy| policy.passed()).count();
        let failed: Vec<&Policy> = policies
            .iter()
            .filter(|policy| policy.blocking && policy.failed())
            .collect();
        let running: Vec<&Policy> = policies
            .iter()
            .filter(|policy| policy.blocking && policy.running())
            .collect();
        let blocking: Vec<&Policy> = policies.iter().filter(|policy| policy.blocking).collect();
        if !failed.is_empty() {
            return readiness(
                format!("Checks failed, {}/{total}", failed.len()),
                Tone::Danger,
                format!(
                    "{} of {total} checks failed: {}. {passed} of {total} passed.",
                    failed.len(),
                    policy_name_list(failed.iter().copied(), 3)
                ),
                retry,
                false,
            );
        }
        if !running.is_empty() {
            let count = running.len();
            return readiness(
                format!(
                    "Running {count} {}",
                    if count == 1 { "check" } else { "checks" }
                ),
                Tone::Warning,
                format!(
                    "Waiting on {count} {}: {}. {passed} of {total} checks passed.",
                    if count == 1 { "check" } else { "checks" },
                    policy_name_list(running.iter().copied(), 3)
                ),
                retry,
                true,
            );
        }
        if blocking.iter().all(|policy| policy.passed()) {
            if pr.is_mergeable() {
                return readiness(
                    format!("Mergeable, {passed}/{total} checks"),
                    Tone::Success,
                    format!(
                        "Mergeable: {passed} of {total} cached checks passed, and no blocking policy is waiting."
                    ),
                    false,
                    false,
                );
            }
            return readiness(
                format!("{passed}/{total} checks passed"),
                Tone::Info,
                format!(
                    "Checks passed, but Azure DevOps still reports \"{}\".",
                    pr.merge_label()
                ),
                false,
                false,
            );
        }
        let pending: Vec<&Policy> = blocking
            .iter()
            .copied()
            .filter(|policy| !policy.passed())
            .collect();
        return readiness(
            "Policies pending",
            Tone::Warning,
            format!(
                "Waiting on {} {}: {}. {passed} of {total} checks passed.",
                pending.len(),
                if pending.len() == 1 {
                    "policy"
                } else {
                    "policies"
                },
                policy_name_list(pending.iter().copied(), 3)
            ),
            retry,
            false,
        );
    }

    match pr.merge_label() {
        "Mergeable" => readiness(
            "Mergeable",
            Tone::Success,
            "Azure DevOps reports this pull request is ready to merge.",
            false,
            false,
        ),
        "Conflicts" => readiness(
            "Conflicts",
            Tone::Warning,
            "Resolve the merge conflicts before completing this pull request.",
            retry,
            false,
        ),
        "Blocked by policy" => readiness(
            "Blocked by policy",
            Tone::Danger,
            "Azure DevOps reports blocking policies for this pull request. Checks have not been hydrated yet.",
            retry,
            false,
        ),
        "Merge blocked" => readiness(
            "Merge blocked",
            Tone::Danger,
            "Azure DevOps reports the merge is blocked.",
            false,
            false,
        ),
        "Merge status pending" => readiness(
            "Merge status pending",
            Tone::Warning,
            "Azure DevOps has not finished evaluating merge readiness.",
            false,
            false,
        ),
        _ => readiness(
            "Unknown",
            Tone::Muted,
            format!("Azure DevOps reports \"{}\".", pr.merge_label()),
            false,
            false,
        ),
    }
}

fn reviewer_chip(k: &Kit, pr: &PullRequest, reviewer: &Reviewer, index: usize, size: f32) -> El {
    let reapprove = reviewer.requires_reapproval();
    let tone = if reapprove {
        Tone::Warning
    } else if reviewer.approved() {
        Tone::Success
    } else if reviewer.rejected() {
        Tone::Danger
    } else if reviewer.vote == -5 || reviewer.required {
        Tone::Warning
    } else {
        Tone::Muted
    };
    let (marker, state) = if reapprove {
        (&icons::REFRESH, "reapprove")
    } else if reviewer.approved() {
        (&icons::CHECK, "approved")
    } else if reviewer.rejected() {
        (&icons::CLOSE, "rejected")
    } else if reviewer.required {
        (&icons::WARNING, "required, pending")
    } else if reviewer.vote == -5 {
        (&icons::CLOCK, "waiting for author")
    } else {
        (&icons::CLOCK, "pending")
    };
    let help = format!(
        "{}: {}{}{}",
        reviewer.name,
        reviewer.state_label(),
        if reapprove {
            " (approved, reapproval required)"
        } else {
            ""
        },
        if reviewer.required {
            ". Required reviewer"
        } else {
            ""
        }
    );
    row()
        .gap(1.0)
        .center_y()
        .key(format!("pr-reviewer-{}-{index}", pr.id))
        .label(help.clone())
        .help(help)
        .child(avatar(
            k,
            crate::model::initials(&reviewer.name),
            size,
            tone,
        ))
        .child(
            icon(marker, (size * 0.44).max(7.0))
                .color(tone_fg(k, tone))
                .key(format!("pr-reviewer-state-{}-{index}", pr.id))
                .label(state),
        )
}

fn review_avatars<'a>(
    k: &Kit,
    pr: &PullRequest,
    reviewers: impl Iterator<Item = &'a Reviewer>,
    size: f32,
) -> El {
    let mut chips = row().gap(5.0).center_y();
    for (index, reviewer) in reviewers.enumerate() {
        chips = chips.child(reviewer_chip(k, pr, reviewer, index, size));
    }
    chips
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RowActions {
    pub(crate) approve: bool,
    pub(crate) publish: bool,
    pub(crate) reject: bool,
    pub(crate) complete: bool,
    pub(crate) auto_complete: bool,
    pub(crate) cancel_auto_complete: bool,
    /// At least one cached policy is a failed evaluation that can be requeued. Decided only
    /// from `State::pr_checks`; no detail read is started from render.
    pub(crate) rerun_checks: bool,
    pub(crate) reactivate: bool,
    /// Copying the Azure DevOps link always applies, including to merged and abandoned rows.
    /// The button disables itself when the cached row has no web URL.
    pub(crate) copy_link: bool,
}

impl RowActions {
    fn any(self) -> bool {
        self.copy_link
            || self.approve
            || self.publish
            || self.reject
            || self.complete
            || self.auto_complete
            || self.cancel_auto_complete
            || self.rerun_checks
            || self.reactivate
    }
}

/// The `⋯` overflow exists for rows the user can still act on: active rows always keep the
/// app-local copy/follow actions plus any management action, and abandoned rows keep Reactivate.
/// Completed rows have no overflow, only the always-visible copy link. Decided without fetching.
pub(crate) fn row_menu_available(pr: &PullRequest) -> bool {
    pr.is_active() || pr.is_abandoned()
}

/// The same state-driven rules as the PR detail header: drafts only publish, conflicts never
/// complete or auto-complete, and a vote that is already cast hides its duplicate action.
pub(crate) fn row_actions(s: &State, pr: &PullRequest) -> RowActions {
    if pr.is_abandoned() {
        return RowActions {
            reactivate: true,
            copy_link: true,
            ..RowActions::default()
        };
    }
    if !pr.is_active() {
        return RowActions {
            copy_link: true,
            ..RowActions::default()
        };
    }
    let rerun_checks = s
        .pr_checks
        .get(&pr.key())
        .is_some_and(|policies| policies.iter().any(Policy::can_rerun));
    if pr.draft {
        return RowActions {
            publish: true,
            rerun_checks,
            copy_link: true,
            ..RowActions::default()
        };
    }
    let vote = s.current_user_vote(pr);
    let reapprove = s.current_user_reapprove(pr);
    let mut actions = RowActions {
        approve: !matches!(vote, Some(10 | 5)) || reapprove,
        reject: vote != Some(-10),
        rerun_checks,
        copy_link: true,
        ..RowActions::default()
    };
    if pr.auto_complete.is_some() {
        actions.cancel_auto_complete = true;
    } else if completion_available(s, pr) {
        actions.complete = true;
    } else if auto_complete_can_be_set(pr) {
        actions.auto_complete = true;
    }
    actions
}

fn pr_row(s: &State, k: &Kit, pr: &PullRequest, selected: bool, compact: bool) -> El {
    let history_only = s.pr_is_history_only(pr);
    let activity = (!history_only).then(|| s.pr_activity_kind(pr)).flatten();
    let readiness = pr_readiness(s, pr);
    let review = review_progress(pr);
    let actions = row_actions(s, pr);
    let cursor = s.pr_cursor_matches(pr);

    let mut title_row = row()
        .key(format!("pr-row-title-row-{}", pr.id))
        .w_full()
        .gap(5.0)
        .center_y()
        .child(
            text(format!("#{}", pr.id))
                .font(k.ty.ui_medium)
                .color(k.c.text_accent)
                .key(format!("pr-row-number-{}", pr.id)),
        );
    if let Some(kind) = activity {
        let label = if kind == PrActivityKind::New && pr.is_merged() {
            "Unread"
        } else {
            kind.label()
        };
        title_row = title_row.child(badge(k, label, activity_tone(kind)).key(kind.badge_key(pr)));
    }
    if history_only {
        title_row = title_row.child(
            text("Older")
                .font(k.ty.small_medium)
                .color(k.c.text_faint)
                .key(format!("pr-history-badge-{}", pr.id))
                .help("Loaded from older pull requests"),
        );
    }
    if s.is_pr_followed(pr) {
        title_row = title_row.child(
            icon_el(&icons::BELL, 12.0, k.c.icon_accent)
                .key(format!("pr-followed-marker-{}", pr.id))
                .help("You follow this pull request"),
        );
    }
    title_row = title_row.child({
        let title = text(pr.title.clone())
            .font(k.ty.ui_medium)
            .color(k.c.text_base)
            .grow(1.0)
            .min_w(0.0)
            .key(format!("pr-row-title-{}", pr.id))
            .help_when_truncated(pr.title.clone());
        if compact {
            title.max_lines(2)
        } else {
            title.truncate()
        }
    });

    let mut info = col().grow(1.0).min_w(0.0).gap(2.0).child(title_row);

    if compact {
        let time = relative_time(pr.activity_time());
        let mut meta = row()
            .key(format!("pr-row-meta-{}", pr.id))
            .w_full()
            .min_w(0.0)
            .gap(5.0)
            .center_y()
            .child(
                text(pr.repo.clone())
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .help(format!("{} in {}. Updated {}.", pr.project, pr.repo, time))
                    .key(format!("pr-row-meta-text-{}", pr.id)),
            )
            .child(
                text(time)
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .key(format!("pr-row-meta-time-{}", pr.id)),
            )
            .child(
                text(review.label.clone())
                    .font(k.ty.small_medium)
                    .color(tone_fg(k, review.tone))
                    .key(format!("pr-row-review-{}", pr.id))
                    .label(review.help.clone())
                    .help(review.help.clone()),
            )
            .child(
                text(readiness.label.clone())
                    .font(k.ty.small)
                    .color(tone_fg(k, readiness.tone))
                    .key(format!("pr-row-readiness-{}", pr.id))
                    .label(readiness.help.clone())
                    .help(readiness.help.clone()),
            );
        if readiness.running {
            meta = meta.child(
                Spinner::new()
                    .size(10.0)
                    .build(k)
                    .key(format!("pr-row-running-{}", pr.id))
                    .label("Checks running"),
            );
        }
        if !pr.reviewers.is_empty() {
            meta = meta.child(review_avatars(k, pr, pr.reviewers.iter().take(2), 16.0));
        }
        info = info.child(meta);
    } else {
        info = info
            .child(
                text(format!("{} by {}", pr.repo, pr.author))
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .truncate()
                    .key(format!("pr-row-meta-text-{}", pr.id))
                    .help(format!("{} by {}", pr.repo, pr.author)),
            )
            .child(
                row()
                    .key(format!("pr-row-branches-{}", pr.id))
                    .gap(5.0)
                    .center_y()
                    .child(icon(&icons::BRANCH, 11.0).color(k.c.icon_faint))
                    .child(
                        text(format!("{} → {}", pr.source, pr.target))
                            .font(k.ty.mono)
                            .color(k.c.text_faint)
                            .help_when_truncated(format!("{} → {}", pr.source, pr.target))
                            .truncate(),
                    ),
            );
        if let Some(jira) = jira_pr_details(s, k, pr) {
            info = info.child(jira);
        }
    }

    let state_marker = if compact {
        el().size(8.0, 8.0)
            .radius(4.0)
            .fill(tone_fg(k, readiness.tone))
            .key(format!("pr-row-state-{}", pr.id))
            .label(readiness.label.clone())
            .help(readiness.help.clone())
    } else {
        icon_tile(
            24.0,
            &icons::PULL_REQUEST,
            12.0,
            tone_fg(k, pr_tone(pr)),
            tone_fg(k, pr_tone(pr)).alpha(0.12),
        )
        .key(format!("pr-row-state-{}", pr.id))
        .help(readiness.help.clone())
    };

    let mut reviews = col()
        .key(format!("pr-row-review-cell-{}", pr.id))
        .w(PR_REVIEW_COLUMN_W)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(review.label.clone())
                .font(k.ty.small_medium)
                .color(tone_fg(k, review.tone))
                .truncate()
                .key(format!("pr-row-review-{}", pr.id))
                .label(review.help.clone())
                .help(review.help.clone()),
        );
    if pr.reviewers.is_empty() {
        reviews = reviews.child(text("—").font(k.ty.small).color(k.c.text_faint));
    } else {
        reviews = reviews.child(review_avatars(k, pr, pr.reviewers.iter().take(3), 18.0));
    }

    let mut readiness_cell = row()
        .key(format!("pr-row-readiness-cell-{}", pr.id))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .center_y()
        .child(
            text(readiness.label.clone())
                .font(k.ty.small_medium)
                .color(tone_fg(k, readiness.tone))
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .key(format!("pr-row-readiness-{}", pr.id))
                .label(readiness.help.clone())
                .help(readiness.help.clone()),
        );
    if readiness.running {
        readiness_cell = readiness_cell.child(
            Spinner::new()
                .size(10.0)
                .build(k)
                .key(format!("pr-row-running-{}", pr.id))
                .label("Checks running"),
        );
    }
    if readiness.retry {
        // The failed/running status and its retry stay together in the status column on wide
        // rows; compact rows place the same control in the icon action strip below.
        readiness_cell = readiness_cell.child(row_rerun_action(s, k, pr));
    }

    let busy = s.vote_busy(pr) || s.merge_busy(pr);
    let icon_only = pr_row_actions_icon_only(k, compact);
    let approve_icon_only = pr_row_approve_icon_only(k, compact);
    let primary = if actions.publish {
        let key = format!("pr-row-publish-{id}", id = pr.id);
        let target = pr.clone();
        let button = if icon_only {
            IconButton::new(&icons::CHECK)
                .variant(IconButtonVariant::Submit)
                .control_size(ControlSize::Small)
                .help("Publish this draft as ready for review")
                .disabled(busy)
                .on_press(move |s: &mut State| {
                    s.open_pr_action(&target, PrActionKind::SetDraft { draft: false })
                })
                .build(k)
                .focusable(false)
                .preserve_focus_on_press(true)
                .no_focus_ring()
                .key(key)
        } else {
            Button::new("Publish")
                .variant(ButtonVariant::Submit)
                .icon(&icons::CHECK)
                .control_size(ControlSize::Small)
                .help("Publish this draft as ready for review")
                .disabled(busy)
                .on_press(move |s: &mut State| {
                    s.open_pr_action(&target, PrActionKind::SetDraft { draft: false })
                })
                .build(k)
                .focusable(false)
                .preserve_focus_on_press(true)
                .no_focus_ring()
                .key(key)
        };
        Some(absorb_if_disabled(button, busy))
    } else if actions.approve {
        let key = format!("pr-row-approve-{}", pr.id);
        let reapprove = s.current_user_reapprove(pr);
        let approve_help = if reapprove {
            "Reapprove the latest changes in Azure DevOps"
        } else {
            "Approve this pull request"
        };
        if s.vote_busy(pr) {
            Some(
                k.interactive(
                    el().size(24.0, 24.0)
                        .center()
                        .radius(k.radius.sm)
                        .child(Spinner::new().size(12.0).build(k)),
                )
                .preserve_focus_on_press(true)
                .focusable(false)
                .no_focus_ring()
                .key(key)
                .help(if reapprove {
                    "Reapproving pull request…"
                } else {
                    "Approving pull request…"
                })
                .on_press(|_: &mut State| {}),
            )
        } else if approve_icon_only {
            let pr_for_vote = pr.clone();
            Some(
                IconButton::new(&icons::CHECK)
                    .variant(IconButtonVariant::Submit)
                    .control_size(ControlSize::Small)
                    .help(approve_help)
                    .on_press(move |s: &mut State| s.vote_pr(&pr_for_vote, 10))
                    .build(k)
                    .focusable(false)
                    .preserve_focus_on_press(true)
                    .no_focus_ring()
                    .key(key),
            )
        } else {
            let pr_for_vote = pr.clone();
            Some(
                Button::new(if reapprove { "Reapprove" } else { "Approve" })
                    .variant(ButtonVariant::Outline)
                    .icon(&icons::CHECK)
                    .control_size(ControlSize::Small)
                    .help(approve_help)
                    .on_press(move |s: &mut State| s.vote_pr(&pr_for_vote, 10))
                    .build(k)
                    .focusable(false)
                    .preserve_focus_on_press(true)
                    .no_focus_ring()
                    .key(key),
            )
        }
    } else {
        None
    };
    let auto = if actions.auto_complete {
        let key = format!("pr-row-auto-complete-{}", pr.id);
        let target = pr.clone();
        let button = IconButton::new(&icons::CLOCK)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .help("Set auto-complete so Azure DevOps completes it when its policies pass")
            .disabled(busy)
            .on_press(move |s: &mut State| s.open_pr_auto_complete(&target))
            .build(k)
            .focusable(false)
            .preserve_focus_on_press(true)
            .no_focus_ring()
            .key(key);
        Some(absorb_if_disabled(button, busy))
    } else if actions.cancel_auto_complete {
        let key = format!("pr-row-cancel-auto-complete-{}", pr.id);
        let target = pr.clone();
        let cancelling = s.cancel_auto_complete_busy(pr);
        let disabled = busy || cancelling;
        let button = IconButton::new(&icons::CLOSE)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .help(if cancelling {
                "Cancelling Azure DevOps auto-complete…"
            } else {
                "Cancel the pending Azure DevOps auto-complete"
            })
            .disabled(disabled)
            .on_press(move |s: &mut State| s.cancel_auto_complete(&target))
            .build(k)
            .focusable(false)
            .preserve_focus_on_press(true)
            .no_focus_ring()
            .key(key);
        Some(absorb_if_disabled(button, disabled))
    } else {
        None
    };
    let compact_retry = (compact && readiness.retry).then(|| row_rerun_action(s, k, pr));
    let copy = actions.copy_link.then(|| row_copy_link_action(s, k, pr));
    let more = row_menu_available(pr).then(|| {
        let pr_for_menu = pr.clone();
        let first_key = row_menu_focus_key(s, pr);
        IconButton::new(&icons::MORE)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .expanded(s.pr_row_menu.as_ref().is_some_and(|menu| menu.id == pr.id))
            .label("More pull request actions")
            .help("Reject, complete, reactivate, copy or follow this pull request")
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                s.open_pr_row_menu(&pr_for_menu);
                tx.focus_when_shown(&first_key, true);
            })
            .build(k)
            .focusable(false)
            .preserve_focus_on_press(true)
            .no_focus_ring()
            .key(format!("pr-row-more-{}", pr.id))
    });

    // Fixed slots keep the action strip aligned on every row: the primary button starts at the
    // same x, the auto-complete toggle, copy and overflow never move, and a missing action leaves
    // its slot empty instead of shifting the rest of the row. Compact rows keep a labelled
    // Approve, so they always reserve the wider primary slot at the current text scale.
    let primary_w = if compact {
        PR_ROW_PRIMARY_SLOT_W * k.text_scale()
    } else if icon_only {
        PR_ROW_ACTION_SLOT_W
    } else {
        PR_ROW_PRIMARY_SLOT_W
    };
    let mut row_actions = row()
        .w(pr_row_actions_w(k, compact))
        .h(24.0)
        .gap(4.0)
        .center_y()
        .justify_start()
        .key(format!("pr-row-actions-{}", pr.id))
        .child(action_slot(primary_w, primary))
        .child(action_slot(PR_ROW_ACTION_SLOT_W, auto));
    if compact {
        row_actions = row_actions.child(action_slot(PR_ROW_ACTION_SLOT_W, compact_retry));
    }
    row_actions = row_actions
        .child(action_slot(PR_ROW_ACTION_SLOT_W, copy))
        .child(action_slot(PR_ROW_ACTION_SLOT_W, more));

    let bulk_selected = s.pr_row_selected(pr);
    let select_pr = pr.clone();
    let select_focus_pr = pr.clone();
    let select = pr_select_checkbox(
        k,
        bulk_selected,
        false,
        pr_row_select_key(pr),
        if bulk_selected {
            format!("Deselect pull request #{}", pr.id)
        } else {
            format!("Select pull request #{}", pr.id)
        },
        format!("#{} {}", pr.id, pr.title),
        move |s: &mut State| {
            s.set_pr_cursor(select_pr.key());
            s.toggle_pr_selected(&select_pr);
        },
    )
    .on_focus_change(move |s: &mut State, focused: bool, _: &mut rune::Tx| {
        if focused && s.screen == Screen::PullRequests && s.selected_pr.is_none() {
            s.set_pr_cursor(select_focus_pr.key());
        }
    });
    let mut row = row()
        .w_full()
        .min_h(s.density.interactive_row(
            if compact { 72.0 } else { 64.0 },
            if compact { 58.0 } else { 52.0 },
        ))
        .py(s.density.pad(8.0, 5.0))
        .px(s.density.pad(12.0, 10.0))
        .gap(s.density.pad(8.0, 6.0))
        .center_y()
        .hover_group()
        .hover_fill(k.c.layer_02)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .fill(if selected || cursor || bulk_selected {
            selection_fill(k)
        } else {
            Color::TRANSPARENT
        })
        .child(row().w(PR_SELECT_COLUMN_W).center().child(select))
        .child(state_marker)
        .child(info);
    if !compact {
        row = row.child(reviews).child(
            col()
                .w(PR_READINESS_COLUMN_W)
                .min_w(0.0)
                .child(readiness_cell),
        );
    }
    if actions.any() {
        row = row.child(row_actions);
    } else {
        row = row.child(el().w(pr_row_actions_w(k, compact)));
    }
    if !compact {
        // The status column already names Merged/Closed/Draft; repeating that badge here was
        // the only reason this column carried state at all. Keep the relative time only.
        row = row.child(
            col()
                .key(format!("pr-row-updated-{}", pr.id))
                .w(PR_UPDATED_COLUMN_W)
                .items_end()
                .child(
                    text(relative_time(pr.activity_time()))
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        );
    }
    row = row.child(icon(&icons::CHEVRON_RIGHT, 13.0).color(k.c.text_faint));

    let key = pr_row_key(pr);
    let pr_for_press = pr.clone();
    let pr_for_focus = pr.clone();
    k.interactive(row)
        .on_press(move |s: &mut State| s.activate_pr(&pr_for_press))
        .key(key)
        .label(format!("#{} {}", pr.id, pr.title))
        .focusable(true)
        .focus_selected(cursor || selected)
        .on_focus_change(move |s: &mut State, focused: bool, _: &mut rune::Tx| {
            if focused && s.screen == Screen::PullRequests && s.selected_pr.is_none() {
                s.set_pr_cursor(pr_for_focus.key());
            }
        })
        .focus_ring(2.0, -2.0, k.c.border_focus)
}

pub(crate) fn detail(s: &State, k: &Kit, pr: &PullRequest, layers: &mut Vec<El>) -> El {
    detail_layout(s, k, pr, false, None, layers)
}

/// Wide repository review layout: main PR content on the left, consolidated Jira evidence on
/// the right. Falls back to the single-column layout when there is no Jira context.
pub(crate) fn detail_wide(s: &State, k: &Kit, pr: &PullRequest, layers: &mut Vec<El>) -> El {
    detail_layout(s, k, pr, true, None, layers)
}

/// Repository-scoped detail with the measured or first-frame estimated width of the pane it
/// occupies, so the Overview comments header can respond before layout settles.
pub(crate) fn detail_in_pane(
    s: &State,
    k: &Kit,
    pr: &PullRequest,
    wide: bool,
    pane_width_hint: Option<f32>,
    layers: &mut Vec<El>,
) -> El {
    detail_layout(s, k, pr, wide, pane_width_hint, layers)
}

/// Full-content PR shell for the Diff tab. The shared header and tab strip stay above the
/// workspace, so review actions and PR identity do not disappear while reviewing code.
/// Full-content PR shell for the Conflicts tab, mirroring the Diff workspace frame.
pub(crate) fn conflicts_shell(s: &State, k: &Kit, compact: bool) -> El {
    let Some(pr) = s
        .selected_pr_ref()
        .or_else(|| s.pr_conflicts.as_ref().map(|state| &state.pr))
    else {
        return el();
    };
    col()
        .key("pr-shell-conflicts")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(8.0)
        .child(pr_shell_header(s, k, pr, compact))
        .child(pr_tabs(s, k, pr))
        .child(super::conflicts::page(s, k, compact))
}

pub(crate) fn diff_shell(s: &State, k: &Kit, compact: bool, layers: &mut Vec<El>) -> El {
    let Some(view) = &s.diff_view else {
        return el();
    };
    let pr = &view.pr;
    col()
        .key("pr-shell-diff")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(8.0)
        .child(pr_shell_header(s, k, pr, compact))
        .child(pr_tabs(s, k, pr))
        .child(super::diff::page(s, k, compact, layers))
}

/// The one shared pull-request header. Every tab renders the same four rows so switching tabs
/// never changes its height: identity and utilities, title, metadata, then status and review
/// actions. Navigation, collapse, viewed progress and the folder shortcut are intentionally not
/// repeated here.
fn pr_shell_header(s: &State, k: &Kit, pr: &PullRequest, compact: bool) -> El {
    let busy = s.vote_busy(pr);
    // The diff workspace already owns text selection for source and code. A second selection
    // group there would make Cmd+A without a prior click ambiguous, so keep the shared header's
    // labels plain on the Diff tab and copyable everywhere else.
    let copyable = s.pr_tab != PrTab::Diff;
    let copy_text = |el: El| if copyable { selectable_text(k, el) } else { el };
    let mut card = padded_card(k)
        .w_full()
        .gap(5.0)
        .key("pr-shell-header")
        .sticky_top(0.0)
        // Opaque fill plus an elevation/hairline only while the header is actually stuck: the
        // page pads content by 24pt, and a stuck header pins flush to the scroll viewport below
        // the topbar so nothing scrolling beneath it shows through.
        .stuck_shadow(Shadow {
            y: 0.5,
            blur: 0.0,
            spread: 0.0,
            color: k.c.border_base,
            ..Shadow::default()
        })
        .stuck_shadow(Shadow {
            y: 2.0,
            blur: 10.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if k.dark { 0.30 } else { 0.12 }),
            ..Shadow::default()
        });
    if copyable {
        card = card.selection_group(true);
    }

    let mut identity = row()
        .key("pr-shell-identity")
        .w_full()
        .gap(10.0)
        .center_y()
        .min_h(24.0)
        .flex_wrap();
    identity = identity.child(status_text(
        k,
        detail_state_label(pr),
        detail_state_tone(pr),
        copyable,
    ));
    if let Some(merge) = merge_status(k, pr, copyable) {
        identity = identity.child(merge);
    }
    if s.is_pr_followed(pr) {
        identity = identity.child(
            icon_el(&icons::BELL, 12.0, k.c.icon_accent)
                .key("pr-followed-marker-detail")
                .help("You follow this pull request"),
        );
    }
    let action_menu = Button::new("Actions")
        .variant(ButtonVariant::GhostMuted)
        .icon(&icons::MORE)
        .control_size(ControlSize::Small)
        .expanded(s.pr_action_menu.is_some())
        .help(
            "Vote suggestions, auto-complete, force complete, edit, reviewers, draft, reactivate or abandon",
        )
        .disabled(busy)
        .on_press({
            let pr = pr.clone();
            move |s: &mut State| s.open_pr_action_menu(&pr)
        })
        .build(k)
        .key("pr-action-menu");
    identity = identity
        .child(el().grow(1.0))
        .child(review_details_action(k, pr))
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(copy_link_action(s, k, pr, true))
                .child(open_ado_action(k, pr, true)),
        )
        .child(el().w(1.0).h(16.0).fill(k.c.border_muted))
        .child(action_menu);

    let title = row()
        .key("pr-shell-title-row")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(copy_text(
            text(format!("#{}", pr.id))
                .font(k.ty.ui_medium)
                .color(k.c.text_accent)
                .key("pr-shell-number"),
        ))
        .child(copy_text(
            text(pr.title.clone())
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .key("pr-shell-title")
                .help(pr.title.clone()),
        ));

    let target_label = format!("into {}", pr.target);
    let mut meta = row()
        .key("pr-shell-meta")
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .center_y()
        .flex_wrap()
        .min_h(20.0);
    meta = meta
        .child(avatar(
            k,
            crate::model::initials(&pr.author),
            18.0,
            Tone::Accent,
        ))
        .child(copy_text(
            text(pr.author.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .max_w(if compact { 110.0 } else { 220.0 })
                .truncate()
                .key("pr-shell-author"),
        ))
        .child(
            row()
                .key("pr-shell-branch-pair")
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(copy_text(
                    text(pr.source.clone())
                        .font(k.ty.mono)
                        .color(k.c.text_muted)
                        .max_w(if compact { 150.0 } else { 320.0 })
                        .min_w(0.0)
                        .truncate()
                        .help(format!("Source branch {}", pr.source))
                        .key("pr-shell-branches"),
                ))
                .child(
                    row()
                        .h(20.0)
                        .px(6.0)
                        .center_y()
                        .radius(k.radius.sm)
                        .fill(k.c.layer_02)
                        .child(copy_text(
                            text(target_label.clone())
                                .font(k.ty.mono)
                                .color(k.c.text_muted)
                                .max_w(if compact { 110.0 } else { 220.0 })
                                .min_w(0.0)
                                .truncate()
                                .key("pr-shell-target-branch")
                                .help(format!("Target branch {}", pr.target)),
                        )),
                ),
        )
        .child(copy_branch_action(k, pr))
        .child(el().grow(1.0))
        .child(copy_text(
            text(format!("updated {}", relative_time(&pr.updated)))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key("pr-shell-updated")
                .help(pr.updated.clone()),
        ));

    let mut status = row()
        .key("pr-status-actions")
        .w_full()
        .gap(10.0)
        .center_y()
        .min_h(28.0)
        .flex_wrap();
    status = status
        .child(pr_header_status(s, k, pr, copyable))
        .child(el().grow(1.0))
        .child(pr_header_review_actions(s, k, pr, compact));

    card.child(identity).child(title).child(meta).child(status)
}

/// The status side of the header's final row: checks, reviewed files, auto-complete state and a
/// non-neutral vote. It only reads cached detail and never starts work.
fn pr_header_status(s: &State, k: &Kit, pr: &PullRequest, copyable: bool) -> El {
    let mut summary = row()
        .gap(10.0)
        .center_y()
        .flex_wrap()
        .key("pr-status-summary");
    if let Some(detail) = s.pr_detail.as_ref().filter(|detail| detail.key == pr.key())
        && !detail.policies.is_empty()
    {
        let total = detail.policies.len();
        let passed = detail
            .policies
            .iter()
            .filter(|policy| policy.passed())
            .count();
        let failed = detail
            .policies
            .iter()
            .filter(|policy| policy.failed())
            .count();
        let running = detail
            .policies
            .iter()
            .filter(|policy| policy.running())
            .count();
        let tone = if detail
            .policies
            .iter()
            .any(|policy| policy.blocking && policy.failed())
        {
            Tone::Danger
        } else if detail
            .policies
            .iter()
            .any(|policy| policy.blocking && policy.running())
        {
            Tone::Warning
        } else if detail
            .policies
            .iter()
            .filter(|policy| policy.blocking)
            .all(|policy| policy.passed())
        {
            Tone::Success
        } else {
            Tone::Muted
        };
        let label = if failed > 0 {
            format!("{passed}/{total} checks, {failed} failed")
        } else if running > 0 {
            format!("{passed}/{total} checks, {running} pending")
        } else {
            format!("{passed}/{total} checks")
        };
        summary = summary.child(
            status_text(k, &label, tone, copyable)
                .key("pr-checks-summary")
                .help("Build and policy checks for this pull request"),
        );
    }
    if let Some(stats) = s.diff_stats_for(pr).filter(|stats| stats.files > 0) {
        let viewed = text(format!("{}/{} viewed", stats.viewed, stats.files))
            .font(k.ty.small_medium)
            .color(k.c.text_muted)
            .key("pr-viewed-summary")
            .help(format!(
                "{} of {} pull request files marked viewed",
                stats.viewed, stats.files
            ));
        summary = summary.child(if copyable {
            selectable_text(k, viewed)
        } else {
            viewed
        });
    }
    if pr.auto_complete.is_some() {
        summary = summary.child(auto_complete_state(k, pr, copyable));
    }
    if let Some(vote) = s.current_user_vote(pr).filter(|vote| *vote != 0) {
        let (label, tone) = vote_state_summary(vote, s.current_user_reapprove(pr));
        let vote = status_text(k, label, tone, copyable).key("pr-vote-state");
        summary = summary.child(if s.current_user_reapprove(pr) {
            vote.help("Azure DevOps requires you to reapprove the latest changes")
        } else {
            vote
        });
    }
    summary
}

/// The review and completion actions Azure DevOps offers for the current pull-request state.
/// Merged and abandoned PRs have no actions. Drafts only offer Publish: Azure disables voting
/// and completion until a draft is published. On an active PR the vote buttons track the signed-in
/// user's existing vote, and the completion slot is exactly one of Complete (when merge readiness
/// and blocking policies allow it), Set auto-complete (while it can still be set), or
/// Cancel auto-complete (when auto-complete is active). Merge conflicts block both completion and
/// auto-complete, so that state intentionally shows no completion slot.
fn pr_header_review_actions(s: &State, k: &Kit, pr: &PullRequest, compact: bool) -> El {
    let mut actions = row()
        .key("pr-review-actions")
        .gap(4.0)
        .center_y()
        .flex_wrap()
        .justify_end();
    if compact {
        actions = actions.max_w(420.0);
    }
    if !pr.is_active() {
        return actions;
    }
    if pr.draft {
        return actions.child(publish_review_action(s, k, pr));
    }
    let vote = s.current_user_vote(pr);
    let reapprove = s.current_user_reapprove(pr);
    if !matches!(vote, Some(10 | 5)) || reapprove {
        actions = actions.child(approve_review_action(s, k, pr, reapprove));
    }
    if vote != Some(-10) {
        actions = actions.child(reject_review_action(s, k, pr));
    }
    if pr.auto_complete.is_some() {
        actions.child(cancel_auto_complete_action(s, k, pr))
    } else if completion_available(s, pr) {
        actions.child(complete_review_action(s, k, pr))
    } else if auto_complete_can_be_set(pr) {
        actions.child(set_auto_complete_action(s, k, pr))
    } else {
        actions
    }
}

/// Azure offers Complete only once the merge preview has succeeded and every blocking policy is
/// green. Missing policy detail is not treated as a pass.
fn completion_available(s: &State, pr: &PullRequest) -> bool {
    pr.is_mergeable() && s.pr_can_complete_now(pr)
}

/// A conflicting PR cannot be completed or set to auto-complete until the conflicts are resolved.
/// Drafts are excluded because they only offer Publish; auto-complete is handled separately when
/// it is already set so it can always be cancelled.
fn auto_complete_can_be_set(pr: &PullRequest) -> bool {
    pr.is_active() && !pr.draft && !pr.has_conflicts()
}

fn approve_review_action(s: &State, k: &Kit, pr: &PullRequest, reapprove: bool) -> El {
    let busy = s.vote_busy(pr);
    Button::new(if busy {
        "Voting…"
    } else if reapprove {
        "Reapprove"
    } else {
        "Approve"
    })
    .variant(ButtonVariant::Outline)
    .icon(&icons::CHECK)
    .control_size(ControlSize::Small)
    .help(if reapprove {
        "Reapprove the latest changes in Azure DevOps"
    } else {
        "Approve this pull request in Azure DevOps"
    })
    .disabled(busy)
    .on_press({
        let pr = pr.clone();
        move |s: &mut State| s.vote_pr(&pr, 10)
    })
    .build(k)
    .key("pr-approve")
}

fn publish_review_action(s: &State, k: &Kit, pr: &PullRequest) -> El {
    let busy = s.vote_busy(pr);
    Button::new("Publish")
        .variant(ButtonVariant::Submit)
        .icon(&icons::CHECK)
        .control_size(ControlSize::Small)
        .help("Publish this draft as ready for review")
        .disabled(busy)
        .on_press({
            let pr = pr.clone();
            move |s: &mut State| s.open_pr_action(&pr, PrActionKind::SetDraft { draft: false })
        })
        .build(k)
        .key("pr-publish")
}

fn complete_review_action(s: &State, k: &Kit, pr: &PullRequest) -> El {
    let busy = s.vote_busy(pr);
    let merge_busy = s.merge_busy(pr);
    Button::new(if merge_busy {
        "Completing…"
    } else {
        "Complete"
    })
    .variant(ButtonVariant::Submit)
    .icon(&icons::CHECK)
    .control_size(ControlSize::Small)
    .help("Complete this pull request in Azure DevOps with a merge strategy")
    .disabled(busy || merge_busy)
    .on_press({
        let pr = pr.clone();
        move |s: &mut State| s.request_merge(&pr)
    })
    .build(k)
    .key("pr-complete")
}

fn set_auto_complete_action(s: &State, k: &Kit, pr: &PullRequest) -> El {
    let busy = s.vote_busy(pr);
    Button::new("Set auto-complete")
        .variant(ButtonVariant::Submit)
        .icon(&icons::CLOCK)
        .control_size(ControlSize::Small)
        .help(
            "This pull request is not ready to complete yet. Set auto-complete so Azure DevOps completes it when it is ready.",
        )
        .disabled(busy)
        .on_press({
            let pr = pr.clone();
            move |s: &mut State| s.open_pr_auto_complete(&pr)
        })
        .build(k)
        .key("pr-auto-complete")
}

fn cancel_auto_complete_action(s: &State, k: &Kit, pr: &PullRequest) -> El {
    let busy = s.vote_busy(pr) || s.cancel_auto_complete_busy(pr);
    Button::new(if s.cancel_auto_complete_busy(pr) {
        "Cancelling…"
    } else {
        "Cancel auto-complete"
    })
    .variant(ButtonVariant::Outline)
    .icon(&icons::CLOSE)
    .control_size(ControlSize::Small)
    .help("Auto-complete is set. Cancel the pending Azure DevOps auto-complete immediately.")
    .disabled(busy)
    .on_press({
        let pr = pr.clone();
        move |s: &mut State| s.cancel_auto_complete(&pr)
    })
    .build(k)
    .key("pr-cancel-auto-complete")
}

fn reject_review_action(s: &State, k: &Kit, pr: &PullRequest) -> El {
    let busy = s.vote_busy(pr);
    let danger = k.c.danger.fg;
    Button::new("Reject")
        .variant(ButtonVariant::Outline)
        .label_with(move |style, _| text("Reject").font(style).color(danger))
        .control_size(ControlSize::Small)
        .help("Reject this pull request in Azure DevOps. You will confirm first.")
        .disabled(busy)
        .on_press({
            let pr = pr.clone();
            move |s: &mut State| s.request_reject(&pr)
        })
        .build(k)
        .key("pr-reject")
}

/// Copy the PR link as plain text plus the OS URL format. The primary press copied the plain
/// Azure DevOps URL without the browser override; the adjacent chevron offers the explicit web
/// variant. The control's check mark only appears once the clipboard backend acknowledges the
/// write; a superseded write shows nothing new and a real failure reports an error instead.
fn copy_link_action(s: &State, k: &Kit, pr: &PullRequest, compact: bool) -> El {
    let key = "pr-copy-link";
    let url = canonical_web_url(&pr.web_url);
    let title = format!("#{} {}", pr.id, pr.title);
    let disabled = pr.web_url.trim().is_empty();
    let button = CopyButton::on_press_tx(move |s: &mut State, tx: &mut rune::Tx| {
        s.copy_link(Some(key), &url, Some(&title), None, tx);
    })
    .copied(s.copy_copied(key))
    .icon(&icons::LINK)
    .control_size(ControlSize::Small)
    .help("Copy the plain Azure DevOps pull request link")
    .disabled(disabled);
    let button = if compact {
        button.icon_variant(IconButtonVariant::GhostMuted)
    } else {
        button
            .show_label(true)
            .label("Copy link")
            .variant(ButtonVariant::GhostMuted)
    };
    let primary = button.build(k).key(key);
    let menu_open = s.pr_copy_link_menu.is_some();
    let menu = IconButton::new(&icons::CHEVRON_DOWN)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .expanded(menu_open)
        .label("Copy link options")
        .help("Copy the plain link or a web link that opens in the browser")
        .disabled(disabled)
        .on_press({
            let pr = pr.clone();
            move |s: &mut State, tx: &mut rune::Tx| {
                s.open_pr_copy_link_menu(&pr);
                tx.focus_when_shown("pr-copy-link-plain", true);
            }
        })
        .build(k)
        .key("pr-copy-link-menu");
    row()
        .gap(1.0)
        .center_y()
        .child(primary)
        .child(absorb_if_disabled(menu, disabled))
}

/// The first enabled row-menu item to focus when the menu opens by keyboard or pointer. The
/// menu's own key order mirrors this list so arrow navigation stays in visual order.
fn row_menu_focus_key(s: &State, pr: &PullRequest) -> String {
    let actions = row_actions(s, pr);
    let busy = s.vote_busy(pr) || s.merge_busy(pr);
    if actions.complete && !busy {
        return format!("pr-row-complete-{}", pr.id);
    }
    if actions.reactivate && !busy {
        return format!("pr-row-reactivate-{}", pr.id);
    }
    if actions.reject && !busy {
        return format!("pr-row-reject-{}", pr.id);
    }
    if !pr.web_url.trim().is_empty() {
        return format!("pr-row-copy-link-menu-{}", pr.id);
    }
    format!("pr-row-copy-markdown-{}", pr.id)
}

/// The inbox row's always-visible copy action. It shares the detail header's clipboard path (the
/// plain canonical URL plus `#id title`) but keeps its own feedback key per row, so one row's
/// check mark never lands on another row or on the detail header.
/// One fixed-width action slot. Missing actions keep an empty slot so every row's primary,
/// auto-complete, copy and overflow controls share the same x-position.
fn action_slot(width: f32, child: Option<El>) -> El {
    match child {
        Some(child) => row().w(width).h(24.0).center().child(child),
        // An explicit spacer is required: an empty row is allowed to collapse, which would shift
        // every following action on rows that do not offer this action.
        None => el().size(width, 24.0),
    }
}

fn row_copy_link_action(s: &State, k: &Kit, pr: &PullRequest) -> El {
    let key = format!("pr-row-copy-link-{}", pr.id);
    let url = canonical_web_url(&pr.web_url);
    let title = format!("#{} {}", pr.id, pr.title);
    let feedback = key.clone();
    let disabled = pr.web_url.trim().is_empty();
    let button = CopyButton::on_press_tx(move |s: &mut State, tx: &mut rune::Tx| {
        s.copy_link(Some(&feedback), &url, Some(&title), None, tx);
    })
    .copied(s.copy_copied(&key))
    .icon(&icons::LINK)
    .icon_variant(IconButtonVariant::GhostMuted)
    .control_size(ControlSize::Small)
    .help("Copy the Azure DevOps pull request link")
    .disabled(disabled)
    .build(k)
    .focusable(false)
    .preserve_focus_on_press(true)
    .no_focus_ring();
    absorb_if_disabled(button, disabled).key(key)
}

/// Re-run failed policy evaluations on one cached row. Visible beside the failed status on wide
/// rows and in the icon strip at compact; the press is the only path that requeues anything.
fn row_rerun_action(s: &State, k: &Kit, pr: &PullRequest) -> El {
    let key = format!("pr-row-rerun-{}", pr.id);
    let busy = s.pr_checks.get(&pr.key()).is_some_and(|policies| {
        policies
            .iter()
            .any(|policy| policy.can_rerun() && s.policy_rerun_busy(policy))
    });
    let target = pr.clone();
    let button = IconButton::new(&icons::REFRESH)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .help("Re-run failed policy checks")
        .disabled(busy)
        .on_press(move |s: &mut State| s.rerun_cached_failed_policies(&target))
        .build(k)
        .focusable(false)
        .preserve_focus_on_press(true)
        .no_focus_ring()
        .key(key);
    absorb_if_disabled(button, busy)
}

/// A disabled icon button is not hit-tested, so its press would fall through to the row and open
/// the pull request instead. Absorb that press while keeping the control's disabled semantics.
fn absorb_if_disabled(button: El, disabled: bool) -> El {
    if disabled {
        button.on_press(|_: &mut State| {})
    } else {
        button
    }
}

fn review_details_action(k: &Kit, pr: &PullRequest) -> El {
    Button::new("Review details")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .help("Reviewer group members, Jira follow-up and pull request images")
        .on_press({
            let pr = pr.clone();
            move |s: &mut State| s.open_pr_review_sheet(&pr)
        })
        .build(k)
        .key("pr-review-details")
}

fn open_ado_action(k: &Kit, pr: &PullRequest, compact: bool) -> El {
    if !compact {
        return open_in_ado_button(k, pr);
    }
    IconButton::new(&icons::EXTERNAL)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Open in Azure DevOps")
        .help("Open this pull request in Azure DevOps in the default browser")
        .disabled(pr.web_url.is_empty())
        .on_press({
            let url = pr.web_url.clone();
            move |_: &mut State, tx: &mut rune::Tx| {
                open_external(tx, &url);
            }
        })
        .build(k)
        .key("pr-open-ado")
}

fn copy_branch_action(k: &Kit, pr: &PullRequest) -> El {
    let branch = pr.source.clone();
    Button::new("Copy branch")
        .variant(ButtonVariant::GhostMuted)
        .icon(&icons::COPY)
        .control_size(ControlSize::Small)
        .help("Copy the source branch")
        .press_on_return(true)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            s.copy_text(None, &branch, Some("Source branch copied".into()), tx);
        })
        .build(k)
        .key("pr-copy-branch")
}

/// A compact, explicit indicator that Azure DevOps already has a pending auto-complete request.
fn auto_complete_state(k: &Kit, pr: &PullRequest, copyable: bool) -> El {
    let help = pr.auto_complete.as_ref().map_or_else(
        || "Auto-complete is set".to_string(),
        |auto| {
            let strategy = MergeStrategy::from_api_value(&auto.merge_strategy)
                .map(MergeStrategy::label)
                .unwrap_or(auto.merge_strategy.as_str());
            let mut help = format!("Auto-complete set by {}", auto.set_by);
            if !strategy.is_empty() {
                help.push_str(&format!(" using the {strategy} strategy"));
            }
            if auto.delete_source_branch {
                help.push_str(". Deletes the source branch");
            }
            help.push('.');
            help
        },
    );
    status_text(k, "Auto-complete", Tone::Info, copyable)
        .key("pr-auto-complete-state")
        .help(help)
}

fn pr_tabs(s: &State, k: &Kit, pr: &PullRequest) -> El {
    let diff_count = s
        .diff_view
        .as_ref()
        .filter(|view| view.key == pr.key())
        .map(|view| view.pr_total_files())
        .or_else(|| s.diff_stats_for(pr).map(|stats| stats.files))
        .unwrap_or(0);
    let commits_count = s
        .pr_commits
        .as_ref()
        .filter(|state| state.key == pr.key() && state.loaded)
        .map(|state| state.commits.len());
    let updates_count = s
        .pr_updates
        .as_ref()
        .filter(|state| state.key == pr.key() && state.loaded)
        .map(|state| state.iterations.len());
    let active_tab = s.pr_tab;
    let conflict_state = s
        .pr_conflicts
        .as_ref()
        .filter(|state| state.key == pr.key());
    let conflicts_visible = conflict_state.is_some()
        || (pr.is_active() && (pr.has_conflicts() || active_tab == PrTab::Conflicts));
    let conflicts_count = conflict_state
        .filter(|state| state.loaded)
        .map(|state| state.unresolved_count());
    let mut tabs = page_tab_strip(k)
        .key("pr-tabs")
        .role("tablist")
        .label("Pull request sections");
    for tab in [
        PrTab::Overview,
        PrTab::Diff,
        PrTab::Conflicts,
        PrTab::Commits,
        PrTab::Updates,
    ] {
        if tab == PrTab::Conflicts && !conflicts_visible {
            continue;
        }
        let (label, count, key, help) = match tab {
            PrTab::Overview => (
                "Overview".to_string(),
                None,
                "pr-tab-overview",
                "Open the pull request overview",
            ),
            PrTab::Diff => (
                "Diff viewer".to_string(),
                (diff_count > 0).then_some(diff_count),
                "pr-tab-diff",
                "View changed files, diffs and line comments",
            ),
            PrTab::Conflicts => (
                "Conflicts".to_string(),
                conflicts_count,
                "pr-tab-conflicts",
                "View and resolve merge conflicts",
            ),
            PrTab::Commits => (
                "Commits".to_string(),
                commits_count,
                "pr-tab-commits",
                "Pull request commit history",
            ),
            PrTab::Updates => (
                "Updates".to_string(),
                updates_count,
                "pr-tab-updates",
                "Pull request update history",
            ),
        };
        let active = active_tab == tab;
        let pr = pr.clone();
        tabs = tabs.child(
            page_tab(
                k,
                label,
                count,
                active,
                key,
                move |s: &mut State| match tab {
                    PrTab::Overview => s.show_pr_overview_tab(),
                    PrTab::Diff => s.open_diff_view(&pr),
                    PrTab::Conflicts => s.show_pr_conflicts_tab(),
                    PrTab::Commits => s.show_pr_commits_tab(),
                    PrTab::Updates => s.show_pr_updates_tab(),
                },
            )
            .help(help),
        );
    }
    tabs
}

fn pr_commits_view(s: &State, k: &Kit, pr: &PullRequest) -> El {
    let state = s.pr_commits.as_ref().filter(|state| state.key == pr.key());
    let mut card = padded_card(k)
        .w_full()
        .gap(10.0)
        .key("pr-commits")
        .focusable(true)
        .no_focus_ring()
        .child(
            row()
                .w_full()
                .center_y()
                .gap(7.0)
                .child(section_label(k, "Commits"))
                .child(if state.is_some_and(|state| state.loading) {
                    Spinner::new().size(11.0).build(k)
                } else {
                    el()
                })
                .child(el().grow(1.0)),
        );
    let Some(state) = state else {
        return card.child(
            col()
                .w_full()
                .key("pr-commits-loading")
                .role("status")
                .label("Loading commits…")
                .help("Loading commits…")
                .child(skeleton_lines(k, &[0.52, 0.74, 0.38])),
        );
    };
    if let Some(error) = &state.error {
        card = card.child(
            banner(
                k,
                Tone::Warning,
                "Commits could not be loaded",
                error,
                Some(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.reload_pr_commits())
                        .build(k)
                        .key("pr-commits-retry"),
                ),
            )
            .key("pr-commits-error"),
        );
    }
    if state.commits.is_empty() {
        if state.loading {
            return card;
        }
        return card.child(
            text("No commits reported for this pull request.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .key("pr-commits-empty"),
        );
    }
    let mut list = col().w_full().gap(1.0);
    for commit in &state.commits {
        let title = commit
            .message
            .lines()
            .next()
            .filter(|line| !line.trim().is_empty())
            .unwrap_or("—");
        list = list.child(
            row()
                .w_full()
                .key(format!("pr-commit-{}", commit.id))
                .gap(8.0)
                .py(6.0)
                .center_y()
                .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
                .child(
                    text(short_hash(&commit.id))
                        .font(k.ty.mono)
                        .color(k.c.text_faint)
                        .w(64.0),
                )
                .child(
                    text(title.to_string())
                        .font(k.ty.ui)
                        .color(k.c.text_base)
                        .grow(1.0)
                        .truncate()
                        .help(commit.message.clone()),
                )
                .child(
                    text(commit.author_name.clone())
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .max_w(150.0)
                        .truncate(),
                )
                .child(
                    text(relative_time(&commit.authored))
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        );
    }
    card.child(list)
}

fn pr_updates_view(s: &State, k: &Kit, pr: &PullRequest) -> El {
    let state = s.pr_updates.as_ref().filter(|state| state.key == pr.key());
    let mut card = padded_card(k)
        .w_full()
        .gap(10.0)
        .key("pr-updates")
        .focusable(true)
        .no_focus_ring()
        .child(
            row()
                .w_full()
                .center_y()
                .gap(7.0)
                .child(section_label(k, "Updates"))
                .child(if state.is_some_and(|state| state.loading) {
                    Spinner::new().size(11.0).build(k)
                } else {
                    el()
                })
                .child(el().grow(1.0)),
        );
    let Some(state) = state else {
        return card.child(
            col()
                .w_full()
                .key("pr-updates-loading")
                .role("status")
                .label("Loading updates…")
                .help("Loading updates…")
                .child(skeleton_lines(k, &[0.48, 0.70, 0.33])),
        );
    };
    if let Some(error) = &state.error {
        card = card.child(
            banner(
                k,
                Tone::Warning,
                "Updates could not be loaded",
                error,
                Some(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.reload_pr_updates())
                        .build(k)
                        .key("pr-updates-retry"),
                ),
            )
            .key("pr-updates-error"),
        );
    }
    if state.iterations.is_empty() {
        if state.loading {
            return card;
        }
        return card.child(
            text("No updates reported for this pull request.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .key("pr-updates-empty"),
        );
    }
    let mut list = col().w_full().gap(1.0);
    for iteration in state.iterations.iter().rev() {
        let title = row()
            .w_full()
            .key(format!("pr-update-{}", iteration.id))
            .gap(8.0)
            .py(7.0)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
            .child(
                text(format!("Update {}", iteration.id))
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base),
            )
            .child(
                text(relative_time(&iteration.created))
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            )
            .child(el().grow(1.0))
            .child(
                text(format!("source {}", short_hash(&iteration.source_commit)))
                    .font(k.ty.mono)
                    .color(k.c.text_muted),
            )
            .child(
                text(format!("base {}", short_hash(iteration.base_commit())))
                    .font(k.ty.mono)
                    .color(k.c.text_faint),
            );
        list = list.child(title);
    }
    card.child(list)
}

fn short_hash(value: &str) -> String {
    let value = value.trim();
    value[..value.len().min(8)].to_string()
}

fn detail_layout(
    s: &State,
    k: &Kit,
    pr: &PullRequest,
    wide: bool,
    pane_width_hint: Option<f32>,
    layers: &mut Vec<El>,
) -> El {
    let narrow_comments = pr_detail_card_narrow(pane_width_hint, wide);
    let header = pr_shell_header(s, k, pr, !wide);
    let tabs = pr_tabs(s, k, pr);
    let content = match s.pr_tab {
        PrTab::Overview => overview_layout(s, k, pr, wide, narrow_comments),
        PrTab::Conflicts => super::conflicts::page(s, k, !wide),
        PrTab::Commits => pr_commits_view(s, k, pr),
        PrTab::Updates => pr_updates_view(s, k, pr),
        PrTab::Diff => super::diff::page(s, k, !wide, layers),
    };
    col()
        .w_full()
        .gap(8.0)
        .child(header)
        .child(tabs)
        .child(content)
}

fn overview_layout(s: &State, k: &Kit, pr: &PullRequest, wide: bool, narrow_comments: bool) -> El {
    if wide {
        let mut rail = col().w(PR_DETAIL_RAIL_WIDTH).min_w(300.0).gap(12.0);
        rail = rail.child(review_rail(s, k, pr));
        if s.jira.enabled {
            rail = rail.child(jira_detail_card(s, k, pr, true));
        }
        let mut page = col().w_full().min_w(0.0).gap(12.0);
        if pr.is_active() {
            page = page.child(pr_blocker_summary(s, k, pr));
        }
        page.child(
            row()
                .w_full()
                .gap(PR_DETAIL_RAIL_GAP)
                .items_start()
                .child(
                    pr_detail_card(s, k, pr, false, narrow_comments)
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(rail),
        )
    } else {
        let mut panel = col().w_full().gap(12.0);
        if pr.is_active() {
            panel = panel.child(pr_blocker_summary(s, k, pr));
        }
        panel = panel.child(pr_detail_card(s, k, pr, true, narrow_comments));
        if s.jira.enabled {
            panel = panel.child(jira_detail_card(s, k, pr, false));
        }
        panel
    }
}

/// One concise blocker line: a tone icon, a title/detail column that truncates with a full
/// tooltip, an optional extra detail (for inline rerun errors), and trailing actions.
#[allow(clippy::too_many_arguments)]
fn blocker_row(
    k: &Kit,
    glyph: &'static rune::Icon,
    tone: Tone,
    key: String,
    title: String,
    detail: String,
    extra: Option<(String, String)>,
    actions: Option<El>,
) -> El {
    let mut column = col().grow(1.0).min_w(0.0).gap(1.0);
    let mut summary = row().w_full().min_w(0.0).gap(6.0).center_y().child(
        text(title.clone())
            .font(k.ty.small_medium)
            .color(tone_fg(k, tone))
            .truncate()
            .help(title)
            .shrink(),
    );
    if !detail.is_empty() {
        summary = summary.child(
            text(detail.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help(detail),
        );
    } else {
        summary = summary.child(el().grow(1.0));
    }
    column = column.child(summary);
    if let Some((error_key, error)) = extra {
        column = column.child(
            text(error.clone())
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere()
                .help(error)
                .key(error_key),
        );
    }
    let mut line = row()
        .key(key)
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(icon(glyph, 12.0).color(tone_fg(k, tone)))
        .child(column);
    if let Some(actions) = actions {
        line = line.child(actions);
    }
    line
}

fn reviewer_request_summary(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [only] => (*only).to_string(),
        [first, second] => format!("{first} and {second}"),
        _ => {
            let (last, rest) = names.split_last().expect("non-empty names");
            format!("{} and {last}", rest.join(", "))
        }
    }
}

/// The Overview's actionable readiness summary. It reads only cached PR detail and reviewers and
/// surfaces failing/required checks plus reviewer requests with the same actions the Checks &
/// policies and Review details panes already own; it never invents URLs or starts work on render.
fn pr_blocker_summary(s: &State, k: &Kit, pr: &PullRequest) -> El {
    let detail = s.pr_detail.as_ref().filter(|detail| detail.key == pr.key());
    let policies: &[Policy] = detail
        .map(|detail| detail.policies.as_slice())
        .unwrap_or(&[]);
    let checks_loading = detail.is_some_and(|detail| detail.loading && detail.policies.is_empty());
    let checks_known = detail.is_some() && !checks_loading;
    let checks_error = detail
        .and_then(|detail| detail.error.as_deref())
        .filter(|_| !checks_loading)
        .map(str::to_owned);
    let review = pr.review_summary();
    let draft = pr.is_active() && pr.draft;
    let conflicts = pr.is_active() && pr.has_conflicts();

    let reviewer_waiting = !review.required_pending.is_empty();
    let reviewer_rejected = !review.rejected.is_empty();
    let reviewer_reapproval = !review.reapproval.is_empty();
    let reviewer_blockers = reviewer_waiting || reviewer_rejected || reviewer_reapproval;

    // Blocking policies are blockers. A reviewer-gate policy is represented by the reviewer rows
    // (which carry the names and the same actions), so skip it while reviewer blockers are shown
    // to avoid double-counting the same gate. Failed optional policies stay visible with their
    // real actions but never count as blockers or turn the summary red.
    let mut blocking_attention: Vec<&Policy> = Vec::new();
    for policy in policies
        .iter()
        .filter(|policy| policy.blocking && !policy.passed())
    {
        if reviewer_blockers && policy_is_reviewer_gate(policy) {
            continue;
        }
        blocking_attention.push(policy);
    }
    let mut optional_failed: Vec<&Policy> = Vec::new();
    for policy in policies
        .iter()
        .filter(|policy| !policy.blocking && policy.failed())
    {
        if !blocking_attention
            .iter()
            .any(|existing| std::ptr::eq(*existing, policy))
        {
            optional_failed.push(policy);
        }
    }
    let mut check_rows: Vec<(&Policy, bool)> = Vec::new();
    for policy in blocking_attention.iter().take(4) {
        check_rows.push((*policy, true));
    }
    for policy in optional_failed
        .iter()
        .take(4usize.saturating_sub(check_rows.len()))
    {
        check_rows.push((*policy, false));
    }
    let total_check_rows = blocking_attention.len() + optional_failed.len();
    let hidden_checks = total_check_rows.saturating_sub(check_rows.len());

    let hard_blocker =
        conflicts || reviewer_rejected || blocking_attention.iter().any(|policy| policy.failed());
    let blocker_rows = usize::from(draft)
        + usize::from(conflicts)
        + blocking_attention.len()
        + usize::from(reviewer_waiting)
        + usize::from(reviewer_rejected)
        + usize::from(reviewer_reapproval);
    let healthy = !draft
        && !conflicts
        && blocking_attention.is_empty()
        && optional_failed.is_empty()
        && !reviewer_blockers
        && checks_known
        && checks_error.is_none();
    let tone = if healthy {
        Tone::Success
    } else if hard_blocker {
        Tone::Danger
    } else {
        Tone::Warning
    };
    let headline = if healthy {
        "No blockers".to_string()
    } else if blocker_rows == 0 {
        if optional_failed.len() > 1 {
            "Optional checks failed".to_string()
        } else if optional_failed.len() == 1 {
            "Optional check failed".to_string()
        } else {
            "Review readiness".to_string()
        }
    } else if blocker_rows == 1 {
        "1 blocker".to_string()
    } else {
        format!("{blocker_rows} blockers")
    };

    let mut actions = row().gap(4.0).center_y().shrink();
    if reviewer_blockers {
        let target = pr.clone();
        actions = actions.child(
            Button::new("Review details")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Review required reviewers, reapprovals and reviewer groups")
                .on_press(move |s: &mut State| s.open_pr_review_sheet(&target))
                .build(k)
                .key("pr-blocker-review-details"),
        );
    }
    if !pr.web_url.trim().is_empty() {
        let url = pr.web_url.clone();
        actions = actions.child(
            Button::new("View in Azure DevOps")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .icon(&icons::EXTERNAL)
                .help("Open this pull request's checks in Azure DevOps in the default browser")
                .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                    open_external(tx, &url);
                })
                .build(k)
                .key("pr-blocker-ado"),
        );
    }

    let header = row()
        .key("pr-blocker-summary-header")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(icon_tile(
            22.0,
            if healthy {
                &icons::CHECK
            } else if hard_blocker {
                &icons::ERROR
            } else {
                &icons::WARNING
            },
            12.0,
            tone_fg(k, tone),
            tone_fg(k, tone).alpha(0.14),
        ))
        .child(
            text(headline)
                .font(k.ty.ui_medium)
                .color(tone_fg(k, tone))
                .key("pr-blocker-headline")
                .shrink(),
        )
        .child(el().grow(1.0))
        .child(actions);

    let mut body = col().w_full().min_w(0.0).gap(4.0);
    if healthy {
        body = body.child(
            row()
                .key("pr-blockers-healthy")
                .w_full()
                .gap(6.0)
                .center_y()
                .child(icon(&icons::CHECK, 12.0).color(k.c.success.fg))
                .child(
                    text(if policies.is_empty() {
                        "No checks reported.".to_string()
                    } else {
                        format!("All {} checks passed.", policies.len())
                    })
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
                ),
        );
    }
    if draft {
        let busy = s.vote_busy(pr);
        let target = pr.clone();
        body = body.child(blocker_row(
            k,
            &icons::WARNING,
            Tone::Warning,
            "pr-blocker-draft".into(),
            "Draft pull request".into(),
            "Publish this draft before it can merge.".into(),
            None,
            Some(
                Button::new("Publish")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .help("Publish this draft as ready for review")
                    .disabled(busy)
                    .on_press(move |s: &mut State| {
                        s.open_pr_action(&target, PrActionKind::SetDraft { draft: false })
                    })
                    .build(k)
                    .key("pr-blocker-publish"),
            ),
        ));
    }
    if conflicts {
        body = body.child(blocker_row(
            k,
            &icons::WARNING,
            Tone::Warning,
            "pr-blocker-conflicts".into(),
            "Merge conflicts".into(),
            "Resolve conflicts before completing.".into(),
            None,
            Some(
                Button::new("View conflicts")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .help("Open the Conflicts tab to resolve merge conflicts")
                    .on_press(|s: &mut State| s.show_pr_conflicts_tab())
                    .build(k)
                    .key("pr-blocker-view-conflicts"),
            ),
        ));
    }

    // Checks / policies state.
    if checks_loading {
        body = body.child(
            row()
                .key("pr-blocker-checks-loading")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(Spinner::new().size(12.0).build(k))
                .child(
                    text("Loading checks and policies…")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                ),
        );
    } else if detail.is_none() {
        body = body.child(blocker_row(
            k,
            &icons::CLOCK,
            Tone::Muted,
            "pr-blocker-checks-pending".into(),
            "Checks not loaded yet".into(),
            String::new(),
            None,
            None,
        ));
    } else {
        if let Some(error) = checks_error.clone() {
            let (title, detail_text) = if policies.is_empty() {
                (
                    "Checks could not be loaded",
                    "Azure DevOps did not return policy evaluations.",
                )
            } else {
                (
                    "Checks could not be refreshed",
                    "Showing the last cached checks.",
                )
            };
            body = body.child(blocker_row(
                k,
                &icons::WARNING,
                Tone::Warning,
                "pr-blocker-checks-error".into(),
                title.into(),
                detail_text.into(),
                Some(("pr-blocker-checks-error-detail".into(), error)),
                None,
            ));
        }
        if !check_rows.is_empty() {
            for (index, (policy, blocking)) in check_rows.iter().enumerate() {
                let policy_key = policy_row_key(policy, index);
                let failed = policy.failed();
                let running = policy.running();
                let (tone, glyph) = if failed && *blocking {
                    (Tone::Danger, &icons::ERROR)
                } else if failed {
                    (Tone::Warning, &icons::WARNING)
                } else if running {
                    (Tone::Info, &icons::CLOCK)
                } else {
                    (Tone::Warning, &icons::WARNING)
                };
                let detail = if failed {
                    if *blocking {
                        "Blocking check failed"
                    } else {
                        "Optional check failed"
                    }
                } else if running {
                    if *blocking {
                        "Blocking check running"
                    } else {
                        "Optional check running"
                    }
                } else if *blocking {
                    "Blocking check pending"
                } else {
                    "Optional check pending"
                };
                let mut row_actions = row().gap(4.0).center_y().shrink();
                if policy.is_build()
                    && let Some(build_id) = policy.build_id.filter(|id| *id > 0)
                {
                    let pr_for_run = pr.clone();
                    let policy_for_run = (*policy).clone();
                    row_actions = row_actions.child(
                        Button::new(format!("Run #{build_id}"))
                            .variant(ButtonVariant::GhostMuted)
                            .control_size(ControlSize::Small)
                            .icon(&icons::PIPELINE)
                            .help(format!("Open build run #{build_id} in DevBridge"))
                            .on_press(move |s: &mut State| {
                                s.open_policy_run(&pr_for_run, &policy_for_run)
                            })
                            .build(k)
                            .key(policy_action_key("pr-blocker-run", policy)),
                    );
                }
                if policy.can_rerun() && pr.is_active() {
                    let key = policy_action_key("pr-blocker-rerun", policy);
                    if s.policy_rerun_busy(policy) {
                        row_actions = row_actions.child(
                            row()
                                .key(key)
                                .gap(4.0)
                                .center_y()
                                .child(Spinner::new().size(11.0).build(k))
                                .child(text("Re-running").font(k.ty.small).color(k.c.text_muted))
                                .help("Re-running this policy evaluation…"),
                        );
                    } else {
                        let pr_for_rerun = pr.clone();
                        let policy_for_rerun = (*policy).clone();
                        row_actions = row_actions.child(
                            Button::new("Re-run")
                                .variant(ButtonVariant::GhostMuted)
                                .control_size(ControlSize::Small)
                                .icon(&icons::REFRESH)
                                .help("Re-run this failed policy evaluation")
                                .on_press(move |s: &mut State| {
                                    s.requeue_policy(&pr_for_rerun, &policy_for_rerun)
                                })
                                .build(k)
                                .key(key),
                        );
                    }
                }
                let extra = s.policy_rerun_error(policy).map(|error| {
                    (
                        policy_action_key("pr-blocker-rerun-error", policy),
                        error.to_string(),
                    )
                });
                body = body.child(blocker_row(
                    k,
                    glyph,
                    tone,
                    format!("pr-blocker-check-{policy_key}"),
                    policy.name.clone(),
                    detail.into(),
                    extra,
                    Some(row_actions),
                ));
            }
            if hidden_checks > 0 {
                body = body.child(
                    text(format!("+{hidden_checks} more in Checks & policies below"))
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .key("pr-blocker-checks-more"),
                );
            }
        } else if policies.is_empty() {
            if !healthy && checks_error.is_none() {
                body = body.child(blocker_row(
                    k,
                    &icons::INFO,
                    Tone::Muted,
                    "pr-blocker-checks-empty".into(),
                    "No checks reported".into(),
                    "Azure DevOps returned no policy checks for this pull request.".into(),
                    None,
                    None,
                ));
            }
        } else if !healthy {
            body = body.child(
                row()
                    .key("pr-blocker-checks-ok")
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(icon(&icons::CHECK, 12.0).color(k.c.success.fg))
                    .child(
                        text(if checks_error.is_some() {
                            format!("All {} cached checks passed", policies.len())
                        } else {
                            format!("All {} checks passed", policies.len())
                        })
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate(),
                    ),
            );
        }
    }

    // Reviewer requests stay concise and point at the existing Review details sheet in the
    // header action; no synthetic reviewer URLs are shown.
    if reviewer_rejected {
        body = body.child(blocker_row(
            k,
            &icons::CLOSE,
            Tone::Danger,
            "pr-blocker-reviewers-rejected".into(),
            "Changes requested".into(),
            format!("Rejected by {}", join_names(&review.rejected)),
            None,
            None,
        ));
    }
    if reviewer_waiting {
        let names = join_names(&review.required_pending);
        body = body.child(blocker_row(
            k,
            &icons::CLOCK,
            Tone::Warning,
            "pr-blocker-reviewers-waiting".into(),
            if review.required_pending.len() == 1 {
                "Waiting on a required reviewer".into()
            } else {
                "Waiting on required reviewers".into()
            },
            names,
            None,
            None,
        ));
    }
    if reviewer_reapproval {
        body = body.child(blocker_row(
            k,
            &icons::REFRESH,
            Tone::Warning,
            "pr-blocker-reviewers-reapproval".into(),
            "Reapproval needed".into(),
            reviewer_request_summary(&review.reapproval),
            None,
            None,
        ));
    }

    card(k)
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(6.0)
        .key("pr-blocker-summary")
        .child(header)
        .child(body)
}

/// Bounded image previews and review context live in one right-side sheet so the Overview stays
/// focused on prose and comments. The sheet only reads cached reviewer groups, Jira issues, image
/// state and follow-up targets; it never starts a read or write from render.
pub(super) fn pr_review_sheet(s: &State, k: &Kit, pr: &PullRequest) -> El {
    let mut sections: Vec<El> = vec![pr_review_reviewers_section(s, k, pr)];
    if let Some(jira) = pr_review_jira_section(s, k, pr) {
        sections.push(jira);
    }
    if let Some(images) = pr_review_images_section(s, k, pr) {
        sections.push(images);
    }
    let mut body = col().w_full().gap(14.0).key("pr-review-sheet-body");
    for (index, section) in sections.into_iter().enumerate() {
        if index > 0 {
            body = body.child(divider(k));
        }
        body = body.child(section);
    }
    let header = row()
        .w_full()
        .gap(10.0)
        .items_start()
        .child(
            text("Review details")
                .font(subpage(k))
                .color(k.c.text_base)
                .grow(1.0),
        )
        .child(
            close_button(k, "Close review details", |s: &mut State| {
                s.close_pr_review_sheet()
            })
            .key("pr-review-sheet-close"),
        );
    let scroll = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(12.0)
        .child(body);
    let content = col()
        .w_full()
        .h_full()
        .gap(12.0)
        .child(header)
        .child(scroll.scroll_bar(k));
    super::overlays::sheet_frame(
        k,
        "pr-review-sheet-modal",
        "pr-review-sheet",
        "Review details",
        520.0,
        content,
        |s: &mut State| s.close_pr_review_sheet(),
    )
}

fn pr_review_reviewers_section(s: &State, k: &Kit, pr: &PullRequest) -> El {
    let summary = pr.review_summary();
    let tone = review_summary_tone(&summary);
    let color = if tone == Tone::Muted {
        k.c.text_faint
    } else {
        tone_fg(k, tone)
    };
    let mut header = row().w_full().min_w(0.0).gap(8.0).center_y().child(
        text("Reviewers")
            .font(k.ty.ui_medium)
            .color(k.c.text_base)
            .grow(1.0),
    );
    if summary.total > 0 {
        header = header.child(
            text(summary.label())
                .font(k.ty.small)
                .color(color)
                .key("pr-review-sheet-reviewers-summary")
                .help(summary.help()),
        );
    }
    let section = col()
        .w_full()
        .gap(8.0)
        .key("pr-review-reviewers")
        .child(header);
    if pr.reviewers.is_empty() {
        return section.child(
            text("No reviewers assigned.")
                .font(k.ty.ui)
                .color(k.c.text_muted),
        );
    }
    let mut list = col().w_full().gap(10.0);
    for (index, reviewer) in pr.reviewers.iter().enumerate() {
        list = list.child(pr_review_reviewer_row(s, k, pr, reviewer, index));
    }
    section.child(list)
}

fn reviewer_row_tone(reviewer: &Reviewer) -> Tone {
    if reviewer.requires_reapproval() {
        Tone::Warning
    } else if reviewer.approved() {
        Tone::Success
    } else if reviewer.rejected() {
        Tone::Danger
    } else if reviewer.vote == -5 {
        Tone::Warning
    } else {
        Tone::Muted
    }
}

fn pr_review_reviewer_row(
    s: &State,
    k: &Kit,
    pr: &PullRequest,
    reviewer: &Reviewer,
    index: usize,
) -> El {
    let reapprove = reviewer.requires_reapproval();
    let tone = reviewer_row_tone(reviewer);
    let mut details = col().grow(1.0).min_w(0.0).gap(2.0).child(
        text(reviewer.name.clone())
            .font(k.ty.ui)
            .color(k.c.text_base)
            .w_full()
            .min_w(0.0)
            .wrap_anywhere()
            .key(format!("pr-review-sheet-reviewer-name-{index}")),
    );
    let role = if reviewer.is_container {
        Some(if reviewer.required {
            "Required group"
        } else {
            "Group"
        })
    } else if reviewer.required {
        Some("Required reviewer")
    } else {
        None
    };
    if let Some(role) = role {
        details = details.child(
            text(role)
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere()
                .key(format!("pr-review-sheet-reviewer-role-{index}")),
        );
    }
    if reviewer.is_container {
        details = details.child(pr_review_group_members(s, k, pr, reviewer, index));
    }
    let vote = status_text(k, reviewer.state_label(), tone, true)
        .key(format!("pr-review-sheet-reviewer-vote-{index}"))
        .help(if reapprove {
            format!(
                "{}: approved, reapproval required after newer changes",
                reviewer.name
            )
        } else {
            format!("{}: {}", reviewer.name, reviewer.vote_label())
        });
    row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .items_start()
        .key(format!("pr-review-sheet-reviewer-{index}"))
        .child(avatar(
            k,
            crate::model::initials(&reviewer.name),
            22.0,
            tone,
        ))
        .child(details)
        .child(vote)
}

fn pr_review_group_members(
    s: &State,
    k: &Kit,
    pr: &PullRequest,
    reviewer: &Reviewer,
    index: usize,
) -> El {
    let block = col()
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .key(format!("pr-review-sheet-group-{index}"));
    let Some(entry) = s.reviewer_group_entry(&pr.org_url, reviewer) else {
        return block.child(
            text("Members not loaded")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .key(format!("pr-review-sheet-group-unavailable-{index}"))
                .help("Group members load when this pull request opens."),
        );
    };
    if entry.loading {
        return block.child(
            row()
                .gap(5.0)
                .center_y()
                .key(format!("pr-review-sheet-group-loading-{index}"))
                .child(Spinner::new().size(11.0).build(k))
                .child(
                    text("Loading members…")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                ),
        );
    }
    if let Some(error) = &entry.error {
        return block.child(
            text("Could not load members")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .key(format!("pr-review-sheet-group-error-{index}"))
                .help(error.clone()),
        );
    }
    if !entry.loaded {
        return block.child(
            text("Members not loaded")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .key(format!("pr-review-sheet-group-unavailable-{index}"))
                .help("Group members have not been loaded yet."),
        );
    }
    let mut names: Vec<(String, String)> = Vec::new();
    for member in &entry.members {
        let label = member.label().trim().to_string();
        if label.is_empty() {
            continue;
        }
        names.push((label, member.unique_name.trim().to_string()));
    }
    if names.is_empty() {
        return block.child(
            text("No members")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .key(format!("pr-review-sheet-group-empty-{index}"))
                .help("Azure DevOps returned no members for this group."),
        );
    }
    let mut list = col()
        .w_full()
        .min_w(0.0)
        .gap(1.0)
        .key(format!("pr-review-sheet-group-members-{index}"));
    for (member_index, (label, unique_name)) in names.into_iter().enumerate() {
        let mut line = text(label)
            .font(k.ty.small)
            .color(k.c.text_muted)
            .w_full()
            .min_w(0.0)
            .wrap_anywhere()
            .key(format!(
                "pr-review-sheet-group-member-{index}-{member_index}"
            ));
        if !unique_name.is_empty() {
            line = line.help(unique_name);
        }
        list = list.child(line);
    }
    block.child(list)
}

fn pr_review_jira_section(s: &State, k: &Kit, pr: &PullRequest) -> Option<El> {
    if !s.jira_followup_visible(pr) {
        return None;
    }
    let keys = s.linked_jira_keys(pr);
    if keys.is_empty() {
        return None;
    }
    let section = col()
        .w_full()
        .gap(8.0)
        .key("pr-review-jira")
        .child(
            text("Jira follow-up")
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .help(
                    "Follow-up transitions run only after Azure DevOps accepts Complete or Set auto-complete.",
                ),
        );
    let mut list = col().w_full().gap(10.0);
    let mut seen = std::collections::HashSet::new();
    for key in keys {
        if !seen.insert(key.clone()) {
            continue;
        }
        list = list.child(pr_review_jira_row(s, k, pr, &key));
    }
    Some(section.child(list))
}

fn pr_review_jira_row(s: &State, k: &Kit, pr: &PullRequest, key: &str) -> El {
    let mut container = col()
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .key(format!("pr-review-jira-issue-{key}"));
    let mut head = row().w_full().min_w(0.0).gap(6.0).center_y();
    if let Some(url) = jira_issue_url(s, key) {
        let action = text_action_tx(
            k,
            key,
            k.c.text_accent,
            move |_: &mut State, tx: &mut rune::Tx| {
                open_external(tx, &url);
            },
        )
        .key(format!("pr-review-jira-link-{key}"))
        .help(format!("Open {key} in Jira"))
        .focusable(true)
        .press_on_return();
        head = head.child(action);
    } else {
        head = head.child(
            text(key.to_string())
                .font(k.ty.small_medium)
                .color(k.c.text_accent),
        );
    }
    match s.jira_issues.get(key) {
        Some(issue) => {
            let summary = if issue.summary.trim().is_empty() {
                "No summary".to_string()
            } else {
                issue.summary.clone()
            };
            head = head.child(
                text(summary.clone())
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .help(summary),
            );
            container = container.child(head);
            let issue_type = if issue.issue_type.trim().is_empty() {
                "Unknown type".to_string()
            } else {
                issue.issue_type.trim().to_string()
            };
            let status = jira_status_label(issue);
            let mut meta = row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(
                    text(issue_type)
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .key(format!("pr-review-jira-type-{key}")),
                )
                .child(
                    status_text(k, &status, jira_tone(issue), true)
                        .key(format!("pr-review-jira-status-{key}")),
                )
                .child(el().grow(1.0));
            if let Some((target, is_override)) = s.jira_followup_target_for_review(pr, key, issue) {
                let already = issue
                    .status
                    .trim()
                    .eq_ignore_ascii_case(target.status_name());
                let label = if already {
                    format!("Already in {}", target.status_name())
                } else {
                    format!("Moves to {}", target.status_name())
                };
                let help = if already {
                    "Pick another target in the Complete or Set auto-complete dialog to move this issue."
                } else {
                    "Follow-up transition after Azure DevOps accepts Complete or Set auto-complete."
                };
                meta = meta.child(
                    text(label)
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted)
                        .key(format!("pr-review-jira-target-{key}"))
                        .help(help),
                );
                if is_override {
                    meta = meta.child(
                        text("Chosen for this issue")
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .key(format!("pr-review-jira-target-override-{key}")),
                    );
                }
            } else {
                meta = meta.child(
                    text("No follow-up target")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .key(format!("pr-review-jira-target-{key}"))
                        .help("Set an issue type in Jira to enable a default follow-up target."),
                );
            }
            container = container.child(meta);
        }
        None => {
            if s.jira_loading.contains(key) {
                head = head.child(
                    row()
                        .gap(4.0)
                        .center_y()
                        .key(format!("pr-review-jira-loading-{key}"))
                        .child(Spinner::new().size(10.0).build(k))
                        .child(
                            text("Loading issue…")
                                .font(k.ty.small)
                                .color(k.c.text_faint),
                        ),
                );
            } else {
                head = head.child(
                    text("Issue details unavailable")
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .key(format!("pr-review-jira-unavailable-{key}"))
                        .help("Jira issue details are not cached. Open the issue in Jira to inspect it."),
                );
            }
            container = container.child(head);
        }
    }
    container
}

/// The image gallery gathers bounded previews from the description and cached review threads.
/// Ready attachments open externally at full size; unsupported external URLs and failed or
/// pending attachments keep their own states and open action.
fn pr_review_images_section(s: &State, k: &Kit, pr: &PullRequest) -> Option<El> {
    let threads: Vec<PrThread> = s
        .pr_comments
        .as_ref()
        .filter(|comments| comments.key == pr.key())
        .map(|comments| comments.threads.threads().cloned().collect())
        .or_else(|| {
            s.pr_threads_cache
                .get(&pr.key())
                .map(|cached| cached.threads.clone())
        })
        .unwrap_or_default();
    let thread_refs: Vec<&PrThread> = threads.iter().collect();
    let images = crate::pr_media::collect_pr_gallery_images(pr, &thread_refs);
    if images.is_empty() {
        return None;
    }
    let section = col()
        .w_full()
        .gap(8.0)
        .key("pr-review-images")
        .child(text("Images").font(k.ty.ui_medium).color(k.c.text_base));
    let mut list = col().w_full().gap(12.0);
    for (index, image) in images.iter().enumerate() {
        list = list.child(pr_review_image_item(s, k, pr, image, index));
    }
    Some(section.child(list))
}

const PR_REVIEW_IMAGE_TILE_W: f32 = 176.0;
const PR_REVIEW_IMAGE_TILE_H: f32 = 108.0;

fn pr_review_image_open_action(k: &Kit, key: String, help: String, url: String) -> El {
    text_action_tx(
        k,
        "Open image",
        k.c.text_accent,
        move |_: &mut State, tx: &mut rune::Tx| {
            open_external(tx, &url);
        },
    )
    .key(key)
    .help(help)
    .focusable(true)
    .press_on_return()
}

fn pr_review_image_tile(k: &Kit, key: String) -> El {
    el().size(PR_REVIEW_IMAGE_TILE_W, PR_REVIEW_IMAGE_TILE_H)
        .radius(k.radius.sm)
        .fill(k.c.layer_02)
        .center()
        .key(key)
}

fn pr_review_image_item(
    s: &State,
    k: &Kit,
    pr: &PullRequest,
    image: &crate::pr_media::PrGalleryImage,
    index: usize,
) -> El {
    let key = format!("pr-review-image-{index}");
    let label = if image.alt.trim().is_empty() {
        "Image".to_string()
    } else {
        image.alt.trim().to_string()
    };
    let mut details = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(label.clone())
                .font(k.ty.ui)
                .color(k.c.text_base)
                .w_full()
                .min_w(0.0)
                .truncate()
                .help(label.clone())
                .key(format!("{key}-label")),
        )
        .child(
            text(image.source.clone())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .min_w(0.0)
                .truncate()
                .help(image.source.clone()),
        );
    let item_row = row()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .items_start()
        .key(key.clone());
    let attachment = crate::pr_media::parse_pr_attachment(&image.url, pr);
    let Some(_) = attachment else {
        let tile = pr_review_image_tile(k, format!("{key}-external")).child(icon_el(
            &icons::EXTERNAL,
            16.0,
            k.c.icon_faint,
        ));
        let open = pr_review_image_open_action(
            k,
            format!("{key}-open"),
            "Open this image in the browser".into(),
            image.url.clone(),
        );
        details = details.child(row().w_full().gap(6.0).center_y().child(open));
        return item_row.child(tile).child(details);
    };
    match s.pr_inline_images.get(&image.url) {
        None | Some(crate::state::PrInlineImageState::Loading { .. }) => {
            let tile = pr_review_image_tile(k, format!("{key}-loading"))
                .child(Spinner::new().size(14.0).build(k));
            let open = pr_review_image_open_action(
                k,
                format!("{key}-open"),
                "Open this image in the browser".into(),
                image.url.clone(),
            );
            let status = row()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .child(
                    text("Loading image…")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                )
                .child(open);
            details = details.child(status);
            item_row.child(tile).child(details)
        }
        Some(crate::state::PrInlineImageState::Error(error)) => {
            let tile = pr_review_image_tile(k, format!("{key}-error")).child(icon_el(
                &icons::WARNING,
                16.0,
                k.c.icon_faint,
            ));
            let open = pr_review_image_open_action(
                k,
                format!("{key}-open"),
                format!("Open the full-size image in the browser ({error})"),
                image.url.clone(),
            );
            let status = row()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .child(
                    text("Image unavailable")
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .key(format!("{key}-state"))
                        .help(format!("{label}: {error}")),
                )
                .child(open);
            details = details.child(status);
            item_row.child(tile).child(details)
        }
        Some(crate::state::PrInlineImageState::Ready {
            image: picture,
            bytes,
        }) => {
            if let Some([width, height]) = picture.size() {
                let width = width.max(1) as f32;
                let height = height.max(1) as f32;
                let scale = ((PR_REVIEW_IMAGE_TILE_W - 8.0) / width)
                    .min((PR_REVIEW_IMAGE_TILE_H - 8.0) / height)
                    .min(1.0);
                let url = image.url.clone();
                let description = format!(
                    "{label}, {width:.0} by {height:.0} pixels, {}",
                    crate::diff::human_size(*bytes)
                );
                let tile = pr_review_image_tile(k, format!("{key}-preview")).child(
                    el().size(width * scale, height * scale)
                        .pixels_fit(picture.pixels(), SurfaceFit::Fit)
                        .radius(k.radius.sm),
                );
                let interactive = k
                    .interactive(tile)
                    .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                        open_external(tx, &url);
                    })
                    .role("button")
                    .label(format!("Open image {label}"))
                    .focusable(true)
                    .press_on_return()
                    .help(format!(
                        "Open the full-size image in the browser. {description}"
                    ));
                let open = pr_review_image_open_action(
                    k,
                    format!("{key}-open"),
                    format!("Open the full-size image in the browser. {description}"),
                    image.url.clone(),
                );
                details = details.child(row().w_full().gap(6.0).center_y().child(open));
                item_row.child(interactive).child(details)
            } else if let Some(error) = picture.error() {
                let tile = pr_review_image_tile(k, format!("{key}-error")).child(icon_el(
                    &icons::WARNING,
                    16.0,
                    k.c.icon_faint,
                ));
                let open = pr_review_image_open_action(
                    k,
                    format!("{key}-open"),
                    format!("Open the full-size image in the browser ({error})"),
                    image.url.clone(),
                );
                let status = row()
                    .w_full()
                    .min_w(0.0)
                    .gap(6.0)
                    .center_y()
                    .flex_wrap()
                    .child(
                        text("Image unavailable")
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .key(format!("{key}-state"))
                            .help(format!("{label}: {error}")),
                    )
                    .child(open);
                details = details.child(status);
                item_row.child(tile).child(details)
            } else {
                let tile = pr_review_image_tile(k, format!("{key}-loading"))
                    .child(Spinner::new().size(14.0).build(k));
                let open = pr_review_image_open_action(
                    k,
                    format!("{key}-open"),
                    "Open this image in the browser".into(),
                    image.url.clone(),
                );
                let status = row()
                    .w_full()
                    .min_w(0.0)
                    .gap(6.0)
                    .center_y()
                    .flex_wrap()
                    .child(
                        text("Loading image…")
                            .font(k.ty.small)
                            .color(k.c.text_muted),
                    )
                    .child(open);
                details = details.child(status);
                item_row.child(tile).child(details)
            }
        }
    }
}

/// Links in PR prose open Azure DevOps pull requests inside DevBridge through the shared
/// deep-link path (cached PRs navigate at once, uncached ones fetch in the background, with the
/// browser as the fallback). Every other Markdown link keeps opening externally as before.
fn open_prose_link(s: &mut State, url: &str, tx: &mut rune::Tx) {
    if matches!(
        crate::ado_link::parse_deep_link(url),
        Ok(crate::ado_link::AdoLink::PullRequest(_))
    ) {
        s.open_pull_request_link(url);
    } else {
        open_external(tx, url);
    }
}

/// Render one pull-request comment body as Markdown. Comments are user-authored text, so
/// links open externally (except pull-request links, which navigate inside DevBridge through
/// the same shared path as the description), Jira keys and pull-request numbers resolve against
/// cached state, and the rendered body remains selectable; empty system comments keep the
/// compact dash placeholder.
pub(crate) fn comment_markdown(
    k: &Kit,
    body: &str,
    key: String,
    links: &crate::prose::ProseLinks,
) -> El {
    comment_markdown_inner(k, body, key, links, false)
}

/// Render a pull-request detail comment body with Markdown images hidden, so the caller can draw
/// the bounded inline image previews directly beneath it.
pub(crate) fn comment_markdown_hiding_images(
    k: &Kit,
    body: &str,
    key: String,
    links: &crate::prose::ProseLinks,
) -> El {
    comment_markdown_inner(k, body, key, links, true)
}

fn comment_markdown_inner(
    k: &Kit,
    body: &str,
    key: String,
    links: &crate::prose::ProseLinks,
    hide_images: bool,
) -> El {
    if body.trim().is_empty() {
        return text("—").font(k.ty.small).color(k.c.text_faint).key(key);
    }
    let markdown = if hide_images {
        crate::prose::styled_hiding_images(k, body.to_string(), links, &key)
    } else {
        crate::prose::styled(k, body.to_string(), links, &key)
    };
    prose_selection(
        markdown
            .selectable(true)
            .on_link_tx(open_prose_link)
            .build(k)
            .w_full()
            .key(key),
    )
}

/// Pull-request discussion for the Overview: PR-level threads live directly below the
/// description, while file-level threads stay reachable in a compact File comments section.
/// Line threads stay inline in the diff viewer. New comments and status changes are explicit
/// actions here; rendering never starts a request or a write.
fn pr_comments_section(
    s: &State,
    k: &Kit,
    pr: &PullRequest,
    links: &crate::prose::ProseLinks,
    narrow: bool,
) -> El {
    let comments = s
        .pr_comments
        .as_ref()
        .filter(|comments| comments.key == pr.key());
    let total = comments.map_or(0, |comments| comments.threads.total());
    let show_system = s.pr_comments_show_system;
    let filter = s.pr_thread_filter;
    let me = comments.and_then(|comments| comments.me_unique.as_deref());
    let system_count = comments.map_or(0, |comments| {
        comments
            .threads
            .threads()
            .filter(|thread| thread.is_system())
            .count()
    });
    let filter_counts = comments.map_or([0usize; 3], |comments| {
        crate::comments::thread_filter_counts(comments.threads.threads(), me, show_system)
    });
    let general_threads: Vec<&PrThread> = comments.map_or_else(Vec::new, |comments| {
        comments
            .threads
            .general()
            .iter()
            .filter(|thread| {
                crate::comments::thread_matches_filter(thread, filter, me, show_system)
            })
            .collect()
    });
    let file_groups: Vec<(&str, Vec<&PrThread>)> = comments.map_or_else(Vec::new, |comments| {
        comments
            .threads
            .file_groups()
            .filter_map(|(path, threads)| {
                let visible: Vec<&PrThread> = threads
                    .iter()
                    .filter(|thread| {
                        crate::comments::thread_matches_filter(thread, filter, me, show_system)
                    })
                    .collect();
                (!visible.is_empty()).then_some((path, visible))
            })
            .collect()
    });
    let file_count = file_groups
        .iter()
        .map(|(_, threads)| threads.len())
        .sum::<usize>();
    let line_count = file_groups
        .iter()
        .flat_map(|(_, threads)| threads)
        .filter(|thread| !thread.is_file_level())
        .count();
    let loading = comments.is_some_and(|comments| comments.loading);
    let error = comments.and_then(|comments| comments.error.as_deref());
    let mut section = col().w_full().min_w(0.0).gap(8.0).key("pr-comments");

    let filter_control = comments.map(|_| {
        pr_thread_filter_control(
            k,
            filter_counts,
            filter,
            "pr-thread-filter-",
            narrow,
            |s: &mut State, filter| s.set_pr_thread_filter(filter),
        )
    });
    let system_toggle = (system_count > 0).then(|| {
        let toggle_label = if show_system {
            "Hide system"
        } else {
            "Show system"
        };
        text_action(k, toggle_label, k.c.text_muted, |s: &mut State| {
            s.toggle_pr_comments_system()
        })
        .key("pr-comments-toggle-system")
        .help(if show_system {
            "Hide automatic Azure DevOps activity comments"
        } else {
            "Show automatic Azure DevOps activity comments"
        })
    });
    let comment_button = comments
        .is_some_and(|comments| comments.composer.is_none())
        .then(|| {
            Button::new("Comment")
                .variant(ButtonVariant::Outline)
                .icon(&icons::COMMENT)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State| {
                    s.start_pr_comment();
                })
                .build(k)
                .shrink_by(0.0)
                .key("pr-comments-new")
        });
    if narrow {
        let mut header = row()
            .w_full()
            .center_y()
            .gap(7.0)
            .selection_group(true)
            .child(selectable_section_label(k, "Comments"));
        if loading {
            header = header.child(Spinner::new().size(11.0).build(k));
        }
        header = header.child(el().grow(1.0));
        if let Some(comment_button) = comment_button {
            header = header.child(comment_button);
        }
        section = section.child(header);
        if filter_control.is_some() || system_toggle.is_some() {
            let mut controls = row().w_full().center_y().flex_wrap().gaps(6.0, 7.0);
            if let Some(filter_control) = filter_control {
                controls = controls.child(filter_control);
            }
            if let Some(system_toggle) = system_toggle {
                controls = controls.child(system_toggle);
            }
            section = section.child(controls);
        }
    } else {
        let mut header = row()
            .w_full()
            .center_y()
            .flex_wrap()
            .gaps(6.0, 7.0)
            .selection_group(true)
            .child(selectable_section_label(k, "Comments"));
        if loading {
            header = header.child(Spinner::new().size(11.0).build(k));
        }
        if let Some(filter_control) = filter_control {
            header = header.child(filter_control);
        }
        header = header.child(el().grow(1.0));
        if let Some(system_toggle) = system_toggle {
            header = header.child(system_toggle);
        }
        if let Some(comment_button) = comment_button {
            header = header.child(comment_button);
        }
        section = section.child(header);
    }

    let Some(comments) = comments else {
        return section.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .key("pr-comments-loading")
                .child(Spinner::new().size(13.0).build(k))
                .child(selectable_text(
                    k,
                    text("Loading comments…")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                )),
        );
    };

    if let Some(composer) = &comments.composer
        && composer.reply.is_none()
    {
        section = section.child(pr_comment_composer(k, composer));
    }
    if let Some(error) = error {
        section = section.child(
            selectable_banner(
                k,
                Tone::Warning,
                "Comments could not be loaded",
                error,
                Some(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.reload_pr_comments())
                        .build(k)
                        .key("pr-comments-retry"),
                ),
            )
            .key("pr-comments-error"),
        );
    }

    if general_threads.is_empty() {
        if comments.loading && total == 0 {
            section = section.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .key("pr-comments-loading")
                    .child(Spinner::new().size(13.0).build(k))
                    .child(selectable_text(
                        k,
                        text("Loading comments…")
                            .font(k.ty.ui)
                            .color(k.c.text_muted),
                    )),
            );
        } else if !comments.loading && file_count == 0 {
            if filter != PrThreadFilter::All {
                let mut empty = row()
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .center_y()
                    .key("pr-comments-empty")
                    .child(
                        text(format!(
                            "No threads match {}. {} hidden by this filter.",
                            filter.label(),
                            counts_for_other_filters(filter_counts, filter)
                        ))
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                    );
                empty = empty.child(
                    text_action(k, "Show all", k.c.icon_accent, |s: &mut State| {
                        s.set_pr_thread_filter(PrThreadFilter::All)
                    })
                    .key("pr-thread-filter-show-all"),
                );
                section = section.child(empty);
            } else {
                section = section.child(selectable_text(
                    k,
                    text(if system_count > 0 && !show_system {
                        "No comments to show. Automatic activity is hidden."
                    } else {
                        "No pull request comments yet."
                    })
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .key("pr-comments-empty"),
                ));
            }
        }
    } else {
        section = section
            .child(pr_comment_group_header(k, "Pull request").key("pr-comments-group-general"));
        for thread in &general_threads {
            section = section.child(pr_thread_card(k, pr, comments, thread, links));
        }
    }

    if !file_groups.is_empty() {
        section = section
            .child(divider(k))
            .child(pr_comment_group_header(k, "File comments").key("pr-comments-group-files"));
        for (path, threads) in file_groups {
            section = section.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(6.0)
                    .center_y()
                    .selection_group(true)
                    .key(format!("pr-comments-file-{path}"))
                    .child(icon_el(&icons::FILE, 12.0, k.c.icon_faint))
                    .child(selectable_text(
                        k,
                        text(crate::comments::file_label(path))
                            .font(k.ty.small_medium)
                            .color(k.c.text_base)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate()
                            .help(path.to_string()),
                    )),
            );
            for thread in threads {
                section = section.child(pr_thread_card(k, pr, comments, thread, links));
            }
        }
    }

    if line_count > 0 {
        let label = format!(
            "{line_count} line {} also inline in the diff viewer.",
            if line_count == 1 {
                "comment stays"
            } else {
                "comments stay"
            }
        );
        let mut hint = row()
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .center_y()
            .key("pr-comments-line-hint")
            .child(
                text(label)
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            );
        let pr = pr.clone();
        hint = hint.child(
            text_action(k, "Open diff", k.c.text_muted, move |s: &mut State| {
                s.open_diff_view(&pr);
            })
            .key("pr-comments-open-diff"),
        );
        section = section.child(hint);
    }

    section
}

/// The compact All / Unresolved / Mine segmented filter shared by the Overview and the diff file
/// header. Counts describe the threads that pass each filter under the current system toggle.
pub(crate) fn pr_thread_filter_control(
    k: &Kit,
    counts: [usize; 3],
    active: PrThreadFilter,
    prefix: &str,
    compact: bool,
    on_select: impl Fn(&mut State, PrThreadFilter) + 'static,
) -> El {
    let on_select = Rc::new(on_select);
    let mut group = segmented_compact(k)
        .gap(1.0)
        .role("tablist")
        .label("Comment thread filter");
    for (index, filter) in PrThreadFilter::ALL.into_iter().enumerate() {
        let press = on_select.clone();
        let label = if compact {
            filter.label().to_string()
        } else {
            format!("{} {}", filter.label(), counts[index])
        };
        group = group.child(
            segment_button(
                k,
                label,
                filter == active,
                format!("{prefix}{}", filter.key()),
                move |s: &mut State| press(s, filter),
            )
            .help(format!(
                "{}: {} {}",
                filter.label(),
                counts[index],
                if counts[index] == 1 {
                    "thread"
                } else {
                    "threads"
                }
            )),
        );
    }
    group
}

fn counts_for_other_filters(counts: [usize; 3], active: PrThreadFilter) -> usize {
    let index = PrThreadFilter::ALL
        .iter()
        .position(|filter| *filter == active)
        .unwrap_or(0);
    counts[0].saturating_sub(counts[index])
}

fn pr_comment_group_header(k: &Kit, label: &str) -> El {
    row()
        .w_full()
        .gap(6.0)
        .center_y()
        .pt(2.0)
        .selection_group(true)
        .child(selectable_section_label(k, label))
}

fn pr_thread_card(
    k: &Kit,
    pr: &PullRequest,
    comments: &crate::state::PrComments,
    thread: &PrThread,
    links: &crate::prose::ProseLinks,
) -> El {
    let tone = super::diff::thread_status_tone(thread);
    let menu = comments.menu;
    let menu_open = menu.is_some_and(|menu| menu.is_thread(thread.id));
    let busy = comments.thread_busy == Some(thread.id);
    let collapsed = comments.collapsed_threads.contains(&thread.id);
    // Overview threads sit flat in the comments section: no extra inset card inside the
    // overview card. Only replies are nested, once, under a single thread indent line.
    let mut card = col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .key(format!("pr-comment-thread-{}", thread.id))
        .selection_group(true);

    let mut header = row().min_w(0.0).gap(6.0).center_y();
    if let Some(marker) = thread_status_marker(k, thread) {
        header = header.child(marker);
    }
    if let Some(scope) = pr_thread_scope(k, thread) {
        header = header.child(scope);
    }
    if thread.is_system() {
        header = header.child(
            selectable_text(k, text("System").font(k.ty.small).color(k.c.text_faint))
                .key(format!("pr-comment-system-{}", thread.id)),
        );
    }
    header = header.child(el().grow(1.0));
    if busy {
        header = header
            .key(format!("pr-comment-thread-busy-{}", thread.id))
            .child(Spinner::new().size(11.0).build(k))
            .child(text("Updating…").font(k.ty.small).color(k.c.text_faint));
    } else if !thread.is_system() {
        header = header.child(thread_menu_trigger(k, thread.id, menu_open));
    }
    let thread_id = thread.id;
    card = card.child(disclosure_header(
        k,
        format!("pr-thread-collapse-{thread_id}"),
        "Comment thread",
        !collapsed,
        "Collapse this comment thread",
        "Expand this comment thread",
        header,
        move |s: &mut State| s.toggle_pr_thread_collapsed(thread_id),
    ));
    if menu_open {
        card = card.child(pr_thread_overflow_menu(k, pr, thread));
    }
    if collapsed {
        // Lazy collapse: only the header and this one-line summary are built. Comment bodies,
        // avatars per reply, own-comment menus and reply metadata stay unmounted.
        card = card.child(thread_collapsed_summary(
            k,
            thread,
            false,
            format!("pr-comment-thread-collapsed-{}", thread.id),
        ));
        if !thread.is_system()
            && let Some((thread_id, error)) = &comments.thread_error
            && *thread_id == thread.id
        {
            card = card.child(selectable_text(
                k,
                text(error.clone())
                    .font(k.ty.small)
                    .color(k.c.danger.fg)
                    .w_full()
                    .wrap_anywhere()
                    .key(format!("pr-comment-thread-error-{}", thread.id)),
            ));
        }
        return card;
    }

    let editor = comments.comment_edit.as_ref();
    let mut replies: Vec<El> = Vec::new();
    for (index, comment) in thread.comments.iter().enumerate() {
        let body = comment.body();
        let own = !thread.is_system()
            && !comment.is_deleted
            && comment.authored_by(comments.me_unique.as_deref());
        let active_editor = editor.filter(|editor| editor.comment_id == comment.id);
        let comment_menu_open = menu.is_some_and(|menu| menu.is_comment(thread.id, comment.id));
        let mut meta = comment_meta_row(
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
            meta = meta.child(comment_menu_trigger(
                k,
                thread.id,
                comment.id,
                comment_menu_open,
            ));
        }
        let mut block = col().w_full().min_w(0.0).gap(3.0).child(meta);
        if comment_menu_open {
            block = block.child(pr_comment_overflow_menu(k, thread.id, comment.id));
        }
        if let Some(editor) = active_editor {
            if editor.delete {
                let thread_id = thread.id;
                let comment_id = comment.id;
                let busy = editor.busy;
                let mut confirm = row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .key(format!(
                        "pr-comment-delete-confirm-{}-{}",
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
                            .on_press(move |s: &mut State| {
                                s.submit_comment_edit(crate::state::CommentSurface::Detail)
                            })
                            .build(k)
                            .key(format!(
                                "pr-comment-delete-confirm-submit-{}-{}",
                                thread_id, comment_id
                            )),
                    )
                    .child(
                        Button::new("Cancel")
                            .variant(ButtonVariant::GhostMuted)
                            .control_size(ControlSize::Small)
                            .disabled(busy)
                            .on_press(move |s: &mut State| {
                                s.cancel_comment_edit(crate::state::CommentSurface::Detail);
                            })
                            .build(k)
                            .key(format!("pr-comment-cancel-{}-{}", thread_id, comment_id)),
                    );
                if let Some(error) = &editor.error {
                    confirm = confirm.child(
                        text(error.clone())
                            .font(k.ty.small)
                            .color(k.c.danger.fg)
                            .key(format!(
                                "pr-comment-edit-error-{}-{}",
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
                                .pr_comments
                                .as_mut()
                                .expect("pr comments")
                                .comment_edit
                                .as_mut()
                                .expect("comment editor")
                                .text
                        })
                        .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
                            if ev.key == rune::Key::Escape {
                                s.cancel_comment_edit(crate::state::CommentSurface::Detail);
                                true
                            } else {
                                false
                            }
                        })
                        .build(k)
                        .key(format!(
                            "pr-comment-edit-input-{}-{}",
                            thread.id, comment.id
                        ))
                        .on_mount(move |_: &mut State, tx: &mut rune::Tx| {
                            tx.focus(
                                format!("pr-comment-edit-input-{}-{}", thread_id, comment_id),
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
                            .on_press(move |s: &mut State| {
                                s.submit_comment_edit(crate::state::CommentSurface::Detail)
                            })
                            .build(k)
                            .key(format!("pr-comment-save-{}-{}", thread.id, comment.id)),
                    )
                    .child(
                        Button::new("Cancel")
                            .variant(ButtonVariant::GhostMuted)
                            .control_size(ControlSize::Small)
                            .disabled(busy)
                            .on_press(move |s: &mut State| {
                                s.cancel_comment_edit(crate::state::CommentSurface::Detail);
                            })
                            .build(k)
                            .key(format!("pr-comment-cancel-{}-{}", thread.id, comment.id)),
                    )
                    .child(el().grow(1.0));
                edit = edit.child(controls);
                if let Some(error) = &editor.error {
                    edit = edit.child(
                        text(error.clone())
                            .font(k.ty.small)
                            .color(k.c.danger.fg)
                            .w_full()
                            .wrap_anywhere()
                            .key(format!(
                                "pr-comment-edit-error-{}-{}",
                                thread.id, comment.id
                            )),
                    );
                }
                block = block.child(edit);
            }
        } else {
            block = block.child(comment_markdown_hiding_images(
                k,
                body,
                format!("pr-comment-body-{}-{}", thread.id, comment.id),
                links,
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

    if let Some(composer) = &comments.composer
        && composer
            .reply
            .as_ref()
            .is_some_and(|reply| reply.thread_id == thread.id)
    {
        card = card.child(pr_comment_composer(k, composer));
    }
    if !thread.is_system()
        && let Some((thread_id, error)) = &comments.thread_error
        && *thread_id == thread.id
    {
        card = card.child(selectable_text(
            k,
            text(error.clone())
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .w_full()
                .wrap_anywhere()
                .key(format!("pr-comment-thread-error-{}", thread.id)),
        ));
    }
    card
}

/// Author and relative time above a comment body. The avatar is small and the timestamp is faint
/// but carries the full Azure DevOps date in its tooltip. Callers append their own `⋯`.
pub(super) fn comment_meta_row(
    k: &Kit,
    comment: &PrThreadComment,
    avatar_size: f32,
    tone: Tone,
) -> El {
    let (relative, full) = comment_time(comment);
    let mut time_el = text(relative).font(k.ty.small).color(k.c.text_faint);
    if let Some(full) = full {
        time_el = time_el.help(full);
    }
    row()
        .w_full()
        .min_w(0.0)
        .gap(7.0)
        .center_y()
        .selection_group(true)
        .child(avatar(k, comment.author_initials(), avatar_size, tone))
        .child(selectable_text(
            k,
            text(comment.author_name())
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .max_w(240.0)
                .truncate(),
        ))
        .child(selectable_text(k, time_el))
        .child(el().grow(1.0))
}

/// "4h ago" plus the absolute timestamp shown on hover.
fn comment_time(comment: &PrThreadComment) -> (String, Option<String>) {
    let Some(raw) = comment.published_date() else {
        return ("—".into(), None);
    };
    let full = crate::model::parse_time(raw)
        .map(|time| time.format("%b %-d, %Y at %H:%M UTC").to_string());
    (relative_time(raw), full)
}

/// Resolved, closed and other settled threads keep a quiet label; active is the default and gets
/// no badge at all. System threads are labelled separately and never show a status.
pub(super) fn thread_status_marker(k: &Kit, thread: &PrThread) -> Option<El> {
    if thread.is_active() || thread.is_system() {
        return None;
    }
    let label = thread.status_label();
    let settled = matches!(
        label.to_ascii_lowercase().as_str(),
        "resolved" | "fixed" | "by design"
    );
    if settled {
        Some(
            row()
                .gap(4.0)
                .center_y()
                .child(icon_el(
                    &icons::CHECK,
                    11.0,
                    tone_fg(k, super::diff::thread_status_tone(thread)),
                ))
                .child(selectable_text(
                    k,
                    text(label).font(k.ty.small).color(k.c.text_muted),
                )),
        )
    } else {
        Some(selectable_text(
            k,
            text(label).font(k.ty.small).color(k.c.text_faint),
        ))
    }
}

/// The thread's scope, printed once in the header. PR-level threads omit it because the section
/// already says "Pull request"; file and line threads get one compact label.
fn pr_thread_scope(k: &Kit, thread: &PrThread) -> Option<El> {
    let label = if let Some(anchor) = thread.anchor() {
        if anchor.end_line > anchor.line {
            format!("Lines {}–{}", anchor.line, anchor.end_line)
        } else if anchor.side == crate::comments::CommentSide::Left {
            format!("Old line {}", anchor.line)
        } else {
            format!("Line {}", anchor.line)
        }
    } else if thread.is_file_level() {
        "File".to_string()
    } else {
        return None;
    };
    let help = match thread.path() {
        Some(path) => format!("{label} in {path}"),
        None => label.clone(),
    };
    Some(selectable_text(
        k,
        text(label)
            .font(k.ty.small)
            .color(k.c.text_faint)
            .help(help),
    ))
}

/// The thread header's one overflow trigger. It stays faint but present at rest and strengthens on
/// hover, focus or while open without changing size.
fn thread_menu_trigger(k: &Kit, thread_id: i64, open: bool) -> El {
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
            s.toggle_pr_thread_menu(thread_id);
            tx.instant();
        })
        .build(k)
        .key(format!("pr-thread-menu-{thread_id}"))
}

/// The whole visible card for a collapsed thread: first author, relative time, comment count and
/// one plain-text excerpt. It never builds a Markdown body or any per-comment control.
pub(super) fn thread_collapsed_summary(
    k: &Kit,
    thread: &PrThread,
    compact: bool,
    key: String,
) -> El {
    let first = thread.comments.first();
    let count = thread.comments.len();
    let author = first
        .map(|comment| comment.author_name())
        .unwrap_or_else(|| "—".into());
    let (relative, full) = first.map(comment_time).unwrap_or(("—".into(), None));
    let body = first.map(|comment| comment.body()).unwrap_or_default();
    let excerpt = comment_excerpt(body, if compact { 80 } else { 140 });
    let mut time_el = text(relative).font(k.ty.small).color(k.c.text_faint);
    if let Some(full) = full {
        time_el = time_el.help(full);
    }
    let meta = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(selectable_text(
            k,
            text(author)
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .max_w(160.0)
                .truncate(),
        ))
        .child(selectable_text(k, time_el))
        .child(selectable_text(
            k,
            text(format!(
                "{count} comment{}",
                if count == 1 { "" } else { "s" }
            ))
            .font(k.ty.small)
            .color(k.c.text_faint),
        ))
        .child(el().grow(1.0));
    let mut summary = col().w_full().min_w(0.0).gap(2.0).key(key).child(meta);
    if !excerpt.is_empty() {
        summary = summary.child(
            text(excerpt)
                .font(if compact { k.ty.small } else { k.ty.text_small })
                .color(k.c.text_muted)
                .w_full()
                .min_w(0.0)
                .truncate()
                .help(body.to_string()),
        );
    }
    summary
}

/// A bounded plain-text excerpt for collapsed cards. No Markdown is parsed or laid out.
pub(super) fn comment_excerpt(body: &str, limit: usize) -> String {
    let mut chars = body.trim().chars();
    let excerpt = chars.by_ref().take(limit).collect::<String>();
    if chars.next().is_some() {
        format!("{}…", excerpt.trim_end())
    } else {
        excerpt
    }
}

fn pr_thread_overflow_menu(k: &Kit, pr: &PullRequest, thread: &PrThread) -> El {
    let mut menu = row()
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .center_y()
        .pt(1.0)
        .key(format!("pr-thread-menu-panel-{}", thread.id))
        .child(el().grow(1.0));
    if thread.reply_parent().is_some() {
        let thread_id = thread.id;
        menu = menu.child(
            text_action_tx(
                k,
                "Reply",
                k.c.text_accent,
                move |s: &mut State, tx: &mut rune::Tx| {
                    s.start_pr_reply(thread_id);
                    tx.instant();
                },
            )
            .key(format!("pr-thread-menu-reply-{}", thread.id))
            .help("Reply to this comment thread"),
        );
    }
    if thread.is_active() {
        menu = menu
            .child(pr_thread_status_menu_action(
                k,
                thread.id,
                ThreadStatus::Fixed,
            ))
            .child(pr_thread_status_menu_action(
                k,
                thread.id,
                ThreadStatus::Closed,
            ));
    } else if thread.status_is("closed") {
        menu = menu.child(pr_thread_status_menu_action(
            k,
            thread.id,
            ThreadStatus::Active,
        ));
    } else {
        menu = menu
            .child(pr_thread_status_menu_action(
                k,
                thread.id,
                ThreadStatus::Active,
            ))
            .child(pr_thread_status_menu_action(
                k,
                thread.id,
                ThreadStatus::Closed,
            ));
    }
    if thread.path().is_some() {
        let pr = pr.clone();
        let thread_id = thread.id;
        menu = menu.child(
            text_action(k, "Open in diff", k.c.text_muted, move |s: &mut State| {
                s.open_thread_in_diff(&pr, thread_id);
            })
            .key(format!("pr-thread-menu-jump-{}", thread.id))
            .help("Open the referenced file in the pull request diff"),
        );
    }
    menu
}

fn pr_thread_status_menu_action(k: &Kit, thread_id: i64, status: ThreadStatus) -> El {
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
            s.set_pr_thread_status(thread_id, status);
            tx.instant();
        },
    )
    .key(format!(
        "pr-thread-menu-{}-{thread_id}",
        status.action_key()
    ))
    .help(format!(
        "{} this comment thread on Azure DevOps (status: {})",
        status.action_label(),
        status.as_str()
    ))
}

/// The signed-in author's own comment keeps a quiet `⋯` for Edit and Delete. The inline editor
/// and confirmation below are unchanged.
fn comment_menu_trigger(k: &Kit, thread_id: i64, comment_id: i64, open: bool) -> El {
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
            s.toggle_pr_comment_menu(thread_id, comment_id);
            tx.instant();
        })
        .build(k)
        .key(format!("pr-comment-menu-{thread_id}-{comment_id}"))
}

fn pr_comment_overflow_menu(k: &Kit, thread_id: i64, comment_id: i64) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .center_y()
        .pt(1.0)
        .key(format!("pr-comment-menu-panel-{thread_id}-{comment_id}"))
        .child(el().grow(1.0))
        .child(
            text_action_tx(
                k,
                "Edit",
                k.c.text_muted,
                move |s: &mut State, tx: &mut rune::Tx| {
                    s.begin_comment_edit(
                        crate::state::CommentSurface::Detail,
                        thread_id,
                        comment_id,
                        false,
                    );
                    tx.instant();
                },
            )
            .key(format!("pr-comment-menu-edit-{thread_id}-{comment_id}"))
            .help("Edit your comment"),
        )
        .child(
            text_action_tx(
                k,
                "Delete",
                k.c.danger.fg,
                move |s: &mut State, tx: &mut rune::Tx| {
                    s.begin_comment_edit(
                        crate::state::CommentSurface::Detail,
                        thread_id,
                        comment_id,
                        true,
                    );
                    tx.instant();
                },
            )
            .key(format!("pr-comment-menu-delete-{thread_id}-{comment_id}"))
            .help("Delete your comment"),
        )
}

fn pr_comment_composer(k: &Kit, composer: &CommentComposer) -> El {
    let scope_label = composer.scope_label();
    let placeholder = composer.placeholder();
    let mut body = col()
        .key("pr-comment-composer")
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(6.0)
        .radius(k.radius.sm)
        .fill(k.c.layer_01)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    text(scope_label.clone())
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted)
                        .truncate()
                        .help(scope_label),
                )
                .child(el().grow(1.0)),
        );
    if let Some(reply) = &composer.reply {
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
            .rows(3)
            .max_height(160.0)
            .width(None)
            .reveal_caret_on_focus(true)
            .disabled(composer.posting)
            .on_edit(|s: &mut State| {
                &mut s
                    .pr_comments
                    .as_mut()
                    .expect("pr comments")
                    .composer
                    .as_mut()
                    .expect("composer")
                    .text
            })
            .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
                mention_input_key(s, ev, MentionSurface::Detail)
            })
            .on_submit(|s: &mut State, _: &mut rune::Tx| s.submit_pr_comment())
            .build(k)
            .key("pr-comment-input")
            .on_mount(|_: &mut State, tx: &mut rune::Tx| tx.focus("pr-comment-input", false)),
    );
    let mention_open = composer.mention.open;
    if mention_open {
        body = body.child(mention_results(
            k,
            &composer.mention,
            MentionSurface::Detail,
        ));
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
            .on_press(|s: &mut State| s.submit_pr_comment())
            .build(k)
            .key("pr-comment-submit"),
        )
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(composer.posting)
                .on_press(|s: &mut State| {
                    s.cancel_pr_comment();
                })
                .build(k)
                .key("pr-comment-cancel"),
        )
        .child(el().grow(1.0));
    if composer.posting {
        actions = actions.child(Spinner::new().size(12.0).build(k)).child(
            text("Posting to Azure DevOps…")
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    } else {
        actions = actions.child(text("⌘↵ to post").font(k.ty.small).color(k.c.text_faint));
    }
    body.child(actions)
}

fn pr_detail_card(
    s: &State,
    k: &Kit,
    pr: &PullRequest,
    show_checks: bool,
    narrow_comments: bool,
) -> El {
    let prose_links = s.prose_links_for_pr(pr);
    let mut card = focus_list(
        padded_card(k).w_full().gap(12.0).key("pr-detail"),
        "Pull request overview",
    );
    let mut description = col().w_full().gap(6.0).child(disclosure_header(
        k,
        "pr-description-toggle",
        "Description",
        s.pr_description_open,
        "Collapse description",
        "Expand description",
        row()
            .gap(6.0)
            .center_y()
            .selection_group(true)
            .child(selectable_section_label(k, "Description")),
        |s: &mut State| s.pr_description_open = !s.pr_description_open,
    ));
    if s.pr_description_open {
        let description_text = plain_description(&pr.description);
        if description_text.is_empty() {
            description = description.child(selectable_text(
                k,
                text("No description.").font(k.ty.ui).color(k.c.text_muted),
            ));
        } else {
            let description_key = format!("pr-description-{}", pr.id);
            let body = prose_selection(
                crate::prose::styled_hiding_images(
                    k,
                    description_text.clone(),
                    &prose_links,
                    &description_key,
                )
                .selectable(true)
                .on_link_tx(open_prose_link)
                .build(k)
                .w_full()
                .key(description_key),
            );
            description = description.child(
                col()
                    .w_full()
                    .max_h(240.0)
                    .scroll(ScrollSpec::default())
                    .child(body)
                    .scroll_bar(k),
            );
        }
    }
    card = card.child(description);

    card = card.child(divider(k));
    card = card.child(pr_comments_section(s, k, pr, &prose_links, narrow_comments));

    if show_checks {
        card = card.child(divider(k));
        card = card.child(checks_panel(s, k, pr));
    }
    card
}

/// Reviewer approvals belong to the same readiness story as policy checks, so they render inside
/// the Checks & policies card instead of as a separate block in the description card.
fn reviewers_section(s: &State, k: &Kit, pr: &PullRequest) -> El {
    let summary = pr.review_summary();
    let tone = review_summary_tone(&summary);
    let mut section = col()
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .key("pr-checks-reviewers");
    let mut header = row()
        .w_full()
        .min_w(0.0)
        .center_y()
        .gap(6.0)
        .child(selectable_section_label(k, "Reviewers"))
        .child(el().grow(1.0));
    if summary.total > 0 {
        let color = if tone == Tone::Muted {
            k.c.text_faint
        } else {
            tone_fg(k, tone)
        };
        header = header.child(
            text(summary.label())
                .font(k.ty.small)
                .color(color)
                .key("pr-reviewers-summary")
                .help(summary.help()),
        );
    }
    section = section.child(header);
    let waiting: Vec<&str> = pr
        .reviewers
        .iter()
        .filter(|reviewer| reviewer.required && !reviewer.approved() && !reviewer.rejected())
        .map(|reviewer| reviewer.name.as_str())
        .collect();
    if !waiting.is_empty() {
        let waiting_label = format!("Waiting on {}", join_names(&waiting));
        section = section.child(selectable_text(
            k,
            text(waiting_label.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .wrap_anywhere()
                .help(waiting_label)
                .key("pr-reviewers-waiting"),
        ));
    }
    let rejected: Vec<&str> = pr
        .reviewers
        .iter()
        .filter(|reviewer| reviewer.required && reviewer.rejected())
        .map(|reviewer| reviewer.name.as_str())
        .collect();
    if !rejected.is_empty() {
        let rejected_label = format!("Required reviewer rejected: {}", join_names(&rejected));
        section = section.child(selectable_text(
            k,
            text(rejected_label.clone())
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .w_full()
                .wrap_anywhere()
                .help(rejected_label)
                .key("pr-reviewers-rejected"),
        ));
    }
    if pr.reviewers.is_empty() {
        return section.child(selectable_text(
            k,
            text("No reviewers assigned.")
                .font(k.ty.ui)
                .color(k.c.text_muted),
        ));
    }
    let mut reviewers = col().w_full().min_w(0.0).gap(2.0);
    for (index, reviewer) in pr.reviewers.iter().enumerate() {
        reviewers = reviewers.child(reviewer_row(s, k, &pr.org_url, reviewer, index));
    }
    section.child(reviewers)
}

/// Member summary for one group reviewer. Loading, unavailable and empty states stay plain muted
/// text; the full member list or error detail lives in the tooltip.
pub(super) fn group_members_summary(
    s: &State,
    org_url: &str,
    reviewer: &crate::model::Reviewer,
) -> (String, String) {
    let Some(entry) = s.reviewer_group_entry(org_url, reviewer) else {
        return (
            "Members not loaded".into(),
            "Group members load when this pull request opens.".into(),
        );
    };
    if entry.loading {
        return (
            "Loading members…".into(),
            "Loading group members from Azure DevOps.".into(),
        );
    }
    if let Some(error) = &entry.error {
        return ("Could not load members".into(), error.clone());
    }
    if !entry.loaded {
        return (
            "Members not loaded".into(),
            "Group members have not been loaded yet.".into(),
        );
    }
    let names: Vec<String> = entry
        .members
        .iter()
        .map(crate::model::GroupMember::label)
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .collect();
    if names.is_empty() {
        return (
            "No members".into(),
            "Azure DevOps returned no members for this group.".into(),
        );
    }
    let count = names.len();
    let count_label = if count == 1 {
        "1 member".to_string()
    } else {
        format!("{count} members")
    };
    let full = names.join(", ");
    let summary = if count <= 3 {
        format!("{count_label}: {full}")
    } else {
        format!(
            "{count_label}: {}, +{} more",
            names[..3].join(", "),
            count - 3
        )
    };
    (summary, full)
}

pub(super) fn reviewer_key_part(reviewer: &crate::model::Reviewer) -> String {
    let unique = reviewer.unique_name.trim();
    if !unique.is_empty() {
        return unique.to_string();
    }
    let id = reviewer.id.trim();
    if !id.is_empty() {
        return id.to_string();
    }
    reviewer.descriptor.trim().to_string()
}

fn open_in_ado_button(k: &Kit, pr: &PullRequest) -> El {
    Button::new("Azure DevOps")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .icon(&icons::EXTERNAL)
        .help("Open this pull request in Azure DevOps in the default browser")
        .disabled(pr.web_url.is_empty())
        .on_press({
            let url = pr.web_url.clone();
            move |_: &mut State, tx: &mut rune::Tx| {
                open_external(tx, &url);
            }
        })
        .build(k)
        .key("pr-open-ado")
}

fn policy_action_key(prefix: &str, policy: &Policy) -> String {
    let id = if policy.evaluation_id.is_empty() {
        policy.build_id.unwrap_or_default().to_string()
    } else {
        policy.evaluation_id.clone()
    };
    format!("{prefix}-{id}")
}

/// Stable keys for a policy row. Action keys only exist for policies with an evaluation or
/// build id; rows also include policies that have neither, so the row index keeps their
/// sibling keys unique.
fn policy_row_key(policy: &Policy, index: usize) -> String {
    if !policy.evaluation_id.trim().is_empty() {
        format!("policy-{}", policy.evaluation_id)
    } else if let Some(build_id) = policy.build_id.filter(|id| *id > 0) {
        format!("policy-{build_id}")
    } else {
        format!("policy-row-{index}")
    }
}

fn checks_panel(s: &State, k: &Kit, pr: &PullRequest) -> El {
    let mut panel = col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .key("pr-checks-panel")
        .selection_group(true);
    let policies = s
        .pr_detail
        .as_ref()
        .filter(|detail| detail.key == pr.key())
        .map(|detail| detail.policies.as_slice())
        .unwrap_or(&[]);
    let failed = policies.iter().filter(|policy| policy.failed()).count();
    let mut header_row = row()
        .key("pr-checks-summary-detail")
        .w_full()
        .min_w(0.0)
        .center_y()
        .child(
            selectable_section_label(k, "Checks & policies")
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    if failed > 0 && pr.is_active() && policies.iter().any(|policy| policy.can_rerun()) {
        let failed_busy = policies
            .iter()
            .filter(|policy| policy.can_rerun())
            .any(|policy| s.policy_rerun_busy(policy));
        if failed_busy {
            header_row = header_row.child(
                row()
                    .gap(4.0)
                    .center_y()
                    .child(Spinner::new().size(11.0).build(k))
                    .child(selectable_text(
                        k,
                        text("Re-running").font(k.ty.small).color(k.c.text_muted),
                    )),
            );
        } else {
            let pr_for_rerun = pr.clone();
            header_row = header_row.child(
                text_action(k, "Re-run failed", k.c.text_muted, move |s: &mut State| {
                    s.rerun_failed_policies(&pr_for_rerun);
                })
                .key("pr-rerun-failed"),
            );
        }
    }
    header_row = header_row.child(
        match s.pr_detail.as_ref().filter(|detail| detail.key == pr.key()) {
            Some(detail) if detail.loading => Spinner::new().size(12.0).build(k),
            _ => el(),
        },
    );
    let header = col().w_full().min_w(0.0).gap(2.0).child(header_row);
    panel = panel.child(header);
    match s.pr_detail.as_ref().filter(|detail| detail.key == pr.key()) {
        Some(detail) if detail.loading && detail.policies.is_empty() => {
            panel = panel.child(
                col()
                    .w_full()
                    .gap(8.0)
                    .role("status")
                    .label("Loading policy evaluations…")
                    .help("Loading policy evaluations…")
                    .child(skeleton_lines(k, &[0.46, 0.68])),
            );
        }
        Some(detail) => {
            if let Some(error) = &detail.error {
                panel = panel.child(selectable_banner(
                    k,
                    Tone::Warning,
                    "Policies unavailable",
                    error,
                    None,
                ));
            }
            if detail.policies.is_empty() && detail.error.is_none() {
                panel = panel.child(selectable_text(
                    k,
                    text("No policies reported for this pull request.")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                ));
            }
            for (policy_index, policy) in detail.policies.iter().enumerate() {
                let tone = if policy.failed() {
                    Tone::Danger
                } else if policy.passed() {
                    Tone::Success
                } else if policy.running() {
                    Tone::Info
                } else {
                    Tone::Muted
                };
                let mut actions = row().gap(2.0).center_y();
                if policy.is_build()
                    && let Some(build_id) = policy.build_id.filter(|id| *id > 0)
                {
                    let pr_for_run = pr.clone();
                    let policy_for_run = policy.clone();
                    actions = actions.child(
                        IconButton::new(&icons::PIPELINE)
                            .variant(IconButtonVariant::GhostMuted)
                            .control_size(ControlSize::Small)
                            .help(format!("Open build run #{build_id} in DevBridge"))
                            .on_press(move |s: &mut State| {
                                s.open_policy_run(&pr_for_run, &policy_for_run)
                            })
                            .build(k)
                            .focusable(false)
                            .preserve_focus_on_press(true)
                            .key(policy_action_key("policy-open-run", policy)),
                    );
                }
                if policy.can_rerun() && pr.is_active() {
                    let key = policy_action_key("policy-rerun", policy);
                    if s.policy_rerun_busy(policy) {
                        actions = actions.child(
                            k.interactive(
                                el().size(24.0, 24.0)
                                    .center()
                                    .radius(k.radius.sm)
                                    .child(Spinner::new().size(12.0).build(k)),
                            )
                            .preserve_focus_on_press(true)
                            .key(key)
                            .help("Re-running this policy evaluation…")
                            .on_press(|_: &mut State| {}),
                        );
                    } else {
                        let pr_for_rerun = pr.clone();
                        let policy_for_rerun = policy.clone();
                        actions = actions.child(
                            IconButton::new(&icons::REFRESH)
                                .variant(IconButtonVariant::GhostMuted)
                                .control_size(ControlSize::Small)
                                .help("Re-run this failed policy evaluation")
                                .on_press(move |s: &mut State| {
                                    s.requeue_policy(&pr_for_rerun, &policy_for_rerun)
                                })
                                .build(k)
                                .focusable(false)
                                .preserve_focus_on_press(true)
                                .key(key),
                        );
                    }
                }
                let policy_row_key = policy_row_key(policy, policy_index);
                let mut row_el = col()
                    .w_full()
                    .min_w(0.0)
                    .gap(2.0)
                    .key(format!("pr-{policy_row_key}"))
                    .child(
                        row()
                            .w_full()
                            .min_w(0.0)
                            .gap(7.0)
                            .center_y()
                            .child(dot(k, tone, 6.0))
                            .child(selectable_text(
                                k,
                                text(policy.name.clone())
                                    .font(k.ty.ui)
                                    .color(k.c.text_base)
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .truncate()
                                    .help(policy.name.clone())
                                    .key(format!("pr-{policy_row_key}-name")),
                            ))
                            .child(actions.key(format!("pr-{policy_row_key}-actions")))
                            .child(
                                status_text(
                                    k,
                                    if policy.failed() {
                                        "Rejected"
                                    } else if policy.passed() {
                                        "Approved"
                                    } else if policy.running() {
                                        "Pending"
                                    } else {
                                        "Not run"
                                    },
                                    tone,
                                    true,
                                )
                                .key(format!("pr-{policy_row_key}-status")),
                            ),
                    );
                if let Some(error) = s.policy_rerun_error(policy) {
                    row_el = row_el.child(selectable_text(
                        k,
                        text(error.to_string())
                            .font(k.ty.small)
                            .color(k.c.danger.fg)
                            .key(policy_action_key("policy-rerun-error", policy)),
                    ));
                }
                panel = panel.child(row_el);
            }
        }
        None => {}
    }
    panel = panel.child(divider(k));
    panel = panel.child(reviewers_section(s, k, pr));
    if !pr.web_url.is_empty() {
        panel = panel.child(
            row().w_full().child(el().grow(1.0)).child(
                text_action_tx(k, "View checks in Azure DevOps", k.c.text_muted, {
                    let url = pr.web_url.clone();
                    move |_: &mut State, tx: &mut rune::Tx| {
                        open_external(tx, &url);
                    }
                })
                .key("pr-view-checks"),
            ),
        );
    }
    panel
}

fn review_rail(s: &State, k: &Kit, pr: &PullRequest) -> El {
    padded_card(k)
        .w_full()
        .gap(10.0)
        .key("pr-review-rail")
        .child(checks_panel(s, k, pr))
}

/// The lifecycle badge in the detail header. Draft is carried by the separate merge badge, so
/// a draft PR still reads as Open rather than showing the same label twice.
fn detail_state_label(pr: &PullRequest) -> &'static str {
    if pr.is_merged() {
        "Merged"
    } else if pr.is_active() {
        "Open"
    } else {
        "Closed"
    }
}

fn detail_state_tone(pr: &PullRequest) -> Tone {
    if pr.is_merged() {
        Tone::Success
    } else if pr.is_active() {
        Tone::Accent
    } else {
        Tone::Muted
    }
}

fn merge_status(k: &Kit, pr: &PullRequest, copyable: bool) -> Option<El> {
    pr.is_active().then(|| {
        let label = pr.merge_label();
        let tone = match label {
            "Mergeable" => Tone::Success,
            "Conflicts" => Tone::Warning,
            "Blocked by policy" | "Merge blocked" => Tone::Danger,
            "Merge status pending" => Tone::Info,
            _ => Tone::Muted,
        };
        status_text(k, label, tone, copyable)
    })
}

pub(crate) fn vote_summary(vote: i32) -> (&'static str, Tone) {
    match vote {
        10 => ("Approved", Tone::Success),
        5 => ("Approved with suggestions", Tone::Success),
        -5 => ("Waiting for author", Tone::Warning),
        -10 => ("Rejected", Tone::Danger),
        _ => ("No vote", Tone::Muted),
    }
}

/// The signed-in user's review state including Azure DevOps' `isReapprove` flag: an approval
/// that must be refreshed is shown as Reapprove instead of the stale approved label.
pub(crate) fn vote_state_summary(vote: i32, reapprove: bool) -> (&'static str, Tone) {
    if reapprove && vote >= 5 {
        ("Reapprove", Tone::Warning)
    } else {
        vote_summary(vote)
    }
}

fn plain_description(value: &str) -> String {
    value
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_string()
}

fn jira_detail_card(s: &State, k: &Kit, pr: &PullRequest, compact: bool) -> El {
    let keys = s.linked_jira_keys(pr);
    let open = s.jira_detail_open;
    let loading = keys.iter().any(|key| s.jira_loading.contains(key));
    let mut card = padded_card(k)
        .w_full()
        .gap(8.0)
        .key("jira-detail")
        .selection_group(true);
    let mut header = row()
        .min_w(0.0)
        .gap(7.0)
        .center_y()
        .child(icon_el(&icons::JIRA, 13.0, k.c.icon_muted))
        .child(selectable_text(k, card_title(k, "Linked Jira issues")).grow(1.0));
    if loading {
        header = header.child(Spinner::new().size(11.0).build(k));
    }
    header = header.child(if s.jira_link.open {
        k.interactive(
            el().size(20.0, 20.0)
                .center()
                .radius(k.radius.sm)
                .child(icon_el(&icons::CLOSE, 14.0, k.c.icon_muted)),
        )
        .help("Hide the Jira issue search")
        .on_press(|s: &mut State| s.close_jira_link_search())
        .key("jira-link-close")
    } else {
        k.interactive(
            el().size(20.0, 20.0)
                .center()
                .radius(k.radius.sm)
                .child(icon_el(&icons::SEARCH, 14.0, k.c.icon_muted)),
        )
        .help("Link an existing Jira issue")
        .on_press(|s: &mut State, tx: &mut rune::Tx| {
            s.open_jira_link_search();
            tx.focus_when_shown("jira-link-search", false);
        })
        .key("jira-link-open")
    });
    if s.jira_create.is_none() {
        header = header.child(
            icon_action(
                k,
                &icons::PLUS,
                14.0,
                k.c.icon_muted,
                "Create a new Jira issue and link it to this pull request",
                |s: &mut State| s.open_jira_create_form(),
            )
            .key("jira-create-open"),
        );
    }
    card = card.child(disclosure_header(
        k,
        "jira-detail-toggle",
        "Linked Jira issues",
        open,
        "Collapse linked Jira issues",
        "Expand linked Jira issues",
        header,
        |s: &mut State| {
            s.jira_detail_open = !s.jira_detail_open;
            s.close_jira_issue_menu();
        },
    ));

    if let Some(report) = s
        .jira_followup_report
        .as_ref()
        .filter(|report| report.pr_key == pr.key())
    {
        card = card.child(jira_followup_report_banner(k, report));
    }

    if !open {
        let mut summary = row()
            .w_full()
            .gap(5.0)
            .center_y()
            .key("jira-detail-summary");
        if keys.is_empty() {
            summary = summary.child(selectable_text(
                k,
                text("No linked Jira issues")
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            ));
        } else {
            for key in keys.iter().take(3) {
                summary = summary.child(jira_badge(s, k, key));
            }
            if keys.len() > 3 {
                summary = summary.child(selectable_text(
                    k,
                    text(format!("+{}", keys.len() - 3))
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ));
            }
        }
        return card.child(summary);
    }

    if let Some(error) = &s.jira_error {
        card = card.child(
            selectable_banner(
                k,
                Tone::Warning,
                "Jira issues could not be loaded",
                error,
                Some(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.reload_jira_pr())
                        .build(k)
                        .key("jira-issues-retry"),
                ),
            )
            .key("jira-issues-error"),
        );
    }

    if s.jira_link.open {
        card = card.child(jira_link_search(s, k, pr, &keys));
    }

    if let Some(error) = &s.jira_unlink_error {
        card = card.child(
            selectable_banner(
                k,
                Tone::Danger,
                "Could not update the pull request title",
                error,
                None,
            )
            .key("jira-link-error"),
        );
    }
    if let Some(notice) = &s.jira_link_notice {
        card = card.child(
            selectable_banner(k, Tone::Success, "Jira updated", notice, None)
                .key("jira-link-success"),
        );
    }

    if keys.is_empty() {
        return card.child(
            col()
                .w_full()
                .gap(2.0)
                .key("jira-issues-empty")
                .child(selectable_text(
                    k,
                    text("No linked Jira issues.")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                ))
                .child(selectable_text(
                    k,
                    text("Link an issue above, create one, or add its key to the pull request title or branch.")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .wrap_anywhere(),
                )),
        );
    }

    let mut list = col().w_full().gap(6.0).key("jira-issues-list");
    for key in &keys {
        list = list.child(jira_issue_row(s, k, pr, key, compact));
    }
    card.child(list)
}

/// The persistent in-memory outcome of an explicit Jira completion follow-up. Shown in the
/// linked-issues card for the PR it belongs to; a running report has no actions, and failures
/// offer a Retry that re-runs only failed actions plus a Dismiss. It never writes from render.
fn jira_followup_report_banner(k: &Kit, report: &crate::state::JiraFollowupReport) -> El {
    let tone = if report.running {
        Tone::Info
    } else if report.has_failures() {
        Tone::Danger
    } else {
        Tone::Success
    };
    let title = if report.running {
        "Jira follow-up in progress"
    } else if report.has_failures() {
        "Jira follow-up needs attention"
    } else {
        "Jira follow-up complete"
    };
    let lines = report.detail_lines();
    let body = if lines.is_empty() {
        if report.running {
            "Updating Jira issues after the pull request succeeded…".to_string()
        } else {
            "Jira follow-up finished.".to_string()
        }
    } else {
        lines.join("\n")
    };
    let action = if report.running {
        None
    } else {
        let mut actions = row().gap(6.0).center_y();
        if report.retry_plan().is_some() {
            actions = actions.child(
                Button::new("Retry failed")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| s.retry_jira_followup())
                    .build(k)
                    .key("jira-followup-report-retry"),
            );
        }
        actions = actions.child(
            Button::new("Dismiss")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State| s.dismiss_jira_followup_report())
                .build(k)
                .key("jira-followup-report-dismiss"),
        );
        Some(actions)
    };
    selectable_banner(k, tone, title, &body, action).key("jira-followup-report")
}

fn jira_link_search(s: &State, k: &Kit, pr: &PullRequest, linked: &[String]) -> El {
    let link = &s.jira_link;
    let busy = link.busy;
    let mut block = col().w_full().gap(6.0).key("jira-link-inline");
    block = block.child(
        TextInput::new(&link.query)
            .label("Search Jira issues")
            .placeholder("Search by key or summary")
            .width(None)
            .disabled(busy)
            .on_edit(|s: &mut State| {
                s.jira_link_query_changed();
                &mut s.jira_link.query
            })
            .on_submit(|s: &mut State, _| s.search_jira_link_now())
            .build(k)
            .w_full()
            .key("jira-link-search")
            .help("Searches as you type. Press Enter to search now."),
    );
    if let Some(error) = &link.error {
        block = block.child(
            banner(k, Tone::Warning, "Jira link failed", error, None).key("jira-link-search-error"),
        );
    }
    if link.loading {
        block = block.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .key("jira-link-loading")
                .child(Spinner::new().size(12.0).build(k))
                .child(selectable_text(
                    k,
                    text("Searching Jira…").font(k.ty.ui).color(k.c.text_muted),
                )),
        );
    } else {
        let unlinked: Vec<&JiraIssue> = link
            .results
            .iter()
            .filter(|issue| !linked.iter().any(|key| key == &issue.key))
            .take(crate::state::JIRA_LINK_RESULT_LIMIT)
            .collect();
        if !unlinked.is_empty() {
            let mut results = col().w_full().gap(4.0).key("jira-link-results");
            for issue in unlinked {
                let tone = jira_tone(issue);
                let summary = if issue.summary.trim().is_empty() {
                    "No summary".to_string()
                } else {
                    issue.summary.clone()
                };
                let issue_key = issue.key.clone();
                let title_preview = s.jira_title_with_issue(pr, issue);
                let link_help = format!(
                    "Link {issue_key} and update the pull request title to: {title_preview}"
                );
                let mut item = col()
                    .w_full()
                    .gap(4.0)
                    .padding(8.0)
                    .radius(k.radius.md)
                    .fill(k.c.layer_01)
                    .key(format!("jira-link-result-{}", issue_key))
                    .child(
                        row()
                            .w_full()
                            .gap(6.0)
                            .center_y()
                            .child(status_text(k, &issue_key, tone, false))
                            .child(
                                text(summary.clone())
                                    .font(k.ty.ui)
                                    .color(k.c.text_base)
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .truncate()
                                    .help(summary),
                            )
                            .child(
                                if busy && link.busy_key.as_deref() == Some(issue_key.as_str()) {
                                    Spinner::new().size(12.0).build(k)
                                } else {
                                    text("Link")
                                        .font(k.ty.small_medium)
                                        .color(k.c.text_accent)
                                        .help(link_help.clone())
                                },
                            ),
                    )
                    .child(
                        row()
                            .w_full()
                            .gap(6.0)
                            .center_y()
                            .child(
                                text(issue.issue_type.clone())
                                    .font(k.ty.small)
                                    .color(k.c.text_muted),
                            )
                            .child(
                                status_text(k, &jira_status_label(issue), jira_tone(issue), false)
                                    .key(format!("jira-link-status-{}", issue.key)),
                            ),
                    );
                if !busy {
                    let issue = issue.clone();
                    item = k
                        .interactive(item)
                        .on_press(move |s: &mut State| s.select_jira_link_result(&issue))
                        .help(link_help);
                } else {
                    item = item.opacity(0.6);
                }
                results = results.child(item);
            }
            block = block.child(
                col()
                    .w_full()
                    .max_h(280.0)
                    .scroll(ScrollSpec::default())
                    .key("jira-link-results-scroll")
                    .child(results)
                    .scroll_bar(k),
            );
        } else if !link.results.is_empty() {
            block = block.child(selectable_text(
                k,
                text("All matching Jira issues are already linked.")
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .key("jira-link-all-linked"),
            ));
        } else if !link.query.text.trim().is_empty() {
            block = block.child(selectable_text(
                k,
                text("No matching Jira issues.")
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .key("jira-link-empty"),
            ));
        }
    }
    block
}

/// The Jira create form is a modal so the linked-issues card can keep its inline search and
/// issue list visible while the user composes a new ticket.
pub(super) fn jira_create_modal(s: &State, k: &Kit, layers: &mut Vec<El>) -> El {
    let Some(form) = &s.jira_create else {
        return el();
    };
    let busy = form.busy;
    let mut content =
        col()
            .w_full()
            .gap(12.0)
            .key("jira-create-form")
            .child(super::overlays::modal_header(
                k,
                "New Jira issue",
                "Creates the issue in Jira and links it to this pull request.",
                "jira-create-close",
                |s: &mut State| s.close_jira_create_form(),
            ));
    if let Some(error) = &form.error {
        content = content.child(
            banner(k, Tone::Danger, "Issue not created", error, None).key("jira-create-error"),
        );
    }

    let mut fields = col().w_full().gap(10.0);
    fields = fields.child(section_label(k, "Project"));
    if form.projects.len() > 1 {
        let mut projects = row().w_full().gap(5.0).flex_wrap();
        for project in &form.projects {
            let project_key = project.clone();
            projects = projects.child(
                chip(
                    k,
                    project.clone(),
                    form.project.eq_ignore_ascii_case(project),
                    move |s: &mut State| s.set_jira_create_project(&project_key),
                )
                .key(format!("jira-create-project-{project}")),
            );
        }
        fields = fields.child(projects);
    } else if form.project.is_empty() {
        fields = fields.child(
            text("No configured project")
                .font(k.ty.ui)
                .color(k.c.warning.fg)
                .key("jira-create-project"),
        );
    } else {
        fields = fields.child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .key("jira-create-project")
                .child(
                    text(form.project.clone())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base),
                ),
        );
    }
    fields = fields.child(
        text(form.project_hint())
            .font(k.ty.small)
            .color(k.c.text_faint)
            .wrap_anywhere()
            .key("jira-create-project-hint"),
    );

    fields = fields.child(section_label(k, "Issue type"));
    let mut issue_types = row().w_full().gap(5.0).flex_wrap();
    for issue_type in JiraIssueType::ALL {
        issue_types = issue_types.child(
            chip(
                k,
                issue_type.name(),
                form.issue_type == issue_type,
                move |s: &mut State| s.set_jira_create_type(issue_type),
            )
            .key(format!("jira-create-type-{}", issue_type.key())),
        );
    }
    fields = fields.child(issue_types);

    fields = fields.child(
        col()
            .w_full()
            .gap(4.0)
            .child(section_label(k, "Summary"))
            .child(
                TextInput::new(&form.summary)
                    .label("Summary")
                    .placeholder("What is the issue?")
                    .width(None)
                    .disabled(busy)
                    .on_edit(|s: &mut State| {
                        &mut s.jira_create.as_mut().expect("Jira create form").summary
                    })
                    .build(k)
                    .key("jira-create-summary"),
            ),
    );
    fields = fields.child(
        col()
            .w_full()
            .gap(4.0)
            .child(section_label(k, "Description"))
            .child(
                TextArea::new(&form.description)
                    .label("Description")
                    .placeholder("Context, steps or acceptance criteria")
                    .rows(3)
                    .max_height(120.0)
                    .width(None)
                    .disabled(busy)
                    .on_edit(|s: &mut State| {
                        &mut s
                            .jira_create
                            .as_mut()
                            .expect("Jira create form")
                            .description
                    })
                    .build(k)
                    .key("jira-create-description"),
            ),
    );

    if let Some(error) = &form.metadata_error {
        fields = fields.child(
            banner(
                k,
                Tone::Warning,
                "Project metadata could not be loaded",
                error,
                Some(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.reload_jira_create_metadata())
                        .build(k)
                        .key("jira-create-metadata-retry"),
                ),
            )
            .key("jira-create-metadata-error"),
        );
    }
    fields = fields.child(jira_create_epic_select(k, form, busy, layers));
    fields = fields.child(jira_create_metadata_select(
        k,
        JiraCreateSelectOptions {
            kind: JiraCreateSelectKind::Component,
            options: &form.components,
            selected: form.selected_component.as_deref(),
            loading: form.metadata_loading,
            busy,
            width: 480.0,
        },
        &form.component_combo,
        |s: &mut State| {
            &mut s
                .jira_create
                .as_mut()
                .expect("Jira create form")
                .component_combo
        },
        |s: &mut State, name: &str| s.set_jira_create_component(name),
        |s: &mut State| s.clear_jira_create_component(),
        layers,
    ));
    fields = fields.child(jira_create_metadata_select(
        k,
        JiraCreateSelectOptions {
            kind: JiraCreateSelectKind::FixVersion,
            options: &form.fix_versions,
            selected: form.selected_fix_version.as_deref(),
            loading: form.metadata_loading,
            busy,
            width: 480.0,
        },
        &form.fix_version_combo,
        |s: &mut State| {
            &mut s
                .jira_create
                .as_mut()
                .expect("Jira create form")
                .fix_version_combo
        },
        |s: &mut State, name: &str| s.set_jira_create_fix_version(name),
        |s: &mut State| s.clear_jira_create_fix_version(),
        layers,
    ));
    fields = fields
        .max_h(470.0)
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(12.0);
    content = content.child(fields);

    let mut actions = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            Button::new(if busy { "Creating…" } else { "Create & link" })
                .variant(ButtonVariant::Submit)
                .icon(&icons::CHECK)
                .disabled(busy)
                .on_press(|s: &mut State| s.submit_jira_create())
                .build(k)
                .key("jira-create-submit"),
        )
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press(|s: &mut State| s.close_jira_create_form())
                .build(k)
                .key("jira-create-cancel"),
        );
    if busy {
        actions = actions.child(Spinner::new().size(13.0).build(k).key("jira-create-busy"));
    }
    let assignee = s
        .jira_user
        .as_ref()
        .map(|user| user.display_name.trim())
        .filter(|name| !name.is_empty())
        .map(|name| format!("Assigned to you ({name})"))
        .unwrap_or_else(|| "Assigned to you".into());
    actions = actions.child(el().grow(1.0)).child(
        text(assignee)
            .font(k.ty.small)
            .color(k.c.text_faint)
            .wrap_anywhere()
            .key("jira-create-assignee"),
    );
    content = content.child(actions);
    super::overlays::modal_frame(k, "jira-create-modal", 620.0, content, |s: &mut State| {
        s.close_jira_create_form()
    })
}

#[derive(Clone, Copy)]
enum JiraCreateSelectKind {
    Component,
    FixVersion,
}

impl JiraCreateSelectKind {
    fn key(self) -> &'static str {
        match self {
            JiraCreateSelectKind::Component => "jira-create-component",
            JiraCreateSelectKind::FixVersion => "jira-create-fix-version",
        }
    }

    fn label(self) -> &'static str {
        match self {
            JiraCreateSelectKind::Component => "Components",
            JiraCreateSelectKind::FixVersion => "Fix versions",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            JiraCreateSelectKind::Component => "Select a component",
            JiraCreateSelectKind::FixVersion => "Select a fix version",
        }
    }

    fn search_placeholder(self) -> &'static str {
        match self {
            JiraCreateSelectKind::Component => "Search components…",
            JiraCreateSelectKind::FixVersion => "Search fix versions…",
        }
    }

    fn empty_message(self) -> &'static str {
        match self {
            JiraCreateSelectKind::Component => "No components in this project.",
            JiraCreateSelectKind::FixVersion => "No fix versions in this project.",
        }
    }

    fn loading_key(self) -> &'static str {
        match self {
            JiraCreateSelectKind::Component => "jira-create-components-loading",
            JiraCreateSelectKind::FixVersion => "jira-create-fix-versions-loading",
        }
    }

    fn empty_key(self) -> &'static str {
        match self {
            JiraCreateSelectKind::Component => "jira-create-components-empty",
            JiraCreateSelectKind::FixVersion => "jira-create-fix-versions-empty",
        }
    }
}

struct JiraCreateSelectOptions<'a> {
    kind: JiraCreateSelectKind,
    options: &'a [String],
    selected: Option<&'a str>,
    loading: bool,
    busy: bool,
    width: f32,
}

fn jira_create_epic_select(
    k: &Kit,
    form: &crate::state::JiraCreateForm,
    busy: bool,
    layers: &mut Vec<El>,
) -> El {
    let mut section = col()
        .w_full()
        .gap(4.0)
        .key("jira-create-epic-field")
        .child(section_label(k, "Epic"));
    if form.epics.is_empty() {
        if form.metadata_loading {
            section = section.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .key("jira-create-epics-loading")
                    .child(Spinner::new().size(12.0).build(k))
                    .child(
                        text("Loading epics…")
                            .font(k.ty.small)
                            .color(k.c.text_muted),
                    ),
            );
        } else {
            section = section.child(
                text("No epics available for this project.")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .key("jira-create-epics-empty"),
            );
        }
        return section;
    }
    let choices: Vec<ComboboxOption> = form
        .epics
        .iter()
        .map(|epic| ComboboxOption {
            id: epic.key.clone(),
            label: if epic.summary.trim().is_empty() {
                epic.key.clone()
            } else {
                epic.summary.clone()
            },
            detail: format!("{} ({})", epic.key, epic.status),
            disabled: false,
        })
        .collect();
    let combo = Combobox::new(
        "jira-create-epic",
        &form.epic_combo,
        &choices,
        |s: &mut State| &mut s.jira_create.as_mut().expect("Jira create form").epic_combo,
    )
    .label("Epic")
    .current(form.selected_epic.as_deref())
    .placeholder("No epic")
    .search_placeholder("Search epics…")
    .empty_message("No matching epics")
    .width(480.0)
    .disabled(busy)
    .on_choose(|s: &mut State, key: &str, _| s.set_jira_create_epic(key))
    .build(k, layers);
    let mut row_el = row()
        .w_full()
        .gap(4.0)
        .center_y()
        .key("jira-create-epic-row")
        .child(combo);
    if form.selected_epic.is_some() {
        row_el = row_el.child(
            IconButton::new(&icons::CLOSE)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .help("Clear epic")
                .on_press(|s: &mut State| s.clear_jira_create_epic())
                .build(k)
                .key("jira-create-epic-clear"),
        );
    }
    section.child(row_el)
}

fn jira_create_metadata_select(
    k: &Kit,
    select: JiraCreateSelectOptions<'_>,
    state: &ComboboxState,
    access: impl for<'a> Fn(&'a mut State) -> &'a mut ComboboxState + 'static,
    on_choose: impl Fn(&mut State, &str) + 'static,
    on_clear: impl Fn(&mut State) + 'static,
    layers: &mut Vec<El>,
) -> El {
    let kind = select.kind;
    let key = kind.key();
    let label = kind.label();
    let mut section = col()
        .w_full()
        .gap(4.0)
        .key(format!("{key}-field"))
        .child(section_label(k, label));
    if select.options.is_empty() {
        if select.loading {
            section = section.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .key(kind.loading_key())
                    .child(Spinner::new().size(12.0).build(k))
                    .child(
                        text(format!("Loading {label}…"))
                            .font(k.ty.small)
                            .color(k.c.text_muted),
                    ),
            );
        } else {
            section = section.child(
                text(kind.empty_message())
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .key(kind.empty_key()),
            );
        }
        return section;
    }

    let choices: Vec<ComboboxOption> = select
        .options
        .iter()
        .map(|name| ComboboxOption::new(name.clone(), name.clone()))
        .collect();
    let combo = Combobox::new(key, state, &choices, access)
        .label(label)
        .current(select.selected)
        .placeholder(kind.placeholder())
        .search_placeholder(kind.search_placeholder())
        .empty_message("No matching options")
        .width(select.width)
        .disabled(select.busy)
        .on_choose(move |s: &mut State, id: &str, _| on_choose(s, id))
        .build(k, layers);
    let mut field_row = row()
        .w_full()
        .gap(4.0)
        .center_y()
        .key(format!("{key}-row"))
        .child(combo);
    if select.selected.is_some() {
        field_row = field_row.child(
            IconButton::new(&icons::CLOSE)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(select.busy)
                .help(format!("Clear {label}"))
                .on_press(on_clear)
                .build(k)
                .key(format!("{key}-clear")),
        );
    }
    section = section.child(field_row);
    if select.loading {
        section = section.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .key(kind.loading_key())
                .child(Spinner::new().size(11.0).build(k))
                .child(
                    text("Refreshing project metadata…")
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        );
    }
    section
}

fn jira_fix_version_url_for(base_url: &str, issue_key: &str, version: &str) -> String {
    jira_search_url_for(base_url, issue_key, "fixVersion", version)
}

fn jira_component_url_for(base_url: &str, issue_key: &str, component: &str) -> String {
    jira_search_url_for(base_url, issue_key, "component", component)
}

fn jira_search_url_for(base_url: &str, issue_key: &str, field: &str, value: &str) -> String {
    let base = base_url
        .rsplit_once("/browse/")
        .map(|(base, _)| base)
        .unwrap_or(base_url);
    let project = issue_key
        .split_once('-')
        .map(|(project, _)| project)
        .unwrap_or_default();
    let value = value.replace('"', "\\\"");
    let clause = format!("{field} = \"{value}\"");
    let jql = if project.is_empty() {
        clause
    } else {
        format!("project = {project} AND {clause}")
    };
    format!("{base}/issues/?jql={}", encode_component(&jql))
}

fn jira_issue_base_url(s: &State, issue: &JiraIssue) -> Option<String> {
    let web = issue.web_url.trim();
    if let Some((base, _)) = web.rsplit_once("/browse/")
        && !base.trim().is_empty()
    {
        return Some(base.trim_end_matches('/').to_string());
    }
    let base = s.jira.base_url.text.trim().trim_end_matches('/');
    (!base.is_empty()).then(|| base.to_string())
}

fn jira_epic_url(s: &State, issue: &JiraIssue, epic: &str) -> Option<String> {
    if let Some(known) = s.jira_issues.get(epic)
        && !known.web_url.trim().is_empty()
    {
        return Some(known.web_url.clone());
    }
    jira_issue_base_url(s, issue).map(|base| format!("{base}/browse/{epic}"))
}

fn jira_issue_url(s: &State, key: &str) -> Option<String> {
    if let Some(issue) = s.jira_issues.get(key) {
        return Some(issue.web_url.clone());
    }
    let base = s.jira.base_url.text.trim().trim_end_matches('/');
    (!base.is_empty()).then(|| format!("{base}/browse/{key}"))
}

/// One compact Jira line for a PR overview row: linked issue keys and fix versions. Returns
/// `None` when Jira is disabled or the PR has no recognizable issue key.
pub(crate) fn jira_pr_details(s: &State, k: &Kit, pr: &PullRequest) -> Option<El> {
    if !s.jira.enabled {
        return None;
    }
    let keys = s.jira_keys(&pr.title, &pr.source);
    if keys.is_empty() {
        return None;
    }

    let mut line = row()
        .gap(4.0)
        .center_y()
        .child(icon(&icons::JIRA, 11.0).color(k.c.icon_faint))
        .child(text("Jira").font(k.ty.small).color(k.c.text_faint));
    for key in keys.iter().take(2) {
        if let Some(url) = jira_issue_url(s, key) {
            line = line.child(
                text_action_tx(
                    k,
                    key,
                    k.c.text_accent,
                    move |_: &mut State, tx: &mut rune::Tx| {
                        open_external(tx, &url);
                    },
                )
                .key(format!("pr-jira-link-{}-{key}", pr.id))
                .help(format!("Open {key} in Jira")),
            );
        } else {
            line = line.child(
                text(key.clone())
                    .font(k.ty.small_medium)
                    .color(k.c.text_accent),
            );
        }
    }

    if let Some((key, issue)) = keys.iter().find_map(|key| {
        s.jira_issues
            .get(key)
            .filter(|issue| !issue.fix_versions.is_empty())
            .map(|issue| (key, issue))
    }) {
        for version in issue.fix_versions.iter().take(2) {
            let url = jira_fix_version_url_for(&issue.web_url, key, version);
            let label = format!("Fix {version}");
            line = line.child(
                text_action_tx(
                    k,
                    &label,
                    k.c.text_muted,
                    move |_: &mut State, tx: &mut rune::Tx| {
                        open_external(tx, &url);
                    },
                )
                .key(format!("pr-jira-fix-{}-{key}-{version}", pr.id))
                .help(format!("Open Jira issues with fix version {version}")),
            );
        }
    } else if keys.iter().any(|key| s.jira_loading.contains(key)) {
        line = line.child(Spinner::new().size(10.0).build(k));
    }

    Some(el().w_full().scroll_x().child(line))
}

fn reviewer_row(s: &State, k: &Kit, org_url: &str, reviewer: &Reviewer, index: usize) -> El {
    let reapprove = reviewer.requires_reapproval();
    let tone = if reapprove {
        Tone::Warning
    } else if reviewer.approved() {
        Tone::Success
    } else if reviewer.rejected() {
        Tone::Danger
    } else if reviewer.vote == -5 {
        Tone::Warning
    } else {
        Tone::Muted
    };
    let mut name_col = col().grow(1.0).min_w(0.0).gap(0.0).child(selectable_text(
        k,
        text(reviewer.name.clone())
            .font(k.ty.ui)
            .color(k.c.text_base)
            .w_full()
            .min_w(0.0)
            .truncate()
            .help(reviewer.name.clone())
            .key(format!("pr-reviewer-name-{index}")),
    ));
    if reviewer.is_container {
        name_col = name_col.child(selectable_text(
            k,
            text(if reviewer.required {
                "Required group"
            } else {
                "Group"
            })
            .font(k.ty.small)
            .color(k.c.text_faint)
            .w_full()
            .min_w(0.0)
            .truncate()
            .key(format!("pr-reviewer-role-{index}")),
        ));
        let (summary, help) = group_members_summary(s, org_url, reviewer);
        name_col = name_col.child(selectable_text(
            k,
            text(summary)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .min_w(0.0)
                .truncate()
                .help(help)
                .key(format!("pr-reviewer-group-members-{index}")),
        ));
    } else if reviewer.required {
        name_col = name_col.child(selectable_text(
            k,
            text("Required reviewer")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .min_w(0.0)
                .truncate()
                .key(format!("pr-reviewer-role-{index}")),
        ));
    }
    row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .py(3.0)
        .key(format!("pr-reviewer-row-{index}"))
        .child(avatar(
            k,
            crate::model::initials(&reviewer.name),
            22.0,
            tone,
        ))
        .child(name_col)
        .child(
            status_text(k, reviewer.state_label(), tone, true)
                .key(format!("pr-reviewer-vote-{index}"))
                .help(if reapprove {
                    format!(
                        "{}: approved, reapproval required after newer changes",
                        reviewer.name
                    )
                } else {
                    format!("{}: {}", reviewer.name, reviewer.vote_label())
                }),
        )
}

fn jira_badge(s: &State, k: &Kit, key: &str) -> El {
    match s.jira_issues.get(key) {
        Some(issue) => row()
            .gap(4.0)
            .center_y()
            .child(
                text(key.to_string())
                    .font(k.ty.small_medium)
                    .color(k.c.text_accent),
            )
            .child(
                text(jira_status_label(issue))
                    .font(k.ty.small)
                    .color(tone_fg(k, jira_tone(issue))),
            ),
        None => text(key.to_string())
            .font(k.ty.small_medium)
            .color(k.c.text_accent),
    }
}

/// A just-created issue may not have a status in the POST response yet.
fn jira_status_label(issue: &JiraIssue) -> String {
    let status = issue.status.trim();
    if status.is_empty() {
        "New".to_string()
    } else {
        status.to_string()
    }
}

pub(crate) fn jira_tone(issue: &JiraIssue) -> Tone {
    match issue.status_category_key.to_ascii_lowercase().as_str() {
        "done" => Tone::Success,
        "indeterminate" => Tone::Info,
        "new" | "" => Tone::Muted,
        _ => Tone::Warning,
    }
}

const JIRA_DESCRIPTION_PREVIEW_CHARS: usize = 260;
const JIRA_DESCRIPTION_PREVIEW_LINES: usize = 4;
const JIRA_DESCRIPTION_EXPANDED_CHARS: usize = 900;
const JIRA_DESCRIPTION_EXPANDED_LINES: usize = 32;
const JIRA_CHIP_LABEL_MAX_W: f32 = 216.0;

/// Bound a plain-text description to a character and line budget while preserving authored line
/// breaks. Returns the bounded text plus whether anything was cut.
fn jira_description_preview(value: &str, max_chars: usize, max_lines: usize) -> (String, bool) {
    let mut out = String::new();
    let mut used_chars = 0usize;
    let mut truncated = false;
    for (line_index, line) in value.lines().enumerate() {
        if line_index >= max_lines {
            truncated = true;
            break;
        }
        if line_index > 0 {
            if used_chars >= max_chars {
                truncated = true;
                break;
            }
            out.push('\n');
            used_chars += 1;
        }
        for ch in line.chars() {
            if used_chars >= max_chars {
                truncated = true;
                break;
            }
            out.push(ch);
            used_chars += 1;
        }
        if truncated {
            break;
        }
    }
    if truncated {
        while out.ends_with(|ch: char| ch.is_whitespace()) {
            out.pop();
        }
        out.push('…');
    }
    (out, truncated)
}

fn jira_priority(issue: &JiraIssue) -> (String, Tone, Option<&'static rune::Icon>) {
    let Some(raw) = issue
        .priority
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return ("No priority".into(), Tone::Muted, None);
    };
    let lower = raw.to_ascii_lowercase();
    let (tone, icon) =
        if lower.contains("highest") || lower.contains("blocker") || lower.contains("critical") {
            (Tone::Danger, Some(&icons::ARROW_UP))
        } else if lower.contains("high") {
            (Tone::Warning, Some(&icons::ARROW_UP))
        } else if lower.contains("low") {
            (Tone::Muted, Some(&icons::ARROW_DOWN))
        } else {
            (Tone::Info, None)
        };
    (raw.to_string(), tone, icon)
}

fn jira_priority_badge(k: &Kit, issue: &JiraIssue, key: &str) -> El {
    let (label, tone, icon) = jira_priority(issue);
    let fg = tone_fg(k, tone);
    let mut badge_el = row().h(20.0).gap(4.0).center_y();
    match icon {
        Some(icon) => badge_el = badge_el.child(icon_el(icon, 11.0, fg)),
        None => badge_el = badge_el.child(dot(k, tone, 5.0)),
    }
    badge_el
        .child(selectable_text(
            k,
            text(label)
                .font(k.ty.small_medium)
                .color(fg)
                .key(format!("jira-issue-priority-{key}")),
        ))
        .help(format!(
            "Priority: {}",
            issue
                .priority
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or("No priority")
        ))
}

fn jira_link_chip(
    k: &Kit,
    label: impl Into<String>,
    help: impl Into<String>,
    key: String,
    on_press: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    let label = label.into();
    let base = row()
        .h(INLINE_TARGET)
        .max_w(JIRA_CHIP_LABEL_MAX_W + 24.0)
        .px(4.0)
        .center_y()
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(k.c.text_accent)
                .max_w(JIRA_CHIP_LABEL_MAX_W)
                .truncate(),
        );
    k.interactive(base)
        .on_press(on_press)
        .role("link")
        .focusable(true)
        .press_on_return()
        .help(help)
        .key(key)
}

fn jira_field_label(k: &Kit, label: &str) -> El {
    selectable_text(k, text(label).font(k.ty.small).color(k.c.text_faint))
}

fn jira_description_toggle(k: &Kit, key: &str, expanded: bool, toggle_key: String) -> El {
    let label = if expanded { "Show less" } else { "Show more" };
    let help = if expanded {
        "Collapse the Jira description"
    } else {
        "Expand the Jira description"
    };
    row().w_full().justify_start().child(
        k.interactive(
            row()
                .h(20.0)
                .center_y()
                .radius(k.radius.sm)
                .child(text(label).font(k.ty.small_medium).color(k.c.text_accent)),
        )
        .on_press(move |s: &mut State| s.toggle_jira_description(&toggle_key))
        .role("button")
        .focusable(true)
        .press_on_return()
        .help(help)
        .key(format!("jira-issue-description-toggle-{key}")),
    )
}

fn jira_issue_row(s: &State, k: &Kit, pr: &PullRequest, key: &str, compact: bool) -> El {
    let menu_open = s.jira_issue_menu.as_deref() == Some(key);
    let unlinking = s.jira_unlink_busy.as_deref() == Some(key);
    let url = jira_issue_url(s, key);
    let Some(issue) = s.jira_issues.get(key) else {
        if s.jira_loading.contains(key) {
            let mut card = col()
                .w_full()
                .min_w(0.0)
                .padding(9.0)
                .gap(4.0)
                .radius(k.radius.md)
                .fill(k.c.layer_01)
                .key(format!("jira-issue-loading-{key}"))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(Spinner::new().size(12.0).build(k))
                        .child(status_text(k, key, Tone::Info, true))
                        .child(selectable_text(
                            k,
                            text("Loading Jira issue…")
                                .font(k.ty.ui)
                                .color(k.c.text_muted)
                                .grow(1.0),
                        ))
                        .child(if unlinking {
                            Spinner::new().size(12.0).build(k)
                        } else {
                            jira_issue_more(k, key, menu_open)
                        }),
                );
            if menu_open {
                card = card.child(jira_issue_actions(k, pr, key, url.as_deref()));
            }
            return card;
        }
        let mut card = col()
            .w_full()
            .min_w(0.0)
            .padding(9.0)
            .gap(4.0)
            .radius(k.radius.md)
            .fill(k.c.layer_01)
            .key(format!("jira-issue-{key}"))
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(status_text(k, key, Tone::Info, true))
                    .child(selectable_text(
                        k,
                        text(if s.jira_token.is_some() {
                            "Not found in Jira."
                        } else {
                            "Add a Jira token in Settings."
                        })
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .grow(1.0),
                    ))
                    .child(match url.as_deref() {
                        Some(url) => jira_external_link(k, url, key),
                        None => el(),
                    })
                    .child(if unlinking {
                        Spinner::new().size(12.0).build(k)
                    } else {
                        jira_issue_more(k, key, menu_open)
                    }),
            );
        if menu_open {
            card = card.child(jira_issue_actions(k, pr, key, url.as_deref()));
        }
        return card;
    };

    let tone = jira_tone(issue);
    let url = if issue.web_url.trim().is_empty() {
        jira_issue_url(s, key).unwrap_or_default()
    } else {
        issue.web_url.clone()
    };
    let summary = if issue.summary.trim().is_empty() {
        "No summary".to_string()
    } else {
        issue.summary.clone()
    };

    // Identity: key, issue type and the issue actions.
    let mut header = row()
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .center_y()
        .child(status_text(k, key, tone, true).key(format!("jira-issue-key-{key}")));
    if !issue.issue_type.trim().is_empty() {
        header = header.child(selectable_text(
            k,
            text(issue.issue_type.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate()
                .help(format!("Issue type: {}", issue.issue_type.trim()))
                .key(format!("jira-issue-type-{key}")),
        ));
    }
    header = header.child(el().grow(1.0));
    if !url.is_empty() {
        header = header.child(jira_external_link(k, &url, key));
    }
    header = header.child(if unlinking {
        Spinner::new().size(12.0).build(k)
    } else {
        jira_issue_more(k, key, menu_open)
    });

    // Summary: up to two lines, or full wrap on a wider card, with the full text in the tooltip.
    let help = if url.is_empty() {
        summary.clone()
    } else {
        format!("Open {key} in Jira: {summary}")
    };
    let mut summary_el = text(summary.clone())
        .font(k.ty.ui)
        .color(k.c.text_base)
        .w_full()
        .min_w(0.0)
        .wrap_anywhere()
        .max_lines(2)
        .radius(k.radius.sm)
        .key(format!("jira-issue-summary-{key}"))
        .help(help);
    if !url.is_empty() {
        let open_url = url.clone();
        summary_el = k
            .interactive(summary_el)
            .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                open_external(tx, &open_url);
            })
            .role("link")
            .focusable(true)
            .press_on_return();
    }

    // Status and priority are the primary scan line; assignee and updated sit just below it.
    let badges = row()
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .center_y()
        .flex_wrap()
        .child(
            status_text(k, &jira_status_label(issue), tone, true)
                .key(format!("jira-issue-status-{key}")),
        )
        .child(jira_priority_badge(k, issue, key));

    let assignee = issue
        .assignee
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let assignee_label = assignee.unwrap_or("Unassigned");
    let assignee_color = if assignee.is_some() {
        k.c.text_muted
    } else {
        k.c.text_faint
    };
    let mut meta = row()
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .center_y()
        .flex_wrap()
        .child(selectable_text(
            k,
            text(assignee_label.to_string())
                .font(k.ty.small)
                .color(assignee_color)
                .max_w(if compact { 180.0 } else { 220.0 })
                .truncate()
                .help(format!("Assignee: {assignee_label}"))
                .key(format!("jira-issue-assignee-{key}")),
        ));
    let updated = relative_time(&issue.updated);
    if !issue.updated.trim().is_empty() && updated != "—" {
        meta = meta.child(selectable_text(
            k,
            text(format!("Updated {updated}"))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key(format!("jira-issue-updated-{key}")),
        ));
    }

    // Linked context: epic, components and every fix version, each as an explicit local action.
    let mut context = col().w_full().min_w(0.0).gap(5.0);

    if let Some(epic) = issue
        .epic
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let mut epic_row = row()
            .w_full()
            .min_w(0.0)
            .gap(5.0)
            .center_y()
            .flex_wrap()
            .child(jira_field_label(k, "Epic"));
        match jira_epic_url(s, issue, epic) {
            Some(epic_url) => {
                epic_row = epic_row.child(jira_link_chip(
                    k,
                    epic.to_string(),
                    format!("Open epic {epic} in Jira"),
                    format!("jira-issue-epic-{key}"),
                    move |_: &mut State, tx: &mut rune::Tx| {
                        open_external(tx, &epic_url);
                    },
                ));
            }
            None => {
                epic_row = epic_row.child(
                    selectable_text(
                        k,
                        text(epic.to_string())
                            .font(k.ty.small_medium)
                            .color(k.c.text_accent),
                    )
                    .key(format!("jira-issue-epic-{key}")),
                );
            }
        }
        context = context.child(epic_row);
    }

    let components: Vec<&str> = issue
        .components
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .collect();
    if !components.is_empty() {
        let mut row_el = row()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .center_y()
            .flex_wrap()
            .key(format!("jira-issue-components-{key}"))
            .child(jira_field_label(k, "Components"));
        let base_url = jira_issue_base_url(s, issue);
        for (index, component) in components.iter().enumerate() {
            match base_url.as_deref() {
                Some(base) => {
                    let component_url = jira_component_url_for(base, &issue.key, component);
                    row_el = row_el.child(jira_link_chip(
                        k,
                        *component,
                        format!("Open Jira issues in component {component}"),
                        format!("jira-issue-component-{key}-{index}"),
                        move |_: &mut State, tx: &mut rune::Tx| {
                            open_external(tx, &component_url);
                        },
                    ));
                }
                None => {
                    row_el = row_el.child(
                        selectable_text(
                            k,
                            text((*component).to_string())
                                .font(k.ty.small)
                                .color(k.c.text_muted),
                        )
                        .key(format!("jira-issue-component-{key}-{index}")),
                    );
                }
            }
        }
        context = context.child(row_el);
    }

    let fix_versions: Vec<&str> = issue
        .fix_versions
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .collect();
    if !fix_versions.is_empty() {
        let mut row_el = row()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .center_y()
            .flex_wrap()
            .key(format!("jira-fix-version-{key}"))
            .child(jira_field_label(k, "Fix versions"));
        let base_url = jira_issue_base_url(s, issue);
        for (index, version) in fix_versions.iter().enumerate() {
            match base_url.as_deref() {
                Some(base) => {
                    let fix_url = jira_fix_version_url_for(base, &issue.key, version);
                    row_el = row_el.child(jira_link_chip(
                        k,
                        *version,
                        format!("Open Jira issues with fix version {version}"),
                        format!("jira-fix-version-{key}-{index}"),
                        move |_: &mut State, tx: &mut rune::Tx| {
                            open_external(tx, &fix_url);
                        },
                    ));
                }
                None => {
                    row_el = row_el.child(
                        selectable_text(
                            k,
                            text((*version).to_string())
                                .font(k.ty.small)
                                .color(k.c.text_muted),
                        )
                        .key(format!("jira-fix-version-{key}-{index}")),
                    );
                }
            }
        }
        context = context.child(row_el);
    }

    // Description: a bounded plain-text preview with an explicit local expand/collapse.
    let full_description = plain_description(&issue.description);
    let mut description_block = None;
    if !full_description.is_empty() {
        let expanded = s.jira_description_is_expanded(key);
        let (preview, preview_truncated) = jira_description_preview(
            &full_description,
            JIRA_DESCRIPTION_PREVIEW_CHARS,
            JIRA_DESCRIPTION_PREVIEW_LINES,
        );
        let body = if expanded {
            jira_description_preview(
                &full_description,
                JIRA_DESCRIPTION_EXPANDED_CHARS,
                JIRA_DESCRIPTION_EXPANDED_LINES,
            )
            .0
        } else {
            preview
        };
        let description_text = selectable_text(
            k,
            text(body)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere()
                .key(format!("jira-issue-description-{key}")),
        );
        let mut block = col()
            .w_full()
            .min_w(0.0)
            .gap(2.0)
            .key(format!("jira-issue-description-block-{key}"))
            .child(description_text);
        if preview_truncated {
            block = block.child(jira_description_toggle(k, key, expanded, key.to_string()));
        }
        description_block = Some(block);
    }

    let mut card = col()
        .key(format!("jira-issue-{key}"))
        .w_full()
        .min_w(0.0)
        .padding(9.0)
        .gap(6.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .child(header)
        .child(summary_el)
        .child(badges)
        .child(meta);
    card = card.child(context);
    if let Some(block) = description_block {
        card = card.child(block);
    }
    if menu_open {
        card = card.child(jira_issue_actions(
            k,
            pr,
            key,
            (!url.is_empty()).then_some(url.as_str()),
        ));
    }
    card
}

/// The linked issue's compact overflow trigger. The action row is rendered inline beneath the
/// issue so it stays reachable in the 330-point rail without an anchored popover.
fn jira_issue_more(k: &Kit, key: &str, open: bool) -> El {
    let action_key = key.to_string();
    IconButton::new(&icons::MORE)
        .variant(if open {
            IconButtonVariant::Ghost
        } else {
            IconButtonVariant::GhostMuted
        })
        .control_size(ControlSize::Small)
        .help(if open {
            "Hide issue actions"
        } else {
            "Issue actions"
        })
        .on_press(move |s: &mut State| s.toggle_jira_issue_menu(&action_key))
        .build(k)
        .key(format!("jira-issue-more-{key}"))
}

/// Explicit actions for one linked issue: open, copy the key, or unlink. Unlinking is separated
/// from the row so a stray click cannot rewrite the pull-request title.
fn jira_issue_actions(k: &Kit, pr: &PullRequest, key: &str, url: Option<&str>) -> El {
    let mut actions = row()
        .w_full()
        .pt(6.0)
        .gap(2.0)
        .center_y()
        .key(format!("jira-issue-actions-{key}"));
    if let Some(url) = url.filter(|url| !url.is_empty()) {
        let url = url.to_string();
        actions = actions.child(
            text_action_tx(
                k,
                "Open in Jira",
                k.c.text_accent,
                move |_: &mut State, tx: &mut rune::Tx| {
                    open_external(tx, &url);
                },
            )
            .key(format!("jira-issue-menu-open-{key}"))
            .help("Open this issue in Jira")
            .focusable(true)
            .press_on_return(),
        );
    }
    let copy_key = key.to_string();
    actions = actions.child(
        text_action_tx(
            k,
            "Copy key",
            k.c.text_muted,
            move |s: &mut State, tx: &mut rune::Tx| {
                s.copy_text(None, &copy_key, Some(format!("Copied {copy_key}")), tx);
            },
        )
        .key(format!("jira-issue-menu-copy-{key}"))
        .help("Copy the Jira issue key")
        .focusable(true)
        .press_on_return(),
    );
    let unlink_pr = pr.clone();
    let unlink_key = key.to_string();
    actions.child(el().grow(1.0)).child(
        text_action(k, "Unlink", k.c.danger.fg, move |s: &mut State| {
            s.close_jira_issue_menu();
            s.unlink_jira_issue(&unlink_pr, &unlink_key);
        })
        .key(format!("jira-issue-menu-unlink-{key}"))
        .help("Unlink this issue and update the pull request title")
        .focusable(true)
        .press_on_return(),
    )
}

fn jira_external_link(k: &Kit, url: &str, key: &str) -> El {
    k.interactive(
        el().size(20.0, 20.0)
            .center()
            .radius(k.radius.sm)
            .child(icon(&icons::EXTERNAL, 12.0).color(k.c.text_faint)),
    )
    .key(format!("jira-issue-open-{key}"))
    .role("button")
    .label("Open issue in Jira")
    .focusable(true)
    .press_on_return()
    .help("Open issue in Jira")
    .on_press({
        let url = url.to_string();
        move |_: &mut State, tx: &mut rune::Tx| {
            open_external(tx, &url);
        }
    })
}
