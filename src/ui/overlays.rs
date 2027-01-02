//! Modal overlays: organization setup, pipeline trigger, cancel confirmation, shortcuts and toast.

use rune::{ClipboardContent, Color, El, ScrollSpec, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, Combobox, ComboboxOption, ComboboxState, ControlSize, Dialog,
    DialogMetrics, Field, IconButton, IconButtonVariant, Kit, Menu, MenuItem, Placement, RadioItem,
    RadioSurface, ScrollBar, SegmentedControl, Spinner, TextArea, TextInput, popover,
};
use std::cell::Cell;
use std::rc::Rc;

use super::components::*;
use super::shortcut_label;
use crate::icons;
use crate::jira::JiraFollowupTarget;
use crate::model::{
    MergeStrategy, PipelineQueueStatus, PipelineRun, browser_web_url, canonical_web_url,
    project_web_url,
};
use crate::state::{
    JiraFollowupDraft, JiraFollowupSurface, PrActionKind, RepoCommitMenu, RepoFileCommitMode,
    RepoWriteKind, Screen, SidebarMenu, State, TriggerForm, UpdatePhase, validate_pr_target_change,
};
const MODAL_MAX_HEIGHT: f32 = 720.0;
const MODAL_VIEWPORT_MARGIN: f32 = 16.0;
/// Approximate height reserved for a modal's header, footer, gaps and padding when the middle
/// body is capped relative to the viewport.
const MODAL_CHROME_HEIGHT: f32 = 150.0;

thread_local! {
    static MODAL_VIEWPORT_HEIGHT: Cell<f32> = const { Cell::new(860.0) };
}

fn modal_max_height() -> f32 {
    let viewport = MODAL_VIEWPORT_HEIGHT.with(|height| height.get());
    (viewport - MODAL_VIEWPORT_MARGIN * 2.0).clamp(240.0, MODAL_MAX_HEIGHT)
}

fn modal_body_max_height(preferred: f32) -> f32 {
    preferred.min((modal_max_height() - MODAL_CHROME_HEIGHT).max(120.0))
}

pub fn collect(
    s: &State,
    k: &Kit,
    viewport_height: f32,
    attention_digest: &crate::attention::AttentionDigest,
    out: &mut Vec<El>,
    popover_layers: &mut Vec<El>,
) {
    MODAL_VIEWPORT_HEIGHT.with(|height| height.set(viewport_height));
    if s.shortcuts_open {
        out.push(shortcuts_modal(k));
    }
    if s.repo_actions_menu && s.screen == Screen::Repositories && s.selected_repo_ref().is_some() {
        out.extend(repo_actions_menu(s, k));
    }
    if s.repo_search_scope_open
        && s.screen == Screen::Repositories
        && s.repo_mode == crate::state::RepoMode::Files
        && s.repo_files_view == crate::state::RepoFilesView::Browse
        && s.selected_repo_ref().is_some()
    {
        out.push(repo_search_scope_menu(s, k));
    }
    if s.trigger.is_some() {
        out.push(trigger_modal(s, k));
    }
    if s.confirm_cancel.is_some() {
        out.extend(cancel_modal(s, k));
    }
    if s.pipeline_queue_confirm.is_some() {
        out.extend(pipeline_queue_modal(s, k));
    }
    if s.confirm_run_approval.is_some() {
        out.extend(run_approval_modal(s, k));
    }
    if s.confirm_remove_org.is_some() {
        out.extend(remove_org_modal(s, k));
    } else if s.org_form.open && s.screen != Screen::Setup {
        out.push(org_modal(s, k));
    }
    if s.confirm_reject.is_some() {
        out.extend(reject_pr_modal(s, k));
    }
    if s.merge_form.is_some() {
        out.extend(complete_pr_modal(s, k));
    }
    if s.pr_action.is_some() {
        out.extend(pr_action_modal(s, k, popover_layers));
    }
    if s.pr_create.is_some() {
        out.push(pr_create_modal(s, k, popover_layers));
    }
    if s.repo_create_form.is_some() {
        out.push(repo_create_sheet(s, k, popover_layers));
    }
    if s.repo_delete_form.is_some() {
        out.extend(repo_delete_sheet(s, k));
    }
    if s.repo_file_commit.is_some() {
        out.push(repo_file_commit_sheet(s, k, popover_layers));
    }
    if s.repo_edit_discard.is_some() {
        out.push(repo_edit_discard_modal(s, k));
    }
    if s.repo_refs_menu
        && s.screen == Screen::Repositories
        && s.repo_mode == crate::state::RepoMode::Files
        && s.repo_files_view == crate::state::RepoFilesView::Refs
        && s.selected_repo_ref().is_some()
    {
        out.push(repo_refs_menu(s, k));
    }
    if s.repo_commit_menu.is_some()
        && s.screen == Screen::Repositories
        && s.repo_mode == crate::state::RepoMode::Files
        && s.repo_files_view == crate::state::RepoFilesView::History
        && s.selected_repo_ref().is_some()
    {
        out.push(repo_commit_menu(s, k));
    }
    if s.repo_ref_menu.is_some()
        && s.screen == Screen::Repositories
        && s.repo_mode == crate::state::RepoMode::Files
        && s.repo_files_view == crate::state::RepoFilesView::Refs
        && s.selected_repo_ref().is_some()
    {
        out.push(repo_ref_menu(s, k));
    }
    if s.repo_branch_policy_popover.is_some()
        && s.screen == Screen::Repositories
        && s.repo_mode == crate::state::RepoMode::Files
        && s.selected_repo_ref().is_some_and(|repo| {
            s.repo_branch_policy_popover
                .as_ref()
                .is_some_and(|popover| {
                    popover.repo_key == s.repo_scope_key(&repo.org_url, &repo.project, &repo.name)
                })
        })
    {
        out.push(branch_policy_popover(s, k));
    }
    if s.jira_create.is_some() && s.selected_pr.is_some() {
        out.push(super::prs::jira_create_modal(s, k, popover_layers));
    }
    if s.pr_reviewers_form.is_some() {
        out.push(reviewers_modal(s, k));
    }
    if s.pr_action_menu.is_some() {
        out.push(pr_action_menu(s, k));
    }
    if s.pr_copy_link_menu.is_some() && s.selected_pr.is_some() {
        out.extend(pr_copy_link_menu(s, k));
    }
    if s.pr_row_menu.is_some() && s.screen == Screen::PullRequests && s.selected_pr.is_none() {
        out.push(pr_row_menu(s, k));
    }
    if s.pr_preset_menu.is_some() && s.screen == Screen::PullRequests && s.selected_pr.is_none() {
        out.push(pr_preset_menu(s, k));
    }
    if s.pr_preset_rename.is_some() && s.screen == Screen::PullRequests && s.selected_pr.is_none() {
        out.push(pr_preset_rename_popover(s, k));
    }
    if s.pipeline_filters_open && s.screen == Screen::Pipelines && s.run_view.is_none() {
        out.extend(pipeline_filters_popover(s, k));
    }
    if let Some(run) = &s.pipeline_run_menu
        && s.screen == Screen::Pipelines
        && s.run_view.is_none()
    {
        out.extend(pipeline_run_menu(s, k, run));
    }
    if let Some(pipeline) = &s.pipeline_detail_menu
        && s.screen == Screen::Pipelines
        && s.run_view.is_none()
    {
        out.extend(pipeline_detail_menu(s, k, pipeline));
    }
    if s.workspace_menu {
        out.push(super::sidebar::workspace_popover(s, k));
    }
    if s.sidebar_rail_repos {
        out.push(super::sidebar::rail_repos_popover(s, k));
    }
    if s.attention_open {
        out.push(super::attention::panel(s, k, attention_digest));
    }
    if let Some(menu) = &s.sidebar_menu {
        out.push(sidebar_row_menu(s, k, menu));
    }
    if s.link_form.open {
        out.push(super::link::modal(s, k));
    }
    if s.settings_open {
        out.push(super::settings::modal(s, k));
    }
    if s.update.modal_open {
        out.push(update_modal(s, k));
    }
    if s.whats_new.open {
        out.push(whats_new_modal(s, k));
    }
    if s.setup_welcome.open {
        out.push(super::welcome::modal(s, k));
    }
    if s.show_setup_tips && !s.setup_welcome.open {
        out.push(super::welcome::tips_modal(k));
    }
    if !s.other_modal_overlay_open()
        && matches!(s.screen, Screen::PullRequests | Screen::Repositories)
        && s.selected_pr.is_some()
        && s.diff_view.is_none()
        && let Some(pr) = s.selected_pr_ref()
        && s.pr_review_sheet_open(pr)
    {
        out.push(super::prs::pr_review_sheet(s, k, pr));
    }
    if let Some(toast) = &s.toast {
        out.push(toast_card(k, toast));
    }
    if s.palette_open {
        out.push(super::palette::modal(s, k));
    }
}

pub(super) fn modal_frame<S: 'static>(
    k: &Kit,
    key: &str,
    width: f32,
    content: El,
    dismiss: impl Fn(&mut S) + 'static,
) -> El {
    el().key(key)
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .center()
        .child(
            el().key(format!("{key}-scrim"))
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(Color::BLACK.alpha(0.52)),
        )
        .child(
            col()
                .w(width)
                .max_h(modal_max_height())
                .padding(20.0)
                .gap(14.0)
                .radius(k.radius.xl)
                .fill(k.c.layer_01)
                .border(1.0, k.c.border_strong)
                .box_shadow(rune::Shadow {
                    y: 18.0,
                    blur: 50.0,
                    color: Color::BLACK.alpha(0.4),
                    ..Default::default()
                })
                .modal(true, dismiss)
                .child(content),
        )
}

/// The app's dialog metrics and overlay elevation for native [`Dialog`] panels, matching the
/// shared modal frame: 10 pt corners, 20 pt padding, a strong 1 pt edge, the legacy 18/50 shadow
/// and the same 0.52 black scrim.
fn dialog_kit(k: &Kit) -> Kit {
    let mut kit = k.clone();
    kit.c.scrim = Color::BLACK.alpha(0.52);
    kit.elevation.overlay = vec![rune::Shadow {
        y: 18.0,
        blur: 50.0,
        color: Color::BLACK.alpha(0.4),
        ..Default::default()
    }];
    kit.metrics.dialog = Some(DialogMetrics {
        radius: k.radius.xl,
        padding: 20.0,
        title: Some(subpage(k)),
        fill: Some(k.c.layer_01),
        border_width: 1.0,
        border_color: Some(k.c.border_strong),
        close_button_size: Some(ControlSize::Large),
    });
    kit
}

fn native_dialog_elements(k: &Kit, dialog: Dialog) -> Vec<El> {
    let mut elements = Vec::new();
    dialog.build(&dialog_kit(k), &mut elements);
    elements
}

/// Keeps a historical outer overlay key on the native dialog layer without adding another modal
/// surface or scrim.
fn wrap_dialog_root(root_key: &str, elements: Vec<El>) -> Vec<El> {
    let mut root = el().key(root_key).absolute(0.0, 0.0).w_full().h_full();
    for element in elements {
        root = root.child(element);
    }
    vec![root]
}

/// A right-side sheet on the same dimmed backdrop as [`modal_frame`]. The panel owns the
/// modal dismissal, so Escape, an outside click and the close button all route through the
/// form's own close callback and its busy guard.
pub(super) fn sheet_frame<S: 'static>(
    k: &Kit,
    key: &str,
    panel_key: &str,
    label: &str,
    width: f32,
    content: El,
    dismiss: impl Fn(&mut S) + 'static,
) -> El {
    el().key(key)
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .child(
            el().key(format!("{key}-scrim"))
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(Color::BLACK.alpha(0.52)),
        )
        .child(
            row().w_full().h_full().justify_end().child(
                col()
                    .key(panel_key)
                    .role("dialog")
                    .label(label)
                    .w(width)
                    .h_full()
                    .padding(20.0)
                    .gap(12.0)
                    .fill(k.c.layer_01)
                    .border_sides([0.0, 0.0, 0.0, 1.0], k.c.border_strong)
                    .box_shadow(rune::Shadow {
                        y: 0.0,
                        blur: 40.0,
                        color: Color::BLACK.alpha(0.32),
                        ..Default::default()
                    })
                    .modal(true, dismiss)
                    .child(content),
            ),
        )
}

pub(super) fn modal_header<S: 'static>(
    k: &Kit,
    title: &str,
    subtitle: &str,
    close_key: &str,
    close: impl Fn(&mut S) + 'static,
) -> El {
    let mut heading = col()
        .grow(1.0)
        .gap(2.0)
        .child(text(title).font(subpage(k)).color(k.c.text_base));
    if !subtitle.is_empty() {
        heading = heading.child(text(subtitle).font(k.ty.small).color(k.c.text_muted));
    }
    row()
        .w_full()
        .gap(10.0)
        .items_start()
        .child(heading)
        .child(close_button(k, "Close", close).key(close_key))
}

fn org_modal(s: &State, k: &Kit) -> El {
    let form = &s.org_form;
    let filter = form.filter.text.trim().to_ascii_lowercase();
    let visible: Vec<&crate::model::Project> = form
        .projects
        .iter()
        .filter(|project| {
            filter.is_empty()
                || project.name.to_ascii_lowercase().contains(&filter)
                || project.description.to_ascii_lowercase().contains(&filter)
        })
        .collect();
    let mut content = col().w_full().gap(14.0).child(modal_header(
        k,
        "Add organization",
        "Connect an Azure DevOps organization and choose projects to monitor.",
        "org-modal-close",
        |s: &mut State| s.close_org_form(),
    ));

    if form.projects.is_empty() {
        content = content.child(
            Field::new()
                .label("Organization")
                .control(
                    TextInput::new(&form.input)
                        .label("Organization")
                        .placeholder("https://dev.azure.com/contoso")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.org_form.input)
                        .on_submit(|s: &mut State, _| s.fetch_org_projects())
                        .build(k)
                        .help("Type the organization name after https://dev.azure.com/, or replace the whole URL."),
                )
                .build(k),
        );
        let mut actions = row().w_full().gap(8.0).center_y();
        actions = actions
            .child(
                Button::new(if form.loading {
                    "Fetching…"
                } else {
                    "Fetch projects"
                })
                .variant(ButtonVariant::Submit)
                .disabled(form.loading)
                .on_press(|s: &mut State| s.fetch_org_projects())
                .build(k),
            )
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::GhostMuted)
                    .on_press(|s: &mut State| s.close_org_form())
                    .build(k),
            );
        if form.loading {
            actions = actions.child(Spinner::new().size(14.0).build(k));
        }
        content = content.child(actions);
        if let Some(default) = &s.env.default_org {
            let default_name = crate::az::org_name_from_url(default);
            content = content.child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(
                        text(format!(
                            "Azure CLI's default organization is {default_name}."
                        ))
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .grow(1.0),
                    )
                    .child(text_action(
                        k,
                        &format!("Use {default_name}"),
                        k.c.text_accent,
                        |s: &mut State| s.use_default_org(),
                    )),
            );
        }
    } else {
        let org_name = form
            .org
            .as_ref()
            .map(|o| o.name.clone())
            .unwrap_or_default();
        content = content.child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(
                    text(format!(
                        "{} of {} projects in {org_name}",
                        visible.len(),
                        form.projects.len()
                    ))
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .grow(1.0),
                )
                .child(text_action(k, "Select shown", k.c.text_accent, {
                    let names: Vec<String> = visible.iter().map(|p| p.name.clone()).collect();
                    move |s: &mut State| s.org_form.chosen.extend(names.clone())
                }))
                .child(text_action(k, "Clear", k.c.text_faint, |s: &mut State| {
                    s.org_form.chosen.clear()
                })),
        );
        content = content.child(
            TextInput::new(&form.filter)
                .label("Filter projects")
                .placeholder("Search projects…")
                .width(None)
                .leading_icon(&icons::SEARCH)
                .clear_button()
                .on_edit(|s: &mut State| &mut s.org_form.filter)
                .build(k)
                .key("project-filter"),
        );

        let mut list = col().w_full().gap(2.0);
        for project in &visible {
            let chosen = form.chosen.contains(&project.name);
            let name = project.name.clone();
            list = list.child(project_option(k, project, chosen, move |s: &mut State| {
                if !s.org_form.chosen.remove(&name) {
                    s.org_form.chosen.insert(name.clone());
                }
            }));
        }
        let list = highlight_filter_matches(
            list,
            k,
            &[form.filter.text.as_str()],
            "filter-hit-org-projects",
        );
        if visible.is_empty() {
            content = content.child(
                text(format!("No projects match “{}”.", form.filter.text.trim()))
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .padding(12.0),
            );
        } else {
            content = content.child(
                el().w_full().h(project_list_height(visible.len())).child(
                    col()
                        .w_full()
                        .h_full()
                        .scroll(rune::ScrollSpec::default())
                        .scroll_edge_fade(18.0)
                        .child(list)
                        .scroll_bar_styled(
                            rune_kit::ScrollBarStyle::from_kit(k)
                                .always_visible()
                                .thumb(k.c.text_faint)
                                .thumb_hover(k.c.text_muted)
                                .track(k.c.layer_02),
                        ),
                ),
            );
        }
        content = content.child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    Button::new(if form.chosen.len() == 1 {
                        "Add 1 project".to_string()
                    } else {
                        format!("Add {} projects", form.chosen.len())
                    })
                    .variant(ButtonVariant::Submit)
                    .disabled(form.chosen.is_empty())
                    .on_press(|s: &mut State| s.save_org())
                    .build(k),
                )
                .child(
                    Button::new("Back")
                        .variant(ButtonVariant::GhostMuted)
                        .on_press(|s: &mut State| {
                            s.org_form.projects.clear();
                            s.org_form.chosen.clear();
                            s.org_form.org = None;
                            s.org_form.filter = rune::TextEdit::default();
                        })
                        .build(k),
                ),
        );
    }

    if let Some(error) = &form.error {
        content = content.child(banner(
            k,
            Tone::Danger,
            "Could not add organization",
            error,
            None,
        ));
    }
    if let Some(org) = &form.org
        && s.orgs.iter().any(|existing| existing.url == org.url)
    {
        content = content.child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(
                    text("Already configured")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .grow(1.0),
                )
                .child(
                    Button::new("Remove organization")
                        .variant(ButtonVariant::Outline)
                        .on_press({
                            let org = org.clone();
                            move |s: &mut State| s.request_remove_org(&org)
                        })
                        .build(k)
                        .key("remove-org"),
                ),
        );
    }
    content = content.child(
        text("Sign-in is handled by the Azure CLI.")
            .font(k.ty.small)
            .color(k.c.text_faint),
    );
    modal_frame(k, "org-modal", 560.0, content, |s: &mut State| {
        s.close_org_form()
    })
}

fn branch_suggestions(s: &State, k: &Kit, form: &TriggerForm) -> El {
    const ROW_HEIGHT: f32 = 28.0;
    const VISIBLE_ROWS: usize = 6;

    let state = s.branch_state(&form.org_url, &form.project, &form.repo);
    let loading = state.is_some_and(|state| state.loading);
    let error = state.and_then(|state| state.error.as_deref());
    let suggestions =
        s.branch_suggestion_entries(&form.org_url, &form.project, &form.repo, &form.branch.text);

    let mut content = col().w_full().gap(3.0);
    if let Some(error) = error {
        content = content.child(
            text("Branch suggestions are unavailable. Type a name to run anyway.")
                .font(k.ty.small)
                .color(k.c.warning.fg)
                .help(error),
        );
    }
    if loading && suggestions.is_empty() {
        return content.child(
            row()
                .w_full()
                .h(ROW_HEIGHT)
                .px(6.0)
                .gap(7.0)
                .center_y()
                .child(Spinner::new().size(11.0).build(k))
                .child(
                    text("Loading branches…")
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        );
    }
    if suggestions.is_empty() {
        return content.child(
            text("Type a branch name or wait for suggestions")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .padding(6.0),
        );
    }

    let mut list = col().w_full().gap(1.0);
    for entry in &suggestions {
        let branch = &entry.name;
        let chosen = branch == form.branch.text.trim();
        let name = branch.clone();
        list = list.child(
            k.interactive(
                row()
                    .w_full()
                    .h(ROW_HEIGHT)
                    .px(6.0)
                    .gap(7.0)
                    .center_y()
                    .radius(k.radius.sm)
                    .fill(if chosen {
                        selection_fill(k)
                    } else {
                        Color::TRANSPARENT
                    })
                    .child(icon(&icons::BRANCH, 12.0).color(if chosen {
                        k.c.icon_accent
                    } else {
                        k.c.icon_faint
                    }))
                    .child(
                        text(branch.clone())
                            .font(if chosen { k.ty.ui_medium } else { k.ty.ui })
                            .color(if chosen {
                                k.c.text_base
                            } else {
                                k.c.text_muted
                            })
                            .truncate()
                            .grow(1.0),
                    )
                    .child(branch_badges(k, entry.is_default, entry.is_protected)),
            )
            .key(format!("trigger-branch-{branch}"))
            .on_press(move |s: &mut State| {
                if let Some(form) = &mut s.trigger {
                    form.branch = rune::TextEdit::new(name.clone());
                }
            }),
        );
    }

    let visible = suggestions.len();
    let height = visible as f32 * ROW_HEIGHT + (visible.saturating_sub(1)) as f32;
    if visible > VISIBLE_ROWS {
        content.child(
            el().w_full()
                .h(height.min(VISIBLE_ROWS as f32 * ROW_HEIGHT + 6.0))
                .child(
                    col()
                        .w_full()
                        .h_full()
                        .scroll(ScrollSpec::default())
                        .scroll_edge_fade(10.0)
                        .child(list)
                        .scroll_bar(k),
                ),
        )
    } else {
        content.child(list)
    }
}

fn trigger_parameters(s: &State, k: &Kit, form: &TriggerForm) -> El {
    let _ = s;
    let mut content = col().w_full().gap(10.0);
    if form.parameters_loading {
        content = content.child(
            row()
                .w_full()
                .gap(7.0)
                .center_y()
                .child(Spinner::new().size(12.0).build(k))
                .child(
                    text("Loading runtime parameters…")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                ),
        );
    }
    if let Some(error) = &form.parameters_error {
        content = content.child(
            text(format!("Could not load parameter metadata: {error}"))
                .font(k.ty.small)
                .color(k.c.warning.fg)
                .wrap(),
        );
    }

    if !form.parameter_fields.is_empty() {
        let mut fields = col().w_full().gap(10.0);
        for (index, field) in form.parameter_fields.iter().enumerate() {
            fields = fields.child(trigger_parameter_field(k, index, field));
        }
        content = content.child(
            el().w_full()
                .max_h(280.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(10.0)
                .child(fields)
                .scroll_bar(k),
        );
    }

    let label = if form.parameter_fields.is_empty() {
        "Runtime parameters"
    } else {
        "Additional parameters"
    };
    let manual_help = "One name=value pair per line. Leave blank for pipeline defaults.";
    content.child(
        Field::new()
            .label(label)
            .control(
                TextArea::new(&form.parameters)
                    .label(label)
                    .description(manual_help)
                    .placeholder("name=value")
                    .width(None)
                    .invalid(
                        form.error
                            .as_deref()
                            .is_some_and(|error| error.starts_with("Runtime parameters need")),
                    )
                    .rows(if form.parameter_fields.is_empty() {
                        3
                    } else {
                        2
                    })
                    .on_edit(|s: &mut State| &mut s.trigger.as_mut().expect("open").parameters)
                    .build(k)
                    .key("trigger-manual-parameters")
                    .help(manual_help),
            )
            .build(k),
    )
}

fn trigger_parameter_field(k: &Kit, index: usize, field: &crate::state::TriggerParameter) -> El {
    let definition = &field.definition;
    let label = definition.label().to_string();
    let suffix = if definition.help.is_some() {
        definition.help.clone().unwrap_or_default()
    } else if definition.values.is_empty() {
        format!(
            "{} (default {})",
            definition.kind,
            definition.default.as_deref().unwrap_or("—")
        )
    } else {
        format!("{} (choose one)", definition.kind)
    };
    if definition.kind.eq_ignore_ascii_case("boolean") {
        let checked = field.value.text.trim().eq_ignore_ascii_case("true");
        return Checkbox::new(checked)
            .label(label)
            .on_toggle(move |s: &mut State| {
                let Some(form) = &mut s.trigger else {
                    return;
                };
                let Some(field) = form.parameter_fields.get_mut(index) else {
                    return;
                };
                let on = field.value.text.trim().eq_ignore_ascii_case("true");
                field.value = rune::TextEdit::new(if on { "false" } else { "true" });
            })
            .build(k)
            .key(format!("trigger-parameter-{index}"))
            .description(suffix.clone())
            .help(suffix);
    }
    if !definition.values.is_empty() {
        let mut values = row().w_full().gap(5.0).flex_wrap();
        for (value_index, value) in definition.values.iter().enumerate() {
            let chosen = field.value.text.trim() == value;
            let value = value.clone();
            values = values.child(
                chip(k, value.clone(), chosen, move |s: &mut State| {
                    let Some(form) = &mut s.trigger else {
                        return;
                    };
                    let Some(field) = form.parameter_fields.get_mut(index) else {
                        return;
                    };
                    field.value = rune::TextEdit::new(value.clone());
                })
                .key(format!("trigger-parameter-{index}-value-{value_index}")),
            );
        }
        return Field::new()
            .label(label)
            .control(values)
            .build(k)
            .key(format!("trigger-parameter-{index}"))
            .description(suffix.clone())
            .help(suffix);
    }
    let kind = definition.kind.to_ascii_lowercase();
    let multiline = kind == "object"
        || kind.contains("list")
        || field.value.text.contains('\n')
        || definition
            .default
            .as_deref()
            .is_some_and(|default| default.contains('\n'));
    let control = if multiline {
        TextArea::new(&field.value)
            .label(definition.label())
            .placeholder(definition.default.clone().unwrap_or_default())
            .width(None)
            .rows(3)
            .max_height(140.0)
            .on_edit(move |s: &mut State| {
                &mut s.trigger.as_mut().expect("open").parameter_fields[index].value
            })
            .build(k)
            .help(suffix.clone())
    } else {
        TextInput::new(&field.value)
            .label(definition.label())
            .placeholder(definition.default.clone().unwrap_or_default())
            .width(None)
            .on_edit(move |s: &mut State| {
                &mut s.trigger.as_mut().expect("open").parameter_fields[index].value
            })
            .build(k)
            .help(suffix.clone())
    };
    Field::new()
        .label(label)
        .control(control)
        .build(k)
        .key(format!("trigger-parameter-{index}"))
        .description(suffix)
}

fn trigger_modal(s: &State, k: &Kit) -> El {
    let Some(form) = &s.trigger else { return el() };
    let mut content = col().w_full().gap(14.0).child(modal_header(
        k,
        "Run pipeline",
        &format!(
            "{} in {} ({})",
            form.pipeline_name, form.project, form.org_name
        ),
        "trigger-modal-close",
        |s: &mut State| s.close_trigger(),
    ));
    content = content.child(
        Field::new()
            .label("Branch")
            .control(
                TextInput::new(&form.branch)
                    .label("Branch")
                    .placeholder("main")
                    .width(None)
                    .invalid(form.error.as_deref() == Some("Choose a branch."))
                    .on_edit(|s: &mut State| &mut s.trigger.as_mut().expect("open").branch)
                    .build(k)
                    .key("trigger-branch"),
            )
            .build(k),
    );
    content = content.child(branch_suggestions(s, k, form));
    content = content.child(trigger_parameters(s, k, form));
    if let Some(error) = &form.error {
        content = content.child(banner(
            k,
            Tone::Danger,
            "Could not queue the pipeline",
            error,
            None,
        ));
    }
    content = content.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                Button::new(if form.running {
                    "Queuing…"
                } else {
                    "Queue run"
                })
                .variant(ButtonVariant::Submit)
                .disabled(form.running)
                .on_press(|s: &mut State| s.submit_trigger())
                .build(k),
            )
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::GhostMuted)
                    .disabled(form.running)
                    .on_press(|s: &mut State| s.close_trigger())
                    .build(k),
            ),
    );
    modal_frame(k, "trigger-modal", 540.0, content, |s: &mut State| {
        s.close_trigger()
    })
}

