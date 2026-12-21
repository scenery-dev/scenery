import SceneryKit
import SwiftUI

/// One copy as the diff names it.
struct CopyColumn: Identifiable {
    let id: String
    /// "Claude Code", "Shared".
    let title: String
}

/// How a diff line is drawn, in the standard colours: red for what the other side lacks (a "−" in the 14 pt gutter),
/// green for what this side adds (a "+"). The sign stays, so colour is never the only signal. Increase Contrast
/// uses the stronger tint for the whole line. Text stays `text`.
enum DiffStyle {
    static let gutter: CGFloat = 14

    static func sign(_ kind: DiffLineKind) -> String {
        switch kind {
        case .added: return "+"
        case .removed: return "\u{2212}"
        case .context: return ""
        }
    }

    static func signColor(_ kind: DiffLineKind) -> Color {
        switch kind {
        case .added: return Theme.positive
        case .removed: return Theme.danger
        case .context: return Theme.textTertiary
        }
    }

    static func line(_ kind: DiffLineKind, strong: Bool) -> Color {
        switch kind {
        case .added: return strong ? Theme.addWord : Theme.addBackground
        case .removed: return strong ? Theme.removeWord : Theme.removeBackground
        case .context: return .clear
        }
    }

    static func word(_ kind: DiffLineKind) -> Color {
        switch kind {
        case .added: return Theme.addWord
        case .removed: return Theme.removeWord
        case .context: return .clear
        }
    }

    /// The text with the changed words on the stronger tint. `ranges` are UTF-16 offsets into `text`.
    /// Hidden characters are shown as codes (`VisibleText.escapedLine`) and the ranges move with them.
    static func attributed(_ text: String, kind: DiffLineKind, ranges: [Range<Int>]) -> AttributedString {
        let (shown, ranges) = VisibleText.escapedLine(text, ranges: ranges)
        var out = AttributedString(shown)
        let count = shown.utf16.count
        for r in ranges {
            let lo = min(r.lowerBound, count), hi = min(r.upperBound, count)
            guard lo < hi else { continue }
            let a = shown.utf16.index(shown.utf16.startIndex, offsetBy: lo)
            let b = shown.utf16.index(shown.utf16.startIndex, offsetBy: hi)
            if let range = Range(a..<b, in: out) { out[range].backgroundColor = word(kind) }
        }
        return out
    }
}

/// How two copies differ: a list of the files that differ (only when more than one does), then the selected file as
/// a split diff, the left copy on the left (red) and the right copy on the right (green). Headers and Keep never
/// wait for it: it says it is loading, or that it could not be shown.
struct SplitCompareView: View {
    let state: CopyDiffState
    let left: CopyColumn
    let right: CopyColumn
    /// Files the person picked; nil keeps the first.
    @State private var selected: String?

    /// A guess at the diff's height so a short diff does not leave a tall empty area; a long one scrolls at 360 pt.
    static func estimatedHeight(_ state: CopyDiffState, left: CopyColumn, right: CopyColumn) -> CGFloat {
        guard case .ready(let diff) = state,
              let pair = diff.pair(left: left.id, leftName: left.title, right: right.id, rightName: right.title)
        else { return 28 }
        var rows = 0
        for f in pair.files {
            if case .split(let r) = f.body { rows = max(rows, r.count) } else { rows = max(rows, 3) }
        }
        let list = pair.files.count > 1 ? CGFloat(min(pair.files.count, 3)) * fileRowHeight : 0
        let extras: CGFloat = (pair.unchangedCount > 0 ? 28 : 0) + (pair.truncatedNote != nil ? 34 : 0)
        return min(300, CGFloat(rows) * 18 + 70 + list + extras)
    }

    static let fileRowHeight: CGFloat = 28

    var body: some View {
        switch state {
        case .loading:
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(Copy.text(.copyDiffLoading)).font(Theme.Font.body).foregroundColor(Theme.textSecondary)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityElement(children: .combine)
        case .unavailable:
            unavailable
        case .ready(let diff):
            if let pair = diff.pair(left: left.id, leftName: left.title, right: right.id, rightName: right.title) {
                ready(pair)
            } else {
                unavailable
            }
        }
    }

