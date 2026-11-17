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
use sseva::core::history::TimelineRow;
use sseva::core::metrics::MetricsAccumulator;
use sseva::core::protocol::ToolCallRecord;

use super::Workspace;

/// What the response views read: the live run, or a persisted history entry
/// (`now_ms` is the elapsed reference; finished runs carry `ended_ms`, so a
/// history view passes 0).
pub(super) struct RunView<'a> {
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

        let (view, rerun) = if let Some(entry) = history_entry {
            (
                RunView {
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
                .child(Tab::new().label("Metrics"));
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
            .child(Tab::new().label("Metrics"));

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
            _ => Self::render_metrics_view(&view, cx),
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

    fn render_metrics_view(view: &RunView, cx: &Context<Self>) -> AnyElement {
        let metrics = view.metrics;
        let now = view.now_ms;
        let (tokens, estimated) = metrics.completion_tokens();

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