fn cancel_modal(s: &State, k: &Kit) -> Vec<El> {
    let Some(run) = &s.confirm_cancel else {
        return Vec::new();
    };
    let body = col()
        .w_full()
        .gap(6.0)
        .child(
            text(format!(
                "{} in {} (#{})",
                run.pipeline_name, run.project, run.build_number
            ))
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .wrap(),
        )
        .child(
            text("Running jobs and stages will be stopped. This cannot be undone.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .pt(8.0)
                .child(
                    Button::new("Cancel run")
                        .variant(ButtonVariant::Danger)
                        .on_press(|s: &mut State| s.confirm_cancel_run())
                        .build(k),
                )
                .child(
                    Button::new("Keep running")
                        .variant(ButtonVariant::GhostMuted)
                        .on_press(|s: &mut State| s.confirm_cancel = None)
                        .build(k),
                ),
        );
    let dialog = Dialog::alert("cancel-modal", "Cancel this run?")
        .open(true)
        .content_key("cancel-modal")
        .width(440.0)
        .fit()
        .body_padded(true)
        .close_label("Close")
        .close_variant(IconButtonVariant::GhostMuted)
        .on_close(|s: &mut State| s.confirm_cancel = None)
        .child(body);
    native_dialog_elements(k, dialog)
}

fn pipeline_queue_modal(s: &State, k: &Kit) -> Vec<El> {
    let Some((key, status)) = &s.pipeline_queue_confirm else {
        return Vec::new();
    };
    let pipeline = s
        .all_pipelines()
        .into_iter()
        .find(|pipeline| pipeline.key() == *key)
        .cloned();
    let pipeline_name = pipeline
        .as_ref()
        .map(|pipeline| pipeline.name.clone())
        .unwrap_or_else(|| "this pipeline".into());
    let resuming = *status == PipelineQueueStatus::Enabled
        && pipeline.as_ref().is_some_and(|pipeline| pipeline.paused);
    let (title, body, confirm_label, danger) = match status {
        PipelineQueueStatus::Enabled if resuming => (
            format!("Resume {pipeline_name}?"),
            "New runs can be queued again.",
            "Resume pipeline",
            false,
        ),
        PipelineQueueStatus::Enabled => (
            format!("Enable {pipeline_name}?"),
            "New runs can be queued again.",
            "Enable pipeline",
            false,
        ),
        PipelineQueueStatus::Paused => (
            format!("Pause {pipeline_name}?"),
            "New runs won't be queued until you resume this pipeline.",
            "Pause pipeline",
            false,
        ),
        PipelineQueueStatus::Disabled => (
            format!("Disable {pipeline_name}?"),
            "New runs won't be queued until you enable this pipeline.",
            "Disable pipeline",
            true,
        ),
    };
    let busy = s.pipeline_queue_busy;
    let content = col()
        .w_full()
        .gap(6.0)
        .child(text(body).font(k.ty.ui).color(k.c.text_muted).wrap())
        .child(
            row()
                .w_full()
                .gap(8.0)
                .pt(8.0)
                .child(
                    Button::new(confirm_label)
                        .variant(if danger {
                            ButtonVariant::Danger
                        } else {
                            ButtonVariant::Outline
                        })
                        .disabled(busy)
                        .on_press(|s: &mut State| s.confirm_pipeline_queue_status())
                        .build(k)
                        .key("pipeline-queue-confirm"),
                )
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::GhostMuted)
                        .disabled(busy)
                        .on_press(|s: &mut State| s.cancel_pipeline_queue_status())
                        .build(k)
                        .key("pipeline-queue-cancel"),
                ),
        );
    let dialog = if danger {
        Dialog::alert("pipeline-queue-modal", title)
    } else {
        Dialog::new("pipeline-queue-modal", title)
    };
    let dialog = dialog
        .open(true)
        .content_key("pipeline-queue-modal")
        .width(440.0)
        .fit()
        .body_padded(true)
        .close_disabled(busy)
        .focus_return("pipeline-detail-more")
        .close_label("Close")
        .close_variant(IconButtonVariant::GhostMuted)
        .on_close(|s: &mut State| s.cancel_pipeline_queue_status())
        .child(content);
    native_dialog_elements(k, dialog)
}

fn run_approval_modal(s: &State, k: &Kit) -> Vec<El> {
    let Some(modal) = &s.confirm_run_approval else {
        return Vec::new();
    };
    let decision = modal.decision;
    let busy = modal.busy;
    let danger = decision == crate::model::ApprovalDecision::Reject;
    let title = decision.modal_title(&modal.approval_label);
    let mut content = col().w_full().gap(8.0).child(
        text(modal.run_label.clone())
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .wrap_anywhere(),
    );
    if !modal.approvers.is_empty() {
        content = content.child(
            text(format!("Assigned to {}", modal.approvers.join(", ")))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap_anywhere(),
        );
    }
    if !modal.instructions.trim().is_empty() {
        content = content.child(
            text(modal.instructions.trim().to_string())
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap_anywhere()
                .help("Instructions from Azure DevOps"),
        );
    }
    content = content.child(
        Field::new()
            .label("Comment")
            .control(
                TextInput::new(&modal.comment)
                    .label("Comment")
                    .placeholder("Optional")
                    .width(None)
                    .disabled(busy)
                    .on_edit(|s: &mut State| {
                        &mut s
                            .confirm_run_approval
                            .as_mut()
                            .expect("approval modal")
                            .comment
                    })
                    .build(k)
                    .key("run-approval-comment")
                    .help("Optional comment recorded with the approval decision"),
            )
            .build(k),
    );
    if let Some(error) = &modal.error {
        content = content.child(compact_modal_note(
            k,
            Tone::Danger,
            format!("Could not update approval: {error}"),
            "run-approval-error",
        ));
    }
    let actions = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            Button::new(if busy {
                decision.busy_label()
            } else {
                decision.row_label()
            })
            .variant(if danger {
                ButtonVariant::Danger
            } else {
                ButtonVariant::Submit
            })
            .disabled(busy)
            .on_press(|s: &mut State| s.submit_run_approval())
            .build(k)
            .key("run-approval-confirm"),
        )
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::GhostMuted)
                .disabled(busy)
                .on_press(|s: &mut State| s.cancel_run_approval())
                .build(k)
                .key("run-approval-cancel"),
        );
    let dialog = if danger {
        Dialog::alert("run-approval-modal", title)
    } else {
        Dialog::new("run-approval-modal", title)
    };
    let dialog = dialog
        .open(true)
        .content_key("run-approval-modal")
        .width(480.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .body_scroll_edge_fade(12.0)
        .close_disabled(busy)
        .close_label("Close")
        .close_variant(IconButtonVariant::GhostMuted)
        .on_close(|s: &mut State| s.cancel_run_approval())
        .child(content)
        .footer(actions);
    native_dialog_elements(k, dialog)
}

