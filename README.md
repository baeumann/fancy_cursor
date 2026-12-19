# Rubber Ring Follower

Rubber Ring Follower is a small Windows overlay that puts animated text around your mouse cursor. It started as a visual cursor effect and now has a few extra tools built around it: a browser-based control panel, reminders, notification sounds, a pixel-art layer, and a local API.

There is also an optional Twitch companion. It listens for stream events and shows alerts on the overlay when someone follows, subscribes, cheers, raids, or redeems channel points.

## What it does

- **Cursor ring:** Text follows the cursor in a springy, rotating ring. You can change the text and its colour.
- **Extra text:** Show a separate horizontal message near the cursor.
- **Pixel art:** Display small pixel sprites with a wobble animation.
- **Reminders:** Set one-off, daily, or weekday reminders for things like breaks, food, or laundry.
- **Sounds:** Use built-in notification tones or send a short custom sound matrix through the API.
- **Browser controls:** Change the overlay and manage reminders from a local page. It opens automatically when the app starts.
- **Local API:** Other scripts and tools can control the overlay over HTTP.

## Download and run

The Windows desktop app is the supported build. Open the [Releases page](https://github.com/baeumann/fancy_cursor/releases) and download the latest `RubberRingFollower` Windows executable. If you want Twitch alerts, download the `RubberRingTwitchAddon` executable too.

Start Rubber Ring Follower first. It opens the control panel in your browser at:

`http://127.0.0.1:8765`

Keep the app running while you use the control panel, reminders, API, or Twitch alerts.

To close the overlay, use **Quit overlay** in the control panel, close it from the Windows taskbar, or press **Ctrl + Alt + F12**.

## Run from source

For development, use Windows 10 or 11 with Python 3.10 or newer. Tkinter is included with the standard Python installer on Windows.

Start the main app from PowerShell in the project folder:

```powershell
py rubber_ring_web.pyw
```

The browser control panel should open automatically. The local API listens on `127.0.0.1`, port `8765`.

## Twitch alerts

The Twitch listener runs as a separate program. Start Rubber Ring Follower before starting the Twitch add-on.

1. Create an application in the [Twitch Developer Console](https://dev.twitch.tv/console/apps).
2. Set its OAuth redirect URL to `http://localhost:17563`.
3. Run `RubberRingTwitchAddon` from the release, or run the Python source with `py twitch_auth.py`.
4. On first launch, enter your Twitch Client ID, Client Secret, and channel login, then authorize the app in your browser.

The listener saves its configuration and OAuth token in your Windows user profile, not in the project folder. On later launches it reuses those settings.

The included alerts cover:

- New followers
- New subscriptions
- Cheers and Bits
- Raids
- Channel point redemptions
- A connection notification when the listener starts

Alerts clear automatically after a few seconds. The Twitch add-on has its own console window; close that window or press **Ctrl + C** to stop it.

If you run the Twitch source rather than the compiled add-on, install its dependency first:

```powershell
py -m pip install twitchAPI
```

## Build it yourself

The local build script uses Nuitka. On Windows, run:

```powershell
py build_rubber_ring.py
```

To build the Twitch companion as well:

```powershell
py build_rubber_ring.py --twitch-addon
```

The first build can take a little longer while Nuitka downloads and prepares its compiler tools. The output is written to the `dist` folder.

GitHub Actions also builds the project automatically. A push to `main` creates downloadable workflow artifacts. Pushing a version tag such as `v1.0.2` starts a build and publishes a GitHub Release with the compiled files attached.

The cursor overlay currently relies on Windows APIs, so the Windows build is the one intended for everyday use. Linux and macOS overlay builds are experimental and are not fully functional yet. The Twitch listener is separate, but it still needs a running Rubber Ring API to display alerts.

## API

The API is available at `http://127.0.0.1:8765` while the desktop app is running.

| Method | Endpoint | Purpose |
|---|---|---|
| `GET` | `/health` | Check whether the app is running. |
| `POST` | `/update` | Change the cursor ring text, colour, or visibility. |
| `GET` / `POST` | `/horizontal` | Read or change the horizontal text. |
| `GET` / `POST` | `/pixel-map` | Read or change the pixel-art layer. |
| `GET` | `/sounds` | List available sound presets. |
| `POST` | `/sound` | Play a preset or custom sound matrix. |
| `GET` / `POST` | `/alerts` | List or add reminders. |
| `POST` | `/alerts/{id}/toggle` | Pause or resume a reminder. |
| `POST` | `/alerts/{id}/delete` | Delete a reminder. |

For example, this plays the built-in soothing sound:

```json
{
  "preset": "soothing"
}
```

The API is intended for local use. It has no authentication, so keep it bound to `127.0.0.1` and do not expose port `8765` to the internet or an untrusted network.

## Configuration and security

Twitch credentials and tokens are saved in your user profile:

- Windows: `%APPDATA%\\RubberRingFollower\\`
- macOS: `~/Library/Application Support/RubberRingFollower/`
- Linux: `~/.config/rubber-ring-follower/`

Keep those files private. Do not commit Twitch credentials, OAuth tokens, or local application data to this repository. If a Twitch Client Secret has ever been shared publicly, revoke it in the Twitch Developer Console and create a new one.
