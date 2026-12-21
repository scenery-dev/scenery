#if DEBUG
import AppKit
import SceneryKit
import SwiftUI

/// Developer tool, reachable only through the hidden launch argument
/// `--render-snapshots <dir>` (see `SceneryApp.main`). Renders every screen
/// and sheet from the package's runner fixtures, off-screen, in light and
/// dark at 1100x680 and at the minimum window size, and writes one PNG each
/// into `<dir>`. Needs no screen-recording or accessibility permission (it
/// draws views into bitmaps, never captures the screen). Its only writes
/// are the PNGs and a scratch folder inside `<dir>` that is removed at the end.
@MainActor
enum SnapshotRenderer {
    static let argument = "--render-snapshots"

    /// True while the tool draws: the sidebar then fills opaque (`NSVisualEffectView` does not draw in `cacheDisplay`).
    static var isDrawing = false

    /// The directory after the argument, or nil when the argument is absent.
    static func requestedDirectory(_ arguments: [String]) -> URL? {
        guard let i = arguments.firstIndex(of: argument), arguments.indices.contains(i + 1) else { return nil }
        return URL(fileURLWithPath: arguments[i + 1], isDirectory: true)
    }

    private static let sizes: [(suffix: String, size: CGSize)] = [
        ("", CGSize(width: 1100, height: 680)),
        ("-min", CGSize(width: 900, height: 560)),
    ]

    private struct Scenario {
        let name: String
        /// Sheets are drawn at their own fitted size (as a window sheet is), not stretched to the window.
        var fit = false
        /// A long page: drawn 1400 high so the part under the fold is reviewed too.
        var tall = false
        /// Taller still (2800): the whole Settings page with a check list, About included.
        var full = false
        /// Drawn once per appearance at exactly this size (the Settings window's content).
        var size: CGSize? = nil
        let make: () async throws -> AnyView
    }

    /// Returns the exit code.
    static func run(into directory: URL) async -> Int32 {
        isDrawing = true
        defer { isDrawing = false }
        let fm = FileManager.default
        let scratch = directory.appendingPathComponent(".snapshot-scratch", isDirectory: true)
        do {
            try fm.createDirectory(at: directory, withIntermediateDirectories: true)
        } catch {
            FileHandle.standardError.write(Data("cannot create \(directory.path): \(error)\n".utf8))
            return 1
        }
        defer { try? fm.removeItem(at: scratch) }
        let context = Context(scratch: scratch)
        var failures = 0
        // SCENERY_SNAPSHOTS_ONLY=<prefix>: render only the scenes whose name starts with it (a quicker look).
        let only = ProcessInfo.processInfo.environment["SCENERY_SNAPSHOTS_ONLY"] ?? ""
        for scenario in scenarios(context) where scenario.name.hasPrefix(only) {
            let view: AnyView
            do { view = try await scenario.make() } catch {
                FileHandle.standardError.write(Data("skipped \(scenario.name): \(error)\n".utf8))
                failures += 1
                continue
            }
            // Let the model's own tasks settle before drawing.
            await settle(0.3)
            for dark in [false, true] {
                for (suffix, size) in sizes where !((scenario.fit || scenario.size != nil) && !suffix.isEmpty) {
                    let file = directory.appendingPathComponent("\(scenario.name)-\(dark ? "dark" : "light")\(suffix).png")
                    do {
                        try await draw(view, size: scenario.fit ? nil : (scenario.size ?? (scenario.full ? CGSize(width: size.width, height: 2800) : (scenario.tall ? CGSize(width: size.width, height: 1400) : size))),
                                       dark: dark, to: file)
                    } catch {
                        FileHandle.standardError.write(Data("failed \(file.lastPathComponent): \(error)\n".utf8))
                        failures += 1
                    }
                }
            }
        }
        // The whole window, title bar and toolbar included, from the real shell: the title per section, the
        // toolbar's page actions, the list column cap on a wide window and the minimum size.
        for shot in windowShots(context) where shot.name.hasPrefix(only) {
            for dark in [false, true] {
                do {
                    if ProcessInfo.processInfo.environment["SCENERY_SNAPSHOTS_TRACE"] != nil {
                        FileHandle.standardError.write(Data("shot \(shot.name)\n".utf8))
                    }
                    let model = try await shot.make()
                    if ProcessInfo.processInfo.environment["SCENERY_SNAPSHOTS_TRACE"] != nil {
                        FileHandle.standardError.write(Data("made \(shot.name)\n".utf8))
                    }
                    try await drawWindow(model: model, size: shot.size, dark: dark,
                                         to: directory.appendingPathComponent("\(shot.name)-\(dark ? "dark" : "light").png"))
                } catch {
                    FileHandle.standardError.write(Data("failed window shot \(shot.name): \(error)\n".utf8))
                    failures += 1
                }
            }
        }
        // The Settings window, title bar and toolbar included, one shot per pane at its fitting height.
        let settingsShots: [(name: String, status: String, pane: SettingsPane)] = [
            ("window-settings-free-general", "status-none.json", .general),
            ("window-settings-free-teams", "status-none.json", .teamsOffer),
            ("window-settings-paid-general", "status-user-agent-signed-in.json", .general),
            ("window-settings-paid-account", "status-user-agent-sign-in-revoked.json", .account),
            ("window-settings-paid-runner", "status-user-agent-signed-in.json", .runner),
        ]
        for shot in settingsShots where shot.name.hasPrefix(only) {
            for dark in [false, true] {
                do {
                    let model = try await context.model(inventory: "inventory-managed.json", status: shot.status,
                                                        appAgent: shot.status != "status-none.json")
                    await model.settingsDidOpen()
                    if shot.pane == .runner { await model.runCheck() }
                    try await drawSettingsWindow(model: model, pane: shot.pane, dark: dark,
                                                 to: directory.appendingPathComponent("\(shot.name)-\(dark ? "dark" : "light").png"))
                } catch {
                    FileHandle.standardError.write(Data("failed settings window shot: \(error)\n".utf8))
                    failures += 1
                }
            }
        }
        return failures == 0 ? 0 : 1
    }

    /// Draws the real `WindowShell` window (frame view, so the title bar and
    /// toolbar come with it) without showing it on screen.
    private struct WindowShot {
        let name: String
        var size = CGSize(width: 1100, height: 680)
        let make: () async throws -> AppModel
    }

