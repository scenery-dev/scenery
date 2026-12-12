import Foundation

/// Hears that the runner changed something the menu bar item shows (the runner posts the Darwin notification
/// `dev.scenery.agent.changed`, no payload). The system registration lives in the app target
/// (`SceneryApp/Bridges/DarwinRunnerChangeObserver.swift`); the model only knows this protocol, so tests post
/// their own notifications and nothing here needs a system API.
@MainActor
public protocol RunnerChangeObserving: AnyObject {
    /// Starts listening; `onChange` runs on the main actor once per notification. Calling it again replaces the handler.
    func start(onChange: @escaping @MainActor () -> Void)
    /// Stops listening. Safe to call when not started.
    func stop()
}

/// The name of the runner's notification (Task 4).
public enum RunnerChangeNotification {
    public static let name = "dev.scenery.agent.changed"
}
