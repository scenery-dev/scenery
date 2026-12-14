import SceneryKit
import SwiftUI

/// Teams mode: two or more copies of one skill differ and the runner will not pick. Keeping one moves the
/// others to the restore backups (nothing is deleted); Restore original setup puts them back.
struct ChooseCopySheet: View {
    let presentation: ChooseCopyPresentation
    let onKeep: (String) -> Void
    let onShow: (String) -> Void
    let onCancel: () -> Void
    /// Reads how the copies differ; the sheet works without it and Keep never waits for it.
    let loadDiff: (() async -> CopyDiffState)?
    @State private var diff: CopyDiffState

    init(presentation: ChooseCopyPresentation, onKeep: @escaping (String) -> Void, onShow: @escaping (String) -> Void,
         onCancel: @escaping () -> Void, diff: CopyDiffState = .loading, loadDiff: (() async -> CopyDiffState)? = nil) {
        self.presentation = presentation
        self.onKeep = onKeep
        self.onShow = onShow
        self.onCancel = onCancel
        self.loadDiff = loadDiff
        _diff = State(initialValue: diff)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ScnDialogTitle(Copy.format(.chooseCopyTitle, presentation.name))
            Text(Copy.text(presentation.hasSeveralOthers ? .chooseCopyBodyMany : .chooseCopyBody))
                .font(Theme.Font.small).foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            SplitCompareView(columns: columns, state: diff)
            HStack {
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
        presentation.copies.map { copy in
            CopyColumn(
                id: copy.id, title: copy.client, path: copy.path,
                details: AnyView(VStack(alignment: .leading, spacing: 2) {
                    if let modified = copy.modified {
                        Text(Copy.format(.chooseCopyModified, modified.formatted(date: .abbreviated, time: .shortened)))
                            .font(Theme.Font.small).foregroundColor(Theme.textMuted)
                    }
                    if copy.synced {
                        Text(Copy.text(.chooseCopySynced)).font(Theme.Font.small).foregroundColor(Theme.text)
                    } else if presentation.isMixed {
                        Text(Copy.text(.chooseCopyUseSynced)).font(Theme.Font.small).foregroundColor(Theme.text)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }),
                canKeep: presentation.canKeep(copy), onKeep: { onKeep(copy.id) }, onShow: { onShow(copy.id) })
        }
    }
}
