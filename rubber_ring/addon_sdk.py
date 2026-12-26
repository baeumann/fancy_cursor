"""Client helper for add-ons: contribute controls to the Rubber Ring web panel.

An add-on is any program that talks to the base app's one loopback API. It can
reach the platform in two ways, and this module handles both with one call::

    from rubber_ring.addon_sdk import connect_addon

    connection = connect_addon(MANIFEST, addon_id="my-addon", on_action=handle_action)
    ... use connection.config, post notifications to /v1/events ...

* **Started by Rubber Ring** (an executable in the ``addons/`` folder): the base
  app injects ``RUBBER_RING_ADDON_ID`` and a one-process token; the controls are
  registered with that token and kept alive by a heartbeat.
* **Started by anyone else** (by hand, a script, another language): no folder is
  needed. The add-on connects over HTTP, its controls appear in the web panel
  while it runs, and settings changes and button presses reach it through a
  long-poll. If Rubber Ring is not running yet, or is restarted, the add-on
  keeps trying and connects as soon as it can.

Any language can do the HTTP side: see ``addons/README.md`` for the plain
protocol. Rubber Ring stays the only HTTP server; this module only makes requests.
"""
from __future__ import annotations

import _thread
import atexit
import json
import logging
import os
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any, Callable
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

LOG = logging.getLogger("rubber-ring-addon-sdk")
TOKEN_HEADER = "X-Rubber-Ring-Addon-Token"
DEFAULT_API_URL = "http://127.0.0.1:8765"
HEARTBEAT_INTERVAL_SECONDS = 4.0
RECONNECT_DELAY_SECONDS = 2.5
POLL_WAIT_SECONDS = 10.0
ACTION_TIMEOUT_SECONDS = 25.0
BASE_GONE_SECONDS = 20.0       # an add-on that has lost Rubber Ring for this long closes itself
SHUTDOWN_GRACE_SECONDS = 4.0   # time an add-on gets to stop cleanly before it is ended

ActionHandler = Callable[[str, "list[str]"], "str | None"]
ConfigHandler = Callable[["dict[str, Any]"], None]
ShutdownHandler = Callable[[], None]


def _terminate_program(grace: float = SHUTDOWN_GRACE_SECONDS) -> None:
    """Ask the program to stop (like Ctrl+C in its main thread), then end it if it does not."""
    def hard_exit() -> None:
        logging.shutdown()
        os._exit(0)
    timer = threading.Timer(grace, hard_exit)
    timer.daemon = True
    timer.start()
    _thread.interrupt_main()


def _request(method: str, url: str, token: str = "", payload: dict[str, Any] | None = None, timeout: float = 3.0) -> dict[str, Any]:
    body = json.dumps(payload, ensure_ascii=False).encode("utf-8") if payload is not None else None
    headers = {"Content-Type": "application/json"}
    if token:
        headers[TOKEN_HEADER] = token
    with urlopen(Request(url, data=body, headers=headers, method=method), timeout=timeout) as response:
        raw = response.read()
    return json.loads(raw.decode("utf-8")) if raw else {}


def base_url_from_environment(api_url: str | None = None) -> str:
    return (api_url or os.getenv("RUBBER_RING_BASE_URL") or DEFAULT_API_URL).rstrip("/")


def default_config_path(addon_id: str, fallback: str | Path | None, api_url: str | None = None) -> Path | None:
    """Where this add-on's settings live, so a hand-started add-on uses the panel's settings.

    Rubber Ring tells the path through ``/v1/health``; when it is not reachable
    (or too old to say) the ``fallback`` is used (``None`` when there is none).
    """
    env = os.getenv("RUBBER_RING_ADDON_CONFIG", "").strip()
    if env:
        return Path(env)
    try:
        health = _request("GET", base_url_from_environment(api_url) + "/v1/health", timeout=1.5)
        folder = str(health.get("addon_config_dir", "")).strip()
        if folder and addon_id:
            return Path(folder) / f"{addon_id}.json"
    except (HTTPError, URLError, TimeoutError, OSError, ValueError):
        pass
    return Path(fallback) if fallback else None


def _self_command() -> list[str]:
    """The command that starts this very program again (source script or compiled executable)."""
    entry = Path(sys.argv[0]) if sys.argv and sys.argv[0] else Path(sys.executable)
    if entry.suffix.lower() in {".py", ".pyw"}:
        return [sys.executable, str(entry.resolve())]
    return [str(entry.resolve())]


