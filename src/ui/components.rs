//! Shared visual pieces: cards, badges, avatars, section titles and empty states.

use rune::{
    Color, El, Icon, PopupItem, PopupMenu, SelectionMenuContext, TextHighlight, TextStyle, Tx, col,
    el, icon, rich, row, text,
};
use rune_kit::syntax::{Highlighter, SyntaxTheme, lang_for_path};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Skeleton};
use std::collections::HashMap;
use std::rc::Rc;

use crate::comments::CommentSide;
use crate::find::{FindAnchor, FindHit};
use crate::icons;
use crate::model::{PipelineRun, Project, PullRequest, RunOutcome, external_web_url};
use crate::state::{MentionState, MentionSurface, State};

/// The hit target for an inline icon or text action inside a row or card header.
pub const INLINE_TARGET: f32 = 20.0;

/// The WCAG 2.5.8 minimum pointer hit target in points.
pub const MIN_HIT_TARGET: f32 = 24.0;

/// Per-side hit slop that lifts a 20-point inline control or Small `IconButton` to
/// [`MIN_HIT_TARGET`] without changing its layout, paint or accessibility bounds.
pub const INLINE_HIT_SLOP: f32 = (MIN_HIT_TARGET - INLINE_TARGET) * 0.5;

/// Per-side hit slop that lifts a control of `size` points to [`MIN_HIT_TARGET`].
pub fn hit_slop_to_min(size: f32) -> f32 {
    ((MIN_HIT_TARGET - size) * 0.5).max(0.0)
}

/// Open a link outside DevBridge. Azure DevOps links carry the browser override so the macOS
/// link router cannot hand them straight back to the app; other links pass through unchanged.
pub fn open_external(tx: &mut Tx, url: &str) {
    let _ = tx.open_url(&external_web_url(url));
}

/// The official Azure CLI installation guide, not the `aka.ms/installazurecli` install script.
pub fn azure_cli_install_url() -> &'static str {
    if cfg!(windows) {
        "https://learn.microsoft.com/cli/azure/install-azure-cli-windows"
    } else if cfg!(target_os = "macos") {
        "https://learn.microsoft.com/cli/azure/install-azure-cli-macos"
    } else {
        "https://learn.microsoft.com/cli/azure/install-azure-cli-linux"
    }
}