fn remove_org_modal(s: &State, k: &Kit) -> Vec<El> {
    let Some(org) = &s.confirm_remove_org else {
        return Vec::new();
    };
    let title = format!("Remove {}?", org.name);
    let content = col()
        .w_full()
        .gap(6.0)
        .key("remove-org-modal-body")
        .child(
            text("This removes its projects, pins, recents and cached data from this app. Azure DevOps is not changed.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap_anywhere()
                .key("remove-org-consequence"),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .pt(8.0)
                .child(
                    Button::new("Remove organization")
                        .variant(ButtonVariant::Danger)
                        .on_press(|s: &mut State| s.confirm_remove_organization())
                        .build(k)
                        .key("confirm-remove-org"),
                )
                .child(
                    Button::new("Keep organization")
                        .variant(ButtonVariant::GhostMuted)
                        .on_press(|s: &mut State| s.confirm_remove_org = None)
                        .build(k),
                ),
        );
    let dialog = Dialog::alert("remove-org-modal", title)
        .open(true)
        .content_key("remove-org-modal")
        .width(460.0)
        .fit()
        .body_padded(true)
        .focus_return("remove-org")
        .close_label("Close")
        .close_variant(IconButtonVariant::GhostMuted)
        .on_close(|s: &mut State| s.confirm_remove_org = None)
        .child(content);
    native_dialog_elements(k, dialog)
}

/// The row `⋯` menu keeps only the management and app-local actions that do not fit in the
/// always-visible strip: Complete, Reactivate, Reject, Copy link, Copy as Markdown and Follow.
/// Approve, Publish, auto-complete and Re-run failed are first-class row actions now, so they are
/// not repeated here. Nothing is written until one item is pressed.
fn pr_row_menu(s: &State, k: &Kit) -> El {
    let Some(pr) = &s.pr_row_menu else {
        return el();
    };
    let actions = super::prs::row_actions(s, pr);
    let busy = s.vote_busy(pr) || s.merge_busy(pr);
    let mut order = Vec::new();
    let mut rows = col().w_full().gap(1.0);
    if actions.complete {
        let key = format!("pr-row-complete-{}", pr.id);
        if !busy {
            order.push(key.clone());
        }
        let target = pr.clone();
        rows = rows.child(action_menu_item(
            k,
            &icons::CHECK,
            "Complete",
            "",
            false,
            busy,
            false,
            key,
            "Complete this pull request with an explicit merge strategy",
            move |s: &mut State| {
                s.close_pr_row_menu();
                s.request_merge(&target);
            },
        ));
    }
    if actions.reactivate {
        let key = format!("pr-row-reactivate-{}", pr.id);
        if !busy {
            order.push(key.clone());
        }
        let target = pr.clone();
        rows = rows.child(action_menu_item(
            k,
            &icons::REFRESH,
            "Reactivate pull request",
            "",
            false,
            busy,
            false,
            key,
            "Reopen this abandoned pull request as active",
            move |s: &mut State| {
                s.close_pr_row_menu();
                s.open_pr_action(&target, PrActionKind::Reactivate);
            },
        ));
    }
    if actions.reject {
        let key = format!("pr-row-reject-{}", pr.id);
        if !busy {
            order.push(key.clone());
        }
        let target = pr.clone();
        rows = rows.child(action_menu_item(
            k,
            &icons::CLOSE,
            "Reject",
            "",
            false,
            busy,
            true,
            key,
            "Reject this pull request in Azure DevOps, with confirmation",
            move |s: &mut State| {
                s.close_pr_row_menu();
                s.request_reject(&target);
            },
        ));
    }
    {
        // Copy and follow are app-local actions that always apply to the row owning this menu.
        // The link copies share the row button's URL/title path and feedback key family, so both
        // stay keyboard-reachable when the hover cluster is not visible.
        let target = pr.clone();
        let plain_url = canonical_web_url(&pr.web_url);
        let web_url = browser_web_url(&pr.web_url);
        let title = format!("#{} {}", pr.id, pr.title);
        let copy_key = format!("pr-row-copy-link-menu-{}", pr.id);
        let web_key = format!("pr-row-copy-web-link-menu-{}", pr.id);
        let disabled = pr.web_url.trim().is_empty();
        if !disabled {
            order.push(copy_key.clone());
            order.push(web_key.clone());
        }
        let markdown_key = format!("pr-row-copy-markdown-{}", pr.id);
        order.push(markdown_key.clone());
        let follow_key = format!("pr-row-follow-{}", pr.id);
        order.push(follow_key.clone());
        let feedback = copy_key.clone();
        let web_feedback = web_key.clone();
        let plain_title = title.clone();
        let web_title = title;
        rows = rows
            .child(divider(k).my(3.0))
            .child(action_menu_item_tx(
                k,
                &icons::LINK,
                "Copy link",
                "",
                false,
                disabled,
                false,
                copy_key,
                "Copy the plain Azure DevOps pull request link",
                move |s: &mut State, tx: &mut rune::Tx| {
                    s.close_pr_row_menu();
                    s.copy_link(
                        Some(&feedback),
                        &plain_url,
                        Some(&plain_title),
                        Some("Pull request link copied".into()),
                        tx,
                    );
                },
            ))
            .child(action_menu_item_tx(
                k,
                &icons::GLOBE,
                "Copy web link",
                "",
                false,
                disabled,
                false,
                web_key,
                "Copy an Azure DevOps pull request link that opens in the browser",
                move |s: &mut State, tx: &mut rune::Tx| {
                    s.close_pr_row_menu();
                    s.copy_link(
                        Some(&web_feedback),
                        &web_url,
                        Some(&web_title),
                        Some("Pull request web link copied".into()),
                        tx,
                    );
                },
            ))
            .child(action_menu_item_tx(
                k,
                &icons::FILE,
                "Copy as Markdown",
                "",
                false,
                false,
                false,
                markdown_key,
                "Copy this pull request as Markdown",
                move |s: &mut State, tx: &mut rune::Tx| {
                    let markdown = crate::pr_markdown::pr_markdown(&target);
                    let html = crate::pr_markdown::pr_markdown_html(&target);
                    s.close_pr_row_menu();
                    s.copy_content(
                        None,
                        ClipboardContent::new(markdown).with_html(html),
                        Some("Pull request copied as Markdown".into()),
                        tx,
                    );
                },
            ));
        let target = pr.clone();
        let followed = s.is_pr_followed(pr);
        rows = rows.child(action_menu_item(
            k,
            &icons::BELL,
            if followed { "Unfollow" } else { "Follow" },
            "",
            followed,
            false,
            false,
            follow_key,
            if followed {
                "Stop following this pull request"
            } else {
                "Follow this pull request in the inbox"
            },
            move |s: &mut State| {
                s.close_pr_row_menu();
                s.toggle_pr_follow(&target);
            },
        ));
    }
    let body = with_menu_key_nav(
        col()
            .key("pr-row-menu-card")
            .w(280.0)
            .padding(6.0)
            .gap(3.0)
            .role("menu")
            .label("Pull request row actions")
            .child(
                row()
                    .w_full()
                    .padding(6.0)
                    .pb(2.0)
                    .gap(7.0)
                    .center_y()
                    .child(
                        text(format!("#{} {}", pr.id, pr.title))
                            .font(k.ty.small_medium)
                            .color(k.c.text_faint)
                            .grow(1.0)
                            .truncate(),
                    ),
            )
            .child(rows),
        order,
    );
    let anchor = format!("pr-row-more-{}", pr.id);
    popover::anchored(
        k,
        popover::raised(k, body, k.radius.md).modal(true, |s: &mut State| s.close_pr_row_menu()),
        &anchor,
        Placement::BottomEnd,
        6.0,
    )
}

/// Shared key family for the three Pipelines overlay menus. Native [`Menu`] derives the
/// trigger anchor (`{key}-trigger`) and surface (`{key}-menu`) keys from the menu key.
pub(super) const PIPELINE_FILTERS_MENU: &str = "pipeline-filters";
pub(super) const PIPELINE_DETAIL_MENU: &str = "pipeline-detail-more";
pub(super) fn pipeline_run_menu_key(run_id: i64) -> String {
    format!("pipeline-run-menu-{run_id}")
}

const REPO_ACTIONS_MENU: &str = "repo-actions";
const PR_COPY_LINK_MENU: &str = "pr-copy-link-actions";

/// Build the styled compact native menu shell shared by the migrated menus: DevBridge's raised
/// surface, border, padding and accent check marks, with the native row metrics, roving focus,
/// typeahead and viewport-clamped scrolling.
fn native_menu_surface(k: &Kit, menu: Menu, min_width: f32) -> Menu {
    menu.min_width(min_width)
        .padding(6.0)
        .surface_fill(k.c.surface_raised)
        .inner_border(1.0)
        .border_color(k.alpha(k.c.std_border, 0.5))
        .check_color(k.c.icon_accent)
}

/// A read-only header row inside a native menu, matching the faint menu-title line used before
/// migration. It is a [`Menu::custom`] row so it stays out of roving focus and typeahead.
fn native_menu_header(k: &Kit, label: impl Into<String>) -> El {
    let label = label.into();
    row().w_full().padding(6.0).pl(12.0).pb(5.0).child(
        text(label)
            .font(k.ty.small_medium)
            .color(k.c.text_faint)
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
    )
}

/// One native menu item with the existing DevBridge icon ink, shortcut and optional check state.
#[allow(clippy::too_many_arguments)]
fn native_action_item(
    k: &Kit,
    glyph: &'static rune::Icon,
    label: &'static str,
    shortcut: &str,
    checked: Option<bool>,
    disabled: bool,
    danger: bool,
    key: impl Into<String>,
    help: &'static str,
) -> MenuItem {
    let selected = checked == Some(true);
    let fg = if disabled {
        k.c.text_faint
    } else if danger {
        k.c.danger.fg
    } else if selected {
        k.c.icon_accent
    } else {
        k.c.icon_muted
    };
    let mut item = MenuItem::new(label)
        .key(key)
        .lead(icon(glyph, 14.0).color(fg))
        .help(help)
        .disabled(disabled)
        .danger(danger);
    if !shortcut.is_empty() {
        item = item.shortcut(shortcut.to_string());
    }
    if let Some(on) = checked {
        item = item.checked(on);
    }
    item
}

/// Trigger wrapper for the Pipelines filter menu: the toolbar button keeps its own key and press
/// handler while the native menu supplies the anchor, ARIA state and focus return.
pub(super) fn pipeline_filters_trigger(k: &Kit, open: bool, trigger: El) -> El {
    Menu::new(PIPELINE_FILTERS_MENU)
        .trigger(trigger)
        .open(open)
        .build_trigger(k)
}

/// Trigger wrapper for the pipeline definition actions menu.
pub(super) fn pipeline_detail_trigger(k: &Kit, open: bool, trigger: El) -> El {
    Menu::new(PIPELINE_DETAIL_MENU)
        .trigger(trigger)
        .open(open)
        .build_trigger(k)
}

/// Trigger wrapper for a run row's overflow menu.
pub(super) fn pipeline_run_trigger(k: &Kit, run_id: i64, open: bool, trigger: El) -> El {
    Menu::new(pipeline_run_menu_key(run_id))
        .trigger(trigger)
        .open(open)
        .build_trigger(k)
}

/// Trigger wrapper for the repository workspace overflow menu.
pub(super) fn repo_actions_trigger(k: &Kit, open: bool, trigger: El) -> El {
    Menu::new(REPO_ACTIONS_MENU)
        .trigger(trigger)
        .open(open)
        .build_trigger(k)
}

/// Trigger wrapper for the PR header copy-link split-button menu.
pub(super) fn pr_copy_link_trigger(k: &Kit, open: bool, trigger: El) -> El {
    Menu::new(PR_COPY_LINK_MENU)
        .trigger(trigger)
        .open(open)
        .build_trigger(k)
}

/// The Pipelines filter popover. Secondary facets (Disabled definition runs, saved Only problems,
/// My pipelines, Has recent run) live in a native menu so the overview keeps one compact toolbar
/// row while the menu owns roving focus, typeahead, Escape/outside dismissal and scrolling.
fn pipeline_filters_popover(s: &State, k: &Kit) -> Vec<El> {
    let canceled =
        super::pipeline_view::status_facet_count(s, crate::state::PipelineStatusFilter::Canceled);
    let completed =
        super::pipeline_view::status_facet_count(s, crate::state::PipelineStatusFilter::Completed);
    let canceled_count = canceled.to_string();
    let completed_count = completed.to_string();
    let menu = native_menu_surface(
        k,
        Menu::new(PIPELINE_FILTERS_MENU)
            .label("Pipeline filters")
            .custom(native_menu_header(k, "Pipeline filters"))
            .item(
                native_action_item(
                    k,
                    &icons::CLOSE,
                    "Canceled",
                    &canceled_count,
                    Some(
                        s.pipeline_status == crate::state::PipelineStatusFilter::Canceled
                            && !s.pipeline_problems_only,
                    ),
                    false,
                    false,
                    "pipeline-status-canceled",
                    "Show canceled runs",
                )
                .on_select(|s: &mut State| {
                    s.set_pipeline_status_filter(crate::state::PipelineStatusFilter::Canceled)
                }),
            )
            .item(
                native_action_item(
                    k,
                    &icons::CHECK,
                    "Completed",
                    &completed_count,
                    Some(
                        s.pipeline_status == crate::state::PipelineStatusFilter::Completed
                            && !s.pipeline_problems_only,
                    ),
                    false,
                    false,
                    "pipeline-status-completed",
                    "Show completed runs with other results",
                )
                .on_select(|s: &mut State| {
                    s.set_pipeline_status_filter(crate::state::PipelineStatusFilter::Completed)
                }),
            )
            .item(
                native_action_item(
                    k,
                    &icons::STOP,
                    "Disabled pipelines",
                    "",
                    Some(
                        s.pipeline_status == crate::state::PipelineStatusFilter::Disabled
                            && !s.pipeline_problems_only,
                    ),
                    false,
                    false,
                    "pipeline-status-disabled",
                    "Show runs from definitions paused or disabled in Azure DevOps",
                )
                .on_select(|s: &mut State| {
                    s.set_pipeline_status_filter(crate::state::PipelineStatusFilter::Disabled)
                }),
            )
            .item(
                native_action_item(
                    k,
                    &icons::WARNING,
                    "Only problems",
                    "",
                    Some(s.pipeline_problems_only),
                    false,
                    false,
                    "pipeline-only-problems",
                    "Saved view: failed or currently running runs",
                )
                .on_select(|s: &mut State| s.set_pipeline_problems_only(!s.pipeline_problems_only)),
            )
            .item(
                native_action_item(
                    k,
                    &icons::CHECK,
                    "My pipelines",
                    "",
                    Some(s.pipeline_mine_only),
                    false,
                    false,
                    "pipeline-filter-mine",
                    "Pipelines with a cached run requested by you",
                )
                .on_select(|s: &mut State| s.pipeline_mine_only = !s.pipeline_mine_only),
            )
            .item(
                native_action_item(
                    k,
                    &icons::CLOCK,
                    "Has recent run",
                    "",
                    Some(s.pipeline_recent_only),
                    false,
                    false,
                    "pipeline-filter-recent",
                    "Runs queued in the last 24 hours",
                )
                .on_select(|s: &mut State| s.pipeline_recent_only = !s.pipeline_recent_only),
            ),
        280.0,
    )
    .placement(Placement::BottomStart)
    .gutter(6.0)
    .open(s.pipeline_filters_open)
    .on_close(|s: &mut State| s.close_pipeline_filters())
    .focus_return("pipeline-filters-toggle");
    let mut layer = Vec::new();
    menu.build_overlay(k, &mut layer);
    layer
}

/// The definition header's more-options menu: enable, disable, pause or resume the pipeline
/// through the existing confirmation flow. The title line is a read-only native custom row.
fn pipeline_detail_menu(s: &State, k: &Kit, pipeline: &crate::model::Pipeline) -> Vec<El> {
    let request = |status: PipelineQueueStatus| {
        let pipeline = pipeline.clone();
        move |s: &mut State| {
            s.close_pipeline_detail_menu();
            s.request_pipeline_queue_status(&pipeline, status);
        }
    };
    let mut menu = Menu::new(PIPELINE_DETAIL_MENU)
        .label("Pipeline actions")
        .custom(native_menu_header(k, pipeline.name.clone()));
    if pipeline.paused {
        menu = menu.item(
            native_action_item(
                k,
                &icons::PLAY,
                "Resume",
                "",
                None,
                false,
                false,
                "pipeline-detail-resume",
                "Resume new runs for this pipeline",
            )
            .on_select(request(PipelineQueueStatus::Enabled)),
        );
    } else if pipeline.disabled {
        menu = menu.item(
            native_action_item(
                k,
                &icons::PLAY,
                "Enable",
                "",
                None,
                false,
                false,
                "pipeline-detail-toggle",
                "Enable this pipeline in Azure DevOps",
            )
            .on_select(request(PipelineQueueStatus::Enabled)),
        );
    } else {
        menu = menu
            .item(
                native_action_item(
                    k,
                    &icons::STOP,
                    "Disable",
                    "",
                    None,
                    false,
                    false,
                    "pipeline-detail-toggle",
                    "Disable this pipeline in Azure DevOps",
                )
                .on_select(request(PipelineQueueStatus::Disabled)),
            )
            .item(
                native_action_item(
                    k,
                    &icons::CLOCK,
                    "Pause",
                    "",
                    None,
                    false,
                    false,
                    "pipeline-detail-pause",
                    "Pause new runs for this pipeline",
                )
                .on_select(request(PipelineQueueStatus::Paused)),
            );
    }
    let menu = native_menu_surface(k, menu, 220.0)
        .placement(Placement::BottomEnd)
        .gutter(6.0)
        .open(s.pipeline_detail_menu.is_some())
        .on_close(|s: &mut State| s.close_pipeline_detail_menu())
        .focus_return("pipeline-detail-more");
    let mut layer = Vec::new();
    menu.build_overlay(k, &mut layer);
    layer
}

/// A run row's compact overflow actions. Cancel remains reachable through the row's subtle icon
/// as well, while run again, ADO and pipeline details avoid a loud inline action strip.
fn pipeline_run_menu(s: &State, k: &Kit, run: &PipelineRun) -> Vec<El> {
    let pipeline = s
        .snapshots
        .values()
        .flat_map(|snapshot| snapshot.pipelines.iter())
        .find(|pipeline| {
            pipeline.org_url == run.org_url
                && pipeline.project == run.project
                && pipeline.id == run.pipeline_id
        })
        .cloned();
    let run_open = run.clone();
    let run_again = run.clone();
    let open_url = run.web_url.clone();
    let running = run.running();
    let cancel_run = run.clone();
    let pr_id = s.pipeline_run_pr_target(run).map(|(id, _)| id);
    let header = match pr_id {
        Some(pr_id) => format!(
            "{} #{} (pull request #{pr_id})",
            run.pipeline_name, run.build_number
        ),
        None => format!("{} #{}", run.pipeline_name, run.build_number),
    };
    let mut menu = Menu::new(pipeline_run_menu_key(run.id))
        .label("Run actions")
        .custom(native_menu_header(k, header))
        .item(
            native_action_item(
                k,
                &icons::CLOCK,
                "Open run",
                "",
                None,
                false,
                false,
                format!("pipeline-run-menu-open-{}", run.id),
                "Open this run's timeline and logs",
            )
            .on_select(move |s: &mut State| {
                s.close_pipeline_run_menu();
                s.select_run(&run_open);
            }),
        )
        .item(
            native_action_item(
                k,
                &icons::PLAY,
                "Run again",
                "",
                None,
                false,
                false,
                format!("pipeline-run-menu-rerun-{}", run.id),
                "Open the trigger form prefilled from this run",
            )
            .on_select_tx(move |s: &mut State, _: &mut rune::Tx| {
                s.close_pipeline_run_menu();
                s.rerun_run(&run_again);
            }),
        );
    if pr_id.is_some() {
        let pr_run = run.clone();
        menu = menu.item(
            native_action_item(
                k,
                &icons::PULL_REQUEST,
                "Open pull request",
                "",
                None,
                false,
                false,
                format!("pipeline-run-menu-pr-{}", run.id),
                "Open the pull request for this run in DevBridge",
            )
            .on_select(move |s: &mut State| {
                s.close_pipeline_run_menu();
                s.open_pipeline_run_pr(&pr_run);
            }),
        );
    }
    menu = menu.item(
        native_action_item(
            k,
            &icons::EXTERNAL,
            "Open in Azure DevOps",
            "",
            None,
            false,
            false,
            format!("pipeline-run-menu-ado-{}", run.id),
            "Open this run in Azure DevOps in the default browser",
        )
        .on_select_tx(move |s: &mut State, tx: &mut rune::Tx| {
            s.close_pipeline_run_menu();
            open_external(tx, &open_url);
        }),
    );
    if let Some(pipeline) = pipeline {
        menu = menu.item(
            native_action_item(
                k,
                &icons::PIPELINE,
                "View pipeline details",
                "",
                None,
                false,
                false,
                format!("pipeline-run-menu-pipeline-{}", run.id),
                "Open the pipeline definition, action buttons and recent runs",
            )
            .on_select(move |s: &mut State| {
                s.close_pipeline_run_menu();
                s.select_pipeline(&pipeline);
            }),
        );
    }
    if running {
        menu = menu.item(
            native_action_item(
                k,
                &icons::STOP,
                "Cancel",
                "",
                None,
                false,
                true,
                format!("pipeline-run-menu-cancel-{}", run.id),
                "Cancel this running run",
            )
            .on_select(move |s: &mut State| {
                s.close_pipeline_run_menu();
                s.request_cancel(&cancel_run);
            }),
        );
    }
    let menu = native_menu_surface(k, menu, 256.0)
        .placement(Placement::BottomEnd)
        .gutter(6.0)
        .open(s.pipeline_run_menu.is_some())
        .on_close(|s: &mut State| s.close_pipeline_run_menu())
        // The overflow button itself opts out of Tab focus inside the focusable run row, so the
        // native menu hands focus back to that row when it closes.
        .focus_return(super::pipeline_view::pipeline_run_key(run));
    let mut layer = Vec::new();
    menu.build_overlay(k, &mut layer);
    layer
}

fn pr_action_menu(s: &State, k: &Kit) -> El {
    let Some(pr) = &s.pr_action_menu else {
        return el();
    };
    let busy = s.vote_busy(pr);
    let my_vote = s.current_user_vote(pr);
    let reapprove = s.current_user_reapprove(pr);
    let active = pr.is_active();
    let merge_busy = s.merge_busy(pr);
    let force_allowed = s.pr_can_force_complete(pr);
    let no_vote = my_vote.is_none() || my_vote == Some(0);
    let auto = pr.auto_complete.as_ref();
    let followed = s.is_pr_followed(pr);

    let mut header = row()
        .w_full()
        .padding(6.0)
        .pb(2.0)
        .gap(8.0)
        .center_y()
        .child(
            text("Pull request actions")
                .font(k.ty.small_medium)
                .color(k.c.text_faint),
        )
        .child(el().grow(1.0));
    if busy {
        header = header.child(Spinner::new().size(12.0).build(k));
    } else if let Some(vote) = my_vote {
        let (label, tone) = super::prs::vote_state_summary(vote, reapprove);
        if matches!(tone, Tone::Warning | Tone::Danger) {
            header = header.child(badge(k, label, tone).key("pr-action-menu-state"));
        } else {
            header = header.child(
                text(label)
                    .font(k.ty.small_medium)
                    .color(tone_fg(k, tone))
                    .key("pr-action-menu-state"),
            );
        }
    }

    let pr_for = pr.clone();
    let votes_available = active && !pr.draft;
    let auto_allowed = active && !pr.draft && !pr.has_conflicts();
    let mut rows = col().w_full().gap(1.0);
    if votes_available {
        if reapprove {
            rows = rows.child(action_menu_item(
                k,
                &icons::CHECK,
                "Reapprove",
                "",
                false,
                busy,
                false,
                "pr-vote-reapprove",
                "Reapprove the latest changes",
                {
                    let pr = pr_for.clone();
                    move |s: &mut State| s.vote_from_action_menu(&pr, 10)
                },
            ));
        }
        rows = rows
            .child(action_menu_item(
                k,
                &icons::COMMENT,
                "Approve with suggestions",
                "",
                my_vote == Some(5),
                busy || my_vote == Some(5),
                false,
                "pr-vote-approve-suggestions",
                "Approve with suggestions",
                {
                    let pr = pr_for.clone();
                    move |s: &mut State| s.vote_from_action_menu(&pr, 5)
                },
            ))
            .child(action_menu_item(
                k,
                &icons::CLOCK,
                "Wait for author",
                "",
                my_vote == Some(-5),
                busy || my_vote == Some(-5),
                false,
                "pr-vote-wait",
                "Wait for the author",
                {
                    let pr = pr_for.clone();
                    move |s: &mut State| s.vote_from_action_menu(&pr, -5)
                },
            ))
            .child(action_menu_item(
                k,
                &icons::REFRESH,
                "Reset vote",
                "",
                my_vote == Some(0),
                busy || no_vote,
                false,
                "pr-vote-reset",
                "Reset your vote to No vote",
                {
                    let pr = pr_for.clone();
                    move |s: &mut State| s.vote_from_action_menu(&pr, 0)
                },
            ))
            .child(divider(k).my(3.0));
    }
    if force_allowed {
        rows = rows.child(action_menu_item(
            k,
            &icons::WARNING,
            "Force complete",
            "",
            false,
            busy || merge_busy,
            true,
            "pr-menu-force-complete",
            "Bypass blocking policies and complete with a merge strategy. Requires Azure DevOps bypass permission.",
            {
                let pr = pr_for.clone();
                move |s: &mut State| s.request_force_merge(&pr)
            },
        ));
    }
    if auto_allowed {
        rows = rows.child(action_menu_item(
            k,
            &icons::CLOCK,
            if auto.is_some() {
                "Update auto-complete"
            } else {
                "Set auto-complete"
            },
            "",
            false,
            busy,
            false,
            "pr-menu-auto-complete",
            "Set auto-complete with a merge strategy",
            {
                let pr = pr_for.clone();
                move |s: &mut State| s.open_pr_auto_complete(&pr)
            },
        ));
    }
    rows = rows
        .child(divider(k).my(3.0))
        .child(action_menu_item(
            k,
            &icons::FILE,
            "Edit title and description",
            "",
            false,
            busy || !active,
            false,
            "pr-menu-edit",
            "Edit the pull request title and description",
            {
                let pr = pr_for.clone();
                move |s: &mut State| {
                    s.open_pr_action(
                        &pr,
                        PrActionKind::Edit {
                            title: Box::new(rune::TextEdit::new(pr.title.clone())),
                            description: Box::new(rune::TextEdit::new(pr.description.clone())),
                        },
                    )
                }
            },
        ))
        .child(action_menu_item(
            k,
            &icons::PULL_REQUEST,
            "Manage reviewers",
            "",
            false,
            busy || !active,
            false,
            "pr-menu-reviewers",
            "Add or remove reviewers",
            {
                let pr = pr_for.clone();
                move |s: &mut State| s.open_pr_reviewers(&pr)
            },
        ))
        .child(action_menu_item(
            k,
            &icons::PULL_REQUEST,
            if pr.draft {
                "Publish as ready"
            } else {
                "Convert to draft"
            },
            "",
            false,
            busy || !active,
            false,
            "pr-menu-draft",
            if pr.draft {
                "Publish this draft as ready for review"
            } else {
                "Convert this pull request to draft"
            },
            {
                let pr = pr_for.clone();
                move |s: &mut State| {
                    s.open_pr_action(&pr, PrActionKind::SetDraft { draft: !pr.draft })
                }
            },
        ));
    if active {
        rows = rows.child(action_menu_item(
            k,
            &icons::BRANCH,
            "Change target branch",
            "",
            false,
            busy,
            false,
            "pr-menu-change-target",
            "Retarget this pull request to another branch after confirmation",
            {
                let pr = pr_for.clone();
                move |s: &mut State| s.open_pr_change_target(&pr)
            },
        ));
    }
    if pr.is_abandoned() {
        rows = rows.child(action_menu_item(
            k,
            &icons::REFRESH,
            "Reactivate pull request",
            "",
            false,
            busy,
            false,
            "pr-menu-reactivate",
            "Reopen this abandoned pull request as active",
            {
                let pr = pr_for.clone();
                move |s: &mut State| s.open_pr_action(&pr, PrActionKind::Reactivate)
            },
        ));
    } else {
        rows = rows.child(action_menu_item(
            k,
            &icons::ERROR,
            "Abandon pull request",
            "",
            false,
            busy || !active,
            true,
            "pr-menu-abandon",
            "Abandon this pull request after confirmation",
            {
                let pr = pr_for;
                move |s: &mut State| s.open_pr_action(&pr, PrActionKind::Abandon)
            },
        ));
    }
    rows = rows
        .child(divider(k).my(3.0))
        .child(action_menu_item_tx(
            k,
            &icons::FILE,
            "Copy as Markdown",
            "",
            false,
            false,
            false,
            "pr-copy-markdown",
            "Copy this pull request as Markdown",
            {
                let pr = pr.clone();
                move |s: &mut State, tx: &mut rune::Tx| {
                    let markdown = crate::pr_markdown::pr_markdown(&pr);
                    let html = crate::pr_markdown::pr_markdown_html(&pr);
                    s.close_pr_action_menu();
                    s.copy_content(
                        None,
                        ClipboardContent::new(markdown).with_html(html),
                        Some("Pull request copied as Markdown".into()),
                        tx,
                    );
                }
            },
        ))
        .child(action_menu_item(
            k,
            &icons::BELL,
            if followed { "Unfollow" } else { "Follow" },
            "",
            followed,
            false,
            false,
            "pr-follow",
            if followed {
                "Stop following this pull request in the inbox"
            } else {
                "Follow this pull request in the inbox"
            },
            {
                let pr = pr.clone();
                move |s: &mut State| {
                    s.close_pr_action_menu();
                    s.toggle_pr_follow(&pr);
                }
            },
        ));

    let body = col()
        .key("pr-action-menu-card")
        .w(340.0)
        .h(400.0)
        .padding(6.0)
        .gap(3.0)
        .role("menu")
        .label("Pull request actions")
        .child(header)
        .child(popover::fit_scroll(rows).grow(1.0));
    popover::anchored(
        k,
        popover::raised(k, body, k.radius.md).modal(true, |s: &mut State| s.close_pr_action_menu()),
        "pr-action-menu",
        Placement::BottomEnd,
        6.0,
    )
}

#[allow(clippy::too_many_arguments)]
fn action_menu_item(
    k: &Kit,
    glyph: &'static rune::Icon,
    label: &'static str,
    shortcut: &str,
    selected: bool,
    disabled: bool,
    danger: bool,
    key: impl Into<String>,
    help: &'static str,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    action_menu_item_tx(
        k,
        glyph,
        label,
        shortcut,
        selected,
        disabled,
        danger,
        key,
        help,
        move |s, _| on_press(s),
    )
}

#[allow(clippy::too_many_arguments)]
fn action_menu_item_tx(
    k: &Kit,
    glyph: &'static rune::Icon,
    label: &'static str,
    shortcut: &str,
    selected: bool,
    disabled: bool,
    danger: bool,
    key: impl Into<String>,
    help: &'static str,
    on_press: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    let key = key.into();
    let fg = if disabled {
        k.c.text_faint
    } else if danger {
        k.c.danger.fg
    } else {
        k.c.text_base
    };
    let mut item = row()
        .w_full()
        .gap(9.0)
        .padding(3.0)
        .center_y()
        .radius(k.radius.sm)
        .opacity(if disabled { 0.48 } else { 1.0 })
        .child(icon(glyph, 14.0).color(if disabled {
            k.c.text_faint
        } else if danger {
            k.c.danger.fg
        } else if selected {
            k.c.icon_accent
        } else {
            k.c.icon_muted
        }))
        .child(text(label).font(k.ty.ui).color(fg).grow(1.0).truncate())
        .child(if shortcut.is_empty() {
            el()
        } else {
            text(shortcut).font(k.ty.small_medium).color(k.c.text_faint)
        })
        .child(if selected {
            icon_el(&icons::CHECK, 14.0, k.c.icon_accent)
        } else {
            el()
        })
        .key(key)
        .help(help)
        .role("menuitem")
        .disabled(disabled);
    if !disabled {
        let press = Rc::new(on_press);
        let pointer = press.clone();
        let keyboard = press;
        item = k
            .interactive(item)
            .focusable(true)
            .focus_fill(k.c.hover)
            .no_focus_ring()
            .on_press(move |s: &mut State, tx: &mut rune::Tx| pointer(s, tx))
            .on_key(
                move |s: &mut State, ev: &rune::KeyEvent, tx: &mut rune::Tx| {
                    if ev.mods != rune::Mods::default() {
                        return false;
                    }
                    if ev.key == rune::Key::Enter
                        || matches!(&ev.key, rune::Key::Text(text) if text == " ")
                    {
                        keyboard(s, tx);
                        true
                    } else {
                        false
                    }
                },
            );
    }
    item
}

