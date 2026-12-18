import SceneryKit
import SwiftUI

/// Under the setup message: which tools need a choice (each name a link to that tool's page) and how many have
/// findings (one link to Action needed). Used by the notice after a run and by Settings.
struct SetupAttentionLines: View {
    let attention: SetupAttention
    let onOpen: (String) -> Void
    let onActionNeeded: () -> Void
    /// Teams mode: a differing pair is resolved by choosing the copy to keep (not by managing one).
    var teamsMode = false

    var body: some View {
        if !attention.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                list(teamsMode ? .attentionNeedsChoiceTeams : .attentionNeedsChoice, attention.needsChoice)
                if !attention.withFindings.isEmpty {
                    let n = attention.withFindings.count
                    Button(n == 1 ? Copy.text(.attentionWithFindingsOne) : Copy.format(.attentionWithFindingsMany, n),
                           action: onActionNeeded)
                        .buttonStyle(.link)
                        .font(Theme.Font.body)
                        .accessibilityAddTraits(.isLink)
                }
            }
        }
    }

    @ViewBuilder private func list(_ label: CopyKey, _ tools: [ReportTool]) -> some View {
        if !tools.isEmpty {
            VStack(alignment: .leading, spacing: 3) {
                Text(Copy.text(label))
                    .font(Theme.Font.body)
                    .foregroundColor(Theme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                ForEach(tools.prefix(SetupAttention.shown)) { tool in
                    Button(tool.name) { onOpen(tool.id) }
                        .buttonStyle(.link)
                        .font(Theme.Font.body)
                        .accessibilityAddTraits(.isLink)
                }
                if tools.count > SetupAttention.shown {
                    Text(Copy.format(.attentionMore, tools.count - SetupAttention.shown))
                        .font(Theme.Font.body)
                        .foregroundColor(Theme.textSecondary)
                }
            }
        }
    }
}
