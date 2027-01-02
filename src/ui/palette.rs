//! The keyboard-first command palette: cached repositories, pull requests, pipelines and app
//! commands in one ranked list. It never fetches: results come from in-memory snapshots.

use std::collections::HashSet;
use std::sync::LazyLock;

use rune::{
    Color, El, Icon, KeyEvent, ScrollSpec, TextHighlight, TextStyle, Tx, col, el, icon, row, text,
};
use rune_kit::{Kit, ScrollBar, TextInput};

use super::components::*;
use super::shortcut_label;
use crate::explorer::RepoRefKind;
use crate::icons;
use crate::model::Snapshot;
use crate::state::{PaletteCommand, PaletteFilter, PaletteItem, State, branch_key};

pub const MAX_RESULTS: usize = 18;
const MAX_PER_GROUP: usize = 12;
/// The empty palette shows every command, then a taste of each cached group.
const EMPTY_GROUP_LIMIT: usize = 3;
const ROW_HEIGHT: f32 = 44.0;
const SECTION_HEIGHT: f32 = 30.0;
const LIST_GAP: f32 = 2.0;
const LIST_PADDING: f32 = 8.0;
const LIST_MAX_HEIGHT: f32 = 392.0;
const PANEL_WIDTH: f32 = 620.0;
const PANEL_MAX_HEIGHT: f32 = 560.0;
const EMPTY_HEIGHT: f32 = 150.0;
const FILTERED_EMPTY_HEIGHT: f32 = 186.0;

static PALETTE_CHORD: LazyLock<rune::Chord> =
    LazyLock::new(|| rune::Chord::parse("mod+k").expect("valid chord"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    Commands,
    Repositories,
    PullRequests,
    Pipelines,
    PipelineRuns,
    Refs,
}

impl Group {
    const ALL: [Group; 6] = [
        Group::Commands,
        Group::Repositories,
        Group::PullRequests,
        Group::Pipelines,
        Group::PipelineRuns,
        Group::Refs,
    ];

    fn label(self) -> &'static str {
        match self {
            Group::Commands => "Commands",
            Group::Repositories => "Repositories",
            Group::PullRequests => "Pull requests",
            Group::Pipelines => "Pipelines",
            Group::PipelineRuns => "Pipeline runs",
            Group::Refs => "Branches & tags",
        }
    }

    fn in_filter(self, filter: PaletteFilter) -> bool {
        match filter {
            PaletteFilter::All => true,
            PaletteFilter::PullRequests => self == Group::PullRequests,
            PaletteFilter::Pipelines => matches!(self, Group::Pipelines | Group::PipelineRuns),
            PaletteFilter::Repositories => self == Group::Repositories,
            PaletteFilter::Branches => self == Group::Refs,
            PaletteFilter::Commands => self == Group::Commands,
        }
    }
}

/// A section of ranked results, in display order.
pub struct Section {
    group: Group,
    items: Vec<PaletteItem>,
    /// Every matching item in this group before per-group and total caps.
    total_matches: usize,
}

impl Section {
    fn label(&self) -> &'static str {
        self.group.label()
    }

    fn count_label(&self) -> String {
        if self.items.len() < self.total_matches {
            format!("{} of {}", self.items.len(), self.total_matches)
        } else {
            self.items.len().to_string()
        }
    }
}

/// The capped result list plus the true match totals before caps.
pub struct Ranked {
    pub sections: Vec<Section>,
    pub visible: usize,
    pub total_matches: usize,
}

/// Ranked palette results grouped in display order. Counts are computed from every match before
/// applying the per-group and total display caps so the footer and section headers stay honest.
/// Search is case-insensitive, fuzzy (in-order subsequences) and multi-token across fields.
pub fn ranked(s: &State) -> Ranked {
    let query = s.palette.text.trim().to_lowercase();
    let filter = s.palette_filter;
    let collected: Vec<(Group, Vec<PaletteItem>)> = Group::ALL
        .into_iter()
        .filter(|group| group.in_filter(filter))
        .map(|group| {
            let items = match group {
                Group::Commands => commands(&query),
                Group::Repositories => repositories(s, &query),
                Group::PullRequests => pull_requests(s, &query),
                Group::Pipelines => pipelines(s, &query),
                Group::PipelineRuns => pipeline_runs(s, &query),
                Group::Refs => refs(s, &query),
            };
            (group, items)
        })
        .collect();
    let total_matches: usize = collected.iter().map(|(_, items)| items.len()).sum();
    let mut sections = Vec::new();
    let mut visible = 0usize;
    for (group, mut items) in collected {
        if items.is_empty() {
            continue;
        }
        let group_total = items.len();
        if query.is_empty() && filter == PaletteFilter::All && group != Group::Commands {
            items.truncate(EMPTY_GROUP_LIMIT);
        } else if group != Group::Commands {
            items.truncate(MAX_PER_GROUP);
        }
        let room = MAX_RESULTS.saturating_sub(visible);
        if room == 0 {
            break;
        }
        if items.len() > room {
            items.truncate(room);
        }
        if items.is_empty() {
            continue;
        }
        visible += items.len();
        sections.push(Section {
            group,
            items,
            total_matches: group_total,
        });
    }
    Ranked {
        sections,
        visible,
        total_matches,
    }
}

/// Ranked palette results grouped in display order.
pub fn sections(s: &State) -> Vec<Section> {
    ranked(s).sections
}

/// A flat view of the ranked results, used by tests and keyboard movement.
pub fn results(s: &State) -> Vec<PaletteItem> {
    sections(s)
        .into_iter()
        .flat_map(|section| section.items)
        .collect()
}

pub fn selected(s: &State) -> Option<PaletteItem> {
    let items = results(s);
    if items.is_empty() {
        return None;
    }
    items.get(s.palette_index.min(items.len() - 1)).cloned()
}

/// Move the highlighted row, wrapping at both ends, and keep it in view in the result list.
pub fn move_selection(s: &mut State, delta: isize, tx: &mut Tx) {
    let items = results(s);
    if items.is_empty() {
        s.palette_index = 0;
        return;
    }
    let len = items.len();
    let current = s.palette_index.min(len - 1);
    let next = (current as isize + delta).rem_euclid(len as isize) as usize;
    s.palette_index = next;
    tx.scroll_into_view_in("palette-results", row_key(&items[next], next));
}

/// Run the highlighted result. Used by Return through the text field and by the window key
/// handler when focus is not in the palette field.
pub fn execute_selected(s: &mut State, tx: &mut Tx) {
    if let Some(item) = selected(s) {
        s.execute_palette_item(&item, tx);
    }
}

/// Close the palette and return keyboard focus to the visible search trigger.
pub fn dismiss(s: &mut State, tx: &mut Tx) {
    s.close_palette();
    tx.focus_when_shown("topbar-jump", false);
}

