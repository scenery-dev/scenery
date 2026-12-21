import Foundation

/// Runs the bundled `scenery` helper with `--json`. The parent environment
/// is passed through unchanged (`HOME` included) plus
/// `SCENERY_REGISTRY_URL`, and only output with `"schema": 1` is read.
public struct ProcessRunnerClient: RunnerClient, MarketClient {
    static let versionTimeout: TimeInterval = 10
    static let inventoryTimeout: TimeInterval = 120
    static let localTimeout: TimeInterval = 300
    static let doctorTimeout: TimeInterval = 60
    static let syncStatusTimeout: TimeInterval = 30
    static let syncNowTimeout: TimeInterval = 30
    static let restartTimeout: TimeInterval = 60
    static let signOutTimeout: TimeInterval = 60
    /// `market add` and `market refresh` download a repository.
    static let marketFetchTimeout: TimeInterval = 600

    private let helper: URL
    private let registry: URL
    private let executor: CommandExecutor
    private let baseEnvironment: [String: String]

    public init(helper: URL, registry: URL, executor: CommandExecutor = ProcessExecutor(),
                baseEnvironment: [String: String] = ProcessInfo.processInfo.environment) {
        self.helper = helper
        self.registry = registry
        self.executor = executor
        self.baseEnvironment = baseEnvironment
    }

    private var environment: [String: String] { RunnerEnvironment.forRunner(base: baseEnvironment, registry: registry) }

    public func inventory() async throws -> InventorySnapshot {
        let out = try await executor.run(
            helper, ["inventory", "--json"], environment: environment, timeout: Self.inventoryTimeout)
        if out.terminatedBySignal { throw unreadable(out) }
        if out.exitCode == 2 { throw RunnerError.rootRefused }
        let inventory = try decode(Inventory.self, out)
        return InventorySnapshot(inventory: inventory, raw: out.stdout)
    }

    public func runnerVersion() async -> String? {
        guard let out = try? await executor.run(
            helper, ["--version"], environment: environment, timeout: Self.versionTimeout),
            !out.terminatedBySignal, out.exitCode == 0,
            let text = String(data: out.stdout, encoding: .utf8)
        else { return nil }
        return AboutInfo.runnerVersion(fromOutput: text)
    }

    /// Each id in the `--id=<id>` and `--keep=<id>` form, so none can be read as a flag.
    public func manage(from inventoryFile: URL, selection: ManageSelection, keep: [String]) async throws -> LocalCommandResult {
        var args = ["manage", "--from", inventoryFile.path]
        switch selection {
        case .all:
            args.append("--all")
        case .ids(let ids):
            try Self.checkIDs(ids)
            args += ids.map { "--id=" + $0 }
        }
        try Self.checkIDs(keep)
        args += keep.map { "--keep=" + $0 }
        return try await local(args)
    }

    public func disable(_ ids: [String]) async throws -> LocalCommandResult {
        try Self.checkIDs(ids)
        return try await local(["disable"], values: ids)
    }

    public func enable(_ ids: [String]) async throws -> LocalCommandResult {
        try Self.checkIDs(ids)
        return try await local(["enable"], values: ids)
    }

    public func remove(_ ids: [String]) async throws -> LocalCommandResult {
        try Self.checkIDs(ids)
        return try await local(["remove"], values: ids)
    }

    public func restore() async throws -> LocalCommandResult {
        try await local(["restore"])
    }

    /// Exit 0 with the list; exit 1 (the runner's data cannot be read, words on stderr) and anything else is
    /// unreadable output.
    public func archive() async throws -> LocalArchiveReport {
        let out = try await executor.run(
            helper, ["local", "archive", "--json"], environment: environment, timeout: Self.syncStatusTimeout)
        if out.terminatedBySignal { throw unreadable(out) }
        guard out.exitCode == 0 else { throw failure(out) }
        return try decode(LocalArchiveReport.self, out)
    }

