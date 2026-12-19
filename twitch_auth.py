#!/usr/bin/env python3
"""Twitch authentication + EventSub alerts for Rubber Ring Follower.

Run Rubber Ring Follower first, then run this script in a terminal:
    python twitch_auth.py

On first run, it asks for Twitch application credentials and the channel login.
Credentials and OAuth tokens are stored outside this repository in the user's
application-data folder. Nothing secret is written beside this script.
"""

from __future__ import annotations

import asyncio
import getpass
import json
import logging
import os
from pathlib import Path
import sys
import urllib.error
import urllib.request

try:
    from twitchAPI.eventsub.websocket import EventSubWebsocket
    from twitchAPI.helper import first
    from twitchAPI.oauth import UserAuthenticationStorageHelper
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
    return folder


APP_DATA_DIR = get_app_data_dir()
CONFIG_FILE = APP_DATA_DIR / "twitch_config.json"
TOKEN_FILE = APP_DATA_DIR / "twitch_user_token.json"


def load_saved_config() -> dict[str, str]:
    try:
        data = json.loads(CONFIG_FILE.read_text(encoding="utf-8"))
        if isinstance(data, dict):
            return {key: str(value) for key, value in data.items() if value is not None}
    except FileNotFoundError:
        pass
    except (OSError, json.JSONDecodeError):
        print(f"Warning: Could not read {CONFIG_FILE}; asking for credentials again.")
    return {}


def save_config(config: dict[str, str]) -> None:
    """Save credentials locally; never place them in the project folder."""
    temporary = CONFIG_FILE.with_suffix(".tmp")
    temporary.write_text(json.dumps(config, indent=2), encoding="utf-8")
    temporary.replace(CONFIG_FILE)
    try:
        CONFIG_FILE.chmod(0o600)
    except OSError:
        # Windows uses inherited file ACLs; chmod is not meaningful there.
        pass


def get_twitch_config() -> dict[str, str]:
    saved = load_saved_config()
    config = {
        "client_id": os.getenv("TWITCH_CLIENT_ID", saved.get("client_id", "")).strip(),
        "client_secret": os.getenv(
            "TWITCH_CLIENT_SECRET", saved.get("client_secret", "")
        ).strip(),
        "channel": os.getenv("TWITCH_CHANNEL", saved.get("channel", ""))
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
_hide_task: asyncio.Task[None] | None = None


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
) -> bool:
    ring_ok = post_json(
        "/update", {"text": ring_text[:MAX_TEXT_LENGTH], "color": color, "visible": True}
    )
    horizontal_ok = post_json(
        "/horizontal",
        {
            "text": horizontal_text[:MAX_TEXT_LENGTH],
            "color": "#FFFFFF",
            "visible": True,
            "offset_x": 0,
            "offset_y": 68,
        },
    )

    if sprite_key and sprite_key in SPRITES:
        sprite = SPRITES[sprite_key]
        post_json(
            "/pixel-map",
            {
                "rows": sprite["rows"],
                "palette": sprite["palette"],
                "pixel_size": sprite["pixel_size"],
                "visible": True,
                "offset_x": 64,
                "offset_y": -20,
                "wobble": True,
            },
        )
    else:
        post_json("/pixel-map", {"clear": True})

    if ENABLE_SOUNDS and sound_key in SOUNDS:
        post_json("/sound", SOUNDS[sound_key])

    return ring_ok and horizontal_ok


def clear_alert() -> None:
    post_json("/update", {"visible": False})
    post_json("/horizontal", {"text": "", "visible": False})
    post_json("/pixel-map", {"clear": True})


async def hide_after(delay: float) -> None:
    try:
        await asyncio.sleep(delay)
        await asyncio.to_thread(clear_alert)
    except asyncio.CancelledError:
        pass


async def notify(
    ring_text: str,
    horizontal_text: str,
    color: str = "#00FFAA",
    sprite_key: str | None = None,
    sound_key: str | None = None,
    duration: float = ALERT_DURATION,
) -> bool:
    global _hide_task
    if _hide_task and not _hide_task.done():
        _hide_task.cancel()

    success = await asyncio.to_thread(
        send_alert, ring_text, horizontal_text, color, sprite_key, sound_key
    )
    if success and duration > 0:
        _hide_task = asyncio.create_task(hide_after(duration))
    return success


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

async def main() -> int:
    global ALERT_DURATION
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
        helper = UserAuthenticationStorageHelper(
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
        if _hide_task and not _hide_task.done():
            _hide_task.cancel()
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
