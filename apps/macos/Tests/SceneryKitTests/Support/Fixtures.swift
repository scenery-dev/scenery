import Foundation
@testable import SceneryKit

/// The shared runner fixtures in `apps/macos/Fixtures/runner/`, written by the
/// Rust test `crates/scenery-cli/tests/app_contract.rs`.
enum Fixtures {
    struct Entry: Decodable, Equatable {
        let file: String
        let argv: [String]
        let exit: Int32
    }

    /// `apps/macos/`, found from this source file.
    static let packageRoot: URL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()  // Support
        .deletingLastPathComponent()  // SceneryKitTests
        .deletingLastPathComponent()  // Tests
        .deletingLastPathComponent()  // apps/macos

    static let directory = packageRoot.appendingPathComponent("Fixtures/runner")

    static func manifest() throws -> [Entry] {
        try JSONDecoder().decode([Entry].self, from: data("manifest.json"))
    }

    static func entry(_ file: String) throws -> Entry {
        guard let e = try manifest().first(where: { $0.file == file }) else {
            throw CocoaError(.fileNoSuchFile)
        }
        return e
    }

    static func data(_ file: String) throws -> Data {
        try Data(contentsOf: directory.appendingPathComponent(file))
    }

    static func inventory(_ file: String) throws -> Inventory {
        try RunnerJSON.decoder().decode(Inventory.self, from: data(file))
    }

    static func report(_ file: String) throws -> LocalReport {
        try RunnerJSON.decoder().decode(LocalReport.self, from: data(file))
    }
}

extension Fixtures {
    /// `scenery status --json` (`status-*.json`).
    static func status(_ file: String) throws -> RunnerStatus {
        try RunnerJSON.decoder().decode(RunnerStatus.self, from: data(file))
    }

    /// `scenery daemon uninstall --json` (`remove-agent-*.json`).
    /// `scenery daemon uninstall --json` (`remove-agent-*.json`), with the
    /// exit code the manifest recorded.
    static func removal(_ file: String) throws -> AgentRemoval {
        var r = try RunnerJSON.decoder().decode(AgentRemoval.self, from: data(file))
        r.exitCode = try entry(file).exit
        return r
    }
}

extension Fixtures {
    /// `scenery market … --json` (`market-*.json`), with the exit code the manifest recorded.
    static func market(_ file: String) throws -> MarketCommandResult {
        MarketCommandResult(
            report: try RunnerJSON.decoder().decode(MarketReport.self, from: data(file)),
            exitCode: try entry(file).exit)
    }
}

extension Fixtures {
    /// A plan fixture changed to match a catalog it was not recorded against (for a test that needs a mismatch fixed up); as the app would read it for the catalog in `catalogFile`: the card only shows a plan whose
    /// commit and plugin hash are the catalog entry's, and the recorded files come from different moments.
    static func plan(_ planFile: String, alignedTo catalogFile: String) throws -> MarketCommandResult {
        try plan(planFile, alignedTo: market(catalogFile).report)
    }

    static func plan(_ planFile: String, alignedTo catalog: MarketReport) throws -> MarketCommandResult {
        let recorded = try market(planFile)
        guard let plan = recorded.report.plan,
              let source = catalog.sources.first(where: { $0.items.contains { $0.id == plan.itemId } }),
              let item = source.items.first(where: { $0.id == plan.itemId }) else { return recorded }
        let aligned = PluginPlan(itemId: plan.itemId, name: plan.name, version: plan.version, repo: plan.repo,
                                 commit: source.commit, contentHash: item.contentHash ?? plan.contentHash,
                                 check: plan.check, clients: plan.clients)
        let r = recorded.report
        return MarketCommandResult(
            report: MarketReport(schema: r.schema, command: r.command, presence: r.presence, sources: r.sources,
                                 results: r.results, plan: aligned),
            exitCode: recorded.exitCode)
    }

    /// A market fixture after the repository moved: its commit, and every plugin's hash, changed.
    static func moved(_ file: String) throws -> MarketCommandResult {
        var object = try JSONSerialization.jsonObject(with: data(file)) as? [String: Any] ?? [:]
        var sources = object["sources"] as? [[String: Any]] ?? []
        for i in sources.indices {
            sources[i]["commit"] = "feedface00000000000000000000000000000000"
            var items = sources[i]["items"] as? [[String: Any]] ?? []
            for j in items.indices where items[j]["kind"] as? String == "plugin" {
                if let h = items[j]["content_hash"] as? String { items[j]["content_hash"] = "moved-" + h }
            }
            sources[i]["items"] = items
        }
        object["sources"] = sources
        let report = try RunnerJSON.decoder().decode(MarketReport.self, from: JSONSerialization.data(withJSONObject: object))
        return MarketCommandResult(report: report, exitCode: try entry(file).exit)
    }
}

extension Fixtures {
    static func doctor(_ file: String) throws -> DoctorReport {
        try RunnerJSON.decoder().decode(DoctorReport.self, from: data(file))
    }

    static func syncStatus(_ file: String) throws -> SyncStatusReport {
        try RunnerJSON.decoder().decode(SyncStatusReport.self, from: data(file))
    }

    static func restart(_ file: String) throws -> RestartResult {
        var r = try RunnerJSON.decoder().decode(RestartResult.self, from: data(file))
        r.exitCode = try entry(file).exit
        return r
    }

    static func signOut(_ file: String) throws -> SignOutResult {
        var r = try RunnerJSON.decoder().decode(SignOutResult.self, from: data(file))
        r.exitCode = try entry(file).exit
        return r
    }
}

extension Fixtures {
    static func syncAttention(_ file: String) throws -> SyncAttentionReport {
        try RunnerJSON.decoder().decode(SyncAttentionReport.self, from: data(file))
    }

    /// `scenery local archive --json` (`local-archive*.json`).
    static func archive(_ file: String) throws -> LocalArchiveReport {
        try RunnerJSON.decoder().decode(LocalArchiveReport.self, from: data(file))
    }

    static func syncNow(_ file: String) throws -> SyncNowResult {
        try RunnerJSON.decoder().decode(SyncNowResult.self, from: data(file))
    }

    /// `scenery sync choose … --json`, with the exit code the manifest recorded.
    static func syncChoose(_ file: String) throws -> LocalCommandResult {
        LocalCommandResult(report: try report(file), exitCode: try entry(file).exit)
    }
}

extension Fixtures {
    /// Hand-written inventories for app-only cases the runner fixtures do not cover (`apps/macos/Fixtures/app/`).
    static let appDirectory = packageRoot.appendingPathComponent("Fixtures/app")

    static func appInventory(_ file: String) throws -> Inventory {
        try RunnerJSON.decoder().decode(Inventory.self, from: Data(contentsOf: appDirectory.appendingPathComponent(file)))
    }
}
