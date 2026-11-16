//! Response pane: Stream / Timeline / Raw / Metrics views of the current run
//! (third `impl Workspace` block, same entity; state lives in workspace.rs).

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    scroll::ScrollableElement as _,
    tab::{Tab, TabBar},
    text::TextView,
    v_flex,
};
use gpui_kit::*;

use super::Workspace;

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
        let mut tabs = TabBar::new("response-tabs")
            .selected_index(self.response_tab)
            .on_click(cx.listener(|this, index: &usize, _, cx| {
                this.response_tab = *index;
                cx.notify();
            }))
            .child(Tab::new().label("Stream"))
            .child(Tab::new().label("Timeline"))
            .child(Tab::new().label("Raw"))
            .child(Tab::new().label("Metrics"));
        if self.response_tab == 0 {
            // Stream-tab suffix: md (rendered markdown) / txt (plain) toggle.
            let markdown = self.stream_markdown;
            tabs = tabs.suffix(
                h_flex()
                    .gap_1()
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
                    ),
            );
        }
        let mut pane = v_flex().size_full().min_h_0().min_w_0().child(tabs);
        if self.run.is_none() {
            return pane.child(no_run(cx)).into_any_element();
        }
        // Failure banner (status + provider message); the body is in Raw.
        if let Some(error) = self.run.as_ref().and_then(|run| run.error.clone()) {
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
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().danger)
                            .child(error.summary()),
                    ),
            );
        }
        let content = match self.response_tab {
            0 => self.render_stream_view(cx),
            1 => self.render_timeline_view(cx),
            2 => self.render_raw_view(cx),
            _ => self.render_metrics_view(cx),
        };
        pane.child(content).into_any_element()
    }

    fn render_stream_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(run) = self.run.as_ref() else {
            return no_run(cx).into_any_element();
        };
        let scroll = self.stream_scroll.clone();
        // Padding on the inner child, never on the scroller: gpui counts
        // padded content in scroll_max, and residuals make
        // scroll_to_bottom shift short content up (first line clipped).
        let content = if self.stream_markdown {
            // Stateless markdown facade: state is cached per element id, and a
            // text that extends the previous frame appends (stream fade); a
            // different text replaces at once. Fit-content mode sizes to the
            // document so the outer scroller does the scrolling.
            TextView::markdown("stream-md", run.text.clone())
                .stream_fade(true)
                .p_4()
                .w_full()
                .into_any_element()
        } else {
            div()
                .p_4()
                .w_full()
                .child(run.text.clone())
                .into_any_element()
        };
        div()
            .id("stream-scroll")
            .track_scroll(&scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .vertical_scrollbar(&scroll)
            .child(content)
            .into_any_element()
    }

    fn render_timeline_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(run) = self.run.as_ref() else {
            return no_run(cx).into_any_element();
        };
        let rows = Rc::new(run.timeline.clone());
        let count = rows.len();
        let scroll = self.timeline_scroll.clone();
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
        .track_scroll(&scroll)
        .flex_1()
        .min_h_0()
        .into_any_element()
    }

    fn render_raw_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(run) = self.run.as_ref() else {
            return no_run(cx).into_any_element();
        };
        let scroll = self.raw_scroll.clone();
        let mono = cx.theme().mono_font_family.clone();
        div()
            .id("raw-scroll")
            .track_scroll(&scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .vertical_scrollbar(&scroll)
            // Padding inside the content, same reason as the stream view.
            .child(
                div()
                    .p_4()
                    .w_full()
                    .text_xs()
                    .font_family(mono)
                    .child(run.raw.clone()),
            )
            .into_any_element()
    }

    fn render_metrics_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(run) = self.run.as_ref() else {
            return no_run(cx).into_any_element();
        };
        let metrics = &run.metrics;
        let now = run.started.elapsed().as_millis() as u64;
        let (tokens, estimated) = metrics.completion_tokens();

        let mut row = h_flex()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .items_start()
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
        if let Some(prompt) = metrics.prompt_tokens() {
            row = row.child(stat(fmt_tokens(prompt), "prompt tok", cx));
        }
        row.into_any_element()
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
