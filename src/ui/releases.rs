//! Platform releases explorer: release list, lazy detail, service-grouped PR evidence and a
//! Jira-centric fix-version view.
//!
//! This screen is read-only. ReleaseTracker is queried over GET only; the Jira tab uses the
//! existing Jira client's GET reads and a configurable Platform component filter. Services own
//! their pull requests, while the Jira tab pairs each Platform fix-version issue with any release
//! PR that references it and keeps unpaired issues visible.

use std::collections::{BTreeMap, HashMap, HashSet};

use rune::{El, Tx, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Spinner};

use super::components::*;
use crate::icons;
use crate::model::{contains_ignore_ascii_case, relative_time};
use crate::release_tracker::{
    ReleaseComponent, ReleaseDetail, ReleaseEvidence, ReleaseJiraItem, ReleaseJiraPair,
    ReleaseJiraReference, ReleaseManifest, ReleasePullRequest, classify_release,
};
use crate::state::{
    ReleaseDetailTab, ReleasePrJiraFilter, ReleasePrStateFilter, ReleaseServiceFilter,
    SettingsCategory, State,
};

pub fn view(s: &State, k: &Kit, compact: bool) -> El {
    if s.selected_release.is_some() {
        detail(s, k, compact)
    } else {
        overview(s, k, compact)
    }
}

/// One service (which may own several image entries) with the release PR and Jira evidence that
/// belongs to it. This is the unit the release detail is organized around.
#[derive(Clone, Debug, Default)]
struct ServiceRow {
    name: String,
    repository: String,
    images: Vec<String>,
    requested: String,
    resolved: String,
    changed: bool,
    rc: bool,
    warning: Option<String>,
    pull_requests: Vec<ReleasePullRequest>,
    /// Jira keys referenced by the service/component itself rather than by a release PR.
    jira_refs: Vec<(String, String, String)>,
    /// Every Jira reference that belongs to this service, from components and visible PRs.
    jira: Vec<(String, String, String)>,
}

/// One Jira issue with the visible PRs that reference it. Used by both the Services and Jira
/// tabs so their rows share the same layout.
struct JiraIssueEvidence<'a> {
    key: String,
    summary: String,
    url: String,
    status: String,
    issue_type: String,
    fix_versions: Vec<String>,
    pull_requests: Vec<&'a ReleasePullRequest>,
}

impl<'a> JiraIssueEvidence<'a> {
    fn from_pair(pair: &'a ReleaseJiraPair) -> Self {
        let issue = &pair.issue;
        JiraIssueEvidence {
            key: issue.key.clone(),
            summary: issue.summary.clone(),
            url: issue.url.clone(),
            status: issue.status.clone(),
            issue_type: issue.issue_type.clone(),
            fix_versions: issue.fix_versions.clone(),
            pull_requests: pair.pull_requests.iter().collect(),
        }
    }
}

struct JiraRowKeys {
    row: String,
    key_link: String,
    pr_prefix: String,
    no_pr: String,
    pr_index_suffix: bool,
}

impl ServiceRow {
    fn has_pr(&self) -> bool {
        !self.pull_requests.is_empty()
    }

    fn has_jira(&self) -> bool {
        !self.jira.is_empty()
    }

    /// A service is only "No Jira" when it has visible PR evidence and none of it carries Jira.
    /// A service without a PR is represented by the No pull request state instead.
    fn no_jira(&self) -> bool {
        self.has_pr() && !self.has_jira()
    }

    fn matches_meta(&self, query: &str) -> bool {
        query.is_empty()
            || [self.name.as_str(), self.repository.as_str()]
                .iter()
                .any(|field| contains_ignore_ascii_case(field, query))
            || self
                .images
                .iter()
                .any(|image| contains_ignore_ascii_case(image, query))
            || self.jira.iter().any(|(key, status, _)| {
                contains_ignore_ascii_case(key, query) || contains_ignore_ascii_case(status, query)
            })
    }

    fn matches_query(&self, query: &str) -> bool {
        self.matches_meta(query)
            || self
                .pull_requests
                .iter()
                .any(|pr| pr_matches_text(pr, query))
    }

    fn matches_filter(&self, filter: ReleaseServiceFilter) -> bool {
        match filter {
            ReleaseServiceFilter::All => true,
            ReleaseServiceFilter::Changed => self.changed,
            ReleaseServiceFilter::NoJira => self.no_jira(),
            ReleaseServiceFilter::NoPr => !self.has_pr(),
            ReleaseServiceFilter::Warnings => self.warning.is_some(),
        }
    }
}

pub(crate) fn is_rc_warning(warning: &str) -> bool {
    let warning = warning.to_ascii_lowercase();
    warning.contains("rc selector")
        || warning.contains("candidate is not stable")
        || (warning.contains("release candidate") && warning.contains("not stable"))
}

fn service_name(component: &ReleaseComponent) -> String {
    component
        .service_display_name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| (!component.repository.trim().is_empty()).then(|| component.repository.clone()))
        .unwrap_or_else(|| component.image_name.clone())
}

fn build_service_rows(detail: &ReleaseDetail, evidence: &ReleaseEvidence) -> Vec<ServiceRow> {
    let mut groups: BTreeMap<String, ServiceRow> = BTreeMap::new();
    for component in &detail.components {
        let name = service_name(component);
        let key = name.trim().to_ascii_lowercase();
        let row = groups.entry(key).or_insert_with(|| ServiceRow {
            name,
            ..ServiceRow::default()
        });
        if !component.image_name.is_empty() && !row.images.contains(&component.image_name) {
            row.images.push(component.image_name.clone());
        }
        if row.repository.is_empty() && !component.repository.is_empty() {
            row.repository = component.repository.clone();
        }
        if row.requested.is_empty() || component.is_changed {
            row.requested = component.requested_version.clone();
            row.resolved = component
                .resolved_version
                .clone()
                .unwrap_or_else(|| "—".into());
        }
        row.changed |= component.is_changed;
        row.rc |= component.is_release_candidate;
        if row.warning.is_none()
            && let Some(warning) = component
                .warning
                .as_deref()
                .filter(|warning| !is_rc_warning(warning))
        {
            row.warning = Some(warning.to_string());
        }
        if let Some(key) = component.jira_key.as_deref().filter(|key| !key.is_empty()) {
            let url = component.jira_url.clone().unwrap_or_default();
            if !row.jira_refs.iter().any(|(existing, _, _)| existing == key) {
                row.jira_refs
                    .push((key.to_string(), String::new(), url.clone()));
            }
            if !row.jira.iter().any(|(existing, _, _)| existing == key) {
                row.jira.push((key.to_string(), String::new(), url));
            }
        }
    }

    for pr in &evidence.pull_requests {
        let name = if pr.service_display_name.trim().is_empty() {
            "Unmapped pull request".to_string()
        } else {
            pr.service_display_name.trim().to_string()
        };
        let key = name.to_ascii_lowercase();
        let row = groups.entry(key).or_insert_with(|| ServiceRow {
            name,
            ..ServiceRow::default()
        });
        row.pull_requests.push(pr.clone());
        for issue in pr.jira_issues.iter().flatten() {
            if issue.key.is_empty() {
                continue;
            }
            if let Some(existing) = row.jira.iter_mut().find(|(key, _, _)| key == &issue.key) {
                if existing.1.is_empty() {
                    existing.1 = issue.status.clone();
                }
                if existing.2.is_empty() {
                    existing.2 = issue.url.clone();
                }
            } else {
                row.jira
                    .push((issue.key.clone(), issue.status.clone(), issue.url.clone()));
            }
        }
        for key in pr.all_jira_keys() {
            if !row.jira.iter().any(|(existing, _, _)| existing == &key) {
                row.jira.push((key, String::new(), String::new()));
            }
        }
    }

    let mut rows: Vec<ServiceRow> = groups.into_values().collect();
    rows.sort_by(|a, b| {
        (!a.changed)
            .cmp(&(!b.changed))
            .then_with(|| (!a.has_pr()).cmp(&(!b.has_pr())))
            .then_with(|| (!a.no_jira()).cmp(&(!b.no_jira())))
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
    });
    rows
}

fn service_filter_count(rows: &[ServiceRow], filter: ReleaseServiceFilter) -> usize {
    rows.iter().filter(|row| row.matches_filter(filter)).count()
}

const RELEASE_COLUMN_GAP: f32 = 10.0;

/// One column layout shared by the release list header and every data row so each header cell
/// starts at the same x as the value below it.
#[derive(Clone, Copy)]
struct ReleaseColumns {
    release: f32,
    status: f32,
    warning: f32,
    jira: f32,
    changed: f32,
    committed: f32,
    chevron: f32,
}

impl ReleaseColumns {
    fn for_layout(compact: bool) -> Self {
        Self {
            release: if compact { 140.0 } else { 150.0 },
            status: if compact { 76.0 } else { 84.0 },
            warning: if compact { 160.0 } else { 200.0 },
            jira: if compact { 110.0 } else { 240.0 },
            changed: if compact { 54.0 } else { 64.0 },
            committed: if compact { 64.0 } else { 76.0 },
            chevron: 13.0,
        }
    }
}

