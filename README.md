# Rubber Ring Follower

A cursor-following desktop overlay with a browser control panel, a local HTTP API, reminders, synthesized notification sounds, a wobbling pixel-art layer, and optional Twitch stream alerts.

This is the small, easy-to-use project package. It includes the application, a one-command local builder, Twitch authentication/alerts, this README, a `.gitignore`, and one GitHub Actions workflow for automatic builds.

## The files

| File | What it does |
|---|---|
| `rubber_ring_web.pyw` | Starts the desktop overlay, browser control panel, reminders, sounds, and local API. |
| `build_rubber_ring.py` | Builds the main app or, with `--twitch-addon`, the separate Twitch executable. |
| `twitch_auth.py` | Twitch authentication and EventSub listener source used to create the Twitch add-on binary. |
| `README.md` | Setup and usage instructions. |
| `.gitignore` | Keeps build output and Python cache files out of Git. |
| `.github/workflows/build.yml` | Automatically builds platform artifacts when you push to GitHub. |

## 1. Run Rubber Ring Follower (Windows)

Requirements: Windows 10/11 and Python 3.10 or newer. Tkinter should be included with the standard Python installer.

Open PowerShell in this folder:

```powershell
py rubber_ring_web.pyw
```

The app starts the local API and opens the control panel automatically:

`http://127.0.0.1:8765`

**Closing the main application:** The overlay now has a Windows taskbar entry. You can close it from the taskbar, click **Quit overlay** in the browser control panel, or press **Ctrl + Alt + F12** anywhere. The global shortcut is useful because the transparent cursor overlay itself does not have a normal title bar. The app releases the shortcut and stops its local API, reminder scheduler, and sound worker during shutdown.

The overlay API listens on localhost only. Do not expose port `8765` to the internet or an untrusted network.

## 2. Build the executable locally

The local build is deliberately one command. On Windows, open PowerShell in this folder and run:

```powershell
py build_rubber_ring.py
```

The builder automatically installs Nuitka (if needed), enables non-interactive downloads of compiler helpers, and writes the result to `dist/`. On Windows the result is `dist/RubberRingFollower.exe`.

To also build the separate Twitch connector executable, run this second command:

```powershell
py build_rubber_ring.py --twitch-addon
```

The builder automatically installs the pinned `twitchAPI` dependency (`4.6.1`) and creates `dist/twitch-addon/RubberRingTwitchAddon.exe` on Windows (`.bin` on macOS/Linux). This is a console application because it needs to collect Twitch credentials on first launch, display connection logs, and support Ctrl+C to stop.

The Twitch add-on build does not delete the main app output, so run the normal app build first and the `--twitch-addon` build second.

