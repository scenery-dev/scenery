import SceneryKit
import SwiftUI

/// One copy as a column of the side-by-side comparison: what its header says and what its buttons do.
struct CopyColumn: Identifiable {
    let id: String
    /// "Claude Code", "Shared, in use now".
    let title: String
    /// `~`-masked.
    let path: String
    /// Extra lines under the path (the basic check, when it was last changed, ...).
    let details: AnyView
    let canKeep: Bool
    let onKeep: () -> Void
    /// Show in Finder; nil when the sheet has none.
    let onShow: (() -> Void)?
}

/// The two columns of a choose-a-copy sheet: each column is one copy, its header on top with that copy's own
/// Keep this one button, and under both the side-by-side diff of the files that differ. With three or more
/// copies a menu in each header picks the copy that column shows. The headers never wait for the diff.
struct SplitCompareView: View {
    let columns: [CopyColumn]
    let state: CopyDiffState
    @State private var leftIndex = 0
    @State private var rightIndex = 1
    /// Files the person opened or closed; nil keeps the default (the first file open).
    @State private var open: Set<String>?

    var body: some View {
        let l = columns[safe: leftIndex] ?? columns[0]
        let r = columns[safe: rightIndex] ?? columns[min(1, columns.count - 1)]
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .top, spacing: 0) {
                header(l, index: $leftIndex, other: rightIndex)
                Rectangle().fill(Theme.border).frame(width: Theme.Metric.borderWidth)
                header(r, index: $rightIndex, other: leftIndex)
            }
            .fixedSize(horizontal: false, vertical: true)
            .background(Theme.sectionHeaderBackground)
            .overlay(RoundedRectangle(cornerRadius: Theme.Metric.card).stroke(Theme.border, lineWidth: Theme.Metric.borderWidth))
            .clipShape(RoundedRectangle(cornerRadius: Theme.Metric.card))
            ScrollView {
                diffArea(l, r)
                    .frame(maxWidth: .infinity, alignment: .topLeading)
                    .padding(2)
            }
        }
    }

    // MARK: Headers

    private func header(_ c: CopyColumn, index: Binding<Int>, other: Int) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            if columns.count > 2 {
                Picker(Copy.text(.copyDiffPickCopy), selection: Binding(
                    get: { index.wrappedValue },
                    set: { new in
                        // Both columns never show the same copy: choosing the other column's copy swaps them.
                        if new == other { swapColumns() } else { index.wrappedValue = new; open = nil }
                    })) {
                    ForEach(Array(columns.enumerated()), id: \.offset) { i, col in Text(col.title).tag(i) }
                }
                .labelsHidden()
                .fixedSize()
                .accessibilityLabel(Copy.text(.copyDiffPickCopy))
            } else {
                Text(c.title).font(Theme.Font.body.weight(.semibold)).foregroundColor(Theme.text)
            }
            Text(c.path).font(Theme.Font.mono).foregroundColor(Theme.textMuted)
                .lineLimit(1).truncationMode(.middle).textSelection(.enabled)
            c.details
            Spacer(minLength: 0)
            HStack(spacing: Theme.Metric.gapSmall) {
                Spacer(minLength: 0)
                if let show = c.onShow {
                    Button(Copy.text(.showInFinder), action: show)
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                        .accessibilityLabel(Copy.format(.chooseCopyRevealLabel, c.title))
                }
                if c.canKeep {
                    Button(Copy.text(.chooseCopyKeep), action: c.onKeep)
                        .buttonStyle(ScnButtonStyle(.primary, size: .sm))
                        .accessibilityLabel(Copy.format(.chooseCopyKeepLabel, c.title))
                }
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Copy.format(.copyDiffColumnLabel, c.title))
    }

    private func swapColumns() {
        (leftIndex, rightIndex) = (rightIndex, leftIndex)
        open = nil
    }

    // MARK: The diff

    @ViewBuilder private func diffArea(_ l: CopyColumn, _ r: CopyColumn) -> some View {
        switch state {
        case .loading:
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(Copy.text(.copyDiffLoading)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
            }
            .accessibilityElement(children: .combine)
        case .unavailable:
            unavailable
        case .ready(let diff):
            if let pair = diff.pair(left: l.id, leftName: l.title, right: r.id, rightName: r.title) {
                ready(pair, left: l, right: r)
            } else {
                unavailable
            }
        }
    }

    private var unavailable: some View {
        Text(Copy.text(.copyDiffUnavailable))
            .font(Theme.Font.small).foregroundColor(Theme.textMuted)
            .fixedSize(horizontal: false, vertical: true)
    }

    private func ready(_ pair: CopyPair, left: CopyColumn, right: CopyColumn) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            if pair.files.isEmpty {
                Text(Copy.text(.compareNoDifferences)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
            }
            ForEach(pair.files) { file in
                fileBlock(file, pair: pair, left: left, right: right)
            }
            if pair.unchangedCount > 0 {
                Text(pair.unchangedCount == 1 ? Copy.text(.compareUnchangedOne)
                     : Copy.format(.compareUnchangedMany, pair.unchangedCount))
                    .font(Theme.Font.note).foregroundColor(Theme.textMuted)
            }
            if let note = pair.truncatedNote {
                Text(note).font(Theme.Font.note).foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    private func isOpen(_ file: CopyPair.File, in pair: CopyPair) -> Bool {
        open?.contains(file.path) ?? (file.path == pair.files.first?.path)
    }

    private func toggle(_ file: CopyPair.File, in pair: CopyPair) {
        var set = open ?? Set(pair.files.first.map { [$0.path] } ?? [])
        if set.contains(file.path) { set.remove(file.path) } else { set.insert(file.path) }
        open = set
    }

    private func fileBlock(_ file: CopyPair.File, pair: CopyPair, left: CopyColumn, right: CopyColumn) -> some View {
        let expanded = isOpen(file, in: pair)
        return VStack(alignment: .leading, spacing: 0) {
            Button { toggle(file, in: pair) } label: {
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
                .background(Theme.sectionHeaderBackground)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("\(file.path), \(file.statusText)")
            .accessibilityHint(Copy.format(expanded ? .copyDiffHideFile : .copyDiffShowFile, file.path))
            .accessibilityAddTraits(expanded ? .isSelected : [])
            if expanded {
                ScnRowDivider()
                switch file.body {
                case .split(let rows):
                    SplitRowsView(rows: rows, missing: file.missing, leftName: left.title, rightName: right.title)
                case .message(let content):
                    FileContentView(content: content, hereLabel: left.title, otherLabel: right.title)
                        .frame(maxWidth: .infinity, alignment: .topLeading)
                }
            }
        }
        .scnCard(padding: EdgeInsets())
    }
}

/// The aligned rows of one file: two equal columns divided by a hairline, long lines wrapped inside their column.
struct SplitRowsView: View {
    let rows: [SplitRow]
    /// The column the file is not in: its first row says so.
    let missing: CopyDiffPresentation.Column?
    let leftName: String
    let rightName: String
    @Environment(\.colorSchemeContrast) private var contrast

    var body: some View {
        // A plain VStack: the diff is capped (`LineDiff.lineCap`), and a lazy stack inside a scroll view can leave
        // rows undrawn off-screen.
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                if let header = row.header {
                    Text(header)
                        .font(Theme.Font.mono)
                        .foregroundColor(Theme.textMuted)
                        .padding(.horizontal, 8).padding(.vertical, 3)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Theme.sectionHeaderBackground)
                        .accessibilityHidden(true)
                } else {
                    let first = index == (rows.firstIndex { $0.header == nil } ?? 0)
                    HStack(alignment: .top, spacing: 0) {
                        cell(row.left, name: leftName, note: first && missing == .left)
                        Rectangle().fill(Theme.border).frame(width: Theme.Metric.borderWidth)
                        cell(row.right, name: rightName, note: first && missing == .right)
                    }
                    .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .padding(.vertical, 2)
    }

    @ViewBuilder private func cell(_ cell: SplitCell?, name: String, note: Bool) -> some View {
        if let cell {
            HStack(alignment: .top, spacing: 0) {
                Text(String(cell.number))
                    .font(Theme.Font.mono).foregroundColor(Theme.textFaint)
                    .frame(width: 36, alignment: .trailing)
                    .padding(.trailing, 4)
                    .accessibilityHidden(true)
                Text(sign(cell.kind))
                    .font(Theme.Font.mono.weight(.bold))
                    .foregroundColor(signColor(cell.kind))
                    .frame(width: 14, alignment: .center)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 0) {
                    Text(DiffView.visible(cell.text))
                        .font(Theme.Font.mono).foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                    if cell.missingNewline {
                        Text("\\ " + Copy.text(.compareNoNewline))
                            .font(Theme.Font.mono).foregroundColor(Theme.textMuted)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .padding(.trailing, 8)
            }
            .padding(.vertical, 1)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .background(tint(cell.kind))
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(label(cell, name: name))
        } else {
            Group {
                if note {
                    Text(Copy.text(.copyDiffNotInCopy))
                        .font(Theme.Font.small).foregroundColor(Theme.textMuted)
                        .padding(.horizontal, 10).padding(.vertical, 4)
                } else {
                    Color.clear
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .background(Theme.sectionHeaderBackground.opacity(0.6))
            .accessibilityHidden(!note)
        }
    }

    private func sign(_ kind: DiffLineKind) -> String {
        switch kind {
        case .added: return "+"
        case .removed: return "-"
        case .context: return " "
        }
    }

    private func signColor(_ kind: DiffLineKind) -> Color {
        switch kind {
        case .added: return Theme.green
        case .removed: return Theme.red
        case .context: return Theme.textFaint
        }
    }

    private func tint(_ kind: DiffLineKind) -> Color {
        let strong = contrast == .increased
        switch kind {
        case .added: return Theme.green.opacity(strong ? 0.28 : 0.14)
        case .removed: return Theme.red.opacity(strong ? 0.28 : 0.14)
        case .context: return .clear
        }
    }

    private func label(_ cell: SplitCell, name: String) -> String {
        switch cell.kind {
        case .added, .removed: return Copy.format(.copyDiffOnlyLine, name, cell.number, cell.text)
        case .context: return Copy.format(.compareContextLine, cell.number, cell.text)
        }
    }
}

private extension Array {
    subscript(safe index: Int) -> Element? { indices.contains(index) ? self[index] : nil }
}
