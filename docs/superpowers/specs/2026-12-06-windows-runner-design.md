# Windows runner: design

Date: 2026-12-06
Status: approved 2026-12-06

## Intent

The Barbarian pilot will run with a few teams, and most of their developers are on Windows. The handoff from 2026-11-07 put Windows after the pilot; this moves it onto the pilot's critical path. The runner must govern a Windows endpoint as completely as it governs a Mac: see every local tool, wire every supported client, deliver and revoke skills, and act on kill switches.

Only the enterprise runner matters here: the paired, IT-governed daemon. The free local mode is out.

## Goals

- `scenery` daemon, shim (`mcp serve`), CLI and MCP server run natively on Windows 10 22H2 and Windows 11, x64.
- Feature parity with macOS for the paired runner: pairing, sync, skill delivery and revocation, client wiring (stdio for all clients, HTTP + OAuth for Claude Code), discovery and inventory upload, audit, crash reporting, uninstall that restores client configs.
- One signed MSI is the only Windows installer. A developer can double-click it with no admin rights; IT can push the same file through Intune.
- A standard (non-admin) user with no Developer Mode gets the full product.
- Nothing changes for macOS and Linux users except where an owner decision or ruling below applies on every platform (for example link backups pruned to the three newest, and the capitals rule). Skill tree hashes computed on Unix stay byte-identical to today's.
- Windows is built and tested in CI on every push, and has an E2E box that runs against dev.

## Non-goals

- Free local mode on Windows, and a full Windows app. A tray icon is in scope: see the tray icon design (`2026-12-21-windows-tray-icon-design.md`). On Windows `scenery local`, `scenery market`, `scenery sync choose`, `scenery sync compare`, `scenery sync attention` and the runnerless `scenery scan` answer "not offered on Windows" for good; the tray icon and the portal are the Windows surfaces. (owner, 2026-12-26)
- The runnerless scan (`scan.sh`, `scan-mdm.sh`) on Windows.
- Windows on ARM. x64 only.
- Clients running inside WSL. The Windows runner governs native Windows clients. A developer who runs Claude Code inside WSL is not covered by it (they could install the Linux runner inside WSL, untested).
- Fleet pairing with one code. Same as the macOS pkg: the MSI does no pairing. That stays its own card.
- A PowerShell install script, winget, Chocolatey or Scoop.
- Runner self-update. Upgrades are a new MSI, by hand or by Intune.
- A per-machine (all users) install. The MSI is per-user for the pilot. Nothing in this design should block adding `ALLUSERS=1` later, but MSI cannot upgrade across the two kinds, so that later work includes a step that removes the per-user install.

## Anti-goals

These would make the port a failure even if it runs:

- A Windows path that silently weakens a protection the Unix build enforces (owner-only secrets, hidden token entry, masked usernames in uploads).
- Skills that look drifted, or fail to sync, because Windows hashes them differently.
- A username reaching the backend in an unmasked path.
- A console window flashing at logon, or a daemon that reports a crash at every logoff.
- An upgrade that leaves the old daemon running or the install half-replaced.
- Unbounded disk growth from backups.
- Any dependency on something stock Windows does not ship (no VC++ redistributable, no PowerShell modules, no .NET install, no Developer Mode).

## Constraints

- Runner and backend stay version-gated, not lockstep. Windows support ships in an ordinary runner release (expected 2.9.0). The backend already accepts `platform = "windows"` everywhere, so no gate change is needed.
- Resource budgets are a release gate on Windows too: daemon idle under 50 MB and under 0.1% CPU, under 100 MB under load. Measure on a Defender-enabled machine.
- Deploy order stays dev, prod, demo. The demo sandbox is Linux and is not affected.
- Releases stay minisign-signed over `SHA256SUMS`. Authenticode is added for Windows trust, not as a replacement.
- No backwards-compatibility shims. Breaking internal refactors are fine.

## Approaches

Three ways to get the runner onto Windows were considered.

1. **Native port, one signed per-user MSI (chosen).** One installer serves both the hand install and Intune. Costs: a code-signing certificate with lead time, and WiX packaging up front.
2. **Native port, PowerShell script first, MSI later.** Faster to a first install and mirrors `install.sh`, but enterprise machines often block unsigned scripts, and it means building and testing two installers.
3. **Linux runner inside WSL.** Almost no porting, but it cannot see native Windows clients (Cursor, Claude Desktop, Codex), so it breaks the full-coverage promise.

Adam picked option 1 on 2026-12-06. The reason: enterprise-only means the installer IT will deploy is the one worth building.

## Where the code stands

The workspace has never been compiled for Windows. Three surveys on 2026-12-06 found:

- **No transport abstraction.** `UnixStream` and `UnixListener` are used directly at about 25 non-test sites in 11 files. The socket path is derived in four places.
- **About a dozen files will not compile**: daemon `lib.rs`, `socket_dispatch.rs`, `peer_handshake.rs`, `process_probe.rs`, `binary_watch.rs`, `socket_watch.rs`, `idle_cost_bench.rs`, several sites in `scenery-cli/src/main.rs`, and 11 test files with ungated Unix imports.
- **Many `cfg(not(unix))` fallbacks compile and silently do less**: no owner-only modes on secrets and state, token echoed while typed, root check skipped, symlink restore skipped, service install bails.
- **Already portable**: `fs2` locks, crash run-marker, the OAuth and MCP HTTP listeners (loopback TCP), bundled SQLite, the keyring with `windows-native`, the `ProcessInspector` and `ProcessKiller` traits.
- **Backend**: accepts Windows already. One masking function and the portal install text need changes.

## Design

Each section says what is decided. Items marked **(builder)** are left to the implementer within the stated constraint. Items marked **(verify)** rest on an assumption the first phase must test before later work depends on it.

### 1. Local transport

Add a small crate, `scenery-ipc`, that the daemon, shim, MCP crate and CLI all use. It owns:

- `IpcListener` and `IpcStream` (async read and write), backed by a Unix socket on Unix and a named pipe on Windows.
- One function that returns the endpoint for the current user. The four existing copies of the socket path are deleted.
- `peer_pid()` for the takeover probe (`SO_PEERCRED` and friends on Unix). On Windows the probe is a client asking who the server is, so it uses `GetNamedPipeServerProcessId`.
- A blocking connect-and-probe for the CLI and installer.

It is a separate crate because the shim deliberately does not depend on `scenery-core`.

On Windows:

- The pipe name includes the user's SID, so two users on one machine never collide: `\\.\pipe\scenery-agent-<SID>`.
- The pipe is created with a DACL that grants access only to that user's SID. This replaces the `0600` socket mode.
- Remote clients are rejected. The daemon creates the pipe with the first-instance flag, so it fails loudly if the name already exists.
- That flag does not stop another local process from creating the name first. So every client (shim, CLI, installer) checks that the pipe's owner is the current user's SID before sending anything, and connects at identification level so the server cannot impersonate it. Without these two checks the pipe would be weaker than a socket in a `0700` folder.
- `socket_watch` (which detects an unlinked socket file) has no meaning for a pipe and is Unix-only.

### 2. Daemon lifecycle and supervision

Windows has no launchd. A new small binary, `scenery-agent.exe`, built with the Windows GUI subsystem, is the supervisor:

