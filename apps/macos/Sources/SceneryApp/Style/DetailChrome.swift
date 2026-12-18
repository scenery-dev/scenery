import AppKit
import SceneryKit
import SwiftUI

/// The detail pages' measures: a reading column (text never stretches across a wide window), the label
/// column of their forms, and the room the title keeps before the actions move under it.
enum DetailMetric {
    /// The scroll anchor of the basic check section (Review finding scrolls to it).
    static let checkAnchor = "basic-check"
    /// The page's widest column: about 90 characters of body text.
    static let column: CGFloat = 720
    static let labelWidth: CGFloat = 112
    /// The title keeps at least this much beside the actions; narrower, the actions go under the title.
    static let minTitleWidth: CGFloat = 320
    static let markSize: CGFloat = 20
    static let markGap: CGFloat = 10
    static let actionSpacing: CGFloat = 8
    static let sectionSpacing: CGFloat = 24
}

/// How wide a row of the header's buttons (`ScnButtonStyle`, small) is, so the header can decide whether
/// the actions fit beside the title. `extra` adds fixed parts (a menu button).
enum DetailActionsWidth {
    static func of(_ titles: [String], extra: CGFloat = 0) -> CGFloat {
        guard !titles.isEmpty || extra > 0 else { return 0 }
        let font = NSFont.systemFont(ofSize: 13, weight: .semibold)
        let text = titles.map { ($0 as NSString).size(withAttributes: [.font: font]).width + 26 }.reduce(0, +)
        let parts = titles.count + (extra > 0 ? 1 : 0)
        return ceil(text + extra + CGFloat(max(parts - 1, 0)) * DetailMetric.actionSpacing)
    }
}

/// A detail page's header: the row's mark, the name, one quiet line with the kind and the state, short notes
/// that explain the state or a missing action, and the page's actions at the trailing edge (under the title
/// when the column is too narrow for both). Nothing actionable sits anywhere below it.
struct DetailHeader<Mark: View, Actions: View>: View {
    let name: String
    let subtitle: String
    /// A tooltip on the quiet line (the scan's exact time).
    var subtitleHelp: String? = nil
    var notes: [String] = []
    let hasMark: Bool
    /// The column's width and the width the actions need on one line (0 when there are none).
    let width: CGFloat
    let actionsWidth: CGFloat
    @ViewBuilder let mark: () -> Mark
    @ViewBuilder let actions: () -> Actions

    private var hasActions: Bool { actionsWidth > 0 }
    private var sideBySide: Bool { width - actionsWidth - 24 >= DetailMetric.minTitleWidth }
    private var indent: CGFloat { hasMark ? DetailMetric.markSize + DetailMetric.markGap : 0 }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .top, spacing: 24) {
                titleBlock
                if hasActions && sideBySide {
                    Spacer(minLength: 0)
                    actionGroup.padding(.top, 3)
                }
            }
            if hasActions && !sideBySide {
                actionGroup.padding(.leading, indent)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var titleBlock: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: DetailMetric.markGap) {
                if hasMark {
                    // Centred on the first line's capitals (about 20pt tall at 28pt), also when the name wraps.
                    mark().frame(width: DetailMetric.markSize, height: DetailMetric.markSize)
                        .alignmentGuide(.firstTextBaseline) { $0.height / 2 + 10 }
                }
                Text(name)
                    .font(Theme.Font.pageTitle)
                    .kerning(Theme.Metric.pageTitleTracking)
                    .foregroundColor(Theme.text)
                    .lineLimit(2)
                    .truncationMode(.middle)
                    .fixedSize(horizontal: false, vertical: true)
                    .help(name)
                    .accessibilityAddTraits(.isHeader)
            }
            if !subtitle.isEmpty {
                Text(subtitle)
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.leading, indent)
                    .help(subtitleHelp ?? "")
            }
            if !notes.isEmpty {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(notes, id: \.self) { note in
                        Text(note)
                            .font(Theme.Font.meta)
                            .foregroundColor(Theme.textMuted)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .padding(.leading, indent)
                .padding(.top, 4)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .layoutPriority(1)
    }

    private var actionGroup: some View {
        HStack(spacing: DetailMetric.actionSpacing) { actions() }
            .fixedSize()
            .accessibilityElement(children: .contain)
            .accessibilityLabel(Copy.text(.detailActionsLabel))
    }
}

