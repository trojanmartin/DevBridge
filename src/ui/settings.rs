//! Settings modal: general behaviour, connections, release scope, links, storage and about.

use rune::{El, ScrollSpec, TextEdit, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, CopyButton, Field, IconButton, IconButtonVariant, Kit,
    ScrollBar, Spinner, Switch, TextInput,
};

use super::components::*;
use super::overlays::modal_frame;
use super::setup::pat_guidance;
use crate::az_rest::AuthMethod;
use crate::deep_links::ConfigState;
use crate::icons;
use crate::model::relative_time;
use crate::state::{
    DiffContentMode, DiffLayout, SettingsCategory, StartupScreen, State, TextScaleChoice,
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
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text("Settings").font(subpage(k)).color(k.c.text_base))
                .child(
                    text("Appearance, connections, releases, links, storage and about.")
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate(),
                ),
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
            IconButton::new(&icons::CLOSE)
                .variant(IconButtonVariant::GhostMuted)
                .help("Close")
                .on_press(|s: &mut State| s.settings_open = false)
                .build(k),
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
                .min_h(46.0)
                .px(10.0)
                .py(7.0)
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
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(category.label())
                                .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                                .color(if selected {
                                    k.c.text_base
                                } else {
                                    k.c.text_muted
                                }),
                        )
                        .child(
                            text(category.description())
                                .font(k.ty.small)
                                .color(k.c.text_faint)
                                .truncate(),
                        ),
                ),
        );
        let key = format!("settings-cat-{}", category.slug());
        nav = nav.child(
            row.on_press(move |s: &mut State| s.open_settings_category(category))
                .key(key)
                .help(format!("Show {}", category.label())),
        );
    }
    if !query.is_empty() && matching.is_empty() {
        nav = nav.child(
            col()
                .key("settings-search-none-nav")
                .w_full()
                .padding(10.0)
                .gap(3.0)
                .child(
                    text("No matches")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                )
                .child(
                    text("Try another term.")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .w_full()
                        .wrap(),
                ),
        );
    }
    // Category search matches each term independently across labels, descriptions and keywords,
    // so paint every term rather than only the full phrase.
    let terms: Vec<&str> = query.split_whitespace().collect();
    highlight_filter_matches(nav, k, &terms, "filter-hit-settings")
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
        padded_card(k).w_full()
            .key("settings-appearance")
            .gap(10.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(10.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(card_title(k, "Theme"))
                            .child(
                                text("System follows the macOS appearance. The sidebar button and ⌘⇧L cycle the same three choices.")
                                    .font(k.ty.small)
                                    .color(k.c.text_muted)
                                    .w_full()
                                    .wrap_anywhere(),
                            ),
                    )
                    .child(auto_saved(k)),
            )
            .child(theme_choices(k, s.theme))
            .child(divider(k))
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(10.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(card_title(k, "Text size"))
                            .child(
                                text("Follow the system text size or choose a fixed percentage. Larger text grows rows and controls instead of clipping them.")
                                    .font(k.ty.small)
                                    .color(k.c.text_muted)
                                    .w_full()
                                    .wrap_anywhere(),
                            ),
                    )
                    .child(auto_saved(k)),
            )
            .child(text_scale_choices(k, s.text_scale)),
    );
    content = content.child(diff_defaults_section(s, k));

    content = content.child(section_label(k, "Startup"));
    content = content.child(
        padded_card(k).w_full()
            .key("settings-startup")
            .gap(10.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(10.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(card_title(k, "When DevBridge opens"))
                            .child(
                                text("Restore reopens the last screen, scope, repository and pull request. Open Dashboard always lands on the overview.")
                                    .font(k.ty.small)
                                    .color(k.c.text_muted)
                                    .w_full()
                                    .wrap_anywhere(),
                            ),
                    )
                    .child(auto_saved(k)),
            )
            .child(startup_choices(s, k)),
    );

    content = content.child(section_label(k, "Unread activity"));
    content = content.child(
        padded_card(k).w_full()
            .key("settings-unread")
            .gap(10.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(10.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(card_title(k, "Show unread markers"))
                            .child(
                                text("Mark pull requests New, Updated or Unread until they are opened. Hiding markers never marks anything read.")
                                    .font(k.ty.small)
                                    .color(k.c.text_muted)
                                    .w_full()
                                    .wrap_anywhere(),
                            ),
                    )
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(
                                Switch::new(s.show_unread_markers)
                                    .label("Show unread markers")
                                    .hide_label()
                                    .on_toggle(|s: &mut State| {
                                        s.set_show_unread_markers(!s.show_unread_markers)
                                    })
                                    .build(k)
                                    .key("settings-unread-switch"),
                            )
                            .child(auto_saved(k)),
                    ),
            ),
    );

    content
}

