import SceneryKit
import SwiftUI

/// One skill, plugin or MCP server. Display only; the actions come later.
struct ItemRowView: View {
    let row: RowPresentation

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(row.name)
                    .font(Theme.body)
                    .foregroundColor(Theme.text)
                Text(row.kindLabel)
                    .font(Theme.mono)
                    .foregroundColor(Theme.textCaption)
                Spacer(minLength: 8)
                if !row.stateText.isEmpty {
                    Text(row.stateText)
                        .font(Theme.mono)
                        .foregroundColor(Theme.textSupporting)
                }
            }
            Text(row.path)
                .font(Theme.mono)
                .foregroundColor(Theme.textCaption)
                .lineLimit(1)
                .truncationMode(.middle)
            Text(row.checkText)
                .font(Theme.mono)
                .foregroundColor(color(row.checkTone))
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.vertical, 4)
    }

    private func color(_ tone: CheckTone) -> Color {
        switch tone {
        case .neutral: return Theme.textSupporting
        case .warning: return Theme.accent
        case .critical: return Theme.critical
        case .muted: return Theme.textCaption
        }
    }
}