/// The palette panel. It is a normal overlay: the page behind it stays exactly as it was.
pub fn modal(s: &State, k: &Kit) -> El {
    let query = s.palette.text.trim();
    let filter = s.palette_filter;
    let ranked = ranked(s);
    let sections = &ranked.sections;
    let item_count = ranked.visible;
    let total_matches = ranked.total_matches;

    let mut list = col().w_full().padding(LIST_PADDING).gap(LIST_GAP);
    let selected_index = if item_count == 0 {
        0
    } else {
        s.palette_index.min(item_count - 1)
    };
    let mut index = 0;
    let mut child_heights: Vec<f32> = Vec::new();
    for section in sections {
        list = list.child(section_row(k, section.label(), &section.count_label()));
        child_heights.push(SECTION_HEIGHT);
        for item in &section.items {
            list = list.child(item_row(k, item, index, index == selected_index, query));
            child_heights.push(ROW_HEIGHT);
            index += 1;
        }
    }

    let content_height = if item_count == 0 {
        if filter == PaletteFilter::All {
            EMPTY_HEIGHT
        } else {
            FILTERED_EMPTY_HEIGHT
        }
    } else {
        palette_list_height(&child_heights)
    };
    let list_el = if item_count == 0 {
        empty_state(k, query, filter)
    } else {
        el().key("palette-results")
            .w_full()
            .h(content_height)
            .role("listbox")
            .label("Command palette results")
            .child(
                col()
                    .w_full()
                    .h_full()
                    .scroll(ScrollSpec::default())
                    .scroll_edge_fade(12.0)
                    .child(list)
                    .scroll_bar_styled(
                        rune_kit::ScrollBarStyle::from_kit(k)
                            .always_visible()
                            .width(4.0)
                            .hover_width(6.0)
                            .thumb(k.c.border_strong)
                            .thumb_hover(k.c.text_muted)
                            .track(k.c.layer_02),
                    ),
            )
    };

    let search = TextInput::new(&s.palette)
        .label("Search or jump to a repository, pull request, branch, run or command")
        .placeholder("Search or jump…")
        .leading_icon(&icons::SEARCH)
        .leading_icon_size(16.0)
        .text_style(ts(15.0, 400.0, 20.0))
        .plain()
        .width(None)
        .height(52.0)
        .on_edit(|s: &mut State| &mut s.palette)
        .on_change(|s: &mut State, tx: &mut Tx| {
            s.palette_index = 0;
            tx.scroll_to_y("palette-results", 0.0);
        })
        .on_submit(|s: &mut State, tx: &mut Tx| execute_selected(s, tx))
        .build(k)
        .key("palette-input");

    let footer_label = if item_count < total_matches {
        format!("{item_count} of {total_matches} results")
    } else {
        format!(
            "{} result{}",
            item_count,
            if item_count == 1 { "" } else { "s" }
        )
    };

    let panel = col()
        .key("palette-panel")
        .w(PANEL_WIDTH)
        .max_h(PANEL_MAX_HEIGHT)
        .radius(k.radius.xl)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_strong)
        .clip_rounded(k.radius.xl)
        .box_shadow(rune::Shadow {
            y: 18.0,
            blur: 50.0,
            color: Color::BLACK.alpha(0.4),
            ..Default::default()
        })
        .modal(true, |s: &mut State| s.close_palette())
        .on_key_preview(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| match ev.key {
            rune::Key::Escape => {
                dismiss(s, tx);
                true
            }
            rune::Key::Up => {
                move_selection(s, -1, tx);
                true
            }
            rune::Key::Down => {
                move_selection(s, 1, tx);
                true
            }
            _ if PALETTE_CHORD.matches_tx(ev, tx) => {
                dismiss(s, tx);
                true
            }
            _ => false,
        })
        .child(
            row()
                .w_full()
                .h(54.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
                .child(search)
                .child(key_hint(k, "esc")),
        )
        .child(filter_row(k, filter))
        .child(list_el)
        .child(
            row()
                .w_full()
                .h(38.0)
                .px(14.0)
                .gap(8.0)
                .center_y()
                .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted)
                .child(
                    row()
                        .gap(10.0)
                        .center_y()
                        .grow(1.0)
                        .child(footer_hint(k, "↑↓", "Navigate"))
                        .child(footer_hint(k, "↵", "Open"))
                        .child(footer_hint(k, "esc", "Close")),
                )
                .child(
                    text(footer_label)
                        .key("palette-count")
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        );

    el().key("palette")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .center()
        .child(
            el().absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(Color::BLACK.alpha(0.52)),
        )
        .child(panel)
}

/// One row of result-type chips below the search field. Chips wrap instead of clipping when a
/// larger text scale needs a second line.
fn filter_row(k: &Kit, active: PaletteFilter) -> El {
    let mut row_el = row()
        .key("palette-filters")
        .w_full()
        .px(12.0)
        .py(6.0)
        .gap(6.0)
        .wrap()
        .role("group")
        .label("Filter results by type");
    for filter in PaletteFilter::ALL {
        row_el = row_el.child(filter_chip(k, filter, filter == active));
    }
    row_el
}

fn filter_chip(k: &Kit, filter: PaletteFilter, selected: bool) -> El {
    let label = filter.label();
    let base = row()
        .h(26.0)
        .px(10.0)
        .center()
        .radius(13.0)
        .border(
            1.0,
            if selected {
                k.c.border_active
            } else {
                k.c.border_base
            },
        )
        .fill(if selected {
            k.c.bg_accent.alpha(0.14)
        } else {
            Color::TRANSPARENT
        })
        .child(text(label).font(k.ty.small_medium).color(if selected {
            k.c.text_accent
        } else {
            k.c.text_muted
        }));
    k.interactive(base)
        .key(format!("palette-filter-{}", filter.slug()))
        .role("button")
        .label(label)
        .checked(selected)
        .focusable(true)
        .focus_ring(2.0, -2.0, k.c.border_focus)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            activate_filter(s, filter, tx);
            // Pointer users expect to keep typing or press Enter for the highlighted result.
            tx.focus("palette-input", false);
        })
        .on_key(move |s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ")
            {
                activate_filter(s, filter, tx);
                true
            } else {
                false
            }
        })
}

fn activate_filter(s: &mut State, filter: PaletteFilter, tx: &mut Tx) {
    s.set_palette_filter(filter);
    tx.scroll_to_y("palette-results", 0.0);
}

fn commands(query: &str) -> Vec<PaletteItem> {
    let mut items: Vec<(u16, PaletteItem)> = PaletteCommand::ALL
        .into_iter()
        .filter_map(|command| {
            let score = match_score(
                &[command.label(), command.description(), command.keywords()],
                query,
            )?;
            Some((score, PaletteItem::Command(command)))
        })
        .collect();
    items.sort_by_key(|(score, _)| *score);
    items.into_iter().map(|(_, item)| item).collect()
}

fn repositories(s: &State, query: &str) -> Vec<PaletteItem> {
    let mut seen = HashSet::new();
    let mut items: Vec<(u16, PaletteItem)> = Vec::new();
    for snapshot in cached_snapshots(s) {
        for repo in &snapshot.repos {
            if !s.is_repo_synced(&repo.org_url, &repo.project, &repo.name) {
                continue;
            }
            if !seen.insert(repo.key()) {
                continue;
            }
            let score = match_score(
                &[
                    &repo.name,
                    &repo.project,
                    &repo.org_name,
                    &repo.default_branch,
                ],
                query,
            );
            if let Some(score) = score {
                items.push((score, PaletteItem::Repository(Box::new(repo.clone()))));
            }
        }
    }
    sort_items(&mut items);
    items.into_iter().map(|(_, item)| item).collect()
}

/// A digits-only pull request query (with an optional leading `#`), normalized to its digits.
/// Numeric queries search PR numbers only so digit fragments never match unrelated titles.
fn pr_number_query(query: &str) -> Option<&str> {
    let trimmed = query.trim();
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())).then_some(digits)
}

