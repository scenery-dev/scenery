import Foundation
@testable import SceneryKit

/// A `RunnerClient` that answers from the shared fixtures and records each
/// call. Later view-model tests drive it.
final class FakeRunnerClient: RunnerClient, @unchecked Sendable {
    enum Call: Equatable {
        case inventory
        case manage(URL, ManageSelection, [String])
        case disable([String]), enable([String]), remove([String])
        case restore
    }

    private let lock = NSLock()
    private var recorded: [Call] = []

    var inventoryResult: Result<InventorySnapshot, RunnerError>
    var localResult: Result<LocalCommandResult, RunnerError>

    init(inventory: String = "inventory-unmanaged.json", local: String = "local-manage-keep.json") throws {
        let raw = try Fixtures.data(inventory)
        inventoryResult = .success(InventorySnapshot(inventory: try Fixtures.inventory(inventory), raw: raw))
        localResult = .success(LocalCommandResult(
            report: try Fixtures.report(local), exitCode: try Fixtures.entry(local).exit))
    }

    var calls: [Call] {
        lock.lock()
        defer { lock.unlock() }
        return recorded
    }

    private func record(_ call: Call) {
        lock.lock()
        recorded.append(call)
        lock.unlock()
    }

    func inventory() async throws -> InventorySnapshot {
        record(.inventory)
        return try inventoryResult.get()
    }

    func manage(from inventoryFile: URL, selection: ManageSelection, keep: [String]) async throws -> LocalCommandResult {
        record(.manage(inventoryFile, selection, keep))
        return try localResult.get()
    }

    func disable(_ ids: [String]) async throws -> LocalCommandResult {
        record(.disable(ids))
        return try localResult.get()
    }

    func enable(_ ids: [String]) async throws -> LocalCommandResult {
        record(.enable(ids))
        return try localResult.get()
    }

    func remove(_ ids: [String]) async throws -> LocalCommandResult {
        record(.remove(ids))
        return try localResult.get()
    }

    func restore() async throws -> LocalCommandResult {
        record(.restore)
        return try localResult.get()
    }
}
