# Changelog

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
