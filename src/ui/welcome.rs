//! One-time post-onboarding welcome: confirm what is monitored and optionally connect Jira and
//! ReleaseTracker through the same Settings state and explicit save paths.

use rune::{El, ScrollSpec, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, Field, IconButton, IconButtonVariant, Kit, ScrollBar, Spinner, Switch,
    TextInput,
};

use super::components::*;
use super::overlays::modal_frame;
use crate::icons;
use crate::state::State;

/// The optional connections scroll inside this bounded area so the modal fits 1040x680.
const CONNECTIONS_HEIGHT: f32 = 336.0;

pub fn modal(s: &State, k: &Kit) -> El {
    let welcome = &s.setup_welcome;
    let mut content = col().w_full().gap(14.0).child(
        row()
            .w_full()
            .gap(12.0)
            .items_start()
            .child(icon_tile(
                38.0,
                &icons::CHECK,
                19.0,
                k.c.success.fg,
                k.c.success.fg.alpha(0.12),
            ))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text("Welcome to DevBridge")
                            .font(subpage(k))
                            .color(k.c.text_base),
                    )
                    .child(
                        text("Monitoring is set up. Connect Jira, ReleaseTracker or link routing now, or skip and do it later in Settings.")
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .w_full()
                            .wrap_anywhere(),
                    ),
            )
            .child(
                IconButton::new(&icons::CLOSE)
                    .variant(IconButtonVariant::GhostMuted)
                    .help("Skip for now")
                    .on_press(|s: &mut State| s.skip_setup_welcome())
                    .build(k)
                    .key("setup-welcome-close"),
            ),
    );

    content = content.child(
        row()
            .key("setup-welcome-summary")
            .w_full()
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(
                text("Ready to explore")
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base)
                    .grow(1.0),
            )
            .child(badge(
                k,
                format!(
                    "{} project{}",
                    welcome.projects,
                    if welcome.projects == 1 { "" } else { "s" }
                ),
                Tone::Accent,
            ))
            .child(badge(
                k,
                format!(
                    "{} repositor{}",
                    welcome.repositories,
                    if welcome.repositories == 1 {
                        "y"
                    } else {
                        "ies"
                    }
                ),
                Tone::Success,
            )),
    );

    let connections_body = col()
        .w_full()
        .gap(10.0)
        .child(jira_card(s, k))
        .child(release_tracker_card(s, k))
        .child(links_card(s, k));
    // The link-routing card is always present, so keep the bounded scroll area even when the
    // optional connections are both off.
    let any_connection = true;
    let connections = if any_connection {
        el().w_full()
            .h(CONNECTIONS_HEIGHT)
            .min_h(0.0)
            .child(
                col()
                    .w_full()
                    .h_full()
                    .min_h(0.0)
                    .scroll(ScrollSpec::default())
                    .scroll_edge_fade(16.0)
                    .child(connections_body)
                    .scroll_bar_styled(
                        rune_kit::ScrollBarStyle::from_kit(k)
                            .always_visible()
                            .width(4.0)
                            .hover_width(6.0)
                            .thumb(k.c.border_strong)
                            .thumb_hover(k.c.text_muted),
                    ),
            )
            .key("setup-welcome-connections")
    } else {
        el().w_full()
            .child(connections_body)
            .key("setup-welcome-connections")
    };
    content = content.child(connections);

    if let Some(error) = &welcome.error {
        content = content
            .child(banner(k, Tone::Danger, "Connections", error, None).key("setup-welcome-error"));
    }

    content = content.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(
                Button::new("Skip for now")
                    .variant(ButtonVariant::GhostMuted)
                    .on_press(|s: &mut State| s.skip_setup_welcome())
                    .build(k)
                    .key("setup-welcome-skip"),
            )
            .child(el().grow(1.0))
            .child(
                text("Nothing is saved until you continue.")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .min_w(0.0)
                    .wrap(),
            )
            .child(
                Button::new("Save & open DevBridge")
                    .variant(ButtonVariant::Submit)
                    .icon(&icons::CHECK)
                    .on_press(|s: &mut State| s.save_setup_welcome())
                    .build(k)
                    .key("setup-welcome-save"),
            ),
    );

    modal_frame(k, "setup-welcome-modal", 760.0, content, |s: &mut State| {
        s.skip_setup_welcome()
    })
}

