import Testing
@testable import SceneryKit

struct AppLifecyclePolicyTests {
    typealias P = AppLifecyclePolicy

    @Test func free_mode_last_window_closed_quits() {
        #expect(P.shouldTerminateAfterLastWindowClosed(hasStatusItem: false))
    }

    @Test func teams_last_window_closed_stays_and_goes_accessory() {
        #expect(!P.shouldTerminateAfterLastWindowClosed(hasStatusItem: true))
        #expect(P.windowClosed(hasStatusItem: true, otherWindowVisible: false) == .becomeAccessory)
    }

    @Test func another_visible_window_keeps_the_dock_icon() {
        #expect(P.windowClosed(hasStatusItem: true, otherWindowVisible: true) == .stay)
    }

    @Test func free_mode_close_never_changes_the_policy() {
        #expect(P.windowClosed(hasStatusItem: false, otherWindowVisible: false) == .stay)
    }

    @Test func teams_ended_while_hidden_shows_the_window() {
        #expect(P.statusItemRemoved(windowVisible: false) == .showWindow)
        #expect(P.statusItemRemoved(windowVisible: true) == .nothing)
    }

    @Test func login_launch_in_teams_is_menu_bar_only() {
        #expect(P.launchOutcome(launchedAsLoginItem: true, isTeamsMode: true, statusKnown: true) == .menuBarOnly)
    }

    @Test func login_launch_not_in_teams_turns_off_and_quits() {
        #expect(P.launchOutcome(launchedAsLoginItem: true, isTeamsMode: false, statusKnown: true) == .turnOffAndQuit)
    }

    @Test func login_launch_with_an_unknown_status_never_quits() {
        // The runner could not be asked: nothing is turned off and the app does not vanish.
        #expect(P.launchOutcome(launchedAsLoginItem: true, isTeamsMode: false, statusKnown: false) == .normal)
    }

    @Test func normal_launch_shows_the_window_in_any_mode() {
        for teams in [true, false] {
            for known in [true, false] {
                #expect(P.launchOutcome(launchedAsLoginItem: false, isTeamsMode: teams, statusKnown: known) == .normal)
            }
        }
    }

    @Test func normal_launch_not_in_teams_with_the_login_item_registered_unregisters_it() {
        #expect(P.shouldUnregisterLoginItem(isTeamsMode: false, statusKnown: true, loginItemRegistered: true))
    }

    @Test func nothing_is_unregistered_when_it_is_off_in_teams_or_unknown() {
        #expect(!P.shouldUnregisterLoginItem(isTeamsMode: false, statusKnown: true, loginItemRegistered: false))
        #expect(!P.shouldUnregisterLoginItem(isTeamsMode: true, statusKnown: true, loginItemRegistered: true))
        #expect(!P.shouldUnregisterLoginItem(isTeamsMode: false, statusKnown: false, loginItemRegistered: true))
    }

    @Test func a_teams_mac_with_no_login_item_registers_it_and_nothing_else_does() {
        #expect(P.shouldRegisterLoginItem(isTeamsMode: true, statusKnown: true, loginItemRegistered: false))
        #expect(!P.shouldRegisterLoginItem(isTeamsMode: true, statusKnown: true, loginItemRegistered: true))
        #expect(!P.shouldRegisterLoginItem(isTeamsMode: true, statusKnown: false, loginItemRegistered: false))
        #expect(!P.shouldRegisterLoginItem(isTeamsMode: true, statusKnown: false, loginItemRegistered: true))
        #expect(!P.shouldRegisterLoginItem(isTeamsMode: false, statusKnown: true, loginItemRegistered: false))
        #expect(!P.shouldRegisterLoginItem(isTeamsMode: false, statusKnown: true, loginItemRegistered: true))
        #expect(!P.shouldRegisterLoginItem(isTeamsMode: false, statusKnown: false, loginItemRegistered: false))
        #expect(!P.shouldRegisterLoginItem(isTeamsMode: false, statusKnown: false, loginItemRegistered: true))
    }

    @Test func a_login_launch_starts_with_no_window_in_the_menu_bar_policy() {
        #expect(P.initialPresentation(launchedAsLoginItem: true) == .menuBarOnly)
        #expect(P.initialPresentation(launchedAsLoginItem: false) == .window)
    }

    @Test func only_a_login_launch_that_cannot_be_judged_shows_the_withheld_window() {
        #expect(P.showsWithheldWindow(launchedAsLoginItem: true, outcome: .normal))
        #expect(!P.showsWithheldWindow(launchedAsLoginItem: true, outcome: .menuBarOnly))
        #expect(!P.showsWithheldWindow(launchedAsLoginItem: true, outcome: .turnOffAndQuit))
        #expect(!P.showsWithheldWindow(launchedAsLoginItem: false, outcome: .normal), "the window is already up")
    }

    @Test func the_last_visible_window_of_any_kind_closing_goes_accessory() {
        // Main closes while About is open: stay. About closes later, nothing else open: accessory.
        #expect(P.windowClosed(hasStatusItem: true, otherWindowVisible: true) == .stay)
        #expect(P.windowClosed(hasStatusItem: true, otherWindowVisible: false) == .becomeAccessory)
    }
}
