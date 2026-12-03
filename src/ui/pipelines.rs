//! Pipeline run detail: timeline/logs, trigger and cancel actions. The grouped overview lives
//! in `pipeline_view.rs`; both share the explicit action flows in `State`.

use rune::{Color, El, ScrollSpec, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, IconButton, IconButtonVariant, Kit, ScrollBar, Spinner, TextInput,
};

use super::components::*;
use crate::icons;
use crate::model::{PipelineRun, TimelineRecord, relative_time};
use crate::state::{RunLog, RunView, State};

pub fn view(s: &State, k: &Kit, compact: bool) -> El {
    if s.run_view.is_some() {
        run_detail(s, k, compact)
    } else {
        super::pipeline_view::overview(s, k, compact)
    }
}

fn run_detail(s: &State, k: &Kit, compact: bool) -> El {
    let view = s.run_view.as_ref().expect("checked by caller");
    let detail = view.detail.as_ref();
    let run = detail.map(|d| &d.run);

    let mut page = col().key("screen-run").gap(18.0);
    let mut status = row().gap(8.0).center_y();
    if let Some(run) = run {
        status = status.child(badge(k, run_label(run), run_tone(run)));
        if run.running() && view.error.is_none() {
            status = status.child(live_indicator(k));
        }
    }
    let controls = row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(
            IconButton::new(&icons::CHEVRON_LEFT)
                .variant(IconButtonVariant::GhostMuted)
                .help("Back to pipelines")
                .on_press(|s: &mut State| s.close_run())
                .build(k),
        )
        .child(status)
        .child(el().grow(1.0));

    let mut actions = row().gap(8.0).center_y();
    if view.loading {
        actions = actions.child(Spinner::new().size(14.0).build(k));
    }
    if let Some(run) = run {
        actions = actions
            .child(
                Button::new("Refresh")
                    .variant(ButtonVariant::GhostMuted)
                    .icon(&icons::REFRESH)
                    .on_press(|s: &mut State| s.reload_run())
                    .build(k),
            )
            .child(
                Button::new("Run again")
                    .variant(ButtonVariant::Outline)
                    .icon(&icons::PLAY)
                    .on_press({
                        let run = run.clone();
                        move |s: &mut State| s.rerun_run(&run)
                    })
                    .build(k)
                    .key("run-again"),
            )
            .child(
                Button::new("Open")
                    .variant(ButtonVariant::Outline)
                    .icon(&icons::EXTERNAL)
                    .help("Open this run in Azure DevOps in the default browser")
                    .on_press_tx({
                        let url = run.web_url.clone();
                        move |_: &mut State, tx: &mut rune::Tx| {
                            open_external(tx, &url);
                        }
                    })
                    .build(k)
                    .key("run-open-ado"),
            );
        if run.running() {
            let run = run.clone();
            actions = actions.child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Danger)
                    .icon(&icons::STOP)
                    .on_press(move |s: &mut State| s.request_cancel(&run))
                    .build(k),
            );
        }
    }

    if compact {
        page = page.child(
            col().w_full().gap(10.0).child(controls).child(
                row()
                    .w_full()
                    .center_y()
                    .child(el().grow(1.0))
                    .child(actions),
            ),
        );
    } else {
        page = page.child(controls.child(actions));
    }

    if let Some(error) = &view.error {
        page = page.child(banner(
            k,
            Tone::Danger,
            "Could not load run",
            error,
            Some(
                Button::new("Retry")
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut State| s.reload_run())
                    .build(k),
            ),
        ));
    }
    if let Some(detail) = detail {
        if let Some(error) = &detail.error {
            page = page.child(banner(
                k,
                Tone::Warning,
                "Timeline unavailable",
                error,
                None,
            ));
        }
        page = page.child(meta_strip(k, &detail.run));
    }

    let timeline = timeline_card(k, view);
    let log = log_card(k, view);
    if compact {
        page.child(col().w_full().gap(16.0).child(timeline).child(log))
    } else {
        page.child(
            row()
                .w_full()
                .gap(16.0)
                .items_start()
                .child(timeline.grow(3.0).min_w(0.0))
                .child(log.grow(2.0).min_w(280.0)),
        )
    }
}

