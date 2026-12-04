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
                        try await draw(view, size: scenario.fit ? nil : size, dark: dark, to: file)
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

        /// A model over fixtures with its own scratch folder. `inventory` nil: no saved scan.
        func model(inventory: String? = "inventory-unmanaged.json", local: String = "local-manage-keep.json",
                   status: String? = nil, started: Bool = true, disable: String? = nil, later: [String] = [],
                   makeBackups: Bool = false, handover: ((FixtureHandover) -> FixtureHandover)? = nil) async throws -> AppModel {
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
            let model = AppModel(
                runner: FixtureRunner(inventoryFile: inventory ?? "inventory-unmanaged.json", localFile: local,
                                      disableFile: disable, later: later),
                scans: scans, appState: AppStateStore(folder: folder),
                appVersion: "2.8.3", machineName: { nil },
                handover: status.map { handover?(FixtureHandover(statusFile: $0)) ?? FixtureHandover(statusFile: $0) },
                bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"), home: home)
            if started { await model.start() }
            return model
        }
    }

    private static func inventory(_ file: String) throws -> Inventory { try decode(Inventory.self, file) }

    private static func sheet<V: View>(_ v: V) -> AnyView {
        AnyView(v)
    }

    private static func scenarios(_ c: Context) -> [Scenario] {
        func root(_ model: AppModel) -> AnyView { AnyView(ShellPreview(model: model)) }
        return [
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
            Scenario(name: "results-managed") { root(try await c.model(inventory: "inventory-managed.json")) },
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
            Scenario(name: "status-signed-in") {
                let m = try await c.model(status: "status-user-agent-signed-in.json")
                m.showStatus()
                return root(m)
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
                    h.uninstallOutput = "Restoring skills...\n  restored 3 skills\nRemoved the launch agent.\nDone."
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