/// Rank a PR number against a digits-only query: exact first, then prefix, substring, and a
/// tightly bounded in-order digit subsequence. `None` means the PR number does not match.
fn pr_number_score(id: i64, digits: &str) -> Option<u16> {
    let id = id.to_string();
    if id == digits {
        return Some(0);
    }
    if id.starts_with(digits) {
        return Some(1);
    }
    if id.contains(digits) {
        return Some(2);
    }
    let want: Vec<char> = digits.chars().collect();
    let mut next = 0;
    let mut first = None;
    let mut last = 0;
    for (index, ch) in id.chars().enumerate() {
        if next < want.len() && ch == want[next] {
            first.get_or_insert(index);
            last = index;
            next += 1;
            if next == want.len() {
                break;
            }
        }
    }
    if next == want.len() {
        let gap = last - first.unwrap_or(0) + 1 - want.len();
        if gap <= 2 {
            return Some(3 + gap as u16);
        }
    }
    None
}

fn pull_requests(s: &State, query: &str) -> Vec<PaletteItem> {
    let mut seen = HashSet::new();
    let mut items: Vec<(u16, String, PaletteItem)> = Vec::new();
    let number_query = pr_number_query(query);
    let mut push = |pr: &crate::model::PullRequest, items: &mut Vec<(u16, String, PaletteItem)>| {
        if !s.repo_allowed(&pr.org_url, &pr.project, &pr.repo) {
            return;
        }
        if !seen.insert(pr.key()) {
            return;
        }
        let number = format!("#{}", pr.id);
        let bare_number = pr.id.to_string();
        let score = if let Some(digits) = number_query {
            pr_number_score(pr.id, digits)
        } else {
            match_score(
                &[
                    &pr.title,
                    &number,
                    &bare_number,
                    &pr.repo,
                    &pr.author,
                    &pr.project,
                    &pr.org_name,
                    &pr.source,
                ],
                query,
            )
        };
        if let Some(score) = score {
            items.push((
                score,
                pr.title.to_ascii_lowercase(),
                PaletteItem::PullRequest(Box::new(pr.clone())),
            ));
        }
    };
    for snapshot in cached_snapshots(s) {
        for pr in snapshot.prs_open.iter().chain(snapshot.prs_merged.iter()) {
            push(pr, &mut items);
        }
    }
    for pr in s
        .pr_inbox_open
        .rows
        .iter()
        .chain(s.pr_inbox_history.rows.iter())
        .chain(s.pr_inbox_abandoned.rows.iter())
    {
        push(pr, &mut items);
    }
    for track in [
        &s.repo_pr_history.open,
        &s.repo_pr_history.merged,
        &s.repo_pr_history.abandoned,
    ] {
        for pr in &track.rows {
            push(pr, &mut items);
        }
    }
    sort_scored(&mut items);
    items.into_iter().map(|(_, _, item)| item).collect()
}

fn pipelines(s: &State, query: &str) -> Vec<PaletteItem> {
    let mut seen = HashSet::new();
    let mut items: Vec<(u16, String, PaletteItem)> = Vec::new();
    for snapshot in cached_snapshots(s) {
        for pipeline in &snapshot.pipelines {
            let mut has_run = false;
            let mut has_allowed_run = false;
            for run in &snapshot.runs {
                if run.pipeline_id == pipeline.id {
                    has_run = true;
                    if s.repo_allowed(&run.org_url, &run.project, &run.repo) {
                        has_allowed_run = true;
                        break;
                    }
                }
            }
            if has_run && !has_allowed_run {
                continue;
            }
            if !seen.insert(pipeline.key()) {
                continue;
            }
            let score = match_score(
                &[
                    &pipeline.name,
                    &pipeline.project,
                    &pipeline.org_name,
                    &pipeline.folder,
                ],
                query,
            );
            if let Some(score) = score {
                items.push((
                    score,
                    pipeline.name.to_lowercase(),
                    PaletteItem::Pipeline(Box::new(pipeline.clone())),
                ));
            }
        }
    }
    sort_scored(&mut items);
    items.into_iter().map(|(_, _, item)| item).collect()
}

fn pipeline_runs(s: &State, query: &str) -> Vec<PaletteItem> {
    let mut seen = HashSet::new();
    let mut items: Vec<(u16, String, PaletteItem)> = Vec::new();
    for run in s.all_runs() {
        if !seen.insert(run.key()) {
            continue;
        }
        let number = format!("#{}", run.build_number);
        let id = run.id.to_string();
        let outcome = run.outcome().label();
        let score = match_score(
            &[
                &run.pipeline_name,
                &number,
                &id,
                &run.build_number,
                &run.source_branch,
                &run.requested_by,
                &run.project,
                &run.org_name,
                &run.repo,
                outcome,
            ],
            query,
        );
        if let Some(score) = score {
            items.push((
                score,
                run.pipeline_name.to_ascii_lowercase(),
                PaletteItem::Run(Box::new(run.clone())),
            ));
        }
    }
    items.sort_by(|(a_score, a_title, a), (b_score, b_title, b)| {
        a_score
            .cmp(b_score)
            .then_with(|| a_title.cmp(b_title))
            .then_with(|| match (a, b) {
                (PaletteItem::Run(a), PaletteItem::Run(b)) => b.queue_time.cmp(&a.queue_time),
                _ => std::cmp::Ordering::Equal,
            })
    });
    items.into_iter().map(|(_, _, item)| item).collect()
}

fn refs(s: &State, query: &str) -> Vec<PaletteItem> {
    let mut items: Vec<(u16, String, String, PaletteItem)> = Vec::new();
    for snapshot in cached_snapshots(s) {
        for repo in &snapshot.repos {
            if !s.is_repo_synced(&repo.org_url, &repo.project, &repo.name) {
                continue;
            }
            if let Some(state) =
                s.repo_branches
                    .get(&branch_key(&repo.org_url, &repo.project, &repo.name))
            {
                for branch in &state.branches {
                    let score =
                        match_score(&[branch, &repo.name, &repo.project, &repo.org_name], query);
                    if let Some(score) = score {
                        items.push((
                            score,
                            branch.to_ascii_lowercase(),
                            repo.name.to_ascii_lowercase(),
                            PaletteItem::Ref {
                                repo: Box::new(repo.clone()),
                                kind: RepoRefKind::Branch,
                                name: branch.clone(),
                            },
                        ));
                    }
                }
            }
            if let Some(state) = s.repo_tags.get(&repo.key()) {
                for tag in &state.tags {
                    let score =
                        match_score(&[&tag.name, &tag.commit, &repo.name, &repo.project], query);
                    if let Some(score) = score {
                        items.push((
                            score,
                            tag.name.to_ascii_lowercase(),
                            repo.name.to_ascii_lowercase(),
                            PaletteItem::Ref {
                                repo: Box::new(repo.clone()),
                                kind: RepoRefKind::Tag,
                                name: tag.name.clone(),
                            },
                        ));
                    }
                }
            }
        }
    }
    items.sort_by(
        |(a_score, a_name, a_repo, _), (b_score, b_name, b_repo, _)| {
            a_score
                .cmp(b_score)
                .then_with(|| a_name.cmp(b_name))
                .then_with(|| a_repo.cmp(b_repo))
        },
    );
    items.into_iter().map(|(_, _, _, item)| item).collect()
}

/// Selected projects only, across the whole workspace: the palette is global even when the page
/// itself is filtered to one project.
fn cached_snapshots(s: &State) -> Vec<&Snapshot> {
    let mut snapshots: Vec<&Snapshot> = s
        .projects
        .iter()
        .filter(|project| s.selected.contains(&project.key()))
        .filter_map(|project| s.snapshot(&project.org_url, &project.name))
        .collect();
    snapshots.sort_by(|a, b| {
        a.org_url
            .to_ascii_lowercase()
            .cmp(&b.org_url.to_ascii_lowercase())
            .then_with(|| {
                a.project
                    .to_ascii_lowercase()
                    .cmp(&b.project.to_ascii_lowercase())
            })
    });
    snapshots
}

