import AppKit
import SceneryKit
import SwiftUI

/// The 1pt line between rows.
struct ScnRowDivider: View {
    @Environment(\.colorSchemeContrast) private var contrast
    var body: some View {
        Rectangle().fill(contrast.scnBorder).frame(height: Theme.Metric.hairline)
            .accessibilityHidden(true)
    }
}

/// Fixed column widths. The tools list: [checkbox] mark, Name (the rest), [Remove]. The Marketplace's catalog
/// keeps its State column.
enum TableColumns {
    static let gap: CGFloat = 12
    static let inset: CGFloat = Theme.Metric.cellHorizontal
    static let checkbox: CGFloat = 20
    static let mark: CGFloat = 16
    /// A typed Status word with its dot, and a Check word (free mode).
    static let status: CGFloat = 112
    static let check: CGFloat = 96
    /// The catalog's State column.
    static let state: CGFloat = 124
    /// The quiet Remove (or an Action needed row's button) at a row's end.
    static let action: CGFloat = 120
    /// The least width of a row's Remove / Undo label, so those buttons are one width on every row.
    static let rowButtonLabel: CGFloat = 64
}

/// The user-facing title of a row action.
enum RowActionTitle {
    static func text(_ action: RowAction) -> String {
        switch action {
        case .manage: return Copy.text(.manageEllipsis)
        case .turnOn: return Copy.text(.turnOnEllipsis)
        case .remove: return Copy.text(.removeEllipsis)
        case .shareWithTeam: return Copy.text(.shareWithTeam)
        case .teamsFeature: return Copy.text(.stateTeamsFeature)
        case .details: return Copy.text(.details)
        case .update: return Copy.text(.pluginUpdate)
        case .finishInstall: return Copy.text(.pluginFinishInstall)
        case .chooseCopy: return Copy.text(.chooseCopy)
        case .openInPortal: return Copy.text(.openInPortal)
        case .removeDuplicate: return Copy.text(.removeDuplicateEllipsis)
        case .compareCopy: return Copy.text(.compareCopy)
        case .useCopy: return Copy.text(.useCopy)
        }
    }
}

/// A native checkbox that can show the mixed state (the header's select all).
struct TriStateCheckbox: NSViewRepresentable {
    let state: SelectionState
    let label: String
    /// Drawn beside the box (the counts line's "Select all"); empty draws the box alone.
    var title: String = ""
    let action: () -> Void

    final class Coordinator: NSObject {
        var action: () -> Void = {}
        @objc func clicked() { action() }
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeNSView(context: Context) -> NSButton {
        let button = NSButton(checkboxWithTitle: "", target: context.coordinator, action: #selector(Coordinator.clicked))
        button.allowsMixedState = true
        return button
    }

    func updateNSView(_ button: NSButton, context: Context) {
        context.coordinator.action = action
        if button.title != title {
            button.title = title
            button.font = NSFont.systemFont(ofSize: 13)
        }
        button.setAccessibilityLabel(label)
        button.toolTip = label
        // The click cycles the button's own state; the model's answer is what is shown.
        switch state {
        case .none: button.state = .off
        case .some: button.state = .mixed
        case .all: button.state = .on
        }
    }
}

/// A pointing-hand cursor over its whole area through the view's cursor rects
/// (AppKit resets them itself, so the cursor can never stay stuck). It is never
/// hit-tested, so clicks pass through to what is under it.
struct PointingHandCursor: NSViewRepresentable {
    final class CursorView: NSView {
        override func resetCursorRects() {
            addCursorRect(bounds, cursor: .pointingHand)
        }
        override func hitTest(_ point: NSPoint) -> NSView? { nil }
    }

    func makeNSView(context: Context) -> CursorView { CursorView() }
    func updateNSView(_ view: CursorView, context: Context) {}
}
