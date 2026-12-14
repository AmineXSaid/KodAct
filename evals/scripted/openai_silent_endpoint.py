"""A scripted OpenAI chat-completions endpoint for the `silent-endpoint` task.

Its first reply opens the stream, sends one second of reasoning, then nothing for SILENCE
seconds (default 120), as the endpoint did in the field test of 2026-12-14 (M1: "Working…
(136s)", then "A reply reasoned for 136 s"). Any later request writes status.txt and ends.
What is measured is how long KodAct waits on a silent stream and what it calls it: the
time-box notice must say "No reply for N s (1 s of it reasoning)", never "reasoned".
"""
import json, sys, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SILENCE = float(sys.argv[2]) if len(sys.argv) > 2 else 120.0


def chunk(delta, finish=None):
    return "data: " + json.dumps({"id": "c", "object": "chat.completion.chunk", "model": "m", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}) + "\n\n"


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        b = json.dumps({"data": [{"id": "m"}]}).encode()
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b)

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))))
        done = {m.get("tool_call_id") for m in req["messages"] if m["role"] == "tool"}
        text = json.dumps(req["messages"])
        # A new run's first request: no reply yet, and no time-box note sent back.
        first = not any(m["role"] == "assistant" for m in req["messages"]) and "time is up" not in text
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        try:
            if first:
                self.wfile.write(chunk({"role": "assistant", "reasoning_content": "Write READY."}).encode())
                self.wfile.flush()
                time.sleep(SILENCE)
                out = chunk({"content": "READY written."}) + chunk({}, "stop")
            elif "call_Write" in done:
                out = chunk({"role": "assistant", "content": "status.txt holds READY."}) + chunk({}, "stop")
            else:
                args = json.dumps({"file_path": "status.txt", "content": "READY"})
                out = chunk({"role": "assistant"}) + chunk({"tool_calls": [{"index": 0, "id": "call_Write", "type": "function", "function": {"name": "Write", "arguments": args}}]}) + chunk({}, "tool_calls")
            self.wfile.write((out + "data: [DONE]\n\n").encode())
        except (BrokenPipeError, ConnectionResetError):
            pass  # KodAct dropped the stream: the time-box stopped it.


ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), H).serve_forever()
