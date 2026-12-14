import SceneryKit
import SwiftUI

/// The form behind "Get the report" and "Request a demo".
struct LeadFormView: View {
    @ObservedObject var model: AppModel
    @State private var showErrors: Bool

    init(model: AppModel, showErrors: Bool = false) {
        self.model = model
        _showErrors = State(initialValue: showErrors)
    }

    var body: some View {
        let flow = model.leadFlow
        VStack(alignment: .leading, spacing: 12) {
            ScnDialogTitle(Copy.text(flow?.savesReport == true ? .leadTitleReport : .leadTitleDemo))
            field(.leadName, \.name)
            field(.leadEmail, \.email)
            field(.leadCompany, \.company)
            field(.leadRole, \.role)
            Toggle(Copy.text(.leadDemoCheckbox), isOn: binding(\.demoRequested))
            if flow?.savesReport == true {
                Toggle(Copy.text(.leadMachineName), isOn: binding(\.includeMachineName))
            }
            if showErrors, let errors = flow?.form.errors, !errors.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(errors, id: \.self) { Text($0).font(Theme.Font.small).foregroundColor(Theme.text) }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnNotice(tone: .critical)
            }
            if let notice = model.registryNotice {
                Text(notice).font(Theme.Font.meta).foregroundColor(Theme.textMuted)
            }
            Text(Copy.text(.leadSmallPrint))
                .font(Theme.Font.note)
                .foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: Theme.Metric.gapSmall) {
                Spacer()
                Button(Copy.text(.cancel), role: .cancel) { model.closeLeadForm() }
                    .buttonStyle(ScnButtonStyle(.secondary))
                    .keyboardShortcut(.cancelAction)
                Button(Copy.text(.leadSend)) {
                    if flow?.form.errors.isEmpty == false { showErrors = true; return }
                    Task { await model.submitLeadFlow() }
                }
                .buttonStyle(ScnButtonStyle(.primary))
                .disabled(model.isSubmittingLead)
            }
        }
        .scnSheet()
        .frame(minWidth: 460)
    }

    /// Micro label above a portal-styled field; the label doubles as the
    /// field's accessibility label.
    private func field(_ key: CopyKey, _ path: WritableKeyPath<LeadForm, String>) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            ScnFieldLabel(Copy.text(key))
            TextField("", text: binding(path))
                .textFieldStyle(ScnTextFieldStyle())
                .accessibilityLabel(Copy.text(key))
        }
    }

    private func binding<T>(_ path: WritableKeyPath<LeadForm, T>) -> Binding<T> {
        Binding(
            get: { model.leadFlow?.form[keyPath: path] ?? LeadForm(demoRequested: false)[keyPath: path] },
            set: { model.leadFlow?.form[keyPath: path] = $0 })
    }
}
