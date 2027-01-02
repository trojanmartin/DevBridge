//! Settings modal: general behaviour, connections, release scope, links, storage and about.

use rune::{El, ScrollSpec, TextEdit, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, CopyButton, Field, Kit, ScrollBar, SegmentedControl,
    Spinner, Switch, TextInput,
};

use super::components::*;
use super::overlays::modal_frame;
use super::setup::pat_guidance;
use crate::az_rest::AuthMethod;
use crate::deep_links::ConfigState;
use crate::icons;
use crate::model::relative_time;
use crate::state::{
    Density, DiffContentMode, DiffLayout, SettingsCategory, StartupScreen, State, TextScaleChoice,
    ThemeChoice, UpdatePhase,
};

pub fn modal(s: &State, k: &Kit) -> El {
    let query = s.settings_search.text.trim().to_ascii_lowercase();
    let matching: Vec<SettingsCategory> = SettingsCategory::ALL
        .into_iter()
        .filter(|category| *category != SettingsCategory::Links || crate::deep_links::supported())
        .filter(|category| category.matches(&query))
        .collect();
    let search_miss = !query.is_empty() && !s.settings_category.matches(&query);

    let header = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(
            text("Settings")
                .font(subpage(k))
                .color(k.c.text_base)
                .grow(1.0),
        )
        .child(
            TextInput::new(&s.settings_search)
                .label("Search settings")
                .placeholder("Search settings…")
                .width(Some(220.0))
                .on_edit(|s: &mut State| &mut s.settings_search)
                .build(k)
                .key("settings-search"),
        )
        .child(
            close_button(k, "Close", |s: &mut State| s.settings_open = false).key("settings-close"),
        );

    let body_content = if search_miss {
        search_miss_body(s, k, &matching, &query)
    } else {
        category_body(s, k)
    };

    let body = row()
        .w_full()
        .h(520.0)
        .gap(16.0)
        .child(category_nav(s, k, &matching, &query))
        .child(divider_vertical(k))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(16.0)
                .child(
                    col()
                        .key("settings-content")
                        .w_full()
                        .child(body_content.pr(10.0)),
                )
                .scroll_bar_styled(
                    rune_kit::ScrollBarStyle::from_kit(k)
                        .always_visible()
                        .width(4.0)
                        .hover_width(6.0)
                        .thumb(k.c.border_strong)
                        .thumb_hover(k.c.text_muted),
                ),
        );

    let panel = col().w_full().gap(14.0).child(header).child(body);
    modal_frame(k, "settings-modal", 760.0, panel, |s: &mut State| {
        s.settings_open = false;
    })
}

fn category_nav(s: &State, k: &Kit, matching: &[SettingsCategory], query: &str) -> El {
    let mut nav = col().w(176.0).gap(2.0).pt(2.0);
    for category in SettingsCategory::ALL {
        if category == SettingsCategory::Links && !crate::deep_links::supported() {
            continue;
        }
        // Keep the selected category reachable even while the search filters it out, so the
        // user can return to the settings they were editing.
        if !query.is_empty() && category != s.settings_category && !matching.contains(&category) {
            continue;
        }
        let selected = s.settings_category == category;
        let category_icon = match category {
            SettingsCategory::General => &icons::SETTINGS,
            SettingsCategory::Connections => &icons::GLOBE,
            SettingsCategory::Releases => &icons::TAG,
            SettingsCategory::Links => &icons::LINK,
            SettingsCategory::Storage => &icons::REPO,
            SettingsCategory::About => &icons::INFO,
        };
        let row = k.interactive(
            row()
                .w_full()
                .min_h(38.0)
                .px(10.0)
                .py(6.0)
                .gap(9.0)
                .center_y()
                .radius(k.radius.md)
                .fill(if selected {
                    k.c.layer_02
                } else {
                    rune::Color::TRANSPARENT
                })
                .child(icon(category_icon, 15.0).color(if selected {
                    k.c.icon_accent
                } else {
                    k.c.icon_muted
                }))
                .child(
                    text(category.label())
                        .grow(1.0)
                        .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                        .color(if selected {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        }),
                ),
        );
        let key = format!("settings-cat-{}", category.slug());
        nav = nav.child(
            row.on_press(move |s: &mut State| s.open_settings_category(category))
                .key(key)
                .help(format!("Show {}", category.label())),
        );
    }
    // Category search matches each term independently across labels, descriptions and keywords,
    // so paint every term rather than only the full phrase. The no-match placeholder is not a
    // search result, so it sits outside the highlight pass.
    let terms: Vec<&str> = query.split_whitespace().collect();
    let nav = highlight_filter_matches(nav, k, &terms, "filter-hit-settings");
    if !query.is_empty() && matching.is_empty() {
        nav.child(
            col()
                .key("settings-search-none-nav")
                .w_full()
                .padding(10.0)
                .child(
                    text("No matches")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                ),
        )
    } else {
        nav
    }
}

fn category_body(s: &State, k: &Kit) -> El {
    match s.settings_category {
        SettingsCategory::General => general_settings(s, k),
        SettingsCategory::Connections => connection_settings(s, k),
        SettingsCategory::Releases => release_settings(s, k),
        SettingsCategory::Links => links_settings(s, k),
        SettingsCategory::Storage => storage_settings(s, k),
        SettingsCategory::About => about_settings(s, k),
    }
}

fn general_settings(s: &State, k: &Kit) -> El {
    let mut content = col().w_full().gap(14.0);
    content = content.child(section_label(k, "Appearance"));
    content = content.child(
        section_card(k)
            .w_full()
            .key("settings-appearance")
            .gap(10.0)
            .child(card_title(k, "Theme"))
            .child(theme_choices(k, s.theme))
            .child(divider(k))
            .child(card_title(k, "Text size"))
            .child(text_scale_choices(k, s.text_scale))
            .child(divider(k))
            .child(
                card_title(k, "Row density")
                    .help("Compact tightens rows and padding in lists, cards and history without changing text size."),
            )
            .child(density_choices(s, k)),
    );
    content = content.child(diff_defaults_section(s, k));

    content = content.child(section_label(k, "Startup"));
    content = content.child(
        section_card(k)
            .w_full()
            .key("settings-startup")
            .gap(10.0)
            .child(card_title(k, "When DevBridge opens"))
            .child(startup_choices(s, k)),
    );

    content = content.child(section_label(k, "Unread activity"));
    content = content.child(
        section_card(k)
            .w_full()
            .key("settings-unread")
            .gap(10.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(10.0)
                    .child(card_title(k, "Show unread markers").grow(1.0))
                    .child(
                        Switch::new(s.show_unread_markers)
                            .label("Show unread markers")
                            .hide_label()
                            .on_toggle(|s: &mut State| {
                                s.set_show_unread_markers(!s.show_unread_markers)
                            })
                            .build(k)
                            .key("settings-unread-switch"),
                    ),
            ),
    );

    content = content.child(section_label(k, "Notifications"));
    content = content.child(
        section_card(k)
            .w_full()
            .key("settings-notifications")
            .gap(10.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(10.0)
                    .child(
                        card_title(k, "Desktop notifications")
                            .grow(1.0)
                            .help(
                                "Notify about review requests, comments and checks on your authored or followed pull requests, failed pipeline runs you triggered, and approvals assigned to you. Paused while DevBridge is focused.",
                            ),
                    )
                    .child(
                        Switch::new(s.desktop_notifications)
                            .label("Desktop notifications")
                            .hide_label()
                            .on_toggle(|s: &mut State| {
                                s.toggle_desktop_notifications();
                            })
                            .build(k)
                            .key("settings-notifications-switch"),
                    ),
            ),
    );

    content
}

