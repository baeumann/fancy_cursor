"""A real loopback HTTP server that serves only the add-on platform routes (no desktop overlay needed)."""
from __future__ import annotations

import json
import socket
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import SimpleNamespace
from urllib.parse import urlparse

from rubber_ring import addon_api
from rubber_ring.guard import check_request
from rubber_ring.addons import API_VERSION, AddonHost


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


class _Handler(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def _read_json(self):
        length = int(self.headers.get("Content-Length", "0") or 0)
        if length <= 0:
            raise ValueError("The request body is empty.")
        return json.loads(self.rfile.read(length).decode("utf-8"))

    def _serve(self, method: str):
        parsed = urlparse(self.path)
        refused = check_request(lambda name: self.headers.get(name, ""), self.server.server_address[1])
        if refused:
            body = json.dumps({"error": refused}).encode("utf-8")
            self.send_response(403)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if method == "GET" and parsed.path == "/v1/health":
            status, payload = 200, {"status": "ok", "api_version": API_VERSION, "addon_config_dir": str(self.server.host.config_dir)}
        elif method == "POST" and parsed.path == "/v1/toast":
            try:
                toast = self._read_json()
            except ValueError:
                toast = {}
            self.server.toasts.append(toast)
            status, payload = 200, {"ok": True}
        else:
            result = addon_api.route(self.server.host, self.server.runtime, method, parsed.path, parsed.query,
                                     lambda name: self.headers.get(name, ""), self._read_json)
            status, payload = result if result is not None else (404, {"error": "Not found"})
        body = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        try:
            self.wfile.write(body)
        except OSError:
            pass

    def do_GET(self):  # noqa: N802
        self._serve("GET")

    def do_POST(self):  # noqa: N802
        self._serve("POST")


class PlatformServer:
    """The add-on platform on a loopback port: an AddonHost plus the routes the desktop app serves."""

    def __init__(self, install_dir: Path | None = None, port: int | None = None, require_approval: bool = False):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(install_dir) if install_dir else Path(self.tmp.name)
        self.port = port or free_port()
        self.url = f"http://127.0.0.1:{self.port}"
        self.host = AddonHost(self.root, Path(self.tmp.name) / "user", self.url, require_approval=require_approval)
        self.runtime = SimpleNamespace(lock=threading.RLock(), integrations={})
        self.toasts: list[dict] = []
        self.http: ThreadingHTTPServer | None = None

    def start(self) -> "PlatformServer":
        self.http = ThreadingHTTPServer(("127.0.0.1", self.port), _Handler)
        self.http.daemon_threads = True
        self.http.host, self.http.runtime, self.http.toasts = self.host, self.runtime, self.toasts
        threading.Thread(target=self.http.serve_forever, daemon=True).start()
        return self

    def stop(self) -> None:
        if self.http is not None:
            self.http.shutdown()
            self.http.server_close()
            self.http = None

    def close(self) -> None:
        self.stop()
        self.host.close()
        self.tmp.cleanup()

    def get(self, path: str):
        from urllib.request import urlopen
        with urlopen(self.url + path, timeout=10) as response:
            return json.loads(response.read().decode("utf-8"))

    def post(self, path: str, payload: dict | None = None):
        """Returns (status, body) and does not raise on HTTP errors."""
        from urllib.error import HTTPError
        from urllib.request import Request, urlopen
        data = json.dumps(payload if payload is not None else {}).encode("utf-8")
        try:
            with urlopen(Request(self.url + path, data=data, headers={"Content-Type": "application/json"}, method="POST"), timeout=40) as response:
                return response.status, json.loads(response.read().decode("utf-8"))
        except HTTPError as error:
            return error.code, json.loads(error.read().decode("utf-8"))

    def get_status(self, path: str):
        """Like get(), but returns (status, body) and does not raise on HTTP errors."""
        from urllib.error import HTTPError
        try:
            from urllib.request import urlopen
            with urlopen(self.url + path, timeout=10) as response:
                return response.status, json.loads(response.read().decode("utf-8"))
        except HTTPError as error:
            return error.code, json.loads(error.read().decode("utf-8"))

    def addon(self, addon_id: str):
        return next((item for item in self.get("/addons")["addons"] if item["id"] == addon_id), None)