/// One section of a detail page: a sentence-case heading (15 medium), an optional muted count beside it, and
/// its content. No box.
struct DetailSection<Content: View>: View {
    let title: String
    var count: String? = nil
    @ViewBuilder let content: () -> Content

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .firstTextBaseline, spacing: 10) {
                Text(title)
                    .font(Theme.Font.heading)
                    .foregroundColor(Theme.text)
                    .accessibilityAddTraits(.isHeader)
                if let count {
                    Text(count).font(Theme.Font.body).foregroundColor(Theme.textSecondary)
                }
            }
            content()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// A group of label and value rows in a card, like an inspector's form.
struct DetailForm<Content: View>: View {
    @ViewBuilder let content: () -> Content

    var body: some View {
        VStack(alignment: .leading, spacing: 12) { content() }
            .frame(maxWidth: .infinity, alignment: .leading)
            .scnCard(padding: EdgeInsets(top: 14, leading: 16, bottom: 14, trailing: 16))
    }
}

/// One row of a form: the label in the muted colour (sentence case), then the value, aligned on the first line.
struct DetailFieldRow<Content: View>: View {
    let label: String
    @ViewBuilder let content: () -> Content

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(label)
                .font(Theme.Font.meta)
                .foregroundColor(Theme.textMuted)
                .frame(width: DetailMetric.labelWidth, alignment: .leading)
            content().frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityElement(children: .combine)
    }
}

/// Where one copy lives: the client, its path on one line in the monospaced face (cut in the middle, the whole
/// path on hover and selectable), a note when Scenery does not manage that folder, and Show in Finder.
struct DetailPathRow: View {
    let label: String
    let path: String
    var note: String? = nil
    var onReveal: (() -> Void)? = nil

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(label)
                        .font(Theme.Font.small)
                        .foregroundColor(Theme.text)
                        .lineLimit(1)
                        .frame(width: DetailMetric.labelWidth, alignment: .leading)
                    Text(path)
                        .font(Theme.Font.mono)
                        .foregroundColor(Theme.textMuted)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .textSelection(.enabled)
                        .help(path)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                if let note {
                    Text(note)
                        .font(Theme.Font.meta)
                        .foregroundColor(Theme.textMuted)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.leading, DetailMetric.labelWidth + 12)
                }
            }
            .padding(.top, 6)
            .accessibilityElement(children: .combine)
            if let onReveal {
                Button(action: onReveal) {
                    Image(systemName: "magnifyingglass")
                        .font(.system(size: 12, weight: .semibold))
                        .frame(width: 14, height: 14)
                }
                .buttonStyle(ScnButtonStyle(.ghost, size: .sm))
                .help(Copy.text(.showInFinder))
                .accessibilityLabel(Copy.format(.detailShowInFinderFor, label))
            }
        }
    }
}

/// One finding of the basic check: its severity mark, what failed, the severity in words with `file:line` and
/// the rule, then how to fix it.
struct FindingRow: View {
    let finding: DetailFinding

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            RowMarkView(mark: finding.severity == .critical ? .critical : .warning, help: finding.severityTitle, size: 16)
                .padding(.top, 1)
            VStack(alignment: .leading, spacing: 4) {
                Text(finding.what)
                    .font(Theme.Font.small.weight(.medium))
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                (Text(finding.severityTitle).font(Theme.Font.meta)
                    + Text(finding.whereLine.isEmpty ? "" : "  ·  ").font(Theme.Font.meta)
                    + Text(finding.whereLine).font(Theme.Font.mono))
                    .foregroundColor(Theme.textMuted)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(Copy.text(.detailHowToFix))
                        .font(Theme.Font.meta.weight(.semibold))
                        .foregroundColor(Theme.textMuted)
                    Text(finding.remediation)
                        .font(Theme.Font.small)
                        .foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .padding(.top, 4)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([finding.severityTitle, finding.what, finding.whereLine,
                             Copy.text(.detailHowToFix), finding.remediation]
            .filter { !$0.isEmpty }.joined(separator: ". "))
    }
}