fn overview(s: &State, k: &Kit, compact: bool) -> El {
    let query = s.page_search().text.trim();
    let releases: Vec<&ReleaseManifest> = s
        .releases
        .releases
        .iter()
        .filter(|release| {
            query.is_empty()
                || [
                    release.version.as_str(),
                    release.platform_helm_version.as_str(),
                    release.warning.as_deref().unwrap_or_default(),
                ]
                .iter()
                .any(|field| contains_ignore_ascii_case(field, query))
                || s.releases
                    .jira_references
                    .get(&release.version)
                    .is_some_and(|reference| {
                        contains_ignore_ascii_case(&reference.key, query)
                            || reference
                                .fix_versions
                                .iter()
                                .any(|version| contains_ignore_ascii_case(version, query))
                    })
        })
        .collect();
    let mut page = col().key("screen-releases").gap(18.0);
    let search_help = format!(
        "Filter releases by version, Helm version, warning, Jira release item or fix version. Press {} to focus this field. Press {} to open the command palette.",
        super::shortcut_label("mod+f"),
        super::shortcut_label("mod+k")
    );
    let mut heading = row()
        .key("release-list-toolbar")
        .w_full()
        .center_y()
        .gap(10.0)
        .flex_wrap()
        .child(super::page_search_field(
            s,
            k,
            if compact { 220.0 } else { 280.0 },
            "Filter releases…",
            search_help,
        ))
        .child(el().grow(1.0))
        .child(
            Button::new("Settings")
                .variant(ButtonVariant::GhostMuted)
                .icon(&icons::SETTINGS)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State| s.open_settings())
                .build(k),
        );
    heading = heading.child(if s.releases.loading && !releases.is_empty() {
        Spinner::new().size(13.0).color(k.c.icon_accent).build(k)
    } else {
        el()
    });
    page = page.child(heading);

    if let Some(error) = &s.releases.error {
        if releases.is_empty() {
            page = page.child(banner(
                k,
                Tone::Danger,
                "Cannot reach ReleaseTracker",
                error,
                Some(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut State| s.refresh_releases())
                        .build(k),
                ),
            ));
        } else {
            page = page.child(offline_banner(k, error, |s: &mut State| {
                s.refresh_releases()
            }));
        }
    }
    if let Some(error) = &s.releases.jira_refs_error {
        page = page.child(banner(
            k,
            Tone::Warning,
            "Could not load Jira release items",
            error,
            Some(
                Button::new("Retry")
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut State| s.load_release_jira_refs())
                    .build(k),
            ),
        ));
    }

    if releases.is_empty() {
        if s.releases.loading {
            page = page.child(loading_state(k, "Loading platform releases…"));
        } else if !query.is_empty() {
            page = page.child(empty_state(
                k,
                &icons::SEARCH,
                "No releases match this filter",
                "Clear the filter to see all platform releases.",
                Some(
                    Button::new("Clear filter")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut State| s.clear_page_search())
                        .build(k),
                ),
            ));
        } else if !s.release_tracker_configured() {
            page = page.child(empty_state(
                k,
                &icons::TAG,
                "Connect ReleaseTracker",
                "Set the ReleaseTracker URL in Settings to see platform releases and service evidence.",
                Some(
                    Button::new("Open settings")
                        .variant(ButtonVariant::Outline)
                        .icon(&icons::SETTINGS)
                        .on_press(|s: &mut State| s.open_settings())
                        .build(k),
                ),
            ));
        } else if s.releases.error.is_none() {
            page = page.child(empty_state(
                k,
                &icons::TAG,
                "No platform releases",
                "Versioned platform releases from ReleaseTracker will appear here.",
                Some(
                    Button::new("Refresh releases")
                        .variant(ButtonVariant::Outline)
                        .icon(&icons::REFRESH)
                        .on_press(|s: &mut State| s.refresh_releases())
                        .build(k),
                ),
            ));
        } else {
            page = page.child(empty_state(
                k,
                &icons::TAG,
                "No cached releases",
                "Set the ReleaseTracker URL in Settings, or retry when ReleaseTracker is reachable.",
                Some(
                    Button::new("Open settings")
                        .variant(ButtonVariant::Outline)
                        .icon(&icons::SETTINGS)
                        .on_press(|s: &mut State| s.open_settings())
                        .build(k),
                ),
            ));
        }
        return page;
    }

    let columns = ReleaseColumns::for_layout(compact);
    let mut list = focus_list(card(k), "Platform releases").key("release-list");
    list = list.child(
        row()
            .w_full()
            .h(40.0)
            .px(14.0)
            .center_y()
            .gap(RELEASE_COLUMN_GAP)
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
            .child(
                row()
                    .w(columns.release)
                    .min_w(0.0)
                    .key("release-col-release")
                    .child(section_label(k, "Release")),
            )
            .child(
                row()
                    .w(columns.status)
                    .min_w(0.0)
                    .key("release-col-status")
                    .child(text("Status").font(k.ty.small).color(k.c.text_faint)),
            )
            .child(
                row()
                    .w(columns.warning)
                    .min_w(0.0)
                    .key("release-col-warning")
                    .child(text("Warning").font(k.ty.small).color(k.c.text_faint)),
            )
            .child(el().grow(1.0))
            .child(
                row()
                    .w(columns.jira)
                    .min_w(0.0)
                    .key("release-col-jira")
                    .child(text("Jira item").font(k.ty.small).color(k.c.text_faint)),
            )
            .child(
                row()
                    .w(columns.changed)
                    .key("release-col-changed")
                    .child(text("Changed").font(k.ty.small).color(k.c.text_faint)),
            )
            .child(
                row()
                    .w(columns.committed)
                    .key("release-col-committed")
                    .child(text("Committed").font(k.ty.small).color(k.c.text_faint)),
            )
            .child(row().w(columns.chevron).key("release-col-chevron")),
    );
    for release in releases {
        let reference = s.releases.jira_references.get(&release.version);
        let stable = release.is_stable();
        let version = release.version.clone();
        let warning = release
            .warning
            .clone()
            .filter(|warning| !is_rc_warning(warning));
        let changed = release.changed_services();
        let mut line = row()
            .w_full()
            .h(58.0)
            .px(14.0)
            .gap(RELEASE_COLUMN_GAP)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
            .child(
                col()
                    .w(columns.release)
                    .min_w(0.0)
                    .gap(2.0)
                    .key(format!("release-version-{}", release.version))
                    .child(
                        text(format!("v{}", release.version))
                            .font(k.text(ts(14.0, 600.0, 18.0)))
                            .color(k.c.text_base)
                            .truncate(),
                    )
                    .child(
                        text(format!("Helm {}", release.platform_helm_version))
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .truncate()
                            .help(format!("Platform Helm {}", release.platform_helm_version)),
                    ),
            )
            .child(
                row()
                    .w(columns.status)
                    .min_w(0.0)
                    .key(format!("release-status-{}", release.version))
                    .child(
                        text(if stable { "Stable" } else { "Candidate" })
                            .font(k.ty.small_medium)
                            .color(if stable {
                                k.c.text_muted
                            } else {
                                k.c.warning.fg
                            }),
                    ),
            )
            .child(
                row()
                    .w(columns.warning)
                    .min_w(0.0)
                    .gap(5.0)
                    .center_y()
                    .key(format!("release-warning-slot-{}", release.version))
                    .child(if let Some(warning) = warning {
                        row()
                            .gap(5.0)
                            .min_w(0.0)
                            .center_y()
                            .child(
                                icon(&icons::WARNING, 13.0)
                                    .color(k.c.warning.fg)
                                    .help(warning.clone())
                                    .key(format!("release-warning-{}", release.version)),
                            )
                            .child(
                                text(warning.clone())
                                    .font(k.ty.small)
                                    .color(k.c.warning.fg)
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .truncate()
                                    .help(warning)
                                    .key(format!("release-warning-text-{}", release.version)),
                            )
                    } else {
                        text("—")
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .key(format!("release-warning-none-{}", release.version))
                    }),
            )
            .child(el().grow(1.0));
        line = line.child(
            jira_reference_cell(k, reference, columns.jira)
                .key(format!("release-jira-{}", release.version)),
        );
        line = line.child(
            text(format!("{changed} of {}", release.components.len()))
                .font(k.ty.small_medium)
                .color(if changed > 0 {
                    k.c.text_base
                } else {
                    k.c.text_faint
                })
                .w(columns.changed)
                .key(format!("release-changed-{}", release.version)),
        );
        line = line.child(
            text(
                release
                    .committed_at
                    .as_deref()
                    .map(relative_time)
                    .unwrap_or_else(|| "—".into()),
            )
            .font(k.ty.small)
            .color(k.c.text_faint)
            .w(columns.committed)
            .truncate()
            .key(format!("release-committed-{}", release.version)),
        );
        line = line.child(
            row()
                .w(columns.chevron)
                .center_y()
                .key(format!("release-chevron-{}", release.version))
                .child(icon(&icons::CHEVRON_RIGHT, 13.0).color(k.c.text_faint)),
        );
        list = list.child(
            k.interactive(line)
                .key(format!("release-{}", release.version))
                .help(format!(
                    "Open platform v{} with {} changed service {}",
                    release.version,
                    changed,
                    if changed == 1 { "entry" } else { "entries" }
                ))
                .on_press(move |s: &mut State| s.select_release(&version))
                .focusable(true)
                .focus_fill(k.c.hover)
                .no_focus_ring(),
        );
    }
    page = page.child(highlight_filter_matches(
        list,
        k,
        &[query],
        "filter-hit-releases",
    ));
    page
}