/// A single token match inside one field. Lower ranks are stronger: prefix, word-prefix,
/// substring, then an in-order subsequence with a gap penalty.
#[derive(Clone, Debug)]
struct FieldMatch {
    rank: u16,
    gap: u16,
    ranges: Vec<std::ops::Range<usize>>,
}

#[allow(clippy::single_range_in_vec_init)]
fn match_field(haystack: &str, needle: &str) -> Option<FieldMatch> {
    if needle.is_empty() {
        return Some(FieldMatch {
            rank: 0,
            gap: 0,
            ranges: Vec::new(),
        });
    }
    let hay: Vec<(usize, char)> = haystack
        .char_indices()
        .map(|(index, ch)| (index, ch.to_lowercase().next().unwrap_or(ch)))
        .collect();
    let want: Vec<char> = needle.chars().flat_map(|ch| ch.to_lowercase()).collect();
    if want.is_empty() || want.len() > hay.len() {
        return None;
    }
    // Contiguous substring, preferring a prefix, then a word boundary, then the earliest hit.
    let mut best_contiguous: Option<(u16, u16, usize, usize)> = None;
    for start in 0..=hay.len() - want.len() {
        if hay[start..start + want.len()]
            .iter()
            .map(|(_, ch)| *ch)
            .eq(want.iter().copied())
        {
            let at_prefix = start == 0;
            let previous = start.checked_sub(1).map(|index| hay[index].1);
            let at_boundary = at_prefix || previous.is_some_and(|ch| !ch.is_alphanumeric());
            let rank = if at_prefix {
                0
            } else if at_boundary {
                1
            } else {
                2
            };
            let candidate = (rank, start as u16, start, start + want.len());
            if best_contiguous.is_none_or(|(best_rank, _, _, _)| rank < best_rank) {
                best_contiguous = Some(candidate);
            }
            if rank == 0 {
                break;
            }
        }
    }
    if let Some((rank, gap, start, end)) = best_contiguous {
        let byte_start = hay[start].0;
        let last_byte = hay[end - 1].0;
        let last_len = haystack[last_byte..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
        return Some(FieldMatch {
            rank,
            gap,
            ranges: vec![byte_start..last_byte + last_len],
        });
    }
    // In-order subsequence, e.g. "cgw" -> "Catalog Gateway".
    let mut indices = Vec::with_capacity(want.len());
    let mut next = 0;
    for (index, (_, ch)) in hay.iter().enumerate() {
        if *ch == want[next] {
            indices.push(index);
            next += 1;
            if next == want.len() {
                break;
            }
        }
    }
    if next < want.len() {
        return None;
    }
    let gap = (indices[indices.len() - 1] - indices[0] + 1).saturating_sub(want.len()) as u16;
    // Fuzzy subsequence matches are for compact identifiers and titles, not for accidental
    // letters scattered across a long keyword list or description.
    if gap > 16 {
        return None;
    }
    let ranges = indices
        .into_iter()
        .map(|index| {
            let byte = hay[index].0;
            let len = haystack[byte..].chars().next().map_or(1, char::len_utf8);
            byte..byte + len
        })
        .collect();
    Some(FieldMatch {
        rank: 3,
        gap,
        ranges,
    })
}

/// Match every whitespace-separated token somewhere across the fields. A token can match the
/// title while another matches the repository or project metadata. Lower is better; `None`
/// means at least one token matched nothing.
fn match_score(fields: &[&str], query: &str) -> Option<u16> {
    let tokens: Vec<&str> = query.split_whitespace().collect();
    if tokens.is_empty() {
        return Some(0);
    }
    let mut total = 0u16;
    for token in tokens {
        let mut best: Option<u16> = None;
        for field in fields {
            if let Some(found) = match_field(field, token) {
                let gap = if found.rank == 3 {
                    found.gap.min(999)
                } else {
                    0
                };
                let score = found.rank * 1_000 + gap;
                if best.is_none_or(|existing| score < existing) {
                    best = Some(score);
                }
            }
        }
        total = total.saturating_add(best?);
    }
    Some(total)
}

fn sort_items(items: &mut [(u16, PaletteItem)]) {
    items.sort_by(|(a_score, a), (b_score, b)| {
        a_score.cmp(b_score).then_with(|| {
            item_title(a)
                .to_lowercase()
                .cmp(&item_title(b).to_lowercase())
        })
    });
}

fn sort_scored(items: &mut [(u16, String, PaletteItem)]) {
    items.sort_by(|(a_score, a_title, _), (b_score, b_title, _)| {
        a_score.cmp(b_score).then_with(|| a_title.cmp(b_title))
    });
}

fn item_title(item: &PaletteItem) -> &str {
    match item {
        PaletteItem::Command(command) => command.label(),
        PaletteItem::Repository(repo) => &repo.name,
        PaletteItem::PullRequest(pr) => &pr.title,
        PaletteItem::Pipeline(pipeline) => &pipeline.name,
        PaletteItem::Run(run) => &run.pipeline_name,
        PaletteItem::Ref { name, .. } => name,
    }
}

fn command_meta(command: PaletteCommand) -> Option<&'static str> {
    match command {
        PaletteCommand::RefreshAll
        | PaletteCommand::AddOrganization
        | PaletteCommand::OpenAdoLink
        | PaletteCommand::Attention => Some(command.description()),
        _ => None,
    }
}

fn item_meta(item: &PaletteItem) -> Option<String> {
    match item {
        PaletteItem::Command(command) => command_meta(*command).map(String::from),
        PaletteItem::Repository(repo) => Some(format!("{} in {}", repo.project, repo.org_name)),
        PaletteItem::PullRequest(pr) if pr.author.trim().is_empty() => {
            Some(format!("{} in {}", pr.repo, pr.project))
        }
        PaletteItem::PullRequest(pr) => {
            Some(format!("{} in {} by {}", pr.repo, pr.project, pr.author))
        }
        PaletteItem::Pipeline(pipeline) => {
            Some(format!("{} in {}", pipeline.project, pipeline.org_name))
        }
        PaletteItem::Run(run) => {
            let mut meta = format!("Run #{} in {}", run.build_number, run.project);
            if !run.source_branch.trim().is_empty() {
                meta = format!("{meta} on {}", run.source_branch);
            }
            Some(meta)
        }
        PaletteItem::Ref { repo, kind, .. } => Some(format!(
            "{} in {}, {}",
            kind.label(),
            repo.name,
            repo.project
        )),
    }
}

fn item_icon(item: &PaletteItem) -> &'static Icon {
    match item {
        PaletteItem::Command(command) => match command {
            PaletteCommand::Dashboard => &icons::DASHBOARD,
            PaletteCommand::Repositories => &icons::REPO,
            PaletteCommand::PullRequests => &icons::PULL_REQUEST,
            PaletteCommand::Pipelines => &icons::PIPELINE,
            PaletteCommand::Releases => &icons::TAG,
            PaletteCommand::Settings => &icons::SETTINGS,
            PaletteCommand::RefreshAll => &icons::REFRESH,
            PaletteCommand::AddOrganization => &icons::PLUS,
            PaletteCommand::CycleTheme => &icons::SUN,
            PaletteCommand::ToggleDensity => &icons::DIFF,
            PaletteCommand::Shortcuts => &icons::KEYBOARD,
            PaletteCommand::OpenAdoLink => &icons::LINK,
            PaletteCommand::Attention => &icons::BELL,
        },
        PaletteItem::Repository(_) => &icons::REPO,
        PaletteItem::PullRequest(_) => &icons::PULL_REQUEST,
        PaletteItem::Pipeline(_) | PaletteItem::Run(_) => &icons::PIPELINE,
        PaletteItem::Ref { kind, .. } => match kind {
            RepoRefKind::Branch => &icons::BRANCH,
            RepoRefKind::Tag => &icons::TAG,
            RepoRefKind::Commit => &icons::DIFF,
        },
    }
}