/// The saved-view chip's management menu. Opening it never applies or changes the view; every
/// item is an explicit action. Rename opens the inline editor, Update replaces the saved filters
/// with the current inbox state, Move left/right reorders the shared pref, and Delete removes the
/// saved view. Disabled move/update items stay visible but are skipped by arrow navigation.
fn pr_preset_menu(s: &State, k: &Kit) -> El {
    let Some(index) = s.pr_preset_menu else {
        return el();
    };
    let Some(preset) = s.pr_presets.get(index) else {
        return el();
    };
    let name = preset.name.clone();
    let summary = super::prs::pr_preset_summary(preset);
    let active = s.pr_preset_matches(preset);
    let can_left = index > 0;
    let can_right = index + 1 < s.pr_presets.len();
    let mut order = Vec::new();
    let mut rows = col().w_full().gap(1.0);

    order.push("pr-saved-view-menu-rename".to_string());
    rows = rows.child(action_menu_item_tx(
        k,
        &icons::EDIT,
        "Rename…",
        "",
        false,
        false,
        false,
        "pr-saved-view-menu-rename",
        "Rename this saved view",
        move |s: &mut State, tx: &mut rune::Tx| {
            s.begin_pr_preset_rename(index);
            tx.focus_when_shown("pr-preset-rename-input", true);
        },
    ));
    if !active {
        order.push("pr-saved-view-menu-update".to_string());
    }
    rows = rows.child(action_menu_item_tx(
        k,
        &icons::REFRESH,
        "Update with current filters",
        "",
        false,
        active,
        false,
        "pr-saved-view-menu-update",
        if active {
            "This saved view already matches the current filters, search and grouping"
        } else {
            "Replace this saved view's view, filters, search and grouping with the current inbox state"
        },
        move |s: &mut State, tx: &mut rune::Tx| {
            if s.update_pr_preset(index) {
                tx.focus(format!("pr-saved-view-more-{index}"), false);
            }
        },
    ));
    if can_left {
        order.push("pr-saved-view-menu-move-left".to_string());
    }
    rows = rows.child(action_menu_item_tx(
        k,
        &icons::CHEVRON_LEFT,
        "Move left",
        "",
        false,
        !can_left,
        false,
        "pr-saved-view-menu-move-left",
        "Show this saved view earlier in the chip strip",
        move |s: &mut State, tx: &mut rune::Tx| {
            if let Some(target) = s.move_pr_preset(index, -1) {
                tx.focus_when_shown(format!("pr-saved-view-more-{target}"), true);
            }
        },
    ));
    if can_right {
        order.push("pr-saved-view-menu-move-right".to_string());
    }
    rows = rows.child(action_menu_item_tx(
        k,
        &icons::CHEVRON_RIGHT,
        "Move right",
        "",
        false,
        !can_right,
        false,
        "pr-saved-view-menu-move-right",
        "Show this saved view later in the chip strip",
        move |s: &mut State, tx: &mut rune::Tx| {
            if let Some(target) = s.move_pr_preset(index, 1) {
                tx.focus_when_shown(format!("pr-saved-view-more-{target}"), true);
            }
        },
    ));
    order.push("pr-saved-view-menu-delete".to_string());
    rows = rows.child(divider(k).my(3.0)).child(action_menu_item_tx(
        k,
        &icons::DELETE,
        "Delete saved view",
        "",
        false,
        false,
        true,
        "pr-saved-view-menu-delete",
        "Delete this saved view. The current filters stay as they are.",
        move |s: &mut State, tx: &mut rune::Tx| {
            s.delete_pr_preset(index);
            tx.focus("pr-preset-trigger", false);
        },
    ));

    let body = with_menu_key_nav(
        col()
            .key("pr-preset-menu-card")
            .w(252.0)
            .padding(6.0)
            .gap(3.0)
            .role("menu")
            .label(format!("Manage saved view {name}"))
            .child(
                row().w_full().padding(6.0).pb(3.0).center_y().child(
                    text(name.clone())
                        .font(k.ty.small_medium)
                        .color(k.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .help(summary)
                        .key("pr-preset-menu-name"),
                ),
            )
            .child(rows),
        order,
    );
    popover::anchored(
        k,
        popover::raised(k, body, k.radius.md).modal(true, |s: &mut State| s.close_pr_preset_menu()),
        &format!("pr-saved-view-{index}"),
        Placement::BottomStart,
        6.0,
    )
}

/// The inline rename editor opened from a saved-view chip menu. Save/Enter commits a trimmed,
/// unique, length-clamped name through the same persistence path as saving a new view; Cancel,
/// Escape and an outside press leave the saved view untouched.
fn pr_preset_rename_popover(s: &State, k: &Kit) -> El {
    let Some(rename) = &s.pr_preset_rename else {
        return el();
    };
    let Some(preset) = s.pr_presets.get(rename.index) else {
        return el();
    };
    let index = rename.index;
    let old_name = preset.name.clone();
    let error = rename.error.clone();
    let invalid = error.is_some();
    let empty = rename.name.text.trim().is_empty();
    let mut body = col()
        .key("pr-preset-rename-card")
        .w(272.0)
        .padding(8.0)
        .gap(8.0)
        .role("group")
        .label(format!("Rename saved view {old_name}"))
        .child(
            text(format!("Rename “{old_name}”"))
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .w_full()
                .truncate()
                .help(old_name),
        )
        .child(
            TextInput::new(&rename.name)
                .label("View name")
                .placeholder("View name…")
                .width(None)
                .invalid(invalid)
                .on_edit(|s: &mut State| {
                    &mut s.pr_preset_rename.as_mut().expect("rename open").name
                })
                .on_change(|s: &mut State, _: &mut rune::Tx| s.clear_pr_preset_rename_error())
                .on_submit(move |s: &mut State, tx: &mut rune::Tx| {
                    if s.submit_pr_preset_rename() {
                        tx.focus(format!("pr-saved-view-more-{index}"), false);
                    }
                })
                .build(k)
                .key("pr-preset-rename-input"),
        );
    if let Some(error) = &error {
        body = body.child(
            row()
                .key("pr-preset-rename-error-row")
                .w_full()
                .min_w(0.0)
                .gap(5.0)
                .items_start()
                .child(icon(&icons::WARNING, 12.0).color(k.c.danger.fg))
                .child(
                    text(error.clone())
                        .font(k.ty.small)
                        .color(k.c.danger.fg)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap()
                        .key("pr-preset-rename-error"),
                ),
        );
    }
    body = body.child(
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(el().grow(1.0))
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help("Keep the saved view's current name")
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        s.cancel_pr_preset_rename();
                        tx.focus(format!("pr-saved-view-more-{index}"), false);
                    })
                    .build(k)
                    .hit_slop_xy(0.0, INLINE_HIT_SLOP)
                    .key("pr-preset-rename-cancel"),
            )
            .child(
                Button::new("Save name")
                    .variant(ButtonVariant::Submit)
                    .control_size(ControlSize::Small)
                    .help("Save this saved-view name")
                    .disabled(empty || invalid)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        if s.submit_pr_preset_rename() {
                            tx.focus(format!("pr-saved-view-more-{index}"), false);
                        }
                    })
                    .build(k)
                    .hit_slop_xy(0.0, INLINE_HIT_SLOP)
                    .key("pr-preset-rename-save"),
            ),
    );
    popover::anchored(
        k,
        popover::raised(k, body, k.radius.md)
            .modal(true, |s: &mut State| s.cancel_pr_preset_rename()),
        &format!("pr-saved-view-{index}"),
        Placement::BottomStart,
        6.0,
    )
}

/// Arrow, Home and End traversal for rows inside an app popover menu. Enter/Space activation
/// lives on each enabled item, so a menu opened by pointer or keyboard can be driven without it.
fn with_menu_key_nav(body: El, order: Vec<String>) -> El {
    let order = Rc::new(order);
    body.on_key(
        move |_: &mut State, ev: &rune::KeyEvent, tx: &mut rune::Tx| {
            if order.is_empty() || ev.mods != rune::Mods::default() {
                return false;
            }
            let focused = tx.focused();
            let current = focused.and_then(|focused| order.iter().position(|key| key == focused));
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

/// The PR detail header's copy-link menu: the default plain link and the explicit web link that
/// adds `devbridge=web`. Both items close the menu and copy only on press.
fn pr_copy_link_menu(s: &State, k: &Kit) -> Vec<El> {
    let Some(pr) = &s.pr_copy_link_menu else {
        return Vec::new();
    };
    let plain_url = canonical_web_url(&pr.web_url);
    let web_url = browser_web_url(&pr.web_url);
    let title = format!("#{} {}", pr.id, pr.title);
    let disabled = pr.web_url.trim().is_empty();
    let plain_key = "pr-copy-link-plain";
    let web_key = "pr-copy-link-web";
    let plain_feedback = plain_key.to_string();
    let web_feedback = web_key.to_string();
    let plain_title = title.clone();
    let web_title = title;
    let menu = native_menu_surface(
        k,
        Menu::new(PR_COPY_LINK_MENU)
            .label("Copy pull request link")
            .item(
                native_action_item(
                    k,
                    &icons::LINK,
                    "Copy link",
                    "",
                    None,
                    disabled,
                    false,
                    plain_key,
                    "Copy the plain Azure DevOps pull request link",
                )
                .on_select_tx(move |s: &mut State, tx: &mut rune::Tx| {
                    s.close_pr_copy_link_menu();
                    s.copy_link(
                        Some(&plain_feedback),
                        &plain_url,
                        Some(&plain_title),
                        Some("Pull request link copied".into()),
                        tx,
                    );
                }),
            )
            .item(
                native_action_item(
                    k,
                    &icons::GLOBE,
                    "Copy web link",
                    "",
                    None,
                    disabled,
                    false,
                    web_key,
                    "Copy an Azure DevOps pull request link that opens in the browser",
                )
                .on_select_tx(move |s: &mut State, tx: &mut rune::Tx| {
                    s.close_pr_copy_link_menu();
                    s.copy_link(
                        Some(&web_feedback),
                        &web_url,
                        Some(&web_title),
                        Some("Pull request web link copied".into()),
                        tx,
                    );
                }),
            ),
        240.0,
    )
    .placement(Placement::BottomEnd)
    .gutter(4.0)
    .open(s.pr_copy_link_menu.is_some())
    .on_close(|s: &mut State| s.close_pr_copy_link_menu())
    .focus_return("pr-copy-link-menu");
    let mut layer = Vec::new();
    menu.build_overlay(k, &mut layer);
    layer
}

/// The Refs toolbar's single More actions menu. Opening it never writes; each item is an
/// explicit action and closes the menu before opening its form or refresh.
fn repo_refs_menu(s: &State, k: &Kit) -> El {
    let Some(repo) = s.selected_repo_ref() else {
        return el();
    };
    let branch_repo = repo.clone();
    let tag_repo = repo.clone();
    let rows = col()
        .w_full()
        .gap(1.0)
        .child(action_menu_item(
            k,
            &icons::BRANCH,
            "New branch",
            "",
            false,
            false,
            false,
            "repo-branch-new",
            "Create a branch in this repository",
            move |s: &mut State| {
                s.close_repo_refs_menu();
                s.open_repo_create_form(&branch_repo, RepoWriteKind::Branch, None);
            },
        ))
        .child(action_menu_item(
            k,
            &icons::TAG,
            "New tag",
            "",
            false,
            false,
            false,
            "repo-tag-new",
            "Create a tag in this repository",
            move |s: &mut State| {
                s.close_repo_refs_menu();
                s.open_repo_create_form(&tag_repo, RepoWriteKind::Tag, None);
            },
        ));
    let body = col()
        .key("repo-refs-menu-card")
        .w(240.0)
        .padding(6.0)
        .gap(3.0)
        .role("menu")
        .label("Ref actions")
        .child(
            row().w_full().padding(6.0).pb(2.0).child(
                text(repo.name.clone())
                    .font(k.ty.small_medium)
                    .color(k.c.text_faint)
                    .grow(1.0)
                    .truncate(),
            ),
        )
        .child(rows);
    popover::anchored(
        k,
        popover::raised(k, body, k.radius.md).modal(true, |s: &mut State| s.close_repo_refs_menu()),
        "repo-refs-more",
        Placement::BottomEnd,
        6.0,
    )
}

/// The commit row or detail overflow menu holding New branch and New tag. The branch/tag keys
/// stay on the item, so the explicit choice is what triggers the form.
fn repo_commit_menu(s: &State, k: &Kit) -> El {
    let Some(menu) = &s.repo_commit_menu else {
        return el();
    };
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return el();
    };
    let (commit_id, detail, trigger) = match menu {
        RepoCommitMenu::Row(id) => (id.clone(), false, format!("repo-commit-more-{id}")),
        RepoCommitMenu::Detail => {
            let id = s
                .repo_commits(&repo)
                .and_then(|state| state.detail.as_ref())
                .map(|detail| detail.id.clone())
                .unwrap_or_default();
            (id, true, "repo-commit-detail-more".to_string())
        }
    };
    let short: String = commit_id.chars().take(8).collect();
    let branch_repo = repo.clone();
    let branch_id = commit_id.clone();
    let tag_repo = repo;
    let tag_id = commit_id.clone();
    let branch_key = if detail {
        "repo-commit-new-branch".to_string()
    } else {
        format!("repo-commit-new-branch-{commit_id}")
    };
    let tag_key = if detail {
        "repo-commit-new-tag".to_string()
    } else {
        format!("repo-commit-new-tag-{commit_id}")
    };
    let rows = col()
        .w_full()
        .gap(1.0)
        .child(action_menu_item(
            k,
            &icons::BRANCH,
            "New branch",
            "",
            false,
            false,
            false,
            branch_key,
            "Create a branch at this commit",
            move |s: &mut State| {
                s.close_repo_commit_menu();
                s.open_repo_create_form(&branch_repo, RepoWriteKind::Branch, Some(&branch_id));
            },
        ))
        .child(action_menu_item(
            k,
            &icons::TAG,
            "New tag",
            "",
            false,
            false,
            false,
            tag_key,
            "Create a tag at this commit",
            move |s: &mut State| {
                s.close_repo_commit_menu();
                s.open_repo_create_form(&tag_repo, RepoWriteKind::Tag, Some(&tag_id));
            },
        ));
    let body = col()
        .key("repo-commit-menu-card")
        .w(220.0)
        .padding(6.0)
        .gap(3.0)
        .role("menu")
        .label("Commit actions")
        .child(
            row().w_full().padding(6.0).pb(2.0).child(
                text(short)
                    .font(k.ty.mono)
                    .color(k.c.text_faint)
                    .grow(1.0)
                    .truncate(),
            ),
        )
        .child(rows);
    popover::anchored(
        k,
        popover::raised(k, body, k.radius.md)
            .modal(true, |s: &mut State| s.close_repo_commit_menu()),
        &trigger,
        Placement::BottomEnd,
        6.0,
    )
}

/// One branch/tag row's overflow menu. Delete stays an explicit menu item and still passes
/// through the existing default-branch refusal and confirmation sheet.
fn repo_ref_menu(s: &State, k: &Kit) -> El {
    let Some(menu) = &s.repo_ref_menu else {
        return el();
    };
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return el();
    };
    let kind = menu.kind;
    let name = menu.name.clone();
    let delete_repo = repo.clone();
    let delete_name = name.clone();
    let trigger = format!("repo-{}-more-{name}", kind.noun());
    let rows = col().w_full().gap(1.0).child(action_menu_item(
        k,
        &icons::DELETE,
        kind.delete_action(),
        "",
        false,
        false,
        true,
        format!("repo-{}-delete-{name}", kind.noun()),
        if kind == RepoWriteKind::Branch {
            "Delete this branch"
        } else {
            "Delete this tag"
        },
        move |s: &mut State| {
            s.close_repo_ref_menu();
            s.open_repo_delete_form(&delete_repo, kind, &delete_name);
        },
    ));
    let body = col()
        .key("repo-ref-menu-card")
        .w(220.0)
        .padding(6.0)
        .gap(3.0)
        .role("menu")
        .label("Ref actions")
        .child(
            row().w_full().padding(6.0).pb(2.0).child(
                text(name)
                    .font(k.ty.small_medium)
                    .color(k.c.text_faint)
                    .grow(1.0)
                    .truncate(),
            ),
        )
        .child(rows);
    popover::anchored(
        k,
        popover::raised(k, body, k.radius.md).modal(true, |s: &mut State| s.close_repo_ref_menu()),
        &trigger,
        Placement::BottomEnd,
        6.0,
    )
}

/// The branch-policy explanation popover opened from a protected badge. It names each enabled
/// policy that applies to the branch with its exact/wildcard scope pattern and offers an
/// explicit action to open Azure DevOps' branch policies page.
fn branch_policy_popover(s: &State, k: &Kit) -> El {
    let Some(popover) = &s.repo_branch_policy_popover else {
        return el();
    };
    let Some(repo) = s.selected_repo_ref() else {
        return el();
    };
    let details =
        s.branch_policy_details(&repo.org_url, &repo.project, &repo.name, &popover.branch);
    let url = s.branch_policies_url(&repo.org_url, &repo.project, &repo.name, &popover.branch);
    let branch_help = if popover.is_default {
        format!("{} (default branch)", popover.branch)
    } else {
        popover.branch.clone()
    };
    let mut body = col()
        .key("branch-policy-popover")
        .w(320.0)
        .padding(12.0)
        .gap(8.0)
        .role("dialog")
        .label(format!("Branch policies for {}", popover.branch))
        .child(
            row()
                .w_full()
                .gap(7.0)
                .center_y()
                .child(icon(&icons::BRANCH, 14.0).color(k.c.icon_muted))
                .child(
                    text(popover.branch.clone())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .help(branch_help),
                )
                .child(
                    IconButton::new(&icons::CLOSE)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .label("Close branch policies")
                        .help("Close")
                        .on_press(|s: &mut State| {
                            s.close_branch_policy_popover();
                        })
                        .build(k)
                        .hit_slop(INLINE_HIT_SLOP)
                        .key("branch-policy-popover-close"),
                ),
        );
    if details.is_empty() {
        body = body.child(
            text("Policy details unavailable")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap()
                .help("Open Azure DevOps to review the branch policies.")
                .key("branch-policy-empty"),
        );
    } else {
        let mut rows = col().w_full().gap(8.0);
        for (index, scope) in details.iter().enumerate() {
            rows = rows.child(
                col()
                    .w_full()
                    .gap(2.0)
                    .key(format!("branch-policy-item-{index}"))
                    .child(
                        text(scope.policy_label())
                            .font(k.ty.ui)
                            .color(k.c.text_base)
                            .wrap(),
                    )
                    .child(
                        row()
                            .w_full()
                            .gap(6.0)
                            .center_y()
                            .child(
                                text(scope.match_label())
                                    .font(k.ty.small)
                                    .color(k.c.text_muted),
                            )
                            .child(if scope.is_default_branch() {
                                el().grow(1.0)
                            } else {
                                text(scope.pattern_label())
                                    .font(k.ty.mono)
                                    .color(k.c.text_faint)
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .truncate()
                                    .help(scope.pattern_label())
                            })
                            .child(
                                text(if scope.is_blocking {
                                    "Blocking"
                                } else {
                                    "Optional"
                                })
                                .font(k.ty.small)
                                .color(k.c.text_faint),
                            ),
                    ),
            );
        }
        body = body.child(
            col()
                .w_full()
                .max_h(190.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(10.0)
                .key("branch-policy-list")
                .child(rows)
                .scroll_bar(k),
        );
    }
    let open_url = url;
    let body = body.child(
        Button::new("Open branch policies in Azure DevOps")
            .variant(ButtonVariant::Outline)
            .icon(&icons::EXTERNAL)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                s.close_branch_policy_popover();
                open_external(tx, &open_url);
            })
            .build(k)
            .hit_slop_xy(0.0, INLINE_HIT_SLOP)
            .key("branch-policy-open"),
    );
    popover::anchored(
        k,
        popover::raised(k, body, k.radius.md).modal(true, |s: &mut State| {
            s.close_branch_policy_popover();
        }),
        &popover.anchor,
        Placement::BottomEnd,
        6.0,
    )
}

fn repo_actions_menu(s: &State, k: &Kit) -> Vec<El> {
    let Some(repo) = s.selected_repo_ref() else {
        return Vec::new();
    };
    let favourite = s.is_favorite("repo", &repo.org_url, &repo.project, &repo.id);
    let menu = native_menu_surface(
        k,
        Menu::new(REPO_ACTIONS_MENU)
            .label("Repository actions")
            .custom(native_menu_header(k, repo.name.clone()))
            .item(
                native_action_item(
                    k,
                    &icons::STAR,
                    if favourite {
                        "Unpin this repository"
                    } else {
                        "Pin this repository"
                    },
                    "",
                    Some(favourite),
                    false,
                    false,
                    "repo-menu-favorite",
                    "Pin or unpin this repository in the sidebar",
                )
                .on_select({
                    let repo = repo.clone();
                    move |s: &mut State| {
                        s.toggle_favorite(
                            "repo",
                            &repo.org_url,
                            &repo.project,
                            &repo.id,
                            &repo.name,
                        );
                        s.close_repo_actions_menu();
                    }
                }),
            )
            .item(
                native_action_item(
                    k,
                    &icons::EXTERNAL,
                    "Open in Azure DevOps",
                    "",
                    None,
                    false,
                    false,
                    "repo-menu-ado",
                    "Open this repository in the browser",
                )
                .on_select_tx({
                    let url = repo.web_url.clone();
                    move |s: &mut State, tx: &mut rune::Tx| {
                        s.close_repo_actions_menu();
                        open_external(tx, &url);
                    }
                }),
            ),
        280.0,
    )
    .placement(Placement::BottomEnd)
    .gutter(6.0)
    .open(s.repo_actions_menu)
    .on_close(|s: &mut State| s.close_repo_actions_menu())
    .focus_return("repo-actions-menu-toggle");
    let mut layer = Vec::new();
    menu.build_overlay(k, &mut layer);
    layer
}

/// The Files search-scope menu: two options with a one-line description and a checkmark for the
/// active scope. Choosing one only swaps the visible query and results; it never fetches.
fn repo_search_scope_menu(s: &State, k: &Kit) -> El {
    use crate::explorer::RepoCodeSearchMode;

    let Some(repo) = s.selected_repo_ref() else {
        return el();
    };
    let active = s
        .repo_code_search(repo)
        .map(|state| state.mode)
        .unwrap_or_default();
    let mut rows = col().w_full().gap(1.0);
    for (mode, detail) in [
        (RepoCodeSearchMode::Files, "Match file and folder names"),
        (RepoCodeSearchMode::Code, "Search file contents"),
    ] {
        let selected = active == mode;
        let pick_repo = repo.clone();
        let item = row()
            .w_full()
            .px(8.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .radius(k.radius.sm)
            .child(
                icon(
                    if mode == RepoCodeSearchMode::Code {
                        &icons::CODE
                    } else {
                        &icons::FILE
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
                text(mode.label())
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base)
                    .grow(1.0),
            )
            .child(if selected {
                icon_el(&icons::CHECK, 14.0, k.c.icon_accent)
            } else {
                el()
            })
            .key(format!(
                "repo-search-scope-{}",
                mode.label().to_ascii_lowercase()
            ))
            .help(detail);
        rows = rows.child(
            k.interactive(item)
                .focusable(true)
                .focus_fill(k.c.hover)
                .no_focus_ring()
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    s.set_repo_files_mode(&pick_repo, mode);
                    s.close_repo_search_scope();
                    tx.focus(
                        if mode == RepoCodeSearchMode::Code {
                            "repo-code-search-input"
                        } else {
                            "repo-explorer-search"
                        },
                        false,
                    );
                }),
        );
    }
    let body = col()
        .key("repo-search-scope-menu")
        .w(250.0)
        .padding(6.0)
        .gap(2.0)
        .role("menu")
        .label("Search scope")
        .child(rows);
    popover::anchored(
        k,
        popover::raised(k, body, k.radius.md)
            .modal(true, |s: &mut State| s.close_repo_search_scope()),
        "repo-search-scope",
        Placement::BottomStart,
        6.0,
    )
}

