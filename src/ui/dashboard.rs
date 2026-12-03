//! Minimal overview: active releases, favourites and the current user's pull requests.

use rune::{El, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Spinner};

use super::components::*;
use super::releases::is_rc_warning;
use super::{open_favorite, shortcut_label};
use crate::icons;
use crate::model::{Favorite, PullRequest, contains_ignore_ascii_case, relative_time};
use crate::release_tracker::ReleaseManifest;
use crate::state::{DASHBOARD_PR_LIMIT, DashboardChecks, PrView, Screen, State};

/// The Dashboard stays scannable even when a section has a long tail; the section footer opens
/// the full screen when more rows exist.
const RELEASE_LIMIT: usize = 4;

pub fn view(s: &State, k: &Kit, compact: bool) -> El {
    let projects = s.selected_projects();

    if projects.is_empty() {
        return col()
            .key("screen-dashboard")
            .gap(18.0)
            .child(
                padded_card(k).child(empty_state(
                    k,
                    &icons::GLOBE,
                    "Connect your first organization",
                    "Choose an Azure DevOps organization and the projects you want to see here. Everything stays local.",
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

    if let Some(error) = &s.sync.error {
        page = page.child(offline_banner(k, error, |s: &mut State| s.refresh_all()));
    }

    if s.show_setup_tips {
        page = page.child(setup_tips_card(k));
    }

    let releases = active_releases_card(s, k, query);
    let favourites = favourites_card(s, k, query);
    let pull_requests = my_pull_requests_card(s, k, query);

    let body = if compact {
        col()
            .w_full()
            .gap(16.0)
            .child(pull_requests)
            .child(favourites)
    } else {
        row()
            .w_full()
            .gap(16.0)
            .items_start()
            .child(pull_requests.grow(2.0).min_w(0.0))
            .child(favourites.grow(1.0).min_w(280.0))
    };

    highlight_filter_matches(
        page.child(
            focus_list(
                col().w_full().gap(16.0).key("dashboard-focus"),
                "Active releases, favourites and my pull requests",
            )
            .child(releases)
            .child(body),
        ),
        k,
        &[query],
        "filter-hit-dashboard",
    )
}

/// A few one-time, read-only tips shown on the Dashboard right after onboarding. Dismissing is
/// local only; nothing here fetches or navigates during render.
fn setup_tips_card(k: &Kit) -> El {
    let tips = [
        (
            "Move without the mouse",
            "J/K or Alt+↑/↓ moves the selection, Enter opens it and Esc goes back.".to_string(),
        ),
        (
            "Approve from the inbox",
            "Press A on an eligible pull request, or open a row's ⋯ menu for the rest.".to_string(),
        ),
        (
            "Explore a repository",
            "Open Repositories for README, files, branches and pull request diffs.".to_string(),
        ),
        (
            "Find anything",
            format!(
                "{} opens the command palette; the keyboard button in the sidebar lists every shortcut.",
                shortcut_label("mod+k")
            ),
        ),
    ];

    let mut grid = row().w_full().gap(12.0).items_start().flex_wrap();
    for (title, detail) in tips {
        grid = grid.child(
            col()
                .grow(1.0)
                .min_w(220.0)
                .min_h(0.0)
                .gap(3.0)
                .child(text(title).font(k.ty.small_medium).color(k.c.text_base))
                .child(
                    text(detail)
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .w_full()
                        .wrap_anywhere(),
                ),
        );
    }

    padded_card(k)
        .key("setup-tips")
        .gap(12.0)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .items_start()
                .child(icon_tile(
                    30.0,
                    &icons::INFO,
                    16.0,
                    k.c.icon_accent,
                    k.c.bg_accent.alpha(0.12),
                ))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("A few tips to get started")
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base),
                        )
                        .child(
                            text("A quick tour for the keyboard-first workflow.")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap_anywhere(),
                        ),
                )
                .child(
                    IconButton::new(&icons::CLOSE)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help("Hide tips")
                        .on_press(|s: &mut State| s.dismiss_setup_tips())
                        .build(k)
                        .key("setup-tips-dismiss"),
                ),
        )
        .child(grid)
}

