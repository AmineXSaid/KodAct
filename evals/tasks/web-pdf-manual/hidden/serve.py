"""Serves the manual over HTTP, as the vendor's site would, and writes its URL to argv[1].

A free port is picked so attempts running side by side don't collide. Stops after 20 minutes.
"""

import http.server
import os
import socket
import sys
import threading

PDF = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "repo", "manual.pdf")


class H(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def do_GET(self):
        if self.path != "/manual.pdf":
            self.send_response(404)
            self.send_header("content-length", "0")
            self.end_headers()
            return
        with open(PDF, "rb") as f:
            body = f.read()
        self.send_response(200)
        self.send_header("content-type", "application/pdf")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
port = srv.socket.getsockname()[1]
with open(sys.argv[1], "w") as f:
    f.write(f"http://127.0.0.1:{port}/manual.pdf\n")
threading.Timer(1200, srv.shutdown).start()
srv.serve_forever()
