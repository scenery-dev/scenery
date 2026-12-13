import SceneryKit
import SwiftUI

/// Teams mode, a duplicate of a skill: this copy against the published copy (or the other copy of a plain pair),
/// file by file, with a unified line diff of the selected file. Read-only; the bottom bar offers the same
/// choices as the skill's page.
struct CompareSheet: View {
    let presentation: ComparePresentation
    let onUse: () -> Void
    let onRemove: () -> Void
    let onClose: () -> Void
    @State private var otherIndex = 0
    @State private var selected: String?
    @State private var unchangedOpen = false

    /// `selected`: the file shown first (the first that differs when nil).
    init(presentation: ComparePresentation, onUse: @escaping () -> Void, onRemove: @escaping () -> Void,
         onClose: @escaping () -> Void, selected: String? = nil) {
        self.presentation = presentation
        self.onUse = onUse
        self.onRemove = onRemove
        self.onClose = onClose
        _selected = State(initialValue: selected)
    }

    /// Sheets here are a fixed size: wide enough for two paths and a diff of ordinary skill files.
    static let size = CGSize(width: 900, height: 600)

    private var other: ComparePresentation.Other? {
        presentation.others.indices.contains(otherIndex) ? presentation.others[otherIndex] : presentation.others.first
    }

    private var selectedFile: ComparePresentation.FileRow? {
        guard let other else { return nil }
        return other.files.first { $0.path == selected } ?? other.files.first
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            ScnDialogTitle(Copy.format(.compareTitle, presentation.name))
            header
            HStack(alignment: .top, spacing: 12) {
                fileList.frame(width: 250)
                diffPane.frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .frame(maxHeight: .infinity)
            bottomBar
        }
        .scnSheet()
        .frame(width: Self.size.width, height: Self.size.height)
    }

    // MARK: Header

    private var header: some View {
        HStack(alignment: .top, spacing: 16) {
            pathBlock(Copy.text(.compareThisCopy), presentation.herePath)
            if let other {
                VStack(alignment: .leading, spacing: 4) {
                    if presentation.others.count > 1 {
                        Picker(Copy.text(.compareWith), selection: $otherIndex) {
                            ForEach(Array(presentation.others.enumerated()), id: \.offset) { index, o in
                                Text(o.path).tag(index)
                            }
                        }
                        .labelsHidden()
                        .accessibilityLabel(Copy.text(.compareWith))
                        .frame(maxWidth: 320)
                    }
                    pathBlock(other.label, other.path)
                }
            }
        }
    }

