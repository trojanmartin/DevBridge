//! Action-first overview: what needs attention, the current user's pull requests and favourites.

use rune::{El, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, Kit, Spinner};

use super::components::*;
use super::open_favorite;
use super::releases::is_rc_warning;
use crate::icons;
use crate::model::{Favorite, PullRequest, contains_ignore_ascii_case, relative_time};
use crate::release_tracker::ReleaseManifest;
use crate::state::{DASHBOARD_PR_LIMIT, DashboardChecks, PrAttention, PrView, Screen, State};

/// The Dashboard stays scannable even when a section has a long tail; the section footer opens
/// the full screen when more rows exist.
const RELEASE_LIMIT: usize = 4;

pub fn view(s: &State, k: &Kit, compact: bool) -> El {
    let projects = s.selected_projects();

    if projects.is_empty() {
        return col().key("screen-dashboard").gap(18.0).child(
            padded_card(k).child(empty_state(
                k,
                &icons::GLOBE,
                "Connect your first organization",
                "Choose an Azure DevOps organization and the projects you want to see here.",
                Some(
                    Button::new("Connect organization")
                        .variant(ButtonVariant::Submit)
                        .icon(&icons::PLUS)
                        .on_press(|s: &mut State| s.open_org_form())
                        .build(k),
                ),
            )),
        );
    }

    let query = s.search.text.trim();
    let mut page = col().key("screen-dashboard").gap(18.0);

    let search_help = format!(
        "Filter dashboard pull requests, releases and pinned items. Press {} to focus this field. Press {} to open the command palette.",
        super::shortcut_label("mod+f"),
        super::shortcut_label("mod+k")
    );
    page = page.child(row().key("dashboard-search-toolbar").w_full().child(
        super::page_search_field(
            s,
            k,
            if compact { 220.0 } else { 280.0 },
            "Filter dashboard…",
            search_help,
        ),
    ));

    if let Some(error) = &s.sync.error {
        page = page.child(offline_banner(k, error, |s: &mut State| s.refresh_all()));
    }

    let needs_attention = needs_attention_section(s, k, query);
    let your_work = your_work_section(s, k, query);
    let favourites = favourites_section(s, k, query);

    highlight_filter_matches(
        page.child(
            focus_list(
                col().w_full().gap(24.0).key("dashboard-focus"),
                "Needs attention, your work and pinned items",
            )
            .child(needs_attention)
            .child(your_work)
            .child(favourites),
        ),
        k,
        &[query],
        "filter-hit-dashboard",
    )
}

fn section_heading(k: &Kit, label: &str, key: &str) -> El {
    row().w_full().px(8.0).key(key).child(card_title(k, label))
}

