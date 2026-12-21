import SceneryKit
import SwiftUI

/// One line per AI client: what that client gets (or got), what it does not, and what it would run.
/// Used by the install card, the result after an install and an installed plugin's page.
struct ClientLinesView: View {
    let lines: [ClientLine]

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(lines.enumerated()), id: \.element.key) { index, line in
                if index > 0 { ScnRowDivider() }
                ClientLineRow(line: line).padding(.vertical, 8)
            }
        }
    }
}

private struct ClientLineRow: View {
    let line: ClientLine
    @State private var showAll = false

    /// A plugin can have 20 commands: past this many parts the rest sit behind "Show all N".
    private static let visibleParts = 4

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            // The same neutral symbol for every client: no brand marks.
            Image(systemName: PluginCardPresenter.clientSymbol)
                .font(Theme.Font.body)
                .foregroundColor(Theme.textSecondary)
                .frame(width: 18)
                .accessibilityHidden(true)
            Text(shown: line.title)
                .font(.system(size: 15, weight: .medium))
                .foregroundColor(line.muted ? Theme.textSecondary : Theme.text)
                .lineLimit(1)
                .frame(width: 104, alignment: .leading)
            VStack(alignment: .leading, spacing: 4) {
                Text(shown: line.status)
                    .font(Theme.Font.body)
                    .foregroundColor(line.muted ? Theme.textSecondary : Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                // Warnings first (what would run), then what was written, then what was left out.
                ForEach(Array(line.disclosures.enumerated()), id: \.offset) { _, disclosure in
                    DisclosureView(disclosure: disclosure)
                }
                deliveredBlock
                ForEach(Array(line.detail.enumerated()), id: \.offset) { _, text in
                    Text(shown: text)
                        .font(Theme.Font.body)
                        .foregroundColor(Theme.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityElement(children: .contain)
        // A new plan, another plugin: the list starts collapsed again.
        .onChange(of: line.delivered) { _ in showAll = false }
    }
}

extension ClientLineRow {
    /// The translated parts: each a kind and name, its path in monospace (selectable, middle-truncated to two
    /// lines: the end of a path is what tells files apart), and its loss lines wrapped under it. Normal text,
    /// no icon. Past a few parts the rest sit behind a "Show all N" disclosure.
    @ViewBuilder fileprivate var deliveredBlock: some View {
        let parts = line.delivered
        let shown = showAll ? parts : Array(parts.prefix(Self.visibleParts))
        if !parts.isEmpty {
            VStack(alignment: .leading, spacing: 5) {
                ForEach(Array(shown.enumerated()), id: \.offset) { _, part in
                    VStack(alignment: .leading, spacing: 1) {
                        Text(shown: part.headline)
                            .font(Theme.Font.body)
                            .foregroundColor(Theme.text)
                            .fixedSize(horizontal: false, vertical: true)
                        if let path = part.path {
                            Text(shown: path)
                                .font(Theme.Font.mono)
                                .foregroundColor(Theme.text)
                                .lineLimit(2)
                                .truncationMode(.middle)
                                .textSelection(.enabled)
                                .fixedSize(horizontal: false, vertical: true)
                                .shownHelp(path)
                                .padding(.leading, 12)
                        }
                        ForEach(Array(part.losses.enumerated()), id: \.offset) { _, loss in
                            Text(shown: loss)
                                .font(Theme.Font.body)
                                .foregroundColor(Theme.text)
                                .fixedSize(horizontal: false, vertical: true)
                                .padding(.leading, 12)
                        }
                    }
                    // One spoken item: kind and name, the file, then each loss.
                    .accessibilityElement(children: .combine)
                    .accessibilityLabel(([part.text] + part.losses).joined(separator: ". "))
                }
                if parts.count > Self.visibleParts {
                    Button { showAll.toggle() } label: {
                        HStack(spacing: 4) {
                            Image(systemName: showAll ? "chevron.up" : "chevron.down")
                                .font(.system(size: 10, weight: .semibold))
                                .accessibilityHidden(true)
                            Text(showAll ? Copy.text(.partsShowFewer) : Copy.format(.partsShowAll, parts.count))
                                .font(Theme.Font.body.weight(.medium))
                        }
                        .foregroundColor(Theme.accent)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(showAll ? Copy.format(.partsShowFewerFor, line.title)
                                                : Copy.format(.partsShowAllFor, parts.count, line.title))
                }
            }
        }
    }
}

/// A headline with the orange mark ("Runs hooks on 2 events") and every command under it in monospace.
private struct DisclosureView: View {
    let disclosure: Disclosure

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Image(systemName: "exclamationmark.circle")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundColor(Theme.cueText)
                    .accessibilityHidden(true)
                Text(shown: disclosure.headline)
                    .font(Theme.Font.body)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            ForEach(Array(disclosure.lines.enumerated()), id: \.offset) { _, command in
                Text(shown: command)
                    .font(Theme.Font.mono)
                    .foregroundColor(Theme.text)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.leading, 18)
            }
        }
        // One spoken item: the headline, then every command or server line under it.
        .accessibilityElement(children: .combine)
        .accessibilityLabel(([disclosure.headline] + disclosure.lines).joined(separator: ". "))
    }
}
