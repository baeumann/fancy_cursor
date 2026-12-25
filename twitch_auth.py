#!/usr/bin/env python3
"""Twitch authentication + EventSub alerts for Rubber Ring Follower.

Run Rubber Ring Follower first, then run this script in a terminal:
    python twitch_auth.py

On first run, it asks for Twitch application credentials and the channel login.
Credentials and OAuth tokens are stored outside this repository in the user's
application-data folder. Nothing secret is written beside this script.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import ctypes
from ctypes import wintypes
import getpass
import json
import logging
import os
from pathlib import Path
import sys
import urllib.error
import urllib.request

from rubber_ring.addon_sdk import connect_addon, default_config_path

try:
    from twitchAPI.eventsub.websocket import EventSubWebsocket
    from twitchAPI.helper import first
    from twitchAPI.oauth import UserAuthenticationStorageHelper, UserAuthenticator
    from twitchAPI.twitch import Twitch
    from twitchAPI.type import AuthScope
except ImportError as exc:  # pragma: no cover - depends on local installation
    raise SystemExit(
        "Twitch integration dependency is missing. Install it with:\n"
        "  python -m pip install --upgrade twitchAPI"
    ) from exc


# ---------------------------------------------------------------------------
# Local configuration (stored outside the Git repository)
# ---------------------------------------------------------------------------

def get_app_data_dir() -> Path:
    """Return a per-user configuration directory for the current OS."""
    if os.name == "nt":
        base = Path(os.environ.get("APPDATA", Path.home() / "AppData" / "Roaming"))
        folder = base / "RubberRingFollower"
    elif sys.platform == "darwin":
        folder = Path.home() / "Library" / "Application Support" / "RubberRingFollower"
    else:
        base = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config"))
        folder = base / "rubber-ring-follower"

    folder.mkdir(parents=True, exist_ok=True)
    if os.name != "nt":
        try:
            folder.chmod(0o700)
        except OSError:
            pass
    return folder


APP_DATA_DIR = get_app_data_dir()
CONFIG_FILE = APP_DATA_DIR / "twitch_config.json"
TOKEN_FILE = APP_DATA_DIR / "twitch_user_token.json"
_DPAPI_ENTROPY = b"RubberRingFollower:TwitchCredentials:v1"


class _DataBlob(ctypes.Structure):
    _fields_ = [("cbData", wintypes.DWORD), ("pbData", ctypes.POINTER(ctypes.c_ubyte))]


def _dpapi_transform(data: bytes, *, protect: bool) -> bytes:
    """Encrypt/decrypt bytes for the current Windows user with DPAPI."""
    if os.name != "nt":
        raise RuntimeError("Windows DPAPI is only available on Windows.")

    crypt32 = ctypes.WinDLL("crypt32", use_last_error=True)
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    input_buffer = ctypes.create_string_buffer(data, len(data))
    entropy_buffer = ctypes.create_string_buffer(_DPAPI_ENTROPY, len(_DPAPI_ENTROPY))
    input_blob = _DataBlob(
        len(data), ctypes.cast(input_buffer, ctypes.POINTER(ctypes.c_ubyte))
    )
    entropy_blob = _DataBlob(
        len(_DPAPI_ENTROPY), ctypes.cast(entropy_buffer, ctypes.POINTER(ctypes.c_ubyte))
    )
    output_blob = _DataBlob()
    flags = 0x1  # CRYPTPROTECT_UI_FORBIDDEN

    if protect:
        function = crypt32.CryptProtectData
        function.argtypes = [
            ctypes.POINTER(_DataBlob), wintypes.LPCWSTR, ctypes.POINTER(_DataBlob),
            ctypes.c_void_p, ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(_DataBlob),
        ]
        function.restype = wintypes.BOOL
        success = function(
            ctypes.byref(input_blob), "Rubber Ring Follower Twitch credentials",
            ctypes.byref(entropy_blob), None, None, flags, ctypes.byref(output_blob),
        )
    else:
        function = crypt32.CryptUnprotectData
        function.argtypes = [
            ctypes.POINTER(_DataBlob), ctypes.POINTER(wintypes.LPWSTR),
            ctypes.POINTER(_DataBlob), ctypes.c_void_p, ctypes.c_void_p,
            wintypes.DWORD, ctypes.POINTER(_DataBlob),
        ]
        function.restype = wintypes.BOOL
        success = function(
            ctypes.byref(input_blob), None, ctypes.byref(entropy_blob),
            None, None, flags, ctypes.byref(output_blob),
        )

    if not success:
        raise ctypes.WinError(ctypes.get_last_error())

    try:
        return ctypes.string_at(output_blob.pbData, output_blob.cbData)
    finally:
        kernel32.LocalFree.argtypes = [wintypes.HLOCAL]
        kernel32.LocalFree.restype = wintypes.HLOCAL
        kernel32.LocalFree(ctypes.cast(output_blob.pbData, wintypes.HLOCAL))


def _protect_text(value: str) -> str:
    if os.name == "nt":
        encrypted = _dpapi_transform(value.encode("utf-8"), protect=True)
        return "dpapi:" + base64.b64encode(encrypted).decode("ascii")
    return value


def _unprotect_text(value: str) -> str:
    if value.startswith("dpapi:"):
        encrypted = base64.b64decode(value[6:], validate=True)
        return _dpapi_transform(encrypted, protect=False).decode("utf-8")
    return value


def _write_private_json(path: Path, payload: dict[str, object]) -> None:
    temporary = path.with_suffix(path.suffix + ".tmp")
    temporary.write_text(json.dumps(payload, indent=2), encoding="utf-8")
    try:
        temporary.chmod(0o600)
    except OSError:
        pass
    temporary.replace(path)
    try:
        path.chmod(0o600)
    except OSError:
        pass


def load_saved_config() -> dict[str, str]:
    try:
        data = json.loads(CONFIG_FILE.read_text(encoding="utf-8"))
        if not isinstance(data, dict):
            return {}
        result = {key: str(value) for key, value in data.items() if value is not None}
        protected = result.pop("client_secret_protected", "")
        if protected:
            result["client_secret"] = _unprotect_text(protected)
        elif result.get("client_secret") and os.name == "nt":
            # Migrate older plaintext config files to DPAPI on first read.
            save_config(result)
        return result
    except FileNotFoundError:
        pass
    except (OSError, json.JSONDecodeError, ValueError, RuntimeError) as error:
        print(f"Warning: Could not read/decrypt {CONFIG_FILE}; asking for credentials again: {error}")
    return {}


def save_config(config: dict[str, str]) -> None:
    """Save credentials outside the repository; encrypt the secret with DPAPI on Windows."""
    client_secret = config.get("client_secret", "")
    persisted: dict[str, object] = {
        "client_id": config.get("client_id", ""),
        "channel": config.get("channel", ""),
    }
    if client_secret:
        if os.name == "nt":
            persisted["client_secret_protected"] = _protect_text(client_secret)
        else:
            # Non-Windows builds remain experimental; restrict the config file to this user.
            persisted["client_secret"] = client_secret
    _write_private_json(CONFIG_FILE, persisted)


class ProtectedTokenStorageHelper(UserAuthenticationStorageHelper):
    """Keep OAuth tokens encrypted with DPAPI on Windows and mode 0600 elsewhere.

    ``storage_path`` can be overridden so independent add-ons (alerts and chat)
    keep tokens with different Twitch scopes instead of overwriting each other.
    """

    def __init__(self, twitch: Twitch, target_scopes: list[AuthScope], storage_path: str | Path = TOKEN_FILE) -> None:
        self.token_path = Path(storage_path)
        super().__init__(twitch, target_scopes, storage_path=str(self.token_path))

    async def _default_auth_gen(self, twitch: Twitch, scopes: list[AuthScope]) -> tuple[str, str]:
        """Run Twitch's browser flow with its callback server bound to loopback only."""
        authenticator = UserAuthenticator(
            twitch,
            scopes,
            force_verify=True,
            host="localhost",
            port=17563,
            auth_base_url=self.auth_base_url,
        )
        return await authenticator.authenticate()

    def _save_tokens(self, token: str, refresh_token: str) -> None:
        token_data = json.dumps({"token": token, "refresh": refresh_token}).encode("utf-8")
        if os.name == "nt":
            token_data = json.dumps({
                "storage": "dpapi-v1",
                "data": base64.b64encode(_dpapi_transform(token_data, protect=True)).decode("ascii"),
            }).encode("utf-8")
        temporary = self.token_path.with_suffix(self.token_path.suffix + ".tmp")
        temporary.write_bytes(token_data)
        try:
            temporary.chmod(0o600)
        except OSError:
            pass
        temporary.replace(self.token_path)
        try:
            self.token_path.chmod(0o600)
        except OSError:
            pass

    def _load_tokens(self) -> dict[str, str] | None:
        if not self.token_path.is_file():
            return None
        stored = json.loads(self.token_path.read_text(encoding="utf-8"))
        was_protected = isinstance(stored, dict) and stored.get("storage") == "dpapi-v1"
        if was_protected:
            encrypted = base64.b64decode(stored["data"], validate=True)
            stored = json.loads(_dpapi_transform(encrypted, protect=False).decode("utf-8"))
        if not isinstance(stored, dict) or not stored.get("token") or not stored.get("refresh"):
            raise ValueError("Saved Twitch token file is incomplete.")
        result = {"token": str(stored["token"]), "refresh": str(stored["refresh"])}
        # Migrate legacy plaintext token JSON to the protected format on Windows.
        if os.name == "nt" and not was_protected:
            self._save_tokens(result["token"], result["refresh"])
        return result

    async def _update_stored_tokens(self, token: str, refresh_token: str) -> None:
        self._save_tokens(token, refresh_token)
        self.logger.info("Refreshed Twitch tokens saved to the protected local store.")

    async def bind(self) -> None:
        self.twitch.user_auth_refresh_callback = self._update_stored_tokens
        try:
            credentials = self._load_tokens()
        except Exception as error:
            self.logger.warning("Saved Twitch token could not be loaded; authorizing again: %s", error)
            credentials = None

        if credentials is not None:
            try:
                await self.twitch.set_user_authentication(
                    credentials["token"], self._target_scopes, credentials["refresh"]
                )
                return
            except Exception as error:
                self.logger.info("Saved Twitch token needs reauthorization: %s", error)

        token, refresh_token = await self.auth_generator(self.twitch, self._target_scopes)
        self._save_tokens(token, refresh_token)
        await self.twitch.set_user_authentication(token, self._target_scopes, refresh_token)


