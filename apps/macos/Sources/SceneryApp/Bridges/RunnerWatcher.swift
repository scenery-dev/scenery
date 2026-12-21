import AppKit
import os
import SceneryKit

/// Re-reads the runner (and starts it when it is down but should be on) when the window comes to the front, and
/// on a slow one-shot timer while a window shows. The decisions are `RunnerRecovery`'s; this only schedules.
/// No window showing: no timer (a pending one ends without rescheduling), so an idle app costs nothing.
/// A check that is skipped or fails still schedules the next one while a window shows.
@MainActor
final class RunnerWatcher {
    private static let log = Logger(subsystem: "dev.scenery.mac", category: "runner-recovery")
    private let model: AppModel
    private let windowVisible: () -> Bool
    private var timer: Task<Void, Never>?
    private var gate = RunnerCheckGate()

    init(model: AppModel, windowVisible: @escaping () -> Bool) {
        self.model = model
        self.windowVisible = windowVisible
    }

    /// `reason`: launch, activate, key, refresh or timer.
    func check(reason: String) {
        guard windowVisible() else {
            Self.log.info("check requested by \(reason, privacy: .public): no window visible, not run")
            return
        }
        timer?.cancel()
        guard let mine = gate.begin(now: Date()) else {
            Self.log.info("check requested by \(reason, privacy: .public): one is running, not run")
            return
        }
        Self.log.info("check requested by \(reason, privacy: .public)")
        Task { [weak self] in
            guard let self else { return }
            let delay = await self.model.checkRunner()
            // A newer check took over (this one was stuck): leave the schedule to it.
            guard self.gate.end(mine) else { return }
            self.schedule(after: delay)
        }
    }

    private func schedule(after delay: TimeInterval) {
        Self.log.info("next check in \(Int(delay)) s")
        timer?.cancel()
        timer = Task { [weak self] in
            try? await Task.sleep(nanoseconds: UInt64(delay * 1_000_000_000))
            guard !Task.isCancelled, let self else { return }
            guard self.windowVisible() else {
                Self.log.info("timer fired: no window visible, stopped")
                return
            }
            self.check(reason: "timer")
        }
    }

    func stop() {
        timer?.cancel()
        timer = nil
    }
}
