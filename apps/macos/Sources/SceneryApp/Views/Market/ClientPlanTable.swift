import SceneryKit
import SwiftUI

/// "What each client gets": one row per AI client on this Mac, two columns, hairlines between rows. The left cell
/// is the client (13) with what it gets under it (13, secondary), 170 pt wide; the right cell lists what changes,
/// one line each, a command or a path in mono. Clients that are not on this Mac are one closing line. Used for the
/// plan, and for what an install or update did.
struct ClientPlanTable: View {
    let lines: [ClientLine]

    static let clientColumn: CGFloat = 170
    static let gap: CGFloat = 24

    var body: some View {
        let folded = PluginCardPresenter.foldAbsent(lines)
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .firstTextBaseline, spacing: Self.gap) {
                Text(Copy.text(.planColumnClient)).frame(width: Self.clientColumn, alignment: .leading)
                Text(Copy.text(.planColumnChanges)).frame(maxWidth: .infinity, alignment: .leading)
            }
            .font(Theme.Font.captionMedium)
            .foregroundColor(Theme.textSecondary)
            .padding(.bottom, 8)
            .accessibilityHidden(true)
            ScnRowDivider()
            ForEach(Array(folded.present.enumerated()), id: \.element.key) { index, line in
                if index > 0 { ScnRowDivider() }
                row(line)
            }
            if let absent = folded.absentLine {
                if !folded.present.isEmpty { ScnRowDivider() }
                Text(shown: absent)
                    .font(Theme.Font.body)
                    .foregroundColor(Theme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.top, 12)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func row(_ line: ClientLine) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: Self.gap) {
            VStack(alignment: .leading, spacing: 2) {
                Text(shown: line.title)
                    .font(Theme.Font.body)
                    .foregroundColor(line.muted ? Theme.textSecondary : Theme.text)
                    .lineLimit(1)
                Text(shown: line.status)
                    .font(Theme.Font.body)
                    .foregroundColor(Theme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .frame(width: Self.clientColumn, alignment: .leading)
            VStack(alignment: .leading, spacing: 4) {
                ForEach(Array(line.changes.enumerated()), id: \.offset) { _, change in
                    changeText(change)
                        .foregroundColor(Theme.text)
                        .textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.vertical, 12)
        // One spoken item: the client, what it gets, then each change.
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(([line.title, line.status] + line.changes.map { [$0.text, $0.mono ?? ""].filter { !$0.isEmpty }.joined(separator: " ") })
            .filter { !$0.isEmpty }.joined(separator: ". "))
    }

    private func changeText(_ change: ChangeLine) -> Text {
        guard let mono = change.mono else { return Text(shown: change.text).font(Theme.Font.body) }
        let lead = change.text.isEmpty ? Text("") : Text(shown: change.text + " ").font(Theme.Font.body)
        return lead + Text(shown: mono).font(Theme.Font.mono)
    }
}
