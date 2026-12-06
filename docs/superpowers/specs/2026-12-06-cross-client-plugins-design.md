# One plugin, every client: design (marketplace phase 2)

Date: 2026-12-06. Status: approved by the user 2026-12-06. Builds on
`2026-12-04-repo-marketplace-design.md` (phase 1: linked repos, catalog, single
skills).

## Intent

A core value of Scenery is that one plugin works in every AI client on the
Mac. From the Marketplace a person installs a whole plugin once; Scenery makes
each part of it work in every client it can, and says plainly, per client,
what works and what does not. Scenery is the one place to turn the plugin on,
off, update or remove it.

## Goals

- "Install" on a plugin installs it for every supported client present on the
  Mac, in one action.
- Before installing, the app shows one line per client with exactly what that
  client will get and what it will not. Nothing is dropped silently.
- Turn off / on, update, uninstall and Restore original setup work for the
  whole plugin across all clients.
- Stock Mac only: no git, no client CLIs. Files are written, nothing is run.
- The check runs on the whole plugin first; findings are shown and never
  block (the user owns their security).

## Non-goals (this version)

- LSP servers (no client but Claude Code has them; Claude Code gets them
  through its native install).
- Translating hooks between different hook systems.
- Whole plugins for Antigravity, VS Code, Windsurf and pi: they get the
  plugin's skills only, and the per-client line says so.
- Per-client choice at install time (install is for all clients; a later
  version may let the user untick clients).
- Paid mode: the Marketplace stays hidden there.

## Anti-goals

- Writing a client's undocumented plugin registry without a proof test.
- Rewriting a user's config file wholesale. Config edits touch only keys
  Scenery adds, are byte-exact where an editor for that format exists, and are
  recorded so they can be reversed exactly.
- Leaving a client broken (unparseable config) after a failed install: each
  client's install is all-or-nothing and independent of the others.
- Overwriting anything the user already has (a command, subagent, MCP server
  or skill of the same name is left alone and reported).

## Approaches considered

- **A. Native install in every client.** Looks like a plugin inside each
  client, but only Claude Code is proven to accept a plugin placed by writing
  files; Codex, Cursor and Gemini are undocumented for that.
- **B. Parts only.** Ignore plugin systems; put each part where the client
  documents it. Uniform and documented, but nothing appears as a plugin and
  command names lose their plugin prefix.
- **C. Hybrid (chosen by the user, 2026-12-06).** Native where proven, parts
  elsewhere. A client moves from parts to native when a proof test passes.

## How it works

### The adapter model (runner)

A plugin is first read into a neutral description: its skills, commands,
subagents, hooks, MCP servers, and which client manifests the repo ships
(`.claude-plugin`, `.codex-plugin`, `.cursor-plugin`, `gemini-extension.json`,
…). Each client has an adapter that answers two questions:

1. **Plan:** for this plugin on this Mac, what will you install, how, and what
   will you skip and why? (Pure; no writes. This is what the app shows before
   install and what the tests pin.)
2. **Apply / remove:** carry out that plan, recording every file created and
   every config edit so it can be undone exactly.

A client is "present" when its config folder exists. Absent clients are
skipped and listed as "not installed on this Mac"; if the client appears
later, Refresh offers to finish the install for it.

Each part is delivered per client as **native**, **translated**, or
**skipped**:

| Part | Claude Code | Codex | Cursor | Gemini CLI |
|---|---|---|---|---|
| Whole plugin | native plugin install | parts | parts | parts |
| Skills | in the plugin | shared skills folder | shared skills folder | shared skills folder |
| Commands | in the plugin | translated to skills | `~/.cursor/commands` | translated to TOML in `~/.gemini/commands` |
| Subagents | in the plugin | translated to `~/.codex/agents/*.toml` | `~/.cursor/agents` | translated to `~/.gemini/agents/*.md` |
| MCP servers | in the plugin | `config.toml` `[mcp_servers.*]` | `~/.cursor/mcp.json` | `~/.gemini/settings.json` `mcpServers` |
| Hooks | in the plugin | only if the hooks run unchanged (same format) | only if the repo ships a Cursor hook file | only if the repo ships a Gemini hook file; else skipped |

- **Claude Code, native:** the paid runner's file-writing installer
  (`plugin_marketplace.rs`), changed in two ways the phase 1 document already
  names: the hard-coded marketplace name `scenery` becomes a parameter
  (`scn-<owner>-<repo>`, `directory` source), and `settings.json` is no longer
  re-serialised: a byte-exact insert of the `enabledPlugins` key and the
  `extraKnownMarketplaces` entry is new work (today's editor only flips an
  existing value).
- **Parts:** the plugin's files are kept once in a Scenery-owned folder
  (`~/Library/Application Support/Scenery/market/plugins/<plugin-id>/`, a stable
  path with no commit in it, so paths written into client configs survive an
  update).
  Parts that are plain files (skills, commands, subagents) are written into
  the client's documented user folder; parts that are config (MCP servers,
  hooks) are added to the client's config file under names prefixed with the
  plugin name. Any `${CLAUDE_PLUGIN_ROOT}` in a part is rewritten to the
  Scenery-owned folder's absolute path.
