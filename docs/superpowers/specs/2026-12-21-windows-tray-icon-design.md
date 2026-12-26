# Windows tray icon: design

Date: 2026-12-21. Status: draft for owner approval.
Amends: `2026-12-06-windows-runner-design.md` (the Windows runner design).

## Intent

On Windows, a person who never opens a terminal must be able to see that Scenery has stopped working and fix it: sign in the first time, sign in again, pair the PC again after IT revoked it, and restart the runner. Without this, a signed-out or revoked PC stops syncing with nothing on screen, and the only fix is a command line.

Owner's words (2026-12-21): "a tray icon with a minimal interface that allows the user to re-login, fix the runner, etc. It should allow a non-technical person to at least login and/or restart the runner if needed. No local management is needed (we won't offer a free version for windows)."

## Goals

- A tray icon that is always present while the user is logged on and Scenery is installed.
- The icon and its first menu line say, in plain words, whether Scenery is working.
- First sign-in after install, from the tray, with no terminal and no Claude Code needed.
- Sign in again when the session ended; pair again when IT revoked the device.
- Restart the runner. Run a check and copy the result for support. Open the portal. Sign out.

## Non-goals

- Any listing or management of skills, MCP servers or plugins. The portal does that.
- A window, a settings screen or a status panel. Menu, standard dialogs and notifications only.
- A free local mode on Windows.
- A full equivalent of the Mac app. The Windows runner design's non-goal "any Windows equivalent of the Mac app" now reads: no full app; a tray icon only.
- A server field for the user. The server is what IT set at install (see Sign-in).
- Fleet pairing with one code (unchanged, its own card).

## Anti-goals

- A tray icon that says "working" when the runner is not. When the state cannot be read, it says so.
- A password or keychain prompt caused by the tray's polling.
- Any new runtime dependency, a second installer, or a UI framework.
- Measurable idle cost. The tray must not push the supervisor or the daemon over the runner's budgets.

## Constraints

