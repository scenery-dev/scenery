import SceneryKit
import SwiftUI

/// The first screen, laid out like a detail page: the title with the one informed action, "Get started", at the
/// trailing edge (the Return default), then what pressing it does, in plain words.
struct WelcomeView: View {
    @ObservedObject var model: AppModel
    let onScan: () -> Void

    var body: some View {
        PageScreen(column: PageMetric.formColumn) { width in
            VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
                PageHeader(
                    title: Copy.text(.welcomeTitle), width: width,
                    busyText: model.isBusy ? (model.progress ?? Copy.text(.scanning)) : nil,
                    actionsWidth: DetailActionsWidth.of([Copy.text(.getStartedButton)])) {
                    Button(Copy.text(.getStartedButton), action: onScan)
                        .buttonStyle(ScnButtonStyle(.primary, size: .sm))
                        .keyboardShortcut(.defaultAction)
                        .disabled(model.isBusy)
                }
                PageBanners(model: model)
            }
            DetailSection(title: Copy.text(.welcomeWhatHappens)) {
                Text(Copy.text(.welcomeBody))
                    .font(Theme.Font.body)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .scnCard()
            }
        }
    }
}
