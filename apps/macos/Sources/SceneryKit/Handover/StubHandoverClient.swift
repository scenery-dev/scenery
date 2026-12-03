import Foundation

/// Stands in for `ProcessHandoverClient` until the runner has `scenery
/// status --json` (FREE 3). Status comes from which agent plists and
/// whether the runner's `state.db` exist (nothing is opened or read), and
/// the agent is removed with today's plain `scenery daemon uninstall`.
public struct StubHandoverClient: HandoverClient {
    private let home: URL
    private let systemPlist: URL
    private let runner: HandoverRunner

    public init(home: URL, systemPlist: URL = URL(fileURLWithPath: "/Library/LaunchAgents/dev.scenery.agent.plist"),
                helper: URL, registry: URL, executor: CommandExecutor = ProcessExecutor(),
                baseEnvironment: [String: String] = ProcessInfo.processInfo.environment) {
        self.home = home
        self.systemPlist = systemPlist
        runner = HandoverRunner(helper: helper, registry: registry, executor: executor, baseEnvironment: baseEnvironment)
    }

    private func exists(_ relative: String) -> Bool {
        FileManager.default.fileExists(atPath: home.appendingPathComponent(relative).path)
    }

    private var installKind: InstallKind? {
        if FileManager.default.fileExists(atPath: systemPlist.path) { return .pkg }
        if exists("Library/LaunchAgents/sh.brew.scenery.plist") || exists("Library/LaunchAgents/homebrew.mxcl.scenery.plist") {
            return .brew
        }
        if exists("Library/LaunchAgents/com.scenery.agent.plist") { return .userAgent }
        return nil
    }

    private var presence: Presence {
        if installKind != nil { return .fullRunner }
        return exists("Library/Application Support/Scenery/state.db") ? .freeMode : .none
    }

    public func status() async throws -> RunnerStatus {
        RunnerStatus(schema: 1, presence: presence, signedIn: false, user: nil, org: nil, registry: nil,
                     daemonRunning: false, installKind: installKind, mdmManaged: false,
                     managed: ManagedCounts(skills: 0, plugins: 0, mcp: 0), lastSync: nil, backupLocation: nil,
                     detailsKnown: false)
    }

    public func installAgent() async throws -> CommandOutput { try await runner.installAgent() }

    public func signIn() throws -> SignInHandle { runner.signIn() }

    /// Today's `scenery daemon uninstall` removes only
    /// `com.scenery.agent` (never a pkg or brew agent). Exit 0 is removed
    /// or nothing to remove.
    public func removeAgentAfterFailedSignIn() async throws -> AgentRemoval {
        let out = try await runner.run(["daemon", "uninstall"], timeout: HandoverTimeouts.removeAgent)
        let ok = !out.terminatedBySignal && out.exitCode == 0
        let message = HandoverRunner.text(ok ? out.stdout : out.stderr)
        return AgentRemoval(schema: 1, removed: ok, presence: presence, message: message)
    }

    public func fullUninstall() async throws -> CommandOutput { try await runner.fullUninstall() }
}
