//! The topbar Attention button and its anchored popover. Everything it shows comes from the
//! read-only digest over already-loaded state; render never fetches.

use rune::{Color, El, KeyEvent, Tx, col, el, icon, row, text};
use rune_kit::{
    ControlSize, IconButton, IconButtonVariant, Kit, Placement, ScrollBar, ScrollBarStyle, popover,
};

use super::components::*;
use crate::attention::{self, AttentionItem, AttentionKind};
use crate::icons;
use crate::state::State;

const PANEL_WIDTH: f32 = 396.0;
const ROW_HEIGHT: f32 = 44.0;
const GROUP_HEADER_HEIGHT: f32 = 26.0;
const GROUP_ROW_LIMIT: usize = 8;
const HEADER_HEIGHT: f32 = 40.0;
const FOOTER_HEIGHT: f32 = 36.0;

fn kind_tone(kind: AttentionKind) -> Tone {
    match kind {
        AttentionKind::FailedCheck | AttentionKind::FailingRun => Tone::Danger,
        AttentionKind::PendingApproval => Tone::Warning,
        AttentionKind::UnreadPr => Tone::Accent,
    }
}

fn kind_icon(kind: AttentionKind) -> &'static rune::Icon {
    match kind {
        AttentionKind::FailedCheck | AttentionKind::FailingRun => &icons::ERROR,
        AttentionKind::PendingApproval => &icons::CLOCK,
        AttentionKind::UnreadPr => &icons::PULL_REQUEST,
    }
}

fn summary(digest: &attention::AttentionDigest) -> String {
    digest
        .groups
        .iter()
        .map(|group| {
            let count = group.count();
            let noun = match (group.kind, count == 1) {
                (AttentionKind::FailedCheck, true) => "failed check",
                (AttentionKind::FailedCheck, false) => "failed checks",
                (AttentionKind::FailingRun, true) => "failed run",
                (AttentionKind::FailingRun, false) => "failed runs",
                (AttentionKind::PendingApproval, true) => "pending approval",
                (AttentionKind::PendingApproval, false) => "pending approvals",
                (AttentionKind::UnreadPr, true) => "unread pull request",
                (AttentionKind::UnreadPr, false) => "unread pull requests",
            };
            format!("{count} {noun}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The topbar bell button with an accurate loaded-item count. It opens the Attention popover,
/// which anchors to this key.
pub fn button(s: &State, k: &Kit, digest: &attention::AttentionDigest) -> El {
    let total = digest.total;
    let has_failures = digest.has_failures();
    let tone = if has_failures {
        Tone::Danger
    } else if total > 0 {
        Tone::Accent
    } else {
        Tone::Muted
    };
    let icon_color = if s.attention_open || total > 0 {
        tone_fg(k, tone)
    } else {
        k.c.icon_muted
    };
    let label = if total > 0 {
        format!(
            "Attention: {total} item{}. {}.",
            if total == 1 { "" } else { "s" },
            summary(digest)
        )
    } else if digest.user_known {
        "Attention: nothing needs attention".to_string()
    } else if s.env_loading {
        "Attention: loading your account".to_string()
    } else {
        "Attention: sign in to see your items".to_string()
    };
    let mut content = row()
        .min_h(k.text_size(28.0))
        .px(7.0)
        .py(3.0)
        .gap(5.0)
        .center_y()
        .radius(k.radius.md)
        .fill(if s.attention_open {
            k.c.layer_02
        } else {
            Color::TRANSPARENT
        })
        .child(icon(&icons::BELL, 15.0).color(icon_color));
    if total > 0 {
        let badge = if total > 99 {
            "99+".to_string()
        } else {
            total.to_string()
        };
        content = content.child(
            row()
                .min_h(k.text_size(18.0))
                .px(5.0)
                .py(1.0)
                .center()
                .radius(k.radius.sm)
                .fill(tone_fg(k, tone).alpha(0.16))
                .child(
                    text(badge)
                        .key("attention-count")
                        .font(k.ty.small_medium)
                        .color(tone_fg(k, tone)),
                ),
        );
    }
    let press_open = s.attention_open;
    let key_open = s.attention_open;
    k.interactive(content)
        .key("attention-button")
        .role("button")
        .label(label.clone())
        .help(label)
        .expanded(s.attention_open)
        .focusable(true)
        .focus_fill(k.c.hover)
        .no_focus_ring()
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if press_open || s.attention_open {
                s.close_attention();
                tx.focus("attention-button", false);
            } else {
                s.open_attention();
                tx.focus_when_shown("attention-close", false);
            }
        })
        .on_key(move |s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(t) if t == " ") {
                if key_open || s.attention_open {
                    s.close_attention();
                    tx.focus("attention-button", false);
                } else {
                    s.open_attention();
                    tx.focus_when_shown("attention-close", false);
                }
                true
            } else {
                false
            }
        })
}

