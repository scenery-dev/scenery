import Foundation
import Testing
@testable import SceneryKit

struct AccountFooterTests {
    private func status(signedIn: Bool = true, user: String? = "ada@example.com", org: String? = "Example Co",
                        signIn: SignInState? = nil, known: Bool = true) -> RunnerStatus {
        var s = RunnerStatus(schema: 1, presence: .fullRunner, signedIn: signedIn, user: user, org: org, registry: nil,
                             daemonRunning: true, installKind: .pkg, mdmManaged: false,
                             managed: ManagedCounts(skills: 0, plugins: 0, mcp: 0), lastSync: nil, backupLocation: nil,
                             daemonVersion: nil, signIn: signIn)
        s.detailsKnown = known
        return s
    }

    private func teams(_ s: RunnerStatus?, running: Bool = false, busy: Bool = false) -> AccountFooter {
        AccountFooter.make(teamsMode: true, status: s, section: nil, signInAgainRunning: running,
                           connectAvailable: false, busy: busy)
    }

    @Test func free_mode_says_not_signed_in_this_mac_only_with_one_link() {
        let f = AccountFooter.make(teamsMode: false, status: nil, section: nil, signInAgainRunning: false,
                                   connectAvailable: true, busy: false)
        #expect(f.mode == .free)
        #expect(f.primary == "Not signed in")
        #expect(f.caption == "This Mac only")
        #expect(f.linkTitle == "Connect to your team\u{2026}")
        #expect(f.linkEnabled)
        #expect(f.menu.isEmpty)
        #expect(f.accessibilityLabel == "Not signed in, This Mac only")
    }

    @Test func free_mode_without_connect_has_no_link_and_busy_disables_it() {
        let none = AccountFooter.make(teamsMode: false, status: nil, section: nil, signInAgainRunning: false,
                                      connectAvailable: false, busy: false)
        #expect(none.linkTitle == nil)
        let busy = AccountFooter.make(teamsMode: false, status: nil, section: nil, signInAgainRunning: false,
                                      connectAvailable: true, busy: true)
        #expect(busy.linkEnabled == false)
    }

    @Test func teams_shows_email_and_organisation() {
        let f = teams(status())
        #expect(f.mode == .teams)
        #expect(f.primary == "ada@example.com")
        #expect(f.caption == "Example Co")
        #expect(f.tooltip == "ada@example.com")
        #expect(f.accessibilityLabel == "Signed in as ada@example.com \u{b7} Example Co")
        #expect(f.linkTitle == nil)
    }

    @Test func teams_menu_is_settings_portal_then_sign_out() {
        let f = teams(status())
        #expect(f.menu.map(\.title) == ["Open Account settings", "Open the portal", "Sign out\u{2026}"])
        #expect(f.menu.map(\.command) == [.openAccountSettings, .openPortal, .signOut])
        #expect(f.menu.map(\.linksOut) == [false, true, false])
        #expect(f.menu.map(\.separatorBefore) == [false, false, true])
    }

    @Test func sign_out_needs_the_section_to_offer_it_and_nothing_running() {
        let s = status()
        let section = RunnerSectionPresentation.make(s, appInstalledAgent: true, toolErrors: nil, now: Date())
        let on = AccountFooter.make(teamsMode: true, status: s, section: section, signInAgainRunning: false,
                                    connectAvailable: false, busy: false)
        let busy = AccountFooter.make(teamsMode: true, status: s, section: section, signInAgainRunning: false,
                                      connectAvailable: false, busy: true)
        #expect(on.menu.last?.enabled == section.signOutVisible && section.signOutNote == nil)
        #expect(busy.menu.last?.enabled == false)
        #expect(teams(s).menu.last?.enabled == false)  // no section: nothing to run
        #expect(busy.menu.first?.enabled == true && busy.menu[1].enabled)
    }