- It is started at logon from the user's `Run` registry key, written by the MSI.
- It starts `scenery.exe daemon run --foreground` with no console window, inside a job object so the daemon dies if the supervisor dies.
- It restarts the daemon when it exits, with backoff. This replaces `KeepAlive`.
- It holds a hidden top-level window (not message-only) to receive the logoff and shutdown messages. In that handler it asks the daemon to stop and blocks until the daemon has exited, within the few seconds Windows allows. The shutdown order is set so the supervisor is asked before the daemon is killed. Without this, every logoff would be recorded as an unclean shutdown.
- It also owns the tray icon (tray icon design, 2026-12-21). The icon is added to the same hidden window, and the supervisor's message loop also waits on the per-user change event `Local\scenery-agent-changed-<SID>` that the daemon sets when what the tray shows may have changed (`MsgWaitForMultipleObjects`, no timer). The tray was built first, with a stand-in that restarts the daemon through `scenery daemon restart --json`; the supervisor takes it over through the `DaemonControl` trait (`seen`, `restart`, `set_waker`) in `crates/scenery-agent/src/win/mod.rs`; the supervisor calls the tray's waker every time the daemon starts or exits.

The daemon itself stays one code path. It needs:

- A graceful-stop request over the local transport, used by the supervisor, by `daemon restart`, and by the MSI before it replaces files. This stands in for SIGTERM. Ctrl+C still works for a foreground run in a terminal.
- A Windows implementation of the process traits: liveness, image path, terminate. The rule carries over unchanged: never terminate a process that has not been verified as this user's Scenery daemon. **(builder)**: how to verify (image path plus pipe peer pid is enough; reading another process's command line is optional).
- `binary_watch` is Unix-only. A running `.exe` cannot be replaced on Windows, so the MSI stops the daemon before upgrading instead.
- Refuse to run as SYSTEM or in session 0. The Unix root refusal has no direct equivalent; running elevated as the same user is allowed. **(builder)**

The shim keeps its current behavior: it does not start the daemon. Its "daemon required" message gets Windows wording.

**(verify)** `daemon.lock` is held with a mandatory lock on Windows. Check that nothing reads the lock file's contents while another process holds it.

### 3. Install layout and managed mode

| Thing | Location |
|---|---|
| Binaries (`scenery.exe`, `scenery-agent.exe`, `scn.cmd`) | `%LOCALAPPDATA%\Programs\Scenery\` |
| State (`state.db`, locks, logs, secrets, skills cache) | `%LOCALAPPDATA%\Scenery\` |
| Autostart | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` |
| Registry URL from IT policy | `HKLM\Software\Policies\Scenery`, value `RegistryURL` |
| Registry URL from install | `HKCU\Software\Scenery`, value `RegistryURL` |

- State goes under Local, not Roaming, so `state.db` never syncs with a roaming profile. Today's code would pick Roaming.
- `scn` is a one-line `.cmd` that calls `scenery.exe`. MSI cannot create symlinks and a second copy of the binary doubles the install.
- The install folder is added to the user's `PATH`.
- Registry URL precedence: `SCENERY_REGISTRY_URL` env, then the HKLM policy value, then the HKCU value, then prod. The HKCU value is set by `msiexec /i ... REGISTRYURL=https://dev.scenery.dev`, which replaces the macOS "dev flavor" package.

`pkg_mode` becomes a general "managed install" check. On Windows it is true when the running binary is under the MSI install folder. Managed mode behaves as it does on macOS: `daemon install` and `scenery uninstall` are refused (removal goes through Windows "Installed apps"), client wiring is enforced on every start, and client entries that point at another binary are rewritten.

Accepted tradeoff: a per-user install means the binary is user-writable. The macOS pkg spec lists that as an anti-goal and solves it with a root-owned system install. On Windows that is the deferred per-machine mode.

### 4. Protecting files without Unix modes

One helper in `scenery-core` sets an explicit, non-inherited access list: the current user, SYSTEM and Administrators, nothing else. It is the Windows meaning of "owner-only" and is applied wherever the Unix build sets `0700` or `0600`:

- the state folder and `state.db`
- `secrets/` and every secret file
- the restore journal
- new client config files Scenery creates

It does not rely on the profile folder's defaults, because profile folders can be redirected.

Other required fixes in this group:

- Token entry hides typing (console mode instead of termios).
- `scenery uninstall` removes Scenery's entries from Windows Credential Manager.
- The doctor check for a group- or world-readable `~/.claude.json` gets a Windows meaning (access granted beyond user, SYSTEM, Administrators) or is reported as not applicable. **(builder)**

### 5. Writing other programs' files

Client configs such as `%USERPROFILE%\.claude.json` belong to other programs, which may have them open.

- On Windows, `write_atomic` replaces an existing file with the API that keeps the original file's access list and attributes, instead of a plain rename.
- A sharing violation is retried with a short bounded backoff, then returned as an error that names the file. It is never a silent skip and never a partial write.
- Folder removals (`remove_dir_all` on skill folders, backups, takeover sources) get the same bounded retry, and clear read-only attributes first.

### 6. Skill links

Today the canonical skill lives in `~/.agents/skills/<slug>` and Claude Code gets a symlink at `~/.claude/skills/<slug>`. Symlinks on Windows need Developer Mode or admin rights. Directory junctions need neither: a standard user with Developer Mode off created one from a non-elevated Command Prompt (finding 2).

- All link operations move behind one module in `scenery-core`: create, remove, read target, "is this a link", and "do these two paths refer to the same place". No call site uses `std::os::unix::fs::symlink`, `remove_file` on a link, or a raw `canonicalize` comparison directly.
- On Windows the module creates a junction. It removes links with the directory-removal call, which is what Windows requires. Path comparison strips the `\\?\` prefix and ignores case.
- `LinkMode` becomes `Link` or `Copy`. `Link` covers Unix symlinks and Windows junctions. `Copy` remains the fallback when creating the junction fails (for example the target is on a network share). The attempt is the test; there is no up-front volume check.
- The same module provides the `active` version link used by the installer and reconciler.
- Copy mode is fixed so it can ship: backups are kept to the newest three per skill and older ones are pruned, and Copy-mode drift compares the whole tree, not only `SKILL.md`. This closes the "prune link_dir/unlink_dir backups" card.
- The newest-three pruning applies on macOS and Linux too: it is the one intended Unix change of the Windows work besides the case rule below. (owner, 2026-12-26)
- Folders above the skills roots (the profile, `.claude`, `.agents`) may be junctions, symlinks or redirected folders; Scenery works through them as macOS works through a linked `~/.claude`. The no-follow rule applies inside skill trees and to the link at `~/.claude/skills/<slug>` itself. (owner, 2026-12-26)
- A removal that meets a non-link reparse point (an online-only OneDrive file, a deduplicated file) moves the whole tool folder into Scenery's backups instead of deleting anything. (owner, 2026-12-26)
- What counts as an online-only file is decided by attributes every process sees, because Windows may hide a cloud placeholder's reparse point from programs other than the sync engine: an entry with `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`, `FILE_ATTRIBUTE_RECALL_ON_OPEN` or `FILE_ATTRIBUTE_OFFLINE` is an online-only file or folder (a non-link reparse point, whether or not a reparse point is visible on it). An entry with a cloud-files tag (`IO_REPARSE_TAG_CLOUD` and `_1` to `_F`) and none of those attributes is hydrated and is treated as a plain file or folder. Every other non-link tag (dedup, app execution alias, a volume mount point) stays a non-link reparse point. Verified against real OneDrive only in the owner's VM check. (Plan 3 ruling, 2026-12-27)
- A symlink found inside a skill tree during copy or backup must not hard-fail the operation for lack of privilege. **(builder)**: copy the target's content when it is inside the tree, otherwise skip and record it.

Confirmed: Rust's `is_symlink` and `read_link` treat a junction as a link (finding 1). Claude Code on Windows lists and uses a skill reached only through a junction in `~/.claude/skills` (finding 2).

**(verify)** Antigravity loads a skill through a junction at `~/.gemini/config/skills`. `~/.gemini/config` is the Antigravity CLI's data folder; the IDE and the Antigravity 2.0 app are not checked (finding 3). Decided: the pilot means the Antigravity CLI (`agy`), so the check is the CLI's; the IDE and the 2.0 app are not required (owner, 2026-12-31).

### 7. Hashes and paths that cross platforms

**Tree hash.** The skill tree hash includes each file's relative path and its executable bit. On Windows the path would contain backslashes and the bit would always be 0, so the same skill would hash differently than on Unix or the backend.

- Relative paths are always hashed with `/`. Unix output is unchanged.
- The executable bit on Windows comes from a record, not the filesystem. When a skill is unpacked from the registry, the bit from the pack manifest is stored per file and used when hashing and when re-packing. A file with no record (authored on Windows) is treated as executable if it starts with `#!`.
- A shared set of golden vectors (tree in, hash out) is checked on Linux, macOS and Windows CI, and against the backend's own hashing. **(verify)** where the backend computes or compares this hash.

