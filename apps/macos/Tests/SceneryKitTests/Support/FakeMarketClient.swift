import Foundation
@testable import SceneryKit

/// A `MarketClient` that answers from the shared fixtures and records each call.
final class FakeMarketClient: MarketClient, @unchecked Sendable {
    enum Call: Equatable {
        case list
        case plan(String)
        case add(String), refresh(String), remove(String)
        case install([String], Bool), update([String], Bool)
        case uninstall([String])
    }

    private let lock = NSLock()
    private var recorded: [Call] = []

    var planResult: Result<MarketCommandResult, RunnerError>
    var listResult: Result<MarketCommandResult, RunnerError>
    var addResult: Result<MarketCommandResult, RunnerError>
    var refreshResult: Result<MarketCommandResult, RunnerError>
    var removeResult: Result<MarketCommandResult, RunnerError>
    var installResults: [Result<MarketCommandResult, RunnerError>]
    var updateResult: Result<MarketCommandResult, RunnerError>
    var uninstallResult: Result<MarketCommandResult, RunnerError>
    /// Awaited inside every call (to hold a command open).
    var gate: (@Sendable () async -> Void)?

    init(list: String = "market-add.json", add: String = "market-add.json", refresh: String = "market-refresh.json",
         remove: String = "market-remove.json", install: [String] = ["market-install.json"],
         update: String = "market-update.json", uninstall: String = "market-uninstall.json",
         plan: String = "market-plan.json") throws {
        planResult = .success(try Fixtures.market(plan))
        listResult = .success(try Fixtures.market(list))
        addResult = .success(try Fixtures.market(add))
        refreshResult = .success(try Fixtures.market(refresh))
        removeResult = .success(try Fixtures.market(remove))
        installResults = try install.map { .success(try Fixtures.market($0)) }
        updateResult = .success(try Fixtures.market(update))
        uninstallResult = .success(try Fixtures.market(uninstall))
    }

    var calls: [Call] { lock.lock(); defer { lock.unlock() }; return recorded }

    private func note(_ c: Call) { lock.lock(); recorded.append(c); lock.unlock() }

    private func record(_ c: Call) async {
        note(c)
        await gate?()
    }

    private func nextInstall() -> Result<MarketCommandResult, RunnerError> {
        lock.lock()
        defer { lock.unlock() }
        return installResults.count > 1 ? installResults.removeFirst() : installResults[0]
    }

    func marketList() async throws -> MarketCommandResult { await record(.list); return try listResult.get() }
    func marketPlan(_ itemID: String) async throws -> MarketCommandResult { await record(.plan(itemID)); return try planResult.get() }
    func marketAdd(_ input: String) async throws -> MarketCommandResult { await record(.add(input)); return try addResult.get() }
    func marketRefresh(_ sourceID: String) async throws -> MarketCommandResult {
        await record(.refresh(sourceID)); return try refreshResult.get()
    }
    func marketRemove(_ sourceID: String) async throws -> MarketCommandResult {
        await record(.remove(sourceID)); return try removeResult.get()
    }
    func marketInstall(_ itemIDs: [String], acceptFindings: Bool) async throws -> MarketCommandResult {
        await record(.install(itemIDs, acceptFindings))
        return try nextInstall().get()
    }
    func marketUpdate(_ itemIDs: [String], acceptFindings: Bool) async throws -> MarketCommandResult {
        await record(.update(itemIDs, acceptFindings)); return try updateResult.get()
    }
    func marketUninstall(_ itemIDs: [String]) async throws -> MarketCommandResult {
        await record(.uninstall(itemIDs)); return try uninstallResult.get()
    }
}