/// A list of findings in one card, each its own item between dividers, with an optional closing line.
struct FindingsCard: View {
    let groups: [(label: String?, findings: [DetailFinding])]
    var closing: String = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            ForEach(Array(groups.enumerated()), id: \.offset) { groupIndex, group in
                if groupIndex > 0 { ScnRowDivider() }
                if let label = group.label {
                    Text(label)
                        .font(Theme.Font.meta.weight(.semibold))
                        .foregroundColor(Theme.textMuted)
                        .accessibilityAddTraits(.isHeader)
                }
                ForEach(Array(group.findings.enumerated()), id: \.offset) { index, finding in
                    if index > 0 { ScnRowDivider() }
                    FindingRow(finding: finding)
                }
            }
            if !closing.isEmpty {
                ScnRowDivider()
                Text(closing)
                    .font(Theme.Font.meta)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnCard()
    }
}

/// A quiet line in a section, with an optional mark before it (the check did not run, or not fully).
struct DetailQuietLine: View {
    let text: String
    var mark: RowMark = .none

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            if mark != .none {
                RowMarkView(mark: mark, help: text, size: 14)
                    .alignmentGuide(.firstTextBaseline) { $0[.bottom] - 2 }
            }
            Text(text)
                .font(Theme.Font.small)
                .foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}


// MARK: Tool detail page

extension ItemKind {
    /// The kind's symbol, the one the tool table's Name cell uses.
    var symbolName: String {
        switch self {
        case .skill: return "sparkles"
        case .mcp: return "server.rack"
        case .plugin: return "puzzlepiece.extension"
        case .unknown: return "questionmark.square"
        }
    }
}

/// The one meta row under a tool's title: the kind (its symbol in `kindIcon`, its word secondary), then the
/// status and the check, 14 pt apart.
struct ToolMetaRow: View {
    let meta: [StatusWord]
    let kind: ItemKind

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 14) {
            ForEach(Array(meta.enumerated()), id: \.offset) { index, word in
                if index == 0 {
                    HStack(spacing: 6) {
                        Image(systemName: kind.symbolName)
                            .font(.system(size: 13))
                            .foregroundColor(Theme.kindIcon)
                            .accessibilityHidden(true)
                        Text(word.word).font(Theme.Font.body).foregroundColor(Theme.textSecondary)
                    }
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel(word.word)
                } else {
                    StatusLabel(word)
                }
            }
        }
    }
}

/// The page's top: the name (22 medium) with the meta row under it, and the actions at the top right (under
/// the title when the column is too narrow for both).
struct ToolDetailHeader<Meta: View, Actions: View>: View {
    let name: String
    let width: CGFloat
    let actionsWidth: CGFloat
    @ViewBuilder let meta: () -> Meta
    @ViewBuilder let actions: () -> Actions

    private var hasActions: Bool { actionsWidth > 0 }
    private var sideBySide: Bool { width - actionsWidth - 24 >= DetailMetric.minTitleWidth }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .top, spacing: 24) {
                VStack(alignment: .leading, spacing: 8) {
                    Text(name)
                        .font(Theme.Font.title)
                        .foregroundColor(Theme.text)
                        .lineLimit(2)
                        .truncationMode(.tail)
                        .fixedSize(horizontal: false, vertical: true)
                        .help(name)
                        .accessibilityAddTraits(.isHeader)
                    meta()
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .layoutPriority(1)
                if hasActions && sideBySide {
                    actionGroup.padding(.top, 1)
                }
            }
            if hasActions && !sideBySide { actionGroup }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var actionGroup: some View {
        HStack(spacing: DetailMetric.actionSpacing) { actions() }
            .fixedSize()
            .accessibilityElement(children: .contain)
            .accessibilityLabel(Copy.text(.detailActionsLabel))
    }
}

/// The facts column: titled groups of label and value rows. Paths are mono and cut in the middle.
struct DetailFactsColumn: View {
    let groups: [DetailFactGroup]
    var onReveal: (String) -> Void = { _ in }

