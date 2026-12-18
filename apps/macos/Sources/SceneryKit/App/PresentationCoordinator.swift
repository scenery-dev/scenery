import Foundation

/// Every sheet the window can show (confirmations are sheets too), with what it shows.
public enum Presentation: Equatable {
    case upgrade(UpgradeReason)
    case leadForm(LeadFlow)
    case leadOutcome(LeadOutcome)
    case conflict(ConflictGroup)
    case chooseCopy(ChooseCopyPresentation)
    case compareCopy(ComparePresentation)
    case useCopyConfirm(UseCopyRequest)
    case removeConfirm([String])
    case restoreConfirm
    case statusRestoreConfirm
    case addRepository
    case installFindings([CatalogItem])
    case removeRepositoryConfirm(String)
    case restartRunnerConfirm, signOutConfirm
    /// "Pair this Mac again": the pairing code field (IT revoked this Mac).
    case pairAgain
    /// Asks first because the app cannot undo it: Add to Scenery, Turn on, Remove duplicate, a Marketplace
    /// Uninstall or Update, and (Teams) Add back.
    case manageConfirm([String]), turnOnConfirm([String]), removeDuplicateConfirm([String])
    case marketUninstallConfirm([String]), marketUpdateConfirm(MarketUpdateRequest), addBackConfirm(String)
    /// Add back refused because the name is in use: a sheet with the runner's sentence and OK.
    case addBackRefused(AddBackRefusal)

    public enum Kind: Equatable {
        case upgrade, leadForm, leadOutcome, conflict, chooseCopy, compareCopy, useCopyConfirm
        case removeConfirm, restoreConfirm, statusRestoreConfirm
        case addRepository, installFindings, removeRepositoryConfirm
        case restartRunnerConfirm, signOutConfirm, pairAgain
        case manageConfirm, turnOnConfirm, removeDuplicateConfirm, marketUninstallConfirm, marketUpdateConfirm
        case addBackConfirm, addBackRefused
    }

    public var kind: Kind {
        switch self {
        case .upgrade: return .upgrade
        case .leadForm: return .leadForm
        case .leadOutcome: return .leadOutcome
        case .conflict: return .conflict
        case .chooseCopy: return .chooseCopy
        case .compareCopy: return .compareCopy
        case .useCopyConfirm: return .useCopyConfirm
        case .removeConfirm: return .removeConfirm
        case .restoreConfirm: return .restoreConfirm
        case .statusRestoreConfirm: return .statusRestoreConfirm
        case .addRepository: return .addRepository
        case .installFindings: return .installFindings
        case .removeRepositoryConfirm: return .removeRepositoryConfirm
        case .restartRunnerConfirm: return .restartRunnerConfirm
        case .signOutConfirm: return .signOutConfirm
        case .pairAgain: return .pairAgain
        case .manageConfirm: return .manageConfirm
        case .turnOnConfirm: return .turnOnConfirm
        case .removeDuplicateConfirm: return .removeDuplicateConfirm
        case .marketUninstallConfirm: return .marketUninstallConfirm
        case .marketUpdateConfirm: return .marketUpdateConfirm
        case .addBackConfirm: return .addBackConfirm
        case .addBackRefused: return .addBackRefused
        }
    }
}

/// The sheet an Add back refused for a taken name shows.
public struct AddBackRefusal: Equatable {
    public let name: String
    /// The runner's own sentence.
    public let message: String
    public init(name: String, message: String) {
        self.name = name
        self.message = message
    }
    public var title: String { Copy.format(.addBackRefusedTitle, name) }
}

/// What a Marketplace Update confirmation runs: the skills to update, and (Install (N) with updates among the
/// ticked rows) the ones installed with them.
public struct MarketUpdateRequest: Equatable {
    public let install: [String]
    public let update: [String]
    /// From the bulk bar: the ticks go once it ran.
    public let fromSelection: Bool

    public init(install: [String], update: [String], fromSelection: Bool) {
        self.install = install
        self.update = update
        self.fromSelection = fromSelection
    }
}

/// The window a sheet shows in: the main window, or the Settings window for what was asked for there.
public enum PresentationWindow: Equatable { case main, settings }

/// One presentation on screen; the id tells one showing from the next.
public struct PresentedItem: Identifiable, Equatable {
    public let id: Int
    public var presentation: Presentation
    /// Decided when it is shown.
    public var window: PresentationWindow = .main
}

