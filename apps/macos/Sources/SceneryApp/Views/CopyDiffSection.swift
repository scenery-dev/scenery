import SceneryKit
import SwiftUI

/// "What differs" under the copies in the choose-a-copy sheets: the first copy against the other (a menu when
/// there are several), each differing file expandable to its line diff. While it loads it is one progress line;
/// when it could not be shown it is one sentence, and the sheet works as before.
struct CopyDiffSection: View {
    let state: CopyDiffState
    @State private var otherIndex = 0
    /// Files the person opened or closed; nil keeps the default (the first file open).
    @State private var open: Set<String>?

    /// Height of an opened file's diff.
    static let diffHeight: CGFloat = 220

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(Copy.text(.copyDiffHeading))
                .font(Theme.Font.small.weight(.semibold))
                .foregroundColor(Theme.text)
                .accessibilityAddTraits(.isHeader)
            switch state {
            case .loading:
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text(Copy.text(.copyDiffLoading)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                }
                .accessibilityElement(children: .combine)
            case .unavailable:
                Text(Copy.text(.copyDiffUnavailable))
                    .font(Theme.Font.small).foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            case .ready(let diff):
                ready(diff)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder private func ready(_ diff: CopyDiffPresentation) -> some View {
        let index = diff.others.indices.contains(otherIndex) ? otherIndex : 0
        let other = diff.others[index]
        if diff.others.count > 1 {
            HStack(spacing: 8) {
                Text(Copy.format(.copyDiffWith, diff.hereLabel)).font(Theme.Font.small).foregroundColor(Theme.text)
                Picker(Copy.format(.copyDiffWith, diff.hereLabel), selection: $otherIndex) {
                    ForEach(Array(diff.others.enumerated()), id: \.offset) { i, o in Text(o.label).tag(i) }
                }
                .labelsHidden()
                .fixedSize()
                .onChange(of: otherIndex) { _ in open = nil }
            }
        } else {
            Text(Copy.format(.copyDiffComparing, diff.hereLabel, other.label))
                .font(Theme.Font.small).foregroundColor(Theme.text)
        }
        Text(diff.legend(for: other))
            .font(Theme.Font.note).foregroundColor(Theme.textMuted)
            .fixedSize(horizontal: false, vertical: true)
        if other.files.isEmpty {
            Text(Copy.text(.compareNoDifferences)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
        }
        ForEach(other.files) { file in
            fileBlock(file, diff: diff, other: other)
        }
        if other.unchangedCount > 0 {
            Text(other.unchangedCount == 1 ? Copy.text(.compareUnchangedOne)
                 : Copy.format(.compareUnchangedMany, other.unchangedCount))
                .font(Theme.Font.note).foregroundColor(Theme.textMuted)
        }
        if let note = diff.truncatedNote {
            Text(note).font(Theme.Font.note).foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func isOpen(_ file: CopyDiffPresentation.FileRow, in other: CopyDiffPresentation.Other) -> Bool {
        open?.contains(file.path) ?? (file.path == other.files.first?.path)
    }

    private func toggle(_ file: CopyDiffPresentation.FileRow, in other: CopyDiffPresentation.Other) {
        var set = open ?? Set(other.files.first.map { [$0.path] } ?? [])
        if set.contains(file.path) { set.remove(file.path) } else { set.insert(file.path) }
        open = set
    }

    private func fileBlock(_ file: CopyDiffPresentation.FileRow, diff: CopyDiffPresentation,
                           other: CopyDiffPresentation.Other) -> some View {
        let expanded = isOpen(file, in: other)
        return VStack(alignment: .leading, spacing: 0) {
            Button { toggle(file, in: other) } label: {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Image(systemName: expanded ? "chevron.down" : "chevron.right")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundColor(Theme.textMuted)
                        .frame(width: 12)
                        .accessibilityHidden(true)
                    Image(systemName: file.symbol)
                        .font(.system(size: 12))
                        .foregroundColor(Theme.textMuted)
                        .accessibilityHidden(true)
                    Text(file.path).font(Theme.Font.mono).foregroundColor(Theme.text)
                        .lineLimit(1).truncationMode(.middle)
                    Spacer(minLength: 8)
                    Text(file.statusText).font(Theme.Font.note).foregroundColor(Theme.textMuted)
                }
                .padding(.horizontal, 10).padding(.vertical, 7)
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("\(file.path), \(file.statusText)")
            .accessibilityHint(Copy.format(expanded ? .copyDiffHideFile : .copyDiffShowFile, file.path))
            .accessibilityAddTraits(expanded ? .isSelected : [])
            if expanded {
                ScnRowDivider()
                FileContentView(content: file.content, hereLabel: diff.hereLabel, otherLabel: other.label)
                    .frame(maxWidth: .infinity, alignment: .topLeading)
                    .frame(height: Self.isDiff(file.content) ? Self.diffHeight : nil)
            }
        }
        .scnCard(padding: EdgeInsets())
    }

    /// A diff gets a scrolling pane of its own; a one-line message only the room it needs.
    static func isDiff(_ content: ComparePresentation.Content) -> Bool {
        if case .diff = content { return true }
        return false
    }
}