/// The Azure DevOps personal-access-token page for a known organization, or the official guide
/// when the user has not entered one yet.
pub fn azure_tokens_url(s: &State) -> String {
    let org = s.orgs.first().map(|org| org.url.clone()).or_else(|| {
        s.env
            .default_org
            .as_deref()
            .and_then(|url| crate::az::normalize_org(url).ok())
            .map(|org| org.url)
    });
    org.map(|url| format!("{}/_usersSettings/tokens", url.trim_end_matches('/')))
        .unwrap_or_else(|| {
            "https://learn.microsoft.com/en-us/azure/devops/organizations/accounts/use-personal-access-tokens-to-authenticate"
                .into()
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Accent,
    Success,
    Danger,
    Warning,
    Info,
    Muted,
}

pub fn tone_fg(k: &Kit, tone: Tone) -> Color {
    match tone {
        Tone::Accent => k.c.icon_accent,
        Tone::Success => k.c.success.fg,
        Tone::Danger => k.c.danger.fg,
        Tone::Warning => k.c.warning.fg,
        Tone::Info => k.c.info.fg,
        Tone::Muted => k.c.text_muted,
    }
}

pub fn ts(size: f32, weight: f32, line: f32) -> TextStyle {
    TextStyle::new(size, weight).lh(line)
}

pub fn headline(k: &Kit) -> TextStyle {
    k.text(ts(28.0, 600.0, 34.0))
}

pub fn section(k: &Kit) -> TextStyle {
    k.text(ts(11.5, 500.0, 15.0))
}

/// The title over a sub-page's content (a repository's pull requests, a pipeline run), and modals.
pub fn subpage(k: &Kit) -> TextStyle {
    k.text(ts(18.0, 600.0, 24.0))
}

pub fn small(k: &Kit) -> TextStyle {
    k.ty.caption()
}

pub fn card_title(k: &Kit, label: &str) -> El {
    text(label)
        .font(k.text(ts(14.0, 600.0, 20.0)))
        .color(k.c.text_base)
}

/// The shared container for a row of segmented choices.
pub fn segmented(k: &Kit) -> El {
    row()
        .padding(3.0)
        .gap(2.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_02)
}

/// A tighter segmented container for one-line browser and view headers. It uses the same
/// surface tokens as [`segmented`] but leaves room for the compact control height.
pub fn segmented_compact(k: &Kit) -> El {
    row()
        .padding(1.0)
        .gap(2.0)
        .radius(k.radius.md)
        .fill(k.c.layer_02)
}

/// One labelled status line with a labelled pass/warn marker and an optional inline help hint,
/// shared by Settings → Links and the onboarding Links step.
pub fn link_status_row(
    k: &Kit,
    label: &str,
    value: &str,
    status: &str,
    ok: bool,
    help: &str,
    key: &str,
) -> El {
    let tone = if ok { Tone::Success } else { Tone::Warning };
    let brand = match label {
        "Finicky" => Some(&icons::LINK),
        "Default browser" => Some(&icons::EDGE),
        _ => None,
    };
    let leading = match brand {
        Some(i) => icon(i, 13.0).color(k.c.icon_faint),
        None => el().w(13.0).h(13.0),
    };
    let mut row = row()
        .key(key)
        .w_full()
        .gap(10.0)
        .center_y()
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(leading)
                .child(text(label).font(k.ty.small).color(k.c.text_faint).w(104.0)),
        )
        .child(
            text(value)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .wrap_anywhere(),
        )
        .child(
            row()
                .gap(4.0)
                .center_y()
                .shrink()
                .child(
                    icon(if ok { &icons::CHECK } else { &icons::WARNING }, 14.0)
                        .color(tone_fg(k, tone)),
                )
                .child(text(status).font(k.ty.small).color(tone_fg(k, tone))),
        );
    if !help.is_empty() {
        row = row.help(help.to_string());
    }
    row
}

pub fn card(k: &Kit) -> El {
    col()
        .fill(k.c.bg_base)
        .radius(k.radius.lg)
        .border(1.0, k.c.border_base)
}

/// The shared card padding and gap. Compact density trims both on dense cards without changing
/// the card's border or radius so cards stay one visual family.
pub const CARD_PADDING: f32 = 16.0;
pub const CARD_GAP: f32 = 12.0;

pub fn padded_card(k: &Kit) -> El {
    card(k).padding(CARD_PADDING).gap(CARD_GAP)
}

/// Density-aware padded card for high-density lists and cards.
pub fn padded_card_for(k: &Kit, density: crate::state::Density) -> El {
    card(k)
        .padding(density.pad(CARD_PADDING, 12.0))
        .gap(density.pad(CARD_GAP, 8.0))
}

pub fn section_label(k: &Kit, label: &str) -> El {
    text(label).font(section(k)).color(k.c.text_faint)
}

/// A subtle animated skeleton bar. `rune_kit::Skeleton` pulses on the shared wall clock and
/// holds still under reduced motion, so every loading surface uses the same motion language.
pub fn skeleton_bar(k: &Kit, width: f32, height: f32) -> El {
    Skeleton::new()
        .width(width)
        .height(height)
        .color(k.c.layer_02)
        .radius(k.radius.sm)
        .build(k)
}

/// A skeleton bar filling a fraction of its row, for responsive two-line text placeholders.
pub fn skeleton_frac(k: &Kit, height: f32, frac: f32) -> El {
    el().w_frac(frac.clamp(0.02, 1.0)).child(
        Skeleton::new()
            .height(height)
            .color(k.c.layer_02)
            .radius(k.radius.sm)
            .build(k),
    )
}

/// A skeleton circle/square tile matching an avatar or row icon.
pub fn skeleton_tile(k: &Kit, size: f32, radius: f32) -> El {
    Skeleton::new()
        .size(size, size)
        .color(k.c.layer_02)
        .radius(radius)
        .build(k)
}

/// An indeterminate progress fill inside a loading row; `grow` is the visible share.
pub fn loading_bar(k: &Kit, height: f32, grow: f32) -> El {
    el().w(0.0).grow(grow).child(
        Skeleton::new()
            .height(height)
            .color(k.c.layer_02)
            .radius(k.radius.sm)
            .build(k),
    )
}

pub fn loading_line(k: &Kit, height: f32, grow: f32) -> El {
    row()
        .w_full()
        .child(loading_bar(k, height, grow))
        .child(el().w(0.0).grow(100.0 - grow))
}

/// A section inside an already-bordered modal frame. It keeps the padded-card geometry and
/// inset fill without drawing a second border.
pub fn section_card(k: &Kit) -> El {
    col()
        .fill(k.c.bg_base)
        .radius(k.radius.lg)
        .padding(16.0)
        .gap(12.0)
}

/// A card heading with a subtle leading brand mark.
pub fn brand_title(k: &Kit, glyph: &'static Icon, label: &str) -> El {
    row()
        .gap(7.0)
        .center_y()
        .child(icon(glyph, 14.0).color(k.c.icon_muted))
        .child(card_title(k, label))
}

/// Stable ids of the app's additions to Rune's selectable-text context menu.
pub const LOOK_UP_MENU_ID: &str = "look-up";
pub const TRANSLATE_MENU_ID: &str = "translate-selection";

/// Extend the built-in selectable-text menu (Copy, plus link actions) with system Look Up on
/// Apple platforms and an explicit Translate hand-off. Attach only to prose and identifier text:
/// source and diff code keep their own selection and copy side behavior.
pub fn prose_selection(el: El) -> El {
    el.selection_menu(
        |_: &State, ctx: &SelectionMenuContext, menu: PopupMenu| {
            let term = ctx.text().trim();
            if term.is_empty() {
                return menu;
            }
            let mut menu = menu.separator();
            if cfg!(any(target_os = "macos", target_os = "ios")) {
                menu = menu.item(PopupItem::new(LOOK_UP_MENU_ID, "Look Up").symbol("book"));
            }
            menu.item(PopupItem::new(TRANSLATE_MENU_ID, "Translate…").symbol("character.bubble"))
        },
        |_: &mut State, id: &str, ctx: &SelectionMenuContext, tx: &mut Tx| {
            let term = ctx.text().trim();
            if term.is_empty() {
                return;
            }
            match id {
                LOOK_UP_MENU_ID => tx.look_up(term, ctx),
                // Rune has no native Translate binding at the pinned revision. Hand the selected
                // text to the platform's default browser only after this explicit menu pick.
                TRANSLATE_MENU_ID => open_external(tx, &translate_url(term)),
                _ => {}
            }
        },
    )
}

/// A Translate web hand-off for the current selection. Bounded so a whole-document selection
/// cannot build an unbounded URL; nothing is fetched inside the app.
fn translate_url(term: &str) -> String {
    let bounded: String = term.chars().take(800).collect();
    let mut url = String::from("https://translate.google.com/?op=translate&text=");
    for byte in bounded.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                url.push(byte as char);
            }
            b' ' => url.push_str("%20"),
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

/// Make a read-only text element selectable with the same highlight as the kit's fields. Apply
/// it only to plain labels and values: interactive children keep their own press handling, and
/// selection never changes layout or truncation. Every selectable label also gets the prose
/// selection menu (Copy + Look Up/Translate); source code never goes through this helper.
pub fn selectable_text(k: &Kit, el: El) -> El {
    prose_selection(el.selectable(true).selection_color(k.selection()))
}

/// A section label that can be selected and copied, for detail cards whose values are already
/// selectable.
pub fn selectable_section_label(k: &Kit, label: &str) -> El {
    selectable_text(k, section_label(k, label))
}

pub fn icon_el(i: &'static Icon, size: f32, c: Color) -> El {
    icon(i, size).color(c)
}

/// A rounded tile behind a row or empty-state icon. The radius follows the tile size so the
/// 22–28 point row tiles and the 38–44 point feature tiles share one shape family.
pub fn icon_tile(size: f32, i: &'static Icon, icon_size: f32, fg: Color, fill: Color) -> El {
    el().size(size, size)
        .radius((size * 0.28).round())
        .center()
        .fill(fill)
        .child(icon_el(i, icon_size, fg))
}

pub fn dot(k: &Kit, tone: Tone, size: f32) -> El {
    el().size(size, size)
        .radius(size / 2.0)
        .fill(tone_fg(k, tone))
}

pub fn badge(k: &Kit, label: impl AsRef<str>, tone: Tone) -> El {
    let fg = tone_fg(k, tone);
    row()
        .h(20.0)
        .px(7.0)
        .gap(5.0)
        .center()
        .radius(k.radius.sm + 2.0)
        .fill(fg.alpha(0.13))
        .child(text(label.as_ref()).font(k.ty.small_medium).color(fg))
}

/// Badges shared by every branch picker: the default branch is plain metadata; policy protection
/// is marked because it constrains where changes can go.
pub fn branch_badges(k: &Kit, is_default: bool, is_protected: bool) -> El {
    let mut badges = row().gap(6.0).center_y();
    if is_default {
        let help = if is_protected {
            "Default branch and protected by branch policies"
        } else {
            "Repository default branch"
        };
        badges = badges.child(
            text("default")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .help(help),
        );
    }
    if is_protected {
        badges = badges.child(
            badge(k, "protected", Tone::Info)
                .help("Protected by enabled Azure DevOps branch policies"),
        );
    }
    badges
}

/// Plain default-branch metadata shared by branch rows. The interactive protected badge is a
/// sibling control built by [`branch_protected_badge`] so rows never nest buttons inside buttons.
pub fn branch_default_label(k: &Kit, is_protected: bool) -> El {
    text("default")
        .font(k.ty.small)
        .color(k.c.text_faint)
        .help(if is_protected {
            "Default branch and protected by branch policies"
        } else {
            "Repository default branch"
        })
}

/// The keyboard-focusable protected badge used as a sibling control next to branch-row and
/// branch-trigger activation buttons. Clicking or pressing Enter/Space opens the branch-policy
/// popover anchored at `anchor_key`.
#[allow(clippy::too_many_arguments)]
pub fn branch_protected_badge(
    s: &State,
    k: &Kit,
    org_url: &str,
    project: &str,
    repository: &str,
    branch: &str,
    is_default: bool,
    anchor_key: &str,
) -> El {
    let branch_name = branch.trim().to_string();
    let repo_key = s.repo_scope_key(org_url, project, repository);
    let details = s.branch_policy_details(org_url, project, repository, &branch_name);
    let help = if details.is_empty() {
        "Branch policies".to_string()
    } else if details.len() == 1 {
        format!("Protected by {}", details[0].policy_label())
    } else {
        format!("Protected by {} branch policies", details.len())
    };
    let open = s
        .repo_branch_policy_popover
        .as_ref()
        .is_some_and(|popover| {
            popover.repo_key == repo_key
                && popover.anchor == anchor_key
                && popover.branch == branch_name
        });
    let fg = tone_fg(k, Tone::Info);
    let badge_el = row()
        .h(20.0)
        .px(7.0)
        .gap(4.0)
        .center()
        .radius(k.radius.sm + 2.0)
        .fill(if open { fg.alpha(0.22) } else { fg.alpha(0.13) })
        .child(text("protected").font(k.ty.small_medium).color(fg));
    let anchor = anchor_key.to_string();
    let press_branch = branch_name.clone();
    let key_branch = branch_name.clone();
    let key_anchor = anchor_key.to_string();
    let press_repo = repo_key.clone();
    let key_repo = repo_key;
    k.interactive(badge_el)
        .hit_slop_xy(0.0, INLINE_HIT_SLOP)
        .key(anchor_key)
        .role("button")
        .label(format!("Branch policies for {branch_name}"))
        .help(help)
        .expanded(open)
        .focusable(true)
        .focus_fill(k.c.hover)
        .focus_ring(2.0, -2.0, k.c.border_focus)
        .on_press(move |s: &mut State| {
            s.toggle_branch_policy_popover(&press_repo, &anchor, &press_branch, is_default)
        })
        .on_key(
            move |s: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
                if ev.key == rune::Key::Enter
                    || matches!(&ev.key, rune::Key::Text(text) if text == " ")
                {
                    s.toggle_branch_policy_popover(&key_repo, &key_anchor, &key_branch, is_default);
                    true
                } else {
                    false
                }
            },
        )
}

/// Secondary detail text for one branch option in a combobox.
pub fn branch_status_detail(is_default: bool, is_protected: bool) -> String {
    crate::state::branch_status_detail(is_default, is_protected)
}

pub fn avatar(k: &Kit, initials: impl AsRef<str>, size: f32, tone: Tone) -> El {
    el().size(size, size)
        .radius(size / 2.0)
        .center()
        .fill(tone_fg(k, tone).alpha(0.16))
        .child(
            text(initials.as_ref())
                .font(k.text(ts(size * 0.38, 600.0, size * 0.38 + 2.0)))
                .color(tone_fg(k, tone)),
        )
}

pub fn divider(k: &Kit) -> El {
    el().w_full().h(1.0).fill(k.c.border_muted)
}

/// The fill of the selected row in a list: a single accent tint everywhere.
pub fn selection_fill(k: &Kit) -> Color {
    k.c.bg_accent.alpha(0.08)
}

/// A vertically navigable list of rows: Up/Down rove between its focusable descendants and
/// Return presses the focused row, as in a native source list.
pub fn focus_list(el: El, label: &str) -> El {
    el.role("list").label(label).focus_group()
}

/// A 20 point hit target around an inline icon, with the same hover and tooltip as an
/// [`IconButton`](rune_kit::IconButton).
pub fn icon_action<S: 'static>(
    k: &Kit,
    i: &'static Icon,
    size: f32,
    color: Color,
    help: &str,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let press = Rc::new(on_press);
    let pointer = Rc::clone(&press);
    let key_press = Rc::clone(&press);
    k.interactive(
        el().size(INLINE_TARGET, INLINE_TARGET)
            .center()
            .radius(k.radius.sm)
            .child(icon_el(i, size, color)),
    )
    .hit_slop(INLINE_HIT_SLOP)
    .role("button")
    .label(help.to_string())
    .help(help)
    .focusable(true)
    .focus_ring(2.0, -2.0, k.c.border_focus)
    .on_press(move |s: &mut S| pointer(s))
    .on_key(move |s: &mut S, ev: &rune::KeyEvent, _: &mut rune::Tx| {
        if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ") {
            key_press(s);
            true
        } else {
            false
        }
    })
}