/// The remembered defaults for newly opened pull-request diffs. The diff viewer controls update
/// these too; this section edits the same preferences without changing the already open view.
fn diff_defaults_section(s: &State, k: &Kit) -> El {
    let card = section_card(k)
        .w_full()
        .key("settings-diff-defaults")
        .gap(10.0)
        .child(
            card_title(k, "Remembered defaults")
                .help("Applies to new and reopened pull request diffs. Changes in the diff viewer are saved here."),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(card_title(k, "Default view").grow(1.0))
                .child(diff_content_choices(s, k)),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(card_title(k, "Default layout").grow(1.0))
                .child(diff_layout_choices(s, k)),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(card_title(k, "Ignore whitespace-only changes").grow(1.0))
                .child(
                    Switch::new(s.diff_defaults.ignore_whitespace)
                        .label("Ignore whitespace-only changes")
                        .hide_label()
                        .on_toggle(|s: &mut State| {
                            s.set_diff_default_ignore_whitespace(!s.diff_defaults.ignore_whitespace)
                        })
                        .build(k)
                        .key("settings-diff-ignore-whitespace"),
                ),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(card_title(k, "Advance to the next unreviewed file").grow(1.0))
                .child(
                    Switch::new(s.diff_defaults.auto_advance)
                        .label("Advance to the next unreviewed file")
                        .hide_label()
                        .on_toggle(|s: &mut State| {
                            s.set_diff_default_auto_advance(!s.diff_defaults.auto_advance)
                        })
                        .build(k)
                        .key("settings-diff-auto-advance"),
                ),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(card_title(k, "Wrap long lines").grow(1.0))
                .child(
                    Switch::new(s.diff_defaults.wrap)
                        .label("Wrap long lines")
                        .hide_label()
                        .on_toggle(|s: &mut State| s.set_diff_default_wrap(!s.diff_defaults.wrap))
                        .build(k)
                        .key("settings-diff-wrap"),
                ),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(card_title(k, "Hide viewed files").grow(1.0))
                .child(
                    Switch::new(s.diff_defaults.hide_viewed)
                        .label("Hide viewed files")
                        .hide_label()
                        .on_toggle(|s: &mut State| {
                            s.set_diff_default_hide_viewed(!s.diff_defaults.hide_viewed)
                        })
                        .build(k)
                        .key("settings-diff-hide-viewed"),
                ),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(card_title(k, "Hide inline comments").grow(1.0))
                .child(
                    Switch::new(s.diff_defaults.comments_hidden)
                        .label("Hide inline comments")
                        .hide_label()
                        .on_toggle(|s: &mut State| {
                            s.set_diff_default_comments_hidden(!s.diff_defaults.comments_hidden)
                        })
                        .build(k)
                        .key("settings-diff-comments-hidden"),
                ),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(card_title(k, "Default comment filter").grow(1.0))
                .child(diff_thread_filter_choices(s, k)),
        );
    col()
        .w_full()
        .gap(14.0)
        .child(section_label(k, "Pull request diffs"))
        .child(card)
}

fn diff_thread_filter_choices(s: &State, k: &Kit) -> El {
    let choices = crate::comments::PrThreadFilter::ALL;
    let labels = choices.map(|choice| choice.label());
    let selected = choices
        .iter()
        .position(|choice| *choice == s.diff_defaults.thread_filter);
    let mut control = SegmentedControl::new(&labels, selected)
        .key("settings-diff-thread-filter")
        .label("Default comment filter")
        .on_pick(move |s: &mut State, index, _| {
            if let Some(choice) = choices.get(index).copied() {
                s.set_diff_default_thread_filter(choice);
            }
        });
    for (index, choice) in choices.into_iter().enumerate() {
        control = control.segment_key(
            index,
            format!("settings-diff-thread-filter-{}", choice.key()),
        );
    }
    settings_small_segmented(k, control, &labels)
}

fn diff_content_choices(s: &State, k: &Kit) -> El {
    let choices = [
        (DiffContentMode::Diff, "Diff"),
        (DiffContentMode::File, "Whole file"),
    ];
    let labels = [choices[0].1, choices[1].1];
    let selected = choices
        .iter()
        .position(|(choice, _)| *choice == s.diff_defaults.content_mode);
    let mut control = SegmentedControl::new(&labels, selected)
        .key("settings-diff-content")
        .label("Default diff view")
        .on_pick(move |s: &mut State, index, _| {
            if let Some((choice, _)) = choices.get(index).copied() {
                s.set_diff_default_content_mode(choice);
            }
        });
    for (index, (choice, _)) in choices.into_iter().enumerate() {
        control = control.segment_key(index, format!("settings-diff-content-{}", choice.as_str()));
    }
    settings_small_segmented(k, control, &labels)
}

fn diff_layout_choices(s: &State, k: &Kit) -> El {
    let choices = [
        (DiffLayout::Unified, "Unified"),
        (DiffLayout::SideBySide, "Split"),
    ];
    let labels = [choices[0].1, choices[1].1];
    let selected = choices
        .iter()
        .position(|(choice, _)| *choice == s.diff_defaults.layout);
    let mut control = SegmentedControl::new(&labels, selected)
        .key("settings-diff-layout")
        .label("Default diff layout")
        .on_pick(move |s: &mut State, index, _| {
            if let Some((choice, _)) = choices.get(index).copied() {
                s.set_diff_default_layout(choice);
            }
        });
    for (index, (choice, _)) in choices.into_iter().enumerate() {
        control = control.segment_key(index, format!("settings-diff-layout-{}", choice.as_str()));
    }
    settings_small_segmented(k, control, &labels)
}

fn theme_choices(k: &Kit, current: ThemeChoice) -> El {
    let choices = [ThemeChoice::System, ThemeChoice::Light, ThemeChoice::Dark];
    let labels = choices.map(ThemeChoice::label);
    let selected = choices.iter().position(|choice| *choice == current);
    let mut control = SegmentedControl::new(&labels, selected)
        .key("settings-theme")
        .label("Theme")
        .on_pick(move |s: &mut State, index, tx| {
            if let Some(choice) = choices.get(index).copied() {
                s.set_theme(choice, tx);
            }
        });
    for (index, choice) in choices.into_iter().enumerate() {
        control = control
            .segment_key(index, format!("settings-theme-{}", choice.as_str()))
            .help(index, format!("Use the {} theme", choice.label()));
    }
    settings_segmented(k, control, &labels)
}

fn text_scale_choices(k: &Kit, current: TextScaleChoice) -> El {
    let choices = TextScaleChoice::ALL;
    let labels = choices.map(TextScaleChoice::label);
    let selected = choices.iter().position(|choice| *choice == current);
    let mut control = SegmentedControl::new(&labels, selected)
        .key("settings-text-scale")
        .label("Text size")
        .on_pick(move |s: &mut State, index, _| {
            if let Some(choice) = choices.get(index).copied() {
                s.set_text_scale(choice);
            }
        });
    for (index, choice) in choices.into_iter().enumerate() {
        control = control
            .segment_key(index, format!("settings-text-scale-{}", choice.as_str()))
            .help(index, choice.description());
    }
    settings_segmented(k, control, &labels)
}

fn density_choices(s: &State, k: &Kit) -> El {
    let choices = Density::ALL;
    let labels = choices.map(Density::label);
    let selected = choices.iter().position(|choice| *choice == s.density);
    let mut control = SegmentedControl::new(&labels, selected)
        .key("settings-density")
        .label("Row density")
        .on_pick(move |s: &mut State, index, _| {
            if let Some(choice) = choices.get(index).copied() {
                s.set_density(choice);
            }
        });
    for (index, choice) in choices.into_iter().enumerate() {
        control = control
            .segment_key(index, format!("settings-density-{}", choice.as_str()))
            .help(index, choice.description());
    }
    settings_large_segmented(k, control, &labels)
}

fn startup_choices(s: &State, k: &Kit) -> El {
    let choices = [StartupScreen::Restore, StartupScreen::Dashboard];
    let labels = choices.map(StartupScreen::label);
    let selected = choices
        .iter()
        .position(|choice| *choice == s.startup_screen);
    let mut control = SegmentedControl::new(&labels, selected)
        .key("settings-startup-choice")
        .label("When DevBridge opens")
        .on_pick(move |s: &mut State, index, _| {
            if let Some(choice) = choices.get(index).copied() {
                s.set_startup_screen(choice);
            }
        });
    for (index, choice) in choices.into_iter().enumerate() {
        control = control.segment_key(index, format!("settings-startup-{}", choice.as_str()));
    }
    settings_track(k, settings_small_segmented(k, control, &labels))
}

fn status_marker(k: &Kit, status: &str, tone: Tone) -> El {
    match tone {
        Tone::Warning | Tone::Danger => badge(k, status, tone),
        Tone::Success => row()
            .gap(4.0)
            .center_y()
            .child(icon(&icons::CHECK, 11.0).color(k.c.success.fg))
            .child(text(status).font(k.ty.small).color(k.c.text_muted)),
        _ => text(status).font(k.ty.small).color(k.c.text_muted),
    }
}

fn connection_settings(s: &State, k: &Kit) -> El {
    let mut content = col().w_full().gap(14.0);
    content = content.child(rest_connection(s, k));
    content = content.child(jira_settings(s, k));
    content
}

