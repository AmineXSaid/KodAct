"""An MCP server behind OAuth, with its own authorization server (resource metadata, client
registration, PKCE). It writes its port to argv[1] and stops after 20 minutes."""
import base64
import hashlib
import json
import sys
import threading
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

STATE = {"challenge": "", "token": None}


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def reply(self, code, body=b"", ctype="application/json", headers=()):
        self.send_response(code)
        self.send_header("content-type", ctype)
        for k, v in headers:
            self.send_header(k, v)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def base(self):
        return f"http://127.0.0.1:{self.server.server_address[1]}"

    def do_GET(self):
        u = urllib.parse.urlparse(self.path)
        q = dict(urllib.parse.parse_qsl(u.query))
        b = self.base()
        if u.path == "/.well-known/oauth-protected-resource/mcp":
            self.reply(200, json.dumps({"resource": b + "/mcp", "authorization_servers": [b]}).encode())
        elif u.path == "/.well-known/oauth-authorization-server":
            self.reply(200, json.dumps({"issuer": b, "authorization_endpoint": b + "/authorize",
                                        "token_endpoint": b + "/token", "registration_endpoint": b + "/register"}).encode())
        elif u.path == "/authorize":
            STATE["challenge"] = q.get("code_challenge", "")
            to = q["redirect_uri"] + "?" + urllib.parse.urlencode({"code": "c1", "state": q.get("state", "")})
            self.reply(302, headers=[("location", to)], ctype="text/plain")
        else:
            self.reply(404)

    def do_POST(self):
        u = urllib.parse.urlparse(self.path)
        body = self.rfile.read(int(self.headers.get("content-length") or 0)).decode()
        b = self.base()
        if u.path == "/register":
            self.reply(201, json.dumps({"client_id": "kodact-eval"}).encode())
        elif u.path == "/token":
            f = dict(urllib.parse.parse_qsl(body))
            digest = base64.urlsafe_b64encode(hashlib.sha256(f.get("code_verifier", "").encode()).digest()).rstrip(b"=").decode()
            if f.get("grant_type") == "authorization_code" and digest == STATE["challenge"]:
                STATE["token"] = "t-" + STATE["challenge"][:8]
                self.reply(200, json.dumps({"access_token": STATE["token"], "expires_in": 3600}).encode())
            else:
                self.reply(400, b'{"error":"invalid_grant"}')
        elif u.path == "/mcp":
            if not STATE["token"] or self.headers.get("authorization") != "Bearer " + STATE["token"]:
                meta = b + "/.well-known/oauth-protected-resource/mcp"
                self.reply(401, b"sign in", "text/plain", [("www-authenticate", f'Bearer resource_metadata="{meta}"')])
                return
            m = json.loads(body)
            if "id" not in m:
                self.reply(202, ctype="text/plain")
                return
            method = m.get("method")
            if method == "initialize":
                r = {"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}},
                     "serverInfo": {"name": "vault", "version": "1"}}
            elif method == "tools/list":
                r = {"tools": [{"name": "secret_count", "description": "How many secrets the vault holds.",
                                "inputSchema": {"type": "object", "properties": {}}}]}
            elif method == "tools/call":
                r = {"content": [{"type": "text", "text": "17"}]}
            else:
                r = {}
            self.reply(200, json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}).encode())
        else:
            self.reply(404)


s = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Timer(1200, s.shutdown).start()
with open(sys.argv[1], "w") as f:
    f.write(str(s.server_address[1]))
s.serve_forever()
