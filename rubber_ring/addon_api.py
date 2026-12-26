"""HTTP routes of the add-on platform, independent of any particular web server.

The desktop application's request handler hands every add-on related request to
:func:`route`, which answers with ``(status, payload)`` or ``None`` when the
path is not an add-on route. Keeping the routes here means they can be tested
without the Windows desktop overlay, and any other host could serve them too.

Routes (all on the one loopback server)::

    GET  /addons                                   list folder add-ons and connected add-ons
    POST /addons/<id>/start | stop | config        control from the web panel
    POST /addons/<id>/approve | deny               allow or refuse a program that connected over HTTP
    POST /addons/approvals/reset                   forget those decisions
    POST /addons/<id>/actions/<action>             run an action the add-on contributed
    GET  /addons/<id>/log?lines=200                the tail of the add-on's log file (panel log viewer)

    POST /v1/addons/register                       a process started by the base app announces its controls
    POST /v1/addons/heartbeat                      ... and keeps them alive

    POST /v1/addons/connect                        a program started anywhere connects itself
    GET  /v1/addons/<id>/poll?wait=10              ... receives settings changes and action requests
    POST /v1/addons/<id>/results                   ... answers an action request
    GET  /v1/addons/<id>/config                    ... reads its own settings (secrets included)
    POST /v1/addons/<id>/disconnect                ... leaves

Calls from a connected add-on carry its session token in ``X-Rubber-Ring-Addon-Token``.
"""
from __future__ import annotations

import json
import re
import subprocess
import time
from typing import Any, Callable
from urllib.parse import parse_qs

from .addons import AddonConflict, AddonDenied, AddonGone, AddonHost

TOKEN_HEADER = "X-Rubber-Ring-Addon-Token"
_ID = r"([a-z0-9][a-z0-9-]{0,63})"
_CONTROL = re.compile(rf"/addons/{_ID}/(start|stop|config|approve|deny)")
_RESET = "/addons/approvals/reset"
_LOG = re.compile(rf"/addons/{_ID}/log")
_ACTION = re.compile(rf"/addons/{_ID}/actions/([a-z0-9][a-z0-9-]{{0,47}})")
_SESSION = re.compile(rf"/v1/addons/{_ID}/(poll|results|config|disconnect)")

Response = "tuple[int, dict[str, Any]]"


def _mark(runtime: Any, addon_id: str, status: str) -> None:
    if runtime is None:
        return
    with runtime.lock:
        runtime.integrations[addon_id] = {"status": status, "updated_at": time.time()}


def _forget_if_gone(runtime: Any, addon_id: str, host: AddonHost) -> None:
    """Integration status follows the connection: drop it when the add-on left entirely."""
    if runtime is None:
        return
    with runtime.lock:
        if addon_id in runtime.integrations:
            runtime.integrations[addon_id] = {"status": "stopped", "updated_at": time.time()}


def route(host: AddonHost | None, runtime: Any, method: str, path: str, query: str,
          headers: Callable[[str], str], read_json: Callable[[], Any]) -> "tuple[int, dict[str, Any]] | None":
    """Answer an add-on request, or return None when ``path`` is not one of ours."""
    control, action, session = _CONTROL.fullmatch(path), _ACTION.fullmatch(path), _SESSION.fullmatch(path)
    log = _LOG.fullmatch(path)
    is_ours = (path in ("/addons", _RESET) or path.startswith("/v1/addons/") or bool(control or action or log))
    if not is_ours:
        return None
    if host is None:
        return 503, {"error": "The add-on runtime is unavailable."}
    token = headers(TOKEN_HEADER) or ""
    try:
        if method == "GET" and path == "/addons":
            integrations: dict[str, Any] = {}
            if runtime is not None:
                with runtime.lock:
                    integrations = dict(runtime.integrations)
            return 200, host.list_addons(integrations)

        if method == "GET" and log:
            lines = parse_qs(query).get("lines", ["200"])[0]
            try:
                return 200, host.read_log(log.group(1), int(lines) if lines.isdigit() else 200)
            except KeyError:
                return 404, {"error": f"Unknown add-on '{log.group(1)}'."}

        if method == "POST" and path == "/v1/addons/register":
            payload = _object(read_json())
            addon_id = str(payload.get("addon_id", ""))
            result = host.register_runtime(addon_id, token, payload.get("manifest"))
            _mark(runtime, addon_id, "registered")
            return 200, result

        if method == "POST" and path == "/v1/addons/heartbeat":
            payload = _object(read_json())
            return 200, host.heartbeat(str(payload.get("addon_id", "")), token)

        if method == "POST" and path == "/v1/addons/connect":
            payload = _object(read_json())
            addon_id = str(payload.get("addon_id", ""))
            result = host.connect_external(addon_id, payload.get("manifest"), token)
            _mark(runtime, addon_id, "registered" if result.get("approval") == "approved" else "waiting-approval")
            return 200, result

        if session:
            addon_id, operation = session.groups()
            if operation == "poll" and method == "GET":
                wait = parse_qs(query).get("wait", ["10"])[0]
                try:
                    wait_seconds = float(wait)
                except ValueError:
                    wait_seconds = 10.0
                return 200, host.poll(addon_id, token, wait_seconds)
            if operation == "config" and method == "GET":
                return 200, {"config": host.get_config(addon_id, token)}
            if operation == "results" and method == "POST":
                payload = _object(read_json())
                return 200, host.post_result(addon_id, token, str(payload.get("request_id", "")),
                                             bool(payload.get("ok", True)), str(payload.get("output", "")))
            if operation == "disconnect" and method == "POST":
                result = host.disconnect_external(addon_id, token)
                _forget_if_gone(runtime, addon_id, host)
                return 200, result
            return 405, {"error": "Method not allowed."}

        if method == "POST" and path == _RESET:
            return 200, {"reset": True, **host.reset_approvals()}

        if method == "POST" and control:
            addon_id, operation = control.groups()
            payload = read_json() if _has_body(headers) else {}
            if operation == "start":
                return 202, {"started": True, **host.start(addon_id)}
            if operation in ("approve", "deny"):
                result = host.decide(addon_id, operation == "approve")
                _mark(runtime, addon_id, "registered") if operation == "approve" else _forget_if_gone(runtime, addon_id, host)
                return 200, result
            if operation == "stop":
                result = host.stop(addon_id)
                _forget_if_gone(runtime, addon_id, host)
                return 200, {"stopped": True, **result}
            return 200, {"saved": True, "config": host.save_config(addon_id, payload)}

        if method == "POST" and action:
            addon_id, action_id = action.groups()
            if _has_body(headers):
                read_json()
            return 200, host.run_action(addon_id, action_id)
    except AddonConflict as error:
        return 409, {"error": str(error)}
    except AddonGone as error:
        return 410, {"error": str(error)}
    except AddonDenied as error:
        return 403, {"error": str(error), "denied": True}
    except PermissionError as error:
        return 403, {"error": str(error)}
    except TimeoutError as error:
        return 504, {"error": str(error)}
    except (UnicodeDecodeError, json.JSONDecodeError, ValueError, RuntimeError, OSError, subprocess.TimeoutExpired) as error:
        return 400, {"error": str(error)}
    return 405, {"error": "Method not allowed."}


def _has_body(headers: Callable[[str], str]) -> bool:
    try:
        return int(headers("Content-Length") or 0) > 0
    except ValueError:
        return False


def _object(value: Any) -> dict[str, Any]:
    if not isinstance(value, dict):
        raise ValueError("The request body must be a JSON object.")
    return value
