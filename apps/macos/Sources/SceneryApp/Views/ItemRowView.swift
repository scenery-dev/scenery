import SceneryKit
import SwiftUI

/// One skill, plugin or MCP server, with the actions its row offers.
struct ItemRowView: View {
    let row: RowPresentation
    let isBusy: Bool
    let onAction: (RowAction) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(row.name)
                    .font(Theme.Font.body)
                    .foregroundColor(Theme.text)
                Text(row.kindLabel)
                    .font(Theme.Font.mono)
                    .foregroundColor(Theme.textMuted)
                Spacer(minLength: 8)
                if row.actions.contains(.teamsFeature) {
                    Button(Copy.text(.stateTeamsFeature)) { onAction(.teamsFeature) }
                        .buttonStyle(.borderless)
                        .font(Theme.Font.mono)
                        .foregroundColor(Theme.accent)
                        .disabled(isBusy)
                } else if !row.stateText.isEmpty {
                    Text(row.stateText)
                        .font(Theme.Font.mono)
                        .foregroundColor(Theme.textMuted)
                }
                if row.actions.contains(.manage) {
                    Button(Copy.text(.pickerManageButton)) { onAction(.manage) }.disabled(isBusy)
                }
                if row.actions.contains(.turnOff) {
                    Button(Copy.text(.turnOff)) { onAction(.turnOff) }.disabled(isBusy)
                }
                if row.actions.contains(.turnOn) {
                    Button(Copy.text(.turnOn)) { onAction(.turnOn) }.disabled(isBusy)
                }
                if row.actions.contains(.shareWithTeam) {
                    Button(Copy.text(.shareWithTeam)) { onAction(.shareWithTeam) }
                        .buttonStyle(.borderless)
                        .disabled(isBusy)
                }
                if row.actions.contains(.remove) {
                    Button(Copy.text(.remove)) { onAction(.remove) }.disabled(isBusy)
                }
            }
            Text(row.path)
                .font(Theme.Font.mono)
                .foregroundColor(Theme.textMuted)
                .lineLimit(1)
                .truncationMode(.middle)
            Text(row.checkText)
                .font(Theme.Font.mono)
                .foregroundColor(color(row.checkTone))
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.vertical, 4)
    }

    private func color(_ tone: CheckTone) -> Color {
        switch tone {
        case .neutral: return Theme.textMuted
        case .warning: return Theme.orange
        case .critical: return Theme.red
        case .muted: return Theme.textMuted
        }
    }
}
