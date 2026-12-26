//! The keyboard-first command palette: cached repositories, pull requests, pipelines and app
//! commands in one ranked list. It never fetches: results come from in-memory snapshots.

use std::collections::HashSet;
use std::sync::LazyLock;

use rune::{Color, El, Icon, KeyEvent, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{Kit, ScrollBar, TextInput};

use super::components::*;
use super::shortcut_label;
use crate::icons;
use crate::model::Snapshot;
use crate::state::{PaletteCommand, PaletteItem, State};

pub const MAX_RESULTS: usize = 18;
const MAX_PER_GROUP: usize = 12;
/// The empty palette shows every command, then a taste of each cached group.
const EMPTY_GROUP_LIMIT: usize = 3;
const ROW_HEIGHT: f32 = 44.0;
const SECTION_HEIGHT: f32 = 30.0;
const LIST_GAP: f32 = 2.0;
const LIST_PADDING: f32 = 8.0;
const LIST_MAX_HEIGHT: f32 = 430.0;
const PANEL_WIDTH: f32 = 620.0;
const PANEL_MAX_HEIGHT: f32 = 560.0;

static PALETTE_CHORD: LazyLock<rune::Chord> =
    LazyLock::new(|| rune::Chord::parse("mod+k").expect("valid chord"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    Commands,
    Repositories,
    PullRequests,
    Pipelines,
}

impl Group {
    const ALL: [Group; 4] = [
        Group::Commands,
        Group::Repositories,
        Group::PullRequests,
        Group::Pipelines,
    ];

    fn label(self) -> &'static str {
        match self {
            Group::Commands => "Commands",
            Group::Repositories => "Repositories",
            Group::PullRequests => "Pull requests",
            Group::Pipelines => "Pipelines",
        }
    }
}

/// A section of ranked results, in display order.
pub struct Section {
    group: Group,
    items: Vec<PaletteItem>,
}

impl Section {
    fn label(&self) -> &'static str {
        self.group.label()
    }
}

