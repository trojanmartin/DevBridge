//! First-run setup: Azure CLI or personal access token sign-in, REST connection note, and
//! connecting organizations.

use rune::{Cx, El, Icon, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Field, IconButton, IconButtonVariant, Kit, ScrollBar,
    Spinner, TextInput,
};

use super::components::*;
use crate::az_rest::AuthMethod;
use crate::icons;
use crate::state::State;

pub fn view(s: &State, cx: &Cx<State>, k: &Kit) -> El {
    let inset = super::brand_leading(cx, 18.0);
    // Keep the setup header clear of the Windows caption buttons.
    let trailing = cx.chrome_insets().trailing;
    let mut page = col().key("setup").w_full().h_full().fill(k.c.page);

    let theme_icon = if k.dark { &icons::MOON } else { &icons::SUN };
    page = page.child(
        row()
            .w_full()
            .h(super::TITLEBAR_HEIGHT)
            .pl(inset)
            .pr(22.0 + trailing)
            .gap(10.0)
            .center_y()
            .window_drag()
            .child(
                el().size(26.0, 26.0)
                    .radius(7.0)
                    .center()
                    .fill(k.c.bg_accent)
                    .child(
                        text("D")
                            .font(ts(14.0, 700.0, 16.0))
                            .color(k.c.text_contrast),
                    ),
            )
            .child(
                text("DevBridge")
                    .font(ts(14.0, 600.0, 18.0))
                    .color(k.c.text_base),
            )
            .child(el().grow(1.0))
            .child(
                IconButton::new(theme_icon)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help(format!("Theme: {}", s.theme.label()))
                    .on_press_tx(|s: &mut State, tx: &mut rune::Tx| s.cycle_theme(tx))
                    .build(k),
            )
            .child(
                Button::new("Recheck")
                    .variant(ButtonVariant::GhostMuted)
                    .icon(&icons::REFRESH)
                    .on_press(|s: &mut State| {
                        s.env_loading = true;
                        s.env_checked = false;
                        s.probe_environment();
                    })
                    .build(k),
            ),
    );

    let mut body = col().w(760.0).gap(22.0).child(
        col()
            .gap(7.0)
            .child(
                text("One calm place for Azure DevOps.")
                    .font(headline(k))
                    .color(k.c.text_base),
            )
            .child(
                text("Repositories, pull requests and pipelines in one calm view.")
                    .font(ts(14.0, 400.0, 21.0))
                    .color(k.c.text_muted)
                    .max_w(620.0),
            ),
    );

    body = body.child(environment_card(s, k));

    if s.ready() {
        body = body.child(org_card(s, k));
        body = body.child(explore_card(k));
    }

    body = body.child(
        text("OAuth tokens stay in memory; a personal access token stays in your keychain.")
            .font(small(k))
            .color(k.c.text_faint)
            .w_full()
            .wrap_anywhere(),
    );

    page.child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(rune::ScrollSpec::default())
            .child(
                col()
                    .key("setup-content")
                    .w_full()
                    .padding(36.0)
                    .pt(48.0)
                    .items_center()
                    .child(body),
            )
            .scroll_bar_styled(
                rune_kit::ScrollBarStyle::from_kit(k)
                    .always_visible()
                    .thumb(k.c.text_faint)
                    .thumb_hover(k.c.text_muted)
                    .track(k.c.layer_02),
            ),
    )
}

