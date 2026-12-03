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
    private let records: EnableRecordStore
    private var handle: SignInHandle?
    private var cancelRequested = false

    /// `records` keeps "enable in progress" in the app's folder; nil keeps it in memory.
    public init(client: HandoverClient, bundleURL: URL, home: URL, records: EnableRecordStore? = nil,
                signInRetryDelay: UInt64 = 1_000_000_000) {
        self.client = client
        self.records = records ?? EnableRecordStore(folder: nil)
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
        // Whether the agent is the app's to remove comes from the record:
        // a retry after a failed removal must not mistake the app's own
        // agent for one that was there before.
        let record: EnableRecord
        if let existing = records.load() {
            record = existing
        } else {
            let before: RunnerStatus
            do {
                before = try await client.status()
            } catch {
                phase = .failed(Copy.text(.enableStatusFailed))
                return
            }
            record = EnableRecord(agentExisted: before.hasRunner)
            do {
                // On disk before the agent exists, so a quit or crash can be undone at the next launch.
                try records.save(record)
            } catch {
                phase = .failed(Copy.text(.enableRecordFailed))
                return
            }
        }

        let install: CommandOutput?
        do {
            install = try await client.installAgent()
        } catch {
            install = nil
        }
        guard let install, !install.terminatedBySignal, install.exitCode == 0 else {
            // `daemon install` can fail after writing its plist: remove it
            // anyway (a no-op when nothing was written).
            let text = install.map { String(decoding: $0.stderr, as: UTF8.self) }?
                .trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            let removal = await removeIfAppInstalled(record)
            let message = removal == .failed
                ? Copy.text(.enableRemoveFailed) : (text.isEmpty ? Copy.text(.enableInstallFailed) : text)
            phase = .failed(message)
            failureText = message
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

        // `auth login` exited 0: signed in, even if Cancel came late.
        if code == 0 {
            try? records.clear()
            finalStatus = try? await client.status()
            phase = .done
            return
        }
        await undo(record)
    }

    /// Cancel while signing in: stops `auth login`; `signIn()` then removes the agent.
    public func cancel() {
        guard isRunning else { return }
        cancelRequested = true
        handle?.cancel()
    }

    private func undo(_ record: EnableRecord) async {
        let text: String
        switch await removeIfAppInstalled(record) {
        case .removed: text = Copy.text(.enableSignInFailed)
        case .nothingToRemove: text = Copy.text(.enableSignInFailedNothing)
        case .failed: text = Copy.text(.enableRemoveFailed)
        case .refused, .notTheApps: text = Copy.text(.enableSignInFailedKept)
        }
        phase = cancelRequested ? .cancelled : .failed(text)
        failureText = text
    }

    enum Removal: Equatable { case removed, nothingToRemove, failed, refused, notTheApps }

    /// Removes the agent when the record says the app installed it. The
    /// record is cleared unless the removal failed (exit 1, or no answer),
    /// which keeps it for a retry or the next launch. A refusal (exit 2: not
    /// a per-user agent) clears it without claiming anything was removed.
    private func removeIfAppInstalled(_ record: EnableRecord) async -> Removal {
        guard record.appInstalledAgent else {
            try? records.clear()
            return .notTheApps
        }
        guard let removal = try? await client.removeAgentAfterFailedSignIn() else { return .failed }
        switch removal.outcome {
        case .failed: return .failed
        case .removed: try? records.clear(); return .removed
        case .nothingToRemove: try? records.clear(); return .nothingToRemove
        case .refused: try? records.clear(); return .refused
        }
    }

    /// The text shown for `.failed` and `.cancelled`.
    @Published public private(set) var failureText: String?
}
