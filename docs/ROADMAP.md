# sseva Roadmap

> **Status**: V1 shipped + post-V1 UX fixes; V1.1 in flight (Anthropic Messages landed, tool-call views next)
> **Next**: V1.1 (tool calls / structured outputs debug views)
>
> Working rules: check items off as they land (hard DoD); scope changes get recorded in the Change log with a date. See AGENTS.md for design constraints and architecture.

## V1 — current major

### M0a — Visual prototype (style checkpoint; user reviews in person)
- [x] Cargo project boots a window (gpui-kit =0.9.1)
- [x] Light/dark palettes from the AGENTS.md token table; toggle in title bar; follows system at startup
- [x] Static 3-pane skeleton: TitleBar · Sidebar (Endpoints + History fake rows) · request tabs / response tabs · bottom status bar
- [x] Fake stream text + inline metrics line (`214ms · 42 tok/s · 1.2k tok` style) in Stream view
- [x] User confirms style → unlock M0b (2026-11-16, incl. layout-bug fix)

### M0b — Skeleton
- [x] Draggable splits (sidebar width, request/response divider); positions persisted in settings.json (write-through on drag)
- [x] Theme: follow system at startup + manual toggle persisted (`system|light|dark` in settings.json)
- [x] `cargo test` green (settings serde round-trip, theme choice serde, defaults) + clippy `-D warnings` + fmt clean
- [ ] Empty states → moved to M1 (meaningless while content is fake; lands with real data)

### M1 — Request library + request builder
- [x] Empty states (no request selected / no run yet / empty library)
- [x] Request library: folders + saved request docs (name/host/model/auth/params/messages/headers), library.json store, sidebar CRUD (2026-11-16; deletes are confirm-less by design, connection row edits write through; fake prototype data removed)
- [x] Host combobox: built-in vendor presets (OpenAI / DeepSeek / GLM / Kimi / Ollama / localhost) + free input; `{{variable}}` rendering reserved (env = V2, keep strings raw)
- [x] Auth editor (API key per request doc, masked display + eye reveal toggle; visibility never persisted)
- [x] Messages editor (role chip click cycles system/user/assistant, auto-grow textareas, add/remove/move up/down)
- [x] Params form (temperature / top_p / max_tokens with inline validation, stream switch, comma-separated stop)
- [x] Custom headers editor (checkbox enable, key/value rows, add/remove)
- [x] Raw JSON mode ↔ form mode (JSON-highlighted editor, live parse → form fields, inline error on invalid)
- [x] Copy as cURL (`-N`, menu: real key / masked key, icon flash feedback)
- [x] `tests/request_test.rs` (url building, header merge, parse round-trip, cURL export + shell-words re-parse)

### M2 — Chat Completions streaming
- [x] ureq runner pipeline + Stop (triple-cancel mechanism) (2026-11-16; worker thread → async-channel → `cx.spawn` consumer; Send becomes Stop while streaming)
- [x] Stream view (assembled text, autoscroll) — markdown toggle lands with M3's rendering
- [x] Events view (timestamped rows, virtualized via `uniform_list`, autoscroll while streaming)
- [x] Metrics view (TTFT / total / chunks / tokens per s / usage or `est.` badge)
- [x] HTTP + provider JSON error rendering (danger banner with status · message; body in Raw)
- [x] `tests/{sse,metrics,runner}_test.rs` green (byte-split feeds, CRLF, `[DONE]`, in-process TcpListener mock incl. cancel ×2 + refused)

### M3 — Responses API + Markdown
- [x] `protocol/responses.rs` (typed event decode → StreamItem) (2026-11-16; `ProtocolKind` on RequestDoc picks builder + decoder — protocol dropdown in the connection row; `stop` has no Responses equivalent and is dropped, `max_tokens` → `max_output_tokens`)
- [x] Markdown rendering of the reply (`TextView` stream_fade) (2026-11-16; md/txt toggle on the Stream tab; timeline rows for typed events read `response.output_text.delta · …`)
- [x] Decode unit tests + user smoke test on a real endpoint (2026-11-16; `tests/responses_test.rs` decode/build/round-trip + runner e2e with typed events; mock_sse.py `--api responses`; real-endpoint smoke lands with user review)