fn environment_card(s: &State, k: &Kit) -> El {
    let mut card = padded_card(k).gap(14.0).child(
        row()
            .w_full()
            .gap(10.0)
            .center_y()
            .child(card_title(k, "1 · Sign in to Azure DevOps").grow(1.0))
            .child(if s.env_loading {
                Spinner::new().size(14.0).color(k.c.icon_muted).build(k)
            } else {
                badge(
                    k,
                    if s.ready() { "Ready" } else { "Action needed" },
                    if s.ready() {
                        Tone::Success
                    } else {
                        Tone::Warning
                    },
                )
            }),
    );

    card = card.child(
        text("Choose how DevBridge signs in. Change it later in Settings.")
            .font(small(k))
            .color(k.c.text_muted)
            .w_full()
            .wrap_anywhere(),
    );
    card = card.child(
        row()
            .w_full()
            .gap(10.0)
            .flex_wrap()
            .child(auth_choice(
                s,
                k,
                AuthMethod::AzureCli,
                "Azure CLI",
                "Use your existing `az login` session.",
                "setup-auth-azure-cli",
            ))
            .child(auth_choice(
                s,
                k,
                AuthMethod::Pat,
                "Personal access token",
                "Use a token stored in the OS keychain.",
                "setup-auth-pat",
            )),
    );

    card = card.child(
        text(match s.auth_method {
            AuthMethod::AzureCli => "REST reads; the CLI only mints an OAuth token.",
            AuthMethod::Pat => "REST reads; the token stays in the OS keychain.",
        })
        .font(small(k))
        .color(k.c.text_muted)
        .w_full()
        .wrap_anywhere()
        .key("rest-connection"),
    );

    card = match s.auth_method {
        AuthMethod::AzureCli => card.child(cli_auth(s, k)),
        AuthMethod::Pat => card.child(pat_auth(s, k)),
    };

    if let Some(error) = &s.env.error
        && !s.ready()
        && !s.env_loading
    {
        card = card.child(
            text(error.clone())
                .font(small(k))
                .color(k.c.text_faint)
                .max_w(660.0),
        );
    }
    card
}

fn auth_choice(s: &State, k: &Kit, method: AuthMethod, title: &str, detail: &str, key: &str) -> El {
    let selected = s.auth_method == method;
    k.interactive(
        row()
            .grow(1.0)
            .min_w(280.0)
            .padding(12.0)
            .gap(10.0)
            .radius(k.radius.lg)
            .border(
                1.0,
                if selected {
                    k.c.border_active.alpha(0.45)
                } else {
                    k.c.border_muted
                },
            )
            .fill(if selected {
                selection_fill(k)
            } else {
                k.c.layer_01
            })
            .child(checkbox(k, selected))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(3.0)
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(text(title).font(k.ty.ui_medium).color(k.c.text_base))
                            .child(if selected {
                                badge(k, "Selected", Tone::Accent)
                            } else {
                                el()
                            }),
                    )
                    .child(text(detail).font(k.ty.small).color(k.c.text_muted).wrap()),
            ),
    )
    .key(key)
    .on_press(move |s: &mut State| s.set_auth_method(method))
}

fn cli_auth(s: &State, k: &Kit) -> El {
    let installed = s.env.installed;
    let logged_in = s.env.logged_in;
    let mut card = col().w_full().gap(14.0);

    card = card.child(step_row(
        k,
        "Azure CLI",
        if s.env_loading {
            "Checking `az` on PATH…".into()
        } else if installed {
            format!(
                "{} installed",
                s.env.version.clone().unwrap_or_else(|| "az".into())
            )
        } else {
            "Not installed.".into()
        },
        installed,
        if installed {
            None
        } else {
            Some(
                Button::new("Install guide")
                    .variant(ButtonVariant::Outline)
                    .on_press_tx(|_: &mut State, tx: &mut rune::Tx| {
                        open_external(tx, azure_cli_install_url());
                    })
                    .build(k)
                    .key("setup-cli-install-guide"),
            )
        },
    ));

    if !installed && !s.env_loading {
        card = card.child(command(
            k,
            if cfg!(windows) {
                "winget install Microsoft.AzureCLI"
            } else if cfg!(target_os = "macos") {
                "brew install azure-cli"
            } else {
                "curl -sL https://aka.ms/InstallAzureCLIDeb | sudo bash"
            },
            "Then Recheck.",
        ));
    }

    card = card.child(step_row(
        k,
        "Azure CLI sign-in",
        if s.env_loading {
            "Checking `az account show`…".into()
        } else if logged_in {
            match &s.env.user {
                Some(user) => format!("Signed in as {}", user.unique_name),
                None => "Signed in".into(),
            }
        } else {
            "Run `az login`, then Recheck.".into()
        },
        logged_in,
        None,
    ));
    if installed && !logged_in && !s.env_loading {
        card = card.child(command(
            k,
            "az login",
            "Complete the browser sign-in, then Recheck.",
        ));
    }
    card
}