/// The shared 28-point top-right close control for sheets and modal headers. Every overlay
/// uses the same hit target, ghost hover surface, focus ring and tooltip.
pub fn close_button<S: 'static>(k: &Kit, help: &str, on_press: impl Fn(&mut S) + 'static) -> El {
    IconButton::new(&icons::CLOSE)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Large)
        .help(help)
        .on_press(on_press)
        .build(k)
}

/// One full-row disclosure header shared by PR sections and pipeline inspector disclosures.
/// The whole row toggles by click, Enter or Space, with hover and focus feedback across the row
/// and a single trailing chevron that points down when expanded. Nested controls passed in
/// `content` keep their own press handling.
#[allow(clippy::too_many_arguments)]
pub fn disclosure_header<S: 'static>(
    k: &Kit,
    key: impl rune::IntoMemoKey,
    label: &str,
    expanded: bool,
    collapse_help: &str,
    expand_help: &str,
    content: El,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let press = Rc::new(on_press);
    let pointer = Rc::clone(&press);
    let key_press = Rc::clone(&press);
    k.interactive(
        row()
            .w_full()
            .min_h(28.0)
            .gap(6.0)
            .center_y()
            .radius(k.radius.sm)
            .child(content.grow(1.0).min_w(0.0))
            .child(
                icon(
                    if expanded {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    12.0,
                )
                .color(k.c.icon_faint),
            ),
    )
    .key(key)
    .label(label)
    .role("button")
    .expanded(expanded)
    .help(if expanded { collapse_help } else { expand_help })
    .focusable(true)
    .focus_fill(k.c.hover)
    .no_focus_ring()
    .on_press(move |s: &mut S| pointer(s))
    .on_key(move |s: &mut S, ev: &rune::KeyEvent, _: &mut rune::Tx| {
        if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ") {
            key_press(s);
            true
        } else {
            false
        }
    })
}

/// A compact text action with a hover surface, for inline links such as "Select all".
pub fn text_action<S: 'static>(
    k: &Kit,
    label: &str,
    color: Color,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    text_action_tx(k, label, color, move |s, _| on_press(s))
}

/// [`text_action`] for an action that needs the transaction, such as opening a URL.
pub fn text_action_tx<S: 'static>(
    k: &Kit,
    label: &str,
    color: Color,
    on_press: impl Fn(&mut S, &mut rune::Tx) + 'static,
) -> El {
    let press = Rc::new(on_press);
    let pointer = Rc::clone(&press);
    let key_press = Rc::clone(&press);
    k.interactive(
        row()
            .h(INLINE_TARGET)
            .px(6.0)
            .center()
            .radius(k.radius.sm)
            .child(text(label).font(k.ty.small_medium).color(color)),
    )
    .hit_slop_xy(0.0, INLINE_HIT_SLOP)
    .role("button")
    .label(label.to_string())
    .focusable(true)
    .focus_ring(2.0, -2.0, k.c.border_focus)
    .on_press(move |s: &mut S, tx: &mut rune::Tx| pointer(s, tx))
    .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut rune::Tx| {
        if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ") {
            key_press(s, tx);
            true
        } else {
            false
        }
    })
}

pub fn checkbox(k: &Kit, on: bool) -> El {
    el().size(17.0, 17.0)
        .radius(5.0)
        .center()
        .border(
            1.0,
            if on {
                k.c.border_active
            } else {
                k.c.border_strong
            },
        )
        .fill(if on {
            k.c.bg_accent
        } else {
            Color::TRANSPARENT
        })
        .child(if on {
            icon(&icons::CHECK, 12.0).color(k.c.text_contrast)
        } else {
            el()
        })
}

/// A project row shared by onboarding and the add-organization modal.
pub fn project_option<S: 'static>(
    k: &Kit,
    project: &Project,
    chosen: bool,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let name = project.name.clone();
    let visibility = if project.visibility.is_empty() {
        String::new()
    } else if project.visibility.eq_ignore_ascii_case("private") {
        "Private".into()
    } else if project.visibility.eq_ignore_ascii_case("public") {
        "Public".into()
    } else {
        project.visibility.clone()
    };
    let description = if project.description.is_empty() {
        visibility.clone()
    } else {
        project.description.clone()
    };
    k.interactive(
        row()
            .w_full()
            .h(50.0)
            .px(9.0)
            .gap(10.0)
            .center_y()
            .radius(k.radius.md)
            .border(
                1.0,
                if chosen {
                    k.c.border_active.alpha(0.45)
                } else {
                    Color::TRANSPARENT
                },
            )
            .fill(if chosen {
                selection_fill(k)
            } else {
                Color::TRANSPARENT
            })
            .child(checkbox(k, chosen))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text(name.clone())
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base)
                            .truncate(),
                    )
                    .child(
                        text(description)
                            .font(small(k))
                            .color(k.c.text_muted)
                            .truncate(),
                    ),
            )
            .child(text(visibility).font(k.ty.small).color(k.c.text_faint)),
    )
    .key(format!("project-{name}"))
    .role("checkbox")
    .label(name.clone())
    .checked(chosen)
    .focusable(true)
    .focus_ring(2.0, -2.0, k.c.border_focus)
    .on_press(on_press)
}

/// The height of a project list viewport: as tall as its rows, up to 300 points.
pub fn project_list_height(rows: usize) -> f32 {
    let gaps = 2.0 * rows.saturating_sub(1) as f32;
    (rows as f32 * 50.0 + gaps).clamp(52.0, 300.0)
}

pub fn chip<S: 'static>(
    k: &Kit,
    label: impl Into<String>,
    selected: bool,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let label = label.into();
    let base = row()
        .h(26.0)
        .px(10.0)
        .center()
        .radius(13.0)
        .gap(6.0)
        .border(
            1.0,
            if selected {
                k.c.border_active
            } else {
                k.c.border_base
            },
        )
        .fill(if selected {
            k.c.bg_accent.alpha(0.14)
        } else {
            Color::TRANSPARENT
        })
        .child(
            text(label.clone())
                .font(k.ty.small_medium)
                .color(if selected {
                    k.c.text_accent
                } else {
                    k.c.text_muted
                }),
        );
    let press = Rc::new(on_press);
    let pointer = Rc::clone(&press);
    let key_press = Rc::clone(&press);
    k.interactive(base)
        .role("button")
        .label(label)
        .checked(selected)
        .focusable(true)
        .focus_ring(2.0, -2.0, k.c.border_focus)
        .on_press(move |s: &mut S| pointer(s))
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, _: &mut rune::Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ")
            {
                key_press(s);
                true
            } else {
                false
            }
        })
}

/// A compact mutually exclusive choice for a [`segmented_compact`] group. It takes an explicit
/// stable key and carries no count, so compact view controls can keep their test keys without
/// inventing another visual style.
pub fn segment_button<S: 'static>(
    k: &Kit,
    label: impl Into<String>,
    selected: bool,
    key: impl Into<String>,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let label = label.into();
    let key = key.into();
    let base = row()
        .h(24.0)
        .px(8.0)
        .center()
        .radius(k.radius.sm + 2.0)
        .fill(if selected {
            k.c.bg_base
        } else {
            Color::TRANSPARENT
        })
        .border(
            1.0,
            if selected {
                k.c.border_base
            } else {
                Color::TRANSPARENT
            },
        )
        .child(text(label).font(k.ty.small_medium).color(if selected {
            k.c.text_base
        } else {
            k.c.text_muted
        }))
        .key(key);
    let press = Rc::new(on_press);
    let pointer = press.clone();
    let key_press = press.clone();
    k.interactive(base)
        .focusable(true)
        .role("tab")
        .checked(selected)
        .focus_ring(2.0, -2.0, k.c.border_focus)
        .on_press(move |s: &mut S| pointer(s))
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, _: &mut rune::Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ")
            {
                key_press(s);
                true
            } else {
                false
            }
        })
}

/// A shared single-select group with WAI-ARIA `radiogroup` semantics and roving arrow-key focus.
/// Children use [`radio_segment`]; Rune's focus group auto-activates radios on arrow/Home/End
/// moves and keeps one Tab stop for the group.
pub fn segmented_radio_group(k: &Kit, label: &str) -> El {
    segmented(k)
        .role("radiogroup")
        .label(label.to_string())
        .focus_group()
}

/// One 32-point-tall radio segment with a visible focus ring, checked state and Enter/Space
/// activation for group settings such as row density.
pub fn radio_segment<S: 'static>(
    k: &Kit,
    label: impl Into<String>,
    selected: bool,
    key: impl Into<String>,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let label = label.into();
    let key = key.into();
    let base = row()
        .h(32.0)
        .px(12.0)
        .center()
        .radius(k.radius.md)
        .fill(if selected {
            k.c.bg_base
        } else {
            Color::TRANSPARENT
        })
        .border(
            1.0,
            if selected {
                k.c.border_base
            } else {
                Color::TRANSPARENT
            },
        )
        .child(text(label.clone()).font(k.ty.ui_medium).color(if selected {
            k.c.text_base
        } else {
            k.c.text_muted
        }));
    let press = Rc::new(on_press);
    let pointer = Rc::clone(&press);
    let key_press = Rc::clone(&press);
    k.interactive(base)
        .key(key)
        .role("radio")
        .label(label)
        .checked(selected)
        .focusable(true)
        .focus_ring(2.0, -2.0, k.c.border_focus)
        .on_press(move |s: &mut S| pointer(s))
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, _: &mut rune::Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ")
            {
                key_press(s);
                true
            } else {
                false
            }
        })
}

