//! Workspace root: title bar · resizable sidebar | center (request over response) · status bar.
//! Owns the library state machine and editor entities; the request pane renders
//! from `request_pane.rs` (same `Workspace` type, split for file size).

mod request_pane;
mod response_pane;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::theme::ThemeMode;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Placement, Sizable as _, TitleBar, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{EditorState, Input, InputEvent, InputState, Textarea, TextareaState},
    notification::Notification,
    popover::Popover,
    resizable::{ResizablePanelEvent, ResizableState, h_resizable, resizable_panel, v_resizable},
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use sseva::core::error::RunError;
use sseva::core::history::{HistoryEntry, HistoryStatus, HistoryStore, TimelineRow};
use sseva::core::library::{Folder, Library, RequestDoc, new_id};
use sseva::core::metrics::{MetricsAccumulator, Usage};
use sseva::core::pricing::PricingStore;
use sseva::core::prompts::PromptStore;
use sseva::core::protocol::chat::ChatCompletions;
use sseva::core::protocol::messages::Anthropic;
use sseva::core::protocol::responses::Responses;
use sseva::core::protocol::{Protocol, ProtocolKind, StreamItem, ToolCalls};
use sseva::core::request::{
    AuthHeaderKind, DraftMessage, Role, build_request, doc_headers, models_url,
};
use sseva::core::runner::{self, ConnConfig, RunnerEvent, spawn_run};
use sseva::core::settings::{Settings, ThemeChoice};

// ⌘R / ctrl-R: send the selected request again.
gpui_kit::actions!(sseva, [SendRequest]);

// Toast identity slots: re-pushing with the same id replaces the previous
// toast instead of stacking (repeated fetches / failures keep one slot each).
struct ModelFetchNotice;
struct RunFailureNotice;
struct PromptInsertNotice;
struct PromptSaveNotice;

/// Request-pane tabs. Schema has no Anthropic equivalent, so it is only
/// offered on the other protocols (see [`RequestTab::visible`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RequestTab {
    Messages,
    Params,
    Headers,
    Tools,
    Schema,
    RawJson,
}

impl RequestTab {
    pub(crate) fn label(self) -> &'static str {
        match self {
            RequestTab::Messages => "Messages",
            RequestTab::Params => "Params",
            RequestTab::Headers => "Headers",
            RequestTab::Tools => "Tools",
            RequestTab::Schema => "Schema",
            RequestTab::RawJson => "Raw JSON",
        }
    }

    /// Tabs offered for a protocol, in bar order.
    pub(crate) fn visible(protocol: ProtocolKind) -> Vec<Self> {
        let all = [
            RequestTab::Messages,
            RequestTab::Params,
            RequestTab::Headers,
            RequestTab::Tools,
            RequestTab::Schema,
            RequestTab::RawJson,
        ];
        all.into_iter()
            .filter(|tab| *tab != RequestTab::Schema || protocol != ProtocolKind::Anthropic)
            .collect()
    }
}

/// Editor entities for one Tools-tab row.
pub(crate) struct ToolRow {
    pub name: Entity<InputState>,
    pub description: Entity<InputState>,
    pub parameters: Entity<TextareaState>,
}

