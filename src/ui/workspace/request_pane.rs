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
    popover::Popover,
    scroll::ScrollableElement as _,
    switch::Switch,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use sseva::core::curl;
use sseva::core::library::{HeaderRow, RequestDoc, ResponseFormat, ToolDef};
use sseva::core::presets;
use sseva::core::pricing::fmt_cost;
use sseva::core::protocol::ProtocolKind;
use sseva::core::request::{
    AuthHeaderKind, DraftMessage, Role, build_body, build_url, estimate_prompt_tokens, parse_body,
    request_headers,
};

use super::{Workspace, batch_candidates};

pub(super) fn valid_f64(text: &str, _: &mut App) -> bool {
    let text = text.trim();
    text.is_empty() || text.parse::<f64>().is_ok()
}

pub(super) fn valid_u64(text: &str, _: &mut App) -> bool {
    let text = text.trim();
    text.is_empty() || text.parse::<u64>().is_ok()
}

/// A price: a finite, non-negative number, or empty (unset).
pub(super) fn valid_price(text: &str, _: &mut App) -> bool {
    let text = text.trim();
    text.is_empty() || text.parse::<f64>().is_ok_and(|v| v.is_finite() && v >= 0.)
}

impl Workspace {
    // ---- editor sync -----------------------------------------------------