/// A compact mutually exclusive choice with a leading icon. Wide headers keep the short label;
/// compact headers drop it and rely on the tooltip while preserving the same key.
pub fn segment_icon_button<S: 'static>(
    k: &Kit,
    glyph: &'static Icon,
    label: impl Into<String>,
    show_label: bool,
    selected: bool,
    key: impl Into<String>,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let label = label.into();
    let key = key.into();
    let fg = if selected {
        k.c.text_base
    } else {
        k.c.text_muted
    };
    let mut base = row()
        .h(24.0)
        .px(if show_label { 8.0 } else { 6.0 })
        .center()
        .gap(4.0)
        .radius(k.radius.sm + 2.0)
        .fill(if selected {
            k.c.bg_base
        } else {
            Color::TRANSPARENT
        })
        .border(
            1.0,
            if selected {
                k.c.border_base
            } else {
                Color::TRANSPARENT
            },
        )
        .child(icon(glyph, 11.0).color(fg));
    if show_label {
        base = base.child(text(label.clone()).font(k.ty.small_medium).color(fg));
    }
    let press = Rc::new(on_press);
    let pointer = Rc::clone(&press);
    let key_press = Rc::clone(&press);
    k.interactive(base.key(key))
        .hit_slop_xy(
            if show_label {
                0.0
            } else {
                hit_slop_to_min(23.0)
            },
            0.0,
        )
        .role("tab")
        .label(label.clone())
        .help(label)
        .checked(selected)
        .focusable(true)
        .focus_ring(2.0, -2.0, k.c.border_focus)
        .on_press(move |s: &mut S| pointer(s))
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, _: &mut rune::Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ")
            {
                key_press(s);
                true
            } else {
                false
            }
        })
}

/// A standalone on/off chip sized to match [`segment_button`] in a compact header.
pub fn chip_compact<S: 'static>(
    k: &Kit,
    label: impl Into<String>,
    selected: bool,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let label = label.into();
    let base = row()
        .h(24.0)
        .px(8.0)
        .center()
        .radius(k.radius.sm + 2.0)
        .border(
            1.0,
            if selected {
                k.c.border_active
            } else {
                k.c.border_base
            },
        )
        .fill(if selected {
            k.c.bg_accent.alpha(0.14)
        } else {
            Color::TRANSPARENT
        })
        .child(
            text(label.clone())
                .font(k.ty.small_medium)
                .color(if selected {
                    k.c.text_accent
                } else {
                    k.c.text_muted
                }),
        );
    let press = Rc::new(on_press);
    let pointer = Rc::clone(&press);
    let key_press = Rc::clone(&press);
    k.interactive(base)
        .role("button")
        .label(label)
        .checked(selected)
        .focusable(true)
        .focus_ring(2.0, -2.0, k.c.border_focus)
        .on_press(move |s: &mut S| pointer(s))
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, _: &mut rune::Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ")
            {
                key_press(s);
                true
            } else {
                false
            }
        })
}

/// The page-aligned container for a row of [`page_tab`] controls. A single hairline under the
/// whole strip ties the tabs to the table grid instead of making them a floating capsule.
pub fn page_tab_strip(k: &Kit) -> El {
    row()
        .w_full()
        .gap(2.0)
        .items_end()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
}

/// A page-level tab with a text label, an optional count and a bottom active indicator. It stays
/// in the page flow at the full content width and is lighter than a filled capsule.
pub fn page_tab<S: 'static>(
    k: &Kit,
    label: impl Into<String>,
    count: Option<usize>,
    selected: bool,
    key: impl Into<String>,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let label = label.into();
    let key = key.into();
    let accessible = count.map_or_else(|| label.clone(), |count| format!("{label}, {count}"));
    let activate = Rc::new(on_press);
    let key_press = Rc::clone(&activate);
    let pointer = Rc::clone(&activate);
    let mut node = row()
        .h(30.0)
        .px(10.0)
        .gap(6.0)
        .center()
        .radius(k.radius.sm)
        .border_sides(
            [0.0, 0.0, 2.0, 0.0],
            if selected {
                k.c.bg_accent
            } else {
                Color::TRANSPARENT
            },
        )
        .child(
            text(label.clone())
                .font(k.ty.text_xsmall_medium)
                .color(if selected {
                    k.c.text_base
                } else {
                    k.c.text_muted
                }),
        );
    if let Some(count) = count {
        node = node.child(
            text(count.to_string())
                .font(k.ty.small_medium)
                .color(if selected {
                    k.c.text_faint
                } else {
                    k.c.text_faint.alpha(0.8)
                })
                .key(format!("{key}-count")),
        );
    }
    let node = node
        .key(key.clone())
        .label(accessible)
        .checked(selected)
        .focusable(true)
        .role("tab")
        .focus_ring(2.0, -2.0, k.c.border_focus)
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, _: &mut Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ")
            {
                key_press(s);
                true
            } else {
                false
            }
        });
    k.interactive(node).on_press(move |s: &mut S| pointer(s))
}

pub fn nav_row<S: 'static>(
    k: &Kit,
    i: &'static Icon,
    label: &str,
    selected: bool,
    shortcut: Option<&str>,
    trailing: Option<El>,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let fg = if selected {
        k.c.text_base
    } else {
        k.c.text_muted
    };
    let mut row = row()
        .h(32.0)
        .px(8.0)
        .gap(10.0)
        .center_y()
        .radius(k.radius.md)
        .fill(if selected {
            k.c.layer_02
        } else {
            Color::TRANSPARENT
        })
        .key(format!("nav-{label}"))
        .child(icon_el(
            i,
            16.0,
            if selected {
                k.c.icon_accent
            } else {
                k.c.icon_muted
            },
        ))
        .child(text(label).font(k.ty.ui_medium).color(fg).grow(1.0));
    if let Some(trailing) = trailing {
        row = row.child(trailing);
    }
    let press = Rc::new(on_press);
    let pointer = press.clone();
    let key_press = press.clone();
    let mut link = k
        .interactive(row)
        .focusable(true)
        .role("link")
        .on_press(move |s: &mut S| pointer(s))
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, _: &mut rune::Tx| {
            if ev.key == rune::Key::Enter || matches!(&ev.key, rune::Key::Text(text) if text == " ")
            {
                key_press(s);
                true
            } else {
                false
            }
        });
    if let Some(shortcut) = shortcut {
        link = link.help(format!("{} ({})", label, super::shortcut_label(shortcut)));
    }
    link
}

pub fn empty_state(
    k: &Kit,
    i: &'static Icon,
    title: &str,
    description: &str,
    action: Option<El>,
) -> El {
    let mut node = col()
        .w_full()
        .padding(36.0)
        .gap(8.0)
        .center()
        .role("group")
        .label(title.to_string())
        .child(icon_tile(40.0, i, 20.0, k.c.icon_muted, k.c.layer_02))
        .child(
            text(title)
                .font(k.text(ts(15.0, 600.0, 20.0)))
                .color(k.c.text_base),
        );
    if !description.trim().is_empty() {
        node = node.help(description.to_string()).child(
            text(description)
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .max_w(360.0)
                .center()
                .wrap(),
        );
    }
    if let Some(action) = action {
        node = node.child(action.pt(4.0));
    }
    node
}

/// The shared card/detail loading skeleton: a calm two-line placeholder whose blocks pulse with
/// the same reduced-motion-aware rhythm as every other loading surface.
pub fn loading_state(k: &Kit, label: &str) -> El {
    card(k)
        .role("status")
        .label(label.to_string())
        .help(label.to_string())
        .child(
            col()
                .w_full()
                .padding(CARD_PADDING)
                .gap(12.0)
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .center_y()
                        .child(skeleton_tile(k, 26.0, k.radius.md))
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(7.0)
                                .child(skeleton_frac(k, 10.0, 0.42))
                                .child(skeleton_frac(k, 10.0, 0.68)),
                        ),
                )
                .child(skeleton_frac(k, 9.0, 0.86))
                .child(skeleton_frac(k, 9.0, 0.54)),
        )
}

/// A short stack of animated skeleton lines for inline loading inside a card that already
/// exists (PR Commits/Updates tabs, policy cards and similar).
pub fn skeleton_lines(k: &Kit, widths: &[f32]) -> El {
    let mut lines = col().w_full().gap(8.0);
    for width in widths {
        lines = lines.child(skeleton_frac(k, 10.0, *width));
    }
    lines
}

/// One skeleton row matching the leading tile, two text lines and trailing slot of list rows.
pub fn skeleton_row(k: &Kit, density: crate::state::Density) -> El {
    row()
        .w_full()
        .min_h(density.row_h(56.0, 44.0))
        .px(12.0)
        .py(density.pad(8.0, 4.0))
        .gap(10.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .child(skeleton_tile(k, 24.0, k.radius.md))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .child(skeleton_frac(k, 10.0, 0.46))
                .child(skeleton_frac(k, 8.0, 0.28)),
        )
        .child(skeleton_bar(k, 58.0, 18.0))
}

