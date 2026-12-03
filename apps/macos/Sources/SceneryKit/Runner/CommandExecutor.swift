import Foundation

/// What a finished process produced. When `terminatedBySignal` is true,
/// `exitCode` is the signal number.
public struct CommandOutput: Equatable {
    public let exitCode: Int32
    public let terminatedBySignal: Bool
    public let stdout: Data
    public let stderr: Data

    public init(exitCode: Int32, terminatedBySignal: Bool, stdout: Data, stderr: Data) {
        self.exitCode = exitCode
        self.terminatedBySignal = terminatedBySignal
        self.stdout = stdout
        self.stderr = stderr
    }
}

public protocol CommandExecutor: Sendable {
    /// Runs `executable` with exactly `environment`. Throws
    /// `RunnerError.timedOut` (the process is killed first) or
    /// `RunnerError.launchFailed`.
    func run(_ executable: URL, _ arguments: [String], environment: [String: String],
             timeout: TimeInterval) async throws -> CommandOutput
}

/// Runs a command with Foundation `Process`. stdout and stderr are drained on
/// their own threads while the process runs, so a full pipe never blocks it.
public struct ProcessExecutor: CommandExecutor {
    /// How long a timed-out process gets between SIGTERM and SIGKILL.
    static let killGrace: TimeInterval = 2

    public init() {}

    public func run(_ executable: URL, _ arguments: [String], environment: [String: String],
                    timeout: TimeInterval) async throws -> CommandOutput {
        let command = ([executable.lastPathComponent] + arguments).joined(separator: " ")
        return try await withCheckedThrowingContinuation { continuation in
            let run = ProcessRun(continuation: continuation)
            let process = Process()
            process.executableURL = executable
            process.arguments = arguments
            process.environment = environment
            process.standardInput = FileHandle.nullDevice
            let out = Pipe()
            let err = Pipe()
            process.standardOutput = out
            process.standardError = err

            let drains = DispatchGroup()
            let stdout = DataBox()
            let stderr = DataBox()
            // Entered before launch so a quick exit cannot outrun the reads.
            drains.enter()
            drains.enter()
            process.terminationHandler = { p in
                // A killed process may have left children holding the pipes;
                // do not wait for them.
                if run.timedOut {
                    run.finish(.failure(RunnerError.timedOut(command: command)))
                    return
                }
                // The pipes reach EOF once the process and anything that
                // inherited them are gone.
                drains.notify(queue: .global()) {
                    run.finish(.success(CommandOutput(
                        exitCode: p.terminationStatus,
                        terminatedBySignal: p.terminationReason == .uncaughtSignal,
                        stdout: stdout.data, stderr: stderr.data)))
                }
            }
            do {
                try process.run()
            } catch {
                run.finish(.failure(RunnerError.launchFailed(error.localizedDescription)))
                return
            }
            for (pipe, box) in [(out, stdout), (err, stderr)] {
                DispatchQueue.global().async {
                    box.data = pipe.fileHandleForReading.readDataToEndOfFile()
                    drains.leave()
                }
            }
            let pid = process.processIdentifier
            DispatchQueue.global().asyncAfter(deadline: .now() + timeout) {
                guard process.isRunning else { return }
                run.markTimedOut()
                process.terminate()
                DispatchQueue.global().asyncAfter(deadline: .now() + Self.killGrace) {
                    if process.isRunning { kill(pid, SIGKILL) }
                }
            }
        }
    }
}

/// Resumes the continuation exactly once.
private final class ProcessRun: @unchecked Sendable {
    private let lock = NSLock()
    private var continuation: CheckedContinuation<CommandOutput, Error>?
    private var didTimeOut = false

    init(continuation: CheckedContinuation<CommandOutput, Error>) {
        self.continuation = continuation
    }

    var timedOut: Bool {
        lock.lock()
        defer { lock.unlock() }
        return didTimeOut
    }

    func markTimedOut() {
        lock.lock()
        didTimeOut = true
        lock.unlock()
    }

    func finish(_ result: Result<CommandOutput, Error>) {
        lock.lock()
        let c = continuation
        continuation = nil
        lock.unlock()
        c?.resume(with: result)
    }
}

/// Written by one drain thread, read after the drain group finishes.
private final class DataBox: @unchecked Sendable {
    var data = Data()
}