    public func restoreOne(_ ids: [String]) async throws -> LocalCommandResult {
        try Self.checkIDs(ids)
        return try await local(["restore-one"], values: ids)
    }

    /// `scenery local <args> --json [-- <values>]`. Exit 0, 1, 2 and 3 all
    /// carry a report; exit 2 with nothing on stdout is a usage error.
    /// `values` are the positional values: after `--`, so none can be read as
    /// a flag.
    private func local(_ args: [String], values: [String] = []) async throws -> LocalCommandResult {
        let out = try await executor.run(
            helper, ["local"] + args + ["--json"] + Self.afterFlags(values),
            environment: environment, timeout: Self.localTimeout)
        if out.terminatedBySignal { throw unreadable(out) }
        if out.exitCode == 2 && isBlank(out.stdout) {
            throw RunnerError.usage(stderr: text(out.stderr))
        }
        let report = try decode(LocalReport.self, out)
        guard (0...3).contains(out.exitCode) else { throw unreadable(out) }
        return LocalCommandResult(report: report, exitCode: out.exitCode)
    }

    // MARK: Runner controls

    public func doctor(registry: String?) async throws -> DoctorReport {
        let args = ["doctor"] + (registry.map { ["--registry-url", $0] } ?? []) + ["--json"]
        let out = try await executor.run(helper, args, environment: environment, timeout: Self.doctorTimeout)
        if out.terminatedBySignal { throw unreadable(out) }
        guard out.exitCode == 0 else { throw failure(out) }
        return try decode(DoctorReport.self, out)
    }

    /// Exit 1 with a plain message on stderr (no JSON) when its data is
    /// missing or locked: reported as unreadable output.
    public func syncStatus() async throws -> SyncStatusReport {
        let out = try await executor.run(
            helper, ["sync", "status", "--json"], environment: environment, timeout: Self.syncStatusTimeout)
        if out.terminatedBySignal { throw unreadable(out) }
        guard out.exitCode == 0 else { throw failure(out) }
        return try decode(SyncStatusReport.self, out)
    }

    /// Exit 0 with the report; anything else is unreadable output.
    public func syncAttention() async throws -> SyncAttentionReport {
        let out = try await executor.run(
            helper, ["sync", "attention", "--json"], environment: environment, timeout: Self.syncStatusTimeout)
        if out.terminatedBySignal { throw unreadable(out) }
        guard out.exitCode == 0 else { throw failure(out) }
        return try decode(SyncAttentionReport.self, out)
    }

    /// Exit 0 started, 1 the runner is not running: both carry a result.
    public func syncNow() async throws -> SyncNowResult {
        let out = try await executor.run(
            helper, ["sync", "now", "--json"], environment: environment, timeout: Self.syncNowTimeout)
        if out.terminatedBySignal { throw unreadable(out) }
        guard (0...1).contains(out.exitCode) else { throw failure(out) }
        return try decode(SyncNowResult.self, out)
    }

    /// Exit 0 to 3 carry a report (2 refused, 1 failed); exit 2 with nothing
    /// on stdout is a usage error.
    /// The id in the `--keep=<id>` form, so it can never be read as a flag.
    public func chooseCopy(keep id: String) async throws -> LocalCommandResult {
        try Self.checkIDs([id])
        return try await syncChoose(["--keep=" + id])
    }

    /// Like `chooseCopy`: exit 0 to 3 carry a report; exit 2 with nothing on stdout is a usage error.
    public func useCopy(id: String) async throws -> LocalCommandResult {
        try Self.checkIDs([id])
        return try await syncChoose(["--use=" + id])
    }

