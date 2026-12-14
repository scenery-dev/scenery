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
        let make: () async throws -> AnyView
    }

    /// Returns the exit code.
    static func run(into directory: URL) async -> Int32 {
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
        for scenario in scenarios(context) {
            let view: AnyView
            do { view = try await scenario.make() } catch {
                FileHandle.standardError.write(Data("skipped \(scenario.name): \(error)\n".utf8))
                failures += 1
                continue
            }
            // Let the model's own tasks settle before drawing.
            await settle(0.3)
            for dark in [false, true] {
                for (suffix, size) in sizes where !(scenario.fit && !suffix.isEmpty) {
                    let file = directory.appendingPathComponent("\(scenario.name)-\(dark ? "dark" : "light")\(suffix).png")
                    do {
                        try await draw(view, size: scenario.fit ? nil : (scenario.full ? CGSize(width: size.width, height: 2800) : (scenario.tall ? CGSize(width: size.width, height: 1400) : size)),
                                       dark: dark, to: file)
                    } catch {
                        FileHandle.standardError.write(Data("failed \(file.lastPathComponent): \(error)\n".utf8))
                        failures += 1
                    }
                }
            }
        }
        // The whole window, title bar and toolbar included, from the real shell.
        for (name, status) in [("window-results", "status-none.json"), ("window-results-status", "status-user-agent-signed-in.json")] {
            for dark in [false, true] {
                do {
                    let model = try await context.model(status: status)
                    await model.scan()
                    try await drawWindow(model: model, dark: dark,
                                         to: directory.appendingPathComponent("\(name)-\(dark ? "dark" : "light").png"))
                } catch {
                    FileHandle.standardError.write(Data("failed window shot: \(error)\n".utf8))
                    failures += 1
                }
            }
        }
        return failures == 0 ? 0 : 1
    }

    /// Draws the real `WindowShell` window (frame view, so the title bar and
    /// toolbar come with it) without showing it on screen.
    private static func drawWindow(model: AppModel, dark: Bool, to file: URL) async throws {
        let shell = WindowShell()
        let window = shell.window
        let appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        window.appearance = appearance
        shell.install(model: model)
        window.setFrame(NSRect(x: -20000, y: -20000, width: 1100, height: 680), display: false)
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
            contentRect: NSRect(origin: .zero, size: size), styleMask: [.borderless], backing: .buffered, defer: false)
        window.appearance = appearance
        window.isReleasedWhenClosed = false
        let hosting = NSHostingView(rootView: AnyView(view.frame(width: size.width, height: size.height)))
        hosting.appearance = appearance
        hosting.frame = NSRect(origin: .zero, size: size)
        window.contentView = hosting
        hosting.layoutSubtreeIfNeeded()
        await settle(0.2)
        hosting.layoutSubtreeIfNeeded()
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
        func remove(_ ids: [String]) async throws -> LocalCommandResult { try local(localFile) }
        func restore() async throws -> LocalCommandResult { try local(localFile) }
        func runnerVersion() async -> String? { "2.9.0" }
        func doctor(registry: String?) async throws -> DoctorReport { try SnapshotRenderer.decode(DoctorReport.self, "doctor-signed-in.json") }
        func syncStatus() async throws -> SyncStatusReport { try SnapshotRenderer.decode(SyncStatusReport.self, "sync-status-signed-in.json") }
        func restartRunner() async throws -> RestartResult { try SnapshotRenderer.decode(RestartResult.self, "restart-brew.json") }
        func signOut(registry: String?) async throws -> SignOutResult { try SnapshotRenderer.decode(SignOutResult.self, "sign-out.json") }
        func compareCopy(id: String) async throws -> SyncCompareResult {
            SyncCompareResult(report: try SnapshotRenderer.decode(SyncCompareReport.self, "sync-compare.json"), exitCode: 0)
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
        private func answer() throws -> MarketCommandResult {
            MarketCommandResult(report: try SnapshotRenderer.decode(MarketReport.self, file), exitCode: 0)
        }
        func marketList() async throws -> MarketCommandResult { try answer() }
        func marketPlan(_ itemID: String) async throws -> MarketCommandResult {
            if planNeverAnswers { try await Task.sleep(nanoseconds: 3_600_000_000_000) }
            guard let planFile else { return try answer() }
            return MarketCommandResult(report: try SnapshotRenderer.alignedPlan(planFile, to: file), exitCode: 0)
        }
        func marketAdd(_ input: String) async throws -> MarketCommandResult { try answer() }
        func marketRefresh(_ sourceID: String) async throws -> MarketCommandResult { try answer() }
        func marketRemove(_ sourceID: String) async throws -> MarketCommandResult { try answer() }
        func marketInstall(_ itemIDs: [String], acceptFindings: Bool) async throws -> MarketCommandResult { try answer() }
        func marketUpdate(_ itemIDs: [String], acceptFindings: Bool) async throws -> MarketCommandResult { try answer() }
        func marketUninstall(_ itemIDs: [String]) async throws -> MarketCommandResult { try answer() }
    }

    private struct FixtureHandover: HandoverClient {
        let statusFile: String
        /// Canned answers for the states that need a runner reply (nothing here runs a real command).
        var installFailure: String?
        var signInWaitsForever = false
        var uninstallOutput: String?
        private struct Waiting: SignInHandle {
            func wait() async -> Int32 { try? await Task.sleep(nanoseconds: 3_600_000_000_000); return 1 }
            func cancel() {}
        }
        func status() async throws -> RunnerStatus { try SnapshotRenderer.decode(RunnerStatus.self, statusFile) }
        func installAgent() async throws -> CommandOutput {
            CommandOutput(exitCode: installFailure == nil ? 0 : 1, terminatedBySignal: false, stdout: Data(),
                          stderr: Data((installFailure ?? "").utf8))
        }
        func signIn() throws -> SignInHandle {
            if signInWaitsForever { return Waiting() }
            throw RunnerError.launchFailed("snapshot")
        }
        func signIn(registry: URL) throws -> SignInHandle { try signIn() }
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

        /// The scan after a run that turned `fetcher` off and left the two `notes` copies unmanaged, and the report of that turn-off.
        func adoptedFiles() throws -> (inventory: String, disable: String) {
            var object = try JSONSerialization.jsonObject(with: SnapshotRenderer.fixtureData("inventory-managed.json")) as? [String: Any] ?? [:]
            var items = object["items"] as? [[String: Any]] ?? []
            for i in items.indices {
                if items[i]["id"] as? String == "skill:shared:fetcher" { items[i]["state"] = "disabled" }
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
                         planNeverAnswers: Bool = false) async throws -> AppModel {
            let m = try await model(inventory: inventory, marketFile: report, planFile: planFile, planNeverAnswers: planNeverAnswers)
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

        /// `file` without the items `ids` (what the runner lists after a Remove): written to the scratch folder.
        func inventoryWithout(_ file: String, _ ids: Set<String>) throws -> String {
            guard var object = try JSONSerialization.jsonObject(with: fixtureData(file)) as? [String: Any],
                  let items = object["items"] as? [[String: Any]]
            else { throw CocoaError(.fileReadCorruptFile) }
            object["items"] = items.filter { !ids.contains($0["id"] as? String ?? "") }
            let out = scratch.appendingPathComponent("removed-\(ids.sorted().joined(separator: "+"))-\(file)")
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
                   planNeverAnswers: Bool = false, useCatalog: Bool = false) async throws -> AppModel {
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
            let model = AppModel(
                runner: runner,
                scans: scans, appState: AppStateStore(folder: folder),
                appVersion: "2.8.3", machineName: { nil },
                handover: status.map { handover?(FixtureHandover(statusFile: $0)) ?? FixtureHandover(statusFile: $0) },
                bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"), home: home,
                enableRecords: records,
                market: marketFile.map { FixtureMarket(file: $0, planFile: planFile, planNeverAnswers: planNeverAnswers) }, marketStore: marketStore)
            if started { await model.start() }
            return model
        }
    }

    private static func inventory(_ file: String) throws -> Inventory { try decode(Inventory.self, file) }

    /// A `sync compare` report with a longer SKILL.md, built from the fixture's shape.
    private static func longCompare() throws -> SyncCompareReport {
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
        let object: [String: Any] = [
            "schema": 1, "command": "sync_compare", "presence": "full_runner", "id": "skill:claude-code:notes",
            "result": "compared", "message": "The copies differ.", "name": "notes", "truncated": false,
            "here": ["id": "skill:claude-code:notes", "path": "~/.claude/skills/notes"],
            "against": [["id": "skill:shared:notes", "path": "~/.agents/skills/notes", "published": true, "own": true,
                         "files": [
                            file("SKILL.md", "changed", here: side(mine), other: side(published)),
                            file("scripts/run.sh", "changed", here: side(nil, kind: "symlink", target: "~/bin/run.sh"),
                                 other: side("#!/bin/sh\n")),
                            file("notes/old.md", "only_other", here: nil, other: side("Old notes.\n")),
                            file("a.md", "same", here: side("a"), other: side("a")),
                            file("b.md", "same", here: side("b"), other: side("b")),
                         ]]]]
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(SyncCompareReport.self, from: JSONSerialization.data(withJSONObject: object))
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
            Scenario(name: "results-sidebar-marketplace") {
                root(try await c.marketModel(try mixedCatalog(c, second: true), open: "acme-labs/agent-skills"))
            },
            Scenario(name: "results-no-repository") {
                let none = try c.marketFile("market-list-empty.json", name: "market-none.json")
                return root(try await c.marketModel(none))
            },
            Scenario(name: "marketplace-empty") {
                let none = try c.marketFile("market-list-empty.json", name: "market-none.json")
                let m = try await c.marketModel(none)
                m.selectSidebar(.marketplace)
                return root(m)
            },
            Scenario(name: "marketplace-linked") {
                let m = try await c.marketModel(try mixedCatalog(c, second: true))
                m.selectSidebar(.marketplace)
                return root(m)
            },
            Scenario(name: "market-catalog") {
                root(try await c.marketModel(try mixedCatalog(c), open: demoRepo))
            },
            Scenario(name: "market-catalog-selected") {
                let m = try await c.marketModel(try mixedCatalog(c), open: demoRepo)
                m.toggleMarketSelection(fetcher)
                m.toggleMarketSelection(item("skill", "skills/release-notes"))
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
                m.showDetail("plugin:shared:writing@scn-scenery-fixtures-market-demo")
                return root(m)
            },
            Scenario(name: "detail-installed-market-plugin-parts", tall: true) {
                let m = try await c.model(inventory: "inventory-market-plugin-parts.json", marketFile: "market-install-plugin-parts.json")
                m.showDetail("plugin:shared:writing@scn-scenery-fixtures-market-demo")
                return root(m)
            },
            Scenario(name: "detail-installed-market-plugin-config", tall: true) {
                let m = try await c.model(inventory: "inventory-market-plugin-config.json", marketFile: "market-install-plugin-config.json")
                m.showDetail("plugin:shared:hooky@scn-scenery-fixtures-market-demo")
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
                m.showDetail("plugin:shared:writing@scn-scenery-fixtures-market-demo")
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
                m.showDetail("plugin:shared:writing@scn-scenery-fixtures-market-demo")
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
            Scenario(name: "sheet-confirm-remove-repository", fit: true) {
                let m = try await c.marketModel("market-add.json")
                guard let confirmation = m.confirmation(for: .removeRepositoryConfirm(demoRepo)) else { throw CocoaError(.fileReadUnknown) }
                return sheet(ConfirmationSheet(confirmation: confirmation, onAnswer: { _ in }))
            },
        ]
    }

    private static func scenarios(_ c: Context) -> [Scenario] {
        func root(_ model: AppModel) -> AnyView { AnyView(ShellPreview(model: model)) }
        return marketScenarios(c, root) + [
            Scenario(name: "welcome") { root(try await c.model(inventory: nil)) },
            Scenario(name: "results-unmanaged") { root(try await c.model()) },
            Scenario(name: "results-adopted") {
                // Get started on a Mac with skills: manage, turn off the one that failed, one pair of copies left to choose.
                let (after, off) = try c.adoptedFiles()
                let m = try await c.model(inventory: nil, local: "local-manage-conflict.json", disable: off,
                                          later: ["inventory-managed.json", after], makeBackups: true)
                await m.adoptAll()
                return root(m)
            },
            Scenario(name: "results-settings", tall: true) {
                // The Settings page after the same run (with sync on offer, as on a Mac with no full runner).
                let (after, off) = try c.adoptedFiles()
                let m = try await c.model(inventory: nil, local: "local-manage-conflict.json", status: "status-none.json",
                                          disable: off, later: ["inventory-managed.json", after], makeBackups: true)
                await m.adoptAll()
                m.selectSidebar(.settings)
                return root(m)
            },
            Scenario(name: "results-mcp-lock") {
                let m = try await c.model(inventory: "inventory-managed.json")
                m.selectSidebar(.category(.mcp))
                return root(m)
            },
            Scenario(name: "detail-managed-note") {
                let m = try await c.model(inventory: "inventory-managed.json")
                m.showDetail("skill:shared:pdf-tools")
                return root(m)
            },
            Scenario(name: "results-managed") { root(try await c.model(inventory: "inventory-managed.json")) },
            Scenario(name: "results-removed") {
                // Free mode, after Remove of a managed skill: the row is gone and the notice says how to get it back.
                let after = try c.inventoryWithout("inventory-managed.json", ["skill:shared:fetcher"])
                let m = try await c.model(inventory: "inventory-managed.json", local: "local-remove.json",
                                          later: [after])
                await m.scan()
                m.requestRemove(["skill:shared:fetcher"])
                await m.confirmPendingRemove()
                return root(m)
            },
            Scenario(name: "results-selected") {
                let m = try await c.model()
                m.toggleSelection("skill:claude-code:fetcher")
                m.toggleSelection("skill:claude-code:notes")
                return root(m)
            },
            Scenario(name: "results-selected-managed") {
                let m = try await c.model(inventory: "inventory-managed.json")
                m.toggleSelection("skill:shared:notes")
                m.toggleSelection("skill:shared:pdf-tools")
                return root(m)
            },
            Scenario(name: "results-all-selected") {
                let m = try await c.model()
                m.selectAll()
                return root(m)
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
                m.closeStatus()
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
                // A skill Scenery turned off that also failed the check: warning icon, dimmed name.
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
                m.closeStatus()
                // What the menu bar model hands over from `sync attention`: the sidebar's first row appears.
                m.setSyncAttention(try SnapshotRenderer.decode(SyncAttentionReport.self, "sync-attention.json").items)
                return root(m)
            },
            Scenario(name: "results-teams-needs-you") {
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.closeStatus()
                m.setSyncAttention(try SnapshotRenderer.decode(SyncAttentionReport.self, "sync-attention.json").items)
                m.selectSidebar(.category(.needsYou))
                return root(m)
            },
            Scenario(name: "results-teams-sign-in-unreadable") {
                let m = try await c.model(inventory: "inventory-teams.json",
                                          status: "status-user-agent-sign-in-unreadable.json", appAgent: true)
                m.closeStatus()
                return root(m)
            },
            Scenario(name: "results-teams-sync-unavailable") {
                let m = try await c.model(inventory: try c.syncUnavailableInventory(),
                                          status: "status-user-agent-signed-in.json", appAgent: true)
                m.closeStatus()
                return root(m)
            },
            Scenario(name: "detail-teams-sync-unavailable") {
                let m = try await c.model(inventory: try c.syncUnavailableInventory(),
                                          status: "status-user-agent-signed-in.json", appAgent: true)
                m.closeStatus()
                m.showDetail("skill:shared:notes")
                return root(m)
            },
            Scenario(name: "detail-teams-held") {
                let m = try await c.model(inventory: "inventory-teams.json", status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.closeStatus()
                m.showDetail("skill:shared:notes")
                return root(m)
            },
            Scenario(name: "results-teams-duplicate") {
                let m = try await c.model(inventory: try c.duplicateInventory(), status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.closeStatus()
                return root(m)
            },
            Scenario(name: "detail-teams-duplicate") {
                let m = try await c.model(inventory: try c.duplicateInventory(), status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.closeStatus()
                m.showDetail("skill:shared:notes")
                return root(m)
            },
            Scenario(name: "detail-teams-duplicate-catalog") {
                let m = try await c.model(inventory: try c.duplicateInventory(own: false),
                                          status: "status-user-agent-signed-in.json", appAgent: true)
                m.closeStatus()
                m.showDetail("skill:shared:notes")
                return root(m)
            },
            Scenario(name: "detail-teams-duplicate-used", tall: true) {
                // After "Use this copy instead" on a catalog skill: the runner's words, the backups, the portal link.
                let m = try await c.model(inventory: try c.duplicateInventory(own: false),
                                          status: "status-user-agent-signed-in.json", appAgent: true, useCatalog: true)
                m.closeStatus()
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
                m.closeStatus()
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
                m.closeStatus()
                await m.scan()
                m.requestRemove(["skill:shared:mine"])
                await m.confirmPendingRemove()
                return root(m)
            },
            Scenario(name: "settings-teams-sign-in-again", full: true) {
                // Teams mode, the runner cannot read its sign-in: "Sign in again" leads the Runner buttons.
                let m = try await c.model(inventory: "inventory-teams.json",
                                          status: "status-user-agent-sign-in-unreadable.json", appAgent: true)
                m.closeStatus()
                m.selectSidebar(.settings)
                return root(m)
            },
            Scenario(name: "status-signed-in") {
                let m = try await c.model(status: "status-user-agent-signed-in.json", appAgent: true)
                m.showStatus()
                return root(m)
            },
            Scenario(name: "settings-runner-paid", full: true) {
                // Paid mode after "Run a check": rows, buttons and one line per check.
                let m = try await c.model(status: "status-user-agent-signed-in.json", appAgent: true)
                m.selectSidebar(.settings)
                await m.runCheck()
                return root(m)
            },
            Scenario(name: "settings-runner-paid-copied", full: true) {
                let m = try await c.model(status: "status-user-agent-signed-in.json", appAgent: true)
                m.selectSidebar(.settings)
                await m.runCheck()
                // After the page's own refresh on appear (which clears it), as a click would come.
                return AnyView(root(m).task {
                    await settle(0.1)
                    _ = m.copySupportText()
                })
            },
            Scenario(name: "settings-runner-brew", tall: true) {
                // Homebrew runs the runner: the command instead of Restart.
                let m = try await c.model(status: "status-brew-old-daemon.json")
                m.selectSidebar(.settings)
                await m.refreshRunner()
                return root(m)
            },
            Scenario(name: "settings-standalone") {
                // Paid, no saved scan: Settings opened from Status as its own page.
                let m = try await c.model(inventory: nil, status: "status-user-agent-signed-in.json", appAgent: true)
                m.showStatus()
                m.openSettingsFromStatus()
                await m.refreshRunner()
                return root(m)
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
            Scenario(name: "status-old-daemon") {
                let m = try await c.model(status: "status-brew-old-daemon.json")
                m.showStatus()
                return root(m)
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
            Scenario(name: "status-uninstall-output") {
                let m = try await c.model(status: "status-user-agent-signed-in.json") {
                    var h = $0
                    h.uninstallOutput = "Scenery uninstall plan:\n  • 2 of your own tool(s) will be kept in place, just unregistered.\n  • The scenery entry will be stripped from 2 AI client config(s).\n  • The background service will be stopped and removed.\n  restored  skill:shared:notes  put back\n  restored  skill:shared:pdf-tools  put back\n  restored  ledger:claude-code  put back\n\nDone. Scenery removed.\n\nRestart your AI client(s) to apply the change."
                    return h
                }
                m.showStatus()
                await settle(0.3)
                await m.runStatusRestore()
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
            Scenario(name: "sheet-enable-failing", fit: true) {
                let inv = try inventory("inventory-unmanaged.json")
                let rows = inv.items.map { RowPresenter.make($0, managementAllowed: true) }.filter(\.flagged)
                let m = try await c.model()
                let texts = m.enableFailingTexts(for: rows)
                return sheet(EnableFailingSheet(rows: rows, title: texts.title, message: texts.body, onConfirm: {}, onCancel: {}))
            },
            Scenario(name: "sheet-upgrade", fit: true) {
                sheet(UpgradeSheet(reason: .mcp(name: "github"), onRequestDemo: {}, onEnableSync: {}, onClose: {}))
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
            Scenario(name: "sheet-conflict", fit: true) {
                let report = try decode(LocalReport.self, "local-manage-conflict.json")
                let candidates = report.results.first(where: { !$0.candidates.isEmpty })?.candidates ?? []
                return sheet(ConflictSheet(
                    group: ConflictGroup(candidates: candidates), inventory: try inventory("inventory-unmanaged.json"),
                    onKeep: { _ in }, onCancel: {}))
            },
            Scenario(name: "sheet-choose-copy", fit: true) {
                let items = try inventory("inventory-teams.json").items
                let when = Date(timeIntervalSince1970: 1_765_000_000)
                guard let choice = ChooseCopyPresentation.make(
                    ids: ["skill:claude-code:notes", "skill:shared:notes"], items: items,
                    modified: { $0.client == "shared" ? when : nil }) else { throw CocoaError(.fileReadUnknown) }
                return sheet(ChooseCopySheet(presentation: choice, onKeep: { _ in }, onShow: { _ in }, onCancel: {}))
            },
            Scenario(name: "sheet-choose-copy-mixed", fit: true) {
                // The user's own synced copy beside a differing stray folder: only the synced copy can be kept.
                let when = Date(timeIntervalSince1970: 1_765_000_000)
                let choice = ChooseCopyPresentation(name: "notes", copies: [
                    .init(id: "skill:claude-code:notes", client: "Claude Code", path: "~/.claude/skills/notes",
                          modified: when),
                    .init(id: "skill:shared:notes", client: "Shared", path: "~/.agents/skills/notes",
                          modified: when, synced: true),
                ])
                return sheet(ChooseCopySheet(presentation: choice, onKeep: { _ in }, onShow: { _ in }, onCancel: {}))
            },
            Scenario(name: "sheet-use-copy-confirm", fit: true) {
                let m = try await c.model(inventory: try c.duplicateInventory(), status: "status-user-agent-signed-in.json",
                                          appAgent: true)
                m.requestUseCopy(["skill:claude-code:notes", "skill:shared:notes"])
                guard let p = m.presentations.current?.presentation, let confirmation = m.confirmation(for: p)
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(ConfirmationSheet(confirmation: confirmation, onAnswer: { _ in }))
            },
            Scenario(name: "sheet-compare", fit: true) {
                guard var p = ComparePresentation.make(try decode(SyncCompareReport.self, "sync-compare.json"))
                else { throw CocoaError(.fileReadUnknown) }
                p.canRemoveDuplicate = true
                p.canUse = true
                return sheet(CompareSheet(presentation: p, onUse: {}, onRemove: {}, onClose: {}))
            },
            Scenario(name: "sheet-compare-long", fit: true) {
                // A longer file: two hunks, a CRLF line, a missing final newline, and an unchanged-files fold.
                guard var p = ComparePresentation.make(try longCompare()) else { throw CocoaError(.fileReadUnknown) }
                p.canRemoveDuplicate = true
                p.canUse = true
                return sheet(CompareSheet(presentation: p, onUse: {}, onRemove: {}, onClose: {}))
            },
            Scenario(name: "sheet-compare-binary", fit: true) {
                guard let p = ComparePresentation.make(try decode(SyncCompareReport.self, "sync-compare.json"))
                else { throw CocoaError(.fileReadUnknown) }
                return sheet(CompareSheet(presentation: p, onUse: {}, onRemove: {}, onClose: {}, selected: "icon.png"))
            },
            Scenario(name: "sheet-confirm-remove", fit: true) {
                let m = try await c.model(inventory: "inventory-managed.json")
                let id = try inventory("inventory-managed.json").items.first?.id ?? ""
                guard let confirmation = m.confirmation(for: .removeConfirm([id])) else { throw CocoaError(.fileReadUnknown) }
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
#endif