fn item_trailing(k: &Kit, item: &PaletteItem) -> Option<El> {
    match item {
        PaletteItem::Command(command) => command
            .shortcut()
            .map(|chord| key_hint(k, &shortcut_label(chord))),
        PaletteItem::Repository(repo) if !repo.default_branch.is_empty() => Some(
            row()
                .gap(4.0)
                .center_y()
                .child(icon(&icons::BRANCH, 12.0).color(k.c.icon_faint))
                .child(
                    text(repo.default_branch.clone())
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        ),
        PaletteItem::Repository(_) => None,
        PaletteItem::PullRequest(pr) => Some(
            text(pr_state_label(pr))
                .font(k.ty.small_medium)
                .color(tone_fg(k, pr_tone(pr)))
                .max_w(64.0)
                .truncate(),
        ),
        PaletteItem::Pipeline(pipeline) => {
            let folder = pipeline
                .folder
                .trim()
                .trim_start_matches('\\')
                .trim_end_matches('\\');
            (!folder.is_empty()).then(|| {
                text(folder.to_string())
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .max_w(150.0)
                    .truncate()
            })
        }
        PaletteItem::Run(run) => Some(
            text(run.outcome().label())
                .font(k.ty.small_medium)
                .color(tone_fg(k, run_tone(run)))
                .max_w(80.0)
                .truncate(),
        ),
        PaletteItem::Ref { kind, .. } => Some(
            text(kind.label())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .max_w(64.0)
                .truncate(),
        ),
    }
}

fn row_key(item: &PaletteItem, index: usize) -> String {
    match item {
        PaletteItem::Command(command) => format!("palette-command-{}", command.slug()),
        PaletteItem::Repository(repo) => format!("palette-repo-{}", repo.id),
        PaletteItem::PullRequest(pr) => {
            format!("palette-pr-{}-{}-{index}", pr.project.to_lowercase(), pr.id)
        }
        PaletteItem::Pipeline(pipeline) => format!("palette-pipeline-{}-{index}", pipeline.id),
        PaletteItem::Run(run) => {
            format!(
                "palette-run-{}-{}-{index}",
                run.project.to_lowercase(),
                run.id
            )
        }
        PaletteItem::Ref { repo, kind, name } => {
            let kind = match kind {
                RepoRefKind::Branch => "branch",
                RepoRefKind::Tag => "tag",
                RepoRefKind::Commit => "commit",
            };
            format!(
                "palette-ref-{}-{kind}-{}-{index}",
                repo.id,
                slug_fragment(name)
            )
        }
    }
}

fn slug_fragment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

fn section_row(k: &Kit, label: &str, count: &str) -> El {
    row()
        .w_full()
        .h(SECTION_HEIGHT)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .child(section_label(k, label).grow(1.0))
        .child(
            text(count.to_string())
                .key(format!("palette-section-count-{}", slug_fragment(label)))
                .font(k.ty.small)
                .color(k.c.text_faint),
        )
}

fn item_row(k: &Kit, item: &PaletteItem, index: usize, selected: bool, query: &str) -> El {
    let key = row_key(item, index);
    let press = item.clone();
    let title = item_title(item).to_string();
    let meta = item_meta(item);
    let help = match &meta {
        Some(meta) => format!("{title}, {meta}"),
        None => title.clone(),
    };
    let trailing = item_trailing(k, item);
    let hit_key = format!("palette-hit-{key}");
    let (title_el, title_hit) = highlighted_label(
        k,
        &title,
        query,
        k.ty.ui,
        if selected {
            k.c.text_base
        } else {
            k.c.text_muted
        },
        true,
        title.clone(),
        Some(hit_key.clone()),
    );
    let mut details = col().grow(1.0).min_w(0.0).gap(1.0).child(title_el);
    if let Some(meta) = &meta {
        let (meta_el, _) = highlighted_label(
            k,
            meta,
            query,
            k.ty.small,
            k.c.text_faint,
            true,
            meta.clone(),
            (!title_hit).then_some(hit_key),
        );
        details = details.child(meta_el);
    }
    let mut content = row()
        .w_full()
        .h(ROW_HEIGHT)
        .px(12.0)
        .gap(10.0)
        .center_y()
        .radius(k.radius.md)
        .fill(if selected {
            selection_fill(k)
        } else {
            Color::TRANSPARENT
        })
        .child(icon_tile(
            28.0,
            item_icon(item),
            14.0,
            if selected {
                k.c.icon_accent
            } else {
                k.c.icon_muted
            },
            if selected {
                k.c.bg_accent.alpha(0.16)
            } else {
                k.c.layer_02
            },
        ))
        .child(details);
    if let Some(trailing) = trailing {
        content = content.child(trailing);
    }
    k.interactive(content)
        .key(key)
        .role("option")
        .label(help.clone())
        .focus_selected(selected)
        .help(help)
        .on_press(move |s: &mut State, tx: &mut Tx| s.execute_palette_item(&press, tx))
}

#[allow(clippy::too_many_arguments)]
fn highlighted_label(
    k: &Kit,
    content: &str,
    query: &str,
    font: TextStyle,
    color: Color,
    truncate: bool,
    help: String,
    highlight_key: Option<String>,
) -> (El, bool) {
    let ranges = query_ranges(content, query);
    let mut text_el = text(content.to_string()).font(font).color(color);
    if truncate {
        text_el = text_el.truncate();
    }
    let mut painted = false;
    if !ranges.is_empty() {
        let bg = if k.dark {
            k.alpha(k.c.warning.icon, 0.28)
        } else {
            k.alpha(k.c.warning.icon, 0.34)
        };
        let mut key = highlight_key;
        let highlights: Vec<TextHighlight> = ranges
            .into_iter()
            .map(|range| {
                painted = true;
                let mut highlight = TextHighlight::new(range, bg);
                if let Some(key) = key.take() {
                    highlight = highlight.key(key);
                }
                highlight
            })
            .collect();
        text_el = text_el.text_highlights(highlights);
    }
    (text_el.help(help), painted)
}

fn query_ranges(content: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    for token in query.split_whitespace() {
        if let Some(found) = match_field(content, token) {
            ranges.extend(found.ranges);
        }
    }
    ranges.sort_by_key(|range| (range.start, range.end));
    let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut()
            && range.start <= last.end
        {
            last.end = last.end.max(range.end);
            continue;
        }
        merged.push(range);
    }
    merged
}

/// Fit the result viewport to complete section headers/rows so the resting list never cuts a
/// row in half, and let it scroll once the complete children exceed the bounded height.
fn palette_list_height(heights: &[f32]) -> f32 {
    let natural = LIST_PADDING * 2.0
        + heights.iter().sum::<f32>()
        + heights.len().saturating_sub(1) as f32 * LIST_GAP;
    if natural <= LIST_MAX_HEIGHT {
        return natural;
    }
    let mut used = LIST_PADDING;
    let mut height = LIST_PADDING * 2.0;
    for (index, child) in heights.iter().enumerate() {
        if index > 0 {
            used += LIST_GAP;
        }
        if used + child > LIST_MAX_HEIGHT {
            break;
        }
        used += child;
        height = used;
    }
    height
}

