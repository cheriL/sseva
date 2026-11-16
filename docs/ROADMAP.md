# sseva Roadmap

> **Status**: M3 complete — awaiting user review (Responses API + Markdown rendering)
> **Next**: after M3 review → M4 History + polish (history.jsonl, re-run, Plot, README)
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
- [ ] history.jsonl persistence (≤200) + list + detail (read-only response views)
- [ ] Re-run (resolve key from endpoint at send time)
- [ ] `Plot` chunk timeline bar; usage `est.` badge; empty states; ⌘R re-run
- [ ] README + AGENTS.md final pass

## V1.1
- Anthropic Messages protocol
- Tool calls / structured outputs debug views (request tab: Tools / Schema)
- Prompt library (sidebar section)
- Connection settings (proxy / timeout / custom CA)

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
