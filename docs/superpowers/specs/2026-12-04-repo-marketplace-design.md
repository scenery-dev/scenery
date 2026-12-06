# Repo marketplace for the free Mac app: design

Date: 2026-12-04, revised 2026-12-06. Status: phase 1 approved by the user 2026-12-06; phase 2 (cross-client plugins) needs its own design.

## Intent

In the free Scenery Mac app a person adds skills and plugins by linking a
GitHub repo. Every linked repo shows up as a catalog ("Marketplace"). From it
they install whole plugins, or single skills, including a skill that lives
inside a plugin. This gives the free app a reason to be opened again after the
first scan, and it makes Scenery the place new AI tools come in through, so
they are checked and managed from the first minute.

## Goals

- Link a public GitHub repo by pasting a URL, `owner/repo`, or a
  `/plugin marketplace add …` line.
- Show what the repo offers: plugins, and skills (standalone or inside plugins).
- Install a whole plugin into Claude Code, or a single skill for every client.
- Everything is checked with the basic check before it lands.
- Works on a stock Mac: no git, no `claude` CLI, nothing but the app and its
  bundled runner.
- Whatever Scenery installs it can turn off, remove, update and restore.

## Non-goals (this version)

- Private repos and GitHub sign-in (message: "Private repos need Scenery for
  Teams").
- Hosts other than github.com.
- Background or automatic updates, search across GitHub, ratings, publishing.
- Managing MCP servers. A plugin that bundles MCP servers installs whole, and
  the detail page lists them, but Scenery does not manage them separately.

## Owner decisions (2026-12-06)

- **The user owns their security.** Scenery shows the check's results; it does
  not block. Installing an item with findings shows the findings and asks
  "Install anyway"; on yes it installs normally (turned on).
- **Plugins that bundle MCP servers install whole, with disclosure**: the MCP
  rules run on the bundled servers and the detail page lists them first.
- **Name clash:** the installed version is left alone; nothing is replaced.
- **One plugin, every client.** A plugin working across all clients is a core
  value of Scenery. Whole-plugin install must not be built as a Claude Code
  feature: it is built as a system of per-client adapters with a visible
  per-client result. That system is phase 2 and gets its own design after the
  clients' plugin formats are researched.
- **Restore original setup** returns the Mac to its pre-Scenery configuration:
  everything the marketplace installed is removed, and so is the list of
  linked repos.
- **Paid mode** does not expose the marketplace.

## Phases

- **Phase 1 (this document, approved):** link repos, catalog, install /
  update / uninstall single skills for every client, including skills inside
  plugins. Plugins are listed with what they contain; their whole-plugin
  Install is not offered yet.
- **Phase 2 (separate design):** whole-plugin install through per-client
  adapters. The Claude Code material below ("Install a plugin") is input to
  that design, not part of phase 1.

## Anti-goals

- Any network use the user did not trigger. `scenery inventory` and
  `scenery local …` stay network-free, and launching the app stays silent.
- Installing something the check never saw.
- Rewriting the user's `~/.claude/settings.json` wholesale (only byte-exact
  edits of the keys we own).
- Leaving the machine in a state "Restore original setup" cannot undo.

## Approaches considered

- **A. Scenery installs it itself (chosen by the user, 2026-12-04).** The
  runner downloads the repo, checks it, and writes the files. Whole plugins go
  into Claude Code by writing the same on-disk state Claude Code's installer
  writes (the paid runner already does this in
  `crates/scenery-daemon/src/managed_paths/plugin_marketplace.rs`). Works on a
  stock Mac; cost: Claude Code's plugin files are undocumented and may change.
- **B. Register the repo with Claude Code and let it install.** Least code, but
  needs git on the Mac, checks nothing before install, Claude Code only.
  Rejected: breaks the no-host-dependency rule.
- **C. Skills only.** Simplest and safest, but drops the commands, hooks,
  agents and MCP servers plugins carry. It is a subset of A, so A is built in
  an order that delivers C first.

