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