fn sidebar_row_menu(s: &State, k: &Kit, menu: &SidebarMenu) -> El {
    let (title, subtitle, anchor, width, rows, order) = match menu {
        SidebarMenu::Project(project) => {
            let collapsed = s.is_sidebar_project_collapsed(&project.key());
            let refresh_disabled = s.sync.in_flight > 0 || !s.ready();
            let link = project_web_url(&project.org_url, &project.name);
            let toggle_key = project.key();
            let choose_org = project.org_url.clone();
            let choose_project = project.name.clone();
            let refresh_org = project.org_url.clone();
            let refresh_project = project.name.clone();
            let copy_disabled = link.trim().is_empty();
            let plain_link = canonical_web_url(&link);
            let web_link = browser_web_url(&link);
            let open_link = link;
            let mut order = Vec::new();
            let filter_active = s.sidebar_filter_active();
            if !filter_active {
                order.push("sidebar-menu-toggle".to_string());
            }
            order.push("sidebar-menu-repos".to_string());
            if !refresh_disabled {
                order.push("sidebar-menu-refresh".to_string());
            }
            if !copy_disabled {
                order.push("sidebar-menu-copy".to_string());
                order.push("sidebar-menu-copy-web".to_string());
            }
            order.push("sidebar-menu-ado".to_string());
            let rows = col()
                .w_full()
                .gap(1.0)
                .child(action_menu_item(
                    k,
                    if collapsed {
                        &icons::CHEVRON_RIGHT
                    } else {
                        &icons::CHEVRON_DOWN
                    },
                    if collapsed {
                        "Expand project"
                    } else {
                        "Collapse project"
                    },
                    "",
                    false,
                    filter_active,
                    false,
                    "sidebar-menu-toggle",
                    "Show or hide this project's repositories",
                    move |s: &mut State| {
                        s.close_sidebar_menu();
                        s.toggle_sidebar_project(&toggle_key);
                    },
                ))
                .child(action_menu_item_tx(
                    k,
                    &icons::FOLDER,
                    "Choose repositories",
                    "",
                    false,
                    false,
                    false,
                    "sidebar-menu-repos",
                    "Open Workspace with this project's repository checklist revealed",
                    move |s: &mut State, tx: &mut rune::Tx| {
                        s.close_sidebar_menu();
                        s.open_workspace_for_project(&choose_org, &choose_project);
                        tx.focus_when_shown("workspace-menu-close", false);
                    },
                ))
                .child(action_menu_item(
                    k,
                    &icons::REFRESH,
                    "Refresh project",
                    "",
                    false,
                    refresh_disabled,
                    false,
                    "sidebar-menu-refresh",
                    "Reload this project's repositories, pull requests and pipelines",
                    move |s: &mut State| {
                        s.close_sidebar_menu();
                        s.refresh_project(&refresh_org, &refresh_project);
                    },
                ))
                .child(divider(k).my(3.0))
                .child(action_menu_item_tx(
                    k,
                    &icons::LINK,
                    "Copy project link",
                    "",
                    false,
                    copy_disabled,
                    false,
                    "sidebar-menu-copy",
                    "Copy the plain Azure DevOps project URL",
                    move |s: &mut State, tx: &mut rune::Tx| {
                        s.close_sidebar_menu();
                        s.copy_link(
                            None,
                            &plain_link,
                            None,
                            Some("Project link copied".into()),
                            tx,
                        );
                    },
                ))
                .child(action_menu_item_tx(
                    k,
                    &icons::GLOBE,
                    "Copy project web link",
                    "",
                    false,
                    copy_disabled,
                    false,
                    "sidebar-menu-copy-web",
                    "Copy an Azure DevOps project URL that opens in the browser",
                    move |s: &mut State, tx: &mut rune::Tx| {
                        s.close_sidebar_menu();
                        s.copy_link(
                            None,
                            &web_link,
                            None,
                            Some("Project web link copied".into()),
                            tx,
                        );
                    },
                ))
                .child(action_menu_item_tx(
                    k,
                    &icons::EXTERNAL,
                    "Open in Azure DevOps",
                    "",
                    false,
                    false,
                    false,
                    "sidebar-menu-ado",
                    "Open this project in the browser",
                    move |s: &mut State, tx: &mut rune::Tx| {
                        s.close_sidebar_menu();
                        open_external(tx, &open_link);
                    },
                ));
            (
                project.name.clone(),
                project.org_name.clone(),
                format!("sidebar-project-more-{}", project.id),
                280.0,
                rows,
                order,
            )
        }
        SidebarMenu::Repo(repo) => {
            let favourite = s.is_favorite("repo", &repo.org_url, &repo.project, &repo.id);
            let refresh_disabled = s.sync.in_flight > 0 || !s.ready();
            let open_repo = repo.clone();
            let favourite_repo = repo.clone();
            let refresh_org = repo.org_url.clone();
            let refresh_project = repo.project.clone();
            let hide_repo = repo.clone();
            let link = repo.web_url.clone();
            let copy_disabled = link.trim().is_empty();
            let plain_link = canonical_web_url(&link);
            let web_link = browser_web_url(&link);
            let open_link = link;
            let mut order = vec![
                "sidebar-menu-open".to_string(),
                "sidebar-menu-favourite".to_string(),
            ];
            if !copy_disabled {
                order.push("sidebar-menu-copy".to_string());
                order.push("sidebar-menu-copy-web".to_string());
            }
            order.push("sidebar-menu-ado".to_string());
            if !refresh_disabled {
                order.push("sidebar-menu-refresh".to_string());
            }
            order.push("sidebar-menu-hide".to_string());
            let rows = col()
                .w_full()
                .gap(1.0)
                .child(action_menu_item(
                    k,
                    &icons::REPO,
                    "Open repository",
                    "",
                    false,
                    false,
                    false,
                    "sidebar-menu-open",
                    "Open this repository's workspace",
                    move |s: &mut State| {
                        s.close_sidebar_menu();
                        s.open_sidebar_repo(&open_repo);
                    },
                ))
                .child(action_menu_item(
                    k,
                    &icons::STAR,
                    if favourite {
                        "Unpin this repository"
                    } else {
                        "Pin this repository"
                    },
                    "",
                    favourite,
                    false,
                    false,
                    "sidebar-menu-favourite",
                    "Pin or unpin this repository in the sidebar",
                    move |s: &mut State| {
                        s.toggle_favorite(
                            "repo",
                            &favourite_repo.org_url,
                            &favourite_repo.project,
                            &favourite_repo.id,
                            &favourite_repo.name,
                        );
                        s.close_sidebar_menu();
                    },
                ))
                .child(divider(k).my(3.0))
                .child(action_menu_item_tx(
                    k,
                    &icons::LINK,
                    "Copy repository link",
                    "",
                    false,
                    copy_disabled,
                    false,
                    "sidebar-menu-copy",
                    "Copy the plain Azure DevOps repository URL",
                    move |s: &mut State, tx: &mut rune::Tx| {
                        s.close_sidebar_menu();
                        s.copy_link(
                            None,
                            &plain_link,
                            None,
                            Some("Repository link copied".into()),
                            tx,
                        );
                    },
                ))
                .child(action_menu_item_tx(
                    k,
                    &icons::GLOBE,
                    "Copy repository web link",
                    "",
                    false,
                    copy_disabled,
                    false,
                    "sidebar-menu-copy-web",
                    "Copy an Azure DevOps repository URL that opens in the browser",
                    move |s: &mut State, tx: &mut rune::Tx| {
                        s.close_sidebar_menu();
                        s.copy_link(
                            None,
                            &web_link,
                            None,
                            Some("Repository web link copied".into()),
                            tx,
                        );
                    },
                ))
                .child(action_menu_item_tx(
                    k,
                    &icons::EXTERNAL,
                    "Open in Azure DevOps",
                    "",
                    false,
                    false,
                    false,
                    "sidebar-menu-ado",
                    "Open this repository in the browser",
                    move |s: &mut State, tx: &mut rune::Tx| {
                        s.close_sidebar_menu();
                        open_external(tx, &open_link);
                    },
                ))
                .child(divider(k).my(3.0))
                .child(action_menu_item(
                    k,
                    &icons::REFRESH,
                    "Refresh project",
                    "",
                    false,
                    refresh_disabled,
                    false,
                    "sidebar-menu-refresh",
                    "Reload this project's cached data",
                    move |s: &mut State| {
                        s.close_sidebar_menu();
                        s.refresh_project(&refresh_org, &refresh_project);
                    },
                ))
                .child(action_menu_item(
                    k,
                    &icons::DELETE,
                    "Hide from sync",
                    "",
                    false,
                    false,
                    true,
                    "sidebar-menu-hide",
                    "Stop syncing this repository; it stays available in Workspace",
                    move |s: &mut State| {
                        s.close_sidebar_menu();
                        s.sidebar_hide_repo(&hide_repo);
                    },
                ));
            (
                repo.name.clone(),
                format!("{} ({})", repo.project, repo.org_name),
                format!("sidebar-repo-more-{}", repo.id),
                300.0,
                rows,
                order,
            )
        }
    };
    let body = with_menu_key_nav(
        col()
            .key("sidebar-menu-card")
            .w(width)
            .padding(6.0)
            .gap(3.0)
            .role("menu")
            .label("Sidebar actions")
            .child(
                row()
                    .w_full()
                    .padding(6.0)
                    .gap(7.0)
                    .center_y()
                    .child(
                        col()
                            .grow(1.0)
                            .gap(1.0)
                            .child(
                                text(title)
                                    .font(k.ty.small_medium)
                                    .color(k.c.text_base)
                                    .grow(1.0)
                                    .truncate(),
                            )
                            .child(
                                text(subtitle)
                                    .font(k.ty.small)
                                    .color(k.c.text_faint)
                                    .truncate(),
                            ),
                    )
                    .child(
                        IconButton::new(&icons::CLOSE)
                            .variant(IconButtonVariant::GhostMuted)
                            .control_size(ControlSize::Small)
                            .help("Close")
                            .on_press(|s: &mut State| s.close_sidebar_menu())
                            .build(k)
                            .hit_slop(INLINE_HIT_SLOP)
                            .key("sidebar-menu-close"),
                    ),
            )
            .child(rows),
        order,
    );
    popover::anchored(
        k,
        popover::raised(k, body, k.radius.md).modal(true, |s: &mut State| s.close_sidebar_menu()),
        &anchor,
        Placement::BottomEnd,
        4.0,
    )
}

fn compact_modal_note(k: &Kit, tone: Tone, message: impl Into<String>, key: &str) -> El {
    let fg = tone_fg(k, tone);
    let glyph = match tone {
        Tone::Warning => &icons::WARNING,
        Tone::Info => &icons::INFO,
        _ => &icons::ERROR,
    };
    let (icon_color, text_color) = if tone == Tone::Info {
        (k.c.text_faint, k.c.text_muted)
    } else {
        (fg, fg)
    };
    row()
        .w_full()
        .py(2.0)
        .gap(6.0)
        .center_y()
        .child(icon(glyph, 12.0).color(icon_color))
        .child(
            text(message.into())
                .font(k.ty.small)
                .color(text_color)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        )
        .key(key)
}

fn compact_strategy_label(strategy: MergeStrategy) -> &'static str {
    match strategy {
        MergeStrategy::NoFastForward => "Merge commit",
        MergeStrategy::Squash => "Squash merge",
        MergeStrategy::Rebase => "Rebase",
        MergeStrategy::RebaseMerge => "Rebase + merge",
    }
}

/// Two-row compact merge-strategy chooser shared by the auto-complete and complete modals. The
/// longer explanation stays in the item tooltip instead of taking a line per option.
fn merge_strategy_picker(
    k: &Kit,
    prefix: &str,
    selected: MergeStrategy,
    source_protected: bool,
    busy: bool,
    on_select: fn(&mut State, MergeStrategy),
) -> El {
    let mut grid = col()
        .w_full()
        .gap(4.0)
        .role("radiogroup")
        .label("Merge strategy");
    for pair in MergeStrategy::ALL.chunks(2) {
        let mut line = row().w_full().gap(4.0);
        for option in pair {
            let option = *option;
            let locked = source_protected && option != MergeStrategy::NoFastForward;
            line = line.child(
                RadioItem::new(compact_strategy_label(option), selected == option)
                    .surface(RadioSurface::Layer1)
                    .disabled(busy || locked)
                    .on_select(move |s: &mut State| on_select(s, option))
                    .build(k)
                    .key(format!("{prefix}-{}", option.slug()))
                    .grow(1.0)
                    .min_w(0.0)
                    .help(format!("{}. {}", option.label(), option.description())),
            );
        }
        grid = grid.child(line);
    }
    col()
        .w_full()
        .gap(5.0)
        .child(
            text("Merge strategy")
                .font(k.ty.small)
                .color(k.c.text_faint),
        )
        .child(grid)
}

fn pr_action_writes(k: &Kit, jira: bool) -> El {
    text(if jira {
        "Updates Azure DevOps and Jira"
    } else {
        "Updates Azure DevOps"
    })
    .font(k.ty.small)
    .color(k.c.text_faint)
}

fn pr_action_modal(s: &State, k: &Kit, popover_layers: &mut Vec<El>) -> Vec<El> {
    let Some(action) = &s.pr_action else {
        return Vec::new();
    };
    let pr = &action.pr;
    let busy = action.busy;
    let (title, subtitle, confirm_label, danger) = match &action.kind {
        PrActionKind::Abandon => ("Abandon pull request", "", "Abandon pull request", true),
        PrActionKind::Reactivate => (
            "Reactivate pull request",
            "",
            "Reactivate pull request",
            false,
        ),
        PrActionKind::AutoComplete { .. } => (
            "Set auto-complete",
            "Completes automatically when policies pass.",
            "Set auto-complete",
            false,
        ),
        PrActionKind::SetDraft { draft } => (
            if *draft {
                "Convert to draft"
            } else {
                "Publish as ready"
            },
            "",
            if *draft {
                "Convert to draft"
            } else {
                "Publish as ready"
            },
            false,
        ),
        PrActionKind::Edit { .. } => ("Edit pull request", "", "Save pull request", false),
        PrActionKind::ChangeTarget { .. } => {
            ("Change target branch", "", "Change target branch", false)
        }
    };
    let mut content = col().w_full().gap(10.0);
    let auto_protected = s.source_branch_must_keep(pr);
    if !matches!(action.kind, PrActionKind::AutoComplete { .. }) {
        content = content.child(
            col()
                .w_full()
                .gap(3.0)
                .child(
                    text(format!("#{} {}", pr.id, pr.title))
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .wrap_anywhere(),
                )
                .child(
                    text(format!(
                        "{} → {} in {} ({})",
                        pr.source, pr.target, pr.project, pr.repo
                    ))
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .wrap_anywhere(),
                ),
        );
    }
    if let Some(error) = &action.error {
        content = content.child(compact_modal_note(
            k,
            Tone::Danger,
            format!("Could not update pull request: {error}"),
            "pr-action-error",
        ));
    }
    content = match &action.kind {
        PrActionKind::Abandon => content.child(
            banner(
                k,
                Tone::Danger,
                "Closes the pull request without merging",
                "This cannot be undone from DevBridge.",
                None,
            )
            .key("pr-abandon-warning"),
        ),
        PrActionKind::Reactivate => content.child(
            banner(
                k,
                Tone::Info,
                "Reopens the pull request",
                "Comments, votes and policies are kept.",
                None,
            )
            .key("pr-reactivate-info"),
        ),
        PrActionKind::AutoComplete {
            strategy,
            delete_source_branch,
        } => {
            let source_protected = auto_protected;
            let selected = if source_protected {
                MergeStrategy::NoFastForward
            } else {
                *strategy
            };
            content = content
                .child(merge_strategy_picker(
                    k,
                    "pr-auto-strategy",
                    selected,
                    source_protected,
                    busy,
                    |s, strategy| s.set_auto_complete_strategy(strategy),
                ))
                .child(
                    Checkbox::new(!source_protected && *delete_source_branch)
                        .label("Delete source branch")
                        .disabled(busy || source_protected)
                        .on_toggle(|s: &mut State| s.toggle_auto_complete_delete_branch())
                        .build(k)
                        .key("pr-auto-delete-branch"),
                );
            if source_protected {
                content = content.child(compact_modal_note(
                    k,
                    Tone::Info,
                    "Protected source branch: keeps it and uses a merge commit",
                    "pr-auto-protected-note",
                ));
            }
            content
        }
        PrActionKind::ChangeTarget { branch, picker } => {
            let branch_state = s.branch_state(&pr.org_url, &pr.project, &pr.repo);
            let loading = branch_state.is_some_and(|state| state.loading);
            let error = branch_state.and_then(|state| state.error.as_deref());
            let entries = s.branch_picker_entries(&pr.org_url, &pr.project, &pr.repo);
            let current_target = pr.target.trim();
            let source_branch = pr.source.trim();
            let selectable: Vec<&crate::state::BranchEntry> = entries
                .iter()
                .filter(|entry| {
                    !entry.name.eq_ignore_ascii_case(current_target)
                        && !entry.name.eq_ignore_ascii_case(source_branch)
                })
                .collect();
            let mut block = col()
                .w_full()
                .gap(6.0)
                .key("pr-change-target-dialog")
                .child(
                    text(format!("Current target: {}", pr.target))
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .wrap_anywhere()
                        .key("pr-change-target-current"),
                );
            if entries.is_empty() {
                if loading {
                    block = block.child(
                        Field::new()
                            .label("New target branch")
                            .control(
                                row()
                                    .w_full()
                                    .h(30.0)
                                    .px(9.0)
                                    .gap(7.0)
                                    .center_y()
                                    .radius(k.radius.md)
                                    .border(1.0, k.c.border_base)
                                    .fill(k.c.layer_01)
                                    .key("pr-change-target-loading")
                                    .child(Spinner::new().size(12.0).build(k))
                                    .child(
                                        text("Loading cached branches…")
                                            .font(k.ty.small)
                                            .color(k.c.text_muted)
                                            .key("pr-change-target-status"),
                                    ),
                            )
                            .build(k),
                    );
                } else {
                    // A failed or empty branch cache is the only case where free text is allowed.
                    block = block
                        .child(
                            Field::new()
                                .label("New target branch")
                                .control(
                                    TextInput::new(branch)
                                        .label("New target branch")
                                        .placeholder("main")
                                        .width(None)
                                        .disabled(busy)
                                        .on_edit(|s: &mut State| {
                                            match &mut s.pr_action.as_mut().expect("action").kind {
                                                PrActionKind::ChangeTarget { branch, .. } => {
                                                    branch.as_mut()
                                                }
                                                _ => unreachable!("change target action"),
                                            }
                                        })
                                        .build(k)
                                        .key("pr-change-target-manual"),
                                )
                                .build(k),
                        )
                        .child(
                            col()
                                .w_full()
                                .gap(2.0)
                                .key("pr-change-target-fallback")
                                .child(
                                    text(if let Some(error) = error {
                                        format!(
                                            "Cached branches are unavailable ({error}). Type the branch name."
                                        )
                                    } else {
                                        "No cached branches. Type the branch name.".to_string()
                                    })
                                    .font(k.ty.small)
                                    .color(if error.is_some() {
                                        k.c.warning.fg
                                    } else {
                                        k.c.text_faint
                                    })
                                    .wrap()
                                    .key("pr-change-target-status"),
                                ),
                        );
                }
            } else {
                let options: Vec<ComboboxOption> = selectable
                    .iter()
                    .map(|entry| {
                        let mut option =
                            ComboboxOption::new(entry.name.clone(), entry.name.clone());
                        option.detail = branch_status_detail(entry.is_default, entry.is_protected);
                        option
                    })
                    .collect();
                let current = selectable
                    .iter()
                    .any(|entry| entry.name == branch.text.trim())
                    .then_some(branch.text.trim());
                let combo =
                    Combobox::new(
                        "pr-change-target",
                        picker,
                        &options,
                        |s: &mut State| match &mut s.pr_action.as_mut().expect("action").kind {
                            PrActionKind::ChangeTarget { picker, .. } => picker.as_mut(),
                            _ => unreachable!("change target action"),
                        },
                    )
                    .label("New target branch")
                    .current(current)
                    .placeholder("Select a branch")
                    .search_placeholder("Search cached branches…")
                    .empty_message("No cached branch matches")
                    .width(300.0)
                    .max_height(220.0)
                    .read_only(busy)
                    .on_choose(|s: &mut State, branch: &str, _| {
                        s.set_change_target_branch(branch);
                    })
                    .build(k, popover_layers);
                block = block.child(
                    Field::new()
                        .label("New target branch")
                        .control(combo)
                        .build(k),
                );
                if let Some(error) = error {
                    block = block.child(
                        text(format!("Cached branches may be stale: {error}"))
                            .font(k.ty.small)
                            .color(k.c.warning.fg)
                            .wrap()
                            .key("pr-change-target-status"),
                    );
                } else if loading {
                    block = block.child(
                        row()
                            .w_full()
                            .gap(5.0)
                            .center_y()
                            .key("pr-change-target-refreshing")
                            .child(Spinner::new().size(10.0).build(k))
                            .child(
                                text("Refreshing cached branches…")
                                    .font(k.ty.small)
                                    .color(k.c.text_faint)
                                    .key("pr-change-target-status"),
                            ),
                    );
                }
            }
            content.child(block)
        }
        PrActionKind::SetDraft { draft } => content.child(
            banner(
                k,
                if *draft { Tone::Warning } else { Tone::Info },
                if *draft {
                    "Moves the pull request to draft"
                } else {
                    "Marks the pull request ready for review"
                },
                if *draft {
                    "Draft pull requests cannot be completed until published."
                } else {
                    "Reviewers and policies can evaluate it again."
                },
                None,
            )
            .key("pr-draft-warning"),
        ),
        PrActionKind::Edit { title, description } => content
            .child(
                col()
                    .w_full()
                    .gap(5.0)
                    .child(text("Title").font(k.ty.small_medium).color(k.c.text_faint))
                    .child(
                        TextInput::new(title)
                            .label("Pull request title")
                            .width(None)
                            .disabled(busy)
                            .on_edit(|s: &mut State| {
                                match &mut s.pr_action.as_mut().expect("action").kind {
                                    PrActionKind::Edit { title, .. } => title,
                                    _ => unreachable!("edit action"),
                                }
                            })
                            .build(k)
                            .key("pr-edit-title"),
                    ),
            )
            .child(
                col()
                    .w_full()
                    .gap(5.0)
                    .child(
                        text("Description")
                            .font(k.ty.small_medium)
                            .color(k.c.text_faint),
                    )
                    .child(
                        TextArea::new(description)
                            .label("Pull request description")
                            .placeholder("Describe the change…")
                            .rows(7)
                            .max_height(200.0)
                            .width(None)
                            .disabled(busy)
                            .on_edit(|s: &mut State| {
                                match &mut s.pr_action.as_mut().expect("action").kind {
                                    PrActionKind::Edit { description, .. } => description,
                                    _ => unreachable!("edit action"),
                                }
                            })
                            .build(k)
                            .key("pr-edit-description"),
                    ),
            ),
    };
    if matches!(action.kind, PrActionKind::AutoComplete { .. }) && s.jira_followup_visible(pr) {
        content = content.child(jira_followup_section(
            s,
            k,
            pr,
            &action.jira_followup,
            JiraFollowupSurface::AutoComplete,
            busy,
        ));
    }
    let wants_jira = matches!(action.kind, PrActionKind::AutoComplete { .. })
        && action.jira_followup.wants_jira();
    let change_target_invalid = matches!(
        &action.kind,
        PrActionKind::ChangeTarget { branch, .. }
            if validate_pr_target_change(pr, &branch.text).is_err()
    );
    let actions = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            Button::new(if busy { "Saving…" } else { confirm_label })
                .variant(if danger {
                    ButtonVariant::Danger
                } else {
                    ButtonVariant::Submit
                })
                .disabled(busy || change_target_invalid)
                .on_press(|s: &mut State| s.submit_pr_action())
                .build(k)
                .key("pr-action-confirm"),
        )
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::GhostMuted)
                .disabled(busy)
                .on_press(|s: &mut State| s.cancel_pr_action())
                .build(k)
                .key("pr-action-cancel"),
        )
        .child(el().grow(1.0))
        .child(pr_action_writes(k, wants_jira));
    let dialog = Dialog::new("pr-action-modal", title)
        .open(true)
        .content_key("pr-action-modal")
        .description(subtitle)
        .width(560.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .body_scroll_edge_fade(12.0)
        .close_disabled(busy)
        .close_label("Close")
        .close_variant(IconButtonVariant::GhostMuted)
        .on_close(|s: &mut State| s.cancel_pr_action())
        .child(content)
        .footer(actions);
    native_dialog_elements(k, dialog)
}

#[derive(Clone, Copy)]
enum PrCreateBranch {
    Source,
    Target,
}

fn pr_create_source_picker(s: &mut State) -> &mut ComboboxState {
    &mut s.pr_create.as_mut().expect("create form").source_picker
}

fn pr_create_target_picker(s: &mut State) -> &mut ComboboxState {
    &mut s.pr_create.as_mut().expect("create form").target_picker
}

