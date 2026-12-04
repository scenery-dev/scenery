import SceneryKit
import SwiftUI

/// Tick the items to act on. Flagged rows show their findings inline.
struct PickerSheet: View {
    @State var picker: PickerModel
    let isBusy: Bool
    let onConfirm: ([String]) -> Void
    let onCancel: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(title)
                .font(Theme.Font.dialogTitle)
                .foregroundColor(Theme.text)
            if picker.rows.isEmpty {
                Text(Copy.pickerEmpty(for: picker.mode))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
            }
            List {
                ForEach(picker.rows) { row in
                    Toggle(isOn: binding(row.id)) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(row.name).font(Theme.Font.body).foregroundColor(Theme.text)
                            Text(row.checkText)
                                .font(Theme.Font.mono)
                                .foregroundColor(row.checkTone == .critical ? Theme.red
                                    : (row.checkTone == .warning ? Theme.orange : Theme.textMuted))
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                }
            }
            HStack {
                Spacer()
                Button(Copy.text(.cancel), action: onCancel)
                Button(buttonLabel) { onConfirm(picker.selectedIds) }
                    .disabled(isBusy || picker.selected.isEmpty)
            }
        }
        .padding(24)
        .frame(minWidth: 520, minHeight: 420)
        .background(Theme.background)
    }

    private var title: String {
        switch picker.mode {
        case .manage: return Copy.text(.pickerManageTitle)
        case .turnOff: return Copy.text(.pickerTurnOffTitle)
        case .turnOn: return Copy.text(.pickerTurnOnTitle)
        case .remove: return Copy.text(.pickerRemoveTitle)
        }
    }

    private var buttonLabel: String {
        switch picker.mode {
        case .manage: return Copy.text(.pickerManageButton)
        case .turnOff: return Copy.text(.turnOff)
        case .turnOn: return Copy.text(.turnOn)
        case .remove: return Copy.text(.remove)
        }
    }

    private func binding(_ id: String) -> Binding<Bool> {
        Binding(
            get: { picker.selected.contains(id) },
            set: { on in
                if on { picker.selected.insert(id) } else { picker.selected.remove(id) }
            })
    }
}

/// Shown before "Manage all" when the basic check flagged something.
struct FlaggedConfirmSheet: View {
    let rows: [RowPresentation]
    let onManageAll: () -> Void
    let onChoose: () -> Void
    let onCancel: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(Copy.text(.confirmTitle))
                .font(Theme.Font.dialogTitle)
                .foregroundColor(Theme.text)
            Text(Copy.text(.confirmBody))
                .font(Theme.Font.small)
                .foregroundColor(Theme.textMuted)
            List {
                ForEach(rows) { row in
                    VStack(alignment: .leading, spacing: 2) {
                        Text(row.name).font(Theme.Font.body).foregroundColor(Theme.text)
                        Text(row.checkText)
                            .font(Theme.Font.mono)
                            .foregroundColor(row.checkTone == .critical ? Theme.red : Theme.orange)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
            HStack {
                Spacer()
                Button(Copy.text(.cancel), action: onCancel)
                Button(Copy.text(.choose), action: onChoose)
                Button(Copy.text(.manageAll), action: onManageAll)
            }
        }
        .padding(24)
        .frame(minWidth: 520, minHeight: 360)
        .background(Theme.background)
    }
}