fn jira_card(s: &State, k: &Kit) -> El {
    let enabled = s.setup_welcome.configure_jira;
    let mut card = padded_card(k)
        .key("setup-welcome-jira")
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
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
                                .child(badge(k, "Optional", Tone::Muted)),
                        )
                        .child(
                            text("Show PROJ-1234 issues from PR titles and branches, and link or create issues from a pull request.")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap_anywhere(),
                        ),
                )
                .child(
                    Switch::new(enabled)
                        .label("Connect Jira")
                        .hide_label()
                        .on_toggle(|s: &mut State| {
                            s.setup_welcome.configure_jira = !s.setup_welcome.configure_jira;
                            s.setup_welcome.error = None;
                        })
                        .build(k)
                        .key("setup-welcome-jira-toggle"),
                ),
        );

    if !enabled {
        card = card.child(
            text("Off · Jira makes no requests and no values are saved.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap_anywhere(),
        );
        return card;
    }

    card = card
        .child(
            Field::new()
                .label("Jira site URL")
                .control(
                    TextInput::new(&s.jira.base_url)
                        .label("Jira site URL")
                        .placeholder("https://company.atlassian.net")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.jira.base_url)
                        .build(k)
                        .key("setup-welcome-jira-url"),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Jira account email")
                .control(
                    TextInput::new(&s.jira.email)
                        .label("Jira account email")
                        .placeholder("you@company.com")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.jira.email)
                        .build(k)
                        .key("setup-welcome-jira-email"),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Jira project keys")
                .suffix("Optional comma-separated keys such as PROJ, ABC.")
                .control(
                    TextInput::new(&s.jira.projects)
                        .label("Jira project keys")
                        .placeholder("PROJ, ABC")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.jira.projects)
                        .build(k)
                        .key("setup-welcome-jira-projects"),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Jira API token")
                .suffix("Stored only in the OS keychain, never in SQLite. Leave blank to keep a saved token.")
                .control(
                    TextInput::new(&s.jira.token)
                        .label("Jira API token")
                        .placeholder("Paste a token")
                        .secure()
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.jira.token)
                        .build(k)
                        .key("setup-welcome-jira-token"),
                )
                .build(k),
        );
    card
}

fn release_tracker_card(s: &State, k: &Kit) -> El {
    let enabled = s.setup_welcome.configure_release_tracker;
    let mut card = padded_card(k)
        .key("setup-welcome-release-tracker")
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(card_title(k, "ReleaseTracker"))
                                .child(badge(k, "Optional", Tone::Muted)),
                        )
                        .child(
                            text("Platform release evidence for the Releases explorer.")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap_anywhere(),
                        ),
                )
                .child(
                    Switch::new(enabled)
                        .label("Connect ReleaseTracker")
                        .hide_label()
                        .on_toggle(|s: &mut State| {
                            s.setup_welcome.configure_release_tracker =
                                !s.setup_welcome.configure_release_tracker;
                            s.setup_welcome.error = None;
                        })
                        .build(k)
                        .key("setup-welcome-release-toggle"),
                ),
        );

    if !enabled {
        card = card.child(
            text("Off · ReleaseTracker is read-only and makes no requests.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap_anywhere(),
        );
        return card;
    }

    card = card
        .child(
            Field::new()
                .label("ReleaseTracker URL")
                .suffix("Base URL only; no credentials are stored.")
                .control(
                    TextInput::new(&s.release_tracker_url)
                        .label("ReleaseTracker URL")
                        .placeholder(crate::release_tracker::DEFAULT_BASE_URL)
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.release_tracker_url)
                        .build(k)
                        .key("setup-welcome-release-url"),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Jira Platform components")
                .suffix("Comma-separated Jira component names used by the release Jira gap.")
                .control(
                    TextInput::new(&s.jira.platform_components)
                        .label("Jira Platform components")
                        .placeholder(crate::release_tracker::DEFAULT_PLATFORM_COMPONENTS)
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.jira.platform_components)
                        .build(k)
                        .key("setup-welcome-release-components"),
                )
                .build(k),
        );
    card
}

