#!/usr/bin/env python3
"""Mock OpenAI-compatible SSE server for manual testing (see AGENTS.md).

Streams a Chat Completions (--api chat), Responses (--api responses) or
Anthropic Messages (--api anthropic) reply, then the usage chunk/event and
the protocol's terminal marker. --tools appends a streamed get_weather tool
call after the text. Run with -I so a stray json.py in the tree can't
shadow stdlib.
"""

import argparse
import json
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

REPLY = (
    "The capital of France is **Paris**. Streaming responses arrive as "
    "server-sent events: each `data:` line carries one delta, and the stream "
    "ends with the literal [DONE] sentinel.\n\n"
    "- Chat Completions sends bare `data:` chunks\n"
    "- Responses sends typed `event:` lines\n"
    "- Anthropic Messages ends with `message_stop`\n"
    "```rust\nfn main() { println!(\"hi\"); }\n```\n"
    "A [link](https://example.com) and `inline code` round it out."
)


def sse(payload: dict, event: str | None = None) -> bytes:
    lines = []
    if event:
        lines.append(f"event: {event}")
    lines.append(f"data: {json.dumps(payload, separators=(',', ':'))}")
    return ("\n".join(lines) + "\n\n").encode()


# --tools: the streamed get_weather call's arguments, split into fragments.
TOOL_ARGS_JSON = '{"city":"Paris","unit":"C"}'
TOOL_ARGS_FRAGMENTS = ['{"city":', '"Paris",', '"unit":"C"}']


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length") or 0)
        self.rfile.read(length)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.flush()

        def send(payload: dict, event: str | None = None) -> None:
            self.wfile.write(sse(payload, event))
            self.wfile.flush()

        words = REPLY.split(" ")
        if self.server.chunks is not None:
            words = words[: self.server.chunks]
        if self.server.api == "responses":
            self.stream_responses(send, words)
        elif self.server.api == "anthropic":
            self.stream_anthropic(send, words)
        else:
            self.stream_chat(send, words)
        if self.server.api != "anthropic":
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()

    def stream_chat(self, send, words: list[str]) -> None:
        send({"id": "chatcmpl-mock", "object": "chat.completion.chunk",
              "choices": [{"index": 0, "delta": {"role": "assistant"}, "finish_reason": None}]})
        for word in words:
            send({"id": "chatcmpl-mock", "object": "chat.completion.chunk",
                  "choices": [{"index": 0, "delta": {"content": word + " "},
                               "finish_reason": None}]})
            time.sleep(self.server.delay_ms / 1000)
        finish = "stop"
        if self.server.tools:
            self.tool_call_chat(send)
            finish = "tool_calls"
        send({"id": "chatcmpl-mock", "object": "chat.completion.chunk",
              "choices": [{"index": 0, "delta": {}, "finish_reason": finish}]})
        prompt_tokens = 28
        completion_tokens = len(REPLY) // 4
        send({"id": "chatcmpl-mock", "object": "chat.completion.chunk",
              "choices": [],
              "usage": {"prompt_tokens": prompt_tokens,
                        "completion_tokens": completion_tokens,
                        "total_tokens": prompt_tokens + completion_tokens}})

    def tool_call_chat(self, send) -> None:
        send({"id": "chatcmpl-mock", "object": "chat.completion.chunk",
              "choices": [{"index": 0, "finish_reason": None,
                           "delta": {"tool_calls": [{
                               "index": 0, "id": "call_mock_1", "type": "function",
                               "function": {"name": "get_weather",
                                            "arguments": ""}}]}}]})
        for fragment in TOOL_ARGS_FRAGMENTS:
            send({"id": "chatcmpl-mock", "object": "chat.completion.chunk",
                  "choices": [{"index": 0, "finish_reason": None,
                               "delta": {"tool_calls": [{
                                   "index": 0,
                                   "function": {"arguments": fragment}}]}}]})
            time.sleep(self.server.delay_ms / 1000)

    def stream_responses(self, send, words: list[str]) -> None:
        send({"type": "response.created", "response": {"id": "resp_mock"}},
             event="response.created")
        send({"type": "response.in_progress", "response": {"id": "resp_mock"}},
             event="response.in_progress")
        send({"type": "response.output_item.added", "output_index": 0,
              "item": {"type": "message", "role": "assistant", "id": "msg_0"}},
             event="response.output_item.added")
        send({"type": "response.content_part.added", "item_id": "msg_0",
              "output_index": 0, "content_index": 0,
              "part": {"type": "output_text", "text": ""}},
             event="response.content_part.added")
        for word in words:
            send({"type": "response.output_text.delta", "item_id": "msg_0",
                  "output_index": 0, "content_index": 0, "delta": word + " "},
                 event="response.output_text.delta")
            time.sleep(self.server.delay_ms / 1000)
        send({"type": "response.output_text.done", "item_id": "msg_0",
              "output_index": 0, "content_index": 0, "text": REPLY},
             event="response.output_text.done")
        send({"type": "response.content_part.done", "item_id": "msg_0",
              "output_index": 0, "content_index": 0,
              "part": {"type": "output_text", "text": REPLY}},
             event="response.content_part.done")
        send({"type": "response.output_item.done", "output_index": 0,
              "item": {"type": "message", "role": "assistant", "id": "msg_0"}},
             event="response.output_item.done")
        if self.server.tools:
            self.tool_call_responses(send)
        input_tokens, output_tokens = 28, len(REPLY) // 4
        send({"type": "response.completed",
              "response": {"id": "resp_mock", "status": "completed",
                           "usage": {"input_tokens": input_tokens,
                                     "output_tokens": output_tokens,
                                     "total_tokens": input_tokens + output_tokens}}},
             event="response.completed")

    def tool_call_responses(self, send) -> None:
        send({"type": "response.output_item.added", "output_index": 1,
              "item": {"type": "function_call", "id": "fc_mock",
                       "call_id": "call_mock_1", "name": "get_weather",
                       "arguments": ""}},
             event="response.output_item.added")
        for fragment in TOOL_ARGS_FRAGMENTS:
            send({"type": "response.function_call_arguments.delta",
                  "item_id": "fc_mock", "output_index": 1, "delta": fragment},
                 event="response.function_call_arguments.delta")
            time.sleep(self.server.delay_ms / 1000)
        send({"type": "response.function_call_arguments.done",
              "item_id": "fc_mock", "output_index": 1,
              "arguments": TOOL_ARGS_JSON},
             event="response.function_call_arguments.done")
        send({"type": "response.output_item.done", "output_index": 1,
              "item": {"type": "function_call", "id": "fc_mock",
                       "call_id": "call_mock_1", "name": "get_weather",
                       "arguments": TOOL_ARGS_JSON}},
             event="response.output_item.done")

    def stream_anthropic(self, send, words: list[str]) -> None:
        send({"type": "message_start",
              "message": {"id": "msg_mock", "type": "message", "role": "assistant",
                          "content": [], "model": "claude-mock",
                          "usage": {"input_tokens": 28, "output_tokens": 1}}},
             event="message_start")
        send({"type": "content_block_start", "index": 0,
              "content_block": {"type": "text", "text": ""}},
             event="content_block_start")
        send({"type": "ping"}, event="ping")
        for word in words:
            send({"type": "content_block_delta", "index": 0,
                  "delta": {"type": "text_delta", "text": word + " "}},
                 event="content_block_delta")
            time.sleep(self.server.delay_ms / 1000)
        send({"type": "content_block_stop", "index": 0},
             event="content_block_stop")
        stop_reason = "end_turn"
        if self.server.tools:
            self.tool_call_anthropic(send)
            stop_reason = "tool_use"
        send({"type": "message_delta",
              "delta": {"stop_reason": stop_reason, "stop_sequence": None},
              "usage": {"output_tokens": len(REPLY) // 4}},
             event="message_delta")
        send({"type": "message_stop"}, event="message_stop")

    def tool_call_anthropic(self, send) -> None:
        send({"type": "content_block_start", "index": 1,
              "content_block": {"type": "tool_use", "id": "toolu_mock_1",
                                "name": "get_weather", "input": {}}},
             event="content_block_start")
        for fragment in TOOL_ARGS_FRAGMENTS:
            send({"type": "content_block_delta", "index": 1,
                  "delta": {"type": "input_json_delta", "partial_json": fragment}},
                 event="content_block_delta")
            time.sleep(self.server.delay_ms / 1000)
        send({"type": "content_block_stop", "index": 1},
             event="content_block_stop")

    def log_message(self, *args) -> None:  # quiet
        pass


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=8787)
    parser.add_argument("--delay-ms", type=int, default=120)
    parser.add_argument("--chunks", type=int, default=None,
                        help="cap the number of delta chunks (default: all words)")
    parser.add_argument("--api", choices=("chat", "responses", "anthropic"),
                        default="chat", help="wire protocol to speak (default: chat)")
    parser.add_argument("--tools", action="store_true",
                        help="append a streamed get_weather tool call after the text")
    args = parser.parse_args()

    server = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    server.delay_ms = args.delay_ms  # type: ignore[attr-defined]
    server.chunks = args.chunks  # type: ignore[attr-defined]
    server.api = args.api  # type: ignore[attr-defined]
    server.tools = args.tools  # type: ignore[attr-defined]
    print(f"mock SSE ({args.api}{', tools' if args.tools else ''}) "
          f"on http://127.0.0.1:{args.port} (delay {args.delay_ms}ms)")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