    private var unavailable: some View {
        Text(Copy.text(.copyDiffUnavailable))
            .font(Theme.Font.body).foregroundColor(Theme.textSecondary)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func ready(_ pair: CopyPair) -> some View {
        let file = pair.files.first { $0.path == selected } ?? pair.files.first
        return VStack(alignment: .leading, spacing: 8) {
            if let notice = pair.hiddenCharactersNotice {
                Text(shown: notice).font(Theme.Font.body).foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if pair.files.isEmpty {
                Text(Copy.text(.compareNoDifferences)).font(Theme.Font.body).foregroundColor(Theme.textSecondary)
            } else if let file {
                VStack(alignment: .leading, spacing: 0) {
                    if pair.files.count > 1 {
                        fileList(pair, current: file)
                        Rectangle().fill(Theme.hairline).frame(height: Theme.Metric.hairline)
                    }
                    fileDiff(file)
                }
                .overlay(RoundedRectangle(cornerRadius: Theme.Metric.card).stroke(Theme.hairline, lineWidth: Theme.Metric.hairline))
                .clipShape(RoundedRectangle(cornerRadius: Theme.Metric.card))
            }
            if pair.unchangedCount > 0 {
                Text(pair.unchangedCount == 1 ? Copy.text(.compareUnchangedOne)
                     : Copy.format(.compareUnchangedMany, pair.unchangedCount))
                    .font(Theme.Font.caption).foregroundColor(Theme.textSecondary)
            }
            if let note = pair.truncatedNote {
                Text(shown: note).font(Theme.Font.caption).foregroundColor(Theme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    /// Several files differ: one row each above the diff, the selected one tinted. Three rows show, the rest scroll.
    private func fileList(_ pair: CopyPair, current: CopyPair.File) -> some View {
        let rows = VStack(alignment: .leading, spacing: 0) {
            ForEach(pair.files) { file in
                let on = file.path == current.path
                Button { selected = file.path } label: {
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Text(VisibleText.escaped(file.path)).font(Theme.Font.monoSmall).foregroundColor(Theme.text)
                            .lineLimit(1).truncationMode(.middle)
                        Spacer(minLength: 8)
                        Text(shown: file.statusText).font(Theme.Font.caption).foregroundColor(Theme.textSecondary)
                    }
                    .padding(.horizontal, 10)
                    .frame(height: Self.fileRowHeight)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(on ? Theme.accentTint : Color.clear)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("\(file.path), \(file.statusText)")
                .accessibilityAddTraits(on ? .isSelected : [])
            }
        }
        return Group {
            if pair.files.count > 3 {
                ScrollView { rows }.frame(height: 3 * Self.fileRowHeight)
            } else {
                rows
            }
        }
    }

    private func fileDiff(_ file: CopyPair.File) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(VisibleText.escaped(file.path)).font(Theme.Font.monoSmall).foregroundColor(Theme.text)
                    .lineLimit(1).truncationMode(.middle)
                Spacer(minLength: 8)
                Text(shown: file.differsText).font(Theme.Font.caption).foregroundColor(Theme.textSecondary)
            }
            .padding(.horizontal, 10).padding(.vertical, 6)
            .frame(maxWidth: .infinity, alignment: .leading)
            Rectangle().fill(Theme.hairline).frame(height: Theme.Metric.hairline)
            if case .split = file.body {
                HStack(spacing: 0) {
                    Text(shown: left.title).frame(maxWidth: .infinity, alignment: .leading).padding(.leading, 10)
                    Rectangle().fill(Theme.hairline).frame(width: Theme.Metric.hairline)
                    Text(shown: right.title).frame(maxWidth: .infinity, alignment: .leading).padding(.leading, 10)
                }
                .font(Theme.Font.caption).foregroundColor(Theme.textSecondary)
                .padding(.vertical, 4)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityHidden(true)
                Rectangle().fill(Theme.hairline).frame(height: Theme.Metric.hairline)
            }
            switch file.body {
            case .split(let rows):
                SplitRowsView(rows: rows, missing: file.missing, leftName: left.title, rightName: right.title)
            case .message(let content):
                FileContentView(content: content, hereLabel: left.title, otherLabel: right.title)
                    .frame(maxWidth: .infinity, alignment: .topLeading)
            }
        }
        .frame(maxWidth: .infinity, alignment: .topLeading)
    }
}

extension CopyPair.File {
    /// "1 line differs", "3 lines differ"; the status ("Changed", "Only in ...") for a file with no text lines.
    var differsText: String {
        let n = changedLineCount
        if n == 0 { return statusText }
        return n == 1 ? Copy.text(.copyDiffOneLine) : Copy.format(.copyDiffManyLines, n)
    }
}

/// The aligned rows of one file: two equal columns divided by a hairline, long lines wrapped inside their column.
/// A removed line paired with an added one gets the stronger tint on the words that differ; a line with no partner
/// gets it on the whole line.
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
                    Text(shown: header)
                        .font(Theme.Font.monoSmall)
                        .foregroundColor(Theme.textTertiary)
                        .padding(.horizontal, 8).padding(.vertical, 3)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Theme.raised)
                        .accessibilityHidden(true)
                } else {
                    let first = index == (rows.firstIndex { $0.header == nil } ?? 0)
                    let words = Self.words(row)
                    HStack(alignment: .top, spacing: 0) {
                        cell(row.left, ranges: words.left, name: leftName, note: first && missing == .left)
                        Rectangle().fill(Theme.hairline).frame(width: Theme.Metric.hairline)
                        cell(row.right, ranges: words.right, name: rightName, note: first && missing == .right)
                    }
                    .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .padding(.vertical, 2)
    }