fn links_card(s: &State, k: &Kit) -> El {
    let supported = crate::deep_links::supported();
    let enabled = s.deep_links.enabled;
    let router = crate::deep_links::router_name();
    let status = s.deep_links.status.as_ref();
    let is_default = status.is_some_and(|status| {
        if cfg!(windows) {
            status.browser_picker_default
        } else {
            status.finicky_default
        }
    });
    let mut card = padded_card(k)
        .key("setup-welcome-links")
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(card_title(k, "Link routing"))
                                .child(badge(k, "Optional", Tone::Muted)),
                        )
                        .child(
                            text("Open Azure DevOps links clicked in Teams, Slack or email in DevBridge.")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap_anywhere(),
                        ),
                )
                .child(badge(
                    k,
                    if enabled { "On" } else { "Off" },
                    if enabled { Tone::Success } else { Tone::Muted },
                )),
        );

    if !supported {
        return card.child(
            text("Link routing is available on macOS and Windows only.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap_anywhere(),
        );
    }
    if s.deep_links.busy || s.deep_links.installing {
        return card.child(
            row()
                .key("setup-welcome-links-busy")
                .w_full()
                .gap(9.0)
                .center_y()
                .child(Spinner::new().size(14.0).color(k.c.icon_accent).build(k))
                .child(
                    text(if enabled {
                        format!("{router} is being configured…")
                    } else {
                        format!("Installing and configuring {router}… This can take a few minutes.")
                    })
                    .font(k.ty.small)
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
    if enabled {
        card = card.child(
            text(if is_default {
                format!("{router} is the default browser. Azure DevOps links now open here.")
            } else {
                format!(
                    "{router} is configured. Make it the default browser to start routing links."
                )
            })
            .font(k.ty.small)
            .color(k.c.text_muted)
            .w_full()
            .wrap_anywhere(),
        );
        if !is_default {
            card = card.child(if cfg!(windows) {
                Button::new("Open default apps")
                    .variant(ButtonVariant::Outline)
                    .icon(&icons::EXTERNAL)
                    .on_press(|s: &mut State| s.open_default_apps_settings())
                    .build(k)
                    .key("setup-welcome-links-default")
            } else {
                Button::new("Open Finicky")
                    .variant(ButtonVariant::Outline)
                    .icon(&icons::EXTERNAL)
                    .on_press(|s: &mut State| s.open_finicky())
                    .build(k)
                    .key("setup-welcome-links-default")
            });
        }
    } else {
        card = card
            .child(
                text(if cfg!(windows) {
                    "DevBridge downloads the self-contained Browser Picker, adds the DevBridge browser and Azure DevOps link rule, and sets your previous browser as the fallback."
                } else {
                    "DevBridge installs Finicky, writes its managed config, and sends Azure DevOps links here while every other link keeps its browser."
                })
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .wrap_anywhere(),
            )
            .child(
                Button::new("Set up link routing")
                    .variant(ButtonVariant::Submit)
                    .icon(&icons::CHECK)
                    .on_press(|s: &mut State| s.enable_deep_links())
                    .build(k)
                    .key("setup-welcome-links-enable"),
            );
    }
    card
}

/// The one-time post-onboarding tips modal. It leads with the command palette and a few other
/// high-value shortcuts. It is read-only: dismissing it only clears the transient flag, and
/// nothing here fetches or starts a worker.
pub fn tips_modal(k: &Kit) -> El {
    let hero = row()
        .w_full()
        .gap(14.0)
        .items_center()
        .padding(14.0)
        .radius(k.radius.lg)
        .fill(k.c.bg_accent.alpha(0.1))
        .border(1.0, k.c.border_active.alpha(0.35))
        .child(shortcut_cap(k, &super::shortcut_label("mod+k"), true))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text("Command palette")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base),
                )
                .child(
                    text("Jump to any screen, repository or pull request without leaving the keyboard.")
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .w_full()
                        .wrap_anywhere(),
                ),
        );

    let tips = [
        (
            super::shortcut_label("mod+f"),
            "Find",
            "Find inside the open file, or focus the page search.".to_string(),
        ),
        (
            "J / K".to_string(),
            "Move between pull requests",
            "J and K move the list cursor; Enter opens the focused row.".to_string(),
        ),
        (
            "A".to_string(),
            "Approve",
            "Approve the focused pull request from the inbox.".to_string(),
        ),
        (
            format!("{}–4", super::shortcut_label("mod+1")),
            "Switch views",
            "Dashboard, pull requests, pipelines and releases.".to_string(),
        ),
        (
            super::shortcut_label("mod+,"),
            "Settings",
            "Connections, appearance, storage and updates.".to_string(),
        ),
        (
            super::shortcut_label("mod+shift+/"),
            "All shortcuts",
            "Open the full shortcut sheet at any time.".to_string(),
        ),
    ];

    let mut list = col().w_full().gap(2.0);
    for (keys, title, detail) in tips {
        list = list.child(
            row()
                .w_full()
                .gap(12.0)
                .items_center()
                .padding(8.0)
                .radius(k.radius.md)
                .child(
                    row()
                        .w(132.0)
                        .gap(5.0)
                        .items_center()
                        .child(shortcut_cap(k, &keys, false)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(text(title).font(k.ty.ui_medium).color(k.c.text_base))
                        .child(
                            text(detail)
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap_anywhere(),
                        ),
                ),
        );
    }

    let content = col()
        .w_full()
        .gap(14.0)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .items_start()
                .child(icon_tile(
                    38.0,
                    &icons::KEYBOARD,
                    19.0,
                    k.c.icon_accent,
                    k.c.bg_accent.alpha(0.12),
                ))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("A few shortcuts to get started")
                                .font(subpage(k))
                                .color(k.c.text_base),
                        )
                        .child(
                            text("You're all set. These make the daily loop faster.")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap_anywhere(),
                        ),
                )
                .child(
                    IconButton::new(&icons::CLOSE)
                        .variant(IconButtonVariant::GhostMuted)
                        .help("Close tips")
                        .on_press(|s: &mut State| s.dismiss_setup_tips())
                        .build(k)
                        .key("setup-tips-close"),
                ),
        )
        .child(hero)
        .child(list)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    Button::new("All shortcuts")
                        .variant(ButtonVariant::Outline)
                        .icon(&icons::KEYBOARD)
                        .on_press(|s: &mut State| {
                            s.dismiss_setup_tips();
                            s.shortcuts_open = true;
                        })
                        .build(k)
                        .key("setup-tips-all"),
                )
                .child(el().grow(1.0))
                .child(
                    Button::new("Got it")
                        .variant(ButtonVariant::Submit)
                        .icon(&icons::CHECK)
                        .on_press(|s: &mut State| s.dismiss_setup_tips())
                        .build(k)
                        .key("setup-tips-dismiss"),
                ),
        );

    modal_frame(k, "setup-tips-modal", 600.0, content, |s: &mut State| {
        s.dismiss_setup_tips()
    })
}

