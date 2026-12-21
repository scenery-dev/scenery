import SceneryKit
import SwiftUI

/// Shown when the basic check found something in what the user is installing. The check can miss things and a
/// finding is not proof of harm; the choice is the user's. Cancel is the default (Return) and trails; Install
/// anyway is the secondary button before it, so installing needs a click.
struct InstallFindingsSheet: View {
    @Environment(\.colorSchemeContrast) private var contrast
    let items: [CatalogItem]
    let onInstall: () -> Void
    let onCancel: () -> Void

    private var list: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(items.enumerated()), id: \.element.id) { index, item in
                if index > 0 { Divider().background(Theme.hairline) }
                VStack(alignment: .leading, spacing: 10) {
                    if items.count > 1 {
                        Text(shown: item.name).font(Theme.Font.body).foregroundColor(Theme.text)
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
        let confirmation = Confirmation.installAnyway(names: items.map(\.name))
        VStack(alignment: .leading, spacing: 12) {
            ScnDialogTitle(confirmation.title)
            Text(shown: confirmation.message)
                .font(Theme.Font.body)
                .foregroundColor(Theme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
            if items.reduce(0, { $0 + $1.check.findings.count }) > 3 {
                ScrollView { list }.frame(height: 340).panel(contrast)
            } else {
                list.panel(contrast)
            }
            ConfirmationButtons(confirmation: confirmation) { choice in
                if choice == .confirm { onInstall() } else { onCancel() }
            }
        }
        .scnSheet()
        .frame(width: 480)
    }
}

private extension View {
    func panel(_ contrast: ColorSchemeContrast) -> some View {
        background(RoundedRectangle(cornerRadius: Theme.Metric.input).fill(Theme.surface))
            .overlay(RoundedRectangle(cornerRadius: Theme.Metric.input)
                .stroke(contrast.scnBorder, lineWidth: Theme.Metric.hairline))
    }
}
