# Rubber Ring Follower – add-on liveness and OBS connection fixes

This update addresses the Add-ons panel showing `Unavailable`, stale controls remaining visible after an add-on exits, the Scheduler's blank manual console, and the OBS authentication error in the supplied log.

## Add-on UI lifecycle

- Add-ons publish their own settings and actions when they register with the base application.
- Registered add-ons send a small authenticated heartbeat every 4 seconds.
- If a process exits, its controls/actions are removed immediately on the next Add-ons refresh.
- If a process is still alive but loses its heartbeat, its contributed controls/actions expire after 15 seconds.
- Launcher cards remain visible so an add-on can be started again; only its runtime-contributed settings/actions disappear.
- Saved settings remain on disk when controls disappear, including passwords. Password values remain redacted in the browser UI.
- The Add-on Manager and renderer/profile runtime imports are isolated, so a renderer/profile import failure does not unnecessarily disable the Add-ons panel.

## OBS Companion authentication

The supplied log reports:

`authentication enabled but no password provided`

This means OBS WebSocket authentication is enabled but the Companion is connecting with an empty password. It is not a GPU, Browser Source, or retry-loop failure.

1. In OBS, open **Tools → WebSocket Server Settings**.
2. Copy the configured WebSocket password (do not send it in chat).
3. Open the Rubber Ring control panel → **Add-ons** and start **OBS Studio Companion**.
4. Wait for its runtime controls to appear, enter the password in **WebSocket password**, and click **Save settings**.
5. The Companion restarts with the saved configuration. Its status should change from `Password required` / `Connecting` to `Connected`.

The companion now reports a clear `needs-credentials` state for an empty/invalid password and suppresses `obsws_python` INFO connection-argument logs so credentials are not copied into logs.

If OBS WebSocket authentication is deliberately disabled, an empty password is valid; the supplied log confirms that authentication is currently enabled.

## Scheduler console

- Manual Windows builds use a visible console and attach a stream log handler.
- A manual launch prints a startup line and either confirms the connection to the Rubber Ring API or reports why it cannot connect.
- When the base application starts the Scheduler, the manager hides its console and redirects output to the add-on log, avoiding an extra window.

## Rebuild

Build the updated base application and add-ons so each executable contains the updated shared add-on SDK:

```powershell
python build_rubber_ring.py
```

For targeted local rebuilds, use the component-specific options shown by:

```powershell
python build_rubber_ring.py --help
```

After rebuilding, replace the existing files in `dist` with the newly generated files before testing.

## Logs

- OBS Companion managed log: `%APPDATA%\RubberRingFollower\addons\logs\obs-companion.log`
- Scheduler managed log: `%APPDATA%\RubberRingFollower\addons\logs\scheduler.log`
- Manual OBS Companion default log: `%USERPROFILE%\.rubber_ring\obs_companion.log`
- Manual Scheduler default log: `%USERPROFILE%\.rubber_ring\scheduler.log`

## Verification

- `python -m unittest discover -s tests -v`: 45 tests passed.
- `python -m compileall -q .`: passed.
- `git diff --check`: passed.
- Main control panel inline JavaScript: passed `node --check`.
- OBS dashboard and overlay JavaScript: passed `node --check`.

The Windows executables and a live OBS WebSocket connection have not been built or smoke-tested in this Linux environment.