    /// Read-only. Exit 0 compared, 1 failed and 2 refused carry a report; exit 2 with nothing on stdout is a
    /// usage error; anything else is unreadable output.
    /// The id goes after `--`.
    public func compareCopy(id: String) async throws -> SyncCompareResult {
        try Self.checkIDs([id])
        let out = try await executor.run(
            helper, ["sync", "compare", "--json"] + Self.afterFlags([id]), environment: environment,
            timeout: Self.localTimeout)
        if out.terminatedBySignal { throw unreadable(out) }
        if out.exitCode == 2 && isBlank(out.stdout) {
            throw RunnerError.usage(stderr: text(out.stderr))
        }
        guard (0...2).contains(out.exitCode) else { throw unreadable(out) }
        return SyncCompareResult(report: try decode(SyncCompareReport.self, out), exitCode: out.exitCode)
    }

    /// Read-only, free mode. Same exit codes and report as `compareCopy`; the id goes after `--`.
    public func compareLocalCopy(id: String) async throws -> SyncCompareResult {
        try Self.checkIDs([id])
        let out = try await executor.run(
            helper, ["local", "compare", "--json", "--", id], environment: environment, timeout: Self.localTimeout)
        if out.terminatedBySignal { throw unreadable(out) }
        if out.exitCode == 2 && isBlank(out.stdout) {
            throw RunnerError.usage(stderr: text(out.stderr))
        }
        guard (0...2).contains(out.exitCode) else { throw unreadable(out) }
        return SyncCompareResult(report: try decode(SyncCompareReport.self, out), exitCode: out.exitCode)
    }

    private func syncChoose(_ args: [String]) async throws -> LocalCommandResult {
        let out = try await executor.run(
            helper, ["sync", "choose"] + args + ["--json"], environment: environment, timeout: Self.localTimeout)
        if out.terminatedBySignal { throw unreadable(out) }
        if out.exitCode == 2 && isBlank(out.stdout) {
            throw RunnerError.usage(stderr: text(out.stderr))
        }
        let report = try decode(LocalReport.self, out)
        guard (0...3).contains(out.exitCode) else { throw unreadable(out) }
        return LocalCommandResult(report: report, exitCode: out.exitCode)
    }

    public func restartRunner() async throws -> RestartResult {
        let out = try await executor.run(
            helper, ["daemon", "restart", "--json"], environment: environment, timeout: Self.restartTimeout)
        if out.terminatedBySignal { throw unreadable(out) }
        guard (0...2).contains(out.exitCode) else { throw unreadable(out) }
        var result = try decode(RestartResult.self, out)
        result.exitCode = out.exitCode
        return result
    }

    public func signOut(registry: String?) async throws -> SignOutResult {
        let args = ["auth", "logout"] + (registry.map { ["--registry-url", $0] } ?? []) + ["--json"]
        let out = try await executor.run(helper, args, environment: environment, timeout: Self.signOutTimeout)
        if out.terminatedBySignal { throw unreadable(out) }
        guard (0...1).contains(out.exitCode) else { throw failure(out) }
        var result = try decode(SignOutResult.self, out)
        result.exitCode = out.exitCode
        return result
    }

    // MARK: Market

    public func marketList() async throws -> MarketCommandResult { try await market(["list"]) }

    public func marketPlan(_ itemID: String) async throws -> MarketCommandResult {
        try Self.checkIDs([itemID])
        return try await market(["plan"], values: [itemID])
    }

    public func marketAdd(_ input: String) async throws -> MarketCommandResult {
        try await market(["add"], values: [input], timeout: Self.marketFetchTimeout)
    }

    public func marketRefresh(_ sourceID: String) async throws -> MarketCommandResult {
        try await market(["refresh"], values: [sourceID], timeout: Self.marketFetchTimeout)
    }

    public func marketRemove(_ sourceID: String) async throws -> MarketCommandResult {
        try await market(["remove"], values: [sourceID])
    }

    public func marketInstall(_ itemIDs: [String], acceptFindings: Bool) async throws -> MarketCommandResult {
        try Self.checkIDs(itemIDs)
        return try await market(["install"] + (acceptFindings ? ["--accept-findings"] : []), values: itemIDs)
    }