    @Test func organisation_or_email_unknown_never_shows_a_blank() {
        let noOrg = teams(status(org: nil))
        #expect(noOrg.primary == "ada@example.com" && noOrg.caption == nil)
        #expect(noOrg.accessibilityLabel == "Signed in as ada@example.com")
        let noEmail = teams(status(user: nil))
        #expect(noEmail.primary == "Signed in" && noEmail.caption == "Example Co")
        let neither = teams(status(user: "", org: ""))
        #expect(neither.primary == "Signed in" && neither.caption == nil)
    }

    @Test func transitional_states_use_the_existing_words() {
        #expect(teams(status(signIn: .ended)).primary == "Sign-in ended")
        #expect(teams(status(signIn: .revoked)).primary == "Signed out by IT")
        #expect(teams(status(signIn: .unreadable)).primary == "Sign-in can't be read")
        #expect(teams(status(signIn: .missing)).primary == "Sign-in can't be read")
        #expect(teams(status(signedIn: false)).primary == "Not signed in")
        #expect(teams(status(), running: true).primary == "Signing in\u{2026}")
        // Never a stale email beside a state that is not "signed in".
        #expect(teams(status(signIn: .ended)).caption == nil)
        // The status could not be read: claim nothing.
        #expect(teams(nil).primary == "Account" && teams(nil).caption == nil)
        #expect(teams(status(known: false)).primary == "Account")
    }

    @Test func a_locked_keychain_still_shows_who_is_signed_in() {
        #expect(teams(status(signIn: .locked)).primary == "ada@example.com")
    }

    private func named(_ name: String?, _ s: RunnerStatus?) -> AccountFooter {
        AccountFooter.make(teamsMode: true, status: s, section: nil, signInAgainRunning: false,
                           connectAvailable: false, busy: false, displayName: name)
    }

    @Test func a_name_becomes_the_primary_line_with_initials() {
        let f = named("Dana Whitfield", status())
        #expect(f.primary == "Dana Whitfield" && f.caption == "Example Co" && f.initials == "DW")
        #expect(f.accessibilityLabel == "Signed in as ada@example.com \u{b7} Example Co")
        #expect(f.tooltip == "Dana Whitfield\nada@example.com")
    }

    @Test func a_placeholder_name_is_shown_with_one_initial() {
        let f = named("ada", status())
        #expect(f.primary == "ada" && f.initials == "A" && f.caption == "Example Co")
        #expect(f.tooltip == "ada\nada@example.com")
        #expect(teams(status()).tooltip == "ada@example.com")
    }

    @Test func no_name_keeps_the_email_and_the_icon() {
        for name in [nil, "", "   "] as [String?] {
            let f = named(name, status())
            #expect(f.primary == "ada@example.com" && f.initials == nil)
        }
        #expect(teams(status()).initials == nil)
    }

    @Test func initials_use_first_and_last_word() {
        #expect(AccountFooter.initials(of: "dana whitfield") == "DW")
        #expect(AccountFooter.initials(of: "Dana") == "D")
        #expect(AccountFooter.initials(of: "  Mary Ann  Van Buren ") == "MB")
        #expect(AccountFooter.initials(of: "   ") == nil)
        #expect(AccountFooter.initials(of: "dana") == "D")
        #expect(AccountFooter.initials(of: "dana.whitfield") == "DW")
        #expect(AccountFooter.initials(of: "dana_whitfield") == "DW")
        #expect(AccountFooter.initials(of: "dana-whitfield") == "DW")
        #expect(AccountFooter.initials(of: "mary-ann_van.buren") == "MB")
        #expect(AccountFooter.initials(of: ".dana.") == "D")
        #expect(AccountFooter.initials(of: "._-") == nil)
    }

    @Test func a_name_never_hides_a_sign_in_problem() {
        #expect(named("Dana Whitfield", status(signIn: .ended)).primary == "Sign-in ended")
        #expect(named("Dana Whitfield", status(signIn: .revoked)).initials == nil)
        #expect(named("Dana Whitfield", status(signedIn: false)).primary == "Not signed in")
        #expect(named("Dana Whitfield", nil).primary == "Account")
    }