fn needs_attention_section(s: &State, k: &Kit, query: &str) -> El {
    let attention = s.dashboard_attention_prs();
    let filtered_attention: Vec<(&PullRequest, PrAttention)> = attention
        .iter()
        .copied()
        .filter(|(pr, reason)| {
            matches_query(
                query,
                &[
                    &pr.title,
                    &pr.repo,
                    &pr.project,
                    &pr.author,
                    &pr.source,
                    pr_state_label(pr),
                    reason.label(),
                    reason.help(),
                ],
            )
        })
        .collect();
    let active = s.dashboard_active_releases();
    let filtered_releases: Vec<&ReleaseManifest> = active
        .iter()
        .copied()
        .filter(|release| {
            let warning = release.warning.as_deref().unwrap_or("");
            matches_query(
                query,
                &[&release.version, &release.platform_helm_version, warning],
            )
        })
        .collect();
    let any_attention_match = !filtered_attention.is_empty();
    let first_sync_loading = s.dashboard_first_sync_loading();

    let mut section = col()
        .w_full()
        .gap(8.0)
        .key("dashboard-needs-attention")
        .child(section_heading(
            k,
            "Needs attention",
            "dashboard-needs-attention-heading",
        ));
    if first_sync_loading && filtered_attention.is_empty() {
        section = section.child(section_loading_row(
            k,
            "Loading pull requests that need attention…",
            "dashboard-attention-loading",
            28.0,
            8.0,
            44.0,
            Some(84.0),
        ));
    }
    for (pr, reason) in filtered_attention.iter().take(DASHBOARD_PR_LIMIT) {
        section = section.child(attention_pull_request_row(k, pr, *reason));
    }

    // ReleaseTracker is optional. An unconfigured install keeps the Dashboard focused on Azure
    // DevOps pull requests and pinned items instead of showing an empty or unreachable releases
    // section.
    if !s.release_tracker_configured() {
        if !first_sync_loading && filtered_attention.is_empty() {
            section = section.child(if query.is_empty() {
                section_empty(
                    k,
                    &icons::CHECK,
                    "Nothing needs attention",
                    "Pull requests with failing checks or conflicts will appear here.",
                    "dashboard-attention-empty",
                )
            } else {
                section_empty(
                    k,
                    &icons::SEARCH,
                    "No attention items match this filter",
                    "Clear the page filter to see pull requests that need attention.",
                    "dashboard-attention-no-match",
                )
            });
        }
        return section;
    }

    let mut releases = col().w_full().gap(2.0).key("dashboard-active-releases");
    if s.dashboard_releases_loading() {
        releases = releases.child(section_loading_row(
            k,
            "Loading active releases…",
            "dashboard-releases-loading",
            28.0,
            8.0,
            44.0,
            Some(13.0),
        ));
    } else if s.releases.releases.is_empty()
        && let Some(error) = &s.releases.error
    {
        releases = releases.child(
            col()
                .w_full()
                .padding(8.0)
                .gap(6.0)
                .key("dashboard-releases-error")
                .child(
                    text("ReleaseTracker is unreachable")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base),
                )
                .child(
                    text(error.clone())
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .wrap_anywhere(),
                )
                .child(
                    text_action(k, "Retry", k.c.text_accent, |s: &mut State| {
                        s.refresh_releases()
                    })
                    .key("dashboard-releases-retry"),
                ),
        );
    } else if active.is_empty() {
        if !any_attention_match {
            let body = if s.releases.releases.is_empty() {
                "Active releases will appear here once the release list loads."
            } else {
                "No release candidate is newer than the latest stable release."
            };
            releases = releases.child(
                col()
                    .w_full()
                    .padding(8.0)
                    .gap(6.0)
                    .key("dashboard-releases-empty")
                    .child(text(body).font(k.ty.ui).color(k.c.text_muted))
                    .child(
                        text_action(k, "Review releases", k.c.text_accent, |s: &mut State| {
                            s.set_screen(Screen::Releases);
                        })
                        .key("dashboard-releases-open"),
                    ),
            );
        }
    } else if filtered_releases.is_empty() && !any_attention_match {
        releases = releases.child(section_empty(
            k,
            &icons::TAG,
            "No attention items match this filter",
            "Clear the page filter to see active releases and pull requests that need attention.",
            "dashboard-releases-no-match",
        ));
    } else {
        for release in filtered_releases.iter().take(RELEASE_LIMIT) {
            releases = releases.child(release_row(k, release));
        }
        if filtered_releases.len() > RELEASE_LIMIT {
            releases = releases.child(
                text_action(
                    k,
                    &format!("View all {} active releases", filtered_releases.len()),
                    k.c.text_accent,
                    |s: &mut State| s.set_screen(Screen::Releases),
                )
                .key("dashboard-releases-view-all"),
            );
        }
    }
    section.child(releases)
}