/// The remembered defaults for newly opened pull-request diffs. The diff viewer controls update
/// these too; this section edits the same preferences without changing the already open view.
fn diff_defaults_section(s: &State, k: &Kit) -> El {
    let card = padded_card(k)
        .w_full()
        .key("settings-diff-defaults")
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(card_title(k, "Remembered defaults"))
                        .child(
                            text("Every new or reopened pull-request diff starts with these choices. Changes made in the diff viewer are saved here too.")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap_anywhere(),
                        ),
                )
                .child(auto_saved(k)),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(card_title(k, "Default view"))
                        .child(
                            text("Show the unified diff or the whole file at the pull-request iteration.")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap_anywhere(),
                        ),
                )
                .child(diff_content_choices(s, k)),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(card_title(k, "Default layout"))
                        .child(
                            text("Show one code column or old and new side by side.")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap_anywhere(),
                        ),
                )
                .child(diff_layout_choices(s, k)),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(card_title(k, "Ignore whitespace-only changes"))
                        .child(
                            text("Start diffs with whitespace-only removed and added pairs hidden.")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap_anywhere(),
                        ),
                )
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
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(card_title(k, "Advance to the next unreviewed file"))
                        .child(
                            text("Marking the open file viewed selects the next file that still needs review.")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap_anywhere(),
                        ),
                )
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
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(card_title(k, "Wrap long lines"))
                        .child(
                            text("Wrap code to the pane width. Turn this off to scroll wide code horizontally instead.")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap_anywhere(),
                        ),
                )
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
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(card_title(k, "Hide viewed files"))
                        .child(
                            text("Omit files already marked viewed from the changed-file tree.")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap_anywhere(),
                        ),
                )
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
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(card_title(k, "Hide inline comments"))
                        .child(
                            text("Start diffs with inline comment cards and their gutter counts hidden.")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap_anywhere(),
                        ),
                )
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
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(card_title(k, "Inline comment filter"))
                        .child(
                            text("Show all inline threads, only unresolved threads, or threads you authored.")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap_anywhere(),
                        ),
                )
                .child(diff_thread_filter_choices(s, k)),
        );
    col()
        .w_full()
        .gap(14.0)
        .child(section_label(k, "Pull request diffs"))
        .child(card)
}

fn diff_thread_filter_choices(s: &State, k: &Kit) -> El {
    let mut group = segmented(k);
    for choice in crate::comments::PrThreadFilter::ALL {
        group = group.child(segment_button(
            k,
            choice.label(),
            s.diff_defaults.thread_filter == choice,
            format!("settings-diff-thread-filter-{}", choice.key()),
            move |s: &mut State| s.set_diff_default_thread_filter(choice),
        ));
    }
    group
}

fn diff_content_choices(s: &State, k: &Kit) -> El {
    let mut group = segmented(k);
    for (choice, label) in [
        (DiffContentMode::Diff, "Diff"),
        (DiffContentMode::File, "Whole file"),
    ] {
        group = group.child(segment_button(
            k,
            label,
            s.diff_defaults.content_mode == choice,
            format!("settings-diff-content-{}", choice.as_str()),
            move |s: &mut State| s.set_diff_default_content_mode(choice),
        ));
    }
    group
}

fn diff_layout_choices(s: &State, k: &Kit) -> El {
    let mut group = segmented(k);
    for (choice, label) in [
        (DiffLayout::Unified, "Unified"),
        (DiffLayout::SideBySide, "Split"),
    ] {
        group = group.child(segment_button(
            k,
            label,
            s.diff_defaults.layout == choice,
            format!("settings-diff-layout-{}", choice.as_str()),
            move |s: &mut State| s.set_diff_default_layout(choice),
        ));
    }
    group
}

