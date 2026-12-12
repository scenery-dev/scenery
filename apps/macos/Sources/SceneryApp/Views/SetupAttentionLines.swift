import SceneryKit
import SwiftUI

/// Under the setup message: which tools need a choice and which the check turned off, each name a link
/// to that tool's page. Used by the notice after a run and by Settings.
struct SetupAttentionLines: View {
    let attention: SetupAttention
    let onOpen: (String) -> Void
    /// Teams mode: a differing pair is resolved by choosing the copy to keep (not by managing one).
    var teamsMode = false

    var body: some View {
        if !attention.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                list(teamsMode ? .attentionNeedsChoiceTeams : .attentionNeedsChoice, attention.needsChoice)
                list(.attentionTurnedOff, attention.turnedOff)
            }
        }
    }

    @ViewBuilder private func list(_ label: CopyKey, _ tools: [ReportTool]) -> some View {
        if !tools.isEmpty {
            VStack(alignment: .leading, spacing: 3) {
                Text(Copy.text(label))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
                ForEach(tools.prefix(SetupAttention.shown)) { tool in
                    Button(tool.name) { onOpen(tool.id) }
                        .buttonStyle(.link)
                        .font(Theme.Font.small)
                        .accessibilityAddTraits(.isLink)
                }
                if tools.count > SetupAttention.shown {
                    Text(Copy.format(.attentionMore, tools.count - SetupAttention.shown))
                        .font(Theme.Font.small)
                        .foregroundColor(Theme.textMuted)
                }
            }
        }
    }
}
