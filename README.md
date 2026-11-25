# sseva

A desktop client for debugging LLM API calls — Postman's mental model,
verticalized for LLM streaming. Instead of a wall of SSE text, sseva shows you
what actually matters while a model streams: first-token latency, a per-chunk
timeline, tokens/s, and usage.

## Features

- **Three wire protocols**: OpenAI Chat Completions, OpenAI Responses, and
  Anthropic Messages — picked per request as the URL path
  (`/v1/chat/completions`, `/v1/responses`, or `/v1/messages`) spliced after
  the host. Any OpenAI-compatible host works (OpenAI, DeepSeek, GLM, Kimi,
  Ollama, local mocks); Anthropic requests pin `anthropic-version` and lift
  system messages automatically.
- **Request builder**: messages (system/user/assistant), params, custom
  headers with a built-in auth-header row (`Authorization: Bearer` by
  default; `x-api-key` / `api-key` for Anthropic-style providers) — or edit
  the raw JSON directly and parse it back into the form.
- **Tools & structured outputs**: define tools (name, description, JSON
  Schema) in the Tools tab — sent on the wire in each protocol's shape. The
  Schema tab configures structured outputs (`response_format` /
  `text.format`; no Anthropic equivalent, so the tab hides there). When the
  model calls a tool, the Stream view shows the assembled call (name, id,
  pretty-printed arguments), the Timeline marks the fragments, and Metrics
  counts the calls.
- **Prompt library**: save reusable prompts (a bookmark button on every
  message captures its text) in the sidebar's Prompts section; click one to
  insert it as a new user message of the selected request. A prompt is just
  text — its name derives from the first line.
- **Connection settings**: the status-bar gear opens proxy / timeout / CA
  bundle — global for every request (and the cURL export carries
  `--proxy` / `--cacert`). Proxies: `http(s)://` and `socks5://`; the CA
  bundle follows curl `--cacert` semantics (it replaces the built-in roots,
  so a MITM CA and any roots you still need go in one PEM file).
- **Model list**: fetch `GET {host}/v1/models` and pick the model from a
  dropdown, or type it free-form.
- **Token counter + cost estimate**: the request pane's footer counts the
  prompt-side tokens (messages, tool definitions, structured-output schema) as
  you type, next to what the request costs to send. The count is a bytes/4
  estimate, so CJK prompts don't read three times too small. Prices are yours
  to set: the same model id sells at different rates per host, so none are
  bundled. Click the dollar button once to enter a model's input / output
  price per 1M tokens, and every run on it shows its cost (Metrics, the
  Compare table, grid footers).
- **Toasts**: failed interactions (model fetch, send errors) pop a red toast,
  fetch success a green one. Sends that stream stay quiet — the response pane
  is the feedback.
- **Six response views**:
  - **Stream** — the assembled reply, rendered as Markdown with a word
    fade-in effect as chunks arrive (plain-text toggle included).
  - **Timeline** — one row per SSE event, timestamped, virtualized.
  - **Raw** — the wire as sent: response head + every event block.
  - **Metrics** — TTFT, total time, chunk count, tokens/s, usage (or a
    bytes/4 `est.` when the provider reports none), the run's cost once its
    model is priced, and a bar chart of inter-chunk intervals (stalls read
    as tall bars).
  - **Compare** — pin any run (or history entry) as side A, then re-send or
    pick another run as side B: metrics side by side with signed deltas
    (latency, tokens/s and cost colored by direction), and both replies in
    independently scrolling panes. A live run streams against the pin in
    real time.
  - **Grid** — batch the same request to several models at once (pick them
    from the Layers button's menu, up to six) and watch every reply stream
    side by side, each cell with its own latency (and cost) footer. Every
    cell lands in history on its own, re-runnable per model.
- **History**: every finished run is persisted (≤ 200) with its request
  snapshot and captured views. Open one to inspect it read-only, or re-run it
  — the request replays exactly as recorded, with the API key resolved fresh
  from your library at send time.
- **Copy as cURL** (real or masked key), **⌘R** to re-send, Stop mid-stream,
  streaming Markdown, light/dark themes that follow the system.

## Security notes

- `library.json` stores API keys **in plaintext** in your app-data directory —
  it is your own config store, like Postman's local vault.
- `history.jsonl` **never** stores the API key (or which header carries it).
  Entries keep the request fields and reference the owning doc; re-run reads
  both from the library at send time. Deleting the doc disables re-run for
  its entries.

## Build & run

Requires Rust stable and a platform GPUI supports (macOS is the development
platform; Linux needs the usual GPUI system packages, e.g. Vulkan).

```bash
cargo run
```

```bash
cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check
```

## Trying it without a provider

A mock SSE server ships in `scripts/`:

```bash
python3 -I scripts/mock_sse.py --port 8787 --delay-ms 120 --chunks 40            # chat completions
python3 -I scripts/mock_sse.py --port 8787 --api responses --delay-ms 120        # responses typed events
python3 -I scripts/mock_sse.py --port 8787 --api anthropic --delay-ms 120        # anthropic typed events
python3 -I scripts/mock_sse.py --port 8787 --api chat --tools --delay-ms 120    # any --api + a streamed tool call
```

Then in sseva: create a request, set the host to the `localhost:8787` preset,
pick the matching path (`/v1/chat/completions`, `/v1/responses`, or
`/v1/messages`), and Send.

## Data on disk

Everything lives under the OS app-data dir (e.g.
`~/Library/Application Support/sseva/`): `settings.json` (theme, split
positions, connection settings), `library.json` (request library),
`prompts.json` (prompt library), `pricing.json` (per-model prices),
`history.jsonl` (runs).

## License

GPL-3.0. Built on [gpui-kit](https://github.com/longbridge/gpui-kit)
(Apache-2.0, one-way compatible with GPL-3.0).
