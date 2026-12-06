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
- Nothing changes for macOS and Linux users. In particular, skill tree hashes computed on Unix stay byte-identical to today's.
- Windows is built and tested in CI on every push, and has an E2E box that runs against dev.

## Non-goals

- Free local mode on Windows, and any Windows equivalent of the Mac app.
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

Today the canonical skill lives in `~/.agents/skills/<slug>` and Claude Code gets a symlink at `~/.claude/skills/<slug>`. Symlinks on Windows need Developer Mode or admin rights. Directory junctions need neither.

- All link operations move behind one module in `scenery-core`: create, remove, read target, "is this a link", and "do these two paths refer to the same place". No call site uses `std::os::unix::fs::symlink`, `remove_file` on a link, or a raw `canonicalize` comparison directly.
- On Windows the module creates a junction. It removes links with the directory-removal call, which is what Windows requires. Path comparison strips the `\\?\` prefix and ignores case.
- `LinkMode` becomes `Link` or `Copy`. `Link` covers Unix symlinks and Windows junctions. `Copy` remains the fallback when creating the junction fails (for example the target is on a network share). The attempt is the test; there is no up-front volume check.
- The same module provides the `active` version link used by the installer and reconciler.
- Copy mode is fixed so it can ship: backups are kept to the newest three per skill and older ones are pruned, and Copy-mode drift compares the whole tree, not only `SKILL.md`. This closes the "prune link_dir/unlink_dir backups" card.
- A symlink found inside a skill tree during copy or backup must not hard-fail the operation for lack of privilege. **(builder)**: copy the target's content when it is inside the tree, otherwise skip and record it.

**(verify)** Claude Code and Antigravity on Windows load a skill through a junction. Rust's `is_symlink` and `read_link` treat a junction as a link.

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

**Stored paths.** Paths used as keys in `state.db` go through one normalizing function (no `\\?\` prefix, consistent separators and drive-letter case) before they are stored or compared.

**Names.** A skill file whose name is not valid on Windows (reserved names, `:`, trailing dot or space) fails that skill's install cleanly, with an error reported to the portal. It never leaves a partial install.

**Long paths.** The machine-wide long-path setting is off by default and needs admin, so the runner cannot rely on it. Rust's standard library already handles long absolute paths. Every direct Windows API call the runner makes itself (file replace, junction create, access lists) passes `\\?\`-prefixed paths.

**SQLite.** The read-only `file:` URI helper is fixed for drive-letter paths.

### 8. Client adapters

Clients in scope are the pilot list: Claude Code, Claude Desktop (Cowork), Codex, Cursor, Gemini CLI and Antigravity. Windsurf and VS Code get Windows paths too, since the code already supports them.

- Home folder resolution uses `dirs` everywhere. `setup.rs` and `uninstall.rs` read only `HOME` today, which is unset on Windows, so no client would be detected.
- New Windows paths: Claude Desktop at `%APPDATA%\Claude\claude_desktop_config.json`, VS Code at `%APPDATA%\Code\User\mcp.json`. The home-relative clients (Claude Code, Cursor, Codex, Gemini, Antigravity, Windsurf) need no path change.
- The `scn` to `scenery` un-aliasing and the stale-entry check understand `.exe` and `.cmd`.
- The entry written into client configs is the absolute path to `scenery.exe` with `["mcp", "serve"]`.
- The `claude --version` probe (which decides HTTP + OAuth versus stdio for Claude Code) finds `claude.exe` or `claude.cmd` on the user's `PATH` and in the known install folders, and runs a `.cmd` through `cmd`. Rust's own lookup finds only `.exe`.
- Opening the browser for sign-in uses the shell API, not `cmd /c start`, which breaks on `&` in OAuth URLs.
- Hostname and machine identity get Windows sources (computer name, `MachineGuid`).
- The platform string is `windows` only when the OS is Windows; the current catch-all is removed.
- Uninstall restores every client config exactly, as on macOS.
- IT-approved local (stdio) MCP servers are in scope. The daemon starts them with a bare command name today, which on Windows cannot find `npx`, `uvx` and other `.cmd` launchers. It uses the same resolver as the `claude` probe. Per-platform server definitions are not in scope: a definition that cannot start on Windows (for example one that calls `sh`) reports a clear per-server error to the portal and does not affect other servers.

**(verify)** Claude Desktop installed from the Microsoft Store may keep its config under a virtualised package folder. Each pilot client's real config location on a clean Windows 11 machine.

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

Pairing is unchanged and is not part of the MSI: the user clicks Authenticate in Claude Code, or runs `scenery auth pair <code>`.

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

- Backend: the masking change in section 7. Nothing else.
- `install.scenery.dev/windows` redirects to the current release's MSI. `deploy.sh` sets it from `SCENERY_RUNNER_TAG`.
- Portal onboarding detects Windows and shows a download button and the pairing command. The "reinstall the agent" hint on a stale Windows device stops showing the brew command.
- The IT admin runbook and user quickstart get Windows sections, including the Intune steps and the `RegistryURL` policy key.

### 13. Test machines

- **CI** catches compile and unit regressions.
- **A Windows E2E box on EC2**, same VPC and security group pattern as dev, defined in CloudFormation, stopped when idle and started by `devbox.sh`. SSH on Windows runs commands in session 0 with no interactive logon, where the `Run` key never fires, the daemon refuses to start and Credential Manager is unreliable. So the box logs a test user on automatically, and SSH is only the trigger: checks are launched into that user's interactive session.
- **A Windows 11 desktop VM** for client acceptance, because Claude Desktop, Cursor and the Store packaging need a desktop OS. See the decisions at the end.

### 14. Order of work

1. **Prove the risky assumptions.** Get the workspace compiling for Windows by gating, and test every **(verify)** item on a real machine. Start the certificate purchase now.
2. **Compile and CI.** `scenery-ipc`, cfg clean-up, Windows CI job green.
3. **Daemon runs.** Pipe transport, lifecycle, process traits, state folder and access lists, shim relay, `status` and `doctor`.
4. **Files.** Link module and junctions, atomic replace, hash and path normalizing, masking (runner and backend), Copy-mode pruning.
5. **Clients.** Adapters, the `claude` probe, HTTP + OAuth entry, uninstall-restore.
6. **Package.** Supervisor, MSI, managed mode, registry URL policy, upgrade and removal, signing, release pipeline.
7. **Acceptance.** E2E box against dev, the client matrix on Windows 11, resource budgets, Defender run, Intune dry run, portal and docs. Then release, dev before prod.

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
