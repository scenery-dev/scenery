import Foundation

/// Everything the app asks of `scenery market`. One implementation runs the
/// bundled helper; tests use fakes.
public protocol MarketClient: Sendable {
    /// Offline: the linked repositories and their catalogs.
    func marketList() async throws -> MarketCommandResult
    /// Offline, read-only: what installing this plugin would do in each client (`market plan`).
    func marketPlan(_ itemID: String) async throws -> MarketCommandResult
    /// Downloads a public GitHub repository (`owner/repo` or any GitHub URL) and links it.
    func marketAdd(_ input: String) async throws -> MarketCommandResult
    func marketRefresh(_ sourceID: String) async throws -> MarketCommandResult
    func marketRemove(_ sourceID: String) async throws -> MarketCommandResult
    func marketInstall(_ itemIDs: [String], acceptFindings: Bool) async throws -> MarketCommandResult
    func marketUpdate(_ itemIDs: [String], acceptFindings: Bool) async throws -> MarketCommandResult
    func marketUninstall(_ itemIDs: [String]) async throws -> MarketCommandResult
}
