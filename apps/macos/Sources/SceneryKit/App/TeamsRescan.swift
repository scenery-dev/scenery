import Foundation

/// Keeps the list current without a timer. A saved scan from yesterday (or from before an app
/// update) would otherwise show until the user pressed Refresh.
///
/// - Once per launch, as soon as the first status is known: one rescan, in free mode too (a read only: nothing is
///   managed). Not when the launch itself scanned (no saved scan): that read is the launch's.
/// - Teams mode only: on the runner's change notification (`dev.scenery.agent.changed`, heard by `MenuBarModel`), while a window
///   shows, no sheet is up and the app runs nothing else: one rescan. Coalesced like the menu's reload: one runs,
///   any number of notifications meanwhile become one more.
///
/// A rescan never moves the user: the page and the open tool stay (`AppModel.quietRescan`), a tool that is gone
/// falls back to the list. Free mode rescans by itself only at launch.
@MainActor
public final class TeamsRescan {
    private let app: AppModel
    private let windowVisible: () -> Bool
    private var launchDone = false
    private var task: Task<Void, Never>?
    private var queued = false

    public init(app: AppModel, windowVisible: @escaping () -> Bool) {
        self.app = app
        self.windowVisible = windowVisible
    }

    /// The first status of this launch is known.
    public func launchStatusKnown() {
        guard !launchDone else { return }
        launchDone = true
        // The launch has just read the inventory itself (no saved scan, so it scanned): a second read is redundant.
        if app.launchScanStarted { return }
        request()
    }

    /// The runner said something changed.
    public func runnerChanged() {
        guard app.isTeamsMode, windowVisible() else { return }
        // A rescan of ours is running: one more after it. The app busy with anything else: nothing (that work
        // reads the runner again itself).
        if task != nil {
            queued = true
            return
        }
        guard mayRun else { return }
        request()
    }

    /// Waits for the rescan in flight and the one queued behind it.
    public func settle() async {
        await task?.value
    }

    private var mayRun: Bool {
        !app.isBusy && !app.presentationActive
            && app.route == .results
    }

    private func request() {
        guard task == nil else {
            queued = true
            return
        }
        task = Task { [weak self] in
            guard let self else { return }
            repeat {
                self.queued = false
                if self.mayRun { await self.app.quietRescan() }
            } while self.queued
            self.task = nil
        }
    }
}
