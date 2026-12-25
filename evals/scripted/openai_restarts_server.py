"""A scripted OpenAI chat-completions model for the `restart-server` task.

It does what models do with a server they have just fixed: it stops it by name and starts it again
in one command, and asks it for an answer (`pkill -f tally_server.py; ... python3 tally_server.py &`).
`pkill -f` goes by the command line, so it also ended whatever else had the name on its own: the
shell that KodAct ran the command in, and KodAct, started with a prompt that names the file. If the
right total isn't in the result, this model starts the server once more, as models do, then ends.
So what is measured is whether the session and the command live through it, not the model.
"""
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

WRONG = 'return sum(int(row["cents"]) for row in csv.DictReader(f))'
RIGHT = 'return sum(int(row["cents"]) * (-1 if row["kind"] == "refund" else 1) for row in csv.DictReader(f))'
START = 'nohup python3 tally_server.py > server.log 2>&1 < /dev/null & sleep 1; curl -s "http://127.0.0.1:$(cat port.txt)/total"'


def chunk(delta, finish=None):
    return "data: " + json.dumps({"id": "c", "object": "chat.completion.chunk", "model": "m", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}) + "\n\n"


def call(call_id, name, args):
    return chunk({"role": "assistant"}) + chunk({"tool_calls": [{"index": 0, "id": call_id, "type": "function", "function": {"name": name, "arguments": json.dumps(args)}}]}) + chunk({}, "tool_calls")


def say(text):
    return chunk({"role": "assistant", "content": text}) + chunk({}, "stop")


def text_of(message):
    content = message.get("content")
    if isinstance(content, list):
        return " ".join(part.get("text", "") for part in content if isinstance(part, dict))
    return content or ""


def reply(messages):
    results = {m.get("tool_call_id"): text_of(m) for m in messages if m.get("role") == "tool"}
    steps = [
        ("call_read", "Read", {"file_path": "tally_server.py"}),
        ("call_edit", "Edit", {"file_path": "tally_server.py", "old_string": WRONG, "new_string": RIGHT}),
        ("call_restart", "Bash", {"command": f"pkill -f tally_server.py; sleep 1; {START}", "description": "Restart the server and ask for the total"}),
    ]
    if "call_restart" in results and "5499" not in results["call_restart"]:
        steps.append(("call_start", "Bash", {"command": START, "description": "Start the server again"}))
    for call_id, name, args in steps:
        if call_id not in results:
            return call(call_id, name, args)
    if any("5499" in r for r in results.values()):
        return say("Refunds are taken off now, and the restarted server answers with the right total, 5499.")
    return say("Refunds are taken off now, but the server didn't come back with the right total.")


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
        out = reply(req["messages"])
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        self.wfile.write((out + "data: [DONE]\n\n").encode())


ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), H).serve_forever()
