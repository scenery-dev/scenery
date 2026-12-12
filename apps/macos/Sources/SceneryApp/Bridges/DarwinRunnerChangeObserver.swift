import CoreFoundation
import Foundation
import SceneryKit

/// Listens for the runner's Darwin notification (`dev.scenery.agent.changed`, no payload) and calls back on the
/// main actor. A Darwin notification costs nothing while idle: no timer, no polling. SceneryKit only knows the
/// `RunnerChangeObserving` protocol.
@MainActor
final class DarwinRunnerChangeObserver: RunnerChangeObserving {
    private var handler: (@MainActor () -> Void)?
    private var registered = false

    func start(onChange: @escaping @MainActor () -> Void) {
        handler = onChange
        guard !registered else { return }
        registered = true
        let center = CFNotificationCenterGetDarwinNotifyCenter()
        let observer = Unmanaged.passUnretained(self).toOpaque()
        CFNotificationCenterAddObserver(center, observer, { _, observer, _, _, _ in
            guard let observer else { return }
            // The observer outlives the registration (`stop` and `deinit` remove it first); hop to the main
            // actor before touching it.
            let box = Unmanaged<DarwinRunnerChangeObserver>.fromOpaque(observer)
            DispatchQueue.main.async {
                MainActor.assumeIsolated { box.takeUnretainedValue().deliver() }
            }
        }, RunnerChangeNotification.name as CFString, nil, .deliverImmediately)
    }

    func stop() {
        handler = nil
        guard registered else { return }
        registered = false
        CFNotificationCenterRemoveObserver(
            CFNotificationCenterGetDarwinNotifyCenter(), Unmanaged.passUnretained(self).toOpaque(),
            CFNotificationName(RunnerChangeNotification.name as CFString), nil)
    }

    private func deliver() { handler?() }

    deinit {
        // Not on the main actor here; the registration is keyed by this address and removed unconditionally.
        CFNotificationCenterRemoveEveryObserver(
            CFNotificationCenterGetDarwinNotifyCenter(), Unmanaged.passUnretained(self).toOpaque())
    }
}