## How it works

### Runner: a new `scenery market` command group

Free mode only (same presence rule as `scenery local`; under a full runner
every command returns the existing refused result). All commands take `--json`
and use the `LocalReport`-style envelope (`schema: 1`), extended with the
fields below. Network is used only by `add`, `refresh`, `update`, and
`install` of a plugin whose source is another repo.

| Command | What it does |
|---|---|
| `market add <input>` | Parse the input to `owner/repo`, pin the default branch's head commit, download and unpack the repo snapshot, build the catalog, save the source. |
| `market list` | Offline. Sources and their catalog items, each with installed state. |
| `market refresh [source]` | Re-pin and re-download; marks installed items whose content changed as `update_available`. |
| `market install <item-id>…` | Check, then install (below). |
| `market update <item-id>…` | Install the refreshed content over the installed one, keeping a backup. |
| `market uninstall <item-id>…` | Remove what `install` put there (backup kept, like `local remove`). |
| `market remove <source>` | Forget the source and its cached snapshot. Installed items stay installed. |

**Fetching.** HTTPS only, hosts allow-listed: `api.github.com` (one request to
pin the commit) and `codeload.github.com` (the tarball at that commit). No
auth. The existing `reqwest`/`tar`/`flate2` crates and a GitHub-tarball variant
of `scenery_core::safe_unpack` (strip the top folder; regular files and
directories only; no symlinks, no submodules). Caps: 50 MB download, 2000
files, 200 MB unpacked. A 404 is reported as "not found or private".

**Storage.** `~/Library/Application Support/Scenery/market/`: `sources.json`
(source id `owner/repo`, commit, fetched-at, catalog) and one unpacked snapshot
per source. Created only by `market add`.

**Catalog.** Built from the snapshot, following the backend's rules
(`plugin_import_service.py`, `repo_connect_service.py`, `import_service.py`):

- `.claude-plugin/marketplace.json` → one plugin item per entry. A string
  `source` is a folder in this repo. An object source pointing at a GitHub repo
  (`url`, `git-subdir`, with a `sha`) is listed and fetched at install time. A
  `command` source or a non-GitHub URL is listed as "not supported".
- A root `.claude-plugin/plugin.json` with no marketplace file → the repo is
  one plugin.
- Every folder holding a `SKILL.md` → a skill item. A skill inside a plugin is
  listed under that plugin and is installable alone.
- Each item: id (`market:<owner>/<repo>:plugin:<name>` or
  `market:<owner>/<repo>:skill:<path>`), kind, name, description, what a plugin
  contains (counts of commands, agents, skills, hooks, MCP servers), the basic
  check result with findings and remediation, content hash, and
  `installed` / `update_available` / `supported`.

**Install a skill.** Same layout as a managed skill: the real copy at
`~/.agents/skills/<name>`, links for Claude Code (and Antigravity when its
folder exists), recorded as managed with its source and commit. If a skill of
that name already exists, nothing is changed and the result says so.

**Install a plugin (Claude Code only).** Generalise the paid writer to a
marketplace name per source, `scn-<owner>-<repo>`, registered as a `directory`
source so Claude Code never tries to fetch it with git: the marketplace folder
and its `marketplace.json`, the cache copy, `known_marketplaces.json`,
`installed_plugins.json`, and `extraKnownMarketplaces` + `enabledPlugins` in
`settings.json`. The paid writer hard-codes the marketplace name `scenery` and
re-serialises `settings.json`; both change here: the name becomes a parameter,
and `settings.json` gets byte-exact edits only. Free mode's editor today only
flips an existing `enabledPlugins` value, so inserting a new `enabledPlugins`
key and an `extraKnownMarketplaces.<name>` entry byte-exactly is new work.
Edits run under the existing lock and are refused when the file is a symlink. If Claude Code
already has the same plugin from the same repo under its own marketplace name,
the item shows "Installed by Claude Code" and Scenery does not install a
second copy.