fn pat_auth(s: &State, k: &Kit) -> El {
    let connected = s.ready();
    let mut card = col().w_full().gap(12.0);
    card = card.child(step_row(
        k,
        "Token status",
        if s.env_loading {
            "Checking the saved token…".into()
        } else if connected {
            match &s.env.user {
                Some(user) if !user.unique_name.is_empty() => {
                    format!("Connected as {}", user.unique_name)
                }
                Some(user) if !user.display_name.is_empty() => {
                    format!("Connected as {}", user.display_name)
                }
                _ => "Token saved and ready.".into(),
            }
        } else if s.pat_saved {
            "Token not accepted.".into()
        } else {
            "Paste a token to sign in.".into()
        },
        connected,
        None,
    ));

    card = card.child(pat_guidance(s, k));
    card = card.child(
        Field::new()
            .label("Personal access token")
            .suffix("Stored in the OS keychain, never SQLite.")
            .control(
                TextInput::new(&s.pat)
                    .label("Personal access token")
                    .placeholder("Paste an Azure DevOps PAT")
                    .secure()
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.pat)
                    .build(k)
                    .key("setup-pat-input"),
            )
            .build(k),
    );

    let mut actions = row().w_full().gap(8.0).center_y().flex_wrap();
    actions = actions.child(
        Button::new(if s.pat_busy {
            "Saving…"
        } else {
            "Save token"
        })
        .variant(ButtonVariant::Submit)
        .icon(&icons::CHECK)
        .disabled(s.pat_busy)
        .on_press(|s: &mut State| s.save_pat())
        .build(k)
        .key("setup-pat-save"),
    );
    if s.pat_busy {
        actions = actions.child(Spinner::new().size(14.0).build(k));
    }
    if s.pat_saved || s.env.logged_in {
        actions = actions.child(
            Button::new("Clear saved token")
                .variant(ButtonVariant::GhostMuted)
                .disabled(s.pat_busy)
                .on_press(|s: &mut State| s.clear_pat())
                .build(k)
                .key("setup-pat-clear"),
        );
    }
    card = card.child(actions);

    if let Some((ok, message)) = &s.pat_status {
        card = card.child(if *ok {
            banner(k, Tone::Success, "Personal access token", message, None)
        } else {
            banner(k, Tone::Danger, "Personal access token", message, None)
        });
    }
    card
}

