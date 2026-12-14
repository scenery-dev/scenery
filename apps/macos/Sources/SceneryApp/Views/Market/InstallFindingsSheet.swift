import SceneryKit
import SwiftUI

/// Shown when the basic check found something in what the user is installing. The check can miss things and a
/// finding is not proof of harm; the choice is the user's. Return and Escape cancel: installing needs a click.
struct InstallFindingsSheet: View {
    @Environment(\.colorSchemeContrast) private var contrast
    let items: [CatalogItem]
    let onInstall: () -> Void
    let onCancel: () -> Void

    private var list: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(items.enumerated()), id: \.element.id) { index, item in
                if index > 0 { Divider().background(Theme.borderSubtle) }
                VStack(alignment: .leading, spacing: 10) {
                    if items.count > 1 {
                        Text(item.name).font(Theme.Font.buttonMd).foregroundColor(Theme.text)
                            .lineLimit(1).truncationMode(.middle)
                    }
                    ForEach(Array(DetailPresenter.detailFindings(item.check).enumerated()), id: \.offset) { _, finding in
                        FindingRow(finding: finding)
                    }
                }
                .padding(Theme.Metric.cellHorizontal)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ScnDialogTitle(items.count == 1
                ? Copy.format(.installFindingsTitleOne, items[0].name)
                : Copy.format(.installFindingsTitleMany, items.count))
            Text(Copy.text(.installFindingsBody))
                .font(Theme.Font.small)
                .foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            if items.reduce(0, { $0 + $1.check.findings.count }) > 3 {
                ScrollView { list }.frame(height: 340).panel(contrast)
            } else {
                list.panel(contrast)
            }
            HStack(spacing: Theme.Metric.gapSmall) {
                // Return cancels too (installing needs a deliberate click): not drawn, only its shortcut.
                Button(Copy.text(.cancel), action: onCancel)
                    .keyboardShortcut(.defaultAction)
                    .opacity(0)
                    .frame(width: 0, height: 0)
                    .accessibilityHidden(true)
                Spacer()
                // Cancel at the leading side of the group (Escape); Install anyway trailing, never the default.
                Button(Copy.text(.cancel), role: .cancel, action: onCancel)
                    .buttonStyle(ScnButtonStyle(.secondary))
                    .keyboardShortcut(.cancelAction)
                Button(Copy.text(.installAnyway), action: onInstall)
                    .buttonStyle(ScnButtonStyle(.primary))
            }
        }
        .scnSheet()
        .frame(minWidth: 540, maxWidth: 620)
    }
}

private extension View {
    func panel(_ contrast: ColorSchemeContrast) -> some View {
        background(RoundedRectangle(cornerRadius: Theme.Metric.input).fill(Theme.background))
            .overlay(RoundedRectangle(cornerRadius: Theme.Metric.input)
                .stroke(contrast.scnBorder, lineWidth: Theme.Metric.borderWidth))
    }
}
