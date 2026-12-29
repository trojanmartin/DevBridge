//! The canonical popover branch/tag picker shared by repository surfaces.

use std::rc::Rc;

use rune::{Color, El, ScrollSpec, col, icon, row, text};
use rune_kit::{Kit, ScrollBar, Spinner, TextInput};

use super::components::*;
use crate::explorer::{RepoRef, RepoRefKind};
use crate::icons;
use crate::model::Repo;
use crate::state::{BranchEntry, State};

/// How many rows one group may render before the picker asks the user to narrow the filter.
const REF_ROW_CAP: usize = 60;

type ChooseRef = dyn Fn(&mut State, RepoRefKind, &str);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RefPickerMode {
    BranchesAndTags,
    #[allow(dead_code)]
    BranchesOnly,
}

impl RefPickerMode {
    fn includes_tags(self) -> bool {
        matches!(self, Self::BranchesAndTags)
    }
}

/// A branch picker popover with a filter field and scroll-faded row list.
///
/// Rows come from [`State::branch_picker_entries`], so policy-protected branches lead and carry
/// the shared default/protected badges everywhere. `key_prefix` namespaces the root, filter and
/// row keys. `on_filter_edit` returns the persisted filter field; `on_choose` commits the picked
/// ref and the picker blurs the focused control afterwards.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ref_picker(
    s: &State,
    k: &Kit,
    repo: &Repo,
    filter: &rune::TextEdit,
    current: Option<&RepoRef>,
    key_prefix: &str,
    mode: RefPickerMode,
    on_filter_edit: impl Fn(&mut State) -> &mut rune::TextEdit + 'static,
    on_choose: impl Fn(&mut State, RepoRefKind, &str) + 'static,
) -> El {
    let query = filter.text.trim().to_ascii_lowercase();
    let branches = s.branch_state(&repo.org_url, &repo.project, &repo.name);
    let entries = s.branch_picker_entries(&repo.org_url, &repo.project, &repo.name);
    let tags = mode
        .includes_tags()
        .then(|| s.repo_tags.get(&repo.key()))
        .flatten();
    let on_choose: Rc<ChooseRef> = Rc::new(on_choose);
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
    } else if branches.is_some() {
        // Protected branches lead the picker; protection from a later reply reorders the rows.
        let rows: Vec<&BranchEntry> = entries
            .iter()
            .filter(|entry| query.is_empty() || entry.name.to_ascii_lowercase().contains(&query))
            .take(REF_ROW_CAP)
            .collect();
        let remaining = entries
            .iter()
            .filter(|entry| query.is_empty() || entry.name.to_ascii_lowercase().contains(&query))
            .count()
            .saturating_sub(rows.len());
        if !rows.is_empty() {
            any = true;
            body = body.child(ref_group_header(k, "Branches"));
            for entry in rows {
                body = body.child(ref_row(
                    k,
                    RepoRefKind::Branch,
                    &entry.name,
                    current,
                    Some(entry),
                    &format!("{key_prefix}-branch-{}", entry.name),
                    &on_choose,
                ));
            }
            if remaining > 0 {
                body = body.child(
                    text(format!("{remaining} more. Keep typing to narrow."))
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .padding(6.0),
                );
            }
        }
    }

    if mode.includes_tags() {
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
            let rows: Vec<&str> = tags
                .tags
                .iter()
                .filter(|tag| query.is_empty() || tag.name.to_ascii_lowercase().contains(&query))
                .take(REF_ROW_CAP)
                .map(|tag| tag.name.as_str())
                .collect();
            let remaining = tags
                .tags
                .iter()
                .filter(|tag| query.is_empty() || tag.name.to_ascii_lowercase().contains(&query))
                .count()
                .saturating_sub(rows.len());
            if !rows.is_empty() {
                any = true;
                body = body.child(ref_group_header(k, "Tags"));
                for tag in rows {
                    body = body.child(ref_row(
                        k,
                        RepoRefKind::Tag,
                        tag,
                        current,
                        None,
                        &format!("{key_prefix}-tag-{tag}"),
                        &on_choose,
                    ));
                }
                if remaining > 0 {
                    body = body.child(
                        text(format!("{remaining} more. Keep typing to narrow."))
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .padding(6.0),
                    );
                }
            }
        }
    }

    let loading =
        branches.is_some_and(|state| state.loading) || tags.is_some_and(|state| state.loading);
    if !any && !loading {
        let empty = match (mode.includes_tags(), query.is_empty()) {
            (true, true) => "No branches or tags found.",
            (true, false) => "No branches or tags match this filter.",
            (false, true) => "No branches found.",
            (false, false) => "No branches match this filter.",
        };
        body = body.child(
            text(empty)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .padding(6.0),
        );
    }

    let body = highlight_filter_matches(
        body,
        k,
        &[filter.text.as_str()],
        &format!("filter-hit-{key_prefix}-refs"),
    );
    let (filter_label, filter_placeholder) = match mode {
        RefPickerMode::BranchesAndTags => ("Find a branch or tag", "Filter branches and tags…"),
        RefPickerMode::BranchesOnly => ("Find a branch", "Filter branches…"),
    };
    col()
        .key(format!("{key_prefix}-ref-picker"))
        .w_full()
        .padding(10.0)
        .gap(8.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            TextInput::new(filter)
                .label(filter_label)
                .placeholder(filter_placeholder)
                .leading_icon(&icons::SEARCH)
                .clear_button()
                .width(None)
                .height(30.0)
                .on_edit(on_filter_edit)
                .build(k)
                .key(format!("{key_prefix}-ref-filter")),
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

fn ref_group_header(k: &Kit, label: &str) -> El {
    row()
        .w_full()
        .h(22.0)
        .px(6.0)
        .center_y()
        .child(section_label(k, label))
}

fn ref_row(
    k: &Kit,
    kind: RepoRefKind,
    name: &str,
    active: Option<&RepoRef>,
    entry: Option<&BranchEntry>,
    key: &str,
    on_choose: &Rc<ChooseRef>,
) -> El {
    let selected = active.is_some_and(|reference| reference.kind == kind && reference.name == name);
    let is_default = entry.is_some_and(|entry| entry.is_default);
    let is_protected = entry.is_some_and(|entry| entry.is_protected);
    let chosen = name.to_string();
    let choose = Rc::clone(on_choose);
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
                    .font(k.ty.ui)
                    .color(if selected {
                        k.c.text_base
                    } else {
                        k.c.text_muted
                    })
                    .grow(1.0)
                    .truncate(),
            )
            .child(branch_badges(k, is_default, is_protected)),
    )
    .key(key)
    .help(format!(
        "Browse {} {}",
        kind.label().to_ascii_lowercase(),
        name
    ))
    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
        choose(s, kind, &chosen);
        tx.blur();
    })
}
