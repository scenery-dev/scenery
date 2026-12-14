import SceneryKit
import SwiftUI

/// One short, dismissible notice after the automatic run. The details are on each item's page and in Settings.
struct AdoptionReportCard: View {
    @ObservedObject var model: AppModel

    var body: some View {
        if let message = model.adoptionNotice {
            VStack(alignment: .leading, spacing: 10) {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(message)
                        .font(Theme.Font.small)
                        .foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                    Button(Copy.text(.openSettings)) { model.openSettings() }
                        .buttonStyle(.link)
                        .font(Theme.Font.small)
                    Spacer(minLength: 12)
                    Button(Copy.text(.dismiss)) { model.dismissAdoptionReport() }
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                }
                if let attention = model.adoptionAttention {
                    SetupAttentionLines(attention: attention, onOpen: model.reviewTool,
                                        onActionNeeded: { model.selectSidebar(.category(.needsYou)) },
                                        teamsMode: model.isTeamsMode)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .scnNotice(tone: .info)
        }
    }
}
