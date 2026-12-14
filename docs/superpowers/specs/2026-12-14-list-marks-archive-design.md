# Mac app list: marks, Action needed, Archive

Date: 2026-12-14. Mock: `scenery-list-mock.html` (sent to the owner; approved "Looks good").

## Why

The owner finds the list's text chips and per-row state buttons overwhelming, and the
states behind them ("Manage", "Enable", "Disabled") confusing. What a person needs to know
about a tool at a glance is small: is it looked after remotely or only on this Mac, and is
there a problem. Everything else belongs in the details page or in Action needed.

## Goals

- Every tool in **All tools** is on. There is no "off" state, no Turn on / Turn off, no state chip.
- One small mark per row replaces the State column's chips.
- **Remove** is the only row action.
- Problems are alerts (warning or critical). The person acts on them in the details page.
- Anything waiting for the person lives in **Action needed**, never in a section at the bottom of a list.
- A new **Archive** view lists what was removed from this Mac and lets it be added back.

## Non-goals

- Portal changes. Changing what the company check blocks in Teams mode.
- Restyling the Marketplace or the details page beyond what the removed states force.
- Background work in free mode (still none).

## Anti-goals

- A removed tool's files being lost. Remove always leaves a way back (local archive or portal).
- Colour as the only signal. Every mark has its own shape, a tooltip and a VoiceOver label.
- New functionality placed under a list.

## The marks

| Mark | Shape | Meaning | Where |
|---|---|---|---|
| Online | filled green circle | managed through the portal | Teams |
| Local only | hollow grey circle | on this Mac, not in the portal | Teams |
| Syncing | half-filled circle | uploading or waiting on the portal | Teams |
| Warning | amber triangle | works, needs a look | both |
| Critical | red cross-in-circle | serious finding, or blocked | both |
| Teams feature | lock | not managed in free mode (MCP servers) | free |

An alert mark replaces the online/local mark on that row. Free mode shows no online, local
or syncing mark: nothing there is remotely managed. Colours are muted, defined light and
dark, mark contrast at least 3:1.

Teams mapping from `ItemSync.state` (`SyncState.swift`):

- `synced`, `approved`: Online.
- `tracked`: Local only.
- `not_sent`, `in_review`: Syncing.
- `held` (copies differ, flagged by check), `rejected`, `turned_off`: Warning.
- `failed` (refused by check, secret found): Critical.
- `blocked` (IT revoked): Critical, and the row is hidden from All tools; it appears only in Action needed.

Merged rows keep today's worst-state rule.

## All tools

Row: mark, name, kind, quiet **Remove**, click for details. No State column, no chips, no
bulk Turn on/off (bulk Remove stays). Protected (built-in) items stay hidden as they are today.
Not listed: blocked tools, found-but-not-added tools (free mode), and Claude Code plugins that
are switched off in Claude Code. Listed without Remove, with the reason on the details page: a
plugin Claude Code installed itself (the runner cannot remove it), and a copy in a client folder
the runner does not manage yet.

## Action needed

One sidebar row with a count, one list. Each row: mark, name, one line saying why, one button.

- Teams: what `scenery sync attention` reports today, plus blocked tools ("Blocked by your company.", button Details).
- Free: tools with a check finding (button Details), and found tools Scenery has not added ("Found on this Mac, not added yet.", button **Add to Scenery**). Free mode already adds every skill it finds on Get started and on each Refresh (`AppModel.adoptAll`), and that stays. So the only tools that wait here are the ones the automatic step leaves alone today: a skill whose copies differ (the button opens the existing choose-a-copy sheet).
- Copies differ keeps its Compare flow.

## A failed check no longer turns a tool off

Today, after adding, the app turns off every tool with a check finding
(`AppModel.failingIDsToTurnOff`) and asks before turning it back on. That goes away, together with
`acceptedFailing` and the `EnableFailingSheet`: the tool
stays on, carries a critical or warning mark, and is listed in Action needed. The details page
shows the finding and offers Remove. This is the owner's "a user should own their security"
decision applied to the list. Teams mode is unchanged on the runner side: the company check
can still hold or block a skill.

