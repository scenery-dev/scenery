import SceneryKit
import SwiftUI

struct ResultsView: View {
    let scan: SavedScan
    let isBusy: Bool
    let saveFailed: Bool
    let onScanAgain: () -> Void

    var body: some View {
        let inventory = scan.snapshot.inventory
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Text(Copy.text(.resultsTitle))
                    .font(Theme.heading(28))
                    .foregroundColor(Theme.text)
                Text(ResultsModel.scannedText(inventory))
                    .font(Theme.mono)
                    .foregroundColor(Theme.textCaption)
                    .help(ResultsModel.scannedAbsolute(inventory))
                Spacer()
                if isBusy {
                    ProgressView().controlSize(.small)
                    Text(Copy.text(.scanning))
                        .font(Theme.mono)
                        .foregroundColor(Theme.textCaption)
                }
                Button(Copy.text(.scanAgain), action: onScanAgain)
                    .disabled(isBusy)
            }
            Text(ResultsModel.countsLine(ResultsSections.counts(inventory)))
                .font(Theme.mono)
                .foregroundColor(Theme.textSupporting)
            if inventory.items.isEmpty {
                Text(Copy.text(.emptyInventory))
                    .font(Theme.small)
                    .foregroundColor(Theme.textSupporting)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            }
            List {
                ForEach(ResultsSections.make(inventory, managementAllowed: true)) { section in
                    Section(header: Text(section.title)) {
                        ForEach(section.rows) { row in
                            ItemRowView(row: row)
                        }
                    }
                }
            }
            Text(Copy.text(.basicCheckScope))
                .font(Theme.mono)
                .foregroundColor(Theme.textCaption)
                .fixedSize(horizontal: false, vertical: true)
            if saveFailed {
                Text(Copy.text(.saveFailedNote))
                    .font(Theme.mono)
                    .foregroundColor(Theme.textCaption)
            }
        }
        .padding(24)
    }
}