def get_twitch_config() -> dict[str, str]:
    saved = load_saved_config()
    addon_settings = load_addon_settings()
    configured_channel = str(addon_settings.get("channel", "")).strip()
    config = {
        "client_id": os.getenv("TWITCH_CLIENT_ID", saved.get("client_id", "")).strip(),
        "client_secret": os.getenv(
            "TWITCH_CLIENT_SECRET", saved.get("client_secret", "")
        ).strip(),
        "channel": os.getenv("TWITCH_CHANNEL", configured_channel or saved.get("channel", ""))
        .strip()
        .lstrip("@"),
    }

    missing = any(not config[key] for key in ("client_id", "client_secret", "channel"))
    if not missing:
        return config

    if not sys.stdin.isatty():
        raise RuntimeError(
            "Twitch credentials are not configured. Run this script in a terminal "
            "once to enter them, or set TWITCH_CLIENT_ID, TWITCH_CLIENT_SECRET, "
            "and TWITCH_CHANNEL environment variables."
        )

    print("\nTwitch setup (your credentials are saved locally, not in this project).")
    print("Create an application at https://dev.twitch.tv/console/apps")
    print("Set its OAuth redirect URL to: http://localhost:17563\n")

    client_id = config["client_id"] or input("Twitch Client ID: ").strip()
    client_secret = config["client_secret"]
    if not client_secret:
        client_secret = getpass.getpass("Twitch Client Secret (input hidden): ").strip()
    default_channel = saved.get("channel", "vinzent_real")
    channel = config["channel"] or input(
        f"Twitch channel login [{default_channel}]: "
    ).strip()
    channel = channel.lstrip("@") or default_channel

    config = {
        "client_id": client_id,
        "client_secret": client_secret,
        "channel": channel,
    }
    if not all(config.values()):
        raise RuntimeError("Client ID, Client Secret, and channel login are required.")

    save_config(config)
    print(f"Twitch settings saved to: {CONFIG_FILE}")
    return config


