//! Request pane (connection row + Messages/Params/Headers/Raw JSON tabs) and
//! the editor-entity sync that keeps them aligned with the selected doc.

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Editor, Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
    scroll::ScrollableElement as _,
    switch::Switch,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use sseva::core::curl;
use sseva::core::library::{HeaderRow, RequestDoc};
use sseva::core::presets;
use sseva::core::protocol::ProtocolKind;
use sseva::core::request::{
    AuthHeaderKind, DraftMessage, Role, build_body, build_url, parse_body, request_headers,
};

use super::Workspace;

pub(super) fn valid_f64(text: &str, _: &mut App) -> bool {
    let text = text.trim();
    text.is_empty() || text.parse::<f64>().is_ok()
}

pub(super) fn valid_u64(text: &str, _: &mut App) -> bool {
    let text = text.trim();
    text.is_empty() || text.parse::<u64>().is_ok()
}

impl Workspace {
    // ---- editor sync -----------------------------------------------------

    /// Rebuild every editor from the selected doc (selection change, delete).
    pub(crate) fn sync_all_editors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_static_inputs(window, cx);
        self.sync_message_rows(window, cx);
        self.sync_header_rows(window, cx);
        self.regenerate_raw_json(window, cx);
    }

    /// Conn row + params inputs only (used when leaving the Raw JSON tab).
    fn refresh_static_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (host, model, auth, temperature, top_p, max_tokens, stop) = match self.selected_doc() {
            Some(doc) => (
                doc.host.clone(),
                doc.model.clone(),
                doc.auth.clone(),
                doc.params
                    .temperature
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                doc.params.top_p.map(|v| v.to_string()).unwrap_or_default(),
                doc.params
                    .max_tokens
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                doc.params.stop.join(", "),
            ),
            None => (
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            ),
        };
        self.host_input
            .update(cx, |s, cx| s.set_value(host, window, cx));
        self.model_input
            .update(cx, |s, cx| s.set_value(model, window, cx));
        self.auth_input
            .update(cx, |s, cx| s.set_value(auth, window, cx));
        self.temperature_input
            .update(cx, |s, cx| s.set_value(temperature, window, cx));
        self.top_p_input
            .update(cx, |s, cx| s.set_value(top_p, window, cx));
        self.max_tokens_input
            .update(cx, |s, cx| s.set_value(max_tokens, window, cx));
        self.stop_input
            .update(cx, |s, cx| s.set_value(stop, window, cx));
    }

    pub(crate) fn sync_message_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let messages = self
            .selected_doc()
            .map(|doc| doc.messages.clone())
            .unwrap_or_default();
        self.message_rows = messages
            .into_iter()
            .map(|message| {
                let content = message.content;
                let state = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(1, 8)
                        .default_value(content)
                });
                cx.subscribe(&state, |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.apply_message_edits(cx);
                    }
                })
                .detach();
                state
            })
            .collect();
    }

    pub(crate) fn sync_header_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let headers = self
            .selected_doc()
            .map(|doc| doc.headers.clone())
            .unwrap_or_default();
        self.header_rows = headers
            .into_iter()
            .map(|header| {
                let key_input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("key")
                        .default_value(header.key)
                });
                let value_input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("value")
                        .default_value(header.value)
                });
                for input in [&key_input, &value_input] {
                    cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Change) {
                            this.apply_header_edits(cx);
                        }
                    })
                    .detach();
                }
                (key_input, value_input)
            })
            .collect();
    }

    /// Regenerate the raw editor text from the doc (selection change, tab entry).
    pub(crate) fn regenerate_raw_json(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let json = match self.selected_doc() {
            Some(doc) => serde_json::to_string_pretty(&build_body(
                doc.protocol,
                &doc.model,
                &doc.messages,
                &doc.params,
            ))
            .unwrap_or_else(|_| "{}".into()),
            None => "{}".to_string(),
        };
        self.raw_json_error = None;
        self.raw_json_editor
            .update(cx, |s, cx| s.set_value(json, window, cx));
    }

    // ---- write-through from editors ---------------------------------------

    pub(crate) fn apply_message_edits(&mut self, cx: &Context<Self>) {
        let Some((fid, did)) = self.selected.clone() else {
            return;
        };
        let contents: Vec<String> = self
            .message_rows
            .iter()
            .map(|row| row.read(cx).value().to_string())
            .collect();
        let mut changed = false;
        if let Some(doc) = self.library.doc_mut(&fid, &did) {
            for (message, content) in doc.messages.iter_mut().zip(contents) {
                message.content = content;
            }
            changed = true;
        }
        if changed {
            self.library.save();
        }
    }

    pub(crate) fn apply_header_edits(&mut self, cx: &Context<Self>) {
        let Some((fid, did)) = self.selected.clone() else {
            return;
        };
        let rows: Vec<(String, String)> = self
            .header_rows
            .iter()
            .map(|(key, value)| {
                (
                    key.read(cx).value().to_string(),
                    value.read(cx).value().to_string(),
                )
            })
            .collect();
        let mut changed = false;
        if let Some(doc) = self.library.doc_mut(&fid, &did) {
            for (header, (key, value)) in doc.headers.iter_mut().zip(rows) {
                header.key = key;
                header.value = value;
            }
            changed = true;
        }
        if changed {
            self.library.save();
        }
    }

    pub(crate) fn apply_params_edits(&mut self, cx: &Context<Self>) -> bool {
        let Some((fid, did)) = self.selected.clone() else {
            return false;
        };
        // Empty or unparseable text → None (validate already flags it inline).
        let temperature = self
            .temperature_input
            .read(cx)
            .value()
            .trim()
            .parse::<f64>()
            .ok();
        let top_p = self.top_p_input.read(cx).value().trim().parse::<f64>().ok();
        let max_tokens = self
            .max_tokens_input
            .read(cx)
            .value()
            .trim()
            .parse::<u64>()
            .ok();
        let stop = self
            .stop_input
            .read(cx)
            .value()
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        let model = self.model_input.read(cx).value().to_string();
        let Some(doc) = self.library.doc_mut(&fid, &did) else {
            return false;
        };
        doc.model = model;
        doc.params.temperature = temperature;
        doc.params.top_p = top_p;
        doc.params.max_tokens = max_tokens;
        doc.params.stop = stop;
        true
    }

    /// Live raw-JSON → doc. Valid text updates model/messages/params; invalid
    /// text only surfaces the inline error and leaves the doc untouched.
    pub(crate) fn handle_raw_change(&mut self, cx: &mut Context<Self>) {
        let text = self.raw_json_editor.read(cx).value().to_string();
        // The body schema — and so the parse — follows the doc's protocol.
        let kind = self.selected_doc().map(|doc| doc.protocol);
        let parsed = serde_json::from_str::<serde_json::Value>(&text)
            .map_err(|error| error.to_string())
            .and_then(|value| {
                kind.ok_or("no request selected".to_string())
                    .and_then(|kind| parse_body(kind, &value))
            });
        match parsed {
            Ok((model, messages, params)) => {
                self.raw_json_error = None;
                if let Some((fid, did)) = self.selected.clone()
                    && let Some(doc) = self.library.doc_mut(&fid, &did)
                {
                    doc.model = model;
                    doc.messages = messages;
                    doc.params = params;
                    self.library.save();
                }
            }
            Err(error) => self.raw_json_error = Some(error),
        }
        cx.notify();
    }

    // ---- structural actions ------------------------------------------------

    pub(crate) fn add_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut added = false;
        if let Some((fid, did)) = self.selected.clone()
            && let Some(doc) = self.library.doc_mut(&fid, &did)
        {
            doc.messages.push(DraftMessage {
                role: Role::User,
                content: String::new(),
            });
            self.library.save();
            added = true;
        }
        self.sync_message_rows(window, cx);
        if added && let Some(last) = self.message_rows.last() {
            last.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    pub(crate) fn remove_message(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((fid, did)) = self.selected.clone()
            && let Some(doc) = self.library.doc_mut(&fid, &did)
            && index < doc.messages.len()
        {
            doc.messages.remove(index);
            self.library.save();
        }
        self.sync_message_rows(window, cx);
        cx.notify();
    }

    pub(crate) fn move_message(
        &mut self,
        index: usize,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((fid, did)) = self.selected.clone()
            && let Some(doc) = self.library.doc_mut(&fid, &did)
            && let Some(target) = index
                .checked_add_signed(delta)
                .filter(|t| *t < doc.messages.len())
        {
            doc.messages.swap(index, target);
            self.library.save();
        }
        self.sync_message_rows(window, cx);
        cx.notify();
    }

    /// Click the role chip to cycle system → user → assistant.
    pub(crate) fn cycle_role(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some((fid, did)) = self.selected.clone()
            && let Some(doc) = self.library.doc_mut(&fid, &did)
            && let Some(message) = doc.messages.get_mut(index)
        {
            message.role = match message.role {
                Role::System => Role::User,
                Role::User => Role::Assistant,
                Role::Assistant => Role::System,
            };
            self.library.save();
        }
        cx.notify();
    }

    pub(crate) fn add_header(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((fid, did)) = self.selected.clone()
            && let Some(doc) = self.library.doc_mut(&fid, &did)
        {
            doc.headers.push(HeaderRow {
                key: String::new(),
                value: String::new(),
                enabled: true,
            });
            self.library.save();
        }
        self.sync_header_rows(window, cx);
        cx.notify();
    }

    pub(crate) fn remove_header(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((fid, did)) = self.selected.clone()
            && let Some(doc) = self.library.doc_mut(&fid, &did)
            && index < doc.headers.len()
        {
            doc.headers.remove(index);
            self.library.save();
        }
        self.sync_header_rows(window, cx);
        cx.notify();
    }

    pub(crate) fn set_header_enabled(
        &mut self,
        index: usize,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some((fid, did)) = self.selected.clone()
            && let Some(doc) = self.library.doc_mut(&fid, &did)
            && let Some(header) = doc.headers.get_mut(index)
        {
            header.enabled = enabled;
            self.library.save();
        }
        cx.notify();
    }

    pub(crate) fn set_stream(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some((fid, did)) = self.selected.clone()
            && let Some(doc) = self.library.doc_mut(&fid, &did)
        {
            doc.params.stream = on;
            self.library.save();
        }
        cx.notify();
    }

    pub(crate) fn set_request_tab(
        &mut self,
        tab: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let old = self.request_tab;
        if tab == old {
            return;
        }
        self.request_tab = tab;
        if old == 3 {
            // Leaving raw: conn + params inputs may be stale after raw edits.
            self.refresh_static_inputs(window, cx);
        }
        match tab {
            0 => self.sync_message_rows(window, cx),
            2 => self.sync_header_rows(window, cx),
            3 => self.regenerate_raw_json(window, cx),
            _ => {}
        }
        cx.notify();
    }

    // ---- copy as cURL -------------------------------------------------------

    pub(crate) fn copy_curl(&mut self, mask_key: bool, cx: &mut Context<Self>) {
        let Some(doc) = self.selected_doc().cloned() else {
            return;
        };
        let auth = if mask_key {
            curl::mask_secret(&doc.auth)
        } else {
            doc.auth.trim().to_string()
        };
        let body = serde_json::to_string(&build_body(
            doc.protocol,
            &doc.model,
            &doc.messages,
            &doc.params,
        ))
        .unwrap_or_default();
        let command = curl::build(
            &build_url(doc.protocol, &doc.host),
            &request_headers(doc.auth_header, &auth, &doc.headers),
            &body,
        );
        cx.write_to_clipboard(ClipboardItem::new_string(command));
        self.flash_copied(cx);
    }

    fn flash_copied(&mut self, cx: &mut Context<Self>) {
        self.copied_curl = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1200))
                .await;
            this.update(cx, |this, cx| {
                this.copied_curl = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ---- rendering ----------------------------------------------------------

    fn empty_pane(&self, icon: IconName, cx: &Context<Self>) -> Div {
        h_flex()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap_2()
            .child(Icon::new(icon).text_color(cx.theme().muted_foreground))
    }

    /// Connection row: one URL bar — host input with the request path
    /// dropdown spliced after it (the path picks the wire protocol) and a
    /// globe menu of built-in vendor host presets — plus auth and Send.
    fn render_connection_row(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let border = cx.theme().border;
        let protocol = self
            .selected_doc()
            .map(|doc| doc.protocol)
            .unwrap_or_default();
        h_flex()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .flex_1()
                    .min_w_0()
                    .h_8()
                    .px_2()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(border)
                    .bg(cx.theme().background)
                    .child(
                        Input::new(&self.host_input)
                            .appearance(false)
                            .flex_1()
                            .min_w_0()
                            .h_full(),
                    )
                    .child(
                        Button::new("path-select")
                            .ghost()
                            .xsmall()
                            .flex_shrink_0()
                            .label(protocol.path())
                            .icon(IconName::ChevronDown)
                            .dropdown_menu({
                                // Own clone; the host-presets menu below keeps `weak`.
                                let weak = weak.clone();
                                move |menu, _, _| {
                                    let weak_chat = weak.clone();
                                    let weak_responses = weak.clone();
                                    let weak_anthropic = weak.clone();
                                    menu.item(
                                        PopupMenuItem::new(ProtocolKind::ChatCompletions.path())
                                            .on_click(move |_, window, cx| {
                                                if let Some(this) = weak_chat.upgrade() {
                                                    this.update(cx, |this, cx| {
                                                        this.set_protocol(
                                                            ProtocolKind::ChatCompletions,
                                                            window,
                                                            cx,
                                                        )
                                                    });
                                                }
                                            }),
                                    )
                                    .item(
                                        PopupMenuItem::new(ProtocolKind::Responses.path())
                                            .on_click(move |_, window, cx| {
                                                if let Some(this) = weak_responses.upgrade() {
                                                    this.update(cx, |this, cx| {
                                                        this.set_protocol(
                                                            ProtocolKind::Responses,
                                                            window,
                                                            cx,
                                                        );
                                                    });
                                                }
                                            }),
                                    )
                                    .item(
                                        PopupMenuItem::new(ProtocolKind::Anthropic.path())
                                            .on_click(move |_, window, cx| {
                                                if let Some(this) = weak_anthropic.upgrade() {
                                                    this.update(cx, |this, cx| {
                                                        this.set_protocol(
                                                            ProtocolKind::Anthropic,
                                                            window,
                                                            cx,
                                                        );
                                                    });
                                                }
                                            }),
                                    )
                                }
                            }),
                    )
                    .child(
                        Button::new("host-presets")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Globe)
                            .dropdown_menu({
                                // Keep `weak` alive — the model menu below clones it too.
                                let weak = weak.clone();
                                move |menu, _, _| {
                                    let mut menu = menu;
                                    for preset in presets::HOST_PRESETS {
                                        let weak = weak.clone();
                                        let host = preset.host;
                                        menu = menu.item(
                                            PopupMenuItem::new(format!(
                                                "{} · {}",
                                                preset.name, preset.host
                                            ))
                                            .on_click(move |_, window, cx| {
                                                if let Some(this) = weak.upgrade() {
                                                    this.update(cx, |this, cx| {
                                                        this.set_host(host, window, cx)
                                                    });
                                                }
                                            }),
                                        );
                                    }
                                    menu
                                }
                            }),
                    ),
            )
            // Model: free input + fetch (GET {host}/v1/models) + picked-list menu.
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .w(px(360.))
                    .h_8()
                    .px_2()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(border)
                    .bg(cx.theme().background)
                    .child(
                        Input::new(&self.model_input)
                            .appearance(false)
                            .flex_1()
                            .min_w_0()
                            .h_full(),
                    )
                    .child(
                        Button::new("model-fetch")
                            .ghost()
                            .xsmall()
                            .flex_shrink_0()
                            .icon(IconName::RefreshCw)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.fetch_models(window, cx);
                            })),
                    )
                    .child(
                        Button::new("model-select")
                            .ghost()
                            .xsmall()
                            .flex_shrink_0()
                            .icon(IconName::ChevronDown)
                            .dropdown_menu({
                                let weak = weak.clone();
                                let options = self.model_options.clone();
                                move |menu, _, _| {
                                    if options.is_empty() {
                                        // Informational row only — clicking is a no-op;
                                        // fetch errors surface as a toast instead.
                                        return menu.item(
                                            PopupMenuItem::new("no models fetched yet")
                                                .on_click(|_, _, _| {}),
                                        );
                                    }
                                    let mut menu = menu;
                                    for model in &options {
                                        let weak = weak.clone();
                                        let model = model.clone();
                                        menu =
                                            menu.item(PopupMenuItem::new(model.clone()).on_click(
                                                move |_, window, cx| {
                                                    if let Some(this) = weak.upgrade() {
                                                        this.update(cx, |this, cx| {
                                                            this.set_model(&model, window, cx);
                                                        });
                                                    }
                                                },
                                            ));
                                    }
                                    menu
                                }
                            }),
                    ),
            )
            .child(if self.is_streaming() {
                // Send becomes Stop while a run is open.
                Button::new("stop")
                    .danger()
                    .label("Stop")
                    .icon(IconName::CircleStop)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stop_run(cx);
                    }))
                    .into_any_element()
            } else {
                Button::new("send")
                    .primary()
                    .label("Send")
                    .icon(IconName::Send)
                    .disabled(self.selected.is_none())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.send_request(window, cx);
                    }))
                    .into_any_element()
            })
    }

    fn render_messages_editor(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.message_rows.is_empty() {
            return self
                .empty_pane(IconName::MessageSquare, cx)
                .into_any_element();
        }
        let messages = self
            .selected_doc()
            .map(|doc| doc.messages.clone())
            .unwrap_or_default();
        let count = messages.len();

        let mut list = v_flex().flex_1().min_h_0().overflow_y_scrollbar().py_2();
        for (index, (row, message)) in self.message_rows.iter().zip(&messages).enumerate() {
            let is_user = message.role == Role::User;
            let i = index;
            let chip = div()
                .id(SharedString::from(format!("role-{i}")))
                .w_16()
                .h_6()
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .mt(px(6.))
                .rounded(px(4.))
                .text_xs()
                .cursor_pointer()
                .bg(if is_user {
                    cx.theme().selection
                } else {
                    cx.theme().secondary
                })
                .text_color(if is_user {
                    cx.theme().foreground
                } else {
                    cx.theme().muted_foreground
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.cycle_role(i, cx);
                }))
                .child(message.role.as_str().to_string());

            list = list.child(
                h_flex()
                    .items_start()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .child(chip)
                    .child(Textarea::new(row).flex_1().min_w_0())
                    .child(
                        v_flex()
                            .flex_shrink_0()
                            .mt(px(4.))
                            .child(
                                Button::new(SharedString::from(format!("msg-up-{i}")))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ChevronUp)
                                    .disabled(index == 0)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.move_message(i, -1, window, cx);
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("msg-down-{i}")))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ChevronDown)
                                    .disabled(index + 1 == count)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.move_message(i, 1, window, cx);
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("msg-del-{i}")))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Trash)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.remove_message(i, window, cx);
                                    })),
                            ),
                    ),
            );
        }
        list.into_any_element()
    }

    fn param_row(&self, label: &str, cx: &Context<Self>) -> Div {
        h_flex().items_center().gap_3().px_4().py_2().child(
            div()
                .w(px(112.))
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(SharedString::from(label)),
        )
    }

    fn render_params(&mut self, doc: &RequestDoc, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .py_2()
            .child(
                self.param_row("temperature", cx)
                    .child(Input::new(&self.temperature_input).w(px(120.))),
            )
            .child(
                self.param_row("top_p", cx)
                    .child(Input::new(&self.top_p_input).w(px(120.))),
            )
            .child(
                self.param_row("max_tokens", cx)
                    .child(Input::new(&self.max_tokens_input).w(px(120.))),
            )
            .child(
                self.param_row("stream", cx).child(
                    Switch::new("param-stream")
                        .checked(doc.params.stream)
                        .on_click(cx.listener(|this, on: &bool, _, cx| {
                            this.set_stream(*on, cx);
                        })),
                ),
            )
            .child(
                self.param_row("stop", cx)
                    .child(Input::new(&self.stop_input).flex_1().min_w_0()),
            )
            .into_any_element()
    }

    /// Headers tab: the built-in auth row (header-name dropdown + masked key)
    /// above the custom rows.
    fn render_headers(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let weak = cx.entity().downgrade();
        let auth_kind = self
            .selected_doc()
            .map(|doc| doc.auth_header)
            .unwrap_or_default();

        let mut list = v_flex().flex_1().min_h_0().overflow_y_scrollbar().py_2();

        // Auth row: the header-name dropdown (caret on the right, like a
        // combobox) picks the header — Authorization applies the Bearer
        // scheme automatically, the others send the key as-is. The key
        // composite shows that scheme as a muted "Bearer" prefix (don't type
        // it yourself) with the eye toggle inside. An empty key sends no auth
        // header at all.
        list =
            list.child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_1()
                    .child(
                        Icon::new(IconName::KeyRound)
                            .text_size(px(14.))
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        Button::new("auth-header-kind")
                            .outline()
                            .w(px(180.))
                            .flex_shrink_0()
                            .label(auth_kind.as_str())
                            .dropdown_caret(true)
                            .dropdown_menu({
                                let weak = weak.clone();
                                move |menu, _, _| {
                                    let weak_a = weak.clone();
                                    let weak_b = weak.clone();
                                    let weak_c = weak.clone();
                                    menu.item(
                                        PopupMenuItem::new(AuthHeaderKind::Authorization.as_str())
                                            .on_click(move |_, window, cx| {
                                                if let Some(this) = weak_a.upgrade() {
                                                    this.update(cx, |this, cx| {
                                                        this.set_auth_kind(
                                                            AuthHeaderKind::Authorization,
                                                            window,
                                                            cx,
                                                        )
                                                    });
                                                }
                                            }),
                                    )
                                    .item(
                                        PopupMenuItem::new(AuthHeaderKind::XApiKey.as_str())
                                            .on_click(move |_, window, cx| {
                                                if let Some(this) = weak_b.upgrade() {
                                                    this.update(cx, |this, cx| {
                                                        this.set_auth_kind(
                                                            AuthHeaderKind::XApiKey,
                                                            window,
                                                            cx,
                                                        )
                                                    });
                                                }
                                            }),
                                    )
                                    .item(
                                        PopupMenuItem::new(AuthHeaderKind::ApiKey.as_str())
                                            .on_click(move |_, window, cx| {
                                                if let Some(this) = weak_c.upgrade() {
                                                    this.update(cx, |this, cx| {
                                                        this.set_auth_kind(
                                                            AuthHeaderKind::ApiKey,
                                                            window,
                                                            cx,
                                                        )
                                                    });
                                                }
                                            }),
                                    )
                                }
                            }),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .flex_1()
                            .min_w_0()
                            .h_8()
                            .px_2()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(cx.theme().border)
                            .bg(cx.theme().background)
                            .when(auth_kind == AuthHeaderKind::Authorization, |row| {
                                row.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("Bearer"),
                                )
                            })
                            .child(
                                Input::new(&self.auth_input)
                                    .appearance(false)
                                    .flex_1()
                                    .min_w_0()
                                    .h_full(),
                            )
                            .child(
                                Button::new("auth-visibility")
                                    .ghost()
                                    .xsmall()
                                    .flex_shrink_0()
                                    .icon(if self.auth_visible {
                                        IconName::Eye
                                    } else {
                                        IconName::EyeOff
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_auth_visible(window, cx);
                                    })),
                            ),
                    ),
            );

        let headers = self
            .selected_doc()
            .map(|doc| doc.headers.clone())
            .unwrap_or_default();
        for (index, ((key_input, value_input), header)) in
            self.header_rows.iter().zip(&headers).enumerate()
        {
            let i = index;
            list = list.child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_1()
                    .child(
                        Checkbox::new(SharedString::from(format!("header-on-{i}")))
                            .checked(header.enabled)
                            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                this.set_header_enabled(i, *on, cx);
                            })),
                    )
                    .child(Input::new(key_input).w(px(180.)))
                    .child(Input::new(value_input).flex_1().min_w_0())
                    .child(
                        Button::new(SharedString::from(format!("header-del-{i}")))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Trash)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_header(i, window, cx);
                            })),
                    ),
            );
        }
        list.into_any_element()
    }

    fn render_raw_json(&mut self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Editor::new(&self.raw_json_editor).size_full()),
            )
            .when_some(self.raw_json_error.clone(), |pane, error| {
                pane.child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .py_2()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(Icon::new(IconName::TriangleAlert).text_color(cx.theme().danger))
                        .child(div().text_xs().text_color(cx.theme().danger).child(error)),
                )
            })
            .into_any_element()
    }

    pub(crate) fn render_request_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(doc) = self.selected_doc().cloned() else {
            return v_flex()
                .size_full()
                .min_h_0()
                .child(
                    h_flex().flex_1().items_center().justify_center().child(
                        Button::new("new-request")
                            .primary()
                            .label("New Request")
                            .icon(IconName::Plus)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.new_request(window, cx);
                            })),
                    ),
                )
                .into_any_element();
        };

        let content = match self.request_tab {
            0 => self.render_messages_editor(cx),
            1 => self.render_params(&doc, cx),
            2 => self.render_headers(cx),
            _ => self.render_raw_json(cx),
        };

        // Suffix actions: contextual Add (messages/headers tabs only — on
        // Params/Raw it has no visible effect) + copy-as-cURL menu (real /
        // masked key). The menu routes through a weak handle because dropdown
        // closures get no listener context.
        let weak = cx.entity().downgrade();
        let add_header_row = self.request_tab == 2;
        let show_add = self.request_tab == 0 || self.request_tab == 2;
        let copied = self.copied_curl;

        v_flex()
            .size_full()
            .min_h_0()
            .child(self.render_connection_row(cx))
            .child(
                TabBar::new("request-tabs")
                    .selected_index(self.request_tab)
                    .on_click(cx.listener(|this, index: &usize, window, cx| {
                        this.set_request_tab(*index, window, cx);
                    }))
                    .child(Tab::new().label("Messages"))
                    .child(Tab::new().label("Params"))
                    .child(Tab::new().label("Headers"))
                    .child(Tab::new().label("Raw JSON"))
                    .suffix(
                        h_flex()
                            .gap_1()
                            .when(show_add, |row| {
                                row.child(
                                    Button::new("tab-add")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Plus)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if add_header_row {
                                                this.add_header(window, cx);
                                            } else {
                                                this.add_message(window, cx);
                                            }
                                        })),
                                )
                            })
                            .child(
                                Button::new("copy-curl")
                                    .ghost()
                                    .xsmall()
                                    .icon(if copied {
                                        IconName::Check
                                    } else {
                                        IconName::Terminal
                                    })
                                    .dropdown_menu(move |menu, _, _| {
                                        let weak_real = weak.clone();
                                        let weak_masked = weak.clone();
                                        menu.item(PopupMenuItem::new("Copy as cURL").on_click(
                                            move |_, _, cx| {
                                                if let Some(this) = weak_real.upgrade() {
                                                    this.update(cx, |this, cx| {
                                                        this.copy_curl(false, cx)
                                                    });
                                                }
                                            },
                                        ))
                                        .item(
                                            PopupMenuItem::new("Copy as cURL · masked key")
                                                .on_click(move |_, _, cx| {
                                                    if let Some(this) = weak_masked.upgrade() {
                                                        this.update(cx, |this, cx| {
                                                            this.copy_curl(true, cx)
                                                        });
                                                    }
                                                }),
                                        )
                                    }),
                            ),
                    ),
            )
            .child(content)
            .into_any_element()
    }
}
