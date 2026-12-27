"""Label every new issue. GitHub sends it to this server."""

import hashlib
import hmac
import json
import os
import subprocess
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from label import label

SECRET = os.environ["WEBHOOK_SECRET"].encode()
LABELS = {"parser", "output", "docs", "speed"}
workers = ThreadPoolExecutor(max_workers=2)


def add_label(event):
    issue = event["issue"]
    try:
        word = label(f"{issue['title']}\n\n{issue['body'] or ''}")
    except Exception as error:
        print(f"{issue['number']}: {error}", flush=True)
        return
    word = word.strip(" .\n").lower()
    if word in LABELS:
        subprocess.run([
            "gh", "issue", "edit", str(issue["number"]),
            "--repo", event["repository"]["full_name"],
            "--add-label", word,
        ], check=False)


class Hook(BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        want = hmac.new(SECRET, body, hashlib.sha256).hexdigest()
        got = self.headers.get("X-Hub-Signature-256", "")
        if not hmac.compare_digest(f"sha256={want}", got):
            self.send_error(401)
            return
        event = json.loads(body)
        if event.get("action") == "opened" and "issue" in event:
            workers.submit(add_label, event)
        self.send_response(202)
        self.end_headers()


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", 8000), Hook).serve_forever()