fn jira_reference_cell(k: &Kit, reference: Option<&ReleaseJiraReference>, width: f32) -> El {
    let Some(reference) = reference else {
        return text("—")
            .font(k.ty.small)
            .color(k.c.text_faint)
            .w(width)
            .help("Jira release item is loading or unavailable. Fix versions require ReleaseTracker Jira information.");
    };
    let mut cell = col().w(width).min_w(0.0).gap(2.0);
    let fix = if reference.fix_versions.is_empty() {
        "No fix version".to_string()
    } else {
        format!("Fix {}", reference.fix_versions.join(", "))
    };
    cell = cell.child(
        text(fix)
            .font(k.ty.small_medium)
            .color(if reference.fix_versions.is_empty() {
                k.c.text_faint
            } else {
                k.c.text_base
            })
            .truncate()
            .help(if reference.fix_versions.is_empty() {
                "ReleaseTracker has no Jira fix version for this release.".to_string()
            } else {
                format!("Jira fix version: {}", reference.fix_versions.join(", "))
            }),
    );
    if !reference.key.is_empty() {
        cell = cell.child(
            text(reference.key.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate()
                .help(format!("Jira release item {}", reference.key)),
        );
    }
    cell
}

fn detail_tabs(s: &State, k: &Kit) -> El {
    let mut tabs = page_tab_strip(k)
        .key("release-detail-tabs")
        .role("tablist")
        .label("Release sections");
    for tab in ReleaseDetailTab::ALL {
        tabs = tabs.child(
            page_tab(
                k,
                tab.label(),
                None,
                s.release_detail_tab == tab,
                format!("tab-{}", tab.label()),
                move |s: &mut State| s.set_release_detail_tab(tab),
            )
            .help(match tab {
                ReleaseDetailTab::Services => {
                    "Show release services, pull requests and Jira evidence"
                }
                ReleaseDetailTab::Jira => {
                    "Show Jira items with their fix versions and paired pull requests"
                }
            }),
        );
    }
    tabs
}

fn detail(s: &State, k: &Kit, compact: bool) -> El {
    let version = s.selected_release.clone().unwrap_or_default();
    let manifest = s
        .releases
        .releases
        .iter()
        .find(|release| release.version == version);
    let reference = s.releases.jira_references.get(&version);
    let view = s.release_detail.as_ref();
    let detail = view.and_then(|view| view.detail.as_ref());

    let mut page = col().key("screen-release-detail").gap(14.0);

    let stable = detail
        .map(ReleaseDetail::is_stable)
        .or_else(|| manifest.map(ReleaseManifest::is_stable));
    let helm = detail
        .map(|detail| detail.platform_helm_version.clone())
        .or_else(|| manifest.map(|release| release.platform_helm_version.clone()))
        .unwrap_or_default();
    let fix_versions = detail
        .map(ReleaseDetail::fix_versions)
        .filter(|versions| !versions.is_empty())
        .or_else(|| reference.map(|reference| reference.fix_versions.clone()))
        .unwrap_or_default();
    let jira_key = detail
        .and_then(|detail| detail.jira.as_ref().map(|jira| jira.key.clone()))
        .or_else(|| detail.and_then(|detail| detail.jira_key.clone()))
        .or_else(|| reference.map(|reference| reference.key.clone()))
        .unwrap_or_default();
    let jira_url = detail
        .and_then(|detail| detail.jira.as_ref().map(|jira| jira.url.clone()))
        .or_else(|| detail.and_then(|detail| detail.jira_url.clone()))
        .or_else(|| reference.map(|reference| reference.url.clone()))
        .unwrap_or_default();

    let changed_services = detail
        .map(ReleaseDetail::changed_services)
        .or_else(|| manifest.map(ReleaseManifest::changed_services))
        .unwrap_or_default();
    let manifest_path = detail
        .and_then(|detail| detail.git_path.clone())
        .or_else(|| manifest.map(|release| release.path.clone()))
        .unwrap_or_default();
    let created_at = detail.and_then(|detail| detail.created_at.as_deref());
    let manifest_url = detail
        .and_then(|detail| detail.git_url.clone())
        .or_else(|| manifest.map(|release| release.manifest_url.clone()))
        .unwrap_or_default();
    let commit_url = detail
        .and_then(|detail| detail.git_commit_url.clone())
        .or_else(|| {
            detail
                .and_then(|detail| detail.git_url.clone())
                .filter(|_| {
                    detail
                        .and_then(|detail| detail.git_commit.as_ref())
                        .is_some()
                })
        })
        .unwrap_or_default();

    let mut header = card(k).key("release-header").padding(12.0).gap(6.0);
    let mut title_row = row().w_full().gap(7.0).center_y().child(
        text(format!("Platform v{version}"))
            .font(k.text(ts(18.0, 600.0, 24.0)))
            .color(k.c.text_base)
            .grow(1.0)
            .min_w(0.0)
            .truncate()
            .help(format!("Platform v{version}")),
    );
    if let Some(stable) = stable {
        title_row = title_row.child(
            text(if stable { "Stable" } else { "Candidate" })
                .font(k.ty.small_medium)
                .color(if stable {
                    k.c.text_muted
                } else {
                    k.c.warning.fg
                }),
        );
    }
    if !helm.is_empty() {
        title_row = title_row.child(
            text(format!("Helm {helm}"))
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    header = header.child(title_row);

    let mut meta = row().w_full().gap(12.0).center_y().flex_wrap().child(
        text(format!(
            "{changed_services} changed service {}",
            if changed_services == 1 {
                "entry"
            } else {
                "entries"
            }
        ))
        .font(k.ty.small_medium)
        .color(k.c.text_muted),
    );
    if let Some(created) = created_at {
        meta = meta.child(
            text(format!("committed {}", relative_time(created)))
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    if !fix_versions.is_empty() || !jira_key.is_empty() {
        for fix in &fix_versions {
            meta = meta.child(
                text(format!("Fix {fix}"))
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            );
        }
        if !jira_key.is_empty() {
            meta = meta.child(
                jira_badge(
                    k,
                    &s.jira.base_url.text,
                    &jira_key,
                    &jira_url,
                    detail.and_then(|detail| detail.jira.as_ref().map(|jira| jira.status.as_str())),
                )
                .key("release-header-jira"),
            );
        }
    } else if let Some(reference) = reference
        && !reference.key.is_empty()
    {
        meta = meta.child(
            jira_badge(
                k,
                &s.jira.base_url.text,
                &reference.key,
                &reference.url,
                None,
            )
            .key("release-header-jira"),
        );
    }
    header = header.child(meta);

    let mut links = row().w_full().gap(6.0).center_y();
    if !manifest_path.is_empty() && manifest_url.is_empty() {
        links = links.child(
            text(manifest_path.clone())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help(manifest_path.clone()),
        );
    }
    if !manifest_url.is_empty() {
        let url = manifest_url.clone();
        let help = if manifest_path.is_empty() {
            "Open the release manifest in Azure DevOps in the default browser".to_string()
        } else {
            format!("Open {manifest_path} in Azure DevOps in the default browser")
        };
        links = links.child(
            IconButton::new(&icons::EXTERNAL)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Open manifest")
                .help(help)
                .on_press(move |_: &mut State, tx: &mut Tx| {
                    open_external(tx, &url);
                })
                .build(k)
                .key("release-manifest"),
        );
    }
    if !commit_url.is_empty() && commit_url != manifest_url {
        let url = commit_url.clone();
        links = links.child(
            IconButton::new(&icons::EXTERNAL)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Open commit")
                .help("Open the release commit in Azure DevOps in the default browser")
                .on_press(move |_: &mut State, tx: &mut Tx| {
                    open_external(tx, &url);
                })
                .build(k)
                .key("release-commit"),
        );
    }
    if !manifest_path.is_empty() || !manifest_url.is_empty() || !commit_url.is_empty() {
        header = header.child(links);
    }

    if let Some(reason) = detail
        .and_then(|detail| detail.attention_reason.as_deref())
        .filter(|reason| !is_rc_warning(reason))
    {
        header = header.child(compact_warning(k, "Release warning", reason));
    }
    if let Some(warning) = manifest
        .and_then(|release| release.warning.as_deref())
        .filter(|warning| !is_rc_warning(warning))
    {
        header = header.child(compact_warning(k, "Manifest warning", warning));
    }
    page = page.child(header);

    // Keep the section tabs stable while the selected release loads or retries, so the page
    // structure and keyboard focus target do not jump as detail arrives.
    page = page.child(detail_tabs(s, k));
    match view {
        Some(view) if view.detail.is_some() => {
            let detail = view.detail.as_ref().expect("checked above");
            let components = s.release_platform_components();
            let evidence = classify_release(detail, &view.gap.issues, &components);
            let maintenance_prs = evidence
                .pull_requests
                .iter()
                .filter(|pr| pr.is_maintenance)
                .count();
            let evidence = if s.release_show_maintenance_prs {
                evidence
            } else {
                evidence.without_maintenance()
            };
            if let Some(error) = &view.error {
                page = page.child(offline_banner(k, error, |s: &mut State| {
                    s.reload_release_detail()
                }));
            }
            if view.loading {
                page = page.child(loading_state(k, "Refreshing release details…"));
            }
            let rows = build_service_rows(detail, &evidence);
            page = page.child(match s.release_detail_tab {
                ReleaseDetailTab::Services => service_matrix(
                    s,
                    k,
                    &rows,
                    &evidence,
                    &fix_versions,
                    maintenance_prs,
                    compact,
                ),
                ReleaseDetailTab::Jira => {
                    jira_view(s, k, &evidence, &fix_versions, maintenance_prs, compact)
                }
            });
        }
        Some(view) if view.loading => {
            page = page.child(loading_state(k, "Loading pull requests and Jira items…"));
        }
        Some(view) => {
            if let Some(error) = &view.error {
                page = page.child(banner(
                    k,
                    Tone::Danger,
                    "Cannot load this release",
                    error,
                    Some(
                        Button::new("Retry")
                            .variant(ButtonVariant::Outline)
                            .on_press(|s: &mut State| s.reload_release_detail())
                            .build(k),
                    ),
                ));
            } else {
                page = page.child(loading_state(k, "Loading release detail…"));
            }
        }
        None => {
            page = page.child(loading_state(k, "Loading release detail…"));
        }
    }

    page
}

fn pr_matches_text(pr: &ReleasePullRequest, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let id_query = query.strip_prefix('#').unwrap_or(query);
    [
        pr.title.as_str(),
        pr.service_display_name.as_str(),
        pr.source_branch.as_str(),
        pr.target_branch.as_str(),
        pr.created_by.as_deref().unwrap_or_default(),
        pr.state.as_deref().unwrap_or_default(),
        pr.state_label(),
    ]
    .iter()
    .any(|field| contains_ignore_ascii_case(field, query))
        || contains_ignore_ascii_case(&pr.id.to_string(), id_query)
        || pr
            .all_jira_keys()
            .iter()
            .any(|key| contains_ignore_ascii_case(key, query))
        || pr.jira_issues.iter().flatten().any(|issue| {
            contains_ignore_ascii_case(&issue.key, query)
                || contains_ignore_ascii_case(&issue.status, query)
                || contains_ignore_ascii_case(issue.assignee.as_deref().unwrap_or_default(), query)
        })
}

fn pr_state_filters_active(s: &State) -> bool {
    s.release_pr_state_filter != ReleasePrStateFilter::All
        || s.release_pr_jira_filter != ReleasePrJiraFilter::All
}

fn pr_filter_active(s: &State) -> bool {
    !s.page_search().text.trim().is_empty() || pr_state_filters_active(s)
}

fn service_filters_active(s: &State) -> bool {
    s.release_service_filter != ReleaseServiceFilter::All
        || pr_filter_active(s)
        || s.release_show_maintenance_prs
}

fn jira_filters_active(s: &State) -> bool {
    !s.page_search().text.trim().is_empty()
        || s.release_jira_fix_filter.is_some()
        || s.release_jira_status_filter.is_some()
        || s.release_show_maintenance_prs
}

fn pr_matches_filters(s: &State, pr: &ReleasePullRequest, query: &str, meta_match: bool) -> bool {
    s.release_pr_state_filter.matches(pr.is_merged())
        && s.release_pr_jira_filter.matches(pr.has_jira())
        && (query.is_empty() || meta_match || pr_matches_text(pr, query))
}

fn visible_pull_requests<'a>(
    s: &State,
    service: &'a ServiceRow,
    query: &str,
) -> Vec<&'a ReleasePullRequest> {
    let meta_match = service.matches_meta(query);
    service
        .pull_requests
        .iter()
        .filter(|pr| pr_matches_filters(s, pr, query, meta_match))
        .collect()
}

fn service_row_matches(s: &State, service: &ServiceRow, query: &str) -> bool {
    if !service.matches_filter(s.release_service_filter) {
        return false;
    }
    if !pr_filter_active(s) {
        return service.matches_query(query);
    }
    if service.matches_meta(query) {
        return !pr_state_filters_active(s) || !service.pull_requests.is_empty();
    }
    service
        .pull_requests
        .iter()
        .any(|pr| pr_matches_filters(s, pr, query, false))
}

fn filter_group(k: &Kit, label: &str, children: impl IntoIterator<Item = El>) -> El {
    let mut group = row()
        .gap(4.0)
        .center_y()
        .child(text(label).font(k.ty.small).color(k.c.text_faint));
    for child in children {
        group = group.child(child);
    }
    group
}

#[allow(clippy::too_many_arguments)]
fn filter_toolbar(
    k: &Kit,
    key: &str,
    search: El,
    active_chips: Vec<El>,
    rows: Vec<Vec<El>>,
    expanded: bool,
    active_count: usize,
    toggle_key: &str,
    clear: Option<El>,
    on_toggle: impl Fn(&mut State) + 'static,
) -> El {
    let has_clear = clear.is_some();
    let mut toolbar = col()
        .w_full()
        .padding(8.0)
        .gap(8.0)
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .key(key);
    let mut head = row().w_full().gap(6.0).flex_wrap().center_y().child(search);
    if !expanded {
        if active_chips.is_empty() {
            if !has_clear {
                head = head.child(
                    text("No filters")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .key(format!("{key}-empty")),
                );
            }
        } else {
            for chip in active_chips {
                head = head.child(chip);
            }
        }
    }
    let toggle_label = if expanded {
        "Hide filters".to_string()
    } else if active_count > 0 {
        format!("Filters {active_count}")
    } else {
        "Filters".to_string()
    };
    let toggle_icon = if expanded {
        &icons::CHEVRON_DOWN
    } else {
        &icons::CHEVRON_RIGHT
    };
    head = head.child(
        Button::new(toggle_label)
            .variant(ButtonVariant::GhostMuted)
            .icon(toggle_icon)
            .control_size(ControlSize::Small)
            .on_press(on_toggle)
            .build(k)
            .key(toggle_key),
    );
    if let Some(clear) = clear {
        head = head.child(clear);
    }
    toolbar = toolbar.child(head);
    if expanded {
        for groups in rows {
            let mut line = row().w_full().gap(12.0).flex_wrap().center_y();
            for group in groups {
                line = line.child(group);
            }
            toolbar = toolbar.child(line);
        }
    }
    toolbar
}

fn maintenance_toggle_chip(k: &Kit, count: usize, shown: bool) -> El {
    chip(
        k,
        if shown {
            format!("Hide {count}")
        } else {
            format!("Show {count}")
        },
        shown,
        |s: &mut State| s.release_show_maintenance_prs = !s.release_show_maintenance_prs,
    )
    .key("release-pr-maintenance-toggle")
    .help(if shown {
        "Maintenance pull requests are shown. Click to hide them."
    } else {
        "Maintenance pull requests are hidden. Click to show them."
    })
}

fn card_header(k: &Kit, title: El, subtitle: Option<El>) -> El {
    let mut header = col()
        .w_full()
        .padding(12.0)
        .gap(3.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .child(title);
    if let Some(subtitle) = subtitle {
        header = header.child(subtitle);
    }
    header
}

fn card_section(k: &Kit, label: &str, children: Vec<El>) -> El {
    let mut section = col().w_full().gap(6.0).child(section_label(k, label));
    for child in children {
        section = section.child(child);
    }
    section
}

fn compact_warning(k: &Kit, label: &str, message: &str) -> El {
    row()
        .w_full()
        .gap(6.0)
        .child(icon(&icons::WARNING, 12.0).color(k.c.warning.fg))
        .child(
            text(format!("{label}: {message}"))
                .font(k.ty.small)
                .color(k.c.warning.fg)
                .grow(1.0)
                .min_w(0.0)
                .wrap_anywhere(),
        )
}

fn no_pr_state(k: &Kit, node_key: String) -> El {
    row()
        .gap(4.0)
        .center_y()
        .child(icon(&icons::WARNING, 11.0).color(k.c.warning.fg))
        .child(
            text("No pull request")
                .font(k.ty.small_medium)
                .color(k.c.warning.fg),
        )
        .key(node_key)
        .help("No release pull request references this issue.")
}

fn pr_identity_row(k: &Kit, pr: &ReleasePullRequest, compact: bool) -> El {
    let mut identity = row().gap(8.0).center_y().min_w(0.0);
    identity = if compact {
        identity.w_full()
    } else {
        identity.grow(1.0)
    };
    identity
        .child(
            text(format!("#{}", pr.id))
                .font(k.ty.small_medium)
                .color(k.c.text_accent),
        )
        .child(
            text(pr.title.clone())
                .font(if compact { k.ty.ui } else { k.ty.ui_medium })
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help(pr.title.clone()),
        )
}

/// Shared PR evidence row. At minimum width the title/state stack vertically so the title can
/// truncate inside its column without pushing the state out of the card.
fn paired_pr_row(
    k: &Kit,
    pr: &ReleasePullRequest,
    compact: bool,
    context: Option<String>,
    node_key: String,
) -> El {
    let identity = pr_identity_row(k, pr, compact);
    let state = pr_state_tag(k, pr);
    let mut state_line = row().gap(4.0).center_y().child(state);
    if !pr.url.is_empty() {
        state_line = state_line.child(icon(&icons::PULL_REQUEST, 12.0).color(k.c.text_faint));
    }
    let core = if compact {
        col().w_full().gap(2.0).child(identity).child(state_line)
    } else {
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(identity)
            .child(state_line)
    };
    let body = if let Some(context) = context.filter(|context| !context.is_empty()) {
        col().w_full().gap(2.0).child(core).child(
            text(context)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        )
    } else {
        core
    };
    let help = if pr.url.is_empty() {
        pr.title.clone()
    } else {
        "Open this pull request in DevBridge".to_string()
    };
    let body = body.key(node_key).help(help);
    if pr.url.is_empty() {
        body
    } else {
        let url = pr.url.clone();
        k.interactive(body)
            .on_press(move |s: &mut State| s.open_pull_request_link(&url))
    }
}

fn service_matrix(
    s: &State,
    k: &Kit,
    rows: &[ServiceRow],
    evidence: &ReleaseEvidence,
    fix_versions: &[String],
    maintenance_prs: usize,
    compact: bool,
) -> El {
    let query = s.page_search().text.trim();
    let visible: Vec<(&ServiceRow, Vec<&ReleasePullRequest>)> = rows
        .iter()
        .filter(|service| service_row_matches(s, service, query))
        .map(|service| (service, visible_pull_requests(s, service, query)))
        .collect();
    let pr_total: usize = visible.iter().map(|(_, prs)| prs.len()).sum();
    let jira_by_key: HashMap<String, &ReleaseJiraItem> = evidence
        .jira_items
        .iter()
        .map(|pair| (pair.issue.key.to_ascii_lowercase(), &pair.issue))
        .collect();

    let mut panel = col().key("release-service-matrix").w_full().gap(10.0);
    let heading = row()
        .w_full()
        .center_y()
        .child(card_title(k, "Services").grow(1.0))
        .child(
            text(format!(
                "Showing {} of {} services, {} pull request{}",
                visible.len(),
                rows.len(),
                pr_total,
                if pr_total == 1 { "" } else { "s" }
            ))
            .font(k.ty.small)
            .color(k.c.text_faint),
        );
    panel = panel.child(heading);

    let mut active_chips = Vec::new();
    let mut active_count = 0;
    if s.release_service_filter != ReleaseServiceFilter::All {
        active_count += 1;
        active_chips.push(
            text(format!("Service: {}", s.release_service_filter.label()))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .key(format!(
                    "release-active-service-{}",
                    slug(s.release_service_filter.label())
                )),
        );
    }
    if s.release_pr_state_filter != ReleasePrStateFilter::All {
        active_count += 1;
        active_chips.push(
            text(format!(
                "Pull request: {}",
                s.release_pr_state_filter.label()
            ))
            .font(k.ty.small)
            .color(k.c.text_muted)
            .key(format!(
                "release-active-pr-state-{}",
                slug(s.release_pr_state_filter.label())
            )),
        );
    }
    if s.release_pr_jira_filter != ReleasePrJiraFilter::All {
        active_count += 1;
        active_chips.push(
            text(format!("Jira: {}", s.release_pr_jira_filter.label()))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .key(format!(
                    "release-active-pr-jira-{}",
                    slug(s.release_pr_jira_filter.label())
                )),
        );
    }
    if s.release_show_maintenance_prs {
        active_count += 1;
        active_chips.push(
            text("Maintenance pull requests included")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .key("release-active-maintenance"),
        );
    }

    let mut service_chips = Vec::new();
    for filter in ReleaseServiceFilter::ALL {
        let count = service_filter_count(rows, filter);
        service_chips.push(
            chip(
                k,
                format!("{} {count}", filter.label()),
                s.release_service_filter == filter,
                move |s: &mut State| s.release_service_filter = filter,
            )
            .key(format!(
                "release-service-filter-{}",
                service_filter_slug(filter)
            )),
        );
    }

    let mut pr_state_chips = Vec::new();
    for filter in ReleasePrStateFilter::ALL {
        let count = evidence
            .pull_requests
            .iter()
            .filter(|pr| filter.matches(pr.is_merged()))
            .count();
        pr_state_chips.push(
            chip(
                k,
                format!("{} {count}", filter.label()),
                s.release_pr_state_filter == filter,
                move |s: &mut State| s.release_pr_state_filter = filter,
            )
            .key(format!("release-pr-state-{}", slug(filter.label()))),
        );
    }

    let mut pr_jira_chips = Vec::new();
    for filter in ReleasePrJiraFilter::ALL {
        let count = evidence
            .pull_requests
            .iter()
            .filter(|pr| filter.matches(pr.has_jira()))
            .count();
        pr_jira_chips.push(
            chip(
                k,
                format!("{} {count}", filter.label()),
                s.release_pr_jira_filter == filter,
                move |s: &mut State| s.release_pr_jira_filter = filter,
            )
            .key(format!("release-pr-jira-{}", slug(filter.label()))),
        );
    }

    let service_filter_group =
        filter_group(k, "Service", service_chips).key("release-service-filter-group-service");
    let pr_group =
        filter_group(k, "Pull request", pr_state_chips).key("release-service-filter-group-pr");
    let jira_group =
        filter_group(k, "Jira", pr_jira_chips).key("release-service-filter-group-jira");
    let maintenance_group = (maintenance_prs > 0).then(|| {
        filter_group(
            k,
            "Maintenance",
            [maintenance_toggle_chip(
                k,
                maintenance_prs,
                s.release_show_maintenance_prs,
            )],
        )
        .key("release-service-filter-group-maintenance")
    });

    let mut rows = Vec::new();
    if compact {
        rows.push(vec![service_filter_group]);
        rows.push(vec![pr_group]);
        rows.push(vec![jira_group]);
        if let Some(group) = maintenance_group {
            rows.push(vec![group]);
        }
    } else {
        rows.push(vec![service_filter_group, pr_group]);
        let mut second = vec![jira_group];
        if let Some(group) = maintenance_group {
            second.push(group);
        }
        rows.push(second);
    }

    let clear = service_filters_active(s).then(|| {
        text_action(k, "Clear filters", k.c.text_accent, |s: &mut State| {
            s.release_service_filter = ReleaseServiceFilter::All;
            s.release_pr_state_filter = ReleasePrStateFilter::All;
            s.release_pr_jira_filter = ReleasePrJiraFilter::All;
            s.release_show_maintenance_prs = false;
            s.clear_page_search();
        })
        .key("release-service-clear-filter")
    });
    let search_help = format!(
        "Filter services, pull requests and Jira issues in this release. Press {} to focus this field. Press {} to open the command palette.",
        super::shortcut_label("mod+f"),
        super::shortcut_label("mod+k")
    );
    panel = panel.child(filter_toolbar(
        k,
        "release-service-filters",
        super::page_search_field(
            s,
            k,
            if compact { 210.0 } else { 260.0 },
            "Filter release evidence…",
            search_help,
        ),
        active_chips,
        rows,
        s.release_service_filters_expanded,
        active_count,
        "release-service-filters-toggle",
        clear,
        |s: &mut State| {
            s.release_service_filters_expanded = !s.release_service_filters_expanded;
        },
    ));

    if visible.is_empty() {
        return panel.child(
            padded_card(k).key("release-service-no-match").child(
                row()
                    .w_full()
                    .gap(9.0)
                    .center_y()
                    .child(icon(&icons::SEARCH, 16.0).color(k.c.text_faint))
                    .child(
                        text("No services or pull requests match these filters.")
                            .font(k.ty.ui)
                            .color(k.c.text_muted)
                            .grow(1.0),
                    ),
            ),
        );
    }

    let mut groups = col().w_full().gap(8.0).key("release-service-groups");
    let release_version = s.selected_release.as_deref().unwrap_or_default();
    let mut pr_index = 0;
    for (index, (service, prs)) in visible.iter().enumerate() {
        groups = groups.child(service_group(
            s,
            k,
            release_version,
            fix_versions,
            service,
            prs,
            &jira_by_key,
            index,
            pr_index,
            compact,
        ));
        pr_index += prs.len();
    }
    highlight_filter_matches(
        panel.child(groups),
        k,
        &[query],
        "filter-hit-release-services",
    )
}

#[allow(clippy::too_many_arguments)]
fn service_group(
    s: &State,
    k: &Kit,
    release_version: &str,
    fix_versions: &[String],
    service: &ServiceRow,
    pull_requests: &[&ReleasePullRequest],
    jira_by_key: &HashMap<String, &ReleaseJiraItem>,
    index: usize,
    pr_offset: usize,
    compact: bool,
) -> El {
    let mut group = card(k).key(format!("release-service-{index}"));
    let jira_base = &s.jira.base_url.text;
    let jira_issues = service_jira_issues(service, pull_requests, jira_by_key);
    let default_collapsed = pull_requests.is_empty() && jira_issues.is_empty();
    let collapsed = s.release_service_collapsed(release_version, &service.name, default_collapsed);
    let toggle_version = release_version.to_string();
    let toggle_service = service.name.clone();
    let chevron = if collapsed {
        &icons::CHEVRON_RIGHT
    } else {
        &icons::CHEVRON_DOWN
    };
    let fix_label = if fix_versions.is_empty() {
        "No fix version".to_string()
    } else {
        format!("Fix {}", fix_versions.join(", "))
    };
    let version = format!("{} → {}", service.requested, service.resolved);
    let subtitle = format!("{fix_label}, {version}");

    let mut title = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(icon(chevron, 12.0).color(k.c.icon_faint))
        .child(
            text(service.name.clone())
                .font(k.text(ts(14.0, 600.0, 20.0)))
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help(format!(
                    "{} has {} image{}",
                    service.name,
                    service.images.len().max(1),
                    if service.images.len().max(1) == 1 {
                        ""
                    } else {
                        "s"
                    }
                )),
        );
    if service.rc {
        title =
            title.child(badge(k, "RC", Tone::Warning).key(format!("release-service-rc-{index}")));
    }
    if let Some(warning) = &service.warning {
        title = title.child(
            icon(&icons::WARNING, 12.0)
                .color(k.c.warning.fg)
                .help(warning.clone())
                .key(format!("release-service-warning-{index}")),
        );
    }
    let header = card_header(
        k,
        title,
        Some(
            text(subtitle.clone())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate()
                .help(subtitle),
        ),
    );
    group = group.child(
        k.interactive(header)
            .on_press(move |s: &mut State| {
                s.toggle_release_service(&toggle_version, &toggle_service, default_collapsed);
            })
            .key(format!("release-service-toggle-{index}"))
            .help(if collapsed {
                "Expand this service's pull requests"
            } else {
                "Collapse this service's pull requests"
            }),
    );
    if collapsed {
        return group;
    }

    let mut jira_children = Vec::new();
    if jira_issues.is_empty() {
        jira_children.push(
            text("No Jira issues for this service.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key(format!("release-service-jira-empty-{index}")),
        );
    } else {
        for issue in &jira_issues {
            jira_children.push(jira_issue_pr_row(
                k,
                jira_base,
                issue,
                compact,
                false,
                JiraRowKeys {
                    row: format!("release-service-jira-{index}-{}", issue.key),
                    key_link: format!("release-service-jira-key-{index}-{}", issue.key),
                    pr_prefix: format!("release-service-jira-pr-{index}-{}", issue.key),
                    no_pr: format!("release-service-jira-no-pr-{index}-{}", issue.key),
                    pr_index_suffix: false,
                },
            ));
        }
    }
    let jira_section = card_section(k, "Jira issues", jira_children)
        .key(format!("release-service-jira-section-{index}"));

    let without_jira: Vec<&ReleasePullRequest> = pull_requests
        .iter()
        .copied()
        .filter(|pr| !pr.has_jira())
        .collect();
    let mut body = col()
        .w_full()
        .padding(12.0)
        .gap(14.0)
        .key(format!("release-service-body-{index}"))
        .child(jira_section);
    if !without_jira.is_empty() {
        let mut pr_children = Vec::new();
        for (local_index, pr) in without_jira.iter().enumerate() {
            let pr_index = pr_offset + local_index;
            pr_children.push(service_pr_without_jira_row(
                k,
                pr,
                index,
                local_index,
                pr_index,
            ));
        }
        let pr_section = card_section(k, "Pull requests without Jira issues", pr_children)
            .key(format!("release-service-no-jira-section-{index}"));
        body = body.child(pr_section);
    }

    group.child(body)
}

fn service_jira_issues<'a>(
    service: &ServiceRow,
    visible_prs: &[&'a ReleasePullRequest],
    jira_by_key: &HashMap<String, &ReleaseJiraItem>,
) -> Vec<JiraIssueEvidence<'a>> {
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    for (key, _, _) in &service.jira_refs {
        let key = key.trim();
        if !key.is_empty() && seen.insert(key.to_ascii_lowercase()) {
            keys.push(key.to_string());
        }
    }
    for pr in visible_prs {
        for key in pr.all_jira_keys() {
            let key = key.trim();
            if !key.is_empty() && seen.insert(key.to_ascii_lowercase()) {
                keys.push(key.to_string());
            }
        }
    }

    keys.into_iter()
        .map(|key| {
            let lower = key.to_ascii_lowercase();
            let issue = jira_by_key.get(&lower).copied();
            let service_ref = service
                .jira
                .iter()
                .find(|(existing, _, _)| existing.eq_ignore_ascii_case(&key));
            let pr_issue = visible_prs
                .iter()
                .flat_map(|pr| pr.jira_issues.iter().flatten())
                .find(|issue| issue.key.eq_ignore_ascii_case(&key));
            let summary = issue.map(|issue| issue.summary.clone()).unwrap_or_default();
            let status = issue
                .map(|issue| issue.status.clone())
                .filter(|status| !status.is_empty())
                .or_else(|| {
                    service_ref
                        .map(|(_, status, _)| status.clone())
                        .filter(|status| !status.is_empty())
                })
                .or_else(|| {
                    pr_issue
                        .map(|issue| issue.status.clone())
                        .filter(|status| !status.is_empty())
                })
                .unwrap_or_default();
            let issue_type = issue
                .map(|issue| issue.issue_type.clone())
                .unwrap_or_default();
            let fix_versions = issue
                .map(|issue| issue.fix_versions.clone())
                .unwrap_or_default();
            let url = issue
                .map(|issue| issue.url.clone())
                .filter(|url| !url.is_empty())
                .or_else(|| {
                    service_ref
                        .map(|(_, _, url)| url.clone())
                        .filter(|url| !url.is_empty())
                })
                .or_else(|| {
                    pr_issue
                        .map(|issue| issue.url.clone())
                        .filter(|url| !url.is_empty())
                })
                .unwrap_or_default();
            let mut seen_prs = HashSet::new();
            let pull_requests = visible_prs
                .iter()
                .copied()
                .filter(|pr| {
                    pr.all_jira_keys()
                        .iter()
                        .any(|pr_key| pr_key.eq_ignore_ascii_case(&key))
                })
                .filter(|pr| seen_prs.insert(pr.dedupe_key()))
                .collect();
            JiraIssueEvidence {
                key,
                summary,
                url,
                status,
                issue_type,
                fix_versions,
                pull_requests,
            }
        })
        .collect()
}

fn jira_issue_pr_row(
    k: &Kit,
    jira_base: &str,
    issue: &JiraIssueEvidence<'_>,
    compact: bool,
    show_context: bool,
    keys: JiraRowKeys,
) -> El {
    let mut identity = row().w_full().gap(8.0).center_y().child(jira_key_link(
        k,
        jira_base,
        &issue.key,
        &issue.url,
        keys.key_link,
    ));
    if !issue.summary.is_empty() {
        identity = identity.child(
            text(issue.summary.clone())
                .font(k.ty.ui)
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help(issue.summary.clone()),
        );
    }
    let mut left = col().gap(2.0).grow(1.0).min_w(0.0).child(identity);
    if show_context {
        let mut context = row().w_full().gap(10.0).center_y().flex_wrap();
        let mut has_context = false;
        if !issue.status.is_empty() {
            context = context.child(
                text(issue.status.clone())
                    .font(k.ty.small_medium)
                    .color(k.c.info.fg),
            );
            has_context = true;
        }
        for version in issue.fix_versions.iter().take(if compact { 1 } else { 3 }) {
            context = context.child(
                text(format!("Fix {version}"))
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            );
            has_context = true;
        }
        if !issue.issue_type.is_empty() {
            context = context.child(
                text(issue.issue_type.clone())
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            );
            has_context = true;
        }
        if has_context {
            left = left.child(context);
        }
    }

    let mut statuses = col()
        .items_end()
        .gap(3.0)
        .w(if compact { 224.0 } else { 420.0 });
    if issue.pull_requests.is_empty() {
        statuses = statuses.child(no_pr_state(k, keys.no_pr));
    } else {
        for (index, pr) in issue.pull_requests.iter().enumerate() {
            let tag_key = if keys.pr_index_suffix {
                format!("{}-{}-{index}", keys.pr_prefix, pr.id)
            } else {
                format!("{}-{}", keys.pr_prefix, pr.id)
            };
            statuses = statuses.child(paired_pr_row(k, pr, compact, None, tag_key));
        }
    }

    row()
        .w_full()
        .gap(10.0)
        .center_y()
        .py(2.0)
        .key(keys.row)
        .child(left)
        .child(statuses)
}

fn service_pr_without_jira_row(
    k: &Kit,
    pr: &ReleasePullRequest,
    service_index: usize,
    local_index: usize,
    pr_index: usize,
) -> El {
    let mut line = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(format!("#{}", pr.id))
                .font(k.ty.small_medium)
                .color(k.c.text_accent),
        )
        .child(
            text(pr.title.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help(pr.title.clone()),
        )
        .child(pr_state_tag(k, pr));
    if !pr.url.is_empty() {
        line = line.child(icon(&icons::PULL_REQUEST, 12.0).color(k.c.text_faint));
    }

    let key = if local_index == 0 {
        format!("release-service-no-jira-pr-{service_index}")
    } else {
        format!("release-service-no-jira-{service_index}-pr-{local_index}")
    };
    let interactive = k.interactive(line).key(key).help(if pr.url.is_empty() {
        pr.title.clone()
    } else {
        "Open this pull request in DevBridge".to_string()
    });
    let body = if pr.url.is_empty() {
        interactive
    } else {
        let url = pr.url.clone();
        interactive.on_press(move |s: &mut State| s.open_pull_request_link(&url))
    };
    col()
        .w_full()
        .key(format!("release-pr-{}-{pr_index}", pr.id))
        .child(body)
}

fn pr_state_tag(k: &Kit, pr: &ReleasePullRequest) -> El {
    let merged = pr.is_merged();
    let tone = if merged { Tone::Success } else { Tone::Info };
    let mut tag = row().h(20.0).gap(4.0).center_y();
    tag = tag.child(if merged {
        icon(&icons::CHECK, 11.0).color(tone_fg(k, tone))
    } else {
        dot(k, tone, 5.0)
    });
    tag.child(
        text(pr_card_state_label(pr))
            .font(k.ty.small_medium)
            .color(tone_fg(k, tone)),
    )
}

/// Keep the release PR's native state for open rows (`Active`), while completed PRs read
/// consistently as `Merged`. ReleaseTracker normally omits the state for merged evidence.
fn pr_card_state_label(pr: &ReleasePullRequest) -> String {
    if pr.is_merged() {
        return "Merged".to_string();
    }
    pr.state
        .as_deref()
        .map(str::trim)
        .filter(|state| !state.is_empty())
        .unwrap_or(pr.state_label())
        .to_string()
}

fn jira_key_link(k: &Kit, jira_base: &str, key: &str, url: &str, node_key: String) -> El {
    if let Some(url) = release_jira_url(jira_base, key, url) {
        text_action_tx(
            k,
            key,
            k.c.text_accent,
            move |_: &mut State, tx: &mut Tx| {
                open_external(tx, &url);
            },
        )
        .help(format!("Open {key} in Jira"))
        .key(node_key)
    } else {
        text(key)
            .font(k.ty.small_medium)
            .color(k.c.text_muted)
            .key(node_key)
    }
}

fn jira_view(
    s: &State,
    k: &Kit,
    evidence: &ReleaseEvidence,
    fix_versions: &[String],
    maintenance_prs: usize,
    compact: bool,
) -> El {
    let mut panel = col().key("release-jira-view").w_full().gap(10.0);
    panel = panel.child(
        row()
            .w_full()
            .center_y()
            .gap(8.0)
            .child(card_title(k, "Jira items").grow(1.0))
            .child(
                text(format!(
                    "{} item{} for fix version{} {}",
                    evidence.jira_items.len(),
                    if evidence.jira_items.len() == 1 {
                        ""
                    } else {
                        "s"
                    },
                    if fix_versions.len() == 1 { "" } else { "s" },
                    fix_versions.join(", ")
                ))
                .font(k.ty.small)
                .color(k.c.text_faint),
            ),
    );
    panel = panel.child(platform_component_note(s, k));

    let gap = s.release_detail.as_ref().map(|view| &view.gap);
    if fix_versions.is_empty() {
        return panel.child(info_card(
            k,
            "release-jira-no-fix-version",
            &icons::INFO,
            Tone::Info,
            "This release has no Jira fix version to look up.",
            None,
        ));
    }
    if !s.jira.enabled
        || s.jira.base_url.text.trim().is_empty()
        || s.jira.email.text.trim().is_empty()
    {
        return panel.child(info_card(
            k,
            "release-jira-not-configured",
            &icons::SETTINGS,
            Tone::Muted,
            "Connect Jira in Settings to see fix-version items and their pull requests.",
            Some(
                Button::new("Settings")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| s.open_settings_category(SettingsCategory::Releases))
                    .build(k)
                    .key("release-jira-not-configured-settings"),
            ),
        ));
    }
    if let Some(error) = gap.and_then(|gap| gap.error.as_deref()) {
        return panel.child(banner(
            k,
            Tone::Warning,
            "Could not load Jira items",
            error,
            Some(
                Button::new("Retry")
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut State| s.refresh_release_jira_gap())
                    .build(k),
            ),
        ));
    }
    if gap.is_some_and(|gap| gap.loading) {
        return panel.child(loading_state(
            k,
            if s.jira_token.is_none() {
                "Connecting to Jira…"
            } else {
                "Loading Jira items…"
            },
        ));
    }
    if s.jira_token.is_none() {
        return panel.child(info_card(
            k,
            "release-jira-no-token",
            &icons::WARNING,
            Tone::Warning,
            "Jira is not signed in. Add an API token in Settings to see Jira items.",
            Some(
                Button::new("Settings")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| s.open_settings_category(SettingsCategory::Releases))
                    .build(k)
                    .key("release-jira-no-token-settings"),
            ),
        ));
    }
    if evidence.jira_items.is_empty() {
        return panel.child(info_card(
            k,
            "release-jira-empty",
            &icons::CHECK,
            Tone::Success,
            if gap.is_some_and(|gap| gap.checked) {
                "No Jira items use this release's fix version."
            } else {
                "Jira items have not been loaded yet."
            },
            None,
        ));
    }

    let query = s.page_search().text.trim();
    let visible: Vec<&ReleaseJiraPair> = evidence
        .jira_items
        .iter()
        .filter(|pair| jira_item_matches(s, pair, query))
        .collect();
    panel = panel.child(jira_filter_controls(
        s,
        k,
        evidence,
        maintenance_prs,
        compact,
    ));
    if visible.is_empty() {
        return panel.child(
            padded_card(k).key("release-jira-no-match").child(
                row()
                    .w_full()
                    .gap(9.0)
                    .center_y()
                    .child(icon(&icons::SEARCH, 16.0).color(k.c.text_faint))
                    .child(
                        text("No Jira items match these filters.")
                            .font(k.ty.ui)
                            .color(k.c.text_muted)
                            .grow(1.0),
                    ),
            ),
        );
    }

    let mut list = card(k).key("release-jira-list");
    let jira_base = &s.jira.base_url.text;
    for pair in visible {
        let issue = JiraIssueEvidence::from_pair(pair);
        let row = jira_issue_pr_row(
            k,
            jira_base,
            &issue,
            compact,
            true,
            JiraRowKeys {
                row: format!("release-jira-{}", issue.key),
                key_link: format!("release-jira-link-{}", issue.key),
                pr_prefix: format!("release-jira-pr-{}", issue.key),
                no_pr: format!("release-jira-unpaired-{}", issue.key),
                pr_index_suffix: true,
            },
        );
        list = list.child(
            col()
                .w_full()
                .padding(12.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
                .child(row),
        );
    }
    highlight_filter_matches(panel.child(list), k, &[query], "filter-hit-release-jira")
}

fn platform_component_note(s: &State, k: &Kit) -> El {
    let components = s.release_platform_components();
    let mut chips = row().gap(10.0).flex_wrap().center_y().child(
        text("Platform components")
            .font(k.ty.small)
            .color(k.c.text_faint),
    );
    if components.is_empty() {
        chips = chips.child(
            text("Filter off, showing all components")
                .font(k.ty.small_medium)
                .color(k.c.warning.fg),
        );
    } else {
        for component in &components {
            chips = chips.child(
                text(component.clone())
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted),
            );
        }
    }
    chips = chips.child(el().grow(1.0)).child(
        text_action(k, "Edit components", k.c.text_accent, |s: &mut State| {
            s.open_settings_category(SettingsCategory::Releases)
        })
        .key("release-jira-platform-settings"),
    );
    chips.key("release-jira-platform-components")
}

fn info_card(
    k: &Kit,
    key: &str,
    icon_def: &'static rune::Icon,
    tone: Tone,
    message: &str,
    action: Option<El>,
) -> El {
    let mut body = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(icon(icon_def, 16.0).color(tone_fg(k, tone)))
        .child(
            text(message)
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .grow(1.0)
                .wrap_anywhere(),
        );
    if let Some(action) = action {
        body = body.child(action);
    }
    padded_card(k).key(key).child(body)
}

fn jira_fix_versions(pairs: &[ReleaseJiraPair], fallback: &[String]) -> Vec<String> {
    let mut versions: BTreeMap<String, String> = BTreeMap::new();
    for pair in pairs {
        for version in &pair.issue.fix_versions {
            let version = version.trim();
            if !version.is_empty() {
                versions
                    .entry(version.to_ascii_lowercase())
                    .or_insert_with(|| version.to_string());
            }
        }
    }
    if versions.is_empty() {
        for version in fallback {
            let version = version.trim();
            if !version.is_empty() {
                versions
                    .entry(version.to_ascii_lowercase())
                    .or_insert_with(|| version.to_string());
            }
        }
    }
    versions.into_values().collect()
}

fn jira_statuses(pairs: &[ReleaseJiraPair]) -> Vec<String> {
    let mut statuses: BTreeMap<String, String> = BTreeMap::new();
    for pair in pairs {
        let status = pair.issue.status.trim();
        if !status.is_empty() {
            statuses
                .entry(status.to_ascii_lowercase())
                .or_insert_with(|| status.to_string());
        }
    }
    statuses.into_values().collect()
}

fn jira_item_matches(s: &State, pair: &ReleaseJiraPair, query: &str) -> bool {
    if let Some(fix) = &s.release_jira_fix_filter
        && !pair
            .issue
            .fix_versions
            .iter()
            .any(|version| version.trim().eq_ignore_ascii_case(fix.trim()))
    {
        return false;
    }
    if let Some(status) = &s.release_jira_status_filter
        && !pair.issue.status.trim().eq_ignore_ascii_case(status.trim())
    {
        return false;
    }
    if query.is_empty() {
        return true;
    }
    let issue = &pair.issue;
    [
        issue.key.as_str(),
        issue.summary.as_str(),
        issue.status.as_str(),
        issue.assignee.as_deref().unwrap_or_default(),
        issue.issue_type.as_str(),
    ]
    .iter()
    .any(|field| contains_ignore_ascii_case(field, query))
        || issue
            .components
            .iter()
            .any(|component| contains_ignore_ascii_case(component, query))
        || pair
            .pull_requests
            .iter()
            .any(|pr| pr_matches_text(pr, query))
}

fn jira_filter_controls(
    s: &State,
    k: &Kit,
    evidence: &ReleaseEvidence,
    maintenance_prs: usize,
    compact: bool,
) -> El {
    let fix_versions = jira_fix_versions(&evidence.jira_items, &[]);
    let statuses = jira_statuses(&evidence.jira_items);

    let mut fix_chips = vec![
        chip(
            k,
            format!("All {}", evidence.jira_items.len()),
            s.release_jira_fix_filter.is_none(),
            |s: &mut State| s.release_jira_fix_filter = None,
        )
        .key("release-jira-fix-all"),
    ];
    for version in &fix_versions {
        let selected = s
            .release_jira_fix_filter
            .as_deref()
            .is_some_and(|selected| selected.eq_ignore_ascii_case(version));
        let value = version.clone();
        let count = evidence
            .jira_items
            .iter()
            .filter(|pair| {
                pair.issue
                    .fix_versions
                    .iter()
                    .any(|issue_version| issue_version.trim().eq_ignore_ascii_case(version))
            })
            .count();
        fix_chips.push(
            chip(
                k,
                format!("{version} {count}"),
                selected,
                move |s: &mut State| s.release_jira_fix_filter = Some(value.clone()),
            )
            .key(format!("release-jira-fix-{}", slug(version))),
        );
    }

    let mut status_chips = vec![
        chip(
            k,
            format!("All {}", evidence.jira_items.len()),
            s.release_jira_status_filter.is_none(),
            |s: &mut State| s.release_jira_status_filter = None,
        )
        .key("release-jira-status-all"),
    ];
    for status in &statuses {
        let selected = s
            .release_jira_status_filter
            .as_deref()
            .is_some_and(|selected| selected.eq_ignore_ascii_case(status));
        let value = status.clone();
        let count = evidence
            .jira_items
            .iter()
            .filter(|pair| pair.issue.status.trim().eq_ignore_ascii_case(status))
            .count();
        status_chips.push(
            chip(
                k,
                format!("{status} {count}"),
                selected,
                move |s: &mut State| s.release_jira_status_filter = Some(value.clone()),
            )
            .key(format!("release-jira-status-{}", slug(status))),
        );
    }

    let mut active_chips = Vec::new();
    let mut active_count = 0;
    if let Some(fix) = &s.release_jira_fix_filter {
        active_count += 1;
        active_chips.push(
            text(format!("Fix version: {fix}"))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .key(format!("release-active-jira-fix-{}", slug(fix))),
        );
    }
    if let Some(status) = &s.release_jira_status_filter {
        active_count += 1;
        active_chips.push(
            text(format!("Status: {status}"))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .key(format!("release-active-jira-status-{}", slug(status))),
        );
    }
    if s.release_show_maintenance_prs {
        active_count += 1;
        active_chips.push(
            text("Maintenance pull requests included")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .key("release-active-maintenance"),
        );
    }

    let fix_group = filter_group(k, "Fix version", fix_chips).key("release-jira-filter-group-fix");
    let status_group =
        filter_group(k, "Status", status_chips).key("release-jira-filter-group-status");
    let maintenance_group = (maintenance_prs > 0).then(|| {
        filter_group(
            k,
            "Maintenance",
            [maintenance_toggle_chip(
                k,
                maintenance_prs,
                s.release_show_maintenance_prs,
            )],
        )
        .key("release-jira-filter-group-maintenance")
    });

    let mut rows = Vec::new();
    if compact {
        rows.push(vec![fix_group]);
        rows.push(vec![status_group]);
        if let Some(group) = maintenance_group {
            rows.push(vec![group]);
        }
    } else {
        rows.push(vec![fix_group, status_group]);
        if let Some(group) = maintenance_group {
            rows.push(vec![group]);
        }
    }

    let clear = jira_filters_active(s).then(|| {
        text_action(k, "Clear filters", k.c.text_accent, |s: &mut State| {
            s.release_jira_fix_filter = None;
            s.release_jira_status_filter = None;
            s.release_show_maintenance_prs = false;
            s.clear_page_search();
        })
        .key("release-jira-clear-filters")
    });
    let search_help = format!(
        "Filter Jira items and paired pull requests in this release. Press {} to focus this field. Press {} to open the command palette.",
        super::shortcut_label("mod+f"),
        super::shortcut_label("mod+k")
    );
    filter_toolbar(
        k,
        "release-jira-filters",
        super::page_search_field(
            s,
            k,
            if compact { 210.0 } else { 260.0 },
            "Filter Jira items…",
            search_help,
        ),
        active_chips,
        rows,
        s.release_jira_filters_expanded,
        active_count,
        "release-jira-filters-toggle",
        clear,
        |s: &mut State| {
            s.release_jira_filters_expanded = !s.release_jira_filters_expanded;
        },
    )
}

fn service_filter_slug(filter: ReleaseServiceFilter) -> &'static str {
    match filter {
        ReleaseServiceFilter::All => "all",
        ReleaseServiceFilter::Changed => "changed",
        ReleaseServiceFilter::NoJira => "no-jira",
        ReleaseServiceFilter::NoPr => "no-pr",
        ReleaseServiceFilter::Warnings => "warnings",
    }
}