fn pr_create_branch_field(
    s: &State,
    k: &Kit,
    form: &crate::state::PrCreateForm,
    field: PrCreateBranch,
    popover_layers: &mut Vec<El>,
) -> El {
    let source = matches!(field, PrCreateBranch::Source);
    let (label, placeholder, value, key) = match field {
        PrCreateBranch::Source => (
            "Source branch",
            "Select a source branch",
            &form.source,
            "pr-create-source",
        ),
        PrCreateBranch::Target => (
            "Target branch",
            "Select a target branch",
            &form.target,
            "pr-create-target",
        ),
    };
    let busy = form.busy;
    let branch_state = s.branch_state(&form.repo.org_url, &form.repo.project, &form.repo.name);
    let loading = branch_state.is_some_and(|state| state.loading);
    let error = branch_state.and_then(|state| state.error.as_deref());
    let branches = s.branch_picker_entries(&form.repo.org_url, &form.repo.project, &form.repo.name);
    let manual = if source {
        form.source_manual
    } else {
        form.target_manual
    };
    let invalid = match form.error.as_deref() {
        Some("Choose a source branch.") => source,
        Some("Choose a target branch.") => !source,
        Some("The source and target branches must be different.") => true,
        Some(error) if error.starts_with("A branch name is limited") => true,
        _ => false,
    };

    let typed_input = |manual_key: &'static str| {
        TextInput::new(value)
            .label(label)
            .placeholder(if source { "feature/my-change" } else { "main" })
            .width(None)
            .invalid(invalid)
            .disabled(busy)
            .on_edit(move |s: &mut State| {
                let form = s.pr_create.as_mut().expect("create form");
                match field {
                    PrCreateBranch::Source => &mut form.source,
                    PrCreateBranch::Target => &mut form.target,
                }
            })
            .build(k)
            .key(manual_key)
    };

    if branches.is_empty() {
        let mut block = col().w_full().gap(4.0).key(key);
        if loading {
            block = block.child(
                Field::new()
                    .label(label)
                    .control(
                        row()
                            .w_full()
                            .h(30.0)
                            .px(9.0)
                            .gap(7.0)
                            .center_y()
                            .radius(k.radius.md)
                            .border(1.0, k.c.border_base)
                            .fill(k.c.layer_01)
                            .key(format!("{key}-loading"))
                            .child(Spinner::new().size(12.0).build(k))
                            .child(
                                text("Loading cached branches…")
                                    .font(k.ty.small)
                                    .color(k.c.text_muted),
                            ),
                    )
                    .build(k),
            );
            return block;
        }
        // A failed or empty branch cache is the one case where free text is necessary.
        block = block
            .child(
                Field::new()
                    .label(label)
                    .control(typed_input(if source {
                        "pr-create-source-manual"
                    } else {
                        "pr-create-target-manual"
                    }))
                    .build(k),
            )
            .child(
                text(if let Some(error) = error {
                    format!("Cached branches are unavailable ({error}). Type the branch name.")
                } else {
                    "No cached branches. Type the branch name.".to_string()
                })
                .font(k.ty.small)
                .color(if error.is_some() {
                    k.c.warning.fg
                } else {
                    k.c.text_faint
                })
                .wrap()
                .key(format!("{key}-fallback")),
            );
        return block;
    }

    let options: Vec<ComboboxOption> = branches
        .iter()
        .map(|entry| {
            let mut option = ComboboxOption::new(entry.name.clone(), entry.name.clone());
            option.detail = branch_status_detail(entry.is_default, entry.is_protected);
            option
        })
        .collect();
    let current = branches
        .iter()
        .any(|entry| entry.name == value.text.trim())
        .then_some(value.text.trim());
    let combo = if source {
        Combobox::new(key, &form.source_picker, &options, pr_create_source_picker)
    } else {
        Combobox::new(key, &form.target_picker, &options, pr_create_target_picker)
    };
    let combo = combo
        .label(label)
        .current(current)
        .placeholder(placeholder)
        .search_placeholder("Search cached branches…")
        .empty_message("No cached branch matches")
        .width(250.0)
        .max_height(220.0)
        .invalid(invalid)
        .read_only(busy)
        .on_choose(move |s: &mut State, branch: &str, _| {
            s.set_pr_create_branch(source, branch);
        })
        .build(k, popover_layers);
    let mut block = col()
        .w_full()
        .gap(4.0)
        .key(key)
        .child(Field::new().label(label).control(combo).build(k));
    if manual {
        block = block.child(typed_input(if source {
            "pr-create-source-manual"
        } else {
            "pr-create-target-manual"
        }));
    }
    let mut footer = row().w_full().gap(8.0).center_y();
    if let Some(error) = error {
        footer = footer.child(
            text(format!("Cached branches may be stale: {error}"))
                .font(k.ty.small)
                .color(k.c.warning.fg)
                .grow(1.0)
                .truncate()
                .help(error),
        );
    } else if loading {
        footer = footer.child(
            row()
                .gap(5.0)
                .center_y()
                .child(Spinner::new().size(10.0).build(k))
                .child(
                    text("Refreshing cached branches…")
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        );
    }
    footer = footer.child(el().grow(1.0)).child(
        text_action(
            k,
            if manual {
                "Use cached list"
            } else {
                "Type a branch"
            },
            k.c.text_accent,
            move |s: &mut State| s.toggle_pr_create_manual_branch(source),
        )
        .key(if source {
            "pr-create-source-manual-toggle"
        } else {
            "pr-create-target-manual-toggle"
        }),
    );
    block.child(footer)
}

/// The form's reviewer picker: a multi-select combobox over the bounded identity lookup. Only
/// cached lookup results become options, selected reviewers render as removable chips, and
/// Backspace on an empty search removes the last chip. Render never searches; typing is the only
/// trigger and replies for an older request never replace newer results.
fn pr_create_reviewers_field(
    k: &Kit,
    form: &crate::state::PrCreateForm,
    popover_layers: &mut Vec<El>,
) -> El {
    let busy = form.busy;
    let at_limit = form.reviewers.len() >= crate::model::MAX_PR_REVIEWERS;
    let selected: Vec<String> = form
        .reviewers
        .iter()
        .map(|reviewer| reviewer.id.clone())
        .collect();
    let labels: Vec<String> = form
        .reviewers
        .iter()
        .map(|reviewer| {
            if reviewer.display_name.trim().is_empty() {
                reviewer.unique_name.clone()
            } else {
                reviewer.display_name.clone()
            }
        })
        .collect();
    let options: Vec<ComboboxOption> = form
        .reviewer_results
        .iter()
        .filter(|identity| !selected.iter().any(|id| id == &identity.id))
        .map(|identity| {
            let name = if identity.display_name.trim().is_empty() {
                identity.unique_name.clone()
            } else {
                identity.display_name.clone()
            };
            let mut option = ComboboxOption::new(identity.id.clone(), name);
            option.detail = identity.unique_name.clone();
            option.disabled = at_limit || identity.id.trim().is_empty();
            option
        })
        .collect();
    let mut field = col().w_full().gap(6.0).key("pr-create-reviewers");
    let picker = Combobox::new(
        "pr-create-reviewer",
        &form.reviewer_picker,
        &options,
        |s: &mut State| &mut s.pr_create.as_mut().expect("create form").reviewer_picker,
    )
    .label("Reviewers")
    .placeholder("Search people…")
    .search_placeholder("Search people…")
    .search_label("Search people")
    .empty_message(if form.reviewer_lookup_busy {
        "Searching people…"
    } else {
        "No matching people."
    })
    .multiple(true)
    .selected(selected)
    .selected_labels(labels)
    .fill()
    .max_height(200.0)
    .read_only(busy)
    .chip_tab_stops(true)
    .on_search_change(|s: &mut State, query: &str, _: &mut rune::Tx| {
        s.search_pr_create_reviewers_query(query);
    })
    .on_choose(|s: &mut State, id: &str, _: &mut rune::Tx| {
        s.add_pr_create_reviewer_by_id(id);
    })
    .on_remove(|s: &mut State, id: &str, _: &mut rune::Tx| {
        s.remove_pr_create_reviewer(id);
    })
    .footer(reviewer_picker_footer(k, form, at_limit));
    field = field.child(picker.build(k, popover_layers));
    if let Some(error) = &form.reviewer_lookup_error {
        // The popover carries its own status; keep one quiet line on the form for a failed
        // provider that would otherwise only be visible while the picker is open.
        field = field.child(
            text(error.clone())
                .font(k.ty.small)
                .color(k.c.warning.fg)
                .wrap()
                .key("pr-create-reviewer-error"),
        );
    }
    Field::new().label("Reviewers").control(field).build(k)
}

/// Status pinned under the picker's result list: the in-flight lookup, the reviewer cap, or a
/// failed lookup. It never starts work by itself.
fn reviewer_picker_footer(k: &Kit, form: &crate::state::PrCreateForm, at_limit: bool) -> El {
    if form.reviewer_lookup_busy {
        return row()
            .w_full()
            .gap(7.0)
            .center_y()
            .px(8.0)
            .py(6.0)
            .key("pr-create-reviewer-loading")
            .child(Spinner::new().size(11.0).build(k))
            .child(
                text("Searching people…")
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            );
    }
    if let Some(error) = &form.reviewer_lookup_error {
        return text(error.clone())
            .font(k.ty.small)
            .color(k.c.warning.fg)
            .wrap()
            .px(8.0)
            .py(6.0)
            .key("pr-create-reviewer-footer-error");
    }
    if at_limit {
        return text(format!(
            "Reviewer limit reached ({}).",
            crate::model::MAX_PR_REVIEWERS
        ))
        .font(k.ty.small)
        .color(k.c.text_faint)
        .px(8.0)
        .py(6.0)
        .key("pr-create-reviewer-limit");
    }
    text("Type at least two characters to search people.")
        .font(k.ty.small)
        .color(k.c.text_faint)
        .wrap()
        .px(8.0)
        .py(6.0)
        .key("pr-create-reviewer-hint")
}

fn pr_create_modal(s: &State, k: &Kit, popover_layers: &mut Vec<El>) -> El {
    let Some(form) = &s.pr_create else {
        return el();
    };
    let busy = form.busy;
    let mut content = col().w_full().gap(14.0).child(modal_header(
        k,
        "New pull request",
        &format!(
            "{} in {} ({})",
            form.repo.name, form.repo.project, form.repo.org_name
        ),
        "pr-create-close",
        |s: &mut State| s.close_pr_create_form(),
    ));
    if let Some(error) = &form.error {
        content = content.child(
            banner(
                k,
                Tone::Danger,
                "Could not create the pull request",
                error,
                None,
            )
            .key("pr-create-error"),
        );
    }

    let branch_row = row()
        .w_full()
        .gap(8.0)
        .items_start()
        .child(
            pr_create_branch_field(s, k, form, PrCreateBranch::Source, popover_layers)
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            IconButton::new(&icons::SWAP)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .help("Swap source and target branches")
                .on_press(|s: &mut State| s.swap_pr_create_branches())
                .build(k)
                .hit_slop(INLINE_HIT_SLOP)
                .key("pr-create-swap")
                .mt(22.0),
        )
        .child(
            pr_create_branch_field(s, k, form, PrCreateBranch::Target, popover_layers)
                .grow(1.0)
                .min_w(0.0),
        );

    let title_invalid = matches!(
        form.error.as_deref(),
        Some("Add a pull-request title.")
            | Some("The pull-request title is limited to 4,000 characters.")
    );
    let description_invalid = matches!(
        form.error.as_deref(),
        Some("The pull-request description is limited to 100,000 characters.")
    );
    let mut fields = col().w_full().gap(12.0).child(branch_row).child(
        Field::new()
            .label("Title")
            .control(
                TextInput::new(&form.title)
                    .label("Pull request title")
                    .placeholder("Summarize the change")
                    .width(None)
                    .invalid(title_invalid)
                    .disabled(busy)
                    .on_edit(|s: &mut State| &mut s.pr_create.as_mut().expect("create form").title)
                    .build(k)
                    .key("pr-create-title"),
            )
            .build(k),
    );
    let mut description_block = col().w_full().gap(4.0).child(
        Field::new()
            .label("Description")
            .control(
                TextArea::new(&form.description)
                    .label("Pull request description")
                    .placeholder("Describe the change…")
                    .rows(5)
                    .max_height(150.0)
                    .width(None)
                    .invalid(description_invalid)
                    .disabled(busy)
                    .on_edit(|s: &mut State| {
                        let form = s.pr_create.as_mut().expect("create form");
                        // Typed text always wins over the repository template.
                        form.description_touched = true;
                        &mut form.description
                    })
                    .build(k)
                    .key("pr-create-description"),
            )
            .build(k),
    );
    if let Some(path) = &form.template_hint {
        description_block = description_block.child(
            text(format!("Template: {path}"))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate()
                .key("pr-create-template-hint"),
        );
    }
    fields = fields
        .child(description_block)
        .child(pr_create_reviewers_field(k, form, popover_layers))
        .child(
            Checkbox::new(form.draft)
                .label("Create as draft")
                .disabled(busy)
                .on_toggle(|s: &mut State| s.toggle_pr_create_draft())
                .build(k)
                .key("pr-create-draft")
                .help("Draft pull requests cannot be completed until published."),
        );
    fields = fields
        .max_h(modal_body_max_height(470.0))
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(12.0)
        .scroll_margin(12.0)
        .key("pr-create-fields");
    content = content.child(fields);

    content = content.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                Button::new(if busy {
                    "Creating…"
                } else {
                    "Create pull request"
                })
                .variant(ButtonVariant::Submit)
                .disabled(busy)
                .on_press(|s: &mut State| s.submit_pr_create())
                .build(k)
                .key("pr-create-submit"),
            )
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::GhostMuted)
                    .disabled(busy)
                    .on_press(|s: &mut State| s.close_pr_create_form())
                    .build(k)
                    .key("pr-create-cancel"),
            )
            .child(el().grow(1.0))
            .child(pr_action_writes(k, false)),
    );
    modal_frame(k, "pr-create-modal", 620.0, content, |s: &mut State| {
        s.close_pr_create_form()
    })
}

fn repo_create_picker(s: &mut State) -> &mut ComboboxState {
    &mut s
        .repo_create_form
        .as_mut()
        .expect("repo create form")
        .source_picker
}

fn repo_create_sheet(s: &State, k: &Kit, popover_layers: &mut Vec<El>) -> El {
    let Some(form) = &s.repo_create_form else {
        return el();
    };
    let busy = form.busy;
    let kind = form.kind;
    let mut content = col().w_full().h_full().gap(12.0).child(modal_header(
        k,
        kind.new_action(),
        &form.repo.name,
        "repo-create-close",
        |s: &mut State| {
            s.close_repo_create_form();
        },
    ));
    if let Some(error) = &form.error {
        content = content.child(
            banner(
                k,
                Tone::Danger,
                &format!("Could not create the {}", kind.noun()),
                error,
                None,
            )
            .key("repo-create-error"),
        );
    }
    let name_field = TextInput::new(&form.name)
        .label(match kind {
            RepoWriteKind::Branch => "Branch name",
            RepoWriteKind::Tag => "Tag name",
        })
        .placeholder(match kind {
            RepoWriteKind::Branch => "feature/catalog-cache",
            RepoWriteKind::Tag => "v2.5.0",
        })
        .width(None)
        .disabled(busy)
        .on_edit(|s: &mut State| &mut s.repo_create_form.as_mut().expect("repo create form").name)
        .on_change(|s: &mut State, _: &mut rune::Tx| s.clear_repo_create_error())
        .build(k)
        .key("repo-create-name");
    let mut fields = col().w_full().gap(12.0).child(
        Field::new()
            .label(match kind {
                RepoWriteKind::Branch => "Branch name",
                RepoWriteKind::Tag => "Tag name",
            })
            .control(name_field)
            .build(k),
    );

    let sources = s.repo_create_sources(&form.repo);
    let current = sources
        .iter()
        .find(|option| option.value == form.source)
        .map(|option| option.value.clone());
    let options: Vec<ComboboxOption> = sources
        .into_iter()
        .map(|option| {
            let mut combo = ComboboxOption::new(option.value, option.label);
            combo.detail = option.detail;
            combo
        })
        .collect();
    let commit_source = form.source.trim().is_empty() && !form.commit.text.trim().is_empty();
    let mut source_field = col().w_full().gap(8.0).key("repo-create-source");
    if commit_source {
        let full = form.commit.text.trim();
        let summary = format!("Creating from commit {}", &full[..full.len().min(8)]);
        source_field = source_field.child(
            selectable_text(
                k,
                text(summary)
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .wrap()
                    .help(format!("Creating from commit {full}")),
            )
            .key("repo-create-source-commit"),
        );
    } else if !options.is_empty() {
        let combo = Combobox::new(
            "repo-create-source-picker",
            &form.source_picker,
            &options,
            repo_create_picker,
        )
        .label("Source ref")
        .current(current.as_deref())
        .placeholder("Choose a branch or tag")
        .search_placeholder("Search cached branches and tags…")
        .empty_message("No cached ref matches")
        .width(240.0)
        .max_height(220.0)
        .read_only(busy)
        .on_choose(|s: &mut State, value: &str, _| s.set_repo_create_source(value))
        .build(k, popover_layers);
        source_field = source_field.child(Field::new().label("Source ref").control(combo).build(k));
    }
    let commit_field = TextInput::new(&form.commit)
        .label("Commit")
        .placeholder("Full commit id")
        .width(None)
        .disabled(busy)
        .on_edit(|s: &mut State| {
            &mut s
                .repo_create_form
                .as_mut()
                .expect("repo create form")
                .commit
        })
        .on_change(|s: &mut State, _: &mut rune::Tx| s.clear_repo_create_error())
        .build(k)
        .key("repo-create-commit");
    source_field = source_field.child(Field::new().label("Commit").control(commit_field).build(k));
    fields = fields.child(source_field);

    content = content.child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(12.0)
            .scroll_margin(12.0)
            .child(fields),
    );
    let actions = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            Button::new(if busy {
                "Creating…".to_string()
            } else {
                kind.create_action().to_string()
            })
            .variant(ButtonVariant::Submit)
            .disabled(busy)
            .on_press(|s: &mut State| s.submit_repo_create_form())
            .build(k)
            .key("repo-create-submit"),
        )
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::GhostMuted)
                .disabled(busy)
                .on_press(|s: &mut State| {
                    s.close_repo_create_form();
                })
                .build(k)
                .key("repo-create-cancel"),
        )
        .child(el().grow(1.0))
        .child(pr_action_writes(k, false));
    content = content.child(actions);
    sheet_frame(
        k,
        "repo-create-modal",
        "repo-create-sheet",
        kind.create_action(),
        400.0,
        content,
        |s: &mut State| {
            s.close_repo_create_form();
        },
    )
}

fn repo_file_commit_picker(s: &mut State) -> &mut ComboboxState {
    &mut s
        .repo_file_commit
        .as_mut()
        .expect("repo file commit form")
        .branch_picker
}

fn repo_file_commit_sheet(s: &State, k: &Kit, popover_layers: &mut Vec<El>) -> El {
    let Some(form) = s.repo_file_commit.as_ref() else {
        return el();
    };
    let busy = form.busy;
    let stale = form.error.as_ref().is_some_and(|error| error.is_stale());
    let path_label = form.path.trim_start_matches('/').to_string();
    let mut content = col().w_full().h_full().gap(12.0).child(modal_header(
        k,
        "Commit changes",
        &path_label,
        "repo-commit-close",
        |s: &mut State| {
            s.close_repo_file_commit_form();
        },
    ));

    let direct = s.repo_file_direct_commit_available(&form.repo, &form.base_branch);
    let create_label = format!("Create branch from {}", form.base_branch);
    let direct_label = format!("Commit directly to {}", form.base_branch);
    let mut options = vec![ComboboxOption::new("new", &create_label)];
    if direct {
        options.push(ComboboxOption::new("direct", &direct_label));
    }
    let current = match form.mode {
        RepoFileCommitMode::NewBranch => "new",
        RepoFileCommitMode::Direct if direct => "direct",
        RepoFileCommitMode::Direct => "new",
    };
    let branch_combo = Combobox::new(
        "repo-commit-branch-picker",
        &form.branch_picker,
        &options,
        repo_file_commit_picker,
    )
    .label("Branch")
    .current(Some(current))
    .placeholder("Choose where to commit")
    .search_placeholder("Choose where to commit…")
    .empty_message("No branch choice matches")
    .width(320.0)
    .max_height(220.0)
    .invalid(form.branch_error.is_some())
    .read_only(busy)
    .on_choose(|s: &mut State, value: &str, _| s.set_repo_file_commit_mode(value))
    .build(k, popover_layers);
    let mut fields = col().w_full().gap(12.0).child(
        Field::new()
            .label("Branch")
            .control(branch_combo)
            .error_opt(form.branch_error.clone())
            .build(k),
    );

    if form.mode == RepoFileCommitMode::NewBranch {
        let name_field = TextInput::new(&form.branch_name)
            .label("Branch name")
            .placeholder("edit/readme")
            .width(None)
            .invalid(form.branch_name_error.is_some())
            .disabled(busy)
            .on_edit(|s: &mut State| {
                &mut s
                    .repo_file_commit
                    .as_mut()
                    .expect("repo file commit form")
                    .branch_name
            })
            .on_change(|s: &mut State, _: &mut rune::Tx| {
                s.clear_repo_file_commit_branch_error();
            })
            .build(k)
            .key("repo-commit-branch-name")
            .on_mount(|_: &mut State, tx: &mut rune::Tx| {
                tx.focus("repo-commit-branch-name", false);
            });
        fields = fields.child(
            Field::new()
                .label("Branch name")
                .control(name_field)
                .error_opt(form.branch_name_error.clone())
                .build(k),
        );
    }

    let message_field = TextInput::new(&form.message)
        .label("Commit message")
        .placeholder("Update README.md")
        .width(None)
        .invalid(form.message_error.is_some())
        .disabled(busy)
        .on_edit(|s: &mut State| {
            &mut s
                .repo_file_commit
                .as_mut()
                .expect("repo file commit form")
                .message
        })
        .on_change(|s: &mut State, _: &mut rune::Tx| {
            s.clear_repo_file_commit_message_error();
        })
        .on_submit(|s: &mut State, _: &mut rune::Tx| s.submit_repo_file_commit_form())
        .build(k)
        .key("repo-commit-message");
    fields = fields.child(
        Field::new()
            .label("Commit message")
            .control(message_field)
            .error_opt(form.message_error.clone())
            .build(k),
    );
    fields = fields.child(
        Checkbox::new(form.open_pr)
            .label("Open a pull request after saving")
            .disabled(busy)
            .on_toggle(|s: &mut State| s.toggle_repo_file_commit_open_pr())
            .build(k)
            .key("repo-commit-open-pr"),
    );
    content = content.child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .gap(12.0)
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(12.0)
            .child(fields),
    );

    if let Some(error) = &form.error {
        let reload = if stale && !busy {
            Some(
                Button::new("Reload file")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| {
                        s.reload_repo_file_after_commit_error();
                    })
                    .build(k)
                    .hit_slop_xy(0.0, INLINE_HIT_SLOP)
                    .key("repo-commit-reload"),
            )
        } else {
            None
        };
        content = content.child(
            banner(
                k,
                if stale { Tone::Warning } else { Tone::Danger },
                if stale {
                    "Branch changed"
                } else if error.is_permission() {
                    "Permission needed"
                } else {
                    "Could not save changes"
                },
                error.message(),
                reload,
            )
            .key("repo-commit-error"),
        );
    }

    let actions = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            Button::new(if busy {
                "Committing…".to_string()
            } else {
                "Commit changes".to_string()
            })
            .variant(ButtonVariant::Submit)
            .disabled(busy || stale)
            .on_press(|s: &mut State| s.submit_repo_file_commit_form())
            .build(k)
            .key("repo-commit-submit"),
        )
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::GhostMuted)
                .disabled(busy)
                .on_press(|s: &mut State| {
                    s.close_repo_file_commit_form();
                })
                .build(k)
                .key("repo-commit-cancel"),
        )
        .child(el().grow(1.0))
        .child(pr_action_writes(k, false));
    content = content.child(actions);
    sheet_frame(
        k,
        "repo-commit-modal",
        "repo-commit-sheet",
        "Commit changes",
        400.0,
        content,
        |s: &mut State| {
            s.close_repo_file_commit_form();
        },
    )
}