/// A predictable list/card loading skeleton for the inbox and list screens.
pub fn loading_list_state(k: &Kit, label: &str, rows: usize, density: crate::state::Density) -> El {
    let mut body = col().w_full();
    for _ in 0..rows.max(1) {
        body = body.child(skeleton_row(k, density));
    }
    card(k)
        .w_full()
        .role("status")
        .label(label.to_string())
        .help(label.to_string())
        .child(body)
}

/// A shared error state for a missing capability or failed read: concise title, wrapped
/// message, optional selectable details, Retry and Copy details actions. `key` prefixes every
/// control; an existing `*-error` key keeps its `*-retry` sibling.
/// Consistent error actions for cards, banners and full error states: primary Retry first, then
/// Copy details when there are details to copy. Every action is Enter/Space reachable.
pub fn error_actions<S: 'static>(
    k: &Kit,
    prefix: &str,
    details: Option<String>,
    retry: impl Fn(&mut S) + 'static,
) -> El {
    let mut actions = row().gap(6.0).center_y().flex_wrap().child(
        Button::new("Retry")
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .press_on_return(true)
            .on_press(retry)
            .build(k)
            .key(format!("{prefix}-retry"))
            .hit_slop_xy(0.0, INLINE_HIT_SLOP),
    );
    if let Some(details) = details.map(|text| text.trim().to_string())
        && !details.is_empty()
    {
        let tooltip = details.clone();
        actions = actions.child(
            Button::new("Copy details")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .press_on_return(true)
                .help(tooltip)
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    s.copy_text(None, &details, Some("Error details copied".into()), tx);
                })
                .build(k)
                .key(format!("{prefix}-copy-details"))
                .hit_slop_xy(0.0, INLINE_HIT_SLOP),
        );
    }
    actions
}

pub fn error_state<S: 'static>(
    k: &Kit,
    key: &str,
    message: &str,
    details: Option<&str>,
    retry: impl Fn(&mut S) + 'static,
) -> El {
    let prefix = key.strip_suffix("-error").unwrap_or(key);
    let details = details.unwrap_or("").trim().to_string();
    col()
        .key(key)
        .w_full()
        .padding(36.0)
        .gap(12.0)
        .center()
        .role("alert")
        .label(message.to_string())
        .help(message.to_string())
        .child(icon_tile(
            40.0,
            &icons::ERROR,
            20.0,
            k.c.danger.fg,
            k.c.danger.fg.alpha(0.12),
        ))
        .child(
            text(message)
                .font(k.text(ts(15.0, 600.0, 20.0)))
                .color(k.c.text_base)
                .center()
                .wrap(),
        )
        .child(error_actions(
            k,
            prefix,
            (!details.is_empty()).then_some(details),
            retry,
        ))
}

/// A changed-line marker in a source preview. Added lines belong to the pull-request source
/// side; removed lines belong to the base side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceLineMark {
    Added,
    Removed,
}

/// A zero-width space stands in for an empty source line. Empty texts have no selectable range,
/// so without it a copied block would silently lose its blank lines. Copy handlers turn the
/// sentinel back into an empty line. Shared by the source previews and the diff code column.
pub(crate) const EMPTY_SOURCE_LINE: &str = "\u{200B}";

/// Restores blank lines in text copied from selectable source rows. Returns `None` when the
/// selection has no sentinel, so callers can fall back to Rune's drawn-text copy.
pub(crate) fn copy_with_blank_lines(text: &str) -> Option<String> {
    text.contains(EMPTY_SOURCE_LINE).then(|| {
        text.split('\n')
            .map(|line| if line == EMPTY_SOURCE_LINE { "" } else { line })
            .collect::<Vec<_>>()
            .join("\n")
    })
}

/// The drawn text for one selectable source/diff line. An empty line draws a zero-width sentinel
/// so it stays in the selection; [`copy_with_blank_lines`] removes it from the copied text.
pub(crate) fn selectable_line_text(text: &str) -> String {
    if text.is_empty() {
        EMPTY_SOURCE_LINE.to_string()
    } else {
        text.to_string()
    }
}

/// Find hits for a source preview, keyed by zero-based rendered line. The active match carries the
/// only keyed highlight, so `Tx::scroll_center_in` has exactly one target even when a split view
/// renders the same context line twice.
pub(crate) struct SourceFind<'a> {
    pub hits: &'a HashMap<usize, Vec<FindHit>>,
    pub active: Option<FindAnchor>,
    pub key_prefix: &'a str,
}

/// Paint-only highlights for one rendered line. Every match gets a normal tint; the active match
/// gets a stronger fill and an inset ring. Only the active range is keyed.
pub(crate) fn find_highlights(
    k: &Kit,
    hits: &[FindHit],
    active: Option<FindAnchor>,
    key_prefix: &str,
) -> Vec<TextHighlight> {
    find_highlights_in(k, hits, active, None, key_prefix)
}

/// [`find_highlights`] for a view that draws the whole file as one selectable text (the kit's
/// `CodeView`). Hits keep their line-relative offsets, and `line_starts` maps each hit's rendered
/// line to the byte offset where that line begins in the text. The active match keeps the same
/// `FindHit::key` as the per-line renderer, so the find bar's scroll target is unchanged.
pub(crate) fn find_highlights_in(
    k: &Kit,
    hits: &[FindHit],
    active: Option<FindAnchor>,
    line_starts: Option<&[usize]>,
    key_prefix: &str,
) -> Vec<TextHighlight> {
    let bg = if k.dark {
        k.alpha(k.c.warning.icon, 0.30)
    } else {
        k.alpha(k.c.warning.icon, 0.38)
    };
    let active_bg = if k.dark {
        k.alpha(k.c.warning.icon, 0.48)
    } else {
        k.alpha(k.c.warning.icon, 0.56)
    };
    hits.iter()
        .filter_map(|hit| {
            let start = match line_starts {
                Some(starts) => starts.get(hit.line)?.checked_add(hit.start)?,
                None => hit.start,
            };
            let end = match line_starts {
                Some(starts) => starts.get(hit.line)?.checked_add(hit.end)?,
                None => hit.end,
            };
            let is_active = active.is_some_and(|active| {
                active.part == hit.part && active.line == hit.line && active.start == hit.start
            });
            Some(if is_active {
                TextHighlight::new(start..end, active_bg)
                    .ring(k.c.warning.icon, 1.2)
                    .key(hit.key(key_prefix))
            } else {
                TextHighlight::new(start..end, bg)
            })
        })
        .collect()
}

/// Paint the filter queries over every text in an already-built result subtree. Page filters and
/// their local companions use this after filtering, so the same query drives both visibility and
/// highlighting. Text fields are skipped by the runtime, so filter inputs keep their own caret.
///
/// The first match also carries a stable key. Runtime tests can then prove that a filtered surface
/// actually painted a match, not merely removed non-matching rows. Only the first range of the
/// first matching text is keyed, so one call paints at most one keyed highlight.
pub(crate) fn highlight_filter_matches(el: El, k: &Kit, queries: &[&str], first_key: &str) -> El {
    let mut queries: Vec<&str> = queries
        .iter()
        .map(|query| query.trim())
        .filter(|query| !query.is_empty())
        .collect();
    if queries.is_empty() {
        return el;
    }
    queries.sort_unstable();
    queries.dedup();
    let bg = if k.dark {
        k.alpha(k.c.warning.icon, 0.28)
    } else {
        k.alpha(k.c.warning.icon, 0.34)
    };
    let key = first_key.to_string();
    let mut keyed = false;
    el.highlight_texts(move |text| {
        crate::find::filter_ranges(text, &queries)
            .into_iter()
            .enumerate()
            .map(|(index, range)| {
                let mut highlight = TextHighlight::new(range, bg);
                if !keyed && index == 0 {
                    highlight = highlight.key(key.clone());
                    keyed = true;
                }
                highlight
            })
            .collect::<Vec<_>>()
    })
}

/// Numbered, syntax-highlighted source rows shared by the repository explorer and the diff
/// viewer's whole-file view. The rows form one text-selection group: dragging or Shift-clicking
/// across lines selects source in order, and Cmd/Ctrl+A then Cmd/Ctrl+C copies it with line
/// breaks while the line-number gutter stays out of the copy. Callers own the surrounding banner
/// and scroll viewport (and the stable `.key(...)` used by UI tests). The preview is capped at
/// [`crate::explorer::MAX_PREVIEW_LINES`]; the returned flag says more lines were omitted.
pub fn source_text_lines(k: &Kit, path: &str, source: &str) -> (El, bool) {
    source_text_lines_with(k, path, source, false, "", |_| None)
}

/// [`source_text_lines`] with a reserved changed-line gutter. The marker closure is consulted in
/// line order, so callers can keep a cursor instead of building a per-frame lookup table. Marked
/// rows reuse the unified diff's success/danger tint and `+`/`−` gutter marker; only marked rows
/// receive a stable `key_prefix + line` key. Syntax spans and the preview cap are unchanged.
pub fn source_text_lines_with(
    k: &Kit,
    path: &str,
    source: &str,
    show_gutter: bool,
    key_prefix: &str,
    mark: impl FnMut(u32) -> Option<SourceLineMark>,
) -> (El, bool) {
    source_text_lines_with_annotations(
        k,
        path,
        source,
        show_gutter,
        key_prefix,
        mark,
        |_| None,
        None,
    )
}

