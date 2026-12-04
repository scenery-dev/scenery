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
            Text(headline)
                .font(Theme.Font.dialogTitle)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
            HStack {
                Spacer()
                Button(Copy.text(.close), action: onClose)
                Button(Copy.text(.enableSync), action: onEnableSync)
                Button(Copy.text(.requestDemo), action: onRequestDemo)
            }
        }
        .padding(24)
        .frame(minWidth: 460)
        .background(Theme.background)
    }

    private var headline: String {
        switch reason {
        case .mcp: return Copy.text(.upgradeMcp)
        case .shareWithTeam: return Copy.text(.upgradeShare)
        }
    }
}
