import Foundation
@testable import SceneryKit

/// A `HandoverClient` with canned answers that records each call.
final class FakeHandoverClient: HandoverClient, @unchecked Sendable {
    enum Call: Equatable { case status, installAgent, signIn, pair, removeAgent, fullUninstall }

    private let lock = NSLock()
    private var recorded: [Call] = []
    var statusResult: Result<RunnerStatus, RunnerError>
    /// Answers after a successful sign-in, when set.
    var statusAfterSignIn: RunnerStatus?
    var installOutput = output(0)
    var signInExit: Int32 = 0
    var uninstallResult: Result<CommandOutput, RunnerError> = .success(output(0, stdout: "Scenery uninstalled."))
    private var signedIn = false
    /// Answers after a removal, when set.
    var statusAfterRemove: RunnerStatus?
    var removeResult = AgentRemoval(schema: 1, removed: true, presence: .none, message: "")
    /// `status()` waits this long first (nanoseconds).
    var statusDelay: UInt64 = 0
    /// `fullUninstall()` waits this long first (nanoseconds).
    var uninstallDelay: UInt64 = 0
    private var removedAgent = false
    private var registries: [URL] = []
    /// Hands `signIn` a handle of the test's own (one that blocks until cancelled, say).
    var signInHandle: (@Sendable () -> SignInHandle)?
    /// What `pair` reports; exit 0 makes `status()` answer `statusAfterSignIn`.
    var pairResult = PairResult(exitCode: 0, message: "")
    /// Hands `pair` a handle of the test's own.
    var pairHandle: (@Sendable () -> PairHandle)?
    private var pairs: [(URL, String)] = []

    /// The server and code each `pair(registry:code:)` was asked for.
    var pairRequests: [(URL, String)] {
        lock.lock()
        defer { lock.unlock() }
        return pairs
    }

    /// The server each `signIn(registry:)` was asked for.
    var signInRegistries: [URL] {
        lock.lock()
        defer { lock.unlock() }
        return registries
    }

    init(status: Result<RunnerStatus, RunnerError>) {
        statusResult = status
    }

    var calls: [Call] {
        lock.lock()
        defer { lock.unlock() }
        return recorded
    }

    private func record(_ c: Call) {
        lock.lock()
        recorded.append(c)
        lock.unlock()
    }

    func status() async throws -> RunnerStatus {
        record(.status)
        if statusDelay > 0 { try? await Task.sleep(nanoseconds: statusDelay) }
        if signedIn, let after = statusAfterSignIn { return after }
        if removedAgent, let after = statusAfterRemove { return after }
        return try statusResult.get()
    }

    func installAgent() async throws -> CommandOutput {
        record(.installAgent)
        return installOutput
    }

    func signIn() throws -> SignInHandle {
        record(.signIn)
        if let make = signInHandle { return make() }
        let code = signInExit
        if code == 0 { signedIn = true }
        return FixedSignIn(code: code)
    }

    func signIn(registry: URL) throws -> SignInHandle {
        lock.lock()
        registries.append(registry)
        lock.unlock()
        return try signIn()
    }

    func pair(registry: URL, code: String) throws -> PairHandle {
        record(.pair)
        lock.lock()
        pairs.append((registry, code))
        lock.unlock()
        if let make = pairHandle { return make() }
        if pairResult.exitCode == 0 { signedIn = true }
        return FixedPair(result: pairResult)
    }

    func removeAgentAfterFailedSignIn() async throws -> AgentRemoval {
        record(.removeAgent)
        if removeResult.removed { removedAgent = true }
        return removeResult
    }

    func fullUninstall() async throws -> CommandOutput {
        record(.fullUninstall)
        if uninstallDelay > 0 { try? await Task.sleep(nanoseconds: uninstallDelay) }
        return try uninstallResult.get()
    }
}

/// A sign-in that waits until it is cancelled, then reports SIGTERM.
final class BlockingSignIn: SignInHandle, @unchecked Sendable {
    private let lock = NSLock()
    private var cancelled = false
    private var cancels = 0
    var cancelCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return cancels
    }

    func wait() async -> Int32 {
        while true {
            lock.lock()
            let done = cancelled
            lock.unlock()
            if done { return 15 }
            try? await Task.sleep(nanoseconds: 2_000_000)
        }
    }

    func cancel() {
        lock.lock()
        cancelled = true
        cancels += 1
        lock.unlock()
    }
}

struct FixedSignIn: SignInHandle {
    let code: Int32
    func wait() async -> Int32 { code }
    func cancel() {}
}

func makeStatus(presence: Presence = .none, installKind: InstallKind? = nil, mdm: Bool = false,
                signedIn: Bool = false, user: String? = nil, org: String? = nil,
                daemonVersion: String? = nil) -> RunnerStatus {
    RunnerStatus(schema: 1, presence: presence, signedIn: signedIn, user: user, org: org, registry: nil,
                 daemonRunning: false, installKind: installKind, mdmManaged: mdm,
                 managed: ManagedCounts(skills: 0, plugins: 0, mcp: 0), lastSync: nil, backupLocation: nil,
                 daemonVersion: daemonVersion)
}

/// A pkg install under MDM, signed in with no cached identity: the runner's
/// JSON for a case the contract test cannot build (the pkg plist lives
/// outside any fixture home).
func pkgMdmStatus() throws -> RunnerStatus {
    let json = #"{"schema":1,"command":"status","presence":"full_runner","signed_in":true,"user":null,"org":null,"registry":"https://app.scenery.dev","daemon_running":true,"install_kind":"pkg","mdm_managed":true,"managed":{"skills":4,"plugins":0,"mcp":2},"last_sync":null,"backup_location":null,"daemon_version":"2.9.0"}"#
    return try RunnerJSON.decoder().decode(RunnerStatus.self, from: Data(json.utf8))
}

struct FixedPair: PairHandle {
    let result: PairResult
    func wait() async -> PairResult { result }
    func cancel() {}
}

/// A pairing that waits until it is cancelled, then reports SIGTERM.
final class BlockingPair: PairHandle, @unchecked Sendable {
    private let lock = NSLock()
    private var cancelled = false
    var cancelCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return cancelled ? 1 : 0
    }

    func wait() async -> PairResult {
        while true {
            lock.lock()
            let done = cancelled
            lock.unlock()
            if done { return PairResult(exitCode: 143, message: "") }
            try? await Task.sleep(nanoseconds: 2_000_000)
        }
    }

    func cancel() {
        lock.lock()
        cancelled = true
        lock.unlock()
    }
}