Rows that are already `disabled` when this ships are shown in Action needed as a warning
("Turned off earlier.") with Turn on and Remove in the details page. Nothing new enters that state
(Claude Code's own plugins excepted, which are simply not listed while off).

## Remove

- **In the portal** (Teams, own synced skill): unchanged from `851ad8b`. Removed from every
  client; the portal keeps the archived copy. Notice points to the portal.
- **Local only** (all of free mode; Teams skills the server has no row for): removed from every
  client and kept in the local archive. This is today's backup under `restore-backups/…` and the
  `removed` row in `local_items`; no new storage.
- Notice after a local remove: "Removed <name>. It is in the Archive." with a button to the Archive.
- Marketplace skills and plugins: removed as today; they are re-added from the Marketplace, and
  are not listed in the Archive unless the runner kept an edited copy.

## Archive

A sidebar row under Action needed, in both modes.

- Lists every locally archived tool: name, kind, when it was removed. Button **Add back**.
- **Add back** restores that one tool from its backup into every client and returns it to All tools.
  If a tool with the same name exists again, it refuses and says so.
- Teams mode adds one line at the top linking to the portal's archived skills, since those are
  re-added there (role split: the portal manages tools).
- Empty state: "Nothing has been removed from this Mac."

Runner work this needs (none exists today):

- `scenery local archive --json`: lists `removed` / `removed_skill` rows with name, kind, removal time and whether the backup still exists.
- `scenery local restore-one <id> --json`: restores a single removed row (the per-item part of what whole-Mac restore already does in `restore.rs`).

Whole-Mac "Restore original setup" keeps bringing every removed tool back, as today.

## Approaches considered

1. **Marks + Action needed + Archive (chosen).** Smallest thing to read per row; problems and
   pending work in one findable place; Remove always reversible from the app.
2. **Restyled chips (built this morning, uncommitted).** Cleaner chips, same amount of text. The
   owner judged the text itself the problem. The new chip tones stay for the details page and the
   Marketplace.
3. **A switch per row.** Rejected: most rows only go one way, and turning on sometimes has to ask.

## Left to the builder

Exact mark sizes and hues, row heights, the tooltip wording per sync reason (reuse
`TeamsStatePresenter`'s reason lines), how the details page lays out the finding and its actions,
and the JSON shape of the two new runner commands.

## Decisions on details (my calls, open to correction)

- **Free-mode severity:** as today. A critical finding is the Critical mark; any other finding is Warning.
- **Free-mode MCP servers and Claude Code's own plugins** are listed in All tools (lock mark, and no Remove, respectively) and never appear in Action needed for that alone.
- **A skill whose copies differ** stays out of All tools until a copy is chosen. Its Action needed button reads "Choose a copy", not "Add to Scenery".
- **Archive rows** are only removals whose backup still exists. A removal with no local backup (a Teams own skill with nothing unsynced, an unedited Marketplace skill) is not listed; it is re-added from the portal or the Marketplace.
- **Add back** puts the tool back as a Scenery-managed tool (free mode: managed again in every client; Teams: back at its path, where the runner picks it up). It never writes over anything: if the name or path is taken it refuses and changes nothing.
- **Removing a row turned off earlier** archives it like any other removal.

## Remove in Teams mode (owner decision, 2026-12-14)

Remove is offered on every row the person could uninstall for this device in the portal: their
own skills, catalog skills, MCP servers and plugins. It does what the portal's per-device
uninstall does: the tool leaves every AI client on this Mac, the removal is recorded so sync
does not bring it back, and the notice says "Removed <name>. You can add it again from the
Scenery portal." with the Open the portal button. Nothing is deleted from the portal.

There is no "mandatory tool" in Scenery today (no such field on any install model), so nothing
is exempt for that reason. A blocked tool has no Remove (it is already out of the clients).

What exists today (researched 2026-12-14):

- Catalog skill: `scenery skill uninstall` removes it and PATCHes the installation `deactivated`,
  but directly, with no outbox. Remove needs the outbox so it is offline-safe.
- MCP server: no runner path. The backend accepts `PATCH /api/mcp-installations/{id}` `deactivated`
  from a daemon, and the daemon already has the local teardown. Governed MCP servers are also
  hidden from the app today (`protected` in the inventory); Teams mode must list them.
- Plugin: the runner has no local installation id for a catalog plugin, and the backend's PATCH
  state route does not cascade to the plugin's child skill and MCP rows (only DELETE does). This
  needs a small backend change, version-gated, deployed to dev first.

Runner work: `scenery local remove <id>` under a full runner stops refusing non-own items and
routes each to the existing per-device uninstall for its kind (catalog skill: the
`scenery skill uninstall` path; MCP server and plugin: their per-device uninstall), offline-safe
through an outbox like own-skill removal. If no per-device uninstall exists yet for a kind, it is
added in the runner and, where the server has to record it, behind a minimum-runner-version check.

## What goes away in the app

The State column and its buttons, bulk Turn on / Turn off, the adoption report's "tools turned
off" line (it becomes "tools with findings", linking to Action needed), the dimmed name of a
turned-off tool, and the per-row "..." menu if Remove and Details are its only entries left. The
runner's `local disable|enable` commands stay; the app only calls `enable` for rows turned off earlier.

## Wording

"Add to Scenery" (was Manage). "Turn on" appears only in the details page for rows turned off
earlier. No "Enable", "Disable", "Disabled", "Manage" for these actions anywhere.
