# Runner controls in the Mac app (paid mode)

Status: draft for approval, 2026-12-08.

## Intent

A signed-in (Teams/Enterprise) user, and the IT person helping them, can see
from the app whether the background runner is healthy and fix the common
problems without a terminal. Free mode has no background runner and shows
none of this.

This is step 1 of three. Step 2 is zero-touch enrolment from an MDM profile
(MDM is trusted for the user's identity by default). Step 3 is SSO sign-in as
an option IT can require. Neither is in this design, but nothing here may
block them.

## Goals

- A **Runner** section in Settings, in paid mode: state (running / stopped),
  signed-in account, server, last sync, runner version.
- **Run a check**: runs the runner's health check and lists each result in
  plain words with pass / warning / problem, plus Copy for support.
- **Restart runner**, with a short confirmation.
- **Sign out**: stops sync on this Mac and returns the app to free mode.
- Free mode: the Runner section is one row with the lock icon and the
  existing Teams hover text. About says "Scanner version" in free mode and
  "Runner version" in paid mode.
- One launchd service name for the runner on macOS.

## Non-goals

- MDM profile enrolment, SSO, a separate enterprise pkg that contains the app.
- Controlling a runner on another machine.
- Log viewer, settings editor for the runner, auto-update.
- Any change to how Enable sync signs in (browser sign-in stays as is).

## Anti-goals

- A timer or background poll in the app. Status is read when Settings opens,
  after each action, and on a Refresh button.
- Free mode starting, installing or probing for a background runner beyond
  the status read it already does at launch.
- Sign out deleting or moving any skill, plugin or backup.

## Approaches considered

1. **One app, section unlocks on sign-in (chosen).** The free DMG becomes
   paid through the existing Enable sync flow; the Runner section appears
   then. Least work, one artifact to sign and test, and the later MDM pkg
   wraps this same app.
2. **Separate enterprise app.** Clean separation, but a second build and
   Enable sync turns into "download another app". Deferred until the MDM pkg
   step, where a second artifact exists anyway.
3. **Controls in a menu-bar item.** Familiar for agents like Santa, but adds a
   always-running app process, which the free design rules out, and duplicates
   Settings.

## Design

**Runner (Rust).**
- `scenery doctor --json` and `scenery sync status --json`. The text output is
  rendered from the same data, so the two cannot drift. Doctor returns a list
  of checks: stable `id`, `status` (`ok` | `warn` | `fail`), and `detail`.
  The app owns the user-facing wording per `id`; an unknown `id` falls back
  to `detail`.
- `scenery status --json` already tells the app whether a runner is present
  and how it was installed; extend it only if account, server or last sync
  are missing.
- Service name: `dev.scenery.agent` everywhere on macOS (it matches the bundle
  id `dev.scenery.mac` and the existing pkg). `daemon install` stops writing
  `com.scenery.agent`. No migration; pre-alpha.

**App (Swift).**
- `RunnerClient` gains `doctor()`, `syncStatus()`, `restartRunner()`,
  `signOut()`. All run the bundled `scenery`, on demand.
- Settings gets a Runner section above About. Paid mode: the status rows and
  three buttons. Free mode: the locked row.
- Restart is offered only when the runner was installed by the app or the
  pkg. For a Homebrew-managed runner the section shows status and the check,
  and names the command to restart it.
- Sign out: confirmation, then `auth logout`, then removal of the background
  service only if the app installed it (same rule as a failed Enable). The app
  returns to free mode. Skills stay on disk exactly as they are.
- If the check shows the bundled and running runner versions differ, that is
  a warning row, not an error.

## Calls made here (overrule any of them)

- Service name is `dev.scenery.agent`, with no migration from the old name.
- Sign out leaves every skill in place and removes only a runner the app
  installed.
- Restart is hidden for a Homebrew-managed runner.
- No auto-refresh; Refresh button instead.

## Left to the builder

- Whether Settings is reachable in paid mode today and what the Status screen
  already shows, so the two do not duplicate each other.
- What the daemon does with the user's private skills at sign out (the
  rule above binds: nothing on disk changes).
- Exact check ids and wording.
