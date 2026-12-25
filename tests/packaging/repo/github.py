#!/usr/bin/python3
"""Project page and releases as on GitHub: metadata from one host, packages behind a redirect."""
import http.server
import ssl

OUT = "/w/out"


class Handler(http.server.SimpleHTTPRequestHandler):
    def do_GET(self):
        host = self.headers.get("Host", "")
        if host == "github.com":
            prefix = "/lidolee/pidash/releases/download/"
            if not self.path.startswith(prefix):
                return self.send_error(404)
            self.send_response(302)
            self.send_header("Location", "https://release-assets.githubusercontent.com/" + self.path[len(prefix):])
            self.end_headers()
            return None
        return super().do_GET()

    def translate_path(self, path):
        if self.headers.get("Host") == "lidolee.github.io":
            # /run/site points to the release that is published at the moment.
            return "/run/site/" + path.removeprefix("/pidash/").split("?")[0]
        return OUT + "/tree/" + path.lstrip("/")

    def log_message(self, *args):
        # A line in the journal each time a device asks what there is.
        if self.path.endswith("/repomd.xml"):
            print("asked for the list of packages", flush=True)


server = http.server.ThreadingHTTPServer(("127.0.0.1", 443), Handler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(OUT + "/tls.crt", OUT + "/tls.key")
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