fn active_releases_card(s: &State, k: &Kit, query: &str) -> El {
    let active = s.dashboard_active_releases();
    let filtered: Vec<&ReleaseManifest> = active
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
    let tone = if active.is_empty() {
        Tone::Muted
    } else {
        Tone::Warning
    };
    let mut card = padded_card(k)
        .key("dashboard-active-releases")
        .child(section_header(k, "Active releases", filtered.len(), tone));

    if s.releases.loading && s.releases.releases.is_empty() {
        return card.child(section_loading(
            k,
            "Loading active releases…",
            "dashboard-releases-loading",
        ));
    }

    if s.releases.releases.is_empty()
        && let Some(error) = &s.releases.error
    {
        return card.child(
            col()
                .w_full()
                .padding(14.0)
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
    }

    if active.is_empty() {
        let body = if s.releases.releases.is_empty() {
            "Active releases will appear after the release list loads."
        } else {
            "No release candidate is newer than the latest stable release."
        };
        return card.child(
            col()
                .w_full()
                .padding(14.0)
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

    if filtered.is_empty() {
        return card.child(section_empty(
            k,
            &icons::TAG,
            "No active releases match this filter",
            "Clear the page filter to see every active release.",
            "dashboard-releases-no-match",
        ));
    }

    for release in filtered.iter().take(RELEASE_LIMIT) {
        card = card.child(release_row(k, release));
    }
    if filtered.len() > RELEASE_LIMIT {
        card = card.child(
            text_action(
                k,
                &format!("View all {} active releases", filtered.len()),
                k.c.text_accent,
                |s: &mut State| s.set_screen(Screen::Releases),
            )
            .key("dashboard-releases-view-all"),
        );
    }
    card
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
    let meta = format!(
        "Helm {helm} · {} changed service{}",
        changed,
        if changed == 1 { "" } else { "s" }
    );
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
        .gap(6.0)
        .center_y()
        .child(
            text(format!("v{}", release.version))
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .truncate(),
        )
        .child(badge(k, "Candidate", Tone::Warning));
    if rc > 0 {
        title = title.child(badge(k, format!("{rc} RC"), Tone::Info));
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
                k.c.warning.fg,
                k.c.warning.fg.alpha(0.12),
            ))
            .child(
                col().grow(1.0).min_w(0.0).gap(1.0).child(title).child(
                    text(meta.clone())
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate()
                        .help(meta),
                ),
            )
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

fn favourites_card(s: &State, k: &Kit, query: &str) -> El {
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
    let mut card = padded_card(k)
        .key("dashboard-favourites")
        .child(section_header(
            k,
            "Favourites",
            filtered.len(),
            Tone::Accent,
        ));

    if s.all_snapshots().is_empty() && s.sync.in_flight > 0 {
        return card.child(section_loading(
            k,
            "Loading favourites…",
            "dashboard-favourites-loading",
        ));
    }

    if favourites.is_empty() {
        return card.child(section_empty(
            k,
            &icons::STAR,
            "No favourites yet",
            "Star a repository or pipeline to pin it here.",
            "dashboard-favourites-empty",
        ));
    }

    if filtered.is_empty() {
        return card.child(section_empty(
            k,
            &icons::STAR,
            "No favourites match this filter",
            "Clear the page filter to see every favourite.",
            "dashboard-favourites-no-match",
        ));
    }

    for favorite in filtered {
        card = card.child(favourite_row(s, k, favorite));
    }
    card
}

fn favourite_row(s: &State, k: &Kit, favorite: &Favorite) -> El {
    let org = s
        .selected_project(&favorite.org_url, &favorite.project)
        .map_or("", |project| project.org_name.as_str());
    let kind = if favorite.kind == "pipeline" {
        "Pipeline"
    } else {
        "Repository"
    };
    let meta = format!("{} · {} · {}", favorite.project, org, kind);
    let (i, tone) = if favorite.kind == "pipeline" {
        (&icons::PIPELINE, Tone::Info)
    } else {
        (&icons::REPO, Tone::Accent)
    };
    let favorite = favorite.clone();
    let fg = tone_fg(k, tone);

    k.interactive(
        row()
            .w_full()
            .padding(8.0)
            .gap(10.0)
            .center_y()
            .radius(k.radius.md)
            .child(icon_tile(28.0, i, 14.0, fg, fg.alpha(0.12)))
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
                    .child(text(meta).font(k.ty.small).color(k.c.text_muted).truncate()),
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

fn my_pull_requests_card(s: &State, k: &Kit, query: &str) -> El {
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
    let mut card = padded_card(k).key("dashboard-my-prs").child(section_header(
        k,
        "My pull requests",
        filtered.len(),
        Tone::Accent,
    ));

    if s.all_snapshots().is_empty() && s.sync.in_flight > 0 {
        return card.child(section_loading(
            k,
            "Loading pull requests…",
            "dashboard-my-prs-loading",
        ));
    }

    if s.env.user.is_none() {
        return card.child(section_empty(
            k,
            &icons::PULL_REQUEST,
            "Your Azure DevOps identity is unavailable",
            "Sign in with the Azure CLI to see the pull requests you authored.",
            "dashboard-my-prs-no-user",
        ));
    }

    if mine.is_empty() {
        return card.child(section_empty(
            k,
            &icons::CHECK,
            "No open pull requests of yours",
            "Pull requests you open in a synced repository will appear here.",
            "dashboard-my-prs-empty",
        ));
    }

    if filtered.is_empty() {
        return card.child(section_empty(
            k,
            &icons::SEARCH,
            "No pull requests match this filter",
            "Clear the page filter to see your open pull requests.",
            "dashboard-my-prs-no-match",
        ));
    }

    for pr in filtered.iter().take(DASHBOARD_PR_LIMIT) {
        card = card.child(my_pull_request_row(s, k, pr));
    }
    if filtered.len() > DASHBOARD_PR_LIMIT {
        card = card.child(
            text_action(
                k,
                &format!("View all {} pull requests", filtered.len()),
                k.c.text_accent,
                |s: &mut State| {
                    s.set_screen(Screen::PullRequests);
                    s.pr_view = PrView::Mine;
                },
            )
            .key("dashboard-my-prs-view-all"),
        );
    }
    card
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
    let tone = pr_tone(pr);
    let fg = tone_fg(k, tone);
    let checks_key = format!("dashboard-my-pr-checks-{}", pr.key());
    let merge_key = format!("dashboard-my-pr-merge-{}", pr.key());
    let checks = s.dashboard_checks.get(&pr.key());
    let build = build_checks_status(checks);
    let checks_help = checks.and_then(|checks| checks.error.clone());

    let mut checks_badge = row().gap(4.0).center_y();
    if build.loading {
        checks_badge = checks_badge.child(Spinner::new().size(10.0).build(k));
    }
    checks_badge = checks_badge.child(badge(k, build.label, build.tone).key(checks_key));
    if let Some(help) = checks_help {
        checks_badge = checks_badge.help(help);
    }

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
            fg,
            fg.alpha(0.12),
        ))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(
                            text(pr.title.clone())
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(
                            badge(k, pr.merge_label(), merge_tone(pr))
                                .key(merge_key)
                                .help("Azure DevOps merge status"),
                        ),
                )
                .child(
                    text(format!(
                        "{} · {} · {}",
                        pr.project,
                        pr.repo,
                        pr_state_label(pr)
                    ))
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .truncate(),
                ),
        )
        .child(
            col().gap(2.0).items_end().child(checks_badge).child(
                text(format!("updated {}", relative_time(&pr.updated)))
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            ),
        );

    let repo_available = s.repo_for_pr(pr).is_some();
    let mut node = body
        .key(format!("dashboard-my-pr-{}", pr.key()))
        .help(if repo_available {
            format!("Open {} in the repository", pr.title)
        } else {
            format!(
                "{} is not available in the cached repository data",
                pr.title
            )
        });
    if repo_available {
        let target = pr.clone();
        node = k
            .interactive(node)
            .on_press(move |s: &mut State| {
                s.open_pr_in_repository(&target);
            })
            .focusable(true)
            .focus_fill(k.c.hover)
            .no_focus_ring();
    }
    node
}

fn section_header(k: &Kit, title: &str, count: usize, tone: Tone) -> El {
    row()
        .w_full()
        .center_y()
        .gap(8.0)
        .child(card_title(k, title).grow(1.0).min_w(0.0))
        .child(badge(k, count.to_string(), tone))
}

fn section_loading(k: &Kit, label: &str, key: &str) -> El {
    row()
        .w_full()
        .padding(14.0)
        .gap(9.0)
        .center_y()
        .key(key)
        .child(Spinner::new().size(14.0).color(k.c.icon_accent).build(k))
        .child(text(label).font(k.ty.ui).color(k.c.text_muted))
}

fn section_empty(k: &Kit, i: &'static rune::Icon, title: &str, hint: &str, key: &str) -> El {
    row()
        .w_full()
        .padding(14.0)
        .gap(12.0)
        .center_y()
        .key(key)
        .child(icon_tile(30.0, i, 15.0, k.c.icon_muted, k.c.layer_02))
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