fn slug(value: &str) -> String {
    value
        .to_ascii_lowercase()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

/// Prefer the ReleaseTracker/Jira payload URL; otherwise derive `{base}/browse/{KEY}` from the
/// configured Jira base. A missing URL and base stays non-clickable instead of inventing one.
fn release_jira_url(jira_base: &str, key: &str, payload_url: &str) -> Option<String> {
    let payload_url = payload_url.trim();
    if !payload_url.is_empty() {
        return Some(payload_url.to_string());
    }
    let key = key.trim();
    let base = jira_base.trim().trim_end_matches('/');
    if key.is_empty() || base.is_empty() {
        return None;
    }
    Some(format!("{base}/browse/{key}"))
}

fn jira_badge(k: &Kit, jira_base: &str, key: &str, url: &str, status: Option<&str>) -> El {
    let target = release_jira_url(jira_base, key, url);
    let mut chip = row().h(22.0).gap(5.0).center_y().child(
        text(key.to_string())
            .font(k.ty.small_medium)
            .color(if target.is_some() {
                k.c.text_accent
            } else {
                k.c.text_muted
            }),
    );
    if let Some(status) = status.filter(|status| !status.is_empty()) {
        chip = chip.child(
            text(status.to_string())
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    if let Some(url) = target {
        k.interactive(chip)
            .help(format!("Open {key} in Jira"))
            .on_press(move |_: &mut State, tx: &mut Tx| {
                open_external(tx, &url);
            })
    } else {
        chip
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_jira_service_filter_requires_a_visible_pull_request() {
        let mut with_pr = ServiceRow::default();
        with_pr.pull_requests.push(ReleasePullRequest::default());
        assert!(with_pr.matches_filter(ReleaseServiceFilter::NoJira));
        assert!(!with_pr.matches_filter(ReleaseServiceFilter::NoPr));

        let no_pr = ServiceRow::default();
        assert!(!no_pr.matches_filter(ReleaseServiceFilter::NoJira));
        assert!(no_pr.matches_filter(ReleaseServiceFilter::NoPr));

        with_pr
            .jira
            .push(("PROJ-1".into(), String::new(), String::new()));
        assert!(
            !with_pr.matches_filter(ReleaseServiceFilter::NoJira),
            "a service with Jira evidence is not a No Jira service"
        );
    }

    #[test]
    fn service_card_pr_state_keeps_the_native_open_state() {
        let mut pr = ReleasePullRequest::default();
        assert_eq!(pr_card_state_label(&pr), "Merged");
        pr.state = Some("Active".into());
        assert_eq!(pr_card_state_label(&pr), "Active");
        pr.state = Some("Completed".into());
        assert_eq!(pr_card_state_label(&pr), "Merged");
    }

    #[test]
    fn release_jira_url_prefers_the_payload_and_falls_back_to_the_base() {
        assert_eq!(
            release_jira_url(
                "https://jira.example.test/",
                "PROJ-1",
                "https://payload.example.test/browse/PROJ-1"
            )
            .as_deref(),
            Some("https://payload.example.test/browse/PROJ-1")
        );
        assert_eq!(
            release_jira_url("https://jira.example.test/jira/", "PROJ-2", " ").as_deref(),
            Some("https://jira.example.test/jira/browse/PROJ-2")
        );
        assert_eq!(release_jira_url("", "PROJ-3", ""), None);
        assert_eq!(release_jira_url("https://jira.example.test", "", ""), None);
    }
}
