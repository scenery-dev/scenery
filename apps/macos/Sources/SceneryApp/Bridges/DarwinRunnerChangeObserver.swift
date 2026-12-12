import CoreFoundation
import Foundation
import SceneryKit

/// What the C callback holds: a weak reference, so a notification queued after the observer is gone finds nothing.
private final class WeakObserver: @unchecked Sendable {
    weak var target: DarwinRunnerChangeObserver?
}

/// Listens for the runner's Darwin notification (`dev.scenery.agent.changed`, no payload) and calls back on the
/// main actor. A Darwin notification costs nothing while idle: no timer, no polling. SceneryKit only knows the
/// `RunnerChangeObserving` protocol.
@MainActor
final class DarwinRunnerChangeObserver: RunnerChangeObserving {
    private var handler: (@MainActor () -> Void)?
    private var registered = false
    /// The registration key and the callback's context. Owned here, freed after `deinit` has removed the observer.
    private nonisolated let box = WeakObserver()

    init() { box.target = self }

    func start(onChange: @escaping @MainActor () -> Void) {
        handler = onChange
        guard !registered else { return }
        registered = true
        CFNotificationCenterAddObserver(
            CFNotificationCenterGetDarwinNotifyCenter(), Unmanaged.passUnretained(box).toOpaque(), { _, context, _, _, _ in
                guard let context else { return }
                // A strong reference to the box keeps it alive while the block is queued; the observer itself is
                // only reached through the weak `target`.
                let box = Unmanaged<WeakObserver>.fromOpaque(context).takeUnretainedValue()
                DispatchQueue.main.async {
                    MainActor.assumeIsolated { box.target?.deliver() }
                }
            }, RunnerChangeNotification.name as CFString, nil, .deliverImmediately)
    }

    func stop() {
        handler = nil
        guard registered else { return }
        registered = false
        CFNotificationCenterRemoveObserver(
            CFNotificationCenterGetDarwinNotifyCenter(), Unmanaged.passUnretained(box).toOpaque(),
            CFNotificationName(RunnerChangeNotification.name as CFString), nil)
    }

    private func deliver() { handler?() }

    deinit {
        CFNotificationCenterRemoveEveryObserver(
            CFNotificationCenterGetDarwinNotifyCenter(), Unmanaged.passUnretained(box).toOpaque())
    }
}