- **Skills** from a plugin go to the shared skills folder `~/.agents/skills`
  once, as a phase 1 skill install but tied to the plugin (removed with it)
  and with NO link into `~/.claude/skills`: Claude Code already gets them
  inside its native plugin, and a second copy would show each skill twice.
  Each client's proof must confirm it reads `~/.agents/skills`; where it does
  not (Cursor is unconfirmed), the adapter links the skill into that client's
  own skills folder instead. A skill the user already installed alone (same
  name) is left as it is and the plugin's copy is not added to the shared
  folder; the plan reports it.
- **Translations and what they lose** are fixed in code and shown in the plan:
  a Claude command as a Codex skill loses its `/name` and tool limits; a
  Claude subagent as a Codex agent loses its tool list; Gemini subagents get
  tool names mapped (Read → read_file, Bash → run_shell_command, …) and
  unmapped tools are dropped with a note.
- **Hooks rule (owner default):** installed only where the client runs
  Claude-format hooks as they are (Claude Code; Codex if its proof passes) or
  the repo ships that client's own hook file. Skipped and reported elsewhere.
- **MCP servers** bundled in a plugin are installed with disclosure (owner
  decision): listed before install with their commands; the MCP rules of the
  check run on them. The entries Scenery writes belong to the plugin: they are
  turned off, updated and removed with it and never individually. Free mode's
  rule that `mcp:` ids are `paid_only` is unchanged. `inventory` marks these
  entries as part of the plugin, and the app lists them on the plugin's page,
  not as separate MCP rows.
- **Disclosure, not extra consent.** Hooks and MCP servers are code the
  clients will run. The install card names them per client ("runs 2 hooks",
  "starts 1 MCP server: <command>") above the single Install button. There is
  no separate tick per client in this version (the user owns their security;
  Scenery shows what will happen).
- **Other clients** (Antigravity, VS Code, Windsurf, pi): skills only, through
  the shared skills folder where they read it; reported as "skills only".

### Proof tests gate each adapter

Nothing ships for a client until a proof test on a real install of that client
shows the written files are picked up: the plugin's skill is listed, a command
runs, a subagent is listed, an MCP server starts, a hook fires. The proof for
each client is the first task of that client's work, run on a machine that has
the client (the dev Mac with a throwaway `HOME`, or the Linux test box), never
with the user's real config. A part whose proof fails is shipped as "skipped,
not supported yet" rather than guessed. A native install for Codex, Cursor or
Gemini is only attempted after the parts adapter for it is shipped.

### Commands and results (runner)

`scenery market plan <plugin-id> --json` returns the per-client plan.
`market install <plugin-id>` applies it for every present client and returns
one result per client (`installed`, `partial` with the skipped parts,
`skipped` with the reason, `failed` with nothing left behind for that
client). `market uninstall` / `update` / `local disable` / `local enable` act
on the whole plugin: every client's parts together. Records carry origin
`local_market`, the repo, commit, content hash, and per client the list of
files written and config edits made. Restore original setup removes all of it
and reverses every config edit.

`inventory` shows a market-installed plugin as one item with the clients it is
installed in, so the app's table shows one row for it. Parts installs are not
visible to today's per-client plugin scanners, so this item comes from the
market records, not from scanning the clients' plugin folders.

### App

- The catalog's plugin detail page gains an **Install for every client** card:
  one line per client (icon, client name, "Everything" / the parts it gets /
  "Skills only" / "Not on this Mac"), the skipped parts in muted text with the
  reason, the bundled MCP servers, then Install. Findings show above it with
  "Install anyway".
- After install, the installed table shows the plugin as one row; its detail
  page shows the same per-client lines as results, and Disable / Enable /
  Remove / Update act everywhere.
- Plugin rows in the catalog table show Install (phase 1 showed none).

## Build order

1. Neutral plugin description + the `plan` command for all four clients (pure
   code, fully testable without any client).
2. Claude Code native adapter: proof, then install / uninstall / update /
   disable / restore.
3. Parts adapters, one client at a time, each starting with its proof: Codex,
   then Cursor, then Gemini CLI. Skills and commands first, then subagents,
   then MCP servers, then hooks where the rule allows.
4. App: the per-client card, results, one-row plugin, actions.
5. VM and test-box runs with two real multi-client plugins (for example
   `superpowers` and `hyperframes`).

Each numbered step ends in something usable: after step 2 plugins install for
Claude Code with every other client honestly listed as "skills only for now".

## Left to the builder

- What the single row's Disable / Update do when only some clients succeeded
  (suggested: act on the clients that have it; offer "Finish install" for the
  rest).
- Whether "present" also checks for the client's app or binary, not only its
  config folder.
- Update when the user edited an installed part: keep the edited copy as a
  backup, as free mode does elsewhere.

- Module layout, exact JSON field names for plans and results, file naming of
  translated parts, the prefix used for config keys.
- The tool-name maps for subagent translation.
- How config formats without a byte-exact editor (TOML) are edited safely:
  append-only blocks with begin/end markers are acceptable if the client
  tolerates them (covered by the proof).

## Risks

- **Undocumented or moving client formats.** Mitigated by proofs, by keeping
  each client independent, and by reporting rather than guessing.
- **Clients running during install** may rewrite the same config. Lock where
  the client honours one, re-read after writing, report a mismatch.
- **A translated part behaves differently** from the original. The plan names
  every loss; the detail page keeps showing it after install.
- **Size of the work.** Four adapters is several weeks of agent work; the
  build order front-loads Claude Code and makes each later client optional.
