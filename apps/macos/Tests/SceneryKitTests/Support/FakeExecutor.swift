import Foundation
@testable import SceneryKit

/// Records each call and replays a canned output.
final class FakeExecutor: CommandExecutor, @unchecked Sendable {
    struct Call: Equatable {
        let executable: URL
        let arguments: [String]
        let environment: [String: String]
        let timeout: TimeInterval
    }

    private let lock = NSLock()
    private var recorded: [Call] = []
    private let reply: @Sendable () throws -> CommandOutput

    init(reply: @escaping @Sendable () throws -> CommandOutput) {
        self.reply = reply
    }

    convenience init(exitCode: Int32 = 0, signal: Bool = false, stdout: Data = Data(), stderr: String = "") {
        let output = CommandOutput(
            exitCode: exitCode, terminatedBySignal: signal, stdout: stdout, stderr: Data(stderr.utf8))
        self.init(reply: { output })
    }

    /// Replays a manifest entry: its file as stdout and its exit code.
    convenience init(fixture file: String) throws {
        let entry = try Fixtures.entry(file)
        self.init(exitCode: entry.exit, stdout: try Fixtures.data(file))
    }

    var calls: [Call] {
        lock.lock()
        defer { lock.unlock() }
        return recorded
    }

    func run(_ executable: URL, _ arguments: [String], environment: [String: String],
             timeout: TimeInterval) async throws -> CommandOutput {
        record(Call(executable: executable, arguments: arguments, environment: environment, timeout: timeout))
        return try reply()
    }

    private func record(_ call: Call) {
        lock.lock()
        recorded.append(call)
        lock.unlock()
    }
}
