import SceneryKit
import SwiftUI

/// A column header cell: micro uppercase text on the table head background.
struct TableHeaderCell: View {
    let title: String

    init(_ title: String) { self.title = title }

    var body: some View {
        Text(title.uppercased())
            .font(Theme.Font.micro)
            .kerning(Theme.Metric.microTracking)
            .foregroundColor(Theme.textMuted)
            .lineLimit(1)
            .padding(.vertical, Theme.Metric.cellVertical)
            .padding(.horizontal, Theme.Metric.cellHorizontal)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Theme.theadBackground)
    }
}

/// The 1pt line between rows.
struct ScnRowDivider: View {
    @Environment(\.colorSchemeContrast) private var contrast
    var body: some View {
        Rectangle().fill(contrast.scnBorder).frame(height: Theme.Metric.hairline)
            .accessibilityHidden(true)
    }
}
