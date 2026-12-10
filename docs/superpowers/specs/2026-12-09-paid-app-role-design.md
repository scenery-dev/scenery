# The Mac app in Teams mode: a window into this Mac

Status: draft for approval, 2026-12-09.

## Intent

Once a user is signed in to Teams, the web portal is the one place tools are
managed. The Mac app stops being a manager and becomes the place to see this
Mac, fix what only this Mac can fix, and flip personal switches. Decided with
the owner on 2026-12-09.

Why: two UIs editing the same state drift, and IT's decisions need one home.
But only the device knows local facts (differing copies, unsent edits, a held
skill, an unhealthy runner), and today paid mode shows the list while offering
no way to resolve any of them.

## Goals

1. **See.** Every tool on this Mac with one plain state: synced, waiting for
   IT review, held (with the reason), turned off, not sent yet.
2. **Fix locally.**
   - Differing copies: the user picks the copy to keep before the runner
     manages either. The runner never picks for them.
   - Held skills: the reason in plain words and the one action that clears it.
   - Sign-in expired or runner unhealthy: a notice that leads to the Runner
     section.
3. **Personal switches**, for the user's own tools only: turn off / on for
   this Mac. Restore original setup stays.
4. **Link out.** Share with team, install from the catalog, request an MCP
   server, and "see this in the portal" open the matching portal page.
5. Wording in paid mode never mentions an action paid mode does not offer.

## Non-goals

- Catalog browse or install inside the app (revisit after the pilot).
- Any admin decision in the app.
- Changing free mode.

## Anti-goals

- A second copy of portal state the app can edit.
- The app writing to client folders itself in paid mode; every change goes
  through the runner.

## Approaches considered

1. **Portal manages, app is the local window (chosen).**
2. **App mirrors the portal** (browse, install, share in both). Convenient,
   but two managers of one state, and double the UI to keep true.
3. **App is status only** (no list, just the Runner section). Simplest, but
   leaves local problems with no place to be solved, which is what the first
   real onboarding run hit ("notes" was chosen without asking).

## Design

**Runner.** `inventory --json` already lists what is on the Mac. It gains,
per item, the sync state the daemon knows (synced, pending review, held +
reason code, not sent). New on-demand commands, JSON, same shape as the
existing ones: resolve a held skill by choosing a copy; turn an own skill
off / on for this device. The daemon stops auto-choosing between differing
copies: both are held until the user chooses.

**App.** In paid mode the results list keeps its rows and gains a state
column from the runner's data. Row actions: Details always; Turn off / Turn
on for own tools; "Choose a copy" for a held pair; "Open in portal" for
everything that is managed there. The setup notice and Settings name what
needs the user, as they do now, with paid-mode wording. The status screen's
"See what's on this Mac" opens the list.

**Portal links.** One helper builds portal URLs from the registry and the
item's server id; an item with no server id links to the portal's own-tools
page.

## Depends on

The onboarding run on 2026-12-09 found that skills the free app already
manages are not sent to the server after sign-in (16 on the Mac, 1 in the
portal). "See" is meaningless until that is fixed, so it is the first task.

## Calls made here (overrule any of them)

- Turn off / on stays available in paid mode for the user's own tools.
- Differing copies are held for the user instead of the runner choosing.
- No in-app catalog for now.
- Remove (uninstall) of an own skill is done in the portal, not the app.

## Left to the builder

- Exact state names and held-reason wording.
- Which portal page each link opens.
- Whether the state column needs a daemon call or can be read from state.db
  read-only, like `sync status`.