    private static func windowShots(_ c: Context) -> [WindowShot] {
        let wide = CGSize(width: 1600, height: 760)
        let minimum = CGSize(width: 900, height: 560)
        func teams() async throws -> AppModel {
            let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                      appAgent: true)
            return m
        }
        return [
            WindowShot(name: "window-detail") {
                let m = try await c.model(inventory: try c.freeNeededInventory())
                if let id = m.saved?.snapshot.inventory.items.first(where: { $0.kind == .skill })?.id { m.showDetail(id) }
                return m
            },
            WindowShot(name: "window-results") { try await c.model(inventory: try c.freeNeededInventory()) },
            WindowShot(name: "window-results-wide", size: wide) { try await c.model(inventory: try c.freeNeededInventory()) },
            WindowShot(name: "window-results-min", size: minimum) { try await c.model(inventory: try c.freeNeededInventory()) },
            WindowShot(name: "window-results-teams") { try await teams() },
            WindowShot(name: "window-results-teams-min", size: minimum) { try await teams() },
            WindowShot(name: "window-results-teams-search") {
                let m = try await c.model(inventory: try c.teamsMarksInventory(), status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.setLastSync(Date().addingTimeInterval(-14 * 86_400))
                m.setSearchQuery("no")
                return m
            },
            WindowShot(name: "window-results-teams-nomatch") {
                let m = try await c.model(inventory: try c.teamsMarksInventory(), status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.setSearchQuery("zzz")
                return m
            },
            WindowShot(name: "window-results-free-search") {
                let m = try await c.model(inventory: try c.freeNeededInventory())
                m.setSearchQuery("no")
                return m
            },
            WindowShot(name: "window-action-needed-search") {
                let m = try await c.model(inventory: try c.freeNeededInventory())
                m.selectSidebar(.category(.needsYou))
                m.setSearchQuery("zzz")
                return m
            },
            WindowShot(name: "window-bell-free-3") { try await c.model(inventory: try c.freeBellInventory()) },
            WindowShot(name: "window-bell-teams-7") {
                try await c.model(inventory: try c.teamsBellInventory(), status: "status-user-agent-signed-in.json",
                                  appAgent: true)
            },
            WindowShot(name: "window-bell-empty") { try await c.model(inventory: try c.freeCalmInventory()) },
            WindowShot(name: "window-bell-catalog") {
                try await c.marketModel(try mixedCatalog(c), open: demoRepo)
            },
            WindowShot(name: "window-action-needed") {
                let m = try await c.model(inventory: try c.freeNeededInventory())
                m.selectSidebar(.category(.needsYou))
                return m
            },
            WindowShot(name: "window-archive") {
                let m = try await c.model(inventory: "inventory-managed.json")
                m.selectSidebar(.category(.archive))
                await m.archiveTask?.value
                return m
            },
            WindowShot(name: "window-catalog") {
                try await c.marketModel(try mixedCatalog(c), open: demoRepo)
            },
            WindowShot(name: "window-welcome") { try await c.model(inventory: nil, status: "status-none.json") },
        ]
    }

    /// Draws the real Settings window (title bar included) off-screen.
    private static func drawSettingsWindow(model: AppModel, pane: SettingsPane, dark: Bool, to file: URL) async throws {
        let settings = SettingsWindow(model: model)
        let window = settings.window
        window.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        window.setFrameOrigin(NSPoint(x: -20000, y: -20000))
        settings.select(pane)
        // The pane reports its height once it has laid out; the window then takes it.
        await settle(0.4)
        try await drawFrame(of: window, to: file)
        window.contentViewController = nil
    }

    private static func drawFrame(of window: NSWindow, to file: URL) async throws {
        await settle(0.3)
        guard let frameView = window.contentView?.superview else { throw CocoaError(.fileWriteUnknown) }
        frameView.layoutSubtreeIfNeeded()
        await settle(0.2)
        guard let rep = frameView.bitmapImageRepForCachingDisplay(in: frameView.bounds) else {
            throw CocoaError(.fileWriteUnknown)
        }
        frameView.cacheDisplay(in: frameView.bounds, to: rep)
        guard let png = rep.representation(using: .png, properties: [:]) else { throw CocoaError(.fileWriteUnknown) }
        try png.write(to: file, options: .atomic)
    }

    private static func drawWindow(model: AppModel, size: CGSize, dark: Bool, to file: URL) async throws {
        let shell = WindowShell()
        let window = shell.window
        let appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        window.appearance = appearance
        shell.install(model: model)
        // Welcome sizes its own window (the shell shrinks it, as in the app); the others are drawn at `size`.
        if model.preferredContentSize == nil {
            window.setFrame(NSRect(x: -20000, y: -20000, width: size.width, height: size.height), display: false)
        } else {
            window.setFrameOrigin(NSPoint(x: -20000, y: -20000))
        }
        await settle(0.3)
        // Nothing makes this window key; the app's own re-fit when it becomes key is run by hand.
        shell.syncChrome()
        await settle(0.1)
        guard let frameView = window.contentView?.superview else { throw CocoaError(.fileWriteUnknown) }
        frameView.layoutSubtreeIfNeeded()
        await settle(0.2)
        guard let rep = frameView.bitmapImageRepForCachingDisplay(in: frameView.bounds) else {
            throw CocoaError(.fileWriteUnknown)
        }
        frameView.cacheDisplay(in: frameView.bounds, to: rep)
        guard let png = rep.representation(using: .png, properties: [:]) else { throw CocoaError(.fileWriteUnknown) }
        try png.write(to: file, options: .atomic)
        window.contentViewController = nil
    }

    private static func settle(_ seconds: TimeInterval) async {
        try? await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
    }

    private static func draw(_ view: AnyView, size fixed: CGSize?, dark: Bool, to file: URL) async throws {
        let appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        var size = fixed ?? CGSize(width: 520, height: 360)
        if fixed == nil {
            let probe = NSHostingView(rootView: view)
            probe.appearance = appearance
            let fit = probe.fittingSize
            size = CGSize(width: max(fit.width, 100), height: max(fit.height, 100))
        }
        let window = NSWindow(
            contentRect: NSRect(origin: .zero, size: size), styleMask: [.titled], backing: .buffered, defer: false)
        window.appearance = appearance
        window.isReleasedWhenClosed = false
        let hosting = NSHostingView(rootView: AnyView(view.frame(width: size.width, height: size.height)))
        hosting.appearance = appearance
        hosting.frame = NSRect(origin: .zero, size: size)
        window.contentView = hosting
        hosting.layoutSubtreeIfNeeded()
        await settle(0.2)
        hosting.layoutSubtreeIfNeeded()
        // The window is titled: a borderless one never paints AppKit tables and lists (rows stay blank). Only the
        // content view is drawn, so the PNG is exactly the asked size.
        guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else {
            throw CocoaError(.fileWriteUnknown)
        }
        hosting.cacheDisplay(in: hosting.bounds, to: rep)
        guard let png = rep.representation(using: .png, properties: [:]) else { throw CocoaError(.fileWriteUnknown) }
        try png.write(to: file, options: .atomic)
        window.contentView = nil
    }

    // MARK: Fixtures and models

    /// `apps/macos/`, found from this source file (the tool runs from a package build).
    private nonisolated static let fixtures: URL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()  // Snapshot
        .deletingLastPathComponent()  // SceneryApp
        .deletingLastPathComponent()  // Sources
        .deletingLastPathComponent()  // apps/macos
        .appendingPathComponent("Fixtures/runner")

    private nonisolated static func fixtureData(_ file: String) throws -> Data {
        let path = file.hasPrefix("/") ? file : fixtures.appendingPathComponent(file).path
        guard let data = FileManager.default.contents(atPath: path) else {
            throw CocoaError(.fileReadNoSuchFile)
        }
        return data
    }

    private nonisolated static func decode<T: Decodable>(_ type: T.Type, _ file: String) throws -> T {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(type, from: fixtureData(file))
    }

    /// The plan report in `planFile` as the app would read it for the catalog in `catalogFile`: the card only
    /// shows a plan whose commit and plugin hash are the catalog entry's, and the recorded files come from
    /// different moments, so the plan takes the catalog's.
    private nonisolated static func alignedPlan(_ planFile: String, to catalogFile: String) throws -> MarketReport {
        let catalog = try decode(MarketReport.self, catalogFile)
        var object = try JSONSerialization.jsonObject(with: fixtureData(planFile)) as? [String: Any] ?? [:]
        if var plan = object["plan"] as? [String: Any], let id = plan["item_id"] as? String,
           let source = catalog.sources.first(where: { $0.items.contains { $0.id == id } }),
           let item = source.items.first(where: { $0.id == id }) {
            plan["commit"] = source.commit
            if let hash = item.contentHash { plan["content_hash"] = hash }
            object["plan"] = plan
        }
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(MarketReport.self, from: JSONSerialization.data(withJSONObject: object))
    }

    private nonisolated static func snapshot(_ file: String) throws -> InventorySnapshot {
        let raw = try fixtureData(file)
        return InventorySnapshot(inventory: try decode(Inventory.self, file), raw: raw)
    }

    /// Answers from fixtures. `later` inventories are handed out after the first, one per scan, the last one repeating.
    private final class FixtureRunner: RunnerClient, @unchecked Sendable {
        let inventoryFile: String
        let localFile: String
        let disableFile: String?
        let later: [String]
        private let lock = NSLock()
        private var scans = 0

        init(inventoryFile: String, localFile: String, disableFile: String? = nil, later: [String] = []) {
            self.inventoryFile = inventoryFile
            self.localFile = localFile
            self.disableFile = disableFile
            self.later = later
        }

        private func nextScan() -> Int {
            lock.lock()
            defer { lock.unlock() }
            scans += 1
            return scans - 1
        }

        func inventory() async throws -> InventorySnapshot {
            let n = nextScan()
            return try SnapshotRenderer.snapshot(n == 0 || later.isEmpty ? inventoryFile : later[min(n - 1, later.count - 1)])
        }
        private func local(_ file: String) throws -> LocalCommandResult {
            LocalCommandResult(report: try SnapshotRenderer.decode(LocalReport.self, file), exitCode: 0)
        }
        func manage(from inventoryFile: URL, selection: ManageSelection, keep: [String]) async throws -> LocalCommandResult { try local(localFile) }
        func disable(_ ids: [String]) async throws -> LocalCommandResult { try local(disableFile ?? localFile) }
        func enable(_ ids: [String]) async throws -> LocalCommandResult { try local(localFile) }
        /// `remove` answers "removed" for exactly the ids it was given (the recorded fixture names one skill).
        var echoRemove = false
        func remove(_ ids: [String]) async throws -> LocalCommandResult {
            guard echoRemove else { return try local(localFile) }
            let recorded = try SnapshotRenderer.decode(LocalReport.self, localFile)
            let message = recorded.results.first?.message ?? ""
            return LocalCommandResult(report: LocalReport(
                schema: 1, command: "remove", presence: recorded.presence,
                results: ids.map { LocalItemResult(id: $0, result: .removed, message: message, candidates: []) },
                setAside: nil), exitCode: 0)
        }
        func restore() async throws -> LocalCommandResult { try local(localFile) }
        func runnerVersion() async -> String? { "2.9.0" }
        func doctor(registry: String?) async throws -> DoctorReport { try SnapshotRenderer.decode(DoctorReport.self, "doctor-signed-in.json") }
        func syncStatus() async throws -> SyncStatusReport { try SnapshotRenderer.decode(SyncStatusReport.self, "sync-status-signed-in.json") }
        func restartRunner() async throws -> RestartResult { try SnapshotRenderer.decode(RestartResult.self, "restart-brew.json") }
        func signOut(registry: String?) async throws -> SignOutResult { try SnapshotRenderer.decode(SignOutResult.self, "sign-out.json") }
        func compareCopy(id: String) async throws -> SyncCompareResult {
            SyncCompareResult(report: try SnapshotRenderer.decode(SyncCompareReport.self, "sync-compare.json"), exitCode: 0)
        }
        /// What `local archive` answers, one file per read, the last repeating.
        var archiveFiles = ["local-archive.json"]
        private var archiveReads = 0
        /// What `local restore-one` answers.
        var restoreOneFile = "local-restore-one.json"
        private func nextArchiveRead() -> Int {
            lock.lock()
            defer { lock.unlock() }
            archiveReads += 1
            return archiveReads - 1
        }
        func archive() async throws -> LocalArchiveReport {
            let n = nextArchiveRead()
            return try SnapshotRenderer.decode(LocalArchiveReport.self, archiveFiles[min(n, archiveFiles.count - 1)])
        }
        func restoreOne(_ ids: [String]) async throws -> LocalCommandResult {
            let r = try SnapshotRenderer.decode(LocalReport.self, restoreOneFile)
            return LocalCommandResult(report: r, exitCode: r.results.contains { $0.result == .nameTaken } ? 3 : 0)
        }
        /// The recorded `--use` report is the user's own skill; `useCatalog` answers as a catalog skill.
        var useCatalog = false
        func useCopy(id: String) async throws -> LocalCommandResult {
            let r = try SnapshotRenderer.decode(LocalReport.self, "sync-use.json")
            return LocalCommandResult(report: LocalReport(schema: r.schema, command: r.command, presence: r.presence,
                                                          results: r.results, setAside: r.setAside,
                                                          own: useCatalog ? false : r.own), exitCode: 0)
        }
    }

    /// Answers every market command with one fixture report (the screens are drawn, never clicked).
    private struct FixtureMarket: MarketClient {
        let file: String
        /// What `market plan` answers; the same file unless a screen needs a different plan.
        var planFile: String? = nil
        /// The plan never answers (the card's loading state).
        var planNeverAnswers = false
        /// What `market install` answers, when it is not `file` (an install that changes the catalog).
        var installFile: String? = nil
        private func answer(_ other: String? = nil) throws -> MarketCommandResult {
            MarketCommandResult(report: try SnapshotRenderer.decode(MarketReport.self, other ?? file), exitCode: 0)
        }
        // After an install the catalog is read again: it then shows what the install left.
        func marketList() async throws -> MarketCommandResult { try answer(installFile) }
        func marketPlan(_ itemID: String) async throws -> MarketCommandResult {
            if planNeverAnswers { try await Task.sleep(nanoseconds: 3_600_000_000_000) }
            guard let planFile else { return try answer() }
            return MarketCommandResult(report: try SnapshotRenderer.alignedPlan(planFile, to: file), exitCode: 0)
        }
        func marketAdd(_ input: String) async throws -> MarketCommandResult { try answer() }
        func marketRefresh(_ sourceID: String) async throws -> MarketCommandResult { try answer() }
        func marketRemove(_ sourceID: String) async throws -> MarketCommandResult { try answer() }
        func marketInstall(_ itemIDs: [String], acceptFindings: Bool) async throws -> MarketCommandResult { try answer(installFile) }
        func marketUpdate(_ itemIDs: [String], acceptFindings: Bool) async throws -> MarketCommandResult { try answer() }
        func marketUninstall(_ itemIDs: [String]) async throws -> MarketCommandResult { try answer() }
    }

    nonisolated static func edited(_ s: RunnerStatus, signIn: SignInState, signedIn: Bool, kind: InstallKind, running: Bool) -> RunnerStatus {
        RunnerStatus(schema: s.schema, presence: s.presence, signedIn: signedIn, user: s.user, org: s.org,
                     registry: s.registry, daemonRunning: running, installKind: kind, mdmManaged: s.mdmManaged,
                     managed: s.managed, lastSync: s.lastSync, backupLocation: s.backupLocation,
                     daemonVersion: s.daemonVersion, signIn: signIn, userName: s.userName)
    }

    private struct FixtureHandover: HandoverClient {
        let statusFile: String
        /// Canned answers for the states that need a runner reply (nothing here runs a real command).
        var installFailure: String?
        var signInWaitsForever = false
        var uninstallOutput: String?
        /// Changes the fixture's answer (a state no recorded fixture has).
        var edit: (@Sendable (RunnerStatus) -> RunnerStatus)?
        private struct Waiting: SignInHandle {
            func wait() async -> Int32 { try? await Task.sleep(nanoseconds: 3_600_000_000_000); return 1 }
            func cancel() {}
        }
        func status() async throws -> RunnerStatus {
            let status = try SnapshotRenderer.decode(RunnerStatus.self, statusFile)
            return edit?(status) ?? status
        }
        func installAgent() async throws -> CommandOutput {
            CommandOutput(exitCode: installFailure == nil ? 0 : 1, terminatedBySignal: false, stdout: Data(),
                          stderr: Data((installFailure ?? "").utf8))
        }
        func signIn() throws -> SignInHandle {
            if signInWaitsForever { return Waiting() }
            throw RunnerError.launchFailed("snapshot")
        }
        func signIn(registry: URL) throws -> SignInHandle { try signIn() }
        func pair(registry: URL, code: String) throws -> PairHandle { throw RunnerError.launchFailed("snapshot") }
        func removeAgentAfterFailedSignIn() async throws -> AgentRemoval {
            AgentRemoval(schema: 1, removed: false, presence: .none, message: "")
        }
        func fullUninstall() async throws -> CommandOutput {
            CommandOutput(exitCode: 0, terminatedBySignal: false, stdout: Data((uninstallOutput ?? "").utf8), stderr: Data())
        }
    }

    @MainActor private final class Context {
        let scratch: URL
        private var counter = 0
        init(scratch: URL) { self.scratch = scratch }

        /// A copy of a fixture where one skill (by id, or the first one Scenery turned off) also has a high finding.
        func inventoryWithFinding(_ fixture: String, id: String?, onlyDisabledSkill: Bool, name: String) throws -> String {
            var object = try JSONSerialization.jsonObject(with: SnapshotRenderer.fixtureData(fixture)) as? [String: Any] ?? [:]
            var items = object["items"] as? [[String: Any]] ?? []
            let index = items.firstIndex { item in
                onlyDisabledSkill ? (item["kind"] as? String == "skill" && item["state"] as? String == "disabled")
                    : item["id"] as? String == id
            }
            if let i = index, var check = items[i]["check"] as? [String: Any] {
                check["status"] = "findings"
                check["worst"] = "high"
                check["findings"] = [[
                    "rule_id": "skill.env_dump", "severity": "high",
                    "message": "serializes the entire process environment",
                    "location": "scripts/sync.sh:12",
                    "remediation": "Remove the code that copies the whole environment. Read only the specific variables the tool needs, by name.",
                ]]
                items[i]["check"] = check
            }
            object["items"] = items
            let file = scratch.appendingPathComponent(name)
            try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
            try JSONSerialization.data(withJSONObject: object).write(to: file)
            return file.path
        }

        /// The scan after a run that added the skills (`fetcher` fails the check and stays on) and left the two
        /// `notes` copies unmanaged, and a disable report (no longer used by the run; kept for the runner fake).
        func adoptedFiles() throws -> (inventory: String, disable: String) {
            var object = try JSONSerialization.jsonObject(with: SnapshotRenderer.fixtureData("inventory-managed.json")) as? [String: Any] ?? [:]
            var items = object["items"] as? [[String: Any]] ?? []
            for i in items.indices {
                if items[i]["id"] as? String == "skill:shared:notes" {
                    items[i]["state"] = "unmanaged"
                    var copy = items[i]
                    copy["id"] = "skill:claude-code:notes"
                    copy["client"] = "claude-code"
                    items.append(copy)
                }
            }
            object["items"] = items
            try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
            let after = scratch.appendingPathComponent("adopted-after.json")
            try JSONSerialization.data(withJSONObject: object).write(to: after)
            let report: [String: Any] = [
                "schema": 1, "command": "disable", "presence": "free_mode",
                "results": [["id": "skill:shared:fetcher", "result": "disabled", "candidates": [String](),
                             "message": "Turned off. No AI client sees it now."]],
            ]
            let off = scratch.appendingPathComponent("adopted-disable.json")
            try JSONSerialization.data(withJSONObject: report).write(to: off)
            return (after.path, off.path)
        }

        /// A market report fixture, optionally changed (`edit` gets the whole JSON object), written to the scratch folder.
        func marketFile(_ base: String, name: String, edit: (inout [String: Any]) -> Void = { _ in }) throws -> String {
            var object = try JSONSerialization.jsonObject(with: SnapshotRenderer.fixtureData(base)) as? [String: Any] ?? [:]
            edit(&object)
            try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
            let file = scratch.appendingPathComponent(name)
            try JSONSerialization.data(withJSONObject: object).write(to: file)
            return file.path
        }

        /// A model with the market report cached (as after a launch), the repository open when `open` is given.
        func marketModel(_ report: String, open: String? = nil, detail: String? = nil,
                         inventory: String = "inventory-market.json", planFile: String? = nil,
                         planNeverAnswers: Bool = false, installFile: String? = nil) async throws -> AppModel {
            let m = try await model(inventory: inventory, marketFile: report, planFile: planFile, planNeverAnswers: planNeverAnswers,
                                    marketInstallFile: installFile)
            if let open { m.showRepository(open) }
            if let detail { m.showCatalogDetail(detail) }
            if !planNeverAnswers { await m.pluginPlanSettled() }
            return m
        }

        /// `inventory-teams.json` with `sync_unavailable` set (the items keep their `sync`): written to the scratch folder.
        func syncUnavailableInventory() throws -> String {
            guard var object = try JSONSerialization.jsonObject(
                with: fixtureData("inventory-teams.json")) as? [String: Any]
            else { throw CocoaError(.fileReadCorruptFile) }
            object["sync_unavailable"] = true
            let file = scratch.appendingPathComponent("teams-sync-unavailable.json")
            try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
            try JSONSerialization.data(withJSONObject: object).write(to: file)
            return file.path
        }

        /// `inventory-teams.json` with the shared copy of notes synced (the user's own when `own`), so the Claude
        /// Code copy is a duplicate of a published skill: written to the scratch folder.
        func duplicateInventory(own: Bool = true) throws -> String {
            guard var object = try JSONSerialization.jsonObject(
                with: fixtureData("inventory-teams.json")) as? [String: Any],
                var items = object["items"] as? [[String: Any]],
                let i = items.firstIndex(where: { $0["id"] as? String == "skill:shared:notes" })
            else { throw CocoaError(.fileReadCorruptFile) }
            items[i]["sync"] = ["state": "synced", "own": own, "skill_id": "sk-notes"]
            items[i]["state"] = "managed"
            object["items"] = items
            let file = scratch.appendingPathComponent("teams-duplicate-\(own).json")
            try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
            try JSONSerialization.data(withJSONObject: object).write(to: file)
            return file.path
        }

        /// Free mode after a run: `fetcher` added and failing (on), `pdf-tools` turned off earlier, the two `notes`
        /// copies differ and wait for a choice: written to the scratch folder.
        func freeNeededInventory() throws -> String {
            let (after, _) = try adoptedFiles()
            var object = try JSONSerialization.jsonObject(with: SnapshotRenderer.fixtureData(after)) as? [String: Any] ?? [:]
            var items = object["items"] as? [[String: Any]] ?? []
            for i in items.indices where items[i]["id"] as? String == "skill:shared:pdf-tools" { items[i]["state"] = "disabled" }
            for i in items.indices where items[i]["id"] as? String == "skill:claude-code:notes" { items[i]["content_hash"] = "other" }
            object["items"] = items
            let file = scratch.appendingPathComponent("free-needed.json")
            try JSONSerialization.data(withJSONObject: object).write(to: file)
            return file.path
        }

        /// `inventory-managed.json` without the failing fetcher: nothing waits on the user.
        func freeCalmInventory() throws -> String {
            var object = try JSONSerialization.jsonObject(with: SnapshotRenderer.fixtureData("inventory-managed.json")) as? [String: Any] ?? [:]
            let items = object["items"] as? [[String: Any]] ?? []
            object["items"] = items.filter { $0["name"] as? String != "fetcher" }
            let file = scratch.appendingPathComponent("free-calm.json")
            try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
            try JSONSerialization.data(withJSONObject: object).write(to: file)
            return file.path
        }

        /// `inventory-teams.json` plus one skill in every sync state, so All tools shows every mark, and one IT
        /// blocked (only in Action needed): written to the scratch folder.
        func teamsMarksInventory() throws -> String {
            guard var object = try JSONSerialization.jsonObject(
                with: fixtureData("inventory-teams.json")) as? [String: Any],
                var items = object["items"] as? [[String: Any]],
                let template = items.first(where: { $0["id"] as? String == "skill:shared:mine" })
            else { throw CocoaError(.fileReadCorruptFile) }
            func skill(_ name: String, _ state: String, reason: String? = nil, itemState: String = "managed") -> [String: Any] {
                var copy = template
                copy["id"] = "skill:shared:\(name)"
                copy["name"] = name
                copy["path"] = "~/.agents/skills/\(name)"
                copy["state"] = itemState
                var sync: [String: Any] = ["state": state, "own": state == "synced", "skill_id": "sk-\(name)"]
                if let reason { sync["reason"] = reason }
                copy["sync"] = sync
                return copy
            }
            items += [skill("release-notes", "not_sent", itemState: "unmanaged"),
                      skill("db-admin", "failed", reason: "scan_rejected"),
                      skill("fetcher", "rejected"),
                      skill("old-deploy", "blocked", reason: "revoked")]
            object["items"] = items
            let file = scratch.appendingPathComponent("teams-marks.json")
            try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
            try JSONSerialization.data(withJSONObject: object).write(to: file)
            return file.path
        }

        /// `freeNeededInventory` with a third waiting tool (pdf-tools found and not added), the bell's "3 waiting".
        func freeBellInventory() throws -> String {
            var object = try JSONSerialization.jsonObject(with: FileManager.default.contents(atPath: try freeNeededInventory()) ?? Data())
                as? [String: Any] ?? [:]
            var items = object["items"] as? [[String: Any]] ?? []
            for i in items.indices where items[i]["id"] as? String == "skill:shared:pdf-tools" { items[i]["state"] = "unmanaged" }
            object["items"] = items
            let file = scratch.appendingPathComponent("free-bell.json")
            try JSONSerialization.data(withJSONObject: object).write(to: file)
            return file.path
        }

        /// `teamsMarksInventory` with five more held skills: seven waiting, so the bell lists five and "Show all 7".
        func teamsBellInventory() throws -> String {
            var object = try JSONSerialization.jsonObject(with: FileManager.default.contents(atPath: try teamsMarksInventory()) ?? Data())
                as? [String: Any] ?? [:]
            var items = object["items"] as? [[String: Any]] ?? []
            guard let template = items.first(where: { $0["id"] as? String == "skill:shared:db-admin" }) else {
                throw CocoaError(.fileReadCorruptFile)
            }
            for (name, reason) in [("release-copy", "scan_rejected"), ("linked", "secrets_detected"), ("mine-2", "secrets_detected"),
                                   ("staging-keys", "secrets_detected"), ("tidy-up", "scan_rejected")] {
                var copy = template
                copy["id"] = "skill:shared:\(name)-held"
                copy["name"] = name
                copy["path"] = "~/.agents/skills/\(name)-held"
                copy["sync"] = ["state": "failed", "own": false, "skill_id": "sk-\(name)", "reason": reason]
                items.append(copy)
            }
            object["items"] = items
            let file = scratch.appendingPathComponent("teams-bell.json")
            try JSONSerialization.data(withJSONObject: object).write(to: file)
            return file.path
        }

        /// The archive report with one removed skill (what the runner lists after a Remove of it): scratch file.
        func archiveWithSkill(_ id: String, name: String) throws -> String {
            let object: [String: Any] = [
                "command": "archive", "presence": "free_mode", "schema": 1,
                "items": [["backup": "~/Library/Application Support/Scenery/restore-backups/TS/adopted/\(name)",
                           "id": id, "kind": "skill", "name": name, "removed_at": "2026-12-02T14:02:00.000000Z"]],
            ]
            try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
            let out = scratch.appendingPathComponent("archive-\(name).json")
            try JSONSerialization.data(withJSONObject: object).write(to: out)
            return out.path
        }

        /// `file` without the items `ids` (what the runner lists after a Remove): written to the scratch folder.
        func inventoryWithout(_ file: String, _ ids: Set<String>) throws -> String {
            guard var object = try JSONSerialization.jsonObject(with: fixtureData(file)) as? [String: Any],
                  let items = object["items"] as? [[String: Any]]
            else { throw CocoaError(.fileReadCorruptFile) }
            object["items"] = items.filter { !ids.contains($0["id"] as? String ?? "") }
            let out = scratch.appendingPathComponent("removed-\(ids.sorted().joined(separator: "+"))-\((file as NSString).lastPathComponent)")
            try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
            try JSONSerialization.data(withJSONObject: object).write(to: out)
            return out.path
        }

        /// A model over fixtures with its own scratch folder. `inventory` nil: no saved scan.
        /// `appAgent`: the enable record says this app installed the runner (its scratch folder only).
        func model(inventory: String? = "inventory-unmanaged.json", local: String = "local-manage-keep.json",
                   status: String? = nil, appAgent: Bool = false, started: Bool = true, disable: String? = nil,
                   later: [String] = [],
                   makeBackups: Bool = false, handover: ((FixtureHandover) -> FixtureHandover)? = nil,
                   marketFile: String? = nil, planFile: String? = nil,
                   planNeverAnswers: Bool = false, useCatalog: Bool = false,
                   archive: [String] = ["local-archive.json"], restoreOne: String = "local-restore-one.json",
                   echoRemove: Bool = false, marketInstallFile: String? = nil) async throws -> AppModel {
            counter += 1
            let folder = AppFolder(url: scratch.appendingPathComponent("m\(counter)", isDirectory: true))
            let scans = ScanStore(folder: folder)
            if let inventory { _ = try scans.save(try SnapshotRenderer.snapshot(inventory)) }
            let home = scratch.appendingPathComponent("home\(counter)", isDirectory: true)
            if makeBackups {
                try FileManager.default.createDirectory(
                    at: home.appendingPathComponent("Library/Application Support/Scenery/restore-backups/TS/adopted"),
                    withIntermediateDirectories: true)
            }
            let records = EnableRecordStore(folder: folder)
            if appAgent { try records.save(EnableRecord(agentExisted: false, completed: true)) }
            let marketStore = MarketStore(folder: folder)
            if let marketFile { try marketStore.save(try SnapshotRenderer.decode(MarketReport.self, marketFile)) }
            let runner = FixtureRunner(inventoryFile: inventory ?? "inventory-unmanaged.json", localFile: local,
                                       disableFile: disable, later: later)
            runner.useCatalog = useCatalog
            runner.archiveFiles = archive
            runner.echoRemove = echoRemove
            runner.restoreOneFile = restoreOne
            let model = AppModel(
                runner: runner,
                scans: scans, appState: AppStateStore(folder: folder),
                appVersion: "2.8.3", machineName: { nil },
                handover: status.map { handover?(FixtureHandover(statusFile: $0)) ?? FixtureHandover(statusFile: $0) },
                bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"), home: home,
                enableRecords: records,
                market: marketFile.map { FixtureMarket(file: $0, planFile: planFile, planNeverAnswers: planNeverAnswers,
                                                       installFile: marketInstallFile) }, marketStore: marketStore)
            if started { await model.start() }
            return model
        }
    }

    private static func inventory(_ file: String) throws -> Inventory { try decode(Inventory.self, file) }

    /// A `sync compare` report with a longer SKILL.md, built from the fixture's shape.
    private static func longCompare(extraCopy: Bool = false, onlyInOne: Bool = false) throws -> SyncCompareReport {
        let published = (1...40).map { "Line \($0) of the published copy.\n" }.joined()
        var mine = published.replacingOccurrences(of: "Line 4 of", with: "Line four of")
            .replacingOccurrences(of: "Line 30 of the published copy.\n", with: "A new line 30.\r\nAnd one more.\n")
        mine.removeLast()
        func side(_ text: String?, kind: String = "file", target: String? = nil) -> [String: Any] {
            ["kind": kind, "size": text?.utf8.count ?? 0, "sha256": "x", "exec": false,
             "text": text ?? NSNull(), "target": target ?? NSNull()]
        }
        func file(_ path: String, _ status: String, here: [String: Any]?, other: [String: Any]?) -> [String: Any] {
            ["path": path, "status": status, "binary_or_large": false, "truncated": false,
             "here": here ?? NSNull(), "other": other ?? NSNull()]
        }
        var against: [[String: Any]] = [["id": "skill:shared:notes", "path": "~/.agents/skills/notes", "published": true,
                         "own": true,
                         "files": [
                            file("SKILL.md", "changed", here: side(mine), other: side(published)),
                            file("scripts/run.sh", "changed", here: side(nil, kind: "symlink", target: "~/bin/run.sh"),
                                 other: side("#!/bin/sh\n")),
                            file("notes/old.md", "only_other", here: nil, other: side("Old notes.\n")),
                            file("a.md", "same", here: side("a"), other: side("a")),
                            file("b.md", "same", here: side("b"), other: side("b")),
                         ]]]
        if onlyInOne {
            against[0]["files"] = [
                file("extra.md", "only_here", here: side("Extra notes.\nA second line.\n"), other: nil),
                file("notes/old.md", "only_other", here: nil, other: side("Old notes.\n")),
                file("SKILL.md", "changed", here: side(mine), other: side(published)),
            ]
        }
        if extraCopy {
            against.append(["id": "skill:cursor:notes", "path": "~/.cursor/skills/notes", "published": false, "own": NSNull(),
                            "files": [file("SKILL.md", "changed", here: side(mine), other: side("A third copy.\n"))]])
        }
        let object: [String: Any] = [
            "schema": 1, "command": "sync_compare", "presence": "full_runner", "id": "skill:claude-code:notes",
            "result": "compared", "message": "The copies differ.", "name": "notes", "truncated": false,
            "here": ["id": "skill:claude-code:notes", "path": "~/.claude/skills/notes"],
            "against": against]
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(SyncCompareReport.self, from: JSONSerialization.data(withJSONObject: object))
    }

    /// The client name a snapshot copy id stands for.
    private static func clientLabel(_ id: String) -> String? {
        let client = id.split(separator: ":").dropFirst().first.map(String.init) ?? id
        return ResultsSections.clientTitle(client)
    }

    private static func conflictSheet(_ candidates: [String], _ inventory: Inventory, diff: CopyDiffState) -> CopyChoiceSheet {
        CopyChoiceSheet(
            title: Copy.format(.chooseCopyTitle, ActionSummarizer.displayName(candidates.first ?? "")),
            text: Copy.text(candidates.count > 2 ? .chooseCopyBodyMany : .chooseCopyBody),
            options: CopyChoiceSheet.options(for: ConflictGroup(candidates: candidates), inventory: inventory),
            mode: .choose(onKeep: { _ in }, onCancel: {}), onShow: { _ in }, diff: diff)
    }

    private static func chooseSheet(_ choice: ChooseCopyPresentation, diff: CopyDiffState) -> CopyChoiceSheet {
        CopyChoiceSheet(
            title: Copy.format(.chooseCopyTitle, choice.name),
            text: Copy.text(choice.hasSeveralOthers ? .chooseCopyBodyMany : .chooseCopyBody),
            options: CopyChoiceSheet.options(for: choice),
            mode: .choose(onKeep: { _ in }, onCancel: {}), onShow: { _ in }, diff: diff)
    }

    private static func compareSheet(_ p: ComparePresentation) -> CopyChoiceSheet {
        CopyChoiceSheet(
            title: Copy.format(.compareTitle, p.name), text: Copy.text(.compareBody),
            options: CopyChoiceSheet.options(for: p, label: { Self.clientLabel($0) }),
            mode: .compare(canUse: p.canUse, canRemove: p.canRemoveDuplicate, onUse: {}, onRemove: {}, onDone: {}),
            onShow: { _ in },
            diff: p.copyDiff(label: { Self.clientLabel($0) }).map { .ready($0) } ?? .unavailable)
    }

    private static func sheet<V: View>(_ v: V) -> AnyView {
        AnyView(v)
    }

    private nonisolated static let demoRepo = "scenery-fixtures/market-demo"
    private nonisolated static func item(_ kind: String, _ path: String) -> String { "market:\(demoRepo):\(kind):\(path)" }

    /// The demo repository with one skill in each state: failing, installed, update, not supported, name in use,
    /// a skill inside a plugin, and a plugin. A second repository too when `second`.
    private static func mixedCatalog(_ c: Context, second: Bool = false, truncated: Bool = false) throws -> String {
        try c.marketFile("market-add.json", name: "market-mixed-\(second)-\(truncated).json") { object in
            var sources = object["sources"] as? [[String: Any]] ?? []
            var items = sources[0]["items"] as? [[String: Any]] ?? []
            guard let template = items.first(where: { $0["name"] as? String == "notes" }) else { return }
            func extra(_ name: String, _ description: String, state: String, reason: String? = nil) -> [String: Any] {
                var copy = template
                copy["id"] = item("skill", "skills/\(name)")
                copy["name"] = name
                copy["install_name"] = name
                copy["path"] = "skills/\(name)"
                copy["description"] = description
                copy["state"] = state
                copy["reason"] = reason ?? NSNull()
                return copy
            }
            items.append(extra("changelog", "Writes a changelog entry from the commits since the last tag.", state: "installed"))
            items.append(extra("release-notes", "Turns merged pull requests into release notes, grouped by area.", state: "update_available"))
            items.append(extra("legacy-importer", "Imports old documents through a linked folder of templates.", state: "not_supported", reason: "has_symlink"))
            if let i = items.firstIndex(where: { $0["name"] as? String == "notes" }) {
                items[i]["description"] = "Keeps meeting notes in a dated folder and links them to the calendar."
            }
            sources[0]["items"] = items
            if truncated { sources[0]["truncated"] = true; sources[0]["skills_found"] = 1432 }
            if second {
                var other = sources[0]
                other["id"] = "acme-labs/agent-skills"
                other["url"] = "https://github.com/acme-labs/agent-skills"
                other["commit"] = "89abcdef0123456789abcdef0123456789abcdef"
                other["items"] = Array(items.prefix(2)).map { var i = $0; i["id"] = (i["id"] as? String ?? "").replacingOccurrences(of: demoRepo, with: "acme-labs/agent-skills"); i["plugins"] = [String](); return i }
                sources.append(other)
            }
            object["sources"] = sources
        }
    }

    private static func marketScenarios(_ c: Context, _ root: @escaping (AppModel) -> AnyView) -> [Scenario] {
        let fetcher = item("skill", "skills/fetcher")
        return [
            Scenario(name: "results-no-repository") {
                let none = try c.marketFile("market-list-empty.json", name: "market-none.json")
                return root(try await c.marketModel(none))
            },
            Scenario(name: "market-catalog") {
                root(try await c.marketModel(try mixedCatalog(c), open: demoRepo))
            },
            Scenario(name: "market-catalog-selected") {
                let m = try await c.marketModel(try mixedCatalog(c), open: demoRepo)
                m.marketSelection = [fetcher, item("skill", "skills/release-notes")]
                return root(m)
            },
            Scenario(name: "market-catalog-truncated") {
                root(try await c.marketModel(try mixedCatalog(c, truncated: true), open: demoRepo))
            },
            Scenario(name: "market-catalog-empty") {
                let empty = try c.marketFile("market-add.json", name: "market-empty.json") { object in
                    var sources = object["sources"] as? [[String: Any]] ?? []
                    sources[0]["items"] = [[String: Any]]()
                    object["sources"] = sources
                }
                return root(try await c.marketModel(empty, open: demoRepo))
            },
            Scenario(name: "market-detail-skill-flagged") {
                root(try await c.marketModel(try mixedCatalog(c), open: demoRepo, detail: fetcher))
            },
            Scenario(name: "market-detail-plugin") {
                let plugin = try c.marketFile("market-add.json", name: "market-plugin.json") { object in
                    var sources = object["sources"] as? [[String: Any]] ?? []
                    var items = sources[0]["items"] as? [[String: Any]] ?? []
                    if let i = items.firstIndex(where: { $0["kind"] as? String == "plugin" && $0["name"] as? String == "writing" }) {
                        items[i]["mcp_servers"] = ["docs-search"]
                        items[i]["contents"] = ["commands": 2, "agents": 1, "skills": 1, "hooks": 0, "mcp_servers": 1]
                    }
                    sources[0]["items"] = items
                    object["sources"] = sources
                }
                // The page as it is once its plan has loaded (the recorded plan of the same plugin).
                return root(try await c.marketModel(plugin, open: demoRepo, detail: item("plugin", "writing"),
                                                    planFile: "market-plan.json"))
            },
            Scenario(name: "market-detail-plugin-card", tall: true) {
                root(try await c.marketModel("market-plan.json", open: demoRepo, detail: item("plugin", "writing")))
            },
            Scenario(name: "market-detail-plugin-card-parts", tall: true) {
                root(try await c.marketModel("market-plan-parts.json", open: demoRepo, detail: item("plugin", "writing")))
            },
            Scenario(name: "market-detail-plugin-card-hooks", tall: true) {
                root(try await c.marketModel("market-plan-hooks.json", open: demoRepo, detail: item("plugin", "hooky")))
            },
            Scenario(name: "market-detail-plugin-card-config", tall: true) {
                root(try await c.marketModel("market-plan-config.json", open: demoRepo, detail: item("plugin", "hooky")))
            },
            Scenario(name: "market-detail-plugin-card-loading", tall: true) {
                root(try await c.marketModel("market-plan.json", open: demoRepo, detail: item("plugin", "writing"), planNeverAnswers: true))
            },
            Scenario(name: "market-detail-plugin-card-error", tall: true) {
                // The runner answered with a refusal and no plan.
                root(try await c.marketModel("market-plan.json", open: demoRepo, detail: item("plugin", "writing"),
                                             planFile: "market-add-not-found.json"))
            },
            Scenario(name: "market-detail-plugin-card-findings", tall: true) {
                // The recorded hooks plan, with the findings the recorded `risky` plugin has on its check.
                let risky = item("plugin", "risky")
                let file = try c.marketFile("market-plan-hooks.json", name: "market-plan-findings.json") { object in
                    var sources = object["sources"] as? [[String: Any]] ?? []
                    var items = sources[0]["items"] as? [[String: Any]] ?? []
                    let check = items.first { $0["id"] as? String == risky }?["check"]
                    if let i = items.firstIndex(where: { $0["id"] as? String == item("plugin", "hooky") }), let check {
                        items[i]["check"] = check
                    }
                    sources[0]["items"] = items
                    object["sources"] = sources
                    var plan = object["plan"] as? [String: Any] ?? [:]
                    if let check { plan["check"] = check }
                    object["plan"] = plan
                }
                return root(try await c.marketModel(file, open: demoRepo, detail: item("plugin", "hooky")))
            },
            Scenario(name: "market-detail-plugin-results", tall: true) {
                let m = try await c.marketModel("market-install-plugin.json", open: demoRepo, detail: item("plugin", "writing"),
                                                inventory: "inventory-market-plugin.json", planFile: "market-plan-installed.json")
                await m.runPluginCardAction(.install)
                return root(m)
            },
            Scenario(name: "market-detail-plugin-card-many-parts", tall: true) {
                // The parts plan with 12 more commands for Codex (a copy in the scratch folder; the fixture is untouched).
                let file = try c.marketFile("market-plan-parts.json", name: "market-plan-many-parts.json") { object in
                    guard var plan = object["plan"] as? [String: Any], var clients = plan["clients"] as? [[String: Any]],
                          let i = clients.firstIndex(where: { $0["client"] as? String == "codex" }),
                          var parts = clients[i]["parts"] as? [[String: Any]],
                          let command = parts.first(where: { $0["kind"] as? String == "command" }) else { return }
                    for n in 1...12 {
                        var more = command
                        more["name"] = "command-\(n)"
                        more["path"] = "~/.agents/skills/writing-command-\(n)"
                        parts.append(more)
                    }
                    clients[i]["parts"] = parts
                    plan["clients"] = clients
                    object["plan"] = plan
                }
                return root(try await c.marketModel(file, open: demoRepo, detail: item("plugin", "writing")))
            },
            Scenario(name: "market-detail-plugin-results-parts", tall: true) {
                let m = try await c.marketModel("market-install-plugin-parts.json", open: demoRepo, detail: item("plugin", "writing"),
                                                inventory: "inventory-market-plugin-parts.json", planFile: "market-plan-parts.json")
                await m.runPluginCardAction(.install)
                return root(m)
            },
            Scenario(name: "market-detail-plugin-results-config", tall: true) {
                let m = try await c.marketModel("market-install-plugin-config.json", open: demoRepo, detail: item("plugin", "hooky"),
                                                inventory: "inventory-market-plugin-config.json", planFile: "market-plan-config.json")
                await m.runPluginCardAction(.install)
                return root(m)
            },
            Scenario(name: "market-detail-plugin-blocked", tall: true) {
                root(try await c.marketModel("market-plan-blocked.json", open: demoRepo, detail: item("plugin", "hooky")))
            },
            Scenario(name: "market-detail-plugin-update", tall: true) {
                root(try await c.marketModel("market-list-plugin-update.json", open: demoRepo, detail: item("plugin", "writing"),
                                             inventory: "inventory-market-plugin.json", planFile: "market-plan-installed.json"))
            },
            Scenario(name: "market-detail-skill-part-of-plugin") {
                // A skill that came with an installed plugin is managed there: its page says so and links back.
                root(try await c.marketModel("market-list-plugin-update.json", open: demoRepo,
                                             detail: item("skill", "plugins/writing/skills/proofread"),
                                             inventory: "inventory-market-plugin.json"))
            },
            Scenario(name: "market-detail-plugin-finish", tall: true) {
                // Codex showed up after the install: Finish install adds the plugin's skills there.
                let plan = try c.marketFile("market-plan-installed.json", name: "market-plan-finish.json") { object in
                    var plan = object["plan"] as? [String: Any] ?? [:]
                    var clients = plan["clients"] as? [[String: Any]] ?? []
                    // Codex has no copy yet, so it would get the skills; Cursor is not on this Mac.
                    for i in clients.indices {
                        switch clients[i]["client"] as? String {
                        case "codex":
                            clients[i]["installed"] = false
                            clients[i]["summary"] = "skills_only"
                        case "cursor":
                            clients[i]["present"] = false
                            clients[i]["delivery"] = "none"
                            clients[i]["summary"] = "not_on_this_mac"
                        default: break
                        }
                    }
                    plan["clients"] = clients
                    object["plan"] = plan
                }
                return root(try await c.marketModel("market-list-missing-clients.json", open: demoRepo,
                                                    detail: item("plugin", "writing"), inventory: "inventory-market-plugin.json",
                                                    planFile: plan))
            },
            Scenario(name: "detail-installed-market-plugin", tall: true) {
                let m = try await c.model(inventory: "inventory-market-plugin.json", marketFile: "market-install-plugin.json")
                m.showDetail("plugin:shared:writing@scn-scenery-fixtures-market-demo-ed267e170282")
                return root(m)
            },
            Scenario(name: "detail-installed-market-plugin-parts", tall: true) {
                let m = try await c.model(inventory: "inventory-market-plugin-parts.json", marketFile: "market-install-plugin-parts.json")
                m.showDetail("plugin:shared:writing@scn-scenery-fixtures-market-demo-ed267e170282")
                return root(m)
            },
            Scenario(name: "detail-installed-market-plugin-config", tall: true) {
                let m = try await c.model(inventory: "inventory-market-plugin-config.json", marketFile: "market-install-plugin-config.json")
                m.showDetail("plugin:shared:hooky@scn-scenery-fixtures-market-demo-ed267e170282")
                return root(m)
            },
            Scenario(name: "detail-installed-market-plugin-off-update", tall: true) {
                // A plugin turned off while an update waits: the page says to enable it first and offers no Update.
                let off = try c.marketFile("inventory-market-plugin.json", name: "inventory-plugin-off.json") { object in
                    var items = object["items"] as? [[String: Any]] ?? []
                    if let i = items.firstIndex(where: { $0["kind"] as? String == "plugin" }) {
                        items[i]["state"] = "disabled"
                        items[i]["enabled"] = false
                        object["items"] = items
                    }
                }
                let m = try await c.model(inventory: off, marketFile: "market-list-plugin-update.json")
                m.showDetail("plugin:shared:writing@scn-scenery-fixtures-market-demo-ed267e170282")
                return root(m)
            },
            Scenario(name: "market-detail-plugin-off-update", tall: true) {
                let list = try c.marketFile("market-list-plugin-update.json", name: "market-plugin-off.json") { object in
                    var sources = object["sources"] as? [[String: Any]] ?? []
                    for si in sources.indices {
                        var items = sources[si]["items"] as? [[String: Any]] ?? []
                        for i in items.indices where items[i]["kind"] as? String == "plugin" && items[i]["installed"] is [String: Any] {
                            var installed = items[i]["installed"] as? [String: Any] ?? [:]
                            installed["state"] = "disabled"
                            items[i]["installed"] = installed
                        }
                        sources[si]["items"] = items
                    }
                    object["sources"] = sources
                }
                return root(try await c.marketModel(list, open: demoRepo, detail: item("plugin", "writing"),
                                                    inventory: "inventory-market-plugin.json",
                                                    planFile: "market-plan-installed.json"))
            },
            Scenario(name: "detail-installed-market-plugin-update", tall: true) {
                let m = try await c.model(inventory: "inventory-market-plugin.json", marketFile: "market-list-plugin-update.json")
                m.showDetail("plugin:shared:writing@scn-scenery-fixtures-market-demo-ed267e170282")
                return root(m)
            },
            Scenario(name: "results-market-plugin-row", tall: true) {
                root(try await c.model(inventory: "inventory-market-plugin-accepted.json", marketFile: "market-list-plugin-update.json"))
            },
            Scenario(name: "market-detail-installed-update") {
                root(try await c.marketModel("market-refresh.json", open: demoRepo, detail: item("skill", "plugins/writing/skills/proofread")))
            },
            Scenario(name: "detail-installed-from-market") {
                let m = try await c.model(inventory: "inventory-market.json", marketFile: "market-add.json")
                m.showDetail("skill:shared:fetcher")
                return root(m)
            },
            Scenario(name: "sheet-pair-again", fit: true) {
                sheet(PairAgainSheet(progress: false, error: nil, onOpenPortal: {}, onPair: { _ in }, onCancel: {}))
            },
            Scenario(name: "sheet-pair-again-progress", fit: true) {
                sheet(PairAgainSheet(initialCode: "SCN-7X4K-9M2P", progress: true, error: nil, onOpenPortal: {},
                                     onPair: { _ in }, onCancel: {}))
            },
            Scenario(name: "sheet-pair-again-failed", fit: true) {
                sheet(PairAgainSheet(initialCode: "SCN-7X4K-9M2Q", progress: false,
                                     error: "Pairing code not found. Make sure you copied it correctly from the portal.",
                                     onOpenPortal: {}, onPair: { _ in }, onCancel: {}))
            },
            Scenario(name: "sheet-add-repository", fit: true) {
                sheet(AddRepositorySheet(progress: nil, error: nil, onAdd: { _ in }, onCancel: {}))
            },
            Scenario(name: "sheet-add-repository-one-linked", fit: true) {
                sheet(AddRepositorySheet(linkedIds: ["Anthropics/Skills"], progress: nil, error: nil, onAdd: { _ in }, onCancel: {}))
            },
            Scenario(name: "sheet-add-repository-progress", fit: true) {
                sheet(AddRepositorySheet(initialText: "acme-labs/agent-skills", progress: Copy.format(.addRepositoryProgress, "acme-labs/agent-skills"),
                                         error: nil, onAdd: { _ in }, onCancel: {}))
            },
            Scenario(name: "sheet-add-repository-error", fit: true) {
                sheet(AddRepositorySheet(initialText: "acme-labs/private-skills", progress: nil,
                                         error: "Repository not found, or it is private. Only public GitHub repositories work in the free version.",
                                         onAdd: { _ in }, onCancel: {}))
            },
            Scenario(name: "sheet-install-findings", fit: true) {
                let report = try decode(MarketReport.self, "market-install-findings.json")
                let items = report.sources.flatMap(\.items).filter { $0.id == fetcher }
                return sheet(InstallFindingsSheet(items: items, onInstall: {}, onCancel: {}))
            },
            Scenario(name: "market-catalog-install-undo") {
                // Install acts at once (it can be undone): the row's state cell reads Undo.
                let m = try await c.marketModel("market-add.json", open: demoRepo, installFile: "market-install.json")
                await m.install([item("skill", "plugins/writing/skills/proofread")])
                return root(m)
            },
            Scenario(name: "market-detail-install-undo") {
                let proofread = item("skill", "plugins/writing/skills/proofread")
                let m = try await c.marketModel("market-add.json", open: demoRepo, installFile: "market-install.json")
                m.showCatalogDetail(proofread)
                await m.install([proofread])
                return root(m)
            },
            Scenario(name: "market-detail-plugin-install-undo", tall: true) {
                let m = try await c.marketModel("market-add.json", open: demoRepo, detail: item("plugin", "writing"),
                                                planFile: "market-plan.json", installFile: "market-install-plugin.json")
                await m.installPlugin(item("plugin", "writing"))
                return root(m)
            },
            Scenario(name: "sheet-confirm-uninstall", fit: true) {
                let m = try await c.marketModel("market-install.json")
                guard let confirmation = m.confirmation(for: .marketUninstallConfirm([item("skill", "plugins/writing/skills/proofread")]))
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(ConfirmationSheet(confirmation: confirmation, onAnswer: { _ in }))
            },
            Scenario(name: "sheet-confirm-update", fit: true) {
                let m = try await c.marketModel("market-install.json")
                let r = MarketUpdateRequest(install: [], update: [item("skill", "plugins/writing/skills/proofread")],
                                            fromSelection: false)
                guard let confirmation = m.confirmation(for: .marketUpdateConfirm(r)) else { throw CocoaError(.fileReadUnknown) }
                return sheet(ConfirmationSheet(confirmation: confirmation, onAnswer: { _ in }))
            },
            Scenario(name: "sheet-confirm-remove-repository", fit: true) {
                let m = try await c.marketModel("market-add.json")
                guard let confirmation = m.confirmation(for: .removeRepositoryConfirm(demoRepo)) else { throw CocoaError(.fileReadUnknown) }
                return sheet(ConfirmationSheet(confirmation: confirmation, onAnswer: { _ in }))
            },
        ]
    }

    private static func scenarios(_ c: Context) -> [Scenario] {
        func root(_ model: AppModel) -> AnyView { AnyView(ShellPreview(model: model)) }
        /// One Settings pane at the window's width and its own fitting height (the window's content, as it draws it).
        func settingsPane(_ model: AppModel, _ pane: SettingsPane) -> AnyView {
            AnyView(SettingsPaneBody(model: model, pane: pane)
                .padding(.horizontal, SettingsPageMetric.horizontal)
                .padding(.top, SettingsPageMetric.top)
                .padding(.bottom, SettingsPageMetric.bottom)
                .frame(width: SettingsWindow.width, alignment: .topLeading)
                .background(Theme.page))
        }
        return marketScenarios(c, root) + [
            Scenario(name: "sidebar-counts", fit: true) {
                // One-, two- and three-digit counts, a long repository name: nothing clips.
                let items: [(SidebarItem, Int?)] = [
                    (.category(.all), 128), (.category(.skills), 100),
                    (.category(.mcp), 7), (.category(.plugins), 0), (.separator, nil),
                    (.category(.archive), nil), (.sectionHeader("Marketplace"), nil),
                    (.repository(id: "scenery-fixtures/a-very-long-repository-name-here"), 1234), (.addRepository, nil),
                ]
                let rows = items.map { item, count in
                    SidebarRowData(item: item, title: SidebarItems.title(item), symbol: SidebarItems.symbol(item),
                                   count: count, tooltip: nil, accessibilityLabel: SidebarItems.title(item))
                }
                return AnyView(SidebarList(rows: rows, selected: .category(.all), onSelect: { _ in }, menu: { _ in [] },
                                           opaque: true).frame(width: WindowShell.sidebarWidth, height: 420))
            },
            // The bell popover's content (an NSPopover does not draw off-screen): free with 3 waiting, Teams with 7
            // (five rows and "Show all 7"), and nothing waiting.
            Scenario(name: "bell-popover-free-3", fit: true) {
                AnyView(BellPopoverSnapshot(model: try await c.model(inventory: try c.freeBellInventory())))
            },
            Scenario(name: "bell-popover-teams-7", fit: true) {
                AnyView(BellPopoverSnapshot(model: try await c.model(
                    inventory: try c.teamsBellInventory(), status: "status-user-agent-signed-in.json", appAgent: true)))
            },
            Scenario(name: "bell-popover-empty", fit: true) {
                AnyView(BellPopoverSnapshot(model: try await c.model(inventory: try c.freeCalmInventory())))
            },
            Scenario(name: "components", fit: true) { AnyView(ComponentsGallery()) },
            Scenario(name: "welcome", size: CGSize(width: 600, height: 396)) { root(try await c.model(inventory: nil, status: "status-none.json")) },
            Scenario(name: "results-unmanaged") { root(try await c.model()) },
            Scenario(name: "results-free-marks") {
                // Free All tools after a run: the failing skill (critical), one turned off earlier (warning), the MCP lock.
                root(try await c.model(inventory: try c.freeNeededInventory()))
            },
            Scenario(name: "results-free-action-needed") {
                // Free Action needed: a finding, a tool turned off earlier, copies that differ.
                let m = try await c.model(inventory: try c.freeNeededInventory())
                m.selectSidebar(.category(.needsYou))
                return root(m)
            },
            Scenario(name: "results-free-action-needed-empty") {
                // Nothing waits: one quiet centred line.
                let m = try await c.model(inventory: try c.freeCalmInventory())
                m.selectSidebar(.category(.needsYou))
                return root(m)
            },
            Scenario(name: "detail-free-turned-off-earlier") {
                let m = try await c.model(inventory: "inventory-disabled.json")
                m.showDetail("skill:shared:pdf-tools")
                return root(m)
            },
            Scenario(name: "results-adopted") {
                // Get started on a Mac with skills: manage (the failing one stays on), one pair of copies left to choose.
                let (after, off) = try c.adoptedFiles()
                let m = try await c.model(inventory: nil, local: "local-manage-conflict.json", disable: off,
                                          later: ["inventory-managed.json", after], makeBackups: true)
                await m.adoptAll()
                return root(m)
            },
            Scenario(name: "settings-free-general", fit: true) {
                // The Settings window after the same run (with Connect on offer, as on a Mac with no full runner).
                let (after, off) = try c.adoptedFiles()
                let m = try await c.model(inventory: nil, local: "local-manage-conflict.json", status: "status-none.json",
                                          disable: off, later: ["inventory-managed.json", after], makeBackups: true)
                await m.adoptAll()
                await m.settingsDidOpen()
                return settingsPane(m, .general)
            },
            Scenario(name: "settings-free-teams", fit: true) {
                let m = try await c.model(inventory: "inventory-managed.json", status: "status-none.json")
                await m.settingsDidOpen()
                return settingsPane(m, .teamsOffer)
            },
            Scenario(name: "results-mcp-lock") {
                let m = try await c.model(inventory: "inventory-managed.json")
                m.selectSidebar(.category(.mcp))
                return root(m)
            },
            Scenario(name: "detail-free-mcp") {
                // Free mode, an MCP server: the lock, "Teams feature" and one note; the lock is the only action.
                let m = try await c.model(inventory: "inventory-managed.json")
                m.showDetail("mcp:claude-code:github")
                return root(m)
            },
            Scenario(name: "detail-free-claude-plugin") {
                // Free mode, a plugin Claude Code installed itself: no Remove, and a note says why.
                let m = try await c.model(inventory: "inventory-managed.json")
                m.showDetail("plugin:claude-code:acme-toolkit@acme")
                return root(m)
            },
            Scenario(name: "detail-managed-note") {
                let m = try await c.model(inventory: "inventory-managed.json")
                m.showDetail("skill:shared:pdf-tools")
                return root(m)
            },
            Scenario(name: "results-managed") { root(try await c.model(inventory: "inventory-managed.json")) },
            Scenario(name: "results-removed") {
                // Free mode, after Remove of a managed skill (no confirmation: it can be undone): the row stays in
                // its place, muted, reads Removed and offers Undo.
                let after = try c.inventoryWithout("inventory-managed.json", ["skill:shared:notes"])
                let m = try await c.model(inventory: "inventory-managed.json", local: "local-remove.json",
                                          later: [after], echoRemove: true)
                await m.scan()
                await m.requestRemove(["skill:shared:notes"])
                return root(m)
            },
            Scenario(name: "archive-free") {
                // The Archive in free mode: one removed skill with Add back.
                let m = try await c.model(inventory: "inventory-managed.json")
                m.selectSidebar(.category(.archive))
                await m.archiveTask?.value
                return root(m)
            },
            Scenario(name: "archive-empty") {
                let m = try await c.model(inventory: "inventory-managed.json", archive: ["local-archive-empty.json"])
                m.selectSidebar(.category(.archive))
                await m.archiveTask?.value
                return root(m)
            },
            Scenario(name: "archive-added-back") {
                // After Add back (free mode, it can be undone): the row stays, reads Added back and offers Undo.
                let m = try await c.model(inventory: "inventory-managed.json",
                                          archive: ["local-archive.json", "local-archive-empty.json"])
                m.selectSidebar(.category(.archive))
                await m.archiveTask?.value
                await m.addBack("skill:shared:notes")
                return root(m)
            },
            Scenario(name: "archive-name-taken") {
                // Add back refused because the name is in use: the runner's words, nothing changed.
                let m = try await c.model(inventory: "inventory-managed.json",
                                          restoreOne: "local-restore-one-name-taken.json")
                m.selectSidebar(.category(.archive))
                await m.archiveTask?.value
                await m.addBack("skill:shared:notes")
                return root(m)
            },
            Scenario(name: "archive-teams") {
                // Teams mode: the line about skills in the portal, then the list.
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.setSyncAttention(try SnapshotRenderer.decode(SyncAttentionReport.self, "sync-attention.json").items)
                m.selectSidebar(.category(.archive))
                await m.archiveTask?.value
                return root(m)
            },
            Scenario(name: "results-removed-market") {
                // Free mode, after Remove of a skill installed from the Marketplace: it is installed again from there.
                let after = try c.inventoryWithout("inventory-market.json", ["skill:shared:proofread"])
                let m = try await c.model(inventory: "inventory-market.json", local: "local-remove.json", later: [after])
                await m.scan()
                await m.requestRemove(["skill:shared:proofread"])
                await m.confirmPendingRemove()
                return root(m)
            },
            Scenario(name: "results-selected") {
                let m = try await c.model()
                m.selection = ["skill:claude-code:fetcher", "skill:claude-code:notes"]
                return root(m)
            },
            Scenario(name: "results-selected-managed") {
                let m = try await c.model(inventory: "inventory-managed.json")
                m.selection = ["skill:shared:notes", "skill:shared:pdf-tools"]
                return root(m)
            },
            Scenario(name: "results-all-selected") {
                let m = try await c.model()
                m.selectAllRows()
                return root(m)
            },
            Scenario(name: "results-free-selected") {
                // Free All tools with notes and pdf-tools selected: one teal band, joined.
                let m = try await c.model(inventory: try c.freeNeededInventory())
                m.selection = ["skill:claude-code:notes", "skill:shared:pdf-tools"]
                return root(m)
            },
            Scenario(name: "results-free-removed") {
                // Free All tools after Remove of fetcher: the row stays in its place, muted, Removed, with Undo.
                let needed = try c.freeNeededInventory()
                let after = try c.inventoryWithout(needed, ["skill:shared:fetcher"])
                let m = try await c.model(inventory: needed, local: "local-remove.json", later: [after],
                                          archive: [try c.archiveWithSkill("skill:shared:fetcher", name: "fetcher")],
                                          echoRemove: true)
                await m.scan()
                await m.requestRemove(["skill:shared:fetcher"])
                return root(m)
            },
            Scenario(name: "results-free-context-menu") {
                // Menus do not render off-screen: the table with the right-click menu drawn by hand beside it.
                let m = try await c.model(inventory: try c.freeNeededInventory())
                m.selection = ["skill:shared:fetcher"]
                let entries = m.menuEntries(for: ["skill:shared:fetcher"])
                return AnyView(HStack(alignment: .top, spacing: 16) {
                    ShellPreview(model: m)
                    DrawnMenu(entries: entries).padding(.top, 120).padding(.trailing, 16)
                })
            },
            Scenario(name: "detail-flagged") {
                let m = try await c.model()
                m.showDetail("skill:claude-code:fetcher")
                return root(m)
            },
            Scenario(name: "detail-flagged-managed") {
                let m = try await c.model(inventory: "inventory-managed.json")
                m.showDetail("skill:shared:fetcher")
                return root(m)
            },
            Scenario(name: "detail-no-findings") {
                let m = try await c.model(inventory: "inventory-managed.json")
                m.showDetail("skill:shared:notes")
                return root(m)
            },
            Scenario(name: "detail-not-checked") {
                var object = try JSONSerialization.jsonObject(with: fixtureData("inventory-unmanaged.json")) as? [String: Any] ?? [:]
                var items = object["items"] as? [[String: Any]] ?? []
                if let i = items.firstIndex(where: { $0["id"] as? String == "skill:claude-code:pdf-tools" }),
                   var check = items[i]["check"] as? [String: Any] {
                    check["status"] = "not_checked"
                    check["findings"] = [[String: Any]]()
                    items[i]["check"] = check
                }
                object["items"] = items
                let file = c.scratch.appendingPathComponent("not-checked.json")
                try FileManager.default.createDirectory(at: c.scratch, withIntermediateDirectories: true)
                try JSONSerialization.data(withJSONObject: object).write(to: file)
                let m = try await c.model(inventory: file.path)
                m.showDetail("skill:claude-code:pdf-tools")
                return root(m)
            },
            Scenario(name: "results-failing-disabled") {
                // A skill turned off earlier that also failed the check: its alert mark, a plain name.
                let file = try c.inventoryWithFinding("inventory-disabled.json", id: nil, onlyDisabledSkill: true, name: "failing-disabled.json")
                return root(try await c.model(inventory: file))
            },
            Scenario(name: "detail-merged-flagged") {
                // The same skill in two clients, flagged in only one: findings per client.
                let file = try c.inventoryWithFinding("inventory-unmanaged.json", id: "skill:claude-code:notes", onlyDisabledSkill: false, name: "merged.json")
                let m = try await c.model(inventory: file)
                m.showDetail("skill:claude-code:notes")
                return root(m)
            },
            Scenario(name: "results-disabled") { root(try await c.model(inventory: "inventory-disabled.json")) },
            Scenario(name: "results-filter-plugins") {
                let m = try await c.model(inventory: "inventory-managed.json")
                m.sidebarSelection = .plugins
                return root(m)
            },
            Scenario(name: "detail-long-name") {
                // A long name and a long path: the title wraps, the path is cut in the middle, the actions stay in the header.
                var object = try JSONSerialization.jsonObject(with: fixtureData("inventory-managed.json")) as? [String: Any] ?? [:]
                var items = object["items"] as? [[String: Any]] ?? []
                var id = ""
                if let i = items.firstIndex(where: { $0["id"] as? String == "skill:shared:fetcher" }) {
                    items[i]["name"] = "a-skill-with-a-really-long-name-that-keeps-going-and-going-until-the-column-runs-out"
                    items[i]["path"] = "~/.agents/skills/some/deeply/nested/folder/structure/that/is/very/long/indeed/a-skill-with-a-really-long-name"
                    id = items[i]["id"] as? String ?? ""
                }
                object["items"] = items
                let file = c.scratch.appendingPathComponent("long-name-detail.json")
                try FileManager.default.createDirectory(at: c.scratch, withIntermediateDirectories: true)
                try JSONSerialization.data(withJSONObject: object).write(to: file)
                let m = try await c.model(inventory: file.path)
                m.showDetail(id)
                return root(m)
            },
            Scenario(name: "results-long-names") {
                // The managed fixture with one skill given a very long name and path.
                var object = try JSONSerialization.jsonObject(with: fixtureData("inventory-managed.json")) as? [String: Any] ?? [:]
                var items = object["items"] as? [[String: Any]] ?? []
                if let i = items.firstIndex(where: { $0["kind"] as? String == "skill" }) {
                    items[i]["name"] = "a-skill-with-a-really-long-name-that-keeps-going-and-going-until-the-column-runs-out"
                    items[i]["path"] = "~/.claude/skills/some/deeply/nested/folder/structure/that/is/very/long/indeed/a-skill-with-a-really-long-name"
                }
                object["items"] = items
                let file = c.scratch.appendingPathComponent("long-names.json")
                try FileManager.default.createDirectory(at: c.scratch, withIntermediateDirectories: true)
                try JSONSerialization.data(withJSONObject: object).write(to: file)
                return root(try await c.model(inventory: file.path))
            },
            Scenario(name: "results-empty-category") {
                // The disabled fixture without its MCP server, viewed under MCP Servers.
                var object = try JSONSerialization.jsonObject(with: fixtureData("inventory-disabled.json")) as? [String: Any] ?? [:]
                object["items"] = (object["items"] as? [[String: Any]] ?? []).filter { $0["kind"] as? String != "mcp" }
                let file = c.scratch.appendingPathComponent("no-mcp.json")
                try FileManager.default.createDirectory(at: c.scratch, withIntermediateDirectories: true)
                try JSONSerialization.data(withJSONObject: object).write(to: file)
                let m = try await c.model(inventory: file.path)
                m.sidebarSelection = .mcp
                return root(m)
            },
            Scenario(name: "results-error") {
                let m = try await c.model()
                m.error = .timedOut(command: "inventory")
                return root(m)
            },
            Scenario(name: "results-teams") {
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                // What the menu bar model hands over from `sync attention`: the sidebar's first row appears.
                m.setSyncAttention(try SnapshotRenderer.decode(SyncAttentionReport.self, "sync-attention.json").items)
                return root(m)
            },
            // The account footer alone at the sidebar's width: Teams with a name (initials circle), Teams with only an
            // email (the model has no name yet, so this is what the window shows), a very long email, and free mode.
            Scenario(name: "footer-teams-name", fit: true) {
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                let f = AccountFooter.make(teamsMode: true, status: m.status, section: m.runnerSection,
                                           signInAgainRunning: false, connectAvailable: false, busy: false,
                                           displayName: AccountFooter.displayName(userName: m.status?.userName, email: m.status?.user))
                return AnyView(AccountFooterView(model: m, override: f).frame(width: WindowShell.sidebarWidth)
                    .background(Theme.sidebar))
            },
            Scenario(name: "footer-teams-placeholder-name", fit: true) {
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                // The backend's placeholder name (the email's local part): one word, one initial.
                let f = AccountFooter.make(teamsMode: true, status: m.status, section: m.runnerSection,
                                           signInAgainRunning: false, connectAvailable: false, busy: false,
                                           displayName: "dana")
                return AnyView(AccountFooterView(model: m, override: f).frame(width: WindowShell.sidebarWidth)
                    .background(Theme.sidebar))
            },
            Scenario(name: "footer-teams-email", fit: true) {
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                // No name known: the email fallback.
                let f = AccountFooter.make(teamsMode: true, status: m.status, section: m.runnerSection,
                                           signInAgainRunning: false, connectAvailable: false, busy: false)
                return AnyView(AccountFooterView(model: m, override: f).frame(width: WindowShell.sidebarWidth)
                    .background(Theme.sidebar))
            },
            Scenario(name: "footer-teams-long-email", fit: true) {
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                guard var s = m.status else { fatalError("snapshot status missing") }
                s = RunnerStatus(schema: s.schema, presence: s.presence, signedIn: true,
                                 user: "a.very.long.first.name.and.surname@a-really-long-company-domain.example.com",
                                 org: "Northwind Traders International Holdings", registry: s.registry,
                                 daemonRunning: true, installKind: s.installKind, mdmManaged: false, managed: s.managed,
                                 lastSync: nil, backupLocation: nil)
                let f = AccountFooter.make(teamsMode: true, status: s, section: nil, signInAgainRunning: false,
                                           connectAvailable: false, busy: false)
                return AnyView(AccountFooterView(model: m, override: f).frame(width: WindowShell.sidebarWidth)
                    .background(Theme.sidebar))
            },
            Scenario(name: "footer-free", fit: true) {
                let m = try await c.model(inventory: try c.freeCalmInventory())
                let f = AccountFooter.make(teamsMode: false, status: nil, section: nil, signInAgainRunning: false,
                                           connectAvailable: true, busy: false)
                return AnyView(AccountFooterView(model: m, override: f).frame(width: WindowShell.sidebarWidth)
                    .background(Theme.sidebar))
            },
            Scenario(name: "menubar-teams", fit: true) {
                // The Teams menu bar item with the marks inventory: two held skills, synced two weeks ago.
                let m = try await c.model(inventory: try c.teamsMarksInventory(), status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.setLastSync(Date().addingTimeInterval(-14 * 86_400))
                let menu = MenuBarModel(app: m, runner: FixtureRunner(inventoryFile: "inventory-teams.json", localFile: "local-manage-keep.json",
                                                                      disableFile: nil, later: []),
                                        observer: SnapshotObserver(), showWindow: {})
                return AnyView(MenuBarSnapshotView(entries: menu.entries, dot: menu.showsDot))
            },
            Scenario(name: "results-teams-marks") {
                // Teams All tools with every mark: online, local only, syncing, warning, critical.
                let m = try await c.model(inventory: try c.teamsMarksInventory(), status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.setSyncAttention(try SnapshotRenderer.decode(SyncAttentionReport.self, "sync-attention.json").items)
                return root(m)
            },
            Scenario(name: "results-teams-action-needed-blocked") {
                // Teams Action needed: the blocked tool (only here), the check's refusal, and the held ones.
                let m = try await c.model(inventory: try c.teamsMarksInventory(), status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.setSyncAttention(try SnapshotRenderer.decode(SyncAttentionReport.self, "sync-attention.json").items)
                m.selectSidebar(.category(.needsYou))
                return root(m)
            },
            Scenario(name: "detail-teams-blocked") {
                let m = try await c.model(inventory: try c.teamsMarksInventory(), status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.selectSidebar(.category(.needsYou))
                m.showDetail("skill:shared:old-deploy")
                return root(m)
            },
            Scenario(name: "results-teams-needs-you") {
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.setSyncAttention(try SnapshotRenderer.decode(SyncAttentionReport.self, "sync-attention.json").items)
                m.selectSidebar(.category(.needsYou))
                return root(m)
            },
            Scenario(name: "results-teams-sign-in-unreadable") {
                let m = try await c.model(inventory: "inventory-teams.json",
                                          status: "status-user-agent-sign-in-unreadable.json", appAgent: true)
                return root(m)
            },
            Scenario(name: "results-teams-sign-in-ended") {
                // The server ended the session: the notice asks to sign in again.
                let m = try await c.model(inventory: "inventory-teams.json",
                                          status: "status-user-agent-sign-in-ended.json", appAgent: true)
                return root(m)
            },
            Scenario(name: "results-teams-notice-runner-outdated") {
                // The runner is older than this app: the notice points at the Runner pane.
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-brew-old-daemon.json",
                                          appAgent: true)
                return root(m)
            },
            Scenario(name: "results-teams-notice-not-signed-in") {
                // A pkg or Homebrew runner with no sign-in: the notice points at the Account pane.
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true, handover: { h in
                    var h = h
                    h.edit = { SnapshotRenderer.edited($0, signIn: SignInState.none, signedIn: false, kind: .brew, running: true) }
                    return h
                })
                return root(m)
            },
            Scenario(name: "results-teams-notice-runner-stopped") {
                // The runner is not running: the notice points at the Runner pane.
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true, handover: { h in
                    var h = h
                    h.edit = { SnapshotRenderer.edited($0, signIn: .ok, signedIn: true, kind: .userAgent, running: false) }
                    return h
                })
                return root(m)
            },
            Scenario(name: "results-teams-sign-in-revoked") {
                // IT revoked this Mac: the notice asks to pair it again.
                let m = try await c.model(inventory: "inventory-teams.json",
                                          status: "status-user-agent-sign-in-revoked.json", appAgent: true)
                return root(m)
            },
            Scenario(name: "results-teams-sync-unavailable") {
                let m = try await c.model(inventory: try c.syncUnavailableInventory(),
                                          status: "status-user-agent-signed-in.json", appAgent: true)
                return root(m)
            },
            Scenario(name: "results-teams-notices-capped") {
                // Both notice slots filled at once: the sign-in notice (system slot) and the Remove notice (action
                // slot). Two blocks above the table, which stays on screen at the minimum size.
                let after = try c.inventoryWithout("inventory-teams.json", ["skill:shared:mine"])
                let m = try await c.model(inventory: "inventory-teams.json", local: "local-remove-teams.json",
                                          status: "status-user-agent-sign-in-unreadable.json", appAgent: true, later: [after])
                await m.scan()
                await m.requestRemove(["skill:shared:mine"])
                await m.confirmPendingRemove()
                return root(m)
            },
            Scenario(name: "detail-teams-sync-unavailable") {
                let m = try await c.model(inventory: try c.syncUnavailableInventory(),
                                          status: "status-user-agent-signed-in.json", appAgent: true)
                m.showDetail("skill:shared:notes")
                return root(m)
            },
            Scenario(name: "detail-teams-held") {
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.showDetail("skill:shared:notes")
                return root(m)
            },
            Scenario(name: "results-teams-duplicate") {
                let m = try await c.model(inventory: try c.duplicateInventory(), status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                return root(m)
            },
            Scenario(name: "detail-teams-duplicate") {
                let m = try await c.model(inventory: try c.duplicateInventory(), status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.showDetail("skill:shared:notes")
                return root(m)
            },
            Scenario(name: "detail-teams-duplicate-catalog") {
                let m = try await c.model(inventory: try c.duplicateInventory(own: false),
                                          status: "status-user-agent-signed-in.json", appAgent: true)
                m.showDetail("skill:shared:notes")
                return root(m)
            },
            Scenario(name: "detail-teams-duplicate-used", tall: true) {
                // After "Use this copy instead" on a catalog skill: the runner's words, the backups, the portal link.
                let m = try await c.model(inventory: try c.duplicateInventory(own: false),
                                          status: "status-user-agent-signed-in.json", appAgent: true, useCatalog: true)
                m.showDetail("skill:shared:notes")
                let ids = ["skill:claude-code:notes", "skill:shared:notes"]
                m.requestUseCopy(ids)
                guard case .useCopyConfirm(let request)? = m.presentations.current?.presentation
                else { throw CocoaError(.fileReadUnknown) }
                await m.confirmUseCopy(request)
                m.showDetail("skill:shared:notes")
                return root(m)
            },
            Scenario(name: "detail-teams-own") {
                // The user's own synced skill: Remove (no Disable) beside Open in portal.
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.showDetail("skill:shared:mine")
                return root(m)
            },
            Scenario(name: "sheet-confirm-remove-teams", fit: true) {
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                guard let confirmation = m.confirmation(for: .removeConfirm(["skill:shared:mine"]))
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(ConfirmationSheet(confirmation: confirmation, onAnswer: { _ in }))
            },
            Scenario(name: "results-teams-removed") {
                // After Remove of the user's own skill: the row is gone, the notice links to the portal.
                let after = try c.inventoryWithout("inventory-teams.json", ["skill:shared:mine"])
                let m = try await c.model(inventory: "inventory-teams.json", local: "local-remove-teams.json",
                                          status: "status-user-agent-signed-in.json", appAgent: true, later: [after])
                await m.scan()
                await m.requestRemove(["skill:shared:mine"])
                await m.confirmPendingRemove()
                return root(m)
            },
            Scenario(name: "results-teams-removed-mcp") {
                // After Remove of an MCP server IT enabled for this device: the same portal notice.
                let after = try c.inventoryWithout("inventory-teams.json", ["mcp:shared:linear"])
                let m = try await c.model(inventory: "inventory-teams.json", local: "local-remove-teams-mcp.json",
                                          status: "status-user-agent-signed-in.json", appAgent: true, later: [after])
                await m.scan()
                await m.requestRemove(["mcp:shared:linear"])
                await m.confirmPendingRemove()
                return root(m)
            },
            Scenario(name: "detail-teams-plugin") {
                // A plugin Claude Code installed itself in Teams mode: no Remove; its page says Scenery cannot remove it.
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.showDetail("plugin:claude-code:acme-toolkit@acme")
                return root(m)
            },
            Scenario(name: "detail-teams-governed-plugin") {
                // A catalog plugin in Teams mode: Remove, and what it includes (skills, MCP servers).
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.showDetail("plugin:shared:toolkit@scenery")
                return root(m)
            },
            Scenario(name: "results-teams-removed-plugin") {
                // After Remove of a catalog plugin: the same portal notice.
                let after = try c.inventoryWithout("inventory-teams.json", ["plugin:shared:toolkit@scenery"])
                let m = try await c.model(inventory: "inventory-teams.json", local: "local-remove-teams-plugin.json",
                                          status: "status-user-agent-signed-in.json", appAgent: true, later: [after])
                await m.scan()
                await m.requestRemove(["plugin:shared:toolkit@scenery"])
                await m.confirmPendingRemove()
                return root(m)
            },
            Scenario(name: "settings-paid-account-sign-in-again", fit: true) {
                // Teams mode, the runner cannot read its sign-in: "Sign in again…" is the row's button.
                let m = try await c.model(inventory: "inventory-teams.json",
                                          status: "status-user-agent-sign-in-unreadable.json", appAgent: true)
                await m.settingsDidOpen()
                return settingsPane(m, .account)
            },
            Scenario(name: "settings-paid-account-sign-in-ended", fit: true) {
                // The server ended the session: "Sign in again…" leads, Sign out stays for the app's own agent.
                let m = try await c.model(inventory: "inventory-teams.json",
                                          status: "status-user-agent-sign-in-ended.json", appAgent: true)
                await m.settingsDidOpen()
                return settingsPane(m, .account)
            },
            Scenario(name: "settings-paid-account", fit: true) {
                // IT revoked this Mac: "Signed out by IT" with "Pair this Mac again…"; Sign out stays.
                let m = try await c.model(inventory: "inventory-teams.json",
                                          status: "status-user-agent-sign-in-revoked.json", appAgent: true)
                await m.settingsDidOpen()
                return settingsPane(m, .account)
            },
            Scenario(name: "settings-paid-account-signed-in", fit: true) {
                let m = try await c.model(inventory: "inventory-teams.json",
                                          status: "status-user-agent-signed-in.json", appAgent: true)
                await m.settingsDidOpen()
                return settingsPane(m, .account)
            },
            Scenario(name: "settings-paid-runner", fit: true) {
                // Teams mode after "Run a check": the facts, Restart and the check list (failing and warning lines).
                let m = try await c.model(status: "status-user-agent-signed-in.json", appAgent: true)
                await m.settingsDidOpen()
                await m.runCheck()
                return settingsPane(m, .runner)
            },
            Scenario(name: "settings-paid-runner-copied", fit: true) {
                let m = try await c.model(status: "status-user-agent-signed-in.json", appAgent: true)
                await m.settingsDidOpen()
                await m.runCheck()
                _ = m.copySupportText()
                return settingsPane(m, .runner)
            },
            Scenario(name: "settings-paid-runner-brew", fit: true) {
                // Homebrew runs the runner: its command instead of Restart; IT manages it, so no Restore.
                let m = try await c.model(status: "status-brew-old-daemon.json")
                await m.settingsDidOpen()
                return settingsPane(m, .runner)
            },
            Scenario(name: "sheet-confirm-restart-runner", fit: true) {
                let m = try await c.model(status: "status-user-agent-signed-in.json", appAgent: true)
                guard let confirmation = m.confirmation(for: .restartRunnerConfirm) else { throw CocoaError(.fileReadUnknown) }
                return sheet(ConfirmationSheet(confirmation: confirmation, onAnswer: { _ in }))
            },
            Scenario(name: "sheet-confirm-sign-out", fit: true) {
                let m = try await c.model(status: "status-user-agent-signed-in.json", appAgent: true)
                return sheet(ConfirmationSheet(confirmation: m.signOutConfirmation, onAnswer: { _ in }))
            },
            Scenario(name: "enable-sync-waiting") {
                let m = try await c.model(status: "status-none.json") { var h = $0; h.signInWaitsForever = true; return h }
                m.openEnable()
                Task { await m.signInForSync() }
                await settle(0.5)
                return root(m)
            },
            Scenario(name: "enable-sync-failed") {
                let m = try await c.model(status: "status-none.json") {
                    var h = $0
                    h.installFailure = "daemon install: could not write the launch agent (permission denied)."
                    return h
                }
                m.openEnable()
                await m.signInForSync()
                return root(m)
            },
            Scenario(name: "uninstall-output") {
                let m = try await c.model(status: "status-user-agent-signed-in.json") {
                    var h = $0
                    h.uninstallOutput = "Scenery uninstall plan:\n  • 2 of your own tool(s) will be kept in place, just unregistered.\n  • The scenery entry will be stripped from 2 AI client config(s).\n  • The background service will be stopped and removed.\n  restored  skill:shared:notes  put back\n  restored  skill:shared:pdf-tools  put back\n  restored  ledger:claude-code  put back\n\nDone. Scenery removed.\n\nRestart your AI client(s) to apply the change."
                    return h
                }
                await m.runFullRunnerRestore()
                return root(m)
            },
            Scenario(name: "enable-sync") {
                let m = try await c.model(status: "status-none.json")
                m.openEnable()
                return root(m)
            },
            Scenario(name: "restore-report") {
                let m = try await c.model(inventory: "inventory-managed.json", local: "local-restore.json")
                await m.restore()
                return root(m)
            },
            Scenario(name: "sheet-lead-form", fit: true) {
                let m = try await c.model()
                m.openLeadForm(demo: false)
                return sheet(LeadFormView(model: m))
            },
            Scenario(name: "sheet-lead-form-errors", fit: true) {
                let m = try await c.model()
                m.openLeadForm(demo: false)
                return sheet(LeadFormView(model: m, showErrors: true))
            },
            Scenario(name: "sheet-report-saved", fit: true) {
                sheet(ReportSavedView(
                    outcome: LeadOutcome(reportURL: URL(fileURLWithPath: "/Users/you/Downloads/Scenery-report.html"),
                                         reportFailed: false), onClose: {}))
            },
            Scenario(name: "sheet-copy-choice", fit: true) {
                let report = try decode(LocalReport.self, "local-manage-conflict.json")
                let candidates = report.results.first(where: { !$0.candidates.isEmpty })?.candidates ?? []
                return sheet(Self.conflictSheet(candidates, try inventory("inventory-unmanaged.json"), diff: .loading))
            },
            Scenario(name: "sheet-copy-choice-choose", fit: true) {
                let items = try inventory("inventory-teams.json").items
                let when = Date(timeIntervalSince1970: 1_765_000_000)
                guard let choice = ChooseCopyPresentation.make(
                    ids: ["skill:claude-code:notes", "skill:shared:notes"], items: items,
                    modified: { $0.client == "shared" ? when : nil }) else { throw CocoaError(.fileReadUnknown) }
                return sheet(Self.chooseSheet(choice, diff: .loading))
            },
            Scenario(name: "sheet-copy-choice-choose-mixed", fit: true) {
                // The user's own synced copy beside a differing stray folder: only the synced copy can be kept.
                let when = Date(timeIntervalSince1970: 1_765_000_000)
                let choice = ChooseCopyPresentation(name: "notes", copies: [
                    .init(id: "skill:claude-code:notes", client: "Claude Code", path: "~/.claude/skills/notes",
                          modified: when),
                    .init(id: "skill:shared:notes", client: "Shared", path: "~/.agents/skills/notes",
                          modified: when, synced: true),
                ])
                return sheet(Self.chooseSheet(choice, diff: .loading))
            },
            Scenario(name: "sheet-copy-choice-choose-diff", fit: true) {
                // Teams: two copies, the first file of the diff open under the list.
                let items = try inventory("inventory-teams.json").items
                let when = Date(timeIntervalSince1970: 1_765_000_000)
                guard let choice = ChooseCopyPresentation.make(
                    ids: ["skill:claude-code:notes", "skill:shared:notes"], items: items,
                    modified: { $0.client == "shared" ? when : nil }),
                    let diff = CopyDiffPresentation.make(try longCompare(), label: { Self.clientLabel($0) })
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(Self.chooseSheet(choice, diff: .ready(diff)))
            },
            Scenario(name: "sheet-copy-choice-choose-diff-three", fit: true) {
                // Three copies: the first against a menu of the others.
                let when = Date(timeIntervalSince1970: 1_765_000_000)
                let choice = ChooseCopyPresentation(name: "notes", copies: [
                    .init(id: "skill:claude-code:notes", client: "Claude Code", path: "~/.claude/skills/notes", modified: when),
                    .init(id: "skill:cursor:notes", client: "Cursor", path: "~/.cursor/skills/notes", modified: when),
                    .init(id: "skill:shared:notes", client: "Shared", path: "~/.agents/skills/notes", modified: when),
                ])
                guard let diff = CopyDiffPresentation.make(try longCompare(extraCopy: true), label: { Self.clientLabel($0) })
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(Self.chooseSheet(choice, diff: .ready(diff)))
            },
            Scenario(name: "sheet-copy-choice-choose-diff-unavailable", fit: true) {
                let items = try inventory("inventory-teams.json").items
                guard let choice = ChooseCopyPresentation.make(
                    ids: ["skill:claude-code:notes", "skill:shared:notes"], items: items, modified: { _ in nil })
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(Self.chooseSheet(choice, diff: .unavailable))
            },
            Scenario(name: "sheet-copy-choice-diff", fit: true) {
                // Free mode: the copies `local compare` found different.
                let report = try decode(LocalReport.self, "local-manage-conflict.json")
                let candidates = report.results.first(where: { !$0.candidates.isEmpty })?.candidates ?? []
                guard let diff = CopyDiffPresentation.make(try decode(SyncCompareReport.self, "local-compare.json"),
                                                           label: { Self.clientLabel($0) })
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(Self.conflictSheet(candidates, try inventory("inventory-unmanaged.json"), diff: .ready(diff)))
            },
            Scenario(name: "sheet-copy-choice-diff-onlyone", fit: true) {
                // Free mode: a file that is in one copy only, the other column says so.
                let report = try decode(LocalReport.self, "local-manage-conflict.json")
                let candidates = report.results.first(where: { !$0.candidates.isEmpty })?.candidates ?? []
                guard let diff = CopyDiffPresentation.make(try longCompare(onlyInOne: true), label: { Self.clientLabel($0) })
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(Self.conflictSheet(candidates, try inventory("inventory-unmanaged.json"), diff: .ready(diff)))
            },
            Scenario(name: "sheet-copy-choice-diff-min", size: CGSize(width: 900, height: 560)) {
                let report = try decode(LocalReport.self, "local-manage-conflict.json")
                let candidates = report.results.first(where: { !$0.candidates.isEmpty })?.candidates ?? []
                guard let diff = CopyDiffPresentation.make(try longCompare(), label: { Self.clientLabel($0) })
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(Self.conflictSheet(candidates, try inventory("inventory-unmanaged.json"), diff: .ready(diff)))
            },
            Scenario(name: "sheet-copy-choice-managed", fit: true) {
                // Free mode: a different copy of a skill Scenery already manages (the managed copy is in use now).
                let report = try decode(LocalReport.self, "local-manage-conflict-managed.json")
                let candidates = report.results.first(where: { !$0.candidates.isEmpty })?.candidates ?? []
                guard let diff = CopyDiffPresentation.make(
                    try decode(SyncCompareReport.self, "local-compare-managed.json"), label: { Self.clientLabel($0) })
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(Self.conflictSheet(candidates, try inventory("inventory-stray.json"), diff: .ready(diff)))
            },
            Scenario(name: "sheet-copy-choice-loading", fit: true) {
                let report = try decode(LocalReport.self, "local-manage-conflict.json")
                let candidates = report.results.first(where: { !$0.candidates.isEmpty })?.candidates ?? []
                return sheet(Self.conflictSheet(candidates, try inventory("inventory-unmanaged.json"), diff: .loading))
            },
            Scenario(name: "sheet-confirm-remove-duplicate", fit: true) {
                let m = try await c.model(inventory: try c.duplicateInventory(), status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.requestRemoveDuplicate(["skill:claude-code:notes", "skill:shared:notes"])
                guard let p = m.presentations.current?.presentation, let confirmation = m.confirmation(for: p)
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(ConfirmationSheet(confirmation: confirmation, onAnswer: { _ in }))
            },
            Scenario(name: "sheet-confirm-manage", fit: true) {
                let m = try await c.model()
                guard let confirmation = m.confirmation(for: .manageConfirm(["skill:claude-code:fetcher"]))
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(ConfirmationSheet(confirmation: confirmation, onAnswer: { _ in }))
            },
            Scenario(name: "sheet-confirm-turn-on", fit: true) {
                let m = try await c.model(inventory: "inventory-disabled.json")
                guard let confirmation = m.confirmation(for: .turnOnConfirm(["skill:shared:pdf-tools"]))
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(ConfirmationSheet(confirmation: confirmation, onAnswer: { _ in }))
            },
            Scenario(name: "sheet-confirm-add-back-teams", fit: true) {
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.selectSidebar(.category(.archive))
                await m.archiveTask?.value
                guard let confirmation = m.confirmation(for: .addBackConfirm(["skill:shared:notes"]))
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(ConfirmationSheet(confirmation: confirmation, onAnswer: { _ in }))
            },
            Scenario(name: "sheet-add-back-refused", fit: true) {
                // Add back refused because the name is in use: the runner's sentence and OK.
                let m = try await c.model(inventory: "inventory-managed.json",
                                          restoreOne: "local-restore-one-name-taken.json")
                m.selectSidebar(.category(.archive))
                await m.archiveTask?.value
                await m.addBack("skill:shared:notes")
                guard case .addBackRefused(let refusal)? = m.presentations.current?.presentation
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(AddBackRefusedSheet(refusal: refusal, onClose: {}))
            },
            Scenario(name: "sheet-use-copy-confirm", fit: true) {
                let m = try await c.model(inventory: try c.duplicateInventory(), status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.requestUseCopy(["skill:claude-code:notes", "skill:shared:notes"])
                guard let p = m.presentations.current?.presentation, let confirmation = m.confirmation(for: p)
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(ConfirmationSheet(confirmation: confirmation, onAnswer: { _ in }))
            },
            Scenario(name: "sheet-copy-choice-compare", fit: true) {
                guard var p = ComparePresentation.make(try decode(SyncCompareReport.self, "sync-compare.json"))
                else { throw CocoaError(.fileReadUnknown) }
                p.canRemoveDuplicate = true
                p.canUse = true
                return sheet(Self.compareSheet(p))
            },
            Scenario(name: "sheet-copy-choice-compare-long", fit: true) {
                // A longer file: two hunks, a CRLF line, a missing final newline, and an unchanged-files fold.
                guard var p = ComparePresentation.make(try longCompare()) else { throw CocoaError(.fileReadUnknown) }
                p.canRemoveDuplicate = true
                p.canUse = true
                return sheet(Self.compareSheet(p))
            },
            Scenario(name: "sheet-copy-choice-compare-binary", fit: true) {
                guard let p = ComparePresentation.make(try decode(SyncCompareReport.self, "sync-compare.json"))
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(Self.compareSheet(p))
            },
            Scenario(name: "sheet-confirm-remove", fit: true) {
                let m = try await c.model(inventory: "inventory-managed.json")
                let id = try inventory("inventory-managed.json").items.first?.id ?? ""
                guard let confirmation = m.confirmation(for: .removeConfirm([id])) else { throw CocoaError(.fileReadUnknown) }
                return sheet(ConfirmationSheet(confirmation: confirmation, onAnswer: { _ in }))
            },
            Scenario(name: "sheet-confirm-remove-plugin-teams", fit: true) {
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                guard let confirmation = m.confirmation(for: .removeConfirm(["plugin:shared:toolkit@scenery"]))
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(ConfirmationSheet(confirmation: confirmation, onAnswer: { _ in }))
            },
            Scenario(name: "sheet-confirm-restore", fit: true) {
                let m = try await c.model()
                guard let confirmation = m.confirmation(for: .restoreConfirm) else { throw CocoaError(.fileReadUnknown) }
                return sheet(ConfirmationSheet(confirmation: confirmation, onAnswer: { _ in }))
            },
        ]
    }
}

/// Task 2's shared controls in one column.
private struct ComponentsGallery: View {
    private func label(_ text: String) -> some View {
        Text(text).font(Theme.Font.caption).foregroundColor(Theme.textSecondary)
    }

    private func action(_ title: String) -> some View { Button(title) {} }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            label("Status")
            VStack(alignment: .leading, spacing: 6) {
                StatusLabel(StatusWord(word: "Installed", tone: .ok))
                StatusLabel(StatusWord(word: "Held", tone: .cue))
                StatusLabel(StatusWord(word: "Failed", tone: .bad))
                StatusLabel(StatusWord(word: "Awaiting approval", tone: .busy))
                StatusLabel(StatusWord(word: "Local", tone: .idle))
                StatusLabel(StatusWord(word: "No findings", tone: .none))
            }
            label("Buttons, regular")
            HStack(spacing: 10) {
                action("Cancel").scnButton(.secondary)
                action("Add back").scnButton(.primary)
                action("Remove...").scnButton(.destructive)
                action("Open in portal").scnButton(.link, leavesApp: true)
            }
            label("Buttons, small")
            HStack(spacing: 10) {
                action("Undo").scnButton(.secondary, size: .small)
                action("Install").scnButton(.primary, size: .small)
                action("Remove...").scnButton(.destructive, size: .small)
                action("Open").scnButton(.link, size: .small)
                QuietMoreButton(label: "notes") { [] }
            }
            label("Form group")
            FormGroup {
                FormRow(label: "Start at login", sub: "Opens Scenery when you sign in") {
                    Toggle("", isOn: .constant(true)).labelsHidden()
                }
                FormRow(label: "Show in menu bar") {
                    Toggle("", isOn: .constant(false)).labelsHidden()
                }
            }
            .frame(width: 360)
        }
        .padding(24)
        .frame(width: 480, alignment: .leading)
        .background(Theme.page)
    }
}

/// A row menu drawn by hand (menus do not render off-screen): the same entries the right-click menu shows.
struct DrawnMenu: View {
    let entries: [RowMenuEntry]

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            ForEach(Array(entries.enumerated()), id: \.offset) { _, entry in
                if entry.action == .separator {
                    Rectangle().fill(Theme.hairline).frame(height: 1).padding(.vertical, 3)
                } else {
                    Text(entry.title)
                        .font(Theme.Font.body)
                        .foregroundColor(!entry.enabled ? Theme.textTertiary : (entry.destructive ? Theme.danger : Theme.text))
                        .padding(.horizontal, 10)
                        .frame(height: 22, alignment: .leading)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
        .padding(5)
        .frame(width: 200)
        .background(RoundedRectangle(cornerRadius: 10).fill(Theme.raised))
    }
}
#endif


#if DEBUG
/// The bell popover's content on the popover's own surface, for the snapshot tool.
struct BellPopoverSnapshot: View {
    @ObservedObject var model: AppModel
    var body: some View {
        BellPopoverView(model: model, close: {})
    }
}
#endif
