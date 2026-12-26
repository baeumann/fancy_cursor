"""Keep web pages out of the local API.

The API listens on ``127.0.0.1`` only, but a web page you have open in your browser can still
*send* requests to it (a ``fetch`` or a form post to ``http://127.0.0.1:8765``), and a hostile
DNS name can point at your own PC ("DNS rebinding"). Programs on your PC are not affected by
any of this: they send no ``Origin`` and talk to ``127.0.0.1`` directly.

So every request must pass two checks, whatever its route:

* the ``Host`` header names this very server (loopback address and our port), and
* if the browser says where the request comes from (``Origin`` / ``Sec-Fetch-Site``), that is
  the control panel itself (or the OBS Browser Source), never another site.
"""
from __future__ import annotations

from typing import Callable

_SAFE_FETCH_SITES = {"", "same-origin", "none"}


def allowed_hosts(port: int) -> set[str]:
    return {f"127.0.0.1:{port}", f"localhost:{port}", f"[::1]:{port}"}


def check_request(header: Callable[[str], str], port: int) -> str | None:
    """None if the request may proceed, otherwise the reason it is refused."""
    hosts = allowed_hosts(port)
    host = (header("Host") or "").strip().lower()
    if host and host not in hosts:
        return "Unexpected Host header: the Rubber Ring API only answers requests addressed to the local loopback address."
    origin = (header("Origin") or "").strip().lower()
    if origin and origin not in {f"http://{item}" for item in hosts}:
        return "Requests from other web sites are not allowed."
    if (header("Sec-Fetch-Site") or "").strip().lower() not in _SAFE_FETCH_SITES:
        return "Requests from other web sites are not allowed."
    return None