class AddonConnection:
    """A live link between this add-on and Rubber Ring (never raises after construction)."""

    def __init__(self, base_url: str, addon_id: str, manifest: dict[str, Any], mode: str,
                 on_action: ActionHandler | None, on_config: ConfigHandler | None, restart_on_config: bool,
                 on_shutdown: ShutdownHandler | None = None, exit_with_base: bool = True):
        self.base_url = base_url
        self.addon_id = addon_id
        self.manifest = manifest
        self.mode = mode                              # "process" (started by Rubber Ring) or "http"
        self.on_action = on_action
        self.on_config = on_config
        self.restart_on_config = restart_on_config
        self.on_shutdown = on_shutdown
        self.exit_with_base = exit_with_base
        self._shutting_down = False
        self._last_contact = time.monotonic()
        self._had_contact = False
        self.token = os.getenv("RUBBER_RING_ADDON_REGISTRATION_TOKEN", "").strip() if mode == "process" else ""
        self.config: dict[str, Any] = {}
        self.config_path: Path | None = None
        self.approval = "approved" if mode == "process" else "pending"   # an add-on connected over HTTP must be allowed once in the panel
        self.api_version = 0                    # the base reports its add-on API version when connected over HTTP
        self.connected = threading.Event()
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self._left_by_request = False

    # -- public --------------------------------------------------------------

    def wait_connected(self, timeout: float = 5.0) -> bool:
        return self.connected.wait(timeout)

    def close(self) -> None:
        """Leave the panel now (the controls disappear immediately)."""
        self._stop.set()
        if self.mode == "http" and self.token and self.connected.is_set():
            try:
                _request("POST", f"{self.base_url}/v1/addons/{self.addon_id}/disconnect", self.token, {}, timeout=1.5)
            except (HTTPError, URLError, TimeoutError, OSError, ValueError):
                pass
        self.connected.clear()

    # -- closing together with Rubber Ring --------------------------------------

    def _contact(self) -> None:
        self._last_contact = time.monotonic()
        self._had_contact = True

    def _base_may_be_gone(self) -> bool:
        """True once Rubber Ring has been unreachable for BASE_GONE_SECONDS after we had talked to it."""
        if not self.exit_with_base or not self._had_contact or self._shutting_down:
            return False
        if time.monotonic() - self._last_contact < BASE_GONE_SECONDS:
            return False
        self.shutdown("Rubber Ring is no longer running.")
        return True

    def shutdown(self, reason: str) -> None:
        """Rubber Ring was closed: stop this program (its ``on_shutdown`` first, else like Ctrl+C)."""
        if self._shutting_down:
            return
        self._shutting_down = True
        LOG.info("%s Closing this add-on.", reason)
        self._stop.set()
        self.connected.clear()
        if self.on_shutdown is not None:
            try:
                self.on_shutdown()
            except Exception:
                LOG.exception("The add-on's shutdown handler failed.")
            timer = threading.Timer(SHUTDOWN_GRACE_SECONDS, _terminate_program, args=(0.0,))
            timer.daemon = True
            timer.start()
        else:
            _terminate_program()

    # -- plumbing ------------------------------------------------------------

    def _start(self) -> None:
        self._thread = threading.Thread(target=self._run, name=f"RubberRingAddon-{self.addon_id}", daemon=True)
        self._thread.start()

    def _run(self) -> None:
        if self.mode == "process":
            self._run_process_mode()
        else:
            self._run_http_mode()

    # process mode: registered once with the token the base app injected, then a heartbeat
    def _register_process(self, retries: int) -> bool:
        body = {"addon_id": self.addon_id, "manifest": self.manifest}
        for attempt in range(retries):
            if self._stop.is_set():
                return False
            try:
                result = _request("POST", self.base_url + "/v1/addons/register", self.token, body)
                LOG.info("Registered controls with Rubber Ring (%s).", result.get("schema_revision", "ok"))
                return True
            except HTTPError as exc:
                if exc.code in (400, 401, 403, 404):
                    LOG.warning("Rubber Ring rejected the registration (%s).", exc.code)
                    return False
            except (URLError, TimeoutError, OSError, ValueError):
                pass
            time.sleep(0.35)
        return False

    def _run_process_mode(self) -> None:
        if not self._register_process(retries=8):
            return
        self.connected.set()
        self._contact()
        while not self._stop.wait(HEARTBEAT_INTERVAL_SECONDS):
            try:
                _request("POST", self.base_url + "/v1/addons/heartbeat", self.token, {"addon_id": self.addon_id}, timeout=2.0)
                self._contact()
            except HTTPError as exc:
                if exc.code in (400, 401, 403, 404):
                    LOG.warning("Heartbeat rejected by Rubber Ring (%s); controls will expire until restarted.", exc.code)
                    self.connected.clear()
                    return
            except (URLError, TimeoutError, OSError, ValueError) as exc:
                LOG.debug("Heartbeat failed temporarily: %s", exc)
                self._base_may_be_gone()

    # http mode: connect, then long-poll for settings and actions; reconnect whenever the link breaks
    def _connect_http(self) -> bool:
        try:
            result = _request("POST", self.base_url + "/v1/addons/connect", self.token,
                              {"addon_id": self.addon_id, "manifest": self.manifest})
        except HTTPError as exc:
            detail, denied = "", False
            try:
                body = json.loads(exc.read().decode("utf-8"))
                detail, denied = body.get("error", ""), bool(body.get("denied"))
            except Exception:
                pass
            if exc.code == 403 and denied:
                LOG.warning("Rubber Ring: %s", detail)
                self._left_by_request = True
                self._stop.set()
                return False
            level = logging.WARNING if exc.code in (400, 409) else logging.DEBUG
            LOG.log(level, "Rubber Ring refused the connection (%s): %s", exc.code, detail)
            return False
        except (URLError, TimeoutError, OSError, ValueError):
            return False
        self.token = str(result.get("token", ""))
        self.config = dict(result.get("config") or {})
        self.config_path = Path(result["config_path"]) if result.get("config_path") else None
        self.approval = str(result.get("approval", "approved"))
        self.api_version = int(result.get("api_version", 0) or 0)   # 0 = a base from before versions were reported
        self.connected.set()
        self._contact()
        LOG.info("Connected to Rubber Ring at %s as '%s'.", self.base_url, self.addon_id)
        if self.approval == "pending":
            LOG.info("Open the Rubber Ring panel and choose Allow to show this add-on's controls (asked once per add-on id)."
        )
        return True

    def _run_http_mode(self) -> None:
        announced_waiting = False
        while not self._stop.is_set():
            if not self.connected.is_set():
                if not self._connect_http():
                    if self._base_may_be_gone():
                        return
                    if not announced_waiting:
                        LOG.info("Waiting for Rubber Ring at %s ...", self.base_url)
                        announced_waiting = True
                    self._stop.wait(RECONNECT_DELAY_SECONDS)
                    continue
                announced_waiting = False
            try:
                reply = _request("GET", f"{self.base_url}/v1/addons/{self.addon_id}/poll?wait={POLL_WAIT_SECONDS:g}",
                                 self.token, timeout=POLL_WAIT_SECONDS + 5)
            except HTTPError as exc:
                self._contact()                     # an HTTP answer, so Rubber Ring itself is alive
                if exc.code in (403, 410):          # session gone (Rubber Ring restarted, or it timed out)
                    self.connected.clear()
                    self.token = ""
                    continue
                self._stop.wait(RECONNECT_DELAY_SECONDS)
                continue
            except (URLError, TimeoutError, OSError, ValueError):
                self.connected.clear()
                if self._base_may_be_gone():
                    return
                self._stop.wait(RECONNECT_DELAY_SECONDS)
                continue
            self._contact()
            for message in reply.get("messages", []):
                self._handle(message)

    def _handle(self, message: dict[str, Any]) -> None:
        kind = message.get("type")
        if kind == "shutdown":                      # Rubber Ring is being closed
            self.shutdown("Rubber Ring was closed.")
        elif kind == "approved":                    # the user pressed Allow in the panel
            self.approval = "approved"
            self.config = dict(message.get("config") or {})
            LOG.info("Allowed in the Rubber Ring panel.")
            if self.on_config is not None:
                try:
                    self.on_config(dict(self.config))
                except Exception:
                    LOG.exception("The add-on's settings handler failed.")
        elif kind == "denied":                      # the user pressed Deny: stay away for good
            LOG.warning("Denied in the Rubber Ring panel; this add-on stays disconnected.")
            self._left_by_request = True
            self._stop.set()
            self.connected.clear()
        elif kind == "disconnect":                  # the user pressed Disconnect in the panel
            LOG.info("Disconnected from the Rubber Ring panel.")
            self._left_by_request = True
            self._stop.set()
            self.connected.clear()
        elif kind == "config":
            self.config = dict(message.get("config") or {})
            if self.on_config is not None:
                try:
                    self.on_config(dict(self.config))
                except Exception:
                    LOG.exception("The add-on's settings handler failed.")
            elif self.restart_on_config:
                LOG.info("Settings changed; restarting to apply them.")
                self.close()
                subprocess.Popen(_self_command() + sys.argv[1:])
                os._exit(0)
        elif kind == "action":
            threading.Thread(target=self._answer_action, args=(message,), daemon=True).start()

    def _answer_action(self, message: dict[str, Any]) -> None:
        action, args = str(message.get("action", "")), [str(a) for a in message.get("args", [])]
        ok, output = True, ""
        try:
            if self.on_action is not None:
                output = str(self.on_action(action, args) or "")
            else:                                   # default: run this program once more with the action's arguments
                command = _self_command() + ["--api-url", self.base_url] + (
                    ["--config", str(self.config_path)] if self.config_path else []) + args
                flags = getattr(subprocess, "CREATE_NO_WINDOW", 0) if os.name == "nt" else 0
                result = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                        text=True, encoding="utf-8", errors="replace", timeout=ACTION_TIMEOUT_SECONDS,
                                        creationflags=flags, check=False)
                ok, output = result.returncode == 0, (result.stdout or "").strip()
                if not ok and not output:
                    output = f"The action failed with exit code {result.returncode}."
        except Exception as error:
            ok, output = False, f"{type(error).__name__}: {error}"
        try:
            _request("POST", f"{self.base_url}/v1/addons/{self.addon_id}/results", self.token,
                     {"request_id": message.get("request_id"), "ok": ok, "output": output[:4000]})
        except (HTTPError, URLError, TimeoutError, OSError, ValueError) as exc:
            LOG.warning("Could not send the answer to '%s': %s", action, exc)