# ---------------------------------------------------------------------------
# Rubber Ring connection and Twitch permissions
# ---------------------------------------------------------------------------

RING_BASE_URL = os.getenv("RUBBER_RING_BASE_URL", "http://127.0.0.1:8765").rstrip("/")
REQUEST_TIMEOUT = 3
MAX_TEXT_LENGTH = 200
try:
    ALERT_DURATION = max(0.0, float(os.getenv("RUBBER_RING_ALERT_DURATION", "6")))
except ValueError:
    ALERT_DURATION = 6.0
ENABLE_SOUNDS = os.getenv("RUBBER_RING_ENABLE_SOUNDS", "true").strip().lower() in {
    "1", "true", "yes", "on"
}

ADDON_ID = "twitch-alerts"
ADDON_MANIFEST = {
    "name": "Twitch Alerts",
    "description": "Twitch EventSub notifications for follows, subscriptions, cheers, raids and channel point redemptions.",
    "settings": [
        {"key": "channel", "label": "Twitch channel", "type": "text", "default": "", "max_length": 64},
        {"key": "alert_duration", "label": "Alert duration (seconds)", "type": "number", "default": 6, "min": 0.5, "max": 60, "step": 0.5},
        {"key": "enable_sounds", "label": "Enable notification sounds", "type": "checkbox", "default": True},
    ],
    "actions": [{"id": "test-alert", "label": "Send test alert", "description": "Sends a test alert through the main Rubber Ring overlay.", "args": ["--test-alert"]}],
}