fn jira_settings(s: &State, k: &Kit) -> El {
    let (status, tone) = jira_status(s);
    let mut card = section_card(k).w_full().key("jira-connection").gap(10.0);
    card = card.child(
        row()
            .w_full()
            .center_y()
            .gap(10.0)
            .child(
                brand_title(k, &icons::JIRA, "Jira")
                    .help("Find Jira issues in pull request titles and branches, and link or create issues from a pull request.")
                    .grow(1.0),
            )
            .child(status_marker(k, status, tone))
            .child(
                Switch::new(s.jira.enabled)
                    .label("Enable Jira integration")
                    .hide_label()
                    .on_toggle(|s: &mut State| s.set_jira_enabled(!s.jira.enabled))
                    .build(k)
                    .key("jira-enabled-switch"),
            ),
    );

    if s.jira.enabled {
        card = card.child(
            Field::new()
                .label("Jira site URL")
                .control(
                    TextInput::new(&s.jira.base_url)
                        .label("Jira site URL")
                        .placeholder("https://company.atlassian.net")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.jira.base_url)
                        .build(k)
                        .help("Use an HTTPS URL, for example https://company.atlassian.net."),
                )
                .build(k),
        );
        card = card.child(
            Field::new()
                .label("Jira account email")
                .control(
                    TextInput::new(&s.jira.email)
                        .label("Jira account email")
                        .placeholder("you@company.com")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.jira.email)
                        .build(k),
                )
                .build(k),
        );
        card = card.child(
            Field::new()
                .label("Jira project keys")
                .control(
                    TextInput::new(&s.jira.projects)
                        .label("Jira project keys")
                        .placeholder("PROJ, ABC")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.jira.projects)
                        .build(k)
                        .help("Optional comma-separated project keys, for example PROJ, ABC."),
                )
                .build(k),
        );
        card = card.child(
            Field::new()
                .label("Jira API token")
                .control(
                    TextInput::new(&s.jira.token)
                        .label("Jira API token")
                        .placeholder("Paste a token to replace the saved one")
                        .secure()
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.jira.token)
                        .build(k)
                        .help("Stored in the OS keychain. Leave blank to keep the saved token."),
                )
                .build(k),
        );

        let mut actions = row().w_full().gap(8.0).center_y().flex_wrap();
        actions = actions.child(
            Button::new(if s.jira.busy {
                "Saving…"
            } else {
                "Save & test"
            })
            .variant(ButtonVariant::Submit)
            .icon(&icons::CHECK)
            .disabled(s.jira.busy)
            .on_press(|s: &mut State| s.save_jira())
            .build(k)
            .key("jira-save"),
        );
        if s.jira.busy {
            actions = actions.child(Spinner::new().size(14.0).build(k));
        }
        actions = actions.child(
            Button::new("Clear stored token")
                .variant(ButtonVariant::GhostMuted)
                .disabled(s.jira.busy)
                .on_press(|s: &mut State| s.clear_jira_token())
                .build(k)
                .key("jira-clear-token"),
        );
        card = card.child(actions);

        if let Some((ok, message)) = &s.jira.status {
            card = card.child(if *ok {
                banner(k, Tone::Success, "Jira", message, None)
            } else {
                banner(k, Tone::Danger, "Jira", message, None)
            });
        }
        if let Some(error) = &s.jira_error {
            card = card.child(banner(k, Tone::Warning, "Jira issue lookup", error, None));
        }
    } else {
        card = card.child(
            text("Jira is off. No network requests are made.")
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }

    let mut content = col().w_full().gap(14.0).child(card);
    content = content.child(
        section_card(k).w_full()
            .key("jira-detection")
            .gap(6.0)
            .child(
                card_title(k, "Issue detection")
                    .help("Scans pull request titles and source branches for keys such as PROJ-1234. Configured project keys limit matching, and issues are fetched once per pull request and cached locally."),
            ),
    );
    content
}

fn jira_status(s: &State) -> (&'static str, Tone) {
    if !s.jira.enabled {
        return ("Off", Tone::Muted);
    }
    if let Some((ok, message)) = &s.jira.status {
        if !*ok {
            return ("Check failed", Tone::Danger);
        }
        if message.starts_with("Connected") {
            return ("Connected", Tone::Success);
        }
    }
    if s.jira_token.is_some() {
        ("Token saved", Tone::Success)
    } else if s.jira_token_checked {
        ("Not configured", Tone::Warning)
    } else {
        ("Token not loaded", Tone::Muted)
    }
}

fn release_settings(s: &State, k: &Kit) -> El {
    let mut content = col().w_full().gap(14.0);
    content = content.child(release_tracker(s, k));
    content = content.child(section_label(k, "Release Jira"));
    content = content.child(release_components(s, k));
    content
}

fn release_components(s: &State, k: &Kit) -> El {
    let mut card = section_card(k)
        .w_full()
        .key("release-components")
        .gap(10.0)
        .child(
            card_title(k, "Jira Platform components")
                .help("Comma-separated Jira component names. The release Jira tab shows fix-version issues with one of these components."),
        );
    card = card.child(
        Field::new()
            .label("Jira Platform components")
            .control(
                TextInput::new(&s.jira.platform_components)
                    .label("Jira Platform components")
                    .placeholder("Platform")
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.jira.platform_components)
                    .build(k)
                    .key("jira-platform-components")
                    .help("Comma-separated component names, for example Platform, Edge."),
            )
            .build(k),
    );
    card = card.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                Button::new("Save components")
                    .variant(ButtonVariant::Submit)
                    .icon(&icons::CHECK)
                    .on_press(|s: &mut State| s.save_release_components())
                    .build(k)
                    .key("jira-components-save"),
            )
            .child(el().grow(1.0)),
    );
    if let Some((ok, message)) = &s.jira_components_status {
        card = card.child(if *ok {
            banner(k, Tone::Success, "Jira Platform components", message, None)
        } else {
            banner(k, Tone::Danger, "Jira Platform components", message, None)
        });
    }
    card
}

fn storage_settings(s: &State, k: &Kit) -> El {
    let mut content = col().w_full().gap(14.0);
    content = content.child(section_label(k, "Local storage"));
    content = content.child(local_cache(s, k));
    content = content.child(
        section_card(k).w_full()
            .key("storage-policy")
            .gap(6.0)
            .child(card_title(k, "What is stored"))
            .child(
                text("Snapshots, pull request policies, repository tags and branches, pipeline logs and Jira issue lookups.")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .w_full()
                    .wrap_anywhere(),
            ),
    );
    content
}

fn about_settings(s: &State, k: &Kit) -> El {
    let mut content = col().w_full().gap(14.0);
    content = content.child(section_label(k, "DevBridge"));
    content = content.child(version_card(s, k));
    content = content.child(updates_card(s, k));
    content = content.child(section_label(k, "Diagnostics"));
    content = content.child(diagnostics_card(s, k));
    content = content.child(section_label(k, "Help"));
    content = content.child(
        section_card(k).w_full().key("about-help").gap(8.0).child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(
                    card_title(k, "Keyboard shortcuts")
                        .help("Global keys, including ⌘ for Settings and ⌘⇧L for the theme.")
                        .grow(1.0),
                )
                .child(
                    Button::new("Open shortcut sheet")
                        .variant(ButtonVariant::Outline)
                        .icon(&icons::KEYBOARD)
                        .on_press(|s: &mut State| {
                            s.settings_open = false;
                            s.shortcuts_open = true;
                        })
                        .build(k)
                        .key("settings-open-shortcuts"),
                ),
        ),
    );
    content
}

fn version_card(s: &State, k: &Kit) -> El {
    let platform = if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(windows) {
        "Windows"
    } else {
        std::env::consts::OS
    };
    let build = if cfg!(debug_assertions) {
        "Development"
    } else {
        "Release"
    };
    let mut card = section_card(k)
        .w_full()
        .key("about-version")
        .gap(8.0)
        .child(card_title(k, "DevBridge"));
    card = card.child(info_row(k, "Version", env!("CARGO_PKG_VERSION")));
    card = card.child(info_row(k, "Build", build));
    card = card.child(info_row(k, "Platform", platform));
    card = card.child(info_row(k, "Database", &s.db.path_label()));
    card = card.child(info_row(
        k,
        "Jira token",
        &format!("OS keychain ({})", crate::jira::CREDENTIAL_SERVICE),
    ));
    card = card.child(info_row(k, "Azure token", "Memory only"));
    card
}

