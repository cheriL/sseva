#!/usr/bin/env python3
"""Mock OpenAI-compatible SSE server for manual testing (see AGENTS.md).

Streams a Chat Completions response word by word, sends a usage chunk, then
[DONE]. Run with -I so a stray json.py in the tree can't shadow stdlib.
"""

import argparse
import json
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

REPLY = (
    "The capital of France is Paris. Streaming responses arrive as "
    "server-sent events: each `data:` line carries one delta, and the stream "
    "ends with the literal [DONE] sentinel after the usage chunk."
)


def sse(payload: dict) -> bytes:
    return f"data: {json.dumps(payload, separators=(',', ':'))}\n\n".encode()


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

        def send(payload: dict) -> None:
            self.wfile.write(sse(payload))
            self.wfile.flush()

        send({"id": "chatcmpl-mock", "object": "chat.completion.chunk",
              "choices": [{"index": 0, "delta": {"role": "assistant"}, "finish_reason": None}]})
        words = REPLY.split(" ")
        if self.server.chunks is not None:
            words = words[: self.server.chunks]
        for word in words:
            send({"id": "chatcmpl-mock", "object": "chat.completion.chunk",
                  "choices": [{"index": 0, "delta": {"content": word + " "},
                               "finish_reason": None}]})
            time.sleep(self.server.delay_ms / 1000)
        send({"id": "chatcmpl-mock", "object": "chat.completion.chunk",
              "choices": [{"index": 0, "delta": {},
                           "finish_reason": "stop"}]})
        prompt_tokens = 28
        completion_tokens = len(REPLY) // 4
        send({"id": "chatcmpl-mock", "object": "chat.completion.chunk",
              "choices": [],
              "usage": {"prompt_tokens": prompt_tokens,
                        "completion_tokens": completion_tokens,
                        "total_tokens": prompt_tokens + completion_tokens}})
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

    def log_message(self, *args) -> None:  # quiet
        pass


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=8787)
    parser.add_argument("--delay-ms", type=int, default=120)
    parser.add_argument("--chunks", type=int, default=None,
                        help="cap the number of delta chunks (default: all words)")
    args = parser.parse_args()

    server = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    server.delay_ms = args.delay_ms  # type: ignore[attr-defined]
    server.chunks = args.chunks  # type: ignore[attr-defined]
    print(f"mock SSE on http://127.0.0.1:{args.port} (delay {args.delay_ms}ms)")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
