import SceneryKit
import SwiftUI

/// Scenery for Teams (free mode): connect to the team's Scenery, or ask for a demo. The only place the offer lives
/// besides Welcome.
struct TeamsOfferPane: View {
    @ObservedObject var model: AppModel

    var body: some View {
        let busy = model.isBusy
        SettingsSection(Copy.text(.settingsYourTeamTitle)) {
            FormGroup {
                if model.enableVisible {
                    FormRow(label: Copy.text(.settingsConnectRow), sub: Copy.text(.settingsConnectBody)) {
                        Button(Copy.text(.connectButton)) {
                            // The Connect page is a page of the main window.
                            model.openEnable()
                            model.onShowMainWindow?()
                        }
                        .scnButton(.primary, isDefault: true)
                        .disabled(busy)
                    }
                }
                FormRow(label: Copy.text(.settingsDemoRow), sub: Copy.text(.settingsDemoBody)) {
                    Button(Copy.text(.requestDemo)) { model.openLeadForm(demo: true) }
                        .scnButton(.secondary)
                        .disabled(busy || model.isSubmittingLead)
                }
            }
        }
    }
}