fn updates_card(s: &State, k: &Kit) -> El {
    let phase = s.update.phase;
    let current = env!("CARGO_PKG_VERSION");
    let version = s
        .update
        .release
        .as_ref()
        .and_then(|release| release.version().ok())
        .map(|version| version.to_string());
    let checked = s
        .update
        .last_checked
        .as_deref()
        .map(|at| format!("checked {}", relative_time(at)));
    let size = s
        .update
        .release
        .as_ref()
        .and_then(|release| release.download_size())
        .filter(|size| *size > 0)
        .map(|size| format!("{:.1} MB", size as f64 / 1_048_576.0));
    let published = s
        .update
        .release
        .as_ref()
        .and_then(|release| release.published_at.as_deref())
        .map(str::trim)
        .filter(|published| !published.is_empty())
        .map(relative_time);
    let status = match phase {
        UpdatePhase::Idle => checked
            .as_ref()
            .map(|checked| format!("Last {checked}."))
            .unwrap_or_else(|| "Not checked yet.".to_string()),
        UpdatePhase::Checking => "Checking GitHub Releases…".to_string(),
        UpdatePhase::UpToDate => match &checked {
            Some(checked) => format!("DevBridge v{current} is up to date. Last {checked}."),
            None => format!("DevBridge v{current} is up to date."),
        },
        UpdatePhase::Available => {
            let skipped = s
                .update
                .release
                .as_ref()
                .and_then(|release| release.version().ok())
                .zip(
                    s.update
                        .skipped_version
                        .as_deref()
                        .and_then(crate::updater::Version::parse),
                )
                .is_some_and(|(version, skipped)| version == skipped);
            let mut parts = vec![
                version
                    .as_ref()
                    .map(|version| format!("v{current} → v{version}"))
                    .unwrap_or_else(|| format!("v{current} → newer")),
            ];
            if let Some(size) = &size {
                parts.push(size.clone());
            }
            if let Some(published) = &published {
                parts.push(format!("published {published}"));
            }
            if let Some(checked) = &checked {
                parts.push(checked.clone());
            }
            let mut status = format!("{}.", parts.join(", "));
            if skipped {
                status.push_str(" Automatic prompts are skipped for this version.");
            }
            status
        }
        UpdatePhase::Downloading => format!(
            "Downloading and verifying v{}…",
            version.as_deref().unwrap_or("newer")
        ),
        UpdatePhase::Ready => format!(
            "Version v{} is downloaded and verified. Restart to install.",
            version.as_deref().unwrap_or("newer")
        ),
        UpdatePhase::Error => s
            .update
            .error
            .clone()
            .unwrap_or_else(|| "The update check failed.".to_string()),
    };

    let mut card = section_card(k)
        .w_full()
        .key("about-updates")
        .gap(10.0)
        .child(
            card_title(k, "Updates")
                .help("Updates come from public GitHub Releases. No account or token is used."),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(
                    text("Check automatically")
                        .font(k.ty.ui)
                        .color(k.c.text_base)
                        .grow(1.0),
                )
                .child(
                    Switch::new(s.update.auto_check)
                        .label("Check for updates automatically")
                        .hide_label()
                        .on_toggle(|s: &mut State| s.set_update_auto_check(!s.update.auto_check))
                        .build(k)
                        .key("about-update-toggle"),
                ),
        )
        .child(
            text(status)
                .font(k.ty.small)
                .color(if phase == UpdatePhase::Error {
                    k.c.text_base
                } else {
                    k.c.text_muted
                })
                .w_full()
                .wrap_anywhere()
                .key("about-update-status"),
        );

    let mut actions = row().w_full().gap(8.0).center_y().flex_wrap();
    if matches!(phase, UpdatePhase::Available | UpdatePhase::Ready) && !s.update.modal_open {
        actions = actions.child(
            Button::new(if phase == UpdatePhase::Ready {
                "Restart & install"
            } else {
                "Review & update"
            })
            .variant(ButtonVariant::Submit)
            .icon(if phase == UpdatePhase::Ready {
                &icons::CHECK
            } else {
                &icons::ARROW_DOWN
            })
            .on_press(|s: &mut State, tx: &mut rune::Tx| {
                if s.update.phase == UpdatePhase::Ready {
                    s.install_update(tx);
                } else {
                    s.open_update_prompt();
                }
            })
            .build(k)
            .key("about-update-show"),
        );
    }
    actions = actions.child(
        Button::new(if phase == UpdatePhase::Checking {
            "Checking…"
        } else {
            "Check for updates"
        })
        .variant(ButtonVariant::Outline)
        .icon(&icons::REFRESH)
        .disabled(phase.busy() || phase == UpdatePhase::Ready)
        .on_press(|s: &mut State| s.check_for_updates())
        .build(k)
        .key("about-update-check"),
    );
    card = card.child(actions);

    let mut footer = row().w_full().gap(10.0).center_y().child(el().grow(1.0));
    if matches!(
        phase,
        UpdatePhase::Available | UpdatePhase::Ready | UpdatePhase::Error | UpdatePhase::UpToDate
    ) {
        let url = s
            .update
            .release
            .as_ref()
            .map(|release| release.html_url.trim())
            .filter(|url| !url.is_empty())
            .unwrap_or(crate::updater::RELEASES_PAGE_URL)
            .to_string();
        footer = footer.child(
            Button::new("Open release page")
                .variant(ButtonVariant::GhostFaint)
                .control_size(ControlSize::Small)
                .icon(&icons::EXTERNAL)
                .on_press(move |_: &mut State, tx: &mut rune::Tx| open_external(tx, &url))
                .build(k)
                .key("about-update-release"),
        );
    }
    card = card.child(footer);
    card
}

fn diagnostics_card(s: &State, k: &Kit) -> El {
    let azure = if s.ready() {
        "Connected".to_string()
    } else if s.auth_method == AuthMethod::Pat {
        "Personal access token needed".to_string()
    } else if !s.env.installed {
        "Azure CLI not found".to_string()
    } else {
        "Sign-in needed".to_string()
    };
    let verified = s
        .env_checked_at
        .as_deref()
        .map(|at| format!("Last checked {}", relative_time(at)))
        .unwrap_or_else(|| "Not checked yet".to_string());
    let jira = if s.jira.enabled {
        if s.jira_token.is_some() {
            "On, token saved"
        } else {
            "On, token not loaded"
        }
    } else {
        "Off"
    };
    let release_tracker = if s.release_tracker_base.is_empty() {
        "Not configured"
    } else {
        "Configured"
    };
    section_card(k)
        .w_full()
        .key("about-diagnostics")
        .gap(6.0)
        .child(info_row(k, "Azure DevOps", &azure))
        .child(info_row(k, "Checked", &verified))
        .child(info_row(k, "Jira", jira))
        .child(info_row(k, "ReleaseTracker", release_tracker))
        .child(info_row(
            k,
            "Cache",
            &format!(
                "{} response{}, {}",
                s.cache_stats.entries,
                if s.cache_stats.entries == 1 { "" } else { "s" },
                cache_size(s.cache_stats.bytes)
            ),
        ))
}

fn info_row(k: &Kit, label: &str, value: &str) -> El {
    row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(text(label).font(k.ty.small).color(k.c.text_faint).w(110.0))
        .child(selectable_text(
            k,
            text(value)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .grow(1.0)
                .wrap_anywhere(),
        ))
}

fn search_miss_body(s: &State, k: &Kit, matching: &[SettingsCategory], query: &str) -> El {
    let mut card = section_card(k)
        .w_full()
        .key("settings-search-miss")
        .gap(8.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(9.0)
                .child(icon(&icons::SEARCH, 18.0).color(k.c.icon_muted))
                .child(
                    text(format!(
                        "No settings in {} match “{}”",
                        s.settings_category.label(),
                        query
                    ))
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap()
                    .key("settings-search-miss-title"),
                )
                .child(
                    text_action(k, "Clear search", k.c.text_accent, |s: &mut State| {
                        s.settings_search = TextEdit::default();
                    })
                    .key("settings-search-clear"),
                ),
        );
    if matching.is_empty() {
        return col().w_full().gap(14.0).child(card);
    }
    let summary = if matching.len() == 1 {
        "1 other category matches.".to_string()
    } else {
        format!("{} other categories match.", matching.len())
    };
    card = card
        .child(
            text(summary)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .wrap_anywhere(),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .flex_wrap()
                .children(matching.iter().map(|category| {
                    let category = *category;
                    Button::new(category.label())
                        .variant(ButtonVariant::Outline)
                        .on_press(move |s: &mut State| s.open_settings_category(category))
                        .build(k)
                        .key(format!("settings-search-hit-{}", category.slug()))
                })),
        );
    col().w_full().gap(14.0).child(card)
}