fn attention_pull_request_row(k: &Kit, pr: &PullRequest, reason: PrAttention) -> El {
    let tone = match reason {
        PrAttention::Conflicts => Tone::Warning,
        PrAttention::BuildFailed
        | PrAttention::ChecksFailed
        | PrAttention::BlockedByPolicy
        | PrAttention::MergeBlocked => Tone::Danger,
    };
    let fg = tone_fg(k, tone);
    let meta = row()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .center_y()
        .child(
            text(format!("#{}", pr.id))
                .font(k.ty.small_medium)
                .color(k.c.text_accent)
                .key(format!("dashboard-attention-pr-number-{}", pr.id)),
        )
        .child(
            text(pr.project.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        )
        .child(
            text(pr.repo.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        );
    let reason_badge = badge(k, reason.label(), tone)
        .key(format!("dashboard-attention-pr-reason-{}", pr.key()))
        .help(reason.help());

    let body = row()
        .w_full()
        .padding(8.0)
        .gap(10.0)
        .center_y()
        .radius(k.radius.md)
        .child(icon_tile(28.0, &icons::WARNING, 14.0, fg, fg.alpha(0.12)))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(pr.title.clone())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .truncate(),
                )
                .child(meta),
        )
        .child(reason_badge)
        .child(icon(&icons::CHEVRON_RIGHT, 13.0).color(k.c.text_faint));

    let target = pr.clone();
    k.interactive(
        body.key(format!("dashboard-attention-pr-{}", pr.key()))
            .help(format!(
                "Open #{} {} in Pull requests. {}",
                pr.id,
                pr.title,
                reason.help()
            )),
    )
    .on_press(move |s: &mut State| s.open_pr(&target))
    .focusable(true)
    .focus_fill(k.c.hover)
    .no_focus_ring()
}

