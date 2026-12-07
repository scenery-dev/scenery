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

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            // The same neutral symbol for every client: no brand marks.
            Image(systemName: PluginCardPresenter.clientSymbol)
                .font(.system(size: 13))
                .foregroundColor(Theme.textMuted)
                .frame(width: 18)
                .accessibilityHidden(true)
            Text(line.title)
                .font(.system(size: 14, weight: .medium))
                .foregroundColor(line.muted ? Theme.textMuted : Theme.text)
                .lineLimit(1)
                .frame(width: 104, alignment: .leading)
            VStack(alignment: .leading, spacing: 4) {
                Text(line.status)
                    .font(Theme.Font.small)
                    .foregroundColor(line.muted ? Theme.textMuted : Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                ForEach(Array(line.detail.enumerated()), id: \.offset) { _, text in
                    Text(text)
                        .font(Theme.Font.meta)
                        .foregroundColor(Theme.textMuted)
                        .fixedSize(horizontal: false, vertical: true)
                }
                ForEach(Array(line.disclosures.enumerated()), id: \.offset) { _, disclosure in
                    DisclosureView(disclosure: disclosure)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityElement(children: .combine)
    }
}

/// A headline with the orange mark ("Runs hooks on 2 events") and every command under it in monospace.
private struct DisclosureView: View {
    let disclosure: Disclosure

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Image(systemName: "exclamationmark.circle")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundColor(Theme.orangeText)
                    .accessibilityHidden(true)
                Text(disclosure.headline)
                    .font(Theme.Font.meta)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            ForEach(Array(disclosure.lines.enumerated()), id: \.offset) { _, command in
                Text(command)
                    .font(Theme.Font.mono)
                    .foregroundColor(Theme.text)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.leading, 18)
            }
        }
    }
}