/// The anchored Attention popover. It fits the minimum window with an internally scrolling list
/// and a fixed header/footer.
pub fn panel(s: &State, k: &Kit, digest: &attention::AttentionDigest) -> El {
    let body_height = panel_height(digest);
    let mut list = col().w_full().gap(2.0).padding(6.0);
    if digest.is_empty() {
        list = list.child(empty_state(k, digest, s.env_loading));
    } else {
        for group in &digest.groups {
            list = list.child(group_header(k, group.kind, group.count()));
            for item in group.items.iter().take(GROUP_ROW_LIMIT) {
                list = list.child(item_row(k, item));
            }
            let hidden = group.items.len().saturating_sub(GROUP_ROW_LIMIT);
            if hidden > 0 {
                list = list.child(
                    row().w_full().h(24.0).px(8.0).center_y().child(
                        text(format!("+{hidden} more"))
                            .font(k.ty.small)
                            .color(k.c.text_faint),
                    ),
                );
            }
        }
    }

    let body = col()
        .key("attention-panel")
        .w(PANEL_WIDTH)
        .h(body_height)
        .padding(0.0)
        .role("dialog")
        .label("Attention")
        .help("Shows your items from loaded projects and cached data.")
        .on_mount(|_: &mut State, tx: &mut Tx| {
            tx.focus_when_shown("attention-close", false);
        })
        .child(
            row()
                .w_full()
                .h(HEADER_HEIGHT)
                .px(10.0)
                .gap(8.0)
                .center_y()
                .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
                .child(
                    text("Attention")
                        .key("attention-title")
                        .font(k.text(ts(14.0, 600.0, 18.0)))
                        .color(k.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    IconButton::new(&icons::CLOSE)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help("Close Attention (Esc)")
                        .on_press(|s: &mut State, tx: &mut Tx| {
                            s.close_attention();
                            tx.focus("attention-button", false);
                        })
                        .build(k)
                        .hit_slop(INLINE_HIT_SLOP)
                        .key("attention-close"),
                ),
        )
        .child(
            popover::fit_scroll(list)
                .key("attention-list")
                .grow(1.0)
                .scroll_bar_styled(
                    ScrollBarStyle::from_kit(k)
                        .always_visible()
                        .width(6.0)
                        .hover_width(8.0)
                        .thumb(k.c.border_strong)
                        .thumb_hover(k.c.text_muted)
                        .track(k.c.layer_02),
                ),
        )
        .child(footer(k, digest));
    popover::anchored(
        k,
        popover::raised(k, body, k.radius.md).modal(true, |s: &mut State| s.close_attention()),
        "attention-button",
        Placement::BottomEnd,
        6.0,
    )
}

fn footer(k: &Kit, digest: &attention::AttentionDigest) -> El {
    let has_pull_requests = digest.groups.iter().any(|group| {
        matches!(
            group.kind,
            AttentionKind::UnreadPr | AttentionKind::FailedCheck
        )
    });
    let has_pipelines = digest.groups.iter().any(|group| {
        matches!(
            group.kind,
            AttentionKind::FailingRun | AttentionKind::PendingApproval
        )
    });
    let mut actions = row().grow(1.0).min_w(0.0).gap(4.0).center_y();
    if has_pull_requests {
        actions = actions.child(
            text_action(
                k,
                "View all in Pull requests",
                k.c.text_accent,
                |s: &mut State| {
                    s.close_attention();
                    s.set_screen(crate::state::Screen::PullRequests);
                },
            )
            .key("attention-view-pull-requests"),
        );
    }
    if has_pipelines {
        actions = actions.child(
            text_action(
                k,
                "View all in Pipelines",
                k.c.text_accent,
                |s: &mut State| {
                    s.close_attention();
                    s.set_screen(crate::state::Screen::Pipelines);
                },
            )
            .key("attention-view-pipelines"),
        );
    }
    row()
        .w_full()
        .h(FOOTER_HEIGHT)
        .px(8.0)
        .py(4.0)
        .gap(8.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted)
        .child(actions)
        .child(
            text("Esc")
                .key("attention-esc")
                .font(k.ty.small)
                .color(k.c.text_faint),
        )
}

fn panel_height(digest: &attention::AttentionDigest) -> f32 {
    if digest.is_empty() {
        return HEADER_HEIGHT + 176.0 + FOOTER_HEIGHT;
    }
    let mut content = 6.0;
    for group in &digest.groups {
        content += GROUP_HEADER_HEIGHT;
        let visible = group.items.len().min(GROUP_ROW_LIMIT);
        content += visible as f32 * ROW_HEIGHT;
        if group.items.len() > GROUP_ROW_LIMIT {
            content += 24.0;
        }
    }
    (HEADER_HEIGHT + content + 8.0 + FOOTER_HEIGHT).min(520.0)
}

fn group_header(k: &Kit, kind: AttentionKind, count: usize) -> El {
    let tone = kind_tone(kind);
    row()
        .w_full()
        .h(GROUP_HEADER_HEIGHT)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .child(
            section_label(k, kind.label())
                .key(format!("attention-group-{}", kind.slug()))
                .grow(1.0),
        )
        .child(
            text(count.to_string())
                .key(format!("attention-group-count-{}", kind.slug()))
                .font(k.ty.small_medium)
                .color(tone_fg(k, tone)),
        )
}

fn item_row(k: &Kit, item: &AttentionItem) -> El {
    let tone = kind_tone(item.kind);
    let target = item.target.clone();
    let keyboard_target = item.target.clone();
    let help = format!("{}. {}, {}", item.title, item.meta, item.badge);
    k.interactive(
        row()
            .w_full()
            .h(ROW_HEIGHT)
            .px(8.0)
            .gap(9.0)
            .center_y()
            .radius(k.radius.sm)
            .child(icon_tile(
                26.0,
                kind_icon(item.kind),
                13.0,
                tone_fg(k, tone),
                tone_fg(k, tone).alpha(0.12),
            ))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text(item.title.clone())
                            .font(k.ty.ui)
                            .color(k.c.text_base)
                            .truncate()
                            .help(item.title.clone()),
                    )
                    .child(
                        text(item.meta.clone())
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .truncate()
                            .help(item.meta.clone()),
                    ),
            )
            .child(
                text(item.badge.clone())
                    .font(k.ty.small_medium)
                    .color(tone_fg(k, tone))
                    .max_w(82.0)
                    .truncate()
                    .help(item.badge.clone()),
            ),
    )
    .key(item.key.clone())
    .role("button")
    .label(help.clone())
    .help(help)
    .focusable(true)
    .focus_fill(k.c.hover)
    .no_focus_ring()
    .on_press(move |s: &mut State| attention::activate(s, &target))
    .on_key(move |s: &mut State, ev: &KeyEvent, _: &mut Tx| {
        if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(t) if t == " ") {
            attention::activate(s, &keyboard_target);
            true
        } else {
            false
        }
    })
}

