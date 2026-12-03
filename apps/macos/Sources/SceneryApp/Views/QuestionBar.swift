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
                    .font(Theme.heading(20))
                    .foregroundColor(Theme.text)
                Text(Copy.text(.questionBody))
                    .font(Theme.small)
                    .foregroundColor(Theme.textSupporting)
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
            .overlay(RoundedRectangle(cornerRadius: Theme.radiusCard).stroke(Theme.divider))
            .clipShape(RoundedRectangle(cornerRadius: Theme.radiusCard))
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
