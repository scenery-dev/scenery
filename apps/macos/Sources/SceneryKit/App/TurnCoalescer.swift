import Foundation

/// Runs `work` once on the next main run loop turn however many times it is asked for before then. Used where a
/// publisher fires several times in a turn (the window chrome follows the model once, after the changes landed) and
/// where work must not run inside a layout pass (a window resize asked for by a view's preference change).
@MainActor
public final class TurnCoalescer {
    private let work: @MainActor () -> Void
    private var pending = false

    public init(_ work: @escaping @MainActor () -> Void) { self.work = work }

    public func request() {
        guard !pending else { return }
        pending = true
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated {
                guard let self else { return }
                // Cleared first: a request made by the work itself runs again next turn.
                self.pending = false
                self.work()
            }
        }
    }
}
