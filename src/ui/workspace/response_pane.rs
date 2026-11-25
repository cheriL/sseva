//! Response pane: Stream / Timeline / Raw / Metrics views of the current run
//! (third `impl Workspace` block, same entity; state lives in workspace.rs).
//! The views render from a borrowed [`RunView`] — the live run or a
//! read-only history entry feeds the same code.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    chart::BarChart,
    h_flex,
    scroll::ScrollableElement as _,
    tab::{Tab, TabBar},
    text::TextView,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use sseva::core::error::RunError;
use sseva::core::history::{HistoryEntry, HistoryStatus, TimelineRow};
use sseva::core::metrics::MetricsAccumulator;
use sseva::core::pricing::{PricingStore, fmt_cost};
use sseva::core::protocol::ToolCallRecord;

use super::{RunState, RunStatus, Workspace};

/// What the response views read: the live run, or a persisted history entry
/// (`now_ms` is the elapsed reference; finished runs carry `ended_ms`, so a
/// history view passes 0).
pub(super) struct RunView<'a> {
    /// The model that answered — prices the run's usage.
    pub model: &'a str,
    pub text: &'a str,
    pub raw: &'a str,
    pub timeline: &'a [TimelineRow],
    /// Tool calls the model made (empty records are index gaps — skipped).
    pub tool_calls: &'a [ToolCallRecord],
    pub metrics: &'a MetricsAccumulator,
    /// One-line failure summary; renders the danger banner.
    pub error: Option<String>,
    pub now_ms: u64,
}

pub(super) fn fmt_ms(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        fmt_secs(ms)
    }
}

pub(super) fn fmt_secs(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!("{:.1}s", ms as f64 / 1000.)
    }
}

pub(super) fn fmt_tokens(tokens: u64) -> String {
    if tokens < 1000 {
        format!("{tokens}")
    } else {
        format!("{:.1}k", tokens as f64 / 1000.)
    }
}

impl Workspace {
    pub(crate) fn render_response_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        // A selected history entry is shown read-only until the next run or
        // doc selection clears it.
        let history_entry = self
            .selected_history
            .as_deref()
            .and_then(|id| self.history.entries.iter().find(|e| e.id == id));

        // Compare renders with or without a current view — it is its own
        // branch (side B is whatever the pane would show, side A the pin).
        if self.response_tab == 4 {
            return self.render_compare_pane(cx);
        }

        // The grid renders its own batch runs — independent of the views.
        if self.response_tab == 5 {
            return self.render_grid_pane(cx);
        }

        let (view, rerun) = if let Some(entry) = history_entry {
            (
                RunView {
                    model: &entry.model,
                    text: &entry.text,
                    raw: &entry.raw,
                    timeline: &entry.timeline,
                    tool_calls: &entry.tool_calls,
                    metrics: &entry.metrics,
                    error: entry.error.clone(),
                    now_ms: 0,
                },
                // Re-run needs the owning doc alive — it resolves the API key.
                Some((
                    entry.id.clone(),
                    self.library.find_doc(&entry.doc_id).is_some(),
                    sseva::core::history::format_ts(entry.ts_ms),
                )),
            )
        } else if let Some(run) = self.run.as_ref() {
            (
                RunView {
                    model: &run.doc.model,
                    text: &run.text,
                    raw: &run.raw,
                    timeline: &run.timeline,
                    tool_calls: run.tool_calls.records(),
                    metrics: &run.metrics,
                    error: run.error.as_ref().map(RunError::summary),
                    now_ms: run.started.elapsed().as_millis() as u64,
                },
                None,
            )
        } else {
            let tabs = TabBar::new("response-tabs")
                .selected_index(self.response_tab)
                .on_click(cx.listener(|this, index: &usize, _, cx| {
                    this.response_tab = *index;
                    cx.notify();
                }))
                .child(Tab::new().label("Stream"))
                .child(Tab::new().label("Timeline"))
                .child(Tab::new().label("Raw"))
                .child(Tab::new().label("Metrics"))
                .child(Tab::new().label("Compare"))
                .child(Tab::new().label("Grid"));
            return v_flex()
                .size_full()
                .min_h_0()
                .min_w_0()
                .child(tabs)
                .child(no_run(cx))
                .into_any_element();
        };

