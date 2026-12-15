import Foundation

/// A running `scenery auth login`.
public protocol SignInHandle: Sendable {
    /// The exit code: 0 signed in; anything else (including a signal,
    /// a timeout or a launch failure) did not.
    func wait() async -> Int32
    /// Stops the command (SIGTERM to the child).
    func cancel()
}

/// What a finished `scenery auth pair` said.
public struct PairResult: Equatable, Sendable {
    /// 0 paired; anything else (a signal, a timeout, a launch failure: -1) did not.
    public let exitCode: Int32
    /// The runner's own words for a failure (its `scenery: error:` line), empty when it said nothing.
    public let message: String

    public init(exitCode: Int32, message: String) {
        self.exitCode = exitCode
        self.message = message
    }

    /// The runner's error line without its `scenery: error: ` prefix; the whole of stderr when it has none.
    static func message(fromStderr text: String) -> String {
        let prefix = "scenery: error: "
        let lines = text.split(whereSeparator: \.isNewline).map(String.init)
        if let line = lines.first(where: { $0.hasPrefix(prefix) }) {
            return String(line.dropFirst(prefix.count)).trimmingCharacters(in: .whitespaces)
        }
        return text.trimmingCharacters(in: .whitespacesAndNewlines)
    }
}

/// A running `scenery auth pair`.
public protocol PairHandle: Sendable {
    func wait() async -> PairResult
    /// Stops the command (SIGTERM to the child).
    func cancel()
}

/// Everything the app asks of the runner to turn sync on, show its status,
/// and take it off again.
public protocol HandoverClient: RunnerStatusSource {
    func installAgent() async throws -> CommandOutput
    /// Starts the browser sign-in. It is stopped after 600 s.
    func signIn() throws -> SignInHandle
    /// The same sign-in against a given server (the runner's own, for "Sign in again").
    func signIn(registry: URL) throws -> SignInHandle
    /// `scenery auth pair` against a given server (the runner's own, for "Pair this Mac again"), with the code
    /// from the portal. The code goes to the runner in its environment, never in argv, and is never logged.
    /// It is stopped after 120 s.
    func pair(registry: URL, code: String) throws -> PairHandle
    /// Removes only the per-user agent this app installed.
    func removeAgentAfterFailedSignIn() async throws -> AgentRemoval
    func fullUninstall() async throws -> CommandOutput
}

enum HandoverTimeouts {
    static let status: TimeInterval = 30
    static let installAgent: TimeInterval = 120
    static let signIn: TimeInterval = 600
    static let pair: TimeInterval = 120
    static let removeAgent: TimeInterval = 60
    static let fullUninstall: TimeInterval = 300
}

/// A sign-in run through a `CommandExecutor`. Cancelling the task cancels
/// the executor call, which stops the process.
final class CommandSignIn: SignInHandle {
    private let task: Task<Int32, Never>

    init(_ run: @escaping @Sendable () async throws -> CommandOutput) {
        task = Task {
            do {
                let out = try await run()
                return out.terminatedBySignal ? 128 + out.exitCode : out.exitCode
            } catch {
                return -1
            }
        }
    }

    func wait() async -> Int32 { await task.value }

    func cancel() { task.cancel() }
}

/// A pairing run through a `CommandExecutor`. Cancelling the task cancels the executor call, which stops the
/// process.
final class CommandPair: PairHandle {
    private let task: Task<PairResult, Never>

    init(_ run: @escaping @Sendable () async throws -> CommandOutput) {
        task = Task {
            do {
                let out = try await run()
                let code = out.terminatedBySignal ? 128 + out.exitCode : out.exitCode
                return PairResult(exitCode: code,
                                  message: code == 0 ? "" : PairResult.message(fromStderr: HandoverRunner.text(out.stderr)))
            } catch {
                return PairResult(exitCode: -1, message: "")
            }
        }
    }

    func wait() async -> PairResult { await task.value }

    func cancel() { task.cancel() }
}

private struct SchemaProbe: Decodable { let schema: Int? }

/// Shared by the hand-over clients: the environment and the helper call.
struct HandoverRunner: Sendable {
    let helper: URL
    let registry: URL
    let executor: CommandExecutor
    let baseEnvironment: [String: String]

    var environment: [String: String] {
        var env = baseEnvironment
        env["SCENERY_REGISTRY_URL"] = registry.absoluteString
        return env
    }

    func run(_ args: [String], timeout: TimeInterval) async throws -> CommandOutput {
        try await executor.run(helper, args, environment: environment, timeout: timeout)
    }

    func installAgent() async throws -> CommandOutput {
        try await run(HandoverCommands.installAgent, timeout: HandoverTimeouts.installAgent)
    }

    func signIn() -> SignInHandle {
        let me = self
        return CommandSignIn {
            try await me.run(HandoverCommands.signIn(registry: me.registry), timeout: HandoverTimeouts.signIn)
        }
    }

    /// `auth pair` with the code in the child's environment only (never argv, never logged).
    func pair(code: String) -> PairHandle {
        let me = self
        var env = environment
        env[HandoverCommands.pairCodeEnvironment] = code
        let pairEnvironment = env
        return CommandPair {
            try await me.executor.run(me.helper, HandoverCommands.pair(registry: me.registry),
                                      environment: pairEnvironment, timeout: HandoverTimeouts.pair)
        }
    }

    func fullUninstall() async throws -> CommandOutput {
        try await run(HandoverCommands.fullUninstall, timeout: HandoverTimeouts.fullUninstall)
    }

    /// Reads runner JSON with `"schema": 1`, like `ProcessRunnerClient`.
    static func decode<T: Decodable>(_ type: T.Type, _ out: CommandOutput) throws -> T {
        let decoder = RunnerJSON.decoder()
        guard let probe = try? decoder.decode(SchemaProbe.self, from: out.stdout) else { throw unreadable(out) }
        guard probe.schema == 1 else { throw RunnerError.incompatibleSchema(probe.schema) }
        guard let value = try? decoder.decode(T.self, from: out.stdout) else { throw unreadable(out) }
        return value
    }

    static func unreadable(_ out: CommandOutput) -> RunnerError {
        .unreadableOutput(exitCode: out.exitCode, stderr: text(out.stderr))
    }

    static func text(_ data: Data) -> String {
        String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
    }
}