fn empty_state(k: &Kit, query: &str, filter: PaletteFilter) -> El {
    if filter != PaletteFilter::All {
        let title = if query.is_empty() {
            format!("No {} to show", filter.empty_noun())
        } else {
            format!("No {} match “{query}”", filter.empty_noun())
        };
        let show_all = rune_kit::Button::new("Show all results")
            .variant(rune_kit::ButtonVariant::Outline)
            .control_size(rune_kit::ControlSize::Small)
            .press_on_return(true)
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.set_palette_filter(PaletteFilter::All);
                tx.scroll_to_y("palette-results", 0.0);
                tx.focus("palette-input", false);
            })
            .build(k)
            .key("palette-show-all")
            .hit_slop_xy(0.0, INLINE_HIT_SLOP);
        return el()
            .key("palette-results")
            .w_full()
            .h(FILTERED_EMPTY_HEIGHT)
            .center()
            .child(
                col()
                    .items_center()
                    .gap(8.0)
                    .child(icon(&icons::SEARCH, 22.0).color(k.c.icon_faint))
                    .child(text(title).font(k.ty.ui_medium).color(k.c.text_muted))
                    .child(show_all),
            );
    }
    el().key("palette-results")
        .w_full()
        .h(EMPTY_HEIGHT)
        .center()
        .child(
            col()
                .items_center()
                .gap(6.0)
                .child(icon(&icons::SEARCH, 22.0).color(k.c.icon_faint))
                .child(
                    text(format!("No matches for “{query}”"))
                        .font(k.ty.ui_medium)
                        .color(k.c.text_muted),
                )
                .child(
                    text("Try a repository, pull request, branch, run or command.")
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        )
}

fn footer_hint(k: &Kit, keys: &str, label: &str) -> El {
    row()
        .gap(5.0)
        .center_y()
        .child(key_hint(k, keys))
        .child(text(label).font(k.ty.small).color(k.c.text_faint))
}