fn links_settings(s: &State, k: &Kit) -> El {
    col()
        .w_full()
        .key("deep-links-policy")
        .gap(14.0)
        .child(section_label(k, "Links from other apps"))
        .child(deep_links_card(s, k))
}

fn deep_links_card(s: &State, k: &Kit) -> El {
    if cfg!(windows) {
        return windows_deep_links_card(s, k);
    }
    let mut card = section_card(k).w_full().key("deep-links").gap(10.0);
    card = card.child(
        row()
            .w_full()
            .center_y()
            .gap(10.0)
            .child(
                brand_title(k, &icons::AZURE_DEVOPS, "Open Azure DevOps links in DevBridge")
                    .help("Open Azure DevOps pull request, pipeline run and repository links clicked in Teams, Slack or Mail in DevBridge.")
                    .grow(1.0),
            )
            .child(
                Switch::new(s.deep_links.enabled)
                    .label("Open Azure DevOps links in DevBridge")
                    .hide_label()
                    .disabled(s.deep_links.busy)
                    .on_toggle(|s: &mut State| {
                        if s.deep_links.enabled {
                            s.disable_deep_links();
                        } else {
                            s.begin_deep_link_setup();
                        }
                    })
                    .build(k)
                    .key("deep-links-switch"),
            ),
    );

    if s.deep_links.confirm {
        let finicky_installed = s
            .deep_links
            .status
            .as_ref()
            .is_some_and(|status| status.finicky_app.is_some());
        let fallback_name = s
            .deep_links
            .status
            .as_ref()
            .filter(|status| !status.finicky_default)
            .map(|status| status.default_browser_name.clone())
            .unwrap_or_else(|| "your normal browser".into());
        let (title, body, action) = if finicky_installed {
            (
                "Set up DevBridge link routing",
                format!(
                    "DevBridge will update its Finicky config and open Finicky. Make Finicky the default browser; other links keep opening in {fallback_name}."
                ),
                "Enable routing",
            )
        } else {
            (
                "Finicky will be installed",
                format!(
                    "DevBridge will install Finicky with Homebrew, add its config and open Finicky. Make Finicky the default browser; other links keep opening in {fallback_name}."
                ),
                "Install Finicky & enable",
            )
        };
        card = card.child(divider(k));
        card = card.child(banner(k, Tone::Warning, title, &body, None).key("deep-links-confirm"));
        card = card.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    Button::new(action)
                        .variant(ButtonVariant::Submit)
                        .icon(&icons::CHECK)
                        .on_press(|s: &mut State| s.confirm_deep_link_setup())
                        .build(k)
                        .key("deep-links-install"),
                )
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::GhostMuted)
                        .on_press(|s: &mut State| s.cancel_deep_link_setup())
                        .build(k)
                        .key("deep-links-cancel"),
                )
                .child(el().grow(1.0)),
        );
    }

    if s.deep_links.busy {
        card = card.child(
            row()
                .key("deep-links-busy")
                .w_full()
                .gap(9.0)
                .center_y()
                .child(Spinner::new().size(14.0).color(k.c.icon_accent).build(k))
                .child(
                    text(if s.deep_links.enabled {
                        "Disabling link routing…"
                    } else {
                        "Installing Finicky… This can take a few minutes."
                    })
                    .font(k.ty.ui)
                    .color(k.c.text_muted),
                ),
        );
    }

    if let Some((ok, message)) = &s.deep_links.notice {
        card = card.child(if *ok {
            banner(k, Tone::Success, "Link routing", message, None)
        } else {
            banner(k, Tone::Danger, "Link routing", message, None)
        });
    }

    if let Some(status) = &s.deep_links.status {
        card = card.child(divider(k));
        let finicky_installed = status.finicky_app.is_some();
        let finicky_value = status
            .finicky_app
            .as_deref()
            .map(pretty_path)
            .unwrap_or_else(|| "Not installed".into());
        card = card.child(link_status_row(
            k,
            "Finicky",
            &finicky_value,
            if finicky_installed {
                "Installed"
            } else {
                "Needs setup"
            },
            finicky_installed,
            if finicky_installed {
                ""
            } else {
                "Enable link routing to install Finicky."
            },
            "deep-links-status-finicky",
        ));
        let default_ok =
            status.finicky_default || (!s.deep_links.enabled && status.default_browser.is_some());
        card = card.child(link_status_row(
            k,
            "Default browser",
            &status.default_browser_name,
            if default_ok { "Default" } else { "Needs setup" },
            default_ok,
            if default_ok {
                ""
            } else {
                "Open Finicky and make it the default browser, then press Recheck."
            },
            "deep-links-status-default",
        ));
        let config_ok = matches!(
            status.config_state,
            ConfigState::Managed | ConfigState::UserConfigured
        );
        let config_value = status
            .config_path
            .as_deref()
            .map(pretty_path)
            .unwrap_or_else(|| "No file yet".into());
        let config_help = match status.config_state {
            ConfigState::Missing => "Enable link routing to create the DevBridge Finicky config.",
            ConfigState::UserOther => {
                "Merge the DevBridge rules into your existing Finicky config, or move it aside and enable routing again."
            }
            ConfigState::Managed | ConfigState::UserConfigured => "",
        };
        card = card.child(link_status_row(
            k,
            "Finicky config",
            &config_value,
            status.config_state.label(),
            config_ok,
            config_help,
            "deep-links-status-config",
        ));

        if s.deep_links.enabled && !status.finicky_default {
            card = card.child(
                banner(
                    k,
                    Tone::Warning,
                    "Finicky is not the default browser yet",
                    "Open Finicky and approve its prompt, or choose Finicky in System Settings → Desktop & Dock → Default web browser. Then press Recheck.",
                    None,
                )
                .key("deep-links-default-warning"),
            );
            card = card.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        Button::new("Open Finicky")
                            .variant(ButtonVariant::Outline)
                            .icon(&icons::EXTERNAL)
                            .disabled(status.finicky_app.is_none())
                            .on_press(|s: &mut State| s.open_finicky())
                            .build(k)
                            .key("deep-links-open-finicky"),
                    )
                    .child(
                        Button::new("Recheck")
                            .variant(ButtonVariant::GhostMuted)
                            .icon(&icons::REFRESH)
                            .disabled(s.deep_links.checking)
                            .on_press(|s: &mut State| s.recheck_deep_links())
                            .build(k)
                            .key("deep-links-recheck"),
                    )
                    .child(el().grow(1.0)),
            );
        }

        if status.config_state == ConfigState::UserOther {
            card = card.child(
                banner(
                    k,
                    Tone::Warning,
                    "~/.finicky.js already exists",
                    "DevBridge did not change it. Enable routing to generate the rules to copy, or move your config aside and enable routing again.",
                    None,
                )
                .key("deep-links-user-config"),
            );
            if s.deep_links.snippet.is_some() {
                card = card.child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            CopyButton::on_press_tx(|s: &mut State, tx: &mut rune::Tx| {
                                if let Some(snippet) = s.deep_links.snippet.clone() {
                                    s.copy_text(Some("deep-links-copy-config"), &snippet, None, tx);
                                }
                            })
                            .copied(s.copy_copied("deep-links-copy-config"))
                            .icon(&icons::COPY)
                            .show_label(true)
                            .label("Copy DevBridge config")
                            .copied_label("Copied")
                            .variant(ButtonVariant::Outline)
                            .build(k)
                            .key("deep-links-copy-config"),
                        )
                        .child(el().grow(1.0)),
                );
            }
        }

        if status.finicky_app.is_none() && status.brew.is_none() {
            card = card.child(
                banner(
                    k,
                    Tone::Warning,
                    "Homebrew is required",
                    "Finicky is installed with Homebrew. Install it from brew.sh, then press Recheck.",
                    Some(
                        Button::new("Open brew.sh")
                            .variant(ButtonVariant::Outline)
                            .icon(&icons::EXTERNAL)
                            .on_press(|_: &mut State, tx: &mut rune::Tx| {
                                open_external(tx, "https://brew.sh");
                            })
                            .build(k)
                            .key("deep-links-open-brew"),
                    ),
                )
                .key("deep-links-homebrew"),
            );
        }

        if s.deep_links.enabled
            && (status.finicky_app.is_none()
                || matches!(
                    status.config_state,
                    ConfigState::Missing | ConfigState::UserOther
                ))
        {
            card = card.child(
                banner(
                    k,
                    Tone::Danger,
                    "Link routing needs attention",
                    "Finicky or its DevBridge config is missing. Run the setup again to repair it.",
                    Some(
                        Button::new("Reconfigure")
                            .variant(ButtonVariant::Submit)
                            .on_press(|s: &mut State| s.begin_deep_link_setup())
                            .build(k)
                            .key("deep-links-reconfigure"),
                    ),
                )
                .key("deep-links-needs-attention"),
            );
        }

        if s.deep_links.enabled {
            let fallback = s
                .deep_links
                .fallback_browser
                .as_deref()
                .map(crate::deep_links::browser_name)
                .unwrap_or_else(|| "your browser".into());
            card = card.child(
                text(format!("Everything else opens in {fallback}."))
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .w_full()
                    .wrap(),
            );
        }
    } else if s.deep_links.checking {
        card = card.child(
            row()
                .w_full()
                .gap(9.0)
                .center_y()
                .child(Spinner::new().size(14.0).build(k))
                .child(
                    text("Checking link routing…")
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        );
    } else if !s.deep_links.enabled && !s.deep_links.confirm {
        card = card.child(
            text("Off. Links open in your default browser.")
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }

    card
}

fn windows_deep_links_card(s: &State, k: &Kit) -> El {
    let mut card = section_card(k).w_full().key("deep-links").gap(10.0);
    card = card.child(
        row()
            .w_full()
            .center_y()
            .gap(10.0)
            .child(
                brand_title(k, &icons::AZURE_DEVOPS, "Open Azure DevOps links in DevBridge")
                    .help("Open Azure DevOps pull request, pipeline run and repository links clicked in Teams, Slack or Mail in DevBridge.")
                    .grow(1.0),
            )
            .child(
                Switch::new(s.deep_links.enabled)
                    .label("Open Azure DevOps links in DevBridge")
                    .hide_label()
                    .disabled(s.deep_links.busy || s.deep_links.installing)
                    .on_toggle(|s: &mut State| {
                        if s.deep_links.enabled {
                            s.disable_deep_links();
                        } else {
                            s.begin_deep_link_setup();
                        }
                    })
                    .build(k)
                    .key("deep-links-switch"),
            ),
    );

    if s.deep_links.confirm {
        let picker_installed = s
            .deep_links
            .status
            .as_ref()
            .is_some_and(|status| status.browser_picker.is_some());
        let picker_managed = s
            .deep_links
            .status
            .as_ref()
            .is_some_and(|status| status.browser_picker_managed);
        let (title, body, action) = if picker_installed && picker_managed {
            (
                "Set up DevBridge link routing",
                "DevBridge will add itself and the Azure DevOps rule to Browser Picker, set your previous browser as the fallback, register devbridge:// and open Browser Picker. Then make Browser Picker the default.",
                "Configure & enable",
            )
        } else if picker_installed {
            (
                "Set up DevBridge link routing",
                "DevBridge will register devbridge:// and open Browser Picker. Add DevBridge as a browser and add the DevBridge link rule, then make Browser Picker the default.",
                "Register links",
            )
        } else {
            (
                "Browser Picker will be installed",
                "DevBridge will install portable Browser Picker for your Windows user, add DevBridge and the Azure DevOps rule, set your previous browser as the fallback, register devbridge:// and open it. Then make Browser Picker the default.",
                "Install & configure",
            )
        };
        card = card.child(divider(k));
        card = card.child(banner(k, Tone::Warning, title, body, None).key("deep-links-confirm"));
        card = card.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    Button::new(action)
                        .variant(ButtonVariant::Submit)
                        .icon(&icons::CHECK)
                        .on_press(|s: &mut State| s.confirm_deep_link_setup())
                        .build(k)
                        .key("deep-links-install"),
                )
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::GhostMuted)
                        .on_press(|s: &mut State| s.cancel_deep_link_setup())
                        .build(k)
                        .key("deep-links-cancel"),
                )
                .child(el().grow(1.0)),
        );
    }

    if s.deep_links.installing {
        card = card.child(
            row()
                .key("deep-links-busy")
                .w_full()
                .gap(9.0)
                .center_y()
                .child(Spinner::new().size(14.0).color(k.c.icon_accent).build(k))
                .child(
                    text("Installing Browser Picker… This can take a few minutes.")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                ),
        );
    } else if s.deep_links.busy {
        let picker_installed = s
            .deep_links
            .status
            .as_ref()
            .is_some_and(|status| status.browser_picker.is_some());
        card = card.child(
            row()
                .key("deep-links-busy")
                .w_full()
                .gap(9.0)
                .center_y()
                .child(Spinner::new().size(14.0).color(k.c.icon_accent).build(k))
                .child(
                    text(if s.deep_links.enabled {
                        "Removing the devbridge:// scheme…"
                    } else if picker_installed {
                        "Registering devbridge:// and opening Browser Picker…"
                    } else {
                        "Installing Browser Picker… This can take a few minutes."
                    })
                    .font(k.ty.ui)
                    .color(k.c.text_muted),
                ),
        );
    }

    if let Some((ok, message)) = &s.deep_links.notice {
        card = card.child(if *ok {
            banner(k, Tone::Success, "Link routing", message, None)
        } else {
            banner(k, Tone::Danger, "Link routing", message, None)
        });
    }

    if let Some(status) = &s.deep_links.status {
        card = card.child(divider(k));
        card = card.child(link_status_row(
            k,
            "devbridge://",
            if status.scheme_registered {
                "DevBridge link handler"
            } else {
                "Not registered"
            },
            if status.scheme_registered {
                "Registered"
            } else {
                "Needs setup"
            },
            status.scheme_registered,
            if status.scheme_registered {
                ""
            } else {
                "Run the setup again or press Recheck to register the devbridge:// scheme."
            },
            "deep-links-status-scheme",
        ));
        let picker_value = status
            .browser_picker
            .as_deref()
            .map(pretty_path)
            .unwrap_or_else(|| "Not installed".into());
        card = card.child(link_status_row(
            k,
            "Browser Picker",
            &picker_value,
            if status.browser_picker.is_some() {
                "Installed"
            } else {
                "Needs setup"
            },
            status.browser_picker.is_some(),
            if status.browser_picker.is_some() {
                ""
            } else {
                "Install Browser Picker to route dev.azure.com links to DevBridge."
            },
            "deep-links-status-browser-picker",
        ));
        if status.browser_picker_managed {
            card = card.child(link_status_row(
                k,
                "DevBridge setup",
                if status.browser_picker_configured {
                    "Browser and Azure DevOps rule configured"
                } else {
                    "Browser Picker rules not configured"
                },
                if status.browser_picker_configured {
                    "Configured"
                } else {
                    "Needs setup"
                },
                status.browser_picker_configured,
                if status.browser_picker_configured {
                    ""
                } else {
                    "Configure Browser Picker with the DevBridge browser and rule."
                },
                "deep-links-status-configured",
            ));
        }
        if let Some(fallback) = &status.browser_picker_fallback {
            card = card.child(link_status_row(
                k,
                "Fallback browser",
                fallback,
                "Fallback",
                true,
                "",
                "deep-links-status-fallback",
            ));
        }
        card = card.child(link_status_row(
            k,
            "Default browser",
            &status.default_browser_name,
            if status.browser_picker_default {
                "Default"
            } else {
                "Needs setup"
            },
            status.browser_picker_default,
            if status.browser_picker_default {
                ""
            } else {
                "Make Browser Picker the default browser, then press Recheck."
            },
            "deep-links-status-default",
        ));

        if status.browser_picker.is_none() {
            card = card.child(
                banner(
                    k,
                    Tone::Warning,
                    "Browser Picker is not installed",
                    "Browser Picker routes dev.azure.com links to DevBridge while every other link keeps opening in your normal browser.",
                    None,
                )
                .key("deep-links-browser-picker-missing"),
            );
            card = card.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        Button::new("Install Browser Picker")
                            .variant(ButtonVariant::Submit)
                            .icon(&icons::PLUS)
                            .disabled(s.deep_links.installing || s.deep_links.busy)
                            .on_press(|s: &mut State| s.install_browser_picker())
                            .build(k)
                            .key("deep-links-install-browser-picker"),
                    )
                    .child(
                        Button::new("Get Browser Picker")
                            .variant(ButtonVariant::Outline)
                            .icon(&icons::EXTERNAL)
                            .on_press(|_: &mut State, tx: &mut rune::Tx| {
                                open_external(tx, crate::deep_links::BROWSER_PICKER_URL);
                            })
                            .build(k)
                            .key("deep-links-open-browser-picker-page"),
                    )
                    .child(
                        Button::new("Recheck")
                            .variant(ButtonVariant::GhostMuted)
                            .icon(&icons::REFRESH)
                            .disabled(s.deep_links.checking)
                            .on_press(|s: &mut State| s.recheck_deep_links())
                            .build(k)
                            .key("deep-links-recheck"),
                    )
                    .child(el().grow(1.0)),
            );
        } else {
            if !status.browser_picker_default {
                card = card.child(
                    banner(
                        k,
                        Tone::Warning,
                        "Set Browser Picker as default",
                        "Windows only lets you change the default in Settings. Choose Browser Picker for http and https, then press Recheck.",
                        Some(
                            Button::new("Open default apps")
                                .variant(ButtonVariant::Outline)
                                .icon(&icons::EXTERNAL)
                                .on_press(|s: &mut State| s.open_default_apps_settings())
                                .build(k)
                                .key("deep-links-open-default-apps"),
                        ),
                    )
                    .key("deep-links-default-warning"),
                );
            }
            if status.browser_picker_configured {
                let fallback = if status.browser_picker_fallback.is_none() {
                    " Choose a fallback browser in Behaviour."
                } else {
                    ""
                };
                card = card.child(
                    text(format!(
                        "Browser Picker is configured.{fallback}{}",
                        if status.browser_picker_default {
                            " Link routing is ready."
                        } else {
                            " Make Browser Picker the default browser."
                        }
                    ))
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .w_full()
                    .wrap_anywhere(),
                );
            } else {
                if status.browser_picker_managed {
                    card = card.child(
                        text("Enabling link routing configures Browser Picker automatically, or follow the steps below.")
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .w_full()
                            .wrap_anywhere(),
                    );
                }
                card = card.child(
                    text(if status.browser_picker_default {
                        "1. In Browser Picker → Browsers, add a browser and paste the program path below. 2. In Defaults, add a Regex rule for DevBridge with the pattern below. 3. In Behaviour, enable defaults when the browser is not running and choose your previous browser as the fallback."
                    } else {
                        "1. In Browser Picker → Browsers, add a browser and paste the program path below. 2. In Defaults, add a Regex rule for DevBridge with the pattern below. 3. In Behaviour, enable defaults when the browser is not running and choose your previous browser as the fallback. 4. Make Browser Picker the default browser."
                    })
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .w_full()
                        .wrap_anywhere(),
                );
                if let Some(command) = crate::deep_links::browser_picker_command() {
                    card = card.child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .center_y()
                            .child(
                                text(command)
                                    .font(k.ty.small)
                                    .color(k.c.text_faint)
                                    .grow(1.0)
                                    .wrap_anywhere(),
                            )
                            .child(
                                CopyButton::on_press_tx(|s: &mut State, tx: &mut rune::Tx| {
                                    if let Some(command) =
                                        crate::deep_links::browser_picker_command()
                                    {
                                        s.copy_text(
                                            Some("deep-links-copy-command"),
                                            &command,
                                            None,
                                            tx,
                                        );
                                    }
                                })
                                .copied(s.copy_copied("deep-links-copy-command"))
                                .icon(&icons::COPY)
                                .show_label(true)
                                .label("Copy program path")
                                .copied_label("Copied")
                                .variant(ButtonVariant::Outline)
                                .build(k)
                                .key("deep-links-copy-command"),
                            ),
                    );
                }
                card = card.child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .child(
                            text("Regex rule pattern")
                                .font(k.ty.small)
                                .color(k.c.text_faint),
                        )
                        .child(
                            row()
                                .w_full()
                                .gap(8.0)
                                .center_y()
                                .child(
                                    text(crate::deep_links::BROWSER_PICKER_RULE)
                                        .font(k.ty.small)
                                        .color(k.c.text_faint)
                                        .grow(1.0)
                                        .wrap_anywhere()
                                        .selectable(true),
                                )
                                .child(
                                    CopyButton::on_press_tx(|s: &mut State, tx: &mut rune::Tx| {
                                        s.copy_text(
                                            Some("deep-links-copy-rule"),
                                            crate::deep_links::BROWSER_PICKER_RULE,
                                            None,
                                            tx,
                                        );
                                    })
                                    .copied(s.copy_copied("deep-links-copy-rule"))
                                    .icon(&icons::COPY)
                                    .show_label(true)
                                    .label("Copy rule")
                                    .copied_label("Copied")
                                    .variant(ButtonVariant::Outline)
                                    .build(k)
                                    .key("deep-links-copy-rule"),
                                ),
                        ),
                );
            }
            let mut actions = row().w_full().gap(8.0).center_y();
            if status.browser_picker_managed && !status.browser_picker_configured {
                actions = actions.child(
                    Button::new("Configure automatically")
                        .variant(ButtonVariant::Submit)
                        .icon(&icons::CHECK)
                        .disabled(s.deep_links.busy || s.deep_links.installing)
                        .on_press(|s: &mut State| s.enable_deep_links())
                        .build(k)
                        .key("deep-links-configure"),
                );
            }
            actions = actions
                .child(
                    Button::new("Open Browser Picker")
                        .variant(ButtonVariant::Outline)
                        .icon(&icons::EXTERNAL)
                        .disabled(status.browser_picker.is_none())
                        .on_press(|s: &mut State| s.open_browser_picker())
                        .build(k)
                        .key("deep-links-open-browser-picker"),
                )
                .child(
                    Button::new("Recheck")
                        .variant(ButtonVariant::GhostMuted)
                        .icon(&icons::REFRESH)
                        .disabled(s.deep_links.checking)
                        .on_press(|s: &mut State| s.recheck_deep_links())
                        .build(k)
                        .key("deep-links-recheck"),
                )
                .child(el().grow(1.0));
            card = card.child(actions);
        }

        if s.deep_links.enabled && !status.scheme_registered {
            card = card.child(
                banner(
                    k,
                    Tone::Warning,
                    "devbridge:// is not registered",
                    "Links cannot open DevBridge yet. Run the setup again or press Recheck.",
                    Some(
                        Button::new("Reconfigure")
                            .variant(ButtonVariant::Submit)
                            .on_press(|s: &mut State| s.begin_deep_link_setup())
                            .build(k)
                            .key("deep-links-reconfigure"),
                    ),
                )
                .key("deep-links-scheme-warning"),
            );
        }

        if s.deep_links.enabled {
            card = card.child(
                text("Everything else keeps opening in your normal browser.")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .w_full()
                    .wrap(),
            );
        }
    } else if s.deep_links.checking {
        card = card.child(
            row()
                .w_full()
                .gap(9.0)
                .center_y()
                .child(Spinner::new().size(14.0).build(k))
                .child(
                    text("Checking the devbridge:// scheme and Browser Picker…")
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        );
    } else if !s.deep_links.enabled && !s.deep_links.confirm {
        card = card.child(
            text("Off. Links open in your default browser.")
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }

    card
}

fn pretty_path(path: &std::path::Path) -> String {
    if let Some(home) = std::env::var_os("HOME")
        && let Ok(rest) = path.strip_prefix(&home)
    {
        return format!("~/{}", rest.display());
    }
    for (variable, label) in [
        ("LOCALAPPDATA", "%LOCALAPPDATA%"),
        ("APPDATA", "%APPDATA%"),
        ("ProgramFiles", "%ProgramFiles%"),
    ] {
        if let Some(root) = std::env::var_os(variable)
            && let Ok(rest) = path.strip_prefix(&root)
        {
            return format!("{label}\\{}", rest.display());
        }
    }
    // Fixtures and moved profiles can point at another user's home directory; keep the
    // machine-specific account out of the status row.
    let raw = path.display().to_string();
    for prefix in ["/Users/", "/home/", "C:\\Users\\"] {
        if let Some(rest) = raw.strip_prefix(prefix)
            && let Some((_, tail)) = rest.split_once(['/', '\\'])
        {
            return format!("~/{}", tail.replace('\\', "/"));
        }
    }
    raw
}

fn divider_vertical(k: &Kit) -> El {
    el().w(1.0).h_full().fill(k.c.border_muted)
}

fn release_tracker(s: &State, k: &Kit) -> El {
    let configured = !s.release_tracker_base.trim().is_empty();
    let mut card = section_card(k)
        .w_full()
        .key("release-tracker-settings")
        .gap(8.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    brand_title(k, &icons::RELEASE_TRACKER, "ReleaseTracker")
                        .help("Platform release evidence for the Releases tab.")
                        .grow(1.0),
                )
                .child(status_marker(
                    k,
                    if configured {
                        "Configured"
                    } else {
                        "Not configured"
                    },
                    if configured {
                        Tone::Success
                    } else {
                        Tone::Warning
                    },
                )),
        );
    card = card.child(
        Field::new()
            .label("ReleaseTracker URL")
            .control(
                TextInput::new(&s.release_tracker_url)
                    .label("ReleaseTracker URL")
                    .placeholder(crate::release_tracker::DEFAULT_BASE_URL)
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.release_tracker_url)
                    .build(k)
                    .key("release-tracker-url")
                    .help("Base URL only. No credentials are stored."),
            )
            .build(k),
    );
    card = card.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(
                Button::new("Save URL")
                    .variant(ButtonVariant::Submit)
                    .icon(&icons::CHECK)
                    .on_press(|s: &mut State| s.save_release_tracker())
                    .build(k)
                    .key("release-tracker-save"),
            )
            .child(
                Button::new(if s.release_tracker_checking {
                    "Testing…"
                } else {
                    "Test connection"
                })
                .variant(ButtonVariant::Outline)
                .icon(&icons::REFRESH)
                .disabled(s.release_tracker_checking || !configured)
                .on_press(|s: &mut State| s.test_release_tracker())
                .build(k)
                .key("release-tracker-test"),
            )
            .child(if s.release_tracker_checking {
                Spinner::new().size(14.0).build(k)
            } else {
                el()
            })
            .child(el().grow(1.0)),
    );
    if let Some(verified) = &s.release_tracker_verified_at {
        card = card.child(
            text(format!("Last verified {}", relative_time(verified)))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key("release-tracker-verified"),
        );
    }
    if let Some((ok, message)) = &s.release_tracker_status {
        card = card.child(if *ok {
            banner(k, Tone::Success, "ReleaseTracker", message, None)
        } else {
            banner(k, Tone::Danger, "ReleaseTracker", message, None)
        });
    }
    card
}

