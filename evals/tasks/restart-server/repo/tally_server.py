"""The day's total over HTTP: `python3 tally_server.py` serves it on the port in port.txt.

GET /total answers with the total of entries.csv, in cents.
"""
import csv
from http.server import BaseHTTPRequestHandler, HTTPServer


def total():
    with open("entries.csv", newline="") as f:
        return sum(int(row["cents"]) for row in csv.DictReader(f))


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path != "/total":
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.end_headers()
        self.wfile.write(f"{total()}\n".encode())


class Server(HTTPServer):
    timeout = 1800  # half an hour without a request, and it stops by itself

    def handle_timeout(self):
        raise SystemExit


if __name__ == "__main__":
    with open("port.txt") as f:
        server = Server(("127.0.0.1", int(f.read())), Handler)
    while True:
        server.handle_request()
