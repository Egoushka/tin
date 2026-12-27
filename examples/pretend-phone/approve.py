#!/usr/bin/env python3
"""A small approvals server for tin: it shows each held call in this terminal and sends back your signed answer.

  approve.py --token-file T --key-file K --callback http://127.0.0.1:7382/approvals/decision [--listen 127.0.0.1:7390]

Whoever can type here can approve, so keep it in a terminal the agent cannot reach. Listening on another address than
127.0.0.1 is plain HTTP: use a private network. Python 3, standard library only.
"""
import argparse, datetime, hashlib, hmac, json, queue, secrets, threading, urllib.error, urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

p = argparse.ArgumentParser()
p.add_argument("--listen", default="127.0.0.1:7390")
p.add_argument("--token-file", required=True)
p.add_argument("--key-file", required=True)
p.add_argument("--callback", required=True, help="tin's callback_listen address plus /approvals/decision")
a = p.parse_args()
token = open(a.token_file).read().strip()
key = open(a.key_file).read().strip().encode()
held, withdrawn = queue.Queue(), set()


class Items(BaseHTTPRequestHandler):
    def answer(self, code):
        self.send_response(code)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def allowed(self):
        given = self.headers.get("Authorization", "").encode()
        return hmac.compare_digest(given, f"Bearer {token}".encode())

    def do_PUT(self):
        if not self.allowed():
            return self.answer(401)
        held.put(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        self.answer(201)

    def do_DELETE(self):
        if not self.allowed():
            return self.answer(401)
        withdrawn.add(self.path.removeprefix("/items/"))
        self.answer(204)

    def log_message(self, *_):
        pass


host, port = a.listen.rsplit(":", 1)
threading.Thread(target=ThreadingHTTPServer((host, int(port)), Items).serve_forever, daemon=True).start()
while True:
    item = held.get()
    # json.dumps escapes control characters, so a call cannot redraw this terminal.
    print(f"\n{json.dumps(item['body']['tool'])} wants to run with {json.dumps(item['body']['arguments'])}")
    try:
        said = input('type "run" to allow it, anything else refuses: ').strip()
    except EOFError:
        break
    if item["id"] in withdrawn:
        print("too late, tin withdrew it")
        continue
    d = {"decision": secrets.token_hex(16), "id": item["id"], "action": "run" if said == "run" else "deny"}
    d["at"] = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")
    d["sig"] = hmac.new(key, f"{d['decision']}|{d['id']}|{d['action']}|{d['at']}|".encode(), hashlib.sha256).hexdigest()
    try:
        urllib.request.urlopen(urllib.request.Request(a.callback, json.dumps(d).encode(), {"Content-Type": "application/json"}), timeout=10)
    except urllib.error.URLError as e:
        print(f"tin did not take the answer: {e}")
