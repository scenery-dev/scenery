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
    /// Hand-written runner JSON for commands not yet in the runner
    /// (`Fixtures/expected/`, the FREE 3 contract).
    static let expectedDirectory = packageRoot.appendingPathComponent("Fixtures/expected")

    static func expectedManifest() throws -> [Entry] {
        try JSONDecoder().decode([Entry].self, from: expected("manifest.json"))
    }

    static func expected(_ file: String) throws -> Data {
        try Data(contentsOf: expectedDirectory.appendingPathComponent(file))
    }

    static func status(_ file: String) throws -> RunnerStatus {
        try RunnerJSON.decoder().decode(RunnerStatus.self, from: expected(file))
    }
}
