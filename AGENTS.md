# AGENTS.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository. Keep this file in **English**.

## What this is

sseva — a desktop client for debugging LLM API calls: Postman's mental model, verticalized for LLM streaming. V1 shipped **OpenAI Chat Completions + OpenAI Responses**; V1.1 adds **Anthropic Messages** — all with first-class SSE inspection (TTFT, per-chunk timeline, tokens/s, usage).

Stack: Rust, `gpui-kit =0.9.1` (**pinned**; built on Zed's GPUI — do not add a direct `gpui-pre` dep). **No tokio**: HTTP is `ureq 3` on a dedicated thread bridged to the UI via `async-channel` + `cx.spawn_in` consumer loop. All business logic lives in `src/core/` (zero gpui imports, unit-testable); `src/ui/` is the gpui layer only.

gpui-kit has **no MCP server**. Full AI-friendly docs: `https://gpui-kit.com/llms-full.txt` (~4 MB — page through with WebFetch + `offset`). Component docs: `https://gpui-kit.com/component/<name>`. Verify a component exists before using it — the site's examples occasionally drift from the real API (read `~/.cargo/registry/src/*/gpui-component-0.9.1/src/` when unsure).

**gpui-kit gotchas (hit during M0a):**
- `h_flex()` = `flex_row().items_center()` — children are VERTICALLY CENTERED. For full-height panes side by side (sidebar + main column) override with `.items_stretch()`, else the column collapses to content height and floats mid-row (manifested as big empty bands above/below the panes).
- `v_flex()` = `flex_col()` only (no cross-axis default).
- Scrolling: `.overflow_y_scrollbar()` (from `component::scroll::ScrollableElement`), not gpui's `overflow_y_scroll`.
- Icons: use `gpui_kit::assets::IconName` (full Lucide catalog) + register `assets::AllAssets`; the `component::IconName` re-export is a small compat subset.
- Kit `Sidebar` component enforces its own width (255px default, internal collapse layout) — unusable inside `resizable_panel`. sseva renders its own sidebar (`ui/workspace.rs`).
- Resizable splits: `h_resizable/v_resizable(id).with_state(&Entity<ResizableState>)` + `resizable_panel().size(px).size_range(..).fixed()`; groups are NOT `Styled` (wrap in a div if you need flex sizing); persist via `cx.subscribe(&state, … ResizablePanelEvent::Resized)` + `state.read(cx).sizes()`. Panel content must set `.size_full()` itself — the panel is a flex row and its children default to content width (manifested as panes shrinking to content width with empty space at the window's right edge).
- Kit `Combobox` is a **selection** component — typed text is a search query, never a value. For "presets + free input" use `Input` + a chevron `Button::dropdown_menu` (PopupMenuItem::new(..).on_click(..)).
- `TabBar::suffix(impl IntoElement)` takes the element directly, not a builder closure. Dropdown-menu closures get no listener context — capture `cx.entity().downgrade()` and `weak.update(cx, ..)` inside `on_click`.
- Inputs: `InputState::new(window, cx).default_value(..).placeholder(..).masked(bool).validate(fn)`; `set_value(..)` does NOT emit `InputEvent::Change` (programmatic writes never loop). Subscribe `InputEvent::{Change, PressEnter, Blur}` for write-through. `TextareaState` = same engine + `.auto_grow(min, max)`; `EditorState` + `.language("json")` (needs the kit `syntect` feature) for the code editor.
- Controlled widgets (`Switch`, `Checkbox`) call back with the *requested* state (`Fn(&bool, &mut Window, &mut App)`) — write it into state and `cx.notify()` yourself.
- `Button` has built-in hover tips: `.tooltip(text)` + `.tooltip_placement(Placement::Right)` (`gpui_kit::component::Placement`). `Button` implements `Styled`, so explicit `.w/.h` makes square icon-only tabs (secondary = selected, ghost = unselected — same language as the md/txt toggle).

**M2 gotchas (verified against registry source):**
- ureq 3.5.2: `Agent::config_builder().http_status_as_error(false).timeout_per_read(Some(60s)).build().new_agent()`; `agent.post(url).header(k, v).send(body_string)` (`String`/`&str` are `AsSendBody`); response is `http::Response<Body>` → `.status().as_u16()`, `.headers()`, body via `resp.into_parts().1.into_reader()` (`io::Read`). No `json` feature needed (serde_json does the work).
- async-channel 2: `Sender::send_blocking` on the worker thread (plain `send` returns a future); the async side uses `rx.recv().await`. No blocking-with-timeout exists — tests spin `try_recv`.
- gpui `Task` drop cancels the future **immediately** (gpui-pre-scheduler docs) — dropping the consumer `Task` drops `rx`, closing the channel: the authoritative Stop path.
- Virtualized lists: gpui `uniform_list(id, count, |range, window, cx| …)` (re-exported via `gpui_kit::*`), `.track_scroll(&UniformListScrollHandle)` + `.scroll_to_bottom()`. The kit delegate-based `List` is heavier; reserve it for interactive lists. Rows are positioned at a **fixed stride** measured from one item, so a row must never paint outside its box: keep row text one line (an explicit `\n` breaks the line **even under `nowrap`**, which only stops width wrapping — flatten summaries) and clip the row (`.overflow_hidden()`); a taller row bleeds onto its neighbor (shipped bug: overlapping timeline rows).
- Scroll + autoscroll + scrollbar: `div().id(..).track_scroll(&ScrollHandle).overflow_y_scroll()` then kit `.vertical_scrollbar(&same_handle)` (`ScrollableElement`; `ScrollbarHandle` is implemented for both `ScrollHandle` and `UniformListScrollHandle`). Two hard rules from a shipped bug (first line clipped half): **padding goes on an inner child, never on the scroller** (gpui counts padded content in `scroll_max`, and rounding residuals turn `scroll_to_bottom` into an upward shift), and **guard autoscroll with real overflow** (`ScrollHandle::max_offset().y > px(0.)`, `UniformListScrollHandle::is_scrollable()`).
- Monospace text: `.font_family(cx.theme().mono_font_family.clone())` — the theme probes an installed family (bare names can panic GPUI).
- `&str` labels inside builder fns escape lifetimes — wrap in `SharedString::from(..)` (recurring).

**M3 gotchas (verified against registry source):**
- `TextView::markdown(id, text)` (component `text::TextView`; the `markdown` crate is a hard dep of gpui-component — no feature flag). Stateless facade keeps a `TextViewState` per **element id** via `window.use_keyed_state`; per frame `set_element_text` → `set_text`, which **appends** when the text extends the previous one (→ `push_str` → `stream_fade`) and replaces otherwise (shows at once). Keep the id stable across renders.
- `TextView.scrollable(false)` (default) = fit-content (sizes to the whole document) — right inside our external scroller; `scrollable(true)` virtualizes with its own scroll (needs a fixed-height parent). Padding via `.p_4()` on the TextView (the inner child), per the M2 scroller rule.
- No `Markdown`/`LetterText` icon in the bundled Lucide set (1830 SVGs, `assets/icons/`); `type`/`code` exist. The Stream toggle uses text labels (`md`/`txt`) instead.
- `Button::dropdown_menu` closures that share a `WeakEntity` with a later closure need their own `weak.clone()` captured first (E0382 — the `move` capture takes the original).
- Responses API: `stop` has no equivalent param (dropped when building the body); `max_tokens` → `max_output_tokens`; usage is `input_tokens`/`output_tokens` (mapped onto prompt/completion) and arrives in `response.completed` without any `stream_options` opt-in.

**V1.1 gotchas (verified against the wire spec):**
- Anthropic Messages: system role is REJECTED inside `messages` — the builder lifts system messages into the top-level `system` (joined `\n\n`; parse-back folds them into the leading system message). `max_tokens` is REQUIRED (no provider default) — the builder injects 4096 when the doc leaves it unset. `stop` → `stop_sequences`. `anthropic-version: 2023-06-01` is pinned by `anthropic_headers` (a custom row with that name overrides; the API accepts `x-api-key` OR `Authorization: Bearer`, so the doc's auth-header choice stands). Usage is split across events: `message_start` carries `input_tokens` (its `output_tokens` is a placeholder, not a count), `message_delta` carries the final output side — the `Anthropic` decoder is stateful (`Mutex<Option<u64>>`; the `Protocol` trait is `&self` + Send/Sync) and completes the pair. `message_stop` is the terminal marker (no `[DONE]` on this wire; the decoder still honors one for anthropic-compatible gateways). Tool blocks (`content_block_start` type `tool_use`, `input_json_delta`) decode as Ignored until the tool-views item lands. Non-stream bodies have top-level `"type":"message"` — routed to the non-stream assembler before the typed-event match. `doc_headers(doc)` is the protocol-aware header set shared by Send and the models fetch (an Anthropic doc's `/v1/models` GET carries the version header too).

**M4 gotchas (verified against registry source):**
- `BarChart` is `gpui_kit::component::chart::BarChart` (styled charts live in gpui-component; the unstyled `plot` primitives in gpui-base). The `#[derive(IntoPlot)]` makes it a standalone element that fills its container. Type inference needs BOTH `.band(|item| …)` (into `String`-like) and `.value(|item| …)` closures — omitting either is E0283. `label_axis(false)` hides band ticks; `interactive(false)` skips hover/tooltip.
- Keybindings: `gpui_kit::actions!(namespace, [Name])` at module scope (a `///` doc comment on the macro invocation warns — use `//`), `cx.bind_keys([KeyBinding::new("cmd-r", Action, None)])` in `main.rs` before `open_window`, and `.on_action(cx.listener(…))` on the root div of the render. Dispatch bubbles from the focused element, so inputs inside the tree don't block it.
- Edition 2024 makes `std::env::set_var` unsafe (thread race). FS-touching core code takes explicit paths for tests (`HistoryStore::load_at`/`save_at`); the pure logic (`insert_capped`) is split from the disk write (`push`) so tests never touch the real data dir.
- History discipline (user constraint): entries snapshot everything EXCEPT auth; re-run resolves the key live via `Library::find_doc(doc_id)` and the re-run button is disabled when the doc no longer exists. Sidebar labels use `chrono` Local (`HH:MM` same day, else `MM-DD`).

**Post-V1 gotchas (verified against registry source):**
- Toasts: `window.push_notification(note, cx)` (`gpui_kit::component::WindowExt`) requires the window root view to be `component::Root` — `main.rs` wraps the Workspace (`Root::new(workspace, window, cx)` mounts the overlay layers; gpui-kit's own `open_window` does the same). From async completions use `cx.spawn_in(window, …)` + `AsyncWindowContext::update(\|window, cx\| …)`. `Notification::{success,error}(msg)` auto-hides after 5 s (hover pauses), stacks sonner-style; `.id::<T>()` makes a re-push replace instead of stack (one slot per notice kind). Placement/margins live on `Theme.notification` — sseva sets `Anchor::BottomRight` + a bottom margin clearing the 26px status bar in `ui/theme.rs` (`apply(&mut Theme, …)`, re-applied after every `Theme::change` so mode switches don't reset it). Send success and user Stop stay silent by design (the response pane is the feedback); fetch-models errors surface as toasts, never as dropdown rows. The models fetch carries the doc's auth header + custom headers (`request_headers`, same chain as Send — asserted on the wire in `fetch_models_end_to_end`).

## Commands

```bash
cargo build                 # first build is slow (GPUI tree)
cargo run                   # launch the app
cargo test                  # all tests
cargo test sse              # one suite
cargo clippy --all-targets -- -D warnings
cargo fmt --check
python3 -I scripts/mock_sse.py --port 8787 --delay-ms 120 --chunks 40            # manual SSE test server (chat)
python3 -I scripts/mock_sse.py --port 8787 --api responses --delay-ms 120        # same, Responses typed events
python3 -I scripts/mock_sse.py --port 8787 --api anthropic --delay-ms 120       # same, Anthropic Messages typed events
```

## Working rules (user constraints — hard)

1. **Read `docs/ROADMAP.md` before starting any dev task.** Check what's done, what's next.
2. **Per-item review gate**: after finishing each roadmap item, report to the user (what was done, how verified, what's next) and **wait for their review** before continuing.
3. **No screenshot self-testing for layout/visual changes.** The user opens the app and eyeballs it. Claude verifies only non-visually (`cargo test` / clippy / logic). After UI changes, tell the user to `cargo run`.
4. Update ROADMAP.md checkboxes **immediately** when a feature lands — part of the definition of done.
5. Run a `kill-ai-slop` self-check at the end of each milestone.
6. **Commit style**: conventional-commit prefix (`feat:` / `fix:` / `docs:` / `refactor:` / `test:` / `chore:`), message is 1–2 sentences total, no bullet-list breakdowns or explanatory filler.

## Design constraints

UI principle: **"Avoid unnecessary secondary labels and descriptions. Let the layout do the explaining."** No captions/helper text. State is expressed by color, icons, inline values, hierarchy — metrics read `214ms · 42 tok/s`, never `Latency: 214ms`.

Accent (user-locked 2026-11-13): light theme teal **`#009689`**, dark theme teal **`#5BC8C2`**. Light theme = white + grays + teal; dark theme = black + teal. Default follows the system; a manual choice persists and overrides.

Token table (maps onto gpui-kit `ThemeColor`: accent family → `primary*` + `accent`, surface → `sidebar` + `title_bar` + `status_bar`, elevated → `popover`):

| token | light | dark |
|---|---|---|
| accent | `#009689` | `#5BC8C2` |
| accent_hover / accent_active | `#00AC9E` / `#007D72` | `#6FD4CE` / `#4FB3AD` |
| accent_foreground | `#FFFFFF` | `#04110F` |
| background | `#FFFFFF` | `#0A0C0D` |
| surface | `#F5F6F7` | `#141718` |
| elevated | `#FFFFFF` + border | `#1B1F21` |
| border | `#E3E6E8` | `#262C2F` |
| foreground | `#1A1D20` | `#F2F4F5` |
| secondary | `#6B7280` | `#9AA3A9` |
| success / warning / danger | `#3E9B6C` / `#C98A1E` / `#D25549` | `#4CBF87` / `#E0A64A` / `#E06B60` |
| selection | `#009689` @ 18% | `#52B5B7` @ 28% |

Theme application (verified against gpui-kit source): `Theme::change(mode, …)` first, then a **second** `Theme::update(cx, |t| …)` — custom colors only stick in the second update after a mode switch. `settings.json` stores `"light" | "dark" | "system"`.

Layout (three-pane Postman-style, IA pivot 2026-11-13 — no global endpoints):
- **TitleBar**: brand + theme toggle only. Kept minimal on purpose; a future workspace concept may claim it.
- **Sidebar**: a square icon-only tab strip on the left edge (hover shows a tooltip; `Library` = Requests, `Clock` = History — no plain `history` icon in the set) switches the section beside it: the request library (folders of saved request docs: host, model, auth, params, messages, headers) or past runs.
- **Request pane** (center top): connection row — one URL bar: host input (built-in vendor presets behind a globe menu: OpenAI / Anthropic / DeepSeek / GLM / Kimi / Ollama / custom free input) with the request-path dropdown spliced after it (`/v1/chat/completions` · `/v1/responses` · `/v1/messages` — the path IS the protocol selector), then the model field (free input + ↻ fetch from `GET {host}/v1/models` + dropdown of fetched models) and Send — above tabs (Messages / Params / Headers / Raw JSON; future Tools / Schema). Params holds temperature/top_p/max_tokens/stream/stop. The Headers tab leads with the built-in auth row: header-name dropdown (`Button::dropdown_caret(true)` — label left, caret right, combobox look; `Authorization` (default) · `x-api-key` · `api-key`) + key composite (a muted `Bearer` prefix shows the scheme that will be applied for `Authorization` — added automatically, never type it yourself; no prefix for the raw-key headers; eye toggle inside); an empty key sends no auth header. Host/auth/model strings must stay raw `{{variable}}`-renderable — env/variable substitution is reserved (env concept = V2).
- **Response pane** (center bottom): tabs (Stream / Timeline / Raw / Metrics; future Compare).
- **Bottom status bar**: live connection / proxy / last-run state — layout explains, no labels.
- All three splits draggable + persisted (M0b).

## Architecture cheat-sheet

- `core/` (no gpui): `paths` · `library` (request library: folders + RequestDoc {name, protocol, host, model, auth key, auth_header kind, params, messages, headers}, library.json; `find_doc` resolves a doc by id across folders) · `settings` · `presets` (vendor host presets; hosts serve any protocol) · `protocol/{mod,chat,responses,messages}` — `ProtocolKind {ChatCompletions, Responses, Anthropic}` (serde snake_case, default chat) on RequestDoc picks everything protocol-specific; `trait Protocol: Send + Sync { decode(&SseEvent) -> Vec<StreamItem> }`; `StreamItem {Delta, Usage, Done, Failed, Ignored}` normalizes all three protocols so UI/metrics stay protocol-agnostic · `request` (protocol dispatchers `build_body`/`build_request(&RequestDoc)`/`build_url`/`parse_body`/`doc_headers` over chat + responses + anthropic free functions; chat adds `stream_options.include_usage` when streaming, responses maps `max_tokens`→`max_output_tokens` and drops `stop`, anthropic lifts system/`stop_sequences`/version header per the V1.1 gotchas; `AuthHeaderKind {Authorization (Bearer), XApiKey, ApiKey}` picks the auth header; `request_headers(kind, auth, custom)` = auth + content-type + custom merge, a custom row with the same name overrides; `models_url`/`parse_models_body` for the fetch-models button; `BuiltRequest`; raw-JSON parse-back; `{{var}}` rendering reserved) · `sse` (incremental parser: bytes in, CRLF/LF, multi-line `data:`, comments, `[DONE]`, EOF flush; `SseEvent {event, data, raw}`) · `runner` (ureq blocking read loop on `std::thread` → `async-channel` → UI `cx.spawn` consumer; takes `Box<dyn Protocol>` chosen at send time; non-2xx → `RunError::Http` with body; non-stream responses fed through as one pseudo-event so the body's text decodes like a delta; `fetch_models` = one-shot blocking GET of the model list) · `metrics` (ms-in accumulator: TTFT, totals, chunks, chars/4 `est.`, usage override, `chunk_marks`→`chunk_gaps` for the interval chart; serde — persisted with history) · `history` (history.jsonl, newest-first, cap 200, payload caps 64 KiB text / 128 KiB raw / 1000 timeline rows; `HistoryEntry` = request snapshot **minus auth (value AND kind)** + outcome + captured views; `TimelineRow` lives here; chrono `format_ts`) · `curl` (POSIX quoting, `mask_secret`) · `error` (`RunError::{Http, Transport}` + one-line `summary()`)
- `ui/`: `workspace.rs` is the root Render (wrapped in kit `component::Root` by `main.rs` — that layer hosts the `window.push_notification` toasts) + library state machine + sidebar (square icon-tab strip switches Requests / History sections — `sidebar_tab`, session-only state) + **run state machine** (`RunState` lives directly on `Workspace` and carries the request snapshot; `apply_runner_event` feeds text/raw/timeline/metrics, enforces caps, autoscrolls, and toasts every failure branch; `record_history` snapshots the run into history.jsonl exactly once per terminal state; Send/⌘R/history re-run all funnel into `start_run`); `workspace/request_pane.rs` is a second `impl Workspace` block (request pane + editor sync — same entity, split for file size); `workspace/response_pane.rs` is a third (Stream/Timeline/Raw/Metrics views + failure banner + fmt helpers — all rendering from a borrowed `RunView` fed by either the live run or the selected read-only history entry; the entry view adds a re-run button + timestamp to the tab suffix, and the Metrics tab draws the chunk-interval `BarChart`). The connection row is one URL bar: host input + path dropdown (`ProtocolKind::path()`, `/v1/chat/completions` · `/v1/responses` · `/v1/messages`) that picks the wire protocol (globe menu = host presets), followed by the model field (input + ↻ fetch-models + dropdown of fetched ids; `fetch_models` runs on `cx.background_executor()` inside a `cx.spawn_in` task, carries `doc_headers` — auth + custom + the protocol's built-ins — and lands in `model_options`; outcomes toast). The Headers tab leads with the built-in auth row (header-name dropdown bound to `doc.auth_header`, masked key input + eye; re-run resolves value AND kind live from the library, like the key). Stream view has an md/txt suffix toggle: md renders `TextView::markdown(...).stream_fade(true)` (session state, default md). Timeline rows for typed events read `event_name · delta`; untyped (chat) show the payload line. Editor entities (message textareas, header key/value inputs, params inputs, raw JSON editor) are index-aligned with the selected doc; **rebuilt on selection change, structural edits, and tab entry**; edits write through to library.json. While the Raw JSON tab is open it is the source of truth (live parse → doc via the doc's protocol; invalid text → inline error, doc untouched); leaving it refreshes the conn/params inputs. `theme.rs` applies palettes.
- Cancellation (Stop): `AtomicBool` between reads + dropping the consumer `Task` (cancels the future immediately → `rx` dropped → channel closed — authoritative) + `timeout_per_read(60s)`. A worker blocked in `read()` exits on the next byte or the 60s timeout; the UI marks Cancelled instantly.
- Memory caps: assembled text + raw ≤ 2 MiB each, timeline ≤ 10000; history entries cap at 64 KiB text / 128 KiB raw / 1000 timeline rows, 200 entries.
- History **never** persists the auth value or header kind — entries store `doc_id`, re-run resolves both live from the library (button disabled when the doc is gone).
- Blocking one-shots (fetch-models) run on `cx.background_executor().spawn(async move { … })` inside a `cx.spawn` task — a pool thread, no `std::thread` needed. `PopupMenuItem` has no disabled state: placeholder/error rows in a dropdown are no-op `on_click` items.

## License

GPL-3.0. gpui-kit is Apache-2.0 (one-way compatible) — note in README when written.