        let tab = self.response_tab;
        let markdown = self.stream_markdown;
        let mut tabs = TabBar::new("response-tabs")
            .selected_index(tab)
            .on_click(cx.listener(|this, index: &usize, _, cx| {
                this.response_tab = *index;
                cx.notify();
            }))
            .child(Tab::new().label("Stream"))
            .child(Tab::new().label("Timeline"))
            .child(Tab::new().label("Raw"))
            .child(Tab::new().label("Metrics"))
            .child(Tab::new().label("Compare"))
            .child(Tab::new().label("Grid"));

        // Suffix: history re-run + timestamp; md/txt toggle on the Stream tab.
        let mut suffix = h_flex().gap_1();
        if let Some((id, can_rerun, ts)) = rerun {
            suffix = suffix
                .child(
                    Button::new("history-rerun")
                        .ghost()
                        .xsmall()
                        .icon(IconName::RotateCcw)
                        .disabled(!can_rerun)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.rerun_history(&id, window, cx);
                        })),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(ts),
                );
        }
        if tab == 0 {
            suffix = suffix
                .child(
                    if markdown {
                        Button::new("stream-md").secondary()
                    } else {
                        Button::new("stream-md").ghost()
                    }
                    .xsmall()
                    .label("md")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stream_markdown = true;
                        cx.notify();
                    })),
                )
                .child(
                    if markdown {
                        Button::new("stream-txt").ghost()
                    } else {
                        Button::new("stream-txt").secondary()
                    }
                    .xsmall()
                    .label("txt")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stream_markdown = false;
                        cx.notify();
                    })),
                );
        }
        tabs = tabs.suffix(suffix);

        let mut pane = v_flex().size_full().min_h_0().min_w_0().child(tabs);
        // Failure banner (status + provider message); the body is in Raw.
        if let Some(error) = view.error.clone() {
            pane = pane.child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .text_size(px(14.))
                            .text_color(cx.theme().danger),
                    )
                    .child(div().text_sm().text_color(cx.theme().danger).child(error)),
            );
        }
        let content = match tab {
            0 => Self::render_stream_view(&view, &self.stream_scroll, markdown, cx),
            1 => Self::render_timeline_view(&view, &self.timeline_scroll),
            2 => Self::render_raw_view(&view, &self.raw_scroll, cx),
            _ => self.render_metrics_view(&view, cx),
        };
        pane.child(content).into_any_element()
    }

    fn render_stream_view(
        view: &RunView,
        scroll: &ScrollHandle,
        markdown: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        // Padding on the inner child, never on the scroller: gpui counts
        // padded content in scroll_max, and residuals make
        // scroll_to_bottom shift short content up (first line clipped).
        let text = if markdown {
            // Stateless markdown facade: state is cached per element id, and a
            // text that extends the previous frame appends (stream fade); a
            // different text replaces at once. Fit-content mode sizes to the
            // document so the outer scroller does the scrolling.
            TextView::markdown("stream-md", view.text.to_string())
                .stream_fade(true)
                .p_4()
                .w_full()
                .into_any_element()
        } else {
            div()
                .p_4()
                .w_full()
                .child(view.text.to_string())
                .into_any_element()
        };
        // Tool calls render as blocks below the text (arguments pretty-printed
        // when the fragments assembled into valid JSON). Index-gap records
        // (empty) never happened — skip them.
        let calls: Vec<&ToolCallRecord> = view
            .tool_calls
            .iter()
            .filter(|call| !call.name.is_empty())
            .collect();
        div()
            .id("stream-scroll")
            .track_scroll(scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .vertical_scrollbar(scroll)
            .child(
                v_flex()
                    .w_full()
                    .child(text)
                    .when(!calls.is_empty(), |col| {
                        col.child(
                            v_flex()
                                .w_full()
                                .px_4()
                                .pb_4()
                                .gap_2()
                                .children(calls.into_iter().map(|call| tool_call_block(call, cx))),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_timeline_view(view: &RunView, scroll: &UniformListScrollHandle) -> AnyElement {
        let rows = Rc::new(view.timeline.to_vec());
        let count = rows.len();
        uniform_list("timeline-list", count, move |range, _window, cx| {
            range
                .map(|ix| {
                    let row = &rows[ix];
                    h_flex()
                        .h(px(24.))
                        // uniform_list strides rows at a fixed height; a row
                        // must never paint outside its box.
                        .overflow_hidden()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .w_full()
                        .child(
                            div()
                                .w(px(64.))
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("{}ms", row.elapsed_ms)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_color(if row.done {
                                    cx.theme().primary
                                } else {
                                    cx.theme().foreground
                                })
                                .child(row.text.clone()),
                        )
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(scroll)
        .flex_1()
        .min_h_0()
        .into_any_element()
    }

    fn render_raw_view(view: &RunView, scroll: &ScrollHandle, cx: &Context<Self>) -> AnyElement {
        let mono = cx.theme().mono_font_family.clone();
        div()
            .id("raw-scroll")
            .track_scroll(scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .vertical_scrollbar(scroll)
            // Padding inside the content, same reason as the stream view.
            .child(
                div()
                    .p_4()
                    .w_full()
                    .text_xs()
                    .font_family(mono)
                    .child(view.raw.to_string()),
            )
            .into_any_element()
    }

    fn render_metrics_view(&self, view: &RunView, cx: &Context<Self>) -> AnyElement {
        let metrics = view.metrics;
        let now = view.now_ms;
        let (tokens, estimated) = metrics.completion_tokens();
        let cost = self.pricing.run_cost(view.model, metrics);

        let mut stats = h_flex()
            .flex_wrap()
            .gap_8()
            .p_4()
            .child(stat(
                metrics.ttft_ms().map(fmt_ms).unwrap_or_else(|| "—".into()),
                "TTFT",
                cx,
            ))
            .child(stat(fmt_secs(metrics.total_ms(now)), "total", cx))
            .child(stat(metrics.chunk_count.to_string(), "chunks", cx))
            .child(stat(
                format!("{:.1}", metrics.tokens_per_sec(now)),
                "tok/s",
                cx,
            ))
            .child({
                // est. badge when tokens are the chars/4 estimate, not usage.
                let mut value = h_flex().items_baseline().gap_1().child(
                    div()
                        .text_size(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(fmt_tokens(tokens)),
                );
                if estimated {
                    value = value.child(
                        div()
                            .text_xs()
                            .px(px(4.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(cx.theme().border)
                            .text_color(cx.theme().muted_foreground)
                            .child("est."),
                    );
                }
                v_flex().min_w(px(88.)).gap_1().child(value).child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("tokens"),
                )
            });
        if metrics.tool_calls > 0 {
            stats = stats.child(stat(metrics.tool_calls.to_string(), "tool calls", cx));
        }
        if let Some(prompt) = metrics.prompt_tokens() {
            stats = stats.child(stat(fmt_tokens(prompt), "prompt tok", cx));
        }
        if let Some(cost) = cost {
            stats = stats.child(stat(fmt_cost(cost), "cost", cx));
        }

        // Chunk-interval bars: the first bar is the wait to the first chunk,
        // later bars the gap to the previous chunk — stalls read as tall bars.
        let gaps = metrics.chunk_gaps();
        if gaps.len() < 2 {
            return v_flex().flex_1().min_h_0().child(stats).into_any_element();
        }
        let bars: Vec<(usize, f64)> = gaps
            .iter()
            .enumerate()
            .map(|(i, gap)| (i, *gap as f64))
            .collect();
        let accent = cx.theme().primary;
        let chart = BarChart::new(bars)
            .band(|item| item.0.to_string())
            .value(|item| item.1)
            .interactive(false)
            .label_axis(false)
            .value_axis(true)
            .value_tick_format(|ms| format!("{ms:.0}ms"))
            .fill(move |_, _, _, _| accent);
        v_flex()
            .flex_1()
            .min_h_0()
            .child(stats)
            .child(div().flex_1().min_h_0().px_4().pb_4().child(chart))
            .into_any_element()
    }

    // ---- compare (A/B) ---------------------------------------------------

    /// The Compare tab: side A is the pinned snapshot, side B is whatever the
    /// response pane would show (the selected history entry, else the live
    /// run — so a fresh Send streams against the pin in real time).
    fn render_compare_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let b_entry = self
            .selected_history
            .as_deref()
            .and_then(|id| self.history.entries.iter().find(|e| e.id == id));
        let b_run = if b_entry.is_none() {
            self.run.as_ref()
        } else {
            None
        };
        let b = b_entry
            .map(SideInfo::from_entry)
            .or_else(|| b_run.map(SideInfo::from_run));
        let pinned = self.pinned_run.as_ref();
        // Terminal runs only: a partial stream would read as "done".
        let can_pin = b_entry.is_some()
            || self
                .run
                .as_ref()
                .is_some_and(|run| run.status != RunStatus::Streaming);

        let tabs = TabBar::new("response-tabs")
            .selected_index(4)
            .on_click(cx.listener(|this, index: &usize, _, cx| {
                this.response_tab = *index;
                cx.notify();
            }))
            .child(Tab::new().label("Stream"))
            .child(Tab::new().label("Timeline"))
            .child(Tab::new().label("Raw"))
            .child(Tab::new().label("Metrics"))
            .child(Tab::new().label("Compare"))
            .child(Tab::new().label("Grid"))
            .suffix(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new("compare-pin")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Pin)
                            .tooltip("pin current as A")
                            .disabled(!can_pin)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pin_current(cx);
                            })),
                    )
                    .when(pinned.is_some(), |suffix| {
                        suffix.child(
                            Button::new("compare-clear")
                                .ghost()
                                .xsmall()
                                .icon(IconName::PinOff)
                                .tooltip("clear A")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.clear_pin(cx);
                                })),
                        )
                    }),
            );

        let body = if let Some(pinned_entry) = pinned {
            let a = SideInfo::from_entry(pinned_entry);
            v_flex()
                .flex_1()
                .min_h_0()
                .child(self.compare_metrics_table(&a, b.as_ref(), cx))
                .child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .child(Self::compare_text_pane(
                            "A",
                            Some(&a),
                            &self.compare_a_scroll,
                            cx,
                        ))
                        .child(
                            Self::compare_text_pane("B", b.as_ref(), &self.compare_b_scroll, cx)
                                .border_l_1()
                                .border_color(cx.theme().border),
                        ),
                )
        } else {
            // No pin yet: the suffix pin is the action, this is the hint.
            h_flex()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .gap_2()
                .child(Icon::new(IconName::Columns2).text_color(cx.theme().muted_foreground))
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("pin the current run to compare"),
                )
        };

        v_flex()
            .size_full()
            .min_h_0()
            .min_w_0()
            .child(tabs)
            .child(body)
            .into_any_element()
    }

    /// A/B metrics: one row per metric, A and B columns, signed delta on B
    /// (green/red only where better has a direction — latency and tok/s).
    fn compare_metrics_table(&self, a: &SideInfo, b: Option<&SideInfo>, cx: &Context<Self>) -> Div {
        let av = MetricVals::of(a, &self.pricing);
        let bv = b.map(|side| MetricVals::of(side, &self.pricing));
        let b_val = |f: fn(&MetricVals) -> f64| bv.as_ref().map(f);

        let mut rows = vec![
            metric_row(
                "TTFT",
                (av.ttft, false),
                (bv.as_ref().and_then(|v| v.ttft), false),
                MetricFmt::Ms,
                Some(true),
                cx,
            ),
            metric_row(
                "total",
                (Some(av.total), false),
                (b_val(|v| v.total), false),
                MetricFmt::Ms,
                Some(true),
                cx,
            ),
            metric_row(
                "tok/s",
                (Some(av.tps), false),
                (b_val(|v| v.tps), false),
                MetricFmt::Float1,
                Some(false),
                cx,
            ),
            metric_row(
                "tokens",
                (Some(av.tokens), av.estimated),
                (
                    b_val(|v| v.tokens),
                    bv.as_ref().map(|v| v.estimated).unwrap_or(false),
                ),
                MetricFmt::Count,
                None,
                cx,
            ),
            metric_row(
                "chunks",
                (Some(av.chunks), false),
                (b_val(|v| v.chunks), false),
                MetricFmt::Count,
                None,
                cx,
            ),
        ];
        if av.prompt.is_some() || bv.as_ref().and_then(|v| v.prompt).is_some() {
            rows.push(metric_row(
                "prompt tok",
                (av.prompt, false),
                (bv.as_ref().and_then(|v| v.prompt), false),
                MetricFmt::Count,
                None,
                cx,
            ));
        }
        if av.tools > 0 || bv.as_ref().is_some_and(|v| v.tools > 0) {
            rows.push(metric_row(
                "tool calls",
                (Some(av.tools as f64), false),
                (b_val(|v| v.tools as f64), false),
                MetricFmt::Count,
                None,
                cx,
            ));
        }
        if av.cost.is_some() || bv.as_ref().and_then(|v| v.cost).is_some() {
            // Cheaper is better — the delta colors by direction.
            rows.push(metric_row(
                "cost",
                (av.cost, false),
                (bv.as_ref().and_then(|v| v.cost), false),
                MetricFmt::Cost,
                Some(true),
                cx,
            ));
        }

        let mut table = v_flex().gap_1().p_4().border_b_1();
        table = table.border_color(cx.theme().border);
        for row in rows {
            table = table.child(row);
        }
        table
    }

    /// One compare column: badge + model header over its own scrollable text.
    fn compare_text_pane(
        badge: &str,
        side: Option<&SideInfo>,
        scroll: &ScrollHandle,
        cx: &Context<Self>,
    ) -> Div {
        let mono = cx.theme().mono_font_family.clone();
        let header = h_flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .flex_shrink_0()
                    .w(px(18.))
                    .h(px(18.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .justify_center()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(badge.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_family(mono.clone())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(side.map(|s| s.model.to_string()).unwrap_or("—".into())),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .max_w(px(220.))
                    .truncate()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(side.map(|s| s.sub()).unwrap_or_default()),
            );
        let body = if let Some(side) = side {
            div()
                .id("compare-scroll")
                .track_scroll(scroll)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .vertical_scrollbar(scroll)
                // Padding on the inner child, never on the scroller.
                .child(
                    v_flex()
                        .gap_2()
                        .p_3()
                        .when_some(side.error.as_deref(), |col, error| {
                            col.child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().danger)
                                    .child(error.to_string()),
                            )
                        })
                        .child(
                            div()
                                .text_xs()
                                .font_family(mono)
                                .w_full()
                                .child(side.text.to_string()),
                        ),
                )
                .into_any_element()
        } else {
            h_flex()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("run or select a history entry"),
                )
                .into_any_element()
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(header)
            .child(body)
    }

    // ---- batch grid ------------------------------------------------------

    /// The Grid tab: one cell per batch run (the same request fired at
    /// several models), streaming side by side. Empty until a batch is
    /// fired from the connection row's Layers menu.
    fn render_grid_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let tabs = TabBar::new("response-tabs")
            .selected_index(5)
            .on_click(cx.listener(|this, index: &usize, _, cx| {
                this.response_tab = *index;
                cx.notify();
            }))
            .child(Tab::new().label("Stream"))
            .child(Tab::new().label("Timeline"))
            .child(Tab::new().label("Raw"))
            .child(Tab::new().label("Metrics"))
            .child(Tab::new().label("Compare"))
            .child(Tab::new().label("Grid"));

        let body = if self.batch_runs.is_empty() {
            h_flex()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .gap_2()
                .child(Icon::new(IconName::LayoutGrid).text_color(cx.theme().muted_foreground))
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("pick models and run a batch"),
                )
                .into_any_element()
        } else {
            // Cells share the row, shrink to a floor, and the row scrolls
            // horizontally past that (many models at once).
            let mut row = h_flex()
                .flex_1()
                .min_h_0()
                .gap_2()
                .p_2()
                .overflow_x_scrollbar();
            for (ix, (run, scroll)) in self.batch_runs.iter().zip(&self.grid_scrolls).enumerate() {
                row = row.child(self.grid_cell(ix, run, scroll, cx));
            }
            row.into_any_element()
        };

        v_flex()
            .size_full()
            .min_h_0()
            .min_w_0()
            .child(tabs)
            .child(body)
            .into_any_element()
    }

    /// One grid cell: status dot + model header over its own scrollable
    /// text, with an inline metrics footer (`TTFT · total · tok/s`, then the
    /// run's cost once its usage and the model's price are both known).
    fn grid_cell(
        &self,
        ix: usize,
        run: &RunState,
        scroll: &ScrollHandle,
        cx: &Context<Self>,
    ) -> Div {
        let mono = cx.theme().mono_font_family.clone();
        let dot = match run.status {
            RunStatus::Streaming => cx.theme().primary,
            RunStatus::Done => cx.theme().success,
            RunStatus::Failed => cx.theme().danger,
            RunStatus::Cancelled => cx.theme().muted_foreground,
        };
        let now = run.started.elapsed().as_millis() as u64;
        let mut summary = format!(
            "{} · {} · {:.1} tok/s",
            run.metrics
                .ttft_ms()
                .map(fmt_ms)
                .unwrap_or_else(|| "—".into()),
            fmt_secs(run.metrics.total_ms(now)),
            run.metrics.tokens_per_sec(now),
        );
        if let Some(cost) = self.pricing.run_cost(&run.doc.model, &run.metrics) {
            summary.push_str(&format!(" · {}", fmt_cost(cost)));
        }
        v_flex()
            .flex_1()
            .min_w(px(280.))
            .min_h_0()
            .rounded(px(6.))
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(div().size(px(6.)).rounded_full().bg(dot).flex_shrink_0())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_family(mono.clone())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(run.doc.model.clone()),
                    ),
            )
            .child(
                div()
                    .id(SharedString::from(format!("grid-scroll-{ix}")))
                    .track_scroll(scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .vertical_scrollbar(scroll)
                    // Padding on the inner child, never on the scroller.
                    .child(
                        v_flex()
                            .gap_2()
                            .p_3()
                            .when_some(run.error.as_ref().map(RunError::summary), |col, error| {
                                col.child(
                                    div().text_xs().text_color(cx.theme().danger).child(error),
                                )
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(mono)
                                    .w_full()
                                    .child(run.text.clone()),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(summary),
                    ),
            )
    }
}

fn no_run(cx: &Context<Workspace>) -> impl IntoElement {
    h_flex()
        .flex_1()
        .min_h_0()
        .items_center()
        .justify_center()
        .gap_2()
        .child(Icon::new(IconName::Radio).text_color(cx.theme().muted_foreground))
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("no run yet"),
        )
}

