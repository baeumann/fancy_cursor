# Changelog

## 4.2.2

- A program started from `target/debug` or `target/release` lists the add-ons that `cargo build` put next to it.
- Removed an unused dependency of the packaging tool.

## 4.2.1

- Smoother motion: the ring, texts, pixels, chat bubbles and visualizer are drawn between two physics steps, so a
  frame that comes a little early or late no longer stands still or jumps. On Windows, frames now follow the screen's
  refresh, and Windows is asked not to slow the program down in the background.
- Fixed: things no longer jump for a moment when an add-on posts the same text or picture again.
- Audio Visualizer: new **Style** setting with concentric circles around the pointer (or circles and bars).
- New add-on **Addon Orbit**: badges circling the pointer show which add-ons run, and how many.
- The program has its own icon, also in the taskbar.
- API: `POST /addon-icons`; the visualizer accepts `style` (`bars`, `rings`, `both`).
- Releases: the macOS package is built by its own workflow, so a missing Mac runner no longer turns the release run
  red. It is now the Intel (x64) build.

## 4.1.0

A rewrite of Rubber Ring Follower and its add-ons in Rust.

- One small program per add-on, no Python runtime.
- Add-ons stay running when something is missing (Twitch login, OBS, audio device), say what is needed in their
  log and status, and Twitch can be set up in the web panel.
- Thick burnout smoke whenever something appears on the ring or changes.
- Audio visualizer: moving rainbow colours (or your own three), falling peak caps, glow, reflection, smoke on
  bass beats, automatic gain, follows a change of the default playback device.
- OBS Companion: a stream or recording is announced once (no second message while stopping or on pause), and the
  Browser Source is reloaded when it is updated.
- Release workflow accepts `vX.Y.Z` and `v.X.Y.Z` tags and checks them against the version.