### M4 — History + polish
- [x] history.jsonl persistence (≤200) + list + detail (read-only response views) (2026-11-16; entry = request snapshot minus auth + outcome + captured views; payload caps text 64 KiB / raw 128 KiB / timeline 1000 rows; sidebar History section newest-first; the response views render from a borrowed `RunView` fed by either the live run or an entry)
- [x] Re-run (resolve key from the owning library doc at send time) (2026-11-16; entry stores `doc_id`, `Library::find_doc` resolves the live key; re-run button disabled when the doc was deleted — history never stores the key)
- [x] `Plot` chunk timeline bar; usage `est.` badge; empty states; ⌘R re-run (2026-11-16; Metrics tab gains a `BarChart` of inter-chunk intervals (`MetricsAccumulator::chunk_marks`, first 1000 kept); est. badge + empty states landed with M2/M1; ⌘R/ctrl-R bound to the Send action with a status-bar hint)
- [x] README + AGENTS.md final pass (2026-11-16)

## V1.1
- [x] Anthropic Messages protocol (2026-11-16; `/v1/messages` third path in the connection row — system messages lift into the top-level `system`, `max_tokens` defaults to 4096, `stop` maps to `stop_sequences`, `anthropic-version` pinned (custom row overrides), decoder merges `message_start` input tokens with `message_delta` output tokens, `message_stop` is the terminal marker (no `[DONE]`), tool-use blocks decode as Ignored until the tool-views item; Anthropic host preset + `mock_sse.py --api anthropic`)
- [ ] Tool calls / structured outputs debug views (request tab: Tools / Schema)
- [ ] Prompt library (sidebar section)
- [ ] Connection settings (proxy / timeout / custom CA)

## V1.2
- A/B run compare (response tab: Compare)
- Batch multi-model grid
- Token counter + cost estimate (request footer)

## V2
- Environments + `{{variable}}` rendering (host/auth/params strings), env switcher UI
- Local proxy recording mode
- Mock server (fake SSE replay)
- Collection sharing / import-export

