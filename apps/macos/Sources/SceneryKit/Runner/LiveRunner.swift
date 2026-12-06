import Foundation

/// Stands in when no helper exists: every command fails with `helperMissing`
/// so the screens show an error state instead of a spinner.
public struct MissingHelperRunner: RunnerClient, MarketClient {
    public init() {}

    public func inventory() async throws -> InventorySnapshot { throw RunnerError.helperMissing }
    public func manage(from inventoryFile: URL, selection: ManageSelection, keep: [String]) async throws -> LocalCommandResult {
        throw RunnerError.helperMissing
    }
    public func disable(_ ids: [String]) async throws -> LocalCommandResult { throw RunnerError.helperMissing }
    public func enable(_ ids: [String]) async throws -> LocalCommandResult { throw RunnerError.helperMissing }
    public func remove(_ ids: [String]) async throws -> LocalCommandResult { throw RunnerError.helperMissing }
    public func restore() async throws -> LocalCommandResult { throw RunnerError.helperMissing }

    public func marketList() async throws -> MarketCommandResult { throw RunnerError.helperMissing }
    public func marketPlan(_ itemID: String) async throws -> MarketCommandResult { throw RunnerError.helperMissing }
    public func marketAdd(_ input: String) async throws -> MarketCommandResult { throw RunnerError.helperMissing }
    public func marketRefresh(_ sourceID: String) async throws -> MarketCommandResult { throw RunnerError.helperMissing }
    public func marketRemove(_ sourceID: String) async throws -> MarketCommandResult { throw RunnerError.helperMissing }
    public func marketInstall(_ itemIDs: [String], acceptFindings: Bool) async throws -> MarketCommandResult {
        throw RunnerError.helperMissing
    }
    public func marketUpdate(_ itemIDs: [String], acceptFindings: Bool) async throws -> MarketCommandResult {
        throw RunnerError.helperMissing
    }
    public func marketUninstall(_ itemIDs: [String]) async throws -> MarketCommandResult { throw RunnerError.helperMissing }
}

public enum LiveRunner {
    /// The runner the app uses: the bundled helper, or `MissingHelperRunner`.
    public static func make(bundleURL: URL, environment: [String: String], registry: URL) -> RunnerClient {
        guard let helper = HelperLocator.resolve(bundleURL: bundleURL, environment: environment) else {
            return MissingHelperRunner()
        }
        return ProcessRunnerClient(helper: helper, registry: registry, baseEnvironment: environment)
    }

    /// The Marketplace's runner: the bundled helper, or `MissingHelperRunner`.
    public static func makeMarket(bundleURL: URL, environment: [String: String], registry: URL) -> MarketClient {
        guard let helper = HelperLocator.resolve(bundleURL: bundleURL, environment: environment) else {
            return MissingHelperRunner()
        }
        return ProcessRunnerClient(helper: helper, registry: registry, baseEnvironment: environment)
    }
}