/// Inline rename target in the sidebar (folder row or a doc inside it).
pub(crate) struct RenameState {
    folder_id: String,
    /// `None` = renaming the folder itself.
    doc_id: Option<String>,
    input: Entity<InputState>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunStatus {
    Streaming,
    Done,
    Failed,
    Cancelled,
}

/// Live run state, fed by the runner consumer loop. Caps per AGENTS.md:
/// assembled text + raw ≤ 2 MiB, timeline ≤ 10000 rows.
pub(crate) struct RunState {
    pub status: RunStatus,
    pub response_status: Option<u16>,
    pub response_headers: Vec<(String, String)>,
    /// Assembled assistant text (deltas).
    pub text: String,
    pub text_truncated: bool,
    /// Raw wire view: response head + SSE event blocks.
    pub raw: String,
    pub timeline: Vec<TimelineRow>,
    /// Tool calls the model makes, assembled from streamed fragments.
    pub tool_calls: ToolCalls,
    pub metrics: MetricsAccumulator,
    pub error: Option<RunError>,
    pub started: Instant,
    /// Wall-clock start (unix ms) — the history entry timestamp.
    pub started_wall_ms: u64,
    /// Request snapshot as sent (history re-run restores the exact fields;
    /// the key never leaves memory until the request goes out).
    pub doc: RequestDoc,
    /// Guard so exactly one history entry is recorded per run.
    pub recorded: bool,
    pub cancel: Arc<AtomicBool>,
    /// Dropping this cancels the consumer loop → closes the channel → the
    /// worker exits (authoritative cancel path).
    pub task: Option<Task<()>>,
}

/// Memory caps (AGENTS.md): raw event ring ≤ 5000-equivalent, assembled text
/// ≤ 2 MiB, timeline ≤ 10000.
const TEXT_CAP: usize = 2 * 1024 * 1024;
const RAW_CAP: usize = 2 * 1024 * 1024;
const TIMELINE_CAP: usize = 10_000;

/// Batch grid cap: at most six models fire at once.
const BATCH_CAP: usize = 6;

/// Toggle a model in the batch selection, capped — pure core for tests.
fn toggle_batch(list: &mut Vec<String>, model: &str, cap: usize) {
    if let Some(pos) = list.iter().position(|m| m == model) {
        list.remove(pos);
    } else if list.len() < cap {
        list.push(model.to_string());
    }
}

/// Models the batch menu offers: the fetched list, with the free-typed
/// current model first when it isn't already in it.
fn batch_candidates(current: &str, fetched: &[String]) -> Vec<String> {
    let current = current.trim();
    let mut list = fetched.to_vec();
    if !current.is_empty() && !list.iter().any(|m| m == current) {
        list.insert(0, current.to_string());
    }
    list
}

fn push_capped(buffer: &mut String, addition: &str, cap: usize) {
    if buffer.len() >= cap {
        return;
    }
    for ch in addition.chars() {
        if buffer.len() + ch.len_utf8() > cap {
            break;
        }
        buffer.push(ch);
    }
}

/// One-line toast text, capped at ~160 chars.
fn brief(text: &str) -> String {
    if text.chars().count() > 160 {
        let mut brief: String = text.chars().take(160).collect();
        brief.push('…');
        brief
    } else {
        text.to_string()
    }
}

/// Run-failure toast — the latest failure replaces the previous one. Done and
/// cancelled runs stay silent: the response pane already shows the outcome.
fn notify_run_failure(window: &mut Window, error: &RunError, cx: &mut Context<Workspace>) {
    window.push_notification(
        Notification::error(brief(&error.summary())).id::<RunFailureNotice>(),
        cx,
    );
}

/// Timeline row summary, ~160 chars. Typed events (Responses) lead with the
/// event name; untyped payloads (Chat Completions) show the data line.
fn timeline_text(event_name: Option<&str>, delta: Option<&str>, data: &str, done: bool) -> String {
    if done {
        return "[DONE]".into();
    }
    let mut text = match (event_name, delta) {
        (Some(name), Some(delta)) => format!("{name} · {delta}"),
        (Some(name), None) => name.to_string(),
        (None, _) => data.to_string(),
    };
    // One visual line per row: an explicit `\n` stays a hard break even with
    // `nowrap` (which only stops width wrapping), grows the text past the
    // uniform_list stride, and bleeds onto the neighboring row.
    text = text.replace(['\n', '\r'], " ");
    if text.chars().count() > 160 {
        text = text.chars().take(160).collect();
        text.push('…');
    }
    text
}

pub struct Workspace {
    pub(crate) request_tab: RequestTab,
    pub(crate) response_tab: usize,
    /// Sidebar section shown behind the icon tab strip (0 requests, 1 history,
    /// 2 prompts).
    pub(crate) sidebar_tab: usize,
    /// Stream view renders markdown (TextView) vs plain text.
    pub(crate) stream_markdown: bool,
    pub(crate) dark: bool,
    pub(crate) settings: Settings,
    pub(crate) library: Library,
    /// `(folder_id, doc_id)` of the doc loaded into the request pane.
    pub(crate) selected: Option<(String, String)>,
    pub(crate) expanded: HashSet<String>,
    pub(crate) renaming: Option<RenameState>,
    pub(crate) host_input: Entity<InputState>,
    pub(crate) model_input: Entity<InputState>,
    pub(crate) auth_input: Entity<InputState>,
    /// Whether the API key input currently shows plaintext (never persisted).
    pub(crate) auth_visible: bool,
    // Params form inputs (always alive; values set on selection change).
    pub(crate) temperature_input: Entity<InputState>,
    pub(crate) top_p_input: Entity<InputState>,
    pub(crate) max_tokens_input: Entity<InputState>,
    pub(crate) stop_input: Entity<InputState>,
    // Per-row editor entities, index-aligned with the selected doc; rebuilt on
    // selection change, structural edits, and tab entry (see request_pane.rs).
    pub(crate) message_rows: Vec<Entity<TextareaState>>,
    pub(crate) header_rows: Vec<(Entity<InputState>, Entity<InputState>)>,
    pub(crate) tool_rows: Vec<ToolRow>,
    // Schema-tab editors (always alive; values set on selection/tab entry).
    pub(crate) schema_name_input: Entity<InputState>,
    pub(crate) schema_editor: Entity<TextareaState>,
    pub(crate) raw_json_editor: Entity<EditorState>,
    pub(crate) raw_json_error: Option<String>,
    /// True for ~1.2s after Copy-as-cURL (icon flash feedback).
    pub(crate) copied_curl: bool,
    // Connection settings inputs (status-bar gear popover; always alive).
    pub(crate) proxy_input: Entity<InputState>,
    pub(crate) timeout_input: Entity<InputState>,
    pub(crate) ca_input: Entity<InputState>,
    // Pricing popover inputs (request footer). Bound to the selected doc's
    // model whenever the popover opens; they only render inside it.
    pub(crate) price_in_input: Entity<InputState>,
    pub(crate) price_out_input: Entity<InputState>,
    /// Model the pricing inputs edit — the one they were bound to on open.
    pub(crate) price_model: String,
    /// Per-model prices (pricing.json) behind the cost estimates.
    pub(crate) pricing: PricingStore,
    /// Models from the last /v1/models fetch (connection-row model dropdown).
    pub(crate) model_options: Vec<String>,
    /// Current/last run (Send starts one; Stop cancels).
    pub(crate) run: Option<RunState>,
    /// Batch grid runs: the same request fired at several models at once
    /// (one RunState each; the Grid tab renders them side by side).
    pub(crate) batch_runs: Vec<RunState>,
    /// Grid-cell scroll handles, index-aligned with `batch_runs`.
    grid_scrolls: Vec<ScrollHandle>,
    /// Models selected for the next batch (session-only).
    pub(crate) batch_models: Vec<String>,
    /// Run history (history.jsonl, newest first).
    pub(crate) history: HistoryStore,
    /// History entry shown read-only in the response pane (cleared by any
    /// new run or doc selection).
    pub(crate) selected_history: Option<String>,
    /// Pinned A side of the compare view — a snapshot (never a live
    /// reference), so later runs/re-runs cannot mutate what was pinned.
    /// Session-only, not persisted.
    pub(crate) pinned_run: Option<HistoryEntry>,
    /// Reusable prompts (sidebar Prompts section, prompts.json).
    pub(crate) prompts: PromptStore,
    /// Prompt whose inline text editor is open in the sidebar.
    pub(crate) expanded_prompt: Option<String>,
    /// Editor for the expanded prompt (id-aligned so stale rows never write).
    pub(crate) prompt_editor: Option<(String, Entity<TextareaState>)>,
    stream_scroll: ScrollHandle,
    raw_scroll: ScrollHandle,
    timeline_scroll: UniformListScrollHandle,
    compare_a_scroll: ScrollHandle,
    compare_b_scroll: ScrollHandle,
    /// sidebar | center split (horizontal).
    main_split: Entity<ResizableState>,
    /// request | response split (vertical).
    center_split: Entity<ResizableState>,
}

impl Workspace {
    pub fn new(settings: Settings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let main_split = cx.new(|_| ResizableState::default());
        let center_split = cx.new(|_| ResizableState::default());

        // Persist split positions as they are dragged (write-through; tiny file).
        cx.subscribe(&main_split, |this, _, event: &ResizablePanelEvent, cx| {
            if matches!(event, ResizablePanelEvent::Resized)
                && let Some(w) = this.main_split.read(cx).sizes().first()
            {
                this.settings.sidebar_width = w.as_f32();
                this.settings.save();
            }
        })
        .detach();

        cx.subscribe(&center_split, |this, _, event: &ResizablePanelEvent, cx| {
            if matches!(event, ResizablePanelEvent::Resized)
                && let Some(h) = this.center_split.read(cx).sizes().first()
            {
                this.settings.request_height = h.as_f32();
                this.settings.save();
            }
        })
        .detach();

        let host_input = cx.new(|cx| InputState::new(window, cx).placeholder("https://host"));
        let model_input = cx.new(|cx| InputState::new(window, cx).placeholder("model"));
        let auth_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("API key")
                .masked(true)
        });