fn theme_choices(k: &Kit, current: ThemeChoice) -> El {
    let mut group = segmented(k);
    for choice in [ThemeChoice::System, ThemeChoice::Light, ThemeChoice::Dark] {
        group = group.child(theme_segment(k, choice, current == choice));
    }
    group
}

fn theme_segment(k: &Kit, choice: ThemeChoice, selected: bool) -> El {
    let base = row()
        .h(k.text_size(28.0))
        .px(12.0)
        .center()
        .radius(k.radius.md)
        .fill(if selected {
            k.c.bg_base
        } else {
            rune::Color::TRANSPARENT
        })
        .border(
            1.0,
            if selected {
                k.c.border_base
            } else {
                rune::Color::TRANSPARENT
            },
        )
        .child(
            text(choice.label())
                .font(k.ty.ui_medium)
                .color(if selected {
                    k.c.text_base
                } else {
                    k.c.text_muted
                }),
        );
    k.interactive(base)
        .key(format!("settings-theme-{}", choice.as_str()))
        .on_press(move |s: &mut State, tx: &mut rune::Tx| s.set_theme(choice, tx))
        .help(format!("Use the {} theme", choice.label()))
}

fn text_scale_choices(k: &Kit, current: TextScaleChoice) -> El {
    let mut group = segmented(k).key("settings-text-scale");
    for choice in TextScaleChoice::ALL {
        group = group.child(text_scale_segment(k, choice, current == choice));
    }
    group
}

fn text_scale_segment(k: &Kit, choice: TextScaleChoice, selected: bool) -> El {
    let base = row()
        .h(k.text_size(28.0))
        .px(12.0)
        .center()
        .radius(k.radius.md)
        .fill(if selected {
            k.c.bg_base
        } else {
            rune::Color::TRANSPARENT
        })
        .border(
            1.0,
            if selected {
                k.c.border_base
            } else {
                rune::Color::TRANSPARENT
            },
        )
        .child(
            text(choice.label())
                .font(k.ty.ui_medium)
                .color(if selected {
                    k.c.text_base
                } else {
                    k.c.text_muted
                }),
        );
    k.interactive(base)
        .key(format!("settings-text-scale-{}", choice.as_str()))
        .on_press(move |s: &mut State| s.set_text_scale(choice))
        .help(choice.description())
}

fn startup_choices(s: &State, k: &Kit) -> El {
    let mut group = segmented(k);
    for choice in [StartupScreen::Restore, StartupScreen::Dashboard] {
        group = group.child(segment_button(
            k,
            choice.label(),
            s.startup_screen == choice,
            format!("settings-startup-{}", choice.as_str()),
            move |s: &mut State| s.set_startup_screen(choice),
        ));
    }
    group
}

fn auto_saved(k: &Kit) -> El {
    row()
        .gap(4.0)
        .center_y()
        .child(icon(&icons::CHECK, 11.0).color(k.c.success.fg))
        .child(text("Auto-saved").font(k.ty.small).color(k.c.text_faint))
}

fn connection_settings(s: &State, k: &Kit) -> El {
    let mut content = col().w_full().gap(14.0);
    content = content.child(section_label(k, "Azure DevOps"));
    content = content.child(rest_connection(s, k));
    content = content.child(section_label(k, "Jira · linked issues"));
    content = content.child(jira_settings(s, k));
    content
}