/// One model → tool call: name (+ id) header over the arguments, monospace.
/// Fragments that assembled into valid JSON pretty-print; the raw text shows
/// otherwise (mid-stream or lossy).
fn tool_call_block(call: &ToolCallRecord, cx: &Context<Workspace>) -> Div {
    let arguments = serde_json::from_str::<serde_json::Value>(&call.arguments)
        .ok()
        .and_then(|value| serde_json::to_string_pretty(&value).ok())
        .unwrap_or_else(|| call.arguments.clone());
    v_flex()
        .rounded(px(6.))
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().secondary)
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .child(
                    Icon::new(IconName::Wrench)
                        .text_size(px(14.))
                        .text_color(cx.theme().primary),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(call.name.clone()),
                )
                .when(!call.id.is_empty(), |header| {
                    header.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(call.id.clone()),
                    )
                }),
        )
        .child(
            div()
                .px_3()
                .pb_3()
                .text_xs()
                .font_family(cx.theme().mono_font_family.clone())
                .child(arguments),
        )
}

/// One stat block: value prominent, term small.
fn stat(value: String, label: &str, cx: &Context<Workspace>) -> Div {
    v_flex()
        .min_w(px(88.))
        .gap_1()
        .child(
            div()
                .text_size(px(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(value),
        )
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(SharedString::from(label)),
        )
}

// ---- compare helpers ------------------------------------------------------

/// One side of the compare view: borrowed display fields from a history
/// entry (the pin, or a selected entry) or the live run.
struct SideInfo<'a> {
    model: &'a str,
    status_word: &'static str,
    clock: String,
    /// Temperature rides the sub-line — the usual A/B knob.
    temp: Option<f64>,
    text: &'a str,
    metrics: &'a MetricsAccumulator,
    error: Option<String>,
    /// Elapsed reference for a live run; finished sides pass 0.
    now_ms: u64,
}

