import SceneryKit
import SwiftUI

/// The post-scan question, or the single "Manage..." button after it was
/// answered. The three answers have equal weight: same style, none default.
struct QuestionBar: View {
    @ObservedObject var model: AppModel

    var body: some View {
        switch model.question {
        case .asking:
            VStack(alignment: .leading, spacing: 8) {
                Text(Copy.text(.questionTitle))
                    .font(Theme.Font.dialogTitle)
                    .foregroundColor(Theme.text)
                Text(Copy.text(.questionBody))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
                HStack(spacing: 12) {
                    Button(Copy.text(.manageAll)) { Task { await model.requestManageAll() } }
                    Button(Copy.text(.choose)) { model.openPicker(.manage) }
                    Button(Copy.text(.notNow)) { model.notNow() }
                }
                .disabled(model.isBusy)
            }
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Theme.card)
            .overlay(RoundedRectangle(cornerRadius: Theme.Metric.card).stroke(Theme.border))
            .clipShape(RoundedRectangle(cornerRadius: Theme.Metric.card))
        case .collapsed:
            if model.hasManageableRows {
                HStack {
                    Button(Copy.text(.manageMenu)) { model.openPicker(.manage) }
                        .disabled(model.isBusy)
                    Spacer()
                }
            }
        }
    }
}