/// [`source_text_lines_with`] with optional elements rendered after a source line. The annotation
/// closure is called in line order, which lets the diff's whole-file view place line threads under
/// their exact rows without building a second copy of the file.
#[allow(clippy::too_many_arguments)]
pub fn source_text_lines_with_annotations(
    k: &Kit,
    path: &str,
    source: &str,
    show_gutter: bool,
    key_prefix: &str,
    mark: impl FnMut(u32) -> Option<SourceLineMark>,
    annotation: impl FnMut(u32) -> Option<El>,
    find: Option<&SourceFind<'_>>,
) -> (El, bool) {
    source_text_lines_with_layout(
        k,
        path,
        source,
        show_gutter,
        key_prefix,
        mark,
        annotation,
        find,
        SourceRowLayout::default(),
    )
}

/// The line-comment gutter shared by the diff's whole-file rows. The viewer supplies one side, the
/// visible thread ranges, the open draft range and the selected line; the rows paint the same range
/// tint and always-visible thread indicator as the normal diff, while the add-comment affordance
/// is revealed only by the row's hover/focus group. The code column owns drag text selection; a
/// text selection mapped to the same file and side becomes a range draft when the gutter action is
/// pressed, with Shift-click kept as an explicit extension gesture.
#[derive(Clone, Debug)]
pub struct SourceCommentRows {
    side: CommentSide,
    counts: HashMap<u32, usize>,
    range: Option<(u32, u32)>,
    selected: Option<u32>,
    enabled: bool,
}

impl SourceCommentRows {
    /// A thread range can name line numbers far outside the bounded preview; counting only the
    /// first rows keeps one malformed anchor from costing per-frame work.
    const RANGE_CAP: u32 = 2_000;
    const INDICATOR_WIDTH: f32 = 20.0;

    /// Build the gutter state for one whole-file side. Ranges are `(start, end)` line numbers of
    /// threads on this side, and `range`/`selected` are filtered to `side` so the other side's
    /// draft never tints these rows.
    pub fn new(
        side: CommentSide,
        ranges: impl IntoIterator<Item = (u32, u32)>,
        range: Option<(CommentSide, u32, u32)>,
        selected: Option<(CommentSide, u32)>,
        enabled: bool,
    ) -> SourceCommentRows {
        let mut counts = HashMap::new();
        for (start, end) in ranges {
            let end = end.max(start).min(start.saturating_add(Self::RANGE_CAP));
            for line in start..=end {
                *counts.entry(line).or_insert(0) += 1;
            }
        }
        SourceCommentRows {
            side,
            counts,
            range: range
                .filter(|(range_side, _, _)| *range_side == side)
                .map(|(_, start, end)| (start, end)),
            selected: selected
                .filter(|(selected_side, _)| *selected_side == side)
                .map(|(_, line)| line),
            enabled,
        }
    }

    fn side_name(&self) -> &'static str {
        match self.side {
            CommentSide::Left => "left",
            CommentSide::Right => "right",
        }
    }

    /// Whether the gutter affordance is live. Hidden comments keep the reserved slot but add no
    /// keyed affordance, composer or hover target.
    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// The stable code-text key for one whole-file unified row, so Rune's selection callback can
    /// map a code selection back to its side and 1-based line number.
    pub(crate) fn code_key(&self, line: u32) -> String {
        format!("diff-whole-file-code-{}-{line}", self.side_name())
    }

    /// The draft tint for one row: the active selected line is stronger than the rest of the range.
    /// `None` leaves a changed-line tint or the plain row background in place.
    pub(crate) fn line_fill(&self, k: &Kit, line: u32) -> Option<Color> {
        if !self.enabled {
            return None;
        }
        if self.selected == Some(line) {
            return Some(k.c.bg_accent.alpha(0.16));
        }
        self.range
            .is_some_and(|(start, end)| start <= line && line <= end)
            .then(|| k.c.bg_accent.alpha(0.09))
    }

    /// The trailing gutter slot. With comments visible it is the comment affordance (plus a count
    /// for existing threads); hidden comments keep the slot so toggling never shifts the code.
    fn indicator(&self, k: &Kit, line: u32) -> El {
        if !self.enabled {
            return el().w(Self::INDICATOR_WIDTH);
        }
        let count = self.counts.get(&line).copied().unwrap_or(0);
        if count > 0 {
            return row()
                .w(Self::INDICATOR_WIDTH)
                .gap(2.0)
                .center_y()
                .child(icon_el(&icons::COMMENT, 11.0, k.c.icon_accent))
                .child(if count > 1 {
                    text(count.to_string())
                        .font(k.ty.small)
                        .color(k.c.icon_accent)
                } else {
                    el()
                });
        }
        el().w(Self::INDICATOR_WIDTH)
            .center_y()
            .group_opacity(0.0, 1.0)
            .child(icon_el(
                &icons::COMMENT,
                11.0,
                if self.selected == Some(line) {
                    k.c.icon_accent.alpha(0.8)
                } else {
                    k.c.icon_faint.alpha(0.55)
                },
            ))
            .key(format!(
                "diff-whole-file-comment-{}-{line}",
                self.side_name()
            ))
            .help(format!("Comment on line {line}"))
    }

    /// Make one rendered gutter the line-comment target. Plain press comments on the selected
    /// code range on this side when there is one, or starts a single-line draft; Shift-click
    /// extends the open draft on this file and side. `press_on_down` lets the handler read the
    /// selection range before Rune clears the selection for the press. Nothing here posts or
    /// fetches.
    fn decorate_gutter(&self, gutter: El, line: u32) -> El {
        if !self.enabled {
            return gutter;
        }
        let side = self.side;
        // The row is the hover group; keep the gutter free of nearer hover paint so hovering the
        // code also reveals this gutter's affordance.
        gutter
            .press_on_down()
            .key(format!("diff-whole-file-line-{}-{line}", self.side_name()))
            .help(format!(
                "Comment on line {line}. Shift-click another line to extend"
            ))
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                if let Some(view) = s.diff_view.as_mut()
                    && view.split_copy_side != Some(side)
                {
                    view.split_copy_side = Some(side);
                }
                s.comment_on_diff_gutter(side, line, tx.mods().shift);
            })
    }

    /// Add this side's comment slot and gesture to a gutter the caller already built. The
    /// whole-file split composes its own line numbers and markers, so it reuses this instead of
    /// rebuilding the shared row loop.
    pub fn augment_gutter(&self, k: &Kit, gutter: El, line: u32) -> El {
        self.decorate_gutter(gutter.child(self.indicator(k, line)), line)
    }
}

/// How shared source rows lay out. The repository explorer and source previews wrap; the diff
/// viewer's whole-file mode follows its per-view Wrap toggle and lays unwrapped lines out at their
/// natural width inside a horizontal scroll viewport.
#[derive(Clone, Debug)]
pub struct SourceRowLayout {
    pub wrap: bool,
    /// The pane width from the scroll viewport, so inline cards stay readable when code is wide.
    pub viewport: Option<f32>,
    /// Natural width of the widest unwrapped line, including the gutter.
    pub content: f32,
    /// Paint-only word highlights by 1-based line number, for the whole-file view's paired
    /// changed lines. Find hits are painted after these, so a match always wins.
    pub highlights: Option<Rc<HashMap<u32, Vec<TextHighlight>>>>,
    /// Line-comment gutter for the diff's whole-file view. `None` keeps the repository explorer's
    /// read-only rows exactly as they were.
    pub comments: Option<SourceCommentRows>,
}

impl Default for SourceRowLayout {
    fn default() -> Self {
        SourceRowLayout {
            wrap: true,
            viewport: None,
            content: 0.0,
            highlights: None,
            comments: None,
        }
    }
}

/// A solid colour that paints `tint` over `base`. Sticky gutters and unwrapped rows need an
/// opaque fill because a translucent tint would let code scroll through the gutter.
pub(crate) fn opaque_over(base: Color, tint: Color) -> Color {
    if tint.a <= 0.0 {
        base
    } else {
        base.mix(tint, tint.a.clamp(0.0, 1.0)).alpha(1.0)
    }
}