    @Test func free_mode_ignores_a_name() {
        let f = AccountFooter.make(teamsMode: false, status: nil, section: nil, signInAgainRunning: false,
                                   connectAvailable: true, busy: false, displayName: "Dana Whitfield")
        #expect(f.primary == "Not signed in" && f.initials == nil)
    }

    @Test func a_name_is_shown_trimmed_and_an_email_is_not_a_name() {
        let d = AccountFooter.displayName(userName:email:)
        #expect(d("  Dana Whitfield ", "dana@example.com") == "Dana Whitfield")
        #expect(d(nil, "dana@example.com") == nil)
        #expect(d("", "dana@example.com") == nil)
        #expect(d("   ", "dana@example.com") == nil)
        #expect(d("dana@example.com", "dana@example.com") == nil)
        #expect(d("Dana@Example.com", "dana@example.com") == nil)
        // The backend's placeholder (the part before the @) is shown as the name.
        #expect(d("dana", "dana@example.com") == "dana")
        #expect(d("Dana", "dana@example.com") == "Dana")
        #expect(d("dana.whitfield", "dana.whitfield@example.com") == "dana.whitfield")
        #expect(d("Dana", "dana.whitfield@example.com") == "Dana")
        #expect(d("Dana", nil) == "Dana")
    }

    @Test func the_runner_status_carries_the_name() throws {
        let json = #"{"schema":1,"command":"status","presence":"full_runner","signed_in":true,"sign_in":"ok","user":"ada@example.com","user_name":"Ada Lovelace","org":"Example Co","daemon_running":true,"mdm_managed":false,"managed":{"skills":0,"plugins":0,"mcp":0}}"#
        let s = try RunnerJSON.decoder().decode(RunnerStatus.self, from: Data(json.utf8))
        #expect(s.userName == "Ada Lovelace")
        let old = json.replacingOccurrences(of: #""user_name":"Ada Lovelace","#, with: "")
        #expect(try RunnerJSON.decoder().decode(RunnerStatus.self, from: Data(old.utf8)).userName == nil)
    }

    @Test func the_account_pane_lists_the_name_only_when_there_is_one() {
        let named = RunnerStatus(schema: 1, presence: .fullRunner, signedIn: true, user: "ada@example.com", org: nil,
                                 registry: nil, daemonRunning: true, installKind: .pkg, mdmManaged: false,
                                 managed: ManagedCounts(skills: 0, plugins: 0, mcp: 0), lastSync: nil,
                                 backupLocation: nil, userName: "Ada Lovelace")
        #expect(AccountPanePresentation.make(status: named, section: nil, signInAgainRunning: false).name == "Ada Lovelace")
        let placeholder = RunnerStatus(schema: 1, presence: .fullRunner, signedIn: true, user: "ada@example.com", org: nil,
                                       registry: nil, daemonRunning: true, installKind: .pkg, mdmManaged: false,
                                       managed: ManagedCounts(skills: 0, plugins: 0, mcp: 0), lastSync: nil,
                                       backupLocation: nil, userName: "ada")
        #expect(AccountPanePresentation.make(status: placeholder, section: nil, signInAgainRunning: false).name == "ada")
        let emailAsName = RunnerStatus(schema: 1, presence: .fullRunner, signedIn: true, user: "ada@example.com", org: nil,
                                       registry: nil, daemonRunning: true, installKind: .pkg, mdmManaged: false,
                                       managed: ManagedCounts(skills: 0, plugins: 0, mcp: 0), lastSync: nil,
                                       backupLocation: nil, userName: "ada@example.com")
        #expect(AccountPanePresentation.make(status: emailAsName, section: nil, signInAgainRunning: false).name == nil)
    }
}