    public func marketUpdate(_ itemIDs: [String], acceptFindings: Bool) async throws -> MarketCommandResult {
        try Self.checkIDs(itemIDs)
        return try await market(["update"] + (acceptFindings ? ["--accept-findings"] : []), values: itemIDs)
    }

    public func marketUninstall(_ itemIDs: [String]) async throws -> MarketCommandResult {
        try Self.checkIDs(itemIDs)
        return try await market(["uninstall"], values: itemIDs)
    }

    /// The kinds of id the runner prints (`inventory`, `local archive`, `market list`).
    static let idPrefixes = ["skill:", "mcp:", "plugin:", "market:", "removed:", "removed-plugin:"]

    /// An id of a kind the runner prints, with something after the kind and no NUL or line break. Such an id never
    /// starts with `-`.
    static func isKnownID(_ id: String) -> Bool {
        guard !id.unicodeScalars.contains(where: { $0 == "\0" || $0 == "\n" || $0 == "\r" }) else { return false }
        return idPrefixes.contains { id.hasPrefix($0) && id.count > $0.count }
    }

    /// Checked before anything is spawned: an id the app cannot vouch for is refused as a usage error.
    static func checkIDs(_ ids: [String]) throws {
        guard ids.allSatisfy(isKnownID) else { throw RunnerError.usage(stderr: "refused an id of unknown form") }
    }

    /// Flags are all given before this, so `--` ends them: text the user typed
    /// (`-h`, `--json`) is then only ever a value.
    private static func afterFlags(_ values: [String]) -> [String] {
        values.isEmpty ? [] : ["--"] + values
    }

    /// `scenery market <args> --json [-- <values>]`. Exit 0 to 3 carry a
    /// report; exit 2 with nothing on stdout is a usage error.
    private func market(_ args: [String], values: [String] = [],
                        timeout: TimeInterval = ProcessRunnerClient.localTimeout) async throws -> MarketCommandResult {
        let out = try await executor.run(
            helper, ["market"] + args + ["--json"] + Self.afterFlags(values),
            environment: environment, timeout: timeout)
        if out.terminatedBySignal { throw unreadable(out) }
        if out.exitCode == 2 && isBlank(out.stdout) {
            throw RunnerError.usage(stderr: text(out.stderr))
        }
        let report = try decode(MarketReport.self, out)
        guard (0...3).contains(out.exitCode) else { throw unreadable(out) }
        return MarketCommandResult(report: report, exitCode: out.exitCode)
    }

    private struct SchemaProbe: Decodable {
        let schema: Int?
    }

    /// Checks `"schema"` before reading the payload, so a newer helper's
    /// output is reported as incompatible rather than as unreadable.
    private func decode<T: Decodable>(_ type: T.Type, _ out: CommandOutput) throws -> T {
        let decoder = RunnerJSON.decoder()
        guard let probe = try? decoder.decode(SchemaProbe.self, from: out.stdout) else {
            throw unreadable(out)
        }
        guard probe.schema == 1 else { throw RunnerError.incompatibleSchema(probe.schema) }
        guard let value = try? decoder.decode(T.self, from: out.stdout) else { throw unreadable(out) }
        return value
    }

    private struct ErrorProbe: Decodable {
        let error: String?
    }

    /// A non-zero exit with no report: root only when the runner says so
    /// (`"error": "run_as_root"`); exit 2 can also be a usage error from an
    /// older runner.
    private func failure(_ out: CommandOutput) -> RunnerError {
        if out.exitCode == 2,
           let probe = try? RunnerJSON.decoder().decode(ErrorProbe.self, from: out.stdout),
           probe.error == "run_as_root" { return .rootRefused }
        return unreadable(out)
    }

    private func unreadable(_ out: CommandOutput) -> RunnerError {
        .unreadableOutput(exitCode: out.exitCode, stderr: text(out.stderr))
    }

    private func text(_ data: Data) -> String {
        String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private func isBlank(_ data: Data) -> Bool {
        text(data).isEmpty
    }
}
