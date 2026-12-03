//! One-time post-onboarding welcome: confirm what is monitored and optionally connect Jira and
//! ReleaseTracker through the same Settings state and explicit save paths.

use rune::{El, ScrollSpec, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, Field, IconButton, IconButtonVariant, Kit, ScrollBar, Switch, TextInput,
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
                        text("Monitoring is set up. Connect Jira or ReleaseTracker now, or skip and do it later in Settings.")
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
        .child(release_tracker_card(s, k));
    let any_connection = welcome.configure_jira || welcome.configure_release_tracker;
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