fn key_hint(k: &Kit, label: &str) -> El {
    row()
        .h(20.0)
        .px(6.0)
        .center()
        .radius(k.radius.sm)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_base)
        .child(text(label).font(k.ty.small).color(k.c.text_faint))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Org, Pipeline, Project, PullRequest, Repo};

    fn state_with(
        repos: Vec<Repo>,
        prs_open: Vec<PullRequest>,
        pipelines: Vec<Pipeline>,
        query: &str,
    ) -> State {
        let mut state = State::init();
        state.backend = None;
        let org = Org::new("contoso", "https://dev.azure.com/contoso");
        let project = Project {
            org_url: org.url.clone(),
            org_name: org.name.clone(),
            name: "Platform".into(),
            id: "project-1".into(),
            description: String::new(),
            visibility: "private".into(),
            last_update: None,
            selected: true,
        };
        let snapshot = Snapshot {
            org_url: org.url.clone(),
            project: project.name.clone(),
            repos,
            pipelines,
            prs_open,
            ..Snapshot::default()
        };
        state.snapshots.insert(
            Snapshot::key(&snapshot.org_url, &snapshot.project),
            snapshot,
        );
        state.selected = [project.key()].into_iter().collect();
        state.projects = vec![project];
        state.orgs = vec![org];
        state.open_palette();
        state.palette = rune::TextEdit::new(query);
        state
    }

    fn repo(id: &str, name: &str) -> Repo {
        Repo {
            org_url: "https://dev.azure.com/contoso".into(),
            org_name: "contoso".into(),
            project: "Platform".into(),
            id: id.into(),
            name: name.into(),
            default_branch: "main".into(),
            ..Repo::default()
        }
    }

    fn pr(id: i64, title: &str) -> PullRequest {
        PullRequest {
            org_url: "https://dev.azure.com/contoso".into(),
            org_name: "contoso".into(),
            project: "Platform".into(),
            repo: "Catalog".into(),
            id,
            title: title.into(),
            ..PullRequest::default()
        }
    }

    fn pipeline(id: i64, name: &str) -> Pipeline {
        Pipeline {
            org_url: "https://dev.azure.com/contoso".into(),
            org_name: "contoso".into(),
            project: "Platform".into(),
            id,
            name: name.into(),
            ..Pipeline::default()
        }
    }

    #[test]
    fn an_empty_palette_starts_with_commands_and_is_capped() {
        let repos = (0..30)
            .map(|n| repo(&format!("repo-{n}"), &format!("Service {n:02}")))
            .collect();
        let state = state_with(repos, Vec::new(), Vec::new(), "");
        let results = results(&state);

        assert!(results.len() <= MAX_RESULTS);
        assert!(
            matches!(
                results.first(),
                Some(PaletteItem::Command(PaletteCommand::Dashboard))
            ),
            "commands should lead the empty palette"
        );
        let command_count = results
            .iter()
            .filter(|item| matches!(item, PaletteItem::Command(_)))
            .count();
        assert_eq!(command_count, PaletteCommand::ALL.len());
        assert_eq!(
            results
                .iter()
                .filter(|item| matches!(item, PaletteItem::Repository(_)))
                .count(),
            EMPTY_GROUP_LIMIT
        );
    }

    #[test]
    fn startswith_matches_rank_ahead_of_substrings() {
        let state = state_with(
            vec![
                repo("repo-a", "My Catalog"),
                repo("repo-b", "Catalog Tools"),
                repo("repo-c", "Gateway"),
            ],
            Vec::new(),
            Vec::new(),
            "catalog",
        );
        let repos: Vec<Repo> = results(&state)
            .into_iter()
            .filter_map(|item| match item {
                PaletteItem::Repository(repo) => Some(*repo),
                _ => None,
            })
            .collect();
        assert_eq!(
            repos
                .iter()
                .map(|repo| repo.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Catalog Tools", "My Catalog"]
        );
    }

    #[test]
    fn searches_cover_pull_requests_pipelines_and_command_keywords() {
        let state = state_with(
            vec![repo("repo-catalog", "Catalog")],
            vec![pr(7, "feat: expose catalog pagination")],
            vec![pipeline(101, "Catalog CI")],
            "catalog",
        );
        let found = results(&state);
        assert!(
            found.iter().any(
                |item| matches!(item, PaletteItem::Repository(repo) if repo.name == "Catalog")
            )
        );
        assert!(found.iter().any(
            |item| matches!(item, PaletteItem::PullRequest(pr) if pr.title.contains("catalog"))
        ));
        assert!(found.iter().any(
            |item| matches!(item, PaletteItem::Pipeline(pipeline) if pipeline.name == "Catalog CI")
        ));

        let state = state_with(Vec::new(), Vec::new(), Vec::new(), "preferences");
        assert!(
            results(&state)
                .iter()
                .any(|item| matches!(item, PaletteItem::Command(PaletteCommand::Settings)))
        );
    }

    #[test]
    fn pull_requests_are_deduplicated_and_results_stay_capped() {
        let same = pr(7, "Shared pull request");
        let mut state = state_with(Vec::new(), vec![same.clone()], Vec::new(), "shared");
        state
            .snapshots
            .values_mut()
            .next()
            .expect("snapshot")
            .prs_merged
            .push(same);
        assert_eq!(
            results(&state)
                .iter()
                .filter(|item| matches!(item, PaletteItem::PullRequest(_)))
                .count(),
            1
        );

        let mut many = Vec::new();
        for n in 0..20 {
            many.push(pr(n, &format!("Match {n:02}")));
        }
        let state = state_with(Vec::new(), many, Vec::new(), "match");
        assert!(
            results(&state).len() <= MAX_PER_GROUP,
            "a single group should stay capped"
        );
    }
    #[test]
    fn fuzzy_subsequence_and_multi_token_queries_find_cached_items() {
        let state = state_with(
            vec![repo("repo-cgw", "Catalog Gateway")],
            Vec::new(),
            Vec::new(),
            "ctlg",
        );
        assert!(
            results(&state).iter().any(
                |item| matches!(item, PaletteItem::Repository(repo) if repo.name == "Catalog Gateway")
            ),
            "a compact subsequence should find a cached repository"
        );
        let multi = state_with(
            vec![repo("repo-cgw", "Catalog Gateway")],
            Vec::new(),
            Vec::new(),
            "gateway catalog",
        );
        assert!(
            results(&multi).iter().any(
                |item| matches!(item, PaletteItem::Repository(repo) if repo.name == "Catalog Gateway")
            ),
            "tokens may match different metadata fields"
        );
        assert!(
            !results(&multi).iter().any(|item| matches!(
                item,
                PaletteItem::Command(PaletteCommand::Settings | PaletteCommand::Attention)
            )),
            "long keyword lists must not produce accidental fuzzy command hits"
        );
    }

    #[test]
    fn inbox_history_pull_requests_are_searchable() {
        let mut state = state_with(
            vec![repo("repo-catalog", "Catalog")],
            Vec::new(),
            Vec::new(),
            "archived",
        );
        state
            .pr_inbox_history
            .rows
            .push(pr(99, "chore: archived catalog cleanup"));
        assert!(
            results(&state)
                .iter()
                .any(|item| matches!(item, PaletteItem::PullRequest(row) if row.id == 99)),
            "lazy inbox history rows should appear in the palette"
        );
    }

    #[test]
    fn pipeline_runs_branches_and_tags_are_searchable() {
        let mut state = state_with(
            vec![repo("repo-catalog", "Catalog")],
            Vec::new(),
            Vec::new(),
            "20261201.7",
        );
        let run = crate::model::PipelineRun {
            org_url: "https://dev.azure.com/contoso".into(),
            org_name: "contoso".into(),
            project: "Platform".into(),
            pipeline_id: 101,
            pipeline_name: "Catalog CI".into(),
            id: 9001,
            build_number: "20261201.7".into(),
            status: "completed".into(),
            result: "failed".into(),
            source_branch: "main".into(),
            repo: "Catalog".into(),
            ..crate::model::PipelineRun::default()
        };
        state
            .snapshots
            .values_mut()
            .next()
            .expect("snapshot")
            .runs
            .push(run);
        assert!(
            results(&state)
                .iter()
                .any(|item| matches!(item, PaletteItem::Run(run) if run.id == 9001)),
            "pipeline runs should be searchable"
        );

        let repo = repo("repo-catalog", "Catalog");
        let branch = "feature/catalog-cache";
        state.palette = rune::TextEdit::new("catalog-cache");
        state.repo_branches.insert(
            branch_key(&repo.org_url, &repo.project, &repo.name),
            crate::state::BranchState {
                branches: vec![branch.into()],
                ..crate::state::BranchState::default()
            },
        );
        assert!(
            results(&state).iter().any(|item| matches!(
                item,
                PaletteItem::Ref { kind: RepoRefKind::Branch, name, .. } if name == branch
            )),
            "cached branches should be searchable"
        );

        state.palette = rune::TextEdit::new("v9.9.9");
        state.repo_tags.insert(
            repo.key(),
            crate::state::RepoTagState {
                tags: vec![crate::model::RepoTag {
                    name: "v9.9.9".into(),
                    commit: "abc123".into(),
                    ..crate::model::RepoTag::default()
                }],
                loading: false,
                error: None,
            },
        );
        assert!(
            results(&state).iter().any(|item| matches!(
                item,
                PaletteItem::Ref { kind: RepoRefKind::Tag, name, .. } if name == "v9.9.9"
            )),
            "cached tags should be searchable"
        );
    }

    #[test]
    fn query_highlights_paint_contiguous_and_fuzzy_matches() {
        let ranges = query_ranges("Catalog Gateway", "catalog");
        assert_eq!(ranges, vec![0..7]);
        let fuzzy = query_ranges("Catalog Gateway", "ctlg");
        assert!(!fuzzy.is_empty());
        assert!(fuzzy.iter().all(|range| range.end > range.start));
        assert!(query_ranges("Catalog", "zzz").is_empty());
    }
    #[test]
    fn ranked_totals_count_matches_before_caps() {
        let mut many = Vec::new();
        for n in 0..20 {
            many.push(pr(n, &format!("Match {n:02}")));
        }
        let state = state_with(Vec::new(), many, Vec::new(), "match");
        let ranked = ranked(&state);
        assert_eq!(ranked.total_matches, 20);
        assert_eq!(
            ranked.visible, 12,
            "the group cap still bounds visible rows"
        );
        let section = &ranked.sections[0];
        assert_eq!(section.total_matches, 20);
        assert_eq!(section.count_label(), "12 of 20");
    }

    fn catalog_state(query: &str) -> State {
        let mut state = state_with(
            vec![
                repo("repo-catalog", "Catalog"),
                repo("repo-gateway", "Gateway"),
            ],
            vec![pr(7, "feat: expose catalog pagination")],
            vec![pipeline(101, "Catalog CI")],
            query,
        );
        let snapshot = state.snapshots.values_mut().next().expect("snapshot");
        snapshot.runs.push(crate::model::PipelineRun {
            org_url: "https://dev.azure.com/contoso".into(),
            org_name: "contoso".into(),
            project: "Platform".into(),
            pipeline_id: 101,
            pipeline_name: "Catalog CI".into(),
            id: 9001,
            build_number: "20261201.7".into(),
            status: "completed".into(),
            result: "failed".into(),
            source_branch: "main".into(),
            repo: "Catalog".into(),
            ..crate::model::PipelineRun::default()
        });
        let catalog = repo("repo-catalog", "Catalog");
        state.repo_branches.insert(
            branch_key(&catalog.org_url, &catalog.project, &catalog.name),
            crate::state::BranchState {
                branches: vec!["feature/catalog-cache".into()],
                ..crate::state::BranchState::default()
            },
        );
        state.repo_tags.insert(
            catalog.key(),
            crate::state::RepoTagState {
                tags: vec![crate::model::RepoTag {
                    name: "catalog-v1".into(),
                    commit: "abc123".into(),
                    ..crate::model::RepoTag::default()
                }],
                loading: false,
                error: None,
            },
        );
        state
    }

    #[test]
    fn filter_options_cover_every_group_with_unique_labels_and_keys() {
        let labels: Vec<&str> = PaletteFilter::ALL.iter().map(|f| f.label()).collect();
        assert_eq!(
            labels,
            vec![
                "All",
                "Pull requests",
                "Pipelines",
                "Repositories",
                "Branches & tags",
                "Commands"
            ]
        );
        let slugs: HashSet<&str> = PaletteFilter::ALL.iter().map(|f| f.slug()).collect();
        assert_eq!(slugs.len(), PaletteFilter::ALL.len());
        assert_eq!(PaletteFilter::default(), PaletteFilter::All);
    }

    #[test]
    fn filters_exclude_other_groups_and_count_only_the_filtered_set() {
        let mut state = catalog_state("catalog");
        let all = ranked(&state);
        let all_total = all.total_matches;
        assert!(
            all_total >= 6,
            "fixture should match every group: {all_total}"
        );

        for (filter, expected) in [
            (
                PaletteFilter::PullRequests,
                vec![PaletteItem::PullRequest(Box::new(pr(
                    7,
                    "feat: expose catalog pagination",
                )))],
            ),
            (
                PaletteFilter::Repositories,
                vec![PaletteItem::Repository(Box::new(repo(
                    "repo-catalog",
                    "Catalog",
                )))],
            ),
        ] {
            state.set_palette_filter(filter);
            let filtered = ranked(&state);
            assert_eq!(filtered.total_matches, expected.len(), "{filter:?}");
            assert_eq!(filtered.visible, expected.len(), "{filter:?}");
            let items = results(&state);
            assert_eq!(items.len(), expected.len(), "{filter:?}");
            assert!(
                items
                    .iter()
                    .zip(&expected)
                    .all(|(a, b)| std::mem::discriminant(a) == std::mem::discriminant(b)),
                "{filter:?} should keep only its own group"
            );
            // Section counts describe the filtered set, not the unfiltered one.
            let section = &filtered.sections[0];
            assert_eq!(section.total_matches, filtered.total_matches);
        }

        state.set_palette_filter(PaletteFilter::Branches);
        let branches = results(&state);
        assert_eq!(branches.len(), 2, "branches and tags belong to one filter");
        assert!(
            branches
                .iter()
                .all(|item| matches!(item, PaletteItem::Ref { .. }))
        );

        state.set_palette_filter(PaletteFilter::Commands);
        let ranked_commands = ranked(&state);
        assert_eq!(ranked_commands.total_matches, 0);
        assert!(ranked_commands.sections.is_empty());
        assert!(results(&state).is_empty());
    }

    #[test]
    fn pipelines_filter_shows_definitions_and_runs_together() {
        let mut state = catalog_state("catalog");
        state.set_palette_filter(PaletteFilter::Pipelines);
        let filtered = ranked(&state);
        assert_eq!(filtered.total_matches, 2);
        assert_eq!(filtered.visible, 2);
        let labels: Vec<&str> = filtered.sections.iter().map(|s| s.label()).collect();
        assert_eq!(labels, vec!["Pipelines", "Pipeline runs"]);
        assert!(matches!(
            filtered.sections[0].items.as_slice(),
            [PaletteItem::Pipeline(pipeline)] if pipeline.id == 101
        ));
        assert!(matches!(
            filtered.sections[1].items.as_slice(),
            [PaletteItem::Run(run)] if run.id == 9001
        ));
    }

    #[test]
    fn query_and_filter_combine_and_the_filter_clears_caps_only_when_narrowed() {
        let mut state = catalog_state("gateway");
        state.set_palette_filter(PaletteFilter::PullRequests);
        assert!(results(&state).is_empty());
        assert_eq!(ranked(&state).total_matches, 0);

        state.palette = rune::TextEdit::new("catalog");
        state.set_palette_filter(PaletteFilter::Repositories);
        let filtered = results(&state);
        assert_eq!(filtered.len(), 1);
        assert!(matches!(
            &filtered[0],
            PaletteItem::Repository(repo) if repo.name == "Catalog"
        ));

        // A narrowed empty query lists up to the per-group cap instead of the three-item taste.
        let prs = (0..5)
            .map(|n| pr(n, &format!("Catalog change {n}")))
            .collect();
        let mut state = state_with(Vec::new(), prs, Vec::new(), "");
        assert_eq!(
            ranked(&state)
                .sections
                .iter()
                .find(|s| s.label() == "Pull requests")
                .map(|s| s.items.len()),
            Some(EMPTY_GROUP_LIMIT)
        );
        state.set_palette_filter(PaletteFilter::PullRequests);
        let narrowed = ranked(&state);
        assert_eq!(narrowed.total_matches, 5);
        assert_eq!(narrowed.visible, 5);
    }

    #[test]
    fn pull_request_numbers_match_with_or_without_hash_and_rank_exact_first() {
        let prs = vec![
            pr(315260, "Catalog prefix sibling"),
            pr(31526, "Catalog exact match"),
            pr(9001, "Fix 31526 in title only"),
            pr(3152, "Catalog shorter number"),
        ];
        let mut state = state_with(Vec::new(), prs, Vec::new(), "#31526");
        let exact: Vec<i64> = results(&state)
            .into_iter()
            .filter_map(|item| match item {
                PaletteItem::PullRequest(pr) => Some(pr.id),
                _ => None,
            })
            .collect();
        assert_eq!(exact.first(), Some(&31526), "#31526 must rank exact first");
        assert!(exact.contains(&315260), "a prefix match remains searchable");
        assert!(
            !exact.contains(&9001) && !exact.contains(&3152),
            "digits-only queries match PR numbers, not unrelated titles or fuzzy digits: {exact:?}"
        );

        state.palette = rune::TextEdit::new("31526");
        let bare: Vec<i64> = results(&state)
            .into_iter()
            .filter_map(|item| match item {
                PaletteItem::PullRequest(pr) => Some(pr.id),
                _ => None,
            })
            .collect();
        assert_eq!(
            bare.first(),
            Some(&31526),
            "bare number must rank exact first"
        );
        assert!(bare.contains(&315260));

        state.set_palette_filter(PaletteFilter::PullRequests);
        state.palette = rune::TextEdit::new("#31526");
        let filtered = ranked(&state);
        assert_eq!(filtered.total_matches, 2);
        assert!(filtered.sections[0].items.iter().all(|item| matches!(
            item,
            PaletteItem::PullRequest(pr) if pr.id == 31526 || pr.id == 315260
        )));
        assert!(matches!(
            filtered.sections[0].items.first(),
            Some(PaletteItem::PullRequest(pr)) if pr.id == 31526
        ));

        // A digits-only query that matches no PR number stays empty instead of inventing a
        // title or fuzzy match.
        state.palette = rune::TextEdit::new("#99999");
        assert!(results(&state).is_empty());
        state.set_palette_filter(PaletteFilter::All);
        state.palette = rune::TextEdit::new("3152");
        let fuzzy_prefix: Vec<i64> = results(&state)
            .into_iter()
            .filter_map(|item| match item {
                PaletteItem::PullRequest(pr) => Some(pr.id),
                _ => None,
            })
            .collect();
        assert_eq!(
            fuzzy_prefix.first(),
            Some(&3152),
            "exact matches stay ahead of prefix matches"
        );
        assert!(pr_number_query("#").is_none());
        assert!(pr_number_query(" #31526 ").is_some());
        assert!(pr_number_query("abc31526").is_none());
    }

    #[test]
    fn changing_the_filter_resets_the_selected_row() {
        let mut state = catalog_state("catalog");
        state.palette_index = 4;
        state.set_palette_filter(PaletteFilter::Pipelines);
        assert_eq!(state.palette_index, 0);
        assert!(selected(&state).is_some());
    }

    #[test]
    fn run_metadata_does_not_repeat_the_pipeline_title() {
        let run = crate::model::PipelineRun {
            pipeline_name: "Catalog CI".into(),
            build_number: "20261129.4".into(),
            project: "Platform".into(),
            source_branch: "main".into(),
            ..crate::model::PipelineRun::default()
        };
        let meta = item_meta(&PaletteItem::Run(Box::new(run))).expect("run meta");
        assert_eq!(meta, "Run #20261129.4 in Platform on main");
        assert!(!meta.contains("Catalog CI"));
    }
}
