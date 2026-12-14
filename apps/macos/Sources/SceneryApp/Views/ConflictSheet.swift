import SceneryKit
import SwiftUI

/// Two copies of one skill differ: pick the one to keep.
struct ConflictSheet: View {
    let group: ConflictGroup
    let inventory: Inventory?
    let onKeep: (String) -> Void
    let onCancel: () -> Void
    /// Reads how the copies differ; the sheet works without it and Keep never waits for it.
    let loadDiff: (() async -> CopyDiffState)?
    @State private var choice: String?
    @State private var diff: CopyDiffState

    init(group: ConflictGroup, inventory: Inventory?, onKeep: @escaping (String) -> Void,
         onCancel: @escaping () -> Void, diff: CopyDiffState = .loading, loadDiff: (() async -> CopyDiffState)? = nil) {
        self.group = group
        self.inventory = inventory
        self.onKeep = onKeep
        self.onCancel = onCancel
        self.loadDiff = loadDiff
        _diff = State(initialValue: diff)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ScnDialogTitle(Copy.format(.conflictTitle, ActionSummarizer.displayName(group.candidates.first ?? "")))
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    copies
                    CopyDiffSection(state: diff)
                }
                .padding(2)
            }
            HStack(spacing: Theme.Metric.gapSmall) {
                Spacer()
                Button(Copy.text(.cancel), role: .cancel, action: onCancel)
                    .buttonStyle(ScnButtonStyle(.secondary))
                    .keyboardShortcut(.cancelAction)
                Button(Copy.text(.conflictKeep)) { if let c = choice { onKeep(c) } }
                    .buttonStyle(ScnButtonStyle(.primary))
                    .keyboardShortcut(.defaultAction)
                    .disabled(choice == nil)
            }
        }
        .scnSheet()
        .frame(minWidth: 560, idealWidth: 760, maxWidth: 1040, minHeight: 380, idealHeight: 760, maxHeight: 900)
        .task { if let loadDiff { diff = await loadDiff() } }
    }

    @ViewBuilder private var copies: some View {
        Group {
            ForEach(group.candidates, id: \.self) { id in
                let item = inventory?.items.first { $0.id == id }
                Button(action: { choice = id }) {
                    HStack(alignment: .top, spacing: 8) {
                        Image(systemName: choice == id ? "checkmark.circle.fill" : "circle")
                            .font(.system(size: 15))
                            .foregroundColor(choice == id ? Theme.accent : Theme.textFaint)
                            .accessibilityHidden(true)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(item.map(ConflictGroup.copyTitle) ?? id)
                                .font(Theme.Font.body).foregroundColor(Theme.text)
                            if let item = item {
                                Text(item.path).font(Theme.Font.mono).foregroundColor(Theme.textMuted)
                                    .lineLimit(1).truncationMode(.middle)
                                let row = RowPresenter.make(item, managementAllowed: true)
                                CheckCell(text: row.checkText, tone: row.checkTone)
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
        }
    }
}
