#!/usr/bin/python3
"""Stand-in for the program: reports ready, answers the two addresses the updater asks."""
import http.server
import os
import signal
import socket
import threading
import time

BAD = "@BAD@" == "bad"


def notify(text):
    path = os.environ.get("NOTIFY_SOCKET")
    if path:
        with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as s:
            s.sendto(text, "\0" + path[1:] if path[0] == "@" else path)


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        healthy = not (BAD and self.path == "/healthz")
        self.send_response(200 if healthy else 500)
        self.end_headers()
        self.wfile.write(b'{"blocked":null}')

    def log_message(self, *args):
        pass


def restart(*_):
    """Like src/helper.rs: asks the root helper, and exits by itself if that does not come."""
    with open(os.path.join(os.environ["RUNTIME_DIRECTORY"], "restart"), "w"):
        time.sleep(10)
    os._exit(1)


signal.signal(signal.SIGUSR1, restart)
server = http.server.ThreadingHTTPServer(("127.0.0.1", 80), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
notify(b"READY=1")
while True:
    notify(b"WATCHDOG=1")
    time.sleep(20)
