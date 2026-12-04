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
            ScnDialogTitle(title)
            if picker.rows.isEmpty {
                Text(Copy.pickerEmpty(for: picker.mode))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(picker.rows.enumerated()), id: \.element.id) { index, row in
                        if index > 0 { Divider().background(Theme.borderSubtle) }
                        Toggle(isOn: binding(row.id)) {
                            HStack(alignment: .firstTextBaseline, spacing: 8) {
                                Text(row.name).font(Theme.Font.body).foregroundColor(Theme.text)
                                    .lineLimit(1).truncationMode(.middle)
                                Spacer(minLength: 8)
                                ChipView(text: row.checkText, tone: ChipTone(for: row.checkTone), lines: 2)
                                    .help(row.checkText)
                            }
                        }
                        .padding(.vertical, Theme.Metric.cellVertical)
                        .padding(.horizontal, Theme.Metric.cellHorizontal)
                    }
                }
            }
            .background(RoundedRectangle(cornerRadius: Theme.Metric.input).fill(Theme.background))
            .overlay(RoundedRectangle(cornerRadius: Theme.Metric.input)
                .stroke(Theme.border, lineWidth: Theme.Metric.borderWidth))
            HStack(spacing: Theme.Metric.gapSmall) {
                Spacer()
                Button(Copy.text(.cancel), action: onCancel)
                    .buttonStyle(ScnButtonStyle(.secondary))
                Button(buttonLabel) { onConfirm(picker.selectedIds) }
                    .buttonStyle(ScnButtonStyle(picker.mode == .remove ? .danger : .primary))
                    .disabled(isBusy || picker.selected.isEmpty)
            }
        }
        .scnSheet()
        .frame(minWidth: 520, minHeight: 420)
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
            ScnDialogTitle(Copy.text(.confirmTitle))
            Text(Copy.text(.confirmBody))
                .font(Theme.Font.small)
                .foregroundColor(Theme.textMuted)
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(rows.enumerated()), id: \.element.id) { index, row in
                        if index > 0 { Divider().background(Theme.borderSubtle) }
                        HStack(alignment: .firstTextBaseline, spacing: 8) {
                            Text(row.name).font(Theme.Font.body).foregroundColor(Theme.text)
                                .lineLimit(1).truncationMode(.middle)
                            Spacer(minLength: 8)
                            ChipView(text: row.checkText, tone: ChipTone(for: row.checkTone), lines: 2)
                                .help(row.checkText)
                        }
                        .padding(.vertical, Theme.Metric.cellVertical)
                        .padding(.horizontal, Theme.Metric.cellHorizontal)
                    }
                }
            }
            .background(RoundedRectangle(cornerRadius: Theme.Metric.input).fill(Theme.background))
            .overlay(RoundedRectangle(cornerRadius: Theme.Metric.input)
                .stroke(Theme.border, lineWidth: Theme.Metric.borderWidth))
            HStack(spacing: Theme.Metric.gapSmall) {
                Spacer()
                Button(Copy.text(.cancel), action: onCancel)
                    .buttonStyle(ScnButtonStyle(.secondary))
                Button(Copy.text(.choose), action: onChoose)
                    .buttonStyle(ScnButtonStyle(.secondary))
                Button(Copy.text(.manageAll), action: onManageAll)
                    .buttonStyle(ScnButtonStyle(.primary))
            }
        }
        .scnSheet()
        .frame(minWidth: 520, minHeight: 360)
    }
}
