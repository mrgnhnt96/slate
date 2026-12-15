"""A small HTTP API for scripting.slate's http lines, started by prove.sh.

  python3 api.py <port-file>

Binds 127.0.0.1 on a free port, writes the port to <port-file>, and serves
until it is killed:

  GET    /users           the users, as JSON
  POST   /users           adds one from the JSON body: 201 and the user, with a
                          session token that the report must mask
  GET    /users/<name>    {"name": <the path segment, percent-decoded>}
  DELETE /users/<id>      204, or 404 when there's no such user
  GET    /echo?<query>    what was asked: method, path, query, headers, body
  GET    /old             302 to /users (slate doesn't follow it)
  GET    /state           {"made": [ids], "deleted": [ids]}, for prove.sh
  anything else           404, as text
"""
import json
import sys
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

USERS = [
    {"id": 1, "name": "Ann", "email": "ann@example.com", "age": 34, "tags": ["admin", "red"]},
    {"id": 2, "name": "Bo", "email": "bo@example.com", "age": 27, "tags": ["blue"]},
    {"id": 3, "name": "Cy", "email": "cy@example.com", "age": 41, "tags": ["red", "green"]},
]
MADE, DELETED = [], []


class Api(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, value=None, text=None, headers=()):
        body = b""
        if value is not None:
            body = json.dumps(value).encode()
        elif text is not None:
            body = text.encode()
        self.send_response(status)
        if value is not None:
            self.send_header("Content-Type", "application/json")
        elif text is not None:
            self.send_header("Content-Type", "text/plain; charset=utf-8")
        for name, value in headers:
            self.send_header(name, value)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def body(self):
        n = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(n).decode() if n else ""
        if "json" in (self.headers.get("Content-Type") or ""):
            return json.loads(raw) if raw else None
        return raw

    def route(self):
        url = urllib.parse.urlsplit(self.path)
        parts = [urllib.parse.unquote(p) for p in url.path.split("/")[1:]]
        return url, parts

    def do_GET(self):
        url, parts = self.route()
        if parts == ["users"]:
            self.reply(200, USERS + MADE)
        elif len(parts) == 2 and parts[0] == "users":
            self.reply(200, {"name": parts[1]})
        elif parts == ["echo"]:
            self.echo(url)
        elif parts == ["old"]:
            self.reply(302, text="moved", headers=[("Location", "/users")])
        elif parts == ["state"]:
            self.reply(200, {"made": [u["id"] for u in MADE], "deleted": DELETED})
        else:
            self.reply(404, text="no such page")

    def do_POST(self):
        url, parts = self.route()
        if parts == ["users"]:
            user = dict(self.body() or {})
            user["id"] = 100 + len(MADE)
            MADE.append(user)
            self.reply(201, dict(user, session_token="tok-%d-not-for-reports" % user["id"]))
        elif parts == ["echo"]:
            self.echo(url)
        else:
            self.reply(404, text="no such page")

    def do_DELETE(self):
        _, parts = self.route()
        if len(parts) == 2 and parts[0] == "users":
            ids = [u["id"] for u in MADE]
            if parts[1].isdigit() and int(parts[1]) in ids:
                DELETED.append(int(parts[1]))
                MADE.pop(ids.index(int(parts[1])))
                self.reply(204)
                return
        self.reply(404, text="no such user")

    def echo(self, url):
        self.reply(200, {
            "method": self.command,
            "path": url.path,
            "query": dict(urllib.parse.parse_qsl(url.query)),
            "headers": {k.lower(): v for k, v in self.headers.items()},
            "body": self.body(),
        })


server = ThreadingHTTPServer(("127.0.0.1", 0), Api)
with open(sys.argv[1], "w") as f:
    f.write(str(server.server_address[1]))
server.serve_forever()
