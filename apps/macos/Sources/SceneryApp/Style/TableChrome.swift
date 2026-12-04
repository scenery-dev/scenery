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

/// Fixed column widths: [checkbox] Name (the rest) Check State [more].
enum TableColumns {
    static let gap: CGFloat = 12
    static let inset: CGFloat = Theme.Metric.cellHorizontal
    static let checkbox: CGFloat = 20
    static let check: CGFloat = 112
    static let state: CGFloat = 124
    static let more: CGFloat = 32
}

/// The user-facing title of a row action.
enum RowActionTitle {
    static func text(_ action: RowAction) -> String {
        switch action {
        case .manage: return Copy.text(.manage)
        case .turnOff: return Copy.text(.disable)
        case .turnOn: return Copy.text(.enable)
        case .remove: return Copy.text(.remove)
        case .shareWithTeam: return Copy.text(.shareWithTeam)
        case .teamsFeature: return Copy.text(.stateTeamsFeature)
        case .details: return Copy.text(.details)
        }
    }
}

/// A native checkbox that can show the mixed state (the header's select all).
struct TriStateCheckbox: NSViewRepresentable {
    let state: SelectionState
    let label: String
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

/// The State column and the detail page's state control: a button for what can
/// be done, a chip for a label, the clickable chip for the Teams feature.
struct StateControlView: View {
    let control: StateControl
    let isTeamsFeature: Bool
    let isBusy: Bool
    let onAction: (RowAction) -> Void

    var body: some View {
        switch control {
        case .manage: stateButton(.manage, color: Theme.accent)
        case .disable: stateButton(.turnOff, color: Theme.red)
        case .enable: stateButton(.turnOn, color: Theme.accent)
        case .label(let text, let tone):
            if isTeamsFeature {
                Button { onAction(.teamsFeature) } label: {
                    ChipView(text: text, tone: tone)
                        .frame(minHeight: 28)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .disabled(isBusy)
            } else if !text.isEmpty {
                ChipView(text: text, tone: tone, lines: 2)
            }
        }
    }

    private func stateButton(_ action: RowAction, color: Color) -> some View {
        Button(RowActionTitle.text(action)) { onAction(action) }
            .buttonStyle(ScnButtonStyle(.outline(color), size: .sm))
            .lineLimit(1)
            .fixedSize()
            .disabled(isBusy)
    }
}

/// The Check column's chip: Fail (red or orange), Not checked (gray), nothing for no findings.
struct VerdictChip: View {
    let verdict: CheckVerdict

    var body: some View {
        switch verdict {
        case .none: EmptyView()
        case .fail(let severity):
            ChipView(text: verdict.label, tone: severity == .critical ? .red : .orange)
        case .notChecked:
            ChipView(text: verdict.label, tone: .gray)
        }
    }
}
