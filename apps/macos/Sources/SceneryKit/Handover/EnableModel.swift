import Foundation

public enum EnablePhase: Equatable {
    case explaining, installing, waitingForBrowser, done
    case failed(String)
    case cancelled
}

/// "Enable sync with Scenery": install the agent, sign in, and on any
/// failure remove only the agent this app installed. Free mode (the saved
/// scan, the app state, what the user manages) is never touched here, and
/// neither `scenery uninstall` nor `scenery local restore` is ever run.
@MainActor
public final class EnableModel: ObservableObject {
    @Published public private(set) var phase: EnablePhase = .explaining
    /// The status read after a successful sign-in (nil if it could not be read).
    public private(set) var finalStatus: RunnerStatus?

    /// `auth login` exits 2 at once (before any browser opens) while the
    /// daemon just installed is not listening yet: it is tried again.
    static let signInAttempts = 10

    private let client: HandoverClient
    private let bundleURL: URL
    private let home: URL
    private let retryDelay: UInt64
    private var handle: SignInHandle?
    private var cancelRequested = false

    public init(client: HandoverClient, bundleURL: URL, home: URL, signInRetryDelay: UInt64 = 1_000_000_000) {
        self.client = client
        self.bundleURL = bundleURL
        self.home = home
        self.retryDelay = signInRetryDelay
    }

    public var isRunning: Bool { phase == .installing || phase == .waitingForBrowser }

    public func signIn() async {
        guard !isRunning else { return }
        cancelRequested = false
        finalStatus = nil
        failureText = nil
        guard BundleLocation.canEnable(bundleURL: bundleURL, home: home) else {
            phase = .failed(Copy.text(.enableMoveToApplications))
            return
        }
        phase = .installing
        // Whether an agent is already there decides whether a failure may
        // remove it: only an agent this app installed is ever removed.
        let before: RunnerStatus
        do {
            before = try await client.status()
        } catch {
            phase = .failed(Copy.text(.enableStatusFailed))
            return
        }
        let installsAgent = !before.hasRunner

        let install: CommandOutput
        do {
            install = try await client.installAgent()
        } catch {
            phase = .failed(Copy.text(.enableInstallFailed))
            return
        }
        guard !install.terminatedBySignal, install.exitCode == 0 else {
            // Nothing to undo: the agent was not installed.
            let text = String(decoding: install.stderr, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
            phase = .failed(text.isEmpty ? Copy.text(.enableInstallFailed) : text)
            return
        }

        phase = .waitingForBrowser
        var code: Int32 = -1
        for attempt in 0..<Self.signInAttempts {
            if cancelRequested { break }
            if attempt > 0 { try? await Task.sleep(nanoseconds: retryDelay) }
            if cancelRequested { break }
            do {
                let h = try client.signIn()
                handle = h
                code = await h.wait()
                handle = nil
            } catch {
                code = -1
            }
            if code != 2 { break }
        }

        if code == 0 && !cancelRequested {
            finalStatus = try? await client.status()
            phase = .done
            return
        }
        await undo(installsAgent: installsAgent)
    }

    /// Cancel while signing in: stops `auth login`; `signIn()` then removes the agent.
    public func cancel() {
        guard isRunning else { return }
        cancelRequested = true
        handle?.cancel()
    }

    private func undo(installsAgent: Bool) async {
        var text = Copy.text(.enableSignInFailedKept)
        if installsAgent {
            let removal = try? await client.removeAgentAfterFailedSignIn()
            text = removal?.removed == true ? Copy.text(.enableSignInFailed) : Copy.text(.enableRemoveFailed)
        }
        phase = cancelRequested ? .cancelled : .failed(text)
        failureText = text
    }

    /// The text shown for `.failed` and `.cancelled`.
    @Published public private(set) var failureText: String?
}