pub(super) fn pat_guidance(s: &State, k: &Kit) -> El {
    let url = azure_tokens_url(s);
    col()
        .w_full()
        .gap(3.0)
        .padding(10.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            text("Create a PAT in Azure DevOps → User settings → Personal access tokens.")
                .font(small(k))
                .color(k.c.text_muted)
                .w_full()
                .wrap_anywhere(),
        )
        .child(
            text("Scopes: Code, Build, Project & Team, Identity, Policy (read/write). Use All accessible organizations.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap_anywhere(),
        )
        .child(row().w_full().child(
            text_action_tx(
                k,
                "Open token page",
                k.c.text_accent,
                move |_: &mut State, tx: &mut rune::Tx| open_external(tx, &url),
            )
            .key("setup-pat-help"),
        ))
}

fn step_row(k: &Kit, title: &str, detail: String, ok: bool, action: Option<El>) -> El {
    let mut row = row()
        .w_full()
        .gap(11.0)
        .center_y()
        .child(
            el().size(22.0, 22.0)
                .radius(11.0)
                .center()
                .fill(if ok {
                    k.c.success.fg.alpha(0.15)
                } else {
                    k.c.warning.fg.alpha(0.15)
                })
                .child(
                    icon(if ok { &icons::CHECK } else { &icons::WARNING }, 13.0).color(if ok {
                        k.c.success.fg
                    } else {
                        k.c.warning.fg
                    }),
                ),
        )
        .child(
            col()
                .grow(1.0)
                .gap(2.0)
                .child(text(title).font(k.ty.ui_medium).color(k.c.text_base))
                .child(text(detail).font(small(k)).color(k.c.text_muted)),
        );
    if let Some(action) = action {
        row = row.child(action);
    }
    row
}

fn command(k: &Kit, command: &str, hint: &str) -> El {
    col()
        .w_full()
        .padding(10.0)
        .gap(4.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            text(command)
                .font(k.ty.mono)
                .color(k.c.text_base)
                .selectable(true),
        )
        .child(text(hint).font(k.ty.small).color(k.c.text_faint))
}

fn explore_card(k: &Kit) -> El {
    let mut card = padded_card(k).key("setup-explore").gap(10.0).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(card_title(k, "3 · Explore").grow(1.0))
            .child(badge(k, "Next", Tone::Accent)),
    );
    card = card.child(
        text("Start with Pull requests, Repositories or Pipelines.")
            .font(small(k))
            .color(k.c.text_muted)
            .w_full()
            .wrap_anywhere(),
    );
    card = card.child(
        row()
            .w_full()
            .gap(6.0)
            .flex_wrap()
            .child(explore_chip(k, &icons::DASHBOARD, "Dashboard"))
            .child(explore_chip(k, &icons::PULL_REQUEST, "Pull requests"))
            .child(explore_chip(k, &icons::REPO, "Repositories"))
            .child(explore_chip(k, &icons::PIPELINE, "Pipelines")),
    );
    card = card.child(
        text(if cfg!(target_os = "macos") {
            "⌘K palette · ⌘⇧/ shortcuts"
        } else {
            "Ctrl+K palette · Ctrl+Shift+/ shortcuts"
        })
        .font(k.ty.small)
        .color(k.c.text_faint)
        .w_full()
        .wrap_anywhere(),
    );
    card
}

fn explore_chip(k: &Kit, glyph: &'static Icon, label: &str) -> El {
    row()
        .h(28.0)
        .px(9.0)
        .gap(6.0)
        .center()
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(icon(glyph, 13.0).color(k.c.icon_accent))
        .child(text(label).font(k.ty.small_medium).color(k.c.text_muted))
}