fn jira_settings(s: &State, k: &Kit) -> El {
    let (status, tone) = jira_status(s);
    let mut card = padded_card(k).w_full().key("jira-connection").gap(10.0);
    card = card.child(
        row()
            .w_full()
            .center_y()
            .gap(10.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(card_title(k, "Jira"))
                            .child(badge(k, status, tone)),
                    )
                    .child(
                        text("Show PROJ-1234 style issues found in PR titles and branches, and link or create issues from the PR overview.")
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .w_full()
                            .wrap_anywhere(),
                    ),
            )
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        Switch::new(s.jira.enabled)
                            .label("Enable Jira integration")
                            .hide_label()
                            .on_toggle(|s: &mut State| s.set_jira_enabled(!s.jira.enabled))
                            .build(k)
                            .key("jira-enabled-switch"),
                    )
                    .child(auto_saved(k)),
            ),
    );

    if s.jira.enabled {
        card = card.child(
            Field::new()
                .label("Jira site URL")
                .suffix("Stored in SQLite. HTTPS only, for example https://company.atlassian.net")
                .control(
                    TextInput::new(&s.jira.base_url)
                        .label("Jira site URL")
                        .placeholder("https://company.atlassian.net")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.jira.base_url)
                        .build(k),
                )
                .build(k),
        );
        card = card.child(
            Field::new()
                .label("Jira account email")
                .suffix("Stored in SQLite. Used as the Basic auth username and token key.")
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
                .suffix("Stored in SQLite. Optional comma-separated keys such as PROJ, ABC. Limits issue detection to these projects.")
                .control(
                    TextInput::new(&s.jira.projects)
                        .label("Jira project keys")
                        .placeholder("PROJ, ABC")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.jira.projects)
                        .build(k),
                )
                .build(k),
        );
        card = card.child(
            Field::new()
                .label("Jira API token")
                .suffix("Stored only in the OS keychain (macOS Keychain, Windows Credential Manager or Secret Service), never in SQLite. Leave blank to keep the saved token.")
                .control(
                    TextInput::new(&s.jira.token)
                        .label("Jira API token")
                        .placeholder("Paste a token to replace the saved one")
                        .secure()
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.jira.token)
                        .build(k),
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
        actions = actions.child(
            text("Explicit save only.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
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
            text("Jira is off and makes no network requests. Turn it on to configure a site, account and token.")
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }

    let mut content = col().w_full().gap(14.0).child(card);
    content = content.child(
        padded_card(k).w_full()
            .key("jira-detection")
            .gap(6.0)
            .child(card_title(k, "How issue keys are found"))
            .child(
                text("DevBridge scans pull-request titles and source branch names for keys such as PROJ-1234. When project keys are configured, only those prefixes are matched. Issues are fetched once per PR and cached locally.")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .w_full()
                    .wrap_anywhere(),
            )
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
    content = content.child(section_label(k, "ReleaseTracker"));
    content = content.child(release_tracker(s, k));
    content = content.child(section_label(k, "Release Jira scope"));
    content = content.child(release_components(s, k));
    content
}

fn release_components(s: &State, k: &Kit) -> El {
    let mut card = padded_card(k)
        .w_full()
        .key("release-components")
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(card_title(k, "Jira Platform components").grow(1.0))
                .child(badge(k, "Releases", Tone::Info)),
        );
    card = card.child(
        text("Comma-separated Jira component names. The release Jira tab only shows fix-version issues with one of these components.")
            .font(k.ty.small)
            .color(k.c.text_muted)
            .w_full()
            .wrap_anywhere(),
    );
    card = card.child(
        Field::new()
            .label("Jira Platform components")
            .suffix("Stored in SQLite. This setting belongs to Releases, not the Jira connection.")
            .control(
                TextInput::new(&s.jira.platform_components)
                    .label("Jira Platform components")
                    .placeholder("Platform")
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.jira.platform_components)
                    .build(k)
                    .key("jira-platform-components"),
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
            .child(el().grow(1.0))
            .child(
                text("Used by the release Jira gap.")
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            ),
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
        padded_card(k).w_full()
            .key("storage-policy")
            .gap(6.0)
            .child(card_title(k, "What is stored"))
            .child(
                text("Snapshots, pull-request policies, repository tags and branches, pipeline logs and Jira issue lookups. Preferences, favourites and credentials are not part of this cache.")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .w_full()
                    .wrap_anywhere(),
            )
            .child(
                text("Clearing the cache keeps organizations, projects, repository selections, settings, favourites and the OS keychain token.")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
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
        padded_card(k).w_full()
            .key("about-help")
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(10.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(card_title(k, "Keyboard shortcuts"))
                            .child(
                                text("Every global chord, including ⌘, for Settings and ⌘⇧L for the theme.")
                                    .font(k.ty.small)
                                    .color(k.c.text_muted)
                                    .w_full()
                                    .wrap_anywhere(),
                            ),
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
            )
            .child(
                text("The pull-request diff viewer is always available from the Diff viewer tab. Diff/Whole file, Unified/Split, whitespace and update-scope controls live in the diff toolbar, not in Settings.")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .w_full()
                    .wrap_anywhere(),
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
    let mut card = padded_card(k).w_full().key("about-version").gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .gap(10.0)
            .child(card_title(k, "DevBridge").grow(1.0))
            .child(badge(
                k,
                format!("v{}", env!("CARGO_PKG_VERSION")),
                Tone::Accent,
            )),
    );
    card = card.child(info_row(k, "Version", env!("CARGO_PKG_VERSION")));
    card = card.child(info_row(k, "Build", build));
    card = card.child(info_row(k, "Platform", platform));
    card = card.child(info_row(k, "Database", &s.db.path_label()));
    card = card.child(info_row(
        k,
        "Jira token",
        &format!("OS keychain · {}", crate::jira::CREDENTIAL_SERVICE),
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
    let meta = [size, published]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    let status = match phase {
        UpdatePhase::Idle => checked
            .as_ref()
            .map(|checked| format!("Last {checked}."))
            .unwrap_or_else(|| "Not checked yet.".to_string()),
        UpdatePhase::Checking => "Checking GitHub Releases…".to_string(),
        UpdatePhase::UpToDate => match &checked {
            Some(checked) => format!("DevBridge v{current} is up to date · {checked}."),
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
            if !meta.is_empty() {
                parts.push(meta.clone());
            }
            if let Some(checked) = &checked {
                parts.push(checked.clone());
            }
            let mut status = format!("{}.", parts.join(" · "));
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

    let mut card = padded_card(k)
        .w_full()
        .key("about-updates")
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(card_title(k, "Updates"))
                        .child(
                            text("Public GitHub Releases. No account or token is used.")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap_anywhere(),
                        ),
                )
                .child(badge(k, format!("v{current}"), Tone::Muted)),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text("Check automatically")
                                .font(k.ty.ui)
                                .color(k.c.text_base),
                        )
                        .child(
                            text("Hourly, from GitHub Releases.")
                                .font(k.ty.small)
                                .color(k.c.text_faint)
                                .w_full()
                                .wrap_anywhere(),
                        ),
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

    let mut footer = row().w_full().gap(10.0).center_y().child(
        text("Downloads start only when you ask.")
            .font(k.ty.small)
            .color(k.c.text_faint)
            .grow(1.0)
            .min_w(0.0)
            .wrap_anywhere(),
    );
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
            "On · token in OS keychain"
        } else {
            "On · token not loaded"
        }
    } else {
        "Off"
    };
    let release_tracker = if s.release_tracker_base.is_empty() {
        "Not configured"
    } else {
        "Configured"
    };
    padded_card(k)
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
                "{} response{} · {}",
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
    let mut content = col().w_full().gap(14.0).child(
        padded_card(k).w_full()
            .key("settings-search-miss")
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(9.0)
                    .child(
                        icon(&icons::SEARCH, 18.0)
                            .color(k.c.icon_muted),
                    )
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
                    ),
            )
            .child(
                text(if matching.is_empty() {
                    "No other category matches either. Try a setting name such as theme, token, keychain, cache or ReleaseTracker."
                        .to_string()
                } else {
                    format!(
                        "{} other categor{} match. Choose one below, or clear the search to keep editing {}.",
                        matching.len(),
                        if matching.len() == 1 { "y" } else { "ies" },
                        s.settings_category.label()
                    )
                })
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
            )
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        Button::new("Clear search")
                            .variant(ButtonVariant::GhostMuted)
                            .icon(&icons::CLOSE)
                            .on_press(|s: &mut State| {
                                s.settings_search = TextEdit::default();
                            })
                            .build(k)
                            .key("settings-search-clear"),
                    )
                    .child(el().grow(1.0)),
            ),
    );
    content = content.child(
        text("Search matches category names, setting labels, descriptions and keywords. Your selected category is kept.")
            .font(k.ty.small)
            .color(k.c.text_faint)
            .w_full()
            .wrap_anywhere(),
    );
    content
}