fn empty_state(k: &Kit, digest: &attention::AttentionDigest, loading: bool) -> El {
    if !digest.user_known {
        let title = if loading {
            "Loading your account"
        } else {
            "Sign in to see your items"
        };
        return el()
            .key("attention-empty")
            .w_full()
            .h(160.0)
            .center()
            .child(
                col()
                    .items_center()
                    .gap(6.0)
                    .padding(16.0)
                    .child(icon_tile(
                        38.0,
                        &icons::BELL,
                        18.0,
                        k.c.text_muted,
                        k.c.layer_02,
                    ))
                    .child(
                        text(title)
                            .key("attention-empty-title")
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base),
                    )
                    .child(
                        text(
                            "Your pull requests, failed checks, runs and approvals will appear \
                             here.",
                        )
                        .key("attention-empty-copy")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .max_w(340.0)
                        .center()
                        .wrap(),
                    ),
            );
    }
    el().key("attention-empty")
        .w_full()
        .h(160.0)
        .center()
        .child(
            col()
                .items_center()
                .gap(6.0)
                .padding(16.0)
                .child(icon_tile(
                    38.0,
                    &icons::CHECK,
                    18.0,
                    k.c.success.fg,
                    k.c.success.fg.alpha(0.14),
                ))
                .child(
                    text("You're all caught up")
                        .key("attention-empty-title")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base),
                )
                .child(
                    text(
                        "No unread pull requests, failed checks, failed runs or pending approvals \
                         for you.",
                    )
                    .key("attention-empty-copy")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .max_w(340.0)
                    .center()
                    .wrap(),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_tones_distinguish_failures_from_waiting_work() {
        assert_eq!(kind_tone(AttentionKind::FailedCheck), Tone::Danger);
        assert_eq!(kind_tone(AttentionKind::FailingRun), Tone::Danger);
        assert_eq!(kind_tone(AttentionKind::PendingApproval), Tone::Warning);
        assert_eq!(kind_tone(AttentionKind::UnreadPr), Tone::Accent);
    }
}