fn release_row(k: &Kit, release: &ReleaseManifest) -> El {
    let version = release.version.clone();
    let helm = if release.platform_helm_version.is_empty() {
        "—".to_string()
    } else {
        release.platform_helm_version.clone()
    };
    let changed = release.changed_services();
    let rc = release.rc_components();
    let meta_help = format!(
        "Helm {helm}. {} changed service{}.",
        changed,
        if changed == 1 { "" } else { "s" }
    );
    let meta = row()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(
            text(format!("Helm {helm}"))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        )
        .child(
            text(format!(
                "{} changed service{}",
                changed,
                if changed == 1 { "" } else { "s" }
            ))
            .font(k.ty.small)
            .color(k.c.text_muted)
            .truncate(),
        )
        .help(meta_help);
    let warning = release
        .warning
        .clone()
        .filter(|warning| !is_rc_warning(warning));
    let warning_el = match warning {
        Some(warning) => icon(&icons::WARNING, 12.0)
            .color(k.c.warning.fg)
            .help(warning)
            .key(format!("dashboard-release-warning-{}", release.version)),
        None => el(),
    };

    let mut title = row()
        .gap(10.0)
        .center_y()
        .child(
            text(format!("v{}", release.version))
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .truncate(),
        )
        .child(text("Candidate").font(k.ty.small).color(k.c.text_muted));
    if rc > 0 {
        title = title.child(
            text(format!("{rc} RC"))
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    title = title.child(warning_el);

    k.interactive(
        row()
            .w_full()
            .padding(8.0)
            .gap(10.0)
            .center_y()
            .radius(k.radius.md)
            .child(icon_tile(
                28.0,
                &icons::TAG,
                14.0,
                k.c.icon_muted,
                k.c.layer_02,
            ))
            .child(col().grow(1.0).min_w(0.0).gap(1.0).child(title).child(meta))
            .child(icon(&icons::CHEVRON_RIGHT, 13.0).color(k.c.text_faint)),
    )
    .key(format!("dashboard-release-{}", release.version))
    .help(format!("Open platform v{}", release.version))
    .on_press(move |s: &mut State| {
        s.set_screen(Screen::Releases);
        s.select_release(&version);
    })
    .focusable(true)
    .focus_fill(k.c.hover)
    .no_focus_ring()
}

fn your_work_section(s: &State, k: &Kit, query: &str) -> El {
    let mine = s.dashboard_my_pull_requests();
    let filtered: Vec<&PullRequest> = mine
        .iter()
        .copied()
        .filter(|pr| {
            matches_query(
                query,
                &[
                    &pr.title,
                    &pr.repo,
                    &pr.project,
                    &pr.author,
                    &pr.source,
                    pr_state_label(pr),
                ],
            )
        })
        .collect();
    let section = col()
        .w_full()
        .gap(8.0)
        .key("dashboard-your-work")
        .child(section_heading(
            k,
            "Your work",
            "dashboard-your-work-heading",
        ));
    let mut body = col().w_full().gap(2.0).key("dashboard-my-prs");

    if s.dashboard_first_sync_loading() {
        return section.child(body.child(section_loading_row(
            k,
            "Loading pull requests…",
            "dashboard-my-prs-loading",
            28.0,
            8.0,
            44.0,
            Some(76.0),
        )));
    }

    if s.env.user.is_none() {
        return section.child(body.child(section_empty(
            k,
            &icons::PULL_REQUEST,
            "Your Azure DevOps identity is unavailable",
            "Sign in with the Azure CLI to see the pull requests you authored.",
            "dashboard-my-prs-no-user",
        )));
    }

    if mine.is_empty() {
        return section.child(body.child(section_empty(
            k,
            &icons::CHECK,
            "No open pull requests of yours",
            "Pull requests you open in a synced repository will appear here.",
            "dashboard-my-prs-empty",
        )));
    }

    if filtered.is_empty() {
        return section.child(body.child(section_empty(
            k,
            &icons::SEARCH,
            "No pull requests match this filter",
            "Clear the page filter to see your open pull requests.",
            "dashboard-my-prs-no-match",
        )));
    }

    for pr in filtered.iter().take(DASHBOARD_PR_LIMIT) {
        body = body.child(my_pull_request_row(s, k, pr));
    }
    if filtered.len() > DASHBOARD_PR_LIMIT {
        body = body.child(
            text_action(
                k,
                &format!("View all {} pull requests", filtered.len()),
                k.c.text_accent,
                |s: &mut State| {
                    s.set_screen(Screen::PullRequests);
                    s.pr_view = PrView::Open;
                    if let Some(unique) = s.signed_in_unique_name().map(str::to_string) {
                        s.set_pr_author_selection(vec![unique]);
                    }
                },
            )
            .key("dashboard-my-prs-view-all"),
        );
    }
    section.child(body)
}

fn favourites_section(s: &State, k: &Kit, query: &str) -> El {
    let favourites = s.dashboard_favourites();
    let filtered: Vec<&Favorite> = favourites
        .iter()
        .copied()
        .filter(|favorite| {
            let org = s
                .selected_project(&favorite.org_url, &favorite.project)
                .map_or("", |project| project.org_name.as_str());
            matches_query(query, &[&favorite.name, &favorite.project, org])
        })
        .collect();
    let section = col()
        .w_full()
        .gap(8.0)
        .key("dashboard-favourites")
        .child(section_heading(k, "Pinned", "dashboard-favourites-heading"));
    let mut body = col().w_full().gap(2.0);

    if s.dashboard_first_sync_loading() {
        return section.child(body.child(section_loading_row(
            k,
            "Loading pinned items…",
            "dashboard-favourites-loading",
            24.0,
            6.0,
            44.0,
            Some(13.0),
        )));
    }

    if favourites.is_empty() {
        return section.child(body.child(section_empty(
            k,
            &icons::STAR,
            "No pinned items yet",
            "Pin a repository or pipeline to see it here.",
            "dashboard-favourites-empty",
        )));
    }

    if filtered.is_empty() {
        return section.child(body.child(section_empty(
            k,
            &icons::STAR,
            "No pinned items match this filter",
            "Clear the page filter to see every pinned item.",
            "dashboard-favourites-no-match",
        )));
    }

    for favorite in filtered {
        body = body.child(favourite_row(s, k, favorite));
    }
    section.child(body)
}

fn favourite_row(s: &State, k: &Kit, favorite: &Favorite) -> El {
    let org = s
        .selected_project(&favorite.org_url, &favorite.project)
        .map_or("", |project| project.org_name.as_str());
    let i = if favorite.kind == "pipeline" {
        &icons::PIPELINE
    } else {
        &icons::REPO
    };
    let favorite = favorite.clone();
    let mut meta = row().w_full().min_w(0.0).gap(10.0).child(
        text(favorite.project.clone())
            .font(k.ty.small)
            .color(k.c.text_muted)
            .truncate(),
    );
    if !org.is_empty() {
        meta = meta.child(text(org).font(k.ty.small).color(k.c.text_muted).truncate());
    }

    k.interactive(
        row()
            .w_full()
            .padding(6.0)
            .gap(8.0)
            .center_y()
            .radius(k.radius.md)
            .child(icon_tile(24.0, i, 13.0, k.c.icon_muted, k.c.layer_02))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text(favorite.name.clone())
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base)
                            .truncate(),
                    )
                    .child(meta),
            )
            .child(icon(&icons::CHEVRON_RIGHT, 13.0).color(k.c.text_faint)),
    )
    .key(format!("dashboard-favourite-{}", favorite.key()))
    .help(format!("Open {}", favorite.name))
    .on_press(move |s: &mut State| open_favorite(s, &favorite))
    .focusable(true)
    .focus_fill(k.c.hover)
    .no_focus_ring()
}

