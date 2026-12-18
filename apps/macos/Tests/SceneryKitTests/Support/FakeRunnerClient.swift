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
        case doctor(String?), syncStatus, syncAttention, syncNow, chooseCopy(String), restartRunner, signOut(String?)
        case compareCopy(String), compareLocalCopy(String), useCopy(String)
        case archive, restoreOne([String])
    }

    private let lock = NSLock()
    private var recorded: [Call] = []

    var inventoryResult: Result<InventorySnapshot, RunnerError>
    var localResult: Result<LocalCommandResult, RunnerError>
    var doctorResult: Result<DoctorReport, RunnerError> = .failure(.helperMissing)
    var syncStatusResult: Result<SyncStatusReport, RunnerError> = .failure(.helperMissing)
    var syncAttentionResult: Result<SyncAttentionReport, RunnerError> = .failure(.helperMissing)
    var syncNowResult: Result<SyncNowResult, RunnerError> = .failure(.helperMissing)
    var chooseCopyResult: Result<LocalCommandResult, RunnerError> = .failure(.helperMissing)
    var restartResult: Result<RestartResult, RunnerError> = .failure(.helperMissing)
    var compareResult: Result<SyncCompareResult, RunnerError> = .failure(.helperMissing)
    var compareLocalResult: Result<SyncCompareResult, RunnerError> = .failure(.helperMissing)
    var useResult: Result<LocalCommandResult, RunnerError> = .failure(.helperMissing)
    var signOutResult: Result<SignOutResult, RunnerError> = .failure(.helperMissing)
    var archiveResult: Result<LocalArchiveReport, RunnerError> = .failure(.helperMissing)
    var restoreOneResult: Result<LocalCommandResult, RunnerError> = .failure(.helperMissing)
    /// An answer for one id of `restoreOne`, ahead of `restoreOneResult` (a selection where one is refused).
    var restoreOneByID: [String: Result<LocalCommandResult, RunnerError>] = [:]
    /// `restartRunner()` waits here first when set.
    var restartGate: RestartGate?
    /// Runs inside `syncAttention` (a test posts a notification while a read is running).
    var onSyncAttention: (@MainActor () -> Void)?
    /// Awaited inside `syncNow` (a test taps "Sync now" again while one is in flight).
    var onSyncNow: (@MainActor () async -> Void)?
    /// Runs when `remove` / `restoreOne` is called (a test changes what the next scan lists).
    var onRemove: (() -> Void)?
    var onRestoreOne: (() -> Void)?
    /// Runs when `signOut` is called (a test changes what `status` answers next).
    var onSignOut: (() -> Void)?

    init(inventory: String = "inventory-unmanaged.json", local: String = "local-manage-keep.json") throws {
        let raw = try Fixtures.data(inventory)
        inventoryResult = .success(InventorySnapshot(inventory: try Fixtures.inventory(inventory), raw: raw))
        localResult = .success(LocalCommandResult(
            report: try Fixtures.report(local), exitCode: try Fixtures.entry(local).exit))
    }

    /// Makes these items ones installed from the Marketplace: their Remove cannot be undone in the app, so it
    /// asks first (what the confirmation tests need).
    func fromMarketplace(_ ids: Set<String>) {
        guard case .success(let s) = inventoryResult else { return }
        let inv = s.inventory
        let items = inv.items.map { i in
            guard ids.contains(i.id) else { return i }
            return InventoryItem(
                id: i.id, kind: i.kind, client: i.client, name: i.name, path: i.path, contentHash: i.contentHash,
                state: i.state, enabled: i.enabled, marketplace: i.marketplace, protected: i.protected,
                paidOnly: i.paidOnly, check: i.check,
                source: InventorySource(origin: "local_market", repo: "o/r", commit: "abc1234",
                                        itemId: "market:o/r:skill:skills/\(i.name)"),
                clients: i.clients, parts: i.parts, sync: i.sync)
        }
        inventoryResult = .success(InventorySnapshot(
            inventory: Inventory(schema: inv.schema, runnerVersion: inv.runnerVersion, scannedAt: inv.scannedAt,
                                 items: items, syncUnavailable: inv.syncUnavailable),
            raw: s.raw))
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

    /// Runs once, inside the first `inventory` call (a test clicks the menu while a scan is running).
    var onInventory: (@MainActor () -> Void)?
    /// Whether the task running `inventory` was cancelled (it would be SIGTERM to the real process).
    private(set) var inventoryObservedCancellation = false

    func inventory() async throws -> InventorySnapshot {
        record(.inventory)
        if let hook = onInventory {
            onInventory = nil
            await MainActor.run { hook() }
        }
        if Task.isCancelled { inventoryObservedCancellation = true }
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
        onRemove?()
        return try localResult.get()
    }

    func restore() async throws -> LocalCommandResult {
        record(.restore)
        return try localResult.get()
    }

    func archive() async throws -> LocalArchiveReport {
        record(.archive)
        return try archiveResult.get()
    }

    func restoreOne(_ ids: [String]) async throws -> LocalCommandResult {
        record(.restoreOne(ids))
        onRestoreOne?()
        if ids.count == 1, let own = restoreOneByID[ids[0]] { return try own.get() }
        return try restoreOneResult.get()
    }

    func doctor(registry: String?) async throws -> DoctorReport {
        record(.doctor(registry))
        return try doctorResult.get()
    }

    func syncStatus() async throws -> SyncStatusReport {
        record(.syncStatus)
        return try syncStatusResult.get()
    }

    func syncAttention() async throws -> SyncAttentionReport {
        record(.syncAttention)
        if let hook = onSyncAttention { await MainActor.run { hook() } }
        return try syncAttentionResult.get()
    }

    func syncNow() async throws -> SyncNowResult {
        record(.syncNow)
        if let hook = onSyncNow { await hook() }
        return try syncNowResult.get()
    }

    func chooseCopy(keep id: String) async throws -> LocalCommandResult {
        record(.chooseCopy(id))
        return try chooseCopyResult.get()
    }

    func compareLocalCopy(id: String) async throws -> SyncCompareResult {
        record(.compareLocalCopy(id))
        return try compareLocalResult.get()
    }

    func compareCopy(id: String) async throws -> SyncCompareResult {
        record(.compareCopy(id))
        return try compareResult.get()
    }

    func useCopy(id: String) async throws -> LocalCommandResult {
        record(.useCopy(id))
        return try useResult.get()
    }

    func restartRunner() async throws -> RestartResult {
        record(.restartRunner)
        await restartGate?.wait()
        return try restartResult.get()
    }

    func signOut(registry: String?) async throws -> SignOutResult {
        record(.signOut(registry))
        onSignOut?()
        return try signOutResult.get()
    }
}

/// Holds a call until a test opens it.
final class RestartGate: @unchecked Sendable {
    private let lock = NSLock()
    private var opened = false
    private var waiting: [CheckedContinuation<Void, Never>] = []

    func wait() async {
        await withCheckedContinuation { (c: CheckedContinuation<Void, Never>) in
            lock.lock()
            if opened {
                lock.unlock()
                c.resume()
            } else {
                waiting.append(c)
                lock.unlock()
            }
        }
    }

    func open() {
        lock.lock()
        opened = true
        let all = waiting
        waiting = []
        lock.unlock()
        all.forEach { $0.resume() }
    }
}
