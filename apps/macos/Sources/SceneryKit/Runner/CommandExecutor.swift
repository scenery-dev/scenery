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
    /// How long output may still arrive after the process exited past the timeout.
    static let pipeGrace: TimeInterval = 1

    public init() {}

    public func run(_ executable: URL, _ arguments: [String], environment: [String: String],
                    timeout: TimeInterval) async throws -> CommandOutput {
        let command = ([executable.lastPathComponent] + arguments).joined(separator: " ")
        let process = Process()
        let stopper = ProcessStopper(process)
        // Cancelling the calling task stops the process (SIGTERM, then
        // SIGKILL after the grace period); its output is still returned.
        // Only the browser sign-in is ever cancelled: run `local` commands
        // from unstructured tasks so a view going away cannot stop one
        // half done.
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                let run = ProcessRun(continuation: continuation)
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
                    // Killed by the timeout: a child may still hold the pipes, so
                    // do not wait for them.
                    let bySignal = p.terminationReason == .uncaughtSignal
                    if Self.wasKilledForTimeout(timedOut: run.timedOut, bySignal: bySignal, status: p.terminationStatus) {
                        run.finish(.failure(RunnerError.timedOut(command: command)))
                        return
                    }
                    // The pipes reach EOF once the process and anything that
                    // inherited them are gone.
                    drains.notify(queue: .global()) {
                        run.finish(.success(CommandOutput(
                            exitCode: p.terminationStatus, terminatedBySignal: bySignal,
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
                stopper.launched()
                DispatchQueue.global().asyncAfter(deadline: .now() + timeout) {
                    if process.isRunning {
                        run.markTimedOut()
                        process.terminate()
                        DispatchQueue.global().asyncAfter(deadline: .now() + Self.killGrace) {
                            if process.isRunning { kill(pid, SIGKILL) }
                        }
                        // It may exit normally on SIGTERM while a child keeps the
                        // pipes open; then nothing else would end the call.
                        DispatchQueue.global().asyncAfter(deadline: .now() + Self.killGrace + Self.pipeGrace) {
                            run.finish(.failure(RunnerError.timedOut(command: command)))
                        }
                    } else {
                        // The process is gone but something it started still holds
                        // the pipes. Output that is already complete wins the
                        // race; otherwise this is a timeout (finish runs once).
                        DispatchQueue.global().asyncAfter(deadline: .now() + Self.pipeGrace) {
                            run.finish(.failure(RunnerError.timedOut(command: command)))
                        }
                    }
                }
            }
        } onCancel: {
            stopper.stop()
        }
    }

    /// Whether a finished process is the one the timeout killed. A process
    /// that exited by itself keeps its output even if the timer fired at the
    /// same moment.
    static func wasKilledForTimeout(timedOut: Bool, bySignal: Bool, status: Int32) -> Bool {
        timedOut && bySignal && (status == SIGTERM || status == SIGKILL)
    }
}

/// Stops a process when the task that runs it is cancelled, also when the
/// cancel comes before the launch.
private final class ProcessStopper: @unchecked Sendable {
    private let lock = NSLock()
    private let process: Process
    private var isLaunched = false
    private var stopRequested = false

    init(_ process: Process) {
        self.process = process
    }

    func launched() {
        lock.lock()
        isLaunched = true
        let stop = stopRequested
        lock.unlock()
        if stop { terminate() }
    }

    func stop() {
        lock.lock()
        stopRequested = true
        let running = isLaunched
        lock.unlock()
        if running { terminate() }
    }

    private func terminate() {
        guard process.isRunning else { return }
        let pid = process.processIdentifier
        process.terminate()
        let p = process
        DispatchQueue.global().asyncAfter(deadline: .now() + ProcessExecutor.killGrace) {
            if p.isRunning { kill(pid, SIGKILL) }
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
