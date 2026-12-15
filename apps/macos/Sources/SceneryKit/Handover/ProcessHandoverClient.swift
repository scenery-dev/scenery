import Foundation

/// The hand-over through the bundled runner's `status --json` and `daemon
/// uninstall --json`. When `status` is slow or fails at launch, the app
/// falls back to `PlistStatusFallback` for routing only.
public struct ProcessHandoverClient: HandoverClient {
    private let runner: HandoverRunner

    public init(helper: URL, registry: URL, executor: CommandExecutor = ProcessExecutor(),
                baseEnvironment: [String: String] = ProcessInfo.processInfo.environment) {
        runner = HandoverRunner(helper: helper, registry: registry, executor: executor, baseEnvironment: baseEnvironment)
    }

    /// Exit 0 with JSON; 2 is run as root.
    public func status() async throws -> RunnerStatus {
        let out = try await runner.run(HandoverCommands.status, timeout: HandoverTimeouts.status)
        if out.terminatedBySignal { throw HandoverRunner.unreadable(out) }
        if out.exitCode == 2 { throw RunnerError.rootRefused }
        let status = try HandoverRunner.decode(RunnerStatus.self, out)
        guard out.exitCode == 0 else { throw HandoverRunner.unreadable(out) }
        return status
    }

    public func installAgent() async throws -> CommandOutput { try await runner.installAgent() }

    public func signIn() throws -> SignInHandle { runner.signIn() }

    public func signIn(registry: URL) throws -> SignInHandle {
        HandoverRunner(helper: runner.helper, registry: registry, executor: runner.executor,
                       baseEnvironment: runner.baseEnvironment).signIn()
    }

    public func pair(registry: URL, code: String) throws -> PairHandle {
        HandoverRunner(helper: runner.helper, registry: registry, executor: runner.executor,
                       baseEnvironment: runner.baseEnvironment).pair(code: code)
    }

    /// Exit 0 (removed or nothing to remove), 1 (failed) and 2 (refused) all carry JSON.
    public func removeAgentAfterFailedSignIn() async throws -> AgentRemoval {
        let out = try await runner.run(HandoverCommands.removeAgent, timeout: HandoverTimeouts.removeAgent)
        if out.terminatedBySignal { throw HandoverRunner.unreadable(out) }
        var removal = try HandoverRunner.decode(AgentRemoval.self, out)
        guard (0...2).contains(out.exitCode) else { throw HandoverRunner.unreadable(out) }
        removal.exitCode = out.exitCode
        return removal
    }

    public func fullUninstall() async throws -> CommandOutput { try await runner.fullUninstall() }
}