**Path masking.** Uploaded paths have the home folder replaced with `~`.

- `mcp_args::mask_path` only handles paths that start with `/`, so `C:\Users\alice\...` would upload unmasked. It, the backend's matching `_mask_home`, and their shared golden file are extended to Windows paths together.
- Matching the home folder is case-insensitive on Windows and handles the `\\?\` prefix.
- A masked path is uploaded with forward slashes (`~/.claude/skills/x`), so the portal shows one form for every platform.
- The backend's own safety-net masking becomes case-insensitive for `\Users\`.
- The Windows account name and profile folder name are replaced only inside file paths and free-text error fields (error messages, crash text), never inside tool names, slugs or keys. (owner, 2026-12-26)
- The computer name is the device label in the portal, sent at registration as on macOS. Elsewhere it is masked as `<host>` where it stands as a URL or UNC host and as a word in free text, and kept inside tool names, slugs, keys and paths (next item). (owner, 2026-12-26; scope per the Plan 3 ruling below)
- The runner masks each of the computer's names (NetBIOS and DNS, 3 or more characters, whole label, any case, also in its punycode form) as `<host>` outside free-text fields only where it stands as a host: the server of a UNC path (`\\HOST\...`, `//HOST/...`, `\\?\UNC\HOST\...`) or the host of a URL (`scheme://[userinfo@]HOST[:port][/...]`), and only when the WHOLE host is the name, or the name followed by exactly one of `.local`, `.lan`, `.home` or `.internal` (`http://PC-ALICE:3000`, `http://pc-alice.local/x` and `\\PC-ALICE\c$` are masked; a multi-label DNS name such as `http://pc-alice.corp.example.com/x` or `https://acme.com/mcp` on PC `ACME` goes up as written). In free-text fields it is masked as a whole word anywhere. Nowhere else: not in a path component, not in a URL's path or query, not in a bare value such as a slug, id, catalog name or what the user typed (`https://github.com/acme/tools` on PC `ACME` goes up as written). The computer name is the device label IT already sees, so the rule fails toward keeping identity and user input intact. Masking, the upload guard and its leak check all use this one rule (`path_mask::host_spans`). An MCP server's name, its key and the key end of its source path are its identity and are sent as the user wrote them, the computer name included, even when one of them is a URL to this computer. (Plan 3 ruling, 2026-12-26)
- A SID is masked as `<sid>` in every uploaded string, the pipe name `\\.\pipe\scenery-agent-<SID>` included: `S-1-5-21-<n>-<n>-<n>[-<n>]` (local and domain accounts) and `S-1-12-1-<n>-<n>-<n>-<n>` (Entra ID accounts), the `S` in either case. (Plan 3 ruling, 2026-12-26)
- Last step before an upload leaves a Windows machine, any string that still names the home, the account, a SID or the computer name is replaced by a fixed text and the rest is sent; the device logs the field, never the value. (owner, 2026-12-26)
- Object keys of an upload are guarded like values: path-masked, and a key that still leaks becomes `[removed]` (`[removed 2]`, ... within one object), reported and logged by the pointer of the object that holds it; two keys that mask to the same text are both kept, the later one numbered. (Plan 3 ruling, 2026-12-26)

