import SceneryKit
import SwiftUI

/// Add repository: one field for `owner/repo` or a GitHub URL. Progress and failures show inside the sheet.
/// Return adds, Escape cancels.
struct AddRepositorySheet: View {
    let suggestions: [SuggestedRepository]
    let progress: String?
    let error: String?
    let onAdd: (String) -> Void
    let onCancel: () -> Void
    @State private var text: String

    init(initialText: String = "", linkedIds: [String] = [], progress: String?, error: String?,
         onAdd: @escaping (String) -> Void, onCancel: @escaping () -> Void) {
        _text = State(initialValue: initialText)
        self.suggestions = SuggestedRepositories.notLinked(linkedIds: linkedIds)
        self.progress = progress
        self.error = error
        self.onAdd = onAdd
        self.onCancel = onCancel
    }

    private var busy: Bool { progress != nil }
    private var blank: Bool { text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ScnDialogTitle(Copy.text(.addRepositoryTitle))
            VStack(alignment: .leading, spacing: 4) {
                ScnFieldLabel(Copy.text(.addRepositoryField))
                TextField(Copy.text(.addRepositoryPlaceholder), text: $text)
                    .textFieldStyle(ScnTextFieldStyle())
                    .disabled(busy)
                    .onSubmit(submit)
                    .accessibilityLabel(Copy.text(.addRepositoryField))
            }
            Text(Copy.text(.addRepositoryHint))
                .font(Theme.Font.body)
                .foregroundColor(Theme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
            if !suggestions.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    ScnFieldLabel(Copy.text(.suggestedRepositories))
                    ForEach(suggestions) { suggestion in
                        HStack(spacing: Theme.Metric.gapSmall) {
                            VStack(alignment: .leading, spacing: 1) {
                                Text(shown: suggestion.id)
                                    .font(Theme.Font.body)
                                    .foregroundColor(Theme.text)
                                Text(shown: suggestion.description)
                                    .font(Theme.Font.body)
                                    .foregroundColor(Theme.textSecondary)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                            Spacer(minLength: Theme.Metric.gapSmall)
                            Button(Copy.text(.addRepositoryButton)) { onAdd(suggestion.id) }
                                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                                .disabled(busy)
                                .accessibilityLabel(Copy.format(.suggestedAddLabel, suggestion.id))
                        }
                    }
                }
            }
            if let progress {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text(shown: progress)
                        .font(Theme.Font.body)
                        .foregroundColor(Theme.textSecondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }
            if let error, !busy {
                Text(shown: error)
                    .font(Theme.Font.body)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .scnNotice()
            }
            HStack(spacing: Theme.Metric.gapSmall) {
                Spacer()
                Button(Copy.text(.cancel), action: onCancel)
                    .buttonStyle(ScnButtonStyle(.secondary))
                    .keyboardShortcut(.cancelAction)
                Button(Copy.text(.addRepositoryButton), action: submit)
                    .buttonStyle(ScnButtonStyle(.primary))
                    .keyboardShortcut(.defaultAction)
                    .disabled(blank || busy)
            }
        }
        .scnSheet()
        .frame(minWidth: 460)
    }

    private func submit() {
        guard !blank, !busy else { return }
        onAdd(text)
    }
}