    private func pathBlock(_ label: String, _ path: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label.uppercased())
                .font(Theme.Font.micro)
                .kerning(Theme.Metric.microTracking)
                .foregroundColor(Theme.textMuted)
            Text(path)
                .font(Theme.Font.mono)
                .foregroundColor(Theme.text)
                .lineLimit(1).truncationMode(.middle)
                .textSelection(.enabled)
                .help(path)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
    }

    // MARK: Files

    private var fileList: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(Copy.text(.compareFiles).uppercased())
                .font(Theme.Font.micro)
                .kerning(Theme.Metric.microTracking)
                .foregroundColor(Theme.textMuted)
                .padding(.horizontal, 10).padding(.vertical, 8)
            ScnRowDivider()
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    if let other {
                        if other.files.isEmpty {
                            Text(Copy.text(.compareNoDifferences))
                                .font(Theme.Font.small).foregroundColor(Theme.textMuted)
                                .padding(10)
                        }
                        ForEach(other.files) { file in fileRow(file) }
                        if !other.unchanged.isEmpty {
                            DisclosureGroup(isExpanded: $unchangedOpen) {
                                VStack(alignment: .leading, spacing: 4) {
                                    ForEach(other.unchanged, id: \.self) { path in
                                        Text(path).font(Theme.Font.mono).foregroundColor(Theme.textMuted)
                                            .lineLimit(1).truncationMode(.middle)
                                    }
                                }
                                .padding(.top, 4)
                            } label: {
                                Text(other.unchangedText).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                            }
                            .padding(10)
                        }
                    }
                    if let note = presentation.truncatedNote {
                        Text(note)
                            .font(Theme.Font.note).foregroundColor(Theme.textMuted)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(10)
                    }
                }
            }
        }
        .frame(maxHeight: .infinity, alignment: .top)
        .scnCard(padding: EdgeInsets())
    }

    private func fileRow(_ file: ComparePresentation.FileRow) -> some View {
        let isSelected = file.path == selectedFile?.path
        return Button { selected = file.path } label: {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Image(systemName: file.symbol)
                    .font(.system(size: 12))
                    .foregroundColor(Self.tone(file.status))
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(file.path)
                        .font(Theme.Font.mono)
                        .foregroundColor(Theme.text)
                        .lineLimit(1).truncationMode(.middle)
                    Text(file.statusText)
                        .font(Theme.Font.note)
                        .foregroundColor(Theme.textMuted)
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 10).padding(.vertical, 6)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(isSelected ? Theme.sidebarSelected : Color.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("\(file.path), \(file.statusText)")
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }

    static func tone(_ status: ComparePresentation.FileStatus) -> Color {
        switch status {
        case .changed: return Theme.orangeText
        case .onlyHere: return Theme.green
        case .onlyOther: return Theme.red
        }
    }

    // MARK: Diff

    @ViewBuilder private var diffPane: some View {
        Group {
            if let file = selectedFile {
                switch file.content {
                case .diff(let hunks): DiffView(hunks: hunks)
                case .notText(let here, let other): message(Copy.text(.compareNotText), sides(here, other))
                case .withheld(let here, let other): message(Copy.text(.compareWithheld), sides(here, other))
                case .link(let here, let other):
                    message(nil, sides(here.isEmpty ? Copy.text(.compareNoLink) : Copy.format(.compareLinkTo, here),
                                       other.isEmpty ? Copy.text(.compareNoLink) : Copy.format(.compareLinkTo, other),
                                       keepEmpty: true))
                case .folder: message(Copy.text(.compareFolder), [])
                case .execOnly: message(Copy.text(.compareExecOnly), [])
                case .truncated: message(Copy.text(.compareTruncated), [])
                case .tooLarge: message(Copy.text(.compareTooLarge), [])
                }
            } else {
                message(Copy.text(.compareSelectFile), [])
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .scnCard(padding: EdgeInsets())
    }

    private func sides(_ here: String, _ other: String, keepEmpty: Bool = false) -> [String] {
        let label = self.other?.label ?? Copy.text(.compareOtherCopy)
        return [here.isEmpty && !keepEmpty ? nil : Copy.format(.compareSizeHere, here),
                other.isEmpty && !keepEmpty ? nil : Copy.format(.compareSizeOther, label, other)].compactMap { $0 }
    }

    private func message(_ text: String?, _ details: [String]) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            if let text {
                Text(text).font(Theme.Font.small).foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            ForEach(details, id: \.self) { line in
                Text(line).font(Theme.Font.mono).foregroundColor(Theme.textMuted).textSelection(.enabled)
            }
        }
        .padding(16)
    }

    // MARK: Buttons

    private var bottomBar: some View {
        HStack(spacing: Theme.Metric.gapSmall) {
            if presentation.canUse {
                Button(Copy.text(.useCopy), action: onUse)
                    .buttonStyle(ScnButtonStyle(.secondary))
            }
            Spacer()
            Button(Copy.text(.close), action: onClose)
                .buttonStyle(ScnButtonStyle(.secondary))
                .keyboardShortcut(.cancelAction)
            if presentation.canRemoveDuplicate {
                Button(Copy.text(.removeDuplicate), action: onRemove)
                    .buttonStyle(ScnButtonStyle(.primary))
            }
        }
    }
}

/// A unified diff: hunk headers, then each line with its old and new line numbers, a sign (- removed, + added)
/// and the text in SF Mono on a red or green tint. The signs stay, so colour is never the only signal; Increase
/// Contrast deepens the tints. Scrolls both ways; each line's text can be selected.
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
                        Text(hunk.header)
                            .font(Theme.Font.mono)
                            .foregroundColor(Theme.textMuted)
                            .padding(.horizontal, 8).padding(.vertical, 3)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(Theme.sectionHeaderBackground)
                        ForEach(Array(hunk.lines.enumerated()), id: \.offset) { _, line in
                            row(line)
                            if line.missingNewline {
                                Text("\\ " + Copy.text(.compareNoNewline))
                                    .font(Theme.Font.mono)
                                    .foregroundColor(Theme.textMuted)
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
            Text(sign(line.kind))
                .font(Theme.Font.mono.weight(.bold))
                .foregroundColor(signColor(line.kind))
                .frame(width: 16, alignment: .center)
                .accessibilityHidden(true)
            Text(Self.visible(line.text))
                .font(Theme.Font.mono)
                .foregroundColor(Theme.text)
                .lineLimit(1)
                .fixedSize(horizontal: true, vertical: false)
                .textSelection(.enabled)
                .padding(.trailing, 12)
        }
        .padding(.vertical, 1)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(tint(line.kind))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(accessibility(line))
    }

    private func number(_ n: Int?) -> some View {
        Text(n.map(String.init) ?? "")
            .font(Theme.Font.mono)
            .foregroundColor(Theme.textFaint)
            .frame(width: 40, alignment: .trailing)
            .padding(.trailing, 4)
            .accessibilityHidden(true)
    }

    /// A carriage return at the end of a line (CRLF) is shown, so a line-ending change can be seen.
    static func visible(_ text: String) -> String {
        text.hasSuffix("\r") ? String(text.dropLast()) + "\u{240D}" : text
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

    private func accessibility(_ line: DiffLine) -> String {
        switch line.kind {
        case .added: return Copy.format(.compareAddedLine, line.newNumber ?? 0, line.text)
        case .removed: return Copy.format(.compareRemovedLine, line.oldNumber ?? 0, line.text)
        case .context: return Copy.format(.compareContextLine, line.newNumber ?? 0, line.text)
        }
    }
}

/// After "Use this copy instead": the runner's words as they are, each backup with Show in Finder, and for a
/// catalog skill the portal page where its branch is submitted for IT review.
struct UseCopyNoticeView: View {
    let notice: UseCopyNotice
    let onShow: (String) -> Void
    let onPortal: () -> Void
    let onDismiss: () -> Void

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            VStack(alignment: .leading, spacing: 8) {
                ForEach(Array(notice.lines.enumerated()), id: \.offset) { _, line in
                    Text(line)
                        .font(Theme.Font.small).foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if !notice.backups.isEmpty {
                    Text(Copy.text(.useCopyBackupsIntro)).font(Theme.Font.small).foregroundColor(Theme.text)
                    ForEach(notice.backups, id: \.self) { path in
                        HStack {
                            Text(path).font(Theme.Font.mono).foregroundColor(Theme.text)
                                .lineLimit(1).truncationMode(.middle).help(path).textSelection(.enabled)
                            Spacer(minLength: 12)
                            Button(Copy.text(.showInFinder)) { onShow(path) }
                                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                        }
                    }
                }
                if notice.portalItemID != nil {
                    Button(action: onPortal) {
                        HStack(spacing: 6) {
                            Text(Copy.text(.openInPortal))
                            Image(systemName: "arrow.up.right.square").accessibilityHidden(true)
                        }
                    }
                    .buttonStyle(ScnButtonStyle(.primary, size: .sm))
                    .accessibilityHint(Copy.text(.opensInBrowser))
                }
            }
            Spacer(minLength: 12)
            Button(Copy.text(.dismiss), action: onDismiss)
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnNotice(tone: .blue)
    }
}
