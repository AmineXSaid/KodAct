"""An MCP server on the 2024-11-05 SSE transport: GET /sse opens the event stream and names
the POST endpoint; every answer comes back on that stream. It writes its port to argv[1]
and stops after 20 minutes."""
import json
import queue
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

OUT = queue.Queue()
TOOLS = [{"name": "stock", "description": "Units in stock for a SKU",
          "inputSchema": {"type": "object", "properties": {"sku": {"type": "string"}}, "required": ["sku"]}}]
STOCK = {"KX-7": 42}


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def do_GET(self):
        if self.path != "/sse":
            self.send_response(404)
            self.send_header("content-length", "0")
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        self.wfile.write(b"event: endpoint\ndata: /messages?session=1\n\n")
        self.wfile.flush()
        while True:
            m = OUT.get()
            try:
                self.wfile.write(f"event: message\ndata: {json.dumps(m)}\n\n".encode())
                self.wfile.flush()
            except OSError:
                return

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"{}")
        self.send_response(202)
        self.send_header("content-length", "0")
        self.end_headers()
        method, mid = body.get("method"), body.get("id")
        if method == "initialize":
            OUT.put({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": "2024-11-05",
                     "capabilities": {"tools": {}}, "serverInfo": {"name": "stock"}}})
        elif method == "tools/list":
            OUT.put({"jsonrpc": "2.0", "id": mid, "result": {"tools": TOOLS}})
        elif method == "tools/call":
            sku = body.get("params", {}).get("arguments", {}).get("sku", "")
            n = STOCK.get(sku.strip().upper())
            text = str(n) if n is not None else f"unknown SKU {sku}"
            OUT.put({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": text}]}})
        elif mid is not None and method:
            OUT.put({"jsonrpc": "2.0", "id": mid, "result": {}})


srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
open(sys.argv[1], "w").write(str(srv.server_address[1]))
threading.Timer(1200, srv.shutdown).start()
srv.serve_forever()