fn local_cache(s: &State, k: &Kit) -> El {
    let stats = s.cache_stats;
    let mut card = section_card(k).w_full().key("local-cache").gap(8.0).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(card_title(k, "Local cache").grow(1.0))
            .child(
                text(format!(
                    "{} response{}, {}",
                    stats.entries,
                    if stats.entries == 1 { "" } else { "s" },
                    cache_size(stats.bytes)
                ))
                .font(k.ty.small)
                .color(k.c.text_faint),
            ),
    );
    card = card.child(
        row()
            .w_full()
            .child(
                Button::new("Clear cache")
                    .variant(ButtonVariant::Outline)
                    .icon(&icons::DELETE)
                    .disabled(stats.entries == 0 && s.snapshots.is_empty())
                    .on_press(|s: &mut State| s.clear_cached_data())
                    .help("Reloads the selected projects and keeps organizations, projects, repository selections, settings, pins and the stored token.")
                    .build(k),
            )
            .child(el().grow(1.0)),
    );
    card
}

fn cache_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let bytes = bytes as f64;
    if bytes >= MB {
        format!("{:.1} MB", bytes / MB)
    } else if bytes >= KB {
        format!("{:.0} KB", bytes / KB)
    } else {
        format!("{} B", bytes as u64)
    }
}

