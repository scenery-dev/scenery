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
            Text(Copy.format(.conflictTitle, ActionSummarizer.displayName(group.candidates.first ?? "")))
                .font(Theme.Font.dialogTitle)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
            ForEach(group.candidates, id: \.self) { id in
                let item = inventory?.items.first { $0.id == id }
                Button(action: { choice = id }) {
                    HStack(alignment: .top, spacing: 8) {
                        Text(choice == id ? "✓" : "→")
                            .font(Theme.Font.mono)
                            .foregroundColor(choice == id ? Theme.accent : Theme.textMuted)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(item.map { ResultsSections.clientTitle($0.client) } ?? id)
                                .font(Theme.Font.body).foregroundColor(Theme.text)
                            if let item = item {
                                Text(item.path).font(Theme.Font.mono).foregroundColor(Theme.textMuted)
                                Text(RowPresenter.make(item, managementAllowed: true).checkText)
                                    .font(Theme.Font.mono).foregroundColor(Theme.textMuted)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                        }
                        Spacer()
                    }
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Theme.card)
                    .overlay(RoundedRectangle(cornerRadius: Theme.Metric.card)
                        .stroke(choice == id ? Theme.accent : Theme.border))
                }
                .buttonStyle(.plain)
            }
            HStack {
                Spacer()
                Button(Copy.text(.cancel), action: onCancel)
                Button(Copy.text(.conflictKeep)) { if let c = choice { onKeep(c) } }
                    .disabled(choice == nil)
            }
        }
        .padding(24)
        .frame(minWidth: 480)
        .background(Theme.background)
    }
}