#[derive(Clone, Copy)]
struct BuildChecksStatus {
    label: &'static str,
    tone: Tone,
    loading: bool,
}

/// Turn the Dashboard's in-memory policy snapshot into one row-level build badge. Missing checks
/// are a loading state rather than an error; a failed request is explicitly unavailable.
fn build_checks_status(checks: Option<&DashboardChecks>) -> BuildChecksStatus {
    let Some(checks) = checks else {
        return BuildChecksStatus {
            label: "Checks loading",
            tone: Tone::Muted,
            loading: true,
        };
    };
    if checks.error.is_some() {
        return BuildChecksStatus {
            label: "Checks unavailable",
            tone: Tone::Warning,
            loading: false,
        };
    }
    if checks.loading && checks.policies.is_empty() {
        return BuildChecksStatus {
            label: "Checks loading",
            tone: Tone::Muted,
            loading: true,
        };
    }
    let builds: Vec<&crate::model::Policy> = checks
        .policies
        .iter()
        .filter(|policy| policy.is_build())
        .collect();
    if builds.is_empty() {
        return BuildChecksStatus {
            label: "No build checks",
            tone: Tone::Muted,
            loading: checks.loading,
        };
    }
    if builds.iter().any(|policy| policy.failed()) {
        BuildChecksStatus {
            label: "Build failed",
            tone: Tone::Danger,
            loading: checks.loading,
        }
    } else if builds.iter().any(|policy| policy.running()) {
        BuildChecksStatus {
            label: "Build running",
            tone: Tone::Info,
            loading: checks.loading,
        }
    } else if builds.iter().all(|policy| policy.passed()) {
        BuildChecksStatus {
            label: "Build passed",
            tone: Tone::Success,
            loading: checks.loading,
        }
    } else {
        BuildChecksStatus {
            label: "Build pending",
            tone: Tone::Muted,
            loading: checks.loading,
        }
    }
}

fn merge_tone(pr: &PullRequest) -> Tone {
    if pr.draft {
        Tone::Muted
    } else if pr.has_conflicts() {
        Tone::Warning
    } else {
        match pr.merge_status.to_ascii_lowercase().as_str() {
            "succeeded" => Tone::Success,
            "failure" | "failed" | "rejectedbypolicy" | "blocked" => Tone::Danger,
            _ => Tone::Muted,
        }
    }
}

