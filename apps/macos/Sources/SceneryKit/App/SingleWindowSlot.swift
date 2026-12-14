import Foundation

/// One window of a kind for the whole app (the Settings window): the first `open()` makes it, every later one
/// brings the same window to the front. Nothing is saved; the window is made only when first asked for.
@MainActor
public final class SingleWindowSlot<Window: AnyObject> {
    private let make: () -> Window
    private let show: (Window, _ firstTime: Bool) -> Void
    public private(set) var window: Window?

    public init(make: @escaping () -> Window, show: @escaping (Window, _ firstTime: Bool) -> Void) {
        self.make = make
        self.show = show
    }

    public func open() {
        if let window {
            show(window, false)
        } else {
            let window = make()
            self.window = window
            show(window, true)
        }
    }
}
