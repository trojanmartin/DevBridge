//! Transient Open Azure DevOps link modal. It is never persisted and never writes anywhere:
//! the only actions are navigating to a cached target or fetching one pull request directly.

use rune::{El, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Field, Kit, Spinner, TextInput};

use super::components::*;
use super::overlays::{modal_frame, modal_header};
use crate::icons;
use crate::state::State;

pub fn modal(s: &State, k: &Kit) -> El {
    let form = &s.link_form;
    let mut content = col().w_full().gap(14.0).child(modal_header(
        k,
        "Open Azure DevOps link",
        "Paste a pull request, pipeline run or repository URL.",
        |s: &mut State| s.close_link_form(),
    ));

    content = content.child(
        Field::new()
            .label("Azure DevOps URL")
            .suffix("Works with pull request, pipeline run and repository links. If the repository is not synced, the link opens in your browser.")
            .control(
                TextInput::new(&form.url)
                    .label("Azure DevOps URL")
                    .placeholder(
                        "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915",
                    )
                    .leading_icon(&icons::LINK)
                    .leading_icon_size(15.0)
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.link_form.url)
                    .on_submit(|s: &mut State, tx: &mut Tx| {
                        s.submit_link_form();
                        s.flush_pending_external_url(tx);
                    })
                    .build(k)
                    .key("ado-link-input"),
            )
            .build(k),
    );

    if form.busy {
        let pending = form.pending.as_ref();
        let label = match pending {
            Some(link) => format!(
                "Opening PR #{} from {} · {}…",
                link.id, link.repository, link.project
            ),
            None => "Opening pull request…".to_string(),
        };
        content = content.child(
            row()
                .key("ado-link-loading")
                .w_full()
                .gap(9.0)
                .center_y()
                .child(Spinner::new().size(14.0).color(k.c.icon_accent).build(k))
                .child(text(label).font(k.ty.ui).color(k.c.text_muted)),
        );
    }

    if let Some(error) = &form.error {
        content = content.child(
            banner(k, Tone::Danger, "Could not open link", error, None).key("ado-link-error"),
        );
    }

    content = content.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                Button::new(if form.busy { "Opening…" } else { "Open" })
                    .variant(ButtonVariant::Submit)
                    .icon(&icons::LINK)
                    .disabled(form.busy || form.url.text.trim().is_empty())
                    .on_press_tx(|s: &mut State, tx: &mut Tx| {
                        s.submit_link_form();
                        s.flush_pending_external_url(tx);
                    })
                    .build(k)
                    .key("ado-link-submit"),
            )
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::GhostMuted)
                    .on_press(|s: &mut State| s.close_link_form())
                    .build(k)
                    .key("ado-link-cancel"),
            )
            .child(el().grow(1.0))
            .child(
                text("No settings change")
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            ),
    );
    content = content.child(
        text("A cached PR opens in the workspace. Unsynced repositories, unknown projects and links that cannot be navigated open in your browser instead.")
            .font(k.ty.small)
            .color(k.c.text_faint),
    );

    modal_frame(k, "ado-link-modal", 580.0, content, |s: &mut State| {
        s.close_link_form()
    })
}
