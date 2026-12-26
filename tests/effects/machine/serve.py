"""Serves the files of the directory www of a case on 127.0.0.1:8080, and notes
every request in the list of the calls."""

import http.server


class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args):
        super().__init__(*args, directory="/effects/case/www")

    def log_message(self, *args):
        pass

    def send_response(self, code, message=None):
        with open("/effects/calls", "a", encoding="utf-8") as calls:
            calls.write(f"{self.command} {self.path} {code}\0")
        super().send_response(code, message)


http.server.ThreadingHTTPServer(("127.0.0.1", 8080), Handler).serve_forever()