fn repo_edit_discard_modal(s: &State, k: &Kit) -> El {
    let file_name = s
        .repo_file_edit
        .as_ref()
        .map(|edit| {
            crate::explorer::item_name(&edit.path)
                .trim_start_matches('/')
                .to_string()
        })
        .unwrap_or_default();
    let content = col()
        .w_full()
        .gap(14.0)
        .child(modal_header(
            k,
            "Discard changes?",
            &file_name,
            "repo-edit-discard-close",
            |s: &mut State| {
                s.keep_repo_editing();
            },
        ))
        .child(
            text("Your edits have not been saved.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    Button::new("Discard changes")
                        .variant(ButtonVariant::Danger)
                        .on_press(|s: &mut State| s.discard_repo_edit_changes())
                        .build(k)
                        .key("repo-edit-discard-confirm"),
                )
                .child(
                    Button::new("Keep editing")
                        .variant(ButtonVariant::GhostMuted)
                        .on_press(|s: &mut State| s.keep_repo_editing())
                        .build(k)
                        .key("repo-edit-discard-cancel"),
                ),
        );
    modal_frame(
        k,
        "repo-edit-discard-modal",
        420.0,
        content,
        |s: &mut State| {
            s.keep_repo_editing();
        },
    )
}

/// The destructive branch/tag delete confirmation. It uses the headless alert dialog primitive so
/// the right-side, full-height sheet geometry and existing keys stay intact; the styled
/// `rune_kit::Dialog` builder always centres its layer.
fn repo_delete_sheet(s: &State, k: &Kit) -> Vec<El> {
    let Some(form) = &s.repo_delete_form else {
        return Vec::new();
    };
    let busy = form.busy;
    let kind = form.kind;
    let mut body = col().w_full().gap(12.0);
    if let Some(error) = &form.error {
        body = body.child(
            banner(
                k,
                Tone::Danger,
                &format!("Could not delete the {}", kind.noun()),
                error,
                None,
            )
            .key("repo-delete-error"),
        );
    }
    let consequence = match kind {
        RepoWriteKind::Branch => format!(
            "Deletes branch {}. Commits that other branches reach stay in the repository.",
            form.name
        ),
        RepoWriteKind::Tag => format!(
            "Deletes tag {}. The commits it points to stay in the repository.",
            form.name
        ),
    };
    body = body.child(
        text(consequence)
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .wrap()
            .key("repo-delete-consequence"),
    );
    let actions = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            Button::new(if busy {
                "Deleting…".to_string()
            } else {
                kind.delete_action().to_string()
            })
            .variant(ButtonVariant::Danger)
            .disabled(busy)
            .on_press(|s: &mut State| s.submit_repo_delete_form())
            .build(k)
            .key("repo-delete-confirm"),
        )
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::GhostMuted)
                .disabled(busy)
                .on_press(|s: &mut State| {
                    s.close_repo_delete_form();
                })
                .build(k)
                .key("repo-delete-cancel"),
        )
        .child(el().grow(1.0))
        .child(pr_action_writes(k, false));
    let panel = col()
        .w(400.0)
        .h_full()
        .padding(20.0)
        .gap(12.0)
        .fill(k.c.layer_01)
        .border_sides([0.0, 0.0, 0.0, 1.0], k.c.border_strong)
        .box_shadow(rune::Shadow {
            y: 0.0,
            blur: 40.0,
            color: Color::BLACK.alpha(0.32),
            ..Default::default()
        })
        .child(modal_header(
            k,
            kind.delete_action(),
            &form.repo.name,
            "repo-delete-close",
            |s: &mut State| {
                s.close_repo_delete_form();
            },
        ))
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(12.0)
                .scroll_margin(12.0)
                .child(body),
        )
        .child(actions);
    let mut elements = Vec::new();
    rune_kit::headless::Dialog::alert("repo-delete-modal")
        .open(true)
        .content_key("repo-delete-sheet")
        .label(kind.delete_action())
        .description(form.repo.name.clone())
        .close_disabled(busy)
        .scrim(el().fill(Color::BLACK.alpha(0.52)))
        .layer_box(row().w_full().h_full().justify_end())
        .content(panel)
        .on_close(|s: &mut State| {
            s.close_repo_delete_form();
        })
        .build(&mut elements);
    wrap_dialog_root("repo-delete-modal", elements)
}

fn reviewers_modal(s: &State, k: &Kit) -> El {
    let Some(form) = &s.pr_reviewers_form else {
        return el();
    };
    let busy = form.lookup_busy || form.action_busy.is_some();
    let header = modal_header(
        k,
        "Manage reviewers",
        "Add or remove reviewers. Existing votes are kept.",
        "pr-reviewers-modal-close",
        |s: &mut State| s.close_pr_reviewers(),
    );
    let mut body = col().w_full().gap(12.0);
    body = body.child(
        col()
            .w_full()
            .gap(3.0)
            .child(
                text(format!("#{} {}", form.pr.id, form.pr.title))
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base)
                    .wrap_anywhere(),
            )
            .child(
                text(format!(
                    "{} → {} in {} ({})",
                    form.pr.source, form.pr.target, form.pr.project, form.pr.repo
                ))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap_anywhere(),
            ),
    );
    if let Some(error) = &form.action_error {
        body = body.child(
            banner(k, Tone::Danger, "Could not update reviewers", error, None)
                .key("pr-reviewers-error"),
        );
    }
    if let Some(error) = &form.lookup_error {
        body = body.child(
            banner(k, Tone::Warning, "Could not search reviewers", error, None)
                .key("pr-reviewers-lookup-error"),
        );
    }
    if let Some(pending) = &form.pending_remove {
        body = body.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .padding(10.0)
                .radius(k.radius.md)
                .fill(k.c.danger.fg.alpha(0.08))
                .border(1.0, k.c.danger.fg.alpha(0.2))
                .key("pr-reviewer-remove-confirm")
                .child(icon(&icons::ERROR, 15.0).color(k.c.danger.fg))
                .child(
                    text(format!("Remove {}?", pending.label()))
                        .font(k.ty.ui)
                        .color(k.c.text_base)
                        .grow(1.0)
                        .truncate(),
                )
                .child(
                    Button::new("Remove")
                        .variant(ButtonVariant::Danger)
                        .control_size(ControlSize::Small)
                        .disabled(busy)
                        .on_press(|s: &mut State| s.confirm_remove_pr_reviewer())
                        .build(k)
                        .hit_slop_xy(0.0, INLINE_HIT_SLOP)
                        .key("pr-reviewer-remove-yes"),
                )
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .disabled(busy)
                        .on_press(|s: &mut State| s.cancel_remove_pr_reviewer())
                        .build(k)
                        .hit_slop_xy(0.0, INLINE_HIT_SLOP)
                        .key("pr-reviewer-remove-cancel"),
                ),
        );
    }
    let mut current = col().w_full().gap(2.0).key("pr-reviewers-current");
    current = current.child(
        text("Reviewers")
            .font(k.ty.small_medium)
            .color(k.c.text_faint),
    );
    if form.pr.reviewers.is_empty() {
        current = current.child(
            text("No reviewers assigned.")
                .font(k.ty.ui)
                .color(k.c.text_muted),
        );
    }
    for reviewer in &form.pr.reviewers {
        let key_part = super::prs::reviewer_key_part(reviewer);
        let removing = form
            .action_busy
            .as_deref()
            .is_some_and(|busy| busy.eq_ignore_ascii_case(&key_part));
        let row_key = if reviewer.id.is_empty() {
            format!("pr-reviewer-{}", key_part)
        } else {
            format!("pr-reviewer-{}", reviewer.id)
        };
        let mut info = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(0.0)
            .child(
                text(reviewer.name.clone())
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .truncate(),
            )
            .child(
                text(if reviewer.is_container {
                    if reviewer.required {
                        "Required group".to_string()
                    } else {
                        "Group".to_string()
                    }
                } else {
                    reviewer.unique_name.clone()
                })
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate(),
            );
        if reviewer.is_container {
            let (summary, help) = super::prs::group_members_summary(s, &form.pr.org_url, reviewer);
            info = info.child(
                text(summary)
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .truncate()
                    .help(help)
                    .key(format!("pr-reviewer-group-members-modal-{}", key_part)),
            );
        }
        current = current.child(
            row()
                .w_full()
                .key(row_key)
                .gap(8.0)
                .py(5.0)
                .center_y()
                .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
                .child(avatar(
                    k,
                    crate::model::initials(&reviewer.name),
                    20.0,
                    if reviewer.approved() {
                        Tone::Success
                    } else if reviewer.rejected() {
                        Tone::Danger
                    } else {
                        Tone::Muted
                    },
                ))
                .child(info)
                .child(if reviewer.rejected() {
                    badge(k, reviewer.vote_label(), reviewer_tone(reviewer))
                } else {
                    let tone = reviewer_tone(reviewer);
                    text(reviewer.vote_label())
                        .font(k.ty.small_medium)
                        .color(tone_fg(k, tone))
                })
                .child(if removing {
                    Spinner::new().size(12.0).build(k)
                } else if busy {
                    el()
                } else {
                    IconButton::new(&icons::CLOSE)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help(format!("Remove {}", reviewer.name))
                        .on_press({
                            let reviewer = reviewer.clone();
                            move |s: &mut State| s.request_remove_pr_reviewer(&reviewer)
                        })
                        .build(k)
                        .hit_slop(INLINE_HIT_SLOP)
                        .key(format!("pr-reviewer-remove-{}", key_part))
                }),
        );
    }
    body = body.child(current);
    body = body.child(divider(k));
    body = body.child(
        col()
            .w_full()
            .gap(6.0)
            .child(
                text("Add reviewer")
                    .font(k.ty.small_medium)
                    .color(k.c.text_faint),
            )
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&form.query)
                            .label("Search reviewers")
                            .placeholder("Email or display name")
                            .width(None)
                            .disabled(busy)
                            .on_edit(|s: &mut State| {
                                &mut s.pr_reviewers_form.as_mut().expect("reviewers").query
                            })
                            .on_submit(|s: &mut State, _| s.search_reviewer_identities())
                            .build(k)
                            .grow(1.0)
                            .key("pr-reviewer-search"),
                    )
                    .child(
                        Button::new(if form.lookup_busy {
                            "Searching…"
                        } else {
                            "Search"
                        })
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .disabled(busy)
                        .on_press(|s: &mut State| s.search_reviewer_identities())
                        .build(k)
                        .hit_slop_xy(0.0, INLINE_HIT_SLOP)
                        .key("pr-reviewer-search-button"),
                    ),
            ),
    );
    if form.lookup_busy {
        body = body.child(
            row()
                .gap(8.0)
                .center_y()
                .key("pr-reviewers-loading")
                .child(Spinner::new().size(12.0).build(k))
                .child(
                    text("Searching people…")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                ),
        );
    } else if !form.results.is_empty() {
        let mut results = col().w_full().gap(2.0).key("pr-reviewer-results");
        for identity in &form.results {
            let already = form.pr.reviewers.iter().any(|reviewer| {
                reviewer.id == identity.id
                    || (!reviewer.unique_name.is_empty()
                        && reviewer
                            .unique_name
                            .eq_ignore_ascii_case(&identity.unique_name))
            });
            let adding = form
                .action_busy
                .as_deref()
                .is_some_and(|busy| busy.eq_ignore_ascii_case(&identity.unique_name));
            results = results.child(
                row()
                    .w_full()
                    .key(format!("pr-reviewer-result-{}", identity.id))
                    .gap(8.0)
                    .py(5.0)
                    .center_y()
                    .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
                    .child(avatar(
                        k,
                        crate::model::initials(if identity.display_name.is_empty() {
                            &identity.unique_name
                        } else {
                            &identity.display_name
                        }),
                        20.0,
                        Tone::Accent,
                    ))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(0.0)
                            .child(
                                text(if identity.display_name.is_empty() {
                                    identity.unique_name.clone()
                                } else {
                                    identity.display_name.clone()
                                })
                                .font(k.ty.ui)
                                .color(k.c.text_base)
                                .truncate(),
                            )
                            .child(
                                text(identity.unique_name.clone())
                                    .font(k.ty.small)
                                    .color(k.c.text_faint)
                                    .truncate(),
                            ),
                    )
                    .child(if adding {
                        Spinner::new().size(12.0).build(k)
                    } else {
                        Button::new(if already { "Added" } else { "Add" })
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .disabled(busy || already)
                            .on_press({
                                let identity = identity.clone();
                                move |s: &mut State| s.add_pr_reviewer(&identity)
                            })
                            .build(k)
                            .hit_slop_xy(0.0, INLINE_HIT_SLOP)
                            .key(format!("pr-reviewer-add-{}", identity.id))
                    }),
            );
        }
        body = body.child(results);
    } else if !form.query.text.trim().is_empty() && !form.lookup_busy {
        body = body.child(
            text("No matching people.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .key("pr-reviewers-empty"),
        );
    }
    let body = body
        .h(modal_body_max_height(420.0))
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(12.0)
        .scroll_margin(12.0)
        .key("pr-reviewers-body");
    let footer = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(el().grow(1.0))
        .child(
            Button::new("Close")
                .variant(ButtonVariant::GhostMuted)
                .disabled(busy)
                .on_press(|s: &mut State| s.close_pr_reviewers())
                .build(k)
                .key("pr-reviewers-close"),
        );
    let content = col()
        .w_full()
        .gap(12.0)
        .child(header)
        .child(body)
        .child(footer);
    modal_frame(k, "pr-reviewers-modal", 620.0, content, |s: &mut State| {
        s.close_pr_reviewers()
    })
}

fn reviewer_tone(reviewer: &crate::model::Reviewer) -> Tone {
    if reviewer.approved() {
        Tone::Success
    } else if reviewer.rejected() {
        Tone::Danger
    } else if reviewer.vote == -5 {
        Tone::Warning
    } else {
        Tone::Muted
    }
}

fn reject_pr_modal(s: &State, k: &Kit) -> Vec<El> {
    let Some(pr) = &s.confirm_reject else {
        return Vec::new();
    };
    let busy = s.vote_busy(pr);
    let content = col()
        .w_full()
        .gap(6.0)
        .child(
            text(format!("#{} {}", pr.id, pr.title))
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap_anywhere(),
        )
        .child(
            text("Your vote changes to Rejected. You can vote again later.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .pt(8.0)
                .child(
                    Button::new(if busy {
                        "Rejecting…"
                    } else {
                        "Reject pull request"
                    })
                    .variant(ButtonVariant::Danger)
                    .disabled(busy)
                    .on_press(|s: &mut State| s.confirm_reject_vote())
                    .build(k)
                    .key("confirm-reject-pr"),
                )
                .child(
                    Button::new("Keep current vote")
                        .variant(ButtonVariant::GhostMuted)
                        .disabled(busy)
                        .on_press(|s: &mut State| s.cancel_reject())
                        .build(k),
                ),
        );
    let dialog = Dialog::alert("reject-pr-modal", "Reject this pull request?")
        .open(true)
        .content_key("reject-pr-modal")
        .width(500.0)
        .fit()
        .body_padded(true)
        .close_disabled(busy)
        .close_label("Close")
        .close_variant(IconButtonVariant::GhostMuted)
        .on_close(|s: &mut State| s.cancel_reject())
        .child(content);
    native_dialog_elements(k, dialog)
}

fn jira_followup_status(issue: &crate::jira::JiraIssue) -> String {
    let status = issue.status.trim();
    if !status.is_empty() {
        status.to_string()
    } else if !issue.status_category_name.trim().is_empty() {
        issue.status_category_name.trim().to_string()
    } else {
        "Status unknown".into()
    }
}

fn jira_followup_draft_mut(
    state: &mut State,
    surface: JiraFollowupSurface,
) -> &mut JiraFollowupDraft {
    match surface {
        JiraFollowupSurface::AutoComplete => {
            &mut state.pr_action.as_mut().expect("pr action").jira_followup
        }
        JiraFollowupSurface::Complete => {
            &mut state.merge_form.as_mut().expect("merge form").jira_followup
        }
    }
}

/// Optional explicit Jira follow-up section shared by the auto-complete and complete/force-complete
/// modals. Every linked issue is opt-in per action, nothing is preselected and no read or write
/// starts from render. Unknown issue details withhold the typed transition option instead of
/// guessing; worklog credentials are never read here.
fn jira_followup_section(
    s: &State,
    k: &Kit,
    pr: &crate::model::PullRequest,
    draft: &JiraFollowupDraft,
    surface: JiraFollowupSurface,
    busy: bool,
) -> El {
    let keys = s.linked_jira_keys(pr);
    let mut seen = std::collections::HashSet::new();
    let linked_keys: Vec<&String> = keys
        .iter()
        .filter(|key| seen.insert(key.as_str()))
        .collect();
    let linked_count = linked_keys.len();
    let issue_word = if linked_count == 1 { "issue" } else { "issues" };
    let any_log = draft.has_log_work_for(&keys);
    let transition_count = linked_keys
        .iter()
        .filter(|key| draft.transition.contains(key.as_str()))
        .count();
    let log_count = linked_keys
        .iter()
        .filter(|key| draft.log_work.contains(key.as_str()))
        .count();
    let mut summary_parts = Vec::new();
    if transition_count > 0 {
        summary_parts.push(format!(
            "{transition_count} transition{}",
            if transition_count == 1 { "" } else { "s" }
        ));
    }
    if log_count > 0 {
        summary_parts.push(format!(
            "{log_count} worklog{}",
            if log_count == 1 { "" } else { "s" }
        ));
    }
    if draft.pr_comment {
        summary_parts.push(format!("comment on {linked_count} {issue_word}"));
    }
    let header_note = if summary_parts.is_empty() {
        "Runs after the pull request succeeds".to_string()
    } else {
        let mut note = summary_parts.join(", ");
        if let Some(first) = note.chars().next() {
            let upper = first.to_uppercase().collect::<String>();
            note = format!("{upper}{}", &note[first.len_utf8()..]);
        }
        note
    };
    let mut block = col()
        .w_full()
        .gap(6.0)
        .key("jira-followup-section")
        .child(divider(k))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text("Jira follow-up")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base),
                )
                .child(el().grow(1.0))
                .child(
                    text(header_note)
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .key("jira-followup-summary")
                        .help("Runs after the pull request succeeds"),
                ),
        );
    if let Some(error) = &draft.error {
        block = block.child(compact_modal_note(
            k,
            Tone::Danger,
            error.clone(),
            "jira-followup-error",
        ));
    }
    let mut list = col().w_full().gap(8.0);
    for key in linked_keys {
        let issue = s.jira_issues.get(key);
        let mut card = col()
            .w_full()
            .gap(4.0)
            .key(format!("jira-followup-issue-{key}"));
        let mut header = row().w_full().gap(7.0).center_y().child(
            text(key.clone())
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        );
        match issue {
            Some(issue) => {
                let summary = if issue.summary.trim().is_empty() {
                    "No summary".to_string()
                } else {
                    issue.summary.clone()
                };
                let issue_type = if issue.issue_type.trim().is_empty() {
                    "Unknown type"
                } else {
                    issue.issue_type.trim()
                };
                header = header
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
                        text(format!("{issue_type} ({})", jira_followup_status(issue)))
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .truncate(),
                    );
            }
            None => {
                let label = if s.jira_loading.contains(key) {
                    "Loading issue…"
                } else {
                    "Issue details unavailable"
                };
                header = header.child(
                    text(label)
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .key(format!("jira-followup-status-{key}")),
                );
            }
        }
        card = card.child(header);
        let mut controls = row().w_full().gap(14.0).center_y().flex_wrap();
        match issue {
            Some(issue) => {
                let transition_key = key.clone();
                match JiraFollowupTarget::for_issue(issue) {
                    Some(default_target) => {
                        let selected_target =
                            draft.targets.get(key).copied().unwrap_or(default_target);
                        let opted_in = draft.transition.contains(key);
                        let current = issue.status.trim();
                        if current.eq_ignore_ascii_case(selected_target.status_name()) && !opted_in
                        {
                            controls = controls.child(
                                text(format!("Already in {}", selected_target.status_name()))
                                    .font(k.ty.small)
                                    .color(k.c.text_faint)
                                    .key(format!("jira-followup-already-{key}")),
                            );
                            if let Some(alternative) =
                                JiraFollowupTarget::ALL.into_iter().find(|candidate| {
                                    !current.eq_ignore_ascii_case(candidate.status_name())
                                })
                            {
                                controls = controls.child(
                                    k.interactive(
                                        row()
                                            .h(20.0)
                                            .center_y()
                                            .radius(k.radius.sm)
                                            .child(
                                                text(format!(
                                                    "Move to {}",
                                                    alternative.status_name()
                                                ))
                                                .font(k.ty.small_medium)
                                                .color(k.c.text_accent),
                                            ),
                                    )
                                    .hit_slop_xy(0.0, INLINE_HIT_SLOP)
                                    .role("button")
                                    .focusable(true)
                                    .press_on_return()
                                    .help(format!(
                                        "Move this issue to {} after the pull request action succeeds",
                                        alternative.status_name()
                                    ))
                                    .on_press(move |s: &mut State| {
                                        s.set_jira_followup_target(
                                            surface,
                                            &transition_key,
                                            alternative,
                                        )
                                    })
                                    .key(format!(
                                        "jira-followup-target-{key}-{}",
                                        alternative.status_name().to_ascii_lowercase()
                                    )),
                                );
                            }
                        } else {
                            let toggle_key = key.clone();
                            controls = controls.child(
                                Checkbox::new(opted_in)
                                    .label(format!("Move to {}", selected_target.status_name()))
                                    .disabled(busy)
                                    .on_toggle(move |s: &mut State| {
                                        s.toggle_jira_followup_transition(surface, &toggle_key)
                                    })
                                    .build(k)
                                    .key(format!("jira-followup-transition-{key}"))
                                    .help(format!(
                                        "{} → {} after the pull request action succeeds",
                                        jira_followup_status(issue),
                                        selected_target.status_name()
                                    )),
                            );
                            if opted_in {
                                let choices = JiraFollowupTarget::ALL;
                                let labels = choices.map(JiraFollowupTarget::status_name);
                                let selected = choices
                                    .iter()
                                    .position(|candidate| *candidate == selected_target);
                                let target_key = key.clone();
                                let mut picker = SegmentedControl::new(&labels, selected)
                                    .key(format!("jira-followup-targets-{key}"))
                                    .label(format!("Transition target for {key}"))
                                    .fit()
                                    .scrolls(false)
                                    .on_pick(move |s: &mut State, index, _| {
                                        if let Some(candidate) = choices.get(index).copied() {
                                            s.set_jira_followup_target(
                                                surface,
                                                &target_key,
                                                candidate,
                                            );
                                        }
                                    });
                                for (index, candidate) in choices.into_iter().enumerate() {
                                    let candidate_status = candidate.status_name();
                                    let unavailable =
                                        current.eq_ignore_ascii_case(candidate_status);
                                    picker = picker
                                        .segment_key(
                                            index,
                                            format!(
                                                "jira-followup-target-{key}-{}",
                                                candidate_status.to_ascii_lowercase()
                                            ),
                                        )
                                        .help(
                                            index,
                                            if unavailable {
                                                format!(
                                                    "The issue is already in {candidate_status}"
                                                )
                                            } else {
                                                format!("Move this issue to {candidate_status}")
                                            },
                                        );
                                    if busy || unavailable {
                                        picker =
                                            picker.segment_state(index, rune_kit::State::Disabled);
                                    }
                                }
                                controls =
                                    controls.child(compact_text_segmented(k, picker, &labels));
                            }
                        }
                    }
                    None => {
                        controls = controls.child(
                            text("No issue type")
                                .font(k.ty.small)
                                .color(k.c.text_faint)
                                .key(format!("jira-followup-unsupported-{key}")),
                        );
                    }
                }
            }
            None => {
                if s.jira_loading.contains(key) {
                    controls = controls.child(
                        row()
                            .gap(4.0)
                            .center_y()
                            .key(format!("jira-followup-loading-{key}"))
                            .child(Spinner::new().size(10.0).build(k))
                            .child(
                                text("Loading issue…")
                                    .font(k.ty.small)
                                    .color(k.c.text_faint),
                            ),
                    );
                } else {
                    controls = controls.child(
                        text("Issue details unavailable")
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .key(format!("jira-followup-unavailable-{key}")),
                    );
                }
            }
        }
        let log_key = key.clone();
        controls = controls.child(
            Checkbox::new(draft.log_work.contains(key))
                .label("Log work")
                .disabled(busy)
                .on_toggle(move |s: &mut State| s.toggle_jira_followup_log_work(surface, &log_key))
                .build(k)
                .key(format!("jira-followup-log-{key}"))
                .help(format!("Log work to {key} after the action succeeds")),
        );
        card = card.child(controls);
        list = list.child(card);
    }
    block = block.child(list);
    block = block.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                Checkbox::new(draft.pr_comment)
                    .label("Comment with pull request link")
                    .disabled(busy)
                    .on_toggle(move |s: &mut State| s.toggle_jira_followup_pr_comment(surface))
                    .build(k)
                    .key("jira-followup-pr-comment")
                    .help(
                        "Posts the pull request title and Azure DevOps link to every linked issue after the action succeeds",
                    ),
            )
            .child(
                text(format!("on {linked_count} linked {issue_word}"))
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .key("jira-followup-comment-effect"),
            ),
    );
    if any_log {
        let time_label = if log_count > 1 {
            "Time spent (shared)"
        } else {
            "Time spent"
        };
        block = block.child(
            row()
                .w_full()
                .gap(8.0)
                .items_start()
                .child(
                    col()
                        .w(180.0)
                        .gap(3.0)
                        .child(
                            text(time_label)
                                .font(k.ty.small_medium)
                                .color(k.c.text_faint),
                        )
                        .child(
                            TextInput::new(&draft.time_spent)
                                .label("Time spent")
                                .placeholder("1h 30m")
                                .width(None)
                                .height(30.0)
                                .disabled(busy)
                                .on_edit(move |s: &mut State| {
                                    &mut jira_followup_draft_mut(s, surface).time_spent
                                })
                                .build(k)
                                .key("jira-followup-time-spent"),
                        ),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(
                            text("Comment (optional)")
                                .font(k.ty.small_medium)
                                .color(k.c.text_faint),
                        )
                        .child(
                            TextInput::new(&draft.comment)
                                .label("Worklog comment")
                                .placeholder("What was done?")
                                .width(None)
                                .height(30.0)
                                .disabled(busy)
                                .on_edit(move |s: &mut State| {
                                    &mut jira_followup_draft_mut(s, surface).comment
                                })
                                .build(k)
                                .key("jira-followup-comment"),
                        ),
                ),
        );
    } else {
        block = block.child(
            text("Select Log work to add a worklog.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key("jira-followup-log-hint"),
        );
    }
    block
}

