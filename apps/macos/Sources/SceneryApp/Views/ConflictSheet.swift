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
            SplitCompareView(columns: columns, state: diff)
            HStack(spacing: Theme.Metric.gapSmall) {
                Spacer()
                Button(Copy.text(.cancel), role: .cancel, action: onCancel)
                    .buttonStyle(ScnButtonStyle(.secondary))
                    .keyboardShortcut(.cancelAction)
            }
        }
        .scnSheet()
        .frame(minWidth: 760, idealWidth: 920, maxWidth: 1200, minHeight: 420, idealHeight: 760, maxHeight: 900)
        .task { if let loadDiff { diff = await loadDiff() } }
    }

    /// One column per copy; neither Keep this one is the default button.
    private var columns: [CopyColumn] {
        group.candidates.map { id in
            let item = inventory?.items.first { $0.id == id }
            return CopyColumn(
                id: id, title: item.map(ConflictGroup.copyTitle) ?? id, path: item?.path ?? "",
                details: AnyView(Group {
                    if let item {
                        let row = RowPresenter.make(item, managementAllowed: true)
                        CheckCell(text: row.checkText, tone: row.checkTone)
                    }
                }),
                canKeep: true, onKeep: { onKeep(id) }, onShow: nil)
        }
    }
}
