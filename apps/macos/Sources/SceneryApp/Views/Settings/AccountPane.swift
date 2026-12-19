import SceneryKit
import SwiftUI

/// Account (Teams): the sign-in state with the one action that fixes it, who this Mac is signed in as, the server
/// and the portal, and Sign out in a group of its own.
struct AccountPane: View {
    @ObservedObject var model: AppModel

    var body: some View {
        let p = AccountPanePresentation.make(status: model.status, section: model.runnerSection,
                                             signInAgainRunning: model.signInAgainRunning)
        let busy = model.isBusy
        FormGroup {
            FormRow(label: p.stateTitle, sub: p.stateSub) { stateButton(p.stateAction, busy: busy) }
            if let name = p.name {
                FormRow(label: Copy.text(.accountRowName)) { SettingsValue(text: name) }
            }
            if let email = p.email {
                FormRow(label: Copy.text(.runnerRowAccount)) { SettingsValue(text: email) }
            }
            if let org = p.organization {
                FormRow(label: Copy.text(.accountRowOrganization)) { SettingsValue(text: org) }
            }
            if let server = p.server {
                FormRow(label: Copy.text(.runnerRowServer)) { SettingsValue(text: server, mono: true) }
            }
            FormRow(label: Copy.text(.accountRowPortal)) {
                // Opening a page runs nothing, so it stays available while a command runs.
                Button(Copy.text(.openPortal)) { model.openPortal(.home) }
                    .scnButton(.link, leavesApp: true)
                    .accessibilityHint(Copy.text(.opensInBrowser))
            }
        }
        if p.signOutVisible {
            FormGroup {
                FormRow(label: Copy.text(.accountSignOutTitle), sub: p.signOutNote ?? Copy.text(.accountSignOutBody)) {
                    Button(Copy.text(.runnerSignOut)) { model.requestSignOut() }
                        .scnButton(.secondary)
                        .disabled(busy || p.signOutNote != nil)
                }
            }
        }
        RunnerWorkNotices(model: model)
    }

    @ViewBuilder private func stateButton(_ action: AccountAction, busy: Bool) -> some View {
        switch action {
        case .none:
            EmptyView()
        case .pairAgain:
            Button(Copy.text(.runnerPairAgain)) { model.requestPairAgain() }
                .scnButton(.primary, isDefault: true)
                .disabled(busy)
        case .signInAgain:
            Button(Copy.text(.runnerSignInAgain)) { Task { await model.signInAgain() } }
                .scnButton(.primary, isDefault: true, leavesApp: true)
                .disabled(busy)
        case .cancelSignIn:
            // The browser sign-in is open: the way out.
            Button(Copy.text(.cancel)) { model.cancelSignInAgain() }
                .scnButton(.secondary)
        }
    }
}