impl<'a> SideInfo<'a> {
    fn from_entry(entry: &'a HistoryEntry) -> Self {
        Self {
            model: &entry.model,
            status_word: match entry.status {
                HistoryStatus::Ok => "done",
                HistoryStatus::Failed => "failed",
                HistoryStatus::Cancelled => "cancelled",
            },
            clock: sseva::core::history::format_clock(entry.ts_ms),
            temp: entry.params.temperature,
            text: &entry.text,
            metrics: &entry.metrics,
            error: entry.error.clone(),
            now_ms: 0,
        }
    }

    fn from_run(run: &'a RunState) -> Self {
        Self {
            model: &run.doc.model,
            status_word: match run.status {
                RunStatus::Streaming => "streaming",
                RunStatus::Done => "done",
                RunStatus::Failed => "failed",
                RunStatus::Cancelled => "cancelled",
            },
            clock: sseva::core::history::format_clock(run.started_wall_ms),
            temp: run.doc.params.temperature,
            text: &run.text,
            metrics: &run.metrics,
            error: run.error.as_ref().map(RunError::summary),
            now_ms: run.started.elapsed().as_millis() as u64,
        }
    }

    /// Header sub-line: status · clock · temperature when set.
    fn sub(&self) -> String {
        let mut sub = format!("{} · {}", self.status_word, self.clock);
        if let Some(temp) = self.temp {
            sub.push_str(&format!(" · t {temp}"));
        }
        sub
    }
}

