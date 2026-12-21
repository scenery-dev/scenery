import Foundation
import os

/// The thin side of `RunnerRecovery`: read the runner's status again, feed the decision type, and ask launchd to
/// start the runner (`scenery daemon restart`, the same path as Settings > Runner > Restart) when it says so.
extension AppModel {
    /// A start can work and the user wants the runner on: Teams mode, signed in, a pkg or per-user agent
    /// (the runner refuses Homebrew's service). Anything else shows the banner at once and never starts anything.
    var runnerStartEligible: Bool {
        guard isTeamsMode, let s = status, s.detailsKnown else { return false }
        return Self.startEligible(s)
    }

    /// Not `signedIn`: with the daemon down the runner often cannot read its sign-in (`signed_in: false`,
    /// `sign_in: unreadable|missing`), so only a deliberate sign-out (`none`) counts as "the user turned it off".
    static func startEligible(_ s: RunnerStatus) -> Bool {
        guard s.installKind == .pkg || s.installKind == .userAgent else { return false }
        if let signIn = s.signIn { return signIn != .none }
        return s.signedIn
    }

    private static let log = Logger(subsystem: "dev.scenery.mac", category: "runner-recovery")

    /// Reads the runner's status and, when it is down but should be on, starts it (bounded, see `RunnerRecovery`).
    /// Called when the window comes to the front and on a slow timer while a window shows. Returns the seconds
    /// until the next check is needed (30 s, or the next attempt's time). `reread: false` judges the status the
    /// caller has just read (after Refresh or Restart).
    /// The toolbar's Refresh (an explicit user action): a new cycle of start attempts, checked at once.
    public func userRefreshedRunner() {
        recovery.reset()
        onRunnerRefresh?()
    }

    @discardableResult
    public func checkRunner(reread: Bool = true) async -> TimeInterval {
        let idle = RunnerRecovery.pollInterval
        guard handover != nil, isTeamsMode, !isBusy, enable?.isRunning != true else {
            Self.log.info("check skipped: handover \(self.handover != nil), teams \(self.isTeamsMode), busy \(self.isBusy)")
            return idle
        }
        if reread { await refreshStatus() }
        guard let s = status, s.detailsKnown, !isBusy else {
            Self.log.info("check: status unknown or busy (known \(self.status?.detailsKnown == true), busy \(self.isBusy))")
            return recovery.nextCheck(now: now())
        }
        let eligible = runnerStartEligible
        let action = recovery.observe(now: now(), running: s.daemonRunning, eligible: eligible)
        Self.log.info("check: running \(s.daemonRunning), eligible \(eligible), signIn \(s.signIn?.rawValue ?? "nil", privacy: .public), signedIn \(s.signedIn), kind \(s.installKind?.rawValue ?? "nil", privacy: .public), phase \(String(describing: self.recovery.phase), privacy: .public)")
        if case .start(let n) = action {
            Self.log.info("attempt \(n) started")
            var retryable = true
            do {
                let result = try await runner.restartRunner()
                // Exit 2 is a refusal (not installed, Homebrew, root): another try cannot help.
                retryable = result.exitCode != 2
            } catch {
                retryable = true
            }
            await refreshStatus()
            recovery.attemptFinished(now: now(), running: status?.daemonRunning == true, retryable: retryable)
            Self.log.info("attempt \(n) finished: running \(self.status?.daemonRunning == true), retryable \(retryable), phase \(String(describing: self.recovery.phase), privacy: .public)")
            if recovery.phase == .gaveUp { Self.log.info("gave up: banner shows") }
        }
        return recovery.nextCheck(now: now())
    }
}
