import SceneryKit
import SwiftUI

/// Two copies of one skill differ: pick the one to keep.
struct ConflictSheet: View {
    let group: ConflictGroup
    let inventory: Inventory?
    let onKeep: (String) -> Void
    let onCancel: () -> Void
    @State private var choice: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ScnDialogTitle(Copy.format(.conflictTitle, ActionSummarizer.displayName(group.candidates.first ?? "")))
            ForEach(group.candidates, id: \.self) { id in
                let item = inventory?.items.first { $0.id == id }
                Button(action: { choice = id }) {
                    HStack(alignment: .top, spacing: 8) {
                        Image(systemName: choice == id ? "checkmark.circle.fill" : "circle")
                            .font(.system(size: 15))
                            .foregroundColor(choice == id ? Theme.accent : Theme.textFaint)
                            .accessibilityHidden(true)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(item.map { ResultsSections.clientTitle($0.client) } ?? id)
                                .font(Theme.Font.body).foregroundColor(Theme.text)
                            if let item = item {
                                Text(item.path).font(Theme.Font.mono).foregroundColor(Theme.textMuted)
                                    .lineLimit(1).truncationMode(.middle)
                                let row = RowPresenter.make(item, managementAllowed: true)
                                ChipView(text: row.checkText, tone: ChipTone(for: row.checkTone), lines: 2)
                            }
                        }
                        Spacer()
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .scnCard(padding: EdgeInsets(top: 12, leading: 14, bottom: 12, trailing: 14))
                    .overlay(RoundedRectangle(cornerRadius: Theme.Metric.card)
                        .stroke(Theme.accent, lineWidth: Theme.Metric.borderWidth)
                        .opacity(choice == id ? 1 : 0))
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(choice == id ? .isSelected : [])
            }
            HStack(spacing: Theme.Metric.gapSmall) {
                Spacer()
                Button(Copy.text(.cancel), action: onCancel)
                    .buttonStyle(ScnButtonStyle(.secondary))
                Button(Copy.text(.conflictKeep)) { if let c = choice { onKeep(c) } }
                    .buttonStyle(ScnButtonStyle(.primary))
                    .disabled(choice == nil)
            }
        }
        .scnSheet()
        .frame(minWidth: 480)
    }
}