    var body: some View {
        let labelWidth = DetailFactsMetric.labelWidth(groups)
        return VStack(alignment: .leading, spacing: 24) {
            ForEach(Array(groups.enumerated()), id: \.offset) { _, group in
                VStack(alignment: .leading, spacing: 10) {
                    Text(group.title)
                        .font(Theme.Font.caption)
                        .foregroundColor(Theme.textSecondary)
                        .accessibilityAddTraits(.isHeader)
                    ForEach(Array(group.facts.enumerated()), id: \.offset) { _, fact in
                        HStack(alignment: .firstTextBaseline, spacing: 0) {
                            Text(fact.label)
                                .font(Theme.Font.body)
                                .foregroundColor(Theme.textSecondary)
                                .lineLimit(1)
                                .frame(width: labelWidth, alignment: .leading)
                            value(fact).frame(maxWidth: .infinity, alignment: .leading)
                            if let place = fact.revealLabel {
                                Button { onReveal(fact.value) } label: {
                                    Image(systemName: "folder")
                                        .font(.system(size: 13))
                                        .foregroundColor(Theme.textSecondary)
                                        .frame(width: 18, height: 18)
                                        .contentShape(Rectangle())
                                }
                                .buttonStyle(.borderless)
                                .help(Copy.text(.showInFinder))
                                .accessibilityLabel(Copy.format(.detailShowInFinderFor, place))
                            }
                        }
                        .accessibilityElement(children: .combine)
                    }
                }
            }
        }
    }

    @ViewBuilder private func value(_ fact: DetailFact) -> some View {
        if let status = fact.status {
            StatusLabel(status)
        } else if fact.mono {
            Text(fact.value)
                .font(Theme.Font.mono)
                .foregroundColor(Theme.text)
                .lineLimit(1)
                .truncationMode(.middle)
                .textSelection(.enabled)
                .help(fact.value)
        } else {
            Text(fact.value)
                .font(Theme.Font.body)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// One finding on the detail page: its severity label and title, the `file:line · rule` line in mono 11, and
/// "How to fix:" with its text. No box; hairlines between findings are the list's.
struct DetailFindingRow: View {
    let finding: DetailFinding

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                StatusLabel(finding.severityWord)
                Text(finding.title)
                    .font(Theme.Font.bodyMedium)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if !finding.whereLine.isEmpty {
                Text(finding.whereLine)
                    .font(Theme.Font.monoSmall)
                    .foregroundColor(Theme.textSecondary)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
            (Text(Copy.text(.detailHowToFixColon)).font(Theme.Font.bodyMedium)
                + Text(" ") + Text(finding.remediation).font(Theme.Font.body))
                .foregroundColor(Theme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([finding.severityTitle, finding.title, finding.whereLine,
                             Copy.text(.detailHowToFix), finding.remediation]
            .filter { !$0.isEmpty }.joined(separator: ". "))
    }
}

/// Teams: the copies of a tool as a small table under a hairline: Where (100), Path (the rest, mono, cut in
/// the middle) and a Show in Finder button.
struct DetailCopiesTable: View {
    let copies: [InstalledCopy]
    let onReveal: (String) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
                Text(Copy.text(.factWhere)).frame(width: 100, alignment: .leading)
                Text(Copy.text(.factPath)).frame(maxWidth: .infinity, alignment: .leading)
                Color.clear.frame(width: 22, height: 1)
            }
            .font(Theme.Font.caption)
            .foregroundColor(Theme.textSecondary)
            .padding(.bottom, 8)
            .accessibilityHidden(true)
            ScnRowDivider()
            ForEach(Array(copies.enumerated()), id: \.element.id) { _, copy in
                HStack(spacing: 12) {
                    Text(copy.clientLabel)
                        .font(Theme.Font.body)
                        .foregroundColor(Theme.text)
                        .lineLimit(1)
                        .frame(width: 100, alignment: .leading)
                    Text(copy.path)
                        .font(Theme.Font.mono)
                        .foregroundColor(Theme.text)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .textSelection(.enabled)
                        .help(copy.path)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    Button { onReveal(copy.path) } label: {
                        Image(systemName: "folder")
                            .font(.system(size: 13))
                            .foregroundColor(Theme.textSecondary)
                            .frame(width: 22, height: 22)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.borderless)
                    .help(Copy.text(.showInFinder))
                    .accessibilityLabel(Copy.format(.detailShowInFinderFor, copy.clientLabel))
                }
                .padding(.vertical, 8)
                .accessibilityElement(children: .contain)
            }
        }
    }
}
