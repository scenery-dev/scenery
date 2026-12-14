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

/// Fixed column widths: [checkbox] Name (the rest) State [more].
enum TableColumns {
    static let gap: CGFloat = 12
    static let inset: CGFloat = Theme.Metric.cellHorizontal
    static let checkbox: CGFloat = 20
    static let state: CGFloat = 124
    /// Teams mode: wide enough for "Waiting for IT review" on one line.
    static let stateTeams: CGFloat = 190
    static func state(teams: Bool) -> CGFloat { teams ? stateTeams : state }
    static let more: CGFloat = 40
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
        case .update: return Copy.text(.pluginUpdate)
        case .finishInstall: return Copy.text(.pluginFinishInstall)
        case .chooseCopy: return Copy.text(.chooseCopy)
        case .openInPortal: return Copy.text(.openInPortal)
        case .removeDuplicate: return Copy.text(.removeDuplicate)
        case .compareCopy: return Copy.text(.compareCopy)
        case .useCopy: return Copy.text(.useCopy)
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
/// be done, a status pill for a label, the clickable lock for a Teams feature.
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
        case .remove: stateButton(.remove, color: Theme.red)
        case .removeDuplicate: stateButton(.removeDuplicate, color: Theme.accent)
        case .label(let text, let tone, let symbol):
            if isTeamsFeature {
                // Only a lock; the click opens the upgrade sheet, which is the way to reach out.
                Button { onAction(.teamsFeature) } label: {
                    Image(systemName: "lock.fill")
                        .font(.system(size: 13))
                        .foregroundColor(Theme.textMuted)
                        .frame(minWidth: 28, minHeight: 28, alignment: .leading)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(Copy.text(.teamsLockHelp))
                .accessibilityLabel(Copy.text(.teamsLockHelp))
                .disabled(isBusy)
            } else if !text.isEmpty {
                ChipView(text: text, tone: tone, symbol: symbol, lines: 2)
            }
        }
    }

    private func stateButton(_ action: RowAction, color: Color) -> some View {
        Button(RowActionTitle.text(action)) { onAction(action) }
            .buttonStyle(ScnButtonStyle(.pill(color), size: .sm))
            .lineLimit(1)
            .fixedSize()
            .disabled(isBusy)
    }
}

/// The warning icon beside a failing tool's name: red for critical, orange for
/// a warning, with a VoiceOver label and a tooltip. Nothing for any other verdict.
struct FailIcon: View {
    let verdict: CheckVerdict

    var body: some View {
        if case .fail = verdict {
            Image(systemName: "exclamationmark.triangle.fill")
                .font(.system(size: 13))
                .foregroundColor(ChipTone(for: verdict).foreground)
                .help(Copy.text(.failedCheckHelp))
                .accessibilityLabel(Copy.text(.failedCheckLabel))
        }
    }
}

/// The same warning triangle for a Teams row that is held, failed, blocked or rejected.
struct SyncAttentionIcon: View {
    let show: Bool

    var body: some View {
        if show {
            Image(systemName: "exclamationmark.triangle.fill")
                .font(.system(size: 13))
                .foregroundColor(ChipTone.orange.foreground)
                .help(Copy.text(.syncAttentionHelp))
                .accessibilityLabel(Copy.text(.syncAttentionHelp))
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