/// The one place that decides which sheet is up. SwiftUI drops a
/// presentation asked for while another is still going away, so only one
/// is current at a time, a request made meanwhile waits in a queue, and the
/// next one is shown only once the view reports the current one gone.
///
/// Everything, the confirmations included, is a sheet: the view reports
/// "shown" from the sheet's onAppear, so a dropped one is never reported.
///
/// Two timers keep a lost callback from stranding the app: a presentation
/// never reported shown is cleared once the window could show it for
/// `showTimeout` in a row (never while it is minimized, hidden or
/// occluded), and one the model closed but the view never reported gone
/// counts as gone after `dismissTimeout`. A cleared conflict goes back to
/// the head of the queue; a cleared confirmation is simply cancelled.
@MainActor
public final class PresentationCoordinator {
    public private(set) var current: PresentedItem? { willSet { onChange?() } }
    public private(set) var queue: [Presentation] = [] { willSet { onChange?() } }
    /// Closed by the model, not yet reported gone by the view.
    public private(set) var closingID: Int? { willSet { onChange?() } }
    /// Called before any change, so the owning model can publish it.
    var onChange: (() -> Void)?
    /// Called whenever the current presentation ends by any path (the model
    /// closed it, the system dismissed it, or it was never shown and timed out).
    var onEnded: ((Presentation) -> Void)?
    /// Which window shows a presentation, asked when it is shown (the main window when unset).
    var windowFor: ((Presentation) -> PresentationWindow)?

    private let isWindowVisible: @MainActor () -> Bool
    private let showTimeout: TimeInterval
    private let dismissTimeout: TimeInterval
    private let settle: TimeInterval
    private var shownID: Int?
    private var nextID = 1
    private var idleActions: [() -> Void] = []
    /// Published like the others: `isIdle` reads it, and the toolbar re-enables its buttons only on a change.
    private var settling = false { willSet { onChange?() } }

    /// `settle`: a short pause after the view reports a presentation gone,
    /// so its sheet has finished closing before the next one opens.
    /// `isWindowVisible`: whether the window can show a sheet now.
    public init(showTimeout: TimeInterval = 3, dismissTimeout: TimeInterval = 1.5, settle: TimeInterval = 0.15,
                isWindowVisible: @escaping @MainActor () -> Bool = { true }) {
        self.isWindowVisible = isWindowVisible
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
        onEnded?(item.presentation)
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

    /// The view reports the presentation fully gone (the sheet's
    /// onDisappear). For the current one
    /// that the model did not close, this is a dismissal by the system.
    public func didDismiss(_ id: Int) {
        if closingID == id {
            finishClosing()
        } else if let item = current, item.id == id {
            onEnded?(item.presentation)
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
        let item = PresentedItem(id: nextID, presentation: p, window: windowFor?(p) ?? .main)
        nextID += 1
        shownID = nil
        current = item
        watchUntilShown(item.id)
    }

    /// Clears the item only after the window could have shown it for
    /// `showTimeout` in a row; time while it cannot show it does not count.
    private func watchUntilShown(_ id: Int) {
        let poll = min(0.25, max(0.005, showTimeout / 4))
        Task { @MainActor [weak self] in
            var visibleFor: TimeInterval = 0
            while true {
                try? await Task.sleep(nanoseconds: UInt64(poll * 1_000_000_000))
                guard let self, self.current?.id == id, self.shownID != id else { return }
                visibleFor = self.isWindowVisible() ? visibleFor + poll : 0
                if visibleFor >= self.showTimeout {
                    self.clearNeverShown()
                    return
                }
            }
        }
    }

    /// SwiftUI never showed it: clear it so the buttons work again. A
    /// conflict is asked again; a confirmation counts as cancelled.
    private func clearNeverShown() {
        guard let item = current else { return }
        current = nil
        shownID = nil
        onEnded?(item.presentation)
        if case .conflict = item.presentation { queue.insert(item.presentation, at: 0) }
        advance()
    }

    private func after(_ seconds: TimeInterval, _ action: @escaping @MainActor () -> Void) {
        Task { @MainActor in
            try? await Task.sleep(nanoseconds: UInt64(max(0, seconds) * 1_000_000_000))
            action()
        }
    }
}
