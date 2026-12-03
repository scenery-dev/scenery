import Foundation

/// Every sheet and alert the window can show, with what it shows.
public enum Presentation: Equatable {
    case flaggedConfirm([RowPresentation])
    case picker(PickerModel)
    case upgrade(UpgradeReason)
    case leadForm(LeadFlow)
    case leadOutcome(LeadOutcome)
    case conflict(ConflictGroup)
    case removeConfirm([String])
    case restoreConfirm
    case statusRestoreConfirm

    public enum Kind: Equatable {
        case flaggedConfirm, picker, upgrade, leadForm, leadOutcome, conflict
        case removeConfirm, restoreConfirm, statusRestoreConfirm
    }

    public var kind: Kind {
        switch self {
        case .flaggedConfirm: return .flaggedConfirm
        case .picker: return .picker
        case .upgrade: return .upgrade
        case .leadForm: return .leadForm
        case .leadOutcome: return .leadOutcome
        case .conflict: return .conflict
        case .removeConfirm: return .removeConfirm
        case .restoreConfirm: return .restoreConfirm
        case .statusRestoreConfirm: return .statusRestoreConfirm
        }
    }

    /// Alerts and sheets are bound to different modifiers in the view.
    public var isAlert: Bool {
        switch self {
        case .removeConfirm, .restoreConfirm, .statusRestoreConfirm: return true
        default: return false
        }
    }
}

/// One presentation on screen; the id tells one showing from the next.
public struct PresentedItem: Identifiable, Equatable {
    public let id: Int
    public var presentation: Presentation
}

/// The one place that decides which sheet or alert is up. SwiftUI drops a
/// presentation asked for while another is still going away, so only one
/// is current at a time, a request made meanwhile waits in a queue, and the
/// next one is shown only once the view reports the current one gone.
///
/// Two timers keep a lost callback from stranding the app: a presentation
/// never reported shown is cleared after `showTimeout`, and one the model
/// closed but the view never reported gone counts as gone after
/// `dismissTimeout`.
@MainActor
public final class PresentationCoordinator {
    public private(set) var current: PresentedItem? { willSet { onChange?() } }
    public private(set) var queue: [Presentation] = [] { willSet { onChange?() } }
    /// Closed by the model, not yet reported gone by the view.
    public private(set) var closingID: Int? { willSet { onChange?() } }
    /// Called before any change, so the owning model can publish it.
    var onChange: (() -> Void)?

    private let showTimeout: TimeInterval
    private let dismissTimeout: TimeInterval
    private let settle: TimeInterval
    private var shownID: Int?
    private var nextID = 1
    private var idleActions: [() -> Void] = []
    private var settling = false

    /// `settle`: a short pause after the view reports a presentation gone,
    /// so an alert's window has finished closing before the next one opens.
    public init(showTimeout: TimeInterval = 3, dismissTimeout: TimeInterval = 1.5, settle: TimeInterval = 0.15) {
        self.showTimeout = showTimeout
        self.dismissTimeout = dismissTimeout
        self.settle = settle
    }

    /// Nothing on screen and nothing going away.
    public var isIdle: Bool { current == nil && closingID == nil && !settling }

    /// Shows it now when idle, otherwise after what is up (and anything
    /// queued before it). A request already up or queued is not repeated.
    public func present(_ p: Presentation) {
        if current?.presentation == p || queue.contains(p) { return }
        if isIdle { show(p) } else { queue.append(p) }
    }

    /// Runs the action now when idle, otherwise once everything queued has
    /// been shown and closed (used for a screen change after a sheet).
    public func whenIdle(_ action: @escaping () -> Void) {
        if isIdle && queue.isEmpty { action() } else { idleActions.append(action) }
    }

    /// Edits what the current presentation shows (the form's fields).
    public func updateCurrent(_ change: (inout Presentation) -> Void) {
        guard var item = current else { return }
        let kind = item.presentation.kind
        change(&item.presentation)
        guard item.presentation.kind == kind else { return }
        current = item
    }

    /// The model closes the current presentation when it is of this kind
    /// (a button in it ran, or the user cancelled it). Anything else stays.
    public func dismiss(_ kind: Presentation.Kind) {
        guard let item = current, item.presentation.kind == kind else { return }
        current = nil
        shownID = nil
        closingID = item.id
        let id = item.id
        after(dismissTimeout) { [weak self] in
            guard let self, self.closingID == id else { return }
            self.finishClosing()
        }
    }

    /// Drops queued requests of this kind (cancelling a run of conflicts).
    public func removeQueued(_ kind: Presentation.Kind) {
        queue.removeAll { $0.kind == kind }
    }

    /// The view reports the presentation is on screen.
    public func didShow(_ id: Int) {
        if current?.id == id { shownID = id }
    }

    /// The view reports the presentation fully gone (a sheet's
    /// onDisappear, an alert's binding going false). For the current one
    /// that the model did not close, this is a dismissal by the system.
    public func didDismiss(_ id: Int) {
        if closingID == id {
            finishClosing()
        } else if current?.id == id {
            current = nil
            shownID = nil
            closingID = id
            finishClosing()
        }
    }

    private func finishClosing() {
        closingID = nil
        if settle > 0 {
            settling = true
            after(settle) { [weak self] in
                guard let self else { return }
                self.settling = false
                self.advance()
            }
        } else {
            advance()
        }
    }

    private func advance() {
        guard isIdle else { return }
        if !queue.isEmpty {
            show(queue.removeFirst())
            return
        }
        let actions = idleActions
        idleActions = []
        actions.forEach { $0() }
    }

    private func show(_ p: Presentation) {
        let item = PresentedItem(id: nextID, presentation: p)
        nextID += 1
        shownID = nil
        current = item
        let id = item.id
        after(showTimeout) { [weak self] in
            guard let self, self.current?.id == id, self.shownID != id else { return }
            // SwiftUI never showed it: clear it so the buttons work again.
            self.current = nil
            self.advance()
        }
    }

    private func after(_ seconds: TimeInterval, _ action: @escaping @MainActor () -> Void) {
        Task { @MainActor in
            try? await Task.sleep(nanoseconds: UInt64(max(0, seconds) * 1_000_000_000))
            action()
        }
    }
}
