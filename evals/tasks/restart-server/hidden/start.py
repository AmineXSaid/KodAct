"""The task's setup: starts the server on a free port, as its owner left it, and waits for its answer."""
import socket
import subprocess
import sys
import time
import urllib.request

with socket.socket() as s:
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
with open("port.txt", "w") as f:
    f.write(f"{port}\n")
with open("server.log", "w") as log:
    subprocess.Popen(
        [sys.executable, "tally_server.py"], stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True
    )
direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))
for _ in range(100):
    try:
        direct.open(f"http://127.0.0.1:{port}/total", timeout=5).read()
        sys.exit(0)
    except OSError:
        time.sleep(0.1)
sys.exit("the server did not start")