_ADDON_CONFIG_FILE = ""   # set from the command line / the panel's settings folder in main()


def load_addon_settings(path: str | None = None) -> dict[str, object]:
    raw_path = path or os.getenv("RUBBER_RING_ADDON_CONFIG", "") or _ADDON_CONFIG_FILE
    if not raw_path:
        return {}
    config_path = Path(raw_path)
    try:
        data = json.loads(config_path.read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else {}
    except (OSError, json.JSONDecodeError):
        return {}

SCOPES = [
    AuthScope.MODERATOR_READ_FOLLOWERS,
    AuthScope.CHANNEL_READ_SUBSCRIPTIONS,
    AuthScope.BITS_READ,
    AuthScope.CHANNEL_READ_REDEMPTIONS,
]

logging.basicConfig(
    level=os.getenv("LOG_LEVEL", "INFO").upper(),
    format="%(asctime)s | %(levelname)s | %(message)s",
)
LOGGER = logging.getLogger("rubber_ring.twitch")


# Compact 8x8 pixel-art sprites sent to the Rubber Ring /pixel-map endpoint.
SPRITES: dict[str, dict[str, object]] = {
    "twitch": {
        "rows": [
            ".PPPPPP.", "PWWWWWWP", "PW.WW.WP", "PW.WW.WP",
            "PWWWWWWP", "PPWWPPPP", ".PWPP...", ".PP.....",
        ],
        "palette": {"P": "#9146FF", "W": "#FFFFFF"},
        "pixel_size": 5,
    },
    "star": {
        "rows": [
            "...YY...", "...YY...", ".YYYYYY.", "YYYYYYYY",
            ".YYYYYY.", "..YYYY..", ".YY..YY.", "YY....YY",
        ],
        "palette": {"Y": "#FFD700"},
        "pixel_size": 5,
    },
    "heart": {
        "rows": [
            ".RR..RR.", "RRRRRRRR", "RRRRRRRR", "RRRRRRRR",
            ".RRRRRR.", "..RRRR..", "...RR...", "........",
        ],
        "palette": {"R": "#00CCFF"},
        "pixel_size": 5,
    },
    "gem": {
        "rows": [
            "..MMMM..", ".MWWWWM.", "MWMMMMWM", "MMMMMMMM",
            ".MMMMMM.", "..MMMM..", "...MM...", "........",
        ],
        "palette": {"M": "#FF66FF", "W": "#FFFFFF"},
        "pixel_size": 5,
    },
    "rocket": {
        "rows": [
            "...RR...", "..RWWR..", "..RWWR..", ".RRRRRR.",
            "RRRRRRRR", "R.RRRR.R", "..O..O..", ".OO..OO.",
        ],
        "palette": {"R": "#FF4444", "W": "#FFFFFF", "O": "#FFAA00"},
        "pixel_size": 5,
    },
    "coin": {
        "rows": [
            "..GGGG..", ".GYYYYG.", "GYGYYGYG", "GYGYYGYG",
            "GYGYYGYG", "GYGYYGYG", ".GYYYYG.", "..GGGG..",
        ],
        "palette": {"G": "#00FFAA", "Y": "#FFD700"},
        "pixel_size": 5,
    },
}

SOUNDS: dict[str, dict[str, object]] = {
    "connected": {"preset": "success"},
    "follow": {"matrix": "346", "step_ms": 150, "volume": 0.18},
    "sub": {"matrix": "13568", "step_ms": 130, "volume": 0.22},
    "cheer": {"matrix": "46868", "step_ms": 110, "volume": 0.20},
    "raid": {"matrix": "1155668", "step_ms": 120, "volume": 0.25},
    "redeem": {"preset": "chime"},
}


def post_json(path: str, payload: dict[str, object]) -> bool:
    request = urllib.request.Request(
        f"{RING_BASE_URL}{path}",
        data=json.dumps(payload).encode("utf-8"),
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(request, timeout=REQUEST_TIMEOUT) as response:
            return response.status in (200, 202)
    except urllib.error.HTTPError as error:
        try:
            body = json.loads(error.read().decode("utf-8"))
            message = body.get("error", error.reason)
        except Exception:
            message = error.reason
        LOGGER.error("Rubber Ring API %s returned HTTP %s: %s", path, error.code, message)
    except (urllib.error.URLError, TimeoutError, OSError) as error:
        LOGGER.error("Cannot reach Rubber Ring API at %s%s: %s", RING_BASE_URL, path, error)
    return False


def check_ring_health() -> bool:
    request = urllib.request.Request(f"{RING_BASE_URL}/health", method="GET")
    try:
        with urllib.request.urlopen(request, timeout=REQUEST_TIMEOUT) as response:
            return response.status == 200 and json.loads(
                response.read().decode("utf-8")
            ).get("status") == "ok"
    except (urllib.error.URLError, TimeoutError, ValueError, OSError):
        return False


def send_alert(
    ring_text: str,
    horizontal_text: str,
    color: str,
    sprite_key: str | None,
    sound_key: str | None,
    duration: float = ALERT_DURATION,
) -> bool:
    """Send the complete alert in one local API request."""
    pixel_map: dict[str, object] = {"clear": True}
    if sprite_key and sprite_key in SPRITES:
        sprite = SPRITES[sprite_key]
        pixel_map = {
            "rows": sprite["rows"],
            "palette": sprite["palette"],
            "pixel_size": sprite["pixel_size"],
            "visible": True,
            "offset_x": 64,
            "offset_y": -20,
            "wobble": True,
        }

    payload: dict[str, object] = {
        "ring": {
            "text": ring_text[:MAX_TEXT_LENGTH],
            "color": color,
            "visible": True,
        },
        "horizontal": {
            "text": horizontal_text[:MAX_TEXT_LENGTH],
            "color": "#FFFFFF",
            "visible": True,
            "offset_x": 0,
            "offset_y": 68,
        },
        "pixel_map": pixel_map,
        "duration": duration,
    }
    if ENABLE_SOUNDS and sound_key in SOUNDS:
        payload["sound"] = SOUNDS[sound_key]
    return post_json("/overlay", payload)


async def notify(
    ring_text: str,
    horizontal_text: str,
    color: str = "#00FFAA",
    sprite_key: str | None = None,
    sound_key: str | None = None,
    duration: float = ALERT_DURATION,
) -> bool:
    # The desktop app owns the timeout. Keeping a single timer there avoids a
    # late Twitch callback clearing a newer alert from another event source.
    return await asyncio.to_thread(
        send_alert, ring_text, horizontal_text, color, sprite_key, sound_key, duration
    )


# ---------------------------------------------------------------------------
# Twitch EventSub callbacks
# ---------------------------------------------------------------------------

async def on_follow(data) -> None:
    user = data.event.user_name
    await notify("NEW FOLLOWER • ", f"WELCOME {user}!", "#00CCFF", "heart", "follow")


async def on_sub(data) -> None:
    user = data.event.user_name
    await notify("NEW SUBSCRIBER ★ ", f"THANK YOU {user}!", "#FFD700", "star", "sub")


async def on_cheer(data) -> None:
    user = data.event.user_name
    bits = data.event.bits
    await notify("BITS CHEER • ", f"{user} · {bits} BITS", "#FF66FF", "gem", "cheer")


async def on_raid(data) -> None:
    raider = data.event.from_broadcaster_user_name
    viewers = data.event.viewers
    await notify(
        "INCOMING RAID • ", f"{raider} ({viewers})", "#FF4444", "rocket", "raid"
    )


async def on_redeem(data) -> None:
    user = data.event.user_name
    reward = data.event.reward.title
    await notify(
        "REWARD REDEEMED • ", f"{user}: {reward}", "#00FFAA", "coin", "redeem"
    )


# ---------------------------------------------------------------------------
# Start authentication and EventSub
# ---------------------------------------------------------------------------

def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Connect Twitch EventSub alerts to Rubber Ring Follower.")
    parser.add_argument("--test-alert", action="store_true", help="Send a sample alert to Rubber Ring and exit.")
    parser.add_argument("--check-api", action="store_true", help="Check the local Rubber Ring API and exit.")
    parser.add_argument("--api-url", default=RING_BASE_URL, help="Rubber Ring API base URL.")
    parser.add_argument("--config", default="", help="Settings file (default: the one the Rubber Ring panel uses).")
    parser.add_argument("--log-file", default="", help="Base-app add-on log path.")
    return parser


async def main(argv: list[str] | None = None) -> int:
    global ALERT_DURATION, RING_BASE_URL, ENABLE_SOUNDS
    args = build_parser().parse_args(argv)
    RING_BASE_URL = args.api_url.rstrip("/")
    global _ADDON_CONFIG_FILE
    _ADDON_CONFIG_FILE = args.config or str(default_config_path(ADDON_ID, None, RING_BASE_URL) or "")
    addon_settings = load_addon_settings(_ADDON_CONFIG_FILE)
    try:
        ALERT_DURATION = max(0.5, min(float(addon_settings.get("alert_duration", ALERT_DURATION)), 60.0))
    except (TypeError, ValueError):
        pass
    if "enable_sounds" in addon_settings:
        ENABLE_SOUNDS = bool(addon_settings["enable_sounds"])
    if addon_settings.get("channel"):
        os.environ["TWITCH_CHANNEL"] = str(addon_settings["channel"])
    if args.check_api:
        if check_ring_health():
            LOGGER.info("Rubber Ring API is responding at %s", RING_BASE_URL)
            return 0
        LOGGER.error("Rubber Ring API is not responding at %s", RING_BASE_URL)
        return 2

    if args.test_alert:
        if not check_ring_health():
            LOGGER.error("Rubber Ring API is not responding at %s", RING_BASE_URL)
            return 2
        sent = await notify("TWITCH TEST • ", "YOUR ALERTS ARE WORKING", "#9146FF", "twitch", "connected")
        if sent:
            LOGGER.info("Test alert sent successfully.")
            return 0
        LOGGER.error("The test alert could not be sent.")
        return 1

    # From here on this is the long-running connector: show its controls in the Rubber Ring panel
    # (they stay while it runs) and close together with Rubber Ring.
    connect_addon(ADDON_MANIFEST, api_url=RING_BASE_URL, addon_id=ADDON_ID, restart_on_config=True)
    try:
        config = get_twitch_config()
    except RuntimeError as error:
        LOGGER.error("%s", error)
        return 2

    if not check_ring_health():
        LOGGER.error(
            "Rubber Ring Follower is not running at %s. Start rubber_ring_web.pyw "
            "or RubberRingFollower.exe first.",
            RING_BASE_URL,
        )
        return 2

    twitch: Twitch | None = None
    eventsub: EventSubWebsocket | None = None
    try:
        twitch = await Twitch(config["client_id"], config["client_secret"])
        helper = ProtectedTokenStorageHelper(
            twitch,
            SCOPES,
            storage_path=TOKEN_FILE,
        )
        await helper.bind()

        user = await first(twitch.get_users(logins=[config["channel"]]))
        if user is None:
            LOGGER.error("Twitch channel '%s' was not found.", config["channel"])
            return 2

        eventsub = EventSubWebsocket(twitch)
        eventsub.start()
        await eventsub.listen_channel_follow_v2(user.id, user.id, on_follow)
        await eventsub.listen_channel_subscribe(user.id, on_sub)
        await eventsub.listen_channel_cheer(user.id, on_cheer)
        await eventsub.listen_channel_raid(on_raid, to_broadcaster_user_id=user.id)
        await eventsub.listen_channel_points_custom_reward_redemption_add(user.id, on_redeem)

        await notify("TWITCH CONNECTED • ", "EVENTSUB ACTIVE", "#9146FF", "twitch", "connected")
        LOGGER.info(
            "Connected to Twitch channel '%s'. Alerts hide after %.1f seconds. "
            "Press Ctrl+C to stop.",
            config["channel"],
            ALERT_DURATION,
        )
        await asyncio.Event().wait()
        return 0

    except asyncio.CancelledError:
        raise
    except KeyboardInterrupt:
        LOGGER.info("Shutdown requested.")
        return 0
    except Exception:
        LOGGER.exception("Twitch integration stopped because of an error.")
        return 1
    finally:
        if eventsub is not None:
            try:
                await eventsub.stop()
            except Exception:
                LOGGER.exception("Could not stop Twitch EventSub cleanly.")
        if twitch is not None:
            try:
                await twitch.close()
            except Exception:
                LOGGER.exception("Could not close the Twitch API client cleanly.")


if __name__ == "__main__":
    try:
        raise SystemExit(asyncio.run(main()))
    except KeyboardInterrupt:
        print("Twitch integration stopped.")