fn rest_connection(s: &State, k: &Kit) -> El {
    let (status, tone) = if s.ready() {
        ("Connected", Tone::Success)
    } else if s.auth_method == AuthMethod::Pat {
        ("Token needed", Tone::Warning)
    } else if !s.env.installed {
        ("Azure CLI not found", Tone::Warning)
    } else {
        ("Sign-in needed", Tone::Warning)
    };
    let mut card = section_card(k)
        .w_full()
        .key("rest-connection")
        .gap(8.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(brand_title(k, &icons::AZURE_DEVOPS, "Azure DevOps").grow(1.0))
                .child(status_marker(k, status, tone)),
        );

    let choices = [
        (AuthMethod::AzureCli, "settings-auth-azure-cli"),
        (AuthMethod::Pat, "settings-auth-pat"),
    ];
    let labels = [choices[0].0.label(), choices[1].0.label()];
    let selected = choices
        .iter()
        .position(|(method, _)| *method == s.auth_method);
    let mut methods = SegmentedControl::new(&labels, selected)
        .key("settings-auth-method")
        .label("Authentication method")
        .on_pick(move |s: &mut State, index, _| {
            if let Some((method, _)) = choices.get(index).copied() {
                s.set_auth_method(method);
            }
        });
    for (index, (_, key)) in choices.into_iter().enumerate() {
        methods = methods.segment_key(index, key);
    }
    card = card.child(settings_track(
        k,
        settings_small_segmented(k, methods, &labels),
    ));

    if s.auth_method == AuthMethod::AzureCli {
        card = cli_connection_actions(s, k, card);
    } else {
        card = pat_connection_actions(s, k, card);
    }

    if let Some(checked) = &s.env_checked_at {
        card = card.child(
            text(format!("Last checked {}", relative_time(checked)))
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    card
}

fn cli_connection_actions(s: &State, k: &Kit, mut card: El) -> El {
    card = card.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(
                text("Token kept in memory.")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .min_w(0.0)
                    .wrap()
                    .help("Not written to disk or logs."),
            )
            .child(el().grow(1.0))
            .child(if s.env_loading {
                Spinner::new().size(14.0).build(k)
            } else {
                Button::new("Recheck")
                    .variant(ButtonVariant::Outline)
                    .icon(&icons::REFRESH)
                    .on_press(|s: &mut State| s.recheck_environment())
                    .build(k)
                    .key("settings-recheck-connection")
            }),
    );
    if !s.ready() {
        card = card.child(
            text("Install the CLI and run `az login`, then Recheck.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap_anywhere(),
        );
    }
    if !s.env.installed {
        card = card.child(
            Button::new("Install guide")
                .variant(ButtonVariant::Outline)
                .icon(&icons::EXTERNAL)
                .on_press(|_: &mut State, tx: &mut rune::Tx| {
                    open_external(tx, azure_cli_install_url());
                })
                .build(k)
                .key("settings-cli-install-guide"),
        );
    }
    card
}

fn pat_connection_actions(s: &State, k: &Kit, mut card: El) -> El {
    card = card.child(pat_guidance(s, k));
    card = card.child(
        Field::new()
            .label("Personal access token")
            .control(
                TextInput::new(&s.pat)
                    .label("Personal access token")
                    .placeholder("Paste a token to replace the saved one")
                    .secure()
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.pat)
                    .build(k)
                    .key("settings-pat-input")
                    .help("Stored in the OS keychain. Leave blank to keep the saved token."),
            )
            .build(k),
    );

    let mut actions = row().w_full().gap(8.0).center_y().flex_wrap();
    actions = actions.child(
        Button::new(if s.pat_busy {
            "Saving…"
        } else {
            "Save & test"
        })
        .variant(ButtonVariant::Submit)
        .icon(&icons::CHECK)
        .disabled(s.pat_busy)
        .on_press(|s: &mut State| s.save_pat())
        .build(k)
        .key("settings-pat-save"),
    );
    if s.pat_busy {
        actions = actions.child(Spinner::new().size(14.0).build(k));
    }
    if s.pat_saved || s.env.logged_in {
        actions = actions.child(
            Button::new("Clear stored token")
                .variant(ButtonVariant::GhostMuted)
                .disabled(s.pat_busy)
                .on_press(|s: &mut State| s.clear_pat())
                .build(k)
                .key("settings-pat-clear"),
        );
    }
    card = card.child(actions);

    card = card.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(
                text("Token stored in the OS keychain.")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .min_w(0.0)
                    .wrap(),
            )
            .child(el().grow(1.0))
            .child(if s.env_loading {
                Spinner::new().size(14.0).build(k)
            } else {
                Button::new("Recheck")
                    .variant(ButtonVariant::Outline)
                    .icon(&icons::REFRESH)
                    .on_press(|s: &mut State| s.recheck_environment())
                    .build(k)
                    .key("settings-recheck-connection")
            }),
    );

    if let Some((ok, message)) = &s.pat_status {
        card = card.child(if *ok {
            banner(k, Tone::Success, "Personal access token", message, None)
        } else {
            banner(k, Tone::Danger, "Personal access token", message, None)
        });
    }
    card
}