/// [`source_text_lines_with_annotations`] with an explicit layout. Callers that wrap keep the
/// shared default; the diff's whole-file view passes the viewer's Wrap state.
#[allow(clippy::too_many_arguments)]
pub fn source_text_lines_with_layout(
    k: &Kit,
    path: &str,
    source: &str,
    show_gutter: bool,
    key_prefix: &str,
    mut mark: impl FnMut(u32) -> Option<SourceLineMark>,
    mut annotation: impl FnMut(u32) -> Option<El>,
    find: Option<&SourceFind<'_>>,
    layout: SourceRowLayout,
) -> (El, bool) {
    let (preview, truncated) = crate::explorer::preview_slice(source);
    let highlighted = Highlighter::builtin().highlight(lang_for_path(path), preview);
    let theme = SyntaxTheme::from_kit(k);
    let spans = theme.spans(&highlighted, 0);
    // Every rendered line is one selectable text in a single group, so a drag or Shift-click
    // across rows selects source in order and Cmd/Ctrl+A copies the visible file. Line numbers
    // and the changed-line gutter stay non-selectable and are skipped by the copy. A blank line
    // draws a zero-width space so it still has a selectable range; the group's copy closure
    // turns that sentinel back into an empty line.
    let mut lines = col()
        .gap(0.0)
        .py(6.0)
        .selection_group(true)
        .selection_copy(|selection| copy_with_blank_lines(selection.text()));
    if layout.comments.is_some() {
        lines = lines.on_selection_change(super::diff::note_diff_selection);
    }
    lines = if layout.wrap {
        lines.w_full()
    } else {
        lines.min_w(layout.content)
    };
    let mut offset = 0usize;
    let mut span_cursor = 0usize;
    for (index, raw) in preview.split_inclusive('\n').enumerate() {
        let line_start = offset;
        offset += raw.len();
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let (mut display, clip_end) = crate::find::preview_line_text(line);
        let line_spans =
            spans_for_line(&spans, &mut span_cursor, line_start, line_start + clip_end);
        if display.is_empty() {
            // An empty text has no selectable range. The sentinel keeps this row in the
            // selection and is removed when the group is copied.
            display.push_str(EMPTY_SOURCE_LINE);
        }
        let line_no = index as u32 + 1;
        let mut gutter = row().min_h(18.0).items_start().child(
            text(line_no.to_string())
                .font(k.ty.mono)
                .color(k.c.text_faint)
                .w(42.0)
                .pr(8.0),
        );
        let mut row_fill = Color::TRANSPARENT;
        let mut gutter_glyph = None;
        let mut marked = false;
        if show_gutter {
            let mark = mark(line_no);
            let (glyph, color) = match mark {
                Some(SourceLineMark::Added) => ("+", k.c.success.fg),
                Some(SourceLineMark::Removed) => ("−", k.c.danger.fg),
                None => ("", k.c.text_faint),
            };
            marked = mark.is_some();
            if marked {
                row_fill = color.alpha(0.09);
            }
            gutter_glyph = Some((glyph, color));
        }
        // The open draft range wins over the changed-line tint, exactly as it does in Diff mode.
        let comment_fill = layout
            .comments
            .as_ref()
            .and_then(|comments| comments.line_fill(k, line_no));
        if let Some(fill) = comment_fill {
            row_fill = fill;
        }
        if let Some((glyph, color)) = gutter_glyph {
            gutter = gutter.child(text(glyph).font(k.ty.mono).color(color).w(14.0));
        }
        if let Some(comments) = &layout.comments {
            gutter = comments.augment_gutter(k, gutter, line_no);
        }
        if !layout.wrap {
            gutter = gutter
                .fill(opaque_over(k.c.bg_base, row_fill))
                .sticky_left(0.0);
        } else if row_fill.a > 0.0 {
            // Keep the gutter inside the row's tint; the row already paints it, but the fill makes
            // the covered range legible and testable without a second per-line key.
            gutter = gutter.fill(row_fill);
        }
        let mut line_row = row().min_h(18.0).items_start().px(4.0);
        line_row = if layout.wrap {
            line_row.w_full()
        } else {
            line_row.w(layout.content)
        };
        if row_fill.a > 0.0 {
            line_row = line_row.fill(row_fill);
        }
        if marked {
            line_row = line_row.key(format!("{key_prefix}{line_no}"));
        }
        if layout
            .comments
            .as_ref()
            .is_some_and(SourceCommentRows::is_enabled)
        {
            line_row = line_row.hover_group();
        }
        let mut code = rich(display, line_spans)
            .font(k.ty.mono)
            .color(k.c.text_base)
            .selectable(true)
            .selection_color(k.selection());
        if let Some(comments) = &layout.comments {
            code = code.key(comments.code_key(line_no));
        }
        code = if layout.wrap {
            code.wrap_anywhere().grow(1.0)
        } else {
            code.nowrap()
        };
        if let Some(highlights) = layout
            .highlights
            .as_ref()
            .and_then(|highlights| highlights.get(&line_no))
        {
            code = code.text_highlights(highlights.iter().cloned());
        }
        if let Some(find) = find
            && let Some(hits) = find.hits.get(&index)
        {
            // Painted after the whole-file word highlights, so a find match wins.
            code = code.text_highlights(find_highlights(k, hits, find.active, find.key_prefix));
        }
        lines = lines.child(line_row.child(gutter).child(code));
        if let Some(extra) = annotation(line_no) {
            let extra = if !layout.wrap {
                match layout.viewport {
                    Some(width) => extra.w(width).sticky_left(0.0),
                    None => extra,
                }
            } else {
                extra
            };
            lines = lines.child(extra);
        }
    }
    (lines, truncated)
}

/// One rendered line of a [`SourcePreview`]. `display` already carries the clipped-line ellipsis
/// and the empty-line sentinel used by the shared selection-copy helpers.
pub(crate) struct SourcePreviewLine {
    pub(crate) display: String,
    start: usize,
    end: usize,
}

/// A bounded, syntax-highlighted source preview that can be asked for lines in paired-column
/// order. The whole-file split renders Base and Source rows by line number, so it cannot reuse the
/// one-file-at-a-time loop above without highlighting each side twice.
pub(crate) struct SourcePreview {
    lines: Vec<SourcePreviewLine>,
    spans: Vec<rune::Span>,
    span_cursor: usize,
    truncated: bool,
}

impl SourcePreview {
    pub(crate) fn new(k: &Kit, path: &str, source: &str) -> SourcePreview {
        let (preview, truncated) = crate::explorer::preview_slice(source);
        let highlighted = Highlighter::builtin().highlight(lang_for_path(path), preview);
        let spans = SyntaxTheme::from_kit(k).spans(&highlighted, 0);
        let mut lines = Vec::new();
        let mut offset = 0usize;
        for raw in preview.split_inclusive('\n') {
            let line_start = offset;
            offset += raw.len();
            let line = raw.strip_suffix('\n').unwrap_or(raw);
            let (mut display, clip_end) = crate::find::preview_line_text(line);
            if display.is_empty() {
                display.push_str(EMPTY_SOURCE_LINE);
            }
            lines.push(SourcePreviewLine {
                display,
                start: line_start,
                end: line_start + clip_end,
            });
        }
        SourcePreview {
            lines,
            spans,
            span_cursor: 0,
            truncated,
        }
    }

    pub(crate) fn truncated(&self) -> bool {
        self.truncated
    }

    pub(crate) fn line(&self, line_no: u32) -> Option<&SourcePreviewLine> {
        let index = usize::try_from(line_no).ok()?.checked_sub(1)?;
        self.lines.get(index)
    }

    /// The syntax spans for one 1-based line. Callers request lines in increasing order, matching
    /// the one-pass cursor in [`spans_for_line`].
    pub(crate) fn spans_for(&mut self, line_no: u32) -> Vec<rune::Span> {
        let Some(index) = usize::try_from(line_no).ok().and_then(|n| n.checked_sub(1)) else {
            return Vec::new();
        };
        let Some(line) = self.lines.get(index) else {
            return Vec::new();
        };
        let (start, end) = (line.start, line.end);
        spans_for_line(&self.spans, &mut self.span_cursor, start, end)
    }
}

/// Syntax spans for a list of independent code lines, aligned by index. The lines are highlighted
/// once as a joined source so keywords, strings and comments keep their context, then each
/// line's spans are shifted onto its own text. Used by the commit diff rows; the whole-file
/// preview keeps its line-addressed [`SourcePreview`].
pub(crate) fn syntax_highlight_lines(k: &Kit, path: &str, lines: &[&str]) -> Vec<Vec<rune::Span>> {
    if lines.is_empty() {
        return Vec::new();
    }
    let joined = lines.join("\n");
    let highlighted = Highlighter::builtin().highlight(lang_for_path(path), &joined);
    let spans = SyntaxTheme::from_kit(k).spans(&highlighted, 0);
    let mut cursor = 0usize;
    let mut offset = 0usize;
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let start = offset;
        let end = start + line.len();
        out.push(spans_for_line(&spans, &mut cursor, start, end));
        offset = end + 1;
    }
    out
}

/// Shift the whole-preview syntax spans onto one rendered line and clamp them to the line's
/// visible text. `cursor` moves forward only, so long files cost one pass over their spans.
fn spans_for_line(
    spans: &[rune::Span],
    cursor: &mut usize,
    start: usize,
    end: usize,
) -> Vec<rune::Span> {
    while *cursor < spans.len() && spans[*cursor].end as usize <= start {
        *cursor += 1;
    }
    let mut out = Vec::new();
    let mut index = *cursor;
    while index < spans.len() && (spans[index].start as usize) < end {
        let span_start = (spans[index].start as usize).max(start);
        let span_end = (spans[index].end as usize).min(end);
        if span_start < span_end {
            out.push(rune::Span {
                start: (span_start - start) as u32,
                end: (span_end - start) as u32,
                ..spans[index].clone()
            });
        }
        index += 1;
    }
    out
}

