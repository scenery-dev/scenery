import SceneryKit
import SwiftUI

/// Shown above the table while rows are ticked: the count, one button per
/// bulk action that applies, and Select none.
struct BulkBar: View {
    @ObservedObject var model: AppModel

    var body: some View {
        if !model.selection.isEmpty, !model.bulkActions.isEmpty {
            let shape = RoundedRectangle(cornerRadius: Theme.Metric.card)
            HStack(spacing: 12) {
                Text(Copy.format(.selectionCount, model.selection.count))
                    .font(Theme.Font.buttonMd)
                    .foregroundColor(Theme.text)
                ForEach(model.bulkActions) { bulk in
                    Button(bulk.title) { Task { await model.performBulk(bulk.kind) } }
                        .buttonStyle(ScnButtonStyle(bulk.kind == .disable || bulk.kind == .remove ? .danger : .secondary, size: .sm))
                        .disabled(model.isBusy)
                }
                Spacer(minLength: 8)
                Button(Copy.text(.selectNone)) { model.selectNone() }
                    .buttonStyle(ScnButtonStyle(.ghost, size: .sm))
            }
            .padding(.vertical, 10)
            .padding(.horizontal, Theme.Metric.cardHorizontal)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(shape.fill(Theme.card))
            .overlay(shape.stroke(Theme.accent, lineWidth: Theme.Metric.borderWidth))
        }
    }
}