- Windows 10 22H2 and Windows 11, `x86_64-pc-windows-msvc`, static C runtime, `windows-sys` only (the Windows runner design's rules).
- Idle budget is a release gate. The tray adds no timer that wakes more often than the supervisor already does, and starts no process on a timer.
- User-facing words match the Mac menu bar where the state is the same, with "PC" for "Mac".
- The pair code is never put on a command line and never logged.

## Approaches

1. **Menu-only tray icon inside `scenery-agent.exe` (chosen by the owner, 2026-12-21).** Native tray icon and right-click menu in the supervisor that already runs at logon with a hidden window. Results and errors use standard Windows dialogs and notifications. Smallest build, no new dependency, nothing extra to install or sign. Cost: check results are plain text in a dialog, not a styled list.
2. **Tray icon plus a small status window.** Friendlier to read, room for a check list. Cost: hand-built native window code in Rust, two to three times the work, more to test on both Windows versions.
3. **Separate app in a UI framework** (.NET/WinUI or a web-view shell). Rejected: a runtime dependency or tens of MB in the installer and a second signed executable, for an interface this small.

## Design

### Where it lives

In `scenery-agent.exe`, the supervisor from section 2 of the Windows runner design. It already starts at logon from the `Run` key, is a GUI-subsystem process and owns a hidden top-level window. The tray icon is added to that window with `Shell_NotifyIconW`. No new binary, no new process.

The supervisor does not link the runner's crates for this. It gets every fact and performs every action by running the installed `scenery.exe` with `--json`, the same contract the Mac app uses (`status`, `doctor`, `daemon restart`, `auth login`, `auth pair`, `auth logout`, `sync now`). Child processes are started with no console window.

### States

One state at a time, from `scenery status --json` (`presence`, `sign_in`, `daemon_running`) plus what the supervisor knows about the daemon it started.

| State | When | Icon | First menu line |
|---|---|---|---|
| Working | `sign_in` is `ok`, daemon running | normal | Scenery is on. Signed in as `<user>`. |
| Not signed in | `sign_in` is `none` | attention dot | Sign in to finish setting up Scenery |
| Signed out | `sign_in` is `ended`, `unreadable` or `missing` | attention dot | Scenery was signed out on this PC |
| Revoked | `sign_in` is `revoked` | attention dot | IT signed this PC out of Scenery |
| Not running | the daemon is not running and the supervisor is backing off or gave up | attention dot | Scenery is not running |
| Unknown | `status` failed or timed out | attention dot | Scenery could not read its status |

`locked` (credential store locked) counts as Working, as on the Mac. Revoked wins over the other sign-in states, as in `status`. Not running wins over every sign-in state, because `auth login` needs a running daemon (it exits 2 without one): the user restarts first, then signs in.

### Menu

```
Scenery is on. Signed in as dana@example.com      (disabled line)
──────────────────────────────
Open the portal
Run a check…
Restart Scenery
──────────────────────────────
Sign out…
```

The action that fixes the current state is first under the status line and is the default (bold) item:

- Not signed in: **Sign in…**
- Signed out: **Sign in again…**
- Revoked: **Pair this PC again…**
- Not running: **Restart Scenery**

Left click and right click both open the menu. Double click runs the default item. "Sign out…" is shown only when signed in. There is no Quit item: the supervisor keeps the runner alive, and removal is through Installed apps.

### Actions

- **Sign in / Sign in again.** Runs `scenery auth login --registry-url <server>`, which opens the browser. While it runs, the item reads "Waiting for the browser…" and a second click brings nothing new up. Success: a notification "Scenery is signed in." Failure or timeout: a dialog with the runner's error line and a "Try again" button.
- **Pair this PC again.** Opens the portal's pairing page (`<server>/portal/devices?pair=1`) and a small standard input dialog for the code. Runs `scenery auth pair --registry-url <server>` with the code in the child's `SCN_PAIR_CODE` only. Same success and failure handling.
- **Restart Scenery.** The supervisor stops the daemon cleanly (the graceful-stop request from the Windows runner design) and starts it again, resetting its backoff. Notification "Scenery restarted." or a dialog with the reason it did not start. No confirmation: nothing is lost by a restart.
- **Run a check.** Runs `scenery doctor --json` and shows a standard task dialog: one line per check that is `warn` or `fail` with its `detail`, or "Everything looks fine." when all pass. Buttons: "Copy for support" (plain text of the full result, runner version and server, no tokens) and Close.
- **Open the portal.** Opens `<server>/portal` with the shell API.
- **Sign out.** Confirmation dialog first (it is not undoable from the tray without signing in again): "Scenery will stop syncing tools on this PC until you sign in again." Runs `scenery auth logout --json`. The runner stays installed and running, in the Not signed in state. Unlike the Mac app, sign-out does not remove the agent: on Windows there is no free mode to fall back to.

`<server>` is the registry URL from IT policy (`HKLM\Software\Policies\Scenery`), else from install (`HKCU\Software\Scenery`), else the runner's built-in default, resolved by the runner itself; the tray passes no URL of its own when `status` already reports one.

### Uninstall

Owner, 2026-12-21: "We should include an uninstall with the installer for windows."

The MSI is the uninstaller (section 9 of the Windows runner design): it registers Scenery under Settings → Apps → Installed apps, and removal there restores the AI clients' configs, stops this user's shims and the supervisor (the tray icon goes with it), and deletes the local sign-in. This design adds one thing so a non-technical person can find it: the MSI also creates a Start menu folder "Scenery" with an "Uninstall Scenery" shortcut that starts the same removal, with the standard Windows confirmation. There is no Uninstall item in the tray menu, so it cannot be hit by accident next to Restart.

### Notifications

- Once after install, when the state is Not signed in: "Scenery is installed. Sign in to finish." Clicking it starts sign-in. Shown once per install, remembered in `HKCU\Software\Scenery`.
- When the state changes from Working to Signed out or Revoked: one notification with that state's line. Clicking it runs the default action. Not repeated until the state has been Working again.
- No notification for Not running unless the supervisor has given up restarting.

### Keeping the state fresh without a timer

The tray re-reads `status` only on events: at supervisor start, when the daemon it supervises starts or exits (the supervisor calls the waker the tray installed through `DaemonControl::set_waker`), when the menu is about to open (while an action runs the menu opens at once; otherwise it waits up to 1 s for that read, then shows the last known state), after each action finishes, and when the daemon signals a change. For the last one the daemon needs a Windows counterpart of the Darwin `dev.scenery.agent.changed` notification: a named, per-user auto-reset event (`Local\scenery-agent-changed-<SID>`) that the daemon sets under the same fingerprint rule and the supervisor waits on in its existing message loop (`MsgWaitForMultipleObjects`). No polling timer.

### What changes in the Windows runner design

- Non-goals: "any Windows equivalent of the Mac app" becomes "a full Windows app; a tray icon is in scope, see the tray icon design".
- Section 2: the supervisor also owns the tray icon and the change event wait.
- Section 9: "Pairing is unchanged…" gains "or uses the tray icon's Sign in". After install the supervisor shows the first-run notification.
- Order of work: the tray icon is part of step 6 (Package), after the supervisor exists; acceptance (step 7) adds a non-technical walkthrough on Windows 10 and 11.

### What the runner must gain first

Found by reading the code; each is runner work the tray depends on, and belongs in the plans that already own that area.

- **Server lookup.** The registry-URL order from section 3 of the Windows runner design (IT policy in `HKLM`, then install value in `HKCU`, then the default) is not implemented; only the macOS managed-preferences read exists (`scenery-core/src/pkg_mode.rs`), and `auth login`, `auth pair` and `auth logout` default to prod. The runner resolves the server itself on Windows, and `status --json` reports the resolved server in `registry` even before the first sign-in. Until that exists the tray must not ship: its Sign in would go to prod.
- **Opening the browser.** `try_open_browser` runs `cmd /c start <url>` on Windows, which breaks on `&` in the OAuth URL and flashes a console. It uses `ShellExecuteW` (already required by the Windows runner design).
- **`daemon_running`.** `status` tests whether the socket file exists, which is never true for a named pipe. On Windows it connects to the pipe, as the Unix path connects to the socket.
- **The change event** described above (the Windows counterpart of `notify.rs`), in the daemon plan.
- **The supervisor itself.** `scenery-agent.exe` does not exist yet; the tray is built in the Package plan, after it.

## Testing

- State mapping and menu contents are pure functions of the `status` JSON and the supervisor's daemon state: unit-tested on every platform against the existing status fixtures.
- The "Copy for support" text is a pure function of the `doctor` JSON: unit-tested, including that it contains no token.
- On the Windows 11 VM (and on Windows 10 once a machine exists, see Windows 10 below), by hand, as a standard user: install, first-run notification, sign in from the tray, revoke the device in the portal and pair again, end the session and sign in again, kill the daemon and see it return, Restart, Run a check, Sign out, log off and on.
- Resource check: supervisor idle CPU and memory with the tray, against the same budget run as the daemon.

## Left to the builder

- Icon artwork sizes and the attention-dot overlay (from the existing Scenery mark).
- The input dialog for the pair code (a small dialog template is fine).
- Exact timeouts for `status` and the actions: 5 s for status, as on the Mac; 310 s for sign-in, just over the 5 minutes `auth login` itself waits for the browser, and the same for pairing (which opens no browser) (the Mac app's 120 s cut a slow first sign-in short), and a timeout says the sign-in took too long, not "run a check".
- Behaviour when Explorer restarts (re-add the icon on `TaskbarCreated`).
- Whether notifications use the tray balloon API or toast; the balloon API needs no app registration.

## Calls made by Claude, not yet confirmed by the owner

- The server is never typed by the user.
- A one-time first-run notification.
- No Quit item.
- Uninstall is a Start menu shortcut and Installed apps, not a tray menu item.
- The words are "Sign in", as on the Mac, not "Log in".

Confirmed by the owner 2026-12-21: after sign-out (and before the first sign-in) the tray just says to sign in to Scenery; the runner stays installed and running.
- Event-driven refresh through a new per-user named event set by the daemon.
- The tray talks to the runner only through `scenery.exe --json`.
- Not running outranks the sign-in states.

## Windows 10

Owner, 2026-12-21: Windows 10 stays untested for now; the owner will set up a machine later. None exists today: the build box is Server 2025 and the VM is Windows 11 on ARM (x64 under emulation). The hand walkthrough in Testing runs on the Windows 11 VM only until then, and the Windows 10 run is tracked as a board card.