_CONNECTIONS: list[AddonConnection] = []


def _close_all() -> None:
    for connection in list(_CONNECTIONS):
        try:
            connection.close()
        except Exception:
            pass


atexit.register(_close_all)


def connect_addon(
    manifest: dict[str, Any],
    *,
    api_url: str | None = None,
    addon_id: str | None = None,
    on_action: ActionHandler | None = None,
    on_config: ConfigHandler | None = None,
    restart_on_config: bool = False,
    on_shutdown: ShutdownHandler | None = None,
    exit_with_base: bool = True,
    wait: float = 0.0,
) -> AddonConnection:
    """Show this add-on's controls in the Rubber Ring web panel for as long as the program runs.

    Returns immediately; the link is kept (and re-made) by a background thread.
    ``wait`` blocks up to that many seconds for the first connection.

    ``on_action(action_id, args)`` answers a button press (return text to show, raise to report an
    error). Without it the program is started once more with the action's ``args``. ``on_config(dict)``
    receives the new settings after the user saves them; with ``restart_on_config=True`` and no
    handler the program restarts itself instead.

    By default the add-on closes together with Rubber Ring: when Rubber Ring quits it sends a
    shutdown message, and an add-on that can no longer reach it for 20 seconds (it crashed) ends
    too. ``on_shutdown()`` lets the program stop cleanly (otherwise the main thread gets a
    KeyboardInterrupt, and the program is ended 4 seconds later if it is still running). A program
    that should outlive Rubber Ring passes ``exit_with_base=False``.
    """
    base_url = base_url_from_environment(api_url)
    launched_by_base = bool(os.getenv("RUBBER_RING_ADDON_REGISTRATION_TOKEN", "").strip()
                            and os.getenv("RUBBER_RING_ADDON_ID", "").strip())
    resolved = (addon_id or os.getenv("RUBBER_RING_ADDON_ID", "") or str(manifest.get("id", ""))).strip()
    if not resolved:
        resolved = "-".join("".join(ch if ch.isalnum() else " " for ch in str(manifest.get("name", "addon")).lower()).split())[:64] or "addon"
    if launched_by_base:
        resolved = os.getenv("RUBBER_RING_ADDON_ID", "").strip()
    connection = AddonConnection(base_url, resolved, manifest, "process" if launched_by_base else "http",
                                 on_action, on_config, restart_on_config, on_shutdown, exit_with_base)
    _CONNECTIONS.append(connection)
    connection._start()
    if wait > 0:
        connection.wait_connected(wait)
    return connection


def register_addon(manifest: dict[str, Any], *, api_url: str | None = None, addon_id: str | None = None,
                   retries: int = 8, retry_delay: float = 0.35, timeout: float = 2.0, **options: Any) -> bool:
    """Compatibility wrapper around :func:`connect_addon`; True once the controls are in the panel.

    ``retries``, ``retry_delay`` and ``timeout`` are kept for old callers; the link now retries by itself.
    """
    del retry_delay, timeout
    connection = connect_addon(manifest, api_url=api_url, addon_id=addon_id, **options)
    return connection.wait_connected(min(max(1.0, retries * 0.35), 8.0))