fn my_pull_request_row(s: &State, k: &Kit, pr: &PullRequest) -> El {
    let checks_key = format!("dashboard-my-pr-checks-{}", pr.key());
    let merge_key = format!("dashboard-my-pr-merge-{}", pr.key());
    let checks = s.dashboard_checks.get(&pr.key());
    let build = build_checks_status(checks);
    let checks_help = checks.and_then(|checks| checks.error.clone());

    let mut checks_status = row().gap(4.0).center_y();
    if build.loading {
        checks_status = checks_status.child(Spinner::new().size(10.0).build(k));
    }
    let checks_label = if matches!(build.tone, Tone::Danger | Tone::Warning) {
        badge(k, build.label, build.tone).key(checks_key)
    } else {
        text(build.label)
            .font(k.ty.small_medium)
            .color(tone_fg(k, build.tone))
            .key(checks_key)
    };
    checks_status = checks_status.child(checks_label);
    if let Some(help) = checks_help {
        checks_status = checks_status.help(help);
    }

    let readiness = merge_tone(pr);
    let merge_status = if matches!(readiness, Tone::Danger | Tone::Warning) {
        badge(k, pr.merge_label(), readiness)
    } else {
        text(pr.merge_label())
            .font(k.ty.small_medium)
            .color(k.c.text_muted)
    };
    let merge_status = merge_status
        .key(merge_key)
        .help("Azure DevOps merge status");

    let updated = relative_time(&pr.updated);
    let meta = row()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .center_y()
        .child(
            text(pr.project.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        )
        .child(
            text(pr.repo.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        )
        .child(
            text(pr_state_label(pr))
                .font(k.ty.small)
                .color(k.c.text_muted),
        )
        .child(
            text(format!("updated {updated}"))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate()
                .help(pr.updated.clone())
                .key(format!("dashboard-my-pr-updated-{}", pr.key())),
        );

    let body = row()
        .w_full()
        .padding(8.0)
        .gap(10.0)
        .center_y()
        .radius(k.radius.md)
        .child(icon_tile(
            28.0,
            &icons::PULL_REQUEST,
            14.0,
            k.c.icon_muted,
            k.c.layer_02,
        ))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .center_y()
                        .child(
                            text(format!("#{}", pr.id))
                                .font(k.ty.ui_medium)
                                .color(k.c.text_accent)
                                .key(format!("dashboard-my-pr-number-{}", pr.id)),
                        )
                        .child(
                            text(pr.title.clone())
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(merge_status),
                )
                .child(meta),
        )
        .child(checks_status)
        .child(icon(&icons::CHEVRON_RIGHT, 13.0).color(k.c.text_faint));

    let target = pr.clone();
    k.interactive(
        body.key(format!("dashboard-my-pr-{}", pr.key()))
            .help(format!("Open #{} {} in Pull requests", pr.id, pr.title)),
    )
    .on_press(move |s: &mut State| s.open_pr(&target))
    .focusable(true)
    .focus_fill(k.c.hover)
    .no_focus_ring()
}

/// One skeleton row whose leading tile, padding, height and trailing slot mirror the final row
/// for its section so loading and loaded layouts keep the same rhythm.
fn section_loading_row(
    k: &Kit,
    label: &str,
    key: &str,
    tile: f32,
    padding: f32,
    height: f32,
    trailing: Option<f32>,
) -> El {
    let mut node = row()
        .w_full()
        .h(height)
        .padding(padding)
        .gap(10.0)
        .center_y()
        .key(key)
        .label(label)
        .help(label)
        .child(el().size(tile, tile).radius(k.radius.md).fill(k.c.layer_02))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(5.0)
                .child(
                    row()
                        .w_full()
                        .child(
                            el().h(10.0)
                                .w(0.0)
                                .grow(45.0)
                                .radius(k.radius.sm)
                                .fill(k.c.layer_02),
                        )
                        .child(el().w(0.0).grow(55.0)),
                )
                .child(
                    row()
                        .w_full()
                        .child(
                            el().h(10.0)
                                .w(0.0)
                                .grow(30.0)
                                .radius(k.radius.sm)
                                .fill(k.c.layer_02),
                        )
                        .child(el().w(0.0).grow(70.0)),
                ),
        );
    if let Some(width) = trailing {
        node = node.child(
            el().w(width)
                .h(if width > 20.0 { 20.0 } else { 13.0 })
                .radius(k.radius.sm)
                .fill(k.c.layer_02),
        );
    }
    node
}

fn section_empty(k: &Kit, i: &'static rune::Icon, title: &str, hint: &str, key: &str) -> El {
    row()
        .w_full()
        .padding(8.0)
        .gap(10.0)
        .center_y()
        .key(key)
        .child(icon_tile(28.0, i, 14.0, k.c.icon_muted, k.c.layer_02))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(text(title).font(k.ty.ui_medium).color(k.c.text_base))
                .child(text(hint).font(k.ty.small).color(k.c.text_muted).wrap()),
        )
}

fn matches_query(query: &str, fields: &[&str]) -> bool {
    if query.is_empty() {
        return true;
    }
    fields
        .iter()
        .any(|field| contains_ignore_ascii_case(field, query))
}