/// A compact extension tile stands in for a file-type icon: three characters and a category
/// colour survive at 20 points, while real file-type icons would need a new icon set.
/// Keyboard handling shared by the detail and diff composers while the mention list is open.
/// Enter/Tab insert the highlighted person; Escape closes the list; Up/Down move the selection.
/// When the list has no rows, Enter falls through to the existing submit behavior.
pub fn mention_input_key(s: &mut State, ev: &rune::KeyEvent, surface: MentionSurface) -> bool {
    match ev.key {
        rune::Key::Up => s.move_mention_selection(surface, -1),
        rune::Key::Down => s.move_mention_selection(surface, 1),
        rune::Key::Escape => s.close_mention(surface),
        rune::Key::Enter | rune::Key::Tab if !ev.mods.shift => {
            if s.insert_selected_mention(surface) {
                true
            } else {
                // While the list is open, Enter/Tab must not submit the comment underneath it.
                s.mention_open(surface)
            }
        }
        _ => false,
    }
}

/// The inline `@mention` result list above a composer footer. It is deliberately part of the
/// composer card so it never pushes the page or opens a modal; clicking a row inserts the
/// selected identity.
pub fn mention_results(k: &Kit, mention: &MentionState, surface: MentionSurface) -> El {
    let mut list = col()
        .key("pr-mention-results")
        .w_full()
        .min_w(0.0)
        .gap(1.0)
        .padding(4.0)
        .radius(k.radius.sm)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_muted);
    if mention.loading {
        return list
            .child(
                row()
                    .w_full()
                    .gap(7.0)
                    .padding(3.0)
                    .center_y()
                    .child(el().size(16.0, 16.0).radius(8.0).fill(k.c.layer_02))
                    .child(
                        col()
                            .grow(1.0)
                            .gap(4.0)
                            .child(
                                row()
                                    .w_full()
                                    .child(
                                        el().h(8.0)
                                            .w(0.0)
                                            .grow(44.0)
                                            .radius(k.radius.sm)
                                            .fill(k.c.layer_02),
                                    )
                                    .child(el().w(0.0).grow(56.0)),
                            )
                            .child(
                                row()
                                    .w_full()
                                    .child(
                                        el().h(8.0)
                                            .w(0.0)
                                            .grow(30.0)
                                            .radius(k.radius.sm)
                                            .fill(k.c.layer_02),
                                    )
                                    .child(el().w(0.0).grow(70.0)),
                            ),
                    ),
            )
            .key("pr-mention-results");
    }
    if let Some(error) = &mention.error {
        return list.child(
            text(error.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .wrap_anywhere()
                .key("pr-mention-results"),
        );
    }
    if mention.results.is_empty() {
        return list.child(
            text("No people found")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key("pr-mention-results"),
        );
    }
    for (index, identity) in mention.results.iter().take(6).enumerate() {
        let selected = mention.selected == index;
        let mut result = row()
            .w_full()
            .min_w(0.0)
            .gap(7.0)
            .padding(3.0)
            .center_y()
            .radius(k.radius.sm)
            .fill(if selected {
                k.c.bg_accent.alpha(0.14)
            } else {
                Color::TRANSPARENT
            })
            .child(avatar(
                k,
                initials_from(&identity.display_name),
                16.0,
                Tone::Accent,
            ))
            .child(
                text(identity.display_name.clone())
                    .font(k.ty.small_medium)
                    .color(k.c.text_base)
                    .grow(1.0)
                    .truncate(),
            )
            .child(
                text(identity.unique_name.clone())
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .truncate(),
            )
            .key(format!("pr-mention-{index}"))
            .help(format!(
                "Insert @{} into the comment",
                identity.display_name
            ));
        if selected {
            result = result.border(1.0, k.c.border_active);
        }
        list = list.child(
            k.interactive(result)
                .hit_slop_xy(0.0, hit_slop_to_min(22.0))
                .on_press(move |s: &mut State| {
                    s.insert_mention(surface, index);
                }),
        );
    }
    list
}

fn initials_from(name: &str) -> String {
    let mut initials = name
        .split_whitespace()
        .filter_map(|part| part.chars().next())
        .take(2)
        .collect::<String>();
    if initials.is_empty() {
        initials = name.chars().take(2).collect();
    }
    initials.to_ascii_uppercase()
}

pub fn banner(k: &Kit, tone: Tone, title: &str, body: &str, action: Option<El>) -> El {
    banner_with(k, tone, title, body, action, false)
}

/// A [`banner`] whose title and body are selectable, for read-only detail cards such as policy
/// errors. The optional action stays a normal pressable control.
pub fn selectable_banner(k: &Kit, tone: Tone, title: &str, body: &str, action: Option<El>) -> El {
    banner_with(k, tone, title, body, action, true)
}

fn banner_with(
    k: &Kit,
    tone: Tone,
    title: &str,
    body: &str,
    action: Option<El>,
    selectable: bool,
) -> El {
    let fg = tone_fg(k, tone);
    let mut title_el = text(title)
        .font(k.ty.ui_medium)
        .color(k.c.text_base)
        .w_full()
        .wrap();
    let mut body_el = text(body)
        .font(small(k))
        .color(k.c.text_muted)
        .w_full()
        .wrap_anywhere();
    if selectable {
        title_el = selectable_text(k, title_el);
        body_el = selectable_text(k, body_el);
    }
    let mut node = row()
        .w_full()
        .padding(12.0)
        .gap(10.0)
        .center_y()
        .radius(k.radius.md)
        .fill(fg.alpha(0.09))
        .border(1.0, fg.alpha(0.22))
        .child(icon_tile(
            26.0,
            match tone {
                Tone::Success => &crate::icons::CHECK,
                Tone::Danger => &crate::icons::ERROR,
                Tone::Warning => &crate::icons::WARNING,
                _ => &crate::icons::ERROR,
            },
            14.0,
            fg,
            fg.alpha(0.12),
        ))
        .child(col().grow(1.0).gap(2.0).child(title_el).child(body_el));
    if let Some(action) = action {
        node = node.child(action);
    }
    node
}

/// One concise visible sentence for an offline error; the raw error stays in the tooltip and
/// Copy details action instead of becoming a wall of text on the page.
fn offline_summary(error: &str) -> String {
    const REPEATED: &str = "showing cached data";
    let mut reason = error.trim().to_string();
    loop {
        let lower = reason.to_ascii_lowercase();
        let Some(start) = lower.find(REPEATED) else {
            break;
        };
        let end = start + REPEATED.len();
        let before = reason[..start].trim_end();
        let after = reason[end..]
            .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '.' | ',' | ';' | ':'))
            .trim();
        reason = match (before.is_empty(), after.is_empty()) {
            (true, true) => String::new(),
            (true, false) => after.to_string(),
            (false, true) => before.to_string(),
            (false, false) => format!("{before} {after}"),
        };
    }
    let mut summary = reason
        .split_once(". ")
        .map_or(reason.as_str(), |(first, _)| first)
        .trim()
        .trim_end_matches('.')
        .to_string();
    if summary.len() > 140 {
        let mut cut = 137;
        while !summary.is_char_boundary(cut) {
            cut -= 1;
        }
        summary.truncate(cut);
        summary.push('…');
    }
    if summary.is_empty() {
        "The last sync failed".into()
    } else {
        summary
    }
}

/// The banner shown above stale content when the last sync failed.
pub fn offline_banner<S: 'static>(k: &Kit, error: &str, retry: impl Fn(&mut S) + 'static) -> El {
    let summary = offline_summary(error);
    let actions = error_actions(k, "offline-banner", Some(error.to_string()), retry);
    selectable_banner(
        k,
        Tone::Warning,
        "Showing cached data",
        &summary,
        Some(actions),
    )
    .help(error.trim().to_string())
}

/// A compact inline error banner: one concise title, Retry and Copy details. Raw error text is
/// kept in the Copy details tooltip instead of stacking a second paragraph on the page.
pub fn error_banner<S: 'static>(
    k: &Kit,
    key: &str,
    title: &str,
    error: &str,
    retry: impl Fn(&mut S) + 'static,
) -> El {
    let prefix = key.strip_suffix("-error").unwrap_or(key);
    let details = error.trim().to_string();
    let fg = k.c.danger.fg;
    let actions = error_actions(k, prefix, (!details.is_empty()).then_some(details), retry);
    row()
        .key(key)
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(10.0)
        .center_y()
        .radius(k.radius.md)
        .fill(fg.alpha(0.09))
        .border(1.0, fg.alpha(0.22))
        .role("alert")
        .label(title.to_string())
        .help(error.trim().to_string())
        .child(icon(&icons::ERROR, 14.0).color(fg))
        .child(
            text(title)
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        )
        .child(actions)
}

pub fn run_tone(run: &PipelineRun) -> Tone {
    match run.outcome() {
        RunOutcome::Running | RunOutcome::Queued | RunOutcome::Cancelling => Tone::Info,
        RunOutcome::Failed => Tone::Danger,
        RunOutcome::Succeeded => Tone::Success,
        RunOutcome::Canceled | RunOutcome::Completed => Tone::Muted,
    }
}

pub fn run_label(run: &PipelineRun) -> &'static str {
    run.outcome().label()
}

pub fn pr_tone(pr: &PullRequest) -> Tone {
    if pr.draft {
        Tone::Muted
    } else if pr.is_merged() {
        Tone::Success
    } else if pr.merge_status.eq_ignore_ascii_case("conflicts") {
        Tone::Warning
    } else {
        Tone::Accent
    }
}

pub fn pr_state_label(pr: &PullRequest) -> &'static str {
    if pr.draft {
        "Draft"
    } else if pr.is_merged() {
        "Merged"
    } else if pr.is_active() {
        "Open"
    } else {
        "Closed"
    }
}