fn links_settings(s: &State, k: &Kit) -> El {
    let windows = cfg!(windows);
    let mut content = col().w_full().gap(14.0);
    content = content.child(
        row()
            .w_full()
            .center_y()
            .gap(8.0)
            .child(section_label(k, "Links from other apps").grow(1.0))
            .child(badge(
                k,
                if windows { "Windows" } else { "macOS" },
                Tone::Muted,
            )),
    );
    content = content.child(
        text(if windows {
            "These controls register devbridge:// and set up Browser Picker on Windows. The scheme is registered for your user only."
        } else {
            "These controls install and configure Finicky on macOS. On other platforms links stay with the system browser."
        })
        .font(k.ty.small)
        .color(k.c.text_faint)
        .w_full()
        .wrap_anywhere(),
    );
    content = content.child(deep_links_card(s, k));
    content = content.child(
        padded_card(k)
            .w_full()
            .key("deep-links-policy")
            .gap(6.0)
            .child(card_title(k, "How it works"))
            .child(
                text(if windows {
                    "DevBridge registers the devbridge:// scheme for your Windows user and configures its own portable Browser Picker. The DevBridge browser entry and a regex rule for the Azure DevOps pull request, pipeline-run and repository links are added automatically. Every other link falls back to the previous default browser, and Browser Picker itself must be the default browser."
                } else {
                    "DevBridge registers the devbridge:// scheme. Finicky needs to be the default browser: it sends Azure DevOps pull requests, pipeline runs and repository links here, while every other link still opens in your normal browser."
                })
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .wrap_anywhere(),
            )
            .child(
                text(if windows {
                    "DevBridge writes only its managed portable Browser Picker settings and the per-user devbridge:// registration. It never stores Azure DevOps or Jira credentials there, and a Browser Picker installed elsewhere is left untouched."
                } else {
                    "The managed Finicky config contains no Azure DevOps or Jira credentials. Only the browser bundle id and the DevBridge bundle id are written."
                })
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap_anywhere(),
            ),
    );
    content
}

