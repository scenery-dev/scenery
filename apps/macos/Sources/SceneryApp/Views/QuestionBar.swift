import SceneryKit
import SwiftUI

/// The post-scan question: a card with a 2pt accent border. "Manage all" is
/// primary, the other two answers are secondary. None is the default button.
struct QuestionBar: View {
    @ObservedObject var model: AppModel

    var body: some View {
        if case .asking = model.question {
            let shape = RoundedRectangle(cornerRadius: Theme.Metric.card)
            VStack(alignment: .leading, spacing: 8) {
                Text(Copy.text(.questionTitle))
                    .font(Theme.Font.sectionTitle)
                    .foregroundColor(Theme.text)
                Text(Copy.text(.questionBody))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
                HStack(spacing: 12) {
                    Button(Copy.text(.manageAll)) { Task { await model.requestManageAll() } }
                        .buttonStyle(ScnButtonStyle(.primary, size: .sm))
                    Button(Copy.text(.choose)) { model.openPicker(.manage) }
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    Button(Copy.text(.notNow)) { model.notNow() }
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                }
                .padding(.top, 4)
                .disabled(model.isBusy)
            }
            .padding(.vertical, Theme.Metric.cardVertical)
            .padding(.horizontal, Theme.Metric.cardHorizontal)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(shape.fill(Theme.card))
            .overlay(shape.stroke(Theme.accent, lineWidth: Theme.Metric.borderWidth))
        }
    }
}

/// After the question was answered: one "Manage..." button in the title row.
struct CollapsedManageButton: View {
    @ObservedObject var model: AppModel

    var body: some View {
        if case .collapsed = model.question, model.hasManageableRows {
            Button(Copy.text(.manageMenu)) { model.openPicker(.manage) }
                .buttonStyle(ScnButtonStyle(.secondary))
                .disabled(model.isBusy)
        }
    }
}
