"""A complete Rubber Ring add-on using only the Python standard library (no rubber_ring package needed).

    python hello_http.py [http://127.0.0.1:8765]

Shows a "Greeting" setting and a "Say hello" button in the Rubber Ring panel and closes with Rubber Ring.
The first time, the panel asks you to Allow it.
"""
import json
import sys
import time
import urllib.error
import urllib.request

BASE = (sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8765").rstrip("/")
ADDON_ID = "hello-python"
BASE_GONE_SECONDS = 20
MANIFEST = {
    "name": "Hello (plain Python)",
    "description": "A tiny add-on that talks to Rubber Ring with urllib only.",
    "settings": [{"key": "greeting", "label": "Greeting", "type": "text", "default": "Hello from Python!", "max_length": 60}],
    "actions": [{"id": "hello", "label": "Say hello", "description": "Shows the greeting as a notification card."}],
}
token, config, last_contact = "", {}, 0.0


def call(method, path, body=None, wait=5):
    global last_contact
    request = urllib.request.Request(BASE + path, method=method, data=None if body is None else json.dumps(body).encode(),
                                     headers={"Content-Type": "application/json", "X-Rubber-Ring-Addon-Token": token})
    try:
        with urllib.request.urlopen(request, timeout=wait + 5) as response:
            status, text = response.status, response.read()
    except urllib.error.HTTPError as error:               # an answer with an error code still means Rubber Ring is alive
        status, text = error.code, error.read()
    last_contact = time.monotonic()
    return status, (json.loads(text) if text else {})


def connect():
    global token, config
    status, body = call("POST", "/v1/addons/connect", {"addon_id": ADDON_ID, "manifest": MANIFEST})
    if status == 403 and body.get("denied"):
        print(body["error"]); sys.exit(0)
    if status != 200:
        return False
    token, config = body["token"], body["config"]
    print("Connected. Open the Rubber Ring panel and press Allow." if body["approval"] == "pending" else "Connected.")
    return True


def handle(message):
    global config
    kind = message["type"]
    if kind in ("config", "approved"):
        config = message.get("config", config)
    elif kind == "action":
        greeting = str(config.get("greeting", "Hello!"))
        call("POST", "/v1/toast", {"title": greeting, "label": "HELLO", "sound": "chime"})
        call("POST", f"/v1/addons/{ADDON_ID}/results", {"request_id": message["request_id"], "ok": True, "output": f"Said: {greeting}"})
    elif kind in ("shutdown", "disconnect", "denied"):    # Rubber Ring closed, or the user pressed Disconnect / Deny
        print("Closing."); sys.exit(0)


while True:
    try:
        if not token and not connect():
            raise OSError("not connected")
        status, body = call("GET", f"/v1/addons/{ADDON_ID}/poll?wait=10", wait=10)
        if status == 200:
            for message in body["messages"]:
                handle(message)
        elif status in (403, 410):                         # session gone: connect again
            token = ""
    except (OSError, ValueError):
        if last_contact and time.monotonic() - last_contact > BASE_GONE_SECONDS:
            print("Rubber Ring is gone."); sys.exit(0)
        time.sleep(2.5)