/// The compare metrics of one side, as comparable f64s.
struct MetricVals {
    ttft: Option<f64>,
    total: f64,
    tps: f64,
    tokens: f64,
    estimated: bool,
    chunks: f64,
    prompt: Option<f64>,
    tools: u64,
    /// Usage × the model's price; only while both are known.
    cost: Option<f64>,
}

impl MetricVals {
    fn of(side: &SideInfo, pricing: &PricingStore) -> Self {
        let (tokens, estimated) = side.metrics.completion_tokens();
        Self {
            ttft: side.metrics.ttft_ms().map(|ms| ms as f64),
            total: side.metrics.total_ms(side.now_ms) as f64,
            tps: side.metrics.tokens_per_sec(side.now_ms),
            tokens: tokens as f64,
            estimated,
            chunks: side.metrics.chunk_count as f64,
            prompt: side.metrics.prompt_tokens().map(|t| t as f64),
            tools: side.metrics.tool_calls,
            cost: pricing.run_cost(side.model, side.metrics),
        }
    }
}

/// How a compare metric formats its value and delta.
#[derive(Clone, Copy, Debug, PartialEq)]
enum MetricFmt {
    /// Milliseconds → `214ms` / `1.3s`.
    Ms,
    /// One decimal (tok/s).
    Float1,
    /// Plain integer count.
    Count,
    /// Dollars → `$0.0036`.
    Cost,
}