/// A quiet marker in the run header while background polling is active.
fn live_indicator(k: &Kit) -> El {
    row()
        .key("run-live")
        .gap(5.0)
        .center_y()
        .child(Spinner::new().size(10.0).color(k.c.info.fg).build(k))
        .child(
            text("Live · auto-refreshing")
                .font(k.ty.small)
                .color(k.c.info.fg),
        )
}

fn meta_strip(k: &Kit, run: &PipelineRun) -> El {
    let item = |label: &str, value: String| {
        col()
            .grow(1.0)
            .gap(2.0)
            .child(section_label(k, label))
            .child(text(value).font(k.ty.ui).color(k.c.text_base).truncate())
    };
    padded_card(k).gap(0.0).child(
        row()
            .w_full()
            .gap(14.0)
            .child(item("Duration", run.duration()))
            .child(item("Branch", run.source_branch.clone()))
            .child(item("Requested by", run.requested_by.clone()))
            .child(item("Queued", relative_time(&run.queue_time)))
            .child(item("Run id", run.id.to_string())),
    )
}

fn timeline_card(k: &Kit, view: &RunView) -> El {
    let mut card = focus_list(padded_card(k).key("run-timeline"), "Timeline");
    card = card.child(
        row()
            .w_full()
            .center_y()
            .child(card_title(k, "Timeline").grow(1.0))
            .child(if view.loading {
                Spinner::new().size(12.0).build(k)
            } else {
                el()
            }),
    );
    let Some(detail) = &view.detail else {
        return card.child(
            text(if view.loading {
                "Loading timeline…"
            } else {
                "No timeline available."
            })
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .padding(12.0),
        );
    };
    if detail.records.is_empty() {
        return card.child(
            text("This run has no timeline records.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .padding(12.0),
        );
    }

    let selected_log = view.log.as_ref().map(|l| l.record.clone());
    let mut list = col().w_full().gap(1.0);
    for record in &detail.records {
        if record.kind.eq_ignore_ascii_case("checkpoint") {
            continue;
        }
        list = list.child(timeline_row(
            k,
            record,
            selected_log.as_deref() == Some(record.id.as_str()),
        ));
    }

    card.child(
        col()
            .w_full()
            .h(520.0)
            .scroll(ScrollSpec::default())
            .child(list)
            .scroll_bar(k),
    )
}

fn timeline_row(k: &Kit, record: &TimelineRecord, selected: bool) -> El {
    let tone = if record.result.eq_ignore_ascii_case("failed") {
        Tone::Danger
    } else if record.result.eq_ignore_ascii_case("succeeded") {
        Tone::Success
    } else if matches!(
        record.state.to_ascii_lowercase().as_str(),
        "inprogress" | "queued"
    ) {
        Tone::Info
    } else {
        Tone::Muted
    };
    let is_stage = record.kind.eq_ignore_ascii_case("stage");
    let mut node = row()
        .w_full()
        .padding(7.0)
        .pl(8.0 + record.depth as f32 * 14.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.sm)
        .fill(if selected {
            selection_fill(k)
        } else if is_stage {
            k.c.layer_01
        } else {
            Color::TRANSPARENT
        })
        .child(
            icon(
                if record.result.eq_ignore_ascii_case("failed") {
                    &icons::ERROR
                } else if record.result.eq_ignore_ascii_case("succeeded") {
                    &icons::CHECK
                } else {
                    &icons::CLOCK
                },
                13.0,
            )
            .color(tone_fg(k, tone)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(record.name.clone())
                        .font(if is_stage { k.ty.ui_medium } else { k.ty.ui })
                        .color(if is_stage {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .truncate(),
                )
                .child(
                    text(
                        if record.result.is_empty() || record.result.eq_ignore_ascii_case("none") {
                            format!("{} · {}", record.kind, record.state.to_uppercase())
                        } else {
                            format!(
                                "{} · {} · {}",
                                record.kind,
                                record.state.to_uppercase(),
                                record.result.to_uppercase()
                            )
                        },
                    )
                    .font(k.ty.small)
                    .color(k.c.text_faint),
                ),
        )
        .child(
            text(record.duration())
                .font(k.ty.mono)
                .color(k.c.text_faint),
        );
    if record.log_id.is_some() {
        let record = record.clone();
        let record_key = format!("run-record-{}", record.id);
        node = k
            .interactive(node)
            .on_press(move |s: &mut State| s.load_log(&record))
            .help("Show log")
            .key(record_key)
            .focusable(true)
            .focus_selected(selected)
            .focus_fill(k.c.hover)
            .no_focus_ring();
    }
    node
}

fn log_card(k: &Kit, view: &RunView) -> El {
    let mut card = padded_card(k);
    let selected_record_name = view.detail.as_ref().and_then(|detail| {
        view.log.as_ref().and_then(|log| {
            detail
                .records
                .iter()
                .find(|r| r.id == log.record)
                .map(|r| r.name.clone())
        })
    });
    card = card.child(
        row()
            .w_full()
            .center_y()
            .gap(8.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(0.0)
                    .child(card_title(k, "Log"))
                    .child(
                        text(
                            selected_record_name
                                .unwrap_or_else(|| "Select a task to read its log".into()),
                        )
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .truncate(),
                    ),
            )
            .child(if view.log.as_ref().is_some_and(|l| l.loading) {
                Spinner::new().size(12.0).build(k)
            } else {
                el()
            }),
    );

    let Some(log) = &view.log else {
        return card.child(
            text("No failed task log to show. Click a task in the timeline to load its log lines.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .padding(12.0),
        );
    };
    if let Some(error) = &log.error {
        return card.child(banner(k, Tone::Warning, "Log unavailable", error, None));
    }
    if !log.lines.is_empty() {
        card = card.child(log_search(k, log));
    }
    if log.lines.is_empty() && log.loading {
        return card.child(
            text("Loading log…")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .padding(12.0),
        );
    }
    if log.searching() && log.matched_lines() == 0 {
        return card.child(
            col()
                .key("run-log-no-matches")
                .w_full()
                .gap(5.0)
                .padding(12.0)
                .child(
                    text("No log lines match.")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                )
                .child(
                    text(format!("“{}”", log.query.text.trim()))
                        .font(k.ty.mono)
                        .color(k.c.text_faint)
                        .truncate(),
                )
                .child(
                    text_action(k, "Clear search", k.c.text_accent, |s: &mut State| {
                        s.clear_run_log_query();
                    })
                    .key("run-log-search-clear"),
                ),
        );
    }

    card.child(
        col()
            .w_full()
            .h(520.0)
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .w_full()
                    .padding(12.0)
                    .radius(k.radius.md)
                    .fill(k.c.layer_01)
                    .selection_group(true)
                    .child(highlight_filter_matches(
                        text(log.visible_text())
                            .key("run-log-text")
                            .font(k.ty.mono)
                            .color(k.c.text_base)
                            .wrap_anywhere()
                            .selectable(true)
                            .selection_color(k.selection()),
                        k,
                        &[log.query.text.as_str()],
                        "filter-hit-run-log",
                    )),
            )
            .scroll_bar(k),
    )
}

fn log_search(k: &Kit, log: &RunLog) -> El {
    let count = if log.searching() {
        format!("{} of {} lines", log.matched_lines(), log.total_lines())
    } else if log.total_lines() == 1 {
        "1 line".to_string()
    } else {
        format!("{} lines", log.total_lines())
    };
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            TextInput::new(&log.query)
                .label("Search log")
                .placeholder("Search log…")
                .leading_icon(&icons::SEARCH)
                .clear_button()
                .width(None)
                .height(30.0)
                .on_edit(|s: &mut State| {
                    &mut s
                        .run_view
                        .as_mut()
                        .and_then(|view| view.log.as_mut())
                        .expect("run log card")
                        .query
                })
                .on_change(|s: &mut State, _: &mut rune::Tx| s.apply_run_log_filter())
                .on_action(|s: &mut State, _: &mut rune::Tx| {
                    s.clear_run_log_query();
                })
                .build(k)
                .key("run-log-search")
                .grow(1.0),
        )
        .child(
            text(count)
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key("run-log-count"),
        )
}
