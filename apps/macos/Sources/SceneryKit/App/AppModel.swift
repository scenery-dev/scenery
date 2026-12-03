import Foundation

public enum Route: Equatable { case welcome, results, restoreReport, status, enableSync }

/// What the window shows and the one runner command that may run at a time.
@MainActor
public final class AppModel: ObservableObject {
    @Published public private(set) var route: Route = .welcome
    @Published public private(set) var saved: SavedScan?
    @Published public private(set) var isBusy = false
    /// The last scan is on screen but could not be written to disk.
    @Published public private(set) var saveFailed = false
    @Published public var error: RunnerError?

    private let runner: RunnerClient
    private let scans: ScanStore
    private let appState: AppStateStore

    public init(runner: RunnerClient, scans: ScanStore, appState: AppStateStore) {
        self.runner = runner
        self.scans = scans
        self.appState = appState
    }

    /// Loads the saved scan without running the helper.
    public func start() {
        saved = scans.load()
        route = saved == nil ? .welcome : .results
    }

    /// Scans, saves, and shows the results. A failure leaves the previous
    /// scan as it was and sets `error`.
    public func scan() async {
        guard !isBusy else { return }
        isBusy = true
        error = nil
        defer { isBusy = false }
        do {
            let snapshot = try await runner.inventory()
            do {
                saved = try scans.save(snapshot)
                saveFailed = false
            } catch {
                saved = SavedScan(snapshot: snapshot, fileURL: scans.fileURL)
                saveFailed = true
            }
            route = .results
        } catch let e as RunnerError {
            error = e
        } catch {
            self.error = .launchFailed(error.localizedDescription)
        }
    }
}