## Change log
- 2026-11-16: V1.1 item 1 — Anthropic Messages protocol. Core: `protocol/messages.rs` (`Anthropic` decoder — stateful: `input_tokens` from `message_start` completes the output-only usage in `message_delta`, so the normalized pair is exact; `text_delta` renders, `input_json_delta`/tool blocks stay Ignored (Timeline/Raw still show them) until the tool-views item; `message_stop` = Done, no `[DONE]` on this wire but honored for anthropic-compatible gateways; non-stream `type:"message"` bodies assemble `content[]` text blocks), `ProtocolKind::Anthropic` (serde `anthropic`; library.json backward compatible), request.rs gains `anthropic_{body,url,headers,request}` + `parse_anthropic_body` + `doc_headers` (protocol-aware header set — Send and the models fetch share it, so `/v1/models` on an Anthropic doc carries `anthropic-version` too; custom row overrides) and wires all four dispatchers. UI: third path in the connection-row dropdown (`/v1/messages`), Anthropic host preset, decoder picked at send time. `mock_sse.py --api anthropic`. Tests: `tests/anthropic_test.rs` (16) + `anthropic_stream_end_to_end` (wire asserts `POST /v1/messages` + version header + key).
- 2026-11-16: Post-V1 UX fix (user review): connection row rebalanced — the model field widens to 360px (model ids read in full) while the host URL bar stays flex-adaptive over the remaining space; Headers auth row rebuilt — the header-name dropdown uses `Button::dropdown_caret(true)` (label left, caret right — combobox look) and the key sits in a bordered composite showing the applied scheme as a muted `Bearer` prefix (Authorization only — added automatically, preventing the manual-retype that produced `Bearer Bearer …` 401s) with the eye toggle inside.
- 2026-11-16: Post-V1 UX fix (user review): toasts moved to the bottom-right — `ui/theme.rs` now sets `Theme.notification.placement = Anchor::BottomRight` with a bottom margin clearing the 26px status bar (`apply` takes `&mut Theme`, re-applied on every mode switch). The models-fetch auth guarantee is now wire-tested: `drain_request` returns the request head, `serve_once_inspecting` hands it to the test, and `fetch_models_end_to_end` asserts `GET /v1/models` carries `x-api-key` (the UI passes `request_headers(doc.auth_header, doc.auth, doc.headers)` — the same chain as Send, so the header was already carried).
- 2026-11-16: Post-V1 UX fix (user request): toast notifications for request interactions — `main.rs` wraps the Workspace in kit `component::Root` (mounts the notification layer; required for `window.push_notification`). Fetch-models reports success (`fetched N models`) or failure as themed toasts (`Notification::{success,error}`, 5 s auto-hide with hover pause, one replace-slot per kind via `.id::<T>()`); errors no longer render inside the model dropdown (`model_fetch_error` field removed). Send/⌘R/re-run failures toast `RunError::summary()` from all three failure branches (mid-stream provider error, HTTP, transport); successful sends and user Stop stay silent — the response pane is the feedback. Async pushes go through `cx.spawn_in(window, …)` + `AsyncWindowContext::update`.
- 2026-11-16: Post-V1 UX fix (user review): auth moved into the Headers tab as a built-in row — header-name dropdown via new `AuthHeaderKind` (Authorization = Bearer scheme, default · `x-api-key` · `api-key`; a custom row with the same name still overrides; empty key sends nothing), masked key + eye stay; the connection row drops the auth field and gains the model field after the URL bar: free input + ↻ fetch (`GET {host}/v1/models` via `runner::fetch_models` on the background executor, `models_url`/`parse_models_body` in request.rs) + dropdown of fetched models (fetch errors surface as a no-op menu row). Model removed from Params again. `build_request` now takes `&RequestDoc`; history re-run resolves auth value AND kind live.
- 2026-11-16: Post-V1 UX fix (user review): sidebar Requests/History split into switched sections behind a vertical strip of square icon-only tabs (hover tooltip via `Button::tooltip` + `tooltip_placement(Right)`; `Library` / `Clock` icons — the set has no plain history icon; `sidebar_tab` is session-only). The stacked History section below the library is gone.
- 2026-11-16: Post-V1 UX fix (user review): the standalone protocol dropdown is gone — the connection row is one URL bar (host input + path dropdown spliced after it, `/v1/chat/completions` · `/v1/responses` via `ProtocolKind::path()`; the path picks the wire protocol; host presets moved behind a globe icon). Model moved from the connection row into the Params tab (first row; still a doc field, no library.json migration).
- 2026-11-16: M4 complete — V1 shipped. Core: `history.rs` (`HistoryEntry` request snapshot **without auth** + outcome + text/raw/timeline/metrics, `HistoryStore` jsonl newest-first cap 200, payload caps, `format_ts`; `TimelineRow` moved here), `metrics.rs` gains serde + `chunk_marks`/`chunk_gaps()` (first 1000 marks feed the interval chart), `library.rs` gains `find_doc` (history re-run resolves the live key by `doc_id`). UI: `RunState` carries the request snapshot + wall-clock start; `record_history` fires once per terminal run (done/failed/cancelled); response views render from a borrowed `RunView` (live run or read-only history entry — same Stream/Timeline/Raw/Metrics code, failure banner included); history detail gets a re-run button (disabled when the owning doc is gone) + timestamp in the tab suffix; sidebar gains a History section (status dot · name · HH:MM/MM-DD); Metrics tab gains a chunk-interval `BarChart`; ⌘R/ctrl-R bound via `gpui_kit::actions!` + `bind_keys` + root `on_action`, with a status-bar hint. `main.rs` unchanged otherwise. Deps: chrono (clock only). README written; AGENTS.md final pass.
- 2026-11-16: M3 complete. Core: `protocol/responses.rs` (typed `event:`/`type` dispatch → StreamItem; `response.output_text.delta`, `response.completed`/`incomplete` usage `input_tokens`/`output_tokens` → prompt/completion, `response.failed` + bare `error`, non-stream body assembles `output[].content[].output_text`), `ProtocolKind` (serde `chat_completions`|`responses`, default chat — library.json backward compatible) on `RequestDoc`, request.rs gains `responses_{body,url,request}`, `parse_responses_body` and protocol dispatchers `build_body`/`build_request`/`build_url`/`parse_body`; `chat_completions_headers` renamed `request_headers` (protocol-neutral); runner takes `Box<dyn Protocol>`. UI: protocol dropdown in the connection row (regenerates Raw JSON on switch), Stream tab md/txt toggle rendering `TextView::markdown(...).stream_fade(true)` (fit-content inside the external scroller; padding on the TextView, autoscroll guards unchanged), timeline summaries for typed events (`response.output_text.delta · text`). `scripts/mock_sse.py --api {chat,responses}`; reply now carries markdown (bold/list/code fence/link) for eyeballing.
- 2026-11-16: M2 complete. Core: `sse.rs` (incremental parser: CRLF/LF, multi-line data, comments, EOF flush), `protocol/{mod,chat}.rs` (`Protocol::decode` trait + Chat Completions decoder incl. non-streaming `message.content` and mid-stream `error.message`), `metrics.rs` (ms-in accumulator, chars/4 `est.`), `error.rs`, `runner.rs` (ureq 3 on a std thread, `http_status_as_error(false)`, `timeout_per_read(60s)`, triple cancel). `stream_options.include_usage` is sent when streaming. UI: third impl block `ui/workspace/response_pane.rs` (Stream/Timeline/Raw/Metrics + failure banner), RunState lives on Workspace, Send↔Stop swap, live status bar (dot + `streaming · 3.2s · 12.4 tok/s` style). Caps: text/raw ≤ 2 MiB, timeline ≤ 10000. Deps: ureq 3, async-channel 2. `scripts/mock_sse.py` for manual runs.
- 2026-11-16: M1 complete. Messages/Params/Headers editors + Raw JSON + Copy-as-cURL landed. UI split: `ui/workspace.rs` (root, sidebar, library state) + `ui/workspace/request_pane.rs` (request pane impl block on the same Workspace entity). Editor entities are index-aligned with the doc and rebuilt on selection change / structural edits / tab entry; raw JSON is source of truth while its tab is open (live parse → doc; invalid text shows an inline error and never touches the doc). New core: `chat_completions_url/headers`, `parse_chat_completions_body`, `core/curl.rs` (POSIX quoting, `mask_secret`). gpui-kit now uses the `syntect` feature (JSON highlighting in the raw editor); shell-words added as a dev-dependency to prove the exported cURL re-parses.
- 2026-11-16: Auth editor landed: key input masked by default (`InputState::masked`), eye/eye-off toggle inside a host-style composite field, reveal state is per-session only.
- 2026-11-16: Host combobox landed: `core/presets.rs` (6 vendor presets incl. mock_sse localhost:8787), host control = Input + chevron `dropdown_menu` (kit `Combobox` rejected — selection-only, free text would be lost), picked preset writes through to the doc. Strings stay raw for V2 `{{variable}}`.
- 2026-11-16: M0b signed off (width bug fixed: resizable panel content needs `.size_full()`); M1 started. Request library landed: `core/{request,library}.rs`, library.json write-through, sidebar CRUD with inline rename (dblclick / auto after create), connection-row inputs bound to the selected doc, read-only tab previews (messages/params/headers + generated Raw JSON), empty states, Send disabled until M2. Prototype fake data removed; History sidebar section returns in M4. api key stored plaintext in library.json (user's own config store, like Postman local); history.jsonl (M4) will still never persist auth.
- 2026-11-16: M0b done. Custom sidebar replaces kit `Sidebar` component (it enforces its own 255px width — unusable inside resizable panels; noted in AGENTS.md gotchas). Split sizes + theme choice persist to settings.json (`~/Library/Application Support/sseva/`). Empty states moved from M0b to M1.
- 2026-11-13: IA pivot after prototype review — no global endpoints. Sidebar = request library (folders of saved request docs); host/model/auth moved into request pane (connection row, host combobox w/ vendor presets); title bar minimal (brand + theme toggle, reserved for future workspace concept). Endpoint concept removed; V1 model = RequestDoc. Env/variables deferred to V2 but kept renderable.
- 2026-11-13: Accent locked after prototype review — light `#009689` (was `#52B5B7`), dark stays `#5BC8C2`. Pane content/structure feedback pending before M0a sign-off.
- 2026-11-13: M0a prototype built (theme palettes, 3-pane skeleton, fake data). Rust toolchain needed 1.100.0 — gpui-pre 0.3.12 uses std APIs stabilized after 1.95; toolchain updated in place.
- 2026-11-13: V1 scope locked — both OpenAI protocols (chat completions + responses), 3-pane Postman layout, follow-system theme, streaming metrics, history, copy-as-curl, markdown. M0a/M0b split added as a style checkpoint.
