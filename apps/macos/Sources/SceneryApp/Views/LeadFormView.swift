import SceneryKit
import SwiftUI

/// The form behind "Get the report" and "Request a demo".
struct LeadFormView: View {
    @ObservedObject var model: AppModel
    @State private var showErrors = false

    var body: some View {
        let flow = model.leadFlow
        VStack(alignment: .leading, spacing: 12) {
            Text(Copy.text(flow?.savesReport == true ? .leadTitleReport : .leadTitleDemo))
                .font(Theme.Font.dialogTitle)
                .foregroundColor(Theme.text)
            TextField(Copy.text(.leadName), text: binding(\.name))
            TextField(Copy.text(.leadEmail), text: binding(\.email))
            TextField(Copy.text(.leadCompany), text: binding(\.company))
            TextField(Copy.text(.leadRole), text: binding(\.role))
            Toggle(Copy.text(.leadDemoCheckbox), isOn: binding(\.demoRequested))
            if flow?.savesReport == true {
                Toggle(Copy.text(.leadMachineName), isOn: binding(\.includeMachineName))
            }
            if showErrors, let errors = flow?.form.errors, !errors.isEmpty {
                ForEach(errors, id: \.self) { Text($0).font(Theme.Font.small).foregroundColor(Theme.red) }
            }
            if let notice = model.registryNotice {
                Text(notice).font(Theme.Font.mono).foregroundColor(Theme.textMuted)
            }
            Text(Copy.text(.leadSmallPrint))
                .font(Theme.Font.mono)
                .foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            HStack {
                Spacer()
                Button(Copy.text(.cancel)) { model.closeLeadForm() }
                Button(Copy.text(.leadSend)) {
                    if flow?.form.errors.isEmpty == false { showErrors = true; return }
                    Task { await model.submitLeadFlow() }
                }
                .disabled(model.isSubmittingLead)
            }
        }
        .textFieldStyle(.roundedBorder)
        .padding(24)
        .frame(minWidth: 460)
        .background(Theme.background)
    }

    private func binding<T>(_ path: WritableKeyPath<LeadForm, T>) -> Binding<T> {
        Binding(
            get: { model.leadFlow?.form[keyPath: path] ?? LeadForm(demoRequested: false)[keyPath: path] },
            set: { model.leadFlow?.form[keyPath: path] = $0 })
    }
}
