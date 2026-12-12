import SceneryKit
import SwiftUI

/// Teams mode: two or more copies of one skill differ and the runner will not pick. Keeping one moves the
/// others to the restore backups (nothing is deleted); Restore original setup puts them back.
struct ChooseCopySheet: View {
    let presentation: ChooseCopyPresentation
    let onKeep: (String) -> Void
    let onShow: (String) -> Void
    let onCancel: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ScnDialogTitle(Copy.format(.chooseCopyTitle, presentation.name))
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
            HStack {
                Spacer()
                Button(Copy.text(.cancel), action: onCancel)
                    .buttonStyle(ScnButtonStyle(.secondary))
                    .keyboardShortcut(.cancelAction)
            }
        }
        .scnSheet()
        .frame(minWidth: 480)
    }
}
