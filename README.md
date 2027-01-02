# Rubber Ring Follower

A cursor overlay for Windows: a springy ring of text around the pointer, notifications with thick burnout smoke, and
a local platform for add-ons. Written in Rust.

## Run it

1. Download `RubberRingFollower-windows-x64.zip` from the releases and unzip the whole folder.
2. Start `RubberRingFollower.exe`. The control panel opens at <http://127.0.0.1:8765>.
3. Press **Start** on the add-ons you want.
4. Quit with **Ctrl+Alt+F12**. Add-ons close with the program.

The programs are not code-signed, so Windows SmartScreen may ask once (*More info* > *Run anyway*).

Linux and macOS builds run the panel, the API, the add-ons and the OBS Browser Source; the desktop overlay itself
is Windows only.

## Add-ons

| Add-on | What it needs | What it does |
| --- | --- | --- |
| Addon Orbit | nothing | small badges circling the pointer: which add-ons run, and how many |
| Audio Visualizer | a playback device or microphone | rainbow spectrum beside the pointer, or circles around it |
| Reminder Scheduler | nothing | timed reminders with snooze |
| Twitch Alerts | Twitch application, channel | follows, subs, cheers, raids, redemptions |
| Twitch Chat Overlay | Twitch application, channel | chat bubbles |
| OBS Studio Companion | OBS WebSocket (OBS 28+) | stream, recording, scene, mic and replay notices |

The visualizer's look is chosen in its settings under **Style**: spectrum bars beside the pointer, concentric circles
around it, or both. The Addon Orbit badges move outward while the circles are showing. The badges and circles are part of
the desktop overlay; the OBS Browser Source does not draw them.

An add-on that is missing something stays open and says what in its log and status. Saving its settings restarts it.

### Twitch

Create an application at <https://dev.twitch.tv/console/apps> with the OAuth redirect URL
`http://localhost:17563`. Enter its Client ID, Client Secret and your channel name in the add-on's settings and
press **Save**. The browser opens once for sign-in. On Windows the secret and tokens are stored encrypted (DPAPI).

### OBS

In OBS enable **Tools > WebSocket Server Settings** and copy the password into the companion's settings. The button
**Add / update full Rubber Ring overlay** adds the Browser Source to the current scene.

## Folder layout

```
RubberRingFollower.exe
addons/<add-on id>/<program>.exe
```

Settings live in `%APPDATA%\RubberRingFollower` (add-on logs in its `addons\logs` folder).

## Environment variables

`RUBBER_RING_PORT` (default 8765), `RUBBER_RING_DATA_DIR`, `RUBBER_RING_ADDONS_DIR`, `RUBBER_RING_NO_BROWSER=1`,
`RUBBER_RING_UI_SCALE`, `RUBBER_RING_CLICK_RIPPLES=1`.

## Writing add-ons

Any program that talks to the local HTTP API can be an add-on. `crates/rr-sdk` is the Rust SDK
(`crates/rr-sdk/API.md`), `examples/` has samples, and `addons/README.md` describes the protocol.

## Build

```sh
cargo build --release --workspace        # Linux also needs: pkg-config libasound2-dev
cargo run --release -p rr-tools -- package
```

After `cargo build`, start `RubberRingFollower` from `target/debug` or `target/release`: the add-ons built next to it
are listed without being copied anywhere. A copy in an `addons/<id>/` folder there takes precedence.

## Release

The tag must match `version` under `[workspace.package]` in `Cargo.toml`. Two ways:

* **Button:** GitHub > Actions > *Build and release* > *Run workflow* > tick **release**. The tag
  `v<version>` is created for you.
* **Tag:** `git tag v4.2.2 && git push origin v4.2.2` (`v.4.2.2` works too).

For the next release, raise the version, run `cargo update --workspace`, commit `Cargo.toml` and `Cargo.lock`, and
update `CHANGELOG.md`.

The release holds the Windows and Linux packages as soon as *Build and release* is green. It then starts the separate
*macOS package* workflow, which attaches the (Intel) macOS package when a Mac runner is free. If that one fails or
never starts, the release stays complete for Windows and Linux; run it again under Actions > *macOS package* with the tag.
