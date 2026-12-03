import Foundation
@testable import SceneryKit

/// A `CommandExecutor` whose reply depends on the arguments and may suspend
/// (for example until the calling task is cancelled). Records every call.
final class ScriptedExecutor: CommandExecutor, @unchecked Sendable {
    typealias Reply = @Sendable ([String]) async throws -> CommandOutput

    private let lock = NSLock()
    private var recorded: [[String]] = []
    private var envs: [[String: String]] = []
    private let reply: Reply

    init(_ reply: @escaping Reply) {
        self.reply = reply
    }

    var calls: [[String]] {
        lock.lock()
        defer { lock.unlock() }
        return recorded
    }

    var environments: [[String: String]] {
        lock.lock()
        defer { lock.unlock() }
        return envs
    }

    func run(_ executable: URL, _ arguments: [String], environment: [String: String],
             timeout: TimeInterval) async throws -> CommandOutput {
        lock.lock()
        recorded.append(arguments)
        envs.append(environment)
        lock.unlock()
        return try await reply(arguments)
    }
}

func output(_ exit: Int32 = 0, stdout: String = "", stderr: String = "", signal: Bool = false) -> CommandOutput {
    CommandOutput(exitCode: exit, terminatedBySignal: signal, stdout: Data(stdout.utf8), stderr: Data(stderr.utf8))
}

/// Suspends until the calling task is cancelled, then reports SIGTERM.
func untilCancelled() async -> CommandOutput {
    while !Task.isCancelled {
        try? await Task.sleep(nanoseconds: 5_000_000)
    }
    return output(SIGTERM, signal: true)
}

/// Polls `condition` on the main actor for up to two seconds.
@MainActor
func eventually(_ condition: @MainActor () -> Bool) async -> Bool {
    for _ in 0..<400 {
        if condition() { return true }
        try? await Task.sleep(nanoseconds: 5_000_000)
    }
    return condition()
}