fn org_card(s: &State, k: &Kit) -> El {
    let form = &s.org_form;
    let filter = form.filter.text.trim().to_ascii_lowercase();
    let visible: Vec<&crate::model::Project> = form
        .projects
        .iter()
        .filter(|project| {
            filter.is_empty()
                || project.name.to_ascii_lowercase().contains(&filter)
                || project.description.to_ascii_lowercase().contains(&filter)
        })
        .collect();
    let mut card = padded_card(k).gap(14.0).child(
        row()
            .w_full()
            .gap(10.0)
            .center_y()
            .child(card_title(k, "2 · Connect an organization").grow(1.0)),
    );

    if form.projects.is_empty() {
        card = card.child(
            text("Enter an organization name or URL.")
                .font(k.ty.ui)
                .color(k.c.text_muted),
        );
        card = card.child(
            Field::new()
                .label("Organization")
                .suffix("A name such as `contoso`, or a full https://dev.azure.com/… URL.")
                .control(
                    TextInput::new(&form.input)
                        .label("Organization")
                        .placeholder("contoso or https://dev.azure.com/contoso")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.org_form.input)
                        .on_submit(|s: &mut State, _| s.fetch_org_projects())
                        .build(k)
                        .key("org-input"),
                )
                .build(k),
        );
        let mut actions = row().w_full().gap(8.0).center_y();
        actions = actions.child(
            Button::new(if form.loading {
                "Fetching…"
            } else {
                "Fetch projects"
            })
            .variant(ButtonVariant::Submit)
            .disabled(form.loading)
            .on_press(|s: &mut State| s.fetch_org_projects())
            .build(k),
        );
        if let Some(default) = &s.env.default_org {
            actions = actions.child(
                Button::new(format!("Use {}", crate::az::org_name_from_url(default)))
                    .variant(ButtonVariant::Outline)
                    .disabled(form.loading)
                    .on_press(|s: &mut State| {
                        s.use_default_org();
                        s.fetch_org_projects();
                    })
                    .build(k),
            );
        }
        if form.loading {
            actions = actions.child(Spinner::new().size(14.0).color(k.c.icon_muted).build(k));
        }
        card = card.child(actions);
    } else {
        let selected = form.chosen.len();
        card = card.child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(
                    text(format!(
                        "{} · {} of {} projects",
                        form.org
                            .as_ref()
                            .map(|o| o.name.clone())
                            .unwrap_or_default(),
                        visible.len(),
                        form.projects.len()
                    ))
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .grow(1.0),
                )
                .child(text_action(
                    k,
                    "Select all",
                    k.c.text_accent,
                    |s: &mut State| {
                        let names: Vec<String> =
                            s.org_form.projects.iter().map(|p| p.name.clone()).collect();
                        s.org_form.chosen.extend(names);
                    },
                ))
                .child(text_action(k, "Clear", k.c.text_faint, |s: &mut State| {
                    s.org_form.chosen.clear()
                })),
        );

        card = card.child(
            TextInput::new(&form.filter)
                .label("Filter projects")
                .placeholder("Search projects…")
                .width(None)
                .leading_icon(&icons::SEARCH)
                .clear_button()
                .on_edit(|s: &mut State| &mut s.org_form.filter)
                .build(k)
                .key("project-filter"),
        );

        let mut list = col().w_full().gap(2.0);
        for project in &visible {
            let chosen = form.chosen.contains(&project.name);
            let name = project.name.clone();
            list = list.child(project_option(k, project, chosen, move |s: &mut State| {
                if !s.org_form.chosen.remove(&name) {
                    s.org_form.chosen.insert(name.clone());
                }
            }));
        }
        let list = highlight_filter_matches(
            list,
            k,
            &[form.filter.text.as_str()],
            "filter-hit-org-projects",
        );
        if visible.is_empty() {
            card = card.child(
                text(format!("No projects match “{}”.", form.filter.text.trim()))
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .padding(12.0),
            );
        } else {
            card = card.child(
                el().w_full().h(project_list_height(visible.len())).child(
                    col()
                        .w_full()
                        .h_full()
                        .scroll(rune::ScrollSpec::default())
                        .scroll_edge_fade(18.0)
                        .child(list)
                        .scroll_bar_styled(
                            rune_kit::ScrollBarStyle::from_kit(k)
                                .always_visible()
                                .thumb(k.c.text_faint)
                                .thumb_hover(k.c.text_muted)
                                .track(k.c.layer_02),
                        ),
                ),
            );
        }
        if let Some(org) = &form.org
            && s.orgs.iter().any(|existing| existing.url == org.url)
        {
            card = card.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text("Already configured")
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .grow(1.0),
                    )
                    .child(
                        Button::new("Remove organization")
                            .variant(ButtonVariant::Danger)
                            .on_press({
                                let org = org.clone();
                                move |s: &mut State| s.request_remove_org(&org)
                            })
                            .build(k),
                    ),
            );
        }
        card = card.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    Button::new(if selected == 1 {
                        "Start monitoring 1 project".to_string()
                    } else {
                        format!("Start monitoring {selected} projects")
                    })
                    .variant(ButtonVariant::Submit)
                    .disabled(selected == 0)
                    .on_press(|s: &mut State| s.save_org())
                    .build(k),
                )
                .child(
                    Button::new("Change organization")
                        .variant(ButtonVariant::GhostMuted)
                        .on_press(|s: &mut State| {
                            s.org_form.projects.clear();
                            s.org_form.chosen.clear();
                            s.org_form.org = None;
                            s.org_form.filter = rune::TextEdit::default();
                        })
                        .build(k),
                ),
        );
    }

    if let Some(error) = &form.error {
        card = card.child(banner(k, Tone::Danger, "Could not connect", error, None));
    }
    card
}