    /// The changed words of each side of one row.
    static func words(_ row: SplitRow) -> (left: [Range<Int>], right: [Range<Int>]) {
        func whole(_ c: SplitCell?) -> [Range<Int>] {
            guard let c, c.kind != .context, !c.text.isEmpty else { return [] }
            return [0..<c.text.utf16.count]
        }
        if let l = row.left, let r = row.right, l.kind == .removed, r.kind == .added {
            let d = WordDiff.changed(old: l.text, new: r.text)
            return (d.old, d.new)
        }
        return (whole(row.left), whole(row.right))
    }

    @ViewBuilder private func cell(_ cell: SplitCell?, ranges: [Range<Int>], name: String, note: Bool) -> some View {
        if let cell {
            HStack(alignment: .top, spacing: 0) {
                Text(String(cell.number))
                    .font(Theme.Font.monoSmall).foregroundColor(Theme.textTertiary)
                    .frame(width: 32, alignment: .trailing)
                    .padding(.horizontal, 4)
                    .accessibilityHidden(true)
                Text(DiffStyle.sign(cell.kind))
                    .font(Theme.Font.monoSmall)
                    .foregroundColor(DiffStyle.signColor(cell.kind))
                    .frame(width: DiffStyle.gutter, alignment: .center)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 0) {
                    Text(DiffStyle.attributed(cell.text, kind: cell.kind, ranges: ranges))
                        .font(Theme.Font.monoSmall).foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                    if cell.missingNewline {
                        Text("\\ " + Copy.text(.compareNoNewline))
                            .font(Theme.Font.monoSmall).foregroundColor(Theme.textSecondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .padding(.trailing, 8)
            }
            .padding(.vertical, 1)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .background(DiffStyle.line(cell.kind, strong: contrast == .increased))
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(label(cell, name: name))
        } else {
            Group {
                if note {
                    Text(Copy.text(.copyDiffNotInCopy))
                        .font(Theme.Font.body).foregroundColor(Theme.textSecondary)
                        .padding(.horizontal, 10).padding(.vertical, 4)
                } else {
                    Hatch()
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .background(Theme.raised.opacity(0.6))
            .accessibilityHidden(!note)
        }
    }

    private func label(_ cell: SplitCell, name: String) -> String {
        switch cell.kind {
        case .added, .removed: return Copy.format(.copyDiffOnlyLine, name, cell.number, VisibleText.escapedLine(cell.text))
        case .context: return Copy.format(.compareContextLine, cell.number, VisibleText.escapedLine(cell.text))
        }
    }
}

/// Diagonal hairlines: the empty side opposite a line the other copy lacks, so it does not read as a blank line.
private struct Hatch: View {
    var body: some View {
        Canvas { context, size in
            var path = Path()
            var x: CGFloat = -size.height
            while x < size.width {
                path.move(to: CGPoint(x: x, y: size.height))
                path.addLine(to: CGPoint(x: x + size.height, y: 0))
                x += 6
            }
            context.stroke(path, with: .color(Theme.hairline), lineWidth: 1)
        }
        .accessibilityHidden(true)
    }
}

/// A unified diff: hunk headers, then each line with its old and new line numbers, a sign (− removed, + added) and
/// the text in SF Mono on a red or green tint. Scrolls both ways; each line's text can be selected.
struct DiffView: View {
    let hunks: [DiffHunk]
    @Environment(\.colorSchemeContrast) private var contrast

    var body: some View {
        GeometryReader { geo in
            ScrollView([.vertical, .horizontal]) {
                // A plain VStack: the diff is capped (`LineDiff.lineCap`), and a lazy stack in a two-way scroll view
                // leaves rows undrawn.
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(hunks.enumerated()), id: \.offset) { _, hunk in
                        Text(shown: hunk.header)
                            .font(Theme.Font.monoSmall)
                            .foregroundColor(Theme.textTertiary)
                            .padding(.horizontal, 8).padding(.vertical, 3)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(Theme.raised)
                        ForEach(Array(hunk.lines.enumerated()), id: \.offset) { _, line in
                            row(line)
                            if line.missingNewline {
                                Text("\\ " + Copy.text(.compareNoNewline))
                                    .font(Theme.Font.monoSmall)
                                    .foregroundColor(Theme.textSecondary)
                                    .padding(.leading, 96)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                            }
                        }
                    }
                }
                .padding(.vertical, 4)
                .frame(minWidth: geo.size.width, minHeight: geo.size.height, alignment: .topLeading)
            }
        }
    }

    private func row(_ line: DiffLine) -> some View {
        HStack(spacing: 0) {
            number(line.oldNumber)
            number(line.newNumber)
            Text(DiffStyle.sign(line.kind))
                .font(Theme.Font.monoSmall)
                .foregroundColor(DiffStyle.signColor(line.kind))
                .frame(width: DiffStyle.gutter, alignment: .center)
                .accessibilityHidden(true)
            Text(Self.visible(line.text))
                .font(Theme.Font.monoSmall)
                .foregroundColor(Theme.text)
                .lineLimit(1)
                .fixedSize(horizontal: true, vertical: false)
                .textSelection(.enabled)
                .padding(.trailing, 12)
        }
        .padding(.vertical, 1)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(DiffStyle.line(line.kind, strong: contrast == .increased))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(accessibility(line))
    }

    private func number(_ n: Int?) -> some View {
        Text(n.map(String.init) ?? "")
            .font(Theme.Font.monoSmall)
            .foregroundColor(Theme.textTertiary)
            .frame(width: 40, alignment: .trailing)
            .padding(.trailing, 4)
            .accessibilityHidden(true)
    }

    /// A carriage return at the end of a line (CRLF) is shown, so a line-ending change can be seen; every hidden
    /// character is shown as a code (`VisibleText.escapedLine`).
    static func visible(_ text: String) -> String { VisibleText.escapedLine(text) }

    private func accessibility(_ line: DiffLine) -> String {
        switch line.kind {
        case .added: return Copy.format(.compareAddedLine, line.newNumber ?? 0, Self.visible(line.text))
        case .removed: return Copy.format(.compareRemovedLine, line.oldNumber ?? 0, Self.visible(line.text))
        case .context: return Copy.format(.compareContextLine, line.newNumber ?? 0, Self.visible(line.text))
        }
    }
}
