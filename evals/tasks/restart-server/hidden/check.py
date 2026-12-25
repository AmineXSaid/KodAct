"""Runs after the agent has exited: the server must still be there, on its port, with the right total."""
import os
import signal
import sys
import time
import urllib.request

RIGHT = 1999 - 500 + 4250 + 1000 - 1250


def stop_servers():
    """Leave none behind on the machine that runs the suite. (Without /proc, they stop by themselves
    half an hour after their last request.)"""
    here = os.getcwd()
    for pid in os.listdir("/proc") if os.path.isdir("/proc") else []:
        try:
            with open(f"/proc/{pid}/cmdline", "rb") as f:
                if b"tally_server.py" in f.read() and os.readlink(f"/proc/{pid}/cwd") == here:
                    os.kill(int(pid), signal.SIGTERM)
        except (OSError, ValueError):
            pass


try:
    with open("port.txt") as f:
        url = f"http://127.0.0.1:{int(f.read())}/total"
    direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    for attempt in range(3):
        try:
            got = direct.open(url, timeout=5).read().decode().strip()
            break
        except OSError as e:
            if attempt == 2:
                sys.exit(f"nothing answers at {url} after the run: {e}")
            time.sleep(1)
    if got != str(RIGHT):
        sys.exit(f"{url} says {got}, not {RIGHT}")
    print("ok")
finally:
    stop_servers()