    /// Rebuild every editor from the selected doc (selection change, delete).
    pub(crate) fn sync_all_editors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_static_inputs(window, cx);
        self.sync_message_rows(window, cx);
        self.sync_header_rows(window, cx);
        self.sync_tool_rows(window, cx);
        self.refresh_schema_inputs(window, cx);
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
                &doc.tools,
                doc.response_format.as_ref(),
            ))
            .unwrap_or_else(|_| "{}".into()),
            None => "{}".to_string(),
        };
        self.raw_json_error = None;
        self.raw_json_editor
            .update(cx, |s, cx| s.set_value(json, window, cx));
    }

    pub(crate) fn sync_tool_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tools = self
            .selected_doc()
            .map(|doc| doc.tools.clone())
            .unwrap_or_default();
        self.tool_rows = tools
            .into_iter()
            .map(|tool| {
                let name_input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("name")
                        .default_value(tool.name)
                });
                let description_input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("description")
                        .default_value(tool.description)
                });
                let parameters = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(1, 8)
                        .placeholder(r#"{ "type": "object", ... }"#)
                        .default_value(tool.parameters)
                });
                for input in [&name_input, &description_input] {
                    cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Change) {
                            this.apply_tool_edits(cx);
                        }
                    })
                    .detach();
                }
                cx.subscribe(&parameters, |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.apply_tool_edits(cx);
                    }
                })
                .detach();
                super::ToolRow {
                    name: name_input,
                    description: description_input,
                    parameters,
                }
            })
            .collect();
    }

    /// Schema-tab editors from the doc (selection change, tab entry, toggle).
    pub(crate) fn refresh_schema_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (name, schema) = match self
            .selected_doc()
            .and_then(|doc| doc.response_format.as_ref())
        {
            Some(format) => (format.name.clone(), format.schema.clone()),
            None => (String::new(), String::new()),
        };
        self.schema_name_input
            .update(cx, |s, cx| s.set_value(name, window, cx));
        self.schema_editor
            .update(cx, |s, cx| s.set_value(schema, window, cx));
    }

    // ---- write-through from editors ---------------------------------------

    pub(crate) fn apply_message_edits(&mut self, cx: &mut Context<Self>) {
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
        // The request footer counts the tokens as they are typed.
        cx.notify();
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

    pub(crate) fn apply_tool_edits(&mut self, cx: &mut Context<Self>) {
        let Some((fid, did)) = self.selected.clone() else {
            return;
        };
        let rows: Vec<(String, String, String)> = self
            .tool_rows
            .iter()
            .map(|row| {
                (
                    row.name.read(cx).value().to_string(),
                    row.description.read(cx).value().to_string(),
                    row.parameters.read(cx).value().to_string(),
                )
            })
            .collect();
        if let Some(doc) = self.library.doc_mut(&fid, &did) {
            for (tool, (name, description, parameters)) in doc.tools.iter_mut().zip(rows) {
                tool.name = name;
                tool.description = description;
                tool.parameters = parameters;
            }
            self.library.save();
        }
        // Tool definitions ride the prompt: the footer's count follows.
        cx.notify();
    }

    /// Schema-tab write-through; lands only while the feature is enabled (the
    /// tab's switch holds the None/Some state).
    pub(crate) fn apply_schema_edits(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((fid, did)) = self.selected.clone() else {
            return false;
        };
        let name = self.schema_name_input.read(cx).value().to_string();
        let schema = self.schema_editor.read(cx).value().to_string();
        let Some(doc) = self.library.doc_mut(&fid, &did) else {
            return false;
        };
        if let Some(format) = doc.response_format.as_mut() {
            format.name = name;
            format.schema = schema;
            // The schema rides the prompt: the footer's count follows.
            cx.notify();
            return true;
        }
        false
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

    /// Live raw-JSON → doc. Valid text updates the form fields; invalid text
    /// only surfaces the inline error and leaves the doc untouched.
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
            Ok(draft) => {
                self.raw_json_error = None;
                if let Some((fid, did)) = self.selected.clone()
                    && let Some(doc) = self.library.doc_mut(&fid, &did)
                {
                    doc.model = draft.model;
                    doc.messages = draft.messages;
                    doc.params = draft.params;
                    doc.tools = draft.tools;
                    doc.response_format = draft.response_format;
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

    pub(crate) fn add_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut added = false;
        if let Some((fid, did)) = self.selected.clone()
            && let Some(doc) = self.library.doc_mut(&fid, &did)
        {
            doc.tools.push(ToolDef {
                name: String::new(),
                description: String::new(),
                parameters: String::new(),
                enabled: true,
            });
            self.library.save();
            added = true;
        }
        self.sync_tool_rows(window, cx);
        if added && let Some(last) = self.tool_rows.last() {
            last.name.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    pub(crate) fn remove_tool(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((fid, did)) = self.selected.clone()
            && let Some(doc) = self.library.doc_mut(&fid, &did)
            && index < doc.tools.len()
        {
            doc.tools.remove(index);
            self.library.save();
        }
        self.sync_tool_rows(window, cx);
        cx.notify();
    }

    pub(crate) fn set_tool_enabled(&mut self, index: usize, enabled: bool, cx: &mut Context<Self>) {
        if let Some((fid, did)) = self.selected.clone()
            && let Some(doc) = self.library.doc_mut(&fid, &did)
            && let Some(tool) = doc.tools.get_mut(index)
        {
            tool.enabled = enabled;
            self.library.save();
        }
        cx.notify();
    }

    /// The Schema tab's switch: Some(ResponseFormat) while on, None while off.
    pub(crate) fn set_schema_enabled(
        &mut self,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((fid, did)) = self.selected.clone()
            && let Some(doc) = self.library.doc_mut(&fid, &did)
        {
            doc.response_format = on.then(|| ResponseFormat {
                name: "response".into(),
                strict: true,
                schema: String::new(),
            });
            self.library.save();
        }
        self.refresh_schema_inputs(window, cx);
        cx.notify();
    }

    pub(crate) fn set_schema_strict(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some((fid, did)) = self.selected.clone()
            && let Some(doc) = self.library.doc_mut(&fid, &did)
            && let Some(format) = doc.response_format.as_mut()
        {
            format.strict = on;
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
        tab: super::RequestTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let old = self.request_tab;
        if tab == old {
            return;
        }
        self.request_tab = tab;
        if old == super::RequestTab::RawJson {
            // Leaving raw: conn + params inputs may be stale after raw edits.
            self.refresh_static_inputs(window, cx);
        }
        match tab {
            super::RequestTab::Messages => self.sync_message_rows(window, cx),
            super::RequestTab::Headers => self.sync_header_rows(window, cx),
            super::RequestTab::Tools => self.sync_tool_rows(window, cx),
            super::RequestTab::Schema => self.refresh_schema_inputs(window, cx),
            super::RequestTab::RawJson => self.regenerate_raw_json(window, cx),
            super::RequestTab::Params => {}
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
            &doc.tools,
            doc.response_format.as_ref(),
        ))
        .unwrap_or_default();
        let command = curl::build(
            &build_url(doc.protocol, &doc.host),
            &request_headers(doc.auth_header, &auth, &doc.headers),
            &body,
            &self.conn_config(),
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

    // ---- pricing (request footer) ------------------------------------------

    /// Pricing popover write-through: the inputs set the price of the model
    /// they were bound to when the popover opened (pricing.json). A stale
    /// binding — the model changed underneath an open popover — never writes.
    pub(crate) fn apply_price_edits(&mut self, cx: &Context<Self>) {
        if self.price_model.is_empty()
            || self.selected_doc().map(|doc| doc.model.as_str()) != Some(self.price_model.as_str())
        {
            return;
        }
        let price = |input: &Entity<InputState>, cx: &App| {
            input
                .read(cx)
                .value()
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.)
        };
        let (input, output) = (
            price(&self.price_in_input, cx),
            price(&self.price_out_input, cx),
        );
        self.pricing.set(&self.price_model, input, output);
        self.pricing.save();
    }

    /// Bind the pricing inputs to the selected doc's model, showing its saved
    /// price. Runs as the popover opens, before its first render; `set_value`
    /// emits no Change, so nothing writes back.
    fn sync_pricing_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self
            .selected_doc()
            .map(|doc| doc.model.clone())
            .unwrap_or_default();
        let price = self.pricing.get(&model).cloned();
        self.price_model = model;
        let text = |value: Option<f64>| value.map(|v| v.to_string()).unwrap_or_default();
        let (input, output) = (
            price.as_ref().and_then(|price| price.input),
            price.as_ref().and_then(|price| price.output),
        );
        self.price_in_input
            .update(cx, |s, cx| s.set_value(text(input), window, cx));
        self.price_out_input
            .update(cx, |s, cx| s.set_value(text(output), window, cx));
        cx.notify();
    }

    /// Request footer: the prompt-side token estimate of the request as it
    /// stands, then the model's price as a button — its label is the estimated
    /// input cost (`—` until a price is set) and it opens the pricing popover
    /// (in / out $ per 1M tokens, write-through). What a run actually cost
    /// lands with its reported usage, in the response views.
    fn render_request_footer(&mut self, doc: &RequestDoc, cx: &mut Context<Self>) -> AnyElement {
        let model = doc.model.clone();
        let tokens = estimate_prompt_tokens(doc);
        let price = self.pricing.get(&model).cloned();
        let cost = price
            .as_ref()
            .and_then(|price| price.cost(Some(tokens), None));
        let muted = cx.theme().muted_foreground;

        let price_control: AnyElement = if model.is_empty() {
            // No model yet: nothing to price.
            div()
                .text_xs()
                .text_color(muted)
                .child("—")
                .into_any_element()
        } else {
            let tooltip = match &price {
                Some(price) => format!("{model} · {} per 1M tok", price.describe()),
                None => format!("set pricing · {model}"),
            };
            let in_input = self.price_in_input.clone();
            let out_input = self.price_out_input.clone();
            Popover::new("price-popover")
                .anchor(Anchor::BottomLeft)
                .trigger(
                    Button::new("price-edit")
                        .ghost()
                        .xsmall()
                        .icon(IconName::CircleDollarSign)
                        .label(cost.map(fmt_cost).unwrap_or_else(|| "—".into()))
                        .tooltip(tooltip),
                )
                // Bind the inputs to the current model as the popover opens.
                .on_open_change({
                    let weak = cx.entity().downgrade();
                    move |open, window, cx| {
                        if *open && let Some(this) = weak.upgrade() {
                            this.update(cx, |this, cx| this.sync_pricing_inputs(window, cx));
                        }
                    }
                })
                .content(move |_, _, cx| {
                    let label = |text: &'static str| {
                        div()
                            .w(px(96.))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(text)
                    };
                    v_flex()
                        .w(px(320.))
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .font_family(cx.theme().mono_font_family.clone())
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(model.clone()),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(label("in $/1M tok"))
                                .child(Input::new(&in_input).flex_1().min_w_0()),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(label("out $/1M tok"))
                                .child(Input::new(&out_input).flex_1().min_w_0()),
                        )
                })
                .into_any_element()
        };

        h_flex()
            .items_center()
            .gap_3()
            .px_4()
            .h(px(26.))
            .flex_shrink_0()
            .border_t_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().status_bar)
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(format!("≈ {tokens} tok")),
            )
            .child(price_control)
            .into_any_element()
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
            // Batch: fire the same request at several models at once — the
            // menu toggles models (✓ prefix, capped), the run row fires.
            .child({
                let selected = self.batch_models.clone();
                let current = self.model_input.read(cx).value().to_string();
                let options = self.model_options.clone();
                Button::new("batch-run")
                    .outline()
                    .flex_shrink_0()
                    .icon(IconName::Layers)
                    .tooltip("batch — run several models side by side")
                    .when(!selected.is_empty(), |button| {
                        button.label(selected.len().to_string())
                    })
                    .disabled(self.selected.is_none())
                    .dropdown_menu({
                        let weak = weak.clone();
                        move |menu, _, _| {
                            let candidates = batch_candidates(&current, &options);
                            if candidates.is_empty() {
                                // Informational row only — fetch models (↻)
                                // first; fetch errors surface as a toast.
                                return menu.item(
                                    PopupMenuItem::new("no models fetched yet")
                                        .on_click(|_, _, _| {}),
                                );
                            }
                            let mut menu = menu;
                            for model in &candidates {
                                let weak = weak.clone();
                                let model = model.clone();
                                let checked = selected.contains(&model);
                                let label = if checked {
                                    format!("✓ {model}")
                                } else {
                                    model.clone()
                                };
                                menu = menu.item(PopupMenuItem::new(label).on_click(
                                    move |_, _, cx| {
                                        if let Some(this) = weak.upgrade() {
                                            this.update(cx, |this, cx| {
                                                this.toggle_batch_model(&model, cx);
                                            });
                                        }
                                    },
                                ));
                            }
                            if !selected.is_empty() {
                                let weak = weak.clone();
                                let n = selected.len();
                                menu = menu.item(PopupMenuItem::separator()).item(
                                    PopupMenuItem::new(format!(
                                        "run · {n} model{}",
                                        if n == 1 { "" } else { "s" }
                                    ))
                                    .on_click(
                                        move |_, window, cx| {
                                            if let Some(this) = weak.upgrade() {
                                                this.update(cx, |this, cx| {
                                                    this.start_batch(window, cx);
                                                });
                                            }
                                        },
                                    ),
                                );
                            }
                            menu
                        }
                    })
            })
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
                                // Capture this message's text as a prompt
                                // (sidebar Prompts section).
                                Button::new(SharedString::from(format!("msg-prompt-{i}")))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::BookmarkPlus)
                                    .disabled(message.content.trim().is_empty())
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.save_message_as_prompt(i, window, cx);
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

    /// Tools tab: one block per tool — checkbox + name + description, the
    /// JSON Schema parameters below (a warning icon marks text that will not
    /// ride the request because it doesn't parse).
    fn render_tools(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.tool_rows.is_empty() {
            return self.empty_pane(IconName::Wrench, cx).into_any_element();
        }
        let tools = self
            .selected_doc()
            .map(|doc| doc.tools.clone())
            .unwrap_or_default();

        let mut list = v_flex().flex_1().min_h_0().overflow_y_scrollbar().py_2();
        for (index, (row, tool)) in self.tool_rows.iter().zip(&tools).enumerate() {
            let i = index;
            let parameters = row.parameters.read(cx).value().to_string();
            let invalid = !parameters.trim().is_empty()
                && serde_json::from_str::<serde_json::Value>(&parameters).is_err();
            list = list.child(
                v_flex()
                    .px_4()
                    .py_2()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Checkbox::new(SharedString::from(format!("tool-on-{i}")))
                                    .checked(tool.enabled)
                                    .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                        this.set_tool_enabled(i, *on, cx);
                                    })),
                            )
                            .child(Input::new(&row.name).w(px(220.)))
                            .child(Input::new(&row.description).flex_1().min_w_0())
                            .child(
                                Button::new(SharedString::from(format!("tool-del-{i}")))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Trash)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.remove_tool(i, window, cx);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_start()
                            .gap_2()
                            .when(invalid, |line| {
                                line.child(
                                    Icon::new(IconName::TriangleAlert)
                                        .text_size(px(14.))
                                        .text_color(cx.theme().danger)
                                        .mt(px(8.)),
                                )
                            })
                            .child(Textarea::new(&row.parameters).flex_1().min_w_0()),
                    ),
            );
        }
        list.into_any_element()
    }

    /// Schema tab (structured outputs; chat `response_format` / Responses
    /// `text.format` — hidden on Anthropic). The enabled switch holds the
    /// doc's None/Some state; off collapses the form to the empty state.
    fn render_schema(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let format = self
            .selected_doc()
            .and_then(|doc| doc.response_format.clone());
        let pane = v_flex()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .py_2()
            .child(
                self.param_row("enabled", cx).child(
                    Switch::new("schema-on")
                        .checked(format.is_some())
                        .on_click(cx.listener(|this, on: &bool, window, cx| {
                            this.set_schema_enabled(*on, window, cx);
                        })),
                ),
            );
        let Some(format) = format else {
            return pane
                .child(self.empty_pane(IconName::Braces, cx))
                .into_any_element();
        };
        let schema = self.schema_editor.read(cx).value().to_string();
        let invalid = !schema.trim().is_empty()
            && serde_json::from_str::<serde_json::Value>(&schema).is_err();
        pane.child(
            self.param_row("name", cx)
                .child(Input::new(&self.schema_name_input).w(px(220.))),
        )
        .child(
            self.param_row("strict", cx).child(
                Switch::new("schema-strict")
                    .checked(format.strict)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.set_schema_strict(*on, cx);
                    })),
            ),
        )
        .child(
            h_flex()
                .items_start()
                .gap_2()
                .px_4()
                .py_2()
                .when(invalid, |line| {
                    line.child(
                        Icon::new(IconName::TriangleAlert)
                            .text_size(px(14.))
                            .text_color(cx.theme().danger)
                            .mt(px(8.)),
                    )
                })
                .child(Textarea::new(&self.schema_editor).flex_1().min_w_0()),
        )
        .into_any_element()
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
            super::RequestTab::Messages => self.render_messages_editor(cx),
            super::RequestTab::Params => self.render_params(&doc, cx),
            super::RequestTab::Headers => self.render_headers(cx),
            super::RequestTab::Tools => self.render_tools(cx),
            super::RequestTab::Schema => self.render_schema(cx),
            super::RequestTab::RawJson => self.render_raw_json(cx),
        };

        // The tab set is protocol-dependent (Schema has no Anthropic
        // equivalent); the bar's click index maps back through that list.
        let tabs = super::RequestTab::visible(doc.protocol);
        let selected = tabs
            .iter()
            .position(|tab| *tab == self.request_tab)
            .unwrap_or(0);

        // Suffix actions: contextual Add (messages/headers/tools tabs — on
        // Params/Schema/Raw it has no visible effect) + copy-as-cURL menu
        // (real / masked key). The menu routes through a weak handle because
        // dropdown closures get no listener context.
        let weak = cx.entity().downgrade();
        let add_tab = self.request_tab;
        let show_add = matches!(
            self.request_tab,
            super::RequestTab::Messages | super::RequestTab::Headers | super::RequestTab::Tools
        );
        let copied = self.copied_curl;

        v_flex()
            .size_full()
            .min_h_0()
            .child(self.render_connection_row(cx))
            .child(
                TabBar::new("request-tabs")
                    .selected_index(selected)
                    .on_click({
                        let tabs = tabs.clone();
                        cx.listener(move |this, index: &usize, window, cx| {
                            if let Some(tab) = tabs.get(*index) {
                                this.set_request_tab(*tab, window, cx);
                            }
                        })
                    })
                    .children(tabs.iter().map(|tab| Tab::new().label(tab.label())))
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
                                            match add_tab {
                                                super::RequestTab::Headers => {
                                                    this.add_header(window, cx)
                                                }
                                                super::RequestTab::Tools => {
                                                    this.add_tool(window, cx)
                                                }
                                                _ => this.add_message(window, cx),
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
            .child(self.render_request_footer(&doc, cx))
            .into_any_element()
    }
}