fn complete_pr_modal(s: &State, k: &Kit) -> Vec<El> {
    let Some(form) = &s.merge_form else {
        return Vec::new();
    };
    let busy = form.busy;
    let force = form.bypass_policy;
    let pr = &form.pr;
    let source_protected = s.source_branch_must_keep(pr);
    let selected_strategy = if source_protected {
        MergeStrategy::NoFastForward
    } else {
        form.strategy
    };
    let title = if force {
        "Force complete pull request"
    } else {
        "Complete pull request"
    };
    let jira_visible = s.jira_followup_visible(pr);
    let mut content = col().w_full().gap(10.0);

    if force {
        content = content.child(compact_modal_note(
            k,
            Tone::Danger,
            "Bypasses blocking policies",
            "merge-force-warning",
        ));
    }
    if pr.last_merge_source_commit.trim().is_empty() {
        content = content.child(compact_modal_note(
            k,
            Tone::Warning,
            "No cached source commit. Refresh first.",
            "merge-no-commit",
        ));
    }
    if let Some(error) = &form.error {
        content = content.child(compact_modal_note(
            k,
            Tone::Danger,
            format!("Could not complete pull request: {error}"),
            "merge-error",
        ));
    }
    if source_protected {
        content = content.child(compact_modal_note(
            k,
            Tone::Info,
            "Protected source branch: keeps it and uses a merge commit",
            "merge-protected-note",
        ));
    }

    content = content
        .child(merge_strategy_picker(
            k,
            "merge-strategy",
            selected_strategy,
            source_protected,
            busy,
            |s, strategy| s.set_merge_strategy(strategy),
        ))
        .child(
            Checkbox::new(!source_protected && form.delete_source_branch)
                .label("Delete source branch")
                .disabled(busy || source_protected)
                .on_toggle(|s: &mut State| s.toggle_merge_delete_branch())
                .build(k)
                .key("merge-delete-branch"),
        );

    if force {
        content = content.child(
            col()
                .w_full()
                .gap(3.0)
                .child(text("Bypass reason").font(k.ty.small).color(k.c.text_faint))
                .child(
                    TextInput::new(&form.bypass_reason)
                        .label("Bypass reason")
                        .placeholder("Why is this completion bypassing policy?")
                        .width(None)
                        .height(30.0)
                        .disabled(busy)
                        .on_edit(|s: &mut State| {
                            &mut s
                                .merge_form
                                .as_mut()
                                .expect("merge form open")
                                .bypass_reason
                        })
                        .build(k)
                        .key("merge-bypass-reason"),
                ),
        );
    } else {
        content = content.child(compact_modal_note(
            k,
            Tone::Warning,
            "Merges now. This cannot be undone.",
            "merge-warning",
        ));
    }

    if jira_visible {
        content = content.child(jira_followup_section(
            s,
            k,
            pr,
            &form.jira_followup,
            JiraFollowupSurface::Complete,
            busy,
        ));
    }
    let actions = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            Button::new(if busy {
                "Completing…"
            } else if force {
                "Force complete pull request"
            } else {
                "Complete pull request"
            })
            .variant(if force {
                ButtonVariant::Danger
            } else {
                ButtonVariant::Submit
            })
            .disabled(busy || pr.last_merge_source_commit.trim().is_empty())
            .on_press(|s: &mut State| s.confirm_merge())
            .build(k)
            .key("merge-confirm"),
        )
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::GhostMuted)
                .disabled(busy)
                .on_press(|s: &mut State| s.cancel_merge())
                .build(k)
                .key("merge-cancel"),
        )
        .child(el().grow(1.0))
        .child(pr_action_writes(k, form.jira_followup.wants_jira()));

    let dialog = Dialog::new("merge-pr-modal", title)
        .open(true)
        .content_key("merge-pr-modal")
        .width(560.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .body_scroll_edge_fade(12.0)
        .close_disabled(busy)
        .close_label("Close")
        .close_variant(IconButtonVariant::GhostMuted)
        .on_close(|s: &mut State| s.cancel_merge())
        .child(content)
        .footer(actions);
    native_dialog_elements(k, dialog)
}

fn shortcut_group(k: &Kit, group: &super::ShortcutGroup) -> El {
    let mut rows = col().w_full().gap(1.0);
    for (chord, label) in group.shortcuts {
        rows = rows.child(shortcut_row(k, chord, label));
    }
    col()
        .w_full()
        .gap(4.0)
        .child(section_label(k, group.title))
        .child(rows)
}

fn shortcuts_modal(k: &Kit) -> El {
    let header = modal_header(
        k,
        "Keyboard shortcuts",
        "",
        "shortcuts-close",
        |s: &mut State| s.shortcuts_open = false,
    );

    let mut left = col().w(0.0).grow(1.0).min_w(0.0).gap(14.0);
    let mut right = col().w(0.0).grow(1.0).min_w(0.0).gap(14.0);
    for (index, group) in super::SHORTCUT_GROUPS.iter().enumerate() {
        let group = shortcut_group(k, group);
        if matches!(index, 0 | 3 | 5) {
            left = left.child(group);
        } else {
            right = right.child(group);
        }
    }
    let groups = row()
        .w_full()
        .items_start()
        .gap(20.0)
        .child(left)
        .child(right);

    let body = groups
        .max_h(modal_body_max_height(440.0))
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(16.0)
        .scroll_margin(16.0)
        .scroll_bar_styled(
            rune_kit::ScrollBarStyle::from_kit(k)
                .always_visible()
                .width(4.0)
                .hover_width(6.0)
                .thumb(k.c.border_strong)
                .thumb_hover(k.c.text_muted)
                .track(k.c.layer_02),
        )
        .key("shortcuts-list");
    let (hint_text, hint_detail) = if cfg!(target_os = "macos") {
        (
            "Press ? or Esc to close.",
            "⌘ is Command. J/K work when no field is focused.",
        )
    } else {
        (
            "Press ? or Esc to close.",
            "Ctrl is the primary modifier. J/K work when no field is focused.",
        )
    };
    let hint = text(hint_text)
        .font(k.ty.small)
        .color(k.c.text_faint)
        .w_full()
        .wrap()
        .key("shortcuts-hint")
        .help(hint_detail);

    let content = col()
        .w_full()
        .gap(14.0)
        .role("dialog")
        .label("Keyboard shortcuts")
        .on_mount(|_: &mut State, tx: &mut rune::Tx| {
            tx.focus_when_shown("shortcuts-close", false);
        })
        .child(header)
        .child(body)
        .child(hint);
    modal_frame(k, "shortcuts-modal", 720.0, content, |s: &mut State| {
        s.shortcuts_open = false
    })
}

fn shortcut_row(k: &Kit, chord: &str, label: &str) -> El {
    row()
        .w_full()
        .min_h(k.text_size(30.0))
        .px(6.0)
        .py(3.0)
        .gap(16.0)
        .center_y()
        .radius(k.radius.sm)
        .key(format!("shortcut-row-{chord}"))
        .child(
            text(label.to_string())
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        )
        .child(
            row()
                .min_w(58.0)
                .h(k.text_size(22.0))
                .px(7.0)
                .center()
                .radius(k.radius.sm)
                .fill(k.c.layer_02)
                .border(1.0, k.c.border_base)
                .key(format!("shortcut-key-{chord}"))
                .child(
                    text(shortcut_label(chord))
                        .font(k.ty.mono)
                        .color(k.c.text_base),
                ),
        )
}

fn update_modal(s: &State, k: &Kit) -> El {
    let phase = s.update.phase;
    let release_version = s
        .update
        .release
        .as_ref()
        .and_then(|release| release.version().ok())
        .map(|version| version.to_string())
        .or_else(|| {
            s.update
                .release
                .as_ref()
                .map(|release| release.tag_name.trim_start_matches(['v', 'V']).to_string())
        })
        .filter(|version| !version.is_empty());
    let title = match phase {
        UpdatePhase::Downloading => "Downloading update",
        UpdatePhase::Ready => "Ready to install",
        UpdatePhase::Error => "Update failed",
        _ => "Update available",
    };
    let subtitle = "";
    let mut content = col().w_full().gap(12.0).child(modal_header(
        k,
        title,
        subtitle,
        "update-modal-close",
        |s: &mut State| s.dismiss_update(),
    ));

    let size = s
        .update
        .release
        .as_ref()
        .and_then(|release| release.download_size())
        .filter(|size| *size > 0)
        .map(|size| format!("{:.1} MB", size as f64 / 1_048_576.0));
    if release_version.is_some() || size.is_some() {
        let mut version_row = row().w_full().gap(8.0).center_y();
        if let Some(version) = &release_version {
            version_row = version_row.child(
                text(format!("v{version}"))
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            );
        }
        version_row = version_row.child(el().grow(1.0));
        if let Some(size) = size {
            version_row =
                version_row.child(text(size).font(k.ty.small).color(k.c.text_faint).truncate());
        }
        content = content.child(version_row);
    }

    // The error banner already explains the failure, so skip the notes there.
    if phase != UpdatePhase::Error
        && let Some(release) = &s.update.release
    {
        content = content.child(divider(k)).child(release_notes_panel(
            k,
            &release.notes(),
            "update-notes",
        ));
    }

    if phase == UpdatePhase::Error {
        content = content.child(
            banner(
                k,
                Tone::Danger,
                "Nothing was installed",
                s.update.error.as_deref().unwrap_or("The update failed."),
                None,
            )
            .key("update-error"),
        );
    }

    let mut actions = row().w_full().gap(8.0).center_y().flex_wrap();
    match phase {
        UpdatePhase::Available => {
            actions = actions
                .child(
                    Button::new("Update & restart")
                        .variant(ButtonVariant::Submit)
                        .on_press(|s: &mut State| s.update_and_restart())
                        .build(k)
                        .key("update-download"),
                )
                .child(
                    Button::new("Later")
                        .variant(ButtonVariant::GhostMuted)
                        .on_press(|s: &mut State| s.dismiss_update())
                        .build(k)
                        .key("update-later"),
                );
        }
        UpdatePhase::Downloading => {
            actions = actions
                .child(Spinner::new().size(15.0).color(k.c.icon_accent).build(k))
                .child(text("Downloading…").font(k.ty.small).color(k.c.text_muted));
        }
        UpdatePhase::Ready => {
            actions = actions
                .child(
                    Button::new("Restart & install")
                        .variant(ButtonVariant::Submit)
                        .on_press(|s: &mut State, tx: &mut rune::Tx| s.install_update(tx))
                        .build(k)
                        .key("update-install"),
                )
                .child(
                    Button::new("Later")
                        .variant(ButtonVariant::GhostMuted)
                        .on_press(|s: &mut State| s.dismiss_update())
                        .build(k)
                        .key("update-later"),
                );
        }
        UpdatePhase::Error => {
            let retry = if s.update.staged.is_some() {
                Button::new("Retry install")
                    .variant(ButtonVariant::Submit)
                    .on_press(|s: &mut State, tx: &mut rune::Tx| s.install_update(tx))
                    .build(k)
                    .key("update-retry")
            } else {
                Button::new("Retry")
                    .variant(ButtonVariant::Submit)
                    .on_press(|s: &mut State| s.retry_update())
                    .build(k)
                    .key("update-retry")
            };
            actions = actions.child(retry).child(
                Button::new("Close")
                    .variant(ButtonVariant::GhostMuted)
                    .on_press(|s: &mut State| s.dismiss_update())
                    .build(k)
                    .key("update-close"),
            );
        }
        _ => {
            actions = actions.child(
                Button::new("Close")
                    .variant(ButtonVariant::GhostMuted)
                    .on_press(|s: &mut State| s.dismiss_update())
                    .build(k)
                    .key("update-close"),
            );
        }
    }

    if matches!(
        phase,
        UpdatePhase::Available | UpdatePhase::Ready | UpdatePhase::Error
    ) {
        let url = s
            .update
            .release
            .as_ref()
            .map(|release| release.html_url.trim())
            .filter(|url| !url.is_empty())
            .unwrap_or(crate::updater::RELEASES_PAGE_URL)
            .to_string();
        // Low-emphasis links stay reachable without competing with the primary action.
        let mut footer = row().w_full().gap(4.0).center_y();
        if phase == UpdatePhase::Available {
            footer = footer.child(
                Button::new("Skip this version")
                    .variant(ButtonVariant::GhostFaint)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| s.skip_update())
                    .build(k)
                    .hit_slop_xy(0.0, INLINE_HIT_SLOP)
                    .key("update-skip"),
            );
        }
        footer = footer.child(
            Button::new("Open release page")
                .variant(ButtonVariant::GhostFaint)
                .control_size(ControlSize::Small)
                .on_press(move |_: &mut State, tx: &mut rune::Tx| open_external(tx, &url))
                .build(k)
                .hit_slop_xy(0.0, INLINE_HIT_SLOP),
        );
        content = content.child(actions).child(footer);
    } else {
        content = content.child(actions);
    }

    modal_frame(k, "update-modal", 620.0, content, |s: &mut State| {
        s.dismiss_update()
    })
}

/// Shared release-notes panel for the update prompt and What's new modal. Both dialogs render
/// the same Markdown hierarchy, body contrast, padding and bounded scroll height.
fn release_notes_panel(k: &Kit, notes: &str, key: &str) -> El {
    let notes = if notes.trim().is_empty() {
        "No release notes were provided."
    } else {
        notes.trim()
    };
    let body_key = format!("{key}-body");
    let body = prose_selection(
        crate::prose::styled(
            k,
            crate::prose::normalize_release_notes(notes),
            &crate::prose::ProseLinks::default(),
            &body_key,
        )
        .selectable(true)
        .on_link_tx(|_: &mut State, url: &str, tx: &mut rune::Tx| open_external(tx, url))
        .build(k)
        .w_full()
        .key(body_key),
    );
    el().key(key)
        .w_full()
        .max_h(240.0)
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(10.0)
        .child(
            el().w_full()
                .padding(12.0)
                .radius(k.radius.md)
                .fill(k.c.layer_01)
                .child(body),
        )
}

fn whats_new_modal(s: &State, k: &Kit) -> El {
    let Some(release) = s.whats_new.release.as_ref() else {
        return el();
    };
    let version = release
        .version()
        .ok()
        .map(|version| version.to_string())
        .or_else(|| {
            let tag = release.tag_name.trim().trim_start_matches(['v', 'V']);
            (!tag.is_empty()).then(|| tag.to_string())
        })
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let html_url = release.html_url.trim();
    let url = if html_url.is_empty() {
        crate::updater::RELEASES_PAGE_URL.to_string()
    } else {
        html_url.to_string()
    };

    let content = col()
        .w_full()
        .gap(12.0)
        .child(modal_header(
            k,
            "What's new in DevBridge",
            &format!("Updated to v{version}."),
            "whats-new-modal-close",
            |s: &mut State| s.dismiss_whats_new(),
        ))
        .child(release_notes_panel(k, &release.notes(), "whats-new-notes"))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(
                    Button::new("Open release page")
                        .variant(ButtonVariant::GhostMuted)
                        .on_press(move |_: &mut State, tx: &mut rune::Tx| open_external(tx, &url))
                        .build(k)
                        .key("whats-new-release-page"),
                )
                .child(el().grow(1.0))
                .child(
                    Button::new("Close")
                        .variant(ButtonVariant::Submit)
                        .on_press(|s: &mut State| s.dismiss_whats_new())
                        .build(k)
                        .key("whats-new-close"),
                ),
        );

    modal_frame(k, "whats-new-modal", 620.0, content, |s: &mut State| {
        s.dismiss_whats_new()
    })
}

/// Whether a captured focus target is a control that disappears with the toast action, so focus
/// should fall back to the current screen instead of waiting for a removed key.
fn toast_ephemeral_focus_key(key: &str) -> bool {
    matches!(
        key,
        "pr-filter-clear-all"
            | "pr-empty-clear-filters"
            | "pipeline-filter-clear"
            | "pipeline-filters-clear"
    )
}

/// Restore focus after a toast action removes the toast controls.
fn restore_toast_focus(s: &mut State, tx: &mut rune::Tx, previous: Option<String>) {
    let target = previous
        .filter(|key| !toast_ephemeral_focus_key(key))
        .unwrap_or_else(|| s.toast_focus_fallback());
    tx.focus_when_shown(target, true);
}

/// The single app toast card. It is pinned to the bottom-left and hit-testable itself (so
/// clicks inside the card never reach content underneath), while there is no full-window layer
/// around it, so clicks outside the card still reach the page. The message is selectable and
/// wraps without a line clamp; long/error toasts also offer Copy details. Hover and keyboard
/// focus pause the timer, and Undo/Close restore focus to where the user was working.
fn toast_card(k: &Kit, toast: &crate::state::Toast) -> El {
    let tone = if toast.error {
        Tone::Danger
    } else {
        Tone::Success
    };
    let fg = tone_fg(k, tone);
    let message = &toast.text;
    let long = message.chars().count() > 48 || message.contains('\n');
    let width = if long { 440.0 } else { 340.0 };
    let has_undo = toast.undo.is_some();
    let show_copy = toast.error || message.chars().count() > 96;

    let copy_text = message.clone();
    let mut actions = row().w_full().gap(6.0).center_y().child(el().grow(1.0));
    if has_undo {
        actions = actions.child(
            Button::new("Undo")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Regular)
                .press_on_return(true)
                .help("Undo this change (safe, local only)")
                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                    let previous = s.take_toast_focus_return();
                    if s.undo_toast() {
                        tx.announce("Undone", rune::LiveRegion::Polite);
                        restore_toast_focus(s, tx, previous);
                    }
                })
                .build(k)
                .key("toast-undo"),
        );
    }
    if show_copy {
        actions = actions.child(
            Button::new("Copy details")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Regular)
                .press_on_return(true)
                .help(if toast.error {
                    "Copy error details"
                } else {
                    "Copy message"
                })
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    let previous = s.take_toast_focus_return();
                    s.copy_text(None, &copy_text, Some("Error details copied".into()), tx);
                    restore_toast_focus(s, tx, previous);
                })
                .build(k)
                .key("toast-copy-details"),
        );
    }
    actions = actions.child(
        IconButton::new(&icons::CLOSE)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Regular)
            .press_on_return(true)
            .help("Dismiss notification")
            .on_press(|s: &mut State, tx: &mut rune::Tx| {
                let previous = s.take_toast_focus_return();
                s.dismiss_toast();
                restore_toast_focus(s, tx, previous);
            })
            .build(k)
            .key("toast-close"),
    );

    col()
        .key("toast")
        .role(if toast.error { "alert" } else { "status" })
        .label(message.clone())
        .live_region(if toast.error {
            rune::LiveRegion::Assertive
        } else {
            rune::LiveRegion::Polite
        })
        .pin(Some(24.0), None, None, Some(24.0))
        .w(width)
        .max_w(460.0)
        .padding(12.0)
        .gap(10.0)
        .radius(k.radius.md)
        .fill(k.c.bg_base)
        .border(1.0, fg.alpha(0.25))
        .box_shadow(rune::Shadow {
            y: 8.0,
            blur: 22.0,
            color: Color::BLACK.alpha(0.32),
            ..Default::default()
        })
        .on_hover_change(|s: &mut State, inside, _| s.set_toast_hover(inside))
        .on_focus_within_change(|s: &mut State, inside, _| s.set_toast_focus(inside))
        .child(
            selectable_text(
                k,
                text(message.clone())
                    .key("toast-message")
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .w_full()
                    .wrap(),
            )
            .w_full(),
        )
        .child(actions)
}
