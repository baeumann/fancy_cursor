#!/usr/bin/env python3
"""Optional Twitch chat feed for Rubber Ring Follower.

This is a separate companion process. It does not change or enable chat in the
regular Twitch alerts add-on. Start Rubber Ring Follower first, then launch this
program only when you want chat bubbles beside the cursor.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import logging
import os
import sys
import urllib.error
import urllib.request
from pathlib import Path

from rubber_ring.addon_sdk import connect_addon, default_config_path

try:
    from twitchAPI.eventsub.websocket import EventSubWebsocket
    from twitchAPI.helper import first
    from twitchAPI.twitch import Twitch
    from twitchAPI.type import AuthScope
except ImportError as exc:  # pragma: no cover - depends on installation
    raise SystemExit(
        "Twitch chat dependency is missing. Install it with:\n"
        "  python -m pip install --upgrade twitchAPI"
    ) from exc

# Reuse the same locally saved Client ID, Client Secret and channel settings as
# the regular Twitch alerts add-on. Chat uses a separate token file because its
# user:read:chat permission is independent from the alert permissions.
from twitch_auth import APP_DATA_DIR, ProtectedTokenStorageHelper, get_twitch_config


APP_NAME = "RubberRingTwitchChat"
RING_BASE_URL = os.getenv("RUBBER_RING_BASE_URL", "http://127.0.0.1:8765").rstrip("/")
REQUEST_TIMEOUT = 4
DEFAULT_MESSAGE_DURATION = 15.0
ADDON_ID = "twitch-chat"
ADDON_MANIFEST = {
    "name": "Twitch Chat Overlay",
    "description": "Shows recent Twitch chat messages as bubbles beside the cursor.",
    "settings": [
        {"key": "channel", "label": "Twitch channel", "type": "text", "default": "", "max_length": 64},
        {"key": "duration", "label": "Message duration (seconds)", "type": "number", "default": 15, "min": 2, "max": 120, "step": 1},
    ],
    "actions": [
        {"id": "test-message", "label": "Show test chat message", "description": "Displays a sample chat bubble.", "args": ["--test-message"]},
        {"id": "clear-chat", "label": "Clear visible chat", "description": "Removes all visible Twitch chat bubbles.", "args": ["--clear-chat"]},
    ],
}
CHAT_TOKEN_FILE = APP_DATA_DIR / "twitch_chat_user_token.json"
CHAT_SCOPES = [AuthScope.USER_READ_CHAT]

logging.basicConfig(
    level=os.getenv("LOG_LEVEL", "INFO").upper(),
    format="%(asctime)s | %(levelname)s | %(message)s",
)
LOGGER = logging.getLogger("rubber_ring.twitch_chat")


def post_json(path: str, payload: dict[str, object]) -> bool:
    body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
    request = urllib.request.Request(
        f"{RING_BASE_URL}{path}",
        data=body,
        headers={"Content-Type": "application/json; charset=utf-8"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(request, timeout=REQUEST_TIMEOUT) as response:
            return response.status in (200, 201, 202)
    except urllib.error.HTTPError as error:
        try:
            details = json.loads(error.read().decode("utf-8"))
            message = details.get("error", error.reason)
        except Exception:
            message = error.reason
        LOGGER.error("Rubber Ring API %s returned HTTP %s: %s", path, error.code, message)
    except (urllib.error.URLError, TimeoutError, OSError) as error:
        LOGGER.error("Cannot reach Rubber Ring API at %s%s: %s", RING_BASE_URL, path, error)
    return False


def check_api() -> bool:
    request = urllib.request.Request(f"{RING_BASE_URL}/health", method="GET")
    try:
        with urllib.request.urlopen(request, timeout=REQUEST_TIMEOUT) as response:
            payload = json.loads(response.read().decode("utf-8"))
            return response.status == 200 and payload.get("status") == "ok"
    except (urllib.error.URLError, TimeoutError, ValueError, OSError):
        return False


def _get_badge_names(event: object) -> list[str]:
    result: list[str] = []
    for badge in getattr(event, "badges", []) or []:
        badge_name = getattr(badge, "set_id", "")
        if badge_name:
            result.append(str(badge_name))
    return result[:4]


def make_chat_payload(event: object, duration: float) -> dict[str, object] | None:
    """Convert a twitchAPI ChannelChatMessageEvent into the local API shape."""
    chatter_name = str(getattr(event, "chatter_user_name", "Viewer")).strip() or "Viewer"
    message_obj = getattr(event, "message", None)
    message_text = str(getattr(message_obj, "text", "")).strip()
    if not message_text:
        return None

    raw_color = getattr(event, "color", None)
    color = str(raw_color).strip() if raw_color else None
    return {
        "username": chatter_name[:32],
        "message": message_text[:500],
        "color": color,
        "badges": _get_badge_names(event),
        "duration": duration,
    }


async def run_chat(channel_login: str, duration: float) -> int:
    if not check_api():
        LOGGER.error(
            "Rubber Ring is not running at %s. Start RubberRingFollower first.",
            RING_BASE_URL,
        )
        return 2

    config = get_twitch_config()
    if channel_login:
        config["channel"] = channel_login.strip().lstrip("@").lower()

    twitch: Twitch | None = None
    eventsub: EventSubWebsocket | None = None
    try:
        twitch = await Twitch(config["client_id"], config["client_secret"])
        auth = ProtectedTokenStorageHelper(
            twitch,
            CHAT_SCOPES,
            storage_path=CHAT_TOKEN_FILE,
        )
        await auth.bind()

        # The token owner reads chat; the configured channel is the broadcaster.
        chatting_user = await first(twitch.get_users())
        broadcaster = await first(twitch.get_users(logins=[config["channel"]]))
        if chatting_user is None:
            LOGGER.error("Could not identify the Twitch account used for chat authorization.")
            return 2
        if broadcaster is None:
            LOGGER.error("Twitch channel '%s' was not found.", config["channel"])
            return 2

        async def on_chat_message(data) -> None:
            payload = make_chat_payload(data.event, duration)
            if payload is None:
                return
            if not post_json("/chat", payload):
                LOGGER.warning("Could not forward chat message from %s to Rubber Ring.", payload["username"])

        eventsub = EventSubWebsocket(twitch)
        eventsub.start()
        await eventsub.listen_channel_chat_message(
            broadcaster.id,
            chatting_user.id,
            on_chat_message,
        )
        LOGGER.info(
            "Twitch chat connected: #%s. Showing up to 7 recent messages to the left of the cursor.",
            config["channel"],
        )
        LOGGER.info("Run this add-on separately from the Twitch alerts add-on. Press Ctrl+C to stop.")
        await asyncio.Event().wait()
        return 0
    except asyncio.CancelledError:
        raise
    except KeyboardInterrupt:
        LOGGER.info("Chat overlay stopped by user.")
        return 0
    except Exception:
        LOGGER.exception("Twitch chat add-on stopped because of an error.")
        return 1
    finally:
        # Do not let old messages remain floating after the chat add-on exits.
        try:
            post_json("/chat/clear", {})
        except Exception:
            pass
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


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Optional Twitch chat bubbles beside the Rubber Ring cursor."
    )
    parser.add_argument("--api-url", default=RING_BASE_URL, help="Rubber Ring local API URL.")
    parser.add_argument("--config", default="", help="Settings file (default: the one the Rubber Ring panel uses).")
    parser.add_argument("--log-file", default="", help="Base-app add-on log path.")
    parser.add_argument("--channel", default="", help="Override the channel stored in Twitch settings.")
    parser.add_argument(
        "--duration", type=float, default=DEFAULT_MESSAGE_DURATION,
        help="Seconds each chat message remains visible (2-120).",
    )
    parser.add_argument("--check-api", action="store_true", help="Check the Rubber Ring API and exit.")
    parser.add_argument("--test-message", action="store_true", help="Send a sample chat bubble and exit.")
    parser.add_argument("--clear-chat", action="store_true", help="Clear the visible chat and exit.")
    return parser


async def main(argv: list[str] | None = None) -> int:
    global RING_BASE_URL
    args = build_parser().parse_args(argv)
    RING_BASE_URL = args.api_url.rstrip("/")
    config_file = args.config or str(default_config_path(ADDON_ID, None, RING_BASE_URL) or "")
    if config_file:
        try:
            stored = json.loads(Path(config_file).read_text(encoding="utf-8"))
            if isinstance(stored, dict):
                args.channel = str(stored.get("channel", args.channel) or args.channel)
                args.duration = float(stored.get("duration", args.duration))
        except (OSError, json.JSONDecodeError, TypeError, ValueError):
            pass

    if not 2 <= args.duration <= 120:
        LOGGER.error("--duration must be between 2 and 120 seconds.")
        return 2
    if args.check_api:
        if check_api():
            LOGGER.info("Rubber Ring API is responding at %s", RING_BASE_URL)
            return 0
        LOGGER.error("Rubber Ring API is not responding at %s", RING_BASE_URL)
        return 2
    if args.clear_chat:
        return 0 if post_json("/chat/clear", {}) else 1
    if args.test_message:
        ok = post_json("/chat", {
            "username": "RubberRingTest",
            "message": "Twitch chat bubbles are working!",
            "color": "#A970FF",
            "badges": ["MOD", "VIP"],
            "duration": args.duration,
        })
        return 0 if ok else 1

    connect_addon(ADDON_MANIFEST, api_url=RING_BASE_URL, addon_id=ADDON_ID, restart_on_config=True)
    return await run_chat(args.channel, args.duration)


if __name__ == "__main__":
    try:
        raise SystemExit(asyncio.run(main()))
    except KeyboardInterrupt:
        print("Twitch chat add-on stopped.")