        // Write-through: connection-row edits (host, model, auth) land in the
        // selected doc + library.json.
        for input in [&host_input, &model_input, &auth_input] {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && this.apply_conn_edits(cx) {
                    this.library.save();
                    cx.notify(); // the request footer prices the model as it changes
                }
            })
            .detach();
        }

        // Params form inputs (validate → inline error styling; unparseable text
        // never lands in the doc). Write-through like the connection row.
        let temperature_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("default")
                .validate(request_pane::valid_f64)
        });
        let top_p_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("default")
                .validate(request_pane::valid_f64)
        });
        let max_tokens_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("default")
                .validate(request_pane::valid_u64)
        });
        let stop_input = cx.new(|cx| InputState::new(window, cx).placeholder("a, b"));
        for input in [
            &temperature_input,
            &top_p_input,
            &max_tokens_input,
            &stop_input,
        ] {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && this.apply_params_edits(cx) {
                    this.library.save();
                }
            })
            .detach();
        }

        // Raw JSON editor (JSON highlighting; live parse → form fields).
        let raw_json_editor = cx.new(|cx| EditorState::new(window, cx).language("json"));
        cx.subscribe(&raw_json_editor, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.handle_raw_change(cx);
            }
        })
        .detach();

        // Schema-tab editors (structured outputs); writes land only while the
        // doc has the feature enabled (the tab's switch).
        let schema_name_input = cx.new(|cx| InputState::new(window, cx).placeholder("schema name"));
        let schema_editor = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 12)
                .placeholder(r#"{ "type": "object", ... }"#)
        });
        cx.subscribe(&schema_name_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && this.apply_schema_edits(cx) {
                this.library.save();
            }
        })
        .detach();
        cx.subscribe(&schema_editor, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && this.apply_schema_edits(cx) {
                this.library.save();
            }
        })
        .detach();

        // Connection settings (status-bar gear popover) — global, not per doc.
        // `settings` moves into the struct below, so the defaults are read here.
        let (default_proxy, default_timeout, default_ca) = (
            settings.proxy.clone(),
            settings.timeout_secs,
            settings.ca_path.clone(),
        );
        let proxy_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("http://127.0.0.1:7890")
                .default_value(default_proxy)
        });
        let timeout_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("60")
                .default_value(default_timeout.to_string())
                .validate(request_pane::valid_u64)
        });
        let ca_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("/path/to/ca-bundle.pem")
                .default_value(default_ca)
        });
        for input in [&proxy_input, &timeout_input, &ca_input] {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && this.apply_conn_settings(cx) {
                    this.settings.save();
                    cx.notify(); // the status bar reflects proxy state live
                }
            })
            .detach();
        }

        // Pricing inputs (request-footer popover). The kit's `validate` is an
        // input filter — it rejects the keystroke, so a negative or non-numeric
        // price can't be typed at all.
        let price_in_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("—")
                .validate(request_pane::valid_price)
        });
        let price_out_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("—")
                .validate(request_pane::valid_price)
        });
        for input in [&price_in_input, &price_out_input] {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.apply_price_edits(cx);
                    cx.notify(); // the footer's cost follows the price
                }
            })
            .detach();
        }

        let library = Library::load();
        let expanded = library.folders.iter().map(|f| f.id.clone()).collect();
        // Open the first saved doc, if any.
        let selected = library
            .folders
            .iter()
            .find_map(|f| f.requests.first().map(|d| (f.id.clone(), d.id.clone())));

        let mut this = Self {
            request_tab: RequestTab::Messages,
            response_tab: 0,
            sidebar_tab: 0,
            stream_markdown: true,
            dark: cx.theme().mode.is_dark(),
            settings,
            library,
            selected,
            expanded,
            renaming: None,
            host_input,
            model_input,
            auth_input,
            auth_visible: false,
            temperature_input,
            top_p_input,
            max_tokens_input,
            stop_input,
            message_rows: Vec::new(),
            header_rows: Vec::new(),
            tool_rows: Vec::new(),
            schema_name_input,
            schema_editor,
            raw_json_editor,
            raw_json_error: None,
            copied_curl: false,
            proxy_input,
            timeout_input,
            ca_input,
            price_in_input,
            price_out_input,
            price_model: String::new(),
            pricing: PricingStore::load(),
            model_options: Vec::new(),
            run: None,
            batch_runs: Vec::new(),
            grid_scrolls: Vec::new(),
            batch_models: Vec::new(),
            history: HistoryStore::load(),
            selected_history: None,
            pinned_run: None,
            prompts: PromptStore::load(),
            expanded_prompt: None,
            prompt_editor: None,
            stream_scroll: ScrollHandle::new(),
            raw_scroll: ScrollHandle::new(),
            timeline_scroll: UniformListScrollHandle::new(),
            compare_a_scroll: ScrollHandle::new(),
            compare_b_scroll: ScrollHandle::new(),
            main_split,
            center_split,
        };
        this.sync_all_editors(window, cx);
        this
    }

    // ---- library state ---------------------------------------------------

    pub(crate) fn selected_doc(&self) -> Option<&RequestDoc> {
        let (fid, did) = self.selected.as_ref()?;
        self.library.doc(fid, did)
    }

    pub(crate) fn apply_conn_edits(&mut self, cx: &Context<Self>) -> bool {
        let Some((fid, did)) = self.selected.clone() else {
            return false;
        };
        let host = self.host_input.read(cx).value().to_string();
        let model = self.model_input.read(cx).value().to_string();
        let auth = self.auth_input.read(cx).value().to_string();
        let Some(doc) = self.library.doc_mut(&fid, &did) else {
            return false;
        };
        doc.host = host;
        doc.model = model;
        doc.auth = auth;
        true
    }

    /// Apply a picked vendor preset to the host input and persist it.
    pub(crate) fn set_host(&mut self, host: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.host_input
            .update(cx, |s, cx| s.set_value(host.to_string(), window, cx));
        if self.apply_conn_edits(cx) {
            self.library.save();
        }
        cx.notify();
    }

    /// Switch the selected doc's wire protocol (URL, body shape, decoder).
    pub(crate) fn set_protocol(
        &mut self,
        kind: ProtocolKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        if let Some((fid, did)) = self.selected.clone()
            && let Some(doc) = self.library.doc_mut(&fid, &did)
            && doc.protocol != kind
        {
            doc.protocol = kind;
            self.library.save();
            changed = true;
        }
        if changed {
            if kind == ProtocolKind::Anthropic && self.request_tab == RequestTab::Schema {
                // No structured-output equivalent on this wire.
                self.request_tab = RequestTab::Tools;
            }
            if self.request_tab == RequestTab::RawJson {
                // The raw JSON preview is protocol-shaped; rebuild it.
                self.regenerate_raw_json(window, cx);
            }
            cx.notify();
        }
    }

    /// Write a picked/fetched model into the input and the doc.
    pub(crate) fn set_model(&mut self, model: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.model_input
            .update(cx, |s, cx| s.set_value(model.to_string(), window, cx));
        if self.apply_conn_edits(cx) {
            self.library.save();
        }
        cx.notify();
    }

    /// Switch which header carries the API key (Headers tab auth row).
    pub(crate) fn set_auth_kind(
        &mut self,
        kind: AuthHeaderKind,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((fid, did)) = self.selected.clone()
            && let Some(doc) = self.library.doc_mut(&fid, &did)
            && doc.auth_header != kind
        {
            doc.auth_header = kind;
            self.library.save();
            cx.notify();
        }
    }

    /// Fetch the model list (GET {host}/v1/models) on a background thread;
    /// the dropdown offers the result, the toast reports the outcome.
    pub(crate) fn fetch_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.selected_doc().cloned() else {
            return;
        };
        let url = models_url(&doc.host);
        let headers = doc_headers(&doc);
        let conn = self.conn_config();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { runner::fetch_models(&url, &headers, &conn) })
                .await;
            let note = match &result {
                Ok(models) if models.len() == 1 => Notification::success("fetched 1 model"),
                Ok(models) if !models.is_empty() => {
                    Notification::success(format!("fetched {} models", models.len()))
                }
                Ok(_) => Notification::error("no models found in response"),
                Err(error) => Notification::error(brief(error)),
            }
            .id::<ModelFetchNotice>();
            this.update(cx, |this, cx| {
                match result {
                    Ok(models) => this.model_options = models,
                    Err(_) => this.model_options.clear(),
                }
                cx.notify();
            })
            .ok();
            cx.update(|window, cx| window.push_notification(note, cx))
                .ok();
        })
        .detach();
    }

    pub(crate) fn toggle_auth_visible(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.auth_visible = !self.auth_visible;
        self.auth_input
            .update(cx, |s, cx| s.set_masked(!self.auth_visible, window, cx));
        cx.notify();
    }

    fn select_doc(
        &mut self,
        folder_id: &str,
        doc_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.library.doc(folder_id, doc_id).is_some() {
            self.selected = Some((folder_id.into(), doc_id.into()));
            self.selected_history = None; // the response pane follows live state again
            self.sync_all_editors(window, cx);
            cx.notify();
        }
    }

    fn toggle_folder(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(id) {
            self.expanded.insert(id.to_string());
        }
        cx.notify();
    }

    fn add_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = Folder::new("New folder");
        self.expanded.insert(folder.id.clone());
        let fid = folder.id.clone();
        self.library.folders.push(folder);
        self.library.save();
        self.start_rename(&fid, None, window, cx);
    }

    /// New request: into the last folder, creating a first folder if the library is empty.
    fn new_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder_id = match self.library.folders.last() {
            Some(folder) => folder.id.clone(),
            None => {
                let folder = Folder::new("Requests");
                let id = folder.id.clone();
                self.expanded.insert(id.clone());
                self.library.folders.push(folder);
                id
            }
        };
        self.add_request(&folder_id, window, cx);
    }

    fn add_request(&mut self, folder_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let doc = RequestDoc::new("New request");
        let doc_id = doc.id.clone();
        if let Some(folder) = self.library.folder_mut(folder_id) {
            folder.requests.push(doc);
            self.expanded.insert(folder_id.to_string());
            self.selected = Some((folder_id.to_string(), doc_id.clone()));
            self.sync_all_editors(window, cx);
            self.library.save();
            self.start_rename(folder_id, Some(&doc_id), window, cx);
        }
        cx.notify();
    }

    fn delete_folder(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.library.delete_folder(id) {
            if self.selected.as_ref().is_some_and(|(f, _)| f == id) {
                self.selected = None;
                self.sync_all_editors(window, cx);
            }
            if self.renaming.as_ref().is_some_and(|r| r.folder_id == id) {
                self.renaming = None;
            }
            self.library.save();
            cx.notify();
        }
    }

    fn delete_doc(
        &mut self,
        folder_id: &str,
        doc_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.library.delete_doc(folder_id, doc_id) {
            if self
                .selected
                .as_ref()
                .is_some_and(|(f, d)| f == folder_id && d == doc_id)
            {
                self.selected = None;
                self.sync_all_editors(window, cx);
            }
            if self
                .renaming
                .as_ref()
                .is_some_and(|r| r.folder_id == folder_id && r.doc_id.as_deref() == Some(doc_id))
            {
                self.renaming = None;
            }
            self.library.save();
            cx.notify();
        }
    }

    fn start_rename(
        &mut self,
        folder_id: &str,
        doc_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = doc_id
            .and_then(|did| self.library.doc(folder_id, did).map(|d| d.name.clone()))
            .or_else(|| self.library.folder(folder_id).map(|f| f.name.clone()))
            .unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current));
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_rename(cx),
            _ => {}
        })
        .detach();
        input.update(cx, |s, cx| s.focus(window, cx));
        self.renaming = Some(RenameState {
            folder_id: folder_id.to_string(),
            doc_id: doc_id.map(str::to_string),
            input,
        });
        cx.notify();
    }

    /// Enter or click-away commits; empty name cancels.
    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        let Some(rename) = self.renaming.take() else {
            return;
        };
        let name = rename.input.read(cx).value().to_string();
        let name = name.trim();
        if !name.is_empty() {
            match rename.doc_id.as_deref() {
                None => {
                    if let Some(folder) = self.library.folder_mut(&rename.folder_id) {
                        folder.name = name.to_string();
                    }
                }
                Some(did) => {
                    if let Some(doc) = self.library.doc_mut(&rename.folder_id, did) {
                        doc.name = name.to_string();
                    }
                }
            }
            self.library.save();
        }
        cx.notify();
    }

    // ---- prompt library ---------------------------------------------------

    /// New prompt: an empty entry with its inline editor open and focused —
    /// the name derives from the first line as you type.
    fn new_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.prompts.insert_from_text("");
        self.prompts.save();
        self.expand_prompt(&id, window, cx);
        if let Some((_, editor)) = self.prompt_editor.as_ref() {
            editor.clone().update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    /// Toggle a prompt's inline editor (the sidebar's editing surface — the
    /// column is resizable for longer prompts).
    fn expand_prompt(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.expanded_prompt.as_deref() == Some(id) {
            self.expanded_prompt = None;
            self.prompt_editor = None;
        } else {
            let text = self
                .prompts
                .get(id)
                .map(|p| p.text.clone())
                .unwrap_or_default();
            let editor = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(2, 10)
                    .default_value(text)
            });
            cx.subscribe(&editor, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.apply_prompt_edits(cx);
                }
            })
            .detach();
            self.expanded_prompt = Some(id.to_string());
            self.prompt_editor = Some((id.to_string(), editor));
        }
        cx.notify();
    }

    /// Inline-editor write-through (text capped by the store).
    fn apply_prompt_edits(&mut self, cx: &Context<Self>) {
        let Some((id, editor)) = self.prompt_editor.as_ref() else {
            return;
        };
        let text = editor.read(cx).value().to_string();
        self.prompts.set_text(id, &text);
        self.prompts.save();
    }

    /// Insert a prompt as a new user message of the selected doc and land in
    /// its editor (the visible result is the feedback — no toast on success).
    fn insert_prompt(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.prompts.get(id).map(|p| p.text.clone()) else {
            return;
        };
        let Some((fid, did)) = self.selected.clone() else {
            window.push_notification(
                Notification::error("select a request first").id::<PromptInsertNotice>(),
                cx,
            );
            return;
        };
        if let Some(doc) = self.library.doc_mut(&fid, &did) {
            doc.messages.push(DraftMessage {
                role: Role::User,
                content: text,
            });
            self.library.save();
        }
        // set_request_tab early-returns when already there; rows must sync
        // either way before the new one can be focused.
        if self.request_tab == RequestTab::Messages {
            self.sync_message_rows(window, cx);
        } else {
            self.set_request_tab(RequestTab::Messages, window, cx);
        }
        if let Some(last) = self.message_rows.last() {
            last.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    /// Capture a message's content as a prompt (the Messages tab's bookmark
    /// button). Empty messages never ride — the button renders disabled.
    pub(crate) fn save_message_as_prompt(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(content) = self
            .selected_doc()
            .and_then(|doc| doc.messages.get(index))
            .map(|message| message.content.clone())
        else {
            return;
        };
        if content.trim().is_empty() {
            return;
        }
        self.prompts.insert_from_text(&content);
        self.prompts.save();
        window.push_notification(
            Notification::success("saved to prompts").id::<PromptSaveNotice>(),
            cx,
        );
        cx.notify();
    }

    fn delete_prompt(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.prompts.delete(id) {
            if self.expanded_prompt.as_deref() == Some(id) {
                self.expanded_prompt = None;
                self.prompt_editor = None;
            }
            self.prompts.save();
            cx.notify();
        }
    }

    // ---- run state machine ------------------------------------------------

    pub(crate) fn is_streaming(&self) -> bool {
        matches!(
            self.run.as_ref().map(|run| run.status),
            Some(RunStatus::Streaming)
        ) || self
            .batch_runs
            .iter()
            .any(|run| run.status == RunStatus::Streaming)
    }

    pub(crate) fn send_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_streaming() {
            return;
        }
        let Some(doc) = self.selected_doc().cloned() else {
            return;
        };
        self.start_run(doc, window, cx);
    }

    /// Re-run a history entry: the stored snapshot as sent, with the API key
    /// resolved live from the library (history never stores it).
    pub(crate) fn rerun_history(
        &mut self,
        entry_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_streaming() {
            return;
        }
        let Some(entry) = self.history.get(entry_id).cloned() else {
            return;
        };
        let live_auth = self.library.find_doc(&entry.doc_id);
        let auth = live_auth.map(|doc| doc.auth.clone()).unwrap_or_default();
        let auth_header = live_auth.map(|doc| doc.auth_header).unwrap_or_default();
        let doc = RequestDoc {
            id: entry.doc_id,
            name: entry.doc_name,
            protocol: entry.protocol,
            host: entry.host,
            model: entry.model,
            auth,
            auth_header,
            params: entry.params,
            messages: entry.messages,
            headers: entry.headers,
            tools: entry.tools,
            response_format: entry.response_format,
        };
        self.start_run(doc, window, cx);
    }

    /// Spawn one runner + its consumer task for `doc`. `batch_ix` routes the
    /// events to the grid cell instead of the single-run views. Shared by
    /// Send / ⌘R / re-run and the batch grid.
    fn spawn_run_state(
        &self,
        doc: RequestDoc,
        batch_ix: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> RunState {
        let request = build_request(&doc);
        let protocol: Box<dyn Protocol> = match doc.protocol {
            ProtocolKind::ChatCompletions => Box::new(ChatCompletions),
            ProtocolKind::Responses => Box::new(Responses),
            ProtocolKind::Anthropic => Box::new(Anthropic::default()),
        };
        let (tx, rx) = async_channel::unbounded();
        let cancel = Arc::new(AtomicBool::new(false));
        spawn_run(
            request,
            protocol,
            doc.params.stream,
            self.conn_config(),
            cancel.clone(),
            tx,
        );
        let task = cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                let alive = cx
                    .update(|window, cx| {
                        this.update(cx, |this, cx| match batch_ix {
                            Some(ix) => this.apply_batch_event(ix, event, window, cx),
                            None => this.apply_runner_event(event, window, cx),
                        })
                        .is_ok()
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        });
        RunState {
            status: RunStatus::Streaming,
            response_status: None,
            response_headers: Vec::new(),
            text: String::new(),
            text_truncated: false,
            raw: String::new(),
            timeline: Vec::new(),
            tool_calls: ToolCalls::default(),
            metrics: MetricsAccumulator::default(),
            error: None,
            started: Instant::now(),
            started_wall_ms: sseva::core::history::now_ms(),
            doc,
            recorded: false,
            cancel,
            task: Some(task),
        }
    }

    /// One send path for Send / ⌘R / history re-run. `doc` is the exact
    /// snapshot to run (kept on the RunState for the history entry).
    fn start_run(&mut self, doc: RequestDoc, window: &mut Window, cx: &mut Context<Self>) {
        let run = self.spawn_run_state(doc, None, window, cx);
        self.selected_history = None; // the response pane follows the live run
        self.run = Some(run);
        cx.notify();
    }

    /// Fire the current request at every selected model at once. The runs
    /// land in the Grid tab (one cell each) and in history individually —
    /// each entry re-runs on its own model.
    pub(crate) fn start_batch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_streaming() || self.batch_models.is_empty() {
            return;
        }
        let Some(base) = self.selected_doc().cloned() else {
            return;
        };
        self.batch_runs.clear();
        self.grid_scrolls.clear();
        for (ix, model) in self.batch_models.iter().enumerate() {
            let mut doc = base.clone();
            doc.model = model.clone();
            let run = self.spawn_run_state(doc, Some(ix), window, cx);
            self.batch_runs.push(run);
            self.grid_scrolls.push(ScrollHandle::new());
        }
        self.selected_history = None;
        self.response_tab = 5; // Grid
        cx.notify();
    }

    /// Toggle a model in the next batch's selection (capped at BATCH_CAP).
    pub(crate) fn toggle_batch_model(&mut self, model: &str, cx: &mut Context<Self>) {
        toggle_batch(&mut self.batch_models, model, BATCH_CAP);
        cx.notify();
    }

    /// Stop cancels every open stream: the single run and all batch cells.
    pub(crate) fn stop_run(&mut self, cx: &mut Context<Self>) {
        if let Some(run) = self.run.as_mut() {
            run.cancel.store(true, Ordering::Relaxed);
            run.task = None; // drops the consumer → closes the channel
            if run.status == RunStatus::Streaming {
                run.status = RunStatus::Cancelled;
                run.metrics.finish(run.started.elapsed().as_millis() as u64);
            }
            Self::try_record(run, &mut self.history);
        }
        for run in &mut self.batch_runs {
            if run.status == RunStatus::Streaming {
                run.cancel.store(true, Ordering::Relaxed);
                run.task = None;
                run.status = RunStatus::Cancelled;
                run.metrics.finish(run.started.elapsed().as_millis() as u64);
                Self::try_record(run, &mut self.history);
            }
        }
        cx.notify();
    }

    /// History outcome of a run status. Both callers snapshot terminal runs
    /// only — the Streaming arm is defensive.
    fn run_outcome(status: RunStatus) -> HistoryStatus {
        match status {
            RunStatus::Done | RunStatus::Streaming => HistoryStatus::Ok,
            RunStatus::Failed => HistoryStatus::Failed,
            RunStatus::Cancelled => HistoryStatus::Cancelled,
        }
    }

    /// Snapshot the run as a history-shaped entry — shared by history
    /// recording and the compare pin (the pin is its own copy, never a live
    /// reference, so later runs cannot mutate what was pinned).
    fn run_entry(run: &RunState) -> HistoryEntry {
        HistoryEntry {
            id: new_id(),
            ts_ms: run.started_wall_ms,
            doc_id: run.doc.id.clone(),
            doc_name: run.doc.name.clone(),
            protocol: run.doc.protocol,
            host: run.doc.host.clone(),
            model: run.doc.model.clone(),
            params: run.doc.params.clone(),
            messages: run.doc.messages.clone(),
            headers: run.doc.headers.clone(),
            tools: run.doc.tools.clone(),
            response_format: run.doc.response_format.clone(),
            status: Self::run_outcome(run.status),
            response_status: run.response_status,
            error: run.error.as_ref().map(RunError::summary),
            text: run.text.clone(),
            text_truncated: run.text_truncated,
            raw: run.raw.clone(),
            timeline: run.timeline.clone(),
            tool_calls: run.tool_calls.records().to_vec(),
            metrics: run.metrics.clone(),
        }
    }

    /// Record a terminal run into history.jsonl exactly once (payload caps
    /// applied by the store). Shared by the single-run and batch paths.
    fn try_record(run: &mut RunState, history: &mut HistoryStore) {
        if run.recorded
            || !matches!(
                run.status,
                RunStatus::Done | RunStatus::Failed | RunStatus::Cancelled
            )
        {
            return;
        }
        run.recorded = true;
        history.push(Self::run_entry(run));
    }

    /// Pin what the response pane is showing (the selected history entry, or
    /// the finished current run) as side A of the compare view. The snapshot
    /// never updates afterwards — later runs cannot mutate it.
    fn pin_current(&mut self, cx: &mut Context<Self>) {
        let entry = self
            .selected_history
            .as_deref()
            .and_then(|id| self.history.get(id))
            .cloned();
        let pinned = match entry {
            Some(entry) => entry,
            // Terminal runs only: a partial stream would read as "done".
            None => match self
                .run
                .as_ref()
                .filter(|run| run.status != RunStatus::Streaming)
            {
                Some(run) => Self::run_entry(run),
                None => return,
            },
        };
        self.pinned_run = Some(pinned);
        cx.notify();
    }

    fn clear_pin(&mut self, cx: &mut Context<Self>) {
        self.pinned_run = None;
        cx.notify();
    }

    /// Feed one runner event into the single-run views (Stream/Timeline/
    /// Raw/Compare-B autoscroll + history recording).
    fn apply_runner_event(
        &mut self,
        event: RunnerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.run.as_mut() else {
            return;
        };
        let scrolled = Self::apply_event(run, event, window, cx);
        if scrolled {
            // Pin to bottom only when the view actually overflows;
            // scrolling non-overflowing content shifts it up and
            // clips the first line.
            if self.stream_scroll.max_offset().y > px(0.) {
                self.stream_scroll.scroll_to_bottom();
            }
            if self.raw_scroll.max_offset().y > px(0.) {
                self.raw_scroll.scroll_to_bottom();
            }
            if self.compare_b_scroll.max_offset().y > px(0.) {
                self.compare_b_scroll.scroll_to_bottom();
            }
            if self.timeline_scroll.is_scrollable() {
                self.timeline_scroll.scroll_to_bottom();
            }
        }
        Self::try_record(run, &mut self.history);
        cx.notify();
    }

    /// Batch twin of [`Self::apply_runner_event`]: grid cell `ix` gets the
    /// event, its own autoscroll, and its own history entry.
    fn apply_batch_event(
        &mut self,
        ix: usize,
        event: RunnerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.batch_runs.get_mut(ix) else {
            return;
        };
        let scrolled = Self::apply_event(run, event, window, cx);
        if scrolled
            && let Some(scroll) = self.grid_scrolls.get(ix)
            && scroll.max_offset().y > px(0.)
        {
            scroll.scroll_to_bottom();
        }
        Self::try_record(run, &mut self.history);
        cx.notify();
    }

    /// Apply one runner event to one run state — shared by the single-run
    /// and batch consumers. Returns `true` when an SSE event arrived while
    /// the run still streams (the caller autoscrolls its own views then).
    fn apply_event(
        run: &mut RunState,
        event: RunnerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match event {
            RunnerEvent::Started { status, headers } => {
                run.response_status = Some(status);
                run.response_headers = headers;
                run.raw.push_str(&format!("HTTP {status}\n"));
                for (key, value) in &run.response_headers {
                    run.raw.push_str(&format!("{key}: {value}\n"));
                }
                run.raw.push('\n');
            }
            RunnerEvent::Sse {
                elapsed_ms,
                event,
                items,
            } => {
                run.metrics.note_chunk(elapsed_ms);
                push_capped(&mut run.raw, &format!("{}\n", event.raw), RAW_CAP);
                let done = items.iter().any(|item| matches!(item, StreamItem::Done));
                let delta = items.iter().find_map(|item| match item {
                    StreamItem::Delta(text) => Some(text.as_str()),
                    _ => None,
                });
                // Tool events summarize as `→ name` / `name {fragment…}` when
                // the event carries no text delta.
                let tool_line = items.iter().find_map(|item| match item {
                    StreamItem::ToolStart { name, .. } => Some(format!("→ {name}")),
                    StreamItem::ToolArgs { index, fragment } => {
                        Some(format!("{} {fragment}", run.tool_calls.name_for(*index)))
                    }
                    _ => None,
                });
                let delta = delta.or(tool_line.as_deref());
                run.timeline.push(TimelineRow {
                    elapsed_ms,
                    done,
                    text: timeline_text(event.event.as_deref(), delta, &event.data, done),
                });
                if run.timeline.len() > TIMELINE_CAP {
                    run.timeline.remove(0);
                }
                for item in items {
                    match item {
                        StreamItem::Delta(text) => {
                            run.metrics.note_delta(&text, elapsed_ms);
                            if !run.text_truncated {
                                if run.text.len() + text.len() > TEXT_CAP {
                                    run.text_truncated = true;
                                    run.text.push_str("\n…(truncated)");
                                } else {
                                    run.text.push_str(&text);
                                }
                            }
                        }
                        StreamItem::Usage {
                            prompt_tokens,
                            completion_tokens,
                        } => run.metrics.note_usage(Usage {
                            prompt_tokens,
                            completion_tokens,
                        }),
                        StreamItem::ToolStart { index, id, name } => {
                            run.metrics.note_tool_call();
                            run.tool_calls.start(index, &id, &name);
                        }
                        StreamItem::ToolArgs { index, fragment } => {
                            run.tool_calls.push_args(index, &fragment);
                        }
                        StreamItem::Done => {}
                        StreamItem::Failed(message) => {
                            let error = RunError::Transport(message);
                            run.status = RunStatus::Failed;
                            run.error = Some(error.clone());
                            run.cancel.store(true, Ordering::Relaxed);
                            run.task = None;
                            run.metrics.finish(elapsed_ms);
                            notify_run_failure(window, &error, cx);
                        }
                        StreamItem::Ignored => {}
                    }
                }
                if run.status == RunStatus::Streaming {
                    return true;
                }
            }
            RunnerEvent::Done { elapsed_ms } => {
                run.metrics.finish(elapsed_ms);
                if run.status == RunStatus::Streaming {
                    run.status = RunStatus::Done;
                }
                run.task = None;
            }
            RunnerEvent::Failed(RunError::Http { status, body }) => {
                run.response_status = Some(status);
                run.raw.push_str(&format!("HTTP {status}\n\n"));
                push_capped(&mut run.raw, &body, RAW_CAP);
                let error = RunError::Http { status, body };
                run.status = RunStatus::Failed;
                run.error = Some(error.clone());
                run.metrics.finish(run.started.elapsed().as_millis() as u64);
                run.task = None;
                notify_run_failure(window, &error, cx);
            }
            RunnerEvent::Failed(error) => {
                run.status = RunStatus::Failed;
                run.error = Some(error.clone());
                run.metrics.finish(run.started.elapsed().as_millis() as u64);
                run.task = None;
                notify_run_failure(window, &error, cx);
            }
        }
        false
    }

    // ---- connection settings (status-bar gear) ----------------------------

    /// Write-through from the popover's inputs into settings.json.
    fn apply_conn_settings(&mut self, cx: &Context<Self>) -> bool {
        self.settings.proxy = self.proxy_input.read(cx).value().to_string();
        self.settings.timeout_secs = self
            .timeout_input
            .read(cx)
            .value()
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|secs| (1..=3600).contains(secs))
            .unwrap_or(60);
        self.settings.ca_path = self.ca_input.read(cx).value().to_string();
        true
    }

    fn conn_config(&self) -> ConnConfig {
        ConnConfig {
            proxy: self.settings.proxy.clone(),
            timeout_secs: self.settings.timeout_secs,
            ca_path: self.settings.ca_path.clone(),
        }
    }

    // ---- title bar -------------------------------------------------------

    fn render_title_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        TitleBar::new()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().size(px(10.)).rounded(px(2.)).bg(cx.theme().primary))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("sseva"),
                    ),
            )
            .child(
                h_flex().flex_1().justify_end().gap_2().child(
                    Button::new("theme-toggle")
                        .ghost()
                        .icon(if self.dark {
                            IconName::Sun
                        } else {
                            IconName::Moon
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_theme(window, cx);
                        })),
                ),
            )
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = if cx.theme().mode.is_dark() {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        super::theme::set(next, Some(window), cx);
        self.dark = next.is_dark();
        self.settings.theme = match next {
            ThemeMode::Light => ThemeChoice::Light,
            ThemeMode::Dark => ThemeChoice::Dark,
        };
        self.settings.save();
        cx.notify();
    }

    // ---- sidebar (custom: kit Sidebar enforces its own 255px width) ------

    fn sidebar_folder_row(&mut self, folder: &Folder, cx: &mut Context<Self>) -> impl IntoElement {
        let fid = folder.id.clone();
        let open = self.expanded.contains(&fid);
        let renaming = self
            .renaming
            .as_ref()
            .is_some_and(|r| r.folder_id == fid && r.doc_id.is_none());
        let rename_input = self.renaming.as_ref().map(|r| r.input.clone());
        let hover_bg = cx.theme().secondary;

        // Clickable label area (kept separate from the action buttons so their
        // clicks never leak into the toggle/rename handler).
        let mut label = h_flex()
            .id(SharedString::from(format!("folder-label-{}", fid)))
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .child(Icon::new(if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            }));
        if renaming {
            label = label.child(
                Input::new(&rename_input.unwrap())
                    .text_size(px(13.))
                    .flex_1()
                    .min_w_0(),
            );
        } else {
            let f = fid.clone();
            label = label
                .cursor_pointer()
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if let ClickEvent::Mouse(mouse) = event
                        && mouse.up.click_count >= 2
                    {
                        this.start_rename(&f, None, window, cx);
                    } else {
                        this.toggle_folder(&f, cx);
                    }
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(folder.name.clone()),
                );
        }

        h_flex()
            .id(SharedString::from(format!("folder-row-{}", fid)))
            .items_center()
            .gap_1()
            .mx_2()
            .mt_1()
            .px_2()
            .py_1()
            .rounded(px(6.))
            .text_size(px(13.))
            .text_color(cx.theme().foreground)
            .hover(|style| style.bg(hover_bg))
            .child(label)
            .when(!renaming, |row| {
                let f = fid.clone();
                row.child(
                    Button::new(SharedString::from(format!("folder-add-{}", fid)))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Plus)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.add_request(&f, window, cx);
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("folder-del-{}", fid)))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Trash)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let f = fid.clone();
                            this.delete_folder(&f, window, cx);
                        })),
                )
            })
    }

    fn sidebar_doc_row(
        &mut self,
        folder_id: &str,
        doc: &RequestDoc,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let fid = folder_id.to_string();
        let did = doc.id.clone();
        let active = self
            .selected
            .as_ref()
            .is_some_and(|(f, d)| f == &fid && d == &did);
        let renaming = self
            .renaming
            .as_ref()
            .is_some_and(|r| r.folder_id == fid && r.doc_id.as_deref() == Some(did.as_str()));
        let rename_input = self.renaming.as_ref().map(|r| r.input.clone());
        let hover_bg = cx.theme().secondary;

        let mut label = h_flex()
            .id(SharedString::from(format!("doc-label-{}", did)))
            .flex_1()
            .min_w_0()
            .items_center();
        if renaming {
            label = label.child(
                Input::new(&rename_input.unwrap())
                    .text_size(px(13.))
                    .flex_1()
                    .min_w_0(),
            );
        } else {
            let (f, d) = (fid.clone(), did.clone());
            label = label
                .cursor_pointer()
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if let ClickEvent::Mouse(mouse) = event
                        && mouse.up.click_count >= 2
                    {
                        this.start_rename(&f, Some(&d), window, cx);
                    } else {
                        this.select_doc(&f, &d, window, cx);
                    }
                }))
                .child(div().flex_1().min_w_0().truncate().child(doc.name.clone()));
        }

        h_flex()
            .id(SharedString::from(format!("doc-row-{}", did)))
            .items_center()
            .gap_1()
            .mx_2()
            .px_2()
            .py_1()
            .pl_6()
            .rounded(px(6.))
            .text_size(px(13.))
            .text_color(if active {
                cx.theme().foreground
            } else {
                cx.theme().muted_foreground
            })
            .when(active, |row| row.bg(cx.theme().selection))
            .when(!active, |row| row.hover(|style| style.bg(hover_bg)))
            .child(label)
            .when(!renaming, |row| {
                let (f, d) = (fid.clone(), did.clone());
                row.child(
                    Button::new(SharedString::from(format!("doc-del-{}", did)))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Trash)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.delete_doc(&f, &d, window, cx);
                        })),
                )
            })
    }

    fn sidebar_history_row(
        &mut self,
        entry: &HistoryEntry,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = entry.id.clone();
        let active = self.selected_history.as_deref() == Some(id.as_str());
        let dot = match entry.status {
            HistoryStatus::Ok => cx.theme().success,
            HistoryStatus::Failed => cx.theme().danger,
            HistoryStatus::Cancelled => cx.theme().muted_foreground,
        };

        h_flex()
            .id(SharedString::from(format!("history-row-{}", id)))
            .items_center()
            .gap_2()
            .mx_2()
            .px_2()
            .py_1()
            .rounded(px(6.))
            .text_size(px(13.))
            .cursor_pointer()
            .text_color(if active {
                cx.theme().foreground
            } else {
                cx.theme().muted_foreground
            })
            .when(active, |row| row.bg(cx.theme().selection))
            .when(!active, |row| {
                row.hover(|style| style.bg(cx.theme().secondary))
            })
            .child(div().size(px(6.)).rounded_full().bg(dot).flex_shrink_0())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(entry.doc_name.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .flex_shrink_0()
                    .text_color(cx.theme().muted_foreground)
                    .child(sseva::core::history::format_ts(entry.ts_ms)),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected_history = Some(id.clone());
                cx.notify();
            }))
    }

    /// One prompt row: quote glyph + derived name; clicking the label inserts
    /// it as a user message, the pen toggles the inline editor, trash removes.
    /// (The label is a separate click target so the button clicks never leak
    /// into the insert handler — same as folder/doc rows.)
    fn sidebar_prompt_row(
        &mut self,
        prompt: &sseva::core::prompts::Prompt,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = prompt.id.clone();
        let expanded = self.expanded_prompt.as_deref() == Some(id.as_str());
        let name = sseva::core::prompts::name_from_text(&prompt.text);

        let insert_id = id.clone();
        let label = h_flex()
            .id(SharedString::from(format!("prompt-label-{}", id)))
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .child(
                Icon::new(IconName::Quote)
                    .text_size(px(12.))
                    .flex_shrink_0()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(div().flex_1().min_w_0().truncate().child(name))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.insert_prompt(&insert_id, window, cx);
            }));

        let row = h_flex()
            .id(SharedString::from(format!("prompt-row-{}", id)))
            .items_center()
            .gap_1()
            .mx_2()
            .px_2()
            .py_1()
            .rounded(px(6.))
            .text_size(px(13.))
            .text_color(cx.theme().muted_foreground)
            .hover(|style| style.bg(cx.theme().secondary))
            .child(label)
            .child({
                let id = id.clone();
                Button::new(SharedString::from(format!("prompt-edit-{}", id)))
                    .ghost()
                    .xsmall()
                    .icon(if expanded {
                        IconName::ChevronUp
                    } else {
                        IconName::PenLine
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.expand_prompt(&id, window, cx);
                    }))
            })
            .child({
                let id = id.clone();
                Button::new(SharedString::from(format!("prompt-del-{}", id)))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Trash)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.delete_prompt(&id, cx);
                    }))
            });

        // The expanded prompt's inline editor sits under its row.
        if expanded
            && let Some((editor_id, editor)) = self.prompt_editor.as_ref()
            && editor_id == &id
        {
            return v_flex()
                .child(row)
                .child(
                    h_flex()
                        .mx_2()
                        .mt_1()
                        .mb_2()
                        .px_2()
                        .pl_6()
                        .child(Textarea::new(editor).flex_1().min_w_0()),
                )
                .into_any_element();
        }
        row.into_any_element()
    }

    /// Prompts section: reusable snippets (click = insert into the selected
    /// request; the pen opens the inline editor).
    fn render_prompts_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut section = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .overflow_y_scrollbar()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .pt_4()
                    .pb_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("PROMPTS"),
                    )
                    .child(
                        Button::new("new-prompt")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.new_prompt(window, cx);
                            })),
                    ),
            );
        let prompts = self.prompts.prompts.clone();
        for prompt in &prompts {
            section = section.child(self.sidebar_prompt_row(prompt, cx));
        }
        section
    }

    /// One square icon tab of the sidebar strip; the tooltip carries the name.
    fn sidebar_tab_button(
        &self,
        id: &'static str,
        icon: IconName,
        tip: &'static str,
        tab: usize,
        cx: &Context<Self>,
    ) -> Button {
        let active = self.sidebar_tab == tab;
        Button::new(id)
            .w(px(44.))
            .h(px(44.))
            .icon(icon)
            .tooltip(tip)
            .tooltip_placement(Placement::Right)
            .when(active, |button| button.secondary())
            .when(!active, |button| button.ghost())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.sidebar_tab = tab;
                cx.notify();
            }))
    }

    /// Requests library section: folders + their docs.
    fn render_requests_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut section = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .overflow_y_scrollbar()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .pt_4()
                    .pb_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("REQUESTS"),
                    )
                    .child(
                        Button::new("new-folder")
                            .ghost()
                            .xsmall()
                            .icon(IconName::FolderPlus)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_folder(window, cx);
                            })),
                    ),
            );
        let folders = self.library.folders.clone();
        for folder in &folders {
            section = section.child(self.sidebar_folder_row(folder, cx));
            if self.expanded.contains(&folder.id) {
                for doc in &folder.requests {
                    section = section.child(self.sidebar_doc_row(&folder.id, doc, cx));
                }
            }
        }
        section
    }

    /// History section: past runs, newest first.
    fn render_history_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut section = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .overflow_y_scrollbar()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .pt_4()
                    .pb_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("HISTORY"),
                    ),
            );
        let entries = self.history.entries.clone();
        for entry in &entries {
            section = section.child(self.sidebar_history_row(entry, cx));
        }
        section
    }

    /// Sidebar: square icon tabs on the left edge (hover for the tooltip);
    /// the selected tab's section fills the rest.
    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let strip = v_flex()
            .w(px(60.))
            .flex_shrink_0()
            .h_full()
            .items_center()
            .pt_2()
            .gap_1()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().border)
            .child(self.sidebar_tab_button(
                "sidebar-requests",
                IconName::Library,
                "Requests",
                0,
                cx,
            ))
            .child(self.sidebar_tab_button("sidebar-history", IconName::Clock, "History", 1, cx))
            .child(self.sidebar_tab_button(
                "sidebar-prompts",
                IconName::BookOpenText,
                "Prompts",
                2,
                cx,
            ));
        let content = match self.sidebar_tab {
            0 => self.render_requests_section(cx).into_any_element(),
            1 => self.render_history_section(cx).into_any_element(),
            _ => self.render_prompts_section(cx).into_any_element(),
        };
        h_flex()
            .h_full()
            .min_h_0()
            .w_full()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .child(strip)
            .child(content)
    }

    // ---- response pane lives in response_pane.rs --------------------------

    // ---- status bar ------------------------------------------------------

    fn render_status_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        // Layout explains: dot color + inline values, no labels.
        let (dot, text) = if let Some(status) = self.run.as_ref().map(|run| run.status) {
            match status {
                RunStatus::Streaming => {
                    let run = self.run.as_ref().unwrap();
                    let now = run.started.elapsed().as_millis() as u64;
                    (
                        cx.theme().primary,
                        format!(
                            "streaming · {} · {:.1} tok/s",
                            response_pane::fmt_secs(now),
                            run.metrics.tokens_per_sec(now)
                        ),
                    )
                }
                RunStatus::Done => {
                    let run = self.run.as_ref().unwrap();
                    let now = run.started.elapsed().as_millis() as u64;
                    (
                        cx.theme().success,
                        format!(
                            "done · {} · {} · {:.1} tok/s",
                            run.metrics
                                .ttft_ms()
                                .map(response_pane::fmt_ms)
                                .unwrap_or_else(|| "—".into()),
                            response_pane::fmt_secs(run.metrics.total_ms(now)),
                            run.metrics.tokens_per_sec(now)
                        ),
                    )
                }
                RunStatus::Failed => (
                    cx.theme().danger,
                    format!(
                        "failed · {}",
                        self.run
                            .as_ref()
                            .unwrap()
                            .error
                            .as_ref()
                            .map(RunError::summary)
                            .unwrap_or_default()
                    ),
                ),
                RunStatus::Cancelled => (cx.theme().muted_foreground, "cancelled".to_string()),
            }
        } else if self
            .batch_runs
            .iter()
            .any(|run| run.status == RunStatus::Streaming)
        {
            // Batch progress: finished cells over the total.
            let done = self
                .batch_runs
                .iter()
                .filter(|run| run.status != RunStatus::Streaming)
                .count();
            (
                cx.theme().primary,
                format!("batch · {done}/{}", self.batch_runs.len()),
            )
        } else {
            (cx.theme().success, "ready".to_string())
        };
        let mut bar = h_flex()
            .items_center()
            .gap_2()
            .px_3()
            .h(px(26.))
            .flex_shrink_0()
            .border_t_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().status_bar)
            .child(div().size(px(6.)).rounded_full().bg(dot))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(text),
            );
        // Proxy indicator: present only while a proxy is configured (the
        // scheme is stripped — the host:port is what matters at a glance).
        let proxy = self.settings.proxy.trim().to_string();
        if !proxy.is_empty() {
            let host = proxy
                .split_once("://")
                .map_or(proxy.as_str(), |(_, rest)| rest);
            bar = bar
                .child(
                    Icon::new(IconName::ArrowLeftRight)
                        .text_size(px(12.))
                        .text_color(cx.theme().muted_foreground),
                )
                .child(
                    div()
                        .text_xs()
                        .min_w_0()
                        .truncate()
                        .text_color(cx.theme().muted_foreground)
                        .child(host.to_string()),
                );
        }
        if !self.is_streaming() && self.selected.is_some() {
            // Re-send shortcut hint, right-aligned; hidden while streaming
            // (⌘R is a no-op then) and with nothing selected.
            bar = bar.child(div().flex_1()).child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("⌘R"),
            );
        }
        bar.child(self.render_conn_settings_popover())
    }

    /// The status-bar gear: connection settings in an anchored popover —
    /// proxy / timeout / CA bundle, write-through to settings.json. The gear
    /// reads as selected while a proxy or CA bundle is active; the tooltip
    /// carries the full summary.
    fn render_conn_settings_popover(&self) -> impl IntoElement {
        let proxy = self.settings.proxy.trim().to_string();
        let ca_path = self.settings.ca_path.trim().to_string();
        let timeout = self.settings.timeout_secs;
        let active = !proxy.is_empty() || !ca_path.is_empty();
        let summary = format!(
            "{} · {timeout}s{}",
            if proxy.is_empty() {
                "direct"
            } else {
                proxy.as_str()
            },
            if ca_path.is_empty() {
                ""
            } else {
                " · CA bundle"
            },
        );

        let proxy_input = self.proxy_input.clone();
        let timeout_input = self.timeout_input.clone();
        let ca_input = self.ca_input.clone();
        Popover::new("conn-settings")
            .anchor(Anchor::TopRight)
            .trigger(
                Button::new("conn-gear")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Settings2)
                    .tooltip(summary)
                    .when(active, |button| button.secondary()),
            )
            .content(move |_, _, cx| {
                // The inputs write through via their subscriptions; this only
                // renders them and the current configuration error, if any.
                let conn = ConnConfig {
                    proxy: proxy_input.read(cx).value().to_string(),
                    timeout_secs: timeout_input
                        .read(cx)
                        .value()
                        .trim()
                        .parse::<u32>()
                        .unwrap_or(60),
                    ca_path: ca_input.read(cx).value().to_string(),
                };
                let error = runner::conn_error(&conn);
                let label = |text: &'static str| {
                    div()
                        .w(px(96.))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(text)
                };
                v_flex()
                    .w(px(340.))
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(label("proxy"))
                            .child(Input::new(&proxy_input).flex_1().min_w_0()),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(label("timeout (s)"))
                            .child(Input::new(&timeout_input).w(px(120.))),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(label("CA bundle"))
                            .child(Input::new(&ca_input).flex_1().min_w_0()),
                    )
                    .when_some(error, |pane, error| {
                        pane.child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Icon::new(IconName::TriangleAlert)
                                        .text_size(px(14.))
                                        .text_color(cx.theme().danger),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .min_w_0()
                                        .text_color(cx.theme().danger)
                                        .child(error),
                                ),
                        )
                    })
            })
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let main_split = self.main_split.clone();
        let center_split = self.center_split.clone();
        let sidebar_width = px(self.settings.sidebar_width);
        let request_height = px(self.settings.request_height);

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|this, _: &SendRequest, window, cx| {
                this.send_request(window, cx);
            }))
            .child(self.render_title_bar(cx))
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("main-split")
                        .with_state(&main_split)
                        .child(
                            resizable_panel()
                                .size(sidebar_width)
                                .size_range(px(180.)..px(480.))
                                .fixed()
                                .child(self.render_sidebar(cx)),
                        )
                        .child(
                            resizable_panel().child(
                                v_resizable("center-split")
                                    .with_state(&center_split)
                                    .child(
                                        resizable_panel()
                                            .size(request_height)
                                            .size_range(px(200.)..px(900.))
                                            .fixed()
                                            .child(self.render_request_pane(cx)),
                                    )
                                    .child(resizable_panel().child(self.render_response_pane(cx))),
                            ),
                        ),
                ),
            )
            .child(self.render_status_bar(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{batch_candidates, timeline_text, toggle_batch};

    /// Regression: delta summaries with embedded newlines must flatten to one
    /// line — an explicit `\n` breaks the line even under `nowrap`, grows the
    /// row past the uniform_list stride, and overlaps the next row.
    #[test]
    fn timeline_summaries_stay_one_line() {
        let text = timeline_text(
            Some("response.output_text.delta"),
            Some("para one\npara two\r\nthree"),
            "",
            false,
        );
        assert_eq!(
            text,
            "response.output_text.delta · para one para two  three"
        );
        assert!(!text.contains('\n') && !text.contains('\r'));

        let text = timeline_text(None, None, "a\nb", false);
        assert_eq!(text, "a b");
    }

    #[test]
    fn timeline_summary_truncates_and_done() {
        let long = "x".repeat(200);
        let text = timeline_text(None, None, &long, false);
        assert_eq!(text.chars().count(), 161);
        assert!(text.ends_with('…'));
        assert_eq!(timeline_text(None, None, "", true), "[DONE]");
    }

    #[test]
    fn batch_toggle_adds_removes_and_caps() {
        let mut list: Vec<String> = Vec::new();
        toggle_batch(&mut list, "a", 2);
        toggle_batch(&mut list, "b", 2);
        toggle_batch(&mut list, "c", 2); // over the cap — dropped
        assert_eq!(list, ["a", "b"]);
        toggle_batch(&mut list, "a", 2); // toggling off frees the slot
        assert_eq!(list, ["b"]);
        toggle_batch(&mut list, "c", 2);
        assert_eq!(list, ["b", "c"]);
    }

    #[test]
    fn batch_candidates_prefix_the_typed_model() {
        let fetched = vec!["glm-4.6".to_string(), "glm-4.5-air".to_string()];
        // Already fetched: no duplicate row.
        assert_eq!(batch_candidates("glm-4.6", &fetched).len(), 2);
        // Free-typed: rides first.
        let list = batch_candidates(" kimi-k2 ", &fetched);
        assert_eq!(list.first().map(String::as_str), Some("kimi-k2"));
        assert_eq!(list.len(), 3);
        // Blank input adds nothing.
        assert_eq!(batch_candidates("  ", &fetched).len(), 2);
    }
}
