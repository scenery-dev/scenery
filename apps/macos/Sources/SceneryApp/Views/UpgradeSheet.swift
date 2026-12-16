import SceneryKit
import SwiftUI

/// "Part of Scenery for teams": the MCP and share-with-team prompts.
struct UpgradeSheet: View {
    let reason: UpgradeReason
    let onRequestDemo: () -> Void
    let onEnableSync: () -> Void
    let onClose: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            ScnDialogTitle(headline)
            HStack(spacing: Theme.Metric.gapSmall) {
                Spacer()
                Button(Copy.text(.close), role: .cancel, action: onClose)
                    .buttonStyle(ScnButtonStyle(.secondary))
                    .fixedSize()
                    .keyboardShortcut(.cancelAction)
                Button(Copy.text(.enableSync), action: onEnableSync)
                    .buttonStyle(ScnButtonStyle(.secondary))
                    .fixedSize()
                Button(Copy.text(.requestDemo), action: onRequestDemo)
                    .buttonStyle(ScnButtonStyle(.primary))
                    .fixedSize()
            }
        }
        .scnSheet()
        .frame(minWidth: 520)
    }

    private var headline: String {
        switch reason {
        case .mcp: return Copy.text(.upgradeMcp)
        case .shareWithTeam: return Copy.text(.upgradeShare)
        }
    }
}
