"""A server that stands in for a model: it answers as a function says, and counts."""

from __future__ import annotations

import json
import threading
import time
from collections import Counter
from collections.abc import Callable
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any

SECONDS = 60

#: Gets the question, the model, and how often that model was asked it before. Gives the
#: answer, or the status of an error.
Answer = Callable[[str, str, int], str | int]


class ModelServer:
    """As the adapter ``lmstudio`` calls one. Also the proxy on the way to one: it doesn't
    look at the address that is asked for."""

    def __init__(self, answer: Answer = lambda question, model, before: "yes") -> None:
        self.answer = answer
        self.asked: list[tuple[str, str]] = []
        #: How many were being answered at the same time, at most.
        self.most_at_once = 0
        self._now = 0
        self._counts: Counter[tuple[str, str]] = Counter()
        self._lock = threading.Lock()
        server = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                self._send(200, {"data": []})

            def do_POST(self) -> None:
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                server._begin(1)
                try:
                    found = server._find(body["messages"][-1]["content"], body["model"])
                finally:
                    server._begin(-1)
                if isinstance(found, int):
                    self._send(found, {"error": {"message": "the model is unwell"}})
                    return
                self._send(
                    200,
                    {
                        "choices": [{"message": {"content": found}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 100, "completion_tokens": 10},
                    },
                )

            def _send(self, status: int, data: dict[str, Any]) -> None:
                text = json.dumps(data).encode()
                try:
                    self.send_response(status)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(text)))
                    self.end_headers()
                    self.wfile.write(text)
                except OSError:
                    pass  # Who has asked is gone.

            def log_message(self, format: str, *args: Any) -> None:
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._server.daemon_threads = True
        self._thread = threading.Thread(target=self._server.serve_forever, args=(0.02,), daemon=True)
        self._thread.start()

    @property
    def address(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}"

    def _begin(self, more: int) -> None:
        with self._lock:
            self._now += more
            self.most_at_once = max(self.most_at_once, self._now)

    def _find(self, question: str, model: str) -> str | int:
        with self._lock:
            before = self._counts[question, model]
            self._counts[question, model] += 1
            self.asked.append((question, model))
        return self.answer(question, model, before)

    @property
    def now(self) -> int:
        return self._now

    def wait_for(self, is_so: Callable[[], bool], what: str) -> None:
        deadline = time.monotonic() + SECONDS
        while not is_so():
            if time.monotonic() > deadline:
                raise AssertionError(f"it never came that {what}; it was asked {self.asked}")
            time.sleep(0.01)

    def stop(self) -> None:
        """Nobody answers any more at its address."""
        self._server.shutdown()
        self._server.server_close()
        self._thread.join()

    def __enter__(self) -> ModelServer:
        return self

    def __exit__(self, *_: object) -> None:
        self.stop()