/// A compact key cap for the tips list. The hero variant is larger and uses the accent tint.
fn shortcut_cap(k: &Kit, label: &str, hero: bool) -> El {
    row()
        .py(if hero { 8.0 } else { 4.0 })
        .px(if hero { 14.0 } else { 8.0 })
        .radius(if hero { k.radius.lg } else { k.radius.md })
        .fill(k.c.layer_02)
        .border(
            1.0,
            if hero {
                k.c.border_active.alpha(0.45)
            } else {
                k.c.border_muted
            },
        )
        .child(
            text(label.to_string())
                .font(if hero {
                    ts(16.0, 600.0, 18.0)
                } else {
                    k.ty.mono
                })
                .color(if hero { k.c.text_accent } else { k.c.text_base }),
        )
}

#[cfg(test)]
mod tests {
    /// The tips modal must read correctly away from macOS too. Every advertised chord resolves
    /// to a Windows label with no Apple glyphs, and "mod" is always Ctrl.
    #[test]
    fn tips_shortcuts_use_windows_labels() {
        for spec in ["mod+k", "mod+f", "mod+1", "mod+,", "mod+shift+/"] {
            let chord = rune::Chord::parse(spec).expect("valid tip chord");
            let windows = chord.label_on(rune::KeyPlatform::Windows);
            assert!(windows.starts_with("Ctrl"), "{spec} -> {windows}");
            assert!(!windows.contains('⌘'), "{spec} -> {windows}");
            assert!(!windows.contains('⇧'), "{spec} -> {windows}");
        }
        // The "Switch views" tip derives its range from the first navigation chord, so it must
        // also stay in the platform's words.
        let views = format!(
            "{}–4",
            rune::Chord::parse("mod+1")
                .expect("valid nav chord")
                .label_on(rune::KeyPlatform::Windows)
        );
        assert_eq!(views, "Ctrl+1–4");
    }
}