**Check.** `basic_check::check_tree` runs on the snapshot when the catalog is
built, and again on the staged content at install. `market install` refuses an
item with findings unless `--accept-findings` is passed (the app passes it
after the user confirms "Install anyway"); the acceptance is recorded with the
content hash so the app's adoption pipeline does not turn the item off on the
next Refresh.

**Records.** Market installs are recorded in the free-mode item table with
their own origin (`local_market`) plus source and commit, and restore-journal
entries carry that origin, so the paid paths and a full runner's `uninstall`
skip them the same way they skip `local_managed` rows. `local remove` on a
market-installed plugin performs the uninstall (other plugins stay
`unsupported`).

**Restore original setup** uninstalls everything `market` installed and
removes the `market/` folder, following the existing restore rules for content
Scenery added. `inventory` reports market-installed plugins and skills like any
others, with a `source` field naming the repo and commit.

### App

- The sidebar gets a second group, **Marketplace**, under the installed
  categories: one entry per linked repo, plus "Add repository…".
- **Add repository** sheet: one text field, a line saying only public GitHub
  repos work in the free version, and progress while it downloads.
- **Catalog table** (same table style): Name with kind label, description,
  and a state button: Install · Installed · Update · Not supported. The warning
  icon marks items that fail the check. Multi-select with a bulk Install.
- **Catalog detail page** (same page style, toolbar Back): description, repo
  and commit, what a plugin contains, its skills (each installable alone),
  findings with how to fix, and where it will be installed ("Claude Code" for
  plugins; "every client" for skills).
- Repo entry has Refresh and Remove; nothing refreshes by itself.
- Installed items appear in the existing installed table like any other tool.
  For market-installed plugins, "Remove" is offered (it is an uninstall).
- With a full runner (paid mode) the Marketplace group is hidden; the portal
  catalog is the paid path.
- The adoption pipeline is unchanged; market-installed skills are managed from
  birth, so it has nothing to do for them.

## Build order

Phase 1 is steps 2, 3, 5 (skills only) and 6. Steps 1 and 4 belong to phase 2.

1. **Proof first:** confirm, with the real Claude Code on the dev Mac pointed
   at a throwaway `HOME` (the writer resolves `~/.claude` from the home
   folder), that a plugin written by
   the generalised writer under a `directory` marketplace is listed and loads.
   If it does not, stop and bring the finding back before building plugins.
2. Runner: fetch, snapshot, catalog, `add` / `list` / `refresh` / `remove`.
3. Runner: skill install / uninstall / update (this is option C, usable alone).
4. Runner: plugin install / uninstall / update, restore, inventory `source`.
5. App: sidebar group, add sheet, catalog table and detail page.
6. VM test on the stock Mac with two real public repos (one marketplace repo,
   one plain skills repo).

## Left to the builder

- A skill name that already exists is refused with a clear message; no rename
  or replace in this version.
- Object sources with a `sha` stay pinned to it; `refresh` re-pins only the
  linked repo's own head.
- A skill installed alone and the plugin containing it are separate items and
  update separately.
- `update_available` is only known after a refresh; the copy says so.
- The contract test pins the file shapes written, against the Claude Code
  version used in the proof step (recorded in the test).

- Module layout in the runner, and exact JSON field names beyond those above.
- How the pinned commit is read if the API call is rate-limited (fall back or
  clear error).
- Snapshot folder naming and clean-up of old snapshots.
- Exact copy for messages, within the app's existing tone.

## Risks

- **Undocumented Claude Code format.** Mitigated by step 1, by a contract test
  over the files written, and by keeping skills-only usable if plugins break.
- **Claude Code running during install** may rewrite the same JSON files. Use
  the existing lock and byte-exact edits; re-read after write and report a
  mismatch.
- **Pattern rules are a basic check**, not a guarantee; the app's wording must
  not promise safety.
- **GitHub's unauthenticated limit** (60 API requests an hour) is enough for
  one request per add/refresh; the error must say when it is hit.