/// Ranked palette results grouped in display order. Search is case-insensitive and covers the
/// fields a person actually remembers: names, projects, organizations, authors, branches and
/// command keywords. Startswith matches sort ahead of plain substrings.
pub fn sections(s: &State) -> Vec<Section> {
    let query = s.palette.text.trim().to_lowercase();
    let mut out = Vec::new();
    let mut total = 0;
    for group in Group::ALL {
        if total >= MAX_RESULTS {
            break;
        }
        let mut items = match group {
            Group::Commands => commands(&query),
            Group::Repositories => repositories(s, &query),
            Group::PullRequests => pull_requests(s, &query),
            Group::Pipelines => pipelines(s, &query),
        };
        if query.is_empty() {
            if group != Group::Commands {
                items.truncate(EMPTY_GROUP_LIMIT);
            }
        } else {
            items.truncate(MAX_PER_GROUP);
        }
        let room = MAX_RESULTS - total;
        if items.len() > room {
            items.truncate(room);
        }
        if items.is_empty() {
            continue;
        }
        total += items.len();
        out.push(Section { group, items });
    }
    out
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

/// The palette panel. It is a normal overlay: the page behind it stays exactly as it was.
pub fn modal(s: &State, k: &Kit) -> El {
    let query = s.palette.text.trim();
    let sections = sections(s);
    let item_count: usize = sections.iter().map(|section| section.items.len()).sum();

    let mut list = col().w_full().padding(LIST_PADDING).gap(LIST_GAP);
    let selected_index = if item_count == 0 {
        0
    } else {
        s.palette_index.min(item_count - 1)
    };
    let mut index = 0;
    for section in &sections {
        list = list.child(section_row(k, section.label()));
        for item in &section.items {
            list = list.child(item_row(k, item, index, index == selected_index));
            index += 1;
        }
    }

    let content_height = if item_count == 0 {
        150.0
    } else {
        let children = (sections.len() + item_count) as f32;
        let rows = item_count as f32 * ROW_HEIGHT;
        let headers = sections.len() as f32 * SECTION_HEIGHT;
        let gaps = (children - 1.0).max(0.0) * LIST_GAP;
        (LIST_PADDING * 2.0 + rows + headers + gaps).min(LIST_MAX_HEIGHT)
    };
    let list_el = if item_count == 0 {
        empty_state(k, query)
    } else {
        el().key("palette-results")
            .w_full()
            .h(content_height)
            .child(
                col()
                    .w_full()
                    .h_full()
                    .scroll(ScrollSpec::default())
                    .scroll_edge_fade(12.0)
                    .child(list)
                    .scroll_bar(k),
            )
    };

    let search = TextInput::new(&s.palette)
        .label("Search repositories, pull requests, pipelines and commands")
        .placeholder("Search repositories, pull requests, pipelines and commands…")
        .leading_icon(&icons::SEARCH)
        .leading_icon_size(16.0)
        .text_style(ts(15.0, 400.0, 20.0))
        .plain()
        .width(None)
        .height(52.0)
        .on_edit(|s: &mut State| &mut s.palette)
        .on_change(|s: &mut State, _| s.palette_index = 0)
        .on_submit(|s: &mut State, tx: &mut Tx| execute_selected(s, tx))
        .build(k)
        .key("palette-input");

    let footer_label = format!(
        "{} result{}",
        item_count,
        if item_count == 1 { "" } else { "s" }
    );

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
                s.close_palette();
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
                s.close_palette();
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
                        .gap(12.0)
                        .center_y()
                        .grow(1.0)
                        .child(text("↑↓ Navigate").font(k.ty.small).color(k.c.text_faint))
                        .child(text("↵ Open").font(k.ty.small).color(k.c.text_faint))
                        .child(text("Esc Close").font(k.ty.small).color(k.c.text_faint)),
                )
                .child(text(footer_label).font(k.ty.small).color(k.c.text_faint)),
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

fn commands(query: &str) -> Vec<PaletteItem> {
    let mut items: Vec<(u8, PaletteItem)> = PaletteCommand::ALL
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
    let mut items: Vec<(u8, PaletteItem)> = Vec::new();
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

fn pull_requests(s: &State, query: &str) -> Vec<PaletteItem> {
    let mut seen = HashSet::new();
    let mut items: Vec<(u8, String, PaletteItem)> = Vec::new();
    for snapshot in cached_snapshots(s) {
        for pr in snapshot.prs_open.iter().chain(snapshot.prs_merged.iter()) {
            if !s.repo_allowed(&pr.org_url, &pr.project, &pr.repo) {
                continue;
            }
            if !seen.insert(pr.key()) {
                continue;
            }
            let score = match_score(
                &[
                    &pr.title,
                    &pr.repo,
                    &pr.author,
                    &pr.project,
                    &pr.org_name,
                    &pr.source,
                ],
                query,
            );
            if let Some(score) = score {
                items.push((
                    score,
                    pr.title.to_ascii_lowercase(),
                    PaletteItem::PullRequest(Box::new(pr.clone())),
                ));
            }
        }
    }
    sort_scored(&mut items);
    items.into_iter().map(|(_, _, item)| item).collect()
}

fn pipelines(s: &State, query: &str) -> Vec<PaletteItem> {
    let mut seen = HashSet::new();
    let mut items: Vec<(u8, String, PaletteItem)> = Vec::new();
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

/// `Some(0)` when a field starts with the query, `Some(1)` for a substring match, `None` when
/// nothing matches. An empty query matches everything so the empty palette stays useful.
fn match_score(fields: &[&str], query: &str) -> Option<u8> {
    if query.is_empty() {
        return Some(0);
    }
    let mut contains = false;
    for field in fields {
        let field = field.to_lowercase();
        if field.starts_with(query) {
            return Some(0);
        }
        contains |= field.contains(query);
    }
    contains.then_some(1)
}

fn sort_items(items: &mut [(u8, PaletteItem)]) {
    items.sort_by(|(a_score, a), (b_score, b)| {
        a_score.cmp(b_score).then_with(|| {
            item_title(a)
                .to_lowercase()
                .cmp(&item_title(b).to_lowercase())
        })
    });
}

fn sort_scored(items: &mut [(u8, String, PaletteItem)]) {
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
    }
}

fn command_meta(command: PaletteCommand) -> Option<&'static str> {
    match command {
        PaletteCommand::RefreshAll
        | PaletteCommand::AddOrganization
        | PaletteCommand::OpenAdoLink => Some(command.description()),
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
            PaletteCommand::Shortcuts => &icons::KEYBOARD,
            PaletteCommand::OpenAdoLink => &icons::LINK,
        },
        PaletteItem::Repository(_) => &icons::REPO,
        PaletteItem::PullRequest(_) => &icons::PULL_REQUEST,
        PaletteItem::Pipeline(_) => &icons::PIPELINE,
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
    }
}

fn section_row(k: &Kit, label: &str) -> El {
    row()
        .w_full()
        .h(SECTION_HEIGHT)
        .px(12.0)
        .center_y()
        .child(section_label(k, label).grow(1.0))
}

fn item_row(k: &Kit, item: &PaletteItem, index: usize, selected: bool) -> El {
    let key = row_key(item, index);
    let press = item.clone();
    let title = item_title(item).to_string();
    let meta = item_meta(item);
    let help = meta.clone().unwrap_or_else(|| title.clone());
    let trailing = item_trailing(k, item);
    let mut details = col().grow(1.0).min_w(0.0).gap(1.0).child(
        text(title.clone())
            .font(k.ty.ui)
            .color(if selected {
                k.c.text_base
            } else {
                k.c.text_muted
            })
            .truncate()
            .help(title),
    );
    if let Some(meta) = &meta {
        details = details.child(
            text(meta.clone())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate(),
        );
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
        .help(help)
        .on_press(move |s: &mut State, tx: &mut Tx| s.execute_palette_item(&press, tx))
}

fn empty_state(k: &Kit, query: &str) -> El {
    el().key("palette-results")
        .w_full()
        .h(150.0)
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
                    text("Try a repository, pull request, pipeline or command.")
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        )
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
}