Nuitka may download its Windows dependency-analysis helper (`depends.exe`) the first time. The builder includes `--assume-yes-for-downloads`, so the build will not stop at an interactive Yes/No prompt in GitHub Actions or a local terminal. Nuitka documents this switch for automatically downloading helpers such as the dependency walker and compiler tools. [Nuitka option reference](https://github.com/Nuitka/Nuitka-Action/blob/main/action.yml).

Optional advanced commands:

```powershell
py build_rubber_ring.py --debug-console
py build_rubber_ring.py --standalone
py build_rubber_ring.py --version 1.2.0.0
```

**Local build and automatic build are separate:** local builds target the computer you're using. GitHub Actions builds on native Windows, macOS, and Linux runners when you push to `main`/`master`, create a `v*` tag, or manually start the workflow from the GitHub Actions tab.

### Automatic GitHub Releases (with downloadable binaries)

A normal push to `main` or `master` creates downloadable build artifacts in the GitHub Actions run. The workflow builds the Rubber Ring desktop app and the Twitch add-on in separate jobs, so a problem with the experimental macOS/Linux desktop overlay does not hide a successful Twitch connector build.

To create a GitHub Release with the compiled files attached, push a version tag:

```bash
git tag v1.0.1
git push origin v1.0.1
```

After the builds finish, the workflow checks out the tagged repository again in the separate release job, then automatically creates and publishes a GitHub Release named `Rubber Ring Follower v1.0.1` and attaches both applications for each platform. The release includes `RubberRingFollower-*` desktop packages and `RubberRingTwitchAddon-*` console binaries. Each Actions job runs on a fresh runner, so the release job needs its own checkout for `gh release create --verify-tag`. GitHub also provides its usual source-code ZIP and TAR.GZ archives. You do **not** need to create the Release manually in the GitHub website.

You can also use **Actions → Build and Release Rubber Ring Follower → Run workflow** and select a `v*` tag. Running it on a branch builds temporary Actions artifacts only; running it on a version tag also publishes/updates that tag's Release.

The workflow creates the release with its assets before publishing it. This is important for repositories with immutable releases, where assets cannot be added after publication. If you already published a source-only release for a tag and GitHub prevents adding assets, create a new version tag (for example `v1.0.1`) after pushing the updated workflow. The existing published release may be immutable.

The Windows package is the supported cursor-overlay application. macOS and Linux Rubber Ring desktop packages are experimental compile checks, not usable cursor-overlay releases yet, because the current desktop overlay still uses Windows cursor/window APIs. The Twitch add-on is a separate console executable built for each native runner; it still needs a reachable Rubber Ring API at `RUBBER_RING_BASE_URL` (localhost by default).

## 3. Set up Twitch once

The Twitch listener is a separate process. Start Rubber Ring Follower first and leave it running.

1. Create a Twitch application at [Twitch Developer Console](https://dev.twitch.tv/console/apps).
2. Add this OAuth redirect URL to the Twitch application's settings:

   `http://localhost:17563`

3. Install the one Twitch dependency:

   ```powershell
   py -m pip install --upgrade twitchAPI
   ```

4. Start the Twitch integration in a terminal. You can run the Python source:

   ```powershell
   py twitch_auth.py
   ```

   Or run the compiled Windows add-on after building it:

   ```powershell
   .\dist\twitch-addon\RubberRingTwitchAddon.exe
   ```

5. On first run, enter your Twitch Client ID, Client Secret, and channel login. The Client Secret input is hidden. Your browser opens so you can authorize the requested Twitch permissions. The compiled add-on behaves the same way and keeps a visible terminal window on Windows. Close that console window with its **X** button or press **Ctrl + C** to stop the Twitch listener. If launched from an existing terminal, the listener uses that terminal window.

The credentials and OAuth token are saved outside this repository in your user profile:

- Windows: `%APPDATA%\RubberRingFollower\`
- macOS: `~/Library/Application Support/RubberRingFollower/`
- Linux: `~/.config/rubber-ring-follower/`

The files are `twitch_config.json` and `twitch_user_token.json`. They are not placed in the project folder and should never be shared. On subsequent runs, the saved settings and token are reused.

To change the Twitch account or credentials, close the listener and edit or delete `twitch_config.json` in that folder. Deleting `twitch_user_token.json` forces Twitch authorization again.

### Twitch alerts included

| Event | Visual | Sound |
|---|---|---|
| Follow | Welcome text + heart | Follow melody |
| Subscription | Thank-you text + star | Subscription melody |
| Cheer / Bits | Cheer text + gem | Cheer melody |
| Raid | Raid text + rocket | Raid melody |
| Channel point redemption | Reward text + coin | Chime |
| Connected | Twitch status + Twitch sprite | Success chime |

Alerts automatically clear after six seconds by default.

Optional environment settings:

```powershell
$env:TWITCH_CHANNEL = "your_channel_login"
$env:RUBBER_RING_ALERT_DURATION = "6"
$env:RUBBER_RING_ENABLE_SOUNDS = "true"
$env:RUBBER_RING_BASE_URL = "http://127.0.0.1:8765"
```

For unattended use, you can also set `TWITCH_CLIENT_ID` and `TWITCH_CLIENT_SECRET` as environment variables instead of entering them interactively.

## 4. API quick reference

Base URL: `http://127.0.0.1:8765`

| Method | Endpoint | Purpose |
|---|---|---|
| `GET` | `/health` | Check whether the app is running. |
| `POST` | `/update` | Set cursor-ring text, color, and visibility. |
| `GET` / `POST` | `/horizontal` | Read or set horizontal text. |
| `GET` / `POST` | `/pixel-map` | Read or set the wobbling pixel map. |
| `GET` | `/sounds` | List built-in sound presets. |
| `POST` | `/sound` | Play a sound preset or custom sound matrix. |
| `GET` / `POST` | `/alerts` | List or create reminders. |
| `POST` | `/alerts/{id}/toggle` | Pause or resume a reminder. |
| `POST` | `/alerts/{id}/delete` | Delete a reminder. |

Example ring update:

```json
{
  "text": "SYSTEM ONLINE • ",
  "color": "#00FFAA",
  "visible": true
}
```

Example sound:

```json
{
  "preset": "soothing"
}
```

The full request formats can be read directly in the API handler in `rubber_ring_web.pyw`.

## 5. Security notes

- Rotate any Twitch Client Secret that was previously pasted into source code or shared in chat.
- Keep the Twitch configuration and token files in your user profile private.
- Never upload credentials, OAuth tokens, or the contents of your application-data folder to GitHub.
- The local HTTP API has no authentication. It is intentionally restricted to `127.0.0.1`; do not change that casually.

## Upload to GitHub

Create an empty GitHub repository, extract these files into a folder, then run:

```bash
git init -b main
git add .
git commit -m "Initial Rubber Ring Follower project"
git remote add origin https://github.com/YOUR-USERNAME/YOUR-REPOSITORY.git
git push -u origin main
```

Replace the remote URL with your repository's URL.

## Platform status

The desktop overlay currently depends on Windows cursor APIs, transparent window styling, click-through styles, and Windows sound support. The Twitch connector is built as a separate console executable for Windows, macOS, and Linux. It requires the Rubber Ring API to be running at the configured `RUBBER_RING_BASE_URL`.
