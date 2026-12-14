import Foundation

/// A scan as decoded, plus the exact bytes the runner printed (saved and
/// passed back to `manage --from`).
public struct InventorySnapshot: Equatable {
    public let inventory: Inventory
    public let raw: Data

    public init(inventory: Inventory, raw: Data) {
        self.inventory = inventory
        self.raw = raw
    }
}

/// A `scenery local` report and its exit code: 0 done, 1 something failed,
/// 2 refused, 3 changed or conflict (rescan or ask).
public struct LocalCommandResult: Equatable {
    public let report: LocalReport
    public let exitCode: Int32

    public init(report: LocalReport, exitCode: Int32) {
        self.report = report
        self.exitCode = exitCode
    }
}

public enum ManageSelection: Equatable {
    case all
    case ids([String])
}

public enum RunnerError: Error, Equatable {
    /// No helper binary was found.
    case helperMissing
    /// The helper printed JSON whose `"schema"` is not 1 (nil: no schema).
    case incompatibleSchema(Int?)
    /// Killed by a signal, or the output is not the expected JSON.
    case unreadableOutput(exitCode: Int32, stderr: String)
    /// Exit 2 with no JSON: the helper did not accept the arguments.
    case usage(stderr: String)
    /// `inventory` exit 2: run as root.
    case rootRefused
    case timedOut(command: String)
    case launchFailed(String)
}

/// Everything the app asks of the runner. One implementation runs the
/// bundled helper; tests use fakes.
public protocol RunnerClient: Sendable {
    func inventory() async throws -> InventorySnapshot
    func manage(from inventoryFile: URL, selection: ManageSelection, keep: [String]) async throws -> LocalCommandResult
    func disable(_ ids: [String]) async throws -> LocalCommandResult
    func enable(_ ids: [String]) async throws -> LocalCommandResult
    func remove(_ ids: [String]) async throws -> LocalCommandResult
    func restore() async throws -> LocalCommandResult
    /// `scenery local archive --json` (read-only): what was removed from this Mac and can be added back. Exit 0.
    func archive() async throws -> LocalArchiveReport
    /// `scenery local restore-one <id>... --json`: adds archived tools back. Exit 0 restored or not found,
    /// 3 `name_taken`, 1 failed, 2 refused; each carries the usual `local` report.
    func restoreOne(_ ids: [String]) async throws -> LocalCommandResult
    /// The bundled runner's version ("2.8.3"); nil when it cannot be read.
    func runnerVersion() async -> String?
    /// `scenery doctor --json`. `registry` nil: the runner's own.
    func doctor(registry: String?) async throws -> DoctorReport
    /// `scenery sync status --json`.
    func syncStatus() async throws -> SyncStatusReport
    /// `scenery sync attention --json`; exit 0.
    func syncAttention() async throws -> SyncAttentionReport
    /// `scenery sync now --json`; exit 0 (started) and 1 (runner not running) carry a result.
    func syncNow() async throws -> SyncNowResult
    /// `scenery sync choose --keep <id> --json`; exit 0 done, 1 failed, 2 refused.
    func chooseCopy(keep id: String) async throws -> LocalCommandResult
    /// `scenery sync compare <id> --json` (read-only); exit 0 compared, 1 failed, 2 refused.
    func compareCopy(id: String) async throws -> SyncCompareResult
    /// `scenery local compare <id> --json` (read-only, free mode): the same report for the differing copies of one
    /// skill; exit 0 compared, 1 failed, 2 refused or not found.
    func compareLocalCopy(id: String) async throws -> SyncCompareResult
    /// `scenery sync choose --use <id> --json`; exit 0 done, 1 failed, 2 refused.
    func useCopy(id: String) async throws -> LocalCommandResult
    /// `scenery daemon restart --json`; exit 0, 1 and 2 all carry a result.
    func restartRunner() async throws -> RestartResult
    /// `scenery auth logout --json`; exit 0 and 1 carry a result.
    func signOut(registry: String?) async throws -> SignOutResult
}

public extension RunnerClient {
    func runnerVersion() async -> String? { nil }
    func archive() async throws -> LocalArchiveReport { throw RunnerError.helperMissing }
    func restoreOne(_ ids: [String]) async throws -> LocalCommandResult { throw RunnerError.helperMissing }
    func doctor(registry: String?) async throws -> DoctorReport { throw RunnerError.helperMissing }
    func syncStatus() async throws -> SyncStatusReport { throw RunnerError.helperMissing }
    func syncAttention() async throws -> SyncAttentionReport { throw RunnerError.helperMissing }
    func syncNow() async throws -> SyncNowResult { throw RunnerError.helperMissing }
    func chooseCopy(keep id: String) async throws -> LocalCommandResult { throw RunnerError.helperMissing }
    func compareCopy(id: String) async throws -> SyncCompareResult { throw RunnerError.helperMissing }
    func compareLocalCopy(id: String) async throws -> SyncCompareResult { throw RunnerError.helperMissing }
    func useCopy(id: String) async throws -> LocalCommandResult { throw RunnerError.helperMissing }
    func restartRunner() async throws -> RestartResult { throw RunnerError.helperMissing }
    func signOut(registry: String?) async throws -> SignOutResult { throw RunnerError.helperMissing }
}
