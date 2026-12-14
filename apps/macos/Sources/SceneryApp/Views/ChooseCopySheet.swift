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
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    copies
                    CopyDiffSection(state: diff)
                }
                .padding(2)
            }
            HStack {
                Spacer()
                Button(Copy.text(.cancel), role: .cancel, action: onCancel)
                    .buttonStyle(ScnButtonStyle(.secondary))
                    .keyboardShortcut(.cancelAction)
            }
        }
        .scnSheet()
        .frame(minWidth: 560, idealWidth: 760, maxWidth: 1040, minHeight: 380, idealHeight: 760, maxHeight: 900)
        .task { if let loadDiff { diff = await loadDiff() } }
    }

    @ViewBuilder private var copies: some View {
        Group {
            Text(Copy.text(presentation.hasSeveralOthers ? .chooseCopyBodyMany : .chooseCopyBody))
                .font(Theme.Font.small).foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            ForEach(presentation.copies, id: \.id) { copy in
                VStack(alignment: .leading, spacing: 8) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(copy.client).font(Theme.Font.body).foregroundColor(Theme.text)
                        Text(copy.path).font(Theme.Font.mono).foregroundColor(Theme.textMuted)
                            .lineLimit(1).truncationMode(.middle).textSelection(.enabled)
                        if let modified = copy.modified {
                            Text(Copy.format(.chooseCopyModified,
                                             modified.formatted(date: .abbreviated, time: .shortened)))
                                .font(Theme.Font.small).foregroundColor(Theme.textMuted)
                        }
                        if copy.synced {
                            Text(Copy.text(.chooseCopySynced))
                                .font(Theme.Font.small).foregroundColor(Theme.text)
                        } else if presentation.isMixed {
                            Text(Copy.text(.chooseCopyUseSynced))
                                .font(Theme.Font.small).foregroundColor(Theme.text)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                    .accessibilityElement(children: .combine)
                    HStack(spacing: Theme.Metric.gapSmall) {
                        Spacer()
                        Button(Copy.text(.showInFinder)) { onShow(copy.id) }
                            .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                            .accessibilityLabel(Copy.format(.chooseCopyRevealLabel, copy.client))
                        if presentation.canKeep(copy) {
                            Button(Copy.text(.chooseCopyKeep)) { onKeep(copy.id) }
                                .buttonStyle(ScnButtonStyle(.primary, size: .sm))
                                .accessibilityLabel(Copy.format(.chooseCopyKeepLabel, copy.client))
                        }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnCard(padding: EdgeInsets(top: 12, leading: 14, bottom: 12, trailing: 14))
            }
        }
    }
}