**Stored paths.** Paths used as keys in `state.db` go through one normalizing function (no `\\?\` prefix, consistent separators and drive-letter case) before they are stored or compared.

**Names.** A skill file whose name is not valid on Windows (reserved names, `:`, trailing dot or space) fails that skill's install cleanly, with an error reported to the portal. It never leaves a partial install.

A catalog skill whose folder name matches a folder of the user's own except for capital letters is not installed, on every platform: the user's folder wins, nothing is written, and the install is reported failed with a message naming the folder. (owner, 2026-12-26)

**Long paths.** The machine-wide long-path setting is off by default and needs admin, so the runner cannot rely on it. Rust's standard library already handles long absolute paths. Every direct Windows API call the runner makes itself (file replace, junction create, access lists) passes `\\?\`-prefixed paths.

**SQLite.** The read-only `file:` URI helper is fixed for drive-letter paths.

### 8. Client adapters

Clients in scope are the pilot list: Claude Code, Claude Desktop (Cowork), Codex, Cursor, Gemini CLI and Antigravity. Windsurf and VS Code get Windows paths too, since the code already supports them. The Cursor and Antigravity adapters are not settled until the deferred on-screen checks in finding 3 are done. For Antigravity the product is decided: the Antigravity CLI (`agy`) only (owner, 2026-12-31).

- Home folder resolution uses `dirs` everywhere. `setup.rs` and `uninstall.rs` read only `HOME` today, which is unset on Windows, so no client would be detected.
- Confirmed home-relative paths (finding 3): Claude Code `~/.claude.json` (`mcpServers`), Codex `~/.codex/config.toml` (`[mcp_servers.<name>]`), Gemini CLI `~/.gemini/settings.json` (`mcpServers`). They need no path change. Windsurf is home-relative too, not tested.
- Claude Desktop: `%APPDATA%\Claude\claude_desktop_config.json`, confirmed for the website build, a per-user Squirrel install under `%LOCALAPPDATA%\AnthropicClaude` (finding 3). That build has no Settings > Developer / "Edit Config", so writing the file is the only way in. The app notices the change without a restart, keeps the entry when it rewrites the file, and starts the server after a full quit and reopen; it then offers the server to Cowork and Code sessions too. The Microsoft Store (MSIX) build is not tested (finding 3).
- VS Code: `%APPDATA%\Code\User\mcp.json`, not tested.
- Cursor, not settled: Cursor's own CLI (`cursor --add-mcp`) writes `%APPDATA%\Cursor\User\settings.json` under `mcp.servers` (VS Code layout) and does not write `~/.cursor/mcp.json` (finding 3). **(verify)** which file Cursor's Settings > MCP page writes and which file its agent reads. The adapter targets that file.
- Antigravity, not settled: it is three products with three config files (finding 3). The Antigravity CLI (`agy`) writes `~/.gemini/config/mcp_config.json` (`mcpServers`); the Antigravity IDE writes `%APPDATA%\Antigravity IDE\User\mcp.json` (`servers`, VS Code layout); the Antigravity 2.0 desktop app has no CLI and wrote nothing before launch. **(verify)** which file the IDE's agent and the 2.0 app read and what their UIs write. Decided: the pilot means the Antigravity CLI; the adapter covers the CLI (MCP entries in `~/.gemini/config/mcp_config.json` under `mcpServers`, skills through a junction at `~/.gemini/config/skills`), and the IDE and the 2.0 app are supported only where that costs nearly nothing and can be checked (owner, 2026-12-31).
- The `scn` to `scenery` un-aliasing and the stale-entry check understand `.exe` and `.cmd`.
- The entry written into client configs is the absolute path to `scenery.exe` with `["mcp", "serve"]`.
- One command resolver serves the `claude --version` probe (which decides HTTP + OAuth versus stdio for Claude Code) and the stdio servers below. For a bare name it takes `<name>.exe`, then `<name>.cmd` (run through `cmd`), from the user's `PATH` and the known install folders. It never takes the extensionless file or the `.ps1`: npm installs each CLI as all three, `where.exe` lists the extensionless sh script first, and PowerShell picks the `.ps1`, which stock Windows 11 Home refuses to run (execution policy Restricted) (finding 3). Rust's own lookup finds only `.exe`.
- `claude` from winget is a `.exe`: `%LOCALAPPDATA%\Microsoft\WinGet\Links\claude.exe`, a symlink to `WinGet\Packages\Anthropic.ClaudeCode_<source id>\claude.exe` (finding 3). The known install folders include both, because winget falls back to putting the package folder on `PATH` when it cannot create the link (documented, not tested as a standard user), and the folder Anthropic's native installer uses (not tested).
- Opening the browser for sign-in uses the shell API, not `cmd /c start`, which breaks on `&` in OAuth URLs.
- Hostname and machine identity get Windows sources (computer name, `MachineGuid`).
- The platform string is `windows` only when the OS is Windows; the current catch-all is removed.
- Uninstall restores every client config exactly, as on macOS.
- IT-approved local (stdio) MCP servers are in scope. The daemon starts them with a bare command name today, which on Windows cannot find `npx`, `uvx` and other `.cmd` launchers. It uses the same resolver as the `claude` probe. Per-platform server definitions are not in scope: a definition that cannot start on Windows (for example one that calls `sh`) reports a clear per-server error to the portal and does not affect other servers.

**(verify)** Claude Desktop installed from the Microsoft Store keeps its config under a virtualised package folder, documented as `%LOCALAPPDATA%\Packages\<family>\LocalCache\Roaming\Claude\claude_desktop_config.json`; the package family name and the real path are unknown. Skills and `~/.claude.json` sit in the unsandboxed profile and are expected, not confirmed, to reach Claude Code inside the Store build unchanged (finding 3).

### 9. The MSI

Built with WiX from a checked-in source file under `packaging/windows/`.

- Per-user, no elevation prompt. Stable upgrade code; a newer MSI upgrades in place.
- Installs the three files, the `Run` key, the `PATH` entry, the optional `RegistryURL` value, and an "Installed apps" entry.
- After install: starts `scenery-agent.exe`, which starts the daemon, which wires clients. No reboot or logoff needed.
- Before upgrade or removal: asks the daemon to stop cleanly and waits for it, then stops the supervisor.
- **Upgrade with clients open.** Every open AI client holds a running `scenery.exe mcp serve`, which locks the file, and a per-user MSI cannot defer replacement to a reboot. Before installing files, the upgrade renames the in-use binaries aside (Windows allows renaming a running executable). Running shims keep working on the old image and talk to the new daemon until their client restarts, which is what already happens after `brew upgrade`. The supervisor deletes the set-aside files at a later start, once nothing holds them. If a rename fails, the upgrade stops with nothing changed.
- **Removal.** Runs a local-only uninstall first: client configs are restored, this user's shims are stopped, and no server calls are made. Unlike the macOS pkg, the person removing it is the user, so removal also deletes the local sign-in (tokens and Credential Manager entries). The device stays listed in the portal until an admin removes it, and a reinstall pairs again. An upgrade keeps the sign-in. Other user data under `%LOCALAPPDATA%\Scenery` follows the same rules as the macOS uninstall.
- Silent install works: `msiexec /i scenery.msi /qn`.
- Binaries are linked with the static C runtime, so there is no redistributable to install.

Pairing is unchanged and is not part of the MSI: the user clicks Authenticate in Claude Code, runs `scenery auth pair <code>`, or uses the tray icon's Sign in. After install the supervisor shows the first-run notification ("Scenery is installed. Sign in to finish."), once, on the first status read that is Not signed in (reaching Working, Signed out or Revoked first uses it up silently, so it never shows after a real sign-out); it is remembered in `HKCU\Software\Scenery`, DWORD `TrayFirstRunShown`.

**(verify)** Intune installs a per-user MSI in the user's context without admin rights. WiX's current licence terms for commercial use.

### 10. Signing

- `scenery.exe`, `scenery-agent.exe` and the MSI are Authenticode-signed in CI. Like the Apple signing, it is gated on secrets: with none set, the build is unsigned and still completes.
- `SHA256SUMS` lists the MSI, and minisign signs `SHA256SUMS` as today.
- A signed MSI is a gate for the pilot release, not for dev or E2E builds. Companies that run AppLocker or WDAC block executables in user-writable folders unless a publisher rule allows them, and a publisher rule needs a signature. If Barbarian turns out to require a machine-wide install as well, the deferred per-machine mode moves onto the critical path.
- The certificate has lead time and is Adam's to buy. Scenery Technologies LLC was formed 2026-11-05, which probably rules out Azure's managed signing for organizations (it asks for years of history), so the likely route is an OV certificate held in a cloud key store. A new certificate has no SmartScreen reputation, so a hand-downloaded MSI may show a warning at first; Intune installs do not.
- Unsigned binaries that edit other programs' config files are a likely antivirus trigger. Acceptance includes a run on a Defender-enabled machine.

### 11. Build, CI and release

- Target `x86_64-pc-windows-msvc`, built on GitHub's Windows runners.
- CI gains a Windows job: build, clippy with warnings denied, library tests. It runs on every push, alongside Linux.
- Tests: Unix-only tests are gated, not deleted. New tests cover the transport, links, access lists, path normalizing and masking, and the hash golden vectors. About 50 test files need gating or porting.
- `release.yml` gains the Windows build and an `msi` job that runs before the draft release, so `SHA256SUMS` holds the final MSI hash. Asset name: `scenery-<version>-windows-x64.msi`.
- `sign-release.sh`, `release.sh` and the checksum and attestation steps learn the new asset.
- The Windows API is reached through `windows-sys`, which is already in the lockfile.

**(verify)** `aws-lc-sys` (pulled in by `jsonwebtoken`) and `ring` build on the Windows runner without extra tools. If not, use the prebuilt-assembly feature or install NASM in CI.

### 12. Backend, portal and docs

- Backend: the masking change in section 7. Nothing else. It goes to prod as soon as it passes on dev, independent of any runner release. (owner, 2026-12-26)
- `install.scenery.dev/windows` redirects to the current release's MSI. `deploy.sh` sets it from `SCENERY_RUNNER_TAG`.
- Portal onboarding detects Windows and shows a download button and the pairing command. The "reinstall the agent" hint on a stale Windows device stops showing the brew command.
- The IT admin runbook and user quickstart get Windows sections, including the Intune steps and the `RegistryURL` policy key.

### 13. Test machines

- **CI** catches compile and unit regressions.
- **A Windows E2E box on EC2**, same VPC and security group pattern as dev, defined in CloudFormation, stopped when idle and started by `devbox.sh`. SSH on Windows runs commands in session 0 with no interactive logon, where the `Run` key never fires, the daemon refuses to start and Credential Manager is unreliable. So the box logs a test user on automatically, and SSH is only the trigger: checks are launched into that user's interactive session. The automatic logon is a local standard user `scntest` whose password is generated on the box at setup and kept only as the LSA `DefaultPassword` secret, never in the template, user data, the registry or git. Checks reach that user's session through a scheduled task. The Windows resource budgets are measured there, signed in to dev. (owner, 2026-12-26)
- **A Windows 11 desktop VM** for client acceptance, because Claude Desktop, Cursor and the Store packaging need a desktop OS. See the decisions at the end.

### 14. Order of work

1. **Prove the risky assumptions.** Get the workspace compiling for Windows by gating, and test every **(verify)** item on a real machine. Start the certificate purchase now.
2. **Compile and CI.** `scenery-ipc`, cfg clean-up, Windows CI job green.
3. **Daemon runs.** Pipe transport, lifecycle, process traits, state folder and access lists, shim relay, `status` and `doctor`.
4. **Files.** Link module and junctions, atomic replace, hash and path normalizing, masking (runner and backend), Copy-mode pruning.
5. **Clients.** Adapters, the `claude` probe, HTTP + OAuth entry, uninstall-restore.
6. **Package.** Supervisor, MSI, managed mode, registry URL policy, upgrade and removal, signing, release pipeline. The tray icon is part of this step: the supervisor takes over the tray (built ahead of it, see section 2) once the supervisor exists.
7. **Acceptance.** E2E box against dev, the client matrix on Windows 11, resource budgets, Defender run, Intune dry run, portal and docs, and a walkthrough of the tray icon as a non-technical standard user on Windows 10 and 11. Then release, dev before prod.

Steps 3, 4 and 5 can overlap once step 2 lands.

## Left to the builder

- Internal shape of `scenery-ipc` and the link module.
- How the daemon is verified before termination.
- Whether the graceful-stop request is a transport message or a named event.
- Exact retry counts and backoff.
- Elevated-run policy details and the Windows meaning of the `~/.claude.json` doctor check.
- How symlinks inside a copied tree are handled, within the "never hard-fail" rule.

## Decisions (2026-12-06)

- **Design approved**, including every call above.
- **Signing certificate:** being obtained. A signed MSI gates the pilot release; dev and E2E builds are unsigned until it arrives.
- **Windows 11 test machine:** a local Windows 11 VM. The development Mac is Apple silicon, so a local VM runs Windows 11 on ARM, where the x64 runner runs under emulation and the AI clients are their ARM builds. That is good for functional acceptance. Native x64 behavior and the resource budgets are measured on the x64 EC2 box.
- **WSL:** the design assumes native Windows clients. Clients inside WSL stay out of scope.
- **Distribution (2026-12-21):** Scenery is distributed on Windows only as the MSI; there is no Microsoft Store package of Scenery.
- **Plan 3 answers (2026-12-26):** all ten recommendations accepted; the amendments are marked (owner, 2026-12-26).
- **Antigravity (2026-12-31):** the pilot means the Antigravity CLI (`agy`). Support whatever else costs nearly nothing; the Antigravity IDE and the Antigravity 2.0 desktop app are not required. The owner checks Cursor and Antigravity on screen later; building does not wait for those checks.

## Findings (2026-12-21)

The **(verify)** items, tested on the Windows build box `scenery-wintest` (Windows Server 2025 Datacenter 24H2, build 26100.34034, x64; rustc 1.99.0; VS 2022 Build Tools 14.44) unless a finding says otherwise. Findings 2 and 3 were run on the Windows 11 desktop VM (see there). Everything else that needs a desktop OS or a standard user's interactive logon is listed as not tested. Scratch programs were not committed; the box was left as found (scratch folder, test user, second volume and both WiX installs removed).

**Where results contradict or change the design** (sections 6 and 8 above were corrected from findings 2 and 3; the other sections are not edited, and each item needs a decision):

1. **Section 7, tree hash golden vectors.** The backend never computes the runner's tree hash, so "checked against the backend's own hashing" has nothing to check against. The backend stores the runner's `tree_hash` as an opaque string and only compares it with other hashes the runner sent. Consistency that matters is runner to runner (a user's Mac and Windows machine registering the same skill), plus the exec bits in uploaded tarballs, which the backend reads for its own fingerprint and merges. See finding 6.
2. **Section 11, `aws-lc-sys`.** It does not build without extra tools: with NASM off `PATH` the build stops ("NASM command not found! Build cannot continue."). Observed: with the environment variable `AWS_LC_SYS_PREBUILT_NASM=1` it builds with no NASM and no CMake. The design's fallback applies: set that variable for Windows builds instead of installing NASM in CI. The `prebuilt-nasm` Cargo feature is the other documented route but was not tested. See finding 4.
3. **Section 9, upgrade with the binary running.** Observed in an elevated stand-in run in session 0, not a standard user's per-user install: during `InstallValidate`, before any file was installed, Windows Installer's Restart Manager shut down the process that held the exe, and the upgrade then still failed with 1601, for a reason the log does not explain. Inferred, not tested: Restart Manager could also stop running shims during a real upgrade, so the design may need the rename-aside to run before `InstallValidate`, or Restart Manager turned off for the package (`MSIRESTARTMANAGERCONTROL=Disable`). Neither remedy has been tried. To test on the Windows 11 VM, as a standard user with a per-user install. See finding 7.
4. **Section 8, Claude Desktop from the Microsoft Store (not tested).** Skills and Claude Code's own config live in the unsandboxed user profile, so they are expected to reach Claude Code inside a Store install the same way; this rests only on an unverified web search summary. The Desktop app's own MCP config file for a Store install is documented as redirected under the package folder and stays **(verify)**. See finding 3.
5. **Section 9, WiX licence.** WiX v7 (current, 7.0.1) refuses to build until its Open Source Maintenance Fee EULA is accepted (`wix eula accept wix7`, error WIX7015), and the fee applies to revenue-generating users with at least US$10,000 annual gross revenue. Accepting it is Adam's call. See finding 8.
6. **Section 8, Cursor (corrected in section 8).** Cursor's CLI writes `%APPDATA%\Cursor\User\settings.json` under `mcp.servers`, not `~/.cursor/mcp.json`. Which file its UI writes and its agent reads is not tested. See finding 3.
7. **Section 8, Antigravity (corrected in section 8).** Antigravity is three products with three config locations. Which one the pilot means is an open owner decision. See finding 3. Decided: the Antigravity CLI (`agy`); the IDE and the 2.0 app are not required (owner, 2026-12-31).
8. **Section 8, command resolution (corrected in section 8).** npm-installed CLIs come as an extensionless script, a `.cmd` and a `.ps1`, and PowerShell script execution is Restricted by default, so the resolver takes `.exe`, then `.cmd`, and nothing else. See finding 3.

### 1. Junctions in Rust (section 6)

- **Question:** does `std::fs` treat a junction as a link, and how do removal and canonicalization behave? Can a junction point to another volume or a UNC path?
- **How:** a scratch `cargo` program on the box (as Administrator, over SSH) created junctions with `cmd /c mklink /J`, then printed each call's result. A second NTFS volume (`V:`) was a 64 MB VHDX attached with `diskpart` for the test and removed afterwards; the UNC targets were the box's own `\\localhost\C$\...` admin share.
- **Result (same volume, target `C:\scenery-spike\j\target`):**
  - `fs::symlink_metadata(p).file_type().is_symlink()` = `true`; `.is_dir()` = `false`; `.is_file()` = `false`; `FileTypeExt::is_symlink_dir()` = `true`; attributes `0x410` (reparse point + directory). `Path::is_symlink()` = `true`; `Path::is_dir()` (follows) = `true`.
  - `fs::read_link(p)` = `Ok("C:\\scenery-spike\\j\\target")`: a plain path, no `\??\` or `\\?\` prefix.
  - `fs::canonicalize(p)` = `Ok("\\\\?\\C:\\scenery-spike\\j\\target")`: the target, with the `\\?\` prefix.
  - `fs::remove_file(p)` = `Err(Os { code: 5, kind: PermissionDenied, "Access is denied." })`; the link and the target's files stay.
  - `fs::remove_dir(p)` = `Ok(())`: the link is gone and `target\SKILL.md` is still there.
  - `fs::remove_dir_all(p)` on the junction itself, and on a folder that contains a junction, removes the junction(s) and leaves the target's files.
  - A dangling junction (target deleted): `is_symlink()` `true`, `read_link` returns the old target, `canonicalize` fails (`NotFound`), `remove_dir` succeeds.
  - `mklink /J rel target` (relative target) stores the absolute path; `read_link` returns `C:\scenery-spike\j\target`.
- **Result (other targets):** another local volume (`V:\voltarget`) succeeded and behaves the same (`read_link` = `V:\voltarget`, `canonicalize` = `\\?\V:\voltarget`). Both UNC forms (`\\localhost\C$\...` and `\\?\UNC\localhost\C$\...`) failed: "Local volumes are required to complete the operation."
- **Meaning:** the design holds: a junction is a link to `is_symlink`/`read_link`, removal must use the directory call, comparison must strip `\\?\`, and a network target fails at creation, so "the attempt is the test" falls back to Copy. One thing the link module must cover: on a junction `symlink_metadata().is_dir()` is `false` (and `is_file()` too), so code that classifies entries by `is_dir()`/`is_file()` on `symlink_metadata` must check `is_symlink()` first, as it does on Unix. Junction creation by a standard user without Developer Mode was not tested here (the test ran as Administrator); finding 2 tested it on the Windows 11 VM.

### 2. Clients through a junction (section 6): Claude Code done, Antigravity not tested

- **Question:** can a standard user with Developer Mode off create the junction, and does a client list and use a skill reached only through it?
- **Where:** the Windows 11 VM `scenerywin` (Windows 11 Home 24H2, build 26100, ARM64). Developer Mode is off: `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock` has no `AllowDevelopmentWithoutDevLicense` value.
- **How, as the administrator `Scenery` over SSH (elevated, session 0, nothing signed in):** created `%USERPROFILE%\.agents\skills\spike-skill\SKILL.md` (name `spike-skill`, answer "pineapple" when asked for the spike word), then `mklink /J` from `%USERPROFILE%\.claude\skills\spike-skill` and from `%USERPROFILE%\.gemini\config\skills\spike-skill` to it. Ran `claude -p "What is the spike word?"` (Claude Code 2.1.351, winget, arm64) three times: with the junction, with it removed (`rmdir`, target kept), and with it made again. Claude Code stops at "Not logged in", but first writes a session transcript whose `skill_listing` attachment is the list of skills it would send. Ran `agy --print` (Antigravity CLI 1.6.1).
- **How, as the standard user `localtest` at the VM's screen (not an administrator, Developer Mode off):** created the same skill and ran `mklink /J "%USERPROFILE%\.claude\skills\spike-skill" "%USERPROFILE%\.agents\skills\spike-skill"` from a non-elevated Command Prompt; the link type was then checked over SSH. Then asked Claude Code, running inside the Claude Desktop app and signed in, for the spike word.
- **Result:**
  - Both `mklink /J` runs printed "Junction created". As the administrator, `fsutil reparsepoint query` gave tag `0xa0000003` (mount point) and `type` through each junction printed the file.
  - Administrator, not signed in: `skill_listing` held `- spike-skill: Says the word pineapple when asked for the spike word.` with the junction, no `spike-skill` line with it removed, and the line again once it was back. Claude Code does not read `~/.agents/skills` on its own.
  - Standard user, signed in: Claude Code answered with the skill's word. The session transcript contains `spike-skill` and `pineapple`.
  - Antigravity CLI: stops at Google sign-in. Its log shows `~/.gemini/config` as its data folder and "Reloading system slash commands and skills", with no skill names.
- **Meaning:**
  - Junction creation by a standard user with Developer Mode off: matches the design.
  - Claude Code lists a skill through a junction (administrator) and uses it (standard user): matches the design. Not tested: the standalone Claude Code CLI as a standard user (the standard-user run used the Claude Code inside Claude Desktop).
  - Antigravity: not tested: it needs a sign-in, and the IDE and the 2.0 app were not run. Still to check: whether each Antigravity product the pilot uses lists and uses `spike-skill` through `~/.gemini/config/skills`. That `~/.gemini/config` is the CLI's data folder is consistent with the design's skills path. The pilot uses the Antigravity CLI only, so the check left is the CLI's, signed in (owner, 2026-12-31).

### 3. Client config locations (section 8): partly done, Cursor and Antigravity deferred

- **Question:** for each pilot client, which file holds its MCP servers, and how is its command on `PATH`?
- **Where:** the Windows 11 VM, as in finding 2. Every client binary checked is native arm64 (PE machine `0xAA64`), so none ran under emulation.
- **How, as the administrator `Scenery` over SSH:** installed each client with winget or npm (user scope; Node.js LTS 26.15.1 machine-wide, because the session was elevated). Added one server `scenery-spike` (`cmd /c echo`) through each client's own CLI where it has one. Found the changed files by comparing full listings of `%USERPROFILE%` taken before and after (modification times in the profile were later than the clock, so a time filter could not be used). Recorded `where.exe` and `Get-Command -All` for each command.
- **How, as the standard user `localtest` at the screen:** Claude Desktop (website build), with an entry written straight into its config file.
- **Result and meaning, per client:**
  - **Claude Code** (winget `Anthropic.ClaudeCode` 2.1.351): `claude mcp add -s user` wrote `~/.claude.json` (`mcpServers`, `"type": "stdio"`) and created `~/.claude\backups\`. Matches the design. `claude` is `%LOCALAPPDATA%\Microsoft\WinGet\Links\claude.exe` only, a symlink to `...\WinGet\Packages\Anthropic.ClaudeCode_Microsoft.Winget.Source_8wekyb3d8bbwe\claude.exe`: a `.exe`, not a `.cmd`. Matches the design. Not tested: winget as a standard user with Developer Mode off (winget's documented fallback when it cannot make the link is to put the package folder on `PATH`), and the folder Anthropic's native installer uses.
  - **Claude Desktop, website build** (winget `Anthropic.Claude` 19.28495.1): a per-user Squirrel install in `%LOCALAPPDATA%\AnthropicClaude`, no elevation, no `PATH` entry, no CLI, and not an MSIX (`Get-AppxPackage *Claude*` empty, no `%LOCALAPPDATA%\Packages\Claude_*`, the app logs "skipped: not an MSIX install"). It bundles its own Claude Code. Its data folder is `%APPDATA%\Claude`. As `localtest`: this build has no Settings > Developer / "Edit Config". An `mcpServers` entry written straight into `%APPDATA%\Claude\claude_desktop_config.json` was noticed without a restart ("Config changed") and kept when the app rewrote the file. Settings > Plugins did not show it before a restart. After a full quit and reopen the app started the server: it resolved the bare command `cmd` through `PATH` to `C:\WINDOWS\system32\cmd.exe`, sent `initialize`, and logged to `%APPDATA%\Claude\logs\mcp-server-<name>.log`. That log shows the server is also offered to Cowork and Code sessions. Matches the design: `%APPDATA%\Claude\claude_desktop_config.json` is the file, and writing it directly works.
  - **Claude Desktop, Microsoft Store build:** not tested; winget on the VM offers no Store build (`winget search Claude -s msstore`: no package), so no Store install was made.
    - Skills and Claude Code's config: expected, not confirmed, to work the same as the website build. `%USERPROFILE%\.claude\skills`, `%USERPROFILE%\.agents\skills` and `%USERPROFILE%\.claude.json` are in the unsandboxed user profile, so Claude Code inside a Store-installed Claude Desktop is expected to read them. The only source is a web search summary relayed on 2026-12-21, not verified.
    - The Desktop app's own MCP config file: not tested. From documentation: Anthropic's "User identity and local data" page for Claude Desktop says that with the MSIX installer a user's data can be under `%LOCALAPPDATA%\Packages\Claude_pzs8sxrjxfjjc\LocalCache\`. GitHub issues (anthropics/claude-code #26073, #25579) report that the MSIX build reads `%LOCALAPPDATA%\Packages\Claude_pzs8sxrjxfjjc\LocalCache\Roaming\Claude\claude_desktop_config.json`, while its "Edit Config" button opens `%APPDATA%\Claude\claude_desktop_config.json`, which it does not read. The package suffix may differ between machines, so the adapter should find the `Claude_*` package folder, not hard-code it. Still to check: the package family name and the real path the Store build reads.
  - **Codex** (npm `@openai/codex` 0.179.0, native `codex.exe` inside the package): `codex.cmd mcp add` wrote `~/.codex/config.toml` (`[mcp_servers.scenery-spike]`). Matches the design.
  - **Gemini CLI** (npm `@google/gemini-cli` 0.74.1): `gemini.cmd mcp add -s user` wrote `~/.gemini/settings.json` (`mcpServers`); the default scope is `project`. Matches the design. Gemini shows user-level servers as disabled in a folder it does not trust; that is its folder trust, not a path problem.
  - **Command resolution (Codex, Gemini, npx):** npm installs each as an extensionless sh script, a `.cmd` and a `.ps1` in `%APPDATA%\npm`. `where.exe` lists the extensionless file first; `Get-Command` picks the `.ps1` first, and running it fails ("running scripts is disabled on this system"; every execution-policy scope is `Undefined`, so Windows 11 Home is Restricted). `npm` itself fails the same way; `npm.cmd` works. Contradicts the design: section 8 said only "finds `.exe` or `.cmd`"; it now says the resolver takes `.exe`, then `.cmd`, and never the extensionless file or the `.ps1`.
  - **Cursor** (winget `Anysphere.Cursor` 3.35.11, user scope, `%LOCALAPPDATA%\Programs\cursor`): `cursor` on `PATH` is an extensionless script plus `cursor.cmd`. `cursor.cmd --add-mcp` wrote `%APPDATA%\Cursor\User\settings.json` with `{"mcp": {"servers": {...}}}` (VS Code layout) and created an empty `~/.cursor\extensions\`; no `~/.cursor/mcp.json` was written. Contradicts the design, which treated Cursor as home-relative at `~/.cursor/mcp.json`. Not tested (deferred, the owner runs it later at the screen): which file Cursor's Settings > MCP page writes when a server is added there, and which file Cursor's agent reads (whether the CLI's entry and a UI entry both show to the agent).
  - **Antigravity** (three winget products, all user scope): the Antigravity CLI (`Google.AntigravityCLI` 1.6.1, `WinGet\Links\agy.exe`) `agy mcp add` wrote `~/.gemini/config/mcp_config.json` (`mcpServers`); the Antigravity IDE (`Google.AntigravityIDE` 2.10.0, `antigravity-ide` script plus `.cmd`) `--add-mcp` wrote `%APPDATA%\Antigravity IDE\User\mcp.json` (`servers`, VS Code layout); Antigravity 2.0 (`Google.Antigravity` 2.42.0, desktop app) has no CLI and wrote nothing under `~/.gemini` or `%APPDATA%` before launch. Contradicts the design, which named one home-relative Antigravity adapter. Not tested (deferred, the owner runs it later at the screen): which file the IDE's agent and the 2.0 app read, and which file each one's UI writes. Open owner decision: which of the three products the pilot means. Decided: the Antigravity CLI; the IDE and the 2.0 app are not required, so their checks are not needed for the pilot (owner, 2026-12-31).

### 4. Build dependencies (section 11)

- **Question:** do `aws-lc-sys`, `ring` and `libsqlite3-sys` build without NASM and CMake, and does the prebuilt-assembly option remove the NASM need?
- **How:** in one SSH session on the box, every `PATH` entry matching `nasm`, `cmake` or `ninja` was removed (this also drops the CMake and Ninja that VS Build Tools puts on `PATH`; nothing was uninstalled; `Get-Command nasm`/`cmake` then found nothing). Then `cargo build -p aws-lc-sys -p ring -p libsqlite3-sys --locked` in a fresh target directory. Locked versions: `aws-lc-sys` 0.47.0 (via `aws-lc-rs` 1.19.0, from `jsonwebtoken` 10.4.0), `ring` 0.17.14, `libsqlite3-sys` 0.39.1 (bundled).
- **Result:**
  - Without NASM or CMake: `aws-lc-sys`'s build script failed in `builder\nasm_builder.rs:137`: "NASM command not found! Build cannot continue." (exit 101 after 24 s).
  - Same shell plus `AWS_LC_SYS_PREBUILT_NASM=1`: all three built (exit 0, 88 s). The build script printed "Environment Variable found 'AWS_LC_SYS_PREBUILT_NASM': '1'" and used no CMake.
  - `ring` and `libsqlite3-sys` need neither tool, only the MSVC compiler (`cl`).
  - The brief's command with NASM on `PATH`, `cargo build -p scenery-daemon --locked`: `ring`, `libsqlite3-sys`, `aws-lc-sys`, `aws-lc-rs`, `scenery-manifest`, `scenery-core` and `scenery-mcp` compiled; `scenery-daemon` failed on Unix-only code (`std::os::unix`, `tokio::net::UnixStream`/`UnixListener`, `tokio::signal::unix`, `libc::kill`/`SIGKILL`/`pid_t`, `Permissions::from_mode`, `Metadata::dev`/`ino`), as section 2 of the survey expected (189 s, warm `target`).
- **Meaning:** NASM is needed by default; CMake is not. Observed: the environment variable `AWS_LC_SYS_PREBUILT_NASM=1` removes the NASM need, so CI needs only the MSVC build tools. Set it in the Windows CI job and the release build. With it, the box's NASM and CMake installs are not needed by this workspace. Not tested: enabling `aws-lc-rs`'s `prebuilt-nasm` Cargo feature for the Windows target instead of the variable; check that in the CI job before relying on it.

### 5. The instance lock (section 2)

- **Question:** does anything read `daemon.lock`'s contents while another process holds the lock? (`fs2` uses `LockFileEx` on Windows, which is mandatory: a read of the locked range by another handle fails.)
- **How:** code reading on `main` at `efd6c10`: `crates/scenery-daemon/src/instance_lock.rs` and every reference to `daemon.lock`, `LOCK_FILE_NAME`, `instance_lock::` and every `fs2` lock in the workspace.
- **Result:** nothing reads it. `instance_lock::acquire` opens the file write-only with no truncation, takes `try_lock_exclusive` and never writes or reads it; the file stays empty. The only other user is the takeover probe in `lib.rs` (`instance_lock::acquire(root_dir).is_err()`), which only tries the lock. Other mentions are comments (macOS and Linux installers, `mcp_http.rs`, `daemon_takeover*.rs`) or a filename list in `scripts/smoke-app-vm.sh`. The other `fs2` locks (`skill-removal.lock`, `restore-journal.json.lock`, `market.lock`, `.claude.json.lock`, the plugin-marketplace `*.lock` files) are separate sidecar files that are only locked, never read; the data files they guard are read through their own handles.
- **Meaning:** confirmed: the mandatory lock is safe for `daemon.lock` and for the other lock files.

### 6. Backend tree hash (section 7)

- **Question:** where does the backend compute or compare a skill tree hash, and does it hash the executable bit and the relative path?
- **How:** code reading in `scenery-backend/backend` (`hash_version`, `tree_hash`, `versions/local`, `skills/register`).
- **Result:**
  - The runner's `tree_hash` is taken as a form field and stored as is (`SkillVersion.tree_hash`) by `POST /runner/skills/register` (`app/routers/runner_authoring.py`), `POST /runner/skills/{id}/versions/local` (`app/routers/skill_local_versions.py`) and `POST /runner/skills/auto-manage` (`app/routers/runner.py`). It is compared only for equality with other stored hashes: idempotency in `app/services/private_skill_ingest.py` (`_existing_version`: same skill, same author, same `tree_hash`) and `app/services/skill_local_version.py`, resubmission in `app/services/share_resubmit.py` (`check_share`, `check_change`), and promotion in `app/services/my_tools.py` (`_norm_hash`). `hash_version` does not appear in the backend.
  - The backend's own fingerprint is a different function and format: `tree_fingerprint` in `app/services/skill_change_request.py` hashes `"{path}\0{sha256}\0{int(executable)}\n"` over sorted POSIX paths, with `executable` read from the tar member's mode (`mode & 0o111`, any execute bit; `read_tree` in `app/services/skill_merge.py`). The runner hashes `f\0{rel}\0{exec}\0{sha}` lines with the owner bit only (`mode & 0o100`). Backend fingerprints are always prefixed (`portal:`, `merge:`, `portal-create:`, `publish:`), so they never equal a runner hash.
- **Meaning:** the backend hashes the relative path (as `/`) and an executable bit only in its own fingerprint, never in the runner's hash. So the golden vectors are runner-only (Linux, macOS and Windows CI), not checked against the backend. The design's other rules still matter: a Windows device must produce the same hash as a Mac for the same skill, or the same user registering it from both gets two versions (idempotency is per author, not per device). And a Windows upload must carry the recorded exec bits in the tar modes, because the backend's merge and fingerprint read them.

### 7. Per-user MSI (section 9): package test partly done, the standard-user parts need the Windows 11 VM

- **How:** a WiX v5.0.2 package (`Scope="perUser"`, one exe in `%LOCALAPPDATA%\Programs\SpikeApp`, one `HKCU\...\Run` value, `MajorUpgrade`), built in three versions on the box. WiX was installed for the test and removed afterwards; v5 was used because v7 needs the EULA (see the licence below).
- **As a standard user (no admin) over SSH:** a test user ran `msiexec /i ... /qn` from a scheduled task (needed a temporary "log on as a batch job" right; the right and the user were removed afterwards). Every run returned 1601: "Failed to connect to server. Error: 0x80070005". Windows Installer refuses a non-interactive standard-user logon. This says nothing about a real double-click; it needs an interactive logon, which the box does not have (no auto-logon, and no RDP client on the Mac).
- **As Administrator (elevated), session 0, as a stand-in:**
  - Install: exit 0, exe at `C:\Users\Administrator\AppData\Local\Programs\SpikeApp\spikeapp.exe`, `Run` value written.
  - Upgrade 1.0.0 to 2.0.0 while the exe ran, without renaming it: in `InstallValidate`, Restart Manager "Will attempt to shut down and restart applications in no UI modes", logged "Successfully shut down all applications that held files in use" after 30 s (the running exe was gone afterwards), and then the install still ended with 1601. The installed version stayed 1.0.0.
  - Upgrade 1.0.0 to 3.0.0 after renaming the running exe aside: the rename of the running exe succeeded, `msiexec` exit 0, the new exe reported 3.0.0 while the old process kept running, and the set-aside file could be deleted once that process exited.
  - Uninstall: exit 0; the folder, the `Run` value and the product's `HKCU` key were gone.
- **Meaning:** observed in the elevated stand-in run only: a running exe can be renamed aside, and the upgrade then replaced it while the old image kept running, which matches the design. Whether the same holds for a standard user's per-user install is not tested. Also observed in the stand-in run: without the rename, Restart Manager shut down the holder during `InstallValidate` (silent install), and the upgrade still failed with 1601. The log does not explain the 1601. Inferred, not tested: in a real upgrade Restart Manager could stop the shims of open AI clients, so the design may need to say when the rename happens (before `InstallValidate`), or turn Restart Manager off for the package (`MSIRESTARTMANAGERCONTROL=Disable`, with the rename still before `InstallFiles`). Neither remedy has been tried. Not tested, needs the Windows 11 VM as a standard user: the rename-aside upgrade, the no-rename upgrade and the cause of its 1601, both remedies, no elevation prompt on a double-click, the `Run` entry starting at the next logon, and the uninstall.
- **WiX licence (checked 2026-12-21):** the source code is under the Microsoft Reciprocal License. Since WiX v7 (7.0.1 is current, released 2026-10-26), the binaries come with the Open Source Maintenance Fee agreement (`OSMFEULA.txt`): users of the binary release in revenue-generating activities with annual gross revenue of at least US$10,000 must pay the fee (FireGiant FAQ: US$120 a year under 20 employees, US$480 for 20 to 100, US$720 over 100, or monthly via GitHub Sponsors), and every user must accept the EULA before v7 builds (`wix eula accept wix7`, error WIX7015 without it). The FAQ says WiX v3, v4 and v5 carry no fee and v6 has separate terms. Not paying lets the project suspend access to its binary release; the agreement does not cover self-compiled binaries and does not mention the packages built with WiX. Options: pin WiX v5 (no fee; its `wix-cli-x64.msi` is not Authenticode-signed), or accept v7's EULA and pay once Scenery passes the threshold. This is Adam's decision.
- **Intune (from documentation, not tested; Microsoft Learn pages updated 2026-04-16 to 2026-11-17):** "Windows app deployment": in user context "the managed app is installed for that user on the device when the user signs in to the device", and MSI LOB apps can be installed in device context too. "Add a Windows line-of-business app": the App Install Context is "pre-selected based on the package and can't be modified" except for dual-mode apps, so a per-user MSI is a user-context app. "Add Win32 apps": install behaviour `User` means "only a particular user"; a user-targeted app "that requires device admin privileges or any other permissions that the standard user of the device doesn't have" fails, which implies a user-context install runs with the user's rights. No page states outright that a per-user MSI installs with no admin rights, so the Intune dry run in Plan 5 must check it.

### 8. Logoff notice (section 2): not tested, needs the Windows 11 VM

It needs an interactive logon of a standard user (to own a window that receives `WM_QUERYENDSESSION`/`WM_ENDSESSION`, and a session to log off). SSH runs in session 0, and the box has no auto-logon. To check there: a GUI-subsystem exe with a hidden top-level window logs both messages to a file with timestamps and holds a console child in a kill-on-close job; log off; record whether both messages arrived, how long the handler could block, and whether the child was still alive when the handler ran.

### 9. The daemon pipe from a second account (section 2; Plan 1, Task 6)

- **Question:** can another local account open a user's daemon pipe as `scenery-ipc` creates it (owner the user's SID, protected DACL with only that SID)?
- **How:** on the box (2026-12-21), a scratch program as Administrator bound `\\.\pipe\scenery-agent-<Administrator's SID>` through `scenery_ipc::IpcListener::bind` and accepted clients; a ten-line scratch probe called `CreateFileW(GENERIC_READ | GENERIC_WRITE, OPEN_EXISTING, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)` on that name and wrote the result and `GetLastError` to a file. The probe ran once as Administrator and once as a temporary local standard user (not in Administrators, random password generated on the box and never written out), from a scheduled task, which needed a temporary "log on as a batch job" right.
- **Result:** as Administrator: opened, error 0, and the server logged the connection. As the second user: not opened, error 5 (`ERROR_ACCESS_DENIED`); the task itself exited 0.
- **Meaning:** spec holds: the owner-only DACL keeps other accounts out of the pipe. Afterwards the task, the user, its profile (the profile hive stayed loaded after the task ended, so it was removed after a reboot), the batch-logon right (back to its original three groups) and the scratch folders were removed.
