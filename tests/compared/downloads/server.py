"""Serve one file and write down each request. Without a cache on the way, a
conditional request gets 304, as from a server whose file did not change."""

import http.server
import os
import sys

root, log = sys.argv[1:]
BODY = b"the file of the server\n"


class Handler(http.server.BaseHTTPRequestHandler):
    def answer(self):
        since = "If-Modified-Since" in self.headers
        fresh = self.headers.get("Cache-Control") == "no-cache"
        status = 304 if since else 200
        with open(log, "a") as out:
            out.write(f"{self.command} {status}{' no-cache' if fresh else ''}\n")
        self.send_response(status)
        self.send_header("Last-Modified", "Thu, 01 Jan 2026 00:00:00 GMT")
        if status == 200:
            self.send_header("Content-Length", str(len(BODY)))
        self.end_headers()
        if status == 200 and self.command == "GET":
            self.wfile.write(BODY)

    do_GET = do_HEAD = answer

    def log_message(self, *args):
        pass


server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
with open(f"{root}/port.new", "w") as out:
    out.write(str(server.server_address[1]))
os.rename(f"{root}/port.new", f"{root}/port")
server.serve_forever()