fn deep_links_card(s: &State, k: &Kit) -> El {
    if cfg!(windows) {
        return windows_deep_links_card(s, k);
    }
    let mut card = padded_card(k).w_full().key("deep-links").gap(10.0);
    card = card.child(
        row()
            .w_full()
            .center_y()
            .gap(10.0)
            .child(
                col()
                    .grow(1.0)
                    .gap(2.0)
                    .child(card_title(k, "Open Azure DevOps links in DevBridge"))
                    .child(
                        text("Pull requests, pipeline runs and repositories clicked in Teams, Slack or Mail.")
                            .font(k.ty.small)
                            .color(k.c.text_muted),
                    ),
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
                    "DevBridge will write the managed Finicky config, register devbridge:// and open Finicky. Make Finicky the default browser when macOS asks; every other link then keeps opening in {fallback_name}."
                ),
                "Enable routing",
            )
        } else {
            (
                "Finicky will be installed",
                format!(
                    "DevBridge will run `brew install --cask finicky`, write the DevBridge Finicky config, register devbridge:// and open Finicky. Make Finicky the default browser when macOS asks; every other link then keeps opening in {fallback_name}."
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
                        "Installing Finicky and writing the config… This can take a few minutes."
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
        let finicky_value = status
            .finicky_app
            .as_deref()
            .map(pretty_path)
            .unwrap_or_else(|| "Not installed".into());
        card = card.child(link_status_row(
            k,
            "Finicky",
            &finicky_value,
            status.finicky_app.is_some(),
            "deep-links-status-finicky",
        ));
        card = card.child(link_status_row(
            k,
            "Default browser",
            &status.default_browser_name,
            status.finicky_default || (!s.deep_links.enabled && status.default_browser.is_some()),
            "deep-links-status-default",
        ));
        card = card.child(link_status_row(
            k,
            "Finicky config",
            &status
                .config_path
                .as_deref()
                .map(pretty_path)
                .map(|path| format!("{} · {}", status.config_state.label(), path))
                .unwrap_or_else(|| status.config_state.label().into()),
            matches!(
                status.config_state,
                ConfigState::Managed | ConfigState::UserConfigured
            ),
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
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(format!("Everything else opens in {fallback}."))
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .grow(1.0),
                    )
                    .child(
                        Button::new("Disable")
                            .variant(ButtonVariant::GhostMuted)
                            .disabled(s.deep_links.busy)
                            .on_press(|s: &mut State| s.disable_deep_links())
                            .build(k)
                            .key("deep-links-disable"),
                    ),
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
                    text("Checking Finicky and Launch Services…")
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
    let mut card = padded_card(k).w_full().key("deep-links").gap(10.0);
    card = card.child(
        row()
            .w_full()
            .center_y()
            .gap(10.0)
            .child(
                col()
                    .grow(1.0)
                    .gap(2.0)
                    .child(card_title(k, "Open Azure DevOps links in DevBridge"))
                    .child(
                        text("Pull requests, pipeline runs and repositories clicked in Teams, Slack or Mail.")
                            .font(k.ty.small)
                            .color(k.c.text_muted),
                    ),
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
                "DevBridge will add itself and the Azure DevOps link rule to its portable Browser Picker, set the previous default browser as the fallback, register the devbridge:// scheme, and open Browser Picker. Then make Browser Picker the default.",
                "Configure & enable",
            )
        } else if picker_installed {
            (
                "Set up DevBridge link routing",
                "DevBridge will register the devbridge:// scheme and open Browser Picker. Add DevBridge as a browser with the program path shown, add the DevBridge link rule, and make Browser Picker the default browser.",
                "Register links",
            )
        } else {
            (
                "Browser Picker will be installed",
                "DevBridge will download the self-contained portable Browser Picker for your Windows user, add DevBridge and the Azure DevOps link rule, set the previous default browser as the fallback, register the devbridge:// scheme, then open Browser Picker. Then make Browser Picker the default.",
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
                    text("Downloading and installing Browser Picker… This can take a few minutes.")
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
                        "Registering the devbridge:// scheme and opening Browser Picker…"
                    } else {
                        "Installing Browser Picker, registering devbridge:// and opening it… This can take a few minutes."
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
                "Registered for this user"
            } else {
                "Not registered"
            },
            status.scheme_registered,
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
            status.browser_picker.is_some(),
            "deep-links-status-browser-picker",
        ));
        if status.browser_picker_managed {
            card = card.child(link_status_row(
                k,
                "DevBridge setup",
                if status.browser_picker_configured {
                    "Configured automatically"
                } else {
                    "Needs setup"
                },
                status.browser_picker_configured,
                "deep-links-status-configured",
            ));
        }
        if let Some(fallback) = &status.browser_picker_fallback {
            card = card.child(link_status_row(
                k,
                "Fallback browser",
                fallback,
                true,
                "deep-links-status-fallback",
            ));
        }
        card = card.child(link_status_row(
            k,
            "Default browser",
            &status.default_browser_name,
            status.browser_picker_default,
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
            card = card.child(
                text("Uses the self-contained portable build: no .NET runtime or administrator prompt, and it installs only for your Windows user.")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .w_full()
                    .wrap_anywhere(),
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
                let fallback = status
                    .browser_picker_fallback
                    .as_deref()
                    .map(|name| format!(" The fallback browser is {name}."))
                    .unwrap_or_else(|| {
                        " Choose your normal browser as the fallback in Behaviour.".into()
                    });
                card = card.child(
                    text(format!(
                        "DevBridge and the Azure DevOps link rule are configured in Browser Picker.{fallback}{}",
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
                        text("This portable Browser Picker is ready. Enabling link routing adds DevBridge and the Azure DevOps link rule automatically; you can also use the steps below.")
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .w_full()
                            .wrap_anywhere(),
                    );
                }
                card = card.child(
                    text(if status.browser_picker_default {
                        "1. In Browser Picker → Browsers, press Add browser and paste the program path below. 2. In Defaults, add a Regex rule for DevBridge with the pattern below. 3. In Behaviour, turn on Use defaults even when browser is not running and choose your previous browser as the fallback."
                    } else {
                        "1. In Browser Picker → Browsers, press Add browser and paste the program path below. 2. In Defaults, add a Regex rule for DevBridge with the pattern below. 3. In Behaviour, turn on Use defaults even when browser is not running and choose your previous browser as the fallback. 4. Make Browser Picker the default browser."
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
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text("Everything else keeps opening in your normal browser.")
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .grow(1.0),
                    )
                    .child(
                        Button::new("Disable")
                            .variant(ButtonVariant::GhostMuted)
                            .disabled(s.deep_links.busy || s.deep_links.installing)
                            .on_press(|s: &mut State| s.disable_deep_links())
                            .build(k)
                            .key("deep-links-disable"),
                    ),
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
    path.display().to_string()
}

fn divider_vertical(k: &Kit) -> El {
    el().w(1.0).h_full().fill(k.c.border_muted)
}

fn release_tracker(s: &State, k: &Kit) -> El {
    let configured = !s.release_tracker_base.trim().is_empty();
    let mut card = padded_card(k)
        .w_full()
        .key("release-tracker-settings")
        .gap(8.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(card_title(k, "ReleaseTracker").grow(1.0))
                .child(if configured {
                    badge(k, "Configured", Tone::Success)
                } else {
                    badge(k, "Not configured", Tone::Warning)
                }),
        );
    card = card.child(
        text("Platform release evidence for the releases explorer.")
            .font(k.ty.small)
            .color(k.c.text_muted)
            .w_full()
            .wrap_anywhere(),
    );
    card = card.child(
        Field::new()
            .label("ReleaseTracker URL")
            .suffix("Stored in SQLite. Base URL only; set your ReleaseTracker deployment.")
            .control(
                TextInput::new(&s.release_tracker_url)
                    .label("ReleaseTracker URL")
                    .placeholder(crate::release_tracker::DEFAULT_BASE_URL)
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.release_tracker_url)
                    .build(k)
                    .key("release-tracker-url"),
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
            .child(el().grow(1.0))
            .child(
                text("Explicit save and test.")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .min_w(0.0)
                    .wrap(),
            ),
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
    let mut card = padded_card(k).w_full().key("local-cache").gap(8.0).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(card_title(k, "Local cache"))
            .child(el().grow(1.0))
            .child(
                text(format!(
                    "{} response{} · {}",
                    stats.entries,
                    if stats.entries == 1 { "" } else { "s" },
                    cache_size(stats.bytes)
                ))
                .font(k.ty.small)
                .color(k.c.text_faint),
            ),
    );
    card = card.child(
        text("Cached Azure DevOps responses. Clearing reloads the selected projects and keeps settings, favourites and credentials.")
            .font(k.ty.small)
            .color(k.c.text_muted)
            .w_full()
            .wrap_anywhere(),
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
    let mut card = padded_card(k)
        .w_full()
        .key("rest-connection")
        .gap(8.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text("Azure DevOps · REST API")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base),
                )
                .child(el().grow(1.0))
                .child(badge(k, status, tone)),
        );

    let mut methods = segmented(k);
    for (method, key) in [
        (AuthMethod::AzureCli, "settings-auth-azure-cli"),
        (AuthMethod::Pat, "settings-auth-pat"),
    ] {
        methods = methods.child(segment_button(
            k,
            method.label(),
            s.auth_method == method,
            key,
            move |s: &mut State| s.set_auth_method(method),
        ));
    }
    card = card.child(methods);

    card = card.child(
        text(s.auth_method.token_source())
            .font(k.ty.small)
            .color(k.c.text_muted)
            .w_full()
            .wrap_anywhere(),
    );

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
            .child(badge(k, "Token: memory only", Tone::Info))
            .child(
                text("Memory only; never in SQLite or logs.")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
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
            .suffix("Stored in the OS keychain, never SQLite.")
            .control(
                TextInput::new(&s.pat)
                    .label("Personal access token")
                    .placeholder("Paste a token to replace the saved one")
                    .secure()
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.pat)
                    .build(k)
                    .key("settings-pat-input"),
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
    actions = actions.child(
        text("Explicit save only.")
            .font(k.ty.small)
            .color(k.c.text_faint)
            .grow(1.0)
            .min_w(0.0)
            .wrap(),
    );
    card = card.child(actions);

    card = card.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(badge(k, "Token: OS keychain", Tone::Info))
            .child(
                text("No token in SQLite, logs or fixtures.")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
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