impl MetricFmt {
    fn value(self, v: f64) -> String {
        match self {
            MetricFmt::Ms => fmt_ms(v as u64),
            MetricFmt::Float1 => format!("{v:.1}"),
            MetricFmt::Count => format!("{}", v as u64),
            MetricFmt::Cost => fmt_cost(v),
        }
    }
}

/// Whether B reads better, worse, or neutral next to A.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Better,
    Worse,
    Same,
}

/// Signed delta between A and B; `None` when equal.
fn delta_str(fmt: MetricFmt, a: f64, b: f64) -> Option<String> {
    if a == b {
        return None;
    }
    let diff = b - a;
    let sign = if diff < 0. { "-" } else { "+" };
    Some(format!("{sign}{}", fmt.value(diff.abs())))
}

/// Tone of B relative to A along a better-direction axis.
fn delta_tone(lower_is_better: bool, a: f64, b: f64) -> Tone {
    if b == a {
        return Tone::Same;
    }
    let better = if lower_is_better { b < a } else { b > a };
    if better { Tone::Better } else { Tone::Worse }
}

/// One metrics-table row: label | A | B (+ delta). Values are `None` when the
/// side lacks the metric (`—`); the bool marks a chars/4 estimated token
/// count. `lower_is_better` colors the delta (latency vs throughput).
fn metric_row(
    label: &str,
    a: (Option<f64>, bool),
    b: (Option<f64>, bool),
    fmt: MetricFmt,
    lower_is_better: Option<bool>,
    cx: &Context<Workspace>,
) -> Div {
    let cell = |(value, estimated): (Option<f64>, bool)| {
        h_flex()
            .items_baseline()
            .gap_1()
            .min_w_0()
            .when_some(value, |cell, v| {
                cell.child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(fmt.value(v)),
                )
            })
            .when(value.is_none(), |cell| {
                cell.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("—"),
                )
            })
            .when(estimated, |cell| {
                cell.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("est."),
                )
            })
    };
    let delta = match (a.0, b.0) {
        (Some(av), Some(bv)) => {
            delta_str(fmt, av, bv).map(|text| {
                let tone = match lower_is_better {
                    Some(lower) => delta_tone(lower, av, bv),
                    // Counts have no better/worse axis — the delta stays muted.
                    None => Tone::Same,
                };
                (text, tone)
            })
        }
        _ => None,
    };
    h_flex()
        .items_baseline()
        .gap_3()
        .child(
            div()
                .w(px(72.))
                .flex_shrink_0()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label.to_string()),
        )
        // A takes the remaining half so the B column lines up across rows.
        .child(cell(a).flex_1())
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .items_baseline()
                .gap_1()
                .child(cell(b))
                .when_some(delta, |row, (text, tone)| {
                    row.child(
                        div()
                            .text_xs()
                            .text_color(match tone {
                                Tone::Better => cx.theme().success,
                                Tone::Worse => cx.theme().danger,
                                Tone::Same => cx.theme().muted_foreground,
                            })
                            .child(text),
                    )
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::{MetricFmt, Tone, delta_str, delta_tone};

    #[test]
    fn metric_fmt_values() {
        assert_eq!(MetricFmt::Ms.value(214.), "214ms");
        assert_eq!(MetricFmt::Ms.value(1300.), "1.3s");
        assert_eq!(MetricFmt::Float1.value(42.14), "42.1");
        assert_eq!(MetricFmt::Count.value(1204.), "1204");
        assert_eq!(MetricFmt::Cost.value(0.0036), "$0.0036");
    }

    #[test]
    fn delta_signed_and_none_when_equal() {
        // Faster B reads as a negative delta on latency metrics.
        assert_eq!(
            delta_str(MetricFmt::Ms, 214., 189.),
            Some("-25ms".to_string())
        );
        assert_eq!(
            delta_str(MetricFmt::Float1, 42.1, 51.3),
            Some("+9.2".to_string())
        );
        assert_eq!(
            delta_str(MetricFmt::Count, 100., 88.),
            Some("-12".to_string())
        );
        assert_eq!(delta_str(MetricFmt::Ms, 100., 100.), None);
        // A cheaper B reads as a negative dollar delta.
        assert_eq!(
            delta_str(MetricFmt::Cost, 0.0054, 0.0021),
            Some("-$0.0033".to_string())
        );
    }

    #[test]
    fn delta_tone_follows_the_better_direction() {
        // Latency: lower is better.
        assert_eq!(delta_tone(true, 214., 189.), Tone::Better);
        assert_eq!(delta_tone(true, 189., 214.), Tone::Worse);
        // Throughput: higher is better.
        assert_eq!(delta_tone(false, 42.1, 51.3), Tone::Better);
        assert_eq!(delta_tone(false, 51.3, 42.1), Tone::Worse);
        assert_eq!(delta_tone(true, 10., 10.), Tone::Same);
    }
}
